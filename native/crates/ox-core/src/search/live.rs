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
//! out; only the searched folder itself failing is an error. A search of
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

mod tree;

use tree::SearchTree;
pub use tree::{is_local_search_folder, walks_subfolders};

use std::collections::VecDeque;
use std::mem;

use gio::prelude::*;

use super::contents::{lowercase_text, SearchIn};
use super::error::{check_cancelled, SearchError};
use super::facets::FacetMatcher;
use super::mounts::{read_mounts, Mount};
use super::pattern::NamePattern;
use super::policy::IndexScope;
use super::root::HiddenItems;
use crate::archive::{is_supported_archive, ArchiveBrowser};
use crate::entry::{Entry, EntryError, EntryKind, FolderSpelling};
use crate::integration::ChooserListing;
use crate::location::{normalise, normalise_item, ArchiveLocation};
use crate::transfer::Cancellation;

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
    let folder = normalise(&search.folder)?;
    let mut walk = Walk {
        search,
        scope: IndexScope::for_walk(&folder, mounts).cancelled_by(cancellable),
        tree: SearchTree::of(&folder, Some(mounts)),
        cancellable,
        found,
        batch: Vec::new(),
        matched: 0,
    };
    let mut pending = VecDeque::from([PendingFolder {
        uri: folder,
        depth: 0,
    }]);
    let mut is_first = true;
    while let Some(folder) = pending.pop_front() {
        check_cancelled(cancellable)?;
        match walk.read(&folder) {
            Ok(Some(subfolders)) => pending.extend(subfolders),
            Ok(None) => return Ok(walk.end(true)),
            Err(error) if error.is_cancelled() => return Err(SearchError::Cancelled),
            Err(error) if is_first => return Err(error),
            // A subfolder that cannot be read is left out.
            Err(_) => {}
        }
        walk.hand_over();
        is_first = false;
    }
    Ok(walk.end(false))
}

/// The state of one walk.
struct Walk<'a> {
    search: &'a LiveSearch,
    /// What a scan of the searched folder would index.
    scope: IndexScope,
    /// Whether the walk may enter folders and read files.
    tree: SearchTree,
    cancellable: &'a gio::Cancellable,
    found: &'a mut dyn FnMut(Vec<Entry>),
    batch: Vec<Entry>,
    matched: usize,
}

impl Walk<'_> {
    /// Reads `folder`, keeping its matches. Returns its subfolders to walk,
    /// or `None` once more than the limit matched.
    fn read(&mut self, folder: &PendingFolder) -> Result<Option<Vec<PendingFolder>>, SearchError> {
        let file = gio::File::for_uri(&folder.uri);
        let (attributes, flags) = self.tree.attributes();
        let enumerator = file
            .enumerate_children(attributes, flags, Some(self.cancellable))
            .map_err(EntryError::from)?;
        let spelling = FolderSpelling::new(&folder.uri, &enumerator.container());
        let mut subfolders: Vec<(Option<i64>, PendingFolder)> = Vec::new();
        let outcome = loop {
            if self.cancellable.is_cancelled() {
                break Err(SearchError::Cancelled);
            }
            let info = match enumerator.next_file(Some(self.cancellable)) {
                Ok(Some(info)) => info,
                Ok(None) => break Ok(Some(())),
                Err(error) => break Err(SearchError::from(EntryError::from(error))),
            };
            // Read as an attribute, which a share may leave out (see
            // `reader.rs`).
            if self.search.hidden_items == HiddenItems::Skip && info.boolean("standard::is-hidden") {
                continue;
            }
            let entry = self.tree.entry(&spelling, &enumerator.child(&info), &info);
            if self.search.subfolders && self.enters(&entry) && folder.depth < MAX_DEPTH {
                subfolders.push((
                    entry.modified,
                    PendingFolder {
                        uri: entry.uri.clone(),
                        depth: folder.depth + 1,
                    },
                ));
            }
            let members = self.archive_matches(&entry);
            if self.matches(&entry) && !self.keep(entry) {
                break Ok(None);
            }
            if !members.into_iter().all(|member| self.keep(member)) {
                break Ok(None);
            }
        };
        // Closing only releases the enumerator.
        let _ = enumerator.close(gio::Cancellable::NONE);
        if self.search.newest_folders_first {
            // Stable: folders of one date keep the folder's order.
            subfolders.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
        }
        Ok(outcome?.map(|()| subfolders.into_iter().map(|(_, folder)| folder).collect()))
    }

    /// Whether the walk enters `entry`: a real folder, not a link, a share
    /// or shortcut, inside what a scan would index.
    fn enters(&self, entry: &Entry) -> bool {
        let is_real_folder = entry.kind == EntryKind::Directory && !entry.is_symlink && !entry.is_virtual;
        if !is_real_folder || self.tree == SearchTree::ListingOnly {
            return false;
        }
        if self.tree == SearchTree::Local && !self.search.system_directories && is_os_folder(&entry.uri) {
            return false;
        }
        // The scope's root and excluded mounts are canonical, while GIO
        // can leave punctuation such as parentheses unescaped.
        normalise_item(&entry.uri).is_ok_and(|uri| self.scope.admits(&uri))
    }

    /// The members of the archive `entry` whose names match, when the walk
    /// opens archives: only a local file it would enter the folder of.
    /// An archive that cannot be read holds nothing.
    fn archive_matches(&self, entry: &Entry) -> Vec<Entry> {
        let Some(browser) = &self.search.archives else {
            return Vec::new();
        };
        let is_archive = entry.kind == EntryKind::File
            && !entry.is_symlink
            && is_supported_archive(&entry.name, entry.content_type.as_deref());
        if self.tree != SearchTree::Local || !is_archive {
            return Vec::new();
        }
        let pattern = &self.search.pattern;
        let matches = |name: &str| pattern.matches_lowercase(name, "");
        let Ok(members) = browser.matching_members(&entry.uri, &matches, &Cancellation::new()) else {
            return Vec::new();
        };
        let root = ArchiveLocation::root(&entry.uri);
        members
            .into_iter()
            .map(|member| {
                let (is_dir, size) = match member.kind {
                    crate::archive::ArchiveEntryKind::Folder => (true, None),
                    crate::archive::ArchiveEntryKind::File { size, .. } => (false, Some(size)),
                };
                let uri = root.member(&member.member).uri();
                Entry::archive_member(uri, member.name, is_dir, size, member.modified)
            })
            .filter(|member| self.search.filter.matches(member))
            .collect()
    }

    /// Whether `entry` matches: by name, or, in a search of contents, by
    /// its name and its text together. Only local files are read.
    fn matches(&self, entry: &Entry) -> bool {
        let search = self.search;
        if !search.filter.matches(entry) {
            return false;
        }
        let name = entry.name.to_lowercase();
        if search.pattern.matches_lowercase(&name, "") {
            return true;
        }
        let reads_contents = self.tree == SearchTree::Local && search.search_in == SearchIn::NamesAndContents;
        reads_contents && matches_by_contents(&search.pattern, entry)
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
    }

    /// Hands the last matches over and says how the walk ended.
    fn end(mut self, is_truncated: bool) -> LiveSearchEnd {
        self.hand_over();
        LiveSearchEnd { is_truncated }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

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
