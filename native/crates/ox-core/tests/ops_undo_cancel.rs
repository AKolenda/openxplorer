// SPDX-License-Identifier: AGPL-3.0-only
//! Cancel while an Undo or a Redo runs: what it did can be taken back,
//! and what it did not do stays the next step, so nothing is lost and no
//! older operation is undone in its place (OPS-029, OPS-031). And Undo of
//! operations that sent several files from one place to the Recycle Bin, each
//! of which brings back its very own. On temporary local files and the test run's private Recycle Bin.

mod ops_support;
#[path = "ops_support/private_trash.rs"]
mod private_trash;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gio::prelude::*;
use ox_core::ops::{
    items_still_there, rename_batch, reverse, run_resolved_transfer, run_transfer, scan_name_conflicts,
    BatchItem, BatchRename, FailureAsker, JournalDirection, JournalEntry, OperationContext, Resolution,
    Reversal, TransferRequest, UndoJournal, UndoRecord,
};
use ox_core::transfer::{Cancellation, ConflictPolicy, FailedItem, FailureAnswer, TransferMode};

use ops_support::{block_on, file_uri};
use private_trash::require_private_trash;

/// Two folders of one test, and a journal of what is done in them.
struct Files {
    temp: tempfile::TempDir,
    journal: UndoJournal,
    /// Whether each Undo and Redo comes in a second of its own.
    slowly: bool,
}

