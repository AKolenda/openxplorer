// SPDX-License-Identifier: AGPL-3.0-only
//! A folder's small files copied several at a time: the copy is the same,
//! byte for byte, mode for mode and link for link, as one made a file at a
//! time; a file that fails is asked about by itself and can be tried
//! again; Cancel stops the workers and leaves no staging. The engine is
//! told how many files to copy at once, as the storage the test runs on
//! decides nothing here.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ox_core::transfer::{
    Cancellation, ConflictPolicy, FailedItem, FailureAnswer, FilesystemInfo, Node, TransferEngine,
    TransferError, TransferResult, UnstorableAnswer,
};

use crate::transfer_support::local::{local, local_path_of, LocalNode, Provider};
use crate::transfer_support::*;

/// What a copied tree holds: each path below the top with its kind,
/// mode, and contents or link target.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (String, u32, Vec<u8>)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).expect("list") {
            let path = entry.expect("entry").path();
            let metadata = fs::symlink_metadata(&path).expect("stat");
            let relative = path.strip_prefix(root).expect("below the top").to_path_buf();
            let mode = metadata.mode() & 0o7777;
            let (kind, contents) = if metadata.file_type().is_symlink() {
                let target = fs::read_link(&path).expect("link");
                ("link", target.into_os_string().into_encoded_bytes())
            } else if metadata.is_dir() {
                folders.push(path.clone());
                ("folder", Vec::new())
            } else {
                ("file", fs::read(&path).expect("read"))
            };
            found.insert(relative, (kind.to_owned(), mode, contents));
        }
    }
    found
}

/// A folder `album` in `source` mixing small files (empty, 1 byte, just
/// under, at and just over [`SMALL_FILE`]), a larger file, links, folders
/// with modes of their own and small files deeper down.
fn mixed_album(source: &Path) -> PathBuf {
    let album = source.join("album");
    fs::create_dir(&album).expect("album");
    for index in 0..40_usize {
        let size = [0, 1, 4096, 65_536, 1_048_575, 1_048_576][index % 6] + index;
        let size = size.min(1_048_576);
        fs::write(album.join(format!("photo-{index:02}.jpg")), random_bytes(size)).expect("file");
    }
    fs::write(album.join("video.mp4"), random_bytes(3 * 1_048_576 + 7)).expect("large");
    fs::write(album.join("just-over.bin"), random_bytes(1_048_577)).expect("over");
    set_mode(&album.join("photo-03.jpg"), 0o600);
    set_mode(&album.join("photo-04.jpg"), 0o755);
    symlink("photo-01.jpg", album.join("cover.jpg")).expect("link");
    symlink("missing-target", album.join("dangling")).expect("dangling link");
    for (name, mode) in [("raw", 0o750), ("edits", 0o700)] {
        let folder = album.join(name);
        fs::create_dir(&folder).expect("folder");
        for index in 0..12 {
            fs::write(
                folder.join(format!("{name}-{index}.dat")),
                random_bytes(100 * index),
            )
            .expect("file");
        }
        let deeper = folder.join("deeper");
        fs::create_dir(&deeper).expect("deeper");
        for index in 0..9 {
            fs::write(deeper.join(format!("{index}.txt")), format!("{name} {index}")).expect("file");
        }
        set_mode(&folder, mode);
    }
    album
}

/// Copies `album` with `workers` files at once into a new folder of
/// `fixture`, and returns what it copied.
fn copy_with(fixture: &Fixture, album: &Path, workers: usize, into: &str) -> (TransferResult, PathBuf) {
    let destination = fixture.root.join(into);
    fs::create_dir(&destination).expect("destination");
    let mut engine = gio_engine().with_copy_workers(workers);
    let result = fixture.run(
        &mut engine,
        &[album],
        Request::CopyInto(&destination, ConflictPolicy::Skip),
    );
    (result, destination.join("album"))
}

