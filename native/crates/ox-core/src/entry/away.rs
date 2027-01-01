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

use super::enumerate::list_shortcuts_own_facts;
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
/// How long an answer stands for the next listing: the one that is made
/// because the answer came does not ask again.
const FRESH: Duration = Duration::from_secs(2);
/// The most threads that wait for one share.
const THREADS_PER_SHARE: usize = 4;
/// The most threads that wait for all shares.
const MOST_THREADS: usize = 32;
/// About how many items are remembered: beyond it, those without an open
/// question are let go.
const MOST_KNOWN: usize = 4096;
/// How many items a listing waits for before it lets answers gather
/// ([`GATHER`]), rather than look through them all for each one.
const MANY: usize = 64;
const GATHER: Duration = Duration::from_millis(10);
/// The most links followed for one item, as the kernel does.
const MOST_LINKS: usize = 40;

/// A mount: where it is, and its number, which a new one there does not
/// share.
type Share = (PathBuf, u64);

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
pub(super) struct Away {
    pub(super) name: OsString,
    path: PathBuf,
    /// What the folder says it is.
    kind: FileType,
    identity: Identity,
}

/// The items of `folder`, which GIO lists from this computer, that lead to
/// a share; none when the folder itself is on one. Looks at no share.
pub(super) fn leading_away(folder: &gio::File) -> Vec<Away> {
    let Ok(mounts) = read_numbered_mounts() else {
        return Vec::new();
    };
    let (numbers, mounts): (Vec<u64>, Vec<Mount>) = mounts.into_iter().unzip();
    if mounts.iter().all(|mount| is_local(&mount.path, &mounts)) {
        return Vec::new();
    }
    let Some(listed) = folder.path() else {
        return Vec::new();
    };
    let Some(real) = std::fs::canonicalize(&listed)
        .ok()
        .filter(|real| is_local(real, &mounts))
    else {
        return Vec::new();
    };
    let share_at = |path: &Path| -> Option<Share> {
        let mount = mount_holding(path, &mounts)?;
        let index = mounts.iter().rposition(|other| other == mount)?;
        Some((mount.path.clone(), numbers[index]))
    };
    let mounted: HashSet<OsString> = mounts
        .iter()
        .filter(|mount| mount.path.parent() == Some(&real) && !is_local(&mount.path, &mounts))
        .filter_map(|mount| mount.path.file_name().map(OsStr::to_owned))
        .collect();
    let shares = mounts.iter().map(|mount| mount.path.as_path());
    let mut trail = Trail::new(shares.filter(|path| !is_local(path, &mounts)));
    let away = |(name, kind): (OsString, FileType)| {
        let path = real.join(&name);
        // Some file systems do not say in the folder what an item is.
        let is_link = || match kind {
            FileType::Symlink => true,
            FileType::Unknown => std::fs::read_link(&path).is_ok(),
            _ => false,
        };
        let (share, link) = if mounted.contains(&name) {
            (share_at(&path)?, None)
        } else if is_link() {
            let share = share_at(&trail.share_reached(&path)?)?;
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
    unreadable::items_in(&listed).filter_map(away).collect()
}

/// Where a path leads once its links are followed.
#[derive(Debug, Clone)]
enum Place {
    /// On this computer, without links.
    Here(PathBuf),
    /// On a share, mounted here or above.
    Share(PathBuf),
}

/// Follows links by what they say. Nothing on a share is looked at: a way
/// ends where it gets to one.
struct Trail<'a> {
    /// Where the shares are mounted.
    shares: HashSet<&'a Path>,
    /// Where the folders on the way lead, as most links of a folder go the
    /// same way.
    folders: HashMap<PathBuf, Place>,
    /// How many links were followed for this item.
    links: usize,
}

impl<'a> Trail<'a> {
    fn new(shares: impl Iterator<Item = &'a Path>) -> Self {
        Self {
            shares: shares.collect(),
            folders: HashMap::new(),
            links: 0,
        }
    }

    /// The first place on a share on the way the link at `path` leads;
    /// `None` when it stays on this computer.
    fn share_reached(&mut self, path: &Path) -> Option<PathBuf> {
        self.links = 0;
        match self.follow(path) {
            Place::Here(_) => None,
            Place::Share(path) => Some(path),
        }
    }

    /// Where the absolute `path` leads.
    fn follow(&mut self, path: &Path) -> Place {
        let (Some(folder), Some(last)) = (path.parent(), path.components().next_back()) else {
            return Place::Here(PathBuf::from("/"));
        };
        let folder = match self.follow_folder(folder) {
            Place::Here(folder) => folder,
            share @ Place::Share(_) => return share,
        };
        let Component::Normal(name) = last else {
            let above = folder.parent().map(Path::to_path_buf);
            return Place::Here(above.unwrap_or(folder));
        };
        let at = folder.join(name);
        if self.shares.contains(at.as_path()) {
            return Place::Share(at);
        }
        match std::fs::read_link(&at) {
            // The kernel gives such a link up as well.
            Ok(_) if self.links >= MOST_LINKS => Place::Here(at),
            Ok(target) => {
                self.links += 1;
                self.follow(&folder.join(target))
            }
            Err(_) => Place::Here(at),
        }
    }

    /// [`Self::follow`] for a folder, kept for the next item.
    fn follow_folder(&mut self, folder: &Path) -> Place {
        if let Some(place) = self.folders.get(folder) {
            return place.clone();
        }
        let place = self.follow(folder);
        if self.links < MOST_LINKS {
            self.folders.insert(folder.to_path_buf(), place.clone());
        }
        place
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
}

/// A question that waits for a thread.
#[derive(Debug)]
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

    /// A thread is done with `share`.
    fn leave(&mut self, share: &Share) {
        if let Some(busy) = self.busy.get_mut(share) {
            *busy -= 1;
            if *busy == 0 {
                self.busy.remove(share);
            }
        }
    }

    /// Asks about `item` unless its last answer still stands or a question
    /// is open.
    fn ask(&mut self, item: &Away) {
        let known = self.known.entry(item.path.clone()).or_insert_with(|| Known {
            identity: item.identity.clone(),
            answer: None,
            asked: None,
            listed_in: BTreeSet::new(),
        });
        if known.identity != item.identity {
            known.identity = item.identity.clone();
            known.answer = None;
            known.asked = None;
        }
        let stands = matches!(&known.answer, Some((_, came)) if came.elapsed() < FRESH);
        if stands || known.asked.is_some() {
            return;
        }
        known.asked = Some(Instant::now());
        self.waiting.push_back(Question {
            path: item.path.clone(),
            identity: item.identity.clone(),
        });
    }

    /// Notes the answer to `question`; the folders to list again for it.
    fn note(&mut self, question: &Question, answer: Answer) -> BTreeSet<String> {
        self.leave(&question.identity.share);
        self.heard.insert(question.identity.share.clone(), Instant::now());
        let Some(known) = self.known.get_mut(&question.path) else {
            return BTreeSet::new();
        };
        if known.identity != question.identity {
            return BTreeSet::new();
        }
        let is_news = known.answer.as_ref().is_none_or(|(last, _)| *last != answer);
        known.answer = Some((answer, Instant::now()));
        known.asked = None;
        let folders = std::mem::take(&mut known.listed_in);
        if is_news {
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
            desk.leave(&identity.share);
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

/// The item at `path` as GIO's enumerator describes it. Waits for the share
/// it leads to.
fn look_at(path: &Path) -> Answer {
    let item = gio::File::for_path(path);
    match item.query_info(ATTRIBUTES, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) {
        Ok(info) => {
            let mut row = entry_from_info(&item, &info);
            super::info::read_colour_tags(&mut row, &item);
            list_shortcuts_own_facts(&mut row, &item);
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
pub(super) struct Asked<'a> {
    folder: &'a str,
    items: Vec<Away>,
}

impl<'a> Asked<'a> {
    /// Asks about `items` of the folder at the address `folder`.
    pub(super) fn about(folder: &'a str, items: Vec<Away>) -> Self {
        let mut desk = desk();
        desk.tidy();
        for item in &items {
            desk.ask(item);
        }
        start_threads(&mut desk);
        drop(desk);
        Self { folder, items }
    }

    /// Hands the rows to `deliver` as the answers come, until it returns
    /// false, and then those of the items whose share stays silent.
    pub(super) fn rows(mut self, mut deliver: impl FnMut(Vec<Entry>) -> bool) {
        let mut desk = desk();
        while !self.items.is_empty() {
            let now = Instant::now();
            let silent_shares = desk.silent_shares();
            let mut rows = Vec::new();
            let mut silent = Vec::new();
            let mut wait: Option<Duration> = None;
            for item in &self.items {
                // Let go since, by another listing.
                if !desk.known.contains_key(&item.path) {
                    desk.ask(item);
                }
            }
            start_threads(&mut desk);
            let Desk { known, heard, .. } = &mut *desk;
            self.items.retain(|item| {
                let Some(known) = known
                    .get_mut(&item.path)
                    .filter(|known| known.identity == item.identity)
                else {
                    // Another listing found it changed meanwhile.
                    silent.push(item.clone());
                    return false;
                };
                let Some(asked) = known.asked else {
                    match &known.answer {
                        Some((answer, _)) => rows.extend(answer.clone().into_row()),
                        None => silent.push(item.clone()),
                    }
                    return false;
                };
                let waits_briefly = known.answer.is_some() || silent_shares.contains(&item.identity.share);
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
                known.listed_in.insert(self.folder.to_owned());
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

    fn gone(desk: &mut Desk, question: &Question) -> usize {
        desk.note(question, Answer::Gone).len()
    }

    /// A share that holds all the threads it may leaves the others theirs,
    /// and an item is asked about once until it is answered.
    #[test]
    fn a_share_keeps_no_other_waiting() {
        let mut desk = Desk::default();
        for _ in 0..50 {
            for index in 0..200 {
                desk.ask(&item(&format!("Map {index}"), "/mnt/silent"));
            }
        }
        desk.ask(&item("Letter", "/mnt/healthy"));
        assert_eq!(desk.waiting.len(), 201);
        let asked: Vec<Question> = std::iter::from_fn(|| desk.take()).collect();
        assert_eq!(asked.len(), THREADS_PER_SHARE + 1);
        let healthy = Path::new("/home/harbour/Letter");
        assert!(asked.iter().any(|question| question.path == healthy));
        assert!(desk.take().is_none());

        gone(&mut desk, &asked[0]);
        let next = desk.take().expect("the silent share's next item");
        assert_eq!(next.identity.share.0, Path::new("/mnt/silent"));
    }

    /// An answer is for the item as it was asked about, and names the
    /// folders listed without it only when it says something new.
    #[test]
    fn an_answer_names_the_folders_it_is_news_for() {
        let mut desk = Desk::default();
        let path = item("Letter", "/mnt/harbour").path;
        let listed = |desk: &mut Desk| {
            let known = desk.known.get_mut(&path).expect("asked about");
            known.listed_in.insert("file:///home/harbour".into());
        };
        desk.ask(&item("Letter", "/mnt/harbour"));
        listed(&mut desk);
        let first = desk.take().expect("a question");
        // The link leads elsewhere now.
        desk.ask(&item("Letter", "/mnt/elsewhere"));
        assert_eq!(gone(&mut desk, &first), 0, "not its answer any more");
        let second = desk.take().expect("another question");
        assert_eq!(gone(&mut desk, &second), 1);

        desk.ask(&item("Letter", "/mnt/elsewhere"));
        assert!(desk.take().is_none(), "the answer still stands");
        let long_ago = Instant::now()
            .checked_sub(FRESH)
            .expect("the computer runs longer");
        desk.known.get_mut(&path).expect("known").answer = Some((Answer::Gone, long_ago));
        desk.ask(&item("Letter", "/mnt/elsewhere"));
        listed(&mut desk);
        let third = desk.take().expect("asked again");
        assert_eq!(gone(&mut desk, &third), 0, "nothing new");
    }
}
