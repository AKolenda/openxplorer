// SPDX-License-Identifier: AGPL-3.0-only
//! The index service's periodic work.
//!
//! Ports `refresh_due` and `overflow` in `v2.0.0:desktop/index_service.py`
//! (SRCH-026 to SRCH-030): requests from other processes, live changes,
//! the rescan at start-up, the Auto-index switch and the timed checks of
//! roots that cannot be watched.

use std::time::{Duration, Instant};

use super::changes::{ChangedItem, ChangedItems};
use super::error::SearchError;
use super::index::SearchIndex;
use super::mounts::read_mounts;
use super::policy::RootStorage;
use super::requests::IndexRequest;
use super::root::IndexRoot;
use super::service::{AutoIndex, IndexService, IndexSettings, ScanTrigger};
use super::state::{DirtyFolder, FolderKey, NetworkPoll, Pace, PollCursor};
use super::watch::{LocalWatch, WatchEvent};

/// Most changed folders handed to the worker per tick.
pub(super) const MAX_UPDATES_PER_TICK: usize = 64;

/// Most folders that got an early update and did not make up for it yet
/// (see [`IndexService::continue_updates`]).
const MAX_EARLY_UPDATES: usize = 8192;

/// How soon the worker has to be done with the changed folders it got to get
/// more before the next tick. On a slow disk it is not, and going on would
/// leave other writers of the cache no turn.
const EARLY_UPDATE_LIMIT: Duration = Duration::from_millis(300);

/// Folders checked per tick across all polled roots.
const CHECKS_PER_TICK: usize = 4;

/// The pause between two batches of timed checks of one root.
const CHECK_BATCH_PAUSE: Duration = Duration::from_secs(2);

/// Whether the cache was found writable during this tick.
///
/// Work is only handed out once it was: while another process holds the
/// write lock or the disk is full, a scan would fail and an update would
/// read its folder for nothing, so the work stays where it waits. A tick
/// with nothing to hand out does not ask, because asking writes to the
/// disk.
#[derive(Debug, Default)]
struct WriteCheck {
    is_writable: bool,
}

impl WriteCheck {
    /// Returns once the cache can be written, asking `index` only the first
    /// time.
    ///
    /// # Errors
    ///
    /// As [`SearchIndex::confirm_writable`]; the next tick tries again.
    fn require(&mut self, index: &SearchIndex) -> Result<(), SearchError> {
        if !self.is_writable {
            index.confirm_writable()?;
            self.is_writable = true;
        }
        Ok(())
    }
}

impl IndexService {
    /// Does the periodic work with the user's current `settings`; the app
    /// calls it about once a second, off the main thread (`refresh_due` in
    /// Python). A process that is not the owner tries to become it.
    ///
    /// # Errors
    ///
    /// Database errors; the next tick tries again.
    pub fn tick(&self, settings: &IndexSettings) -> Result<(), SearchError> {
        self.shared.state().settings = *settings;
        if self.shared.is_closed() || !self.elect()? {
            return Ok(());
        }
        self.relieve_held_up_workers()?;
        self.handle_requests()?;
        self.handle_watch_events()?;
        let roots: Vec<IndexRoot> = self
            .index()
            .roots()?
            .into_iter()
            .filter(IndexRoot::is_enabled)
            .collect();
        self.stop_removed_roots(&roots);
        let mut writes = WriteCheck::default();
        self.start_unscanned_roots(&roots, &mut writes)?;
        self.apply_auto_index_change(&roots, &mut writes)?;
        if settings.auto_index == AutoIndex::Paused {
            return Ok(());
        }
        self.rescan_forced_roots(&roots, &mut writes)?;
        let updates = self.update_changed_folders(&roots, Pace::Tick, &mut writes)?;
        {
            let mut state = self.shared.state();
            // Those that did not settle yet need the next ticks.
            let mut spared = MAX_UPDATES_PER_TICK.saturating_sub(updates + state.dirty.len());
            state.early_updates.retain(|_| {
                let is_kept = spared == 0;
                spared = spared.saturating_sub(1);
                is_kept
            });
        }
        self.check_unwatched_roots(&roots, settings.network_interval, &mut writes)
    }

