// SPDX-License-Identifier: AGPL-3.0-only
//! Live local change events: one inotify watch per indexed directory.
//!
//! Ports `LocalWatch` in `v2.0.0:desktop/local_watch.py` (SRCH-028, SRCH-029).
//! No file contents are read here. Watch exhaustion and queue overflow are
//! reported to the service, never passed off as complete live coverage.
//!
//! A reader thread waits for events and sends them over a channel; the
//! service takes them on its next tick. Each event keeps the instant it
//! arrived, so the service's debounce still counts from the change itself.

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, OsStr};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustix::event::{eventfd, poll, EventfdFlags, PollFd, PollFlags, Timespec};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;

use super::changes::{ChangedItem, FileEvent};
use super::text::{is_at_or_below, local_path, parent_uri};
use crate::location::file_uri;

/// Most directories watched at once (`max_watches` in Python).
pub(crate) const WATCH_LIMIT: usize = 8192;

/// Longest the reader leaves the queue alone while events keep coming.
///
/// The kernel drops an event equal to the last one still waiting, so a
/// program that writes all the time, as a download or a recording does,
/// costs one event for each pause instead of one for each write. The queue
/// holds 16,384 events unless the system says otherwise.
const LONGEST_PAUSE: Duration = Duration::from_millis(20);

/// The first pause after a quiet time. Each one after it is twice as long,
/// so a burst that begins finds the reader awake.
const FIRST_PAUSE: Duration = Duration::from_millis(1);

/// Events taken at once from which the reader does not pause: different
/// items are changing, which the kernel cannot merge, and a burst that is
/// under way must not find the reader asleep when it grows.
const BURST_EVENTS: usize = 16;

/// Bytes read from inotify at once.
const READ_BUFFER_BYTES: usize = 256 * 1024;

/// Why a directory could not be watched. Stored as the root's watch error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum WatchError {
    /// [`WATCH_LIMIT`] directories are watched already.
    #[error(
        "{}",
        crate::i18n::gettext(
            "Live watch limit reached (8192 directories). Unwatched directories use timed checks."
        )
    )]
    LimitReached,
    /// The location is not a local directory.
    #[error("{}", crate::i18n::gettext("Only local folders can be watched."))]
    NotLocal,
    /// The kernel refused the watch, for example because the user's inotify
    /// limit is used up.
    #[error("{}", crate::i18n::format_message("Could not watch a directory: {error}", &[("error", &.0.to_string())]))]
    Refused(Errno),
    /// inotify could not be started at all, so nothing is watched.
    #[error("{}", crate::i18n::gettext("inotify unavailable; using incremental checks."))]
    Unavailable,
}

/// A change the service must act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WatchEvent {
    /// Something in `folder`, below `root`, changed at `changed_at`.
    Changed {
        /// The root the watch belongs to.
        root: Arc<str>,
        /// The folder that changed.
        folder: Arc<str>,
        /// What changed in it.
        item: ChangedItem,
        /// When the event arrived.
        changed_at: Instant,
    },
    /// The kernel dropped events: only a full rescan is reliable now.
    Overflowed,
}

/// Which root watches a directory, and under which URI. Every event names
/// both, so they are shared, not copied: a burst brings a million a second.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct WatchReference {
    root: Arc<str>,
    uri: Arc<str>,
}

impl WatchReference {
    fn new(root: &str, uri: &str) -> Self {
        Self {
            root: root.into(),
            uri: uri.into(),
        }
    }
}

/// Whether a directory was watched before it was added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Watching {
    /// It was: every change since its watch began has been reported.
    Already,
    /// It was not: earlier changes are unknown.
    New,
}

/// The watches: the roots referencing each watch descriptor, and the
/// descriptor of each watched path.
#[derive(Debug, Default)]
struct WatchTable {
    by_descriptor: HashMap<i32, HashSet<WatchReference>>,
    by_path: HashMap<PathBuf, i32>,
}

/// A directory opened to be watched.
///
/// The kernel finds the directory of a new watch by its path, which waits
/// for a mounted share that stopped answering. Finding it here first lets
/// that wait happen without any lock; the watch is then added to what was
/// opened, which asks nobody.
#[derive(Debug)]
pub(super) struct OpenFolder {
    /// What the kernel knows the opened directory by.
    handle: PathBuf,
    /// Where it was when opened.
    place: PathBuf,
    _opened: OwnedFd,
}

