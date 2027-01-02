// SPDX-License-Identifier: AGPL-3.0-only
//! Searching a folder and its subfolders without the cache, by walking
//! them live.
//!
//! New in the native app, from Dolphin's search of a folder that no
//! desktop index covers (SRCH-035): the Python app filtered such a folder
//! only, and searched subfolders only in its opt-in cache. The walk reads
//! each folder once, level by level from the searched folder, and hands
//! the items whose names match over in batches as it finds them. It
//! enters what a scan of the cache would index and nothing else: never a
//! symbolic link, share or shortcut, never another mounted filesystem, a
//! system folder such as `/proc`, `/run` or `/tmp`, or snapshot history,
//! and at most 128 levels deep. A subfolder that cannot be read is left
//! out; only the searched folder itself failing is an error. An item that
//! leads to a share is asked about beside the walk, which waits for the
//! answers, for a moment, once everything else is found. A search of
//! names and contents also reads the text of the files whose names do not
//! match ([`super::contents`], SRCH-036) on local disks only. On an SMB
//! share a search walks the requested tree by name without indexing it.
//! Other network locations keep their top-level filter. The caller runs
//! the walk off the main thread and cancels it when the search changes.
//!
//! As Folder Options' Search tab says (as Windows' does for non-indexed
//! locations): with "Include system directories" off, the system's own
//! folders, such as `/usr` and `/etc`, are not entered either; with
//! "Include compressed files" on, the files and folders inside a ZIP, 7Z
//! or TAR archive the walk passes are found by name too.

mod folder;
mod tree;

use folder::{FolderSearch, Found, Place, Reading, Subfolder};
use tree::SearchTree;
pub use tree::{is_local_search_folder, walks_subfolders};

use std::collections::VecDeque;
use std::mem;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use gio::prelude::*;

use super::contents::{lowercase_text, SearchIn};
use super::error::{check_cancelled, SearchError};
use super::facets::FacetMatcher;
use super::mounts::{read_mounts, Mount};
use super::pattern::NamePattern;
use super::policy::IndexScope;
use super::root::HiddenItems;
use crate::archive::ArchiveBrowser;
use crate::entry::{has_answered, Asked, Entry};
use crate::integration::ChooserListing;
use crate::location::normalise_item;

/// Deepest level walked below the searched folder (`MAX_DEPTH` of a scan).
const MAX_DEPTH: usize = 128;

/// The system's own folders, which a walk with "Include system
/// directories" off does not enter, as Windows leaves its own out.
const OS_FOLDERS: [&str; 12] = [
    "/bin", "/boot", "/etc", "/lib", "/lib32", "/lib64", "/libx32", "/opt", "/sbin", "/snap", "/usr", "/var",
];

/// Matches handed over at once, at most; a folder's matches are handed
/// over when it has been read, so they appear as the walk goes.
const BATCH_SIZE: usize = 128;

/// Longest a match waits for others while a large folder is read.
const HAND_OVER_INTERVAL: Duration = Duration::from_millis(50);

/// Threads that read ahead in a large local tree.
const READERS: usize = 4;

/// Folders read on the walk's own thread before others help, so a small
/// tree starts none.
const FOLDERS_READ_HERE: usize = 32;

/// Most folders read or waiting to be before their turn.
const FOLDERS_AHEAD: usize = 64;

/// One live search.
#[derive(Debug, Clone)]
pub struct LiveSearch {
    /// The folder whose tree is searched.
    pub folder: String,
    /// What a name must match.
    pub pattern: NamePattern,
    /// Whether hidden items are searched and entered.
    pub hidden_items: HiddenItems,
    /// Most matches to find; the walk stops at one more.
    pub limit: usize,
    /// Whether the text of files is searched too.
    pub search_in: SearchIn,
    /// The search options a match must pass too, such as those typed
    /// into the box (SRCH-044), so the limit counts only items shown.
    pub filter: FacetMatcher,
    /// The file dialog's type filter, applied before counting matches.
    pub chooser: ChooserListing,
    /// Whether subfolders are walked too; false reads the folder itself
    /// only, as Search options > Current folder asks (SRCH-046).
    pub subfolders: bool,
    /// Whether the system's own folders ([`OS_FOLDERS`]) are entered.
    pub system_directories: bool,
    /// What reads the archives the walk passes, to find what they hold
    /// by name; `None` leaves archives closed.
    pub archives: Option<ArchiveBrowser>,
    /// Whether each folder's subfolders are walked newest first, by date
    /// modified, as Gallery shows the newest photos first; otherwise in
    /// the order the folder lists them.
    pub newest_folders_first: bool,
}