    /// Hands the worker more of the changed local folders once it is done
    /// with those of the last tick, and returns whether to call this again
    /// soon. A program that touched thousands of folders then does not leave
    /// the search out of date for a minute.
    ///
    /// Changes that never stop cost no more than the ticks allow: a folder
    /// gets one early update, and the next only after a tick had room for
    /// one more than it needed. Folders on the network, and all while the
    /// disk is slow or the cache refuses updates, are left to the ticks.
    ///
    /// # Errors
    ///
    /// Database errors; the next tick tries again.
    pub fn continue_updates(&self) -> Result<bool, SearchError> {
        let held_up = self.jobs.held_up_roots();
        {
            let state = self.shared.state();
            let is_allowed = !state.closed
                && state.settings.auto_index == AutoIndex::On
                && state.early_updates.len() + MAX_UPDATES_PER_TICK <= MAX_EARLY_UPDATES
                && !state.is_waiting_to_retry();
            let is_due = |(key, dirty)| state.is_due(key, dirty, Pace::Early);
            if !is_allowed || !state.dirty.iter().any(is_due) {
                return Ok(false);
            }
            if state.updates.keys().any(|key| !held_up.hold(&key.root)) {
                return Ok(state.handed_out_at.elapsed() < EARLY_UPDATE_LIMIT);
            }
        }
        let mounts = read_mounts().ok();
        let mut roots = self.index().roots()?;
        roots.retain(|root| {
            root.is_enabled() && RootStorage::of(&root.uri, mounts.as_deref()) == RootStorage::Local
        });
        let updates = self.update_changed_folders(&roots, Pace::Early, &mut WriteCheck::default())?;
        Ok(updates > 0)
    }

    /// Does what other processes asked for, oldest request first.
    fn handle_requests(&self) -> Result<(), SearchError> {
        for request in self.index().drain_requests()? {
            self.handle_request(request)?;
        }
        Ok(())
    }

    /// Does what another process asked for, as that process would have
    /// done it had it owned the index.
    fn handle_request(&self, request: IndexRequest) -> Result<(), SearchError> {
        match request {
            IndexRequest::Refresh { root } => {
                self.start_scan(&root, ScanTrigger::User)?;
            }
            IndexRequest::Cancel { root } => self.stop(&root)?,
            IndexRequest::Changed { root, folder } => {
                self.record_change(&root, &folder, ChangedItem::Unknown, Instant::now())?;
            }
            IndexRequest::PauseServer { host } => self.pause_server(&host)?,
            IndexRequest::ResumeServer { host } => self.resume_server(&host)?,
        }
        Ok(())
    }

    /// Takes the inotify events that arrived since the last tick.
    fn handle_watch_events(&self) -> Result<(), SearchError> {
        let events = {
            let state = self.shared.state();
            state
                .watch
                .as_ref()
                .map(LocalWatch::take_events)
                .unwrap_or_default()
        };
        for event in events {
            match event {
                WatchEvent::Changed {
                    root,
                    folder,
                    item,
                    changed_at,
                } => self.record_change(&root, &folder, item, changed_at)?,
                WatchEvent::Overflowed => self.rescan_after_overflow()?,
            }
        }
        Ok(())
    }

    /// The kernel dropped events: only a full rescan of every root is
    /// reliable now (`overflow` in Python, SRCH-029).
    fn rescan_after_overflow(&self) -> Result<(), SearchError> {
        let roots = self.index().roots()?;
        let enabled = roots
            .into_iter()
            .filter(IndexRoot::is_enabled)
            .map(|root| root.uri);
        self.shared.state().forced_rescans.extend(enabled);
        self.shared.notify();
        Ok(())
    }

