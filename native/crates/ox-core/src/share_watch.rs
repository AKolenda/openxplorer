// SPDX-License-Identifier: AGPL-3.0-only
//! Watching a folder on a share, so that a share that stops answering
//! holds up nothing but its own watch.
//!
//! GIO watches every local path of the process with one inotify queue, and
//! holds one lock while it adds a folder to it. Adding a folder walks its
//! path, which waits for as long as the server of a mounted share (NFS,
//! CIFS, sshfs) does not answer. Every other change notice needs that lock
//! too, and so does the thread that lets GIO's pool of workers grow: one
//! folder of a dead share, and no folder of the app was updated any more;
//! a dozen, and no file operation started. GIO also asks for a folder that
//! was unmounted, deleted or moved again every few seconds, under the same
//! lock.
//!
//! So GIO is only given folders that lie on this computer from the root on
//! ([`local_folder`]). Any other is watched here, with an inotify queue of
//! its own ([`follow`]). It sees what GIO's sees: the changes this computer
//! makes on the share.

use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rustix::event::{eventfd, poll, EventfdFlags, PollFd, PollFlags, Timespec};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;

use crate::drive::is_network_filesystem;
use crate::search::{read_mounts, Mount};

/// Most folders watched at once. Each takes an inotify queue, of which the
/// system gives all programs of a user 128.
const WATCH_LIMIT: usize = 32;

/// How long a watch there was no room for waits until it is tried again.
/// The share is asked for the folder each time.
#[cfg(not(test))]
const RETRY: Duration = Duration::from_secs(30);
#[cfg(test)]
const RETRY: Duration = Duration::from_millis(50);

/// How long a file must stay as it is until a write that did not close it
/// counts as done, as in GIO.
const WRITE_SETTLES: Duration = Duration::from_secs(2);

/// Bytes read from the queue at once: room for many events, as a name
/// takes at most 256.
const READ_BUFFER_BYTES: usize = 16 * 1024;

/// The kernel's mount table, which tells whoever polls it of a change.
const MOUNT_TABLE: &str = "/proc/self/mountinfo";

/// How many folders are watched now.
static WATCHED: AtomicUsize = AtomicUsize::new(0);

/// The folder at `path` without links, if every mount on the way to it is
/// on this computer; `None` for a folder on a share, below one, reached
/// through one, or not known to be local. A folder that is not there is
/// where its parent is.
///
/// This walks the path and so can wait on a share that stopped answering:
/// call it on a thread that may be held up for good.
pub fn local_folder(path: &Path) -> Option<PathBuf> {
    let real = match std::fs::canonicalize(path) {
        Ok(real) => real,
        Err(error) => match error.kind() {
            // A link to nowhere may lead to a share that is gone.
            io::ErrorKind::NotFound if std::fs::symlink_metadata(path).is_err() => {
                return Some(local_folder(path.parent()?)?.join(path.file_name()?));
            }
            // GIO does not get past the folder that refuses either.
            io::ErrorKind::PermissionDenied => path.to_owned(),
            _ => return None,
        },
    };
    is_local(&real, &read_mounts().ok()?).then_some(real)
}

/// Whether all of `mounts` on the way to `path`, which has no links, are
/// on this computer. An automount point is not: looking at it mounts.
pub(crate) fn is_local(path: &Path, mounts: &[Mount]) -> bool {
    let is_remote = |mount: &Mount| {
        let filesystem = mount.filesystem_type.as_str();
        is_network_filesystem(filesystem) || filesystem == "autofs"
    };
    path.is_absolute()
        && !mounts
            .iter()
            .any(|mount| path.starts_with(&mount.path) && is_remote(mount))
}

/// What a watch on a share reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareEvent {
    /// Something in the folder changed.
    Changed,
    /// The share was unmounted. [`ShareEvent::Changed`] follows once it is
    /// mounted again.
    Unmounted,
    /// The folder is not watched, or no longer. Nothing follows, unless there
    /// was no room for the watch: then [`ShareEvent::Changed`] once there is.
    Unwatched,
}

