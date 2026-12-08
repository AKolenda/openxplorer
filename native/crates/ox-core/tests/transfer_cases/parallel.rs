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
    Cancellation, ConflictPolicy, FailedItem, FailureAnswer, Node, TransferEngine, TransferError,
    TransferResult,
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
struct Workers {
    failing: HashSet<String>,
    once: bool,
    failed: Mutex<HashSet<String>>,
    running: AtomicUsize,
    most: AtomicUsize,
    base: Arc<dyn Provider>,
}

impl Workers {
    fn new(failing: &[&str], once: bool) -> Arc<Self> {
        Arc::new(Self {
            failing: failing.iter().map(|name| (*name).to_owned()).collect(),
            once,
            failed: Mutex::default(),
            running: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
            base: local(),
        })
    }

    fn most_at_once(&self) -> usize {
        self.most.load(Ordering::SeqCst)
    }
}

impl Provider for Workers {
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
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(running, Ordering::SeqCst);
        // Long enough for the other workers to start theirs.
        std::thread::sleep(Duration::from_millis(5));
        let name = node
            .local_path()
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        let fails = self.failing.contains(&name)
            && (!self.once || self.failed.lock().expect("failed").insert(name.clone()));
        let result = if fails {
            // Part of the file is written before it fails, as a pulled
            // cable leaves it.
            fs::write(local_path_of(target), b"part").expect("part");
            Err(TransferError::failed(format!("{name} could not be read")))
        } else {
            self.base.copy_file(node, target, cancel, progress)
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
