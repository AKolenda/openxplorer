// SPDX-License-Identifier: AGPL-3.0-only
//! Copying a folder's small files several at a time, on solid-state
//! storage.
//!
//! A folder of many small files copies at the speed of the round trips
//! per file (open, create, write, set times, close), not of the drive: an
//! SSD or memory serves several of those at once, so a few
//! files copied side by side finish sooner. A spinning disk does the
//! opposite: files read side by side make its head seek between them, so
//! there files are copied one after another, as before.
//!
//! - A copy runs in parallel only when the source item and the
//!   destination folder are both local (`file://`) and both on storage
//!   known not to rotate ([`copy_workers`]). Anything unknown, remote or
//!   on a device (SMB, MTP, `GVfs`, NFS, FUSE) is treated as rotating, so it
//!   is copied one file at a time.
//! - Only the regular files of a folder that holds at least
//!   [`MIN_SMALL_FILES`] of [`SMALL_FILE`] or less are handed to the
//!   [`FilePool`], whose [`MAX_WORKERS`] at most copy their bytes. All else,
//!   the folders, links, larger files, the names the destination cannot
//!   store, the write guard, the questions about a failed entry and the
//!   progress reports, stays on the thread running the copy, in the
//!   folder's order (see `Copier::copy_children`).
//! - Workers copy as one file copy does: through the backend, or through
//!   the engine's streams with the run's check and its one shared speed
//!   limit. They wait while the user pauses, stop when the user cancels,
//!   and stop taking files once the copy that started them gave up.
//! - No crate is added: the pool is a [`std::thread::scope`] and two
//!   channels.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, PoisonError};
use std::thread::Scope;

use super::cancellation::Cancellation;
use super::error::TransferError;
use super::node::{Node, NodeInfo, NodeKind};
use super::options::Copying;
use super::stream_copy::copy_checked;

/// The most files copied at once. More gains little on a fast SSD and
/// would crowd a slower one.
pub(crate) const MAX_WORKERS: usize = 4;

/// The largest file copied beside others, in bytes. A larger one is
/// copied by itself, as its own bytes keep the drive busy.
pub(crate) const SMALL_FILE: u64 = 1024 * 1024;

/// The fewest small files a folder must hold to be copied in parallel:
/// below this, starting the workers costs more than it saves.
pub(crate) const MIN_SMALL_FILES: usize = 8;

/// How many files a copy of `source` into `destination_folder` copies at
/// once: up to [`MAX_WORKERS`], as many as the computer has processors,
/// when both are local and on storage known not to rotate; 1 otherwise.
pub(crate) fn copy_workers(copying: &Copying, source: &dyn Node, destination_folder: &dyn Node) -> usize {
    if let Some(workers) = copying.workers {
        return workers.max(1);
    }
    let (Some(from), Some(to)) = (local_path(source), local_path(destination_folder)) else {
        return 1;
    };
    workers_between(&mut System::live(), &from, &to)
}

/// How many files are copied at once from `from` into `to`, as `system`
/// tells what storage they are on.
fn workers_between(system: &mut System, from: &Path, to: &Path) -> usize {
    if system.solid_state(from) && system.solid_state(to) {
        processors()
    } else {
        1
    }
}

/// The path of `node` when it is a local file, not one `GVfs` or a device
/// serves.
fn local_path(node: &dyn Node) -> Option<PathBuf> {
    if !node.uri().starts_with("file://") {
        return None;
    }
    node.path()
}

/// Up to [`MAX_WORKERS`], as many as the computer runs at once.
fn processors() -> usize {
    std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(MAX_WORKERS)
}

/// Where the kernel says what storage a path is on: `/sys` and the mount
/// table, or a test's copies of them.
pub(crate) struct System {
    /// The sysfs root.
    sys: PathBuf,
    /// The text of `/proc/self/mountinfo`, read when first needed.
    mountinfo: Option<String>,
    mountinfo_path: PathBuf,
}

impl System {
    /// The running kernel's.
    fn live() -> Self {
        Self::at(PathBuf::from("/sys"), PathBuf::from("/proc/self/mountinfo"))
    }

