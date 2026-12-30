// SPDX-License-Identifier: AGPL-3.0-only
//! A live update looks only at the files that changed (SRCH-028), and must
//! still leave the cache as a full scan of the same folder would.
//!
//! The last test makes seeded random changes, as other programs do, and
//! compares the two after each round. The seed is fixed, so a failure
//! repeats as far as its timing does; `OX_FUZZ_ROUNDS` raises the rounds and
//! `OX_FUZZ_SEED` changes the seed for a longer local run.

mod search_support;

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use ox_core::entry::EntryError;
use ox_core::location::file_uri;
use ox_core::search::{
    Caching, FolderReader, GioFolderReader, HiddenItems, IndexService, IndexSettings, ListedItem, RootStatus,
    SearchError, SearchIndex,
};
use search_support::{root_state, tick_for, tick_until};
use tempfile::TempDir;

/// What a [`WatchedReader`] was asked for.
#[derive(Debug, Default)]
struct Reads {
    folders: AtomicUsize,
    files: AtomicUsize,
    /// Fails every read while set.
    fails: AtomicBool,
}

impl Reads {
    /// How often whole folders were read since the last call.
    fn take_folders(&self) -> usize {
        self.folders.swap(0, Ordering::SeqCst)
    }

    /// How many files were looked at by themselves since the last call.
    fn take_files(&self) -> usize {
        self.files.swap(0, Ordering::SeqCst)
    }

    fn check(&self) -> Result<(), SearchError> {
        if self.fails.load(Ordering::SeqCst) {
            return Err(EntryError::NotMounted("The disk does not answer".to_owned()).into());
        }
        Ok(())
    }
}

/// The app's reader, counting what it is asked for.
struct WatchedReader(Arc<Reads>);

impl FolderReader for WatchedReader {
    fn read_folder(
        &self,
        folder: &str,
        hidden_items: HiddenItems,
        cancellable: &gio::Cancellable,
        receive: &mut dyn FnMut(Vec<ListedItem>) -> Result<(), SearchError>,
    ) -> Result<(), SearchError> {
        self.0.folders.fetch_add(1, Ordering::SeqCst);
        self.0.check()?;
        GioFolderReader.read_folder(folder, hidden_items, cancellable, receive)
    }

    fn read_files(
        &self,
        folder: &str,
        names: &[&OsStr],
        hidden_items: HiddenItems,
        cancellable: &gio::Cancellable,
    ) -> Result<Option<Vec<ListedItem>>, SearchError> {
        self.0.files.fetch_add(names.len(), Ordering::SeqCst);
        self.0.check()?;
        GioFolderReader.read_files(folder, names, hidden_items, cancellable)
    }
}

/// The columns of a cached item a scan decides about, by its address.
type Rows = BTreeMap<String, String>;

/// A folder with a cache beside it that a service keeps up to date.
struct LiveIndex {
    base: TempDir,
    tree: PathBuf,
    hidden_items: HiddenItems,
    service: IndexService,
    reads: Arc<Reads>,
}

impl LiveIndex {
    /// Indexes the folder `fill` made, once.
    fn new(hidden_items: HiddenItems, fill: impl FnOnce(&Path)) -> Self {
        let base = tempfile::tempdir().expect("temporary folder");
        let tree = base.path().join("files");
        fs::create_dir(&tree).expect("the indexed folder is created");
        fill(&tree);
        let reads = Arc::new(Reads::default());
        let service = scan(
            &base.path().join("index"),
            &tree,
            hidden_items,
            WatchedReader(Arc::clone(&reads)),
        );
        reads.take_folders();
        Self {
            base,
            tree,
            hidden_items,
            service,
            reads,
        }
    }

    /// What the cache holds.
    fn rows(&self) -> Rows {
        rows_in(&self.base.path().join("index"))
    }

    /// What a new cache holds after a full scan of the folder as it is.
    fn scanned_rows(&self) -> Rows {
        let directory = tempfile::tempdir().expect("temporary cache directory");
        let service = scan(directory.path(), &self.tree, self.hidden_items, GioFolderReader);
        service.shut_down();
        rows_in(directory.path())
    }

