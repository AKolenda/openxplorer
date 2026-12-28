// SPDX-License-Identifier: AGPL-3.0-only
//! Failure injection at the copy, publication and reversible replacement
//! boundaries. Ports the failure cases of `TransferTests` in
//! `v2.0.0:desktop/tests/test_operations.py` and adds the native adversarial cases.
//! The failing provider is [`Faults`].

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ox_core::transfer::{Cancellation, ConflictPolicy, MoveByCopyingItem, Node, NodeInfo, TransferError};

use crate::transfer_support::{
    faults::{Fault, Faults},
    local::{local_path_of, LocalNode, Provider},
    *,
};

/// The replacement backup left in `fixture`'s destination.
fn backup_in(fixture: &Fixture) -> PathBuf {
    let names = list(&fixture.destination_folder);
    let backup = names
        .iter()
        .find(|name| name.starts_with(".winspace-replaced-"))
        .expect("a backup is left in the destination");
    fixture.destination_folder.join(backup)
}

/// A move finished by copying is done once its copy is published and its
/// original removed. When the server stops right after that, the empty
/// private staging folder cannot be removed, but nothing of the user's is
/// missing or partial: the move reports success, with no error, no
/// question and no "Incomplete staging folder" notice.
///
/// parity: XFER-013, XFER-002
#[test]
fn a_finished_move_succeeds_when_the_server_stops_before_its_cleanup() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("plan.pdf");
    write(&source, "fictional plan");
    let mut engine = fixture
        .engine(Faults::new(Fault::StopsAfterCopy, &fixture.cancel))
        .with_move_by_copying_question(|_: &MoveByCopyingItem| true);

    let result = fixture.run(&mut engine, &[&source], Request::Move(ConflictPolicy::Skip));

    assert_eq!(result.done, [file_uri(&source)], "{result:?}");
    assert!(result.errors.is_empty(), "{result:?}");
    assert!(result.presented.is_empty(), "{result:?}");
    assert!(result.recovery.is_empty(), "{result:?}");
    assert!(!source.exists(), "the original is removed");
    assert_eq!(
        read(&fixture.destination_folder.join("plan.pdf")),
        "fictional plan"
    );
}

/// A copy that fails midway, even one the backend itself reports as
/// cancelled, keeps the existing item and removes its private staging.
///
/// parity: XFER-001, XFER-002
#[test]
fn failed_or_backend_cancelled_copies_keep_the_original_and_remove_private_staging() {
    for fault in [Fault::CopyInterrupted, Fault::BackendCancelled] {
        let fixture = Fixture::new();
        let source = fixture.source_folder.join("document");
        write(&source, "complete original");
        write(&fixture.destination_folder.join("document"), "prior destination");
        let mut engine = fixture.engine(Faults::new(fault, &fixture.cancel));

        let result = fixture.run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Replace));

        assert!(
            !result.cancelled,
            "backend cancellation is an error, not a user request"
        );
        assert_eq!(result.errors.len(), 1);
        assert_eq!(read(&source), "complete original");
        assert_eq!(
            read(&fixture.destination_folder.join("document")),
            "prior destination"
        );
        fixture.assert_no_staging();
    }
}

