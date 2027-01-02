// SPDX-License-Identifier: AGPL-3.0-only
//! The state the index service shares with its worker thread.
//!
//! Ports the attributes of `IndexService` in `v2.0.0:desktop/index_service.py`,
//! its helpers `monitor` and `update_monitoring`, and the job bookkeeping
//! of `_run`, `_update` and `_release`.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gio::prelude::*;

use super::changes::{ChangedItem, ChangedItems};
use super::error::SearchError;
use super::index::SearchIndex;
use super::limits::ServiceLimits;
use super::ownership::Ownership;
use super::policy::{IndexScope, RootStorage};
use super::reader::FolderReader;
use super::root::{Monitoring, UpdateMode};
use super::service::{AutoIndex, IndexSettings};
use super::text::host_of;
use super::tick::MAX_UPDATES_PER_TICK;
use super::watch::{LocalWatch, OpenFolder, WatchError, Watching};

/// Called after anything the Search settings or results show changed
/// (the `cacheChanged` event of the Python app).
pub(crate) type ChangeListener = Box<dyn Fn() + Send + Sync>;

/// How long a folder must stay unchanged before it is re-read, so a burst
/// of events causes one update.
pub(super) const CHANGE_DEBOUNCE: Duration = Duration::from_millis(350);

/// Most changed folders waiting for live updates.
const MAX_DIRTY_FOLDERS: usize = 8192;

/// How long a changed folder the cache could not store waits before it is
/// read again.
const UPDATE_RETRY_PAUSE: Duration = Duration::from_secs(2);

/// A folder below a root, the unit of a live update.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct FolderKey {
    pub(super) root: String,
    pub(super) folder: String,
}

/// A folder that changed and waits for its live update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DirtyFolder {
    /// When it last changed.
    pub(super) changed_at: Instant,
    /// Everything that changed in it.
    pub(super) items: ChangedItems,
}

/// When a changed folder is handed to the worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pace {
    /// With one of the ticks, a second apart.
    Tick,
    /// Between two ticks.
    Early,
}

/// Where the timed checks of one root continue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PollCursor {
    /// Check the root folder itself first.
    RootFolder,
    /// Check the cached folders that sort after this URI.
    After(String),
}

/// The timed checks of one network or partly watched root (SRCH-030).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NetworkPoll {
    pub(super) cursor: PollCursor,
    pub(super) next_at: Instant,
}

/// Everything the service and its worker change, behind one lock.
#[derive(Debug)]
pub(super) struct ServiceState {
    pub(super) closed: bool,
    pub(super) ownership: Ownership,
    pub(super) watch: Option<LocalWatch>,
    pub(super) settings: IndexSettings,
    /// The Auto-index setting at the previous tick, to notice a change.
    pub(super) auto_index_before: AutoIndex,
    /// Running or queued full scans, by root.
    pub(super) scans: HashMap<String, gio::Cancellable>,
    /// Running or queued live updates.
    pub(super) updates: HashMap<FolderKey, gio::Cancellable>,
    /// Folders that changed since their last update was queued.
    pub(super) dirty: HashMap<FolderKey, DirtyFolder>,
    /// Folders a live update began to read and did not store, because it
    /// failed or was stopped: what changed in them is unknown, so their next
    /// update reads them whole.
    unread: HashSet<FolderKey>,
    /// The subfolders deleted or moved since each folder was last read as a
    /// whole. One that is there again has other contents than are cached.
    replaced_folders: HashMap<FolderKey, HashSet<String>>,
    /// When the worker last got changed folders.
    pub(super) handed_out_at: Instant,
    /// Folders that got an update between ticks which no tick made up for yet.
    pub(super) early_updates: HashSet<FolderKey>,
    /// Roots that need a full rescan, after an overflow.
    pub(super) forced_rescans: HashSet<String>,
    /// SMB hosts the user is signing out of.
    pub(super) paused_hosts: HashSet<String>,
    /// Why some directories of a root could not be watched.
    pub(super) failed_watches: HashMap<String, String>,
    /// Where the timed checks of each polled root are.
    pub(super) network_polls: HashMap<String, NetworkPoll>,
    /// Roots scanned at least once since start-up or since Auto-index was
    /// switched back on.
    pub(super) started: HashSet<String>,
}

