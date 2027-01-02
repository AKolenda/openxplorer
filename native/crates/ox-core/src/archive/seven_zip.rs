// SPDX-License-Identifier: AGPL-3.0-only
//! 7z archives, read into the same member records as a ZIP or a TAR so
//! that browsing, opening and extracting apply exactly the same rules
//! (ARC-022, ARC-024), as Windows 11 reads 7z in File Explorer.
//!
//! The headers are read and checked here (`header`), and a listing comes
//! from them alone: nothing is decompressed to browse. They are kept for
//! the archives browsed last (`cache`), so going from folder to folder
//! reads only the 32 bytes that say whether the archive changed.
//!
//! The data is decoded by the `sevenz-rust2` crate, on a thread of its own
//! that reads the headers once and hands the files of each block over in
//! order (`decode`). A solid archive packs many files into one block,
//! which can only be decoded from its start: reading files in archive
//! order, as extracting does, decodes each block once; going back to an
//! earlier file starts its block again, as 7-Zip does.
//!
//! The reader decodes LZMA, LZMA2, Copy, Delta, the branch filters 7-Zip
//! pairs with them (BCJ2 included) and `BZip2`, also under 7-Zip's AES-256
//! encryption, with the password: a file of an encrypted block asks for it
//! as a file of a password-protected ZIP does. Other methods (`PPMd`,
//! Deflate) and archives whose names are encrypted say plainly that they
//! aren't supported when a file is opened or extracted.

mod cache;
mod decode;
mod header;

use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex, PoisonError};

use super::source::{holds_more_than_zeros, ArchiveOpener, ArchiveStream, UntilCancelled};
use super::zip::{CompressionMethod, DosDateTime, SevenZipCoding, ZipMember};
use super::{ArchiveError, ArchivePassword, ExtractionLimits};
use crate::transfer::Cancellation;
use decode::{BlockStream, MemberChunks};
use header::{BlockProblem, Headers, K_ENCODED_HEADER, SIGNATURE_HEADER_BYTES};

pub(crate) use header::SIGNATURE;

/// The flag of an encrypted ZIP member, given to a file of an encrypted
/// block.
const ENCRYPTED_FLAG: u16 = 1;
/// The attribute 7-Zip and p7zip set when the high 16 bits hold the
/// item's Unix mode.
const UNIX_EXTENSION: u32 = 0x8000;
/// Windows' attribute of a link or other reparse point.
const REPARSE_POINT: u32 = 0x400;
/// Unix file types, as a ZIP records them in its external attributes.
const REGULAR_FILE: u32 = 0o100_000;
const DIRECTORY: u32 = 0o040_000;
const SYMBOLIC_LINK: u32 = 0o120_777;
/// Hundreds of nanoseconds from 1601-01-01 to 1970-01-01.
const NT_UNIX_EPOCH: u64 = 116_444_736_000_000_000;
const NT_TICKS_PER_SECOND: u64 = 10_000_000;
/// The property ids of an empty substreams record.
const SUB_STREAMS_INFO: u8 = 0x08;
const END: u8 = 0x00;

/// The checked headers of one archive, shared by its listings and the
/// threads decoding it.
#[derive(Debug)]
pub(super) struct Parsed {
    headers: Headers,
    /// The archive's length in bytes.
    length: u64,
    /// Where its last header ends, and with it the archive.
    end: u64,
    /// Its first 32 bytes, which say where its last header is and hold
    /// that header's checksum: the decoder checks the archive it opens
    /// again against them.
    start: [u8; 32],
    /// The header checked here, unpacked when the archive packs it: the
    /// only header the decoder hands the `sevenz-rust2` reader.
    checked_header: Arc<[u8]>,
}

/// What a 7z records of a member beside its name and data, as it is there:
/// its dates in hundreds of nanoseconds since 1601, and its attributes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SevenZipDetails {
    pub(crate) created: Option<u64>,
    pub(crate) accessed: Option<u64>,
    pub(crate) modified: Option<u64>,
    pub(crate) attributes: Option<u32>,
}

/// An open 7z archive.
pub(crate) struct SevenZipArchive {
    parsed: Arc<Parsed>,
    members: Vec<ZipMember>,
    /// The file each member is: anti-items are not members.
    member_files: Vec<usize>,
    /// Its blocks, decoded as members are read.
    stream: BlockStream,
    /// The archive opened again by other threads ([`Self::block_alone`]).
    beside: Arc<Streams>,
}