/// Whether `uri` is one of the system's own folders or inside one.
fn is_os_folder(uri: &str) -> bool {
    let Some(path) = gio::File::for_uri(uri).path() else {
        return false;
    };
    OS_FOLDERS.iter().any(|folder| path.starts_with(folder))
}

/// Whether `entry` matches `pattern` by its name and its text together,
/// as a search of contents finds a file: it reads the file, so call it
/// off the main thread, and only for files on this computer's own disks.
pub fn matches_by_contents(pattern: &NamePattern, entry: &Entry) -> bool {
    let name = entry.name.to_lowercase();
    lowercase_text(entry).is_some_and(|text| pattern.matches_lowercase(&name, &text))
}

/// How a walk that was not cancelled ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveSearchEnd {
    /// More items matched than the limit; the walk stopped early.
    pub is_truncated: bool,
}

/// A folder waiting to be read, and how deep it is.
struct PendingFolder {
    uri: String,
    depth: usize,
}

/// Walks `search.folder` and calls `found` with each batch of matching
/// items, at most `search.limit` in all.
///
/// # Errors
///
/// Why the searched folder could not be read, and
/// [`SearchError::Cancelled`] once `cancellable` is cancelled.
pub fn walk_search(
    search: &LiveSearch,
    cancellable: &gio::Cancellable,
    found: &mut dyn FnMut(Vec<Entry>),
) -> Result<LiveSearchEnd, SearchError> {
    walk_with_mounts(search, &read_mounts()?, cancellable, found)
}

/// Runs a search against one snapshot of the mounted filesystems.
fn walk_with_mounts(
    search: &LiveSearch,
    mounts: &[Mount],
    cancellable: &gio::Cancellable,
    found: &mut dyn FnMut(Vec<Entry>),
) -> Result<LiveSearchEnd, SearchError> {
    let folder = normalise_item(&search.folder)?;
    let tree = SearchTree::of(&folder, Some(mounts));
    let place = if tree == SearchTree::Local {
        Place::of(&folder)
    } else {
        Place::default()
    };
    let reader = FolderSearch {
        search,
        tree,
        place: &place,
        cancellable,
    };
    let mut walk = Walk {
        search,
        scope: IndexScope::for_walk(&folder, mounts).cancelled_by(cancellable),
        tree: reader.tree,
        found,
        batch: Vec::new(),
        handed_over: Instant::now(),
        matched: 0,
        asked: Vec::new(),
        pending: VecDeque::from([PendingFolder {
            uri: folder,
            depth: 0,
        }]),
    };
    let may_share = walk.tree == SearchTree::Local;
    loop {
        if walk.read_here(reader, may_share)? == Progress::Unfinished
            && read_ahead(&mut walk, reader)? == Progress::Unfinished
        {
            walk.read_here(reader, false)?;
        }
        walk.take_answers(reader)?;
        if walk.pending.is_empty() || walk.matched > search.limit {
            return Ok(walk.end());
        }
    }
}

/// How far a walk came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Progress {
    /// Every folder was read, or more than the limit matched.
    Finished,
    /// Folders wait to be read.
    Unfinished,
}

/// The state of one walk.
struct Walk<'a> {
    search: &'a LiveSearch,
    /// What a scan of the searched folder would index.
    scope: IndexScope,
    tree: SearchTree,
    found: &'a mut dyn FnMut(Vec<Entry>),
    batch: Vec<Entry>,
    /// When matches were last handed over.
    handed_over: Instant,
    matched: usize,
    /// What the shares were asked about, folder by folder, and how deep
    /// these are.
    asked: Vec<(Asked, usize)>,
    /// The folders to read, the next one first.
    pending: VecDeque<PendingFolder>,
}

