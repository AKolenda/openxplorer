// SPDX-License-Identifier: AGPL-3.0-only
//! Resuming a copy the app never finished, over the production GIO
//! adapter on temporary local files. A crash is simulated by a wrapper
//! whose copy panics part way: the engine's cleanup never runs, its
//! staging stays, and the run's journal is kept as after a real crash.
//! The resumed run then leaves out the items that ended, and continues
//! the interrupted file from its checkpoint only where the original and
//! the partial copy still match.

use std::fs;
use std::io::{self, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gio::prelude::FileExt;
use ox_core::gio_node::GioNode;
use ox_core::transfer::{
    Cancellation, ConflictPolicy, FilesystemInfo, ItemIdentity, JournalFolder, Node, NodeInfo, NodeKind,
    Operation, ReadStream, ResumePoint, TransferEngine, TransferError, TransferMode, TransferResult,
    UnfinishedTransfer, WriteGuard, WriteStream, CHECKPOINT_BYTES, TAIL_BLOCK,
};

use crate::transfer_support::*;

/// One mebibyte.
const MIB: u64 = 1024 * 1024;

/// What the wrapper saw a resumed copy append: from which offset, and how
/// many bytes.
#[derive(Debug, Default)]
struct Appended {
    offsets: Vec<u64>,
    bytes: u64,
    /// A resumed copy panics once it has appended this many bytes.
    crash_after: Option<u64>,
}

/// How many files the backend copies at once, at most.
#[derive(Debug, Default)]
struct Copies {
    running: AtomicUsize,
    most: AtomicUsize,
}

/// The production adapter, with a crash in the copy of one file, a log
/// of what a resumed copy appends, and a count of the files it copies at
/// once.
#[derive(Clone)]
struct Probe {
    inner: GioNode,
    /// The name of the file whose copy crashes, and after how many bytes.
    crash: Option<(String, u64)>,
    appended: Arc<Mutex<Appended>>,
    copies: Arc<Copies>,
}

impl Probe {
    fn wrap(&self, node: &dyn Node) -> Box<dyn Node> {
        Box::new(Probe {
            inner: GioNode::new(&node.uri()),
            crash: self.crash.clone(),
            appended: Arc::clone(&self.appended),
            copies: Arc::clone(&self.copies),
        })
    }

    /// Copies this file to `target` in blocks of one mebibyte, as the
    /// backend's copy reports them, and panics once `at` bytes are
    /// written: the app stops there.
    fn crash_while_copying(&self, target: &dyn Node, at: u64, progress: &mut dyn FnMut(u64, u64)) -> ! {
        let source = self.inner.path().expect("a local source");
        let mut input = fs::File::open(&source).expect("open the source");
        let total = input.metadata().expect("its size").len();
        let mut output = fs::File::create_new(target.path().expect("a local copy")).expect("create the copy");
        let mut block = vec![0_u8; usize::try_from(MIB).expect("a block")];
        let mut written = 0_u64;
        while written < at {
            let read = input.read(&mut block).expect("read the source");
            if read == 0 {
                break;
            }
            output.write_all(&block[..read]).expect("write the copy");
            written += read as u64;
            progress(written, total);
        }
        panic!("simulated crash after {written} bytes");
    }
}

/// A resumed copy's writer, which counts what it appends.
struct Counting {
    inner: Box<dyn WriteStream>,
    appended: Arc<Mutex<Appended>>,
}

impl Write for Counting {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buffer)?;
        let mut appended = self.appended.lock().expect("the log");
        appended.bytes += written as u64;
        if appended.crash_after.is_some_and(|at| appended.bytes >= at) {
            appended.crash_after = None;
            drop(appended);
            panic!("simulated crash while continuing the copy");
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl WriteStream for Counting {
    fn finish(self: Box<Self>) -> Result<(), TransferError> {
        self.inner.finish()
    }

    fn leave_hole(&mut self, length: u64) -> io::Result<bool> {
        self.inner.leave_hole(length)
    }
}

impl Node for Probe {
    fn uri(&self) -> String {
        self.inner.uri()
    }
    fn name(&self) -> std::ffi::OsString {
        self.inner.name()
    }
    fn path(&self) -> Option<PathBuf> {
        self.inner.path()
    }
    fn child(&self, name: &std::ffi::OsStr) -> Box<dyn Node> {
        self.wrap(self.inner.child(name).as_ref())
    }
    fn parent(&self) -> Option<Box<dyn Node>> {
        self.inner.parent().map(|parent| self.wrap(parent.as_ref()))
    }
    fn exists(&self, cancel: Option<&Cancellation>) -> bool {
        self.inner.exists(cancel)
    }
    fn info(&self, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        self.inner.info(cancel)
    }
    fn is_directory(&self, cancel: Option<&Cancellation>) -> Result<bool, TransferError> {
        self.inner.is_directory(cancel)
    }
    fn children(&self, cancel: Option<&Cancellation>) -> Result<Vec<Box<dyn Node>>, TransferError> {
        let children = self.inner.children(cancel)?;
        Ok(children
            .into_iter()
            .map(|child| self.wrap(child.as_ref()))
            .collect())
    }
    fn create_directory(&self, cancel: Option<&Cancellation>) -> Result<(), TransferError> {
        self.inner.create_directory(cancel)
    }
    fn copy_file(
        &self,
        target: &dyn Node,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        if let Some((name, at)) = &self.crash {
            if self.inner.name() == name.as_str() {
                self.crash_while_copying(target, *at, progress);
            }
        }
        let running = self.copies.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.copies.most.fetch_max(running, Ordering::SeqCst);
        // Long enough for other copies to start beside this one.
        std::thread::sleep(Duration::from_millis(5));
        let copied = self.inner.copy_file(target, cancel, progress);
        self.copies.running.fetch_sub(1, Ordering::SeqCst);
        copied
    }
    fn read_stream(&self, cancel: &Cancellation) -> Result<ReadStream, TransferError> {
        self.inner.read_stream(cancel)
    }
    fn read_stream_at(&self, offset: u64, cancel: &Cancellation) -> Result<ReadStream, TransferError> {
        self.inner.read_stream_at(offset, cancel)
    }
    fn create_stream(&self, cancel: &Cancellation) -> Result<Box<dyn WriteStream>, TransferError> {
        self.inner.create_stream(cancel)
    }
    fn has_holes(&self) -> bool {
        self.inner.has_holes()
    }
    fn resumes_partial_files(&self) -> bool {
        self.inner.resumes_partial_files()
    }
    fn append_stream(
        &self,
        offset: u64,
        cancel: &Cancellation,
    ) -> Result<Box<dyn WriteStream>, TransferError> {
        let inner = self.inner.append_stream(offset, cancel)?;
        self.appended.lock().expect("the log").offsets.push(offset);
        Ok(Box::new(Counting {
            inner,
            appended: Arc::clone(&self.appended),
        }))
    }
    fn copy_metadata_to(&self, target: &dyn Node, cancel: &Cancellation) -> Result<bool, TransferError> {
        self.inner.copy_metadata_to(target, cancel)
    }
    fn drop_cached_pages(&self, cancel: &Cancellation) -> Result<(), TransferError> {
        self.inner.drop_cached_pages(cancel)
    }
    fn move_native(&self, target: &dyn Node, cancel: Option<&Cancellation>) -> Result<(), TransferError> {
        self.inner.move_native(target, cancel)
    }
    fn publish(&self, target: &dyn Node, cancel: Option<&Cancellation>) -> Result<(), TransferError> {
        self.inner.publish(target, cancel)
    }
    fn replace_native(&self, target: &dyn Node, cancel: Option<&Cancellation>) -> Result<(), TransferError> {
        self.inner.replace_native(target, cancel)
    }
    fn delete(&self) -> Result<(), TransferError> {
        self.inner.delete()
    }
    fn trash(&self, cancel: &Cancellation) -> Result<(), TransferError> {
        self.inner.trash(cancel)
    }
    fn can_trash(&self, cancel: Option<&Cancellation>) -> Result<bool, TransferError> {
        self.inner.can_trash(cancel)
    }
    fn delete_tree(&self, cancel: &Cancellation, guard: Option<&WriteGuard>) -> Result<(), TransferError> {
        self.inner.delete_tree(cancel, guard)
    }
    fn delete_tree_of_kind(
        &self,
        kind: NodeKind,
        cancel: &Cancellation,
        guard: Option<&WriteGuard>,
    ) -> Result<(), TransferError> {
        self.inner.delete_tree_of_kind(kind, cancel, guard)
    }
    fn delete_staging(&self, created: Option<ItemIdentity>) -> Result<(), TransferError> {
        self.inner.delete_staging(created)
    }
    fn filesystem(&self, cancel: Option<&Cancellation>) -> Option<FilesystemInfo> {
        self.inner.filesystem(cancel)
    }
    fn flush(&self, published: &[ItemIdentity]) -> Result<(), TransferError> {
        self.inner.flush(published)
    }
}

/// A source folder, a destination folder and a journal folder that saves
/// every change, so a crash at a chosen point finds everything before it
/// recorded.
struct Scene {
    fixture: Fixture,
    journals: JournalFolder,
    appended: Arc<Mutex<Appended>>,
    copies: Arc<Copies>,
    /// How many small files of a folder a resumed run copies at once,
    /// when the test says.
    resumed_workers: Option<usize>,
}

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        let journals = JournalFolder::new(fixture.root.join("journal")).saving_every(Duration::ZERO);
        Self {
            fixture,
            journals,
            appended: Arc::default(),
            copies: Arc::default(),
            resumed_workers: None,
        }
    }

    /// A source file `name` of `size` random bytes.
    fn source(&self, name: &str, size: u64) -> PathBuf {
        let path = self.fixture.source_folder.join(name);
        fs::write(&path, random_bytes(usize::try_from(size).expect("a size"))).expect("write the source");
        path
    }

    fn destination_uri(&self) -> String {
        file_uri(&self.fixture.destination_folder)
    }

    /// An engine over the probe, crashing as `crash` says.
    fn engine(&self, crash: Option<(&str, u64)>) -> TransferEngine {
        let probe = Probe {
            inner: GioNode::new("file:///"),
            crash: crash.map(|(name, at)| (name.to_owned(), at)),
            appended: Arc::clone(&self.appended),
            copies: Arc::clone(&self.copies),
        };
        TransferEngine::new(Arc::new(move |uri: &str| {
            Ok(probe.wrap(&GioNode::new(uri)) as Box<dyn Node>)
        }))
    }

    /// Copies `sources` with a journal until the copy of `crash` panics,
    /// as the app stopping there; returns the journal the next start
    /// finds.
    fn crash(&self, sources: &[&Path], crash: (&str, u64)) -> UnfinishedTransfer {
        let uris = uris(sources);
        let destination = self.destination_uri();
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            let run = self
                .journals
                .start(TransferMode::Copy, &destination, &uris)
                .expect("a journal");
            let mut engine = self.engine(Some(crash)).with_journal(Some(run.journal()));
            let operation = Operation::Copy {
                destination_folder: &destination,
                policy: ConflictPolicy::Skip,
            };
            let _ = engine.run(operation, &uris, &self.fixture.cancel);
        }));
        assert!(crashed.is_err(), "the copy crashed");
        let mut unfinished = self.journals.collect();
        assert_eq!(unfinished.len(), 1, "the crashed run's journal is found");
        unfinished.remove(0)
    }

    /// Resumes `transfer` as Resume does: its remaining items, its
    /// journal continued, its interrupted item from `point`.
    fn resume(&self, transfer: UnfinishedTransfer) -> (TransferResult, Option<ResumePoint>) {
        let remaining = transfer.remaining();
        let point = transfer.resume_point();
        let destination = self.destination_uri();
        let mut run = transfer.resume(&remaining);
        run.remove_when_dropped();
        let mut engine = self
            .engine(None)
            .with_journal(Some(run.journal()))
            .with_resume(point.clone());
        if let Some(workers) = self.resumed_workers {
            engine = engine.with_copy_workers(workers);
        }
        let operation = Operation::Copy {
            destination_folder: &destination,
            policy: ConflictPolicy::Skip,
        };
        let result = engine
            .run(operation, &remaining, &self.fixture.cancel)
            .expect("the resumed run is accepted");
        drop(run);
        if let Some(point) = &point {
            point.clean_up().expect("the staging is cleaned up");
        }
        (result, point)
    }

    /// Resumes `transfer` until the continued copy has appended `at`
    /// bytes, then panics, as the app stopping again; returns the journal
    /// the next start finds.
    fn crash_while_resuming(&self, transfer: UnfinishedTransfer, at: u64) -> UnfinishedTransfer {
        self.appended.lock().expect("the log").crash_after = Some(at);
        let crashed = catch_unwind(AssertUnwindSafe(|| self.resume(transfer)));
        assert!(crashed.is_err(), "the resumed copy crashed");
        *self.appended.lock().expect("the log") = Appended::default();
        let mut unfinished = self.journals.collect();
        assert_eq!(unfinished.len(), 1, "the journal survives the second crash");
        unfinished.remove(0)
    }

    fn appended(&self) -> (Vec<u64>, u64) {
        let appended = self.appended.lock().expect("the log");
        (appended.offsets.clone(), appended.bytes)
    }
}

