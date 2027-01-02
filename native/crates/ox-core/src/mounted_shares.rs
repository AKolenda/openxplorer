// SPDX-License-Identifier: AGPL-3.0-only
//! The shares and drives mounted inside what an operation works on, from the
//! mount table, and whether one of them answers.
//!
//! A share mounted in a folder looks like one more subfolder of it, but a
//! question about it goes to its server. One that sleeps, or is out of
//! reach, does not answer for as long as it is, and the kernel does not
//! take the question back: the thread that asked waits, and no Cancel
//! reaches it. So the mount table, which is this computer's own, says
//! first where such places are, and [`answers`] asks one of them on a
//! thread of its own, for as long as the caller can wait.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use rustix::io::Errno;

/// A drive, share or bind mount at an item or inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedPlace {
    /// Where it is mounted, spelled as the item is.
    pub path: PathBuf,
    /// The kernel's number for the mount: another one mounted here later has
    /// another.
    id: u64,
}

/// Where something was mounted when the mount table was read, once for
/// thousands of items.
#[derive(Debug, Default)]
pub struct MountPoints {
    /// Every mount point, in path order, with its mount.
    points: Vec<(PathBuf, u64)>,
    /// The folder asked about last and its real path: the items of a
    /// selection are mostly in one.
    folder: RefCell<Option<(PathBuf, Option<PathBuf>)>>,
}

impl MountPoints {
    /// Reads the mount table now; no mount is known when it cannot be read.
    #[must_use]
    pub fn read() -> Self {
        let mut points: Vec<(PathBuf, u64)> = crate::sizes::mounts::read_mounts()
            .unwrap_or_default()
            .into_iter()
            .map(|mount| (mount.point, mount.id))
            .collect();
        // Stable, so of two mounts on one place the later, on top, is last.
        points.sort_by(|(one, _), (other, _)| one.cmp(other));
        Self {
            points,
            folder: RefCell::default(),
        }
    }

    /// What is mounted at `item` itself, first, and inside it, in path
    /// order. The links above `item` are followed, as the mount table names
    /// real paths; `item` itself is not. Nothing mounted is looked at.
    #[must_use]
    pub fn within(&self, item: &Path) -> Vec<MountedPlace> {
        let Some(real) = self.real(item) else {
            return Vec::new();
        };
        let mut places: Vec<MountedPlace> = Vec::new();
        // In path order, what is inside an item follows right after it.
        let first = self.points.partition_point(|(point, _)| *point < real);
        for (point, id) in &self.points[first..] {
            let Ok(inside) = point.strip_prefix(&real) else {
                break;
            };
            let path = if inside.as_os_str().is_empty() {
                item.to_path_buf()
            } else {
                item.join(inside)
            };
            match places.last_mut() {
                Some(below) if below.path == path => below.id = *id,
                _ => places.push(MountedPlace { path, id: *id }),
            }
        }
        places
    }

    /// `item` with the links above it followed.
    fn real(&self, item: &Path) -> Option<PathBuf> {
        let (folder, name) = (item.parent()?, item.file_name()?);
        let mut known = self.folder.borrow_mut();
        if known.as_ref().is_none_or(|(last, _)| last != folder) {
            *known = Some((folder.to_path_buf(), std::fs::canonicalize(folder).ok()));
        }
        let (_, real) = known.as_ref()?;
        Some(real.as_ref()?.join(name))
    }
}

/// What a share or drive said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// It is there, and lists its first folder or says why it does not.
    Ready,
    /// It is gone: its program ended, its server dropped it, its disk was
    /// pulled out.
    Gone(Errno),
    /// Nothing so far.
    Silent,
}

/// The errors a place answers with whose share or drive is gone, whatever it
/// is asked.
const GONE: [Errno; 9] = [
    Errno::NOTCONN,
    Errno::IO,
    Errno::NODEV,
    Errno::NXIO,
    Errno::SHUTDOWN,
    Errno::STALE,
    Errno::HOSTDOWN,
    Errno::HOSTUNREACH,
    Errno::TIMEDOUT,
];

/// A question to one mount, and its answer once it came.
#[derive(Debug, Default)]
struct Question {
    answer: Mutex<Option<Answer>>,
    told: Condvar,
}

/// The questions no answer came to yet, by mount: a share that stays silent
/// holds one thread, however often it is asked.
fn pending() -> MutexGuard<'static, HashMap<u64, Arc<Question>>> {
    static PENDING: OnceLock<Mutex<HashMap<u64, Arc<Question>>>> = OnceLock::new();
    locked(PENDING.get_or_init(Mutex::default))
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a question to what is mounted at `item` waits for its answer, as
/// every question to a silent share does.
#[cfg(test)]
pub(crate) fn is_being_asked(item: &Path) -> bool {
    let places = MountPoints::read().within(item);
    places.iter().any(|place| pending().contains_key(&place.id))
}

