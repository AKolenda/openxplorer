// SPDX-License-Identifier: AGPL-3.0-only
//! `organizer-rules.json` in the settings folder: at most [`MAX_RULES`]
//! rules, written privately (0600 in a 0700 folder) and atomically like
//! `settings.json`, and read back as untrusted input: a damaged file reads
//! as no rules, and a rule that fails its checks is left out on its own.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::rules::{OrganizerRule, RuleError, MAX_RULES};
use crate::private_storage::{
    private_directory, private_file_if_present, read_limited_text, replace_file_atomically,
    PrivateFileOptions, StorageError,
};

/// The file in the settings folder.
pub const ORGANIZER_RULES_FILE: &str = "organizer-rules.json";

/// The largest file read; [`MAX_RULES`] rules need far less.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// The prefix of the temporary files of an atomic save.
const TEMPORARY_PREFIX: &str = ".organizer-rules-";

/// The version written into the file.
const FORMAT_VERSION: u32 = 1;

/// The file's contents as written.
#[derive(Serialize)]
struct Written<'a> {
    version: u32,
    rules: &'a [OrganizerRule],
}

/// The file's contents as read: each rule is read on its own, so one bad
/// rule does not lose the others.
#[derive(Deserialize)]
struct Read {
    #[serde(default)]
    rules: Vec<Value>,
}

/// The organizer's rules, in the order they are tried.
#[derive(Debug, Clone)]
pub struct OrganizerRules {
    path: PathBuf,
    rules: Vec<OrganizerRule>,
}

impl OrganizerRules {
    /// The rules in the settings folder `directory`; never fails. A
    /// missing, damaged or refused file is read as no rules.
    pub fn open(directory: &Path) -> Self {
        let path = directory.join(ORGANIZER_RULES_FILE);
        let rules = read(&path).unwrap_or_default();
        Self { path, rules }
    }

    /// The rules, in the order they are tried.
    pub fn rules(&self) -> &[OrganizerRule] {
        &self.rules
    }

    /// Reads the file again, for rules another window saved.
    pub fn reload(&mut self) {
        self.rules = read(&self.path).unwrap_or_default();
    }

    /// Replaces every rule with `rules` and saves them.
    ///
    /// # Errors
    ///
    /// [`SaveError::Rule`] for the first rule that fails its checks, or
    /// more than [`MAX_RULES`] rules or two with one ID, and nothing
    /// changes; [`SaveError::Storage`] when the file cannot be written, and
    /// the rules in memory are the new ones anyway.
    pub fn replace(&mut self, rules: Vec<OrganizerRule>) -> Result<(), SaveError> {
        check_all(&rules)?;
        self.rules = rules;
        self.save().map_err(SaveError::Storage)
    }

    /// Writes the rules privately and atomically. A file with rules this
    /// app cannot read, damaged or of a newer version, is kept beside the
    /// new one as `organizer-rules.json.unreadable-…`, as the settings are.
    fn save(&self) -> Result<(), StorageError> {
        let text = serde_json::to_string_pretty(&Written {
            version: FORMAT_VERSION,
            rules: &self.rules,
        })
        .unwrap_or_default();
        private_directory(crate::private_storage::parent_directory(&self.path))?;
        let replace = if holds_only_known_rules(&self.path) {
            replace_file_atomically
        } else {
            crate::settings::replace_keeping_old
        };
        replace(&self.path, TEMPORARY_PREFIX, text.as_bytes())
    }
}

/// Whether nothing is lost when the file at `path` is written anew: it is
/// missing, or each of its rules can be read.
fn holds_only_known_rules(path: &Path) -> bool {
    if std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) {
        return true;
    }
    let Ok(Some(file)) = private_file_if_present(path, PrivateFileOptions::default()) else {
        return false;
    };
    let stored = read_limited_text(file, path, MAX_FILE_BYTES)
        .ok()
        .and_then(|text| serde_json::from_str::<Read>(&text).ok());
    stored.is_some_and(|stored| read(path).is_some_and(|rules| rules.len() == stored.rules.len()))
}

/// Why rules could not be saved.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    /// A rule failed its checks; nothing was saved.
    #[error("{0}")]
    Rule(#[from] RuleError),
    /// Writing the file failed.
    #[error("{0}")]
    Storage(StorageError),
}

/// Checks every rule, their number and that their IDs differ.
fn check_all(rules: &[OrganizerRule]) -> Result<(), RuleError> {
    if rules.len() > MAX_RULES {
        return Err(RuleError(crate::i18n::gettext(
            "The organizer keeps at most 100 rules.",
        )));
    }
    let mut ids = HashSet::new();
    for rule in rules {
        rule.check()?;
        if !ids.insert(rule.id.as_str()) {
            return Err(RuleError(crate::i18n::gettext("Two rules have the same ID.")));
        }
    }
    Ok(())
}

/// The rules kept at `path`, each that fails its checks or repeats an ID
/// left out, at most [`MAX_RULES`]; `None` when there is no file or it is
/// unusable.
fn read(path: &Path) -> Option<Vec<OrganizerRule>> {
    let file = private_file_if_present(path, PrivateFileOptions::default()).ok()??;
    let text = read_limited_text(file, path, MAX_FILE_BYTES).ok()?;
    let stored: Read = serde_json::from_str(&text).ok()?;
    let mut ids = HashSet::new();
    let rules = stored
        .rules
        .into_iter()
        .filter_map(|value| serde_json::from_value::<OrganizerRule>(value).ok())
        .filter(|rule| rule.check().is_ok())
        .filter(|rule| ids.insert(rule.id.clone()))
        .take(MAX_RULES)
        .collect();
    Some(rules)
}

