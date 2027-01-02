// SPDX-License-Identifier: AGPL-3.0-only
//! TAR archives, plain or compressed with gzip, bzip2, XZ or Zstandard
//! (ARC-022, ARC-024), read into the same member records as a ZIP so that
//! browsing, previewing and extracting apply exactly the ZIP rules: unsafe
//! names, links, special files and the size limits are refused the same
//! way.
//!
//! A TAR has no directory, so opening one reads every header once, which
//! decompresses the whole archive. Reading a member then decompresses up
//! to it; going back starts again from the beginning. Extraction reads
//! every member, so an archive that fits in memory unpacked is kept there
//! as its headers are read; a larger one is decompressed once more. A
//! plain TAR's data is passed over by seeking.

mod header;
mod xz;
mod zstd;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use super::source::{holds_more_than_zeros, ArchiveStream};
use super::zip::{CompressionMethod, DosDateTime, ZipMember};
use super::ArchiveError;
use crate::transfer::Cancellation;
pub(crate) use header::TarOwner;
use header::{
    is_end, only_describe_the_archive, parse, pax_record, pax_records, HeaderKind, PaxRecords, BLOCK,
};

/// The most bytes of a GNU long name or pax record set.
const MAX_METADATA_BYTES: u64 = 1024 * 1024;
/// ARC-005: the most bytes of member names kept, as many as the largest
/// ZIP directory the viewer reads holds. A compressed TAR of long names
/// is tiny, but every name is kept while it is browsed.
const MAX_NAME_BYTES: usize = 32 * 1024 * 1024;
/// The most bytes of pax records kept for an edited archive.
const MAX_KEPT_RECORDS: usize = 64 * 1024 * 1024;
/// The Unix file type bits of a regular file and a folder, as a ZIP
/// records them.
const REGULAR_FILE: u32 = 0o100_000;
const DIRECTORY: u32 = 0o040_000;
const SYMBOLIC_LINK: u32 = 0o120_000;

/// The most decompressed bytes after a TAR's end that are read to reach the
/// checksum of the stream. They are no member's, so no limit of an extraction
/// counts them: padding, a few MiB at the most, or in a crafted archive
/// anything.
const MAX_TRAILER: u64 = 256 * 1024 * 1024;

/// The first byte of every gzip member, and of every bzip2 stream.
const GZIP_FIRST_BYTE: u8 = 0x1f;
const BZIP2_FIRST_BYTE: u8 = b'B';

/// How the TAR stream is compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TarCompression {
    None,
    Gzip,
    Bzip2,
    Xz,
    Zstd,
}

impl TarCompression {
    /// The compression the first bytes of a file announce, or `None` when
    /// they are not a TAR this reader knows.
    pub(crate) fn detect(start: &[u8]) -> Option<Self> {
        if start.starts_with(&[0x1f, 0x8b]) {
            Some(Self::Gzip)
        } else if start.starts_with(b"BZh") {
            Some(Self::Bzip2)
        } else if start.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0]) {
            Some(Self::Xz)
        } else if start.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
            Some(Self::Zstd)
        } else if start.get(257..262) == Some(b"ustar".as_slice()) {
            Some(Self::None)
        } else {
            None
        }
    }
}

/// The archive's bytes, shared by the decoders read from it in turn. Every
/// read looks for a Cancel: a decoder may go through any number of empty
/// members or frames of its format before it gives a byte back.
#[derive(Clone)]
struct SharedStream(Rc<RefCell<Box<dyn ArchiveStream>>>, Cancellation);

impl Read for SharedStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // Not `Interrupted`, after which a reader tries again.
        self.1.check().map_err(io::Error::other)?;
        self.0.borrow_mut().read(buffer)
    }
}

impl Seek for SharedStream {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.borrow_mut().seek(to)
    }
}

impl SharedStream {
    /// How many bytes the archive has.
    fn length(&self) -> io::Result<u64> {
        let mut stream = self.0.borrow_mut();
        let position = stream.stream_position()?;
        let end = stream.seek(SeekFrom::End(0))?;
        stream.seek(SeekFrom::Start(position))?;
        Ok(end)
    }

    /// Whether only zeros, which pad a file, are left. The position stays
    /// where it is unless so.
    fn has_only_zeros_left(&self) -> io::Result<bool> {
        let mut stream = self.0.borrow_mut();
        let position = stream.stream_position()?;
        let mut buffer = [0; 4096];
        loop {
            self.1.check().map_err(io::Error::other)?;
            let count = stream.read(&mut buffer)?;
            if count == 0 {
                return Ok(true);
            }
            if buffer[..count].iter().any(|&byte| byte != 0) {
                stream.seek(SeekFrom::Start(position))?;
                return Ok(false);
            }
        }
    }

    /// Whether every byte has been read.
    fn is_at_end(&self) -> io::Result<bool> {
        let mut stream = self.0.borrow_mut();
        let position = stream.stream_position()?;
        let end = stream.seek(SeekFrom::End(0))?;
        stream.seek(SeekFrom::Start(position))?;
        Ok(position >= end)
    }
}

/// A gzip or bzip2 stream of one part or more, as `pigz`, `pbzip2` or files
/// joined together make it: gzip's members, or whole bzip2 streams. What
/// follows the last part and is no other one, such as the padding of a
/// tape, is passed over, as `gzip` and `bzip2` do.
struct JoinedParts<D> {
    part: Option<D>,
    /// Whether what follows the last part is more than zeros.
    has_more: Rc<Cell<bool>>,
    /// What every part starts with.
    first_byte: u8,
    start: fn(BufReader<SharedStream>) -> D,
    into_rest: fn(D) -> BufReader<SharedStream>,
}

