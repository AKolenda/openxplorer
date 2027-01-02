// SPDX-License-Identifier: AGPL-3.0-only
//! A live update: reading again what changed below a root.
//!
//! Ports `_read` and `_update` in `v2.0.0:desktop/index_service.py` (SRCH-028,
//! SRCH-030, SRCH-032). Only the changed folder and the folders that are
//! new below it are read; the rest of the cache stays as it is. When only
//! a few files of the folder changed, only those are looked at.
//!
//! A changed location that is gone or not a folder re-reads its parent
//! instead: the app may pass a deleted, renamed or plain file, as
//! `invalidate_cache_for_write` in `v2.0.0:desktop/winspace.py` did, and a
//! watched or cached folder may be deleted before its update runs. Only
//! the parent's listing shows such a change. Python read the location as a
//! folder, which failed and reported the root offline.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::MetadataExt;

use super::changes::ChangedItems;
use super::error::{check_cancelled, SearchError};
use super::jobs::Progress;
use super::policy::{IndexScope, RootStorage};
use super::root::{IndexRoot, RootStatus};
use super::scan::{FolderListing, FolderWrite, ListedItem};
use super::state::{FolderKey, Shared};
use super::text::{local_path, parent_uri};
use super::watch::Watching;
use crate::location::{file_uri, normalise};

/// A queued live update.
#[derive(Debug)]
pub(super) struct UpdateJob {
    pub(super) root: IndexRoot,
    pub(super) folder: String,
    /// What changed in the folder.
    pub(super) items: ChangedItems,
    pub(super) cancellable: gio::Cancellable,
}

impl UpdateJob {
    /// The key the service tracks this update under.
    pub(super) fn key(&self) -> FolderKey {
        self.key_of(&self.folder)
    }