/// Ported from `v2.0.0:desktop/tests/test_operations.py::TransferTests::test_move_failure_does_not_copy_delete`:
/// a move the backend cannot do is refused and the source kept, both
/// without a question installed and when the user declines to finish it
/// by copying, who is asked once for the whole operation.
///
/// parity: XFER-011
#[test]
fn native_move_failure_never_degrades_to_copy_then_delete() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("document");
    let second = fixture.source_folder.join("second");
    write(&source, "original");
    write(&second, "second");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    let declining = fixture
        .engine(Faults::new(Fault::MoveUnsupported, &fixture.cancel))
        .with_move_by_copying_question(move |item: &MoveByCopyingItem| {
            log.lock().expect("question log").push(item.clone());
            false
        });

    for mut engine in [
        fixture.engine(Faults::new(Fault::MoveUnsupported, &fixture.cancel)),
        declining,
    ] {
        let result = fixture.run(
            &mut engine,
            &[&source, &second],
            Request::Move(ConflictPolicy::Skip),
        );

        assert_eq!(
            result.errors,
            [
                "document: Native move unsupported.",
                "second: Native move unsupported."
            ]
        );
        assert!(result.done.is_empty());
        assert_eq!(read(&source), "original");
        assert!(list(&fixture.destination_folder).is_empty());
        fixture.assert_no_staging();
    }
    let destination = fixture
        .destination_folder
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let expected = MoveByCopyingItem {
        name: "document".into(),
        destination,
    };
    assert_eq!(*asked.lock().unwrap(), [expected]);
}

/// Ported from `v2.0.0:desktop/tests/test_operations.py::TransferTests::test_preflight_race_never_overwrites`: a name another program
/// creates after the conflict check is not overwritten when the copy is
/// published.
///
/// parity: XFER-007
#[test]
fn a_name_taken_while_copying_is_not_overwritten_at_publication() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("document");
    write(&source, "original");
    let mut engine = fixture.engine(Faults::new(Fault::PublishRace, &fixture.cancel));

    let result = fixture.run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Skip));

    assert_eq!(result.errors.len(), 1);
    assert!(result.done.is_empty());
    assert_eq!(read(&source), "original");
    assert_eq!(read(&fixture.destination_folder.join("document")), "racing file");
    fixture.assert_no_staging();
}

/// A local destination that stops answering once a copy fails, like
/// `Unreachable` in `test_local_stage_query_error_is_still_reported`.
#[derive(Default)]
struct UnreachableAfterFailure {
    unreachable: AtomicBool,
}

impl Provider for UnreachableAfterFailure {
    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        let unreachable = self.unreachable.load(Ordering::SeqCst);
        if unreachable && is_staging(node) {
            return Err(TransferError::failed("Input/output error"));
        }
        node.local_info(cancel)
    }

    fn copy_file(
        &self,
        _node: &LocalNode,
        _target: &dyn Node,
        _cancel: &Cancellation,
        _progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        self.unreachable.store(true, Ordering::SeqCst);
        Err(TransferError::failed("Input/output error"))
    }
}

/// Ported from `v2.0.0:desktop/tests/test_device_staging.py::DeviceStagingTests::test_local_stage_query_error_is_still_reported`: local staging
/// that cannot even be queried gets one cleanup attempt and is reported
/// with its exact location.
///
/// parity: XFER-003
#[test]
fn a_local_stage_that_cannot_be_queried_is_still_reported() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("a");
    write(&source, "data");

    let result = fixture.copy(
        Arc::new(UnreachableAfterFailure::default()),
        &[&source],
        ConflictPolicy::Skip,
    );

    let names = list(&fixture.destination_folder);
    assert_eq!(names.len(), 1, "{names:?}");
    let stage = fixture.destination_folder.join(&names[0]);
    let report = format!("Incomplete staging folder left at {}", file_uri(&stage));
    assert!(
        result.errors.iter().any(|error| error.contains(&report)),
        "{result:?}"
    );
    assert!(
        result.recovery.iter().any(|error| error.contains(&report)),
        "the staging left behind needs the user: {result:?}"
    );
    assert!(fixture.sleeps().is_empty());
}

/// A staging folder another program created first is never cleaned up.
///
/// parity: XFER-002
#[test]
fn failed_stage_reservation_grants_no_cleanup_rights() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("document");
    write(&source, "original");
    let mut engine = fixture.engine(Faults::new(Fault::UnownedStage, &fixture.cancel));

    let result = fixture.run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Skip));

    assert_eq!(result.errors.len(), 1);
    let leftovers = list(&fixture.destination_folder);
    assert_eq!(leftovers.len(), 1);
    assert_eq!(
        read(&fixture.destination_folder.join(&leftovers[0]).join("not-ours")),
        "another creator owns this folder"
    );
}

