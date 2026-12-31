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
use std::io::{Read, Seek};

pub use error::{Zip64Field, ZipFormatError};
pub(crate) use member::{
    CompressionMethod, DosDateTime, Encryption, MemberFileType, SevenZipCoding, ZipMember,
};
use reader::raw_data;
pub(crate) use reader::MemberReader;

use crate::archive::pool::OrderedPool;
use crate::archive::{ArchiveError, ArchivePassword};
use crate::transfer::Cancellation;
use directory::read_directory;

/// An open ZIP archive: its members, and the source to read their data
/// from.
#[derive(Debug)]
pub(crate) struct ZipArchive<S> {
    source: S,
    members: Vec<ZipMember>,
    /// Added to a recorded offset, gives the file position.
    shift: i128,
    /// The archive's own comment, as stored.
    comment: Vec<u8>,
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
            shift: directory.shift,
            comment: directory.comment,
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
