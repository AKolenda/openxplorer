// SPDX-License-Identifier: AGPL-3.0-only
//! The file organizer on temporary local folders: a preview, its run
//! through the transfer engine, and the one Undo (and Redo) that reverses
//! the run, date folders included. A taken name is never overwritten.

mod ops_support;

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use ox_core::ops::organizer::{
    preview_folder, run_organizer, ConflictChoice, OrganizerRule, RuleAction, RuleCondition,
};
use ox_core::ops::{reverse, OperationContext, UndoRecord};
use ox_core::transfer::Cancellation;

use ops_support::{block_on, file_uri};

/// Writes `text` to `name` in `folder`, last modified two days ago.
fn write(folder: &Path, name: &str, text: &str) {
    let path = folder.join(name);
    fs::write(&path, text).expect("written");
    let file = fs::File::options().write(true).open(&path).expect("opened");
    file.set_modified(SystemTime::now() - Duration::from_secs(2 * 86_400))
        .expect("dated");
}

/// A rule organizing `source` by `extensions` with `action`.
fn rule(
    id: &str,
    source: &Path,
    extensions: &str,
    action: RuleAction,
    conflict: ConflictChoice,
) -> OrganizerRule {
    OrganizerRule {
        id: id.into(),
        name: format!("Rule {id}"),
        enabled: true,
        source_folder: file_uri(source),
        match_all: true,
        conditions: vec![RuleCondition::Extension {
            extensions: extensions.into(),
        }],
        action,
        conflict,
        suggest_on_open: false,
    }
}

/// The names in `folder`, sorted.
fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .expect("listed")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// Reverses `record` and returns the record that takes the reversal back.
fn reverse_fully(record: &UndoRecord) -> UndoRecord {
    let reversal = block_on(reverse(record, &OperationContext::default(), |_| {})).expect("reversed");
    assert!(reversal.result.errors.is_empty(), "{:?}", reversal.result.errors);
    reversal.inverse.expect("a reversal to take back")
}

/// parity: ORG-001
#[test]
fn a_previewed_run_is_undone_and_redone_as_one_step_with_its_date_folders() {
    let root = tempfile::tempdir().expect("a temporary folder");
    let downloads = root.path().join("Downloads");
    let documents = root.path().join("Documents");
    let photos = root.path().join("Photos");
    for folder in [&downloads, &documents, &photos] {
        fs::create_dir_all(folder).expect("made");
    }
    write(&downloads, "report.pdf", "report");
    write(&downloads, "taken.pdf", "the new one");
    write(&documents, "taken.pdf", "the old one");
    write(&downloads, "beach.jpg", "beach");
    write(&downloads, "notes.txt", "notes");
    write(&downloads, "movie.mkv.part", "half a movie");
    let rules = vec![
        rule(
            "documents",
            &downloads,
            "pdf",
            RuleAction::MoveTo {
                folder: file_uri(&documents),
            },
            ConflictChoice::Skip,
        ),
        rule(
            "photos",
            &downloads,
            "jpg",
            RuleAction::MoveToDateSubfolder {
                folder: file_uri(&photos),
            },
            ConflictChoice::Skip,
        ),
    ];

    let preview =
        block_on(preview_folder(&file_uri(&downloads), rules, &Cancellation::new())).expect("a preview");

    assert_eq!(preview.actions.len(), 3);
    assert_eq!(preview.runnable(), 2, "the taken name is skipped");
    assert_eq!(preview.unsettled, 1, "the unfinished download is left out");
    let outcome = block_on(run_organizer(&preview, &OperationContext::default(), |_| {})).expect("a run");
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(outcome.result.done.len(), 2);
    assert_eq!(names(&downloads), ["movie.mkv.part", "notes.txt", "taken.pdf"]);
    assert_eq!(names(&documents), ["report.pdf", "taken.pdf"]);
    assert_eq!(
        fs::read_to_string(documents.join("taken.pdf")).expect("read"),
        "the old one",
        "Skip never overwrites"
    );
    let years = names(&photos);
    assert_eq!(years.len(), 1);
    let year = photos.join(&years[0]);
    let months = names(&year);
    assert_eq!(names(&year.join(&months[0])), ["beach.jpg"]);

    let record = outcome.undo.expect("one undoable record");
    assert_eq!(record.undo_label(), "Undo Move");
    let redo = reverse_fully(&record);

    assert_eq!(
        names(&downloads),
        [
            "beach.jpg",
            "movie.mkv.part",
            "notes.txt",
            "report.pdf",
            "taken.pdf"
        ]
    );
    assert_eq!(names(&documents), ["taken.pdf"]);
    assert!(names(&photos).is_empty(), "Undo removes the date folders it made");

    let undo_again = reverse_fully(&redo);

    assert_eq!(names(&downloads), ["movie.mkv.part", "notes.txt", "taken.pdf"]);
    assert_eq!(names(&year.join(&months[0])), ["beach.jpg"]);
    assert_eq!(names(&documents), ["report.pdf", "taken.pdf"]);
    reverse_fully(&undo_again);
    assert!(names(&photos).is_empty());
}

/// parity: ORG-001
#[test]
fn keep_both_copies_beside_a_taken_name_and_never_replaces_it() {
    let root = tempfile::tempdir().expect("a temporary folder");
    let downloads = root.path().join("Downloads");
    let backup = root.path().join("Backup");
    fs::create_dir_all(&downloads).expect("made");
    fs::create_dir_all(&backup).expect("made");
    write(&downloads, "plan.txt", "new plan");
    write(&backup, "plan.txt", "old plan");
    let rules = vec![rule(
        "backup",
        &downloads,
        "txt",
        RuleAction::CopyTo {
            folder: file_uri(&backup),
        },
        ConflictChoice::KeepBoth,
    )];

    let preview =
        block_on(preview_folder(&file_uri(&downloads), rules, &Cancellation::new())).expect("a preview");
    let outcome = block_on(run_organizer(&preview, &OperationContext::default(), |_| {})).expect("a run");

    assert!(preview.actions[0].conflict);
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(
        fs::read_to_string(backup.join("plan.txt")).expect("read"),
        "old plan"
    );
    assert_eq!(names(&backup).len(), 2, "{:?}", names(&backup));
    assert_eq!(names(&downloads), ["plan.txt"], "a copy keeps its source");
    assert!(matches!(outcome.undo, Some(UndoRecord::Copy { .. })));
}

/// parity: ORG-001
#[test]
fn a_file_changed_after_the_preview_is_left_where_it_is() {
    let root = tempfile::tempdir().expect("a temporary folder");
    let downloads = root.path().join("Downloads");
    let documents = root.path().join("Documents");
    fs::create_dir_all(&downloads).expect("made");
    fs::create_dir_all(&documents).expect("made");
    write(&downloads, "a.pdf", "first");
    let rules = vec![rule(
        "documents",
        &downloads,
        "pdf",
        RuleAction::MoveTo {
            folder: file_uri(&documents),
        },
        ConflictChoice::Skip,
    )];
    let preview =
        block_on(preview_folder(&file_uri(&downloads), rules, &Cancellation::new())).expect("a preview");
    write(&downloads, "a.pdf", "changed meanwhile");

    let outcome = block_on(run_organizer(&preview, &OperationContext::default(), |_| {})).expect("a run");

    assert_eq!(outcome.result.errors.len(), 1, "{:?}", outcome.result.errors);
    assert!(outcome.undo.is_none());
    assert_eq!(names(&downloads), ["a.pdf"]);
    assert!(names(&documents).is_empty());
}
