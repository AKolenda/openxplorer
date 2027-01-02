// SPDX-License-Identifier: AGPL-3.0-only
//! Reading one member's data. Ports `ZipFile.open` and `ZipExtFile` of
//! Python's `zipfile`.
//!
//! Before any data is read, the local header must carry the name the
//! central directory records, and the data must end before the next
//! member starts (the overlapping-members ZIP bomb). The data is then
//! decompressed, never yielding more than the member's declared size, and
//! its CRC-32 is checked when the member ends: a corrupt member fails
//! instead of passing damaged bytes on. A `WinZip` AES member's
//! authentication code is checked too; an AE-2 member, which records no
//! CRC-32, has only that check.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;

use super::aes::{self, Authentication, Keys};
use super::crypto::{self, Decrypting};
use super::error::ZipFormatError;
use super::member::{CompressionMethod, Encryption, ZipMember};
use super::names::decode_name;
use super::records::LocalHeader;
use crate::archive::{ArchiveError, ArchivePassword, MAX_DECODER_MEMORY_KIB};
use crate::transfer::Cancellation;

/// General purpose flag bit 5: compressed patched data.
const COMPRESSED_PATCHED_DATA_FLAG: u16 = 1 << 5;
/// General purpose flag bit 6: strong encryption.
const STRONG_ENCRYPTION_FLAG: u16 = 1 << 6;
/// The LZMA properties in front of ZIP LZMA data: the lc/lp/pb byte and the
/// dictionary size.
const LZMA_PROPERTIES_SIZE: usize = 5;

/// A member's decompressed data, read in chunks.
pub(crate) struct MemberReader<'a> {
    decompressed: Box<dyn Read + 'a>,
    name: String,
    /// Decompressed bytes the member may still yield.
    remaining: u64,
    checksum: crc32fast::Hasher,
    /// The CRC-32 the data must have; `None` for an AE-2 member, which
    /// records none.
    expected_checksum: Option<u32>,
    finished: bool,
    /// The data was decrypted with `ZipCrypto`: damaged data then means a
    /// wrong password.
    decrypted: bool,
    /// The verdict of an AES member's authentication code.
    authentication: Option<Arc<Authentication>>,
    cancel: Cancellation,
}

impl<'a> MemberReader<'a> {
    /// Checks `member`'s local header at file position `header_position`
    /// and starts decompressing its data, decrypting it with `password`
    /// when it is encrypted, or with the keys already derived from it, when
    /// they are given and are this member's. A read that fails after `cancel` was
    /// cancelled reports the cancellation.
    ///
    /// # Errors
    ///
    /// A [`ZipFormatError`] for a damaged header, a name that differs from
    /// the central directory's, overlapping data, flags or a compression
    /// method `zipfile` does not support, or an encrypted member; the
    /// source's read error or [`ArchiveError::Cancelled`]. An encrypted
    /// member without `password` is [`ArchiveError::PasswordRequired`],
    /// one whose header or AES verifier the password does not match is
    /// [`ArchiveError::WrongPassword`], and strong encryption or an
    /// unknown AES variant is [`ArchiveError::UnsupportedEncryption`].
    pub(super) fn open<S: Read + Seek>(
        source: &'a mut S,
        member: &ZipMember,
        header_position: u64,
        password: Option<(&ArchivePassword, Option<&Keys>)>,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        Self::start(source, member, header_position, password, cancel)
            .map_err(|error| error.unless_cancelled(cancel))
    }