    /// The key of `folder` below the same root.
    fn key_of(&self, folder: &str) -> FolderKey {
        FolderKey {
            root: self.root.uri.clone(),
            folder: folder.to_owned(),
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
    /// The cache holds what it holds now; these folders in it are new.
    Stored { new_folders: Vec<String> },
    /// The cache was cleared or rebuilt meanwhile, and nothing was stored.
    Discarded,
    /// Nothing is there any more, it is not a folder, or the cache leaves it
    /// out: its parent must be read instead.
    Missing,
}

/// Runs `job`, records the result and ends its bookkeeping. `progress` says
/// while it runs whether it waits for the file system.
pub(super) fn run_update(shared: &Shared, job: &UpdateJob, progress: &Progress) {
    let root = &job.root.uri;
    let storage = RootStorage::current(root);
    let mut pending = vec![job.folder.clone()];
    match update_folders(shared, job, storage, &mut pending, progress) {
        Ok(UpdateEnd::Finished) if storage == RootStorage::Local && shared.leaves_status_to_others(root) => {}
        Ok(UpdateEnd::Finished) => progress.writing(|| shared.report_monitoring(root, storage)),
        Ok(UpdateEnd::Abandoned) => {}
        Err(error) if error.is_cancelled() => {}
        // Safety rule "a failed check keeps the last good data" (SRCH-030):
        // only the status changes; nothing cached is removed.
        Err(error) => {
            // The files did change, and no event will say so again.
            if error.is_temporary_write_failure() {
                shared.state().retry_folders(root, &pending);
            }
            progress.writing(|| shared.report_failed_check(root, &error.to_string()));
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
    progress: &Progress,
) -> Result<UpdateEnd, SearchError> {
    let root = &job.root.uri;
    // Before anything can stop the update: each folder counts as unread
    // until it is stored, so that a later update reads it whole.
    let was_unread = shared.begin_folder(job.key());
    if job.root.generation.is_none() {
        return Ok(UpdateEnd::Abandoned);
    }
    let scope = shared.scope_of(root)?.cancelled_by(&job.cancellable);
    let mut files = if was_unread {
        None
    } else {
        named_files(shared, job)
    };
    let mut seen = HashSet::new();
    while let Some(folder) = pending.pop() {
        if is_abandoned(shared, root) {
            return Ok(UpdateEnd::Abandoned);
        }
        check_cancelled(&job.cancellable)?;
        progress.go_on();
        // Only the changed folder itself, which comes first.
        let files = files.take();
        if seen.contains(&folder) {
            continue;
        }
        if !scope.admits(&folder) {
            // A folder that became build output since it was read, such as
            // a `venv` that just got its `pyvenv.cfg`, is no longer watched,
            // and leaves the cache when its parent is read again.
            shared.forget_watches_below(root, &folder);
            shared.finish_folder(&job.key_of(&folder));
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
        match update_folder(shared, job, &folder, files.as_ref(), &scope, storage, progress)
            .inspect_err(|_| pending.push(folder.clone()))?
        {
            FolderUpdate::Stored { new_folders } => {
                for new_folder in &new_folders {
                    shared.begin_folder(job.key_of(new_folder));
                }
                pending.extend(new_folders);
            }
            // It stays unread.
            FolderUpdate::Discarded => continue,
            FolderUpdate::Missing => {
                // Its parent may find it after all, as a new folder.
                seen.remove(&folder);
                pending.push(parent_uri(&folder));
            }
        }
        shared.finish_folder(&job.key_of(&folder));
    }
    Ok(UpdateEnd::Finished)
}

/// The changed files of a folder.
struct NamedFiles {
    names: Vec<OsString>,
    /// The addresses of those the index may hold. One that does not
    /// normalise, as of a name that is not UTF-8, it never does; but such a
    /// file can be another hard link of one that it holds.
    uris: Vec<String>,
}

/// The files that changed in the folder of `job`, when looking at them
/// alone brings the cache up to date; otherwise the folder is read whole.
///
/// The rest of the folder must be cached as it is: a scan that did not read
/// everything does not say which folders it left out. And only a listing
/// notices that the folder holds more than
/// [`ServiceLimits::entries_per_folder`], which it cannot while the whole
/// root holds fewer.
///
/// [`ServiceLimits::entries_per_folder`]: super::limits::ServiceLimits::entries_per_folder
fn named_files(shared: &Shared, job: &UpdateJob) -> Option<NamedFiles> {
    let ChangedItems::Files(changes) = &job.items else {
        return None;
    };
    let most_entries = job.root.entry_count.saturating_add(changes.len() as u64);
    if job.root.status != RootStatus::Ready || most_entries > shared.limits.entries_per_folder as u64 {
        return None;
    }
    let folder = local_path(&job.folder)?;
    let mut named = NamedFiles {
        names: Vec::new(),
        uris: Vec::new(),
    };
    for name in changes.keys() {
        named.names.push(name.clone());
        named.uris.extend(normalise(&file_uri(&folder.join(name))));
    }
    Some(named)
}

/// Watches `folder` and brings its cached children up to date: only `files`
/// when they are given and tell enough, else all of them.
///
/// A location below the root that is gone, not a folder or left out of the
/// cache is [`FolderUpdate::Missing`], and the watch that failed on it is
/// not recorded as a watch failure: nothing is there to watch. The root
/// itself missing fails the check.
fn update_folder(
    shared: &Shared,
    job: &UpdateJob,
    folder: &str,
    files: Option<&NamedFiles>,
    scope: &IndexScope,
    storage: RootStorage,
    progress: &Progress,
) -> Result<FolderUpdate, SearchError> {
    let root = job.root.uri.as_str();
    // Watched before the read, so a change during the read is not lost.
    let watched = shared.try_watch_folder(root, folder, storage);
    let modified = folder_modified(folder).filter(|_| storage == RootStorage::Local);
    // While the folder was not watched, other files may have changed too.
    if let Some(files) = files.filter(|_| watched == Ok(Watching::Already)) {
        if let Some(write) = update_files(shared, job, folder, modified, files, scope, progress)? {
            return Ok(update_after(shared, root, folder, write));
        }
    }
    let key = job.key_of(folder);
    let replaced = shared.take_replaced_folders(&key);
    let read = read_whole_folder(shared, job, folder, scope, progress);
    let is_missing = matches!(&read, Err(error) if error.is_missing_folder());
    if is_missing && folder != root {
        return Ok(FolderUpdate::Missing);
    }
    if let Err(failure) = watched {
        shared.record_watch_failure(root, &failure);
    }
    // Safety rule "never prune after a failed read" (`replace_directory` in
    // `search_index.py`): after a read that failed, the cached children are
    // not replaced by an incomplete listing.
    let write = read.and_then(|items| {
        check_cancelled(&job.cancellable)?;
        let listing = FolderListing {
            folder,
            modified,
            items: &items,
            replaced: &replaced,
            must_be_cached: storage == RootStorage::Local && job.root.status == RootStatus::Ready,
        };
        let index = &shared.index;
        progress.writing(|| index.replace_folder_contents(&job.root, &listing, &job.cancellable))
    });
    if !matches!(write, Ok(FolderWrite::Stored { .. })) {
        shared.return_replaced_folders(key, replaced);
    }
    Ok(update_after(shared, root, folder, write?))
}

/// What the update of `folder` found, once the cache answered with `write`.
fn update_after(shared: &Shared, root: &str, folder: &str, write: FolderWrite) -> FolderUpdate {
    match write {
        FolderWrite::Stored { new_folders } => FolderUpdate::Stored { new_folders },
        FolderWrite::Discarded => FolderUpdate::Discarded,
        FolderWrite::NotCached => {
            shared.forget_watches_below(root, folder);
            FolderUpdate::Missing
        }
    }
}

/// Looks at `files` of `folder` alone; `None` when that does not tell what
/// changed.
fn update_files(
    shared: &Shared,
    job: &UpdateJob,
    folder: &str,
    modified: Option<u64>,
    named: &NamedFiles,
    scope: &IndexScope,
    progress: &Progress,
) -> Result<Option<FolderWrite>, SearchError> {
    let names: Vec<&OsStr> = named.names.iter().map(OsString::as_os_str).collect();
    let found = shared
        .reader
        .read_files(folder, &names, job.root.hidden_items, &job.cancellable)?;
    let Some(items) = found else {
        return Ok(None);
    };
    let items = scope.admit(items);
    let index = &shared.index;
    let write = progress.writing(|| {
        index.replace_files(&job.root, folder, modified, &named.uris, &items, &job.cancellable)
    })?;
    Ok(Some(write))
}

/// When the local `folder` was last modified, as the listing of its parent
/// would say; `None` when it is not there or not local.
fn folder_modified(folder: &str) -> Option<u64> {
    let metadata = fs::symlink_metadata(local_path(folder)?).ok()?;
    let is_folder = metadata.is_dir();
    is_folder.then(|| u64::try_from(metadata.mtime()).unwrap_or_default())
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
    progress: &Progress,
) -> Result<Vec<ListedItem>, SearchError> {
    let mut items = Vec::new();
    let mut receive = |batch| {
        progress.go_on();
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
        assert!(service.start_update(&root_state(&share.index, SHARE), SHARE, ChangedItems::Unknown));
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
