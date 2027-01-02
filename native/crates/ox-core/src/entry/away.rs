// SPDX-License-Identifier: AGPL-3.0-only
//! Items of a folder on this computer that lead to a share: the mount point
//! of one, and links to one.
//!
//! GIO looks at a folder's items one after another and follows links, so a
//! single share that stopped answering kept the rows of everything after it
//! back for as long as it was silent. These items are told from the others
//! by the mount table and by where the links say they lead
//! ([`leading_away`]), without a look at any share, and are asked about
//! apart ([`Asked`]): each on a thread that may wait as long as it takes,
//! while the folder is listed.
//!
//! The listing waits a moment for the answers, so a slow share's rows come
//! whole. An item without one is then listed as it was last seen, or with
//! what the folder itself says of it ([`unanswered`]), and the folder is
//! listed again once the share answers ([`when_answered`]).
//!
//! A silent share holds at most [`THREADS_PER_SHARE`] threads, and all of
//! them together [`MOST_THREADS`], however often its folders are listed: an
//! item is not asked about again while its last question is open.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use gio::prelude::*;
use rustix::fs::FileType;

use super::{entry_from_info, unreadable, Entry, ATTRIBUTES};
use crate::search::{mount_holding, read_numbered_mounts, Mount};
use crate::share_watch::is_local;

/// How long a listing waits for an item never seen before, from the
/// question or the last answer of its share on: longer than a slow share
/// takes, so its row comes once, and whole. A share is silent after it.
const FIRST_WAIT: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2000 });
/// How long it waits for one whose row it has from before, or whose share
/// is silent already.
const NEXT_WAIT: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 300 });
/// How long an answer stands for the listing that is made because it came.
/// Every other listing asks anew.
const FRESH: Duration = Duration::from_secs(2);
/// The most threads that wait for one share.
const THREADS_PER_SHARE: usize = 4;
/// The most threads that wait for all shares.
const MOST_THREADS: usize = 32;
/// About how many items are remembered: beyond it, those without an open
/// question are let go.
const MOST_KNOWN: usize = 4096;
/// The most questions open for one share; more items wait for room, or go
/// without an answer when the share is silent.
const MOST_OPEN: usize = 1024;
/// How many items a listing waits for before it lets answers gather
/// ([`GATHER`]), rather than look through them all for each one.
const MANY: usize = 64;
const GATHER: Duration = Duration::from_millis(10);
/// The most links followed for one item, as the kernel does.
const MOST_LINKS: usize = 40;

/// A mount: where it is, and its number, which a new one there does not
/// share.
type Share = (PathBuf, u64);

/// Stands for the share of an item that may lead to one: its way was too
/// long to follow.
const UNKNOWN_SHARE: Share = (PathBuf::new(), 0);

/// What an item was when it was asked about: one that changed since is
/// another, whose answer is not this one's.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    /// The share it leads to.
    share: Share,
    /// The number and the last change of the link, when it is one.
    link: Option<(u64, i64, i64)>,
}

/// An item that leads to a share.
#[derive(Debug, Clone)]
pub(crate) struct Away {
    pub(crate) name: OsString,
    path: PathBuf,
    /// What the folder says it is.
    kind: FileType,
    identity: Identity,
}

/// The items of `folder`, which GIO lists from this computer, that lead to
/// a share; none when the folder itself is on one. Looks at no share.
pub(super) fn leading_away(folder: &gio::File) -> Vec<Away> {
    Mounted::now().leading_away(folder, |_| true)
}

impl Away {
    /// Whether it is the mount point of a share, not a link to one.
    pub(crate) fn is_mount_point(&self) -> bool {
        self.identity.link.is_none()
    }

    pub(crate) fn uri(&self) -> String {
        gio::File::for_path(&self.path).uri().into()
    }
}

/// What is mounted at one time.
#[derive(Debug, Default)]
pub(crate) struct Mounted {
    numbers: Vec<u64>,
    mounts: Vec<Mount>,
    /// Where the shares among them are, without links.
    shares: Vec<PathBuf>,
}

impl Mounted {
    /// What is mounted now; nothing when the mount table cannot be read.
    pub(crate) fn now() -> Self {
        let mounts = read_numbered_mounts().unwrap_or_default();
        let (numbers, mounts): (Vec<u64>, Vec<Mount>) = mounts.into_iter().unzip();
        let shares = mounts.iter().filter(|mount| !is_local(&mount.path, &mounts));
        let shares = shares.map(|mount| mount.path.clone()).collect();
        Self {
            numbers,
            mounts,
            shares,
        }
    }

