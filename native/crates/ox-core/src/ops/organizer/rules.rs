// SPDX-License-Identifier: AGPL-3.0-only
//! The rules of the file organizer: what each one matches, where it puts
//! what it matched, and the checks every rule passes before it is kept or
//! used. Rules come from a file the user (or another program running as
//! the user) can edit, so every field is read as untrusted input.

use gio::prelude::*;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

/// The most rules kept.
pub const MAX_RULES: usize = 100;

/// The most conditions of one rule.
pub const MAX_CONDITIONS: usize = 16;

/// The longest rule name, in characters.
const MAX_NAME_CHARS: usize = 120;

/// The longest text a condition compares, in characters.
const MAX_TEXT_CHARS: usize = 255;

/// The longest name pattern, in characters.
const MAX_PATTERN_CHARS: usize = 512;

/// The most memory a compiled name pattern may take, so a pattern such as
/// `a{1000}{1000}` is refused instead of compiled.
const PATTERN_SIZE_LIMIT: usize = 1 << 20;

/// The longest folder URI, in bytes.
const MAX_URI_BYTES: usize = 4096;

/// The longest rule ID, in bytes.
const MAX_ID_BYTES: usize = 32;

/// The largest size a condition compares, a petabyte: larger values are
/// typing mistakes.
const MAX_SIZE_BYTES: u64 = 1 << 50;

/// The most days an age condition counts, a hundred years.
const MAX_DAYS: u32 = 36_500;

/// One organizer rule: in `source_folder`, the files matching its
/// conditions go where its action says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizerRule {
    /// A short ASCII ID, unique among the rules.
    pub id: String,
    /// The name the user gave the rule.
    pub name: String,
    /// Whether the rule takes part; a rule turned off is kept.
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    /// The local folder (`file://` URI) whose files the rule looks at; only
    /// the files directly in it, never those in its subfolders.
    pub source_folder: String,
    /// Whether every condition must match (true) or any one (false).
    #[serde(default = "enabled_by_default")]
    pub match_all: bool,
    /// What a file must be; a rule without conditions matches nothing.
    pub conditions: Vec<RuleCondition>,
    /// Where the matched files go.
    pub action: RuleAction,
    /// What happens when the destination has an item of the same name.
    /// There is no Replace: the organizer never overwrites.
    #[serde(default)]
    pub conflict: ConflictChoice,
    /// Whether opening `source_folder` offers to run the rule when it has
    /// matches. Off by default: nothing is ever suggested unasked.
    #[serde(default)]
    pub suggest_on_open: bool,
}

/// The default of `enabled` and `matchAll` in a stored rule.
const fn enabled_by_default() -> bool {
    true
}

/// One condition of a rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum RuleCondition {
    /// The name ends in one of these extensions, written without or with
    /// the dot and separated by commas or spaces (`jpg, png`), compared
    /// ignoring case; `tar.gz` matches `photos.tar.gz`.
    #[serde(rename_all = "camelCase")]
    Extension {
        /// The extensions.
        extensions: String,
    },
    /// The name contains this text, ignoring case.
    #[serde(rename_all = "camelCase")]
    NameContains {
        /// The text.
        text: String,
    },
    /// The name matches this regular expression somewhere, ignoring case.
    #[serde(rename_all = "camelCase")]
    NameRegex {
        /// The pattern, in the syntax of the `regex` crate.
        pattern: String,
    },
    /// The file is larger than this.
    #[serde(rename_all = "camelCase")]
    SizeOver {
        /// The size in bytes.
        bytes: u64,
    },
    /// The file is smaller than this.
    #[serde(rename_all = "camelCase")]
    SizeUnder {
        /// The size in bytes.
        bytes: u64,
    },
    /// The file was last modified more than this many days ago.
    #[serde(rename_all = "camelCase")]
    OlderThanDays {
        /// The number of days.
        days: u32,
    },
    /// The file is of this kind, as its type says.
    #[serde(rename_all = "camelCase")]
    Kind {
        /// The kind.
        kind: FileKind,
    },
}

