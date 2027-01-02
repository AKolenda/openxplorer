// SPDX-License-Identifier: AGPL-3.0-only
//! Name conflicts of a copy or move, as Windows Explorer finds and
//! resolves them (OPS-026, OPS-027, OPS-028): the check looks inside a
//! folder whose name is taken by a folder, since Windows merges those
//! without asking and asks only about the files inside, and the answers
//! (Replace, Skip, or both kept as "name (2).ext") run with every safety
//! rule of the transfer engine. A replaced file goes to the test run's
//! private Recycle Bin, so Undo can put it back. All names are fictional.

#[path = "ops_support/folders.rs"]
mod folders;
mod ops_support;
#[path = "ops_support/private_trash.rs"]
mod private_trash;
#[path = "ops_support/snapshots.rs"]
mod snapshots;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use ox_core::clipboard::{ClipboardFiles, ClipboardMode};
use ox_core::location::LocationContext;
use ox_core::ops::{
    changed_copies, reverse, run_answered_items, run_free_items, run_resolved_transfer, scan_name_conflicts,
    ConflictScan, FailureAsker, OperationContext, OpsError, PlannedKind, PreparedCopy, ReplacedFiles,
    Resolution, UndoRecord,
};
use ox_core::transfer::{Cancellation, FailedItem, FailureAnswer, TransferMode, MAX_ITEMS};

use folders::Folders;
use ops_support::{block_on, file_uri};
use private_trash::require_private_trash;
use snapshots::{snapshot_protection, READ_ONLY};

/// The conflicts of moving or copying `names` of `from` into `into`.
fn scan(mode: TransferMode, from: &Path, names: &[&str], into: &Path) -> ConflictScan {
    let uris: Vec<String> = names.iter().map(|name| file_uri(&from.join(name))).collect();
    block_on(scan_name_conflicts(
        mode,
        &uris,
        &file_uri(into),
        &Cancellation::new(),
    ))
    .expect("a scan")
}

/// The URIs of each conflict's incoming item, relative to `from`.
fn conflict_names(scan: &ConflictScan, from: &Path) -> Vec<String> {
    let base = file_uri(from);
    scan.conflicts
        .iter()
        .map(|conflict| {
            conflict
                .incoming_uri
                .trim_start_matches(&format!("{base}/"))
                .to_owned()
        })
        .collect()
}

/// Writes `contents` at `path`, making its folders.
fn write(path: &Path, contents: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

/// Runs `scan` with `answers`, one per conflict.
fn run(scan: &ConflictScan, answers: &[Resolution]) -> ox_core::ops::TransferOutcome {
    block_on(run_resolved_transfer(
        scan,
        answers,
        &OperationContext::default(),
        |_| {},
    ))
    .expect("an accepted transfer")
}

#[test]
fn copy_preparation_keeps_only_bounded_addresses_and_paste_checks_current_files() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    let locations = LocationContext::default();
    let prepare = |mode, uris: &[String]| {
        PreparedCopy::start(&ClipboardFiles::new(mode, uris, &locations).expect("valid selection"))
    };
    let uris = [file_uri(&src.join("project"))];
    assert!(prepare(ClipboardMode::Cut, &uris).is_none());
    let many: Vec<_> = (0..1025).map(|n| format!("file:///example/item-{n}")).collect();
    assert!(prepare(ClipboardMode::Copy, &many).is_none());
    let long: Vec<_> = (0..512)
        .map(|n| format!("file:///example/{}/{n}", "a".repeat(512)))
        .collect();
    assert!(prepare(ClipboardMode::Copy, &long).is_none());

    let copy = prepare(ClipboardMode::Copy, &uris).expect("prepared");
    write(&src.join("project/plan.txt"), b"new");
    write(&dst.join("project/plan.txt"), b"existing");
    for folder in [&src, &dst] {
        let checked = block_on(copy.clone().scan(&file_uri(folder), &Cancellation::new())).expect("scan");
        assert_eq!(checked, scan(TransferMode::Copy, &src, &["project"], folder));
    }
    let cancel = Cancellation::new();
    cancel.cancel();
    assert!(matches!(
        block_on(copy.scan(&file_uri(&dst), &cancel)),
        Err(OpsError::Cancelled)
    ));
}

/// A folder whose name is taken by a folder is merged: only the files
/// inside with taken names are conflicts, as Windows asks ("The
/// destination has 3 files with the same names"), and files only one
/// side has never are.
///
/// parity: OPS-026, OPS-027
#[test]
fn the_check_looks_inside_a_folder_that_merges_into_its_namesake() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("report.png"), b"incoming");
    write(&src.join("Projects/plan.txt"), b"incoming");
    write(&src.join("Projects/new.txt"), b"incoming");
    write(&src.join("Projects/Drafts/outline.txt"), b"incoming");
    write(&dst.join("report.png"), b"existing");
    write(&dst.join("Projects/plan.txt"), b"existing");
    write(&dst.join("Projects/only here.txt"), b"existing");
    write(&dst.join("Projects/Drafts/outline.txt"), b"existing");

    let scan = scan(TransferMode::Copy, &src, &["report.png", "Projects"], &dst);

    assert_eq!(
        conflict_names(&scan, &src),
        ["report.png", "Projects/Drafts/outline.txt", "Projects/plan.txt"],
        "in the order of the items, each folder's contents by name"
    );
    assert_eq!(
        scan.conflicts[2].existing_uri,
        file_uri(&dst.join("Projects/plan.txt"))
    );
    let free: Vec<(String, String)> = scan
        .items
        .iter()
        .filter(|item| item.kind == PlannedKind::Free)
        .map(|item| (item.uri.clone(), item.destination_folder.clone()))
        .collect();
    assert_eq!(
        free,
        [(
            file_uri(&src.join("Projects/new.txt")),
            file_uri(&dst.join("Projects"))
        )]
    );
    assert_eq!(
        scan.merged_folders,
        [
            file_uri(&src.join("Projects/Drafts")),
            file_uri(&src.join("Projects"))
        ],
        "the deepest merged folder first"
    );
}

/// Hidden items, dangling links and a file meeting a folder's name are
/// conflicts too; their names are taken. A file never merges.
///
/// parity: OPS-027
#[test]
fn hidden_items_dangling_links_and_a_file_meeting_a_folder_count() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    for name in ["free.txt", "taken.txt", ".hidden", "link", "Music"] {
        write(&src.join(name), b"incoming");
    }
    write(&dst.join("taken.txt"), b"existing");
    write(&dst.join(".hidden"), b"existing");
    symlink("missing-target", dst.join("link")).unwrap();
    write(&dst.join("Music/song.ogg"), b"existing");

    let scan = scan(
        TransferMode::Copy,
        &src,
        &["free.txt", "taken.txt", ".hidden", "link", "Music"],
        &dst,
    );

    assert_eq!(
        conflict_names(&scan, &src),
        ["taken.txt", ".hidden", "link", "Music"]
    );
    assert!(scan.conflicts[3].existing.is_folder && !scan.conflicts[3].incoming.is_folder);
    assert!(scan.merged_folders.is_empty());
}

/// A copy into the item's own folder meets only its own name: it becomes
/// "name - Copy" without asking, as in Windows Explorer.
///
/// parity: OPS-026
#[test]
fn a_copy_into_its_own_folder_is_no_conflict() {
    let folders = Folders::new();
    let src = folders.source();
    write(&src.join("Budget.ods"), b"sheet");

    let scan = scan(TransferMode::Copy, &src, &["Budget.ods"], &src);

    assert!(scan.conflicts.is_empty());
    assert_eq!(scan.items[0].kind, PlannedKind::OwnFolderCopy);
}

/// The check needs a folder and between one and the maximum items, and a
/// cancelled check never reads as "no conflicts".
///
/// parity: OPS-027, OPS-035
#[test]
fn a_check_needs_a_folder_and_reports_a_cancellation() {
    let folders = Folders::new();
    let file = folders.source().join("a.txt");
    write(&file, b"a");
    let cancel = Cancellation::new();
    let one = [file_uri(&file)];
    let destination = file_uri(&folders.destination());
    let check = |uris: &[String], folder: &str, cancel: &Cancellation| {
        block_on(scan_name_conflicts(TransferMode::Copy, uris, folder, cancel)).map(|_| ())
    };
    let cancelled = Cancellation::new();
    cancelled.cancel();

    let open_folder = "Open a destination folder before pasting.";
    assert_eq!(
        check(&one, &file_uri(&file), &cancel),
        Err(OpsError::Failed(open_folder.into()))
    );
    let count = OpsError::Failed("Select between 1 and 100,000 items.".into());
    assert_eq!(check(&[], &destination, &cancel), Err(count.clone()));
    assert_eq!(
        check(&vec![one[0].clone(); MAX_ITEMS + 1], &destination, &cancel),
        Err(count)
    );
    assert!(matches!(
        check(&["smb://nas/share".into()], "file:///tmp", &cancel),
        Err(OpsError::Failed(message)) if message.starts_with("Open the network share first")
    ));
    assert_eq!(check(&one, &destination, &cancelled), Err(OpsError::Cancelled));
}

