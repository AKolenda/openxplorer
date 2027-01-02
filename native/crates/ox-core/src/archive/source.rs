// SPDX-License-Identifier: AGPL-3.0-only
//! Where archive bytes come from.
//!
//! Ports the `opener` argument of `Archives` in `v2.0.0:desktop/archives.py`, its
//! production value `archive_stream` in `v2.0.0:desktop/native_opening.py`, and
//! `Archives.opened`, which every listing, preview, check and extraction
//! goes through.

use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::Arc;

use rustix::fs::OFlags;

use super::gio_reader::GioArchiveReader;
use super::iso::{IsoArchive, IsoMemberReader};
use super::member_names::{has_iso_name, has_rar_name, has_seven_zip_name, has_tar_name};
use super::rar::{RarArchive, RarMemberReader, SIGNATURE as RAR_SIGNATURE};
use super::seven_zip::{
    SevenZipArchive, SevenZipBlock, SevenZipMemberReader, SIGNATURE as SEVEN_ZIP_SIGNATURE,
};
use super::tar::{TarArchive, TarCompression, TarMemberReader};
use super::zip::{MemberReader, ZipArchive, ZipMember};
use super::{ArchiveError, ArchivePassword};
use crate::location::normalise_item;
use crate::network::local_path;
use crate::private_storage::KernelOpenFlags;
use crate::transfer::Cancellation;

/// ARC-005: the most members the built-in reader accepts.
const MAX_MEMBERS: usize = 100_000;
/// The most bytes of an unpacked TAR kept in memory while it is extracted,
/// and never more than an eighth of what is free.
const MAX_KEPT_BYTES: u64 = 256 * 1024 * 1024;
/// A plain TAR says `ustar` just before this offset.
const TAR_SIGNATURE_END: usize = 262;

/// A seekable stream of archive bytes. Reading a ZIP starts at its end, so
/// every source must be able to seek.
pub trait ArchiveStream: Read + Seek {}

impl<T: Read + Seek> ArchiveStream for T {}

/// Opens archives for reading.
///
/// Production uses [`GioArchiveOpener`]. Any
/// `Fn(&str, &Cancellation) -> Result<Box<dyn ArchiveStream>, ArchiveError>`
/// is an opener too, which tests use for archives in memory.
pub trait ArchiveOpener: Send + Sync {
    /// Opens the archive at `uri`.
    ///
    /// # Errors
    ///
    /// The backend's error, or [`ArchiveError::NotSeekable`] for a stream
    /// that cannot seek.
    fn open(&self, uri: &str, cancel: &Cancellation) -> Result<Box<dyn ArchiveStream>, ArchiveError>;
}

impl<F> ArchiveOpener for F
where
    F: Fn(&str, &Cancellation) -> Result<Box<dyn ArchiveStream>, ArchiveError> + Send + Sync,
{
    fn open(&self, uri: &str, cancel: &Cancellation) -> Result<Box<dyn ArchiveStream>, ArchiveError> {
        self(uri, cancel)
    }
}

/// ARC-007: opens archives through GIO. A file with a local path is read
/// directly, and so is an `smb://` archive inside a kernel CIFS mount or
/// the `GVfs` FUSE export of its share ([`local_path`], as
/// `archive_stream` in `v2.0.0:desktop/native_opening.py`); anything else (a share
/// or a phone without a local path) is read in place through a seekable
/// GIO stream, never copied first.
#[derive(Debug, Clone, Copy, Default)]
pub struct GioArchiveOpener;

impl ArchiveOpener for GioArchiveOpener {
    fn open(&self, uri: &str, cancel: &Cancellation) -> Result<Box<dyn ArchiveStream>, ArchiveError> {
        cancel.check()?;
        let uri = normalise_item(uri)?;
        let Some(path) = local_path(&uri) else {
            let file = gio::File::for_uri(&uri);
            return Ok(Box::new(GioArchiveReader::open(&file, cancel)?));
        };
        // `O_NONBLOCK`: a FIFO named like an archive fails to read instead
        // of blocking the worker forever. Regular files ignore the flag.
        let local = OpenOptions::new()
            .read(true)
            .kernel_flags(OFlags::NONBLOCK)
            .open(path)?;
        Ok(Box::new(local))
    }
}