/// Ports `test_replace_fallback_restores_old_file_if_install_fails`, for
/// copies and moves, and for installs that fail, pretend to succeed, or
/// follow a move aside that reported an error after finishing.
///
/// parity: XFER-010
#[test]
fn replacement_install_failure_or_false_success_restores_the_old_name() {
    for fault in [Fault::Install, Fault::NoOpInstall, Fault::AsideAfterSuccess] {
        for request in [
            Request::Copy(ConflictPolicy::Replace),
            Request::Move(ConflictPolicy::Replace),
        ] {
            let fixture = Fixture::new();
            let source = fixture.replacement_source("document", "incoming", "original");
            let mut engine = fixture.engine(Faults::new(fault, &fixture.cancel));

            let result = fixture.run(&mut engine, &[&source], request);

            assert!(result.done.is_empty(), "{result:?}");
            assert_eq!(result.errors.len(), 1, "{result:?}");
            assert_eq!(read(&fixture.destination_folder.join("document")), "original");
            assert_eq!(read(&source), "incoming");
            assert!(fixture.leftovers().is_empty());
        }
    }
}

/// When the old file cannot be put back, the message names the backup
/// that holds it, and the backup keeps its contents.
///
/// parity: XFER-003, XFER-010
#[test]
fn rollback_failure_reports_the_exact_backup_and_preserves_its_contents() {
    let fixture = Fixture::new();
    let source = fixture.replacement_source("document", "incoming", "original");
    let mut engine = fixture.engine(Faults::new(Fault::InstallAndRestore, &fixture.cancel));

    let result = fixture.run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Replace));

    let leftovers = list(&fixture.destination_folder);
    assert_eq!(leftovers.len(), 1);
    let backup = backup_in(&fixture);
    assert_eq!(read(&backup), "original");
    assert!(result.errors[0].contains(&file_uri(&backup)));
    assert_eq!(read(&source), "incoming");
    fixture.assert_no_staging();
}

/// Once the old file is aside, the small rest of the commit finishes even
/// though the user cancelled; later items are not started.
///
/// parity: OPS-022, XFER-010
#[test]
fn cancellation_after_move_aside_finishes_the_small_commit_without_losing_the_old_name() {
    let fixture = Fixture::new();
    let source = fixture.replacement_source("document", "incoming", "original");
    let later = fixture.source_folder.join("later");
    write(&later, "later");
    let mut engine = fixture.engine(Faults::new(Fault::CancelAfterAside, &fixture.cancel));

    let result = fixture.run(
        &mut engine,
        &[&source, &later],
        Request::Copy(ConflictPolicy::Replace),
    );

    assert!(result.cancelled);
    assert_eq!(result.done, [file_uri(&source)]);
    assert_eq!(read(&fixture.destination_folder.join("document")), "incoming");
    assert!(!fixture.destination_folder.join("later").exists());
    assert!(fixture.leftovers().is_empty());
}

/// A backup that cannot be deleted after a successful replacement is
/// reported with its location, and the new file stays.
///
/// parity: XFER-003, XFER-010
#[test]
fn backup_cleanup_failure_reports_the_original_and_keeps_the_new_file() {
    let fixture = Fixture::new();
    let source = fixture.replacement_source("document", "incoming", "original");
    let mut engine = fixture.engine(Faults::new(Fault::BackupCleanup, &fixture.cancel));

    let result = fixture.run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Replace));

    assert_eq!(read(&fixture.destination_folder.join("document")), "incoming");
    let backup = backup_in(&fixture);
    assert_eq!(read(&backup), "original");
    assert!(result.errors[0].contains(&file_uri(&backup)));
    fixture.assert_no_staging();
}