    /// [`Self::open`] without the cancellation check of its errors.
    fn start<S: Read + Seek>(
        source: &'a mut S,
        member: &ZipMember,
        header_position: u64,
        password: Option<(&ArchivePassword, Option<&Keys>)>,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        let encryption = member.encryption();
        if encryption == Encryption::Unsupported {
            return Err(ArchiveError::UnsupportedEncryption);
        }
        if matches!(encryption, Encryption::Traditional | Encryption::Aes) && password.is_none() {
            return Err(ArchiveError::PasswordRequired);
        }
        source.seek(SeekFrom::Start(header_position))?;
        let header = read_local_header(source)?;
        let mut raw_name = Vec::new();
        source
            .by_ref()
            .take(u64::from(header.name_length))
            .read_to_end(&mut raw_name)?;
        source.seek(SeekFrom::Current(i64::from(header.extra_length)))?;
        check_flags(member)?;
        check_local_name(member, &raw_name, header.flags)?;
        check_no_overlap(member, &header)?;
        let mut authentication = None;
        let decompressed = match (password, member.method) {
            (Some((password, keys)), CompressionMethod::Aes(method)) => {
                let stored = source.take(member.compressed_size);
                let opened = aes::open(stored, password.bytes(), method, member.compressed_size, keys)
                    .map_err(|error| match error.kind() {
                        io::ErrorKind::UnexpectedEof => ArchiveError::from(ZipFormatError::TruncatedHeader),
                        _ => ArchiveError::from(error),
                    })?;
                let (plain, verdict) = opened.ok_or(ArchiveError::WrongPassword)?;
                authentication = Some(verdict);
                decompressor(member, CompressionMethod::from_number(method.method), plain)?
            }
            (Some((password, _)), _) if encryption == Encryption::Traditional => {
                let mut encryption_header = [0u8; crypto::HEADER_LENGTH];
                read_encryption_header(source, &mut encryption_header)?;
                let keys = crypto::open_header(
                    password.bytes(),
                    &mut encryption_header,
                    member.encryption_check_byte(),
                )
                .ok_or(ArchiveError::WrongPassword)?;
                // The member's compressed size counts the header.
                let data = source.take(
                    member
                        .compressed_size
                        .saturating_sub(crypto::HEADER_LENGTH as u64),
                );
                decompressor(member, member.method, Decrypting::new(data, keys))?
            }
            _ => decompressor(member, member.method, source.take(member.compressed_size))?,
        };
        let records_crc = match member.method {
            CompressionMethod::Aes(method) => method.records_crc(),
            _ => true,
        };
        Ok(Self {
            decompressed,
            name: member.name.clone(),
            remaining: member.size,
            checksum: crc32fast::Hasher::new(),
            expected_checksum: records_crc.then_some(member.crc32),
            finished: false,
            decrypted: encryption == Encryption::Traditional,
            authentication,
            cancel: cancel.clone(),
        })
    }

    /// Decompresses `data`, the bytes of the unencrypted `member` as
    /// [`raw_data`] gives them after checking its local header.
    ///
    /// # Errors
    ///
    /// A compression method `zipfile` does not support, or damaged data.
    pub(crate) fn of_raw(
        data: impl Read + 'a,
        member: &ZipMember,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        Ok(Self {
            decompressed: decompressor(member, member.method, data)?,
            name: member.name.clone(),
            remaining: member.size,
            checksum: crc32fast::Hasher::new(),
            expected_checksum: Some(member.crc32),
            finished: false,
            decrypted: false,
            authentication: None,
            cancel: cancel.clone(),
        })
    }

    /// Reads the next decompressed bytes into `buffer` and returns how many
    /// were read; 0 once the member has ended.
    ///
    /// # Errors
    ///
    /// [`ZipFormatError::BadCrc`] when the member ends with data that does
    /// not match its checksum, [`ZipFormatError::CorruptData`] for data
    /// that cannot be decompressed, the source's read error, or
    /// [`ArchiveError::Cancelled`] for a read that failed after the user
    /// cancelled.
    pub(crate) fn read_chunk(&mut self, buffer: &mut [u8]) -> Result<usize, ArchiveError> {
        if self.finished {
            return Ok(0);
        }
        let allowed = usize::try_from(self.remaining).unwrap_or(usize::MAX);
        let window = buffer.len().min(allowed);
        let count = if window == 0 {
            0
        } else {
            self.decompressed
                .read(&mut buffer[..window])
                .map_err(|error| self.read_failure(error))?
        };
        self.checksum.update(&buffer[..count]);
        self.remaining -= count as u64;
        if count == 0 || self.remaining == 0 {
            self.finish()?;
        }
        Ok(count)
    }

    /// Ends the member and checks what it yielded against its CRC-32 and,
    /// for an AES member, its authentication code.
    fn finish(&mut self) -> Result<(), ArchiveError> {
        self.finished = true;
        if let Some(authentication) = self.authentication.clone() {
            // An empty file is never read, and a decompressor may stop
            // before the last byte: reading on reaches the code, and a
            // well-formed member yields nothing more.
            if !authentication.is_authentic() {
                let mut rest = [0u8; 1];
                let more = self
                    .decompressed
                    .read(&mut rest)
                    .map_err(|error| self.read_failure(error))?;
                if more != 0 || !authentication.is_authentic() {
                    return Err(ZipFormatError::BadCrc(self.name.clone()).into());
                }
            }
        }
        let checksum = std::mem::take(&mut self.checksum).finalize();
        if self.expected_checksum.is_none_or(|expected| checksum == expected) {
            Ok(())
        } else if self.decrypted {
            // One wrong password in 256 passes the header's check byte.
            Err(ArchiveError::WrongPassword)
        } else {
            Err(ZipFormatError::BadCrc(self.name.clone()).into())
        }
    }