impl<D> JoinedParts<D> {
    fn new(
        source: SharedStream,
        has_more: &Rc<Cell<bool>>,
        first_byte: u8,
        start: fn(BufReader<SharedStream>) -> D,
        into_rest: fn(D) -> BufReader<SharedStream>,
    ) -> Self {
        Self {
            part: Some(start(BufReader::new(source))),
            has_more: Rc::clone(has_more),
            first_byte,
            start,
            into_rest,
        }
    }
}

impl<D: Read> Read for JoinedParts<D> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while let Some(part) = &mut self.part {
            // The part's checksum is checked as it ends.
            let count = part.read(buffer)?;
            if count > 0 || buffer.is_empty() {
                return Ok(count);
            }
            if let Some(ended) = self.part.take() {
                let mut rest = (self.into_rest)(ended);
                if rest.fill_buf()?.first() == Some(&self.first_byte) {
                    self.part = Some((self.start)(rest));
                } else if holds_more_than_zeros(rest, u64::MAX)? {
                    self.has_more.set(true);
                }
            }
        }
        Ok(0)
    }
}

/// A Zstandard stream of one frame or more, as `pzstd` writes it or as
/// `.zst` files joined together make it; skippable frames are passed over.
struct ZstdFrames {
    source: SharedStream,
    frame: Option<ruzstd::decoding::StreamingDecoder<ZstdSource, ruzstd::decoding::FrameDecoder>>,
    /// The hash of what the frame gave so far.
    hash: zstd::XxHash64,
    /// A frame was read whole.
    has_ended_one: bool,
}

/// Replays the checked header so a mutable source cannot substitute an
/// unchecked window descriptor when the decoder initializes.
type ZstdSource = io::Chain<io::Cursor<Vec<u8>>, SharedStream>;

impl Read for ZstdFrames {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};

        loop {
            if let Some(frame) = &mut self.frame {
                let count = frame.read(buffer)?;
                if count > 0 || buffer.is_empty() {
                    self.hash.update(&buffer[..count]);
                    return Ok(count);
                }
                // The decoder reads the frame's checksum, but compares it
                // with nothing.
                let recorded = frame.decoder.get_checksum_from_data();
                let computed = std::mem::take(&mut self.hash).finish_low();
                if recorded.is_some_and(|recorded| recorded != computed) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "a Zstandard frame has a wrong checksum",
                    ));
                }
                self.frame = None;
                self.has_ended_one = true;
            }
            if self.source.is_at_end()? || (self.has_ended_one && self.source.has_only_zeros_left()?) {
                return Ok(0);
            }
            // Check before constructing a fresh decoder for every frame:
            // the dependency's first-frame path does not bound its window.
            let header = zstd::checked_header(self.source.0.borrow_mut().as_mut())?;
            let source = io::Cursor::new(header).chain(self.source.clone());
            match ruzstd::decoding::StreamingDecoder::new(source) {
                Ok(frame) => self.frame = Some(frame),
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                    length,
                    ..
                })) => {
                    self.source
                        .0
                        .borrow_mut()
                        .seek(SeekFrom::Current(i64::from(length)))?;
                }
                Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error.to_string())),
            }
        }
    }
}

/// The pax records this reader does not use and an edited archive keeps, read
/// only with an archive's contents.
#[derive(Default)]
struct KeptRecords {
    is_wanted: bool,
    /// Those of members, by index.
    of_members: HashMap<usize, Vec<u8>>,
    of_archive: Vec<u8>,
    bytes: usize,
    /// Some could not be kept: too many of them, or some that speak of every
    /// member at once.
    are_lost: bool,
}

impl KeptRecords {
    /// Whether there is room for `count` more bytes.
    fn takes(&mut self, count: usize) -> bool {
        self.bytes += count;
        self.are_lost |= self.bytes > MAX_KEPT_RECORDS;
        !self.are_lost
    }

    /// Keeps `records`, those of the whole archive.
    fn keep_of_archive(&mut self, records: &[u8]) {
        self.are_lost |= !only_describe_the_archive(records);
        if self.takes(records.len()) {
            self.of_archive.extend_from_slice(records);
        }
    }

    /// Keeps what `records` say of the member at `index`, whose header may
    /// hold a date so many seconds `before_epoch`.
    fn keep_of_member(&mut self, index: usize, records: Option<PaxRecords>, before_epoch: Option<u64>) {
        if !self.is_wanted {
            return;
        }
        let mut others = records.map_or_else(Vec::new, |records| records.others);
        if let Some(seconds) = before_epoch.filter(|_| others.is_empty()) {
            others = pax_record("mtime", &format!("-{seconds}"));
        }
        if !others.is_empty() && self.takes(others.len()) {
            self.of_members.insert(index, others);
        }
    }
}

/// An open TAR archive.
pub(crate) struct TarArchive {
    source: SharedStream,
    compression: TarCompression,
    members: Vec<ZipMember>,
    /// The targets of the members that are symbolic links, by index;
    /// hard links, devices and FIFOs have none and are never extracted.
    link_targets: HashMap<usize, String>,
    /// Where each member's data starts in the decompressed stream.
    data_offsets: Vec<u64>,
    /// Each member's modification time as its header records it, in
    /// seconds since the Unix epoch, which an edited archive keeps.
    modified_seconds: Vec<u64>,
    /// Some member is a pax sparse file, whose stored data is not the
    /// file itself, so an edited archive could not keep it.
    has_sparse_members: bool,
    /// Something but zeros was read behind the TAR's end, or behind the
    /// compressed stream.
    has_data_behind: bool,
    has_more: Rc<Cell<bool>>,
    /// The pax records an edited archive keeps.
    records: Box<KeptRecords>,
    /// Who owns each member, which an edited archive keeps.
    owners: Vec<TarOwner>,
    /// The whole decompressed stream up to its end blocks, when it was
    /// kept ([`Self::open_keeping`]).
    kept: Option<Arc<Vec<u8>>>,
    /// The length of the file of a plain TAR, whose data is passed over by
    /// seeking.
    file_length: Option<u64>,
    /// The decompressed stream and how far it has been read.
    reader: Box<dyn Read>,
    position: u64,
    cancel: Cancellation,
}