impl Walk<'_> {
    /// Reads folders on this thread until none is left or, with
    /// `may_share`, the walk turns out large enough to share among threads.
    fn read_here(&mut self, reader: FolderSearch<'_>, may_share: bool) -> Result<Progress, SearchError> {
        let mut read = 0;
        while let Some(folder) = self.pending.pop_front() {
            check_cancelled(reader.cancellable)?;
            let mut subfolders = Vec::new();
            let outcome = reader.read(&folder.uri, &mut |found| {
                self.take(found, &folder, &mut subfolders)
            });
            if self.finish_folder(outcome, folder.depth, subfolders)? == Progress::Finished {
                return Ok(Progress::Finished);
            }
            read += 1;
            let is_large = read >= FOLDERS_READ_HERE && self.pending.len() >= READERS;
            if may_share && is_large {
                return Ok(Progress::Unfinished);
            }
        }
        Ok(Progress::Finished)
    }

    /// Takes over what was found in a part of `folder`, and says whether
    /// the rest is wanted.
    fn take(&mut self, found: Found, folder: &PendingFolder, subfolders: &mut Vec<Subfolder>) -> Reading {
        if folder.depth < MAX_DEPTH {
            subfolders.extend(
                found
                    .folders
                    .into_iter()
                    .filter(|folder| self.enters(&folder.uri)),
            );
        }
        let mut away = found.away;
        if folder.depth < MAX_DEPTH {
            away.extend(found.shares.into_iter().filter(|share| self.enters(&share.uri())));
        }
        if !away.is_empty() {
            let asked = Asked::about(&folder.uri, away);
            self.asked.push((asked, folder.depth));
        }
        for entry in found.matches {
            if !self.keep(entry) {
                return Reading::Stop;
            }
        }
        if self.handed_over.elapsed() >= HAND_OVER_INTERVAL {
            self.hand_over();
        }
        Reading::GoOn
    }

    /// Ends the reading of a folder: its `subfolders` are read later.
    fn finish_folder(
        &mut self,
        outcome: Result<(), SearchError>,
        depth: usize,
        mut subfolders: Vec<Subfolder>,
    ) -> Result<Progress, SearchError> {
        if self.matched > self.search.limit {
            return Ok(Progress::Finished);
        }
        match outcome {
            Ok(()) => {
                if self.search.newest_folders_first {
                    // Stable: folders of one date keep the folder's order.
                    subfolders.sort_by_key(|folder| std::cmp::Reverse(folder.modified));
                }
                self.pending
                    .extend(subfolders.into_iter().map(|folder| PendingFolder {
                        uri: folder.uri,
                        depth: depth + 1,
                    }));
            }
            Err(error) if error.is_cancelled() => return Err(SearchError::Cancelled),
            Err(error) if depth == 0 => return Err(error),
            // A subfolder that cannot be read is left out.
            Err(_) => {}
        }
        self.hand_over();
        Ok(Progress::Unfinished)
    }

    /// Whether the walk enters the real folder `uri`: inside what a scan
    /// would index.
    fn enters(&self, uri: &str) -> bool {
        if self.tree == SearchTree::Local && !self.search.system_directories && is_os_folder(uri) {
            return false;
        }
        // The scope's root and excluded mounts are canonical, while GIO
        // can leave punctuation such as parentheses unescaped.
        normalise_item(uri).is_ok_and(|uri| self.scope.admits(&uri))
    }

    /// Keeps a match; false once more than the limit matched.
    fn keep(&mut self, entry: Entry) -> bool {
        if !self.search.chooser.passes(&entry) {
            return true;
        }
        self.matched += 1;
        if self.matched > self.search.limit {
            return false;
        }
        self.batch.push(entry);
        if self.batch.len() >= BATCH_SIZE {
            self.hand_over();
        }
        true
    }

    /// Hands the matches kept so far over.
    fn hand_over(&mut self) {
        if !self.batch.is_empty() {
            (self.found)(mem::take(&mut self.batch));
        }
        self.handed_over = Instant::now();
    }

    /// Keeps the matches among the items that lead to shares, as these
    /// answer, and those of a silent one by what is known of them. Waiting
    /// folders are added where the walk enters a share that answered: the
    /// scope admits one mounted below a folder searched through a link.
    fn take_answers(&mut self, reader: FolderSearch<'_>) -> Result<(), SearchError> {
        for (asked, depth) in mem::take(&mut self.asked) {
            check_cancelled(reader.cancellable)?;
            if self.matched > self.search.limit {
                break;
            }
            self.hand_over();
            asked.rows(|rows| {
                let enters = |row: &&Entry| {
                    reader.is_folder_to_enter(row)
                        && depth < MAX_DEPTH
                        && has_answered(&row.uri)
                        && self.enters(&row.uri)
                };
                let folders = rows.iter().filter(enters).map(|row| PendingFolder {
                    uri: row.uri.clone(),
                    depth: depth + 1,
                });
                let folders: Vec<PendingFolder> = folders.collect();
                self.pending.extend(folders);
                let mut matching = rows.into_iter().filter(|row| reader.matches_by_name(row));
                !reader.cancellable.is_cancelled() && matching.all(|row| self.keep(row))
            });
        }
        Ok(())
    }

    /// Hands the last matches over and says how the walk ended.
    fn end(mut self) -> LiveSearchEnd {
        self.hand_over();
        LiveSearchEnd {
            is_truncated: self.matched > self.search.limit,
        }
    }
}