impl Files {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        for folder in ["from", "to"] {
            fs::create_dir(temp.path().join(folder)).unwrap();
        }
        Self {
            temp,
            journal: UndoJournal::new(),
            slowly: false,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn write(&self, name: &str, contents: &str) {
        fs::write(self.path(name), contents).unwrap();
    }

    /// Every file of both folders, by its name, with what it holds.
    fn now(&self) -> BTreeMap<String, String> {
        let mut files = BTreeMap::new();
        for folder in ["from", "to"] {
            for entry in fs::read_dir(self.path(folder)).unwrap() {
                let entry = entry.unwrap();
                let name = format!("{folder}/{}", entry.file_name().to_string_lossy());
                files.insert(name, fs::read_to_string(entry.path()).unwrap());
            }
        }
        files
    }

    /// Runs `mode` over `names` of `from`, into `to`, and records it.
    fn transfer(&mut self, mode: TransferMode, names: &[&str]) {
        let request = TransferRequest {
            mode,
            uris: self.uris("from", names),
            destination_folder: (mode != TransferMode::Trash).then(|| file_uri(&self.path("to"))),
            policy: ConflictPolicy::Skip,
        };
        let outcome = block_on(run_transfer(&request, &OperationContext::default(), |_| {})).unwrap();
        assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
        self.journal.record(outcome.undo.expect("an undoable operation"));
    }

    /// Runs `mode` over `names`, replacing their namesakes in `to`.
    fn replace(&mut self, mode: TransferMode, names: &[&str]) {
        let uris = self.uris("from", names);
        let to = file_uri(&self.path("to"));
        let scan = block_on(scan_name_conflicts(mode, &uris, &to, &Cancellation::new())).unwrap();
        let answers = vec![Resolution::Replace; scan.conflicts.len()];
        let context = OperationContext::default();
        let outcome = block_on(run_resolved_transfer(&scan, &answers, &context, |_| {})).unwrap();
        assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
        self.journal.record(outcome.undo.expect("an undoable operation"));
    }

    fn uris(&self, folder: &str, names: &[&str]) -> Vec<String> {
        names
            .iter()
            .map(|name| file_uri(&self.path(folder).join(name)))
            .collect()
    }

    /// Walks the journal as the window does; the questions are answered
    /// Cancel, and their items returned.
    fn walk(&mut self, direction: JournalDirection) -> (Vec<String>, bool) {
        if self.slowly {
            // The Recycle Bin keeps whole seconds: two items deleted from
            // one place get different dates, as they do when a user acts.
            std::thread::sleep(std::time::Duration::from_millis(1100));
        }
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        let context = OperationContext {
            item_failure: Some(FailureAsker::new(move |item: &FailedItem| {
                log.lock().unwrap().push(item.name.clone());
                FailureAnswer::Cancel
            })),
            ..OperationContext::default()
        };
        let step = self.journal.take(direction).expect("a step");
        let reversal: Reversal = block_on(reverse(&step.record, &context, |_| {})).unwrap();
        let is_cancelled = reversal.result.cancelled;
        if let Some(record) = reversal.remaining {
            self.journal.put_back(direction, JournalEntry { record, ..step });
        }
        self.journal
            .record_reversal(direction, step.operation, reversal.inverse);
        let asked = asked.lock().unwrap().clone();
        (asked, is_cancelled)
    }

    /// Walks the journal, with no question asked.
    fn walk_fully(&mut self, direction: JournalDirection) {
        let (asked, cancelled) = self.walk(direction);
        assert!(asked.is_empty() && !cancelled, "asked about {asked:?}");
    }

    /// Has the next step know no more of the files it replaced than a drive
    /// says that does not tell its files apart.
    fn forget_which_files_were_replaced(&mut self) {
        let mut step = self.journal.take(JournalDirection::Undo).expect("a step");
        let UndoRecord::Replace { replaced_files, .. } = &mut step.record else {
            panic!("a Replace: {:?}", step.record);
        };
        *replaced_files = ox_core::transfer::TrashedFiles::default();
        self.journal.put_back(JournalDirection::Undo, step);
    }

    fn labels(&self) -> [Option<String>; 2] {
        [JournalDirection::Undo, JournalDirection::Redo].map(|direction| self.journal.label(direction))
    }
}

/// Whether the drive of the test tells files apart, so that the very file is
/// found in the Recycle Bin. An overlay, as in a container, does not: there
/// Undo takes the newest one from the place, by whole seconds.
fn tells_files_apart() -> bool {
    let mut files = Files::new();
    files.write("from/a.txt", "a");
    files.transfer(TransferMode::Trash, &["a.txt"]);
    let step = files.journal.take(JournalDirection::Undo).expect("a step");
    let UndoRecord::Trash { files, .. } = step.record else {
        panic!("a delete: {:?}", step.record);
    };
    let is_told = files != ox_core::transfer::TrashedFiles::default();
    if !is_told {
        eprintln!("skipped: this drive does not tell its files apart");
    }
    is_told
}

/// One operation cancelled halfway through its Undo.
struct Case {
    name: &'static str,
    run: fn(&mut Files),
    /// The item the Undo cannot find, hidden until the user cancelled.
    hidden: &'static str,
}

const NAMES: [&str; 3] = ["a.txt", "b.txt", "c.txt"];

fn fill(files: &Files, folder: &str, contents: &str) {
    for name in NAMES {
        files.write(&format!("{folder}/{name}"), &format!("{contents} {name}"));
    }
}

fn hide(path: &Path) -> impl FnOnce() + '_ {
    let aside = path.with_extension("aside");
    let aside = path
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(aside.file_name().unwrap());
    fs::rename(path, &aside).unwrap();
    move || fs::rename(&aside, path).unwrap()
}