    /// Ticks until the cache holds what a full scan finds.
    fn tick_until_as_scanned(&self, what: &str) {
        let expected = self.scanned_rows();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            self.service
                .tick(&IndexSettings::default())
                .expect("the tick runs");
            self.service.continue_updates().expect("the updates go on");
            let rows = self.rows();
            if rows == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{what}: the cache is not as a full scan leaves it: {}",
                differences(&rows, &expected)
            );
            thread::sleep(Duration::from_millis(40));
        }
    }

    /// Ticks for longer than a change waits for its update.
    fn settle(&self) {
        tick_for(
            &self.service,
            &IndexSettings::default(),
            Duration::from_millis(700),
        );
    }
}

/// Starts a service for a cache in `directory` and scans `tree` once.
fn scan(
    directory: &Path,
    tree: &Path,
    hidden_items: HiddenItems,
    reader: impl FolderReader + 'static,
) -> IndexService {
    let index = SearchIndex::open(directory).expect("the cache opens");
    let service = IndexService::start(index, reader, || {}).expect("the service starts");
    let root = file_uri(tree);
    service
        .configure(&root, Caching::Enabled, "", hidden_items)
        .expect("a local folder can be indexed");
    tick_until(&service, &IndexSettings::default(), "the scan is ready", || {
        root_state(service.index(), &root).status == RootStatus::Ready
    });
    service
}

/// The rows of the cache in `directory`.
fn rows_in(directory: &Path) -> Rows {
    let database = rusqlite::Connection::open(directory.join("search.sqlite3")).expect("the cache opens");
    let mut statement = database
        .prepare(
            "SELECT uri, parent, name, search_text, is_dir, hidden, size, modified, kind, type FROM entries",
        )
        .expect("the cache has entries");
    let columns = statement.column_count();
    let rows = statement.query_map((), |row| {
        let values: Vec<String> = (1..columns)
            .map(|column| {
                row.get(column)
                    .map(|value: rusqlite::types::Value| format!("{value:?}"))
            })
            .collect::<Result<_, _>>()?;
        Ok((row.get(0)?, values.join(" ")))
    });
    rows.and_then(Iterator::collect).expect("the rows are read")
}

/// The rows only one of the two has, for a failed test.
fn differences(rows: &Rows, expected: &Rows) -> String {
    let only = |some: &Rows, others: &Rows| -> Vec<String> {
        some.iter()
            .filter(|(uri, row)| others.get(*uri) != Some(row))
            .map(|(uri, row)| format!("\n  {uri} {row}"))
            .collect()
    };
    let cached = only(rows, expected);
    let scanned = only(expected, rows);
    format!("\ncached:{}\nscanned:{}", cached.concat(), scanned.concat())
}

fn append(path: &Path, text: &str) {
    try_append(path, text).expect("the file grows");
}

fn try_append(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = OpenOptions::new().append(true).open(path)?;
    file.write_all(text.as_bytes())
}

fn fill_with_reports(tree: &Path) {
    for number in 0..100 {
        fs::write(tree.join(format!("report {number}.txt")), "x").expect("a file");
    }
}

/// parity: SRCH-028
#[test]
fn a_changed_file_does_not_read_its_folder_again() {
    let live = LiveIndex::new(HiddenItems::Skip, fill_with_reports);

    append(&live.tree.join("report 7.txt"), "more");
    fs::remove_file(live.tree.join("report 8.txt")).unwrap();
    fs::rename(live.tree.join("report 9.txt"), live.tree.join("summary.txt")).unwrap();
    fs::write(live.tree.join("new.txt"), "new").unwrap();
    live.tick_until_as_scanned("four changed files");
    live.settle();

    assert_eq!(live.reads.take_folders(), 0);
    let files = live.reads.take_files();
    assert!((5..=10).contains(&files), "five names changed, {files} were read");
}

