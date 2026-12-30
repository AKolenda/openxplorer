// SPDX-License-Identifier: AGPL-3.0-only
//! Copy, move and permanent delete on local files: staging, links, modes,
//! special files and cancellation. Ports the cases of `TransferTests` in
//! `v2.0.0:desktop/tests/test_operations.py` that the other case files do not.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use ox_core::transfer::{Cancellation, ConflictPolicy, Node, NodeInfo, Operation, TransferError, MAX_DEPTH};

use crate::transfer_support::{
    local::{self, local_path_of, LocalNode, Provider},
    *,
};

/// Ported from `v2.0.0:desktop/tests/test_operations.py::TransferTests::test_copy_file`.
///
/// parity: XFER-001
#[test]
fn a_copied_file_arrives_complete_and_leaves_no_staging() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("data.bin");
    let content = random_bytes(35_000);
    fs::write(&source, &content).unwrap();

    let result = fixture.copy(local::local(), &[&source], ConflictPolicy::Skip);

    assert!(result.errors.is_empty(), "{result:?}");
    assert_eq!(result.done, [file_uri(&source)]);
    assert_eq!(
        fs::read(fixture.destination_folder.join("data.bin")).unwrap(),
        content
    );
    fixture.assert_no_staging();
}

/// Ports `test_recursive_copy_includes_hidden`,
/// `test_symlink_copied_not_followed` and
/// `test_nested_symlink_loop_not_traversed`.
///
/// parity: XFER-001, XFER-005, XFER-017
#[test]
fn recursive_copy_preserves_sources_hidden_files_links_and_modes() {
    let fixture = Fixture::new();
    let _access = RestoreOwnerAccess::new(&fixture.root);
    let folder = fixture.source_folder.join("tree");
    let nested = folder.join("nested");
    fs::create_dir_all(&nested).unwrap();
    write(&nested.join(".hidden"), "hidden content");
    symlink("..", nested.join("loop")).unwrap();
    symlink("missing", nested.join("dangling")).unwrap();
    set_mode(&folder, 0o750);
    set_mode(&nested, 0o500);
    let mut engine = fixture.engine(local::local());

    let result = fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip));

    assert!(result.errors.is_empty(), "{result:?}");
    assert_eq!(result.done, [file_uri(&folder)]);
    assert_eq!(read(&nested.join(".hidden")), "hidden content");
    let copied = fixture.destination_folder.join("tree/nested");
    assert_eq!(read(&copied.join(".hidden")), "hidden content");
    assert_eq!(fs::read_link(copied.join("loop")).unwrap(), Path::new(".."));
    assert_eq!(
        fs::read_link(copied.join("dangling")).unwrap(),
        Path::new("missing")
    );
    assert_eq!(mode_of(&fixture.destination_folder.join("tree")), 0o750);
    assert_eq!(mode_of(&copied), 0o500);
    fixture.assert_no_staging();
}

/// Ported from `v2.0.0:desktop/tests/test_operations.py::TransferTests::test_duplicate_sources_deduplicated`.
///
/// parity: XFER-019
#[test]
fn a_source_selected_twice_is_copied_once() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("a");
    write(&source, "a");

    let result = fixture.copy(local::local(), &[&source, &source], ConflictPolicy::Skip);

    assert_eq!(result.done, [file_uri(&source)]);
    assert!(
        result.errors.is_empty() && result.skipped.is_empty(),
        "{result:?}"
    );
    assert_eq!(list(&fixture.destination_folder), ["a"]);
}

/// Ported from `v2.0.0:desktop/tests/test_operations.py::TransferTests::test_move_native`.
///
/// parity: XFER-011
#[test]
fn a_move_takes_the_item_out_of_its_folder() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("a");
    write(&source, "a");
    let mut engine = fixture.engine(local::local());

    let result = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

    assert_eq!(result.done, [file_uri(&source)]);
    assert!(!exists_without_following_links(&source));
    assert_eq!(read(&fixture.destination_folder.join("a")), "a");
}