/// A decoder that keeps what it decodes, up to a limit, so that reading
/// the members after the headers need not decode everything again.
struct Keeping {
    decoder: Box<dyn Read>,
    kept: Rc<RefCell<Option<Vec<u8>>>>,
    limit: usize,
}

impl Read for Keeping {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.decoder.read(buffer)?;
        let mut kept = self.kept.borrow_mut();
        if let Some(bytes) = kept.as_mut() {
            if bytes.len() + count > self.limit {
                *kept = None;
            } else {
                bytes.extend_from_slice(&buffer[..count]);
            }
        }
        Ok(count)
    }
}

/// The stream [`Keeping`] kept, read from its start.
struct KeptStream {
    bytes: Arc<Vec<u8>>,
    position: usize,
}

impl Read for KeptStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = (&self.bytes[self.position..]).read(buffer)?;
        self.position += count;
        Ok(count)
    }
}

impl std::fmt::Debug for TarArchive {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TarArchive")
            .field("compression", &self.compression)
            .field("members", &self.members.len())
            .finish_non_exhaustive()
    }
}

impl TarArchive {
    /// Reads every header of the archive in `source`.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::DamagedArchive`] for a stream that is not a TAR,
    /// [`ArchiveError::TooManyMembers`], [`ArchiveError::TarNamesTooLarge`],
    /// [`ArchiveError::DecoderMemoryLimit`],
    /// the source's read error or [`ArchiveError::Cancelled`].
    pub(crate) fn open(
        source: Box<dyn ArchiveStream>,
        compression: TarCompression,
        max_members: usize,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        Self::open_with(source, compression, max_members, (None, false), cancel)
    }

    /// [`Self::open`] for an archive in a file, whose data is passed over
    /// by seeking where it is not compressed. The decompressed stream is
    /// kept in memory when it takes at most `limit` bytes, for a caller
    /// that goes on to read every member: reading the headers decompresses
    /// the whole archive, and the members would decompress it once more.
    ///
    /// With a limit, even 0, a compressed stream is read to its end, where
    /// its last checksum is: damaged data can still unpack to a whole TAR,
    /// with wrong contents. Without one, for a listing, a damaged archive
    /// still shows what its headers name.
    ///
    /// # Errors
    ///
    /// As [`Self::open`].
    pub(crate) fn open_keeping(
        source: Box<dyn ArchiveStream>,
        compression: TarCompression,
        max_members: usize,
        limit: Option<usize>,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        let seeks = compression == TarCompression::None;
        Self::open_with(source, compression, max_members, (limit, seeks), cancel)
    }

    /// [`Self::open`], keeping up to `limit` decompressed bytes and
    /// checking the stream's end with one, and passing over data by seeking when `seeks`.
    fn open_with(
        source: Box<dyn ArchiveStream>,
        compression: TarCompression,
        max_members: usize,
        (limit, seeks): (Option<usize>, bool),
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        let source = SharedStream(Rc::new(RefCell::new(source)), cancel.clone());
        let checks_end = limit.is_some()
            && matches!(
                compression,
                TarCompression::Gzip | TarCompression::Bzip2 | TarCompression::Xz | TarCompression::Zstd
            );
        let limit_given = limit.is_some();
        let limit = limit.unwrap_or(0);
        let has_more = Rc::default();
        let mut reader = decoder(&source, compression, &has_more)?;
        // A plain TAR is read again from its file.
        let keeps = limit > 0 && compression != TarCompression::None;
        let kept = Rc::new(RefCell::new(keeps.then(Vec::new)));
        if keeps {
            reader = Box::new(Keeping {
                decoder: reader,
                kept: Rc::clone(&kept),
                limit,
            });
        }
        let mut archive = Self {
            compression,
            members: Vec::new(),
            link_targets: HashMap::new(),
            data_offsets: Vec::new(),
            modified_seconds: Vec::new(),
            has_sparse_members: false,
            has_data_behind: false,
            has_more,
            records: Box::new(KeptRecords {
                is_wanted: limit_given,
                ..KeptRecords::default()
            }),
            owners: Vec::new(),
            kept: None,
            file_length: if seeks { Some(source.length()?) } else { None },
            source,
            reader,
            position: 0,
            cancel: cancel.clone(),
        };
        archive.read_headers(max_members)?;
        archive.share_compressed_size()?;
        // Taken first, so that what follows the TAR is not kept.
        let bytes = kept.borrow_mut().take();
        if checks_end {
            archive.read_to_end_within(MAX_TRAILER)?;
        }
        if let Some(bytes) = bytes {
            archive.kept = Some(Arc::new(bytes));
            archive.restart()?;
        }
        Ok(archive)
    }

    /// Every member, in archive order.
    pub(crate) fn members(&self) -> &[ZipMember] {
        &self.members
    }

    /// Takes no member's permissions for recorded: what wrote this TAR made
    /// them up (ARC-018).
    pub(crate) fn forget_permissions(&mut self) {
        for member in &mut self.members {
            member.external_attributes &= !(0o7777 << 16);
        }
    }

    /// The targets of the symbolic links among the members, by index.
    pub(crate) fn link_targets(&self) -> &HashMap<usize, String> {
        &self.link_targets
    }