    /// The names of the shares mounted in the folder at `real`, a path
    /// without links.
    pub(crate) fn shares_in<'a>(&'a self, real: &'a Path) -> impl Iterator<Item = &'a OsStr> {
        let here = self
            .shares
            .iter()
            .filter(move |share| share.parent() == Some(real));
        here.filter_map(|share| share.file_name())
    }

    /// Whether a look at every item of the folder at `path`, whose path
    /// without links is `real`, may ask a share: it holds a link, or a share
    /// is mounted in it. Costs little more than reading the names.
    pub(crate) fn may_be_asked_from(&self, path: &Path, real: &Path) -> bool {
        let may_be_link = |kind| matches!(kind, FileType::Symlink | FileType::Unknown);
        !self.shares.is_empty()
            && (self.shares_in(real).next().is_some()
                || unreadable::items_in(path).any(|(_, kind)| may_be_link(kind)))
    }

    /// The items of `folder` among those `wanted` by name that lead to a
    /// share ([`leading_away`]).
    pub(crate) fn leading_away(&self, folder: &gio::File, wanted: impl Fn(&OsStr) -> bool) -> Vec<Away> {
        if self.shares.is_empty() {
            return Vec::new();
        }
        let (numbers, mounts) = (&self.numbers, &self.mounts);
        let Some(listed) = folder.path() else {
            return Vec::new();
        };
        let Some(real) = std::fs::canonicalize(&listed)
            .ok()
            .filter(|real| is_local(real, mounts))
        else {
            return Vec::new();
        };
        let share_at = |path: &Path| -> Option<Share> {
            let mount = mount_holding(path, mounts)?;
            let index = mounts.iter().rposition(|other| other == mount)?;
            Some((mount.path.clone(), numbers[index]))
        };
        let mounted: HashSet<&OsStr> = self.shares_in(&real).collect();
        let items: Vec<(OsString, FileType)> = unreadable::items_in(&listed)
            .filter(|(name, _)| wanted(name))
            .collect();
        let may_be_links = [FileType::Symlink, FileType::Unknown];
        let links = items
            .iter()
            .filter(|(_, kind)| may_be_links.contains(kind))
            .count();
        let mut trail = Trail::new(self.shares.iter().map(PathBuf::as_path), links);
        let away = |(name, kind): (OsString, FileType)| {
            let path = real.join(&name);
            // Some file systems do not say in the folder what an item is.
            let is_link = || match kind {
                FileType::Symlink => true,
                FileType::Unknown => std::fs::read_link(&path).is_ok(),
                _ => false,
            };
            let (share, link) = if mounted.contains(name.as_os_str()) {
                (share_at(&path)?, None)
            } else if is_link() {
                let share = match trail.of(&real, &name) {
                    Way::Here => return None,
                    Way::Share(place) => share_at(&place).unwrap_or(UNKNOWN_SHARE),
                    Way::Unknown => UNKNOWN_SHARE,
                };
                let facts = std::fs::symlink_metadata(&path).ok()?;
                (share, Some((facts.ino(), facts.ctime(), facts.ctime_nsec())))
            } else {
                return None;
            };
            Some(Away {
                path: listed.join(&name),
                name,
                kind,
                identity: Identity { share, link },
            })
        };
        items.into_iter().filter_map(away).collect()
    }
}

/// Where a link leads.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Way {
    /// It stays on this computer, or ends nowhere.
    Here,
    /// To a share, mounted at this place.
    Share(PathBuf),
    /// Too long to follow.
    Unknown,
}

/// Follows links by what they say. Nothing on a share is looked at: a way
/// ends where it gets to one.
///
/// What links say may come from anyone, as from an archive, so a way is
/// followed without recursion and only so far. Steps are counted in about
/// a tenth of a microsecond: [`MOST_STEPS`] for one link, and
/// [`STEPS_PER_LINK`] for each link of the folder on average.
struct Trail<'a> {
    /// Where the shares are mounted.
    shares: HashSet<&'a Path>,
    /// Places on this computer that are no links, as most links of a folder
    /// go the same way.
    plain: HashSet<PathBuf>,
    /// The steps left for the folder.
    steps: usize,
}

/// What `readlink` says of an item that is there and no link (`EINVAL`).
const NOT_A_LINK: i32 = rustix::io::Errno::INVAL.raw_os_error();
/// The steps of a link's way: many times those of an ordinary link, and a
/// few milliseconds at most.
const MOST_STEPS: usize = 10_000;
/// The steps a folder's links may take on average, which is less than GIO
/// takes for each, and those that are free, for a folder with few links.
const STEPS_PER_LINK: usize = 200;
const FREE_STEPS: usize = 100_000;

