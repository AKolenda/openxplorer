// SPDX-License-Identifier: AGPL-3.0-only
//! Restore from the Recycle Bin onto names that are taken again, answered
//! as Windows 11's "Replace or Skip Files" question answers it, on the
//! test run's private Recycle Bin (OPS-041, OPS-026, OPS-028).
//!
//! The tests share one Recycle Bin, so they run one at a time.

mod ops_support;
#[path = "ops_support/private_trash.rs"]
mod private_trash;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use ox_core::ops::{
    delete_from_recycle_bin, empty_recycle_bin, found_in_recycle_bin, list_recycle_bin,
    restore_answered_items, restore_free_items, restore_questions, restores_into_one_folder, reverse,
    run_transfer, scan_restore_conflicts, shown_in_recycle_bin, ConflictScan, FailureAsker, OperationContext,
    PlannedKind, RecycledItem, ReplacedFiles, Resolution, RestoreSoFar, TransferOutcome, TransferRequest,
    UndoRecord,
};
use ox_core::transfer::{
    Cancellation, ConflictPolicy, FailedItem, FailureAnswer, TransferError, TransferMode,
};

use ops_support::{block_on, file_uri};
use private_trash::require_private_trash;

/// Lets one test at a time use the shared Recycle Bin.
static RECYCLE_BIN: Mutex<()> = Mutex::new(());

fn use_recycle_bin() -> MutexGuard<'static, ()> {
    require_private_trash();
    RECYCLE_BIN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Moves `items` to the Trash.
fn trash(items: &[&Path]) {
    let request = TransferRequest {
        mode: TransferMode::Trash,
        uris: items.iter().map(|path| file_uri(path)).collect(),
        destination_folder: None,
        policy: ConflictPolicy::Skip,
    };
    let outcome =
        block_on(run_transfer(&request, &OperationContext::default(), |_| {})).expect("a Trash request");
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
}

/// Every Recycle Bin item that came from `path`, waiting up to thirty
/// seconds for `count` of them: the backend may list an item late, and a
/// Recycle Bin daemon that is still starting may refuse the first reads.
fn recycled_from(path: &Path, count: usize) -> Vec<RecycledItem> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let listed = block_on(list_recycle_bin(&Cancellation::new()));
        if let Ok(listed) = &listed {
            let items: Vec<RecycledItem> = listed
                .iter()
                .filter(|item| item.original_path.as_deref() == Some(path))
                .cloned()
                .collect();
            if items.len() >= count {
                return items;
            }
        }
        assert!(
            Instant::now() < deadline,
            "{} is not in the Recycle Bin: {:?}",
            path.display(),
            listed.err()
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn scan(uris: &[String]) -> ConflictScan {
    block_on(scan_restore_conflicts(uris, &Cancellation::new())).expect("a plan")
}

/// Restores `scan` with `answers`, as the window does: the free items
/// first, then the answered ones.
fn restore(scan: &ConflictScan, answers: &[Resolution], context: &OperationContext) -> TransferOutcome {
    let so_far = block_on(restore_free_items(scan, RestoreSoFar::new(), context)).expect("the free items");
    block_on(restore_answered_items(scan, answers, so_far, context))
        .expect("the answered items")
        .finish()
}

/// A taken name is a conflict of the plan, named as the original folder
/// names it; Skip leaves the item in the Recycle Bin and the newer file in
/// place, and nothing is reported, as in Windows.
///
/// parity: OPS-041, OPS-026
#[test]
fn skip_leaves_the_item_in_the_recycle_bin_without_a_report() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes.txt");
    let plan = temp.path().join("plan.txt");
    fs::write(&notes, b"trashed").unwrap();
    fs::write(&plan, b"plan").unwrap();
    trash(&[&notes, &plan]);
    fs::write(&notes, b"newer").unwrap();
    let uris = [
        recycled_from(&notes, 1)[0].uri.clone(),
        recycled_from(&plan, 1)[0].uri.clone(),
    ];

    let plan_scan = scan(&uris);
    let outcome = restore(&plan_scan, &[Resolution::Skip], &OperationContext::default());

    assert_eq!(plan_scan.conflicts.len(), 1);
    assert_eq!(plan_scan.conflicts[0].name(), "notes.txt");
    assert_eq!(plan_scan.conflicts[0].existing_uri, file_uri(&notes));
    assert_eq!(plan_scan.destination_folder, file_uri(temp.path()));
    assert!(restores_into_one_folder(&plan_scan));
    assert_eq!(plan_scan.items[1].kind, PlannedKind::Free);
    assert_eq!(fs::read(&notes).unwrap(), b"newer");
    assert_eq!(fs::read(&plan).unwrap(), b"plan");
    assert_eq!(recycled_from(&notes, 1).len(), 1, "the skipped item stays");
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(outcome.result.done.len(), 1, "only the free item");
    assert!(outcome.result.skipped.is_empty(), "nothing to say about Skip");
}

/// Replace moves the newer file to the Recycle Bin and restores the old
/// one; Undo puts the restored file back in the Recycle Bin and brings
/// the replaced one back.
///
/// parity: OPS-041, OPS-028, OPS-029
#[test]
fn replace_keeps_the_replaced_file_in_the_recycle_bin_and_undo_brings_it_back() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes.txt");
    fs::write(&notes, b"trashed").unwrap();
    trash(&[&notes]);
    fs::write(&notes, b"newer").unwrap();
    let uri = recycled_from(&notes, 1)[0].uri.clone();

    let context = OperationContext::default();
    let outcome = restore(&scan(&[uri]), &[Resolution::Replace], &context);

    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(fs::read(&notes).unwrap(), b"trashed");
    assert_eq!(outcome.created, [file_uri(&notes)]);
    assert_eq!(
        recycled_from(&notes, 1).len(),
        1,
        "the newer file is in the Recycle Bin"
    );
    let Some(record @ UndoRecord::Replace { .. }) = outcome.undo else {
        panic!("a Replace record: {:?}", outcome.undo);
    };
    assert_eq!(record.operation(), ox_core::ops::Operation::Restore);

    let reversal = block_on(reverse(&record, &context, |_| {})).expect("Undo runs");
    assert!(reversal.result.errors.is_empty(), "{:?}", reversal.result.errors);
    assert_eq!(fs::read(&notes).unwrap(), b"newer");
    assert_eq!(
        recycled_from(&notes, 1).len(),
        1,
        "the restored file is back in the Recycle Bin"
    );
}