impl OpenFolder {
    /// Opens the directory `uri`.
    ///
    /// Safety rule "never follow a link" (`add` in `local_watch.py`):
    /// `O_NOFOLLOW` and `O_DIRECTORY` open only a real directory, so a
    /// symlink cannot extend the watch outside the root.
    ///
    /// # Errors
    ///
    /// [`WatchError::NotLocal`] for a non-local URI, and
    /// [`WatchError::Refused`] when it cannot be opened.
    pub(super) fn open(uri: &str) -> Result<Self, WatchError> {
        let path = local_path(uri).ok_or(WatchError::NotLocal)?;
        #[cfg(test)]
        stall::wait_if_stalled(uri);
        let flags =
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let opened = rustix::fs::open(&path, flags, Mode::empty()).map_err(WatchError::Refused)?;
        let handle = PathBuf::from(format!("/proc/self/fd/{}", opened.as_raw_fd()));
        let place = std::fs::read_link(&handle).map_err(|_| WatchError::Refused(Errno::NOENT))?;
        Ok(Self {
            handle,
            place,
            _opened: opened,
        })
    }

    /// Whether the directory was moved or deleted since it was opened.
    fn is_gone(&self) -> bool {
        std::fs::read_link(&self.handle).ok().as_ref() != Some(&self.place)
    }
}

/// A directory that does not answer, as on a share whose server is gone.
#[cfg(test)]
pub(super) mod stall {
    use std::sync::{Condvar, Mutex};

    static STALLED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static ANSWERED: Condvar = Condvar::new();

    /// Holds up opening `uri` until dropped.
    pub(in crate::search) struct Stalled(String);

    pub(in crate::search) fn stall(uri: &str) -> Stalled {
        STALLED.lock().unwrap().push(uri.to_owned());
        Stalled(uri.to_owned())
    }

    impl Drop for Stalled {
        fn drop(&mut self) {
            STALLED.lock().unwrap().retain(|uri| *uri != self.0);
            ANSWERED.notify_all();
        }
    }

    pub(super) fn wait_if_stalled(uri: &str) {
        let stalled = STALLED.lock().unwrap();
        drop(
            ANSWERED
                .wait_while(stalled, |stalled| stalled.iter().any(|held| held == uri))
                .unwrap(),
        );
    }
}

/// inotify watches for the indexed local directories.
#[derive(Debug)]
pub(crate) struct LocalWatch {
    inotify: Arc<OwnedFd>,
    table: Arc<Mutex<WatchTable>>,
    limit: usize,
    events: Receiver<WatchEvent>,
    /// Written to once, to end the reader.
    stop: Arc<OwnedFd>,
    reader: Option<JoinHandle<()>>,
}

impl LocalWatch {
    /// Starts watching with at most `limit` directories.
    ///
    /// # Errors
    ///
    /// The error of `inotify_init1`, `eventfd` or of starting the reader thread, for
    /// example when inotify is unavailable.
    pub(crate) fn start(limit: usize) -> std::io::Result<Self> {
        let inotify = Arc::new(inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?);
        let table = Arc::new(Mutex::new(WatchTable::default()));
        let stop = Arc::new(eventfd(0, EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC)?);
        let (sender, events) = mpsc::channel();
        let reader = EventReader {
            inotify: Arc::clone(&inotify),
            table: Arc::clone(&table),
            stop: Arc::clone(&stop),
            sender,
        };
        let reader = thread::Builder::new()
            .name("openxplorer-inotify".to_owned())
            .spawn(move || reader.run())?;
        Ok(Self {
            inotify,
            table,
            limit,
            events,
            stop,
            reader: Some(reader),
        })
    }

    /// Watches the directory `uri` for `root`, and says whether it was
    /// watched for it already. Waits for the file system; see
    /// [`OpenFolder`].
    ///
    /// # Errors
    ///
    /// Those of [`LocalWatch::add_again`], [`OpenFolder::open`] and
    /// [`LocalWatch::add_open`].
    pub(crate) fn add(&self, root: &str, uri: &str) -> Result<Watching, WatchError> {
        match self.add_again(root, uri)? {
            Some(watching) => Ok(watching),
            None => self.add_open(root, uri, &OpenFolder::open(uri)?),
        }
    }