/// Cancel at an item that cannot be found, in the middle of an Undo and
/// then of its Redo: the rest stays the next step, the part done can be
/// taken back, and walking the journal to its ends gives exactly the files
/// from before and after the operation.
///
/// parity: OPS-029, OPS-031
#[test]
fn cancel_keeps_the_rest_of_an_undo_and_of_a_redo() {
    require_private_trash();
    let cases = [
        Case {
            name: "copy",
            run: |files| files.transfer(TransferMode::Copy, &NAMES),
            hidden: "to/b.txt",
        },
        Case {
            name: "move",
            run: |files| files.transfer(TransferMode::Move, &NAMES),
            hidden: "to/b.txt",
        },
        Case {
            name: "copy that replaced files",
            run: |files| {
                fill(files, "to", "old");
                files.replace(TransferMode::Copy, &NAMES);
            },
            hidden: "to/b.txt",
        },
        Case {
            name: "move that replaced files",
            run: |files| {
                fill(files, "to", "old");
                files.replace(TransferMode::Move, &NAMES);
            },
            hidden: "to/b.txt",
        },
    ];
    let is_told = tells_files_apart();
    for case in cases {
        let name = case.name;
        if name.contains("replaced") && !is_told {
            continue;
        }
        let mut files = Files::new();
        fill(&files, "from", "new");
        files.write("from/older.txt", "older");
        files.transfer(TransferMode::Copy, &["older.txt"]);
        files.slowly = name == "copy that replaced files";
        (case.run)(&mut files);
        let after = files.now();
        // What was there before: the replaced files are the "old" ones.
        let mut before: BTreeMap<String, String> = NAMES
            .iter()
            .map(|name| (format!("from/{name}"), format!("new {name}")))
            .collect();
        before.extend([
            ("from/older.txt".to_owned(), "older".to_owned()),
            ("to/older.txt".to_owned(), "older".to_owned()),
        ]);
        if name.contains("replaced") {
            before.extend(
                NAMES
                    .iter()
                    .map(|name| (format!("to/{name}"), format!("old {name}"))),
            );
        }

        let hidden = files.path(case.hidden);
        let show_again = hide(&hidden);
        let (asked, cancelled) = files.walk(JournalDirection::Undo);
        assert_eq!(asked, ["b.txt"], "{name}");
        assert!(cancelled, "{name}");
        show_again();
        let halfway = files.now();
        assert!(halfway != after && halfway != before, "{name}: {halfway:?}");
        assert!(
            files.path("to/older.txt").exists(),
            "{name}: the older step waits"
        );
        let [undo, redo] = files.labels();
        assert!(undo.is_some() && redo.is_some(), "{name}: both ways are open");

        // The part done is taken back, then done again.
        files.walk_fully(JournalDirection::Redo);
        assert_eq!(files.now(), after, "{name}: Redo of the part");
        files.walk_fully(JournalDirection::Undo);
        assert_eq!(files.now(), halfway, "{name}: and its Undo");
        // The rest.
        files.walk_fully(JournalDirection::Undo);
        assert_eq!(files.now(), before, "{name}: the rest of the Undo");
        // All of it again, in two steps, and back.
        files.walk_fully(JournalDirection::Redo);
        files.walk_fully(JournalDirection::Redo);
        assert_eq!(files.now(), after, "{name}: Redo of both parts");
        files.walk_fully(JournalDirection::Undo);
        files.walk_fully(JournalDirection::Undo);
        assert_eq!(files.now(), before, "{name}: Undo of both parts");
        // Only now the older copy.
        files.walk_fully(JournalDirection::Undo);
        assert!(!files.path("to/older.txt").exists(), "{name}: the older copy");
        assert!(files.journal.is_empty(), "{name}");
    }
}

/// Cancel at the first item leaves the whole step, and nothing to redo.
///
/// parity: OPS-029
#[test]
fn cancel_before_anything_came_back_keeps_the_whole_step() {
    let mut files = Files::new();
    files.write("from/a.txt", "a");
    files.transfer(TransferMode::Move, &["a.txt"]);
    let whole = files.journal.clone();
    let moved = files.path("to/a.txt");
    let show_again = hide(&moved);

    files.walk(JournalDirection::Undo);
    show_again();
    assert_eq!(files.journal, whole);
    files.walk_fully(JournalDirection::Undo);

    assert!(files.path("from/a.txt").exists());
}

