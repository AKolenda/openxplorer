// SPDX-License-Identifier: AGPL-3.0-only
//! The organizer's preview: which files of a folder its rules match, and
//! where each would go. Nothing changes here; [`super::run_organizer`]
//! carries out a preview the user saw.
//!
//! Only the regular files directly in the folder take part, never its
//! subfolders, links or hidden and backup files. A file still being
//! written is left out: one whose name ends in `.part`, `.crdownload` or
//! `.tmp`, as browsers name unfinished downloads, and one modified in the
//! last [`SETTLE_SECONDS`] seconds. Each file goes by the first enabled
//! rule that matches it, in the rules' order.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use gio::prelude::*;

use super::rules::{
    is_local_folder_uri, same_folder, CompiledRule, ConflictChoice, FileFacts, OrganizerRule, RuleAction,
};
use crate::ops::context::on_worker;
use crate::ops::OpsError;
use crate::transfer::Cancellation;

/// The most matching files one preview plans; a folder with more is
/// organized this many files at a time. Files no rule matches do not
/// count, so every run reaches the next ones.
pub const MAX_SCANNED: usize = 10_000;

/// How recently a file may have changed and still be left out as being
/// written, in seconds.
pub const SETTLE_SECONDS: i64 = 10;

/// The endings of unfinished downloads and temporary files.
const UNFINISHED_ENDINGS: [&str; 3] = [".part", ".crdownload", ".tmp"];

/// What a scan reads of each file.
const ATTRIBUTES: &str = "standard::name,standard::type,standard::size,standard::is-hidden,\
                          standard::is-backup,standard::fast-content-type,time::modified";

/// One file the organizer would move or copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedAction {
    /// The file.
    pub source_uri: String,
    /// Its name.
    pub name: String,
    /// The ID of the rule that matched it.
    pub rule_id: String,
    /// That rule's name.
    pub rule_name: String,
    /// Whether it is moved (true) or copied.
    pub moves: bool,
    /// The folder it goes into.
    pub destination_folder: String,
    /// The folders to make first, the outer one first: the year and month
    /// folders of a date rule that are not there yet.
    pub new_folders: Vec<String>,
    /// Whether the destination has an item of its name already.
    pub conflict: bool,
    /// What happens then.
    pub conflict_choice: ConflictChoice,
    /// Its size when previewed, so a file changed since is left alone.
    pub size: u64,
    /// When it was last modified when previewed, in seconds since the Unix
    /// epoch.
    pub modified: Option<i64>,
}

impl PlannedAction {
    /// Whether running the organizer does something with the file: not
    /// when its name is taken and its rule skips it.
    pub fn runs(&self) -> bool {
        !(self.conflict && self.conflict_choice == ConflictChoice::Skip)
    }
}

/// What the rules would do in a folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrganizePreview {
    /// The folder.
    pub folder: String,
    /// Each matched file, in the order the folder listed them.
    pub actions: Vec<PlannedAction>,
    /// How many files were left out as still being written.
    pub unsettled: usize,
    /// Whether more than [`MAX_SCANNED`] files matched, of which only that
    /// many were planned.
    pub truncated: bool,
    /// Why some matched files cannot be organized, once per problem, such
    /// as a rule whose destination folder is missing.
    pub problems: Vec<String>,
}

impl OrganizePreview {
    /// How many files running the organizer would move or copy.
    pub fn runnable(&self) -> usize {
        self.actions.iter().filter(|action| action.runs()).count()
    }
}

/// The enabled rules of `rules` that organize `folder`, compiled, in
/// their order; a rule that fails its checks is left out.
pub fn rules_for_folder(rules: &[OrganizerRule], folder: &str) -> Vec<CompiledRule> {
    rules
        .iter()
        .filter(|rule| rule.enabled && same_folder(&rule.source_folder, folder))
        .filter_map(|rule| CompiledRule::new(rule.clone()).ok())
        .collect()
}

/// Whether any enabled rule of `rules` organizes `folder` and asks to be
/// suggested when it opens; cheap, so the window asks before scanning.
pub fn suggests_in(rules: &[OrganizerRule], folder: &str) -> bool {
    rules
        .iter()
        .any(|rule| rule.enabled && rule.suggest_on_open && same_folder(&rule.source_folder, folder))
}