impl ServiceState {
    /// A service that owns nothing yet.
    fn new(ownership: Ownership) -> Self {
        Self {
            closed: false,
            ownership,
            watch: None,
            settings: IndexSettings::default(),
            auto_index_before: AutoIndex::On,
            scans: HashMap::new(),
            updates: HashMap::new(),
            dirty: HashMap::new(),
            unread: HashSet::new(),
            replaced_folders: HashMap::new(),
            handed_out_at: Instant::now(),
            early_updates: HashSet::new(),
            forced_rescans: HashSet::new(),
            paused_hosts: HashSet::new(),
            failed_watches: HashMap::new(),
            network_polls: HashMap::new(),
            started: HashSet::new(),
        }
    }

    /// Whether the SMB host of `uri` is paused for a sign-out.
    pub(super) fn is_paused(&self, uri: &str) -> bool {
        host_of(uri).is_some_and(|host| self.paused_hosts.contains(&host))
    }

    /// Ends the sign-out pause of the host of `uri`.
    pub(super) fn resume_host_of(&mut self, uri: &str) {
        if let Some(host) = host_of(uri) {
            self.paused_hosts.remove(&host);
        }
    }

    /// Cancels the scan and the live updates of `root`.
    pub(super) fn cancel_root(&self, root: &str) {
        if let Some(scan) = self.scans.get(root) {
            scan.cancel();
        }
        let updates = self.updates.iter().filter(|(key, _)| key.root == root);
        for (_, update) in updates {
            update.cancel();
        }
    }

    /// Cancels scans and live updates on `host`, including an update
    /// currently blocked in a folder read while the user signs out.
    pub(super) fn cancel_jobs_on_host(&self, host: &str) {
        let on_host = self
            .scans
            .iter()
            .filter(|(root, _)| host_of(root).as_deref() == Some(host));
        for (_, scan) in on_host {
            scan.cancel();
        }
        for (key, update) in &self.updates {
            if host_of(&key.root).as_deref() == Some(host) {
                update.cancel();
            }
        }
    }

    /// Records that `item` in `folder` below `root` changed at `changed_at`.
    ///
    /// Beyond [`MAX_DIRTY_FOLDERS`] waiting folders, a full rescan of the
    /// root replaces its live updates (SRCH-029).
    pub(super) fn record_dirty_folder(
        &mut self,
        root: &str,
        folder: &str,
        item: ChangedItem,
        changed_at: Instant,
    ) {
        if self.dirty.len() > MAX_DIRTY_FOLDERS {
            self.forced_rescans.insert(root.to_owned());
            self.dirty.retain(|key, _| key.root != root);
        }
        let key = FolderKey {
            root: root.to_owned(),
            folder: folder.to_owned(),
        };
        if let ChangedItem::FolderReplaced(subfolder) = &item {
            let replaced = self.replaced_folders.entry(key.clone()).or_default();
            replaced.insert(subfolder.clone());
        }
        let dirty = self.dirty.entry(key).or_insert_with(|| DirtyFolder {
            changed_at,
            items: ChangedItems::none(),
        });
        dirty.changed_at = changed_at;
        dirty.items.add(item);
    }

    /// Records `folders` below `root` as changed again, because the cache
    /// had no room for them or was locked. They are read again after
    /// [`UPDATE_RETRY_PAUSE`].
    pub(super) fn retry_folders(&mut self, root: &str, folders: &[String]) {
        if self.closed || self.settings.auto_index == AutoIndex::Paused {
            return;
        }
        let retry_at = Instant::now() + UPDATE_RETRY_PAUSE;
        for folder in folders {
            // Also over an earlier entry: the tick that handed this update
            // out removes the one it saw, by its time.
            self.record_dirty_folder(root, folder, ChangedItem::Unknown, retry_at);
        }
    }

    /// Whether the changed folder `key` stayed unchanged for
    /// [`CHANGE_DEBOUNCE`] and can be updated at `pace`.
    pub(super) fn is_due(&self, key: &FolderKey, dirty: &DirtyFolder, pace: Pace) -> bool {
        let is_settled = dirty.changed_at.elapsed() > CHANGE_DEBOUNCE;
        is_settled && (pace == Pace::Tick || !self.early_updates.contains(key))
    }

    /// Whether the cache refused an update less than [`UPDATE_RETRY_PAUSE`]
    /// ago: only a retry is dated ahead.
    pub(super) fn is_waiting_to_retry(&self) -> bool {
        let now = Instant::now();
        self.dirty.values().any(|dirty| dirty.changed_at > now)
    }