/// The same folder copied a file at a time and four files at a time
/// through the production GIO adapter is the same copy: every file's
/// bytes and mode, every folder's mode, every link's target.
///
/// parity: XFER-001, XFER-004, XFER-017
#[test]
fn a_parallel_copy_is_the_same_as_one_made_a_file_at_a_time() {
    let fixture = Fixture::new();
    let album = mixed_album(&fixture.source_folder);

    let (one, sequential) = copy_with(&fixture, &album, 1, "one-at-a-time");
    let (four, parallel) = copy_with(&fixture, &album, 4, "four-at-a-time");

    assert!(
        one.errors.is_empty() && four.errors.is_empty(),
        "{one:?} {four:?}"
    );
    let original = snapshot(&album);
    assert_eq!(snapshot(&sequential), original);
    assert_eq!(snapshot(&parallel), original);
    assert_eq!(mode_of(&parallel), mode_of(&album));
}

/// The same with the copy checked and held to a speed limit: the workers
/// copy through the engine's own streams and share the run's limit.
///
/// parity: XFER-001
#[test]
fn a_checked_parallel_copy_is_the_same_as_its_original() {
    use ox_core::transfer::{CopyOptions, CopyVerify};

    let fixture = Fixture::new();
    let album = mixed_album(&fixture.source_folder);
    let destination = fixture.root.join("checked");
    fs::create_dir(&destination).expect("destination");
    let mut engine = gio_engine()
        .with_copy_options(CopyOptions {
            verify: CopyVerify::Full,
            speed_limit_mib: 250,
        })
        .with_copy_workers(4);

    let result = fixture.run(
        &mut engine,
        &[&album],
        Request::CopyInto(&destination, ConflictPolicy::Skip),
    );

    assert!(result.errors.is_empty(), "{result:?}");
    assert_eq!(snapshot(&destination.join("album")), snapshot(&album));
}

/// The local double, whose file copies fail for the names in `failing`
/// (once each when `once`), and which counts how many copies run at once.
#[derive(Default)]
struct Workers {
    failing: HashSet<String>,
    /// Every file copy fails.
    all_fail: bool,
    /// Every file copy panics, as a bug in a backend would.
    panics: bool,
    once: bool,
    failed: Mutex<HashSet<String>>,
    /// Files whose copy takes long before it ends.
    slow: HashSet<String>,
    /// The destination's file system type, as GIO names it.
    fs_kind: Option<String>,
    running: AtomicUsize,
    most: AtomicUsize,
    attempts: AtomicUsize,
    base: Option<Arc<dyn Provider>>,
}

impl Workers {
    fn new(failing: &[&str], once: bool) -> Arc<Self> {
        Arc::new(Self::with(failing, once))
    }

    fn with(failing: &[&str], once: bool) -> Self {
        Self {
            failing: failing.iter().map(|name| (*name).to_owned()).collect(),
            once,
            base: Some(local()),
            ..Self::default()
        }
    }

    fn most_at_once(&self) -> usize {
        self.most.load(Ordering::SeqCst)
    }

    fn base(&self) -> &dyn Provider {
        self.base.as_deref().expect("a base")
    }
}

impl Provider for Workers {
    fn base(&self) -> Option<&dyn Provider> {
        self.base.as_deref()
    }

    fn filesystem(&self, node: &LocalNode) -> Option<FilesystemInfo> {
        match &self.fs_kind {
            Some(kind) => Some(FilesystemInfo {
                kind: Some(kind.clone()),
                free: None,
                id: None,
            }),
            None => Workers::base(self).filesystem(node),
        }
    }

    fn copy_file(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(running, Ordering::SeqCst);
        self.attempts.fetch_add(1, Ordering::SeqCst);
        assert!(!self.panics, "deliberate test panic: a worker stops");
        let name = node
            .local_path()
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        // Long enough for the other workers to start theirs.
        let delay = if self.slow.contains(&name) { 300 } else { 5 };
        std::thread::sleep(Duration::from_millis(delay));
        let fails = self.all_fail
            || self.failing.contains(&name)
                && (!self.once || self.failed.lock().expect("failed").insert(name.clone()));
        let result = if fails {
            // Part of the file is written before it fails, as a pulled
            // cable leaves it.
            fs::write(local_path_of(target), b"part").expect("part");
            Err(TransferError::failed(format!("{name} could not be read")))
        } else {
            Workers::base(self).copy_file(node, target, cancel, progress)
        };
        self.running.fetch_sub(1, Ordering::SeqCst);
        result
    }
}