    /// Sorts a decompressor failure: damaged data, or a failing source.
    fn read_failure(&self, error: io::Error) -> ArchiveError {
        let failure: ArchiveError = match error.kind() {
            io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput | io::ErrorKind::UnexpectedEof
                if self.decrypted =>
            {
                ArchiveError::WrongPassword
            }
            io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput | io::ErrorKind::UnexpectedEof => {
                ZipFormatError::CorruptData {
                    name: self.name.clone(),
                    detail: error.to_string(),
                }
                .into()
            }
            _ => error.into(),
        };
        failure.unless_cancelled(&self.cancel)
    }
}

/// Reads and checks the fixed part of a local header.
fn read_local_header(source: &mut impl Read) -> Result<LocalHeader, ArchiveError> {
    let mut bytes = [0u8; LocalHeader::SIZE];
    source
        .read_exact(&mut bytes)
        .map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => ZipFormatError::TruncatedHeader.into(),
            _ => ArchiveError::from(error),
        })?;
    let header = LocalHeader::parse(&bytes);
    if header.signature != LocalHeader::SIGNATURE {
        return Err(ZipFormatError::BadHeaderSignature.into());
    }
    Ok(header)
}

/// Reads the 12-byte encryption header in front of an encrypted member's
/// data; an archive that ends inside it is damaged.
fn read_encryption_header(source: &mut impl Read, header: &mut [u8]) -> Result<(), ArchiveError> {
    source.read_exact(header).map_err(|error| match error.kind() {
        io::ErrorKind::UnexpectedEof => ZipFormatError::TruncatedHeader.into(),
        _ => ArchiveError::from(error),
    })
}

/// Refuses the flags `zipfile` cannot read.
fn check_flags(member: &ZipMember) -> Result<(), ZipFormatError> {
    if member.flags & COMPRESSED_PATCHED_DATA_FLAG != 0 {
        return Err(ZipFormatError::CompressedPatchedData);
    }
    if member.flags & STRONG_ENCRYPTION_FLAG != 0 {
        return Err(ZipFormatError::StrongEncryption);
    }
    Ok(())
}

/// Refuses a local header that names another file than the directory: the
/// two names are how one archive can show one file and extract another.
fn check_local_name(member: &ZipMember, raw_name: &[u8], flags: u16) -> Result<(), ZipFormatError> {
    let local_name = decode_name(raw_name, flags)?;
    if local_name == member.original_name {
        return Ok(());
    }
    Err(ZipFormatError::NameMismatch {
        directory: member.original_name.clone(),
        header: raw_name.to_vec(),
    })
}

/// Checks `member`'s local header at file position `header_position` as
/// [`MemberReader::open`] does, and returns its compressed bytes exactly
/// as stored, for copying the member unchanged into another archive.
///
/// # Errors
///
/// A [`ZipFormatError`] for a damaged header, a name that differs from
/// the central directory's or overlapping data, or the source's read
/// error.
pub(super) fn raw_data<'a, S: Read + Seek>(
    source: &'a mut S,
    member: &ZipMember,
    header_position: u64,
) -> Result<io::Take<&'a mut S>, ArchiveError> {
    source.seek(SeekFrom::Start(header_position))?;
    let header = read_local_header(source)?;
    let mut raw_name = Vec::new();
    source
        .by_ref()
        .take(u64::from(header.name_length))
        .read_to_end(&mut raw_name)?;
    source.seek(SeekFrom::Current(i64::from(header.extra_length)))?;
    check_flags(member)?;
    check_local_name(member, &raw_name, header.flags)?;
    check_no_overlap(member, &header)?;
    Ok(source.take(member.compressed_size))
}

/// The extra fields of the local header at `header_position`.
///
/// # Errors
///
/// A damaged header, or the source's read error.
pub(super) fn local_extra(
    source: &mut (impl Read + Seek),
    header_position: u64,
) -> Result<Vec<u8>, ArchiveError> {
    source.seek(SeekFrom::Start(header_position))?;
    let header = read_local_header(source)?;
    source.seek(SeekFrom::Current(i64::from(header.name_length)))?;
    let mut extra = Vec::new();
    source
        .by_ref()
        .take(u64::from(header.extra_length))
        .read_to_end(&mut extra)?;
    Ok(extra)
}

/// Refuses data that would run into the next member or the directory.
fn check_no_overlap(member: &ZipMember, header: &LocalHeader) -> Result<(), ZipFormatError> {
    let header_length =
        LocalHeader::SIZE as u64 + u64::from(header.name_length) + u64::from(header.extra_length);
    let data_end = member
        .header_offset
        .saturating_add(header_length)
        .saturating_add(member.compressed_size);
    if data_end > member.data_limit {
        return Err(ZipFormatError::OverlappedEntries(member.original_name.clone()));
    }
    Ok(())
}