/// What `rules` would do in the local folder `folder`, read on a worker
/// thread.
///
/// # Errors
///
/// A folder that is not on this computer, one that cannot be listed, or
/// the cancellation.
pub async fn preview_folder(
    folder: &str,
    rules: Vec<OrganizerRule>,
    cancel: &Cancellation,
) -> Result<OrganizePreview, OpsError> {
    let folder = folder.to_owned();
    let cancel = cancel.clone();
    on_worker(move || {
        let rules = rules_for_folder(&rules, &folder);
        preview_blocking(&folder, &rules, unix_now(), &cancel)
    })
    .await
}

/// How many files the rules that ask to be suggested would move or copy
/// in `folder` now: what the window's suggestion counts.
///
/// # Errors
///
/// As [`preview_folder`].
pub async fn count_suggested(
    folder: &str,
    rules: Vec<OrganizerRule>,
    cancel: &Cancellation,
) -> Result<usize, OpsError> {
    let suggesting: Vec<OrganizerRule> = rules.into_iter().filter(|rule| rule.suggest_on_open).collect();
    preview_folder(folder, suggesting, cancel)
        .await
        .map(|preview| preview.runnable())
}

/// The preview of `folder` under `rules` at `now`, on the calling thread.
pub(super) fn preview_blocking(
    folder: &str,
    rules: &[CompiledRule],
    now: i64,
    cancel: &Cancellation,
) -> Result<OrganizePreview, OpsError> {
    if !is_local_folder_uri(folder) {
        return Err(OpsError::failed(crate::i18n::gettext(
            "The organizer works only in folders on this computer.",
        )));
    }
    let mut preview = OrganizePreview {
        folder: folder.to_owned(),
        ..OrganizePreview::default()
    };
    if rules.is_empty() {
        return Ok(preview);
    }
    let scan = scan_folder(folder, rules, now, cancel)?;
    preview.unsettled = scan.unsettled;
    preview.truncated = scan.truncated;
    let mut destinations = Destinations::default();
    for (uri, facts) in scan.files {
        cancel.check()?;
        let Some(rule) = rules.iter().find(|rule| rule.matches(&facts, now)) else {
            continue;
        };
        match destinations.place(rule.rule(), &facts) {
            Ok((destination_folder, new_folders)) => {
                let conflict = new_folders.is_empty() && exists(&child_uri(&destination_folder, &facts.name));
                preview.actions.push(PlannedAction {
                    source_uri: uri,
                    name: facts.name,
                    rule_id: rule.rule().id.clone(),
                    rule_name: rule.rule().name.clone(),
                    moves: rule.rule().action.moves(),
                    destination_folder,
                    new_folders,
                    conflict,
                    conflict_choice: rule.rule().conflict,
                    size: facts.size,
                    modified: facts.modified,
                });
            }
            Err(problem) => {
                if !preview.problems.contains(&problem) {
                    preview.problems.push(problem);
                }
            }
        }
    }
    Ok(preview)
}

/// The files of a folder a preview looks at.
struct Scan {
    files: Vec<(String, FileFacts)>,
    unsettled: usize,
    truncated: bool,
}

/// Lists the regular files directly in `folder` that one of `rules`
/// matches, at most [`MAX_SCANNED`], leaving out hidden and backup files
/// and, counted in `unsettled`, those still being written.
fn scan_folder(
    folder: &str,
    rules: &[CompiledRule],
    now: i64,
    cancel: &Cancellation,
) -> Result<Scan, OpsError> {
    let directory = gio::File::for_uri(folder);
    let children = directory.enumerate_children(
        ATTRIBUTES,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel.cancellable()),
    )?;
    let mut scan = Scan {
        files: Vec::new(),
        unsettled: 0,
        truncated: false,
    };
    while let Some(info) = children.next_file(Some(cancel.cancellable()))? {
        cancel.check()?;
        if info.file_type() != gio::FileType::Regular || info.is_hidden() || info.is_backup() {
            continue;
        }
        let name_path = info.name();
        let Some(name) = name_path.to_str() else {
            // A name that is not UTF-8 cannot be shown or matched safely.
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let modified = info.modification_date_time().map(|time| time.to_unix());
        if is_unfinished(name) || modified.is_some_and(|modified| now - modified < SETTLE_SECONDS) {
            scan.unsettled += 1;
            continue;
        }
        let content_type = info
            .attribute_string("standard::fast-content-type")
            .map(|content_type| content_type.to_string())
            .unwrap_or_default();
        let facts = FileFacts {
            name: name.to_owned(),
            size: u64::try_from(info.size()).unwrap_or(0),
            modified,
            content_type,
        };
        if !rules.iter().any(|rule| rule.matches(&facts, now)) {
            continue;
        }
        if scan.files.len() == MAX_SCANNED {
            scan.truncated = true;
            break;
        }
        scan.files.push((directory.child(name).uri().to_string(), facts));
    }
    Ok(scan)
}