/// Both kept: two items trashed from the same place, restored over a
/// third file of their name, take Windows' numbers in their original
/// folder, never the Recycle Bin's own names for them.
///
/// parity: OPS-041, OPS-028
#[test]
fn keeping_both_numbers_the_restored_items_by_their_original_name() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes.txt");
    for contents in [b"first".as_slice(), b"second".as_slice()] {
        fs::write(&notes, contents).unwrap();
        trash(&[&notes]);
    }
    fs::write(&notes, b"newer").unwrap();
    let uris: Vec<String> = recycled_from(&notes, 2)
        .into_iter()
        .map(|item| item.uri)
        .collect();

    let plan = scan(&uris);
    let outcome = restore(&plan, &[Resolution::KeepBoth; 2], &OperationContext::default());

    assert_eq!(plan.conflicts.len(), 2);
    assert!(plan
        .conflicts
        .iter()
        .all(|conflict| conflict.name() == "notes.txt"));
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(fs::read(&notes).unwrap(), b"newer");
    let mut kept = [
        fs::read(temp.path().join("notes (2).txt")).unwrap(),
        fs::read(temp.path().join("notes (3).txt")).unwrap(),
    ];
    kept.sort();
    assert_eq!(kept, [b"first".to_vec(), b"second".to_vec()]);
    assert_eq!(
        outcome.undo,
        Some(UndoRecord::Restore {
            restored: outcome.created.clone()
        })
    );
}

/// Two items deleted from one place, restored together while the name
/// is free: the first goes back, and the second is asked about as it
/// meets the first, never failing without a question, as in Windows.
/// Keep both numbers it; Replace puts the second in the first one's
/// place and sends the first back to the Recycle Bin; Undo takes back
/// what was restored.
///
/// parity: OPS-041, OPS-028
#[test]
fn two_items_from_one_free_place_ask_about_the_second() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let context = OperationContext::default();
    for answer in [Resolution::KeepBoth, Resolution::Replace] {
        let folder = temp.path().join(format!("{answer:?}"));
        fs::create_dir(&folder).unwrap();
        let notes = folder.join("notes.txt");
        for contents in [b"first".as_slice(), b"second!".as_slice()] {
            fs::write(&notes, contents).unwrap();
            trash(&[&notes]);
        }
        let uris: Vec<String> = recycled_from(&notes, 2)
            .into_iter()
            .map(|item| item.uri)
            .collect();

        let plan = scan(&uris);
        let outcome = restore(&plan, &[answer], &context);

        assert_eq!(plan.items[0].kind, PlannedKind::Free);
        assert_eq!(plan.items[1].kind, PlannedKind::Conflict(0));
        let conflict = &plan.conflicts[0];
        assert_eq!(conflict.name(), "notes.txt");
        assert_eq!(conflict.existing_uri, file_uri(&notes));
        assert_ne!(
            conflict.existing.size, conflict.incoming.size,
            "the first item's facts"
        );
        if answer == Resolution::KeepBoth {
            assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
            let mut both = [
                fs::read(&notes).unwrap(),
                fs::read(folder.join("notes (2).txt")).unwrap(),
            ];
            both.sort();
            assert_eq!(both, [b"first".to_vec(), b"second!".to_vec()]);
        } else {
            assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
            assert_eq!(
                Some(fs::read(&notes).unwrap().len() as u64),
                conflict.incoming.size,
                "the second item"
            );
            assert_eq!(outcome.created, [file_uri(&notes)]);
            assert_eq!(recycled_from(&notes, 1).len(), 1, "the first item went back");
        }
        let Some(record) = outcome.undo else {
            panic!("an Undo record");
        };
        let reversal = block_on(reverse(&record, &context, |_| {})).expect("Undo runs");
        assert!(reversal.result.errors.is_empty(), "{:?}", reversal.result.errors);
        assert_eq!(
            fs::read_dir(&folder).unwrap().count(),
            0,
            "Undo empties {answer:?}"
        );
    }
}