/// Ends [`follow`] from another thread.
#[derive(Debug, Default)]
pub struct Stop {
    stopped: AtomicBool,
    /// Wakes the thread, once it waits for events.
    wake: OnceLock<OwnedFd>,
}

impl Stop {
    /// Ends the watch: at once if it waits for events, else as soon as the
    /// share answers.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(wake) = self.wake.get() {
            let _ = rustix::io::write(wake, &1_u64.to_ne_bytes());
        }
    }

    /// Whether the watch was ended.
    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// What becomes readable once the watch is ended.
    fn wake(&self) -> io::Result<&OwnedFd> {
        if self.wake.get().is_none() {
            let wake = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
            let _ = self.wake.set(wake);
        }
        self.wake.get().ok_or_else(|| io::ErrorKind::Other.into())
    }
}

/// Watches the folder at `path` until `stop`, or until it cannot be
/// watched any more, and passes what happens to `report`. It waits for as
/// long as the share does not answer: call it on a thread of its own.
pub fn follow(path: &Path, stop: &Stop, mut report: impl FnMut(ShareEvent)) {
    let mut was_unmounted = false;
    let mut has_no_room = false;
    while !stop.is_stopped() {
        let watched = ShareWatch::start(path);
        if stop.is_stopped() {
            return;
        }
        if std::mem::take(&mut was_unmounted) {
            report(ShareEvent::Changed);
        }
        if watched.as_ref().is_err_and(is_for_want_of_room) {
            if !std::mem::replace(&mut has_no_room, true) {
                report(ShareEvent::Unwatched);
            }
            if wait_a_while(stop).is_err() {
                return;
            }
            continue;
        }
        if std::mem::take(&mut has_no_room) && watched.is_ok() {
            report(ShareEvent::Changed);
        }
        let ended = watched.and_then(|mut watch| watch.run(stop, &mut report));
        match ended {
            Ok(End::Stopped) => return,
            Ok(End::Unmounted(mount)) => {
                report(ShareEvent::Unmounted);
                if wait_for_mount(&mount, stop).is_err() {
                    report(ShareEvent::Unwatched);
                    return;
                }
                was_unmounted = true;
            }
            Ok(End::FolderGone) | Err(_) => {
                report(ShareEvent::Unwatched);
                return;
            }
        }
    }
}

/// Why a watch ended.
enum End {
    Stopped,
    /// The share of this mount was unmounted.
    Unmounted(Mount),
    /// The folder was deleted or moved away.
    FolderGone,
}

/// One watched folder, which counts for [`WATCH_LIMIT`] until dropped.
struct ShareWatch {
    queue: OwnedFd,
    /// The mount that holds the folder.
    mount: Mount,
    mount_table: OwnedFd,
    _counted: Counted,
}

/// A place among the [`WATCH_LIMIT`] watches.
struct Counted;

impl Counted {
    fn new() -> io::Result<Self> {
        WATCHED
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |watched| {
                (watched < WATCH_LIMIT).then_some(watched + 1)
            })
            .map(|_| Self)
            .map_err(|_| io::ErrorKind::QuotaExceeded.into())
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        WATCHED.fetch_sub(1, Ordering::SeqCst);
    }
}

impl ShareWatch {
    /// Watches the folder at `path`.
    fn start(path: &Path) -> io::Result<Self> {
        // The folder is watched as it was opened, not by its path: opening
        // it mounts an automounted share first, and says which mount it is
        // on without another look at the share. It is closed again at once,
        // as an open folder keeps a share from being unmounted.
        let folder = rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let counted = Counted::new()?;
        let opened = PathBuf::from(format!("/proc/self/fd/{}", folder.as_raw_fd()));
        let real = std::fs::read_link(&opened)?;
        let mount_table = open_mount_table()?;
        let mount =
            holding_mount(&real, read_mounts().map_err(io::Error::other)?).ok_or(io::ErrorKind::NotFound)?;
        let queue = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?;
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
        inotify::add_watch(&queue, &opened, flags)?;
        Ok(Self {
            queue,
            mount,
            mount_table,
            _counted: counted,
        })
    }