/// A folder opened through a symbolic link is a folder for a paste: the
/// items land in it, the scan reads the link's own listings, and the
/// destination that stays planned is the link's address, the one the
/// interface shows.
///
/// parity: OPS-027
#[test]
fn a_destination_through_a_symbolic_link_is_a_folder() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    let alias = dst.with_file_name("alias");
    symlink(&dst, &alias).unwrap();
    write(&src.join("free.txt"), b"incoming");
    write(&src.join("taken.txt"), b"incoming too");
    write(&dst.join("taken.txt"), b"existing");

    let scan = scan(TransferMode::Copy, &src, &["free.txt", "taken.txt"], &alias);

    assert_eq!(scan.destination_folder, file_uri(&alias));
    assert_eq!(conflict_names(&scan, &src), ["taken.txt"]);
    run(&scan, &[Resolution::Skip]);
    assert_eq!(fs::read(dst.join("free.txt")).unwrap(), b"incoming");
    assert_eq!(fs::read(dst.join("taken.txt")).unwrap(), b"existing");
}

/// The folder's own address reached through a symbolic link is the folder:
/// a cut item pasted into it stays where it is, without asking and without
/// its folder being removed as a merge that emptied it, and a copy is kept
/// as "name - Copy" instead of meeting itself as a name conflict. The two
/// addresses are the same folder, whatever the URI says.
///
/// parity: OPS-027
#[test]
fn a_link_to_the_item_s_own_folder_is_its_own_folder() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("a.txt"), b"only copy");
    write(&src.join("Folder/inside.txt"), b"inside");
    fs::create_dir(src.join("Empty")).unwrap();
    let alias = dst.with_file_name("alias");
    symlink(&src, &alias).unwrap();

    let moved = scan(TransferMode::Move, &src, &["a.txt", "Folder", "Empty"], &alias);

    assert!(moved.conflicts.is_empty());
    assert!(moved.items.is_empty());
    assert!(moved.merged_folders.is_empty());
    run(&moved, &[]);
    assert_eq!(fs::read(src.join("a.txt")).unwrap(), b"only copy");
    assert_eq!(fs::read(src.join("Folder/inside.txt")).unwrap(), b"inside");
    assert!(src.join("Empty").is_dir(), "the folder stays");

    let copied = scan(TransferMode::Copy, &src, &["Folder"], &alias);

    assert!(copied.conflicts.is_empty());
    assert_eq!(copied.items[0].kind, PlannedKind::OwnFolderCopy);
    run(&copied, &[]);
    assert_eq!(fs::read(src.join("Folder - Copy/inside.txt")).unwrap(), b"inside");
}

/// "Skip N files with the same date and size" counts the conflicts whose
/// two files have the same size and modification time.
///
/// parity: OPS-028
#[test]
fn a_conflict_knows_when_both_files_have_the_same_date_and_size() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("same.txt"), b"1234");
    write(&dst.join("same.txt"), b"abcd");
    write(&src.join("other.txt"), b"12345");
    write(&dst.join("other.txt"), b"abcd");
    let time = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    for path in [src.join("same.txt"), dst.join("same.txt")] {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    let scan = scan(TransferMode::Copy, &src, &["same.txt", "other.txt"], &dst);

    assert_eq!(scan.conflicts[0].incoming.size, Some(4));
    assert_eq!(scan.conflicts[0].incoming.modified, Some(1_700_000_000));
    assert!(scan.conflicts[0].same_date_and_size());
    assert!(!scan.conflicts[1].same_date_and_size());
}

/// Skip leaves the existing file, keeping both adds Windows' number,
/// "report (2).png", then "(3)" when that is taken too, and the files
/// without a conflict are copied into the merged folder.
///
/// parity: OPS-028, XFER-008
#[test]
fn skip_and_keep_both_resolve_each_file_inside_a_merged_folder() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("Photos/report.png"), b"incoming report");
    write(&src.join("Photos/beach.jpg"), b"incoming beach");
    write(&src.join("Photos/new.jpg"), b"new");
    write(&dst.join("Photos/report.png"), b"existing report");
    write(&dst.join("Photos/beach.jpg"), b"existing beach");
    write(&dst.join("Photos/beach (2).jpg"), b"an older kept copy");

    let scan = scan(TransferMode::Copy, &src, &["Photos"], &dst);
    assert_eq!(
        conflict_names(&scan, &src),
        ["Photos/beach.jpg", "Photos/report.png"]
    );
    let outcome = run(&scan, &[Resolution::KeepBoth, Resolution::Skip]);

    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(
        fs::read(dst.join("Photos/report.png")).unwrap(),
        b"existing report"
    );
    assert_eq!(fs::read(dst.join("Photos/beach.jpg")).unwrap(), b"existing beach");
    assert_eq!(
        fs::read(dst.join("Photos/beach (3).jpg")).unwrap(),
        b"incoming beach"
    );
    assert_eq!(fs::read(dst.join("Photos/new.jpg")).unwrap(), b"new");
    assert_eq!(outcome.result.skipped, [file_uri(&src.join("Photos/report.png"))]);
    assert_eq!(
        fs::read(src.join("Photos/report.png")).unwrap(),
        b"incoming report"
    );
    let Some(UndoRecord::Copy { copies }) = &outcome.undo else {
        panic!("a copy without Replace is undone as a copy: {:?}", outcome.undo);
    };
    assert!(
        !copies.contains(&file_uri(&dst.join("Photos"))),
        "Undo never trashes the merged folder, which held files before: {copies:?}"
    );
    assert_eq!(copies.len(), 2, "{copies:?}");
}

/// Replace puts the replaced file in the Recycle Bin and the incoming one
/// in its place. Undo takes the copy away and brings the replaced file
/// back; Redo replaces it again, and a second Undo restores it again.
///
/// parity: OPS-028, OPS-029, OPS-031
#[test]
fn undo_brings_back_a_replaced_file_and_redo_replaces_it_again() {
    require_private_trash();
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("report.png"), b"incoming");
    write(&dst.join("report.png"), b"existing");
    let context = OperationContext::default();

    let scan = scan(TransferMode::Copy, &src, &["report.png"], &dst);
    let outcome = run(&scan, &[Resolution::Replace]);
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(fs::read(dst.join("report.png")).unwrap(), b"incoming");
    let record = outcome
        .undo
        .expect("Replace is undoable while the replaced file is kept");
    let UndoRecord::Replace { replaced, .. } = &record else {
        panic!("the journal records what was replaced: {record:?}");
    };
    assert_eq!(replaced, &[dst.join("report.png")]);
    assert_eq!(record.undo_label(), "Undo Copy");

    let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");
    assert!(undone.result.errors.is_empty(), "{:?}", undone.result.errors);
    assert_eq!(fs::read(dst.join("report.png")).unwrap(), b"existing");
    let redo = undone.inverse.expect("Redo copies it again");

    let redone = block_on(reverse(&redo, &context, |_| {})).expect("a redo");
    assert!(redone.result.errors.is_empty(), "{:?}", redone.result.errors);
    assert_eq!(fs::read(dst.join("report.png")).unwrap(), b"incoming");

    let again = redone.inverse.expect("Undo again");
    let undone_again = block_on(reverse(&again, &context, |_| {})).expect("a second undo");
    assert!(
        undone_again.result.errors.is_empty(),
        "{:?}",
        undone_again.result.errors
    );
    assert_eq!(fs::read(dst.join("report.png")).unwrap(), b"existing");
    assert_eq!(fs::read(src.join("report.png")).unwrap(), b"incoming");
}

/// Cancel while the incoming file is being copied keeps the replaced file:
/// it comes back from the Recycle Bin at once, although the operation's
/// own cancellation is spent, and nothing is left to restore by hand.
///
/// parity: OPS-028
#[test]
fn cancelling_a_replacing_copy_brings_the_replaced_file_back() {
    require_private_trash();
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("report.png"), b"incoming");
    write(&dst.join("report.png"), b"existing");
    let context = OperationContext::default();
    let cancel = context.cancel.clone();

    let scan = scan(TransferMode::Copy, &src, &["report.png"], &dst);
    // The press of Cancel as the copy of the incoming file starts, after
    // the existing one went to the Recycle Bin.
    let outcome = block_on(run_resolved_transfer(
        &scan,
        &[Resolution::Replace],
        &context,
        move |progress| {
            if progress.name.as_deref() == Some("report.png") {
                cancel.cancel();
            }
        },
    ))
    .expect("an accepted transfer");

    assert!(outcome.result.cancelled, "{:?}", outcome.result);
    assert!(outcome.result.recovery.is_empty(), "{:?}", outcome.result);
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result);
    assert_eq!(fs::read(dst.join("report.png")).unwrap(), b"existing");
}