    /// [`LocalWatch::add`] when the directory is watched already, for this
    /// root or another; `None` when it is not. Asks no file system.
    ///
    /// # Errors
    ///
    /// [`WatchError::NotLocal`] for a non-local URI, and
    /// [`WatchError::LimitReached`] when no other directory can be watched.
    pub(super) fn add_again(&self, root: &str, uri: &str) -> Result<Option<Watching>, WatchError> {
        let path = local_path(uri).ok_or(WatchError::NotLocal)?;
        let mut table = lock(&self.table);
        if let Some(descriptor) = table.by_path.get(&path).copied() {
            return Ok(Some(table.reference(descriptor, WatchReference::new(root, uri))));
        }
        if table.by_descriptor.len() >= self.limit {
            return Err(WatchError::LimitReached);
        }
        Ok(None)
    }

    /// [`LocalWatch::add`] of the directory `uri`, opened as `folder`.
    ///
    /// # Errors
    ///
    /// Those of [`LocalWatch::add_again`], and [`WatchError::Refused`] when
    /// the kernel refuses.
    pub(super) fn add_open(
        &self,
        root: &str,
        uri: &str,
        folder: &OpenFolder,
    ) -> Result<Watching, WatchError> {
        // Another thread may have watched it since.
        if let Some(watching) = self.add_again(root, uri)? {
            return Ok(watching);
        }
        let path = local_path(uri).ok_or(WatchError::NotLocal)?;
        let mut table = lock(&self.table);
        let flags = WatchFlags::MODIFY
            | WatchFlags::ATTRIB
            | WatchFlags::CLOSE_WRITE
            | WatchFlags::MOVED_FROM
            | WatchFlags::MOVED_TO
            | WatchFlags::CREATE
            | WatchFlags::DELETE
            | WatchFlags::DELETE_SELF
            | WatchFlags::MOVE_SELF
            | WatchFlags::ONLYDIR;
        let descriptor =
            inotify::add_watch(&*self.inotify, &folder.handle, flags).map_err(WatchError::Refused)?;
        // Once watched, a move is told by an event, which drops the watch. An
        // earlier one was told before, and the path may lead elsewhere.
        if folder.is_gone() {
            if !table.by_descriptor.contains_key(&descriptor) {
                let _ = inotify::remove_watch(&*self.inotify, descriptor);
            }
            return Err(WatchError::Refused(Errno::NOENT));
        }
        table.by_path.insert(path, descriptor);
        // inotify returns the same descriptor for a bind mount or other alias
        // of a watched directory.
        table.reference(descriptor, WatchReference::new(root, uri));
        Ok(Watching::New)
    }

    /// How many directories are watched across all roots, counting aliases once.
    pub(super) fn descriptor_count(&self) -> usize {
        lock(&self.table).by_descriptor.len()
    }

    /// How many directories `root` watches.
    pub(crate) fn count(&self, root: &str) -> usize {
        let table = lock(&self.table);
        table
            .by_descriptor
            .values()
            .filter(|references| references.iter().any(|reference| &*reference.root == root))
            .count()
    }

    /// Stops every watch of `root`.
    pub(crate) fn remove_root(&self, root: &str) {
        lock(&self.table).remove(&self.inotify, root, None);
    }

    /// Stops the watches of `root` at or below `subtree`.
    pub(crate) fn remove_subtree(&self, root: &str, subtree: &str) {
        lock(&self.table).remove(&self.inotify, root, Some(subtree));
    }

    /// The events that arrived since the last call.
    pub(crate) fn take_events(&self) -> Vec<WatchEvent> {
        self.events.try_iter().collect()
    }
}

impl Drop for LocalWatch {
    fn drop(&mut self) {
        // A new counter has room for this write, so it does not fail.
        let _ = rustix::io::write(&*self.stop, &1_u64.to_ne_bytes());
        if let Some(reader) = self.reader.take() {
            // A reader that panicked has nothing left to clean up.
            let _ = reader.join();
        }
    }
}

