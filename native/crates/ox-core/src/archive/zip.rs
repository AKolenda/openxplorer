// SPDX-License-Identifier: AGPL-3.0-only
//! A read-only ZIP reader with the behaviour of Python's `zipfile`, which
//! `v2.0.0:desktop/archives.py` and `v2.0.0:desktop/zip_extraction.py` rely on.
//!
//! The archive services refuse members by the exact rules of the Python
//! app, so the reader reports what `zipfile` reports: every member of the
//! central directory in order (duplicates included, which general-purpose
//! ZIP crates merge), the name before and after `zipfile`'s clean-up, and
//! the raw Unix mode, flags and method. Decompression uses the `flate2`,
//! `bzip2` and `lzma-rust2` crates. Password-protected members are read
//! with `ZipCrypto` or `WinZip` AES, which Python's `zipfile` lacks.
//!
//! | Module | Responsibility |
//! |---|---|
//! | `aes` | `WinZip` AES encryption (AE-1 and AE-2): decrypting and encrypting |
//! | `directory` | Finding and reading the central directory (`_RealGetContents`) |
//! | `extra` | ZIP64 sizes and Info-ZIP Unicode names (`_decodeExtra`) |
//! | `member` | One member's metadata (`ZipInfo`) |
//! | `names` | Name decoding: UTF-8 or code page 437, cut at NUL |
//! | `python_repr` | Names in messages, quoted as Python's `repr` quotes them |
//! | `reader` | Local header checks, decompression and CRC (`ZipExtFile`) |
//! | `records` | The fixed-size ZIP records and their fields |
//! | `error` | [`ZipFormatError`]: damaged or unsupported archives |

pub(in crate::archive) mod aes;
mod crypto;
mod directory;
mod error;
mod extra;
mod member;
mod names;
mod python_repr;
mod reader;
mod records;

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};

pub use error::{Zip64Field, ZipFormatError};
use extra::kept_fields;
pub(crate) use member::{
    CompressionMethod, DosDateTime, Encryption, MemberFileType, SevenZipCoding, ZipMember,
};
pub(crate) use names::utf8_comment;
pub(crate) use reader::MemberReader;
use reader::{local_extra, raw_data};

use crate::archive::pool::OrderedPool;
use crate::archive::source::{holds_more_than_zeros, UntilCancelled};
use crate::archive::{ArchiveError, ArchivePassword};
use crate::transfer::Cancellation;
use directory::read_directory;

/// What starts a ZIP written for several disks that then needed one.
const DISK_MARKS: [&[u8]; 2] = [b"PK\x07\x08", b"PK00"];

/// What a ZIP records of a member that the app shows nowhere but keeps when
/// it changes the archive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MemberDetails {
    /// Whether it is text, as the program that packed it thought.
    pub(crate) internal_attributes: u16,
    /// Its extra fields in the central directory.
    pub(crate) extra: Box<[u8]>,
    pub(crate) comment: Box<[u8]>,
}

/// An open ZIP archive: its members, and the source to read their data
/// from.
#[derive(Debug)]
pub(crate) struct ZipArchive<S> {
    source: S,
    members: Vec<ZipMember>,
    details: Vec<MemberDetails>,
    /// Added to a recorded offset, gives the file position.
    shift: i128,
    /// The archive's own comment, as stored.
    comment: Vec<u8>,
    /// The file positions of the directory and after the archive.
    directory_start: u64,
    end: u64,
    cancel: Cancellation,
    /// The keys derived ahead ([`Self::derive_keys`]), by member, and the
    /// password they come from.
    keys: HashMap<usize, aes::Keys>,
    keys_password: Option<ArchivePassword>,
}

impl<S: Read + Seek> ZipArchive<S> {
    /// Reads the central directory of the archive in `source`. A failure
    /// after the user cancelled is reported as the cancellation: GIO aborts
    /// a cancelled read with an error of its own.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::DirectoryTooLarge`], a [`ZipFormatError`], the
    /// source's read error or [`ArchiveError::Cancelled`].
    pub(crate) fn open(mut source: S, cancel: &Cancellation) -> Result<Self, ArchiveError> {
        let directory = read_directory(&mut source).map_err(|error| error.unless_cancelled(cancel))?;
        Ok(Self {
            source,
            members: directory.members,
            details: directory.details,
            shift: directory.shift,
            comment: directory.comment,
            directory_start: directory.start,
            end: directory.end,
            cancel: cancel.clone(),
            keys: HashMap::new(),
            keys_password: None,
        })
    }

    /// Every member, in central directory order.
    pub(crate) fn members(&self) -> &[ZipMember] {
        &self.members
    }

    /// The archive's own comment, as stored; empty when it has none.
    pub(crate) fn comment(&self) -> &[u8] {
        &self.comment
    }