/// Cancel in a Redo: a batch rename and a delete, both walked back first.
///
/// parity: OPS-031
#[test]
fn cancel_keeps_the_rest_of_a_redo() {
    require_private_trash();
    let mut files = Files::new();
    fill(&files, "from", "new");
    let before = files.now();
    let batch = BatchRename {
        items: NAMES
            .map(|name| BatchItem {
                uri: file_uri(&files.path("from").join(name)),
                name: name.to_owned(),
                is_dir: false,
            })
            .to_vec(),
        pattern: "Trip #".to_owned(),
        first_number: 1,
    };
    let renamed = block_on(rename_batch(&batch, &OperationContext::default())).unwrap();
    files.journal.record(renamed.undo.unwrap());
    let after = files.now();
    files.walk_fully(JournalDirection::Undo);
    let missing = files.path("from/b.txt");
    let show_again = hide(&missing);
    let (_, cancelled) = files.walk(JournalDirection::Redo);
    assert!(cancelled);
    show_again();
    assert_eq!(
        files.labels().map(|label| label.unwrap()),
        ["Undo Rename", "Redo Rename"]
    );
    files.walk_fully(JournalDirection::Redo);
    assert_eq!(files.now(), after, "the rest of the Redo");
    files.walk_fully(JournalDirection::Undo);
    files.walk_fully(JournalDirection::Undo);
    assert_eq!(files.now(), before);

    let mut files = Files::new();
    fill(&files, "from", "new");
    files.transfer(TransferMode::Trash, &NAMES);
    files.walk_fully(JournalDirection::Undo);
    let missing = files.path("from/b.txt");
    let show_again = hide(&missing);
    let (_, cancelled) = files.walk(JournalDirection::Redo);
    assert!(cancelled);
    show_again();
    files.walk_fully(JournalDirection::Redo);
    assert_eq!(files.now(), BTreeMap::new(), "all are deleted again");
    files.walk_fully(JournalDirection::Undo);
    files.walk_fully(JournalDirection::Undo);
    assert_eq!(files.now(), before);
}

/// Cancel while the replaced files come back from the Recycle Bin, as when
/// something else took a name meanwhile: nothing is overwritten, and the
/// next Undo brings back the old file, not the copy that replaced it, which
/// went to the Recycle Bin from the same place later.
///
/// parity: OPS-028, OPS-029
#[test]
fn cancel_while_replaced_files_come_back_keeps_the_others() {
    require_private_trash();
    // Also on a drive that does not tell its files apart.
    for is_told in [tells_files_apart(), false] {
        let mut files = Files::new();
        fill(&files, "from", "new");
        fill(&files, "to", "old");
        files.replace(TransferMode::Copy, &NAMES);
        if !is_told {
            files.forget_which_files_were_replaced();
            files.slowly = true;
        }
        let step = files.journal.take(JournalDirection::Undo).unwrap();
        let UndoRecord::Replace { steps, .. } = step.record.clone() else {
            panic!("a Replace: {:?}", step.record);
        };
        // The copy of b.txt went away and another file has its name: Undo does
        // not take that one for the copy, and cannot put the old one there.
        let copies = files.uris("to", &["a.txt", "c.txt"]);
        let steps = steps
            .into_iter()
            .map(|step| match step {
                UndoRecord::Copy { .. } => UndoRecord::Copy {
                    copies: copies.clone(),
                },
                other => other,
            })
            .collect();
        let UndoRecord::Replace {
            operation,
            replaced,
            replaced_files,
            replaced_since,
            overwritten,
            ..
        } = step.record.clone()
        else {
            unreachable!();
        };
        let record = UndoRecord::Replace {
            operation,
            steps,
            replaced,
            replaced_files,
            replaced_since,
            overwritten,
        };
        files
            .journal
            .put_back(JournalDirection::Undo, JournalEntry { record, ..step });
        files.write("to/b.txt", "someone else's");

        let (asked, cancelled) = files.walk(JournalDirection::Undo);
        assert_eq!((asked, cancelled), (vec!["b.txt".to_owned()], true));
        assert_eq!(files.now()["to/b.txt"], "someone else's", "never overwritten");
        fs::remove_file(files.path("to/b.txt")).unwrap();
        files.walk_fully(JournalDirection::Undo);

        for name in NAMES {
            assert_eq!(files.now()[&format!("to/{name}")], format!("old {name}"));
        }
    }
}