    /// Who owns the member at `index`.
    pub(crate) fn owner(&self, index: usize) -> Option<&TarOwner> {
        self.owners.get(index)
    }

    /// Whether some member is a pax sparse file.
    pub(crate) fn has_sparse_members(&self) -> bool {
        self.has_sparse_members
    }

    /// Whether the archive holds pax records an edited one could not keep.
    pub(crate) fn has_lost_records(&self) -> bool {
        self.records.are_lost
    }

    /// The pax records of the member at `index` this reader does not use.
    pub(crate) fn other_records(&self, index: usize) -> &[u8] {
        self.records.of_members.get(&index).map_or(&[], Vec::as_slice)
    }

    /// The pax records that tell about the whole archive.
    pub(crate) fn archive_records(&self) -> &[u8] {
        &self.records.of_archive
    }

    /// How the archive is compressed.
    pub(crate) fn compression(&self) -> TarCompression {
        self.compression
    }

    /// The modification time the header of the member at `index` records,
    /// in seconds since the Unix epoch, without the MS-DOS rounding of
    /// [`ZipMember::modified`].
    pub(crate) fn modified_seconds(&self, index: usize) -> u64 {
        self.modified_seconds.get(index).copied().unwrap_or(0)
    }

    /// Starts reading the data of the member at `index`.
    ///
    /// # Errors
    ///
    /// A damaged stream, the source's read error or
    /// [`ArchiveError::Cancelled`].
    pub(crate) fn open_member(&mut self, index: usize) -> Result<TarMemberReader<'_>, ArchiveError> {
        let start = self.data_offsets[index];
        if start < self.position {
            self.restart()?;
        }
        let gap = start - self.position;
        self.skip(gap)?;
        let remaining = self.members[index].size;
        Ok(TarMemberReader {
            archive: self,
            remaining,
        })
    }

    /// The kept stream and where in it the data of the member at `index`
    /// is, when the stream was kept ([`Self::open_keeping`]).
    pub(crate) fn kept_data(&self, index: usize) -> Option<(Arc<Vec<u8>>, Range<usize>)> {
        let bytes = self.kept.as_ref()?;
        let start = usize::try_from(*self.data_offsets.get(index)?).ok()?;
        let end = start.checked_add(usize::try_from(self.members.get(index)?.size).ok()?)?;
        (end <= bytes.len()).then(|| (Arc::clone(bytes), start..end))
    }

    /// Reads the stream again from its first byte.
    fn restart(&mut self) -> Result<(), ArchiveError> {
        if let Some(bytes) = &self.kept {
            self.reader = Box::new(KeptStream {
                bytes: Arc::clone(bytes),
                position: 0,
            });
            self.position = 0;
            return Ok(());
        }
        self.source.0.borrow_mut().seek(SeekFrom::Start(0))?;
        self.reader = decoder(&self.source, self.compression, &self.has_more)?;
        self.position = 0;
        Ok(())
    }

    /// ARC-017: gives each file of a compressed TAR its share of the
    /// archive's compressed size, as its compressed size. A TAR is
    /// compressed as one stream, so this is what a member costs to store,
    /// and the ratio limits then refuse a TAR that unpacks to far more
    /// than it takes, as they refuse such a ZIP member.
    fn share_compressed_size(&mut self) -> Result<(), ArchiveError> {
        if self.compression == TarCompression::None {
            return Ok(());
        }
        let packed = self.source.length()?;
        self.share_packed_size(packed);
        Ok(())
    }

    /// Gives each file its share of `packed` bytes, the size of the
    /// archive the TAR stream was unpacked from, as its compressed size
    /// (ARC-017): a compressed TAR's, or a RAR's that a program converted
    /// into this TAR.
    pub(crate) fn share_packed_size(&mut self, packed: u64) {
        let unpacked = self.position.max(1);
        for member in &mut self.members {
            let share = (u128::from(member.size) * u128::from(packed)).div_ceil(u128::from(unpacked));
            member.compressed_size = u64::try_from(share).unwrap_or(u64::MAX);
        }
    }

    /// Reads the stream after the end blocks to its end, so that a source
    /// that says only at its end whether it was whole (a program
    /// converting another archive into this TAR) has said so.
    ///
    /// # Errors
    ///
    /// The source's error at its end, or [`ArchiveError::Cancelled`].
    pub(crate) fn read_to_end(&mut self) -> Result<(), ArchiveError> {
        self.read_to_end_within(u64::MAX)
    }

    /// [`Self::read_to_end`], giving up after `most` more bytes.
    ///
    /// # Errors
    ///
    /// As [`Self::read_to_end`], and [`ArchiveError::ArchiveTooLarge`].
    fn read_to_end_within(&mut self, most: u64) -> Result<(), ArchiveError> {
        let end = self.position.saturating_add(most);
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            self.cancel.check()?;
            let read = self
                .reader
                .read(&mut buffer)
                .map_err(|error| damaged(error).unless_cancelled(&self.cancel))?;
            if read == 0 {
                return Ok(());
            }
            self.has_data_behind |= buffer[..read].iter().any(|&byte| byte != 0);
            self.position += read as u64;
            if self.position > end {
                return Err(ArchiveError::ArchiveTooLarge);
            }
        }
    }

    /// Whether anything but zeros follows the TAR in its stream, such as a
    /// second TAR joined to it, or that stream in its file.
    ///
    /// # Errors
    ///
    /// The source's error, or [`ArchiveError::Cancelled`].
    pub(crate) fn holds_other_data(&mut self) -> Result<bool, ArchiveError> {
        // What is left when the end was not looked at yet.
        self.has_data_behind |= holds_more_than_zeros(&mut self.reader, u64::MAX)
            .map_err(|error| damaged(error).unless_cancelled(&self.cancel))?;
        self.restart()?;
        Ok(self.has_data_behind || self.has_more.get())
    }

    /// The cancellation the archive was opened with.
    pub(crate) fn cancellation(&self) -> &Cancellation {
        &self.cancel
    }

    /// Reads every header, recording the members and where their data is.
    fn read_headers(&mut self, max_members: usize) -> Result<(), ArchiveError> {
        let mut long_name: Option<String> = None;
        let mut long_link: Option<String> = None;
        let mut pax_size: Option<u64> = None;
        let mut pax_owner: Option<PaxRecords> = None;
        let mut name_bytes = 0usize;
        loop {
            self.cancel.check()?;
            let mut block = [0u8; BLOCK];
            // A stream that ends before the end block was cut short, and
            // members after the cut would be silently missing.
            if !self.read_block(&mut block)? {
                return Err(ArchiveError::DamagedArchive);
            }
            if is_end(&block) {
                break;
            }
            let header = parse(&block).map_err(|_| ArchiveError::DamagedArchive)?;
            let metadata_blocks = padded(header.size)?;
            match header.kind {
                HeaderKind::LongName | HeaderKind::Pax => {
                    if header.size > MAX_METADATA_BYTES {
                        return Err(ArchiveError::DamagedArchive);
                    }
                    let data = self.read_data(metadata_blocks, header.size)?;
                    if header.kind == HeaderKind::LongName {
                        long_name = Some(header::text(&data));
                    } else {
                        let records = pax_records(&data);
                        long_name = records.path.clone().or(long_name);
                        long_link = records.link.clone().or(long_link);
                        pax_size = records.size;
                        self.has_sparse_members |= records.is_sparse;
                        pax_owner = Some(records);
                    }
                    continue;
                }
                HeaderKind::LongLink => {
                    if header.size > MAX_METADATA_BYTES {
                        return Err(ArchiveError::DamagedArchive);
                    }
                    let data = self.read_data(metadata_blocks, header.size)?;
                    long_link = Some(header::text(&data));
                    continue;
                }
                HeaderKind::GlobalPax => {
                    if self.records.is_wanted && header.size <= MAX_METADATA_BYTES {
                        let data = self.read_data(metadata_blocks, header.size)?;
                        self.records.keep_of_archive(&data);
                    } else {
                        self.records.are_lost = true;
                        self.skip(metadata_blocks)?;
                    }
                    continue;
                }
                HeaderKind::File | HeaderKind::Folder | HeaderKind::SymbolicLink | HeaderKind::Special => {}
            }
            let size = pax_size.take().unwrap_or(header.size);
            let records = pax_owner.take();
            let owner = match &records {
                Some(records) => records.owning(header.owner.clone()),
                None => header.owner.clone(),
            };
            let name = long_name.take().unwrap_or(header.name);
            let link = long_link.take().unwrap_or(header.link);
            if let Some(member) = member(&name, header.kind, header.mode, size, header.modified) {
                if self.members.len() >= max_members {
                    return Err(ArchiveError::TooManyMembers);
                }
                // ARC-005: link targets are kept too, so they count with
                // the names.
                let kept_link = (header.kind == HeaderKind::SymbolicLink).then_some(link);
                let link_bytes = kept_link.as_ref().map_or(0, String::len);
                name_bytes = name_bytes
                    .saturating_add(member.name.len())
                    .saturating_add(link_bytes)
                    .saturating_add(owner.uname.len() + owner.gname.len());
                if name_bytes > MAX_NAME_BYTES {
                    return Err(ArchiveError::TarNamesTooLarge);
                }
                if let Some(target) = kept_link {
                    self.link_targets.insert(self.members.len(), target);
                }
                self.records
                    .keep_of_member(self.members.len(), records, header.before_epoch);
                self.members.push(member);
                self.data_offsets.push(self.position);
                self.modified_seconds.push(header.modified);
                self.owners.push(owner);
            }
            self.skip(padded(size)?)?;
        }
        Ok(())
    }

    /// Reads one block; false at the end of the stream.
    fn read_block(&mut self, block: &mut [u8; BLOCK]) -> Result<bool, ArchiveError> {
        let mut filled = 0;
        while filled < BLOCK {
            let count = self.reader.read(&mut block[filled..]).map_err(damaged)?;
            if count == 0 {
                return if filled == 0 {
                    Ok(false)
                } else {
                    Err(ArchiveError::DamagedArchive)
                };
            }
            filled += count;
        }
        self.position += BLOCK as u64;
        Ok(true)
    }

    /// Reads `padded` bytes of metadata and keeps the first `size`.
    fn read_data(&mut self, padded: u64, size: u64) -> Result<Vec<u8>, ArchiveError> {
        let mut data = vec![0u8; usize::try_from(padded).map_err(|_| ArchiveError::DamagedArchive)?];
        self.reader.read_exact(&mut data).map_err(damaged)?;
        self.position += padded;
        data.truncate(usize::try_from(size).unwrap_or(data.len()));
        Ok(data)
    }

    /// Skips `count` bytes of the decompressed stream.
    fn skip(&mut self, count: u64) -> Result<(), ArchiveError> {
        if let Some(length) = self.file_length.filter(|_| count > 0) {
            self.cancel.check()?;
            let end = self.position.checked_add(count);
            // An archive that ends inside the data was cut short.
            let end = end
                .filter(|end| *end <= length)
                .ok_or(ArchiveError::DamagedArchive)?;
            self.source.0.borrow_mut().seek(SeekFrom::Start(end))?;
            self.position = end;
            return Ok(());
        }
        let mut left = count;
        // Little is passed over between two members.
        let wanted = usize::try_from(count).map_or(64 * 1024, |count| count.min(64 * 1024));
        let mut buffer = vec![0u8; wanted];
        while left > 0 {
            self.cancel.check()?;
            let wanted = usize::try_from(left.min(buffer.len() as u64)).unwrap_or(buffer.len());
            let read = self.reader.read(&mut buffer[..wanted]).map_err(damaged)?;
            if read == 0 {
                return Err(ArchiveError::DamagedArchive);
            }
            left -= read as u64;
            self.position += read as u64;
        }
        Ok(())
    }
}