    /// Stops scans and watches of roots that were disabled or removed.
    fn stop_removed_roots(&self, roots: &[IndexRoot]) {
        let mut state = self.shared.state();
        let removed: Vec<String> = state
            .started
            .iter()
            .filter(|started| !roots.iter().any(|root| &root.uri == *started))
            .cloned()
            .collect();
        for root in removed {
            state.cancel_root(&root);
            if let Some(watch) = &state.watch {
                watch.remove_root(&root);
            }
            state.started.remove(&root);
        }
    }

    /// Scans each root once after start-up, to catch changes made while no
    /// `OpenXplorer` was running (SRCH-026).
    fn start_unscanned_roots(&self, roots: &[IndexRoot], writes: &mut WriteCheck) -> Result<(), SearchError> {
        for root in roots {
            let is_due = {
                let state = self.shared.state();
                let is_waiting = !state.started.contains(&root.uri) && !state.is_paused(&root.uri);
                is_waiting && state.settings.auto_index == AutoIndex::On
            };
            if is_due {
                writes.require(self.index())?;
                self.start_scan(&root.uri, ScanTrigger::Automatic)?;
            }
        }
        Ok(())
    }

    /// Follows a change of the Auto-index setting: pausing removes every
    /// watch, and switching back on rescans every root (SRCH-026).
    fn apply_auto_index_change(
        &self,
        roots: &[IndexRoot],
        writes: &mut WriteCheck,
    ) -> Result<(), SearchError> {
        let auto_index = {
            let state = self.shared.state();
            if state.settings.auto_index == state.auto_index_before {
                return Ok(());
            }
            state.settings.auto_index
        };
        writes.require(self.index())?;
        for root in roots {
            if auto_index == AutoIndex::Paused {
                if let Some(watch) = &self.shared.state().watch {
                    watch.remove_root(&root.uri);
                }
            }
            self.shared
                .report_monitoring(&root.uri, RootStorage::current(&root.uri));
        }
        let mut state = self.shared.state();
        if auto_index == AutoIndex::On {
            state.started.clear();
        }
        state.auto_index_before = auto_index;
        Ok(())
    }

    /// Starts the full rescans an overflow asked for.
    fn rescan_forced_roots(&self, roots: &[IndexRoot], writes: &mut WriteCheck) -> Result<(), SearchError> {
        for IndexRoot { uri: root, .. } in roots {
            let is_due = {
                let state = self.shared.state();
                state.forced_rescans.contains(root) && !state.is_paused(root)
            };
            if !is_due {
                continue;
            }
            writes.require(self.index())?;
            if self.start_scan(root, ScanTrigger::Automatic)? {
                self.shared.state().forced_rescans.remove(root);
            }
        }
        Ok(())
    }

    /// Updates the folders that changed and then stayed unchanged for
    /// `CHANGE_DEBOUNCE`, oldest first (SRCH-028), and returns how many the
    /// worker got.
    fn update_changed_folders(
        &self,
        roots: &[IndexRoot],
        pace: Pace,
        writes: &mut WriteCheck,
    ) -> Result<usize, SearchError> {
        let mut updates = 0;
        for (key, change) in self.settled_changes(roots, pace) {
            let Some(root) = roots.iter().find(|root| root.uri == key.root) else {
                continue;
            };
            // A separate statement, so the state lock is released before
            // `start_update` takes it again.
            let is_paused = self.shared.state().is_paused(&root.uri);
            if is_paused {
                continue;
            }
            writes.require(self.index())?;
            if !self.start_update(root, &key.folder, change.items) {
                continue;
            }
            updates += 1;
            let mut state = self.shared.state();
            state.handed_out_at = Instant::now();
            if pace == Pace::Early {
                state.early_updates.insert(key.clone());
            }
            // A newer change of the same folder waits for its own update.
            let newest = state.dirty.get(&key).map(|dirty| dirty.changed_at);
            if newest == Some(change.changed_at) {
                state.dirty.remove(&key);
            }
        }
        Ok(updates)
    }