impl<'a> Trail<'a> {
    /// For a folder with `links` links, with `shares` mounted.
    fn new(shares: impl Iterator<Item = &'a Path>, links: usize) -> Self {
        Self {
            shares: shares.collect(),
            plain: HashSet::new(),
            steps: links.saturating_mul(STEPS_PER_LINK).saturating_add(FREE_STEPS),
        }
    }

    /// Where the link `name` leads in `folder`, which has no links itself.
    fn of(&mut self, folder: &Path, name: &OsStr) -> Way {
        let before = self.steps;
        let mut at = folder.to_path_buf();
        // The names still to go, the next one last.
        let mut left = vec![name.to_owned()];
        let mut links = 0;
        while let Some(part) = left.pop() {
            match Path::new(&part).components().next() {
                Some(Component::RootDir) => at = PathBuf::from("/"),
                Some(Component::ParentDir) => {
                    at.pop();
                }
                Some(Component::Normal(name)) => at.push(name),
                _ => {}
            }
            // Looking a place up takes longer the longer its path is.
            let length = at.as_os_str().len();
            let mut cost = 1 + length / 256;
            let mut target = None;
            if matches!(Path::new(&part).components().next(), Some(Component::Normal(_))) {
                if self.shares.contains(at.as_path()) {
                    return Way::Share(at);
                }
                if !self.plain.contains(&at) {
                    cost += 10 + length / 8;
                    target = match std::fs::read_link(&at) {
                        Ok(target) => Some(target),
                        Err(error) if error.raw_os_error() == Some(NOT_A_LINK) => {
                            self.plain.insert(at.clone());
                            None
                        }
                        // Nothing is there, or it may not be looked at: the
                        // system gets no further either.
                        Err(_) => return Way::Here,
                    };
                }
            }
            if let Some(target) = target {
                links += 1;
                // The kernel gives such a link up as well.
                if links > MOST_LINKS {
                    return Way::Here;
                }
                at.pop();
                let parts = target.components().rev();
                let known = left.len();
                left.extend(parts.map(|part| part.as_os_str().to_owned()));
                cost += left.len() - known;
            }
            self.steps = self.steps.saturating_sub(cost);
            if self.steps == 0 || before - self.steps > MOST_STEPS {
                return Way::Unknown;
            }
        }
        Way::Here
    }
}

/// What a share said of an item.
#[derive(Debug, Clone, PartialEq)]
enum Answer {
    Row(Box<Entry>),
    /// Nothing is there.
    Gone,
}

impl Answer {
    fn into_row(self) -> Option<Entry> {
        match self {
            Self::Row(row) => Some(*row),
            Self::Gone => None,
        }
    }
}

/// What is known of an item.
#[derive(Debug)]
struct Known {
    identity: Identity,
    /// The last answer and when it came.
    answer: Option<(Answer, Instant)>,
    /// When the open question was asked.
    asked: Option<Instant>,
    /// The folders listed without the answer, by their addresses.
    listed_in: BTreeSet<String>,
    /// The folders that are listed again because the answer came, for which
    /// it stands.
    told: BTreeSet<String>,
    /// The folders listed while the question was open already: the answer
    /// may be older than they are, so it is asked once more for them.
    again: BTreeSet<String>,
}

/// A question that waits for a thread.
#[derive(Debug, Clone)]
struct Question {
    path: PathBuf,
    identity: Identity,
}

/// Every question of the process.
#[derive(Debug, Default)]
struct Desk {
    known: HashMap<PathBuf, Known>,
    waiting: VecDeque<Question>,
    /// How many threads ask each share now.
    busy: HashMap<Share, usize>,
    threads: usize,
    /// How many questions are open for each share.
    open: HashMap<Share, usize>,
    /// When each share answered last.
    heard: HashMap<Share, Instant>,
}

static DESK: LazyLock<Mutex<Desk>> = LazyLock::new(Mutex::default);
/// Told of every answer.
static ANSWERED: Condvar = Condvar::new();
static LISTENER: OnceLock<Box<dyn Fn(String) + Send + Sync>> = OnceLock::new();

fn desk() -> MutexGuard<'static, Desk> {
    DESK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Has `listener` told the address of each folder that was listed without
/// one of its items' answers, once that answer came and says something else:
/// the folder is to be listed again. Called on any thread; only the first
/// listener counts.
pub fn when_answered(listener: impl Fn(String) + Send + Sync + 'static) {
    let _ = LISTENER.set(Box::new(listener));
}