/// A cancelled run still tells about a backup the user must recover by
/// hand: in the progress window, as the run stops, since nothing is said
/// once it ends.
///
/// parity: OPS-022, XFER-010, OPS-023
#[test]
fn cancellation_never_hides_a_backup_that_requires_manual_recovery() {
    use ox_core::transfer::{FailedItem, FailureAnswer, FailureCause};

    for fault in [Fault::CancelAndCleanup, Fault::CancelAndRollback] {
        let fixture = Fixture::new();
        let source = fixture.replacement_source("document", "incoming", "original");
        let told = Arc::new(Mutex::new(Vec::<FailedItem>::new()));
        let log = Arc::clone(&told);
        let mut engine = fixture
            .engine(Faults::new(fault, &fixture.cancel))
            .with_failure_question(move |item: &FailedItem| {
                log.lock().expect("question log").push(item.clone());
                FailureAnswer::Skip
            });

        let result = fixture.run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Replace));

        assert!(result.cancelled);
        assert_eq!(result.errors.len(), 1, "{result:?}");
        let backup = backup_in(&fixture);
        assert_eq!(read(&backup), "original");
        assert!(result.errors[0].contains(&file_uri(&backup)), "{result:?}");
        assert_eq!(result.recovery, result.errors, "the backup needs the user");
        let told = told.lock().expect("question log");
        assert_eq!(told.len(), 1, "Cancel must not hide the backup: {told:?}");
        assert_eq!(told[0].cause, FailureCause::NeedsAttention);
        assert!(told[0].error.contains(&file_uri(&backup)), "{told:?}");
        assert_eq!(result.presented, result.errors, "the user saw it");
        assert_eq!(read(&source), "incoming");
        fixture.assert_no_staging();
    }
}

/// An engine and the bytes written that each of its byte reports says.
type TransferEngineAndLog = (ox_core::transfer::TransferEngine, Arc<Mutex<Vec<u64>>>);

/// An engine over `fixture` whose first file copy fails at 60 % and is
/// retried.
fn retrying_engine(fixture: &Fixture) -> TransferEngineAndLog {
    use ox_core::transfer::{FailedItem, FailureAnswer};

    let written = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&written);
    let engine = fixture
        .engine(Faults::new(Fault::InterruptedOnce, &fixture.cancel))
        .with_failure_question(|_: &FailedItem| FailureAnswer::Retry)
        .with_progress(move |progress| {
            if let Some(bytes) = progress.bytes {
                log.lock().expect("byte log").push(bytes.batch_written);
            }
        });
    (engine, written)
}

/// A file whose copy fails partway and is retried counts its bytes once:
/// the abandoned attempt's bytes are taken back, so the action never
/// reads as further than it is.
///
/// parity: OPS-021, OPS-047
#[test]
fn a_retried_item_counts_its_bytes_once() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("document");
    write(&source, &"x".repeat(1000));
    let (mut engine, written) = retrying_engine(&fixture);

    let result = fixture.run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Skip));

    assert!(result.errors.is_empty(), "{result:?}");
    let written = written.lock().expect("byte log");
    assert!(
        written.iter().all(|bytes| *bytes <= 1000),
        "never more than the file: {written:?}"
    );
    assert_eq!(written.last(), Some(&1000));
}

/// A file inside a folder whose copy fails partway and is retried by
/// itself counts its bytes once, beside the folder's other files.
///
/// parity: OPS-021, OPS-047
#[test]
fn a_retried_entry_inside_a_folder_counts_its_bytes_once() {
    let fixture = Fixture::new();
    let folder = fixture.source_folder.join("album");
    std::fs::create_dir(&folder).expect("a folder");
    write(&folder.join("one"), &"x".repeat(1000));
    write(&folder.join("two"), &"y".repeat(500));
    let (mut engine, written) = retrying_engine(&fixture);

    let result = fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip));

    assert!(result.errors.is_empty(), "{result:?}");
    let written = written.lock().expect("byte log");
    assert!(
        written.iter().all(|bytes| *bytes <= 1500),
        "never more than the files: {written:?}"
    );
    assert_eq!(written.last(), Some(&1500));
}