/// Only an item that is gone for certain is left out of the question about
/// a permanent delete, also among many of one folder.
///
/// parity: OPS-029
#[test]
fn an_item_that_is_gone_is_not_asked_about() {
    let files = Files::new();
    let mut uris = Vec::new();
    for number in 0..30 {
        let name = format!("to/{number}.txt");
        files.write(&name, "copy");
        uris.push(file_uri(&files.path(&name)));
    }
    fs::remove_file(files.path("to/7.txt")).unwrap();
    std::os::unix::fs::symlink("nowhere", files.path("to/link")).unwrap();
    uris.push(file_uri(&files.path("to/link")));
    uris.push(file_uri(&files.path("missing/a.txt")));
    // Not mounted, so nothing is known of it.
    uris.push("smb://studio-nas/Shared/a.txt".to_owned());

    let there = block_on(items_still_there(uris.clone()));

    uris.retain(|uri| !uri.ends_with("/to/7.txt") && !uri.contains("/missing/"));
    assert_eq!(there, uris);
}

/// A change nothing can take back reverses nothing, whatever is done with it.
///
/// parity: OPS-029
#[test]
fn a_change_nothing_can_take_back_reverses_nothing() {
    let record = UndoRecord::Final {
        change: ox_core::ops::FinalChange::Deleted,
    };
    let reversal = block_on(reverse(&record, &OperationContext::default(), |_| {})).unwrap();
    assert_eq!(reversal, Reversal::default());
    assert!(record.locations().is_empty());
}

/// Cancel at "Move by copying?" ends the Undo of a move to another drive
/// and leaves all of it: the items stay there, and are asked about again.
///
/// parity: OPS-029, XFER-011
#[test]
fn cancel_at_move_by_copying_keeps_the_step() {
    use std::os::unix::fs::MetadataExt;

    let mut files = Files::new();
    let drive = match tempfile::tempdir_in("/dev/shm") {
        Ok(drive)
            if drive.path().metadata().unwrap().dev() != files.temp.path().metadata().unwrap().dev() =>
        {
            drive
        }
        _ => {
            eprintln!("skipped: /dev/shm is missing, read-only or on the same file system as TMPDIR");
            return;
        }
    };
    let items = ["a.txt", "b.txt"].map(|name| {
        fs::write(drive.path().join(name), name).unwrap();
        ox_core::ops::MovedItem {
            original_uri: file_uri(&files.path("from").join(name)),
            moved_uri: file_uri(&drive.path().join(name)),
        }
    });
    files.journal.record(UndoRecord::Move {
        items: items.to_vec(),
    });
    let whole = files.journal.clone();
    let answering = |agrees: bool| OperationContext {
        move_by_copying: Some(ox_core::ops::MoveByCopyingAsker::new(move |_| agrees)),
        ..OperationContext::default()
    };

    let step = files.journal.take(JournalDirection::Undo).unwrap();
    let refused = block_on(reverse(&step.record, &answering(false), |_| {})).unwrap();
    assert_eq!(refused.inverse, None);
    assert_eq!(refused.remaining.as_ref(), Some(&step.record));
    files.journal.put_back(JournalDirection::Undo, step);
    assert_eq!(files.journal, whole);

    let step = files.journal.take(JournalDirection::Undo).unwrap();
    let agreed = block_on(reverse(&step.record, &answering(true), |_| {})).unwrap();
    assert_eq!(agreed.remaining, None, "{:?}", agreed.result);
    assert_eq!(files.now().len(), 2);
}