impl WatchTable {
    /// Records that `reference` watches the directory of `descriptor`, and
    /// says whether it did before.
    fn reference(&mut self, descriptor: i32, reference: WatchReference) -> Watching {
        let references = self.by_descriptor.entry(descriptor).or_default();
        if references.insert(reference) {
            Watching::New
        } else {
            Watching::Already
        }
    }

    /// Drops the references of `root`, only those at or below `subtree`
    /// when given, and stops the watches nothing references any more.
    fn remove(&mut self, inotify: &OwnedFd, root: &str, subtree: Option<&str>) {
        let mut unreferenced = Vec::new();
        let mut removed = Vec::new();
        for (descriptor, references) in &mut self.by_descriptor {
            references.retain(|reference| {
                let is_in_subtree = subtree.is_none_or(|subtree| is_at_or_below(&reference.uri, subtree));
                let is_kept = &*reference.root != root || !is_in_subtree;
                if !is_kept {
                    removed.push((*descriptor, Arc::clone(&reference.uri)));
                }
                is_kept
            });
            if references.is_empty() {
                unreferenced.push(*descriptor);
            }
        }
        for (descriptor, uri) in removed {
            self.forget_path(descriptor, &uri);
        }
        for descriptor in unreferenced {
            self.by_descriptor.remove(&descriptor);
            // The directory may be gone already, which ended its watch.
            let _ = inotify::remove_watch(inotify, descriptor);
        }
    }

    /// Forgets that the path of `uri` is watched by `descriptor`, unless a
    /// root still watches it there. A directory that was moved keeps its
    /// descriptor under the new path, so the old path must not lead to it.
    fn forget_path(&mut self, descriptor: i32, uri: &str) {
        let references = self.by_descriptor.get(&descriptor);
        if references.is_some_and(|references| references.iter().any(|reference| &*reference.uri == uri)) {
            return;
        }
        let Some(path) = local_path(uri) else {
            return;
        };
        if self.by_path.get(&path) == Some(&descriptor) {
            self.by_path.remove(&path);
        }
    }

    /// Forgets a watch the kernel ended.
    fn forget(&mut self, descriptor: i32) {
        for reference in self.by_descriptor.remove(&descriptor).unwrap_or_default() {
            self.forget_path(descriptor, &reference.uri);
        }
    }
}

/// The reader thread's view of the watch.
struct EventReader {
    inotify: Arc<OwnedFd>,
    table: Arc<Mutex<WatchTable>>,
    stop: Arc<OwnedFd>,
    sender: Sender<WatchEvent>,
}

impl EventReader {
    /// Reads events until the watch is dropped.
    fn run(self) {
        let mut buffer = vec![MaybeUninit::<u8>::uninit(); READ_BUFFER_BYTES];
        let mut pause = Duration::ZERO;
        loop {
            let waiting_since = Instant::now();
            if self.is_stopped_before_an_event() {
                return;
            }
            let was_quiet = waiting_since.elapsed() >= LONGEST_PAUSE;
            let mut taken = 0;
            let mut events = inotify::Reader::new(&*self.inotify, &mut buffer);
            // WOULDBLOCK once the queue is empty; any other error is retried
            // on the next wake-up, as Python's loop does.
            while let Ok(event) = events.next() {
                self.handle(event.wd(), event.events(), event.file_name());
                taken += 1;
            }
            pause = if was_quiet || taken >= BURST_EVENTS {
                Duration::ZERO
            } else {
                (pause * 2).clamp(FIRST_PAUSE, LONGEST_PAUSE)
            };
            if self.is_stopped_within(pause) {
                return;
            }
        }
    }

    /// Waits until events are waiting, or the watch is dropped: true then.
    fn is_stopped_before_an_event(&self) -> bool {
        let mut descriptors = [
            PollFd::new(&*self.stop, PollFlags::IN),
            PollFd::new(&*self.inotify, PollFlags::IN),
        ];
        // When the wait fails, the read finds no events, and the next waits
        // come after a pause.
        let _ = poll(&mut descriptors, None);
        !descriptors[0].revents().is_empty()
    }