/// parity: SRCH-028
#[test]
fn what_the_names_do_not_settle_reads_the_folder() {
    type Change = fn(&Path);
    let changes: [(&str, Change); 8] = [
        ("the list of hidden items", |tree| {
            fs::write(tree.join(".hidden"), "report 1.txt\nreport 2.txt\n").unwrap();
        }),
        ("a project file beside its build output", |tree| {
            fs::write(tree.join("Cargo.toml"), "[package]").unwrap();
        }),
        ("a second hard link", |tree| {
            fs::hard_link(tree.join("report 3.txt"), tree.join("link.txt")).unwrap();
            append(&tree.join("link.txt"), "written through the link");
        }),
        ("a link deleted after it was written", |tree| {
            append(&tree.join("link.txt"), "again");
            fs::remove_file(tree.join("link.txt")).unwrap();
        }),
        ("a second hard link that is not indexed", |tree| {
            fs::hard_link(tree.join("report 4.txt"), tree.join(".link")).unwrap();
            append(&tree.join(".link"), "written through the hidden link");
        }),
        ("a new subfolder", |tree| {
            fs::create_dir(tree.join("Plans")).unwrap();
            fs::write(tree.join("Plans/draft.txt"), "x").unwrap();
        }),
        ("another folder of the same name", |tree| {
            fs::rename(tree.join("Plans"), tree.with_file_name("Old plans")).unwrap();
            fs::create_dir_all(tree.join("Plans")).unwrap();
        }),
        ("more files than are looked at one by one", |tree| {
            for number in 0..80 {
                append(&tree.join(format!("report {number}.txt")), "more");
            }
        }),
    ];
    let live = LiveIndex::new(HiddenItems::Skip, |tree| {
        fill_with_reports(tree);
        fs::create_dir(tree.join("target")).unwrap();
        fs::write(tree.join("target/output.txt"), "x").unwrap();
    });
    for (what, change) in changes {
        change(&live.tree);
        live.tick_until_as_scanned(what);
        live.settle();
        assert_ne!(live.reads.take_folders(), 0, "{what}");
    }
}

/// The names of an update that failed are gone with it, so the next change
/// reads the whole folder, as every change did before.
///
/// parity: SRCH-028, SRCH-030
#[test]
fn the_change_after_a_failed_update_reads_the_folder() {
    let live = LiveIndex::new(HiddenItems::Skip, fill_with_reports);
    live.reads.fails.store(true, Ordering::SeqCst);
    append(&live.tree.join("report 1.txt"), "lost");
    live.settle();
    assert_ne!(live.reads.take_files(), 0, "the update was tried");
    live.reads.fails.store(false, Ordering::SeqCst);
    live.reads.take_folders();

    append(&live.tree.join("report 2.txt"), "more");

    live.tick_until_as_scanned("the change after a failed update");
    assert_ne!(live.reads.take_folders(), 0);
}

/// A folder that is hidden now leaves the cache, and what changes in it
/// afterwards does not bring it back.
///
/// parity: SRCH-028, SRCH-031
#[test]
fn a_change_in_a_folder_hidden_meanwhile_stays_out_of_the_cache() {
    let live = LiveIndex::new(HiddenItems::Skip, |tree| {
        fs::create_dir(tree.join("Private")).unwrap();
        fs::write(tree.join("Private/diary.txt"), "x").unwrap();
    });
    fs::write(live.tree.join(".hidden"), "Private\n").unwrap();
    live.tick_until_as_scanned("the folder is hidden");

    fs::write(live.tree.join("Private/more.txt"), "x").unwrap();
    live.settle();
    live.tick_until_as_scanned("a change in the hidden folder");

    fs::remove_file(live.tree.join(".hidden")).unwrap();
    live.tick_until_as_scanned("the folder is shown again");

    fs::write(live.tree.join(".hidden"), "Private\n").unwrap();
    live.tick_until_as_scanned("the folder is hidden again");
    live.settle();
    // One update sees both, that of the folder first.
    fs::write(live.tree.join("Private/last.txt"), "x").unwrap();
    fs::remove_file(live.tree.join(".hidden")).unwrap();
    live.tick_until_as_scanned("a change in the folder and its return");
}

/// Names the random changes use. Few, so that changes meet: a file takes
/// the place of a folder, a new file that of a deleted one.
const NAMES: [&str; 22] = [
    "a.txt",
    "A.txt",
    "b.pdf",
    "c",
    "photo.jpg",
    "Ünï.txt",
    "ünï.txt",
    "with space (1).txt",
    "line\nbreak",
    "back\\slash",
    "50%.txt",
    ".secret",
    "empty",
    "archive~",
    "target",
    "venv",
    "node_modules",
    "vendor",
    "Cargo.toml",
    "package.json",
    "go.mod",
    ".snapshot",
];

/// Makes random changes below a folder.
struct Changes {
    state: u64,
    tree: PathBuf,
    /// Moved-away items wait here, outside the indexed folder.
    outside: PathBuf,
    /// The inodes of the files that got a second hard link in this round. No
    /// event says that a link was made, so one that is written and gone again
    /// before the next update is not noticed: these stay where they are.
    new_links: HashSet<u64>,
    /// What was done in this round, for a failed test.
    log: Vec<String>,
}