fn uris(paths: &[&Path]) -> Vec<String> {
    paths.iter().map(|path| file_uri(path)).collect()
}

/// The path of the staging `transfer` names.
fn staging_of(transfer: &UnfinishedTransfer) -> PathBuf {
    let uri = transfer.staging().expect("the interrupted item's staging");
    gio::File::for_uri(uri).path().expect("a local staging folder")
}

#[test]
fn a_resumed_copy_leaves_out_the_items_that_ended() {
    let scene = Scene::new();
    let first = scene.source("first.txt", 4096);
    let second = scene.source("second.txt", 4096);
    let third = scene.source("third.txt", 4096);
    let transfer = scene.crash(&[&first, &second, &third], ("third.txt", 0));
    let copied_first = scene.fixture.destination_folder.join("first.txt");
    let before = fs::metadata(&copied_first).expect("the first copy");

    assert_eq!(transfer.remaining(), uris(&[&third]));
    assert_eq!(transfer.item_count(), 3);
    assert!(
        staging_of(&transfer).is_dir(),
        "the crash left the third item's staging"
    );
    let (result, point) = scene.resume(transfer);

    assert_eq!(result.done, uris(&[&third]), "{result:?}");
    assert!(result.errors.is_empty(), "{result:?}");
    for source in [&first, &second, &third] {
        let copy = scene
            .fixture
            .destination_folder
            .join(source.file_name().expect("a name"));
        assert_eq!(
            fs::read(copy).expect("a copy"),
            fs::read(source).expect("an original")
        );
    }
    let after = fs::metadata(&copied_first).expect("the first copy");
    assert_eq!(
        before.modified().expect("a date"),
        after.modified().expect("a date"),
        "the items that ended are not copied again"
    );
    assert!(
        point.is_some_and(|point| point.was_adopted()),
        "the staging was taken over"
    );
    scene.fixture.assert_no_staging();
    assert!(
        scene.journals.collect().is_empty(),
        "the resumed run removed the journal"
    );
}