/// A folder of `count` small files named `file-NN`.
fn small_files(source: &Path, count: usize) -> PathBuf {
    let folder = source.join("documents");
    fs::create_dir(&folder).expect("folder");
    for index in 0..count {
        fs::write(
            folder.join(format!("file-{index:02}")),
            format!("contents {index}"),
        )
        .expect("file");
    }
    folder
}

/// An engine over `provider` copying `workers` files at once, answering
/// `answer` to every failed entry and recording whom it asked about.
fn asking_engine(
    fixture: &Fixture,
    provider: Arc<Workers>,
    workers: usize,
    answer: FailureAnswer,
) -> (TransferEngine, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    let engine = fixture
        .engine(provider)
        .with_copy_workers(workers)
        .with_failure_question(move |item: &FailedItem| {
            log.lock().expect("asked").push(item.name.clone());
            answer
        });
    (engine, asked)
}

/// Files of a folder are copied side by side, at most as many at once
/// as the engine was told, and one at a time when told 1.
#[test]
fn small_files_are_copied_side_by_side_up_to_the_workers() {
    for (workers, expected) in [(1, 1..=1), (4, 2..=4)] {
        let fixture = Fixture::new();
        let folder = small_files(&fixture.source_folder, 24);
        let provider = Workers::new(&[], false);
        let mut engine = fixture
            .engine(Arc::clone(&provider) as Arc<dyn Provider>)
            .with_copy_workers(workers);

        let result = fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip));

        assert!(result.errors.is_empty(), "{result:?}");
        assert_eq!(list(&fixture.destination_folder.join("documents")).len(), 24);
        assert!(
            expected.contains(&provider.most_at_once()),
            "{workers} workers ran {} copies at once",
            provider.most_at_once()
        );
    }
}

/// A folder with fewer than eight small files is copied a file at a time.
#[test]
fn a_folder_of_few_small_files_is_copied_one_at_a_time() {
    let fixture = Fixture::new();
    let folder = small_files(&fixture.source_folder, 7);
    let provider = Workers::new(&[], false);
    let mut engine = fixture
        .engine(Arc::clone(&provider) as Arc<dyn Provider>)
        .with_copy_workers(4);

    let result = fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip));

    assert!(result.errors.is_empty(), "{result:?}");
    assert_eq!(provider.most_at_once(), 1);
}

/// Files that fail while copied side by side are asked about one by one,
/// in the folder's order, with their path below the top item, exactly as
/// when copied one at a time; Skip leaves only them out, with nothing of
/// them left in the copy.
///
/// parity: OPS-047
#[test]
fn failed_parallel_files_are_asked_about_in_order_and_skipped_alone() {
    let fixture = Fixture::new();
    let folder = small_files(&fixture.source_folder, 20);
    let mut asked_by = Vec::new();
    for (workers, into) in [(1, "one-at-a-time"), (4, "four-at-a-time")] {
        let destination = fixture.root.join(into);
        fs::create_dir(&destination).expect("destination");
        let provider = Workers::new(&["file-13", "file-04"], false);
        let (mut engine, asked) = asking_engine(&fixture, provider, workers, FailureAnswer::Skip);

        let result = fixture.run(
            &mut engine,
            &[&folder],
            Request::CopyInto(&destination, ConflictPolicy::Skip),
        );

        let copied = list(&destination.join("documents"));
        assert_eq!(copied.len(), 18, "{copied:?} {result:?}");
        assert!(!copied.contains(&"file-04".to_owned()) && !copied.contains(&"file-13".to_owned()));
        assert!(
            list(&destination).iter().all(|name| name == "documents"),
            "no staging"
        );
        let asked = asked.lock().expect("asked").clone();
        let mut sorted = asked.clone();
        sorted.sort();
        assert_eq!(sorted, ["documents/file-04", "documents/file-13"]);
        asked_by.push(asked);
    }
    assert_eq!(asked_by[0], asked_by[1], "asked in the same order");
}

