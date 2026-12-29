// SPDX-License-Identifier: AGPL-3.0-only
//! A live update: re-reading the folders that changed below a root.
//!
//! Ports `_read` and `_update` in `v2.0.0:desktop/index_service.py` (SRCH-028,
//! SRCH-030, SRCH-032). Only the changed folder and the folders that are
//! new below it are read; the rest of the cache stays as it is.
//!
//! A changed location that is gone or not a folder re-reads its parent
//! instead: the app may pass a deleted, renamed or plain file, as
//! `invalidate_cache_for_write` in `v2.0.0:desktop/winspace.py` did, and a
//! watched or cached folder may be deleted before its update runs. Only
//! the parent's listing shows such a change. Python read the location as a
//! folder, which failed and reported the root offline.

use std::collections::HashSet;

use super::error::{check_cancelled, SearchError};
use super::policy::{IndexScope, RootStorage};
use super::root::IndexRoot;
use super::scan::ListedItem;
use super::state::{FolderKey, Shared};
use super::text::parent_uri;

/// A queued live update.
#[derive(Debug)]
pub(super) struct UpdateJob {
    pub(super) root: IndexRoot,
    pub(super) folder: String,
    pub(super) cancellable: gio::Cancellable,
}

impl UpdateJob {
    /// The key the service tracks this update under.
    pub(super) fn key(&self) -> FolderKey {
        FolderKey {
            root: self.root.uri.clone(),
            folder: self.folder.clone(),
        }
    }
}

/// How an update that did not fail ended.
enum UpdateEnd {
    /// Every folder was read.
    Finished,
    /// The service closed or the server is being signed out of.
    Abandoned,
}

/// What re-reading one location found.
enum FolderUpdate {
    /// Its cached children were replaced; these folders among them are new.
    Replaced { new_folders: Vec<String> },
    /// Nothing is there any more, or it is not a folder: its parent must be
    /// read instead.
    Missing,
}

/// Runs `job`, records the result and ends its bookkeeping.
pub(super) fn run_update(shared: &Shared, job: &UpdateJob) {
    let root = &job.root.uri;
    let storage = RootStorage::current(root);
    let mut pending = vec![job.folder.clone()];
    match update_folders(shared, job, storage, &mut pending) {
        Ok(UpdateEnd::Finished) => shared.report_monitoring(root, storage),
        Ok(UpdateEnd::Abandoned) => {}
        Err(error) if error.is_cancelled() => {}
        // Safety rule "a failed check keeps the last good data" (SRCH-030):
        // only the status changes; nothing cached is removed.
        Err(error) => {
            // The files did change, and no event will say so again.
            if error.is_temporary_write_failure() {
                shared.state().retry_folders(root, &pending);
            }
            shared.report_failed_check(root, &error.to_string());
        }
    }
    shared.finish_update_job(&job.key());
}

/// Re-reads the `pending` folder and every folder that appeared below it.
/// After an error, `pending` holds the folders that were not stored.
fn update_folders(
    shared: &Shared,
    job: &UpdateJob,
    storage: RootStorage,
    pending: &mut Vec<String>,
) -> Result<UpdateEnd, SearchError> {
    let root = &job.root.uri;
    if job.root.generation.is_none() {
        return Ok(UpdateEnd::Abandoned);
    }
    let scope = shared.scope_of(root)?.cancelled_by(&job.cancellable);
    let mut seen = HashSet::new();
    while let Some(folder) = pending.pop() {
        if is_abandoned(shared, root) {
            return Ok(UpdateEnd::Abandoned);
        }
        check_cancelled(&job.cancellable)?;
        if seen.contains(&folder) {
            continue;
        }
        if !scope.admits(&folder) {
            // A folder that became build output since it was read, such as
            // a `venv` that just got its `pyvenv.cfg`, is no longer watched,
            // and leaves the cache when its parent is read again.
            shared.forget_watches_below(root, &folder);
            let parent = parent_uri(&folder);
            if scope.admits(&parent) {
                pending.push(parent);
            }
            continue;
        }
        seen.insert(folder.clone());
        // Safety rule "at most 10,000 folders per live update" (SRCH-032,
        // `ServiceLimits::folders_per_update`): a larger change needs a
        // full scan, which the user starts with Refresh.
        if seen.len() > shared.limits.folders_per_update {
            return Err(SearchError::TooManyNewFolders);
        }
        match update_folder(shared, job, &folder, &scope, storage) {
            Ok(FolderUpdate::Replaced { new_folders }) => pending.extend(new_folders),
            Ok(FolderUpdate::Missing) => pending.push(parent_uri(&folder)),
            Err(error) => {
                pending.push(folder);
                return Err(error);
            }
        }
    }
    Ok(UpdateEnd::Finished)
}