    /// The sysfs at `sys` and the mount table at `mountinfo`.
    pub(crate) fn at(sys: PathBuf, mountinfo: PathBuf) -> Self {
        Self {
            sys,
            mountinfo: None,
            mountinfo_path: mountinfo,
        }
    }

    /// True only when `path` is known to be on storage that does not
    /// rotate: memory (tmpfs, ramfs) or a block device whose queue says so.
    /// Unknown storage counts as rotating.
    pub(crate) fn solid_state(&mut self, path: &Path) -> bool {
        self.rotational(path) == Some(false)
    }

    /// Whether `path` is on rotating storage, or `None` when that is not
    /// known (a network or FUSE file system, a pool of disks).
    fn rotational(&mut self, path: &Path) -> Option<bool> {
        let device = fs::metadata(path).ok()?.dev();
        let (major, minor) = (rustix::fs::major(device), rustix::fs::minor(device));
        if major != 0 {
            // A FUSE file system on a disk (ntfs-3g's `fuseblk`) reports the
            // disk's numbers, but serves files through a daemon.
            if self
                .mount_of(path, device)
                .is_some_and(|mount| mount.fs_type.starts_with("fuse"))
            {
                return None;
            }
            return self.block_rotational(major, minor);
        }
        // Device 0 is the kernel's numbering for file systems without one
        // block device of their own: memory, the network, FUSE, and the
        // subvolumes of btrfs, which still name their device as the
        // mount's source.
        let mount = self.mount_of(path, device)?;
        self.mount_rotational(&mount)
    }

    /// Whether the file system `mount` is on rotating storage: never for
    /// memory; for a block device named as its source, what the device
    /// says; unknown for the rest (the network, FUSE, ZFS pools).
    fn mount_rotational(&self, mount: &Mount) -> Option<bool> {
        match mount.fs_type.as_str() {
            "tmpfs" | "ramfs" => Some(false),
            // FUSE serves files through a daemon, whatever it is mounted from.
            fs_type if fs_type.starts_with("fuse") => None,
            _ if mount.source.starts_with("/dev/") => {
                let device = fs::metadata(&mount.source).ok()?.rdev();
                let major = rustix::fs::major(device);
                if major == 0 {
                    return None;
                }
                self.block_rotational(major, rustix::fs::minor(device))
            }
            _ => None,
        }
    }

    /// What the block device `major:minor` says of itself; a partition
    /// has no queue, so its disk's is read.
    fn block_rotational(&self, major: u32, minor: u32) -> Option<bool> {
        let device = self.sys.join(format!("dev/block/{major}:{minor}"));
        [
            device.join("queue/rotational"),
            device.join("../queue/rotational"),
        ]
        .iter()
        .find_map(|queue| fs::read_to_string(queue).ok())
        .and_then(|text| match text.trim() {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        })
    }

    /// The mount `path`, on the device `device`, is on: the mount of that
    /// device, else the one with the longest mount point above the path.
    fn mount_of(&mut self, path: &Path, device: u64) -> Option<Mount> {
        if self.mountinfo.is_none() {
            self.mountinfo = Some(fs::read_to_string(&self.mountinfo_path).ok()?);
        }
        let mounts: Vec<Mount> = self
            .mountinfo
            .as_deref()?
            .lines()
            .filter_map(Mount::parse)
            .collect();
        let numbers = (rustix::fs::major(device), rustix::fs::minor(device));
        if let Some(mount) = mounts.iter().rev().find(|mount| mount.device == numbers) {
            return Some(mount.clone());
        }
        let path = fs::canonicalize(path).ok()?;
        mounts
            .into_iter()
            .filter(|mount| path.starts_with(&mount.point))
            .max_by_key(|mount| mount.point.as_os_str().len())
    }
}

/// One line of `/proc/self/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mount {
    /// The device number the mount's files report, as major and minor.
    device: (u32, u32),
    /// Where it is mounted.
    point: PathBuf,
    /// The file system type, such as `ext4` or `tmpfs`.
    fs_type: String,
    /// What is mounted, such as `/dev/nvme0n1p2` or `//server/share`.
    source: String,
}