/// A file that failed beside others and is tried again is copied whole,
/// and the run's bytes count it once.
///
/// parity: OPS-021, OPS-047
#[test]
fn a_failed_parallel_file_tried_again_is_copied_and_counted_once() {
    let fixture = Fixture::new();
    let folder = small_files(&fixture.source_folder, 16);
    let total: u64 = (0..16)
        .map(|index| format!("contents {index}").len() as u64)
        .sum();
    let provider = Workers::new(&["file-07"], true);
    let (engine, asked) = asking_engine(&fixture, provider, 4, FailureAnswer::Retry);
    let written = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&written);
    let mut engine = engine.with_progress(move |progress| {
        if let Some(bytes) = progress.bytes {
            log.lock().expect("bytes").push(bytes.batch_written);
        }
    });

    let result = fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip));

    assert!(result.errors.is_empty(), "{result:?}");
    assert_eq!(*asked.lock().expect("asked"), ["documents/file-07"]);
    assert_eq!(
        read(&fixture.destination_folder.join("documents/file-07")),
        "contents 7"
    );
    let written = written.lock().expect("bytes");
    assert!(written.iter().all(|bytes| *bytes <= total), "{written:?}");
    assert_eq!(written.last(), Some(&total));
}

/// Without a question, files that fail beside others are left out and
/// reported in the folder's order, exactly as when copied one at a time.
///
/// parity: OPS-047
#[test]
fn unanswered_parallel_failures_are_reported_as_one_at_a_time() {
    let fixture = Fixture::new();
    let folder = small_files(&fixture.source_folder, 20);
    let mut runs = Vec::new();
    for (workers, into) in [(1, "one-at-a-time"), (4, "four-at-a-time")] {
        let destination = fixture.root.join(into);
        fs::create_dir(&destination).expect("destination");
        let provider = Workers::new(&["file-15", "file-09"], false);
        let mut engine = fixture.engine(provider).with_copy_workers(workers);

        let result = fixture.run(
            &mut engine,
            &[&folder],
            Request::CopyInto(&destination, ConflictPolicy::Skip),
        );

        assert_eq!(result.errors.len(), 2, "{result:?}");
        runs.push((result.errors, result.done.len(), snapshot(&destination)));
    }
    assert_eq!(runs[0], runs[1]);
}

/// Cancel while files are copied side by side stops the copy: nothing is
/// published and no staging is left.
///
/// parity: XFER-001, XFER-002
#[test]
fn cancelling_a_parallel_copy_publishes_nothing_and_leaves_no_staging() {
    let fixture = Fixture::new();
    let folder = small_files(&fixture.source_folder, 64);
    let provider = Workers::new(&[], false);
    let mut engine = fixture
        .engine(provider)
        .with_copy_workers(4)
        .with_progress(cancel_at_first_byte_progress(fixture.cancel.clone()));

    let result = fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip));

    assert!(result.cancelled, "{result:?}");
    assert!(list(&fixture.destination_folder).is_empty());
    fixture.assert_no_staging();
}

/// A move finished by copying removes every original once the copy is
/// published, small files copied side by side included.
///
/// parity: XFER-013
#[test]
fn a_move_by_copying_removes_the_files_copied_side_by_side() {
    let fixture = Fixture::new();
    let folder = small_files(&fixture.source_folder, 20);
    let mut engine = fixture
        .engine(crate::transfer_support::faults::Faults::new(
            crate::transfer_support::faults::Fault::MoveUnsupported,
            &fixture.cancel,
        ))
        .with_copy_workers(4)
        .with_move_by_copying_question(|_| true);

    let result = fixture.run(&mut engine, &[&folder], Request::Move(ConflictPolicy::Skip));

    assert!(result.errors.is_empty(), "{result:?}");
    assert_eq!(list(&fixture.destination_folder.join("documents")).len(), 20);
    assert!(!folder.exists(), "the original is removed");
}

/// The names in `folder`, in the order the local double lists them.
fn listing_order(folder: &Path) -> Vec<String> {
    fs::read_dir(folder)
        .expect("list")
        .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
        .collect()
}