/// Ported from `v2.0.0:desktop/tests/test_operations.py::TransferTests::test_trash_unsupported_no_delete`: where the backend has no
/// Trash, the item is kept, never permanently deleted instead.
///
/// parity: XFER-014
#[test]
fn unsupported_trash_never_falls_back_to_delete() {
    let fixture = Fixture::new();
    let original = fixture.source_folder.join("original");
    write(&original, "keep");
    let mut engine = fixture.engine(local::local());

    let trash = fixture.run(&mut engine, &[&original], Request::Trash);

    assert!(trash.done.is_empty());
    assert!(trash.errors[0].contains("no delete fallback"));
    assert_eq!(read(&original), "keep");
}

/// Deleting a link removes the link and never its target.
///
/// parity: XFER-015, XFER-017
#[test]
fn deleting_a_link_keeps_its_target() {
    let fixture = Fixture::new();
    let original = fixture.source_folder.join("original");
    write(&original, "keep");
    let link = fixture.source_folder.join("link");
    symlink(&original, &link).unwrap();
    let mut engine = fixture.engine(local::local());

    let deleted = fixture.run(&mut engine, &[&link], Request::Delete);

    assert_eq!(deleted.done, [file_uri(&link)]);
    assert!(!exists_without_following_links(&link));
    assert_eq!(read(&original), "keep");
}

/// Ports `test_delete_removes_tree_permanently` and
/// `test_delete_does_not_need_a_destination`.
///
/// parity: XFER-015
#[test]
fn permanent_delete_removes_folders_and_files_without_a_destination() {
    let fixture = Fixture::new();
    let tree = fixture.source_folder.join("tree");
    fs::create_dir_all(tree.join("sub")).unwrap();
    write(&tree.join("a"), "a");
    write(&tree.join("sub/b"), "b");
    let loose = fixture.source_folder.join("loose");
    write(&loose, "x");
    let mut engine = fixture.engine(local::local());

    let result = engine
        .run(
            Operation::Delete,
            &[file_uri(&tree), file_uri(&loose)],
            &fixture.cancel,
        )
        .expect("a permanent delete needs no destination");

    assert_eq!(result.done.len(), 2, "{result:?}");
    assert!(result.errors.is_empty(), "{result:?}");
    assert!(!exists_without_following_links(&tree));
    assert!(!exists_without_following_links(&loose));
}

/// Records every item whose kind is asked, like a share that pays a round
/// trip for each question.
#[derive(Default)]
struct CountedQuestions {
    asked: Mutex<Vec<PathBuf>>,
}

impl Provider for CountedQuestions {
    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        self.asked.lock().expect("question log").push(local_path_of(node));
        node.local_info(cancel)
    }
}

/// Deleting many files on a share was slow because each file was asked
/// what it is once to start it and again by the protected-location check.
/// The kind found when the item started is reused.
///
/// parity: XFER-015, XFER-020
#[test]
fn a_protected_location_check_does_not_ask_again_what_a_deleted_file_is() {
    let fixture = Fixture::new();
    let first = fixture.source_folder.join("first.sql");
    let second = fixture.source_folder.join("second.sql");
    write(&first, "1");
    write(&second, "2");
    let counted = Arc::new(CountedQuestions::default());
    let mut engine = fixture
        .engine(counted.clone())
        .with_write_guard(|_uri: &str| Ok(()));

    let deleted = fixture.run(&mut engine, &[&first, &second], Request::Delete);

    assert_eq!(deleted.done.len(), 2, "{deleted:?}");
    assert!(!exists_without_following_links(&first));
    assert!(!exists_without_following_links(&second));
    assert_eq!(*counted.asked.lock().expect("question log"), [first, second]);
}

/// Turns `file` into a folder holding a protected `.snapshot` right after
/// the engine first asks what it is, as another program could.
struct BecomesAFolder {
    file: PathBuf,
    swapped: Mutex<bool>,
}

impl BecomesAFolder {
    fn new(file: &Path) -> Arc<Self> {
        Arc::new(Self {
            file: file.to_owned(),
            swapped: Mutex::new(false),
        })
    }
}

impl Provider for BecomesAFolder {
    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        let info = node.local_info(cancel);
        let mut swapped = self.swapped.lock().expect("swap flag");
        if local_path_of(node) == self.file && !*swapped {
            *swapped = true;
            fs::remove_file(&self.file).unwrap();
            fs::create_dir_all(self.file.join(".snapshot")).unwrap();
            write(&self.file.join(".snapshot/version"), "backup");
        }
        info
    }
}

