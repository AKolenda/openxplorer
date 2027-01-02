// SPDX-License-Identifier: AGPL-3.0-only
//! The index service's jobs, and the thread that works them off.
//!
//! Jobs run one at a time, in the order they came. A mounted share whose
//! server stopped answering ends that: a read of one of its folders waits
//! for as long as the server is gone, and nothing can stop it. The index
//! of every other folder would wait with it, and a search there find
//! nothing new.
//!
//! So a job that has waited for the file system longer than
//! [`ServiceLimits::held_up_after`] is *held up*. The jobs behind it then
//! get another thread ([`JobQueue::relieve`]), and those for the same share
//! wait for it, so a share holds up one thread however many of its folders
//! are indexed. Once it answers, its job goes on, and one of the two
//! threads ends.
//!
//! [`ServiceLimits::held_up_after`]: super::limits::ServiceLimits::held_up_after

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::crawl::ScanJob;
use super::mounts::{mount_for_path, read_mounts, Mount};
use super::text::local_path;
use super::update::UpdateJob;
use super::watch::LocalWatch;
use crate::drive::is_network_filesystem;

/// Work for the service's thread.
#[derive(Debug)]
pub(super) enum Job {
    /// A full scan of one root.
    Scan(ScanJob),
    /// A live update of one changed folder.
    Update(UpdateJob),
    /// Stopping the inotify watch of a closed service.
    StopWatch(LocalWatch),
}

impl Job {
    /// The root the job reads.
    fn root(&self) -> Option<&str> {
        match self {
            Self::Scan(scan) => Some(&scan.root.uri),
            Self::Update(update) => Some(&update.root.uri),
            Self::StopWatch(_) => None,
        }
    }
}

/// Whether a running job waits for the file system.
#[derive(Debug)]
pub(super) struct Progress {
    /// Since when; `None` while it writes to the cache, which another
    /// writer may hold up, but no share.
    reading_since: Mutex<Option<Instant>>,
    /// Held by the job that writes.
    writes: Arc<Mutex<()>>,
}

impl Progress {
    fn new(writes: Arc<Mutex<()>>) -> Self {
        Self {
            reading_since: Mutex::new(Some(Instant::now())),
            writes,
        }
    }

    /// The file system answered, and is asked again from now on.
    pub(super) fn go_on(&self) {
        *lock(&self.reading_since) = Some(Instant::now());
    }

    /// Runs `write`, which changes the cache and reads none of the indexed
    /// folders. Two jobs never write at once: a job that was held up may
    /// come back while another runs.
    pub(super) fn writing<T>(&self, write: impl FnOnce() -> T) -> T {
        *lock(&self.reading_since) = None;
        let written = {
            let _turn = lock(&self.writes);
            write()
        };
        self.go_on();
        written
    }

    fn is_held_up(&self, after: Duration) -> bool {
        lock(&self.reading_since).is_some_and(|since| since.elapsed() >= after)
    }
}

/// A job that runs.
#[derive(Debug)]
struct Running {
    root: Option<String>,
    progress: Arc<Progress>,
}

#[derive(Debug, Default)]
struct Jobs {
    waiting: VecDeque<Job>,
    running: Vec<Running>,
    /// Threads that wait for a job.
    idle: usize,
    /// No job comes any more.
    closed: bool,
}

/// The jobs that wait and those that run.
#[derive(Debug)]
pub(super) struct JobQueue {
    jobs: Mutex<Jobs>,
    /// A job came or ended, or the queue closed.
    changed: Condvar,
    writes: Arc<Mutex<()>>,
    held_up_after: Duration,
}

impl JobQueue {
    pub(super) fn new(held_up_after: Duration) -> Self {
        Self {
            jobs: Mutex::default(),
            changed: Condvar::new(),
            writes: Arc::default(),
            held_up_after,
        }
    }

    pub(super) fn push(&self, job: Job) {
        lock(&self.jobs).waiting.push_back(job);
        self.changed.notify_all();
    }

    /// Lets the threads end once the jobs that wait are done.
    pub(super) fn close(&self) {
        lock(&self.jobs).closed = true;
        self.changed.notify_all();
    }

    /// The next job for the calling thread, waiting until there is one;
    /// `None` when the thread must end: the queue closed, or another thread
    /// does the work.
    pub(super) fn next(&self) -> Option<(Job, Turn<'_>)> {
        let mut jobs = lock(&self.jobs);
        loop {
            if jobs.idle > 0 || !self.are_all_held_up(&jobs) {
                return None;
            }
            if let Some(job) = take_runnable(&mut jobs) {
                let progress = Arc::new(Progress::new(Arc::clone(&self.writes)));
                jobs.running.push(Running {
                    root: job.root().map(str::to_owned),
                    progress: Arc::clone(&progress),
                });
                return Some((
                    job,
                    Turn {
                        queue: self,
                        progress,
                    },
                ));
            }
            if jobs.closed {
                return None;
            }
            jobs.idle += 1;
            jobs = self.changed.wait(jobs).unwrap_or_else(PoisonError::into_inner);
            jobs.idle -= 1;
        }
    }