/// On a drive that renames names it cannot store (FAT, exFAT, NTFS), two
/// entries can take one name, so files are copied one at a time.
///
/// parity: XFER-028
#[test]
fn a_drive_that_renames_names_is_copied_one_file_at_a_time() {
    let fixture = Fixture::new();
    let folder = small_files(&fixture.source_folder, 20);
    let provider = Arc::new(Workers {
        fs_kind: Some("msdos".into()),
        ..Workers::with(&[], false)
    });
    let mut engine = fixture
        .engine(Arc::clone(&provider) as Arc<dyn Provider>)
        .with_copy_workers(4);

    let result = fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip));

    assert!(result.errors.is_empty(), "{result:?}");
    assert_eq!(provider.most_at_once(), 1);
}

/// A name made storable that is another entry's name (`a:b.txt` becomes
/// `a_b.txt` beside `a_b.txt`) never removes the file that had it: when
/// the renamed entry fails and is skipped, the folder is either not
/// published or published with the original `a_b.txt`.
///
/// parity: XFER-028, OPS-047
#[test]
fn a_name_made_storable_never_removes_the_file_that_had_it() {
    for workers in [1, 4] {
        let fixture = Fixture::new();
        let folder = fixture.source_folder.join("documents");
        fs::create_dir(&folder).expect("folder");
        // tmpfs lists the newest first, so `a_b.txt` comes first there.
        write(&folder.join("a:b.txt"), "renamed");
        for index in 0..10 {
            write(&folder.join(format!("file-{index:02}")), "small");
        }
        write(&folder.join("a_b.txt"), "kept");
        let provider = Arc::new(Workers {
            fs_kind: Some("msdos".into()),
            ..Workers::with(&["a:b.txt"], false)
        });
        let (engine, _) = asking_engine(&fixture, provider, workers, FailureAnswer::Skip);
        let mut engine = engine.with_unstorable_question(|_| UnstorableAnswer::ReplaceAll);

        let result = fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip));

        let published = fixture.destination_folder.join("documents");
        if published.exists() {
            assert_eq!(read(&published.join("a_b.txt")), "kept", "{workers}: {result:?}");
        } else {
            assert!(!result.errors.is_empty(), "{workers}: {result:?}");
        }
        assert_eq!(read(&folder.join("a_b.txt")), "kept");
        fixture.assert_no_staging();
    }
}

/// Once a file fails, no more files are handed out until it is asked
/// about: a drive that refuses every file is asked about once, and
/// Cancel stops the copy after a few files, not after every file of the
/// folder.
///
/// parity: OPS-047
#[test]
fn a_failure_stops_handing_out_files_until_it_is_asked_about() {
    let fixture = Fixture::new();
    let folder = small_files(&fixture.source_folder, 200);
    let provider = Arc::new(Workers {
        all_fail: true,
        ..Workers::with(&[], false)
    });
    let (mut engine, asked) = asking_engine(&fixture, Arc::clone(&provider), 4, FailureAnswer::Cancel);

    let result = fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip));

    assert!(result.cancelled, "{result:?}");
    assert_eq!(asked.lock().expect("asked").len(), 1);
    let attempts = provider.attempts.load(Ordering::SeqCst);
    // At most two files per worker ahead, and the four being copied.
    assert!(attempts <= 12, "{attempts} files were tried");
    fixture.assert_no_staging();
}