/// The decompressor for `method`, `member`'s method or, under AES, the
/// one its data is compressed with, over its compressed bytes.
fn decompressor<'a, R: Read + 'a>(
    member: &ZipMember,
    method: CompressionMethod,
    compressed: R,
) -> Result<Box<dyn Read + 'a>, ArchiveError> {
    match method {
        CompressionMethod::Stored => Ok(Box::new(compressed)),
        CompressionMethod::Deflated => Ok(Box::new(flate2::read::DeflateDecoder::new(compressed))),
        CompressionMethod::Bzip2 => Ok(Box::new(bzip2::read::BzDecoder::new(compressed))),
        CompressionMethod::Lzma => lzma_decompressor(member, compressed),
        CompressionMethod::Other(_)
        | CompressionMethod::SevenZip(_)
        | CompressionMethod::Rar
        | CompressionMethod::Aes(_) => Err(ZipFormatError::UnsupportedMethod.into()),
    }
}

/// ZIP's LZMA data starts with a version (2 bytes), the properties' size
/// (2 bytes) and the properties, followed by a raw LZMA stream. The stream
/// is read to the member's declared size. Decoder working memory is
/// checked separately: the allowed output size can be several gigabytes.
fn lzma_decompressor<'a, R: Read + 'a>(
    member: &ZipMember,
    mut compressed: R,
) -> Result<Box<dyn Read + 'a>, ArchiveError> {
    let corrupt = |detail: String| ZipFormatError::CorruptData {
        name: member.name.clone(),
        detail,
    };
    let mut header = [0u8; 4];
    compressed
        .read_exact(&mut header)
        .map_err(|error| corrupt(error.to_string()))?;
    let properties_size = u16::from_le_bytes([header[2], header[3]]);
    if usize::from(properties_size) != LZMA_PROPERTIES_SIZE {
        return Err(corrupt("Invalid or unsupported options".to_owned()).into());
    }
    let mut properties = [0u8; LZMA_PROPERTIES_SIZE];
    compressed
        .read_exact(&mut properties)
        .map_err(|error| corrupt(error.to_string()))?;
    let [literal_properties, dictionary @ ..] = properties;
    let dictionary_size = u32::from_le_bytes(dictionary);
    // LzmaReader limits its history to the declared output length. Keep
    // accepting a small member with a larger advertised dictionary, while
    // bounding both its actual dictionary and probability tables.
    let output_size = u32::try_from(member.size).unwrap_or(u32::MAX);
    let memory =
        lzma_rust2::lzma_get_memory_usage_by_props(dictionary_size.min(output_size), literal_properties)
            .map_err(|error| corrupt(error.to_string()))?;
    if memory > MAX_DECODER_MEMORY_KIB {
        return Err(ArchiveError::DecoderMemoryLimit);
    }
    let reader = lzma_rust2::LzmaReader::new_with_props(
        compressed,
        member.size,
        literal_properties,
        dictionary_size,
        None,
    )
    .map_err(|error| corrupt(error.to_string()))?;
    Ok(Box::new(reader))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::zip::member::DosDateTime;

    fn lzma_member(size: u64) -> ZipMember {
        ZipMember {
            name: "example.txt".to_owned(),
            original_name: "example.txt".to_owned(),
            flags: 0,
            method: CompressionMethod::Lzma,
            crc32: 0,
            compressed_size: 14,
            size,
            header_offset: 0,
            data_limit: 14,
            external_attributes: 0,
            version_made_by: 0,
            modified: DosDateTime { date: 0x21, time: 0 },
        }
    }

    #[test]
    fn zip_lzma_memory_is_checked_before_reading_compressed_data() {
        // A ZIP LZMA properties header only: no range-coder bytes. The
        // memory error must precede reading or allocating for the member.
        let mut header = vec![9, 4, 5, 0, 93];
        header.extend_from_slice(&(128u32 * 1024 * 1024).to_le_bytes());
        let mut source = header.as_slice();
        let member = lzma_member(128 * 1024 * 1024);
        let result = lzma_decompressor(&member, (&mut source).take(9));
        assert!(matches!(result, Err(ArchiveError::DecoderMemoryLimit)));
    }

    #[test]
    fn small_zip_lzma_members_keep_their_output_bounded_dictionary() {
        let mut header = vec![9, 4, 5, 0, 93];
        header.extend_from_slice(&(128u32 * 1024 * 1024).to_le_bytes());
        // Range-coder initialization; only construction is exercised here.
        header.extend_from_slice(&[0; 5]);
        let mut source = header.as_slice();
        let member = lzma_member(1);
        assert!(lzma_decompressor(&member, (&mut source).take(14)).is_ok());
    }
}