/// How long the share that the item at the address `uri` leads to has been
/// silent: it was asked about the item, and has not answered anything since.
/// `None` for any other item, and while that is no longer than a slow share
/// takes. Whoever asks for more of a silent item waits as long as its share.
pub fn silent_for(uri: &str) -> Option<Duration> {
    let desk = desk();
    if desk.known.is_empty() || !uri.starts_with("file:") {
        return None;
    }
    let known = desk.known.get(&gio::File::for_uri(uri).path()?)?;
    Some(desk.open_for(known)?).filter(|silence| *silence >= FIRST_WAIT)
}

/// Whether the item at the address `uri` leads to a silent share
/// ([`silent_for`]).
pub fn is_silent(uri: &str) -> bool {
    silent_for(uri).is_some()
}

/// Whether the share that the item at the address `uri` leads to answered
/// the last question about it.
pub(crate) fn has_answered(uri: &str) -> bool {
    let path = gio::File::for_uri(uri).path();
    let desk = desk();
    let known = path.and_then(|path| desk.known.get(&path));
    known.is_some_and(|known| known.asked.is_none() && known.answer.is_some())
}

/// Counts one less for `share`.
fn leave(counts: &mut HashMap<Share, usize>, share: &Share) {
    if let Some(count) = counts.get_mut(share) {
        *count -= 1;
        if *count == 0 {
            counts.remove(share);
        }
    }
}

impl Desk {
    /// The next question a thread may ask: a share that holds its threads
    /// keeps its own questions waiting, and no other's.
    fn take(&mut self) -> Option<Question> {
        let busy = &self.busy;
        let may_ask = |question: &Question| {
            busy.get(&question.identity.share).copied().unwrap_or(0) < THREADS_PER_SHARE
        };
        let index = self.waiting.iter().position(may_ask)?;
        let question = self.waiting.remove(index)?;
        *self.busy.entry(question.identity.share.clone()).or_default() += 1;
        Some(question)
    }

    /// Asks about `item` for the folder at the address `folder`, unless its
    /// answer is what has the folder listed again, or the question is open:
    /// then it is asked once more when that is answered. Without room for
    /// another question the item is not known.
    fn ask(&mut self, item: &Away, folder: &str) {
        let share = &item.identity.share;
        if let Some(known) = self.known.get_mut(&item.path) {
            if known.identity == item.identity {
                let stands = matches!(&known.answer, Some((_, came)) if came.elapsed() < FRESH);
                if known.asked.is_some() {
                    known.again.insert(folder.to_owned());
                    return;
                }
                if known.told.remove(folder) && stands {
                    return;
                }
            } else if let Some(old) = self.known.remove(&item.path).filter(|old| old.asked.is_some()) {
                // What was asked about an item that is no more counts no
                // longer.
                leave(&mut self.open, &old.identity.share);
            }
        }
        if self.open.get(share).is_some_and(|open| *open >= MOST_OPEN) {
            self.known.remove(&item.path);
            return;
        }
        let known = self.known.entry(item.path.clone()).or_insert_with(|| Known {
            identity: item.identity.clone(),
            answer: None,
            asked: None,
            listed_in: BTreeSet::new(),
            told: BTreeSet::new(),
            again: BTreeSet::new(),
        });
        known.asked = Some(Instant::now());
        *self.open.entry(share.clone()).or_default() += 1;
        self.waiting.push_back(Question {
            path: item.path.clone(),
            identity: item.identity.clone(),
        });
    }

    /// Notes the answer to `question`; the folders to list again for it.
    fn note(&mut self, question: &Question, answer: Answer) -> BTreeSet<String> {
        leave(&mut self.busy, &question.identity.share);
        self.heard.insert(question.identity.share.clone(), Instant::now());
        let Some(known) = self.known.get_mut(&question.path) else {
            return BTreeSet::new();
        };
        if known.identity != question.identity {
            return BTreeSet::new();
        }
        let is_news = known.answer.as_ref().is_none_or(|(last, _)| *last != answer);
        known.answer = Some((answer, Instant::now()));
        let folders = std::mem::take(&mut known.listed_in);
        if known.again.is_empty() {
            known.asked = None;
            leave(&mut self.open, &question.identity.share);
        } else {
            known.listed_in = std::mem::take(&mut known.again);
            known.asked = Some(Instant::now());
            self.waiting.push_back(question.clone());
        }
        if is_news {
            known.told.extend(folders.iter().cloned());
            folders
        } else {
            BTreeSet::new()
        }
    }

    /// How long the question about `known` is open while its share answers
    /// no other either; `None` without one.
    fn open_for(&self, known: &Known) -> Option<Duration> {
        let asked = known.asked?;
        let heard = self.heard.get(&known.identity.share).copied();
        Some(heard.map_or(asked, |heard| heard.max(asked)).elapsed())
    }

