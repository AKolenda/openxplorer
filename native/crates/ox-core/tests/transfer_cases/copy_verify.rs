// SPDX-License-Identifier: AGPL-3.0-only
//! "Verify copied files" and "Copy speed limit" over the production GIO
//! adapter, on temporary local files: a copy that does not match its
//! original is never published, and Cancel stops a copy while it is
//! checked or held to the limit. Faults are injected by a wrapper around
//! the adapter that damages what a streamed copy writes.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use ox_core::gio_node::GioNode;
use ox_core::transfer::{
    Cancellation, ConflictPolicy, CopyOptions, CopyVerify, FilesystemInfo, ItemIdentity, Node, NodeInfo,
    NodeKind, ReadStream, TransferEngine, TransferError, WriteGuard, WriteStream,
};

use crate::transfer_support::*;

/// What the wrapper does wrong.
#[derive(Debug, Clone)]
enum Fault {
    /// The byte at this offset of every streamed copy is written with one
    /// bit flipped, as a failing drive or cable might.
    FlipBit(u64),
    /// Every streamed copy ends at this offset, as a write the drive
    /// lost would.
    EndAt(u64),
    /// The user cancels as the copy is about to be read back.
    CancelOnReadBack(Cancellation),
}

/// The production adapter, with `fault` in what it writes.
#[derive(Debug, Clone)]
struct Faulty {
    inner: GioNode,
    fault: Fault,
}

impl Faulty {
    fn wrap(&self, node: &dyn Node) -> Box<dyn Node> {
        Box::new(Faulty {
            inner: GioNode::new(&node.uri()),
            fault: self.fault.clone(),
        })
    }
}

/// A streamed copy with a fault in it.
struct FaultyWriter {
    inner: Box<dyn WriteStream>,
    written: u64,
    /// The offset to flip, or where the copy ends.
    fault: WriterFault,
}

#[derive(Debug, Clone, Copy)]
enum WriterFault {
    FlipBit(u64),
    EndAt(u64),
}

impl Write for FaultyWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let start = self.written;
        let mut block = buffer.to_vec();
        match self.fault {
            WriterFault::FlipBit(at) => {
                if let Some(index) = at
                    .checked_sub(start)
                    .and_then(|index| usize::try_from(index).ok())
                {
                    if let Some(byte) = block.get_mut(index) {
                        *byte ^= 0b0001_0000;
                    }
                }
            }
            WriterFault::EndAt(end) => {
                let kept = end.saturating_sub(start).min(block.len() as u64);
                block.truncate(usize::try_from(kept).expect("a block"));
            }
        }
        self.inner.write_all(&block)?;
        self.written += buffer.len() as u64;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl WriteStream for FaultyWriter {
    fn finish(self: Box<Self>) -> Result<(), TransferError> {
        self.inner.finish()
    }
}