/// A move merges its folder: the answered files move or stay, the folder
/// the move emptied goes, one holding a skipped file stays, and Undo
/// moves everything back, the replaced file included.
///
/// parity: OPS-026, OPS-028, OPS-029
#[test]
fn a_move_merges_folders_and_undo_puts_everything_back() {
    require_private_trash();
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("Music/Live/track.ogg"), b"incoming track");
    write(&src.join("Music/cover.jpg"), b"incoming cover");
    write(&src.join("Music/notes.txt"), b"incoming notes");
    write(&dst.join("Music/Live/track.ogg"), b"existing track");
    write(&dst.join("Music/cover.jpg"), b"existing cover");

    let scan = scan(TransferMode::Move, &src, &["Music"], &dst);
    assert_eq!(
        conflict_names(&scan, &src),
        ["Music/cover.jpg", "Music/Live/track.ogg"]
    );
    let outcome = run(&scan, &[Resolution::Skip, Resolution::Replace]);

    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(
        fs::read(dst.join("Music/Live/track.ogg")).unwrap(),
        b"incoming track"
    );
    assert_eq!(fs::read(dst.join("Music/notes.txt")).unwrap(), b"incoming notes");
    assert_eq!(fs::read(dst.join("Music/cover.jpg")).unwrap(), b"existing cover");
    assert!(!src.join("Music/Live").exists(), "the emptied folder goes");
    assert_eq!(
        fs::read(src.join("Music/cover.jpg")).unwrap(),
        b"incoming cover",
        "the skipped file stays where it was"
    );
    assert!(
        !outcome.result.done.contains(&scan.selection[0]),
        "the folder holding the skipped file stays on the clipboard"
    );

    let record = outcome.undo.expect("an undoable move");
    assert_eq!(record.undo_label(), "Undo Move");
    let undone = block_on(reverse(&record, &OperationContext::default(), |_| {})).expect("an undo");
    assert!(undone.result.errors.is_empty(), "{:?}", undone.result.errors);
    assert_eq!(
        fs::read(src.join("Music/Live/track.ogg")).unwrap(),
        b"incoming track"
    );
    assert_eq!(fs::read(src.join("Music/notes.txt")).unwrap(), b"incoming notes");
    assert_eq!(
        fs::read(dst.join("Music/Live/track.ogg")).unwrap(),
        b"existing track"
    );
    assert!(!dst.join("Music/notes.txt").exists());
}

/// The items without a conflict are copied before the user answers, as
/// Windows queues the conflicts to the end of the job; the answers then
/// finish it, and Undo covers both parts.
///
/// parity: OPS-026, OPS-027
#[test]
fn the_items_without_a_conflict_go_before_the_answers() {
    require_private_trash();
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("free.txt"), b"free");
    write(&src.join("taken.txt"), b"incoming");
    write(&dst.join("taken.txt"), b"existing");
    let context = OperationContext::default();
    let scan = scan(TransferMode::Copy, &src, &["free.txt", "taken.txt"], &dst);

    let first = block_on(run_free_items(&scan, &context, |_| {})).expect("the free items");
    assert!(dst.join("free.txt").is_file(), "copied before the answers");
    assert_eq!(fs::read(dst.join("taken.txt")).unwrap(), b"existing");
    assert!(!first.cancelled());
    let outcome = block_on(run_answered_items(
        &[Resolution::Replace],
        first,
        &context,
        |_| {},
    ))
    .expect("the answers");

    assert_eq!(fs::read(dst.join("taken.txt")).unwrap(), b"incoming");
    assert_eq!(
        outcome.created,
        [file_uri(&dst.join("free.txt")), file_uri(&dst.join("taken.txt"))]
    );
    let Some(UndoRecord::Replace { steps, .. }) = &outcome.undo else {
        panic!("{:?}", outcome.undo);
    };
    assert!(matches!(steps.as_slice(), [UndoRecord::Copy { copies }] if copies.len() == 2));
}

/// A name another program takes after the check is never skipped unsaid:
/// the item joins the conflicts, also when there were none before, and the
/// answer is carried out in the same job, which one Undo reverses. A file
/// the user chose to skip stays unsaid.
///
/// parity: OPS-027, OPS-029
#[test]
fn a_name_taken_after_the_check_is_asked_about_with_the_others() {
    require_private_trash();
    for mode in [TransferMode::Copy, TransferMode::Move] {
        let folders = Folders::new();
        let (src, dst) = (folders.source(), folders.destination());
        let names = ["free.txt", "late.txt", "late2.txt", "late3.txt"];
        for name in names {
            write(&src.join(name), format!("incoming {name}").as_bytes());
        }
        let context = OperationContext::default();
        let scan = scan(mode, &src, &names, &dst);
        assert!(!scan.has_conflicts());
        for name in &names[1..] {
            write(&dst.join(name), b"another program's");
        }

        let first = block_on(run_free_items(&scan, &context, |_| {})).expect("the free items");
        let plan = first.plan();
        assert_eq!(conflict_names(&plan, &src), &names[1..]);
        assert_eq!(plan.conflicts[0].existing.size, Some(17));
        let answers = [Resolution::Replace, Resolution::KeepBoth, Resolution::Skip];
        let outcome = block_on(run_answered_items(&answers, first, &context, |_| {})).expect("the answers");

        assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
        assert_eq!(outcome.result.done.len(), 3);
        assert_eq!(outcome.result.skipped, [file_uri(&src.join("late3.txt"))]);
        assert_eq!(fs::read(dst.join("free.txt")).unwrap(), b"incoming free.txt");
        assert_eq!(fs::read(dst.join("late.txt")).unwrap(), b"incoming late.txt");
        assert_eq!(fs::read(dst.join("late2.txt")).unwrap(), b"another program's");
        assert_eq!(
            fs::read(dst.join("late2 (2).txt")).unwrap(),
            b"incoming late2.txt"
        );
        assert_eq!(fs::read(dst.join("late3.txt")).unwrap(), b"another program's");
        assert_eq!(fs::read(src.join("late3.txt")).unwrap(), b"incoming late3.txt");

        let record = outcome.undo.expect("one step to undo");
        let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");
        assert!(undone.result.errors.is_empty(), "{:?}", undone.result.errors);
        for name in names {
            assert_eq!(
                fs::read(src.join(name)).unwrap(),
                format!("incoming {name}").as_bytes()
            );
        }
        for name in &names[1..] {
            assert_eq!(fs::read(dst.join(name)).unwrap(), b"another program's");
        }
        assert!(!dst.join("free.txt").exists() && !dst.join("late2 (2).txt").exists());
    }
}

/// A folder of the item's name made after the check: the two merge as
/// they would have, and only the file taken inside it is asked about.
///
/// parity: OPS-026, OPS-027
#[test]
fn a_folder_made_after_the_check_merges_and_asks_only_about_its_files() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("Music/a.txt"), b"a");
    write(&src.join("Music/b.txt"), b"incoming b");
    write(&src.join("other.txt"), b"other");
    let context = OperationContext::default();
    let scan = scan(TransferMode::Move, &src, &["Music", "other.txt"], &dst);
    write(&dst.join("Music/b.txt"), b"existing b");

    let first = block_on(run_free_items(&scan, &context, |_| {})).expect("the free items");
    assert_eq!(conflict_names(&first.plan(), &src), ["Music/b.txt"]);
    assert_eq!(fs::read(dst.join("Music/a.txt")).unwrap(), b"a");
    assert!(dst.join("other.txt").is_file());
    let outcome =
        block_on(run_answered_items(&[Resolution::Skip], first, &context, |_| {})).expect("the answers");

    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
    assert_eq!(fs::read(dst.join("Music/b.txt")).unwrap(), b"existing b");
    assert_eq!(fs::read(src.join("Music/b.txt")).unwrap(), b"incoming b");
    assert!(!src.join("Music/a.txt").exists());
}

/// Stopping at the question keeps what was copied before it, undoably,
/// and changes none of the files it asked about.
///
/// parity: OPS-026
#[test]
fn stopping_at_the_question_keeps_the_items_copied_before_it() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("free.txt"), b"free");
    write(&src.join("taken.txt"), b"incoming");
    write(&dst.join("taken.txt"), b"existing");
    let context = OperationContext::default();
    let scan = scan(TransferMode::Copy, &src, &["free.txt", "taken.txt"], &dst);

    let first = block_on(run_free_items(&scan, &context, |_| {})).expect("the free items");
    let outcome = first.into_outcome(&context);

    assert!(outcome.result.cancelled, "nothing to report");
    assert_eq!(fs::read(dst.join("taken.txt")).unwrap(), b"existing");
    assert_eq!(
        outcome.undo,
        Some(UndoRecord::Copy {
            copies: vec![file_uri(&dst.join("free.txt"))]
        })
    );
}

/// XFER-020 keeps a merging move whole: a selected folder holding a
/// protected snapshot in a merged subfolder is refused as one tree before
/// anything in it moves, as the engine refuses a selected folder before
/// it changes it.
///
/// parity: XFER-020, OPS-026
#[test]
fn a_merging_move_with_a_protected_folder_inside_moves_nothing() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("project/a.txt"), b"plain");
    write(&src.join("project/sub/.snapshot/version.txt"), b"kept");
    fs::create_dir_all(dst.join("project/sub")).unwrap();
    let context = OperationContext::new(snapshot_protection());
    let scan = scan(TransferMode::Move, &src, &["project"], &dst);

    let free = block_on(run_free_items(&scan, &context, |_| {}));
    let whole = block_on(run_resolved_transfer(&scan, &[], &context, |_| {}));

    assert_eq!(free.map(|_| ()), Err(OpsError::Failed(READ_ONLY.into())));
    assert_eq!(whole.map(|_| ()), Err(OpsError::Failed(READ_ONLY.into())));
    assert_eq!(
        fs::read(src.join("project/a.txt")).unwrap(),
        b"plain",
        "nothing moved"
    );
    assert!(!dst.join("project/a.txt").exists());
}