/// The user's steps: in a folder, Twin.txt is created and deleted twice,
/// then both Twin.txt items are restored together from the Recycle Bin.
/// The second is asked about; Replace restores it over the first, which
/// goes back to the Recycle Bin, with no report; Skip leaves the second
/// in the Recycle Bin with no report. Three items answered Replace for
/// all end with the last one restored and the others in the Recycle Bin.
/// Undo leaves the folder as it was before the restore.
///
/// parity: OPS-041, OPS-026, OPS-028
#[test]
fn replace_restores_the_second_twin_over_the_first() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let context = OperationContext::default();
    let cases: [(&str, &[&[u8]], Resolution); 3] = [
        ("Replace", &[b"first", b"second!"], Resolution::Replace),
        ("Skip", &[b"first", b"second!"], Resolution::Skip),
        (
            "ReplaceAll",
            &[b"first", b"second!", b"third!!!"],
            Resolution::Replace,
        ),
    ];
    for (case, contents, answer) in cases {
        let folder = temp.path().join(case);
        fs::create_dir(&folder).unwrap();
        let twin = folder.join("Twin.txt");
        for written in contents {
            fs::write(&twin, written).unwrap();
            trash(&[&twin]);
        }
        let uris: Vec<String> = recycled_from(&twin, contents.len())
            .into_iter()
            .map(|item| item.uri)
            .collect();

        let plan = scan(&uris);
        let answers = vec![answer; plan.conflicts.len()];
        let outcome = restore(&plan, &answers, &context);

        assert_eq!(plan.conflicts.len(), contents.len() - 1, "{case}");
        assert!(
            outcome.result.errors.is_empty(),
            "{case}: {:?}",
            outcome.result.errors
        );
        assert_eq!(plan.items[0].kind, PlannedKind::Free, "{case}");
        let expected = if answer == Resolution::Skip {
            plan.conflicts[0].existing.size
        } else {
            plan.conflicts.last().unwrap().incoming.size
        };
        assert_eq!(Some(fs::read(&twin).unwrap().len() as u64), expected, "{case}");
        assert_eq!(outcome.created, [file_uri(&twin)], "{case}");
        // "1 item(s) restored.": an item sent back is not counted.
        assert_eq!(outcome.result.done.len(), 1, "{case}: {:?}", outcome.result.done);
        assert_eq!(
            recycled_from(&twin, contents.len() - 1).len(),
            contents.len() - 1,
            "{case}: the others are in the Recycle Bin"
        );
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "{case}");

        let Some(record) = outcome.undo else {
            panic!("{case}: an Undo record");
        };
        let reversal = block_on(reverse(&record, &context, |_| {})).expect("Undo runs");
        assert!(reversal.result.errors.is_empty(), "{:?}", reversal.result.errors);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0, "Undo empties {case}");
        assert_eq!(
            recycled_from(&twin, contents.len()).len(),
            contents.len(),
            "{case}"
        );
    }
}

/// Replace never puts a file in place of a folder: the item stays in the
/// Recycle Bin and the report says why.
///
/// parity: OPS-041
#[test]
fn replace_never_puts_a_file_in_place_of_a_folder() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let report = temp.path().join("Report");
    fs::write(&report, b"a file").unwrap();
    trash(&[&report]);
    fs::create_dir(&report).unwrap();
    let uri = recycled_from(&report, 1)[0].uri.clone();

    let plan = scan(&[uri]);
    let outcome = restore(&plan, &[Resolution::Replace], &OperationContext::default());

    assert!(plan.conflicts[0].existing.is_folder);
    assert!(report.is_dir());
    assert_eq!(
        outcome.result.errors,
        [
            "Report: The item named “Report” in its original folder cannot be replaced. \
          It was left in the Recycle Bin."
        ]
    );
    assert_eq!(recycled_from(&report, 1).len(), 1);
}

/// Two items trashed from one place, both answered Replace over a newer
/// file: the second replaces the first, as in Windows, so it is the one
/// restored and the first and the newer file are in the Recycle Bin;
/// Undo takes it back and brings the newer file back.
///
/// parity: OPS-041, OPS-028, OPS-029
#[test]
fn replacing_one_name_twice_restores_the_last_item_and_undo_brings_the_newer_file_back() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes.txt");
    for contents in [b"first".as_slice(), b"second!".as_slice()] {
        fs::write(&notes, contents).unwrap();
        trash(&[&notes]);
    }
    fs::write(&notes, b"newer").unwrap();
    let uris: Vec<String> = recycled_from(&notes, 2)
        .into_iter()
        .map(|item| item.uri)
        .collect();
    // The Recycle Bin dates deletions to the second: Undo tells the newer
    // file from the items trashed before the restore by its later date.
    thread::sleep(Duration::from_millis(1100));

    let context = OperationContext::default();
    let plan = scan(&uris);
    let outcome = restore(&plan, &[Resolution::Replace; 2], &context);

    assert_eq!(plan.conflicts.len(), 2);
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(
        Some(fs::read(&notes).unwrap().len() as u64),
        plan.conflicts[1].incoming.size,
        "the last item answered Replace"
    );
    assert_eq!(outcome.created, [file_uri(&notes)]);
    assert_eq!(
        recycled_from(&notes, 2).len(),
        2,
        "the newer file and the first item"
    );
    let Some(record @ UndoRecord::Replace { .. }) = outcome.undo else {
        panic!("a Replace record: {:?}", outcome.undo);
    };

    let reversal = block_on(reverse(&record, &context, |_| {})).expect("Undo runs");
    assert!(reversal.result.errors.is_empty(), "{:?}", reversal.result.errors);
    assert_eq!(fs::read(&notes).unwrap(), b"newer");
    assert_eq!(
        recycled_from(&notes, 2).len(),
        2,
        "both items are in the Recycle Bin"
    );
}

/// Replace reads the original folder again before it replaces: a file
/// that became a folder while the question showed stays, and the item
/// stays in the Recycle Bin; a name freed meanwhile takes the item.
///
/// parity: OPS-041, OPS-028
#[test]
fn replace_reads_the_original_folder_again_before_replacing() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes.txt");
    let plan_file = temp.path().join("plan.txt");
    fs::write(&notes, b"trashed").unwrap();
    fs::write(&plan_file, b"trashed plan").unwrap();
    trash(&[&notes, &plan_file]);
    fs::write(&notes, b"newer").unwrap();
    fs::write(&plan_file, b"newer plan").unwrap();
    let uris = [
        recycled_from(&notes, 1)[0].uri.clone(),
        recycled_from(&plan_file, 1)[0].uri.clone(),
    ];
    let plan = scan(&uris);
    // While the question shows: notes.txt becomes a folder, plan.txt goes.
    fs::remove_file(&notes).unwrap();
    fs::create_dir(&notes).unwrap();
    fs::write(notes.join("inside.txt"), b"inside").unwrap();
    fs::remove_file(&plan_file).unwrap();

    let outcome = restore(&plan, &[Resolution::Replace; 2], &OperationContext::default());

    assert_eq!(plan.conflicts.len(), 2);
    assert_eq!(fs::read(notes.join("inside.txt")).unwrap(), b"inside");
    assert_eq!(fs::read(&plan_file).unwrap(), b"trashed plan");
    assert_eq!(outcome.created, [file_uri(&plan_file)]);
    assert_eq!(
        outcome.result.errors,
        [
            "notes.txt: The item named “notes.txt” in its original folder cannot be replaced. \
          It was left in the Recycle Bin."
        ]
    );
    assert_eq!(recycled_from(&notes, 1).len(), 1);
    assert_eq!(
        outcome.undo,
        Some(UndoRecord::Restore {
            restored: vec![file_uri(&plan_file)]
        })
    );
}