/// Reads one member's data.
pub(crate) struct TarMemberReader<'a> {
    archive: &'a mut TarArchive,
    remaining: u64,
}

impl TarMemberReader<'_> {
    /// Reads the next bytes of the member into `buffer`; 0 at its end.
    ///
    /// # Errors
    ///
    /// A stream that ends inside the member, or the source's read error.
    pub(crate) fn read_chunk(&mut self, buffer: &mut [u8]) -> Result<usize, ArchiveError> {
        if self.remaining == 0 {
            return Ok(0);
        }
        self.archive.cancel.check()?;
        let wanted = usize::try_from(self.remaining.min(buffer.len() as u64)).unwrap_or(buffer.len());
        let count = self.archive.reader.read(&mut buffer[..wanted]).map_err(damaged)?;
        if count == 0 {
            return Err(ArchiveError::TruncatedMember);
        }
        self.remaining -= count as u64;
        self.archive.position += count as u64;
        Ok(count)
    }
}

/// A decoder over the archive from its current position.
fn decoder(
    source: &SharedStream,
    compression: TarCompression,
    has_more: &Rc<Cell<bool>>,
) -> io::Result<Box<dyn Read>> {
    let source = source.clone();
    Ok(match compression {
        TarCompression::None => Box::new(source),
        TarCompression::Gzip => Box::new(JoinedParts::new(
            source,
            has_more,
            GZIP_FIRST_BYTE,
            flate2::bufread::GzDecoder::new,
            flate2::bufread::GzDecoder::into_inner,
        )),
        TarCompression::Bzip2 => Box::new(JoinedParts::new(
            source,
            has_more,
            BZIP2_FIRST_BYTE,
            bzip2::bufread::BzDecoder::new,
            bzip2::bufread::BzDecoder::into_inner,
        )),
        TarCompression::Xz => {
            if let Some(blocks) = xz::XzBlocks::open(source.clone()) {
                return Ok(Box::new(blocks));
            }
            // Its end was looked at.
            source.0.borrow_mut().seek(SeekFrom::Start(0))?;
            Box::new(lzma_rust2::XzReader::new_mem_limit(
                source,
                true,
                super::MAX_DECODER_MEMORY_KIB,
            ))
        }
        TarCompression::Zstd => Box::new(ZstdFrames {
            source,
            frame: None,
            hash: zstd::XxHash64::default(),
            has_ended_one: false,
        }),
    })
}