/// An open ZIP, TAR, 7z, RAR or ISO archive (ARC-022, ARC-024). All are
/// read into the same member records, so every rule applies to all of
/// them.
pub(super) enum OpenedArchive {
    Zip(ZipArchive<Box<dyn ArchiveStream>>),
    Tar(TarArchive),
    SevenZip(SevenZipArchive),
    Rar(RarArchive),
    Iso(IsoArchive),
}

/// Whether anything but zeros is in the rest of `source`, or in its next
/// `limit` bytes.
///
/// # Errors
///
/// The source's read error.
pub(super) fn holds_more_than_zeros(source: impl Read, limit: u64) -> std::io::Result<bool> {
    let mut source = source.take(limit);
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match source.read(&mut buffer)? {
            0 => return Ok(false),
            count if buffer[..count].iter().any(|&byte| byte != 0) => return Ok(true),
            _ => {}
        }
    }
}

/// `source`, whose reading ends with an error once `cancel` is cancelled: a
/// part of a file can be very long, and read at once it is never asked about.
pub(super) struct UntilCancelled<'a, R>(pub(super) R, pub(super) &'a Cancellation);

impl<R: Read> Read for UntilCancelled<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.1.is_cancelled() {
            return Err(std::io::Error::other("cancelled"));
        }
        self.0.read(buffer)
    }
}

impl OpenedArchive {
    /// The Unix permissions the archive records for the member at `index`;
    /// `None` where it records none, also as 0, so that nothing is taken
    /// for a record that forbids everything. A ZIP records them only when it
    /// was made on Unix or macOS: from any other system they mean nothing.
    pub(super) fn recorded_permissions(&self, index: usize) -> Option<u32> {
        let member = self.members().get(index)?;
        if matches!(self, Self::Zip(_)) && !member.is_made_on_unix() {
            return None;
        }
        let permissions = (member.external_attributes >> 16) & 0o7777;
        (permissions & 0o777 != 0).then_some(permissions)
    }

    /// Whether the archive's file holds data that belongs to no member, in
    /// front of the archive or behind it, which an edited one would lose:
    /// a self-extracting archive's program, a second TAR joined to the
    /// first, or something a program appended. Zeros are padding.
    ///
    /// # Errors
    ///
    /// The archive's read error, or [`ArchiveError::Cancelled`].
    pub(super) fn holds_other_data(&mut self) -> Result<bool, ArchiveError> {
        match self {
            Self::Zip(archive) => archive.holds_other_data(),
            Self::Tar(archive) => archive.holds_other_data(),
            Self::SevenZip(archive) => archive.holds_other_data(),
            // Never edited.
            Self::Rar(_) | Self::Iso(_) => Ok(false),
        }
    }

    /// Every member, in archive order.
    pub(super) fn members(&self) -> &[ZipMember] {
        match self {
            Self::Zip(archive) => archive.members(),
            Self::Tar(archive) => archive.members(),
            Self::SevenZip(archive) => archive.members(),
            Self::Rar(archive) => archive.members(),
            Self::Iso(archive) => archive.members(),
        }
    }

    /// The targets of the members that are symbolic links, by index: a
    /// TAR's, a RAR's or an ISO's, which may be extracted (ARC-016);
    /// `None` for a ZIP or a 7z, whose links are all refused.
    pub(super) fn link_targets(&self) -> Option<&std::collections::HashMap<usize, String>> {
        match self {
            Self::Zip(_) | Self::SevenZip(_) => None,
            Self::Tar(archive) => Some(archive.link_targets()),
            Self::Rar(archive) => archive.link_targets(),
            Self::Iso(archive) => Some(archive.link_targets()),
        }
    }

    /// What the key of the encrypted member at `index` of a 7z is made
    /// from, beside the password: members with the same share one key.
    /// `None` in any other archive.
    pub(super) fn key_source_of(&self, index: usize) -> Option<Vec<u8>> {
        match self {
            Self::SevenZip(archive) => archive.key_source_of(index),
            _ => None,
        }
    }