/// Conflicts in several original folders are asked about folder by
/// folder, each question naming its own folder.
///
/// parity: OPS-041, OPS-026
#[test]
fn conflicts_in_several_folders_are_asked_about_folder_by_folder() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let (first, second) = (temp.path().join("First"), temp.path().join("Second"));
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    let files = [first.join("a.txt"), second.join("b.txt"), first.join("c.txt")];
    for file in &files {
        fs::write(file, b"trashed").unwrap();
    }
    trash(&files.iter().map(PathBuf::as_path).collect::<Vec<_>>());
    for file in &files {
        fs::write(file, b"newer").unwrap();
    }
    let uris: Vec<String> = files
        .iter()
        .map(|file| recycled_from(file, 1)[0].uri.clone())
        .collect();

    let plan = scan(&uris);
    let questions = restore_questions(&plan);

    assert!(!restores_into_one_folder(&plan));
    let asked: Vec<(String, Vec<String>, Vec<usize>)> = questions
        .iter()
        .map(|(question, indices)| {
            let names = question
                .conflicts
                .iter()
                .map(ox_core::ops::NameConflict::name)
                .collect();
            (question.destination_folder.clone(), names, indices.clone())
        })
        .collect();
    assert_eq!(
        asked,
        [
            (
                file_uri(&first),
                vec!["a.txt".to_owned(), "c.txt".to_owned()],
                vec![0, 2]
            ),
            (file_uri(&second), vec!["b.txt".to_owned()], vec![1]),
        ]
    );
    assert_eq!(questions[0].0.items[1].kind, PlannedKind::Conflict(1));
}

/// A cancelled question keeps what was restored and says nothing.
///
/// parity: OPS-041, OPS-023
#[test]
fn cancel_at_the_question_keeps_the_free_items_and_says_nothing() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes.txt");
    let plan = temp.path().join("plan.txt");
    fs::write(&notes, b"trashed").unwrap();
    fs::write(&plan, b"plan").unwrap();
    trash(&[&notes, &plan]);
    fs::write(&notes, b"newer").unwrap();
    let uris = [
        recycled_from(&notes, 1)[0].uri.clone(),
        recycled_from(&plan, 1)[0].uri.clone(),
    ];

    let so_far = block_on(restore_free_items(
        &scan(&uris),
        RestoreSoFar::new(),
        &OperationContext::default(),
    ))
    .unwrap();
    let outcome = so_far.into_outcome();

    assert!(plan.is_file());
    assert_eq!(fs::read(&notes).unwrap(), b"newer");
    assert_eq!(outcome.created, [file_uri(&plan)]);
    assert!(outcome.result.cancelled);
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
}

/// A name another program takes after the restore was planned: the item
/// planned as free finds it taken and waits in the Recycle Bin, without a
/// report, to be asked about; planned again, it is a conflict with that
/// file, as Windows asks "Replace or Skip Files" about it as it meets it,
/// and Skip leaves it in the Recycle Bin without a word.
///
/// parity: OPS-041, OPS-026, OPS-023
#[test]
fn a_name_taken_after_the_plan_is_asked_about_as_a_conflict() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let twin = temp.path().join("Twin.txt");
    fs::write(&twin, b"trashed").unwrap();
    trash(&[&twin]);
    let uris: Vec<String> = recycled_from(&twin, 1).into_iter().map(|item| item.uri).collect();
    let context = OperationContext::default();

    let first = scan(&uris);
    assert!(!first.has_conflicts(), "nothing has the name yet");
    // Another program takes the name before the item is restored.
    fs::write(&twin, b"newer").unwrap();
    let mut so_far = block_on(restore_free_items(&first, RestoreSoFar::new(), &context)).unwrap();
    let taken = so_far.take_taken();
    let again = scan(&taken);
    let so_far = block_on(restore_answered_items(
        &again,
        &[Resolution::Skip],
        so_far,
        &context,
    ))
    .unwrap();
    let outcome = so_far.finish();

    assert_eq!(taken, uris, "the item waits to be asked about");
    assert_eq!(again.conflicts.len(), 1);
    assert_eq!(again.conflicts[0].name(), "Twin.txt");
    assert_eq!(again.conflicts[0].existing_uri, file_uri(&twin));
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert!(outcome.result.done.is_empty());
    assert_eq!(fs::read(&twin).unwrap(), b"newer");
    assert_eq!(recycled_from(&twin, 1).len(), 1, "the skipped item stays");
}