impl Changes {
    /// A number below `limit`.
    fn next(&mut self, limit: usize) -> usize {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        usize::try_from(self.state % limit as u64).expect("a small number")
    }

    fn name(&mut self) -> OsString {
        match self.next(NAMES.len() + 2) {
            0 => OsString::from_vec(b"not utf-8 \xff.txt".to_vec()),
            1 => OsString::from_vec(b"\xc3".to_vec()),
            number => NAMES[number - 2].into(),
        }
    }

    /// Every item below the tree, folders and other items apart.
    fn items(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut folders = vec![self.tree.clone()];
        let mut files = Vec::new();
        let mut next = 0;
        while let Some(folder) = folders.get(next).cloned() {
            next += 1;
            let mut children: Vec<_> = fs::read_dir(&folder)
                .expect("the folder is listed")
                .map(|child| child.expect("a child").path())
                .collect();
            children.sort();
            for child in children {
                if fs::symlink_metadata(&child).expect("a child").is_dir() {
                    folders.push(child);
                } else {
                    files.push(child);
                }
            }
        }
        (folders, files)
    }

    fn pick(&mut self, items: &[PathBuf]) -> Option<PathBuf> {
        (!items.is_empty()).then(|| items[self.next(items.len())].clone())
    }

    /// A place for an item in any folder, taken or not.
    fn place(&mut self, folders: &[PathBuf]) -> PathBuf {
        let folder = self.pick(folders).expect("the tree itself");
        folder.join(self.name())
    }

    fn change_once(&mut self) {
        let (folders, files) = self.items();
        // Left where it is: the folder it marks is not watched any more, so
        // its removal is not noticed, with or without names.
        let is_marker = |path: &PathBuf| path.file_name().is_some_and(|name| name == "pyvenv.cfg");
        let movable: Vec<PathBuf> = files
            .iter()
            .filter(|path| !is_marker(path) && !self.is_new_link(path))
            .cloned()
            .collect();
        let place = self.place(&folders);
        let file = self.pick(&movable);
        let subfolder = self.pick(&folders[1..]);
        let text = "text ".repeat(self.next(40));
        let choice = self.next(22);
        self.log
            .push(format!("{choice}: {:?}", (&place, &file, &subfolder)));
        // Many changes fail, for example one that would put a file over a
        // folder. That is as good as no change.
        let _ = match (choice, file, subfolder) {
            // Never through a link: that changes a file somewhere else.
            (0..=2, ..) if place.is_symlink() || has_links(&place) => Ok(()),
            (0..=2, ..) => fs::write(&place, &text),
            (3 | 4, Some(file), _) => try_append(&file, &text),
            (5 | 6, Some(file), _) => fs::remove_file(file),
            (7 | 8, Some(file), _) if !has_links(&file) => self.replace(&file, &place),
            (9, Some(file), _) => {
                // As an editor saves: a new file takes the old one's place.
                let draft = file.with_extension("draft");
                fs::write(&draft, &text).and_then(|()| fs::rename(&draft, &file))
            }
            (10, Some(file), _) if file.is_file() => {
                let mode = [0o000, 0o600, 0o644, 0o755][self.next(4)];
                fs::set_permissions(file, Permissions::from_mode(mode))
            }
            (11, Some(file), _) if file.is_file() => {
                let time = SystemTime::UNIX_EPOCH + Duration::from_secs(self.next(2_000_000_000) as u64);
                fs::File::open(&file).and_then(|opened| opened.set_modified(time))
            }
            (12, Some(file), _) => xattr::set(file, "user.xdg.tags", text.as_bytes()),
            (13 | 14, ..) => fs::create_dir(&place).and_then(|()| {
                fs::create_dir(place.join("inner"))?;
                fs::write(place.join("inner/deep.txt"), &text)
            }),
            (15, _, Some(folder)) => fs::remove_dir_all(folder),
            (16, _, Some(folder)) => rename(&folder, &place),
            (17, _, Some(folder)) => {
                // Removed or moved away, and made again with other contents.
                if self.next(2) == 0 {
                    fs::remove_dir_all(&folder).expect("the folder is removed");
                } else {
                    let number = self.next(1_000_000_000).to_string();
                    let away = self.outside.join(number);
                    fs::rename(&folder, away).expect("the folder is moved away");
                }
                match self.next(3) {
                    0 => fs::write(&folder, &text),
                    1 => fs::create_dir(&folder),
                    _ => fs::create_dir_all(folder.join("inner"))
                        .and_then(|()| fs::write(folder.join("other.txt"), &text)),
                }
            }
            (18, Some(file), _) => {
                let target = if self.next(2) == 0 {
                    file
                } else {
                    self.outside.clone()
                };
                symlink(target, &place)
            }
            (19, Some(file), _) if file.is_file() => {
                let link = file.with_file_name(self.name());
                fs::hard_link(&file, &link).and_then(|()| {
                    self.new_links.insert(inode(&link));
                    try_append(&link, "through the link")
                })
            }
            (20, ..) => {
                let list = place.with_file_name(".hidden");
                if self.next(3) == 0 {
                    fs::remove_file(list)
                } else {
                    fs::write(
                        list,
                        format!("{}\n{}\ninner", NAMES[self.next(5)], NAMES[14 + self.next(3)]),
                    )
                }
            }
            (21, _, Some(folder)) if folder.ends_with("venv") => fs::write(folder.join("pyvenv.cfg"), "home"),
            (21, ..) => (0..self.next(150))
                .try_for_each(|number| fs::write(place.with_file_name(format!("many {number}")), &text)),
            _ => Ok(()),
        };
    }