/// The archive opened for threads that decode different blocks of it, and
/// those not in use now.
struct Streams {
    opener: Arc<dyn ArchiveOpener>,
    uri: String,
    parsed: Arc<Parsed>,
    cancel: Cancellation,
    idle: Mutex<Vec<BlockStream>>,
}

/// One file that is packed by itself, for another thread to decode.
pub(crate) struct SevenZipBlock {
    streams: Arc<Streams>,
    block: usize,
    file: usize,
}

impl SevenZipBlock {
    /// About the memory decoding it takes: the window is no larger than
    /// the file ([`with_fitting_dictionaries`]).
    pub(crate) fn memory(&self) -> u64 {
        self.streams.parsed.headers.files[self.file].size
    }

    /// Gives `read` the file's data, as [`SevenZipMemberReader`] reads it.
    ///
    /// # Errors
    ///
    /// Damaged data, the archive's read error or `read`'s own.
    pub(crate) fn read_with<T>(
        &self,
        read: impl FnOnce(&mut dyn FnMut(&mut [u8]) -> Result<usize, ArchiveError>) -> Result<T, ArchiveError>,
    ) -> Result<T, ArchiveError> {
        let streams = &self.streams;
        let idle = || streams.idle.lock().unwrap_or_else(PoisonError::into_inner);
        let taken = idle().pop();
        let mut stream = taken.unwrap_or_else(|| {
            let (opener, parsed) = (Arc::clone(&streams.opener), Arc::clone(&streams.parsed));
            BlockStream::new(opener, streams.uri.clone(), parsed, streams.cancel.clone())
        });
        stream.start(self.block, self.file, None);
        let mut chunks = stream.member(self.file)?;
        let result = read(&mut |buffer| chunks.read(buffer))?;
        idle().push(stream);
        Ok(result)
    }
}

impl std::fmt::Debug for SevenZipArchive {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SevenZipArchive")
            .field("members", &self.members.len())
            .finish_non_exhaustive()
    }
}

impl SevenZipArchive {
    /// Reads and checks the headers of the 7z in `stream`, the archive
    /// at `uri`, which `opener` opens again to decode data.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::DamagedSevenZip`] for a damaged or cut archive,
    /// [`ArchiveError::TooManyMembers`],
    /// [`ArchiveError::SevenZipEncryption`] when the names are encrypted,
    /// [`ArchiveError::SevenZipMethod`] for a header packed with a method
    /// the reader lacks, or the source's read error.
    pub(crate) fn open(
        mut stream: Box<dyn ArchiveStream>,
        opener: Arc<dyn ArchiveOpener>,
        uri: &str,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        let length = stream.seek(SeekFrom::End(0))?;
        stream.seek(SeekFrom::Start(0))?;
        let mut start = [0u8; 32];
        stream.read_exact(&mut start).map_err(damaged)?;
        let key = cache::Key::new(uri, length, start);
        let parsed = if let Some(parsed) = cache::find(&key) {
            parsed
        } else {
            let parsed = Arc::new(read_headers(stream.as_mut(), &start, length, cancel)?);
            cache::keep(key, Arc::clone(&parsed));
            parsed
        };
        let (members, member_files) = members(&parsed.headers);
        let beside = Arc::new(Streams {
            opener: Arc::clone(&opener),
            uri: uri.to_owned(),
            parsed: Arc::clone(&parsed),
            cancel: cancel.clone(),
            idle: Mutex::default(),
        });
        let stream = BlockStream::new(opener, uri.to_owned(), Arc::clone(&parsed), cancel.clone());
        Ok(Self {
            parsed,
            members,
            member_files,
            stream,
            beside,
        })
    }

    /// Whether anything but zeros follows the archive in its file. Only a
    /// change asks, as that reads the file to its end, however long it is.
    ///
    /// # Errors
    ///
    /// The source's read error, or [`ArchiveError::Cancelled`].
    pub(crate) fn holds_other_data(&self) -> Result<bool, ArchiveError> {
        let cancel = &self.beside.cancel;
        let mut stream = self.beside.opener.open(&self.beside.uri, cancel)?;
        stream.seek(SeekFrom::Start(self.parsed.end))?;
        holds_more_than_zeros(UntilCancelled(stream, cancel), u64::MAX)
            .map_err(|error| ArchiveError::from(error).unless_cancelled(cancel))
    }

    /// What the archive records of the member at `index`, for a copy of it in
    /// another archive.
    pub(crate) fn details(&self, index: usize) -> SevenZipDetails {
        let file = &self.parsed.headers.files[self.member_files[index]];
        SevenZipDetails {
            created: file.created,
            accessed: file.accessed,
            modified: file.modified,
            attributes: file.attributes,
        }
    }