/// Deletes `path` for good from the Recycle Bin, the item that holds
/// `contents`, as another program would.
fn purge(path: &Path, contents: &str) {
    // The backend may list an item a moment after it went there.
    for _ in 0..100 {
        let items = block_on(ox_core::ops::list_recycle_bin(&Cancellation::new())).unwrap();
        let item = items
            .iter()
            .filter(|item| item.original_path.as_deref() == Some(path))
            .map(|item| gio::File::for_uri(&item.uri))
            .find(|item| {
                let read = item.load_contents(gio::Cancellable::NONE);
                read.is_ok_and(|read| read.0.as_ref() == contents.as_bytes())
            });
        if let Some(item) = item {
            item.delete(gio::Cancellable::NONE).unwrap();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("“{contents}” is not in the Recycle Bin");
}

/// Undo of each of several deletes from one place brings back the files that
/// delete took, whatever else went to the Recycle Bin from there before or
/// after it, also a new file whose creation was undone, and again after
/// Redo.
///
/// parity: OPS-029, OPS-031
#[test]
fn undo_of_a_delete_brings_back_the_very_file() {
    require_private_trash();
    if !tells_files_apart() {
        return;
    }
    for slowly in [false, true] {
        let mut files = Files::new();
        files.slowly = slowly;
        let mut states = Vec::new();
        for (contents, is_deleted) in [("first", true), ("second", false)] {
            for name in ["a.txt", "b.txt"] {
                files.write(&format!("from/{name}"), &format!("{contents} {name}"));
            }
            states.push(files.now());
            if is_deleted {
                files.transfer(TransferMode::Trash, &["a.txt", "b.txt"]);
            } else {
                // New files, whose Undo sends them to the Recycle Bin too.
                files.journal.record(UndoRecord::Copy {
                    copies: files.uris("from", &["a.txt", "b.txt"]),
                });
            }
        }
        for _ in 0..2 {
            files.walk_fully(JournalDirection::Undo);
            assert_eq!(files.now(), BTreeMap::new());
            files.walk_fully(JournalDirection::Undo);
            assert_eq!(files.now(), states[0], "slowly: {slowly}");
            files.walk_fully(JournalDirection::Redo);
            assert_eq!(files.now(), BTreeMap::new());
            files.walk_fully(JournalDirection::Redo);
            assert_eq!(files.now(), states[1], "slowly: {slowly}");
        }
    }
}

/// Undo of a delete brings back links too, also a relative one, which leads
/// nowhere from inside the Recycle Bin, and one whose target is gone. What
/// they lead to stays where it is.
///
/// parity: OPS-029, OPS-031
#[test]
fn undo_of_a_delete_brings_back_links() {
    require_private_trash();
    let mut files = Files::new();
    files.write("to/real.txt", "real");
    let links = [
        ("relative", "../to/real.txt"),
        ("broken", "gone.txt"),
        ("folder", ".."),
    ];
    for (name, target) in links {
        std::os::unix::fs::symlink(target, files.path("from").join(name)).unwrap();
    }
    files.transfer(TransferMode::Trash, &links.map(|(name, _)| name));

    for _ in 0..2 {
        assert_eq!(fs::read_dir(files.path("from")).unwrap().count(), 0);
        files.walk_fully(JournalDirection::Undo);
        for (name, target) in links {
            let link = files.path("from").join(name);
            assert_eq!(fs::read_link(link).unwrap(), Path::new(target), "{name}");
        }
        files.walk_fully(JournalDirection::Redo);
    }
    assert_eq!(fs::read_to_string(files.path("to/real.txt")).unwrap(), "real");
}

/// A deleted file that is no longer in the Recycle Bin is said to be gone:
/// another one from its place stays there, and the other files of the delete
/// come back.
///
/// parity: OPS-029
#[test]
fn undo_never_takes_another_file_for_one_that_is_gone() {
    require_private_trash();
    if !tells_files_apart() {
        return;
    }
    let mut files = Files::new();
    files.write("from/a.txt", "deleted");
    files.write("from/b.txt", "deleted b");
    files.transfer(TransferMode::Trash, &["a.txt", "b.txt"]);
    let step = files.journal.clone();
    files.write("from/a.txt", "newer");
    files.transfer(TransferMode::Trash, &["a.txt"]);
    purge(&files.path("from/a.txt"), "deleted");
    files.journal = step;

    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    let context = OperationContext {
        item_failure: Some(FailureAsker::new(move |item: &FailedItem| {
            log.lock().unwrap().push((item.name.clone(), item.error.clone()));
            FailureAnswer::Skip
        })),
        ..OperationContext::default()
    };
    let record = files.journal.take(JournalDirection::Undo).unwrap().record;
    let undone = block_on(reverse(&record, &context, |_| {})).unwrap();

    assert_eq!(
        *asked.lock().unwrap(),
        [(
            "a.txt".to_owned(),
            "It is no longer in the Recycle Bin.".to_owned()
        )]
    );
    assert_eq!(undone.result.done.len(), 1);
    assert_eq!(
        files.now(),
        BTreeMap::from([("from/b.txt".to_owned(), "deleted b".to_owned())])
    );
    // The newer one is still there.
    purge(&files.path("from/a.txt"), "newer");
}

/// Two copies in a row that replaced the file of one name: each Undo brings
/// back the one its copy replaced, and Redo and Undo go through both again.
///
/// parity: OPS-028, OPS-029, OPS-031
#[test]
fn undo_of_two_replaces_brings_back_each_ones_file() {
    require_private_trash();
    if !tells_files_apart() {
        return;
    }
    for slowly in [false, true] {
        let mut files = Files::new();
        files.slowly = slowly;
        files.write("to/a.txt", "old");
        files.write("from/a.txt", "one");
        files.replace(TransferMode::Copy, &["a.txt"]);
        files.write("from/a.txt", "two");
        files.replace(TransferMode::Copy, &["a.txt"]);

        for _ in 0..2 {
            for (direction, contents) in [
                (JournalDirection::Undo, "one"),
                (JournalDirection::Undo, "old"),
                (JournalDirection::Redo, "one"),
                (JournalDirection::Redo, "two"),
            ] {
                files.walk_fully(direction);
                assert_eq!(
                    files.now()["to/a.txt"],
                    contents,
                    "{direction:?}, slowly: {slowly}"
                );
            }
        }
    }
}

/// Undo of a Replace brings back the file it replaced, not another one
/// deleted from the same place in the same second: the Recycle Bin keeps
/// whole seconds, so their dates do not tell them apart.
///
/// parity: OPS-028, OPS-029
#[test]
fn undo_of_a_replace_never_brings_back_a_file_deleted_a_moment_before() {
    require_private_trash();
    if !tells_files_apart() {
        return;
    }
    for mode in [TransferMode::Copy, TransferMode::Move] {
        for round in 0..20 {
            let mut files = Files::new();
            files.write("to/a.txt", "deleted before");
            let request = TransferRequest {
                mode: TransferMode::Trash,
                uris: files.uris("to", &["a.txt"]),
                destination_folder: None,
                policy: ConflictPolicy::Skip,
            };
            block_on(run_transfer(&request, &OperationContext::default(), |_| {})).unwrap();
            files.write("to/a.txt", "replaced");
            files.write("from/a.txt", "new");
            files.replace(mode, &["a.txt"]);

            files.walk_fully(JournalDirection::Undo);
            assert_eq!(files.now()["to/a.txt"], "replaced", "{mode:?}, round {round}");
            files.walk_fully(JournalDirection::Redo);
            assert_eq!(files.now()["to/a.txt"], "new", "{mode:?}, round {round}");
            files.walk_fully(JournalDirection::Undo);
            assert_eq!(files.now()["to/a.txt"], "replaced", "{mode:?}, round {round}");
        }
    }
}

/// On a drive that does not tell its files apart, as FAT or an overlay,
/// Undo of a Replace is cancelled halfway: some copies went to the Recycle
/// Bin from the places of the old files. The next Undo still brings back the
/// old files, not those copies.
///
/// parity: OPS-028, OPS-029
#[test]
fn the_rest_of_a_cancelled_undo_never_takes_a_copy_for_the_file_it_replaced() {
    require_private_trash();
    for mode in [TransferMode::Copy, TransferMode::Move] {
        let mut files = Files::new();
        fill(&files, "from", "new");
        fill(&files, "to", "old");
        files.replace(mode, &NAMES);
        files.forget_which_files_were_replaced();
        // Whole seconds: the copies go there later than the old files.
        files.slowly = true;

        let hidden = files.path("to/b.txt");
        let show_again = hide(&hidden);
        let (asked, cancelled) = files.walk(JournalDirection::Undo);
        assert_eq!((asked, cancelled), (vec!["b.txt".to_owned()], true), "{mode:?}");
        show_again();
        files.walk_fully(JournalDirection::Undo);
        for name in NAMES {
            assert_eq!(
                files.now()[&format!("to/{name}")],
                format!("old {name}"),
                "{mode:?}"
            );
        }
    }
}
