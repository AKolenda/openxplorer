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
//! thread of its own, for as long as the caller can wait. What goes into
//! such places to read them, a copy or a compression, asks each one through
//! [`SharesToRead`] before it enters, and Cancel works meanwhile.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use rustix::io::Errno;

use crate::transfer::{Cancellation, Progress, ProgressScope, TransferError};

/// How long a share has to answer before a look goes on without it: a
/// healthy one answers in milliseconds.
pub(crate) const SHARE_ANSWERS_WITHIN: Duration = Duration::from_secs(1);

/// How long a share that is to be read has to answer before the user is
/// asked about it: the disks of a sleeping NAS take 10 to 15 seconds to
/// turn again.
const SHARE_WAKES_WITHIN: Duration = if cfg!(test) {
    Duration::from_millis(1500)
} else {
    Duration::from_secs(20)
};

/// How long a share is waited for before the user is told so.
const TOLD_AFTER: Duration = if cfg!(test) {
    Duration::from_millis(200)
} else {
    Duration::from_secs(1)
};

/// How often a wait for a share looks whether the user cancelled.
const CANCEL_POLL: Duration = Duration::from_millis(50);

/// A drive, share or bind mount at an item or inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountedPlace {
    /// Where it is mounted, spelled as the item is.
    pub path: PathBuf,
    /// The kernel's number for the mount: another one mounted here later has
    /// another.
    id: u64,
}

impl MountedPlace {
    /// The kernel's number for the mount.
    pub(crate) fn id(&self) -> u64 {
        self.id
    }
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

    /// Whether something is mounted at `item` itself that does not answer.
    /// Blocks for at most [`SHARE_ANSWERS_WITHIN`].
    pub(crate) fn is_silent(&self, item: &Path) -> bool {
        self.within(item)
            .first()
            .is_some_and(|place| place.path == item && answers(place, SHARE_ANSWERS_WITHIN) == Answer::Silent)
    }

    /// Follows the link at `link` as the system does, and asks `may_enter`
    /// about each drive or share on the way before anything on it is looked
    /// at, but not about those `link` itself is on. False when it refused
    /// one; a link that leads nowhere is not refused.
    ///
    /// # Errors
    ///
    /// Those of `may_enter`.
    pub(crate) fn may_follow<E>(
        &self,
        link: &Path,
        may_enter: &mut dyn FnMut(&MountedPlace) -> Result<bool, E>,
    ) -> Result<bool, E> {
        let Some(start) = self.real(link) else {
            return Ok(true);
        };
        let mut real = PathBuf::from("/");
        let mut ahead: Vec<OsString> = parts_ahead(&start);
        let mut links = 0;
        while let Some(part) = ahead.pop() {
            if part == ".." {
                real.pop();
                continue;
            }
            real.push(&part);
            if let Some(place) = self.at(&real).filter(|_| !start.starts_with(&real)) {
                if !may_enter(&place)? {
                    return Ok(false);
                }
            }
            match std::fs::read_link(&real) {
                Ok(target) if links < MAX_LINKS => {
                    links += 1;
                    if target.is_absolute() {
                        real = PathBuf::from("/");
                    } else {
                        real.pop();
                    }
                    ahead.extend(parts_ahead(&target));
                }
                // No link: its own name leads on.
                Err(error) if error.kind() == io::ErrorKind::InvalidInput => {}
                _ => return Ok(true),
            }
        }
        Ok(true)
    }