    /// The shares that are silent.
    fn silent_shares(&self) -> HashSet<Share> {
        let is_silent = |known: &&Known| self.open_for(known).is_some_and(|open| open >= FIRST_WAIT);
        let silent = self.known.values().filter(is_silent);
        silent.map(|known| known.identity.share.clone()).collect()
    }

    /// Forgets items nobody waits for while there are too many.
    fn tidy(&mut self) {
        if self.known.len() > MOST_KNOWN {
            let is_fresh = |known: &Known| matches!(&known.answer, Some((_, came)) if came.elapsed() < FRESH);
            self.known
                .retain(|_, known| known.asked.is_some() || is_fresh(known));
            self.heard.retain(|_, heard| heard.elapsed() < FRESH);
        }
    }
}

/// Starts threads for the questions that may be asked now.
fn start_threads(desk: &mut Desk) {
    while desk.threads < MOST_THREADS {
        let Some(question) = desk.take() else {
            return;
        };
        desk.threads += 1;
        let (path, identity) = (question.path.clone(), question.identity.clone());
        let started = std::thread::Builder::new()
            .name("ox-ask-share".into())
            .spawn(move || ask_shares(question));
        if started.is_err() {
            // It waits for the next listing; this one goes without.
            desk.threads -= 1;
            leave(&mut desk.busy, &identity.share);
            desk.waiting.push_front(Question { path, identity });
            return;
        }
    }
}

/// Asks `question`, then whatever else waits.
fn ask_shares(mut question: Question) {
    loop {
        let answer = look_at(&question.path);
        let mut desk = desk();
        let folders = desk.note(&question, answer);
        let next = desk.take();
        if next.is_none() {
            desk.threads -= 1;
        }
        drop(desk);
        ANSWERED.notify_all();
        if let Some(listener) = LISTENER.get() {
            folders.into_iter().for_each(listener);
        }
        match next {
            Some(next) => question = next,
            None => return,
        }
    }
}

/// The item at `path` as GIO's enumerator describes it: a link with its
/// target's facts, which a listing and a search show differently. Waits for
/// the share it leads to.
fn look_at(path: &Path) -> Answer {
    let item = gio::File::for_path(path);
    match item.query_info(ATTRIBUTES, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) {
        Ok(info) => {
            let mut row = entry_from_info(&item, &info);
            super::info::read_colour_tags(&mut row, &item);
            Answer::Row(Box::new(row))
        }
        Err(error) if error.matches(gio::IOErrorEnum::NotFound) => Answer::Gone,
        // The share answered that it cannot say, as a crashed one does.
        Err(_) => {
            let mut items = path.parent().into_iter().flat_map(unreadable::items_in);
            let kind = items.find(|(name, _)| Some(name.as_os_str()) == path.file_name());
            let kind = kind.map(|(_, kind)| kind);
            Answer::Row(Box::new(unreadable::row(
                &item,
                path,
                kind,
                unreadable::Look::Again,
            )))
        }
    }
}

/// The row of `item` without a look past it: a link says it is one, with
/// its own size and date, and a mount point what it was before something
/// was mounted there. What the share would add stays unknown.
fn unanswered(item: &Away) -> Entry {
    let file = gio::File::for_path(&item.path);
    if item.identity.link.is_some() {
        // `access` follows links; the folder settles the others.
        let attributes: Vec<&str> = ATTRIBUTES
            .split(',')
            .filter(|attribute| *attribute != "access::can-write")
            .collect();
        let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
        if let Ok(info) = file.query_info(&attributes.join(","), flags, gio::Cancellable::NONE) {
            return entry_from_info(&file, &info);
        }
    }
    unreadable::row(&file, &item.path, Some(item.kind), unreadable::Look::Never)
}

/// The questions of one listing.
#[derive(Debug)]
pub(crate) struct Asked {
    folder: String,
    items: Vec<Away>,
}

impl Asked {
    /// Asks about `items` of the folder at the address `folder`.
    pub(crate) fn about(folder: &str, items: Vec<Away>) -> Self {
        let mut desk = desk();
        desk.tidy();
        for item in &items {
            desk.ask(item, folder);
        }
        start_threads(&mut desk);
        drop(desk);
        Self {
            folder: folder.to_owned(),
            items,
        }
    }