/// A new rule ID: 16 random hexadecimal digits.
///
/// # Errors
///
/// When the system's random source cannot be read.
pub fn new_rule_id() -> std::io::Result<String> {
    crate::random::random_hex(8)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::super::rules::{ConflictChoice, RuleAction, RuleCondition};
    use super::*;

    fn rule(id: &str) -> OrganizerRule {
        OrganizerRule {
            id: id.into(),
            name: format!("Rule {id}"),
            enabled: true,
            source_folder: "file:///home/demo/Downloads".into(),
            match_all: true,
            conditions: vec![RuleCondition::Extension {
                extensions: "pdf".into(),
            }],
            action: RuleAction::MoveTo {
                folder: "file:///home/demo/Documents".into(),
            },
            conflict: ConflictChoice::KeepBoth,
            suggest_on_open: true,
        }
    }

    #[test]
    fn rules_are_saved_privately_and_read_back_in_order() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let mut rules = OrganizerRules::open(folder.path());
        assert!(rules.rules().is_empty());

        rules.replace(vec![rule("b"), rule("a")]).expect("saved");

        let again = OrganizerRules::open(folder.path());
        assert_eq!(again.rules(), [rule("b"), rule("a")]);
        let file = folder.path().join(ORGANIZER_RULES_FILE);
        let mode =
            std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&file).expect("saved").permissions());
        assert_eq!(mode & 0o777, 0o600);
        let stored: Value = serde_json::from_str(&fs::read_to_string(&file).expect("read")).expect("JSON");
        assert_eq!(stored["version"], 1);
    }

    #[test]
    fn invalid_duplicate_or_too_many_rules_are_refused_and_nothing_changes() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let mut rules = OrganizerRules::open(folder.path());
        rules.replace(vec![rule("a")]).expect("saved");

        let duplicate = rules.replace(vec![rule("a"), rule("a")]);
        let invalid = rules.replace(vec![OrganizerRule {
            name: String::new(),
            ..rule("c")
        }]);
        let too_many: Vec<OrganizerRule> = (0..=MAX_RULES).map(|index| rule(&format!("r{index}"))).collect();
        let too_many = rules.replace(too_many);

        assert!(matches!(duplicate, Err(SaveError::Rule(_))));
        assert!(matches!(invalid, Err(SaveError::Rule(_))));
        assert!(matches!(too_many, Err(SaveError::Rule(_))));
        assert_eq!(OrganizerRules::open(folder.path()).rules(), [rule("a")]);
    }

    #[test]
    fn a_file_with_rules_that_cannot_be_read_is_kept_aside() {
        for text in [
            r#"{"rules": [{"id": "one", "#,
            r#"{"rules": [{"id": "one", "of": "a newer version"}]}"#,
        ] {
            let directory = tempfile::tempdir().expect("a settings folder");
            let path = directory.path().join(ORGANIZER_RULES_FILE);
            std::fs::write(&path, text).expect("a damaged file");

            let mut rules = OrganizerRules::open(directory.path());
            rules.replace(Vec::new()).expect("saved");
            rules.replace(Vec::new()).expect("saved again");

            let kept: Vec<String> = std::fs::read_dir(directory.path())
                .expect("a folder")
                .map(|entry| entry.expect("an entry").path())
                .filter(|other| *other != path)
                .map(|other| std::fs::read_to_string(other).expect("the old file"))
                .collect();
            assert_eq!(kept, [text], "the old rules are still there, once");
        }
    }

    #[test]
    fn a_damaged_file_or_rule_is_read_as_untrusted_input() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let file = folder.path().join(ORGANIZER_RULES_FILE);
        fs::write(&file, "{not json").expect("written");
        assert!(OrganizerRules::open(folder.path()).rules().is_empty());

        let good = serde_json::to_value(rule("a")).expect("JSON");
        let mut replacing = good.clone();
        replacing["conflict"] = Value::from("replace");
        let mut remote = good.clone();
        remote["sourceFolder"] = Value::from("smb://nas/share");
        let mut duplicate = serde_json::to_value(rule("a")).expect("JSON");
        duplicate["name"] = Value::from("Again");
        let stored = serde_json::json!({
            "version": 1,
            "rules": [good, replacing, remote, 7, duplicate, serde_json::to_value(rule("b")).expect("JSON")],
        });
        fs::write(&file, stored.to_string()).expect("written");

        let read = OrganizerRules::open(folder.path());

        assert_eq!(read.rules(), [rule("a"), rule("b")]);
    }

    #[test]
    fn a_symlinked_file_is_refused() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let elsewhere = folder.path().join("elsewhere.json");
        let stored = serde_json::json!({"rules": [serde_json::to_value(rule("a")).expect("JSON")]});
        fs::write(&elsewhere, stored.to_string()).expect("written");
        std::os::unix::fs::symlink(&elsewhere, folder.path().join(ORGANIZER_RULES_FILE)).expect("linked");

        assert!(OrganizerRules::open(folder.path()).rules().is_empty());
    }

    #[test]
    fn new_ids_are_valid_and_differ() {
        let first = new_rule_id().expect("random");
        let second = new_rule_id().expect("random");

        assert_eq!(first.len(), 16);
        assert_ne!(first, second);
        assert!(OrganizerRule {
            id: first,
            ..rule("a")
        }
        .check()
        .is_ok());
    }
}