    /// Whether another thread should be started: a job waits, and every
    /// thread is held up. The service asks each second.
    pub(super) fn needs_relief(&self) -> bool {
        let jobs = lock(&self.jobs);
        jobs.idle == 0 && self.are_all_held_up(&jobs) && runnable(&jobs).is_some()
    }

    /// The roots nothing can be learned about now.
    pub(super) fn held_up_roots(&self) -> HeldUpRoots {
        let jobs = lock(&self.jobs);
        let held_up = jobs
            .running
            .iter()
            .filter(|running| running.progress.is_held_up(self.held_up_after));
        HeldUpRoots::new(held_up.filter_map(|running| running.root.clone()).collect())
    }

    fn are_all_held_up(&self, jobs: &Jobs) -> bool {
        let mut running = jobs.running.iter();
        running.all(|running| running.progress.is_held_up(self.held_up_after))
    }
}

/// The first job that waits whose root, or share, no running job reads.
fn runnable(jobs: &Jobs) -> Option<usize> {
    let read = jobs.running.iter().filter_map(|running| running.root.clone());
    let read = HeldUpRoots::new(read.collect());
    jobs.waiting
        .iter()
        .position(|job| job.root().is_none_or(|root| !read.hold(root)))
}

fn take_runnable(jobs: &mut Jobs) -> Option<Job> {
    let position = runnable(jobs)?;
    jobs.waiting.remove(position)
}

/// A running job's place among the others, given back when dropped, also
/// when the job panicked.
#[derive(Debug)]
pub(super) struct Turn<'a> {
    queue: &'a JobQueue,
    pub(super) progress: Arc<Progress>,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut jobs = lock(&self.queue.jobs);
        jobs.running
            .retain(|running| !Arc::ptr_eq(&running.progress, &self.progress));
        drop(jobs);
        // Jobs for the same root may run now.
        self.queue.changed.notify_all();
    }
}

/// Roots that running jobs read, and the mounted shares they are on.
#[derive(Debug)]
pub(super) struct HeldUpRoots {
    roots: Vec<String>,
    /// Empty without roots, or when the mount table cannot be read.
    mounts: Vec<Mount>,
}

impl HeldUpRoots {
    fn new(roots: Vec<String>) -> Self {
        let mounts = if roots.is_empty() {
            Vec::new()
        } else {
            read_mounts().unwrap_or_default()
        };
        Self { roots, mounts }
    }

    /// Whether `root` is one of them or on the same mounted share. Two
    /// folders of one drive are not the same: only a share is gone as a
    /// whole.
    pub(super) fn hold(&self, root: &str) -> bool {
        if self.roots.iter().any(|held_up| held_up == root) {
            return true;
        }
        let share = self.share_of(root);
        share.is_some() && self.roots.iter().any(|held_up| self.share_of(held_up) == share)
    }

    /// The mounted share that holds the local folder `root`, by its path.
    fn share_of(&self, root: &str) -> Option<&Mount> {
        if self.mounts.is_empty() {
            return None;
        }
        mount_for_path(&local_path(root)?, &self.mounts)
            .filter(|mount| is_network_filesystem(&mount.filesystem_type))
    }
}

/// Locks `mutex`. What it guards is whole between any two statements, so it
/// is used as it is after a thread panicked.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_of_one_mounted_share_are_held_up_together() {
        let held_up = HeldUpRoots {
            roots: vec!["file:///mnt/nas/Clients".to_owned(), "smb://nas/share".to_owned()],
            mounts: vec![
                Mount::new("/", "ext4"),
                Mount::new("/mnt/nas", "nfs4"),
                Mount::new("/mnt/office", "fuse.rclone"),
            ],
        };
        assert!(held_up.hold("file:///mnt/nas/Clients"));
        assert!(held_up.hold("file:///mnt/nas/Photos"));
        assert!(held_up.hold("smb://nas/share"));
        assert!(!held_up.hold("smb://nas/other"));
        assert!(!held_up.hold("file:///mnt/office/Plans"));
        assert!(!held_up.hold("file:///home/demo/Documents"));

        // Reached through a link, the share cannot be told from the drive.
        let linked = HeldUpRoots {
            roots: vec!["file:///home/demo/nas".to_owned()],
            mounts: vec![Mount::new("/", "ext4")],
        };
        assert!(linked.hold("file:///home/demo/nas"));
        assert!(!linked.hold("file:///home/demo/Documents"));
    }

    /// A job that waits for the cache is not held up by a share.
    #[test]
    fn only_a_job_that_reads_can_be_held_up() {
        let progress = Progress::new(Arc::default());
        assert!(progress.is_held_up(Duration::ZERO));
        progress.writing(|| assert!(!progress.is_held_up(Duration::ZERO)));
        assert!(progress.is_held_up(Duration::ZERO));
        assert!(!progress.is_held_up(Duration::from_hours(1)));
    }
}