impl Mount {
    /// Reads one line: `id parent major:minor root point options
    /// [optional...] - type source super-options`.
    fn parse(line: &str) -> Option<Self> {
        let (left, right) = line.split_once(" - ")?;
        let mut fields = left.split(' ');
        let numbers = fields.nth(2)?;
        let point = fields.nth(1)?;
        let (major, minor) = numbers.split_once(':')?;
        let mut right = right.split(' ');
        Some(Self {
            device: (major.parse().ok()?, minor.parse().ok()?),
            point: PathBuf::from(unescape(point)),
            fs_type: right.next()?.to_owned(),
            source: unescape(right.next()?),
        })
    }
}

/// Undoes the octal escapes (`\040` for a space) the mount table writes
/// for spaces, tabs, new lines and backslashes.
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escape = bytes.get(index + 1..index + 4).filter(|_| bytes[index] == b'\\');
        let value = escape
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        if let Some(value) = value {
            out.push(value);
            index += 4;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One small file for a worker to copy.
pub(crate) struct FileJob {
    /// Where the file is in its folder's listing, so failures are asked
    /// about in the folder's order.
    pub(crate) index: usize,
    /// The file.
    pub(crate) source: Box<dyn Node>,
    /// What it was when handed out (XFER-017); the worker reads it again
    /// as it starts copying it, so the check of the copy, its report and
    /// a move's record of it describe the file the copy was made from.
    pub(crate) info: NodeInfo,
    /// Its new name in staging, which the write guard allowed.
    pub(crate) target: Box<dyn Node>,
}

/// A file a worker has copied, or failed to.
pub(crate) struct Finished {
    pub(crate) job: FileJob,
    pub(crate) result: Result<Handled, TransferError>,
}

/// What a worker did with a file it took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Handled {
    /// It is copied.
    Copied,
    /// It was no longer a regular file when the worker started, so
    /// nothing was made of it: the copy copies it by itself, as what it
    /// is now.
    NotAFile,
}

/// The workers of one folder, and the files handed to them.
pub(crate) struct FilePool<'p> {
    jobs: Option<mpsc::Sender<FileJob>>,
    finished: &'p mpsc::Receiver<Finished>,
    /// Files handed out whose result has not been taken.
    in_flight: usize,
    /// Set when the copy gives up: workers take no more files.
    abandoned: &'p AtomicBool,
}

impl FilePool<'_> {
    /// Runs `body` with a pool of `workers` threads copying files as
    /// `copying` says, until `cancel` stops them. Every worker has
    /// finished before this returns, so nothing writes into staging once
    /// the copy returns, whatever `body` returned.
    pub(crate) fn run<R>(
        workers: usize,
        cancel: &Cancellation,
        copying: &Copying,
        body: impl FnOnce(&mut FilePool<'_>) -> R,
    ) -> R {
        let abandoned = AtomicBool::new(false);
        let (jobs, queue) = mpsc::channel::<FileJob>();
        let (done, finished) = mpsc::channel::<Finished>();
        let queue = Mutex::new(queue);
        std::thread::scope(|scope| {
            for _ in 0..workers.max(1) {
                spawn_worker(scope, &queue, done.clone(), &abandoned, cancel, copying);
            }
            drop(done);
            let mut pool = FilePool {
                jobs: Some(jobs),
                finished: &finished,
                in_flight: 0,
                abandoned: &abandoned,
            };
            let result = body(&mut pool);
            // The workers stop taking files; the scope waits for the ones
            // they are copying.
            drop(pool);
            result
        })
    }

    /// Hands `job` to the next free worker.
    pub(crate) fn submit(&mut self, job: FileJob) {
        if let Some(jobs) = &self.jobs {
            if jobs.send(job).is_ok() {
                self.in_flight += 1;
            }
        }
    }

    /// Files handed out whose result has not been taken.
    pub(crate) fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// A finished file, without waiting for one.
    pub(crate) fn try_finished(&mut self) -> Option<Finished> {
        let finished = self.finished.try_recv().ok()?;
        self.in_flight -= 1;
        Some(finished)
    }

    /// The next file to finish, waiting for it; `None` once every file
    /// handed out was taken.
    ///
    /// # Errors
    ///
    /// Every worker stopped (a panic) while files handed out are still
    /// waiting: nothing will finish them, so the copy stops, and the scope
    /// passes the panic on.
    pub(crate) fn wait_finished(&mut self) -> Result<Option<Finished>, TransferError> {
        if self.in_flight == 0 {
            return Ok(None);
        }
        let finished = self.finished.recv().map_err(|_| stopped_unexpectedly())?;
        self.in_flight -= 1;
        Ok(Some(finished))
    }
}