    /// Whether the archive holds anti-items, which tell a program to remove
    /// a file and are no members.
    pub(crate) fn has_anti_items(&self) -> bool {
        self.parsed.headers.files.iter().any(|file| file.is_anti)
    }

    /// Every file and folder, in archive order.
    pub(crate) fn members(&self) -> &[ZipMember] {
        &self.members
    }

    /// The modification time of the member at `index` in seconds since
    /// the Unix epoch, without the MS-DOS rounding of
    /// [`ZipMember::modified`]; `None` when the archive records none.
    pub(crate) fn modified_seconds(&self, index: usize) -> Option<u64> {
        let file = &self.parsed.headers.files[*self.member_files.get(index)?];
        file.modified
            .and_then(|time| time.checked_sub(NT_UNIX_EPOCH))
            .map(|time| time / NT_TICKS_PER_SECOND)
    }

    /// What the key that encrypts the member at `index` is made from,
    /// beside the password: the number of rounds and the salt. `None` for
    /// a member that is not encrypted.
    pub(crate) fn key_source_of(&self, index: usize) -> Option<Vec<u8>> {
        let headers = &self.parsed.headers;
        let file = headers.files.get(*self.member_files.get(index)?)?;
        let block = headers.blocks.get(file.block.filter(|_| file.has_stream)?)?;
        let mut encryptions = block.coders.iter().filter(|coder| coder.method == header::AES);
        header::key_source(&encryptions.next()?.properties)
    }

    /// The member at `index` for another thread to decode, when it is the
    /// only file of its block and the archive is on this computer; a solid
    /// block can only be decoded from its start.
    pub(crate) fn block_alone(&self, index: usize) -> Option<SevenZipBlock> {
        let headers = &self.parsed.headers;
        let file = *self.member_files.get(index)?;
        let record = headers.files.get(file).filter(|record| record.has_stream)?;
        let block = record.block?;
        let packed = headers.blocks.get(block)?;
        // An LZMA window is as large as the archive says, however small
        // the file.
        let small_window = packed.coders.iter().all(|coder| coder.method != header::LZMA);
        let alone = packed.unpack_size == record.size;
        let is_local = self.beside.uri.starts_with("file:");
        (is_local && small_window && alone && packed.problem.is_none()).then(|| SevenZipBlock {
            streams: Arc::clone(&self.beside),
            block,
            file,
        })
    }

    /// Starts reading the data of the member at `index`, decoding its
    /// block from where the last member read left it, or from its start;
    /// an encrypted block is decrypted with `password`.
    ///
    /// # Errors
    ///
    /// The block's problem (a method or dictionary the reader does not
    /// take), [`ArchiveError::PasswordRequired`] for an encrypted block
    /// without `password`, [`ArchiveError::WrongPassword`] when its first
    /// bytes do not decrypt, damaged data, or the source's error.
    ///
    /// # Panics
    ///
    /// When `index` is not an index of [`Self::members`].
    pub(crate) fn open_member(
        &mut self,
        index: usize,
        password: Option<&ArchivePassword>,
    ) -> Result<SevenZipMemberReader<'_>, ArchiveError> {
        let index = self.member_files[index];
        let file = &self.parsed.headers.files[index];
        if !file.has_stream {
            return Ok(SevenZipMemberReader {
                chunks: None,
                is_encrypted: false,
            });
        }
        let block_index = file.block.ok_or(ArchiveError::DamagedSevenZip)?;
        let is_encrypted = match self.parsed.headers.blocks[block_index].problem {
            None => false,
            Some(BlockProblem::Encrypted) if password.is_none() => {
                return Err(ArchiveError::PasswordRequired)
            }
            Some(BlockProblem::Encrypted) => true,
            Some(problem) => return Err(problem.error()),
        };
        // Only an encrypted block is decoded with the password, so one
        // typed for another file never changes how a plain block decodes.
        let password = password
            .filter(|_| is_encrypted)
            .map(|password| password.text().into_owned());
        let is_reusable = self.stream.can_reach(block_index, index, password.as_deref());
        // ARC-006, ARC-017: every file of the block before this one is
        // decoded too, though only this one is wanted and checked.
        let from = if is_reusable { self.stream.next_file() } else { 0 };
        let skipped = self.parsed.headers.files[from..index]
            .iter()
            .filter(|earlier| earlier.has_stream && earlier.block == Some(block_index))
            .fold(0u64, |sum, earlier| sum.saturating_add(earlier.size));
        check_skipped(skipped, &self.parsed.headers.blocks[block_index])?;
        if !is_reusable {
            self.stream.start(block_index, index, password);
        }
        let mut chunks = self
            .stream
            .member(index)
            .map_err(|error| decryption_error(error, is_encrypted))?;
        if is_encrypted {
            // ARC-016: a wrong password shows before anything is written,
            // as far as the first bytes tell; the file's checksum tells the
            // rest when it ends.
            chunks.prime().map_err(|error| decryption_error(error, true))?;
        }
        Ok(SevenZipMemberReader {
            chunks: Some(chunks),
            is_encrypted,
        })
    }
}