/// The kinds a rule can ask for, named as Windows 11 names its kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileKind {
    /// Text, PDF, office and e-book documents.
    Document,
    /// Pictures.
    Picture,
    /// Music and other audio.
    Music,
    /// Videos.
    Video,
    /// ZIP, 7z, TAR, RAR and other archives.
    Archive,
}

/// The MIME types that count as archives.
const ARCHIVE_TYPES: [&str; 13] = [
    "application/zip",
    "application/x-7z-compressed",
    "application/x-tar",
    "application/x-compressed-tar",
    "application/x-bzip-compressed-tar",
    "application/x-xz-compressed-tar",
    "application/x-zstd-compressed-tar",
    "application/gzip",
    "application/x-bzip",
    "application/x-xz",
    "application/vnd.rar",
    "application/x-rar",
    "application/x-rar-compressed",
];

impl FileKind {
    /// Every kind, in the order the rule editor lists them.
    pub const ALL: [FileKind; 5] = [
        FileKind::Document,
        FileKind::Picture,
        FileKind::Music,
        FileKind::Video,
        FileKind::Archive,
    ];

    /// The kind's name, as the rule editor shows it.
    pub fn label(self) -> &'static str {
        match self {
            FileKind::Document => crate::i18n::gettext_static("Document"),
            FileKind::Picture => crate::i18n::gettext_static("Picture"),
            FileKind::Music => crate::i18n::gettext_static("Music"),
            FileKind::Video => crate::i18n::gettext_static("Video"),
            FileKind::Archive => crate::i18n::gettext_static("Compressed (zipped) folder"),
        }
    }

    /// Whether a file of `content_type` is of this kind.
    pub fn matches(self, content_type: &str) -> bool {
        match self {
            FileKind::Document => crate::search::is_document_type(content_type),
            FileKind::Picture => content_type.starts_with("image/"),
            FileKind::Music => content_type.starts_with("audio/"),
            FileKind::Video => content_type.starts_with("video/"),
            FileKind::Archive => ARCHIVE_TYPES.contains(&content_type),
        }
    }
}

/// Where a rule puts the files it matched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum RuleAction {
    /// Moves them into `folder`.
    #[serde(rename_all = "camelCase")]
    MoveTo {
        /// The destination folder's `file://` URI.
        folder: String,
    },
    /// Copies them into `folder`.
    #[serde(rename_all = "camelCase")]
    CopyTo {
        /// The destination folder's `file://` URI.
        folder: String,
    },
    /// Moves each into `folder/YYYY/MM`, the year and month it was last
    /// modified in, making those folders when they are missing.
    #[serde(rename_all = "camelCase")]
    MoveToDateSubfolder {
        /// The destination folder's `file://` URI.
        folder: String,
    },
}

impl RuleAction {
    /// The destination folder.
    pub fn folder(&self) -> &str {
        match self {
            RuleAction::MoveTo { folder }
            | RuleAction::CopyTo { folder }
            | RuleAction::MoveToDateSubfolder { folder } => folder,
        }
    }

    /// Whether the action moves files (true) or copies them.
    pub fn moves(&self) -> bool {
        !matches!(self, RuleAction::CopyTo { .. })
    }
}

/// What happens when the destination has an item of the same name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictChoice {
    /// The file stays where it is.
    #[default]
    Skip,
    /// The file goes in under the next free `name - Copy (N)` name.
    KeepBoth,
}

impl ConflictChoice {
    /// The engine's policy for this choice; never Replace.
    pub fn policy(self) -> crate::transfer::ConflictPolicy {
        match self {
            ConflictChoice::Skip => crate::transfer::ConflictPolicy::Skip,
            ConflictChoice::KeepBoth => crate::transfer::ConflictPolicy::KeepBoth,
        }
    }
}

/// Why a rule cannot be kept, in words the rule editor shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct RuleError(pub String);

impl RuleError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// What a rule looks at in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFacts {
    /// The file's name.
    pub name: String,
    /// Its size in bytes.
    pub size: u64,
    /// When it was last modified, in seconds since the Unix epoch, if known.
    pub modified: Option<i64>,
    /// Its MIME type, as far as GIO knows it from its name and first bytes.
    pub content_type: String,
}