/// A protected location met while an earlier file's failure is still on
/// its way stops the item with the write guard's own error, without
/// asking about that file (XFER-020).
///
/// parity: XFER-020, OPS-047
#[test]
fn a_write_guard_refusal_stops_the_item_before_earlier_failures_are_asked() {
    let fixture = Fixture::new();
    let folder = small_files(&fixture.source_folder, 9);
    let order = listing_order(&folder);
    let (first, second) = (order[0].clone(), order[1].clone());
    let provider = Arc::new(Workers {
        slow: HashSet::from([first.clone()]),
        ..Workers::with(&[first.as_str()], false)
    });
    let (engine, asked) = asking_engine(&fixture, provider, 4, FailureAnswer::Skip);
    // The check before the copy allows it; the copy finds it protected,
    // as when the location changed meanwhile.
    let seen = Mutex::new(0_usize);
    let protected = format!("/documents/{second}");
    let mut engine = engine.with_write_guard(move |uri: &str| {
        if uri.ends_with(&protected) {
            let mut seen = seen.lock().expect("seen");
            *seen += 1;
            if *seen > 1 {
                return Err(TransferError::failed("This location is protected."));
            }
        }
        Ok(())
    });

    let result = fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip));

    assert_eq!(result.errors.len(), 1, "{result:?}");
    assert!(result.errors[0].contains("protected"), "{result:?}");
    // Only the stopped item itself is asked about, never the file.
    let asked = asked.lock().expect("asked");
    assert!(asked.iter().all(|name| !name.ends_with(&first)), "{asked:?}");
    assert!(list(&fixture.destination_folder).is_empty());
}

/// When every worker stops (a panic) with files still handed out, the
/// copy ends and passes the panic on instead of waiting for files no
/// worker will take.
#[test]
fn a_copy_whose_workers_all_stop_ends_instead_of_waiting() {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let ended = std::panic::catch_unwind(|| {
            let fixture = Fixture::new();
            // More files than the workers hand out ahead.
            let folder = small_files(&fixture.source_folder, 20);
            let provider = Arc::new(Workers {
                panics: true,
                ..Workers::with(&[], false)
            });
            let (mut engine, _) = asking_engine(&fixture, provider, 4, FailureAnswer::Skip);
            fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip))
        });
        let _ = done.send(ended.is_err());
    });
    let panicked = finished
        .recv_timeout(Duration::from_mins(1))
        .expect("the copy ended instead of waiting forever");
    assert!(panicked, "the workers' panic is passed on");
}

/// The local double, which edits one file of the folder while the folder
/// is copied: as the first file's copy starts, or as its own copy starts.
struct Editing {
    /// The file edited.
    file: PathBuf,
    /// The edit.
    edit: Box<dyn Fn(&Path) + Send + Sync>,
    /// Edited as its own copy starts, after the copy read what it is;
    /// else as the first file's copy starts, long after the folder was
    /// listed and before this file is copied.
    during_its_copy: bool,
    /// Whether it was edited. Held during the edit, so no other worker
    /// gets as far as the file while it changes.
    edited: Mutex<bool>,
    base: Arc<dyn Provider>,
}

impl Editing {
    /// Appends `appended` to `file`.
    fn new(file: PathBuf, appended: &'static [u8], during_its_copy: bool) -> Arc<Self> {
        Self::with(file, during_its_copy, move |file| {
            let mut contents = fs::read(file).expect("the file");
            contents.extend_from_slice(appended);
            fs::write(file, contents).expect("edit the file");
        })
    }

    /// Edits `file` with `edit`.
    fn with(file: PathBuf, during_its_copy: bool, edit: impl Fn(&Path) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            file,
            edit: Box::new(edit),
            during_its_copy,
            edited: Mutex::new(false),
            base: local(),
        })
    }
}

impl Provider for Editing {
    fn base(&self) -> Option<&dyn Provider> {
        Some(self.base.as_ref())
    }

    fn copy_file(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        let now = !self.during_its_copy || node.local_path() == self.file;
        {
            let mut edited = self.edited.lock().expect("no edit fails");
            if now && !std::mem::replace(&mut *edited, true) {
                (self.edit)(&self.file);
            }
        }
        self.base.copy_file(node, target, cancel, progress)
    }
}

/// An engine over `provider` copying `workers` files at once, each
/// checked by its size and date.
fn quick_checking_engine(fixture: &Fixture, provider: Arc<Editing>, workers: usize) -> TransferEngine {
    use ox_core::transfer::{CopyOptions, CopyVerify};

    fixture
        .engine(provider)
        .with_copy_options(CopyOptions {
            verify: CopyVerify::Quick,
            speed_limit_mib: 0,
        })
        .with_copy_workers(workers)
}