    /// Starts reading the data of the member at `index`, decrypting an
    /// encrypted ZIP or 7z member with `password`.
    ///
    /// # Errors
    ///
    /// Damaged data, the source's read error, or a missing or wrong
    /// password.
    pub(super) fn open_member(
        &mut self,
        index: usize,
        password: Option<&ArchivePassword>,
    ) -> Result<MemberData<'_>, ArchiveError> {
        Ok(match self {
            Self::Zip(archive) => MemberData::Zip(archive.open_member(index, password)?),
            Self::Tar(archive) => MemberData::Tar(archive.open_member(index)?),
            Self::SevenZip(archive) => MemberData::SevenZip(archive.open_member(index, password)?),
            Self::Rar(archive) => MemberData::Rar(archive.open_member(index)?),
            Self::Iso(archive) => MemberData::Iso(archive.open_member(index)?),
        })
    }
}

impl OpenedArchive {
    /// Takes the data of the member at `index` out of the archive, when it
    /// takes at most `limit` bytes of memory: compressed for a ZIP's,
    /// unpacked for any other archive's, which is decoded as one stream.
    /// `None`, with nothing read, for a larger or an encrypted member.
    ///
    /// # Errors
    ///
    /// As [`Self::open_member`], and [`ArchiveError::TruncatedMember`] for
    /// data that ends early.
    pub(super) fn take_member(
        &mut self,
        index: usize,
        limit: u64,
    ) -> Result<Option<TakenMember>, ArchiveError> {
        let member = &self.members()[index];
        let size = usize::try_from(member.size).unwrap_or(0);
        if member.is_encrypted() {
            return Ok(None);
        }
        if let Self::Zip(archive) = self {
            let member = archive.members()[index].clone();
            if member.compressed_size > limit {
                return Ok(None);
            }
            let mut data = Vec::with_capacity(usize::try_from(member.compressed_size).unwrap_or(0));
            // Data that ends early fails when it is decompressed.
            archive.open_raw(index)?.read_to_end(&mut data)?;
            return Ok(Some(TakenMember::Zip(Box::new(member), data)));
        }
        if member.size > limit {
            return Ok(None);
        }
        if let Self::SevenZip(archive) = self {
            if let Some(block) = archive.block_alone(index) {
                return Ok(Some(TakenMember::SevenZip(block)));
            }
        }
        if let Self::Tar(archive) = self {
            if let Some((bytes, data)) = archive.kept_data(index) {
                return Ok(Some(TakenMember::Kept(bytes, data)));
            }
        }
        // One byte more, to see that the member ends there.
        let mut data = vec![0_u8; size + 1];
        let mut filled = 0;
        let mut source = self.open_member(index, None)?;
        while filled < data.len() {
            match source.read_chunk(&mut data[filled..])? {
                0 => break,
                count => filled += count,
            }
        }
        data.truncate(filled);
        Ok(Some(TakenMember::Data(data)))
    }
}

/// The data of a small member, taken out of its archive so that another
/// thread can unpack it.
pub(super) enum TakenMember {
    /// A ZIP member's compressed bytes.
    Zip(Box<ZipMember>, Vec<u8>),
    /// A 7z member packed by itself, read from the archive opened again.
    SevenZip(SevenZipBlock),
    /// Where a TAR member's data is in the unpacked stream.
    Kept(Arc<Vec<u8>>, Range<usize>),
    /// The member's data as it is.
    Data(Vec<u8>),
}

impl TakenMember {
    /// The bytes of memory its data takes.
    pub(super) fn memory(&self) -> u64 {
        match self {
            Self::Zip(_, data) | Self::Data(data) => data.len() as u64,
            Self::SevenZip(block) => block.memory(),
            // In memory anyway.
            Self::Kept(..) => 0,
        }
    }