/// Refuses anything inside a `.snapshot` folder.
fn snapshot_guard(uri: &str) -> Result<(), TransferError> {
    if uri.contains(".snapshot") {
        Err(TransferError::failed("Protected snapshot."))
    } else {
        Ok(())
    }
}

/// A file that became a folder with a protected item after it was
/// selected is neither emptied by a permanent delete, which reuses the
/// kind found at selection, nor trashed, which asks again.
///
/// parity: XFER-014, XFER-015, XFER-020
#[test]
fn a_file_that_becomes_a_folder_with_a_protected_item_is_kept() {
    for request in [Request::Delete, Request::Trash] {
        let fixture = Fixture::new();
        let file = fixture.source_folder.join("report.sql");
        write(&file, "data");
        let mut engine = fixture
            .engine(BecomesAFolder::new(&file))
            .with_write_guard(snapshot_guard);

        let result = fixture.run(&mut engine, &[&file], request);

        assert!(result.done.is_empty(), "{result:?}");
        assert_eq!(result.errors.len(), 1, "{result:?}");
        assert_eq!(read(&file.join(".snapshot/version")), "backup");
        if matches!(request, Request::Trash) {
            assert!(result.errors[0].contains("Protected snapshot."), "{result:?}");
        }
    }
}

/// Counts how often the details of an item are read.
#[derive(Debug, Default)]
struct CountsReads {
    reads: AtomicUsize,
}

impl Provider for CountsReads {
    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        node.local_info(cancel)
    }
}

/// Deleting reads each file when it starts on it, and does not ask again
/// for what Undo needs: over thousands of files that takes noticeably
/// longer.
///
/// parity: XFER-014
#[test]
fn deleting_a_file_reads_its_details_only_once() {
    let fixture = Fixture::new();
    let file = fixture.source_folder.join("notes.txt");
    write(&file, "data");
    let provider = Arc::new(CountsReads::default());
    let mut engine = fixture.engine(provider.clone());

    fixture.run(&mut engine, &[&file], Request::Trash);

    assert_eq!(provider.reads.load(Ordering::Relaxed), 1);
}

/// Ported from `v2.0.0:desktop/tests/test_operations.py::TransferTests::test_special_file_rejected_cleanup`: a special file is never
/// copied, and nothing is published or left staged.
///
/// parity: XFER-018
#[test]
fn a_special_file_is_refused_and_nothing_is_published() {
    let fixture = Fixture::new();
    let fifo = fixture.source_folder.join("pipe");
    make_fifo(&fifo);
    let mut engine = fixture.engine(local::local());

    let result = fixture.run(&mut engine, &[&fifo], Request::Copy(ConflictPolicy::Skip));

    assert!(result.done.is_empty());
    assert_eq!(result.errors.len(), 1);
    assert!(result.errors[0].contains("special files"));
    assert!(list(&fixture.destination_folder).is_empty());
    assert!(exists_without_following_links(&fifo));
}

/// A tree deeper than the nesting limit is refused, and nothing is
/// published or left staged.
#[test]
fn a_tree_deeper_than_the_nesting_limit_is_not_published() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("tree");
    let mut nested = source.clone();
    for _ in 0..=MAX_DEPTH + 1 {
        nested.push("d");
    }
    fs::create_dir_all(nested).unwrap();
    let mut engine = fixture.engine(local::local());

    let result = fixture.run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Skip));

    assert!(result.done.is_empty());
    assert_eq!(result.errors.len(), 1);
    assert!(result.errors[0].contains("nesting"));
    assert!(list(&fixture.destination_folder).is_empty());
}

/// Ported from `v2.0.0:desktop/tests/test_operations.py::TransferTests::test_copy_cancel_removes_partial_stage`: the user's
/// cancellation stops the copy between blocks, removes its staging and
/// starts no later item.
///
/// parity: OPS-022, XFER-001
#[test]
fn cancellation_during_copy_removes_partial_stage_and_stops_the_batch() {
    let fixture = Fixture::new();
    let first = fixture.source_folder.join("large");
    let later = fixture.source_folder.join("later");
    let content = random_bytes(32_768);
    fs::write(&first, &content).unwrap();
    write(&later, "later");
    let cancel = fixture.cancel.clone();
    let updates = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&updates);
    let mut engine = fixture.engine(local::local()).with_progress(move |progress| {
        if is_byte_progress(&progress) {
            cancel.cancel();
        }
        recorded.lock().unwrap().push(progress);
    });

    let result = fixture.run(
        &mut engine,
        &[&first, &later],
        Request::Copy(ConflictPolicy::Skip),
    );

    assert!(result.cancelled);
    assert!(result.done.is_empty());
    assert!(result.errors.is_empty(), "{result:?}");
    assert!(list(&fixture.destination_folder).is_empty());
    assert_eq!(fs::read(first).unwrap(), content);
    assert_eq!(read(&later), "later");
    let byte_updates = updates
        .lock()
        .unwrap()
        .iter()
        .filter(|event| is_byte_progress(event))
        .count();
    assert_eq!(byte_updates, 1);
}