    /// Reports the folder's changes until the watch ends.
    fn run(&mut self, stop: &Stop, report: &mut impl FnMut(ShareEvent)) -> io::Result<End> {
        let wake = stop.wake()?;
        let mut buffer = vec![MaybeUninit::<u8>::uninit(); READ_BUFFER_BYTES];
        let mut settles = None;
        // The share may have been unmounted before the table was opened.
        let mut has_mounts_changed = true;
        loop {
            if stop.is_stopped() {
                return Ok(End::Stopped);
            }
            if has_mounts_changed && !is_mounted(&self.mount)? {
                return Ok(End::Unmounted(self.mount.clone()));
            }
            let mut ready = [
                PollFd::new(wake, PollFlags::IN),
                PollFd::new(&self.queue, PollFlags::IN),
                PollFd::new(&self.mount_table, PollFlags::PRI),
            ];
            wait(&mut ready, settles)?;
            has_mounts_changed = !ready[2].revents().is_empty();
            let seen = read_events(&self.queue, &mut buffer)?;
            if seen.intersects(ReadFlags::UNMOUNT) {
                return Ok(End::Unmounted(self.mount.clone()));
            }
            if seen.intersects(ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF | ReadFlags::IGNORED) {
                report(ShareEvent::Changed);
                return Ok(End::FolderGone);
            }
            if !(seen - ReadFlags::MODIFY - ReadFlags::ISDIR).is_empty() {
                report(ShareEvent::Changed);
            }
            if seen.contains(ReadFlags::CLOSE_WRITE) {
                settles = None;
            } else if seen.contains(ReadFlags::MODIFY) {
                settles = Some(Instant::now() + WRITE_SETTLES);
            } else if settles.is_some_and(|settles| settles <= Instant::now()) {
                settles = None;
                report(ShareEvent::Changed);
            }
        }
    }
}