impl Node for Faulty {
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
        self.inner.copy_file(target, cancel, progress)
    }
    fn read_stream(&self, cancel: &Cancellation) -> Result<ReadStream, TransferError> {
        self.inner.read_stream(cancel)
    }
    fn create_stream(&self, cancel: &Cancellation) -> Result<Box<dyn WriteStream>, TransferError> {
        let inner = self.inner.create_stream(cancel)?;
        let fault = match self.fault {
            Fault::FlipBit(at) => WriterFault::FlipBit(at),
            Fault::EndAt(end) => WriterFault::EndAt(end),
            Fault::CancelOnReadBack(_) => WriterFault::EndAt(u64::MAX),
        };
        Ok(Box::new(FaultyWriter {
            inner,
            written: 0,
            fault,
        }))
    }
    fn copy_metadata_to(&self, target: &dyn Node, cancel: &Cancellation) -> Result<bool, TransferError> {
        self.inner.copy_metadata_to(target, cancel)
    }
    fn drop_cached_pages(&self, cancel: &Cancellation) -> Result<(), TransferError> {
        if let Fault::CancelOnReadBack(user) = &self.fault {
            user.cancel();
        }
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

/// An engine over the production adapter copying with `options`, with
/// `fault` in every streamed copy it writes.
fn engine(options: CopyOptions, fault: Option<Fault>) -> TransferEngine {
    let engine = match fault {
        None => gio_engine(),
        Some(fault) => TransferEngine::new(Arc::new(move |uri: &str| {
            Ok(Box::new(Faulty {
                inner: GioNode::new(uri),
                fault: fault.clone(),
            }) as Box<dyn Node>)
        })),
    };
    engine.with_copy_options(options)
}

fn options(verify: CopyVerify, speed_limit_mib: u32) -> CopyOptions {
    CopyOptions {
        verify,
        speed_limit_mib,
    }
}

/// A fixture with a 600 KiB source file of random bytes, more than two
/// blocks of a streamed copy.
fn fixture_with_source() -> (Fixture, PathBuf, Vec<u8>) {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("photo.raw");
    let bytes = random_bytes(600 * 1024);
    fs::write(&source, &bytes).expect("write the source");
    (fixture, source, bytes)
}

#[test]
fn a_full_check_publishes_an_exact_copy_with_the_originals_mode_and_date() {
    let (fixture, source, bytes) = fixture_with_source();
    set_mode(&source, 0o640);
    let modified = SystemTime::now() - Duration::from_secs(3 * 24 * 3600);
    fs::File::options()
        .write(true)
        .open(&source)
        .and_then(|file| file.set_modified(modified))
        .expect("date the source");

    let result = fixture.run(
        &mut engine(options(CopyVerify::Full, 10), None),
        &[&source],
        Request::Copy(ConflictPolicy::Skip),
    );

    assert!(result.errors.is_empty(), "{result:?}");
    let copy = fixture.destination_folder.join("photo.raw");
    assert_eq!(fs::read(&copy).expect("the copy"), bytes);
    assert_eq!(mode_of(&copy), 0o640);
    let copied = fs::metadata(&copy)
        .and_then(|metadata| metadata.modified())
        .expect("date");
    let difference = copied
        .duration_since(modified)
        .or_else(|_| modified.duration_since(copied))
        .expect("comparable");
    assert!(difference <= Duration::from_secs(2), "{difference:?}");
    fixture.assert_no_staging();
}

#[test]
fn a_full_check_finds_a_flipped_bit_and_publishes_nothing() {
    let (fixture, source, bytes) = fixture_with_source();

    let result = fixture.run(
        &mut engine(options(CopyVerify::Full, 0), Some(Fault::FlipBit(300_000))),
        &[&source],
        Request::Copy(ConflictPolicy::Skip),
    );

    assert!(result.done.is_empty(), "{result:?}");
    assert_eq!(result.errors.len(), 1, "{result:?}");
    assert!(
        result.errors[0].contains("does not match the original"),
        "{result:?}"
    );
    assert!(
        list(&fixture.destination_folder).is_empty(),
        "nothing published, no staging"
    );
    assert_eq!(
        fs::read(&source).expect("the source"),
        bytes,
        "the source is kept"
    );
}

#[test]
fn a_quick_check_refuses_a_copy_of_another_size() {
    let (fixture, source, bytes) = fixture_with_source();
    let short = bytes.len() as u64 - 1;

    let result = fixture.run(
        &mut engine(options(CopyVerify::Quick, 0), Some(Fault::EndAt(short))),
        &[&source],
        Request::Copy(ConflictPolicy::Skip),
    );

    assert!(result.done.is_empty(), "{result:?}");
    assert_eq!(result.errors.len(), 1, "{result:?}");
    assert!(
        result.errors[0].contains("bytes, but the original is"),
        "{result:?}"
    );
    assert!(
        list(&fixture.destination_folder).is_empty(),
        "nothing published, no staging"
    );
}

#[test]
fn cancel_while_a_copy_is_checked_publishes_nothing() {
    let (fixture, source, _) = fixture_with_source();
    let fault = Fault::CancelOnReadBack(fixture.cancel.clone());

    let result = fixture.run(
        &mut engine(options(CopyVerify::Full, 0), Some(fault)),
        &[&source],
        Request::Copy(ConflictPolicy::Skip),
    );

    assert!(result.cancelled, "{result:?}");
    assert!(result.done.is_empty(), "{result:?}");
    assert!(
        list(&fixture.destination_folder).is_empty(),
        "nothing published, no staging"
    );
}

#[test]
fn cancel_stops_a_copy_held_to_the_speed_limit_at_once() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("video.mkv");
    fs::write(&source, random_bytes(8 * 1024 * 1024)).expect("write the source");
    let cancel = fixture.cancel.clone();
    let started = Instant::now();

    let result = std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            cancel.cancel();
        });
        // At 1 MB/s the copy would take eight seconds.
        fixture.run(
            &mut engine(options(CopyVerify::Off, 1), None),
            &[&source],
            Request::Copy(ConflictPolicy::Skip),
        )
    });

    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    assert!(result.cancelled, "{result:?}");
    assert!(
        list(&fixture.destination_folder).is_empty(),
        "nothing published, no staging"
    );
}