/// A conflict whose answer cannot be carried out after the free items
/// moved is reported in a finished outcome, which still lists and undoes
/// what was done: here the extension leaves no room for " (2)".
///
/// parity: OPS-028, OPS-029
#[test]
fn a_failed_answer_after_the_free_items_still_finishes_the_outcome() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    let crowded = format!("a.{}", "x".repeat(252));
    write(&src.join("free.txt"), b"free");
    write(&src.join(&crowded), b"incoming");
    write(&dst.join(&crowded), b"existing");
    let context = OperationContext::default();
    let scan = scan(TransferMode::Copy, &src, &["free.txt", &crowded], &dst);

    let first = block_on(run_free_items(&scan, &context, |_| {})).expect("the free items");
    let outcome = block_on(run_answered_items(
        &[Resolution::KeepBoth],
        first,
        &context,
        |_| {},
    ))
    .expect("a finished outcome, not a bare error");

    assert_eq!(outcome.result.errors.len(), 1, "{:?}", outcome.result.errors);
    assert_eq!(outcome.created, [file_uri(&dst.join("free.txt"))]);
    assert_eq!(
        outcome.undo,
        Some(UndoRecord::Copy {
            copies: vec![file_uri(&dst.join("free.txt"))]
        })
    );
    assert_eq!(fs::read(dst.join(&crowded)).unwrap(), b"existing");
}

/// A merged move answered with Keep both lands under a numbered name and
/// empties its folder, which goes; Undo makes the folder again and moves
/// the item back under its own name.
///
/// parity: OPS-028, OPS-029
#[test]
fn undoing_a_kept_both_move_out_of_a_removed_folder_makes_the_folder_again() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("Music/cover.jpg"), b"incoming");
    write(&dst.join("Music/cover.jpg"), b"existing");
    let context = OperationContext::default();
    let scan = scan(TransferMode::Move, &src, &["Music"], &dst);

    let outcome = run(&scan, &[Resolution::KeepBoth]);
    assert_eq!(fs::read(dst.join("Music/cover (2).jpg")).unwrap(), b"incoming");
    assert!(!src.join("Music").exists(), "the emptied folder went");
    assert!(
        outcome.result.done.contains(&scan.selection[0]),
        "the folder moved whole, so a cut paste takes it off the clipboard"
    );
    let record = outcome.undo.expect("an undoable move");
    let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");

    assert!(undone.result.errors.is_empty(), "{:?}", undone.result.errors);
    assert_eq!(fs::read(src.join("Music/cover.jpg")).unwrap(), b"incoming");
    assert!(!dst.join("Music/cover (2).jpg").exists());
}

/// A merged move removes the empty folders it merged, even one that held
/// nothing at all; Undo makes them again and Redo removes them again.
///
/// parity: OPS-026, OPS-029, OPS-031
#[test]
fn undo_makes_again_the_empty_folders_a_merging_move_removed() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    fs::create_dir_all(src.join("Empty/Inner")).unwrap();
    fs::create_dir_all(dst.join("Empty/Inner")).unwrap();
    let context = OperationContext::default();
    let scan = scan(TransferMode::Move, &src, &["Empty"], &dst);

    let outcome = run(&scan, &[]);
    assert!(!src.join("Empty").exists(), "the merged folders went");
    let record = outcome.undo.expect("removed folders are undoable");
    let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");
    assert!(undone.result.errors.is_empty(), "{:?}", undone.result.errors);
    assert!(src.join("Empty/Inner").is_dir(), "made again");

    let redo = undone.inverse.expect("Redo removes them again");
    let redone = block_on(reverse(&redo, &context, |_| {})).expect("a redo");
    assert!(redone.result.errors.is_empty(), "{:?}", redone.result.errors);
    assert!(!src.join("Empty").exists());
    assert!(
        dst.join("Empty/Inner").is_dir(),
        "the destination keeps its folders"
    );
}

/// After Undo and Redo of a copy that replaced a file, editing the copy
/// still makes the next Undo ask first (OPS-030).
///
/// parity: OPS-030, OPS-031
#[test]
fn a_redone_replacing_copy_still_reports_its_edited_copy() {
    require_private_trash();
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("report.png"), b"incoming");
    write(&dst.join("report.png"), b"existing");
    let context = OperationContext::default();
    let scan = scan(TransferMode::Copy, &src, &["report.png"], &dst);
    let record = run(&scan, &[Resolution::Replace]).undo.expect("undoable");
    let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");
    let redone = block_on(reverse(&undone.inverse.expect("a redo"), &context, |_| {})).expect("a redo");
    let again = redone.inverse.expect("Undo again");

    let now = std::time::SystemTime::now();
    let since = now.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    fs::File::options()
        .write(true)
        .open(dst.join("report.png"))
        .and_then(|file| file.set_modified(now + std::time::Duration::from_mins(1)))
        .unwrap();

    assert_eq!(again.undo_label(), "Undo Copy");
    assert_eq!(block_on(changed_copies(&again, since)), ["report.png"]);
}

/// The Recycle Bin items that came from `path`, as listed now.
fn recycled_now(path: &Path) -> usize {
    block_on(ox_core::ops::list_recycle_bin(&Cancellation::new()))
        .expect("a readable Recycle Bin")
        .iter()
        .filter(|item| item.original_path.as_deref() == Some(path))
        .count()
}

/// A context whose Replace overwrites the replaced file, as Windows does
/// (Settings > Files & folders, "When replacing a file, move the old one
/// to the Recycle Bin" off).
fn overwriting() -> OperationContext {
    OperationContext {
        replaced_files: ReplacedFiles::Overwrite,
        ..OperationContext::default()
    }
}

/// The names in `folder` that the engine's private staging leaves.
fn staging_left_in(folder: &Path) -> Vec<String> {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".winspace-"))
        .collect()
}

/// With the switch off, a copy's Replace overwrites the old file as
/// Windows 11 does: the incoming file takes its place, nothing goes to
/// the Recycle Bin, and Undo leaves the replacement where it is, since
/// the old file is gone.
///
/// parity: OPS-028
#[test]
fn replace_overwrites_without_the_recycle_bin_when_chosen() {
    require_private_trash();
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("report.png"), b"incoming");
    write(&dst.join("report.png"), b"existing");

    let scan = scan(TransferMode::Copy, &src, &["report.png"], &dst);
    let outcome = block_on(run_resolved_transfer(
        &scan,
        &[Resolution::Replace],
        &overwriting(),
        |_| {},
    ))
    .unwrap();

    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result);
    assert_eq!(fs::read(dst.join("report.png")).unwrap(), b"incoming");
    assert_eq!(fs::read(src.join("report.png")).unwrap(), b"incoming");
    assert_eq!(recycled_now(&dst.join("report.png")), 0, "nothing was recycled");
    assert!(staging_left_in(&dst).is_empty(), "{:?}", staging_left_in(&dst));
    // Nothing to bring back: Undo names the overwritten file and leaves
    // its replacement.
    let Some(UndoRecord::Replace {
        steps,
        replaced,
        overwritten,
        ..
    }) = &outcome.undo
    else {
        panic!("{:?}", outcome.undo);
    };
    assert!(steps.is_empty() && replaced.is_empty(), "{:?}", outcome.undo);
    assert_eq!(overwritten, &[file_uri(&dst.join("report.png"))]);
}

/// A new version saved while the question is open is not overwritten unseen:
/// the user is told, and Try Again then replaces it. The one that did not
/// change is replaced at once. The same for a copy and a move.
///
/// parity: OPS-028
#[test]
fn a_file_that_changed_since_the_question_is_not_overwritten_unseen() {
    require_private_trash();
    for mode in [TransferMode::Copy, TransferMode::Move] {
        for answer in [FailureAnswer::Skip, FailureAnswer::Retry] {
            let folders = Folders::new();
            let (src, dst) = (folders.source(), folders.destination());
            for name in ["plan.txt", "report.txt"] {
                write(&src.join(name), b"incoming");
                write(&dst.join(name), b"existing");
            }
            let scan = scan(mode, &src, &["plan.txt", "report.txt"], &dst);
            let asked = Arc::new(Mutex::new(Vec::new()));
            let said = Arc::clone(&asked);
            let context = OperationContext {
                item_failure: Some(FailureAsker::new(move |item: &FailedItem| {
                    said.lock().unwrap().push(item.error.clone());
                    answer
                })),
                ..overwriting()
            };

            // While the question is open. Afterwards as long as before, and
            // saved within the same second.
            let date = fs::metadata(dst.join("report.txt")).unwrap().modified().unwrap();
            write(&dst.join("report.new"), b"new text");
            let whole = date.duration_since(UNIX_EPOCH).unwrap().as_secs();
            let parts = date.duration_since(UNIX_EPOCH).unwrap().subsec_millis();
            let later = Duration::from_secs(whole) + Duration::from_millis(u64::from((parts + 500) % 1000));
            fs::File::options()
                .write(true)
                .open(dst.join("report.new"))
                .and_then(|file| file.set_modified(UNIX_EPOCH + later))
                .unwrap();
            fs::rename(dst.join("report.new"), dst.join("report.txt")).unwrap();
            let answers = [Resolution::Replace; 2];
            let outcome = block_on(run_resolved_transfer(&scan, &answers, &context, |_| {})).unwrap();

            let case = format!("{mode:?} {answer:?}: {outcome:?}");
            let refusal = "“report.txt” was not replaced, because it has changed since you were asked. \
                           Look at it, then try again.";
            assert_eq!(*asked.lock().unwrap(), [refusal], "{case}");
            assert_eq!(fs::read(dst.join("plan.txt")).unwrap(), b"incoming", "{case}");
            let is_replaced = answer == FailureAnswer::Retry;
            let there: &[u8] = if is_replaced { b"incoming" } else { b"new text" };
            assert_eq!(fs::read(dst.join("report.txt")).unwrap(), there, "{case}");
            let is_kept = mode == TransferMode::Copy || !is_replaced;
            assert_eq!(src.join("report.txt").exists(), is_kept, "{case}");
            assert!(staging_left_in(&dst).is_empty(), "{case}");
        }
    }
}