/// A file edited after its folder was listed, before a worker copies it,
/// is copied, checked and counted as it is when its copy starts, exactly
/// as when copied one at a time: its check never compares the copy with
/// what it was when listed.
///
/// parity: OPS-021, XFER-017
#[test]
fn a_file_edited_after_it_was_listed_is_copied_and_checked_as_it_is_then() {
    let appended = b", and a line added after the folder was listed";
    for workers in [1, 4] {
        let fixture = Fixture::new();
        let folder = small_files(&fixture.source_folder, 20);
        // The last listed is handed out long after the first copy starts.
        let last = folder.join(listing_order(&folder).pop().expect("a file"));
        let provider = Editing::new(last.clone(), appended, false);
        let written = Arc::new(Mutex::new(0_u64));
        let log = Arc::clone(&written);
        let mut engine = quick_checking_engine(&fixture, provider, workers).with_progress(move |progress| {
            if let Some(bytes) = progress.bytes {
                *log.lock().expect("bytes") = bytes.batch_written;
            }
        });

        let result = fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip));

        assert!(result.errors.is_empty(), "{workers}: {result:?}");
        let copy = fixture
            .destination_folder
            .join("documents")
            .join(last.file_name().expect("a name"));
        assert_eq!(
            fs::read(&copy).expect("the copy"),
            fs::read(&last).expect("the edited file")
        );
        let total: u64 = list(&folder)
            .iter()
            .map(|name| fs::metadata(folder.join(name)).expect("a file").len())
            .sum();
        assert_eq!(
            *written.lock().expect("bytes"),
            total,
            "{workers}: the bytes copied"
        );
        // Compared with its own source: which file is listed last can differ
        // between two folders with the same names.
        assert_eq!(
            snapshot(&fixture.destination_folder.join("documents")),
            snapshot(&folder),
            "{workers}"
        );
    }
}

/// A file edited while a worker copies it fails its check and is not
/// kept, exactly as when copied one at a time.
///
/// parity: OPS-047
#[test]
fn a_file_edited_while_copied_side_by_side_fails_its_check_as_one_at_a_time() {
    let fixture = Fixture::new();
    let folder = small_files(&fixture.source_folder, 20);
    let edited = folder.join("file-05");
    let mut runs = Vec::new();
    for (workers, into) in [(1, "one-at-a-time"), (4, "four-at-a-time")] {
        write(&edited, "contents 5");
        let destination = fixture.root.join(into);
        fs::create_dir(&destination).expect("destination");
        let provider = Editing::new(edited.clone(), b" and more", true);
        let mut engine = quick_checking_engine(&fixture, provider, workers);

        let result = fixture.run(
            &mut engine,
            &[&folder],
            Request::CopyInto(&destination, ConflictPolicy::Skip),
        );

        assert_eq!(result.errors.len(), 1, "{workers}: {result:?}");
        assert!(
            result.errors[0].contains("bytes, but the original is"),
            "{workers}: {result:?}"
        );
        runs.push((result.errors, result.done.len(), snapshot(&destination)));
    }
    assert_eq!(runs[0], runs[1]);
}

/// A file replaced by a folder after its folder was listed, before a
/// worker copies it, is copied as the folder it is now, exactly as when
/// copied one at a time.
///
/// parity: XFER-017
#[test]
fn a_file_replaced_by_a_folder_after_it_was_listed_is_copied_as_a_folder() {
    for workers in [1, 4] {
        let fixture = Fixture::new();
        let folder = small_files(&fixture.source_folder, 20);
        let last = folder.join(listing_order(&folder).pop().expect("a file"));
        let provider = Editing::with(last.clone(), false, |file| {
            fs::remove_file(file).expect("remove the file");
            fs::create_dir(file).expect("a folder in its place");
            fs::write(file.join("inside.txt"), "inside").expect("a file in it");
        });
        let mut engine = quick_checking_engine(&fixture, provider, workers);

        let result = fixture.run(&mut engine, &[&folder], Request::Copy(ConflictPolicy::Skip));

        assert!(result.errors.is_empty(), "{workers}: {result:?}");
        let copied = fixture.destination_folder.join("documents");
        assert_eq!(snapshot(&copied), snapshot(&folder), "{workers}");
    }
}