/// A folder handed to the threads that read ahead, and where they report.
struct Task {
    uri: String,
    report: mpsc::Sender<Part>,
}

/// What a reading thread reports of a folder.
enum Part {
    Found(Found),
    End(Result<(), SearchError>),
}

/// Reads the folders that wait, and those found in them, on
/// [`READERS`] threads. What they find is taken over folder by folder in
/// the walk's order, so the matches, their order and which of them the
/// limit keeps are those of reading one folder after another. Unfinished
/// when no thread could start.
fn read_ahead(walk: &mut Walk<'_>, reader: FolderSearch<'_>) -> Result<Progress, SearchError> {
    let (tasks, queue) = mpsc::channel::<Task>();
    let queue = Mutex::new(queue);
    let is_over = AtomicBool::new(false);
    thread::scope(|scope| {
        let started = (0..READERS).filter(|_| {
            let thread = thread::Builder::new().name("openxplorer-search".to_owned());
            let reading = thread.spawn_scoped(scope, || read_tasks(reader, &queue, &is_over));
            reading.is_ok()
        });
        if started.count() == 0 {
            return Ok(Progress::Unfinished);
        }
        let outcome = take_in_order(walk, reader.cancellable, &tasks);
        is_over.store(true, Ordering::Relaxed);
        drop(tasks);
        outcome.map(|()| Progress::Finished)
    })
}

/// Hands the pending folders of `walk` out, at most [`FOLDERS_AHEAD`]
/// before the one whose matches are taken over.
fn take_in_order(
    walk: &mut Walk<'_>,
    cancellable: &gio::Cancellable,
    tasks: &mpsc::Sender<Task>,
) -> Result<(), SearchError> {
    let mut ahead: VecDeque<(PendingFolder, mpsc::Receiver<Part>)> = VecDeque::new();
    loop {
        check_cancelled(cancellable)?;
        while ahead.len() < FOLDERS_AHEAD {
            let Some(folder) = walk.pending.pop_front() else {
                break;
            };
            let (report, parts) = mpsc::channel();
            let task = Task {
                uri: folder.uri.clone(),
                report,
            };
            // The queue outlives this loop.
            let _ = tasks.send(task);
            ahead.push_back((folder, parts));
        }
        let Some((folder, parts)) = ahead.pop_front() else {
            return Ok(());
        };
        let mut subfolders = Vec::new();
        let outcome = loop {
            match parts.recv() {
                Ok(Part::Found(found)) => {
                    if walk.take(found, &folder, &mut subfolders) == Reading::Stop {
                        return Ok(());
                    }
                }
                Ok(Part::End(outcome)) => break outcome,
                Err(_) => return Err(SearchError::Cancelled),
            }
        };
        if walk.finish_folder(outcome, folder.depth, subfolders)? == Progress::Finished {
            return Ok(());
        }
    }
}