/// The member record of a TAR entry, or `None` for the archive's root
/// (`./`). A leading `./` is dropped, as `tar` writes it for `tar -C dir .`.
fn member(name: &str, kind: HeaderKind, mode: u32, size: u64, modified: u64) -> Option<ZipMember> {
    let mut name = name;
    while let Some(rest) = name.strip_prefix("./") {
        name = rest;
    }
    if name.is_empty() || name == "." {
        return None;
    }
    let (name, type_bits, size) = match kind {
        HeaderKind::Folder => {
            let folder = if name.ends_with('/') {
                name.to_owned()
            } else {
                format!("{name}/")
            };
            (folder, DIRECTORY, 0)
        }
        HeaderKind::File => (name.to_owned(), REGULAR_FILE, size),
        _ => (name.to_owned(), SYMBOLIC_LINK, 0),
    };
    Some(ZipMember {
        original_name: name.clone(),
        name,
        flags: 0,
        method: CompressionMethod::Stored,
        crc32: 0,
        compressed_size: size,
        size,
        header_offset: 0,
        data_limit: 0,
        external_attributes: (type_bits | mode) << 16,
        version_made_by: 0,
        // A time of 0 is a time stripped from the archive, not a date it
        // recorded: no Date modified, rather than the 1980 the MS-DOS
        // form would clamp it to.
        modified: if modified == 0 {
            DosDateTime::UNKNOWN
        } else {
            DosDateTime::from_unix_seconds(modified)
        },
    })
}

/// `size` rounded up to whole blocks; a size no stream can hold is
/// damaged.
fn padded(size: u64) -> Result<u64, ArchiveError> {
    size.div_ceil(BLOCK as u64)
        .checked_mul(BLOCK as u64)
        .ok_or(ArchiveError::DamagedArchive)
}