    /// What is mounted at the real path `real` itself.
    fn at(&self, real: &Path) -> Option<MountedPlace> {
        let after = self.points.partition_point(|(point, _)| point.as_path() <= real);
        let (point, id) = self.points.get(after.checked_sub(1)?)?;
        (point == real).then(|| MountedPlace {
            path: point.clone(),
            id: *id,
        })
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

/// The links one path may lead through, as for the system.
const MAX_LINKS: usize = 40;

/// The names `path` leads through, the last first.
fn parts_ahead(path: &Path) -> Vec<OsString> {
    let parts = path.components().filter_map(|part| match part {
        Component::Normal(name) => Some(name.to_owned()),
        Component::ParentDir => Some("..".into()),
        _ => None,
    });
    let mut parts: Vec<OsString> = parts.collect();
    parts.reverse();
    parts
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

/// The shares and drives mounted inside what one operation reads. Each is
/// asked before the operation enters it, and one that was waited for in vain
/// is not waited for as long again, until the user says Try Again.
#[derive(Debug, Default)]
pub(crate) struct SharesToRead {
    places: Vec<MountedPlace>,
    /// Those that stayed silent for as long as they had.
    silent: HashSet<u64>,
}

impl SharesToRead {
    /// Asks all `places` at once and waits for them together, so a share
    /// that sleeps wakes before the operation comes to it. Tells `emit`
    /// which one it waits for.
    ///
    /// # Errors
    ///
    /// Only [`TransferError::Cancelled`].
    pub(crate) fn ask_all(
        places: Vec<MountedPlace>,
        cancel: &Cancellation,
        emit: &mut dyn FnMut(Progress),
    ) -> Result<Self, TransferError> {
        for place in &places {
            let _ = answers(place, Duration::ZERO);
        }
        let started = Instant::now();
        let mut silent = HashSet::new();
        for place in &places {
            if wait_for(place, started, SHARE_WAKES_WITHIN, cancel, emit)? == Answer::Silent {
                silent.insert(place.id);
            }
        }
        Ok(Self { places, silent })
    }

    /// Refuses to enter what is mounted at `item` while it does not answer.
    /// One that is gone says so itself, whatever it is asked.
    ///
    /// # Errors
    ///
    /// [`TransferError::NotAnswering`], or [`TransferError::Cancelled`].
    pub(crate) fn may_enter(
        &mut self,
        item: &Path,
        cancel: &Cancellation,
        emit: &mut dyn FnMut(Progress),
    ) -> Result<(), TransferError> {
        let Some(place) = self.places.iter().find(|place| place.path == item).cloned() else {
            return Ok(());
        };
        match self.ask(&place, cancel, emit)? {
            Answer::Silent => Err(not_answering()),
            _ => Ok(()),
        }
    }

    /// Whether anything is mounted in what is read.
    pub(crate) fn is_empty(&self) -> bool {
        self.places.is_empty()
    }

    /// What `place` says, once it had its time to wake up.
    ///
    /// # Errors
    ///
    /// Only [`TransferError::Cancelled`].
    pub(crate) fn ask(
        &mut self,
        place: &MountedPlace,
        cancel: &Cancellation,
        emit: &mut dyn FnMut(Progress),
    ) -> Result<Answer, TransferError> {
        // The user is asked about a silent one next: after Try Again it has
        // its whole time again.
        let limit = if self.silent.remove(&place.id) {
            SHARE_ANSWERS_WITHIN
        } else {
            SHARE_WAKES_WITHIN
        };
        wait_for(place, Instant::now(), limit, cancel, emit)
    }
}

/// The failure of an item at which a share or drive is mounted that does
/// not answer.
pub(crate) fn not_answering() -> TransferError {
    TransferError::NotAnswering(crate::i18n::gettext(
        "A share or drive is mounted there that does not answer. It may be asleep, switched off or out of \
         reach.",
    ))
}

/// What `place` answers until `limit` has passed since `started`, as
/// [`Answer::Silent`] after that; tells `emit` once that it is waited for.
fn wait_for(
    place: &MountedPlace,
    started: Instant,
    limit: Duration,
    cancel: &Cancellation,
    emit: &mut dyn FnMut(Progress),
) -> Result<Answer, TransferError> {
    let mut is_told = false;
    loop {
        cancel.check()?;
        let answer = answers(place, CANCEL_POLL);
        let waited = started.elapsed();
        if answer != Answer::Silent || waited >= limit {
            return Ok(answer);
        }
        if waited >= TOLD_AFTER && !std::mem::replace(&mut is_told, true) {
            let name = place.path.file_name().unwrap_or(place.path.as_os_str());
            emit(Progress {
                label: crate::i18n::format_message(
                    "Waiting for “{name}” to answer…",
                    &[("name", &name.to_string_lossy())],
                ),
                fraction: 0.0,
                scope: ProgressScope::Waiting,
                bytes: None,
                items: None,
                name: None,
            });
        }
    }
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

    /// A link is followed name by name, through other links, and each mount
    /// on the way is asked about before anything in it is, except those the
    /// link is on; a refusal ends it there.
    #[test]
    fn a_link_asks_about_the_mounts_it_leads_into() {
        let root = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(root.path()).unwrap();
        std::fs::create_dir_all(real.join("home/Work")).unwrap();
        std::fs::create_dir_all(real.join("nas/Client/Old")).unwrap();
        let link = |target: PathBuf, name: &str| {
            std::os::unix::fs::symlink(target, real.join(name)).unwrap();
        };
        link("../nas/Client".into(), "home/Client");
        link(real.join("home/Client/Old/..").join("Old"), "home/Work/Direct");
        link("../Missing".into(), "home/Work/Nowhere");
        link("Loop".into(), "home/Work/Loop");
        let at = |name: &str| real.join(name).to_str().unwrap().to_owned();
        let table = points(&[
            ("/", 1),
            (&at("home"), 2),
            (&at("nas"), 3),
            (&at("nas/Client/Old"), 4),
            (&at("nas 2"), 5),
        ]);
        let follow = |name: &str, refused: u64| -> (Vec<u64>, bool) {
            let mut asked = Vec::new();
            let may_follow = table.may_follow(&real.join(name), &mut |place| {
                asked.push(place.id);
                Ok::<bool, ()>(place.id != refused)
            });
            (asked, may_follow.unwrap())
        };

        assert_eq!(follow("home/Work/Direct", 0), (vec![3, 4, 4], true));
        assert_eq!(follow("home/Work/Direct", 3), (vec![3], false));
        assert_eq!(follow("home/Work/Direct", 4), (vec![3, 4], false));
        assert_eq!(follow("home/Work/Nowhere", 0), (vec![], true));
        assert_eq!(follow("home/Work/Loop", 0), (vec![], true));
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