/// Every kind of item comes back exactly as it was, under the name it had
/// byte for byte, in folders that are made again, and leaves nothing in the
/// Trash folder.
///
/// parity: OPS-041
#[test]
fn items_with_unusual_names_and_kinds_are_restored_exactly() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("gone/deeper");
    fs::create_dir_all(&folder).unwrap();
    let names: [&[u8]; 9] = [
        b"plain.txt",
        b"100% a%20b.txt",
        b"caf\xe9.txt",
        b"line\nbreak.txt",
        b"\\first.txt",
        b"`tick.txt",
        b"in\\side.txt",
        b"#hash?.txt",
        b".hidden",
    ];
    let mut items: Vec<PathBuf> = names
        .iter()
        .map(|name| folder.join(OsStr::from_bytes(name)))
        .collect();
    for item in &items {
        fs::write(item, item.as_os_str().as_bytes()).unwrap();
    }
    let (inner, link) = (folder.join("Folder"), folder.join("link"));
    fs::create_dir(&inner).unwrap();
    fs::write(inner.join("inside.txt"), b"inside").unwrap();
    std::os::unix::fs::symlink("nowhere", &link).unwrap();
    items.extend([inner.clone(), link.clone()]);
    trash(&items.iter().map(PathBuf::as_path).collect::<Vec<_>>());
    let uris: Vec<String> = items
        .iter()
        .map(|item| recycled_from(item, 1)[0].uri.clone())
        .collect();
    fs::remove_dir_all(temp.path().join("gone")).unwrap();

    let plan = scan(&uris);
    let outcome = restore(&plan, &[], &OperationContext::default());

    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(outcome.result.done, uris);
    let created: Vec<String> = items.iter().map(|item| file_uri(item)).collect();
    assert_eq!(outcome.created, created);
    for item in &items[..names.len()] {
        assert_eq!(fs::read(item).unwrap(), item.as_os_str().as_bytes());
    }
    assert_eq!(fs::read(inner.join("inside.txt")).unwrap(), b"inside");
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("nowhere"));
    let trash = glib::user_data_dir().join("Trash");
    for name in items.iter().filter_map(|item| item.file_name()) {
        let mut description = name.to_owned();
        description.push(".trashinfo");
        assert!(fs::symlink_metadata(trash.join("files").join(name)).is_err());
        assert!(!trash.join("info").join(description).exists());
    }
}

/// An item still waiting when the restore stops planning taken names
/// again is asked about in the progress window, "Interrupted Action" with
/// why it stayed in the Recycle Bin, never left there without a word
/// (Codex review of #286).
///
/// parity: OPS-041, OPS-023
#[test]
fn an_item_still_taken_when_the_restore_stops_is_asked_about() {
    use std::sync::{Arc, Mutex};

    use ox_core::ops::{tell_taken_items, FailureAsker};
    use ox_core::transfer::{FailedItem, FailureAnswer, FailureCause};

    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let twin = temp.path().join("Twin.txt");
    fs::write(&twin, b"trashed").unwrap();
    trash(&[&twin]);
    let uris: Vec<String> = recycled_from(&twin, 1).into_iter().map(|item| item.uri).collect();
    let asked = Arc::new(Mutex::new(Vec::<FailedItem>::new()));
    let log = Arc::clone(&asked);
    let context = OperationContext {
        item_failure: Some(FailureAsker::new(move |item: &FailedItem| {
            log.lock().unwrap().push(item.clone());
            FailureAnswer::Skip
        })),
        ..OperationContext::default()
    };

    let plan = scan(&uris);
    // Another program takes the name before the item is restored.
    fs::write(&twin, b"newer").unwrap();
    let so_far = block_on(restore_free_items(&plan, RestoreSoFar::new(), &context)).unwrap();
    assert!(so_far.has_taken(), "the item waits");
    let outcome = block_on(tell_taken_items(so_far, &context)).unwrap().finish();

    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].cause, FailureCause::NeedsAttention);
    assert_eq!(asked[0].name, "Twin.txt");
    assert_eq!(outcome.result.errors.len(), 1);
    assert_eq!(outcome.result.presented, outcome.result.errors, "the user saw it");
    assert_eq!(fs::read(&twin).unwrap(), b"newer");
    assert_eq!(
        recycled_from(&twin, 1).len(),
        1,
        "the item stays in the Recycle Bin"
    );
}

/// The Recycle Bin items that came from `path`, as listed now.
fn recycled_now(path: &Path) -> usize {
    block_on(list_recycle_bin(&Cancellation::new()))
        .expect("a readable Recycle Bin")
        .iter()
        .filter(|item| item.original_path.as_deref() == Some(path))
        .count()
}

/// With the switch off ("When replacing a file, move the old one to the
/// Recycle Bin"), Replace restores the item over the newer file, as
/// Windows 11 overwrites it: the newer file is gone, not recycled, no
/// private name is left, and Undo only puts the restored file back in
/// the Recycle Bin.
///
/// parity: OPS-041, OPS-028
#[test]
fn replace_overwrites_the_newer_file_when_chosen() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes.txt");
    fs::write(&notes, b"trashed").unwrap();
    trash(&[&notes]);
    fs::write(&notes, b"newer").unwrap();
    let uri = recycled_from(&notes, 1)[0].uri.clone();

    let context = OperationContext {
        replaced_files: ReplacedFiles::Overwrite,
        ..OperationContext::default()
    };
    let outcome = restore(
        &scan(std::slice::from_ref(&uri)),
        &[Resolution::Replace],
        &context,
    );

    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(outcome.result.done, [uri]);
    assert_eq!(fs::read(&notes).unwrap(), b"trashed");
    assert_eq!(outcome.created, [file_uri(&notes)]);
    assert_eq!(recycled_now(&notes), 0, "the newer file was not recycled");
    let names: Vec<_> = fs::read_dir(temp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["notes.txt"], "no private name is left");
    // Undo puts the item back in the Recycle Bin, and says the newer
    // file it overwrote can't come back.
    let Some(UndoRecord::Replace {
        steps, overwritten, ..
    }) = &outcome.undo
    else {
        panic!("{:?}", outcome.undo);
    };
    assert_eq!(
        steps,
        &[UndoRecord::Restore {
            restored: vec![file_uri(&notes)]
        }]
    );
    assert_eq!(overwritten, &[file_uri(&notes)]);
}