/// A folder the crash stopped in is copied again from its start as a new
/// one is: its small files several at a time, into the staging the
/// interrupted run made, and the items that ended are left out.
///
/// parity: XFER-001, XFER-002
#[test]
fn a_resumed_folder_copies_its_small_files_side_by_side() {
    let mut scene = Scene::new();
    let first = scene.source("first.txt", 4096);
    let folder = scene.fixture.source_folder.join("documents");
    fs::create_dir(&folder).expect("a folder");
    for index in 0..24 {
        fs::write(
            folder.join(format!("file-{index:02}")),
            random_bytes(1000 + index),
        )
        .expect("a file");
    }
    let transfer = scene.crash(&[&first, &folder], ("file-10", 0));
    assert_eq!(transfer.remaining(), uris(&[&folder]));
    assert!(
        staging_of(&transfer).is_dir(),
        "the crash left the folder's staging"
    );
    scene.copies.most.store(0, Ordering::SeqCst);
    scene.resumed_workers = Some(4);

    let (result, point) = scene.resume(transfer);

    assert_eq!(result.done, uris(&[&folder]), "{result:?}");
    assert!(result.errors.is_empty(), "{result:?}");
    let copied = scene.fixture.destination_folder.join("documents");
    assert_eq!(list(&copied), list(&folder));
    for name in list(&folder) {
        assert_eq!(
            fs::read(copied.join(&name)).expect("a copy"),
            fs::read(folder.join(&name)).expect("an original")
        );
    }
    let most = scene.copies.most.load(Ordering::SeqCst);
    assert!((2..=4).contains(&most), "{most} files were copied at once");
    assert!(
        point.is_some_and(|point| point.was_adopted()),
        "the staging was taken over"
    );
    scene.fixture.assert_no_staging();
    assert!(
        scene.journals.collect().is_empty(),
        "the resumed run removed the journal"
    );
}