    /// Waits for `pause`; true once the watch is dropped.
    fn is_stopped_within(&self, pause: Duration) -> bool {
        if pause.is_zero() {
            return false;
        }
        let pause = Timespec {
            tv_sec: 0,
            tv_nsec: pause.subsec_nanos().into(),
        };
        let mut stop = [PollFd::new(&*self.stop, PollFlags::IN)];
        matches!(poll(&mut stop, Some(&pause)), Ok(ready) if ready > 0)
    }

    /// Turns one inotify event into service events (`_loop` in Python).
    fn handle(&self, descriptor: i32, flags: ReadFlags, name: Option<&CStr>) {
        if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
            self.send(WatchEvent::Overflowed);
            return;
        }
        let changed_at = Instant::now();
        for reference in self.references(descriptor, flags) {
            let item = changed_item(flags, name, &reference.uri);
            if let ChangedItem::FolderReplaced(child) = &item {
                if flags.intersects(ReadFlags::DELETE | ReadFlags::MOVED_FROM) {
                    // The watches below a deleted or moved-away folder end with it.
                    lock(&self.table).remove(&self.inotify, &reference.root, Some(child));
                }
            }
            let Some(folder) = changed_folder(flags, reference.uri) else {
                continue;
            };
            self.send(WatchEvent::Changed {
                root: reference.root,
                folder,
                item,
                changed_at,
            });
        }
    }

    /// The references of `descriptor`; a watch the kernel ended
    /// (`IN_IGNORED`) is forgotten after reading them.
    fn references(&self, descriptor: i32, flags: ReadFlags) -> Vec<WatchReference> {
        let mut table = lock(&self.table);
        let Some(references) = table.by_descriptor.get(&descriptor) else {
            return Vec::new();
        };
        let references = references.iter().cloned().collect();
        if flags.contains(ReadFlags::IGNORED) {
            table.forget(descriptor);
        }
        references
    }

    /// Sends an event; the service may have closed, which ends the watch.
    fn send(&self, event: WatchEvent) {
        let _ = self.sender.send(event);
    }
}

/// What an event says changed in the watched directory `uri`.
fn changed_item(flags: ReadFlags, name: Option<&CStr>, uri: &str) -> ChangedItem {
    // Without a name the directory itself changed, or its own watch ended.
    let Some(name) = name.map(|name| OsStr::from_bytes(name.to_bytes())) else {
        return ChangedItem::Unknown;
    };
    if !flags.contains(ReadFlags::ISDIR) {
        let event = if flags.contains(ReadFlags::CREATE) {
            FileEvent::Created
        } else if flags.intersects(ReadFlags::MODIFY | ReadFlags::ATTRIB | ReadFlags::CLOSE_WRITE) {
            FileEvent::Written
        } else {
            FileEvent::Replaced
        };
        return ChangedItem::File {
            name: name.to_owned(),
            event,
        };
    }
    let is_replaced = flags.intersects(ReadFlags::DELETE | ReadFlags::MOVED_FROM | ReadFlags::MOVED_TO);
    is_replaced
        .then(|| child_uri(uri, Path::new(name)))
        .flatten()
        .map_or(ChangedItem::Unknown, ChangedItem::FolderReplaced)
}

/// The URI of `name` in the watched directory `uri`, spelled as the
/// watches below it are.
fn child_uri(uri: &str, name: &Path) -> Option<String> {
    let directory = local_path(uri)?;
    Some(file_uri(&directory.join(name)))
}

/// The folder to re-read after an event on the watched directory `uri`:
/// its parent when the directory itself was deleted or moved, none when
/// only the watch ended.
fn changed_folder(flags: ReadFlags, uri: Arc<str>) -> Option<Arc<str>> {
    if flags.intersects(ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF) {
        return Some(parent_uri(&uri).into());
    }
    if flags.contains(ReadFlags::IGNORED) {
        return None;
    }
    Some(uri)
}