/// A conflict whose file another program removed after the check and
/// before the answered copy ran is published as a plain copy: nothing was
/// overwritten, so Undo takes the copy back as for any copy instead of
/// saying an old file was replaced.
///
/// parity: OPS-028, OPS-029
#[test]
fn a_conflict_gone_before_its_replace_is_undone_as_a_plain_copy() {
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("report.png"), b"incoming");
    write(&dst.join("report.png"), b"existing");
    let scan = scan(TransferMode::Copy, &src, &["report.png"], &dst);
    assert_eq!(scan.conflicts.len(), 1, "{scan:?}");
    fs::remove_file(dst.join("report.png")).unwrap();

    let outcome = block_on(run_resolved_transfer(
        &scan,
        &[Resolution::Replace],
        &overwriting(),
        |_| {},
    ))
    .unwrap();

    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result);
    assert_eq!(fs::read(dst.join("report.png")).unwrap(), b"incoming");
    assert_eq!(
        outcome.undo,
        Some(UndoRecord::Copy {
            copies: vec![file_uri(&dst.join("report.png"))]
        }),
        "an ordinary copy to undo"
    );
}

/// The default is unchanged: Replace sends the old file to the Recycle
/// Bin, as the owner chose.
///
/// parity: OPS-028
#[test]
fn replace_recycles_the_old_file_by_default() {
    require_private_trash();
    assert_eq!(
        OperationContext::default().replaced_files,
        ReplacedFiles::RecycleBin
    );
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("report.png"), b"incoming");
    write(&dst.join("report.png"), b"existing");

    let scan = scan(TransferMode::Copy, &src, &["report.png"], &dst);
    let outcome = block_on(run_resolved_transfer(
        &scan,
        &[Resolution::Replace],
        &OperationContext::default(),
        |_| {},
    ))
    .unwrap();

    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result);
    assert_eq!(fs::read(dst.join("report.png")).unwrap(), b"incoming");
    // The backend may list a trashed item late.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while recycled_now(&dst.join("report.png")) == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(
        recycled_now(&dst.join("report.png")),
        1,
        "the old file is in the Recycle Bin"
    );
}

/// With the switch off, a move's Replace renames the incoming file over
/// the old one: the old file is gone, not recycled.
///
/// parity: OPS-028
#[test]
fn a_moves_replace_overwrites_without_the_recycle_bin_when_chosen() {
    require_private_trash();
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("report.png"), b"incoming");
    write(&dst.join("report.png"), b"existing");

    let scan = scan(TransferMode::Move, &src, &["report.png"], &dst);
    let outcome = block_on(run_resolved_transfer(
        &scan,
        &[Resolution::Replace],
        &overwriting(),
        |_| {},
    ))
    .unwrap();

    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result);
    assert_eq!(fs::read(dst.join("report.png")).unwrap(), b"incoming");
    assert!(!src.join("report.png").exists());
    assert_eq!(recycled_now(&dst.join("report.png")), 0, "nothing was recycled");
}

/// With the switch off, Cancel in the middle of the incoming file's copy
/// keeps the old file as it was: the copy is written under a private
/// staging name and only swapped in at the end, so the old file is never
/// overwritten, never recycled, and no staging is left behind.
///
/// parity: OPS-028
#[test]
fn cancelling_an_overwriting_copy_midway_keeps_the_old_file() {
    require_private_trash();
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    // Large enough for several progress reports while it is copied.
    let incoming = vec![b'n'; 32 * 1024 * 1024];
    write(&src.join("report.png"), &incoming);
    write(&dst.join("report.png"), b"existing");
    let context = overwriting();
    let cancel = context.cancel.clone();

    let scan = scan(TransferMode::Copy, &src, &["report.png"], &dst);
    // The press of Cancel once part of the incoming file is written.
    let outcome = block_on(run_resolved_transfer(
        &scan,
        &[Resolution::Replace],
        &context,
        move |progress| {
            let written = progress.bytes.map_or(0, |bytes| bytes.batch_written);
            if written > 0 {
                cancel.cancel();
            }
        },
    ))
    .expect("an accepted transfer");

    assert!(outcome.result.cancelled, "{:?}", outcome.result);
    assert!(outcome.result.recovery.is_empty(), "{:?}", outcome.result);
    assert_eq!(fs::read(dst.join("report.png")).unwrap(), b"existing");
    assert_eq!(recycled_now(&dst.join("report.png")), 0, "nothing was recycled");
    assert!(staging_left_in(&dst).is_empty(), "{:?}", staging_left_in(&dst));
}

/// With the switch off, a move onto another name of the same file (a
/// hard link) moves it: the source name goes and the destination keeps
/// the contents. A rename between two names of one file changes nothing
/// on its own, so the move is not reported done while its source stays.
///
/// parity: OPS-028
#[test]
fn an_overwriting_move_onto_a_hard_link_of_itself_removes_the_source_name() {
    require_private_trash();
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    write(&src.join("report.png"), b"one file, two names");
    fs::hard_link(src.join("report.png"), dst.join("report.png")).unwrap();

    let scan = scan(TransferMode::Move, &src, &["report.png"], &dst);
    let outcome = block_on(run_resolved_transfer(
        &scan,
        &[Resolution::Replace],
        &overwriting(),
        |_| {},
    ))
    .unwrap();

    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result);
    assert!(
        !src.join("report.png").exists(),
        "the source name goes, as a move does"
    );
    assert_eq!(fs::read(dst.join("report.png")).unwrap(), b"one file, two names");
    assert_eq!(recycled_now(&dst.join("report.png")), 0, "nothing was recycled");
}

/// 从路径包含 URI 子分隔符（如模拟 Windows SFTP `/C:/` 的 `:`，以及 `(1)+`）的
/// 目录复制文件并替换本地同名文件时，冲突扫描、替换完成判断、选中项和 Undo
/// 记录都使用规范化 URI，避免误判复制失败并触发回收站回滚。
///
/// parity: OPS-028, OPS-029
#[test]
fn replacing_a_file_from_a_path_with_uri_subdelimiters_succeeds_and_is_undoable() {
    require_private_trash();
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    let source_file = src.join("C:").join("release (1)+beta").join("package.appx");
    let target_file = dst.join("package.appx");
    write(&source_file, b"incoming");
    write(&target_file, b"existing");
    let context = OperationContext::default();

    let source_uri = ox_core::location::file_uri(&source_file);
    let destination_uri = ox_core::location::file_uri(&dst);
    let scan = block_on(scan_name_conflicts(
        TransferMode::Copy,
        std::slice::from_ref(&source_uri),
        &destination_uri,
        &Cancellation::new(),
    ))
    .expect("a scan");
    assert_eq!(scan.items[0].uri, source_uri);
    assert_eq!(scan.conflicts[0].incoming_uri, source_uri);

    let outcome = run(&scan, &[Resolution::Replace]);
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result);
    assert!(outcome.result.recovery.is_empty(), "{:?}", outcome.result);
    assert_eq!(fs::read(&target_file).unwrap(), b"incoming");
    assert_eq!(outcome.created, [file_uri(&target_file)]);

    let record = outcome
        .undo
        .expect("Replace is undoable while the replaced file is kept");
    let UndoRecord::Replace { replaced, .. } = &record else {
        panic!("expected Replace undo record: {record:?}");
    };
    assert_eq!(replaced, std::slice::from_ref(&target_file));

    let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");
    assert!(undone.result.errors.is_empty(), "{:?}", undone.result);
    assert_eq!(fs::read(&target_file).unwrap(), b"existing");
}

/// 移动路径包含 URI 子分隔符的合并目录并替换其中的冲突文件时，
/// 空源目录被移除，`result.done` 与 `created` 正确记录顶层项，且 Undo 能恢复。
///
/// parity: OPS-026, OPS-028, OPS-029
#[test]
fn moving_and_replacing_a_merged_folder_with_uri_subdelimiters() {
    require_private_trash();
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    let src_root = src.join("C:").join("Bundle (1)");
    let src_conflict = src_root.join("a+b.txt");
    let dst_conflict = dst.join("Bundle (1)").join("a+b.txt");
    write(&src_conflict, b"incoming");
    write(&dst_conflict, b"existing");
    let context = OperationContext::default();

    let src_root_uri = ox_core::location::file_uri(&src_root);
    let destination_uri = ox_core::location::file_uri(&dst);
    let scan = block_on(scan_name_conflicts(
        TransferMode::Move,
        std::slice::from_ref(&src_root_uri),
        &destination_uri,
        &Cancellation::new(),
    ))
    .expect("a scan");
    assert_eq!(scan.merged_folders, std::slice::from_ref(&src_root_uri));

    let outcome = run(&scan, &[Resolution::Replace]);
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result);
    assert!(outcome.result.recovery.is_empty(), "{:?}", outcome.result);
    assert!(!src_root.exists(), "the emptied merged folder should be removed");
    assert_eq!(fs::read(&dst_conflict).unwrap(), b"incoming");
    assert!(
        outcome.result.done.contains(&src_root_uri),
        "{:?}",
        outcome.result.done
    );
    assert!(
        outcome.created.contains(&file_uri(&dst.join("Bundle (1)"))),
        "{:?}",
        outcome.created
    );

    let record = outcome
        .undo
        .expect("Replace move is undoable while the replaced file is kept");
    let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");
    assert!(undone.result.errors.is_empty(), "{:?}", undone.result);
    assert_eq!(fs::read(&dst_conflict).unwrap(), b"existing");
    assert_eq!(fs::read(&src_conflict).unwrap(), b"incoming");
}