#[test]
fn a_resumed_copy_continues_a_big_file_from_its_checkpoint() {
    let scene = Scene::new();
    let size = 32 * MIB;
    let video = scene.source("video.mkv", size);
    let transfer = scene.crash(&[&video], ("video.mkv", 20 * MIB));
    let partial = staging_of(&transfer).join("payload");
    assert!(fs::metadata(&partial).expect("the partial copy").len() >= 20 * MIB);

    let (result, point) = scene.resume(transfer);

    assert_eq!(result.done, uris(&[&video]), "{result:?}");
    let copy = scene.fixture.destination_folder.join("video.mkv");
    assert_eq!(
        fs::read(&copy).expect("the copy"),
        fs::read(&video).expect("the original")
    );
    let (offsets, bytes) = scene.appended();
    let checkpoint = 2 * CHECKPOINT_BYTES;
    assert_eq!(offsets, [checkpoint], "continued from the last checkpoint");
    assert_eq!(bytes, size - checkpoint, "the first half is not written again");
    assert!(point.is_some_and(|point| point.was_adopted()));
    scene.fixture.assert_no_staging();
}

#[test]
fn a_second_crash_while_continuing_keeps_the_checkpoint() {
    let scene = Scene::new();
    let video = scene.source("video.mkv", 32 * MIB);
    let transfer = scene.crash(&[&video], ("video.mkv", 20 * MIB));
    // Stopped again 4 MiB into the continued copy, before a new checkpoint.
    let transfer = scene.crash_while_resuming(transfer, 4 * MIB);

    let (result, _) = scene.resume(transfer);

    assert_eq!(result.done, uris(&[&video]), "{result:?}");
    let copy = scene.fixture.destination_folder.join("video.mkv");
    assert_eq!(
        fs::read(&copy).expect("the copy"),
        fs::read(&video).expect("the original")
    );
    assert_eq!(
        scene.appended().0,
        [2 * CHECKPOINT_BYTES],
        "continued from the first crash's checkpoint"
    );
    scene.fixture.assert_no_staging();
}