    /// Hands the rows to `deliver` as the answers come, until it returns
    /// false, and then those of the items whose share stays silent.
    pub(crate) fn rows(mut self, mut deliver: impl FnMut(Vec<Entry>) -> bool) {
        let mut desk = desk();
        while !self.items.is_empty() {
            let now = Instant::now();
            let silent_shares = desk.silent_shares();
            let mut rows = Vec::new();
            let mut silent = Vec::new();
            let mut wait: Option<Duration> = None;
            for item in &self.items {
                // There was no room before, or another listing let it go.
                if !desk.known.contains_key(&item.path) {
                    desk.ask(item, &self.folder);
                }
            }
            start_threads(&mut desk);
            let Desk { known, heard, .. } = &mut *desk;
            self.items.retain(|item| {
                let is_silent = silent_shares.contains(&item.identity.share);
                let Some(known) = known.get_mut(&item.path) else {
                    // Room comes as the share answers, if it does.
                    wait = Some(wait.map_or(NEXT_WAIT, |wait| wait.min(NEXT_WAIT)));
                    if is_silent {
                        silent.push(item.clone());
                    }
                    return !is_silent;
                };
                if known.identity != item.identity {
                    // Another listing found it changed meanwhile.
                    silent.push(item.clone());
                    return false;
                }
                let Some(asked) = known.asked else {
                    match &known.answer {
                        Some((answer, _)) => rows.extend(answer.clone().into_row()),
                        None => silent.push(item.clone()),
                    }
                    return false;
                };
                let waits_briefly = known.answer.is_some() || is_silent;
                let until = if waits_briefly {
                    asked + NEXT_WAIT
                } else {
                    let heard = heard.get(&item.identity.share).copied();
                    heard.map_or(asked, |heard| heard.max(asked)) + FIRST_WAIT
                };
                let left = until.saturating_duration_since(now);
                if !left.is_zero() {
                    wait = Some(wait.map_or(left, |wait| wait.min(left)));
                    return true;
                }
                known.listed_in.insert(self.folder.clone());
                match &known.answer {
                    Some((answer, _)) => rows.extend(answer.clone().into_row()),
                    None => silent.push(item.clone()),
                }
                false
            });
            if !rows.is_empty() || !silent.is_empty() {
                drop(desk);
                rows.extend(silent.iter().map(unanswered));
                if !deliver(rows) {
                    return;
                }
                desk = self::desk();
                continue;
            }
            if let Some(wait) = wait {
                desk = ANSWERED
                    .wait_timeout(desk, wait)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
                if self.items.len() > MANY {
                    drop(desk);
                    std::thread::sleep(GATHER);
                    desk = self::desk();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::mpsc;

    use super::*;
    use crate::entry::{enumerate_folder, EntryKind};
    use crate::test_support::{in_private_mount_namespace, SilentMount};

    /// The rows of the folder at `path`, by name.
    fn list(path: &Path) -> Vec<Entry> {
        let mut rows = Vec::new();
        let uri = address(path);
        let listing = enumerate_folder(&uri, |batch| rows.extend(batch));
        glib::MainContext::new()
            .block_on(listing)
            .expect("the folder lists");
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        rows
    }

    fn address(path: &Path) -> String {
        gio::File::for_path(path).uri().into()
    }

    /// Takes the row called `name` out of `rows`.
    fn take_row(rows: &mut Vec<Entry>, name: &str) -> Entry {
        let index = rows.iter().position(|row| row.name == name);
        rows.remove(index.unwrap_or_else(|| panic!("no row {name}")))
    }

    /// How many threads of this process ask shares.
    fn asking_threads() -> usize {
        let tasks = fs::read_dir("/proc/self/task").expect("Linux lists a process's threads");
        let names = tasks
            .flatten()
            .map(|task| fs::read_to_string(task.path().join("comm")));
        names
            .filter(|name| name.as_ref().is_ok_and(|name| name.trim() == "ox-ask-share"))
            .count()
    }

    /// Only the mount table, the names and the links are read to tell which
    /// items lead to a share, however they do: this one answers nothing, so
    /// a single look at it would never end.
    ///
    /// parity: VIEW-047
    #[test]
    fn what_leads_to_a_share_is_told_without_asking_it() {
        if !in_private_mount_namespace(concat!(
            module_path!(),
            "::what_leads_to_a_share_is_told_without_asking_it"
        )) {
            return;
        }
        let root = tempfile::tempdir().expect("a temporary folder");
        let root = fs::canonicalize(root.path()).expect("its path").join("Home");
        let (home, other) = (root.join("Plans"), root.join("Other"));
        for folder in [&home, &other, &home.join("Harbour"), &home.join("Maps")] {
            fs::create_dir_all(folder).expect("made");
        }
        fs::write(home.join("Plan.txt"), "x").expect("written");
        let Some(_share) = SilentMount::new(&home.join("Harbour")) else {
            return;
        };
        let links = [
            ("Direct", home.join("Harbour/Letter.txt")),
            ("Relative", "Harbour/Maps/../Letter.txt".into()),
            ("Roundabout", "../Other/../Plans/./Harbour".into()),
            ("To a link", "Direct".into()),
            ("Through a folder link", "../Other/Plans link/Harbour/Maps".into()),
            ("Local", "Plan.txt".into()),
            ("Local folder", "Maps".into()),
            ("Past the share", "Harbour plans/Letter.txt".into()),
            ("Gone", "/nowhere/at all".into()),
            ("Loop", "Loop".into()),
            ("Endless", "Endless/Endless/Endless/Endless".into()),
        ];
        for (name, target) in links {
            symlink(target, home.join(name)).expect("a link");
        }
        symlink("../Plans", other.join("Plans link")).expect("a link");

        let away = leading_away(&gio::File::for_path(&home));

        let mut names: Vec<&str> = away.iter().filter_map(|item| item.name.to_str()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "Direct",
                "Harbour",
                "Relative",
                "Roundabout",
                "Through a folder link",
                "To a link"
            ]
        );
        // Reached through a link, the folder holds the same.
        assert_eq!(
            leading_away(&gio::File::for_path(other.join("Plans link"))).len(),
            6
        );
        assert!(leading_away(&gio::File::for_path(&root)).is_empty());
    }

    /// A share that answers nothing holds back its own rows only: the others
    /// are those of the folder without it, and its items say no more than
    /// the folder does. However often the folder is listed, no more threads
    /// wait; when the share stops being silent, its folder is named to be
    /// listed again.
    ///
    /// parity: VIEW-047
    #[test]
    fn a_silent_share_does_not_hold_back_the_folder_holding_it() {
        if !in_private_mount_namespace(concat!(
            module_path!(),
            "::a_silent_share_does_not_hold_back_the_folder_holding_it"
        )) {
            return;
        }
        let (tell, told) = mpsc::channel();
        when_answered(move |folder| {
            let _ = tell.send(folder);
        });
        for count in [0, 3, 70, 300] {
            let folder = tempfile::tempdir().expect("a temporary folder");
            let path = folder.path();
            for index in 0..count {
                fs::write(path.join(format!("Plan {index}.txt")), "x").expect("written");
            }
            let healthy = list(path);
            let share = path.join("Harbour");
            fs::create_dir(&share).expect("a mount point");
            let Some(mount) = SilentMount::new(&share) else {
                return;
            };
            symlink("Harbour/Letter.txt", path.join("Letter")).expect("a link");
            for index in 0..20 {
                symlink(share.join("Maps"), path.join(format!("Map {index}"))).expect("a link");
            }

            for _ in 0..10 {
                let mut rows = list(path);
                let row = take_row(&mut rows, "Harbour");
                assert!(row.is_dir);
                assert_eq!((row.kind, row.modified), (EntryKind::Directory, None));
                let link = take_row(&mut rows, "Letter");
                assert_eq!((link.kind, link.is_dir), (EntryKind::Symlink, false));
                assert!(link.is_symlink && link.modified.is_some());
                assert_eq!(link.meta.link_target.as_deref(), Some("Harbour/Letter.txt"));
                rows.retain(|row| !row.name.starts_with("Map "));
                assert_eq!(rows, healthy);
                assert_eq!(asking_threads(), THREADS_PER_SHARE);
            }
            assert!(is_silent(&address(&share)) && is_silent(&address(&path.join("Letter"))));
            assert!(told.try_recv().is_err(), "nothing was answered");

            let _mount = mount.crash();
            assert_eq!(told.recv().expect("the folder's address"), address(path));
            while is_silent(&address(&path.join("Map 19"))) || asking_threads() > 0 {
                std::thread::yield_now();
            }
            let rows = list(path);
            assert_eq!(rows.len(), count + 22);
            assert!(!is_silent(&address(&share)));
            while told.try_recv().is_ok() {}
        }
    }

    fn item(name: &str, share: &str) -> Away {
        Away {
            name: name.into(),
            path: Path::new("/home/harbour").join(name),
            kind: FileType::Directory,
            identity: Identity {
                share: (share.into(), 1),
                link: None,
            },
        }
    }

    const FOLDER: &str = "file:///home/harbour";

    fn gone(desk: &mut Desk, question: &Question) -> usize {
        desk.note(question, Answer::Gone).len()
    }

    /// A share that holds all the threads it may leaves the others theirs,
    /// and neither many items nor many listings of them ask it more.
    #[test]
    fn a_share_keeps_no_other_waiting() {
        let mut desk = Desk::default();
        for _ in 0..50 {
            for index in 0..MOST_OPEN + 200 {
                desk.ask(&item(&format!("Map {index}"), "/mnt/silent"), FOLDER);
            }
        }
        desk.ask(&item("Letter", "/mnt/healthy"), FOLDER);
        assert_eq!(desk.waiting.len(), MOST_OPEN + 1);
        assert_eq!(desk.known.len(), MOST_OPEN + 1);
        let asked: Vec<Question> = std::iter::from_fn(|| desk.take()).collect();
        assert_eq!(asked.len(), THREADS_PER_SHARE + 1);
        let healthy = Path::new("/home/harbour/Letter");
        assert!(asked.iter().any(|question| question.path == healthy));
        assert!(desk.take().is_none());

        // Listed again meanwhile, so asked once more, after the others.
        gone(&mut desk, &asked[0]);
        assert_eq!(desk.waiting.len(), MOST_OPEN + 1 - THREADS_PER_SHARE);
        assert_eq!(desk.waiting.back().expect("a question").path, asked[0].path);
        let next = desk.take().expect("the silent share's next item");
        assert_eq!(next.identity.share.0, Path::new("/mnt/silent"));
    }

    /// An answer is for the item as it was asked about, names the folders
    /// listed without it only when it says something new, and stands only
    /// for the listings it causes: any other, as F5 makes, asks anew.
    #[test]
    fn an_answer_is_for_the_listing_it_causes() {
        let mut desk = Desk::default();
        let path = item("Letter", "/mnt/harbour").path;
        let listed_without = |desk: &mut Desk| {
            let known = desk.known.get_mut(&path).expect("asked about");
            known.listed_in.insert(FOLDER.into());
        };
        desk.ask(&item("Letter", "/mnt/harbour"), FOLDER);
        listed_without(&mut desk);
        let first = desk.take().expect("a question");
        // The link leads elsewhere now.
        let letter = item("Letter", "/mnt/elsewhere");
        desk.ask(&letter, FOLDER);
        assert_eq!(gone(&mut desk, &first), 0, "not its answer any more");
        listed_without(&mut desk);
        let second = desk.take().expect("another question");
        assert_eq!(gone(&mut desk, &second), 1);

        desk.ask(&letter, FOLDER);
        assert!(desk.take().is_none(), "this listing is made for the answer");
        desk.ask(&letter, FOLDER);
        let third = desk.take().expect("the next one asks anew");
        // Listed while the question is open: the answer may be older.
        desk.ask(&letter, FOLDER);
        assert!(desk.take().is_none(), "not asked twice at once");
        assert_eq!(gone(&mut desk, &third), 0, "nothing new");
        let fourth = desk.take().expect("asked once more");
        assert_eq!(gone(&mut desk, &fourth), 0);
        assert!(desk.take().is_none());
        assert!(desk.open.is_empty() && desk.busy.is_empty());
    }

    /// The links of a folder may come from anyone: a chain that leads through
    /// as many names as links can hold is given up after a bounded amount of
    /// work, and as one that may lead to a share; the links beside it are
    /// followed all the same while there are not too many of its kind.
    #[test]
    fn crafted_links_cost_a_bounded_amount_of_work() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let root = fs::canonicalize(folder.path()).expect("its path");
        fs::create_dir(root.join("a")).expect("made");
        for number in 0..39 {
            let target = format!("l{}/../{}a", number + 1, "a/../".repeat(700));
            symlink(target, root.join(format!("l{number}"))).expect("a link");
        }
        symlink("a", root.join("l39")).expect("a link");
        symlink(format!("gone/{}a", "a/../".repeat(700)), root.join("Gone")).expect("a link");
        symlink("/harbour/Letter.txt", root.join("Letter")).expect("a link");
        let share = Path::new("/harbour");
        let trail = |links| Trail::new(std::iter::once(share), links);

        let mut alone = trail(1);
        assert_eq!(alone.of(&root, OsStr::new("l0")), Way::Unknown);
        assert_eq!(alone.of(&root, OsStr::new("l39")), Way::Here);
        let steps = alone.steps;
        assert_eq!(alone.of(&root, OsStr::new("Gone")), Way::Here);
        assert!(steps - alone.steps < 3000, "the way ends where nothing is");
        assert_eq!(alone.of(&root, OsStr::new("Letter")), Way::Share(share.into()));

        let mut many = trail(5000);
        let steps = many.steps;
        let ways: Vec<Way> = (0..5000).map(|_| many.of(&root, OsStr::new("l0"))).collect();
        assert!(ways.iter().all(|way| *way == Way::Unknown));
        assert_eq!((steps, many.steps), (FREE_STEPS + 5000 * STEPS_PER_LINK, 0));
        assert_eq!(
            many.of(&root, OsStr::new("Letter")),
            Way::Unknown,
            "asked apart too"
        );
        assert!(many.plain.len() < 10);
    }
}
