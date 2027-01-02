// SPDX-License-Identifier: AGPL-3.0-only
//! Scanning a folder with the provider its location needs, blocking or on
//! a worker thread.
//!
//! Ports the start of `scan_folder` in `v2.0.0:desktop/folder_sizes.py`, which
//! reads `file:` locations with `LocalSizeProvider` and everything else
//! with `GioSizeProvider`, and the `folderSize` request of
//! `v2.0.0:desktop/winspace.py`, which runs the scan on a worker thread with a
//! cancellation the window controls.

use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use futures_util::future::{select, Either};
use gio::prelude::*;

use super::{FolderSize, FolderSizeScan, GioSizeProvider, LocalSizeProvider, ScanStatus, SizeError};
use crate::entry::EntryError;
use crate::location::{normalise_item, split_location, LocationKind};
use crate::transfer::Cancellation;

/// Totals the folder at `uri` with the default limits: local folders
/// through `lstat` ([`LocalSizeProvider`]), shares and other locations
/// through GIO metadata ([`GioSizeProvider`]). `progress` receives the
/// totals as [`FolderSizeScan::run`] describes. This blocks; see
/// [`scan_folder_size_in_background`].
///
/// # Errors
///
/// As [`FolderSizeScan::run`], and [`SizeError::Read`] when the mount
/// table of this process cannot be read for a local folder.
pub fn scan_folder_size(
    uri: &str,
    cancel: &Cancellation,
    progress: impl FnMut(&FolderSize),
) -> Result<FolderSize, SizeError> {
    let uri = normalise_item(uri)?;
    let location_kind = split_location(&uri)?.kind();
    if location_kind == LocationKind::Local {
        let provider = LocalSizeProvider::new()?.for_folder(&uri);
        FolderSizeScan::new(&provider).run(&uri, cancel, progress)
    } else {
        FolderSizeScan::new(&GioSizeProvider).run(&uri, cancel, progress)
    }
}

/// [`scan_folder_size`] on a GIO worker thread, so the window can await
/// the totals without blocking.
///
/// Cancelling `cancel` stops the scan between two metadata reads and
/// aborts a GIO read in progress. Once the metadata of the scanned folder
/// itself was read, the scan returns what it counted with
/// [`ScanStatus::Cancelled`](super::ScanStatus::Cancelled); before that it
/// returns `Err(SizeError::Read(EntryError::Cancelled))`. Both are the
/// user's Cancel, not an unavailable size.
///
/// A read of a share that stopped answering cannot be stopped. A cancelled
/// scan that does not end soon is left to itself: it only reads, and it
/// stops as soon as the share answers. What it counted is returned.
///
/// `progress` runs on the worker thread, and no longer once the scan returned.
/// A window forwards the totals to
/// its main context, for example with `glib::MainContext::invoke` and a
/// `glib::SendWeakRef` to the widget that shows them.
///
/// # Errors
///
/// As [`scan_folder_size`].
///
/// # Panics
///
/// Re-raises a panic of the scan on the worker thread, which is a bug.
pub async fn scan_folder_size_in_background(
    uri: String,
    cancel: Cancellation,
    progress: impl FnMut(&FolderSize) + Send + 'static,
) -> Result<FolderSize, SizeError> {
    let reports = Reports::default();
    let counted = Arc::new(Mutex::new(None));
    let (reporting, counting, cancelling) = (reports.clone(), Arc::clone(&counted), cancel.clone());
    let mut progress = progress;
    let scan = move || {
        scan_folder_size(&uri, &cancelling, |size| {
            reporting.unless_over(|| {
                *counting.lock().unwrap_or_else(PoisonError::into_inner) = Some(size.clone());
                progress(size);
            });
        })
    };
    let outcome = until_cancelled(&cancel, scan).await;
    reports.end();
    outcome.unwrap_or_else(|| {
        let counted = counted.lock().unwrap_or_else(PoisonError::into_inner).take();
        counted.map_or(Err(SizeError::Read(EntryError::Cancelled)), |size| {
            Ok(FolderSize {
                status: ScanStatus::Cancelled,
                finished_at: Some(SystemTime::now()),
                ..size
            })
        })
    })
}

/// How long a cancelled scan has to end by itself: far longer than one
/// question to a disk or share that answers.
const ENDS_WITHIN: Duration = Duration::from_millis(500);

/// Runs `scan` on a worker thread until it is done, or until it has not
/// ended [`ENDS_WITHIN`] after `cancel`: then `None`, and the thread is left
/// to end by itself.
///
/// # Panics
///
/// Re-raises a panic of `scan`, which is a bug: it surfaces where it is
/// awaited.
pub(super) async fn until_cancelled<T: Send + 'static>(
    cancel: &Cancellation,
    scan: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let worker = pin!(gio::spawn_blocking(scan));
    let given_up = pin!(async {
        cancel.cancellable().future().await;
        glib::timeout_future(ENDS_WITHIN).await;
    });
    match select(worker, given_up).await {
        Either::Left((Ok(outcome), _)) => Some(outcome),
        Either::Left((Err(panic), _)) => std::panic::resume_unwind(panic),
        Either::Right(_) => None,
    }
}

/// Whether a scan still reports: one left to itself says nothing more.
#[derive(Debug, Clone, Default)]
pub(super) struct Reports(Arc<AtomicBool>);

impl Reports {
    /// Runs `report` unless the scan is over for its caller.
    pub(super) fn unless_over(&self, report: impl FnOnce()) {
        if !self.0.load(Ordering::Acquire) {
            report();
        }
    }

    /// The scan is over for its caller.
    pub(super) fn end(&self) {
        self.0.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn block_on<F: std::future::Future>(operation: F) -> F::Output {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| context.block_on(operation))
            .expect("the context is this thread's own")
    }

    /// A scan that does not come back from a question to a dead share is
    /// left to itself once it is cancelled, and says nothing more when it
    /// does; until then it is waited for.
    ///
    /// parity: PROP-029
    #[test]
    fn a_cancelled_scan_that_does_not_end_is_left_to_itself() {
        let (answers, share) = mpsc::channel::<()>();
        let (reported, heard) = mpsc::channel();
        let (ended, end) = mpsc::channel();
        let cancel = Cancellation::new();
        let reports = Reports::default();
        let reporting = reports.clone();
        let scan = move || {
            reporting.unless_over(|| reported.send("before").unwrap());
            let _ = share.recv();
            reporting.unless_over(|| reported.send("after").unwrap());
            ended.send(()).unwrap();
        };

        let user = cancel.clone();
        let outcome = block_on(async {
            let cancelling = async {
                // Once the scan waits for the share.
                while heard.try_recv().is_err() {
                    glib::timeout_future(Duration::from_millis(5)).await;
                }
                user.cancel();
            };
            futures_util::future::join(until_cancelled(&cancel, scan), cancelling)
                .await
                .0
        });
        assert_eq!(outcome, None);
        reports.end();

        answers.send(()).unwrap();
        end.recv().expect("the scan ends by itself");
        assert!(heard.recv().is_err(), "nothing was reported any more");
    }

    /// A scan that ends soon after Cancel is waited for, and so is its
    /// answer.
    ///
    /// parity: PROP-029
    #[test]
    fn a_cancelled_scan_that_ends_gives_its_answer() {
        let cancel = Cancellation::new();
        let cancelling = cancel.clone();
        let outcome = block_on(until_cancelled(&cancel, move || {
            cancelling.cancel();
            // The question it was asking is answered a moment later.
            std::thread::sleep(ENDS_WITHIN / 10);
            7
        }));
        assert_eq!(outcome, Some(7));
    }
}