/// Everything that waits in `queue`, in one.
fn read_events(queue: &OwnedFd, buffer: &mut [MaybeUninit<u8>]) -> io::Result<ReadFlags> {
    let mut seen = ReadFlags::empty();
    let mut events = inotify::Reader::new(queue, buffer);
    loop {
        match events.next() {
            Ok(event) => seen |= event.events(),
            Err(Errno::WOULDBLOCK) => return Ok(seen),
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// Waits until one of `ready` is, or until `until`.
fn wait(ready: &mut [PollFd<'_>], until: Option<Instant>) -> io::Result<()> {
    let left = until.map(|until| until.saturating_duration_since(Instant::now()));
    let left = left.map(|left| Timespec {
        tv_sec: left.as_secs().try_into().unwrap_or_default(),
        tv_nsec: left.subsec_nanos().into(),
    });
    match poll(ready, left.as_ref()) {
        Ok(_) | Err(Errno::INTR) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Whether a watch failed with `error` because too many are there already:
/// of this app's ([`WATCH_LIMIT`]), or the system's watches or queues.
fn is_for_want_of_room(error: &io::Error) -> bool {
    let code = error.raw_os_error();
    error.kind() == io::ErrorKind::QuotaExceeded
        || code == Some(Errno::NOSPC.raw_os_error())
        || code == Some(Errno::MFILE.raw_os_error())
}

/// Waits for [`RETRY`], or `stop`.
fn wait_a_while(stop: &Stop) -> io::Result<()> {
    wait(
        &mut [PollFd::new(stop.wake()?, PollFlags::IN)],
        Some(Instant::now() + RETRY),
    )
}

/// Waits until `mount` is mounted again, or `stop`.
fn wait_for_mount(mount: &Mount, stop: &Stop) -> io::Result<()> {
    let wake = stop.wake()?;
    let mount_table = open_mount_table()?;
    while !stop.is_stopped() && !is_mounted(mount)? {
        let mut ready = [
            PollFd::new(wake, PollFlags::IN),
            PollFd::new(&mount_table, PollFlags::PRI),
        ];
        wait(&mut ready, None)?;
    }
    Ok(())
}

/// The mount table, to be told of its changes from now on.
fn open_mount_table() -> io::Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC;
    Ok(rustix::fs::open(MOUNT_TABLE, flags, Mode::empty())?)
}

/// Whether a share of its type is mounted where `mount` is.
fn is_mounted(mount: &Mount) -> io::Result<bool> {
    Ok(read_mounts().map_err(io::Error::other)?.contains(mount))
}

/// The one of `mounts` that holds `path`: of several at one place, the last
/// one covers the others, as a share covers its automount point.
fn holding_mount(path: &Path, mounts: Vec<Mount>) -> Option<Mount> {
    let is_on_the_way = |mount: &Mount| path.starts_with(&mount.path);
    let length = |mount: &Mount| mount.path.components().count();
    mounts.into_iter().filter(is_on_the_way).max_by_key(length)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::{mpsc, Arc, RwLock, RwLockReadGuard};

    use super::*;

    /// How long a test waits for what must happen.
    const PATIENCE: Duration = Duration::from_secs(20);

    /// Held while tests watch folders; taken whole by the one that leaves no
    /// room for them.
    static ROOM: RwLock<()> = RwLock::new(());

    /// A watch on a thread of its own, as the app has them, and what it
    /// reports.
    struct Followed {
        _room: Option<RwLockReadGuard<'static, ()>>,
        stop: Arc<Stop>,
        events: mpsc::Receiver<ShareEvent>,
    }

    impl Followed {
        fn new(folder: &Path) -> Self {
            let room = ROOM.read().unwrap();
            Self::new_in(folder, Some(room))
        }

        fn new_in(folder: &Path, room: Option<RwLockReadGuard<'static, ()>>) -> Self {
            let (report, events) = mpsc::channel();
            let stop = Arc::new(Stop::default());
            let (ends, path) = (Arc::clone(&stop), folder.to_owned());
            std::thread::spawn(move || {
                follow(&path, &ends, |event| {
                    let _ = report.send(event);
                });
            });
            Self {
                _room: room,
                stop,
                events,
            }
        }

        /// Waits until the watch is there: `folder` is changed until that
        /// is reported, then left alone until no report is on its way.
        fn new_watching(folder: &Path) -> Self {
            let followed = Self::new(folder);
            let started = Instant::now();
            loop {
                fs::write(folder.join("first"), "1").unwrap();
                if followed.next_within(Duration::from_millis(50)).is_some() {
                    break;
                }
                assert!(started.elapsed() < PATIENCE, "the watch did not start");
            }
            while followed.next_within(Duration::from_millis(300)).is_some() {}
            followed
        }

        fn next_within(&self, wait: Duration) -> Option<ShareEvent> {
            self.events.recv_timeout(wait).ok()
        }
    }

    #[test]
    fn only_a_folder_with_no_share_on_the_way_is_local() {
        let mounts = [
            Mount::new("/", "ext4"),
            Mount::new("/home", "btrfs"),
            Mount::new("/mnt/nas", "nfs4"),
            Mount::new("/mnt/nas/usb", "ext4"),
            Mount::new("/net/office", "autofs"),
            Mount::new("/media/stick", "fuseblk"),
            Mount::new("/home/demo/server", "fuse.sshfs"),
        ];
        let is_local = |path: &str| is_local(Path::new(path), &mounts);
        assert!(is_local("/"));
        assert!(is_local("/home/demo/Documents"));
        assert!(is_local("/mnt/nas2"), "only beside the share");
        assert!(is_local("/media/stick/Photos"));
        assert!(!is_local("/mnt/nas"));
        assert!(!is_local("/mnt/nas/Clients"));
        assert!(!is_local("/home/demo/server/files"));
        assert!(!is_local("/net/office"), "looking at it mounts a share");
        assert!(!is_local("/mnt/nas/usb"), "its path leads through the share");
        assert!(!is_local("relative"));
    }

    #[test]
    fn a_local_folder_is_named_without_links() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        fs::create_dir(root.join("Documents")).unwrap();
        symlink(root.join("Documents"), root.join("link")).unwrap();
        symlink("/nowhere/at/all", root.join("dangling")).unwrap();

        let documents = root.join("Documents");
        assert_eq!(local_folder(&documents), Some(documents.clone()));
        assert_eq!(local_folder(&root.join("link")), Some(documents.clone()));
        let missing = root.join("link/2026/May");
        assert_eq!(local_folder(&missing), Some(documents.join("2026/May")));
        assert_eq!(
            local_folder(&root.join("dangling")),
            None,
            "it may lead to a share"
        );
    }

    #[test]
    fn of_two_mounts_at_one_place_the_last_holds_the_folder() {
        let mounts = vec![
            Mount::new("/", "ext4"),
            Mount::new("/net/office", "autofs"),
            Mount::new("/net/office", "nfs4"),
        ];
        let held = holding_mount(Path::new("/net/office/Plans"), mounts);
        assert_eq!(held, Some(Mount::new("/net/office", "nfs4")));
    }

    #[test]
    fn each_change_in_the_folder_is_reported() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        fs::write(path("kept"), "1").unwrap();
        let followed = Followed::new_watching(folder.path());
        let mut open = fs::File::create(path("open")).unwrap();
        assert_eq!(
            followed.next_within(PATIENCE),
            Some(ShareEvent::Changed),
            "created"
        );
        while followed.next_within(Duration::from_millis(300)).is_some() {}

        fs::rename(path("kept"), path("renamed")).unwrap();
        assert_eq!(
            followed.next_within(PATIENCE),
            Some(ShareEvent::Changed),
            "renamed"
        );
        while followed.next_within(Duration::from_millis(300)).is_some() {}
        fs::remove_file(path("renamed")).unwrap();
        assert_eq!(
            followed.next_within(PATIENCE),
            Some(ShareEvent::Changed),
            "deleted"
        );
        while followed.next_within(Duration::from_millis(300)).is_some() {}
        io::Write::write_all(&mut open, b"not closed").unwrap();
        assert_eq!(
            followed.next_within(PATIENCE),
            Some(ShareEvent::Changed),
            "written"
        );

        followed.stop.stop();
    }

    #[test]
    fn a_folder_that_is_gone_is_no_longer_watched() {
        let parent = tempfile::tempdir().unwrap();
        let folder = parent.path().join("Clients");
        fs::create_dir(&folder).unwrap();
        let followed = Followed::new_watching(&folder);

        fs::remove_dir_all(&folder).unwrap();

        let events: Vec<_> = followed.events.iter().collect();
        assert_eq!(events.last(), Some(&ShareEvent::Unwatched), "{events:?}");
        assert!(events.contains(&ShareEvent::Changed), "{events:?}");
        // Beside `followed`, which holds the room for both.
        let missing = Followed::new_in(&folder, None);
        assert_eq!(missing.next_within(PATIENCE), Some(ShareEvent::Unwatched));
    }

    #[test]
    fn a_stopped_watch_reports_nothing_and_ends() {
        let folder = tempfile::tempdir().unwrap();
        let followed = Followed::new_watching(folder.path());

        followed.stop.stop();

        // The sender goes with its thread.
        let ended = followed.events.recv_timeout(PATIENCE);
        assert_eq!(ended, Err(mpsc::RecvTimeoutError::Disconnected));
        let already = Stop::default();
        already.stop();
        follow(folder.path(), &already, |event| panic!("{event:?}"));
    }

    #[test]
    fn a_folder_there_is_no_room_for_is_watched_once_there_is() {
        let _all = ROOM.write().unwrap();
        let mut others: Vec<_> = std::iter::from_fn(|| Counted::new().ok()).collect();
        let folder = tempfile::tempdir().unwrap();

        let followed = Followed::new_in(folder.path(), None);

        assert_eq!(followed.next_within(PATIENCE), Some(ShareEvent::Unwatched));
        assert_eq!(followed.next_within(RETRY * 6), None, "said once");
        others.pop();
        let heard = followed.next_within(PATIENCE);
        assert_eq!(heard, Some(ShareEvent::Changed), "what was missed is listed");
        fs::write(folder.path().join("Plan.txt"), "1").unwrap();
        assert_eq!(followed.next_within(PATIENCE), Some(ShareEvent::Changed));
        followed.stop.stop();
        assert!(is_for_want_of_room(&Errno::NOSPC.into()));
        assert!(!is_for_want_of_room(&Errno::NOENT.into()));
    }
}