/// A file saved again while the question is open is not overwritten unseen.
///
/// parity: OPS-041, OPS-028
#[test]
fn a_restore_never_overwrites_a_file_that_changed_since_the_question() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes.txt");
    fs::write(&notes, b"trashed").unwrap();
    trash(&[&notes]);
    fs::write(&notes, b"newer").unwrap();
    let uri = recycled_from(&notes, 1)[0].uri.clone();
    let plan = scan(std::slice::from_ref(&uri));
    let context = OperationContext {
        replaced_files: ReplacedFiles::Overwrite,
        ..OperationContext::default()
    };

    // Afterwards as long as before, and saved within the same second.
    let date = fs::metadata(&notes).unwrap().modified().unwrap();
    let date = date.duration_since(std::time::UNIX_EPOCH).unwrap();
    let parts = (date.subsec_nanos() + 500_000_000) % 1_000_000_000;
    fs::write(&notes, b"again").unwrap();
    fs::File::options()
        .write(true)
        .open(&notes)
        .and_then(|file| {
            file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::new(date.as_secs(), parts))
        })
        .unwrap();
    let outcome = restore(&plan, &[Resolution::Replace], &context);

    assert!(outcome.result.done.is_empty(), "{:?}", outcome.result);
    assert!(outcome.result.errors[0].contains("changed since you were asked"));
    assert_eq!(fs::read(&notes).unwrap(), b"again");
    assert_eq!(recycled_now(&notes), 1, "still in the Recycle Bin");
}

/// With the switch off, a restore cancelled before the swap leaves the
/// newer file as it was and the item in the Recycle Bin.
///
/// parity: OPS-041, OPS-028
#[test]
fn a_cancelled_overwriting_restore_keeps_the_newer_file() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes.txt");
    fs::write(&notes, b"trashed").unwrap();
    trash(&[&notes]);
    fs::write(&notes, b"newer").unwrap();
    let uri = recycled_from(&notes, 1)[0].uri.clone();
    let plan = scan(&[uri]);
    let free = OperationContext::default();
    let so_far = block_on(restore_free_items(&plan, RestoreSoFar::new(), &free)).expect("the free items");

    // Cancel is pressed as the newer file is checked, right before the
    // item takes its name.
    let cancel = Cancellation::new();
    let pressed = cancel.clone();
    let newer = file_uri(&notes);
    let context = OperationContext {
        cancel,
        replaced_files: ReplacedFiles::Overwrite,
        ..OperationContext::new(ox_core::ops::WriteProtection::new(move |uri: &str| {
            if uri == newer {
                pressed.cancel();
            }
            Ok(())
        }))
    };
    let outcome = block_on(restore_answered_items(
        &plan,
        &[Resolution::Replace],
        so_far,
        &context,
    ))
    .expect("an outcome")
    .finish();

    assert!(outcome.result.cancelled, "{:?}", outcome.result);
    assert_eq!(fs::read(&notes).unwrap(), b"newer");
    assert_eq!(recycled_now(&notes), 1, "the item stays in the Recycle Bin");
    let names: Vec<_> = fs::read_dir(temp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["notes.txt"], "no private name is left");
}

/// With the switch off, restoring a file over another name of the same
/// file (a hard link) restores it: the Recycle Bin no longer lists it,
/// the file keeps its contents and no other name is left behind. A rename
/// between two names of one file changes nothing on its own.
///
/// parity: OPS-041, OPS-028
#[test]
fn an_overwriting_restore_onto_a_hard_link_of_itself_leaves_no_other_name() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes.txt");
    let link = temp.path().join("notes link.txt");
    fs::write(&notes, b"one file, three names").unwrap();
    fs::hard_link(&notes, &link).unwrap();
    trash(&[&notes]);
    fs::hard_link(&link, &notes).unwrap();
    fs::remove_file(&link).unwrap();
    let uri = recycled_from(&notes, 1)[0].uri.clone();

    let context = OperationContext {
        replaced_files: ReplacedFiles::Overwrite,
        ..OperationContext::default()
    };
    let outcome = restore(
        &scan(std::slice::from_ref(&uri)),
        &[Resolution::Replace],
        &context,
    );

    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(outcome.result.done, [uri]);
    assert_eq!(fs::read(&notes).unwrap(), b"one file, three names");
    assert_eq!(recycled_now(&notes), 0, "the Recycle Bin no longer lists it");
    let names: Vec<_> = fs::read_dir(temp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["notes.txt"], "no other name is left");
}

/// With the switch off, a restore whose rename fails (another program put
/// a folder in the newer file's place) leaves the item in the Recycle Bin
/// under its own name and origin, so it can still be restored, and says
/// it failed.
///
/// parity: OPS-041, OPS-028
#[test]
fn a_failed_overwriting_restore_keeps_the_item_in_the_recycle_bin_as_it_was() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes.txt");
    fs::write(&notes, b"trashed").unwrap();
    trash(&[&notes]);
    fs::write(&notes, b"newer").unwrap();
    let uri = recycled_from(&notes, 1)[0].uri.clone();
    let plan = scan(std::slice::from_ref(&uri));
    let free = OperationContext::default();
    let so_far = block_on(restore_free_items(&plan, RestoreSoFar::new(), &free)).expect("the free items");

    // Another program swaps a folder in as the newer file is checked,
    // after the kind was read again.
    let newer = file_uri(&notes);
    let path = notes.clone();
    let context = OperationContext {
        replaced_files: ReplacedFiles::Overwrite,
        ..OperationContext::new(ox_core::ops::WriteProtection::new(move |uri: &str| {
            if uri == newer && path.is_file() {
                fs::remove_file(&path).unwrap();
                fs::create_dir(&path).unwrap();
                fs::write(path.join("inside.txt"), b"another program's").unwrap();
            }
            Ok(())
        }))
    };
    let outcome = block_on(restore_answered_items(
        &plan,
        &[Resolution::Replace],
        so_far,
        &context,
    ))
    .expect("an outcome")
    .finish();

    assert_eq!(outcome.result.errors.len(), 1, "{:?}", outcome.result);
    assert!(outcome.result.done.is_empty(), "{:?}", outcome.result);
    assert_eq!(fs::read(notes.join("inside.txt")).unwrap(), b"another program's");
    let kept = recycled_from(&notes, 1);
    assert_eq!(kept.len(), 1, "the item keeps its origin in the Recycle Bin");
    assert_eq!(kept[0].uri, uri, "and its own name");
    let names: Vec<_> = fs::read_dir(temp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["notes.txt"], "no private name is left");
}