    /// Up to [`MAX_UPDATES_PER_TICK`] changed folders below `roots` that have
    /// settled.
    fn settled_changes(&self, roots: &[IndexRoot], pace: Pace) -> Vec<(FolderKey, DirtyFolder)> {
        let held_up = self.jobs.held_up_roots();
        let state = self.shared.state();
        let mut settled: Vec<_> = state
            .dirty
            .iter()
            .filter(|(key, dirty)| state.is_due(key, dirty, pace))
            // They take no place from the others until they can be read.
            .filter(|(key, _)| !held_up.hold(&key.root))
            .filter(|(key, _)| roots.iter().any(|root| root.uri == key.root))
            .collect();
        settled.sort_by_key(|(_, dirty)| dirty.changed_at);
        settled.truncate(MAX_UPDATES_PER_TICK);
        settled
            .into_iter()
            .map(|(key, dirty)| (key.clone(), dirty.clone()))
            .collect()
    }

    /// Checks a few folders of network roots, and of local roots with
    /// unwatched directories, every `interval` (SRCH-030). Small batches
    /// avoid hammering a NAS; a large tree takes longer than the interval,
    /// which the status reports as timed checks, never as live coverage.
    fn check_unwatched_roots(
        &self,
        roots: &[IndexRoot],
        interval: Duration,
        writes: &mut WriteCheck,
    ) -> Result<(), SearchError> {
        if roots.is_empty() {
            return Ok(());
        }
        let mounts = read_mounts().ok();
        let held_up = self.jobs.held_up_roots();
        let mut budget = CHECKS_PER_TICK;
        for root in roots {
            if budget == 0 {
                break;
            }
            if held_up.hold(&root.uri) {
                continue;
            }
            let storage = RootStorage::of(&root.uri, mounts.as_deref());
            let Some(cursor) = self.due_check(root, storage, interval) else {
                continue;
            };
            writes.require(self.index())?;
            let folders = match &cursor {
                PollCursor::RootFolder => vec![root.uri.clone()],
                PollCursor::After(after) => self.index().cached_folders_after(&root.uri, after, budget)?,
            };
            self.advance_checks(root, &cursor, folders.last().map(String::as_str), interval);
            for folder in &folders {
                self.start_update(root, folder, ChangedItems::Unknown);
                budget = budget.saturating_sub(1);
            }
        }
        Ok(())
    }

    /// Where the timed checks of `root`, stored on `storage`, continue, when
    /// they are due now.
    fn due_check(&self, root: &IndexRoot, storage: RootStorage, interval: Duration) -> Option<PollCursor> {
        let mut state = self.shared.state();
        let is_busy = state.scans.contains_key(&root.uri) || state.is_paused(&root.uri);
        let is_watched = storage == RootStorage::Local && !state.failed_watches.contains_key(&root.uri);
        if is_busy || is_watched {
            return None;
        }
        let now = Instant::now();
        let poll = state
            .network_polls
            .entry(root.uri.clone())
            .or_insert_with(|| NetworkPoll {
                cursor: PollCursor::RootFolder,
                next_at: now + interval,
            });
        (now >= poll.next_at).then(|| poll.cursor.clone())
    }