/// Bytes before a wanted file that are decoded without any check: small
/// enough that a solid block of any ratio stays cheap.
const UNCHECKED_SKIP_BYTES: u64 = 1024 * 1024;

/// ARC-006, ARC-017: refuses to decode `skipped` bytes of `block` before
/// the file wanted, as a member that large would be refused: over the
/// per-member size limit, or from a block compressed beyond the ratio
/// limit. Without this, a huge, highly compressed stream placed before a
/// small file would be decompressed past every limit to open or copy it.
fn check_skipped(skipped: u64, block: &header::Block) -> Result<(), ArchiveError> {
    let limits = ExtractionLimits::default();
    let is_over_ratio = block.unpack_size > block.packed_size.max(1).saturating_mul(limits.max_ratio);
    if skipped > UNCHECKED_SKIP_BYTES && (skipped > limits.max_member_bytes || is_over_ratio) {
        return Err(ArchiveError::MemberTooLarge);
    }
    Ok(())
}

/// Data of an encrypted block that cannot be decoded, or does not match
/// its checksum, was decrypted with a wrong password, as far as the
/// reader can tell: AES itself has no check of the password.
fn decryption_error(error: ArchiveError, is_encrypted: bool) -> ArchiveError {
    match error {
        ArchiveError::DamagedSevenZip if is_encrypted => ArchiveError::WrongPassword,
        other => other,
    }
}

/// The data of one 7z member being read.
pub(crate) struct SevenZipMemberReader<'a> {
    /// `None` for a member without data.
    chunks: Option<MemberChunks<'a>>,
    /// Its block is encrypted.
    is_encrypted: bool,
}

impl SevenZipMemberReader<'_> {
    /// Reads the next bytes into `buffer`; 0 at the member's end.
    ///
    /// # Errors
    ///
    /// Damaged data, the source's read error or a cancellation.
    pub(crate) fn read_chunk(&mut self, buffer: &mut [u8]) -> Result<usize, ArchiveError> {
        match &mut self.chunks {
            Some(chunks) => chunks
                .read(buffer)
                .map_err(|error| decryption_error(error, self.is_encrypted)),
            None => Ok(0),
        }
    }
}

/// Reads the headers after the start header `start` of an archive of
/// `length` bytes, unpacking a packed header.
fn read_headers(
    stream: &mut dyn ArchiveStream,
    start: &[u8; 32],
    length: u64,
    cancel: &Cancellation,
) -> Result<Parsed, ArchiveError> {
    let next = header::next_header(start, length)?;
    cancel.check()?;
    let bytes = read_at(stream, SIGNATURE_HEADER_BYTES + next.offset, next.size)?;
    if crc32fast::hash(&bytes) != next.crc {
        return Err(ArchiveError::DamagedSevenZip);
    }
    let plain = if bytes.first() == Some(&K_ENCODED_HEADER) {
        let encoded = header::encoded_header(&bytes[1..], length)?;
        cancel.check()?;
        decode::unpack_header(stream, &encoded.block)?
    } else {
        bytes
    };
    let headers = header::plain_header(&plain, length)?;
    let plain = with_fitting_dictionaries(plain, &headers);
    let checked_header = with_sub_streams_record(plain, headers.missing_sub_streams_at);
    Ok(Parsed {
        headers,
        length,
        end: SIGNATURE_HEADER_BYTES + next.offset + next.size,
        start: *start,
        checked_header: checked_header.into(),
    })
}

/// `header` with each LZMA2 dictionary cut to the size of what its coder
/// writes, as 7-Zip sizes the window it decodes into. The `sevenz-rust2`
/// reader would otherwise set aside and clear the whole dictionary for
/// every block: 8 MiB or more to decode each file of an archive that is
/// not solid, however small. Distances in valid data never reach past the
/// bytes decoded, so the data decodes the same; the dictionary limit
/// (`BlockProblem::Memory`) is still judged on the archive's own sizes.
fn with_fitting_dictionaries(mut header: Vec<u8>, headers: &Headers) -> Vec<u8> {
    let coders = headers
        .blocks
        .iter()
        .filter(|block| matches!(block.problem, None | Some(BlockProblem::Encrypted)))
        .flat_map(|block| &block.coders);
    for coder in coders {
        let ([property], Some(size)) = (coder.properties.as_slice(), coder.unpack_size) else {
            continue;
        };
        let fitting = header::lzma2_property_for(size);
        if coder.method == header::LZMA2 && fitting < *property {
            header[coder.properties_at] = fitting;
        }
    }
    header
}