/// Replace that overwrites, refused once and answered Try Again, checks
/// again that the Recycle Bin item is the one found: while the question
/// showed, the item left the Recycle Bin and another file of its name,
/// deleted from another folder, got its address. Try Again then says the
/// item is gone, and the newer file is not overwritten.
///
/// parity: OPS-041, OPS-047
#[test]
fn try_again_never_overwrites_with_another_item_under_the_same_address() {
    let _recycle_bin = use_recycle_bin();
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes.txt");
    let elsewhere = temp.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let other = elsewhere.join("notes.txt");
    fs::write(&notes, b"trashed").unwrap();
    trash(&[&notes]);
    fs::write(&notes, b"newer").unwrap();
    let uri = recycled_from(&notes, 1)[0].uri.clone();
    let found = block_on(found_in_recycle_bin(
        std::slice::from_ref(&uri),
        &Cancellation::new(),
    ))
    .unwrap();
    assert_eq!(found.len(), 1, "the item is found as it is");
    let plan = scan(std::slice::from_ref(&uri));
    let free = OperationContext::default();
    let so_far =
        block_on(restore_free_items(&plan, RestoreSoFar::expecting(found), &free)).expect("the free items");

    // The newer file is refused once, so the overwrite asks.
    let refusing = Arc::new(AtomicBool::new(true));
    let newer = file_uri(&notes);
    let refuses = Arc::clone(&refusing);
    let asked: Arc<Mutex<Vec<FailedItem>>> = Arc::default();
    let log = Arc::clone(&asked);
    let (swapped_uri, swapped_from) = (uri.clone(), other.clone());
    let context = OperationContext {
        replaced_files: ReplacedFiles::Overwrite,
        item_failure: Some(FailureAsker::new(move |item: &FailedItem| {
            let mut log = log.lock().expect("question log");
            log.push(item.clone());
            if log.len() > 1 {
                return FailureAnswer::Skip;
            }
            // While the question shows, the item leaves the Recycle Bin
            // and another one gets its address.
            block_on(delete_from_recycle_bin(
                std::slice::from_ref(&swapped_uri),
                &OperationContext::default(),
            ))
            .expect("the item leaves the Recycle Bin");
            fs::write(&swapped_from, b"another file").unwrap();
            trash(&[&swapped_from]);
            assert_eq!(
                recycled_from(&swapped_from, 1)[0].uri,
                swapped_uri,
                "the same address"
            );
            refuses.store(false, Ordering::SeqCst);
            FailureAnswer::Retry
        })),
        ..OperationContext::new(ox_core::ops::WriteProtection::new(move |checked: &str| {
            if checked == newer && refusing.load(Ordering::SeqCst) {
                return Err(TransferError::PermissionDenied("Refused for the test.".into()));
            }
            Ok(())
        }))
    };
    let outcome = block_on(restore_answered_items(
        &plan,
        &[Resolution::Replace],
        so_far,
        &context,
    ))
    .expect("an outcome")
    .finish();

    assert_eq!(
        fs::read(&notes).unwrap(),
        b"newer",
        "the newer file is not overwritten"
    );
    let left = recycled_from(&other, 1);
    assert_eq!(left[0].uri, uri, "the other item stays in the Recycle Bin");
    assert!(!other.exists(), "and is not restored");
    assert!(outcome.result.done.is_empty(), "{:?}", outcome.result);
    let asked = asked.lock().expect("question log");
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(
        asked[1].error.contains("It is no longer in the Recycle Bin."),
        "{asked:?}"
    );
    block_on(delete_from_recycle_bin(&[uri], &OperationContext::default())).unwrap();
}

/// Rewrites the path in the description of the Recycle Bin item `name` with
/// `rewrite`, in one step: `GVfs` reads a description once, when it first
/// meets the item, and one it met half written would stay without a path.
fn rewrite_original_path(name: &str, rewrite: impl Fn(&str) -> String) {
    let bin = glib::user_data_dir().join("Trash");
    let info = bin.join("info").join(format!("{name}.trashinfo"));
    let rewritten = bin.join("rewritten.trashinfo");
    fs::write(&rewritten, rewrite(&fs::read_to_string(&info).unwrap())).unwrap();
    fs::rename(&rewritten, &info).unwrap();
}

/// Another program empties the Recycle Bin, and `other`, a file of the same
/// name, goes to it and is kept under the name that became free.
fn give_the_name_to(other: &Path) {
    let bin = glib::user_data_dir().join("Trash");
    for folder in ["files", "info"] {
        for item in fs::read_dir(bin.join(folder)).unwrap() {
            fs::remove_file(item.unwrap().path()).unwrap();
        }
    }
    trash(&[other]);
    let kept = bin.join("files").join(other.file_name().unwrap());
    assert_eq!(fs::read(kept).unwrap(), b"not chosen", "the name is used again");
}