/// A checked rule with its patterns compiled, ready to match files.
#[derive(Debug, Clone)]
pub struct CompiledRule {
    rule: OrganizerRule,
    /// The compiled pattern of each condition, `None` for the others.
    patterns: Vec<Option<Regex>>,
}

impl CompiledRule {
    /// Checks `rule` and compiles its patterns.
    ///
    /// # Errors
    ///
    /// The first problem [`OrganizerRule::check`] finds.
    pub fn new(rule: OrganizerRule) -> Result<Self, RuleError> {
        rule.check()?;
        let patterns = rule
            .conditions
            .iter()
            .map(|condition| match condition {
                RuleCondition::NameRegex { pattern } => compile_pattern(pattern).map(Some),
                _ => Ok(None),
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { rule, patterns })
    }

    /// The rule.
    pub fn rule(&self) -> &OrganizerRule {
        &self.rule
    }

    /// Whether `file` matches the rule at `now` (seconds since the Unix
    /// epoch). A rule without conditions matches nothing.
    pub fn matches(&self, file: &FileFacts, now: i64) -> bool {
        if self.rule.conditions.is_empty() {
            return false;
        }
        let mut results = self
            .rule
            .conditions
            .iter()
            .zip(&self.patterns)
            .map(|(condition, pattern)| condition_matches(condition, pattern.as_ref(), file, now));
        if self.rule.match_all {
            results.all(|matched| matched)
        } else {
            results.any(|matched| matched)
        }
    }
}

/// Whether `file` meets `condition`, whose compiled pattern is `pattern`.
fn condition_matches(condition: &RuleCondition, pattern: Option<&Regex>, file: &FileFacts, now: i64) -> bool {
    match condition {
        RuleCondition::Extension { extensions } => {
            let name = file.name.to_lowercase();
            extension_list(extensions).any(|extension| {
                name.len() > extension.len() + 1
                    && name.ends_with(&extension)
                    && name[..name.len() - extension.len()].ends_with('.')
            })
        }
        RuleCondition::NameContains { text } => file.name.to_lowercase().contains(&text.to_lowercase()),
        RuleCondition::NameRegex { .. } => pattern.is_some_and(|pattern| pattern.is_match(&file.name)),
        RuleCondition::SizeOver { bytes } => file.size > *bytes,
        RuleCondition::SizeUnder { bytes } => file.size < *bytes,
        RuleCondition::OlderThanDays { days } => file
            .modified
            .is_some_and(|modified| modified < now.saturating_sub(i64::from(*days) * 86_400)),
        RuleCondition::Kind { kind } => kind.matches(&file.content_type),
    }
}

/// The extensions of an Extension condition, lowercase and without dots:
/// `".JPG, *.png  tar.gz"` gives `jpg`, `png` and `tar.gz`.
fn extension_list(extensions: &str) -> impl Iterator<Item = String> + '_ {
    extensions
        .split(|character: char| character == ',' || character == ';' || character.is_whitespace())
        .map(|extension| {
            extension
                .trim_start_matches('*')
                .trim_start_matches('.')
                .to_lowercase()
        })
        .filter(|extension| !extension.is_empty())
}

/// Compiles a name pattern, ignoring case, within [`PATTERN_SIZE_LIMIT`].
fn compile_pattern(pattern: &str) -> Result<Regex, RuleError> {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(PATTERN_SIZE_LIMIT)
        .dfa_size_limit(PATTERN_SIZE_LIMIT)
        .build()
        .map_err(|_| {
            RuleError::new(crate::i18n::format_message(
                "The pattern “{pattern}” is not a valid regular expression.",
                &[("pattern", pattern)],
            ))
        })
}