/// One special file inside a folder no longer fails the whole folder, as
/// it did in `v2.0.0:desktop/tests/test_operations.py::TransferTests::test_failure_inside_tree_leaves_source`:
/// as in Windows Explorer, only that entry is left out, the rest of the
/// folder is copied and published, and the entry is reported by its path.
/// Without a question installed it is left out without asking.
///
/// parity: XFER-018, OPS-047
#[test]
fn a_special_file_inside_a_folder_is_left_out_and_the_rest_copied() {
    let fixture = Fixture::new();
    let tree = fixture.source_folder.join("tree");
    fs::create_dir_all(tree.join("inner")).unwrap();
    write(&tree.join("a"), "hello");
    write(&tree.join("inner").join("b"), "world");
    make_fifo(&tree.join("inner").join("pipe"));
    let mut engine = fixture.engine(local::local());

    let result = fixture.run(&mut engine, &[&tree], Request::Copy(ConflictPolicy::Skip));

    assert_eq!(result.done, [file_uri(&tree)], "{result:?}");
    assert_eq!(result.errors.len(), 1, "{result:?}");
    assert!(result.errors[0].starts_with("tree/inner/pipe: "), "{result:?}");
    assert!(result.errors[0].contains("special files"), "{result:?}");
    let copy = fixture.destination_folder.join("tree");
    assert_eq!(read(&copy.join("a")), "hello");
    assert_eq!(read(&copy.join("inner").join("b")), "world");
    assert_eq!(list(&copy.join("inner")), ["b"]);
    assert_eq!(read(&tree.join("a")), "hello");
    fixture.assert_no_staging();
}

/// Ported from `v2.0.0:desktop/tests/test_operations.py::TransferTests::test_cancel_before_start`:
/// a run cancelled before it starts is
/// refused while the destination is checked, before anything is touched.
///
/// parity: OPS-022
#[test]
fn a_run_cancelled_before_it_starts_changes_nothing() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("a");
    write(&source, "a");
    fixture.cancel.cancel();
    let mut engine = fixture.engine(local::local());

    let refused = fixture.try_run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Skip));

    assert_eq!(refused, Err(TransferError::Cancelled));
    assert!(list(&fixture.destination_folder).is_empty());
    assert_eq!(read(&source), "a");
}

/// Records the path of every file copy, like `Watching` in
/// `test_local_destinations_keep_directory_staging`.
#[derive(Default)]
struct WatchedLocal {
    targets: Mutex<Vec<PathBuf>>,
}

impl Provider for WatchedLocal {
    fn copy_file(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        self.targets
            .lock()
            .expect("target log")
            .push(local_path_of(target));
        node.local_copy_file(target, cancel, progress)
    }
}

/// Ported from `v2.0.0:desktop/tests/test_device_staging.py::DeviceStagingTests::test_local_destinations_keep_directory_staging`.
///
/// parity: XFER-001
#[test]
fn local_destinations_keep_a_private_staging_folder_with_a_payload() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("a");
    write(&source, "a");
    let watched = Arc::new(WatchedLocal::default());

    let result = fixture.copy(watched.clone(), &[&source], ConflictPolicy::Skip);

    assert!(result.errors.is_empty(), "{result:?}");
    let targets = watched.targets.lock().expect("target log");
    assert_eq!(targets[0].file_name(), Some("payload".as_ref()));
    let folder = targets[0].parent().expect("payload has a parent");
    assert!(is_staging_path(folder), "{}", folder.display());
    assert_eq!(folder.parent(), Some(fixture.destination_folder.as_path()));
    assert_eq!(read(&fixture.destination_folder.join("a")), "a");
}