/// Restore moves only the very item it was chosen for. Another one that
/// took its name in the Recycle Bin, before the restore came to it or at the
/// last moment, after every other check, stays there, whatever the answer
/// about a taken name; the newer file stays, and the item chosen is said to
/// be gone. So for an item moved straight from the Trash folder, and for one
/// left to the backend, as its path is written with a doubled slash.
///
/// parity: OPS-041, OPS-046
#[test]
fn restore_never_moves_another_item_that_took_the_name_of_the_one_chosen() {
    let _recycle_bin = use_recycle_bin();
    let bin = glib::user_data_dir().join("Trash");
    let answers = [
        (None, ReplacedFiles::RecycleBin),
        (Some(Resolution::KeepBoth), ReplacedFiles::RecycleBin),
        (Some(Resolution::Replace), ReplacedFiles::RecycleBin),
        (Some(Resolution::Replace), ReplacedFiles::Overwrite),
    ];
    for (answer, replaced_files) in answers {
        for at_the_last_moment in [false, true] {
            for left_to_the_backend in [false, true] {
                let case =
                    format!("{answer:?} {replaced_files:?} {at_the_last_moment} {left_to_the_backend}");
                block_on(empty_recycle_bin(&OperationContext::default())).unwrap();
                let temp = tempfile::tempdir().unwrap();
                fs::create_dir(temp.path().join("Later")).unwrap();
                let chosen = temp.path().join("plan.txt");
                let other = temp.path().join("Later/plan.txt");
                fs::write(&chosen, b"chosen").unwrap();
                fs::write(&other, b"not chosen").unwrap();
                trash(&[&chosen]);
                if left_to_the_backend {
                    rewrite_original_path("plan.txt", |text| text.replace("/plan.txt", "//plan.txt"));
                }
                let uris = [recycled_from(&chosen, 1)[0].uri.clone()];
                if answer.is_some() {
                    fs::write(&chosen, b"newer").unwrap();
                }
                let found = block_on(found_in_recycle_bin(&uris, &Cancellation::new())).unwrap();
                let plan = scan(&uris);
                assert_eq!(plan.has_conflicts(), answer.is_some(), "{case}");

                let swapped = Arc::new(AtomicBool::new(!at_the_last_moment));
                if !at_the_last_moment {
                    give_the_name_to(&other);
                }
                let (to_swap, swap_for) = (Arc::clone(&swapped), other.clone());
                // Asked about the item's new place, once it was looked up.
                let guard = move |_: &str| {
                    if !to_swap.swap(true, Ordering::SeqCst) {
                        give_the_name_to(&swap_for);
                    }
                    Ok(())
                };
                let context = OperationContext {
                    replaced_files,
                    ..OperationContext::new(ox_core::ops::WriteProtection::new(guard))
                };
                let so_far = RestoreSoFar::expecting(found);
                let so_far = block_on(restore_free_items(&plan, so_far, &context)).unwrap();
                let answers: Vec<Resolution> = answer.into_iter().collect();
                let so_far = block_on(restore_answered_items(&plan, &answers, so_far, &context)).unwrap();
                let outcome = so_far.finish();

                assert!(swapped.load(Ordering::SeqCst), "{case}");
                assert!(outcome.result.done.is_empty(), "{case}: {:?}", outcome.result);
                assert!(outcome.created.is_empty(), "{case}: {:?}", outcome.created);
                let gone = "plan.txt: It is no longer in the Recycle Bin.";
                assert_eq!(outcome.result.errors, [gone], "{case}");
                let newer = fs::read(&chosen).ok();
                assert_eq!(newer.as_deref(), answer.map(|_| b"newer".as_slice()), "{case}");
                let names = fs::read_dir(temp.path()).unwrap().count();
                assert_eq!(names, 1 + usize::from(answer.is_some()), "{case}: nothing else");
                assert_eq!(
                    fs::read(bin.join("files/plan.txt")).unwrap(),
                    b"not chosen",
                    "{case}"
                );
                assert_eq!(recycled_from(&other, 1).len(), 1, "{case}: with its origin");
            }
        }
    }
    block_on(empty_recycle_bin(&OperationContext::default())).unwrap();
}

/// An item that is not what the Recycle Bin showed any more when Restore is
/// chosen is another one, and stays; one whose description the app cannot
/// read as the backend does is still the one shown.
///
/// parity: OPS-041
#[test]
fn restore_takes_only_the_items_that_were_shown() {
    let _recycle_bin = use_recycle_bin();
    let bin = glib::user_data_dir().join("Trash");
    for odd in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("shown.txt");
        fs::write(&file, b"there now").unwrap();
        trash(&[&file]);
        if odd {
            rewrite_original_path("shown.txt", |text| {
                text.replace("/shown.txt", "/sub/../shown.txt")
            });
        }
        let now = recycled_from(&file, 1).remove(0);
        let elsewhere = RecycledItem {
            original_path: Some(temp.path().join("elsewhere/shown.txt")),
            ..now.clone()
        };
        let earlier = RecycledItem {
            deletion_date: Some("2026-05-04T03:02:01".to_owned()),
            ..now.clone()
        };
        let restore_shown = |shown: RecycledItem| {
            let uris = [shown.uri.clone()];
            let shown = block_on(shown_in_recycle_bin(vec![shown], &Cancellation::new())).unwrap();
            let context = OperationContext::default();
            let so_far = RestoreSoFar::expecting(shown);
            block_on(restore_free_items(&scan(&uris), so_far, &context))
                .unwrap()
                .finish()
        };
        for other in [elsewhere, earlier] {
            let outcome = restore_shown(other);
            let gone = "shown.txt: It is no longer in the Recycle Bin.";
            assert_eq!(outcome.result.errors, [gone], "odd {odd}");
            assert!(!file.exists() && bin.join("files/shown.txt").exists());
        }
        let outcome = restore_shown(now);
        assert!(
            outcome.result.errors.is_empty(),
            "odd {odd}: {:?}",
            outcome.result
        );
        assert_eq!(fs::read(&file).unwrap(), b"there now");
    }
}