/// 即使调用方传入的 `ConflictScan` 含有未编码子分隔符的 GIO 原始 URI，
/// 替换流程仍能匹配 `run_on_engine` 写入 `result.done` 的规范化 URI。
///
/// parity: OPS-028
#[test]
fn replace_recognises_done_when_scan_holds_raw_gio_uri() {
    require_private_trash();
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    let source_file = src.join("C:").join("release").join("package.appx");
    let target_file = dst.join("package.appx");
    write(&source_file, b"incoming");
    write(&target_file, b"existing");

    let mut scan = scan(TransferMode::Copy, &src, &["C:/release/package.appx"], &dst);
    let raw_gio_uri = file_uri(&source_file);
    assert!(raw_gio_uri.contains("/C:/"), "{raw_gio_uri}");
    scan.items[0].uri.clone_from(&raw_gio_uri);
    scan.conflicts[0].incoming_uri = raw_gio_uri;

    let outcome = run(&scan, &[Resolution::Replace]);
    assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result);
    assert!(outcome.result.recovery.is_empty(), "{:?}", outcome.result);
    assert_eq!(fs::read(&target_file).unwrap(), b"incoming");
    let Some(UndoRecord::Replace { replaced, .. }) = outcome.undo else {
        panic!("expected Replace undo record: {:?}", outcome.undo);
    };
    assert_eq!(replaced, &[target_file]);
}

/// What every file below `folder` holds, by its path in it.
fn contents(folder: &Path) -> std::collections::BTreeMap<String, String> {
    fn walk(base: &Path, folder: &Path, found: &mut std::collections::BTreeMap<String, String>) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(base, &path, found);
            } else {
                let name = path.strip_prefix(base).unwrap().to_string_lossy().into_owned();
                found.insert(name, fs::read_to_string(&path).unwrap());
            }
        }
    }
    let mut found = std::collections::BTreeMap::new();
    walk(folder, folder, &mut found);
    found
}

/// The transfer of `names` of the source, one job, whose late conflicts
/// are all answered with `answer`.
fn transfer_answering(
    mode: TransferMode,
    folders: &Folders,
    names: &[&str],
    answer: Resolution,
    context: &OperationContext,
) -> ox_core::ops::TransferOutcome {
    let scan = scan(mode, &folders.source(), names, &folders.destination());
    let first = block_on(run_free_items(&scan, context, |_| {})).expect("the free items");
    let answers = vec![answer; first.plan().conflicts.len()];
    assert!(!answers.is_empty(), "the later items meet the earlier ones");
    block_on(run_answered_items(&answers, first, context, |_| {})).expect("the answers")
}

/// Items of one name from several folders in one job: Replace puts the
/// last one in place, and Undo puts every file that still exists back
/// where it was with its own contents. One that was overwritten is named
/// as gone, and nothing else takes its place.
///
/// parity: OPS-026, OPS-028, OPS-029
#[test]
fn undo_untangles_items_of_one_job_that_replaced_each_other() {
    require_private_trash();
    let names = ["a/report.txt", "b/report.txt", "c/report.txt"];
    for (mode, recycles, count, existing) in [
        (TransferMode::Move, true, 3, false),
        (TransferMode::Move, true, 3, true),
        (TransferMode::Move, false, 2, false),
        (TransferMode::Move, false, 3, true),
        (TransferMode::Copy, true, 3, true),
        (TransferMode::Copy, false, 2, false),
        (TransferMode::Copy, false, 3, true),
    ] {
        let case = format!("{mode:?}, recycles {recycles}, {count} items, one there before {existing}");
        let names = &names[..count];
        let folders = Folders::new();
        let (src, dst) = (folders.source(), folders.destination());
        for name in names {
            write(&src.join(name), format!("from {name}").as_bytes());
        }
        if existing {
            write(&dst.join("report.txt"), b"there before");
        }
        let (src_before, dst_before) = (contents(&src), contents(&dst));
        let context = if recycles {
            OperationContext::default()
        } else {
            overwriting()
        };

        let outcome = transfer_answering(mode, &folders, names, Resolution::Replace, &context);

        assert!(
            outcome.result.errors.is_empty(),
            "{case}: {:?}",
            outcome.result.errors
        );
        let last = format!("from {}", names[count - 1]);
        assert_eq!(
            fs::read_to_string(dst.join("report.txt")).unwrap(),
            last,
            "{case}"
        );
        let record = outcome.undo.expect("one step to undo");
        let lost_moves = if mode == TransferMode::Move && !recycles {
            count - 1
        } else {
            0
        };
        let lost = lost_moves + usize::from(existing && !recycles);
        assert_eq!(
            record.overwritten().len(),
            lost,
            "{case}: {:?}",
            record.overwritten()
        );

        let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");
        assert!(
            undone.result.errors.is_empty(),
            "{case}: {:?}",
            undone.result.errors
        );
        let mut src_after = src_before.clone();
        for name in &names[..lost_moves] {
            src_after.remove(*name);
        }
        assert_eq!(contents(&src), src_after, "{case}");
        if recycles {
            assert_eq!(contents(&dst), dst_before, "{case}");
        }

        // By a Redo another program's file may be at the place they shared.
        if recycles {
            assert!(undone.inverse.is_none(), "{case}: no Redo");
        }
    }
}

/// The same with folders: the second merges into the first one of the
/// same job, and Undo separates them again, with each file's contents.
///
/// parity: OPS-026, OPS-029
#[test]
fn undo_separates_folders_of_one_job_that_merged() {
    require_private_trash();
    for (mode, answer, recycles) in [
        (TransferMode::Move, Resolution::Replace, true),
        (TransferMode::Move, Resolution::Replace, false),
        (TransferMode::Move, Resolution::Skip, true),
        (TransferMode::Move, Resolution::KeepBoth, true),
        (TransferMode::Copy, Resolution::Replace, true),
    ] {
        let case = format!("{mode:?}, {answer:?}, recycles {recycles}");
        let folders = Folders::new();
        let (src, dst) = (folders.source(), folders.destination());
        write(&src.join("a/Album/one.txt"), b"a's one");
        write(&src.join("a/Album/two.txt"), b"a's two");
        write(&src.join("b/Album/two.txt"), b"b's two");
        write(&src.join("b/Album/three.txt"), b"b's three");
        let before = contents(&src);
        let context = if recycles {
            OperationContext::default()
        } else {
            overwriting()
        };

        let outcome = transfer_answering(mode, &folders, &["a/Album", "b/Album"], answer, &context);

        assert!(
            outcome.result.errors.is_empty(),
            "{case}: {:?}",
            outcome.result.errors
        );
        assert_eq!(contents(&dst)["Album/three.txt"], "b's three", "{case}");
        let record = outcome.undo.expect("one step to undo");
        let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");
        assert!(
            undone.result.errors.is_empty(),
            "{case}: {:?}",
            undone.result.errors
        );
        let mut expected = before.clone();
        if mode == TransferMode::Move && !recycles {
            expected.remove("a/Album/two.txt");
            assert_eq!(record.overwritten().len(), 1, "{case}");
        }
        assert_eq!(contents(&src), expected, "{case}");
        if mode == TransferMode::Move {
            assert!(undone.inverse.is_none(), "{case}: no Redo");
        }
        assert!(contents(&dst).is_empty(), "{case}: {:?}", contents(&dst));
    }
}

/// An item that cannot go back keeps the ones it replaced from going to
/// a wrong place: its contents are never put where another item was.
///
/// parity: OPS-029
#[test]
fn an_undo_that_is_blocked_puts_no_other_contents_in_a_place() {
    require_private_trash();
    for folder in ["", "Album/"] {
        let folders = Folders::new();
        let (src, dst) = (folders.source(), folders.destination());
        let (first, second) = (format!("a/{folder}report.txt"), format!("b/{folder}report.txt"));
        write(&src.join(&first), b"a's");
        write(&src.join(&second), b"b's");
        let names = if folder.is_empty() {
            [first.as_str(), second.as_str()]
        } else {
            ["a/Album", "b/Album"]
        };
        let context = OperationContext::default();
        let outcome = transfer_answering(
            TransferMode::Move,
            &folders,
            &names,
            Resolution::Replace,
            &context,
        );
        write(&src.join(&second), b"a new one");

        let record = outcome.undo.expect("one step to undo");
        let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");

        assert!(!undone.result.errors.is_empty());
        assert!(!src.join(&first).exists(), "{:?}", contents(&src));
        assert_eq!(fs::read(src.join(&second)).unwrap(), b"a new one");
        let kept = dst.join(format!("{folder}report.txt"));
        assert_eq!(fs::read(&kept).unwrap(), b"b's");
        assert_eq!(recycled_now(&kept), 1, "a's is still in the Recycle Bin");
    }
}

/// Skip and Cancel after the first of two items of one name moved: Undo
/// takes back only that one.
///
/// parity: OPS-026, OPS-029
#[test]
fn skipping_or_cancelling_the_second_of_one_name_undoes_only_the_first() {
    for cancels in [false, true] {
        let folders = Folders::new();
        let (src, dst) = (folders.source(), folders.destination());
        write(&src.join("a/report.txt"), b"a's");
        write(&src.join("b/report.txt"), b"b's");
        let before = contents(&src);
        let context = OperationContext::default();
        let names = ["a/report.txt", "b/report.txt"];
        let outcome = if cancels {
            let scan = scan(TransferMode::Move, &src, &names, &dst);
            block_on(run_free_items(&scan, &context, |_| {}))
                .expect("the free items")
                .into_outcome(&context)
        } else {
            transfer_answering(TransferMode::Move, &folders, &names, Resolution::Skip, &context)
        };
        assert_eq!(fs::read(dst.join("report.txt")).unwrap(), b"a's");
        let undone = block_on(reverse(&outcome.undo.unwrap(), &context, |_| {})).expect("an undo");
        assert!(undone.result.errors.is_empty(), "{:?}", undone.result.errors);
        assert_eq!(contents(&src), before);
        assert!(contents(&dst).is_empty());
    }
}

