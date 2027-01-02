// SPDX-License-Identifier: AGPL-3.0-only
//! A copy and a compression go into what is mounted inside the selection,
//! so a share there that does not answer is asked about, and neither the
//! rest of the work nor Cancel waits for it. The tests run in a user and
//! mount namespace of their own, as in [`super::mounted_moves_tests`].

use std::fs;
use std::sync::{Arc, Mutex};

use super::mounted_moves_tests::{block_on, in_own_mounts, Bed};
use super::*;
use crate::archive::{ArchiveError, CompressionRequest, CreatedArchive, LeftOutReason, ZipCompressor};
use crate::location::file_uri;
use crate::test_support::{in_private_mount_namespace, BindMount, SilentShare};
use crate::transfer::{
    Cancellation, ConflictPolicy, FailedItem, FailureAnswer, FailureCause, Progress, ProgressScope,
    TransferMode,
};

const NOT_ANSWERING: &str = "A share or drive is mounted there that does not answer. It may be asleep, \
                             switched off or out of reach.";

fn copy_request(bed: &Bed, names: &[&str]) -> TransferRequest {
    TransferRequest {
        mode: TransferMode::Copy,
        uris: names.iter().map(|name| file_uri(&bed.path(name))).collect(),
        destination_folder: Some(file_uri(&bed.path("Stick"))),
        policy: ConflictPolicy::Skip,
    }
}

/// What was waited for, as the progress window says it.
fn waits() -> (Arc<Mutex<Vec<String>>>, impl FnMut(Progress) + Send + 'static) {
    let waits = Arc::new(Mutex::new(Vec::new()));
    let told = Arc::clone(&waits);
    (waits, move |progress: Progress| {
        if progress.scope == ProgressScope::Waiting {
            told.lock().unwrap().push(progress.label);
        }
    })
}

/// A folder with a share in it that does not answer: the share is waited
/// for and then asked about, Skip copies everything else, and the same
/// for the mount point itself.
///
/// parity: OPS-047
#[test]
fn a_copy_goes_past_a_silent_share() {
    in_own_mounts!("a_copy_goes_past_a_silent_share");
    let bed = Bed::new();
    let Some(_share) = SilentShare::new(&bed.path("home/Projects/Share")) else {
        return;
    };
    let (waits, progress) = waits();

    let request = copy_request(&bed, &["home/Projects", "home/Projects/Share", "home/Notes.txt"]);
    let outcome = block_on(run_transfer(&request, &bed.checking_context(), progress)).unwrap();

    assert_eq!(
        bed.names("Stick"),
        [
            "Notes.txt",
            "Projects",
            "Projects/Plan.txt",
            "Projects/Zoo",
            "Projects/Zoo/List.txt"
        ]
    );
    assert_eq!(
        *bed.skipped.lock().unwrap(),
        [
            ("Projects/Share".to_owned(), NOT_ANSWERING.to_owned()),
            ("Share".to_owned(), NOT_ANSWERING.to_owned())
        ]
    );
    assert_eq!(waits.lock().unwrap()[0], "Waiting for “Share” to answer…");
    assert_eq!(outcome.result.done.len(), 2, "{:?}", outcome.result);
    assert_eq!(outcome.result.errors, outcome.result.presented);
}

/// Try Again asks the share anew: back by then, it is copied with the rest.
///
/// parity: OPS-047
#[test]
fn a_share_that_is_back_is_copied_after_try_again() {
    in_own_mounts!("a_share_that_is_back_is_copied_after_try_again");
    let bed = Bed::new();
    let Some(share) = SilentShare::new(&bed.path("home/Projects/Share")) else {
        return;
    };
    let back = Arc::new(Mutex::new((Some(share), None)));
    let (source, at) = (bed.path("share"), bed.path("home/Projects/Share"));
    let (coming, causes) = (Arc::clone(&back), Arc::new(Mutex::new(Vec::new())));
    let asked = Arc::clone(&causes);
    let context = OperationContext {
        item_failure: Some(FailureAsker::new(move |item: &FailedItem| {
            asked.lock().unwrap().push(item.cause);
            let mut back = coming.lock().unwrap();
            back.0 = None;
            back.1 = Some(BindMount::new(&source, &at));
            FailureAnswer::Retry
        })),
        ..bed.checking_context()
    };

    block_on(run_transfer(
        &copy_request(&bed, &["home/Projects"]),
        &context,
        |_| {},
    ))
    .unwrap();

    assert_eq!(*causes.lock().unwrap(), [FailureCause::NotAnswering]);
    assert_eq!(bed.tree("Stick/Projects/Share"), bed.tree("share"));
    back.lock().unwrap().1.take();
}

/// Cancel stops a copy that waits for a share, at once and without a
/// question; nothing of it stays behind.
///
/// parity: OPS-022
#[test]
fn cancel_stops_the_wait_for_a_silent_share() {
    in_own_mounts!("cancel_stops_the_wait_for_a_silent_share");
    let bed = Bed::new();
    let Some(_share) = SilentShare::new(&bed.path("home/Projects/Share")) else {
        return;
    };
    let cancel = Cancellation::new();
    let context = OperationContext {
        cancel: cancel.clone(),
        ..bed.checking_context()
    };
    let zip = bed.path("home/Projects.zip");

    let copied = block_on(run_transfer(
        &copy_request(&bed, &["home/Projects"]),
        &context,
        move |progress: Progress| {
            if progress.scope == ProgressScope::Waiting {
                cancel.cancel();
            }
        },
    ));
    let cancel = Cancellation::new();
    let stop = cancel.clone();
    let compressed = ZipCompressor::new()
        .with_progress(move |progress| {
            if progress.scope == ProgressScope::Waiting {
                stop.cancel();
            }
        })
        .with_failure_question(|_| unreachable!("nothing is asked after Cancel"))
        .compress(&compression(&bed, &["home/Projects"]), &cancel);

    assert!(copied.is_err_and(|error| error.is_cancelled()));
    assert!(bed.skipped.lock().unwrap().is_empty(), "nothing is asked");
    assert!(bed.names("Stick").is_empty());
    assert_eq!(compressed, Err(ArchiveError::Cancelled));
    assert!(!zip.exists());
}