/// Whether what is mounted at `place` answers `within` that time. Blocks for
/// at most as long.
#[must_use]
pub fn answers(place: &MountedPlace, within: Duration) -> Answer {
    ask(place.id, within, {
        let path = place.path.clone();
        move || look(&path)
    })
}

/// [`answers`] of the mount `id`, as `look` finds out on a thread of its own
/// unless one still waits for an earlier question.
fn ask(id: u64, within: Duration, look: impl FnOnce() -> Answer + Send + 'static) -> Answer {
    let question = {
        let mut pending = pending();
        if let Some(question) = pending.get(&id) {
            Arc::clone(question)
        } else {
            let question = Arc::new(Question::default());
            let asking = Arc::clone(&question);
            let started = std::thread::Builder::new()
                .name("ox-mounted-share".to_owned())
                .spawn(move || {
                    let answer = look();
                    self::pending().remove(&id);
                    *locked(&asking.answer) = Some(answer);
                    asking.told.notify_all();
                });
            if started.is_err() {
                // Nobody can find out: the caller looks itself.
                return Answer::Ready;
            }
            pending.insert(id, Arc::clone(&question));
            question
        }
    };
    let answer = locked(&question.answer);
    let (answer, _) = question
        .told
        .wait_timeout_while(answer, within, |answer| answer.is_none())
        .unwrap_or_else(PoisonError::into_inner);
    answer.unwrap_or(Answer::Silent)
}

/// Asks the share at `path` two things a kernel does not answer from
/// memory alone: how much room it has, and what its first item is.
fn look(path: &Path) -> Answer {
    let room = rustix::fs::statvfs(path).map(|_| ());
    let listing = std::fs::read_dir(path).and_then(|mut items| items.next().transpose().map(|_| ()));
    let listing = listing.map_err(|error: io::Error| Errno::from_io_error(&error).unwrap_or(Errno::IO));
    match room.and(listing) {
        Err(error) if GONE.contains(&error) => Answer::Gone(error),
        _ => Answer::Ready,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn points(points: &[(&str, u64)]) -> MountPoints {
        let mut points: Vec<(PathBuf, u64)> = points
            .iter()
            .map(|(point, id)| (PathBuf::from(point), *id))
            .collect();
        points.sort_by(|(one, _), (other, _)| one.cmp(other));
        MountPoints {
            points,
            folder: RefCell::default(),
        }
    }

    /// The places come in path order, spelled as the item is, also through a
    /// link above it, and of two mounts on one place the upper one counts.
    #[test]
    fn what_is_mounted_in_an_item_is_found_by_the_table() {
        let root = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(root.path()).unwrap();
        std::fs::create_dir(real.join("Drive")).unwrap();
        std::os::unix::fs::symlink(real.join("Drive"), real.join("Work")).unwrap();
        let at = |name: &str| real.join(name).to_str().unwrap().to_owned();
        let table = points(&[
            (&at("Drive/Projects/b/Share"), 7),
            (&at("Drive/Projects/a"), 5),
            (&at("Drive/Projects/a"), 6),
            (&at("Drive/Projects 2"), 8),
            ("/", 1),
        ]);

        let found = |item: &str| -> Vec<(String, u64)> {
            table
                .within(&real.join(item))
                .into_iter()
                .map(|place| {
                    let shown = place.path.strip_prefix(&real).unwrap();
                    (shown.to_str().unwrap().to_owned(), place.id)
                })
                .collect()
        };

        assert_eq!(
            found("Work/Projects"),
            [
                ("Work/Projects/a".to_owned(), 6),
                ("Work/Projects/b/Share".to_owned(), 7)
            ]
        );
        assert_eq!(found("Drive/Projects 2"), [("Drive/Projects 2".to_owned(), 8)]);
        assert!(found("Drive/Other").is_empty());
    }

    /// A share that does not answer is asked by one thread only, and its
    /// late answer reaches whoever waits by then.
    #[test]
    fn a_silent_share_is_asked_once_and_heard_late() {
        const MOUNT: u64 = u64::MAX;
        let (answer, share) = mpsc::channel();
        let quick = Duration::from_millis(20);
        let silent = ask(MOUNT, quick, move || share.recv().unwrap());
        assert_eq!(silent, Answer::Silent);
        // A second thread would answer at once.
        let again = ask(MOUNT, Duration::from_millis(300), || Answer::Ready);
        assert_eq!(again, Answer::Silent);

        let gone = Answer::Gone(Errno::NOTCONN);
        // It hears the late answer, or asks anew just after it came.
        let waiting = std::thread::spawn(move || ask(MOUNT, Duration::from_mins(1), move || gone));
        answer.send(gone).unwrap();
        assert_eq!(waiting.join().unwrap(), gone);
        assert_eq!(
            ask(MOUNT, Duration::from_mins(1), || Answer::Ready),
            Answer::Ready
        );
    }

    #[test]
    fn a_folder_that_lists_is_ready() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(look(folder.path()), Answer::Ready);
        // Not being allowed to list it is an answer too.
        assert_eq!(look(&folder.path().join("missing")), Answer::Ready);
    }
}