/// A folder made inside a folder already being merged, after the check:
/// the move still removes both emptied source folders, the inner first.
///
/// parity: OPS-027
#[test]
fn a_folder_merged_late_inside_a_merged_one_leaves_no_empty_folder() {
    for depth in ["Sub", "Sub/Deeper"] {
        let folders = Folders::new();
        let (src, dst) = (folders.source(), folders.destination());
        write(&src.join("Album").join(depth).join("new.txt"), b"new");
        write(&dst.join("Album/there.txt"), b"there");
        let context = OperationContext::default();
        let scan = scan(TransferMode::Move, &src, &["Album"], &dst);
        fs::create_dir_all(dst.join("Album").join(depth)).unwrap();

        let first = block_on(run_free_items(&scan, &context, |_| {})).expect("the free items");
        assert!(!first.plan().has_conflicts());
        let outcome = block_on(run_answered_items(&[], first, &context, |_| {})).expect("the rest");

        assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
        assert!(!src.join("Album").exists(), "{depth}: the emptied folder is gone");
        assert!(outcome.result.done.contains(&file_uri(&src.join("Album"))));
        let undone = block_on(reverse(&outcome.undo.unwrap(), &context, |_| {})).expect("an undo");
        assert!(undone.result.errors.is_empty(), "{:?}", undone.result.errors);
        assert_eq!(
            contents(&src),
            [(format!("Album/{depth}/new.txt"), "new".to_owned())].into()
        );
    }
}

/// On a drive that tells "Report.txt" from "report.txt" they are two
/// places: the third item meets the first, not the second, and Undo keeps
/// them apart, also when one of them cannot go back.
///
/// parity: OPS-026, OPS-029
#[test]
fn names_that_differ_only_in_case_stay_two_places_to_undo() {
    require_private_trash();
    let names = ["a/Report.txt", "b/report.txt", "c/Report.txt"];
    for (mode, recycles) in [
        (TransferMode::Move, true),
        (TransferMode::Move, false),
        (TransferMode::Copy, true),
    ] {
        let case = format!("{mode:?}, recycles {recycles}");
        let folders = Folders::new();
        let (src, dst) = (folders.source(), folders.destination());
        for name in names {
            write(&src.join(name), format!("from {name}").as_bytes());
        }
        let mut before = contents(&src);
        let context = if recycles {
            OperationContext::default()
        } else {
            overwriting()
        };
        let outcome = transfer_answering(mode, &folders, &names, Resolution::Replace, &context);
        assert_eq!(contents(&dst)["Report.txt"], "from c/Report.txt", "{case}");
        assert_eq!(contents(&dst)["report.txt"], "from b/report.txt", "{case}");

        let record = outcome.undo.expect("one step to undo");
        let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");
        assert!(
            undone.result.errors.is_empty(),
            "{case}: {:?}",
            undone.result.errors
        );
        if mode == TransferMode::Move && !recycles {
            before.remove("a/Report.txt");
            assert_eq!(record.overwritten().len(), 1, "{case}");
        }
        assert_eq!(contents(&src), before, "{case}");
        assert!(contents(&dst).is_empty(), "{case}: {:?}", contents(&dst));
    }

    // The third cannot go back: only the first waits for it.
    let folders = Folders::new();
    let (src, dst) = (folders.source(), folders.destination());
    for name in names {
        write(&src.join(name), format!("from {name}").as_bytes());
    }
    let context = OperationContext::default();
    let outcome = transfer_answering(
        TransferMode::Move,
        &folders,
        &names,
        Resolution::Replace,
        &context,
    );
    write(&src.join("c/Report.txt"), b"a new one");
    block_on(reverse(&outcome.undo.unwrap(), &context, |_| {})).expect("an undo");
    assert_eq!(contents(&src)["b/report.txt"], "from b/report.txt");
    assert!(!src.join("a/Report.txt").exists());
    assert_eq!(
        contents(&dst),
        [("Report.txt".to_owned(), "from c/Report.txt".to_owned())].into()
    );
}

/// Two folders whose names differ only in case, one new and one merged:
/// what the merged one replaced comes back, and only that copy's files go.
///
/// parity: OPS-026, OPS-029
#[test]
fn a_copied_folder_is_not_taken_for_one_of_another_case() {
    require_private_trash();
    for (mode, recycles) in [
        (TransferMode::Copy, true),
        (TransferMode::Move, true),
        (TransferMode::Copy, false),
    ] {
        let case = format!("{mode:?}, recycles {recycles}");
        let folders = Folders::new();
        let (src, dst) = (folders.source(), folders.destination());
        for name in ["X.txt", "x.txt"] {
            write(&src.join("A").join(name), b"in A");
            write(&src.join("a").join(name), b"in a");
            write(
                &dst.join("a").join(name),
                format!("{name} there before").as_bytes(),
            );
        }
        write(&src.join("a/new.txt"), b"new");
        let before = (contents(&src), contents(&dst));
        let context = if recycles {
            OperationContext::default()
        } else {
            overwriting()
        };
        let outcome = transfer_answering(mode, &folders, &["A", "a"], Resolution::Replace, &context);
        let record = outcome.undo.expect("one step to undo");
        let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");
        assert!(
            undone.result.errors.is_empty(),
            "{case}: {:?}",
            undone.result.errors
        );
        assert_eq!(contents(&src), before.0, "{case}");
        if recycles {
            assert_eq!(contents(&dst), before.1, "{case}");
        } else {
            let left: Vec<String> = contents(&dst).into_keys().collect();
            assert_eq!(left, ["a/X.txt", "a/x.txt"], "{case}");
        }
    }
}

/// A folder and a file in it, both chosen, and a folder of that name made
/// in the destination after the check: a copy puts the file in both places
/// it was chosen for, a move in the first one it reaches, and Undo takes
/// it all back.
///
/// parity: OPS-026, OPS-027, OPS-029
#[test]
fn a_file_chosen_with_its_folder_is_never_left_out_when_the_folder_merges_late() {
    require_private_trash();
    for mode in [TransferMode::Copy, TransferMode::Move] {
        for names in [["Album", "Album/track.txt"], ["Album/track.txt", "Album"]] {
            for also_taken in [false, true] {
                let case = format!("{mode:?} {names:?}, the file's name taken too {also_taken}");
                let folders = Folders::new();
                let (src, dst) = (folders.source(), folders.destination());
                write(&src.join("Album/track.txt"), b"track");
                write(&src.join("Album/other.txt"), b"other");
                let before = contents(&src);
                let context = OperationContext::default();
                let scan = scan(mode, &src, &names, &dst);
                write(&dst.join("Album/there.txt"), b"there");
                if also_taken {
                    write(&dst.join("track.txt"), b"another program's");
                }
                let dst_before = contents(&dst);

                let first = block_on(run_free_items(&scan, &context, |_| {})).expect("the free items");
                let answers = vec![Resolution::Replace; first.plan().conflicts.len()];
                let outcome =
                    block_on(run_answered_items(&answers, first, &context, |_| {})).expect("the answers");

                let now = contents(&dst);
                assert_eq!(now["Album/other.txt"], "other", "{case}");
                assert_eq!(now["Album/there.txt"], "there", "{case}");
                let places = ["track.txt", "Album/track.txt"];
                let arrived = places.map(|place| now.get(place).is_some_and(|text| text == "track"));
                if mode == TransferMode::Copy {
                    assert_eq!(arrived, [true, true], "{case}: {now:?}");
                    assert!(
                        outcome.result.errors.is_empty(),
                        "{case}: {:?}",
                        outcome.result.errors
                    );
                } else {
                    assert!(arrived[0] || arrived[1], "{case}: {now:?}");
                    assert!(!src.join("Album").exists(), "{case}: {:?}", contents(&src));
                    // The place it could not go to as well is told about,
                    // and what was there is still there.
                    assert_eq!(outcome.result.errors.is_empty(), !also_taken, "{case}");
                    if also_taken {
                        assert_eq!(now["track.txt"], "another program's", "{case}");
                    }
                }
                let undone = block_on(reverse(&outcome.undo.expect("one step"), &context, |_| {}));
                let undone = undone.expect("an undo");
                assert!(
                    undone.result.errors.is_empty(),
                    "{case}: {:?}",
                    undone.result.errors
                );
                assert_eq!((contents(&src), contents(&dst)), (before, dst_before), "{case}");
            }
        }
    }
}