/// Distinguishes damaged data from a decoder's memory limit.
fn damaged(error: io::Error) -> ArchiveError {
    match error.kind() {
        // The gzip decoder calls a wrong checksum invalid input.
        io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => {
            ArchiveError::DamagedArchive
        }
        io::ErrorKind::OutOfMemory => ArchiveError::DecoderMemoryLimit,
        _ => error.into(),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::io::{Cursor, Write};

    use super::header::ustar;
    use super::*;

    /// A TAR of `entries` (name, kind, data), with the end blocks.
    pub(crate) fn tar_of(entries: &[(&str, u8, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (name, kind, data) in entries {
            let size = data.len() as u64;
            bytes.extend_from_slice(&ustar(name, *kind, 0o644, size));
            bytes.extend_from_slice(data);
            bytes.resize(
                bytes.len() + usize::try_from(padded(size).unwrap() - size).unwrap(),
                0,
            );
        }
        bytes.extend_from_slice(&[0u8; 2 * BLOCK]);
        bytes
    }

    /// `tar` compressed with gzip.
    pub(crate) fn gzipped(tar: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(tar).unwrap();
        encoder.finish().unwrap()
    }

    fn open(bytes: Vec<u8>) -> TarArchive {
        let compression = TarCompression::detect(&bytes).expect("a TAR");
        TarArchive::open(
            Box::new(Cursor::new(bytes)),
            compression,
            100,
            &Cancellation::new(),
        )
        .expect("opens")
    }

    fn read_all(archive: &mut TarArchive, index: usize) -> Vec<u8> {
        let mut reader = archive.open_member(index).expect("a member");
        let mut data = Vec::new();
        let mut block = [0u8; 7];
        loop {
            let count = reader.read_chunk(&mut block).expect("reads");
            if count == 0 {
                return data;
            }
            data.extend_from_slice(&block[..count]);
        }
    }

    /// parity: ARC-024
    #[test]
    fn a_gzipped_tar_lists_its_members_and_reads_them_in_any_order() {
        let tar = tar_of(&[
            ("./", b'5', b""),
            ("./docs", b'5', b""),
            ("./docs/plan.txt", b'0', b"the plan"),
            ("./link", b'2', b""),
            ("./notes.txt", b'0', b"notes"),
        ]);
        let mut archive = open(gzipped(&tar));

        let names: Vec<&str> = archive
            .members()
            .iter()
            .map(|member| member.name.as_str())
            .collect();
        assert_eq!(names, ["docs/", "docs/plan.txt", "link", "notes.txt"]);
        assert!(archive.members()[0].is_directory());
        assert_eq!(
            archive.members()[2].file_type(),
            super::super::zip::MemberFileType::LinkOrSpecial
        );
        assert_eq!(read_all(&mut archive, 3), b"notes");
        assert_eq!(read_all(&mut archive, 1), b"the plan", "going back starts again");
    }

    /// `data` as a Zstandard frame that stores it as it is, with its checksum,
    /// as `zstd` writes one.
    fn stored_frame(data: &[u8]) -> Vec<u8> {
        let size = u32::try_from(data.len()).unwrap();
        // The size takes four bytes, there is one segment, and a checksum.
        let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0b1010_0100];
        frame.extend_from_slice(&size.to_le_bytes());
        // The last block, of raw data.
        frame.extend_from_slice(&(1 | size << 3).to_le_bytes()[..3]);
        frame.extend_from_slice(data);
        let mut hash = zstd::XxHash64::default();
        hash.update(data);
        frame.extend_from_slice(&hash.finish_low().to_le_bytes());
        frame
    }

    /// A damaged `.tar.zst` still lists, but none of its contents are used:
    /// the checksum of each frame is compared, that of the last one too,
    /// which lies behind the end of the TAR. Zeros behind it are padding.
    ///
    /// parity: ARC-022
    #[test]
    fn a_zstandard_tar_with_a_wrong_checksum_gives_no_contents() {
        let tar = tar_of(&[("a.txt", b'0', b"first"), ("b.txt", b'0', b"second")]);
        let (head, tail) = tar.split_at(2 * BLOCK);
        let frames = [stored_frame(head), stored_frame(tail)];
        let whole = frames.concat();
        let open = |bytes: &[u8], limit| {
            let source = Box::new(Cursor::new(bytes.to_vec()));
            TarArchive::open_keeping(source, TarCompression::Zstd, 100, limit, &Cancellation::new())
        };
        let mut archive = open(&whole, Some(0)).expect("opens");
        assert_eq!(read_all(&mut archive, 0), b"first");
        assert_eq!(read_all(&mut archive, 1), b"second");
        open(&[whole.as_slice(), &[0; 5000]].concat(), Some(0)).expect("padded");

        // One letter of a file, in the first frame and in the last.
        for at in [12 + BLOCK, frames[0].len() + 12 + BLOCK] {
            let mut damaged = whole.clone();
            damaged[at] ^= 1;
            assert_eq!(
                open(&damaged, Some(0)).err(),
                Some(ArchiveError::DamagedArchive),
                "at {at}"
            );
        }
        let mut damaged = whole.clone();
        damaged[frames[0].len() + 12 + BLOCK] ^= 1;
        assert_eq!(open(&damaged, None).expect("lists").members().len(), 2);
    }

    /// A Zstandard TAR of several frames lists every member, and a TAR
    /// cut short between members is damaged rather than shorter.
    ///
    /// parity: ARC-024
    #[test]
    fn every_zstandard_frame_is_read_and_a_cut_tar_is_damaged() {
        let tar = tar_of(&[("a.txt", b'0', b"first"), ("b.txt", b'0', b"second")]);
        let (head, tail) = tar.split_at(2 * BLOCK);
        let compress = |part: &[u8]| {
            ruzstd::encoding::compress_to_vec(part, ruzstd::encoding::CompressionLevel::Fastest)
        };
        // A skippable frame between the two, as some writers add.
        let skippable = [0x50, 0x2a, 0x4d, 0x18, 3, 0, 0, 0, 1, 2, 3];
        let frames = [compress(head), skippable.to_vec(), compress(tail)].concat();
        let mut archive = open(frames);
        let names: Vec<&str> = archive
            .members()
            .iter()
            .map(|member| member.name.as_str())
            .collect();
        assert_eq!(names, ["a.txt", "b.txt"]);
        assert_eq!(read_all(&mut archive, 1), b"second");

        let cut = tar[..2 * BLOCK].to_vec();
        let opened = TarArchive::open(
            Box::new(Cursor::new(cut)),
            TarCompression::None,
            100,
            &Cancellation::new(),
        );
        assert!(matches!(opened, Err(ArchiveError::DamagedArchive)), "{opened:?}");
    }

    fn try_open(bytes: Vec<u8>) -> Result<TarArchive, ArchiveError> {
        let compression = TarCompression::detect(&bytes).expect("a TAR");
        TarArchive::open(
            Box::new(Cursor::new(bytes)),
            compression,
            100,
            &Cancellation::new(),
        )
    }

    /// A size near the largest number a header holds, in GNU's base-256
    /// form or in a pax record, is damaged rather than a crash.
    #[test]
    fn a_crafted_size_is_damaged_rather_than_a_crash() {
        let mut block = ustar("huge", b'0', 0o644, 0);
        block[124..136].copy_from_slice(&[0x80, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
        block[148..156].copy_from_slice(b"        ");
        let sum: u32 = block.iter().map(|&byte| u32::from(byte)).sum();
        block[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        let mut base256 = block.to_vec();
        base256.extend_from_slice(&[0u8; 2 * BLOCK]);
        let pax = tar_of(&[
            ("pax", b'x', b"29 size=18446744073709551615\n"),
            ("huge", b'0', b""),
        ]);

        for bytes in [base256, pax] {
            let opened = try_open(bytes);

            assert!(matches!(opened, Err(ArchiveError::DamagedArchive)), "{opened:?}");
        }
    }

    /// Long names are kept only up to the size of the largest ZIP
    /// directory the viewer reads, so a small archive of long names does
    /// not take gigabytes to list.
    ///
    /// parity: ARC-005
    #[test]
    fn long_names_stop_at_the_directory_limit() {
        let long_name = vec![b'n'; usize::try_from(MAX_METADATA_BYTES).unwrap() - 8];
        let mut entries = Vec::new();
        let names: Vec<String> = (0..=MAX_NAME_BYTES / long_name.len())
            .map(|index| format!("{index:06}"))
            .collect();
        let named: Vec<Vec<u8>> = names
            .iter()
            .map(|index| [index.as_bytes(), &long_name].concat())
            .collect();
        for name in &named {
            entries.push(("././@LongLink", b'L', name.as_slice()));
            entries.push(("short", b'0', b"".as_slice()));
        }
        let fits = tar_of(&entries[..entries.len() - 2]);
        let over = tar_of(&entries);

        assert_eq!(
            try_open(fits).expect("within the limit").members().len(),
            named.len() - 1
        );
        assert!(matches!(try_open(over), Err(ArchiveError::TarNamesTooLarge)));
    }

    /// A compressed TAR has one compressed size; each member counts its
    /// share of it, so the ratio limits apply to a TAR as to a ZIP.
    ///
    /// parity: ARC-017
    #[test]
    fn a_member_counts_its_share_of_the_compressed_archive() {
        let zeros = vec![0u8; 1024 * 1024];
        let tar = tar_of(&[("zeros", b'0', &zeros), ("note", b'0', b"hi")]);

        let plain = open(tar.clone());
        let gzip = gzipped(&tar);
        let packed = gzip.len() as u64;
        let compressed = open(gzip);

        assert_eq!(plain.members()[0].compressed_size, 1024 * 1024);
        let share = compressed.members()[0].compressed_size;
        assert!(share > packed * 9 / 10 && share <= packed, "{share} of {packed}");
        assert_eq!(
            compressed.members()[1].compressed_size,
            1,
            "a tiny member rounds up"
        );
    }

    /// An archive in memory that is cancelled once `at` was read, and counts
    /// what is read of it afterwards.
    struct CancelledAt {
        bytes: Cursor<Vec<u8>>,
        at: u64,
        cancel: Cancellation,
        read_after: Rc<std::cell::Cell<usize>>,
    }

    impl Read for CancelledAt {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let count = self.bytes.read(buffer)?;
            if self.cancel.is_cancelled() {
                self.read_after.set(self.read_after.get() + count);
            } else if self.bytes.position() > self.at {
                self.cancel.cancel();
            }
            Ok(count)
        }
    }

    impl Seek for CancelledAt {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.bytes.seek(to)
        }
    }

    /// Any number of empty members or frames may follow a compressed TAR. They
    /// unpack to nothing, so one read goes through them all: Cancel still ends
    /// it at once, in every format.
    ///
    /// parity: ARC-017, ARC-022
    #[test]
    fn cancel_ends_the_reading_of_empty_members() {
        let tar = tar_of(&[("a.txt", b'0', b"hello")]);
        let bzipped = |data: &[u8]| {
            let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
            encoder.write_all(data).unwrap();
            encoder.finish().unwrap()
        };
        for (compression, mut bytes, empty) in [
            (TarCompression::Gzip, gzipped(&tar), gzipped(&[])),
            (TarCompression::Bzip2, bzipped(&tar), bzipped(&[])),
        ] {
            let at = bytes.len() as u64 + 20_000;
            for _ in 0..40_000 {
                bytes.extend_from_slice(&empty);
            }
            let cancel = Cancellation::new();
            let read_after = Rc::default();
            let source = CancelledAt {
                bytes: Cursor::new(bytes),
                at,
                cancel: cancel.clone(),
                read_after: Rc::clone(&read_after),
            };
            let opened = TarArchive::open_keeping(Box::new(source), compression, 100, Some(0), &cancel)
                .and_then(|mut archive| archive.read_to_end());

            assert!(opened.is_err() && cancel.is_cancelled(), "{compression:?}");
            assert_eq!(read_after.get(), 0, "{compression:?}: read on after the Cancel");
        }
    }
}