/// Reads folders from `queue` until the walk is over.
fn read_tasks(reader: FolderSearch<'_>, queue: &Mutex<mpsc::Receiver<Task>>, is_over: &AtomicBool) {
    loop {
        let task = queue.lock().unwrap_or_else(PoisonError::into_inner).recv();
        let Ok(task) = task else { return };
        if is_over.load(Ordering::Relaxed) {
            return;
        }
        let outcome = reader.read(&task.uri, &mut |found| {
            let is_wanted = task.report.send(Part::Found(found)).is_ok() && !is_over.load(Ordering::Relaxed);
            if is_wanted {
                Reading::GoOn
            } else {
                Reading::Stop
            }
        });
        // Nobody listens any more once the walk is over.
        let _ = task.report.send(Part::End(outcome));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::archive::ArchiveError;
    use crate::entry::DeepFolder;
    use crate::location::ArchiveLocation;
    use crate::search::{KindFacet, SearchFacets};
    use crate::test_support::{in_private_mount_namespace, SilentMount};
    use crate::transfer::Cancellation;

    pub(super) fn search_of(folder: &std::path::Path, text: &str, limit: usize) -> LiveSearch {
        LiveSearch {
            folder: gio::File::for_path(folder).uri().into(),
            pattern: NamePattern::new(text),
            hidden_items: HiddenItems::Skip,
            limit,
            search_in: SearchIn::Names,
            filter: FacetMatcher::default(),
            chooser: ChooserListing::default(),
            subfolders: true,
            system_directories: true,
            archives: None,
            newest_folders_first: false,
        }
    }

    fn names_found(search: &LiveSearch) -> (Vec<String>, LiveSearchEnd) {
        let mut names = Vec::new();
        let end = walk_search(search, &gio::Cancellable::new(), &mut |batch| {
            names.extend(batch.into_iter().map(|entry| entry.name));
        })
        .expect("the folder can be walked");
        names.sort();
        (names, end)
    }

    /// parity: SRCH-035
    #[test]
    fn subfolders_are_searched_without_following_links_or_hidden_folders() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path();
        fs::create_dir_all(root.join("Work/2026")).unwrap();
        fs::create_dir_all(root.join(".cache/report")).unwrap();
        fs::create_dir_all(root.join("#snapshot/daily")).unwrap();
        fs::write(root.join("#snapshot/daily/report.txt"), "x").unwrap();
        fs::write(root.join("report.txt"), "x").unwrap();
        fs::write(root.join("Work/2026/Report Q1.PDF"), "x").unwrap();
        fs::write(root.join("Work/notes.txt"), "x").unwrap();
        symlink(root.join("Work"), root.join("report link")).unwrap();

        let (names, end) = names_found(&search_of(root, "report", 500));
        let (pdfs, _) = names_found(&search_of(root, "*.pdf", 500));

        assert_eq!(
            names,
            ["Report Q1.PDF", "report link", "report.txt"],
            "snapshot history is not entered"
        );
        assert_eq!(pdfs, ["Report Q1.PDF"]);
        assert!(!end.is_truncated);
        assert!(walks_subfolders(&gio::File::for_path(root).uri()));
        assert!(walks_subfolders("smb://server/share/Work"));
    }

    /// `tag:blue` typed alone walks the folder and its subfolders for the
    /// items tagged blue; with colour tags off nothing is read or shown.
    #[test]
    fn a_walk_finds_items_by_their_colour_tag() {
        use crate::search::TypedQuery;
        use crate::tags::{self, TagColour};

        let _switch = tags::test_switch();
        let base = tempfile::tempdir().unwrap();
        let root = base.path();
        if !tags::keeps_user_attributes(root) {
            return;
        }
        fs::create_dir_all(root.join("Work")).unwrap();
        for name in ["plan.txt", "Work/budget.ods", "Work/notes.txt"] {
            fs::write(root.join(name), "x").unwrap();
        }
        tags::set_colour(&root.join("plan.txt"), TagColour::Blue, true).unwrap();
        tags::set_colour(&root.join("Work/budget.ods"), TagColour::Blue, true).unwrap();
        tags::set_colour(&root.join("Work/notes.txt"), TagColour::Red, true).unwrap();
        let before = tags::set_enabled(true);
        let typed = TypedQuery::parse("tag:blue");
        assert!(typed.words.is_empty(), "the option alone");
        let mut search = search_of(root, &typed.words, 500);
        search.filter = typed.facets.matcher(&glib::DateTime::now_local().unwrap());
        let (names, _) = names_found(&search);
        assert_eq!(names, ["budget.ods", "plan.txt"]);

        tags::set_enabled(false);
        let (names, _) = names_found(&search);
        tags::set_enabled(before);
        assert!(names.is_empty(), "off, no item carries a tag: {names:?}");
    }

    /// Gallery's walk reads each folder's subfolders newest first, by
    /// date modified; a search keeps the folder's own order.
    ///
    /// parity: HOME-039
    #[test]
    fn newest_folders_are_walked_first_when_asked() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path();
        let ages = [("Spring", 300), ("Winter", 100), ("Autumn", 200), ("Summer", 400)];
        for (name, age) in ages {
            fs::create_dir(root.join(name)).unwrap();
            fs::write(root.join(name).join(format!("{name}.png")), "x").unwrap();
            let when = std::time::SystemTime::now() - std::time::Duration::from_secs(age * 86_400);
            fs::File::open(root.join(name))
                .unwrap()
                .set_modified(when)
                .unwrap();
        }
        let mut search = search_of(root, "*.png", 500);
        search.newest_folders_first = true;
        let mut order = Vec::new();
        walk_search(&search, &gio::Cancellable::new(), &mut |batch| {
            order.extend(batch.into_iter().map(|entry| entry.name));
        })
        .expect("the folder can be walked");
        assert_eq!(order, ["Winter.png", "Autumn.png", "Spring.png", "Summer.png"]);
    }

    /// parity: SRCH-036
    #[test]
    fn a_search_of_contents_finds_files_by_their_text_too() {
        let base = tempfile::tempdir().unwrap();
        fs::create_dir(base.path().join("Work")).unwrap();
        fs::write(base.path().join("Work/minutes.txt"), "The BUDGET was approved").unwrap();
        fs::write(base.path().join("budget.ods"), b"PK\0\0binary").unwrap();
        fs::write(base.path().join("notes.txt"), "nothing here").unwrap();
        let mut search = search_of(base.path(), "budget", 500);

        let (by_name, _) = names_found(&search);
        search.search_in = SearchIn::NamesAndContents;
        let (by_contents, _) = names_found(&search);
        search.pattern = NamePattern::new("*.ods approved");
        let (with_wildcard, _) = names_found(&search);

        assert_eq!(by_name, ["budget.ods"]);
        assert_eq!(by_contents, ["budget.ods", "minutes.txt"]);
        assert!(with_wildcard.is_empty(), "a wildcard word still matches the name");
    }

    /// "Include compressed files": the files and folders inside a ZIP the
    /// walk passes are found by name, at any depth, and open inside it;
    /// off, the ZIP stays closed (#231).
    #[test]
    fn compressed_files_are_searched_only_when_asked() {
        let base = tempfile::tempdir().unwrap();
        let zip = crate::ops::stored_zip(&[
            ("Budget 2026.txt", b"x".as_slice()),
            ("Plans/Budget draft.txt", b"y".as_slice()),
            ("Plans/notes.txt", b"z".as_slice()),
        ]);
        fs::write(base.path().join("Archive.zip"), zip).unwrap();
        let mut search = search_of(base.path(), "budget", 500);

        let (closed, _) = names_found(&search);
        search.archives = Some(ArchiveBrowser::new(
            std::sync::Arc::new(crate::archive::GioArchiveOpener),
            base.path().join("previews"),
        ));
        let mut uris = Vec::new();
        walk_search(&search, &gio::Cancellable::new(), &mut |batch| {
            uris.extend(batch.into_iter().map(|entry| (entry.name, entry.uri)));
        })
        .expect("the folder can be walked");
        uris.sort();

        assert!(closed.is_empty(), "{closed:?}");
        let names: Vec<&str> = uris.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["Budget 2026.txt", "Budget draft.txt"]);
        assert!(
            uris.iter()
                .all(|(_, uri)| ArchiveLocation::from_uri(uri).is_some()),
            "{uris:?}"
        );
    }

    /// Cancelling the search stops the reading of the archive it is in,
    /// which for a large compressed TAR would go on for seconds.
    #[test]
    fn cancelling_the_search_cancels_the_archive_being_read() {
        let base = tempfile::tempdir().unwrap();
        fs::write(base.path().join("Archive.zip"), b"PK").unwrap();
        let cancellable = gio::Cancellable::new();
        let (told, was_told) = mpsc::channel();
        let search_ends = cancellable.clone();
        // The search is cancelled as it opens the archive.
        let opener = move |_: &str, reading: &Cancellation| {
            search_ends.cancel();
            told.send(reading.is_cancelled()).expect("the test listens");
            Err(ArchiveError::Cancelled)
        };
        let mut search = search_of(base.path(), "budget", 500);
        search.archives = Some(ArchiveBrowser::new(
            std::sync::Arc::new(opener),
            base.path().join("previews"),
        ));

        let outcome = walk_search(&search, &cancellable, &mut |_| {});

        assert!(matches!(outcome, Err(SearchError::Cancelled)));
        assert_eq!(was_told.try_iter().collect::<Vec<bool>>(), [true]);
    }

    /// "Include system directories" off: the walk leaves the system's own
    /// folders out, as Windows leaves its own (#231).
    #[test]
    fn system_folders_are_known_by_their_paths() {
        assert!(is_os_folder("file:///usr/share/doc"));
        assert!(is_os_folder("file:///etc"));
        assert!(!is_os_folder("file:///home/demo/usr"));
        assert!(!is_os_folder("file:///srv/projects"));
        assert!(!is_os_folder("file:///usrlocal"));
    }

    /// A share in the folder that never answers, or whose program quit,
    /// keeps none of the other matches back, in a walk by name or through
    /// whole folders, as Gallery's: it is found by its name, as is a link to
    /// it, and not entered.
    ///
    /// parity: SRCH-035, HOME-039
    #[test]
    fn a_share_that_does_not_answer_does_not_end_the_walk() {
        if !in_private_mount_namespace(concat!(
            module_path!(),
            "::a_share_that_does_not_answer_does_not_end_the_walk"
        )) {
            return;
        }
        let base = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(base.path()).unwrap();
        let share = root.join("Harbour NAS");
        for folder in [&share, &root.join("Maps"), &root.join("Maps/Harbour plans")] {
            fs::create_dir(folder).unwrap();
        }
        for file in [
            "Harvest.txt",
            "notes.txt",
            "Maps/Harvest 2.txt",
            "Trip.png",
            "Maps/Port.png",
        ] {
            fs::write(root.join(file), "x").unwrap();
        }
        symlink(share.join("Letter.txt"), root.join("Harbour letter.txt")).unwrap();
        symlink(share.join("Photo.png"), root.join("Maps/Harbour.png")).unwrap();
        symlink(root.join("notes.txt"), root.join("Harvest notes")).unwrap();
        // Most names match ".txt" here, so it is read whole, and the link,
        // which does not match, must still not be looked at.
        fs::create_dir(root.join("Letters")).unwrap();
        for file in ["Letters/A.txt", "Letters/B.txt", "Letters/C.txt"] {
            fs::write(root.join(file), "x").unwrap();
        }
        symlink(&share, root.join("Letters/Elsewhere")).unwrap();
        let way = tempfile::tempdir().unwrap();
        symlink(&root, way.path().join("Home")).unwrap();
        let Some(mount) = SilentMount::new(&share) else {
            return;
        };
        let walks = || {
            let by_name = names_found(&search_of(&root, "har", 500)).0;
            let first_two = names_found(&search_of(&root, "har", 2));
            assert_eq!((first_two.0.len(), first_two.1.is_truncated), (2, true));
            let mut photos = search_of(&root, "", 500);
            let images = SearchFacets {
                kind: KindFacet::Images,
                ..SearchFacets::default()
            };
            photos.filter = images.matcher(&glib::DateTime::now_local().unwrap());
            photos.newest_folders_first = true;
            let letters = names_found(&search_of(&root.join("Letters"), ".txt", 500)).0;
            assert_eq!(letters, ["A.txt", "B.txt", "C.txt"]);
            // Through a link the walk may enter the share, once it answers,
            // whether its name matches or not.
            let linked = |text: &str| names_found(&search_of(&way.path().join("Home"), text, 500)).0;
            assert_eq!(linked("har"), by_name);
            assert_eq!(linked("notes"), ["Harvest notes", "notes.txt"]);
            (by_name, names_found(&photos).0)
        };
        let expected = [
            "Harbour NAS",
            "Harbour letter.txt",
            "Harbour plans",
            "Harbour.png",
            "Harvest 2.txt",
            "Harvest notes",
            "Harvest.txt",
        ];

        let silent = walks();
        let crashed = mount.crash();
        let after_crash = walks();

        drop(crashed);
        assert_eq!(silent.0, expected);
        assert_eq!(silent.1, ["Port.png", "Trip.png"]);
        assert_eq!(after_crash.0, expected);
        assert_eq!(after_crash.1, ["Port.png", "Trip.png"]);
    }

    /// An item nobody can look at is found by its name, and the rest of its
    /// folder is searched all the same.
    ///
    /// parity: SRCH-035
    #[test]
    fn an_item_that_cannot_be_read_does_not_end_the_walk() {
        let folder = DeepFolder::new();
        for file in [
            "Plan 1.txt",
            "Plan 2.txt",
            "notes.txt",
            "a.txt",
            "b.txt",
            "c.txt",
            "d.txt",
        ] {
            folder.add_file(file);
        }
        folder.add_file("Harbour plan with a long name.txt");
        let found = |text: &str| names_found(&search_of(&folder.path, text, 500)).0;

        let plans = ["Harbour plan with a long name.txt", "Plan 1.txt", "Plan 2.txt"];
        assert_eq!(found("plan"), plans);
        assert_eq!(found("long"), plans[..1]);
        // Most names match: the folder is read whole.
        assert_eq!(found(".txt").len(), 8);
    }

    #[test]
    fn the_walk_stops_after_the_limit() {
        let base = tempfile::tempdir().unwrap();
        for number in 0..5 {
            fs::write(base.path().join(format!("file {number}.txt")), "x").unwrap();
        }

        let (names, end) = names_found(&search_of(base.path(), "file", 3));

        assert_eq!(names.len(), 3);
        assert!(end.is_truncated);
    }

    #[test]
    fn a_missing_folder_is_an_error_and_a_cancelled_walk_stops() {
        let base = tempfile::tempdir().unwrap();
        let missing = search_of(&base.path().join("gone"), "x", 10);
        assert!(walk_search(&missing, &gio::Cancellable::new(), &mut |_| {}).is_err());

        let cancelled = gio::Cancellable::new();
        cancelled.cancel();
        let outcome = walk_search(&search_of(base.path(), "x", 10), &cancelled, &mut |_| {});
        assert!(matches!(outcome, Err(SearchError::Cancelled)));
    }
}