#[test]
fn a_resumed_copy_starts_over_when_the_original_changed() {
    let scene = Scene::new();
    let size = 32 * MIB;
    let video = scene.source("video.mkv", size);
    let transfer = scene.crash(&[&video], ("video.mkv", 20 * MIB));
    // Edited after the crash: the same size, other bytes, a new date.
    let edited = random_bytes(usize::try_from(size).expect("a size"));
    fs::write(&video, &edited).expect("edit the original");

    let (result, _) = scene.resume(transfer);

    assert_eq!(result.done, uris(&[&video]), "{result:?}");
    let copy = scene.fixture.destination_folder.join("video.mkv");
    assert_eq!(
        fs::read(&copy).expect("the copy"),
        edited,
        "a copy of the edited file"
    );
    assert!(
        scene.appended().0.is_empty(),
        "nothing was appended to the old partial copy"
    );
    scene.fixture.assert_no_staging();
}

#[test]
fn a_resumed_copy_starts_over_when_the_partial_copy_was_damaged() {
    let scene = Scene::new();
    let video = scene.source("video.mkv", 32 * MIB);
    let transfer = scene.crash(&[&video], ("video.mkv", 20 * MIB));
    let partial = staging_of(&transfer).join("payload");
    // One flipped bit in the block before the checkpoint.
    let mut bytes = fs::read(&partial).expect("the partial copy");
    let damaged = usize::try_from(2 * CHECKPOINT_BYTES - TAIL_BLOCK / 2).expect("an offset");
    bytes[damaged] ^= 0b0000_0100;
    fs::write(&partial, &bytes).expect("damage the partial copy");

    let (result, _) = scene.resume(transfer);

    assert_eq!(result.done, uris(&[&video]), "{result:?}");
    let copy = scene.fixture.destination_folder.join("video.mkv");
    assert_eq!(
        fs::read(&copy).expect("the copy"),
        fs::read(&video).expect("the original")
    );
    assert!(
        scene.appended().0.is_empty(),
        "the damaged copy was not continued"
    );
    scene.fixture.assert_no_staging();
}