/// Whether `name` is an unfinished download or a temporary file.
pub fn is_unfinished(name: &str) -> bool {
    let lower = name.to_lowercase();
    UNFINISHED_ENDINGS.iter().any(|ending| lower.ends_with(ending))
}

/// The destination folders of a preview, each checked once.
#[derive(Default)]
struct Destinations {
    /// Whether each rule's destination folder is a folder, by URI.
    checked: HashMap<String, bool>,
    /// What is at each year and month folder's place, by URI.
    dated: HashMap<String, FolderState>,
}

impl Destinations {
    /// Where `rule` puts `file`: its folder and the folders to make first,
    /// or why it cannot.
    fn place(&mut self, rule: &OrganizerRule, file: &FileFacts) -> Result<(String, Vec<String>), String> {
        let base = rule.action.folder().to_owned();
        let is_folder = *self
            .checked
            .entry(base.clone())
            .or_insert_with(|| is_folder(&base));
        if !is_folder {
            return Err(crate::i18n::format_message(
                "“{rule}”: the folder {folder} is missing.",
                &[("rule", &rule.name), ("folder", &display_folder(&base))],
            ));
        }
        let RuleAction::MoveToDateSubfolder { .. } = rule.action else {
            return Ok((base, Vec::new()));
        };
        let Some((year, month)) = file.modified.and_then(year_and_month) else {
            return Err(crate::i18n::format_message(
                "“{rule}”: some files have no date to sort them by.",
                &[("rule", &rule.name)],
            ));
        };
        let year_folder = child_uri(&base, &year);
        let month_folder = child_uri(&year_folder, &month);
        let mut new_folders = Vec::new();
        for folder in [&year_folder, &month_folder] {
            let state = *self
                .dated
                .entry(folder.clone())
                .or_insert_with(|| folder_state(folder));
            match state {
                FolderState::Folder => {}
                FolderState::Missing => new_folders.push(folder.clone()),
                FolderState::NotFolder => {
                    return Err(crate::i18n::format_message(
                        "“{rule}”: {folder} is a file, not a folder.",
                        &[("rule", &rule.name), ("folder", &display_folder(folder))],
                    ));
                }
            }
        }
        Ok((month_folder, new_folders))
    }
}

/// What is at a folder's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderState {
    /// A folder.
    Folder,
    /// Nothing.
    Missing,
    /// Something else, such as a file or a link.
    NotFolder,
}

/// What is at `uri`, links not followed.
fn folder_state(uri: &str) -> FolderState {
    match gio::File::for_uri(uri)
        .query_file_type(gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, gio::Cancellable::NONE)
    {
        gio::FileType::Directory => FolderState::Folder,
        gio::FileType::Unknown => FolderState::Missing,
        _ => FolderState::NotFolder,
    }
}

/// Whether `uri` is a folder; a link to one counts, as a destination
/// chosen in a file dialog may be one.
fn is_folder(uri: &str) -> bool {
    gio::File::for_uri(uri).query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
        == gio::FileType::Directory
}

/// Whether anything, even a broken link, is at `uri`.
pub(super) fn exists(uri: &str) -> bool {
    gio::File::for_uri(uri)
        .query_file_type(gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, gio::Cancellable::NONE)
        != gio::FileType::Unknown
}

/// The URI of `name` in the folder `folder`.
pub(super) fn child_uri(folder: &str, name: &str) -> String {
    gio::File::for_uri(folder).child(name).uri().to_string()
}

/// The path of a folder's `file://` URI as the user reads it.
pub fn display_folder(uri: &str) -> String {
    gio::File::for_uri(uri)
        .path()
        .map_or_else(|| uri.to_owned(), |path| path.display().to_string())
}