/// Locks the watch table.
///
/// A panic while it was held leaves at worst a stale watch, which the next
/// full scan replaces, so a poisoned lock is used as it is.
fn lock(table: &Mutex<WatchTable>) -> MutexGuard<'_, WatchTable> {
    table.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;

    use super::*;

    /// How long the tests wait for the kernel's events.
    const EVENT_TIMEOUT: Duration = Duration::from_secs(5);

    /// How often the tests look for events.
    const POLL_INTERVAL: Duration = Duration::from_millis(50);

    /// Waits until `watch` reports events and returns them; none when
    /// nothing arrived within [`EVENT_TIMEOUT`].
    fn wait_for_events(watch: &LocalWatch) -> Vec<WatchEvent> {
        let deadline = Instant::now() + EVENT_TIMEOUT;
        while Instant::now() < deadline {
            let events = watch.take_events();
            if !events.is_empty() {
                return events;
            }
            thread::sleep(POLL_INTERVAL);
        }
        Vec::new()
    }

    /// Ported from `v2.0.0:desktop/tests/test_v05.py::LiveTests::test_watch_limit_fallback_is_reported`
    /// (the watch half; the service half is in `service_tests.rs`).
    ///
    /// parity: SRCH-029
    #[test]
    fn directories_beyond_the_limit_are_refused() {
        let tree = tempfile::tempdir().unwrap();
        fs::create_dir(tree.path().join("extra")).unwrap();
        let root = file_uri(tree.path());
        let watch = LocalWatch::start(1).unwrap();

        watch.add(&root, &root).unwrap();
        let refused = watch.add(&root, &file_uri(&tree.path().join("extra")));

        assert_eq!(refused, Err(WatchError::LimitReached));
        assert_eq!(watch.count(&root), 1);
    }

    /// parity: SRCH-028
    #[test]
    fn a_new_file_reports_its_folder() {
        let tree = tempfile::tempdir().unwrap();
        let root = file_uri(tree.path());
        let watch = LocalWatch::start(WATCH_LIMIT).unwrap();
        watch.add(&root, &root).unwrap();

        fs::write(tree.path().join("new.txt"), "x").unwrap();

        let events = wait_for_events(&watch);
        assert!(matches!(&events[0], WatchEvent::Changed { folder, .. } if **folder == *root));
        let named = items(&events)
            .iter()
            .all(|item| matches!(item, ChangedItem::File { name, .. } if name == "new.txt"));
        assert!(named, "the file is named: {events:?}");
    }

    fn items(events: &[WatchEvent]) -> Vec<ChangedItem> {
        let item = |event: &WatchEvent| match event {
            WatchEvent::Changed { item, .. } => Some(item.clone()),
            WatchEvent::Overflowed => None,
        };
        events.iter().filter_map(item).collect()
    }

    /// A download or a recording writes to its file many times a second.
    /// The kernel merges the events that wait, so the reader is not woken
    /// for each write.
    #[test]
    fn a_file_written_all_the_time_costs_few_events() {
        const WRITES: usize = 1000;
        let tree = tempfile::tempdir().unwrap();
        let root = file_uri(tree.path());
        let watch = LocalWatch::start(WATCH_LIMIT).unwrap();
        watch.add(&root, &root).unwrap();

        let mut file = fs::File::create(tree.path().join("film.part")).unwrap();
        for _ in 0..WRITES {
            file.write_all(b"x").unwrap();
            thread::sleep(Duration::from_micros(50));
        }
        drop(file);

        // Everything before the last file was reported once that one is.
        fs::write(tree.path().join("last.txt"), "x").unwrap();
        let mut seen = Vec::new();
        let is_last =
            |item: &ChangedItem| matches!(item, ChangedItem::File { name, .. } if name == "last.txt");
        let deadline = Instant::now() + EVENT_TIMEOUT;
        while !seen.iter().any(is_last) && Instant::now() < deadline {
            seen.extend(items(&wait_for_events(&watch)));
        }
        assert!(seen.iter().any(is_last), "the last file is reported");
        assert!(seen.len() < WRITES / 5, "{} events", seen.len());
    }

    /// A folder moved within the tree keeps its watch under the new name;
    /// a folder made under the old name gets a watch of its own.
    #[test]
    fn a_folder_made_in_place_of_a_moved_one_is_watched() {
        let tree = tempfile::tempdir().unwrap();
        let (plans, old) = (tree.path().join("Plans"), tree.path().join("Old plans"));
        fs::create_dir(&plans).unwrap();
        let root = file_uri(tree.path());
        let watch = LocalWatch::start(WATCH_LIMIT).unwrap();
        watch.add(&root, &root).unwrap();
        assert_eq!(watch.add(&root, &file_uri(&plans)), Ok(Watching::New));
        assert_eq!(watch.add(&root, &file_uri(&plans)), Ok(Watching::Already));

        // As an update does that sees the new name before the event.
        fs::rename(&plans, &old).unwrap();
        watch.add(&root, &file_uri(&old)).unwrap();
        let moved = ChangedItem::FolderReplaced(file_uri(&plans));
        let mut seen = Vec::new();
        let deadline = Instant::now() + EVENT_TIMEOUT;
        while !seen.contains(&moved) && Instant::now() < deadline {
            seen.extend(items(&wait_for_events(&watch)));
        }
        assert!(seen.contains(&moved), "{seen:?}");

        fs::create_dir(&plans).unwrap();
        assert_eq!(watch.add(&root, &file_uri(&plans)), Ok(Watching::New));
        assert_eq!(watch.count(&root), 3);
    }

    /// parity: SRCH-028
    #[test]
    fn deleting_a_watched_folder_ends_its_watch() {
        let tree = tempfile::tempdir().unwrap();
        let child = tree.path().join("child");
        fs::create_dir(&child).unwrap();
        let root = file_uri(tree.path());
        let watch = LocalWatch::start(WATCH_LIMIT).unwrap();
        watch.add(&root, &root).unwrap();
        watch.add(&root, &file_uri(&child)).unwrap();

        fs::remove_dir(&child).unwrap();

        let deadline = Instant::now() + EVENT_TIMEOUT;
        while watch.count(&root) != 1 && Instant::now() < deadline {
            thread::sleep(POLL_INTERVAL);
        }
        assert_eq!(watch.count(&root), 1);
        watch.remove_root(&root);
        assert_eq!(watch.count(&root), 0);
    }

    /// A watched folder that is deleted asks for its parent to be re-read,
    /// because only the parent's listing shows it gone.
    #[test]
    fn a_deleted_watched_folder_reports_its_parent() {
        let tree = tempfile::tempdir().unwrap();
        let child = tree.path().join("child");
        fs::create_dir(&child).unwrap();
        let root = file_uri(tree.path());
        let child_uri = file_uri(&child);
        let watch = LocalWatch::start(WATCH_LIMIT).unwrap();
        watch.add(&root, &child_uri).unwrap();

        fs::remove_dir(&child).unwrap();

        let events = wait_for_events(&watch);
        let reported = events
            .iter()
            .any(|event| matches!(event, WatchEvent::Changed { folder, .. } if **folder == *root));
        assert!(reported, "the parent is reported: {events:?}");
    }

    #[test]
    fn only_local_folders_are_watched() {
        let watch = LocalWatch::start(WATCH_LIMIT).unwrap();
        assert_eq!(
            watch.add("smb://nas/share", "smb://nas/share"),
            Err(WatchError::NotLocal)
        );
    }

    /// parity: SRCH-031
    #[test]
    fn a_symlink_to_a_folder_is_not_watched() {
        let tree = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let link = tree.path().join("link");
        std::os::unix::fs::symlink(target.path(), &link).unwrap();
        let watch = LocalWatch::start(WATCH_LIMIT).unwrap();

        let refused = watch.add(&file_uri(tree.path()), &file_uri(&link));

        assert!(matches!(refused, Err(WatchError::Refused(_))));
    }

    /// A folder moved after it was opened is not watched under its old
    /// path, where another folder may be by now.
    #[test]
    fn a_folder_moved_before_it_is_watched_is_not_watched() {
        let tree = tempfile::tempdir().unwrap();
        let root = file_uri(tree.path());
        let folder = tree.path().join("plans");
        fs::create_dir(&folder).unwrap();
        let watch = LocalWatch::start(16).unwrap();
        let opened = OpenFolder::open(&file_uri(&folder)).unwrap();
        fs::rename(&folder, tree.path().join("old plans")).unwrap();
        fs::create_dir(&folder).unwrap();

        let refused = watch.add_open(&root, &file_uri(&folder), &opened);

        assert_eq!(refused, Err(WatchError::Refused(Errno::NOENT)));
        assert_eq!(watch.descriptor_count(), 0);
        assert_eq!(watch.add(&root, &file_uri(&folder)), Ok(Watching::New));
    }
}