impl OrganizerRule {
    /// Checks every field of the rule.
    ///
    /// # Errors
    ///
    /// The first problem, in the rule editor's words: an empty or long
    /// name, a folder that is not a local folder's URI, a destination that
    /// is the source folder itself, too many conditions, or a condition
    /// with an empty, long or impossible value.
    pub fn check(&self) -> Result<(), RuleError> {
        if self.id.is_empty()
            || self.id.len() > MAX_ID_BYTES
            || !self.id.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            return Err(RuleError::new(crate::i18n::gettext("The rule has no valid ID.")));
        }
        let name = self.name.trim();
        if name.is_empty() {
            return Err(RuleError::new(crate::i18n::gettext("Type a name for the rule.")));
        }
        if name.chars().count() > MAX_NAME_CHARS || has_control(&self.name) {
            return Err(RuleError::new(crate::i18n::gettext(
                "Use a shorter rule name without line breaks.",
            )));
        }
        if !is_local_folder_uri(&self.source_folder) {
            return Err(RuleError::new(crate::i18n::gettext(
                "Choose a folder on this computer for the rule to organize.",
            )));
        }
        let destination = self.action.folder();
        if !is_local_folder_uri(destination) {
            return Err(RuleError::new(crate::i18n::gettext(
                "Choose a folder on this computer to put the files in.",
            )));
        }
        if !matches!(self.action, RuleAction::MoveToDateSubfolder { .. })
            && same_folder(&self.source_folder, destination)
        {
            return Err(RuleError::new(crate::i18n::gettext(
                "Choose a destination other than the folder being organized.",
            )));
        }
        if self.conditions.is_empty() {
            return Err(RuleError::new(crate::i18n::gettext(
                "Add at least one condition.",
            )));
        }
        if self.conditions.len() > MAX_CONDITIONS {
            return Err(RuleError::new(crate::i18n::gettext(
                "A rule can have at most 16 conditions.",
            )));
        }
        self.conditions.iter().try_for_each(check_condition)
    }
}

/// Checks one condition's value.
fn check_condition(condition: &RuleCondition) -> Result<(), RuleError> {
    let text_problem = |text: &str, limit: usize| {
        text.trim().is_empty() || text.chars().count() > limit || has_control(text)
    };
    match condition {
        RuleCondition::Extension { extensions } => {
            if text_problem(extensions, MAX_TEXT_CHARS) || extension_list(extensions).next().is_none() {
                return Err(RuleError::new(crate::i18n::gettext(
                    "Type the file name extensions, such as jpg, png.",
                )));
            }
        }
        RuleCondition::NameContains { text } => {
            if text_problem(text, MAX_TEXT_CHARS) {
                return Err(RuleError::new(crate::i18n::gettext(
                    "Type the text the file names contain.",
                )));
            }
        }
        RuleCondition::NameRegex { pattern } => {
            if text_problem(pattern, MAX_PATTERN_CHARS) {
                return Err(RuleError::new(crate::i18n::gettext(
                    "Type a pattern for the file names.",
                )));
            }
            compile_pattern(pattern)?;
        }
        RuleCondition::SizeOver { bytes } | RuleCondition::SizeUnder { bytes } => {
            if *bytes > MAX_SIZE_BYTES {
                return Err(RuleError::new(crate::i18n::gettext("Type a smaller size.")));
            }
        }
        RuleCondition::OlderThanDays { days } => {
            if *days == 0 || *days > MAX_DAYS {
                return Err(RuleError::new(crate::i18n::gettext(
                    "Type a number of days from 1 to 36500.",
                )));
            }
        }
        RuleCondition::Kind { .. } => {}
    }
    Ok(())
}

/// Whether `text` holds a control character, such as a line break.
fn has_control(text: &str) -> bool {
    text.chars().any(char::is_control)
}

/// Whether `uri` is a local folder's `file://` URI the organizer may use:
/// short, without control characters, and naming an absolute path.
pub(crate) fn is_local_folder_uri(uri: &str) -> bool {
    if uri.len() > MAX_URI_BYTES || has_control(uri) || !uri.starts_with("file:///") {
        return false;
    }
    gio::File::for_uri(uri)
        .path()
        .is_some_and(|path| path.is_absolute())
}