/// With replaced files going to the Recycle Bin, Replace overwrites nothing
/// for good when what it finds is no longer what the user was asked about:
/// two folders by then keep their files, and it is said; an item that is
/// gone makes room.
///
/// parity: OPS-028
#[test]
fn replace_overwrites_nothing_when_the_items_changed_since_the_question() {
    require_private_trash();
    for mode in [TransferMode::Copy, TransferMode::Move] {
        for became_folders in [true, false] {
            let folders = Folders::new();
            let (src, dst) = (folders.source(), folders.destination());
            write(&src.join("Plan"), b"new");
            write(&dst.join("Plan"), b"old");
            let context = OperationContext::default();
            let scan = scan(mode, &src, &["Plan"], &dst);
            let first = block_on(run_free_items(&scan, &context, |_| {})).expect("the free items");
            assert_eq!(first.plan().conflicts.len(), 1);
            fs::remove_file(dst.join("Plan")).unwrap();
            if became_folders {
                fs::remove_file(src.join("Plan")).unwrap();
                write(&src.join("Plan/inside.txt"), b"new inside");
                write(&dst.join("Plan/inside.txt"), b"old inside");
            }

            let answered = run_answered_items(&[Resolution::Replace], first, &context, |_| {});
            let outcome = block_on(answered).expect("the answer");

            if became_folders {
                assert_eq!(fs::read(dst.join("Plan/inside.txt")).unwrap(), b"old inside");
                assert_eq!(fs::read(src.join("Plan/inside.txt")).unwrap(), b"new inside");
                let said = "Plan: An item named “Plan” already exists. Nothing was overwritten.";
                assert_eq!(outcome.result.errors, [said], "{mode:?}");
            } else {
                assert_eq!(fs::read(dst.join("Plan")).unwrap(), b"new", "{mode:?}");
                assert!(outcome.result.errors.is_empty(), "{:?}", outcome.result.errors);
            }
        }
    }
}

/// The private Recycle Bin's folders, `files` and `info`.
fn bin_folders() -> [std::path::PathBuf; 2] {
    let data = std::env::var_os("XDG_DATA_HOME").expect("a private data folder");
    ["files", "info"].map(|folder| Path::new(&data).join("Trash").join(folder))
}

/// Another program empties the Recycle Bin, and another file goes there
/// under the name that became free: Undo never takes it for the replaced
/// file, whether it came from elsewhere or from the very same place. It
/// stays in the Recycle Bin, and Undo says the old one is gone.
///
/// parity: OPS-028, OPS-029
#[test]
fn an_undo_never_restores_another_file_under_a_reused_recycle_bin_name() {
    require_private_trash();
    for from_same_place in [false, true] {
        let name = if from_same_place {
            "ledger two.txt"
        } else {
            "ledger.txt"
        };
        let folders = Folders::new();
        let (src, dst) = (folders.source(), folders.destination());
        for folder in ["a", "b", "c"] {
            write(&src.join(folder).join(name), format!("from {folder}").as_bytes());
        }
        let context = OperationContext::default();
        let names = [format!("a/{name}"), format!("b/{name}")];
        let names = names.each_ref().map(String::as_str);
        let outcome = transfer_answering(
            TransferMode::Move,
            &folders,
            &names,
            Resolution::Replace,
            &context,
        );
        let record = outcome.undo.expect("one step to undo");

        let [files, info] = bin_folders();
        assert_eq!(fs::read(files.join(name)).unwrap(), b"from a");
        let other = if from_same_place {
            // Deleted from the destination while b's file is set aside.
            fs::rename(dst.join(name), dst.join("aside")).unwrap();
            fs::rename(src.join("c").join(name), dst.join(name)).unwrap();
            dst.join(name)
        } else {
            src.join("c").join(name)
        };
        fs::remove_file(files.join(name)).unwrap();
        fs::remove_file(info.join(format!("{name}.trashinfo"))).unwrap();
        gio::prelude::FileExt::trash(&gio::File::for_path(&other), gio::Cancellable::NONE).unwrap();
        assert_eq!(
            fs::read(files.join(name)).unwrap(),
            b"from c",
            "the name is used again"
        );
        if from_same_place {
            fs::rename(dst.join("aside"), dst.join(name)).unwrap();
        }

        let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");

        let said = format!("{name}: It is no longer in the Recycle Bin.");
        assert_eq!(undone.result.errors, [said]);
        assert!(!src.join("a").join(name).exists(), "{:?}", contents(&src));
        assert_eq!(fs::read(src.join("b").join(name)).unwrap(), b"from b");
        assert!(contents(&dst).is_empty(), "{:?}", contents(&dst));
        assert_eq!(
            fs::read(files.join(name)).unwrap(),
            b"from c",
            "left in the Recycle Bin"
        );
        fs::remove_file(files.join(name)).unwrap();
        fs::remove_file(info.join(format!("{name}.trashinfo"))).unwrap();
    }
}

/// The default context, in which `act` runs as another program would,
/// before each item is touched, with the item's address.
fn with_another_program(act: impl Fn(&str) + Send + Sync + 'static) -> OperationContext {
    OperationContext::new(ox_core::ops::WriteProtection::new(move |uri| {
        act(uri);
        Ok(())
    }))
}

/// Another program takes the name the moment the first item went to the
/// Recycle Bin for the second: neither goes in, the first stays in the
/// Recycle Bin, and Undo moves neither that program's file nor anything
/// else to the first one's place. Once that file is gone, Undo brings the
/// first one all the way back.
///
/// parity: OPS-028, OPS-029
#[test]
fn an_undo_leaves_a_file_that_took_the_place_during_a_replace_alone() {
    require_private_trash();
    for mode in [TransferMode::Move, TransferMode::Copy] {
        for leaves_again in [false, true] {
            let case = format!("{mode:?}, leaves again {leaves_again}");
            let folders = Folders::new();
            let (src, dst) = (folders.source(), folders.destination());
            write(&src.join("a/minutes.txt"), b"from a");
            write(&src.join("b/minutes.txt"), b"from b");
            let before = contents(&src);
            let place = dst.join("minutes.txt");
            let (was_there, taken) = (std::sync::atomic::AtomicBool::new(false), place.clone());
            let context = with_another_program(move |_| {
                use std::sync::atomic::Ordering;
                if taken.exists() {
                    was_there.store(true, Ordering::Relaxed);
                } else if was_there.swap(false, Ordering::Relaxed) {
                    fs::write(&taken, b"another program's").unwrap();
                }
            });
            let names = ["a/minutes.txt", "b/minutes.txt"];

            let outcome = transfer_answering(mode, &folders, &names, Resolution::Replace, &context);

            assert_eq!(fs::read(&place).unwrap(), b"another program's", "{case}");
            assert!(!outcome.result.errors.is_empty(), "{case}: it is said");
            assert_eq!(fs::read(src.join("b/minutes.txt")).unwrap(), b"from b");
            if leaves_again {
                fs::remove_file(&place).unwrap();
            }
            let Some(record) = outcome.undo else {
                assert_eq!((mode, contents(&src)), (TransferMode::Copy, before), "{case}");
                continue;
            };
            let undone = block_on(reverse(&record, &OperationContext::default(), |_| {})).expect("an undo");
            if leaves_again {
                assert!(
                    undone.result.errors.is_empty(),
                    "{case}: {:?}",
                    undone.result.errors
                );
                assert_eq!(contents(&src), before, "{case}");
                assert!(contents(&dst).is_empty(), "{case}");
            } else {
                assert!(!undone.result.errors.is_empty(), "{case}: it is said");
                assert_eq!(fs::read(&place).unwrap(), b"another program's", "{case}");
                let now = contents(&src);
                assert!(!now.contains_key("a/minutes.txt"), "{case}: {now:?}");
                assert_eq!(recycled_now(&place), 1, "{case}: a's is still in the Recycle Bin");
            }
        }
    }
}

/// After a move in which one item replaced another, a file edited in place
/// goes back with the edit, and another file that took its place is left
/// alone, also when it was made by a program that saves by replacing.
///
/// parity: OPS-028, OPS-029
#[test]
fn an_undo_takes_an_edited_file_back_and_leaves_another_one_alone() {
    require_private_trash();
    for is_replaced in [false, true] {
        let folders = Folders::new();
        let (src, dst) = (folders.source(), folders.destination());
        write(&src.join("a/budget.txt"), b"from a");
        write(&src.join("b/budget.txt"), b"from b");
        let context = OperationContext::default();
        let names = ["a/budget.txt", "b/budget.txt"];
        let outcome = transfer_answering(
            TransferMode::Move,
            &folders,
            &names,
            Resolution::Replace,
            &context,
        );
        let place = dst.join("budget.txt");
        if is_replaced {
            fs::write(dst.join("new"), b"another file").unwrap();
            fs::rename(dst.join("new"), &place).unwrap();
        } else {
            fs::write(&place, b"from b, edited").unwrap();
        }

        let record = outcome.undo.expect("one step to undo");
        let undone = block_on(reverse(&record, &context, |_| {})).expect("an undo");

        if is_replaced {
            let folder = dst.file_name().unwrap().to_string_lossy();
            let said =
                format!("Undo left “budget.txt” in “{folder}”, because it was changed or replaced since.");
            let errors = &undone.result.errors;
            assert!(errors[0].ends_with(&said), "{errors:?}");
            assert_eq!(fs::read(&place).unwrap(), b"another file");
            assert!(contents(&src).is_empty(), "{:?}", contents(&src));
            assert_eq!(recycled_now(&place), 1, "a's is still in the Recycle Bin");
        } else {
            assert!(undone.result.errors.is_empty(), "{:?}", undone.result.errors);
            assert_eq!(fs::read(src.join("a/budget.txt")).unwrap(), b"from a");
            assert_eq!(fs::read(src.join("b/budget.txt")).unwrap(), b"from b, edited");
            assert!(contents(&dst).is_empty(), "{:?}", contents(&dst));
        }
    }
}