/// The app's paste plans a copy first: merging into a folder that has one
/// of the share's name does not ask the share there either.
///
/// parity: OPS-026, OPS-047
#[test]
fn a_merging_copy_goes_past_a_silent_share() {
    in_own_mounts!("a_merging_copy_goes_past_a_silent_share");
    let bed = Bed::new();
    let Some(_share) = SilentShare::new(&bed.path("home/Projects/Share")) else {
        return;
    };
    fs::create_dir_all(bed.path("Stick/Projects/Share")).unwrap();
    let scan = block_on(scan_name_conflicts(
        TransferMode::Copy,
        &[file_uri(&bed.path("home/Projects"))],
        &file_uri(&bed.path("Stick")),
        &Cancellation::new(),
    ))
    .unwrap();

    block_on(run_resolved_transfer(&scan, &[], &bed.checking_context(), |_| {})).unwrap();

    assert!(bed.path("Stick/Projects/Plan.txt").exists());
    assert!(bed.path("Stick/Projects/Zoo/List.txt").exists());
    assert_eq!(
        *bed.skipped.lock().unwrap(),
        [("Share".to_owned(), NOT_ANSWERING.to_owned())]
    );
}

fn compression(bed: &Bed, names: &[&str]) -> CompressionRequest {
    CompressionRequest {
        uris: names.iter().map(|name| file_uri(&bed.path(name))).collect(),
        destination_uri: file_uri(&bed.path("home")),
        archive_name: "Projects.zip".to_owned(),
    }
}

/// Compresses "Projects" and answers every question with `answer`; what was
/// asked about, and the result.
fn compress(
    bed: &Bed,
    answer: FailureAnswer,
) -> (Vec<(String, FailureCause)>, Result<CreatedArchive, ArchiveError>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asking = Arc::clone(&asked);
    let created = ZipCompressor::new()
        .with_failure_question(move |item: &FailedItem| {
            asking.lock().unwrap().push((item.name.clone(), item.cause));
            answer
        })
        .compress(&compression(bed, &["home/Projects"]), &Cancellation::new());
    let asked = asked.lock().unwrap().clone();
    (asked, created)
}

/// A compression asks about a share that does not answer or is gone, once
/// however many links lead there too. Skip compresses the rest and names
/// what is missing; Cancel leaves no archive.
///
/// parity: ARC-023, OPS-047
#[test]
fn a_compression_goes_past_a_dead_share() {
    in_own_mounts!("a_compression_goes_past_a_dead_share");
    for is_silent in [true, false] {
        let bed = Bed::new();
        let Some(mut share) = SilentShare::new(&bed.path("home/Projects/Share")) else {
            return;
        };
        if !is_silent {
            share.crash();
        }
        let link = |target: &str, name: &str| {
            std::os::unix::fs::symlink(target, bed.path("home/Projects").join(name)).unwrap();
        };
        link("Share/Client", "To the client");
        link("Zoo", "To the zoo");

        let (asked, created) = compress(&bed, FailureAnswer::Skip);

        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(
            ["Projects/Share", "Projects/To the client"].contains(&asked[0].0.as_str()),
            "{asked:?}"
        );
        assert_eq!(asked[0].1, FailureCause::Compressing);
        let created = created.unwrap();
        let left_out: Vec<(&str, LeftOutReason)> = created
            .left_out
            .iter()
            .map(|item| (item.name.as_str(), item.reason))
            .collect();
        assert_eq!(
            left_out,
            [
                ("Projects/Share", LeftOutReason::NotAvailable),
                ("Projects/To the client", LeftOutReason::NotAvailable)
            ]
        );
        // The folder, Plan.txt, and Zoo with its list, twice.
        assert_eq!(created.item_count, 6);
        fs::remove_file(bed.path("home/Projects.zip")).unwrap();

        let (_, cancelled) = compress(&bed, FailureAnswer::Cancel);
        assert_eq!(cancelled, Err(ArchiveError::Cancelled));
        let unasked =
            ZipCompressor::new().compress(&compression(&bed, &["home/Projects"]), &Cancellation::new());
        assert!(unasked.is_err(), "{unasked:?}");
        assert!(!bed.path("home/Projects.zip").exists());
    }
}

/// A share that answers is compressed with the rest, also through a link.
///
/// parity: ARC-023
#[test]
fn a_share_that_answers_is_compressed() {
    in_own_mounts!("a_share_that_answers_is_compressed");
    let bed = Bed::new();
    let _share = bed.mount_the_share();
    std::os::unix::fs::symlink("Share/Client", bed.path("home/Projects/Client")).unwrap();

    let (asked, created) = compress(&bed, FailureAnswer::Skip);

    assert!(asked.is_empty(), "{asked:?}");
    let created = created.unwrap();
    assert!(created.left_out.is_empty(), "{:?}", created.left_out);
    // Projects, Plan.txt, Zoo, List.txt, Share, Budget.txt, and Client with
    // its letter, twice.
    assert_eq!(created.item_count, 10);
}