/// Watches and re-reads `folder`, and replaces its cached children.
///
/// A location below the root that is gone or not a folder is
/// [`FolderUpdate::Missing`], and the watch that failed on it is not
/// recorded as a watch failure: nothing is there to watch. The root itself
/// missing fails the check.
fn update_folder(
    shared: &Shared,
    job: &UpdateJob,
    folder: &str,
    scope: &IndexScope,
    storage: RootStorage,
) -> Result<FolderUpdate, SearchError> {
    let root = job.root.uri.as_str();
    // Watched before the read, so a change during the read is not lost.
    let watched = shared.try_watch_folder(root, folder, storage);
    let read = read_whole_folder(shared, job, folder, scope);
    let is_missing = matches!(&read, Err(error) if error.is_missing_folder());
    if is_missing && folder != root {
        return Ok(FolderUpdate::Missing);
    }
    if let Err(failure) = watched {
        shared.record_watch_failure(root, &failure);
    }
    // Safety rule "never prune after a failed read" (`replace_directory` in
    // `search_index.py`): a read that failed returns here, before the
    // cached children are replaced by an incomplete listing.
    let items = read?;
    check_cancelled(&job.cancellable)?;
    let new_folders = shared
        .index
        .replace_folder_contents(&job.root, folder, &items, &job.cancellable)?;
    Ok(FolderUpdate::Replaced { new_folders })
}

/// Whether the update must stop without a result.
fn is_abandoned(shared: &Shared, root: &str) -> bool {
    let state = shared.state();
    state.closed || state.is_paused(root)
}

/// Every indexable item of `folder` (`_read` in Python). The listing must
/// be complete, because the cached children are replaced by it.
///
/// Safety rule "at most a million entries per folder" (SRCH-032,
/// `ServiceLimits::entries_per_folder`): a larger folder is not stored at
/// all, because its cached children are replaced only by a whole listing.
fn read_whole_folder(
    shared: &Shared,
    job: &UpdateJob,
    folder: &str,
    scope: &IndexScope,
) -> Result<Vec<ListedItem>, SearchError> {
    let mut items = Vec::new();
    let mut receive = |batch| {
        check_cancelled(&job.cancellable)?;
        items.extend(scope.admit(batch));
        if items.len() > shared.limits.entries_per_folder {
            return Err(SearchError::FolderTooLarge);
        }
        Ok(())
    };
    shared
        .reader
        .read_folder(folder, job.root.hidden_items, &job.cancellable, &mut receive)?;
    Ok(items)
}

#[cfg(test)]
mod tests {
    use std::sync::{mpsc, Mutex};
    use std::time::Duration;

    use super::*;
    use crate::search::fixtures::{listed_file, root_state, ScannedShare, SHARE};
    use crate::search::{FolderReader, HiddenItems, IndexService, RootStatus};

    /// Hands over its last batch, then holds the read open while the user
    /// clears the cache or signs out. No real network location is read.
    struct PausedReader {
        read: mpsc::Sender<()>,
        resume: Mutex<mpsc::Receiver<()>>,
    }

    impl FolderReader for PausedReader {
        fn read_folder(
            &self,
            folder: &str,
            _hidden_items: HiddenItems,
            _cancellable: &gio::Cancellable,
            receive: &mut dyn FnMut(Vec<ListedItem>) -> Result<(), SearchError>,
        ) -> Result<(), SearchError> {
            receive(vec![listed_file(folder, "old.pdf")])?;
            self.read.send(()).unwrap();
            self.resume
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
            Ok(())
        }
    }

    #[test]
    fn clearing_during_the_last_read_does_not_restore_cached_names() {
        interrupted_update(|service| service.clear(SHARE).unwrap(), true);
    }

    #[test]
    fn signing_out_cancels_a_live_update_waiting_in_its_last_read() {
        interrupted_update(|service| service.pause_server("nas").unwrap(), false);
    }

    fn interrupted_update(interrupt: impl FnOnce(&IndexService), cleared: bool) {
        let share = ScannedShare::new();
        share.store(&[]);
        let (read, has_read) = mpsc::channel();
        let (resume, resumed) = mpsc::channel();
        let reader = PausedReader {
            read,
            resume: Mutex::new(resumed),
        };
        let (finished, has_finished) = mpsc::channel();
        let service = IndexService::start(share.index.clone(), reader, move || {
            let _ = finished.send(());
        })
        .unwrap();
        assert!(service.start_update(&root_state(&share.index, SHARE), SHARE));
        has_read.recv_timeout(Duration::from_secs(10)).unwrap();

        interrupt(&service);
        resume.send(()).unwrap();
        has_finished.recv_timeout(Duration::from_secs(10)).unwrap();

        assert!(share.found_names("old").is_empty());
        assert_eq!(root_state(&share.index, SHARE).watch_error, None);
        if cleared {
            assert_eq!(root_state(&share.index, SHARE).status, RootStatus::NotIndexed);
        }
        service.shut_down();
    }
}