    fn replace(&self, file: &Path, place: &Path) -> std::io::Result<()> {
        if self.is_new_link(place) || place.ends_with("pyvenv.cfg") {
            return Ok(());
        }
        rename(file, place)
    }

    fn is_new_link(&self, path: &Path) -> bool {
        path.symlink_metadata().is_ok() && self.new_links.contains(&inode(path))
    }
}

/// Renames `from` unless that would fail: ZFS then dates the folder of `from`
/// anew all the same, and no event says so.
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let is_free = match (from.symlink_metadata()?.is_dir(), to.symlink_metadata()) {
        (_, Err(_)) => true,
        (true, Ok(there)) => there.is_dir() && fs::read_dir(to)?.next().is_none(),
        (false, Ok(there)) => !there.is_dir(),
    };
    if is_free {
        fs::rename(from, to)?;
    }
    Ok(())
}

/// Whether `path` has a second hard link, which a move would leave behind in
/// another folder, where no event ever names it.
fn has_links(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.nlink() > 1)
}

fn inode(path: &Path) -> u64 {
    fs::symlink_metadata(path).expect("the item is there").ino()
}

fn number_from(variable: &str) -> Option<u64> {
    std::env::var(variable).ok()?.parse().ok()
}

/// parity: SRCH-028, SRCH-031
#[test]
fn after_random_changes_the_cache_is_as_a_full_scan_leaves_it() {
    let rounds = number_from("OX_FUZZ_ROUNDS").unwrap_or(4);
    let seed = number_from("OX_FUZZ_SEED").unwrap_or(0x6f78_696e_6465_7821);
    for hidden_items in [HiddenItems::Skip, HiddenItems::Include] {
        let live = LiveIndex::new(hidden_items, |tree| {
            for folder in ["Plans", "Plans/2024", "Photos"] {
                fs::create_dir(tree.join(folder)).unwrap();
                fs::write(tree.join(folder).join("a.txt"), "x").unwrap();
            }
        });
        let outside = live.base.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let mut changes = Changes {
            state: seed,
            tree: live.tree.clone(),
            outside,
            new_links: HashSet::new(),
            log: Vec::new(),
        };
        for round in 0..rounds {
            for _ in 0..=changes.next(12) {
                changes.change_once();
                // Some changes arrive while an update runs.
                if changes.next(3) == 0 {
                    live.service
                        .tick(&IndexSettings::default())
                        .expect("the tick runs");
                    live.service.continue_updates().expect("the updates go on");
                    let pause = [0, 5, 30, 400][changes.next(4)];
                    thread::sleep(Duration::from_millis(pause));
                }
            }
            let what = format!("{hidden_items:?}, seed {seed}, round {round}: {:#?}", changes.log);
            live.tick_until_as_scanned(&what);
            changes.log.clear();
            if !changes.new_links.is_empty() {
                // The cache can be right before the update that sees the links.
                live.settle();
                changes.new_links.clear();
            }
        }
        assert_ne!(live.reads.take_files(), 0, "some files were looked at alone");
    }
}