impl Drop for FilePool<'_> {
    /// Tells the workers to take no more files and to stop once the ones
    /// they copy are done.
    fn drop(&mut self) {
        self.abandoned.store(true, Ordering::Release);
        self.jobs = None;
    }
}

/// Starts a worker that copies the files of `queue` until the pool
/// closes, sending each result to `done`.
fn spawn_worker<'scope>(
    scope: &'scope Scope<'scope, '_>,
    queue: &'scope Mutex<mpsc::Receiver<FileJob>>,
    done: mpsc::Sender<Finished>,
    abandoned: &'scope AtomicBool,
    cancel: &'scope Cancellation,
    copying: &'scope Copying,
) {
    scope.spawn(move || loop {
        // One worker waits on the queue at a time; the others wait for it.
        let job = queue.lock().unwrap_or_else(PoisonError::into_inner).recv();
        let Ok(mut job) = job else {
            return;
        };
        if abandoned.load(Ordering::Acquire) {
            return;
        }
        let result = panic::catch_unwind(AssertUnwindSafe(|| copy_small_file(&mut job, cancel, copying)));
        match result {
            Ok(result) => {
                if done.send(Finished { job, result }).is_err() {
                    return;
                }
            }
            // The copy waiting for this file hears of it, so it never
            // waits forever; the scope then passes the panic on.
            Err(panic) => {
                let result = Err(stopped_unexpectedly());
                let _ = done.send(Finished { job, result });
                panic::resume_unwind(panic);
            }
        }
    });
}

/// Copies one small file as one file copy does, without progress reports
/// of its own: the copy reports it once it is done. Waits while the user
/// pauses.
///
/// The file is read again first, as a copy made one at a time reads it
/// right before copying it: it may have been listed or handed out long
/// before, and changed since. What it is now is what the copy is checked
/// against (a change while it is copied then fails the check, as it does
/// one at a time) and what a move records of it (XFER-013).
fn copy_small_file(
    job: &mut FileJob,
    cancel: &Cancellation,
    copying: &Copying,
) -> Result<Handled, TransferError> {
    cancel.wait_while_paused();
    cancel.check()?;
    // XFER-017: inspected without following a symbolic link.
    let info = job.source.info(Some(cancel))?;
    if info.kind != NodeKind::File {
        return Ok(Handled::NotAFile);
    }
    job.info = info;
    let copied = if copying.options.streams() {
        copy_checked(
            job.source.as_ref(),
            &job.info,
            job.target.as_ref(),
            copying,
            cancel,
            &mut |_| {
                cancel.wait_while_paused();
            },
        )
    } else {
        job.source.copy_file(job.target.as_ref(), cancel, &mut |_, _| {
            cancel.wait_while_paused();
        })
    };
    copied.map(|()| Handled::Copied)
}