    /// Moves the checks of `root` on after the batch that ended at `last`:
    /// to the next batch shortly, or to a new round after `interval` once
    /// every cached folder was checked.
    fn advance_checks(&self, root: &IndexRoot, cursor: &PollCursor, last: Option<&str>, interval: Duration) {
        let now = Instant::now();
        let (cursor, pause) = match (cursor, last) {
            (PollCursor::RootFolder, _) => (PollCursor::After(String::new()), CHECK_BATCH_PAUSE),
            (PollCursor::After(_), Some(last)) => (PollCursor::After(last.to_owned()), CHECK_BATCH_PAUSE),
            (PollCursor::After(_), None) => (PollCursor::RootFolder, interval),
        };
        let poll = NetworkPoll {
            cursor,
            next_at: now + pause,
        };
        self.shared.state().network_polls.insert(root.uri.clone(), poll);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use std::time::Instant;

    use rusqlite::Connection;

    use super::{EARLY_UPDATE_LIMIT, MAX_UPDATES_PER_TICK};
    use crate::search::changes::ChangedItem;
    use crate::search::fixtures::{found_names, wait_until, LocalRoot};
    use crate::search::limits::ServiceLimits;
    use crate::search::requests::IndexRequest;
    use crate::search::root::{Caching, HiddenItems, RootStatus};
    use crate::search::service::{IndexService, IndexSettings};
    use crate::search::state::{FolderKey, CHANGE_DEBOUNCE};
    use crate::search::SearchIndex;

    /// A service whose first scan of `local` is done and that has nothing
    /// left to do.
    fn settled_service(local: &LocalRoot) -> IndexService {
        let service = local.start_service(ServiceLimits::default());
        local.tick_until(&service, "the first scan is ready", |root| {
            root.status == RootStatus::Ready
        });
        wait_until(
            "no job runs",
            || {},
            || {
                let state = service.shared.state();
                state.scans.is_empty() && state.updates.is_empty() && state.dirty.is_empty()
            },
        );
        service
    }

    /// Records that `folder` below `root` changed long enough ago.
    fn record_settled(service: &IndexService, root: &str, folder: &str) {
        let changed_at = Instant::now().checked_sub(CHANGE_DEBOUNCE * 2).unwrap();
        let mut state = service.shared.state();
        state.record_dirty_folder(root, folder, ChangedItem::Unknown, changed_at);
    }

    /// Between two ticks the worker goes on with the changed folders the tick
    /// left waiting, never with more at once than a tick gives it. A folder
    /// on the network waits for the next tick.
    ///
    /// parity: SRCH-028, SRCH-030
    #[test]
    fn many_changed_folders_do_not_wait_for_a_tick_each() {
        const FOLDERS: usize = 200;
        const SHARE: &str = "smb://nas/share";
        let local = LocalRoot::new();
        let folder = |number: usize| local.tree.join(format!("folder {number}"));
        for number in 0..FOLDERS {
            fs::create_dir(folder(number)).unwrap();
        }
        let service = settled_service(&local);
        for number in 0..FOLDERS {
            fs::write(folder(number).join("new.txt"), "x").unwrap();
        }
        std::thread::sleep(CHANGE_DEBOUNCE * 2);

        service.tick(&IndexSettings::default()).unwrap();
        local
            .index
            .configure(SHARE, Caching::Enabled, "", HiddenItems::Skip)
            .unwrap();
        record_settled(&service, SHARE, SHARE);
        assert_eq!(
            service.shared.state().dirty.len(),
            FOLDERS - MAX_UPDATES_PER_TICK + 1
        );
        let go_on = || {
            service.continue_updates().unwrap();
            assert!(service.shared.state().updates.len() <= MAX_UPDATES_PER_TICK);
        };
        wait_until("every folder is updated", go_on, || {
            found_names(&local.index, "new.txt").len() == FOLDERS && service.shared.state().updates.is_empty()
        });

        assert!(!service.continue_updates().unwrap(), "nothing local is left");
        let state = service.shared.state();
        let waiting: Vec<_> = state.dirty.keys().map(|key| key.root.as_str()).collect();
        assert_eq!(waiting, [SHARE]);
        assert_eq!(
            local.state().watch_count,
            FOLDERS as u64 + 1,
            "the status is recorded"
        );
    }

    /// A folder that never stops changing gets one early update, and the next
    /// only after a tick had room to spare.
    ///
    /// parity: SRCH-028
    #[test]
    fn changes_that_never_stop_are_left_to_the_ticks() {
        const FOLDERS: usize = 2 * MAX_UPDATES_PER_TICK;
        let local = LocalRoot::new();
        let service = settled_service(&local);
        let record_changes = || {
            for number in 0..FOLDERS {
                record_settled(&service, &local.root, &format!("{}/{number}", local.root));
            }
        };
        let wait_for_worker = || {
            let is_idle = || service.shared.state().updates.is_empty();
            wait_until("the worker is done", || {}, is_idle);
        };
        let go_on = || {
            let goes_on = service.continue_updates().unwrap();
            wait_for_worker();
            goes_on
        };
        let early_updates = || service.shared.state().early_updates.len();
        let tick = || {
            service.tick(&IndexSettings::default()).unwrap();
            wait_for_worker();
        };

        record_changes();
        let slow = gio::Cancellable::new();
        let slow_folder = FolderKey {
            root: local.root.clone(),
            folder: local.root.clone(),
        };
        {
            let mut state = service.shared.state();
            state.updates.insert(slow_folder.clone(), slow);
            state.handed_out_at = Instant::now();
        }
        assert!(service.continue_updates().unwrap(), "the worker may be done soon");
        std::thread::sleep(EARLY_UPDATE_LIMIT);
        assert!(!service.continue_updates().unwrap(), "the worker is slow");
        assert_eq!(early_updates(), 0);
        service.shared.state().updates.remove(&slow_folder);

        assert!(go_on());
        assert!(go_on());
        record_changes();
        assert!(!go_on(), "every folder had its early update");
        tick();
        assert_eq!(early_updates(), FOLDERS, "a full tick spares nothing");
        for dirty in service.shared.state().dirty.values_mut() {
            dirty.changed_at = Instant::now();
        }
        tick();
        assert_eq!(early_updates(), FOLDERS, "nor does one before they settle");

        service.shared.state().dirty.clear();
        tick();
        assert_eq!(early_updates(), FOLDERS - MAX_UPDATES_PER_TICK);
        record_changes();
        assert!(go_on(), "as many as the tick spared go on");
        assert!(!go_on());
    }

    /// Changes with every commit another connection makes, also an empty
    /// one that changed no row.
    fn data_version(connection: &Connection) -> i64 {
        connection
            .query_row("PRAGMA data_version", (), |row| row.get(0))
            .unwrap()
    }

    /// The app ticks every second for as long as it runs, so a tick with
    /// nothing to do must leave the disk alone: no commit, and no change to
    /// the cache directory. What another process leaves is still found by
    /// the next tick.
    ///
    /// parity: SRCH-027
    #[test]
    fn a_tick_with_nothing_to_do_writes_nothing() {
        let local = LocalRoot::new();
        let service = settled_service(&local);
        let observer = Connection::open(local.index.database_path()).unwrap();
        let state_of_disk = || {
            let directory = fs::metadata(local.index.directory()).unwrap();
            (data_version(&observer), directory.ctime(), directory.ctime_nsec())
        };
        let before = state_of_disk();

        for _ in 0..5 {
            service.tick(&IndexSettings::default()).unwrap();
        }
        assert_eq!(state_of_disk(), before);

        let other_process = SearchIndex::open(local.index.directory()).unwrap();
        let request = IndexRequest::PauseServer {
            host: "nas".to_owned(),
        };
        other_process.enqueue(&request).unwrap();
        service.tick(&IndexSettings::default()).unwrap();
        assert!(service.shared.state().paused_hosts.contains("nas"));
        assert_eq!(local.index.drain_requests().unwrap(), []);
    }

    /// A changed folder that could not be stored waits until the cache can
    /// be written again, for example once the disk has room: its update is
    /// not handed out only to fail and be forgotten.
    ///
    /// parity: SRCH-028
    #[test]
    fn a_change_waits_until_the_cache_can_be_written() {
        let local = LocalRoot::new();
        let service = settled_service(&local);
        let writer = Connection::open(local.index.database_path()).unwrap();
        writer
            .execute_batch(
                "CREATE TRIGGER refuse_writes BEFORE UPDATE ON cache_revision BEGIN
                     SELECT RAISE(ABORT, 'database or disk is full'); END;",
            )
            .unwrap();
        fs::write(local.tree.join("invoice.pdf"), b"new").unwrap();

        let mut refusal = None;
        let tick = || refusal = service.tick(&IndexSettings::default()).err();
        wait_until("a tick is refused", tick, || {
            // The file's folder changed and settled.
            let state = service.shared.state();
            state
                .dirty
                .values()
                .any(|dirty| dirty.changed_at.elapsed() > CHANGE_DEBOUNCE * 2)
        });
        let refusal = refusal.expect("the tick reports that the cache cannot be written");
        assert!(refusal.to_string().contains("disk is full"), "{refusal}");
        assert!(found_names(&local.index, "invoice").is_empty());

        writer.execute_batch("DROP TRIGGER refuse_writes").unwrap();
        local.tick_until(&service, "the waiting change is stored", |_| {
            found_names(&local.index, "invoice") == ["invoice.pdf"]
        });
    }

    /// The disk can have room for a tick to find the cache writable and
    /// still not for the update it hands out. The change is then kept,
    /// also the new folders below it that were not read yet, and stored
    /// once there is room.
    ///
    /// parity: SRCH-028
    #[test]
    fn a_change_the_full_disk_refused_is_stored_later() {
        let local = LocalRoot::new();
        let service = settled_service(&local);
        // The limit belongs to a connection, so it is set on every one the
        // cache keeps for reuse.
        let limit_pages = |limit: u32| {
            let connections: Vec<_> = (0..4).map(|_| local.index.connect().unwrap()).collect();
            for connection in &connections {
                connection
                    .pragma_update_and_check(None, "max_page_count", limit, |_| Ok(()))
                    .unwrap();
            }
        };
        limit_pages(1); // Never below the pages there are: no page is added.
        let folder = local.tree.join("invoices");
        fs::create_dir(&folder).unwrap();
        for number in 0..500 {
            fs::write(
                folder.join(format!("invoice for the year {number:04}.pdf")),
                b"new",
            )
            .unwrap();
        }

        local.tick_until(&service, "the update is refused", |root| {
            let is_refused = |error: &String| error.contains("full");
            root.watch_error.as_ref().is_some_and(is_refused)
        });
        record_settled(&service, &local.root, &local.root);
        assert!(
            !service.continue_updates().unwrap(),
            "until the retry, only the ticks try"
        );

        limit_pages(u32::MAX - 1);
        local.tick_until(&service, "the refused change is stored", |_| {
            local.state().entry_count == 501
        });
        wait_until(
            "the root is live again",
            || {},
            || local.state().watch_error.is_none(),
        );
    }

    /// Events were lost when the inotify queue overflowed, so every root
    /// is scanned again in full (`overflow` in Python).
    ///
    /// A unit test, because no public call can overflow the queue: the
    /// watch's reader thread drains it as events arrive, so the overflow is
    /// reported directly.
    ///
    /// parity: SRCH-029
    #[test]
    fn a_queue_overflow_rescans_every_root() {
        let local = LocalRoot::new();
        let service = local.start_service(ServiceLimits::default());
        service.refresh(&local.root).unwrap();
        local.tick_until(&service, "the first scan is ready", |root| {
            root.status == RootStatus::Ready
        });
        let generation = local.state().generation;

        service.rescan_after_overflow().unwrap();

        assert!(service.shared.state().forced_rescans.contains(&local.root));
        local.tick_until(&service, "the forced rescan is done", |root| {
            root.status == RootStatus::Ready && root.generation != generation
        });
        assert!(service.shared.state().forced_rescans.is_empty());
    }
}