/// The year and month folders' names, `2026` and `03`, of `modified` in
/// the local time zone.
fn year_and_month(modified: i64) -> Option<(String, String)> {
    let local = glib::DateTime::from_unix_local(modified).ok()?;
    Some((format!("{:04}", local.year()), format!("{:02}", local.month())))
}

/// The current time in seconds since the Unix epoch.
pub(super) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::time::{Duration, SystemTime};

    use super::super::rules::RuleCondition;
    use super::*;

    fn uri(path: &Path) -> String {
        gio::File::for_path(path).uri().to_string()
    }

    /// Writes `name` in `folder`, last modified `age` ago.
    fn write(folder: &Path, name: &str, age: Duration) {
        let path = folder.join(name);
        fs::write(&path, name).expect("written");
        let file = fs::File::options().write(true).open(&path).expect("opened");
        file.set_modified(SystemTime::now() - age).expect("dated");
    }

    fn rule(source: &Path, conditions: Vec<RuleCondition>, action: RuleAction) -> OrganizerRule {
        OrganizerRule {
            id: "r1".into(),
            name: "Documents".into(),
            enabled: true,
            source_folder: uri(source),
            match_all: true,
            conditions,
            action,
            conflict: ConflictChoice::Skip,
            suggest_on_open: false,
        }
    }

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn a_preview_leaves_out_unfinished_hidden_and_just_changed_files() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let downloads = root.path().join("Downloads");
        let documents = root.path().join("Documents");
        fs::create_dir_all(&downloads).expect("made");
        fs::create_dir_all(&documents).expect("made");
        write(&downloads, "report.pdf", HOUR);
        write(&downloads, "big.pdf.part", HOUR);
        write(&downloads, "setup.pdf.crdownload", HOUR);
        write(&downloads, "x.pdf.tmp", HOUR);
        write(&downloads, ".hidden.pdf", HOUR);
        write(&downloads, "fresh.pdf", Duration::from_secs(1));
        fs::create_dir(downloads.join("folder.pdf")).expect("made");
        let rules = rules_for_folder(
            &[rule(
                &downloads,
                vec![RuleCondition::Extension {
                    extensions: "pdf, part, crdownload, tmp".into(),
                }],
                RuleAction::MoveTo {
                    folder: uri(&documents),
                },
            )],
            &uri(&downloads),
        );

        let preview =
            preview_blocking(&uri(&downloads), &rules, unix_now(), &Cancellation::new()).expect("a preview");

        let names: Vec<&str> = preview
            .actions
            .iter()
            .map(|action| action.name.as_str())
            .collect();
        assert_eq!(names, ["report.pdf"]);
        assert_eq!(preview.unsettled, 4);
        assert_eq!(preview.runnable(), 1);
        let action = &preview.actions[0];
        assert!(action.moves);
        assert!(!action.conflict);
        assert!(same_folder(&action.destination_folder, &uri(&documents)));
    }

    #[test]
    fn a_taken_name_is_a_conflict_that_skip_leaves_out_of_the_run() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let downloads = root.path().join("Downloads");
        let documents = root.path().join("Documents");
        fs::create_dir_all(&downloads).expect("made");
        fs::create_dir_all(&documents).expect("made");
        write(&downloads, "a.pdf", HOUR);
        write(&downloads, "b.pdf", HOUR);
        write(&documents, "a.pdf", HOUR);
        let skip = rule(
            &downloads,
            vec![RuleCondition::Extension {
                extensions: "pdf".into(),
            }],
            RuleAction::CopyTo {
                folder: uri(&documents),
            },
        );
        let keep_both = OrganizerRule {
            conflict: ConflictChoice::KeepBoth,
            ..skip.clone()
        };
        let folder = uri(&downloads);

        let skipping = preview_blocking(
            &folder,
            &rules_for_folder(&[skip], &folder),
            unix_now(),
            &Cancellation::new(),
        )
        .expect("a preview");
        let keeping = preview_blocking(
            &folder,
            &rules_for_folder(&[keep_both], &folder),
            unix_now(),
            &Cancellation::new(),
        )
        .expect("a preview");

        assert_eq!(skipping.actions.len(), 2);
        assert_eq!(skipping.runnable(), 1);
        let conflicts: Vec<bool> = skipping.actions.iter().map(|action| action.conflict).collect();
        let mut names: Vec<(&str, bool)> = skipping
            .actions
            .iter()
            .map(|action| (action.name.as_str(), action.conflict))
            .collect();
        names.sort_unstable();
        assert_eq!(names, [("a.pdf", true), ("b.pdf", false)], "{conflicts:?}");
        assert_eq!(keeping.runnable(), 2);
    }

    #[test]
    fn the_first_matching_rule_wins_and_disabled_or_other_folders_rules_do_not_count() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let downloads = root.path().join("Downloads");
        let pictures = root.path().join("Pictures");
        let other = root.path().join("Other");
        for folder in [&downloads, &pictures, &other] {
            fs::create_dir_all(folder).expect("made");
        }
        write(&downloads, "beach.jpg", HOUR);
        let pictures_rule = OrganizerRule {
            id: "p".into(),
            name: "Pictures".into(),
            ..rule(
                &downloads,
                vec![RuleCondition::Extension {
                    extensions: "jpg".into(),
                }],
                RuleAction::MoveTo {
                    folder: uri(&pictures),
                },
            )
        };
        let disabled = OrganizerRule {
            id: "d".into(),
            enabled: false,
            action: RuleAction::MoveTo { folder: uri(&other) },
            ..pictures_rule.clone()
        };
        let elsewhere = OrganizerRule {
            id: "e".into(),
            source_folder: uri(&other),
            action: RuleAction::MoveTo {
                folder: uri(&downloads),
            },
            ..pictures_rule.clone()
        };
        let second = OrganizerRule {
            id: "s".into(),
            name: "Second".into(),
            action: RuleAction::MoveTo { folder: uri(&other) },
            ..pictures_rule.clone()
        };
        let folder = uri(&downloads);
        let rules = rules_for_folder(&[disabled, elsewhere, pictures_rule, second], &folder);

        let preview = preview_blocking(&folder, &rules, unix_now(), &Cancellation::new()).expect("a preview");

        assert_eq!(rules.len(), 2);
        assert_eq!(preview.actions.len(), 1);
        assert_eq!(preview.actions[0].rule_id, "p");
    }

    #[test]
    fn a_date_rule_plans_the_missing_year_and_month_folders() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let camera = root.path().join("Camera");
        fs::create_dir_all(&camera).expect("made");
        write(&camera, "IMG_0001.jpg", HOUR * 24 * 400);
        let date_rule = rule(
            &camera,
            vec![RuleCondition::NameContains { text: "img".into() }],
            RuleAction::MoveToDateSubfolder { folder: uri(&camera) },
        );
        let folder = uri(&camera);

        let preview = preview_blocking(
            &folder,
            &rules_for_folder(&[date_rule], &folder),
            unix_now(),
            &Cancellation::new(),
        )
        .expect("a preview");

        let action = &preview.actions[0];
        assert_eq!(action.new_folders.len(), 2);
        assert!(action.new_folders[1].starts_with(&action.new_folders[0]));
        assert_eq!(action.destination_folder, action.new_folders[1]);
        let month = display_folder(&action.destination_folder);
        let parts: Vec<&str> = month.rsplit('/').take(2).collect();
        assert_eq!(parts[0].len(), 2, "{month}");
        assert_eq!(parts[1].len(), 4, "{month}");
    }

    #[test]
    fn a_missing_destination_is_a_problem_not_an_action() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let downloads = root.path().join("Downloads");
        fs::create_dir_all(&downloads).expect("made");
        write(&downloads, "a.pdf", HOUR);
        let missing = rule(
            &downloads,
            vec![RuleCondition::Extension {
                extensions: "pdf".into(),
            }],
            RuleAction::MoveTo {
                folder: uri(&root.path().join("Gone")),
            },
        );
        let folder = uri(&downloads);

        let preview = preview_blocking(
            &folder,
            &rules_for_folder(&[missing], &folder),
            unix_now(),
            &Cancellation::new(),
        )
        .expect("a preview");

        assert!(preview.actions.is_empty());
        assert_eq!(preview.problems.len(), 1);
        assert!(
            preview.problems[0].contains("is missing"),
            "{:?}",
            preview.problems
        );
    }

    #[test]
    fn only_local_folders_are_organized() {
        let refused = preview_blocking("smb://nas/share", &[], unix_now(), &Cancellation::new());

        assert!(refused.is_err());
    }
}