    /// Gives up ownership once the service closed and no job runs
    /// (`_release` in Python), so another process can take over.
    pub(super) fn release_if_idle(&mut self) {
        if self.closed && self.scans.is_empty() && self.updates.is_empty() {
            self.ownership.release();
        }
    }

    /// How many directories `root` watches.
    fn watch_count(&self, root: &str) -> usize {
        self.watch.as_ref().map_or(0, |watch| watch.count(root))
    }
}

/// What the service and its worker thread share.
pub(super) struct Shared {
    pub(super) index: SearchIndex,
    pub(super) reader: Box<dyn FolderReader>,
    listener: ChangeListener,
    pub(super) limits: ServiceLimits,
    state: Mutex<ServiceState>,
}

impl fmt::Debug for Shared {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Shared")
            .field("index", &self.index)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl Shared {
    /// The shared parts of a new service.
    pub(super) fn new(
        index: SearchIndex,
        reader: Box<dyn FolderReader>,
        listener: ChangeListener,
        limits: ServiceLimits,
        ownership: Ownership,
    ) -> Self {
        Self {
            index,
            reader,
            listener,
            limits,
            state: Mutex::new(ServiceState::new(ownership)),
        }
    }

    /// Locks the state.
    ///
    /// Every change under the lock is a few map operations that leave the
    /// maps consistent, so the state of a thread that panicked is still
    /// usable and a poisoned lock is used as it is.
    pub(super) fn state(&self) -> MutexGuard<'_, ServiceState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells the app that the cache status or results may have changed.
    pub(super) fn notify(&self) {
        (self.listener)();
    }

    /// Whether the service closed.
    pub(super) fn is_closed(&self) -> bool {
        self.state().closed
    }

    /// What may be indexed below `root`.
    ///
    /// # Errors
    ///
    /// As [`IndexScope::current`]: a scan or update fails rather than
    /// index beyond the root's filesystem.
    pub(super) fn scope_of(&self, root: &str) -> Result<IndexScope, SearchError> {
        IndexScope::current(root, self.index.directory())
    }

    /// Watches `folder` of a local root (`monitor` in Python) and records
    /// why it could not be watched, if it could not. Called before the
    /// folder is read, so a change during the read is not lost.
    pub(super) fn watch_folder(&self, root: &str, folder: &str, storage: RootStorage) {
        if let Err(failure) = self.try_watch_folder(root, folder, storage) {
            self.record_watch_failure(root, &failure);
        }
    }

    /// Watches `folder` of a local root and returns whether it was watched
    /// already, or why it could not be watched, without recording it, for a
    /// caller that first finds out whether the folder still exists. Network
    /// roots are never push-watched, and nothing is watched while Auto-index
    /// is paused.
    ///
    /// # Errors
    ///
    /// [`WatchError::Unavailable`] without a live watch, and the watch's
    /// own refusal, for example when the watch limit is reached.
    pub(super) fn try_watch_folder(
        &self,
        root: &str,
        folder: &str,
        storage: RootStorage,
    ) -> Result<Watching, WatchError> {
        if storage == RootStorage::Network {
            return Ok(Watching::New);
        }
        {
            let state = self.state();
            if state.settings.auto_index == AutoIndex::Paused {
                return Ok(Watching::New);
            }
            let watch = state.watch.as_ref().ok_or(WatchError::Unavailable)?;
            if let Some(watching) = watch.add_again(root, folder)? {
                return Ok(watching);
            }
        }
        // Without the lock: a folder taken for local may be on a share that
        // does not answer, and the ticks and every change need the state.
        let opened = OpenFolder::open(folder)?;
        let state = self.state();
        if state.settings.auto_index == AutoIndex::Paused {
            return Ok(Watching::New);
        }
        let watch = state.watch.as_ref().ok_or(WatchError::Unavailable)?;
        watch.add_open(root, folder, &opened)
    }

    /// Records that a directory of `root` could not be watched, so the
    /// root reports timed checks as its fallback (SRCH-029).
    pub(super) fn record_watch_failure(&self, root: &str, failure: &WatchError) {
        let mut state = self.state();
        state.failed_watches.insert(root.to_owned(), failure.to_string());
    }

    /// Forgets the watches of `root` before a full scan sets them up again.
    pub(super) fn forget_watches(&self, root: &str) {
        let mut state = self.state();
        state.failed_watches.remove(root);
        if let Some(watch) = &state.watch {
            watch.remove_root(root);
        }
    }

    /// Stops the watches of `root` at or below `folder`, which the index no
    /// longer reads.
    pub(super) fn forget_watches_below(&self, root: &str, folder: &str) {
        if let Some(watch) = &self.state().watch {
            watch.remove_subtree(root, folder);
        }
    }

    /// Notes that a live update is about to read `key`, and returns whether
    /// an earlier one left it unread.
    pub(super) fn begin_folder(&self, key: FolderKey) -> bool {
        !self.state().unread.insert(key)
    }

    /// Notes that the cache holds what `key` holds, or nothing of it.
    pub(super) fn finish_folder(&self, key: &FolderKey) {
        self.state().unread.remove(key);
    }

    /// Takes the subfolders of `key` that were deleted or moved since it was
    /// last read. Called before it is read, so that those of a later change
    /// wait for the next update.
    pub(super) fn take_replaced_folders(&self, key: &FolderKey) -> HashSet<String> {
        self.state().replaced_folders.remove(key).unwrap_or_default()
    }

    /// Puts back what [`Shared::take_replaced_folders`] took, after an update
    /// that stored nothing.
    pub(super) fn return_replaced_folders(&self, key: FolderKey, folders: HashSet<String>) {
        if !folders.is_empty() {
            let mut state = self.state();
            state.replaced_folders.entry(key).or_default().extend(folders);
        }
    }

    /// Records how changes below `root` reach the cache
    /// (`update_monitoring` in Python).
    pub(super) fn report_monitoring(&self, root: &str, storage: RootStorage) {
        let monitoring = {
            let state = self.state();
            let error = state.failed_watches.get(root).cloned().unwrap_or_default();
            let mode = match (state.settings.auto_index, storage) {
                (AutoIndex::Paused, _) => UpdateMode::Paused,
                (AutoIndex::On, RootStorage::Network) => UpdateMode::IncrementalNetworkChecks,
                (AutoIndex::On, RootStorage::Local) if !error.is_empty() => UpdateMode::LiveWithTimedFallback,
                (AutoIndex::On, RootStorage::Local) => UpdateMode::LiveLocalEvents,
            };
            Monitoring {
                mode,
                watch_count: state.watch_count(root),
                error,
            }
        };
        self.record_monitoring(root, &monitoring);
    }

    /// Records that a live update or timed check of `root` failed.
    ///
    /// Safety rule "a failed check keeps the last good data" (`_update` in
    /// Python, SRCH-030): only the status changes; an offline share must
    /// not erase what was found before.
    pub(super) fn report_failed_check(&self, root: &str, error: &str) {
        let watch_count = self.state().watch_count(root);
        let monitoring = Monitoring {
            mode: UpdateMode::OfflineChecks,
            watch_count,
            error: error.to_owned(),
        };
        self.record_monitoring(root, &monitoring);
    }

    /// Ends the bookkeeping of a full scan of `root`.
    pub(super) fn finish_scan_job(&self, root: &str, cancellable: &gio::Cancellable) {
        {
            let mut state = self.state();
            // A newer scan of the same root may already be queued.
            if state.scans.get(root) == Some(cancellable) {
                state.scans.remove(root);
            }
            state.release_if_idle();
        }
        self.notify();
    }

    /// Whether the status of a local root is left to a later one of its
    /// queued updates. Each status counts every watch, so with thousands of
    /// folders one for each [`MAX_UPDATES_PER_TICK`] updates has to do.
    pub(super) fn leaves_status_to_others(&self, root: &str) -> bool {
        let state = self.state();
        let queued = state.updates.keys().filter(|key| key.root == root).count();
        queued % MAX_UPDATES_PER_TICK != 1
    }

    /// Ends the bookkeeping of a live update.
    pub(super) fn finish_update_job(&self, key: &FolderKey) {
        {
            let mut state = self.state();
            state.updates.remove(key);
            state.release_if_idle();
        }
        self.notify();
    }

    /// Stores `monitoring` for `root`. A status that cannot be stored is
    /// shown stale until the next report; the cached entries are
    /// unaffected, so the failure is not worth stopping a scan for.
    fn record_monitoring(&self, root: &str, monitoring: &Monitoring) {
        let _ = self.index.set_monitoring(root, monitoring);
    }
}