/// `header` with an empty substreams record (`kSubStreamsInfo`, `kEnd`)
/// put `at` the place the archive left it out: it means one file per
/// block either way, and the `sevenz-rust2` reader needs the record.
fn with_sub_streams_record(mut header: Vec<u8>, at: Option<usize>) -> Vec<u8> {
    if let Some(at) = at {
        header.splice(at..at, [SUB_STREAMS_INFO, END]);
    }
    header
}

/// `size` bytes at `offset` of `stream`.
fn read_at(stream: &mut dyn ArchiveStream, offset: u64, size: u64) -> Result<Vec<u8>, ArchiveError> {
    stream.seek(SeekFrom::Start(offset))?;
    let size = usize::try_from(size).map_err(|_| ArchiveError::DamagedSevenZip)?;
    let mut bytes = vec![0u8; size];
    stream.read_exact(&mut bytes).map_err(damaged)?;
    Ok(bytes)
}

/// The member records of every file and folder in `headers`, and the
/// index of the file each one is. An item that deletes another when an
/// archive is updated ("anti-item") is left out, as 7-Zip leaves it out
/// when it extracts.
fn members(headers: &Headers) -> (Vec<ZipMember>, Vec<usize>) {
    headers
        .files
        .iter()
        .enumerate()
        .filter(|(_, file)| !file.is_anti)
        .map(|(index, file)| {
            // An empty file between two files of a solid block is given
            // that block, but nothing of it is decoded to open it.
            let block = file
                .block
                .filter(|_| file.has_stream)
                .map(|index| &headers.blocks[index]);
            let coding = match block.and_then(|block| block.problem) {
                None => SevenZipCoding::Readable,
                Some(BlockProblem::Encrypted) => SevenZipCoding::Encrypted,
                Some(BlockProblem::Method) => SevenZipCoding::Unsupported,
                Some(BlockProblem::Memory) => SevenZipCoding::TooMuchMemory,
            };
            // A Windows folder separator, as 7-Zip reads it.
            let mut name = file.name.replace('\\', "/");
            if file.is_directory && !name.ends_with('/') {
                name.push('/');
            }
            let compressed_size = block.map_or(0, |block| {
                let share = (u128::from(file.size) * u128::from(block.packed_size))
                    .div_ceil(u128::from(block.unpack_size.max(1)));
                u64::try_from(share).unwrap_or(u64::MAX)
            });
            let member = ZipMember {
                original_name: name.clone(),
                name,
                flags: if coding == SevenZipCoding::Encrypted {
                    ENCRYPTED_FLAG
                } else {
                    0
                },
                method: CompressionMethod::SevenZip(coding),
                crc32: 0,
                compressed_size,
                size: file.size,
                header_offset: 0,
                data_limit: 0,
                external_attributes: file_type(file) << 16,
                version_made_by: 0,
                modified: file
                    .modified
                    .and_then(|time| time.checked_sub(NT_UNIX_EPOCH))
                    .map_or(DosDateTime::UNKNOWN, |time| {
                        DosDateTime::from_unix_seconds(time / NT_TICKS_PER_SECOND)
                    }),
            };
            (member, index)
        })
        .unzip()
}

/// The Unix type and mode of `file`, as a ZIP records them: those 7-Zip
/// and p7zip store beside the attributes on Unix, or else the type alone, as
/// no permissions are recorded then (ARC-018).
fn file_type(file: &header::FileRecord) -> u32 {
    let attributes = file.attributes.unwrap_or(0);
    if attributes & UNIX_EXTENSION != 0 && attributes >> 16 != 0 {
        return attributes >> 16;
    }
    if attributes & REPARSE_POINT != 0 {
        SYMBOLIC_LINK
    } else if file.is_directory {
        DIRECTORY
    } else {
        REGULAR_FILE
    }
}

/// A read that ran out of bytes means the archive was cut short.
fn damaged(error: std::io::Error) -> ArchiveError {
    match error.kind() {
        std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::InvalidData => ArchiveError::DamagedSevenZip,
        _ => error.into(),
    }
}