#[test]
fn discard_staging_removes_only_the_staging_the_journal_owns() {
    let scene = Scene::new();
    let video = scene.source("video.mkv", 20 * MIB);
    let transfer = scene.crash(&[&video], ("video.mkv", 10 * MIB));
    let owned = staging_of(&transfer);
    let destination = &scene.fixture.destination_folder;
    let foreign = destination.join(format!(".winspace-transfer-{}.part", "b".repeat(32)));
    fs::create_dir(&foreign).expect("another run's staging");
    fs::write(foreign.join("payload"), b"not ours").expect("its payload");
    fs::write(destination.join("notes.txt"), b"the user's").expect("a file of the user's");

    assert!(transfer.can_discard());
    transfer.discard_staging().expect("the staging is discarded");

    assert!(!owned.exists(), "the journal's staging is removed");
    assert!(
        foreign.join("payload").is_file(),
        "staging the journal does not name is kept"
    );
    assert_eq!(
        fs::read(destination.join("notes.txt")).expect("the file"),
        b"the user's"
    );
    assert!(scene.journals.collect().is_empty(), "the journal is removed");
}

#[test]
fn discard_staging_keeps_a_folder_that_replaced_the_staging() {
    let scene = Scene::new();
    let video = scene.source("video.mkv", 20 * MIB);
    let transfer = scene.crash(&[&video], ("video.mkv", 10 * MIB));
    let owned = staging_of(&transfer);
    // Another folder took the staging's name after the crash. It is made
    // while the staging still exists, as the file system could otherwise
    // give it the inode number just freed.
    let aside = owned.with_extension("aside");
    fs::rename(&owned, &aside).expect("the staging moves aside");
    fs::create_dir(&owned).expect("another folder under its name");
    fs::remove_dir_all(&aside).expect("remove the staging");
    fs::write(owned.join("kept.txt"), b"kept").expect("a file in it");

    assert!(
        transfer.discard_staging().is_err(),
        "a folder the engine did not make is refused"
    );

    assert!(owned.join("kept.txt").is_file(), "nothing of it is removed");
}

/// The copy of a disk image with holes, stopped part way, is continued from
/// its checkpoint, inside a hole or after it, and keeps the holes still to
/// come.
///
/// parity: OPS-021
#[test]
fn a_resumed_copy_of_a_file_with_holes_keeps_them() {
    for stop_at in [20 * MIB, 60 * MIB] {
        let scene = Scene::new();
        let image = scene.fixture.source_folder.join("disk.img");
        let has_holes = super::holes::make_image(&image, 120 * MIB, &[0, 30, 58, 90]);
        if !has_holes || super::holes::clones(&scene.fixture.source_folder) {
            return;
        }
        let destination = scene.destination_uri();
        let sources = uris(&[&image]);
        let crashed = catch_unwind(AssertUnwindSafe(|| {
            let run = scene
                .journals
                .start(TransferMode::Copy, &destination, &sources)
                .expect("a journal");
            let mut engine = gio_engine()
                .with_journal(Some(run.journal()))
                .with_progress(move |progress| {
                    let written = progress.bytes.map_or(0, |bytes| bytes.file_written);
                    assert!(written < stop_at, "simulated crash");
                });
            let operation = Operation::Copy {
                destination_folder: &destination,
                policy: ConflictPolicy::Skip,
            };
            let _ = engine.run(operation, &sources, &scene.fixture.cancel);
        }));
        assert!(crashed.is_err(), "the copy crashed");
        let transfer = scene.journals.collect().remove(0);
        let (result, _) = scene.resume(transfer);

        assert!(result.errors.is_empty(), "{result:?}");
        let copy = scene.fixture.destination_folder.join("disk.img");
        super::holes::assert_same_with_holes(&image, &copy);
        let (offsets, _) = scene.appended();
        assert_eq!(offsets.len(), 1, "continued, not copied again: {offsets:?}");
        assert!(offsets[0] >= TAIL_BLOCK && offsets[0] <= stop_at, "{offsets:?}");
        scene.fixture.assert_no_staging();
    }
}