/// The error of a copy whose worker stopped unexpectedly (a panic).
fn stopped_unexpectedly() -> TransferError {
    TransferError::failed(crate::i18n::gettext(
        "The file operation stopped unexpectedly. Check the folder before trying again.",
    ))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{symlink, MetadataExt};

    use super::*;

    /// A sysfs and mount table of a test's own.
    struct FakeSystem {
        root: tempfile::TempDir,
    }

    impl FakeSystem {
        fn new() -> Self {
            let root = tempfile::tempdir().expect("a folder");
            fs::create_dir_all(root.path().join("sys/dev/block")).expect("sysfs");
            fs::write(root.path().join("mountinfo"), "").expect("mount table");
            Self { root }
        }

        fn sys(&self) -> PathBuf {
            self.root.path().join("sys")
        }

        /// The block device `major:minor`, a disk whose queue says
        /// `rotational`.
        fn disk(&self, major: u32, minor: u32, rotational: &str) {
            let queue = self.sys().join(format!("dev/block/{major}:{minor}/queue"));
            fs::create_dir_all(&queue).expect("queue");
            fs::write(queue.join("rotational"), rotational).expect("rotational");
        }

        /// The partition `major:minor` of the disk `disk`, linked as sysfs
        /// links a partition into its disk's folder.
        fn partition(&self, disk: &str, major: u32, minor: u32, rotational: &str) {
            let disk_folder = self.root.path().join("devices").join(disk);
            fs::create_dir_all(disk_folder.join("queue")).expect("queue");
            fs::write(disk_folder.join("queue/rotational"), rotational).expect("rotational");
            let partition = disk_folder.join(format!("{disk}p1"));
            fs::create_dir_all(&partition).expect("partition");
            symlink(&partition, self.sys().join(format!("dev/block/{major}:{minor}"))).expect("link");
        }

        fn mounts(&self, table: &str) {
            fs::write(self.root.path().join("mountinfo"), table).expect("mount table");
        }

        fn system(&self) -> System {
            System::at(self.sys(), self.root.path().join("mountinfo"))
        }
    }

    /// The major and minor numbers of `path`'s device.
    fn device_of(path: &Path) -> (u32, u32) {
        let device = fs::metadata(path).expect("stat").dev();
        (rustix::fs::major(device), rustix::fs::minor(device))
    }

    /// Makes `path`'s storage read as `rotational` ("0" or "1"), through
    /// its block device or, for a device without one, a mount table naming
    /// a block device as the source.
    fn storage_of(fake: &FakeSystem, path: &Path, rotational: &str) {
        let (major, minor) = device_of(path);
        if major != 0 {
            fake.disk(major, minor, rotational);
            return;
        }
        // Any block or character device's numbers do: `/dev/null` is on
        // every Linux system.
        let null = fs::metadata("/dev/null").expect("/dev/null").rdev();
        fake.disk(rustix::fs::major(null), rustix::fs::minor(null), rotational);
        fake.mounts(&format!(
            "40 1 0:{minor} / {} rw,relatime shared:1 - ext4 /dev/null rw\n",
            path.display()
        ));
    }

    #[test]
    fn a_disk_says_whether_it_rotates() {
        let fake = FakeSystem::new();
        fake.disk(8, 0, "1\n");
        fake.disk(259, 0, "0\n");
        let system = fake.system();
        assert_eq!(system.block_rotational(8, 0), Some(true));
        assert_eq!(system.block_rotational(259, 0), Some(false));
        assert_eq!(system.block_rotational(7, 3), None, "unknown");
    }

    #[test]
    fn a_partition_reads_its_disks_queue() {
        let fake = FakeSystem::new();
        fake.partition("nvme0n1", 259, 1, "0");
        fake.partition("sda", 8, 1, "1");
        let system = fake.system();
        assert_eq!(system.block_rotational(259, 1), Some(false));
        assert_eq!(system.block_rotational(8, 1), Some(true));
    }

    #[test]
    fn rotating_or_unknown_storage_copies_one_file_at_a_time() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path();

        let unknown = FakeSystem::new();
        assert_eq!(workers_between(&mut unknown.system(), path, path), 1);

        let spinning = FakeSystem::new();
        storage_of(&spinning, path, "1");
        assert!(!spinning.system().solid_state(path));
        assert_eq!(workers_between(&mut spinning.system(), path, path), 1);

        let solid = FakeSystem::new();
        storage_of(&solid, path, "0");
        assert!(solid.system().solid_state(path));
        assert_eq!(workers_between(&mut solid.system(), path, path), processors());
        assert!((1..=MAX_WORKERS).contains(&processors()));
    }

    #[test]
    fn a_copy_onto_or_from_a_disk_that_rotates_is_one_file_at_a_time() {
        let solid_folder = tempfile::tempdir().expect("a folder");
        let solid = FakeSystem::new();
        storage_of(&solid, solid_folder.path(), "0");
        // A path that is not there has unknown storage, as a share's does.
        let gone = solid_folder.path().join("gone");
        assert_eq!(
            workers_between(&mut solid.system(), solid_folder.path(), &gone),
            1
        );
        assert_eq!(
            workers_between(&mut solid.system(), &gone, solid_folder.path()),
            1
        );
    }

    #[test]
    fn memory_is_solid_state_and_the_network_is_unknown() {
        let fake = FakeSystem::new();
        let system = fake.system();
        let mount = |fs_type: &str, source: &str| Mount {
            device: (0, 40),
            point: PathBuf::from("/mnt/place"),
            fs_type: fs_type.to_owned(),
            source: source.to_owned(),
        };
        assert_eq!(system.mount_rotational(&mount("tmpfs", "tmpfs")), Some(false));
        assert_eq!(system.mount_rotational(&mount("ramfs", "none")), Some(false));
        assert_eq!(system.mount_rotational(&mount("cifs", "//server/share")), None);
        assert_eq!(system.mount_rotational(&mount("nfs4", "server:/export")), None);
        assert_eq!(
            system.mount_rotational(&mount("fuse.gvfsd-fuse", "gvfsd-fuse")),
            None
        );
        assert_eq!(system.mount_rotational(&mount("zfs", "pool/home")), None);
        assert_eq!(
            system.mount_rotational(&mount("btrfs", "/dev/not-a-device")),
            None
        );
        // ntfs-3g on a disk: FUSE, whatever the disk says.
        let null = fs::metadata("/dev/null").expect("/dev/null").rdev();
        fake.disk(rustix::fs::major(null), rustix::fs::minor(null), "0");
        assert_eq!(system.mount_rotational(&mount("fuseblk", "/dev/null")), None);
        assert_eq!(system.mount_rotational(&mount("ext4", "/dev/null")), Some(false));
    }

    #[test]
    fn mount_table_lines_are_read_with_their_escapes() {
        let line = "36 35 0:42 /home /mnt/my\\040disk rw,noatime master:1 - btrfs /dev/nvme0n1p2 rw,ssd";
        assert_eq!(
            Mount::parse(line),
            Some(Mount {
                device: (0, 42),
                point: PathBuf::from("/mnt/my disk"),
                fs_type: "btrfs".to_owned(),
                source: "/dev/nvme0n1p2".to_owned(),
            })
        );
        assert_eq!(Mount::parse("not a mount line"), None);
        assert_eq!(unescape("a\\134b\\011c\\x"), "a\\b\tc\\x");
    }

    #[test]
    fn a_path_is_on_the_mount_of_its_device_else_the_closest_above_it() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = fs::canonicalize(folder.path()).expect("canonical");
        let (major, minor) = device_of(&path);
        let fake = FakeSystem::new();
        fake.mounts(&format!(
            "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n\
             2 1 {major}:{minor} / {} rw - tmpfs tmpfs rw\n",
            path.parent().expect("a parent").display()
        ));
        let mut system = fake.system();
        let device = fs::metadata(&path).expect("stat").dev();
        let found = system.mount_of(&path, device).expect("a mount");
        assert_eq!(found.fs_type, "tmpfs");

        let other = FakeSystem::new();
        other.mounts(&format!(
            "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n\
             2 1 8:2 / {} rw - xfs /dev/sda2 rw\n",
            path.parent().expect("a parent").display()
        ));
        let found = other.system().mount_of(&path, u64::MAX).expect("a mount");
        assert_eq!(found.fs_type, "xfs");
    }
}