/// Whether two folder URIs name the same folder.
pub(crate) fn same_folder(first: &str, second: &str) -> bool {
    gio::File::for_uri(first).equal(&gio::File::for_uri(second))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const DAY: i64 = 86_400;

    fn rule(conditions: Vec<RuleCondition>, match_all: bool) -> OrganizerRule {
        OrganizerRule {
            id: "a1".into(),
            name: "Pictures".into(),
            enabled: true,
            source_folder: "file:///home/demo/Downloads".into(),
            match_all,
            conditions,
            action: RuleAction::MoveTo {
                folder: "file:///home/demo/Pictures".into(),
            },
            conflict: ConflictChoice::Skip,
            suggest_on_open: false,
        }
    }

    fn file(name: &str, size: u64, age_days: i64, content_type: &str) -> FileFacts {
        FileFacts {
            name: name.into(),
            size,
            modified: Some(NOW - age_days * DAY),
            content_type: content_type.into(),
        }
    }

    fn compiled(conditions: Vec<RuleCondition>, match_all: bool) -> CompiledRule {
        CompiledRule::new(rule(conditions, match_all)).expect("a valid rule")
    }

    #[test]
    fn extensions_match_whole_endings_ignoring_case_and_dots() {
        let rule = compiled(
            vec![RuleCondition::Extension {
                extensions: ".JPG, *.png  tar.gz".into(),
            }],
            true,
        );

        assert!(rule.matches(&file("Beach.jpg", 1, 0, ""), NOW));
        assert!(rule.matches(&file("scan.PNG", 1, 0, ""), NOW));
        assert!(rule.matches(&file("photos.tar.gz", 1, 0, ""), NOW));
        assert!(!rule.matches(&file("notes.jpgx", 1, 0, ""), NOW));
        assert!(!rule.matches(&file("jpg", 1, 0, ""), NOW));
        assert!(!rule.matches(&file("archive.gz", 1, 0, ""), NOW));
    }

    #[test]
    fn all_needs_every_condition_and_any_needs_one() {
        let conditions = vec![
            RuleCondition::NameContains {
                text: "invoice".into(),
            },
            RuleCondition::SizeOver { bytes: 1000 },
        ];
        let all = compiled(conditions.clone(), true);
        let any = compiled(conditions, false);
        let small_invoice = file("Invoice 2026.pdf", 10, 0, "application/pdf");
        let big_invoice = file("Invoice 2027.pdf", 5000, 0, "application/pdf");
        let big_other = file("movie.mkv", 5000, 0, "video/x-matroska");
        let small_other = file("a.txt", 1, 0, "text/plain");

        assert!(!all.matches(&small_invoice, NOW));
        assert!(all.matches(&big_invoice, NOW));
        assert!(!all.matches(&big_other, NOW));
        assert!(any.matches(&small_invoice, NOW));
        assert!(any.matches(&big_other, NOW));
        assert!(!any.matches(&small_other, NOW));
    }

    #[test]
    fn name_patterns_match_ignoring_case_and_bad_ones_are_refused() {
        let photos = compiled(
            vec![RuleCondition::NameRegex {
                pattern: r"^IMG_\d{4}\.".into(),
            }],
            true,
        );

        assert!(photos.matches(&file("img_2041.heic", 1, 0, ""), NOW));
        assert!(!photos.matches(&file("Copy of IMG_2041.heic", 1, 0, ""), NOW));
        let broken = CompiledRule::new(rule(vec![RuleCondition::NameRegex { pattern: "(".into() }], true));
        assert!(broken.is_err());
        let huge = CompiledRule::new(rule(
            vec![RuleCondition::NameRegex {
                pattern: "a{1000}{1000}".into(),
            }],
            true,
        ));
        assert!(huge.is_err(), "a pattern over the size limit is refused");
    }

    #[test]
    fn sizes_ages_and_kinds_are_compared() {
        let under = compiled(vec![RuleCondition::SizeUnder { bytes: 100 }], true);
        let older = compiled(vec![RuleCondition::OlderThanDays { days: 30 }], true);
        let pictures = compiled(
            vec![RuleCondition::Kind {
                kind: FileKind::Picture,
            }],
            true,
        );
        let archives = compiled(
            vec![RuleCondition::Kind {
                kind: FileKind::Archive,
            }],
            true,
        );
        let documents = compiled(
            vec![RuleCondition::Kind {
                kind: FileKind::Document,
            }],
            true,
        );

        assert!(under.matches(&file("a", 99, 0, ""), NOW));
        assert!(!under.matches(&file("a", 100, 0, ""), NOW));
        assert!(older.matches(&file("a", 1, 31, ""), NOW));
        assert!(!older.matches(&file("a", 1, 29, ""), NOW));
        let undated = FileFacts {
            modified: None,
            ..file("a", 1, 0, "")
        };
        assert!(!older.matches(&undated, NOW), "an unknown date is not old");
        assert!(pictures.matches(&file("a.png", 1, 0, "image/png"), NOW));
        assert!(!pictures.matches(&file("a.mp3", 1, 0, "audio/mpeg"), NOW));
        assert!(archives.matches(&file("a.zip", 1, 0, "application/zip"), NOW));
        assert!(documents.matches(&file("a.pdf", 1, 0, "application/pdf"), NOW));
        assert!(documents.matches(
            &file(
                "a.docx",
                1,
                0,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            ),
            NOW
        ));
    }

    #[test]
    fn a_rule_is_checked_before_it_is_kept() {
        let valid = rule(vec![RuleCondition::SizeOver { bytes: 1 }], true);
        assert_eq!(valid.check(), Ok(()));
        let cases: Vec<OrganizerRule> = vec![
            OrganizerRule {
                id: "bad-id".into(),
                ..valid.clone()
            },
            OrganizerRule {
                name: "  ".into(),
                ..valid.clone()
            },
            OrganizerRule {
                name: "two\nlines".into(),
                ..valid.clone()
            },
            OrganizerRule {
                source_folder: "smb://nas/share".into(),
                ..valid.clone()
            },
            OrganizerRule {
                action: RuleAction::CopyTo {
                    folder: "sftp://host/srv".into(),
                },
                ..valid.clone()
            },
            OrganizerRule {
                action: RuleAction::MoveTo {
                    folder: valid.source_folder.clone(),
                },
                ..valid.clone()
            },
            OrganizerRule {
                conditions: Vec::new(),
                ..valid.clone()
            },
            OrganizerRule {
                conditions: vec![RuleCondition::SizeOver { bytes: 1 }; MAX_CONDITIONS + 1],
                ..valid.clone()
            },
            OrganizerRule {
                conditions: vec![RuleCondition::Extension {
                    extensions: " , ".into(),
                }],
                ..valid.clone()
            },
            OrganizerRule {
                conditions: vec![RuleCondition::OlderThanDays { days: 0 }],
                ..valid.clone()
            },
        ];
        for case in cases {
            assert!(case.check().is_err(), "{case:?}");
        }
        let dated_in_place = OrganizerRule {
            action: RuleAction::MoveToDateSubfolder {
                folder: valid.source_folder.clone(),
            },
            ..valid
        };
        assert_eq!(dated_in_place.check(), Ok(()), "YYYY/MM inside the folder itself");
    }

    #[test]
    fn rules_are_stored_as_camel_case_json_and_never_replace() {
        let stored = serde_json::to_value(rule(
            vec![RuleCondition::Kind {
                kind: FileKind::Picture,
            }],
            true,
        ))
        .expect("serialized");

        assert_eq!(stored["sourceFolder"], "file:///home/demo/Downloads");
        assert_eq!(stored["conditions"][0]["type"], "kind");
        assert_eq!(stored["conditions"][0]["kind"], "picture");
        assert_eq!(stored["action"]["type"], "moveTo");
        assert_eq!(stored["conflict"], "skip");
        assert_eq!(stored["suggestOnOpen"], false);
        let replace = serde_json::json!({
            "id": "b2", "name": "x", "sourceFolder": "file:///a", "conditions": [],
            "action": {"type": "moveTo", "folder": "file:///b"}, "conflict": "replace"
        });
        assert!(serde_json::from_value::<OrganizerRule>(replace).is_err());
        assert_eq!(
            ConflictChoice::KeepBoth.policy(),
            crate::transfer::ConflictPolicy::KeepBoth
        );
        assert_eq!(
            ConflictChoice::Skip.policy(),
            crate::transfer::ConflictPolicy::Skip
        );
    }
}