    /// Whether the file holds anything but zeros in front of the first
    /// member or behind the archive ([`OpenedArchive::holds_other_data`]).
    /// The mark of an archive once meant for several disks is nothing.
    ///
    /// [`OpenedArchive::holds_other_data`]: super::source::OpenedArchive::holds_other_data
    ///
    /// # Errors
    ///
    /// The source's read error, or [`ArchiveError::Cancelled`].
    pub(crate) fn holds_other_data(&mut self) -> Result<bool, ArchiveError> {
        let first = self.members.iter().map(|member| member.header_offset).min();
        let first = first.map(|offset| i128::from(offset) + self.shift);
        let first = first.map_or(self.directory_start, |first| u64::try_from(first).unwrap_or(0));
        self.source.seek(SeekFrom::Start(0))?;
        let mut mark = Vec::new();
        self.source.by_ref().take(first.min(4)).read_to_end(&mut mark)?;
        let is_mark = first == 4 && DISK_MARKS.contains(&mark.as_slice());
        let in_front = if is_mark { 0 } else { first };
        for (start, length) in [(0, in_front), (self.end, u64::MAX)] {
            self.source.seek(SeekFrom::Start(start))?;
            let rest = UntilCancelled(&mut self.source, &self.cancel);
            let holds = holds_more_than_zeros(rest, length);
            if holds.map_err(|error| ArchiveError::from(error).unless_cancelled(&self.cancel))? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Starts reading the data of the member at `index` in
    /// [`Self::members`], decrypting it with `password` when it is
    /// encrypted.
    ///
    /// # Errors
    ///
    /// See [`MemberReader`]; a local header before the start of the file is
    /// [`ZipFormatError::BadHeaderSignature`].
    ///
    /// # Panics
    ///
    /// When `index` is not an index of [`Self::members`].
    pub(crate) fn open_member(
        &mut self,
        index: usize,
        password: Option<&ArchivePassword>,
    ) -> Result<MemberReader<'_>, ArchiveError> {
        let member = &self.members[index];
        let position = i128::from(member.header_offset) + self.shift;
        let header_position = u64::try_from(position).map_err(|_| ZipFormatError::BadHeaderSignature)?;
        let password = password.map(|password| {
            let is_theirs = self.keys_password.as_ref() == Some(password);
            (password, self.keys.get(&index).filter(|_| is_theirs))
        });
        MemberReader::open(&mut self.source, member, header_position, password, &self.cancel)
    }

    /// Whether [`Self::derive_keys`] found that its password opens the
    /// member at `index`.
    pub(crate) fn has_keys(&self, index: usize) -> bool {
        self.keys.contains_key(&index)
    }

    /// Derives, on the workers of `pool`, the keys of the members at
    /// `indexes` that are encrypted with AES, each of which takes 1,000
    /// rounds, for [`Self::open_member`] to use with the same `password`.
    /// Only those the password opens are kept: whatever is wrong with
    /// another member, `open_member` says as if this had not been called.
    ///
    /// # Errors
    ///
    /// Only [`ArchiveError::Cancelled`].
    pub(crate) fn derive_keys(
        &mut self,
        indexes: &[usize],
        password: &ArchivePassword,
        pool: &mut OrderedPool<Option<aes::Keys>>,
    ) -> Result<(), ArchiveError> {
        if self.keys_password.as_ref() != Some(password) {
            self.keys.clear();
            self.keys_password = Some(password.clone());
        }
        let mut derived = Vec::new();
        for &index in indexes {
            let member = &self.members[index];
            let CompressionMethod::Aes(method) = member.method else {
                continue;
            };
            // What `open_member` looks at besides the password.
            let opens = member.encryption() == Encryption::Aes
                && member.compressed_size >= method.overhead()
                && matches!(
                    CompressionMethod::from_number(method.method),
                    CompressionMethod::Stored | CompressionMethod::Deflated | CompressionMethod::Bzip2
                );
            if !opens {
                continue;
            }
            let Ok((salt, verifier)) = self
                .open_raw(index)
                .and_then(|mut data| Ok(aes::read_start(&mut data, method)?))
            else {
                continue;
            };
            let password = password.clone();
            pool.submit(move || {
                let keys = aes::Keys::derive(password.bytes(), &salt, method);
                (keys.verifier() == verifier).then_some(keys)
            });
            derived.push(index);
        }
        for index in derived {
            self.cancel.check()?;
            if let Some(Ok(Some(keys))) = pool.next() {
                self.keys.insert(index, keys);
            }
        }
        Ok(())
    }

    /// What else the archive records of the member at `index`, for a copy of
    /// it in another archive, and the extra fields in front of its data. A
    /// `renamed` copy has no other name in them.
    ///
    /// # Errors
    ///
    /// The source's read error.
    ///
    /// # Panics
    ///
    /// When `index` is not an index of [`Self::members`].
    pub(crate) fn details(
        &mut self,
        index: usize,
        renamed: bool,
    ) -> Result<(MemberDetails, Vec<u8>), ArchiveError> {
        let position = i128::from(self.members[index].header_offset) + self.shift;
        let position = u64::try_from(position).map_err(|_| ZipFormatError::BadHeaderSignature)?;
        let local =
            local_extra(&mut self.source, position).map_err(|error| error.unless_cancelled(&self.cancel))?;
        let details = &self.details[index];
        let kept = MemberDetails {
            extra: kept_fields(&details.extra, renamed).into(),
            ..details.clone()
        };
        Ok((kept, kept_fields(&local, renamed)))
    }

    /// The compressed bytes of the member at `index`, exactly as stored,
    /// after the checks [`Self::open_member`] makes of its local header.
    ///
    /// # Errors
    ///
    /// See [`Self::open_member`].
    ///
    /// # Panics
    ///
    /// When `index` is not an index of [`Self::members`].
    pub(crate) fn open_raw(&mut self, index: usize) -> Result<std::io::Take<&mut S>, ArchiveError> {
        let member = &self.members[index];
        let position = i128::from(member.header_offset) + self.shift;
        let header_position = u64::try_from(position).map_err(|_| ZipFormatError::BadHeaderSignature)?;
        raw_data(&mut self.source, member, header_position)
            .map_err(|error| error.unless_cancelled(&self.cancel))
    }
}