    /// Gives `read` the member's data: a reader that fills a buffer with
    /// the next bytes and returns how many, 0 at the end, after a ZIP's or
    /// a 7z's checksum was checked.
    ///
    /// # Errors
    ///
    /// Damaged data, the archive's read error, or `read`'s own.
    pub(super) fn read_with<T>(
        &self,
        cancel: &Cancellation,
        read: impl FnOnce(&mut dyn FnMut(&mut [u8]) -> Result<usize, ArchiveError>) -> Result<T, ArchiveError>,
    ) -> Result<T, ArchiveError> {
        match self {
            Self::Zip(member, data) => {
                let mut reader = MemberReader::of_raw(data.as_slice(), member, cancel)?;
                read(&mut |buffer| reader.read_chunk(buffer))
            }
            Self::SevenZip(block) => block.read_with(read),
            Self::Kept(bytes, data) => {
                let mut data = &bytes[data.clone()];
                read(&mut |buffer| Ok(data.read(buffer)?))
            }
            Self::Data(data) => {
                let mut data = data.as_slice();
                read(&mut |buffer| Ok(data.read(buffer)?))
            }
        }
    }
}

/// The data of one member being read.
pub(super) enum MemberData<'a> {
    Zip(MemberReader<'a>),
    Tar(TarMemberReader<'a>),
    SevenZip(SevenZipMemberReader<'a>),
    Rar(RarMemberReader<'a>),
    Iso(IsoMemberReader<'a>),
}

impl MemberData<'_> {
    /// Reads the next bytes into `buffer`; 0 at the member's end.
    ///
    /// # Errors
    ///
    /// Damaged data or the source's read error.
    pub(super) fn read_chunk(&mut self, buffer: &mut [u8]) -> Result<usize, ArchiveError> {
        match self {
            Self::Zip(reader) => reader.read_chunk(buffer),
            Self::Tar(reader) => reader.read_chunk(buffer),
            Self::SevenZip(reader) => reader.read_chunk(buffer),
            Self::Rar(reader) => reader.read_chunk(buffer),
            Self::Iso(reader) => reader.read_chunk(buffer),
        }
    }
}

/// Opens the archive at `uri` with `opener` and reads its members: a
/// ZIP's central directory (`Archives.opened`), every header of a TAR,
/// plain or compressed, or a 7z's headers.
///
/// # Errors
///
/// The opener's error, a damaged archive, a central directory over
/// 32 MiB, or [`ArchiveError::TooManyMembers`].
pub(super) fn open_archive(
    opener: &Arc<dyn ArchiveOpener>,
    uri: &str,
    cancel: &Cancellation,
) -> Result<OpenedArchive, ArchiveError> {
    open_archive_keeping(opener, uri, None, cancel)
}

/// [`open_archive`] for a caller that goes on to use the contents: a gzip
/// or XZ compressed TAR is checked to its end first, so that damaged data
/// is never taken for a member's.
///
/// # Errors
///
/// As [`open_archive`], and a damaged archive's wrong checksum.
pub(super) fn open_archive_checked(
    opener: &Arc<dyn ArchiveOpener>,
    uri: &str,
    cancel: &Cancellation,
) -> Result<OpenedArchive, ArchiveError> {
    open_archive_keeping(opener, uri, Some(0), cancel)
}

/// [`open_archive_checked`] for a caller that goes on to read every member: a
/// compressed TAR is kept in memory as it is unpacked for its headers,
/// where it fits, rather than unpacked twice.
///
/// # Errors
///
/// As [`open_archive_checked`].
pub(super) fn open_archive_to_extract(
    opener: &Arc<dyn ArchiveOpener>,
    uri: &str,
    cancel: &Cancellation,
) -> Result<OpenedArchive, ArchiveError> {
    let limit = MAX_KEPT_BYTES.min(available_memory() / 8);
    open_archive_keeping(opener, uri, Some(usize::try_from(limit).unwrap_or(0)), cancel)
}

/// The memory the system could give programs now, in bytes; 0 where it
/// does not say.
pub(crate) fn available_memory() -> u64 {
    let read = || {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        let line = text.lines().find_map(|line| line.strip_prefix("MemAvailable:"))?;
        line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()
    };
    read().unwrap_or(0).saturating_mul(1024)
}

/// [`open_archive`], keeping up to `limit` bytes of an unpacked TAR and
/// checking it to its end with a limit.
fn open_archive_keeping(
    opener: &Arc<dyn ArchiveOpener>,
    uri: &str,
    limit: Option<usize>,
    cancel: &Cancellation,
) -> Result<OpenedArchive, ArchiveError> {
    opener
        .open(uri, cancel)
        .and_then(|stream| read_archive(opener, uri, stream, limit, cancel))
        .map_err(|error| error.unless_cancelled(cancel))
}

/// Reads the members of the archive `stream`, which `opener` opened at
/// `uri`, keeping up to `limit` bytes of an unpacked TAR and checking it to
/// its end with a limit.
///
/// # Errors
///
/// As [`open_archive`].
pub(super) fn read_archive(
    opener: &Arc<dyn ArchiveOpener>,
    uri: &str,
    mut stream: Box<dyn ArchiveStream>,
    limit: Option<usize>,
    cancel: &Cancellation,
) -> Result<OpenedArchive, ArchiveError> {
    let start = first_bytes(&mut stream)?;
    let name = uri.rsplit('/').next().unwrap_or_default();
    if start.starts_with(&SEVEN_ZIP_SIGNATURE) {
        let archive = SevenZipArchive::open(stream, Arc::clone(opener), uri, cancel)
            .map_err(|error| error.unless_cancelled(cancel))?;
        return Ok(OpenedArchive::SevenZip(archive));
    }
    // A file named as a 7z that is none is not read as a ZIP either.
    if has_seven_zip_name(name) {
        return Err(ArchiveError::DamagedSevenZip);
    }
    if let Some(opened) = open_rar_or_iso(opener, uri, name, &start, &mut stream, cancel)? {
        return Ok(opened);
    }
    if let Some(compression) = TarCompression::detect(&start) {
        let archive = TarArchive::open_keeping(stream, compression, MAX_MEMBERS, limit, cancel)
            .map_err(|error| error.unless_cancelled(cancel))?;
        return Ok(OpenedArchive::Tar(archive));
    }
    // A TAR this reader does not know (old V7, compress(1)) is not read
    // as a ZIP, whose error would not say what is wrong.
    if has_tar_name(name) {
        return Err(ArchiveError::DamagedArchive);
    }
    let archive = ZipArchive::open(stream, cancel)?;
    // ARC-005: an archive with more members is left to an archive manager.
    if archive.members().len() > MAX_MEMBERS {
        return Err(ArchiveError::TooManyMembers);
    }
    Ok(OpenedArchive::Zip(archive))
}

/// A RAR, by its signature, or an ISO 9660 image, by its first volume
/// descriptor; a file named as either that is none is not read as a ZIP.
fn open_rar_or_iso(
    opener: &Arc<dyn ArchiveOpener>,
    uri: &str,
    name: &str,
    start: &[u8],
    stream: &mut Box<dyn ArchiveStream>,
    cancel: &Cancellation,
) -> Result<Option<OpenedArchive>, ArchiveError> {
    if start.starts_with(RAR_SIGNATURE) {
        let packed = stream.seek(SeekFrom::End(0))?;
        let archive = RarArchive::open(Arc::clone(opener), uri, packed, MAX_MEMBERS, cancel)
            .map_err(|error| error.unless_cancelled(cancel))?;
        return Ok(Some(OpenedArchive::Rar(archive)));
    }
    if has_rar_name(name) {
        return Err(ArchiveError::DamagedRar);
    }
    if super::iso::has_signature(stream.as_mut())? {
        let stream = std::mem::replace(stream, Box::new(std::io::Cursor::new(Vec::new())));
        let archive =
            IsoArchive::open(stream, MAX_MEMBERS, cancel).map_err(|error| error.unless_cancelled(cancel))?;
        return Ok(Some(OpenedArchive::Iso(archive)));
    }
    if has_iso_name(name) {
        return Err(ArchiveError::DamagedIso);
    }
    Ok(None)
}

/// The first bytes of `stream`, enough to tell a 7z or a TAR's
/// compression from a ZIP. The stream is left at its start.
fn first_bytes(stream: &mut Box<dyn ArchiveStream>) -> Result<Vec<u8>, ArchiveError> {
    let mut start = Vec::with_capacity(TAR_SIGNATURE_END);
    stream
        .as_mut()
        .take(TAR_SIGNATURE_END as u64)
        .read_to_end(&mut start)?;
    stream.seek(SeekFrom::Start(0))?;
    Ok(start)
}