/// A destination that does not tell names apart by case, which only a
/// refused write shows, as a share's server does.
struct FoldsCase;

impl FoldsCase {
    /// Whether the destination has an item of the name of `target` in
    /// another case.
    fn is_taken(target: &std::path::Path) -> bool {
        let folded = |path: &std::path::Path| path.file_name().map(std::ffi::OsStr::to_ascii_lowercase);
        std::fs::read_dir(target.parent().expect("a folder"))
            .expect("a listing")
            .any(|entry| folded(&entry.expect("an entry").path()) == folded(target))
    }
}

impl Provider for FoldsCase {
    fn copy_file(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        if Self::is_taken(&local_path_of(target)) {
            return Err(TransferError::Exists("File exists".into()));
        }
        node.local_copy_file(target, cancel, progress)
    }

    fn create_directory(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<(), TransferError> {
        if Self::is_taken(node.local_path()) {
            return Err(TransferError::Exists("File exists".into()));
        }
        node.local_create_directory(cancel)
    }

    fn move_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        if is_staging_path(node.local_path().parent().expect("a folder")) {
            return node.local_move_native(target, cancel);
        }
        Err(TransferError::NotSupported("Another file system".into()))
    }
}

/// Two entries of a folder whose names differ in case only, moved onto a
/// drive that does not tell them apart: the second is asked about by name,
/// the first and the rest of the folder arrive, and what was left out
/// stays where it was.
///
/// parity: OPS-047, XFER-013
#[test]
fn an_entry_whose_name_another_took_is_asked_about_and_the_rest_is_copied() {
    use ox_core::transfer::{FailedItem, FailureAnswer};

    let fixture = Fixture::new();
    let folder = fixture.source_folder.join("album");
    std::fs::create_dir_all(folder.join("Extra")).expect("a folder");
    std::fs::create_dir(folder.join("extra")).expect("a folder");
    for (name, contents) in [
        ("README.txt", "upper"),
        ("readme.txt", "lower"),
        ("song.txt", "song"),
        ("Extra/a.txt", "upper a"),
        ("extra/a.txt", "lower a"),
    ] {
        write(&folder.join(name), contents);
    }
    let asked = Arc::new(Mutex::new(Vec::new()));
    let heard = Arc::clone(&asked);
    let mut engine = fixture
        .engine(Arc::new(FoldsCase))
        .with_move_by_copying_question(|_| true)
        .with_failure_question(move |item: &FailedItem| {
            heard.lock().expect("the names").push(item.name.clone());
            FailureAnswer::Skip
        });

    let result = fixture.run(&mut engine, &[&folder], Request::Move(ConflictPolicy::Skip));

    let mut asked = asked.lock().expect("the names").clone();
    asked.sort_by_key(|name| name.to_lowercase());
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked[0].eq_ignore_ascii_case("album/extra"), "{asked:?}");
    assert!(asked[1].eq_ignore_ascii_case("album/readme.txt"), "{asked:?}");
    assert_eq!(result.done.len(), 1, "{result:?}");
    let copy = fixture.destination_folder.join("album");
    assert_eq!(read(&copy.join("song.txt")), "song");
    // Each pair has one half in the copy and the other in the original.
    for (upper, lower, contents) in [
        ("README.txt", "readme.txt", ("upper", "lower")),
        ("Extra/a.txt", "extra/a.txt", ("upper a", "lower a")),
    ] {
        let (moved, kept) = if copy.join(upper).exists() {
            (upper, lower)
        } else {
            (lower, upper)
        };
        let expected = |name: &str| if name == upper { contents.0 } else { contents.1 };
        assert_eq!(read(&copy.join(moved)), expected(moved));
        assert_eq!(read(&folder.join(kept)), expected(kept));
        assert!(!folder.join(moved).exists() && !copy.join(kept).exists());
    }
    fixture.assert_no_staging();
}
