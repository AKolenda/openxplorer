// SPDX-License-Identifier: AGPL-3.0-only
//! Writing the ZIP format: local headers, deflated data with data
//! descriptors, the central directory and its end record.
//!
//! The layout is the one of PKWARE's APPNOTE 6.3, as Python's `zipfile`
//! and every archive manager read it. File names are UTF-8 (flag bit 11),
//! files are deflated and followed by a data descriptor (flag bit 3), so
//! each file is read once, and folders are stored empty. ZIP64 records
//! (APPNOTE 4.3.14 to 4.3.16 and 4.5.3) are written only where a value
//! needs them, as Python's `zipfile` writes them: a file of 4 GiB or more
//! gets the ZIP64 extra field in its local header and 8-byte sizes in its
//! data descriptor, a size or offset past 4 GiB goes into the central
//! directory's ZIP64 extra field, and an archive with 65,535 entries or
//! more, or a directory past 4 GiB, ends with the ZIP64 end records.
//!
//! Every item is recorded as made on Unix, with its Unix permissions in the
//! upper half of the external attributes, as Info-ZIP writes them, and the
//! DOS folder and read-only bits in the lower half, which Windows reads.
//!
//! With a password, every file is encrypted with `WinZip` AES (AE-2,
//! AES-256), as 7-Zip writes a password-protected ZIP: method 99, the AES
//! extra field in both headers, flag bit 0, and no CRC-32. Folders hold no
//! data and stay unencrypted. Names, sizes and times are never encrypted
//! in a ZIP, so anyone can still list it.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};

use flate2::write::DeflateEncoder;
use flate2::Compression;

use super::chunks::{deflate, read_part, Packing, Parts, DEFLATE_PART};
use crate::archive::pool::OrderedPool;
use crate::archive::zip::aes::{AesMethod, Encrypting, Keys, AES_METHOD, AES_VERSION_NEEDED};
use crate::archive::zip::{utf8_comment, MemberDetails};
use crate::archive::{ArchiveError, ArchivePassword};
use crate::transfer::Cancellation;

/// `PK\x03\x04`: a local file header.
const LOCAL_HEADER_SIGNATURE: u32 = 0x0403_4b50;
/// `PK\x01\x02`: a central directory header.
const CENTRAL_HEADER_SIGNATURE: u32 = 0x0201_4b50;
/// `PK\x07\x08`: a data descriptor.
const DATA_DESCRIPTOR_SIGNATURE: u32 = 0x0807_4b50;
/// `PK\x05\x06`: the end of the central directory.
const END_SIGNATURE: u32 = 0x0605_4b50;
/// `PK\x06\x06`: the ZIP64 end of the central directory.
const ZIP64_END_SIGNATURE: u32 = 0x0606_4b50;
/// `PK\x06\x07`: the locator of the ZIP64 end record.
const ZIP64_LOCATOR_SIGNATURE: u32 = 0x0706_4b50;
/// The header id of the ZIP64 extended information extra field.
const ZIP64_EXTRA_ID: u16 = 0x0001;
/// Version 2.0: deflate and folders.
const VERSION_NEEDED: u16 = 20;
/// Version 4.5: ZIP64.
const ZIP64_VERSION_NEEDED: u16 = 45;
/// A 32-bit field holding this value is found in the ZIP64 extra field.
const MARKER_32: u32 = u32::MAX;
/// An entry count holding this value is found in the ZIP64 end record.
const MARKER_16: u16 = u16::MAX;
/// Made on Unix (3) with version 2.0 (0x14), so readers apply the Unix
/// modes below.
const VERSION_MADE_BY: u16 = (3 << 8) | 0x14;
/// Bit 3: sizes and CRC follow the data. Bit 11: the name is UTF-8.
const FILE_FLAGS: u16 = 0x0808;
/// Bit 11 only: a folder has no data and so no descriptor.
const FOLDER_FLAGS: u16 = 0x0800;
/// Bit 0: the member is encrypted.
const ENCRYPTED_FLAG: u16 = 0x0001;
/// Compression method 0: stored.
const STORED: u16 = 0;
/// Compression method 8: deflated.
const DEFLATED: u16 = 8;
/// The Unix type of a folder, and of a file.
const FOLDER_TYPE: u32 = 0o040_000;
const FILE_TYPE: u32 = 0o100_000;
/// The DOS attributes of a folder, and of a file nobody may change.
const DOS_FOLDER: u32 = 0x10;
const DOS_READ_ONLY: u32 = 0x01;
/// The chunk size for reading a file.
const CHUNK_BYTES: usize = 64 * 1024;

/// A folder's external attributes: its Unix type and permissions, and the
/// DOS folder bit.
fn folder_attributes(mode: u32) -> u32 {
    ((FOLDER_TYPE | recorded_mode(mode)) << 16) | DOS_FOLDER
}

/// A file's external attributes: its Unix type and permissions, and for
/// Windows the read-only bit of one its owner may not change.
fn file_attributes(mode: u32) -> u32 {
    let read_only = if mode & 0o200 == 0 { DOS_READ_ONLY } else { 0 };
    ((FILE_TYPE | recorded_mode(mode)) << 16) | read_only
}

/// The permissions recorded for an item of `mode`. An item nobody may read
/// is recorded as one only its owner may: a recorded 0 means that nothing
/// is known of an item, which would open it to others when extracted.
fn recorded_mode(mode: u32) -> u32 {
    let rights = mode & 0o777;
    if rights == 0 {
        0o400
    } else {
        mode & 0o7777
    }
}

/// An MS-DOS date and time, as ZIP headers store them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::archive) struct DosTime {
    /// `(year - 1980) << 9 | month << 5 | day`.
    pub date: u16,
    /// `hour << 11 | minute << 5 | second / 2`.
    pub time: u16,
}

impl DosTime {
    /// 1 January 1980, the earliest time a ZIP can store.
    pub(in crate::archive) const EARLIEST: DosTime = DosTime {
        date: (1 << 5) | 1,
        time: 0,
    };

    /// The local time `unix_seconds`, or [`Self::EARLIEST`] for a time a
    /// ZIP cannot store.
    pub(in crate::archive) fn from_unix_seconds(unix_seconds: Option<u64>) -> Self {
        let local = unix_seconds
            .and_then(|seconds| i64::try_from(seconds).ok())
            .and_then(|seconds| glib::DateTime::from_unix_local(seconds).ok());
        let Some(local) = local else {
            return Self::EARLIEST;
        };
        let Some(years_since_1980) = local
            .year()
            .checked_sub(1980)
            .filter(|years| (0..128).contains(years))
        else {
            return Self::EARLIEST;
        };
        let field = |value: i32| u16::try_from(value).unwrap_or(0);
        Self {
            date: (field(years_since_1980) << 9) | (field(local.month()) << 5) | field(local.day_of_month()),
            time: (field(local.hour()) << 11) | (field(local.minute()) << 5) | (field(local.second()) / 2),
        }
    }
}

/// What the central directory records about one entry.
#[derive(Debug)]
struct CentralRecord {
    name: String,
    /// The version and host that made it, which say how its external
    /// attributes are read.
    version_made_by: u16,
    /// The version needed to extract it, before ZIP64 raises it.
    version_needed: u16,
    flags: u16,
    method: u16,
    modified: DosTime,
    crc: u32,
    compressed_size: u64,
    size: u64,
    external_attributes: u32,
    local_header_offset: u64,
    /// The AES extra field of an encrypted file.
    aes: Option<AesMethod>,
}

/// What a copied member keeps besides [`RawMember`]: what the central
/// directory records of it, and the extra fields in front of its data.
#[derive(Debug, Default)]
pub(in crate::archive) struct MemberCopy {
    pub(in crate::archive) details: MemberDetails,
    pub(in crate::archive) local_extra: Vec<u8>,
}

/// The length of a header's extra fields, in the 16 bits it has.
fn extra_length(length: usize) -> Result<u16, ArchiveError> {
    u16::try_from(length).map_err(|_| ArchiveError::EditWouldLoseItems)
}

/// The general purpose flags a copied member keeps: bits 1 and 2, which
/// describe how its data was compressed.
const RAW_KEPT_FLAGS: u16 = 0b0110;

/// A member copied unchanged from another ZIP ([`ZipWriter::add_raw`]).
#[derive(Debug, Clone)]
pub(in crate::archive) struct RawMember {
    /// Its name, which may differ from the one it had.
    pub(in crate::archive) name: String,
    /// The general purpose flags it had.
    pub(in crate::archive) flags: u16,
    /// Its compression method's number.
    pub(in crate::archive) method: u16,
    /// The version needed to extract it.
    pub(in crate::archive) version_needed: u16,
    /// Its modification time, as stored.
    pub(in crate::archive) modified: DosTime,
    /// The CRC-32 of its uncompressed data.
    pub(in crate::archive) crc: u32,
    /// The size of its data as stored.
    pub(in crate::archive) compressed_size: u64,
    /// The size of its data uncompressed.
    pub(in crate::archive) size: u64,
    /// Its Unix mode and MS-DOS attributes.
    pub(in crate::archive) external_attributes: u32,
    /// The version and host that made it, which say how its external
    /// attributes are read: a Windows-made member keeps MS-DOS ones.
    pub(in crate::archive) version_made_by: u16,
}

/// The keys of the files to come, each its own, made side by side ahead of
/// them: one takes 1,000 rounds, longer than packing a small file.
struct KeysAhead {
    password: ArchivePassword,
    pool: OrderedPool<io::Result<Keys>>,
    files: usize,
}

impl KeysAhead {
    fn new(password: ArchivePassword) -> Self {
        Self {
            password,
            pool: OrderedPool::new(usize::MAX),
            files: 0,
        }
    }

    /// The next file's keys. No more are made ahead than there were files,
    /// so an archive of one file makes only its own.
    ///
    /// # Errors
    ///
    /// When the kernel's random source cannot be read.
    fn next(&mut self) -> Result<Keys, ArchiveError> {
        self.files += 1;
        while self.pool.len() < self.files && !self.pool.is_full() {
            let password = self.password.clone();
            self.pool
                .submit(move || Keys::of_new_member(password.bytes(), AesMethod::written(DEFLATED)));
        }
        let keys = self.pool.next().ok_or(ArchiveError::IncompleteWrite)?;
        Ok(keys??)
    }
}

/// Writes one ZIP archive to `W`, entry by entry.
pub(in crate::archive) struct ZipWriter<W: Write> {
    output: CountingWriter<W>,
    central: Vec<CentralRecord>,
    /// What else another archive recorded of the members copied from it, by
    /// their place in `central`.
    details: HashMap<usize, MemberDetails>,
    /// The deflate level, 1 (faster) to 9 (smaller).
    level: Compression,
    /// Sizes and offsets from this value on are written as ZIP64 values:
    /// `0xFFFF_FFFF`, the largest 32-bit field being the ZIP64 marker.
    zip64_threshold: u64,
    /// Encrypts every file with `WinZip` AES when set.
    keys: Option<Box<KeysAhead>>,
    /// The archive's own comment, as stored.
    comment: Vec<u8>,
}

impl<W: Write> ZipWriter<W> {
    /// A writer at the start of an empty archive.
    pub(in crate::archive) fn new(output: W) -> Self {
        Self {
            output: CountingWriter {
                inner: output,
                written: 0,
            },
            central: Vec::new(),
            details: HashMap::new(),
            level: Compression::default(),
            zip64_threshold: u64::from(MARKER_32),
            keys: None,
            comment: Vec::new(),
        }
    }

    /// The same writer, ending the archive with `comment`, the bytes of the
    /// comment another archive has.
    pub(in crate::archive) fn with_comment(mut self, comment: Vec<u8>) -> Self {
        self.comment = comment;
        self
    }

    /// The same writer, encrypting every file with `WinZip` AES-256 under
    /// `password`.
    pub(in crate::archive) fn with_password(mut self, password: ArchivePassword) -> Self {
        self.keys = Some(Box::new(KeysAhead::new(password)));
        self
    }

    /// The same writer, writing ZIP64 values from `threshold` bytes on,
    /// so tests can check archives past 4 GiB with a few bytes.
    #[cfg(test)]
    fn with_zip64_threshold(mut self, threshold: u64) -> Self {
        self.zip64_threshold = threshold;
        self
    }

    /// True when `value` must be written as a ZIP64 value.
    fn needs_zip64(&self, value: u64) -> bool {
        value >= self.zip64_threshold
    }

    /// The same writer deflating at `level`, 1 (faster) to 9 (smaller).
    pub(in crate::archive) fn with_level(mut self, level: u32) -> Self {
        self.level = Compression::new(level.clamp(1, 9));
        self
    }

    /// Adds the empty folder `name`, which ends with `/`, with the Unix
    /// permissions `mode`.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::TooLargeToCompress`] for a name over 65,535 bytes,
    /// or the output's error.
    pub(in crate::archive) fn add_folder(
        &mut self,
        name: &str,
        modified: DosTime,
        mode: u32,
    ) -> Result<(), ArchiveError> {
        let record = CentralRecord {
            name: name.to_owned(),
            version_made_by: VERSION_MADE_BY,
            version_needed: VERSION_NEEDED,
            flags: FOLDER_FLAGS,
            method: STORED,
            modified,
            crc: 0,
            compressed_size: 0,
            size: 0,
            external_attributes: folder_attributes(mode),
            local_header_offset: self.output.written,
            aes: None,
        };
        self.write_local_header(&record, false)?;
        self.central.push(record);
        Ok(())
    }

    /// Adds the file `name` with the Unix permissions `mode`, deflating what
    /// `content` yields; `expected_size` is its size when planned, which
    /// decides whether its local header
    /// announces ZIP64 sizes. `progress` hears the bytes read after each
    /// chunk.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::Cancelled`] once `cancel` is cancelled,
    /// [`ArchiveError::TooLargeToCompress`] for a name over 65,535 bytes or
    /// a file that grew past 4 GiB after it was planned smaller, or the
    /// error of reading `content` or writing the output.
    pub(in crate::archive) fn add_file(
        &mut self,
        name: &str,
        (modified, mode): (DosTime, u32),
        expected_size: u64,
        content: &mut dyn Read,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), ArchiveError> {
        let mut file = self.begin_file(name, (modified, mode), expected_size)?;
        let deflated = self.deflate(&mut file, content, cancel, progress)?;
        file.record.crc = deflated.crc;
        file.record.size = deflated.size;
        self.end_file(file)
    }

    /// Starts the file `name`: writes its local header and, with a
    /// password, what its encryption begins with. Its deflated data follows
    /// through [`Self::write_data`], then [`Self::end_file`].
    fn begin_file(
        &mut self,
        name: &str,
        (modified, mode): (DosTime, u32),
        expected_size: u64,
    ) -> Result<OpenFile, ArchiveError> {
        let aes = self.keys.is_some().then(|| AesMethod::written(DEFLATED));
        let (version_needed, flags, method) = match aes {
            Some(_) => (AES_VERSION_NEEDED, FILE_FLAGS | ENCRYPTED_FLAG, AES_METHOD),
            None => (VERSION_NEEDED, FILE_FLAGS, DEFLATED),
        };
        let record = CentralRecord {
            name: name.to_owned(),
            version_made_by: VERSION_MADE_BY,
            version_needed,
            flags,
            method,
            modified,
            crc: 0,
            compressed_size: 0,
            size: 0,
            external_attributes: file_attributes(mode),
            local_header_offset: self.output.written,
            aes,
        };
        // Deflate can make incompressible data a little larger, and AES
        // adds its salt, verifier and code.
        let overhead = 1024 + aes.map_or(0, AesMethod::overhead);
        let is_zip64 = self.needs_zip64(expected_size.saturating_add(expected_size / 64 + overhead));
        self.write_local_header(&record, is_zip64)?;
        let data_start = self.output.written;
        let encrypting = match &mut self.keys {
            Some(keys) => Some(Encrypting::start(&mut self.output, &keys.next()?)?),
            None => None,
        };
        Ok(OpenFile {
            record,
            is_zip64,
            data_start,
            encrypting,
        })
    }

    /// Writes `data`, the next deflated bytes of `file`.
    fn write_data(&mut self, file: &mut OpenFile, data: &[u8]) -> io::Result<()> {
        match &mut file.encrypting {
            Some(encrypting) => encrypting.write_all(&mut self.output, data),
            None => self.output.write_all(data),
        }
    }

    /// Ends `file`, whose CRC and size are filled in: writes the code of
    /// its encryption and its data descriptor.
    fn end_file(&mut self, file: OpenFile) -> Result<(), ArchiveError> {
        let OpenFile {
            mut record,
            is_zip64,
            data_start,
            encrypting,
        } = file;
        if let Some(encrypting) = encrypting {
            encrypting.finish(&mut self.output)?;
            // AE-2 records no CRC-32: the authentication code checks the
            // data.
            record.crc = 0;
        }
        record.compressed_size = self.output.written - data_start;
        let grew_past_4_gib = self.needs_zip64(record.size) || self.needs_zip64(record.compressed_size);
        if grew_past_4_gib && !is_zip64 {
            return Err(ArchiveError::TooLargeToCompress);
        }
        self.write_data_descriptor(&record, is_zip64)?;
        self.central.push(record);
        Ok(())
    }

    /// Adds a member copied unchanged from another ZIP: `data` yields its
    /// `raw.compressed_size` bytes exactly as stored, which are written
    /// without being decompressed or compressed again, so the member keeps
    /// its method, data and CRC-32. Its local header holds the CRC and
    /// sizes, so no data descriptor follows. `progress` hears the bytes
    /// copied after each chunk.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::TruncatedMember`] when `data` ends early,
    /// [`ArchiveError::TooLargeToCompress`] for a name over 65,535 bytes,
    /// [`ArchiveError::Cancelled`], or the error of reading or writing.
    pub(in crate::archive) fn add_raw(
        &mut self,
        raw: &RawMember,
        copy: MemberCopy,
        data: &mut dyn Read,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), ArchiveError> {
        let MemberCopy {
            mut details,
            local_extra,
        } = copy;
        let record = CentralRecord {
            name: raw.name.clone(),
            version_made_by: raw.version_made_by,
            version_needed: raw.version_needed.max(VERSION_NEEDED),
            // Bits 1 and 2 describe the compressed data and stay; the
            // sizes are now in the local header and the name is UTF-8. An
            // ASCII name is so in any case, and the mark would then speak of
            // the comment alone, which stays as it is.
            flags: (raw.flags & (RAW_KEPT_FLAGS | FOLDER_FLAGS))
                | if raw.name.is_ascii() { 0 } else { FOLDER_FLAGS },
            method: raw.method,
            modified: raw.modified,
            crc: raw.crc,
            compressed_size: raw.compressed_size,
            size: raw.size,
            external_attributes: raw.external_attributes,
            local_header_offset: self.output.written,
            aes: None,
        };
        // The mark speaks of the comment too: one that was not in UTF-8 would
        // be damaged text now, which some programs refuse the archive for.
        if record.flags & !raw.flags & FOLDER_FLAGS != 0 {
            details.comment = utf8_comment(&details.comment);
        }
        self.write_raw_local_header(&record, &local_extra)?;
        let mut buffer = vec![0u8; CHUNK_BYTES];
        let mut copied = 0u64;
        while copied < record.compressed_size {
            cancel.check()?;
            let wanted = usize::try_from((record.compressed_size - copied).min(CHUNK_BYTES as u64))
                .unwrap_or(CHUNK_BYTES);
            let count = read_some(data, &mut buffer[..wanted])?;
            if count == 0 {
                return Err(ArchiveError::TruncatedMember);
            }
            self.output.write_all(&buffer[..count])?;
            copied += count as u64;
            progress(copied);
        }
        self.details.insert(self.central.len(), details);
        self.central.push(record);
        Ok(())
    }

    /// The local header of a copied member, with its CRC and sizes; sizes
    /// past the ZIP64 threshold go into a ZIP64 extra field.
    fn write_raw_local_header(&mut self, record: &CentralRecord, extra: &[u8]) -> Result<(), ArchiveError> {
        let name_length = name_length(&record.name)?;
        let is_zip64 = self.needs_zip64(record.size) || self.needs_zip64(record.compressed_size);
        let mut header = Vec::with_capacity(50 + record.name.len());
        push_u32(&mut header, LOCAL_HEADER_SIGNATURE);
        push_u16(
            &mut header,
            if is_zip64 {
                record.version_needed.max(ZIP64_VERSION_NEEDED)
            } else {
                record.version_needed
            },
        );
        push_u16(&mut header, record.flags);
        push_u16(&mut header, record.method);
        push_u16(&mut header, record.modified.time);
        push_u16(&mut header, record.modified.date);
        push_u32(&mut header, record.crc);
        push_u32(
            &mut header,
            if is_zip64 {
                MARKER_32
            } else {
                fits_in_u32(record.compressed_size)?
            },
        );
        push_u32(
            &mut header,
            if is_zip64 {
                MARKER_32
            } else {
                fits_in_u32(record.size)?
            },
        );
        push_u16(&mut header, name_length);
        push_u16(
            &mut header,
            extra_length(extra.len() + if is_zip64 { 20 } else { 0 })?,
        );
        header.extend_from_slice(record.name.as_bytes());
        if is_zip64 {
            push_u16(&mut header, ZIP64_EXTRA_ID);
            push_u16(&mut header, 16);
            push_u64(&mut header, record.size);
            push_u64(&mut header, record.compressed_size);
        }
        header.extend_from_slice(extra);
        self.output.write_all(&header)?;
        Ok(())
    }

    /// Writes the central directory and its end records, and returns the
    /// output.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::TooLargeToCompress`] for a name over 65,535 bytes,
    /// or the output's error.
    pub(in crate::archive) fn finish(mut self) -> Result<W, ArchiveError> {
        let entry_count = self.central.len() as u64;
        let directory_offset = self.output.written;
        let records = std::mem::take(&mut self.central);
        for (index, record) in records.iter().enumerate() {
            let details = self.details.remove(&index).unwrap_or_default();
            self.write_central_header(record, &details)?;
        }
        let directory_size = self.output.written - directory_offset;
        let needs_zip64_end = entry_count >= u64::from(MARKER_16)
            || self.needs_zip64(directory_offset)
            || self.needs_zip64(directory_size);
        if needs_zip64_end {
            self.write_zip64_end(entry_count, directory_size, directory_offset)?;
        }
        let count_field = u16::try_from(entry_count)
            .ok()
            .filter(|_| !needs_zip64_end)
            .unwrap_or(MARKER_16);
        let mut end = Vec::with_capacity(22);
        push_u32(&mut end, END_SIGNATURE);
        push_u16(&mut end, 0);
        push_u16(&mut end, 0);
        push_u16(&mut end, count_field);
        push_u16(&mut end, count_field);
        push_u32(&mut end, self.field_32(directory_size));
        push_u32(&mut end, self.field_32(directory_offset));
        // Another archive's comment, read from a field of the same size, so
        // it always fits.
        let comment_length = u16::try_from(self.comment.len()).unwrap_or(u16::MAX);
        push_u16(&mut end, comment_length);
        end.extend_from_slice(&self.comment[..usize::from(comment_length)]);
        self.output.write_all(&end)?;
        self.output.flush()?;
        Ok(self.output.inner)
    }

    /// The ZIP64 end of central directory record and its locator.
    fn write_zip64_end(
        &mut self,
        entry_count: u64,
        directory_size: u64,
        directory_offset: u64,
    ) -> Result<(), ArchiveError> {
        let record_offset = self.output.written;
        let mut records = Vec::with_capacity(76);
        push_u32(&mut records, ZIP64_END_SIGNATURE);
        // The record's size without its signature and this field.
        push_u64(&mut records, 44);
        push_u16(&mut records, VERSION_MADE_BY);
        push_u16(&mut records, ZIP64_VERSION_NEEDED);
        push_u32(&mut records, 0);
        push_u32(&mut records, 0);
        push_u64(&mut records, entry_count);
        push_u64(&mut records, entry_count);
        push_u64(&mut records, directory_size);
        push_u64(&mut records, directory_offset);
        push_u32(&mut records, ZIP64_LOCATOR_SIGNATURE);
        push_u32(&mut records, 0);
        push_u64(&mut records, record_offset);
        push_u32(&mut records, 1);
        self.output.write_all(&records)?;
        Ok(())
    }

    /// `value` as a 32-bit field: itself, or the ZIP64 marker when the
    /// ZIP64 records hold it.
    fn field_32(&self, value: u64) -> u32 {
        if self.needs_zip64(value) {
            MARKER_32
        } else {
            u32::try_from(value).unwrap_or(MARKER_32)
        }
    }

    /// Deflates `content` into the output as the data of `file`, returning
    /// its CRC and size.
    fn deflate(
        &mut self,
        file: &mut OpenFile,
        content: &mut dyn Read,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64),
    ) -> Result<Deflated, ArchiveError> {
        let level = self.level;
        let mut encoder = DeflateEncoder::new(FileData { writer: self, file }, level);
        let mut hasher = crc32fast::Hasher::new();
        let mut buffer = vec![0u8; CHUNK_BYTES];
        let mut size = 0u64;
        loop {
            cancel.check()?;
            let count = read_some(content, &mut buffer)?;
            if count == 0 {
                break;
            }
            let chunk = &buffer[..count];
            hasher.update(chunk);
            encoder.write_all(chunk)?;
            size += count as u64;
            progress(size);
        }
        encoder.finish()?;
        Ok(Deflated {
            crc: hasher.finalize(),
            size,
        })
    }

    /// Writes the local header; `is_zip64` announces 8-byte sizes in the
    /// data descriptor with a ZIP64 extra field whose sizes, like the
    /// header's, follow in the descriptor.
    fn write_local_header(&mut self, record: &CentralRecord, is_zip64: bool) -> Result<(), ArchiveError> {
        let name_length = name_length(&record.name)?;
        let mut header = Vec::with_capacity(50 + record.name.len());
        push_u32(&mut header, LOCAL_HEADER_SIGNATURE);
        push_u16(
            &mut header,
            if is_zip64 {
                record.version_needed.max(ZIP64_VERSION_NEEDED)
            } else {
                record.version_needed
            },
        );
        push_u16(&mut header, record.flags);
        push_u16(&mut header, record.method);
        push_u16(&mut header, record.modified.time);
        push_u16(&mut header, record.modified.date);
        // With a data descriptor, the CRC and sizes here stay 0; ZIP64
        // marks the sizes as found in its field.
        let size_field = if is_zip64 { MARKER_32 } else { 0 };
        let aes_extra = record.aes.map(AesMethod::extra_field);
        // The AES field is 11 bytes.
        let aes_length = if aes_extra.is_some() { 11 } else { 0 };
        push_u32(&mut header, 0);
        push_u32(&mut header, size_field);
        push_u32(&mut header, size_field);
        push_u16(&mut header, name_length);
        push_u16(&mut header, if is_zip64 { 20 } else { 0 } + aes_length);
        header.extend_from_slice(record.name.as_bytes());
        if is_zip64 {
            push_u16(&mut header, ZIP64_EXTRA_ID);
            push_u16(&mut header, 16);
            push_u64(&mut header, 0);
            push_u64(&mut header, 0);
        }
        if let Some(field) = aes_extra {
            header.extend_from_slice(&field);
        }
        self.output.write_all(&header)?;
        Ok(())
    }

    /// Writes the CRC and sizes after the data, 8-byte sizes for ZIP64.
    fn write_data_descriptor(&mut self, record: &CentralRecord, is_zip64: bool) -> Result<(), ArchiveError> {
        let mut descriptor = Vec::with_capacity(24);
        push_u32(&mut descriptor, DATA_DESCRIPTOR_SIGNATURE);
        push_u32(&mut descriptor, record.crc);
        if is_zip64 {
            push_u64(&mut descriptor, record.compressed_size);
            push_u64(&mut descriptor, record.size);
        } else {
            push_u32(&mut descriptor, fits_in_u32(record.compressed_size)?);
            push_u32(&mut descriptor, fits_in_u32(record.size)?);
        }
        self.output.write_all(&descriptor)?;
        Ok(())
    }

    /// Writes the central directory header; a size or offset past the
    /// ZIP64 threshold goes into a ZIP64 extra field, in the order the
    /// specification gives, behind a marker in its 32-bit field.
    fn write_central_header(
        &mut self,
        record: &CentralRecord,
        details: &MemberDetails,
    ) -> Result<(), ArchiveError> {
        let name_length = name_length(&record.name)?;
        let mut extra = Vec::new();
        for value in [record.size, record.compressed_size, record.local_header_offset] {
            if self.needs_zip64(value) {
                push_u64(&mut extra, value);
            }
        }
        let mut extra_fields = Vec::with_capacity(15 + extra.len());
        let mut version_needed = record.version_needed;
        if !extra.is_empty() {
            push_u16(&mut extra_fields, ZIP64_EXTRA_ID);
            push_u16(&mut extra_fields, u16::try_from(extra.len()).unwrap_or(24));
            extra_fields.extend_from_slice(&extra);
            version_needed = version_needed.max(ZIP64_VERSION_NEEDED);
        }
        if let Some(aes) = record.aes {
            extra_fields.extend_from_slice(&aes.extra_field());
        }
        extra_fields.extend_from_slice(&details.extra);
        let comment_length = u16::try_from(details.comment.len()).unwrap_or(u16::MAX);
        let mut header = Vec::with_capacity(46 + record.name.len() + extra_fields.len());
        push_u32(&mut header, CENTRAL_HEADER_SIGNATURE);
        push_u16(&mut header, record.version_made_by);
        push_u16(&mut header, version_needed);
        push_u16(&mut header, record.flags);
        push_u16(&mut header, record.method);
        push_u16(&mut header, record.modified.time);
        push_u16(&mut header, record.modified.date);
        push_u32(&mut header, record.crc);
        push_u32(&mut header, self.field_32(record.compressed_size));
        push_u32(&mut header, self.field_32(record.size));
        push_u16(&mut header, name_length);
        push_u16(&mut header, extra_length(extra_fields.len())?);
        push_u16(&mut header, comment_length);
        // Disk 0.
        push_u16(&mut header, 0);
        push_u16(&mut header, details.internal_attributes);
        push_u32(&mut header, record.external_attributes);
        push_u32(&mut header, self.field_32(record.local_header_offset));
        header.extend_from_slice(record.name.as_bytes());
        header.extend_from_slice(&extra_fields);
        header.extend_from_slice(&details.comment[..usize::from(comment_length)]);
        self.output.write_all(&header)?;
        Ok(())
    }
}

/// A file whose data is being written.
struct OpenFile {
    record: CentralRecord,
    is_zip64: bool,
    data_start: u64,
    /// Encrypts its data, when the archive has a password.
    encrypting: Option<Encrypting>,
}

/// The data of `file` as its compressor writes it.
struct FileData<'a, W: Write> {
    writer: &'a mut ZipWriter<W>,
    file: &'a mut OpenFile,
}

impl<W: Write> Write for FileData<'_, W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.writer.write_data(self.file, data)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.output.flush()
    }
}

/// A [`ZipWriter`] whose files are deflated by several workers, in parts
/// where they are large. The archive is the same as if one thread had
/// deflated the parts one after another.
pub(in crate::archive) struct ParallelZipWriter<W: Write> {
    writer: ZipWriter<W>,
    parts: Parts,
    /// What is still to be written, in order.
    waiting: VecDeque<Entry>,
    /// The file whose parts are being written, and its CRC so far.
    open: Option<(OpenFile, crc32fast::Hasher)>,
}

/// A piece of the archive in the order it is written.
enum Entry {
    Folder(String, (DosTime, u32)),
    /// The start of a file of the planned size.
    File(String, (DosTime, u32), u64),
    /// The file's next part, the pool's next; the last ends the file.
    Part {
        last: bool,
    },
}

impl<W: Write> ParallelZipWriter<W> {
    /// Writes through `writer`, an empty archive's.
    pub(in crate::archive) fn new(writer: ZipWriter<W>, packing: Packing) -> Self {
        Self {
            writer,
            parts: Parts::new(packing, usize::MAX),
            waiting: VecDeque::new(),
            open: None,
        }
    }

    /// As [`ZipWriter::add_folder`].
    pub(in crate::archive) fn add_folder(
        &mut self,
        name: &str,
        modified: DosTime,
        mode: u32,
    ) -> Result<(), ArchiveError> {
        self.waiting
            .push_back(Entry::Folder(name.to_owned(), (modified, mode)));
        self.write_ready()
    }

    /// As [`ZipWriter::add_file`], returning once the file is read and
    /// handed out. `waiting` is called now and then while this reads or
    /// waits.
    pub(in crate::archive) fn add_file(
        &mut self,
        name: &str,
        (modified, mode): (DosTime, u32),
        expected_size: u64,
        content: &mut dyn Read,
        cancel: &Cancellation,
        waiting: &mut dyn FnMut(),
    ) -> Result<(), ArchiveError> {
        self.waiting
            .push_back(Entry::File(name.to_owned(), (modified, mode), expected_size));
        let level = self.writer.level;
        loop {
            let data = read_part(content, DEFLATE_PART, cancel, waiting)?;
            let last = data.len() < DEFLATE_PART;
            while self.parts.is_full() {
                self.write_part(waiting)?;
            }
            self.parts
                .submit(data, move |packing, data| deflate(packing, data, level, last));
            self.waiting.push_back(Entry::Part { last });
            if last {
                return self.write_ready();
            }
        }
    }

    /// As [`ZipWriter::finish`], once every file is written; `waiting` is
    /// called now and then until then.
    pub(in crate::archive) fn finish(mut self, waiting: &mut dyn FnMut()) -> Result<W, ArchiveError> {
        while !self.waiting.is_empty() {
            self.write_ready()?;
            self.write_part(waiting)?;
        }
        self.writer.finish()
    }

    /// Writes what comes before the next part.
    fn write_ready(&mut self) -> Result<(), ArchiveError> {
        loop {
            match self.waiting.front() {
                None | Some(Entry::Part { .. }) => return Ok(()),
                Some(Entry::Folder(name, (modified, mode))) => {
                    self.writer.add_folder(name, *modified, *mode)?;
                }
                Some(Entry::File(name, recorded, size)) => {
                    let file = self.writer.begin_file(name, *recorded, *size)?;
                    self.open = Some((file, crc32fast::Hasher::new()));
                }
            }
            self.waiting.pop_front();
        }
    }

    /// Waits for the next part, if there is one, and writes it.
    fn write_part(&mut self, waiting: &mut dyn FnMut()) -> Result<(), ArchiveError> {
        self.write_ready()?;
        let Some(Entry::Part { last }) = self.waiting.pop_front() else {
            return Ok(());
        };
        let (Some(part), Some((file, checksum))) = (self.parts.next(waiting), self.open.as_mut()) else {
            return Err(ArchiveError::IncompleteWrite);
        };
        let part = part?;
        self.writer.write_data(file, &part.bytes)?;
        checksum.combine(&part.checksum);
        file.record.size += part.size;
        if last {
            if let Some((mut file, checksum)) = self.open.take() {
                file.record.crc = checksum.finalize();
                self.writer.end_file(file)?;
            }
        }
        Ok(())
    }
}

/// A deflated file's CRC-32 and uncompressed size.
#[derive(Debug, Clone, Copy)]
struct Deflated {
    crc: u32,
    size: u64,
}

/// Counts the bytes written through it, for offsets and sizes.
struct CountingWriter<W: Write> {
    inner: W,
    written: u64,
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.inner.write(bytes)?;
        self.written += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Reads into `buffer`, retrying when a read is interrupted.
fn read_some(content: &mut dyn Read, buffer: &mut [u8]) -> Result<usize, ArchiveError> {
    loop {
        match content.read(buffer) {
            Ok(count) => return Ok(count),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// `value` as a 32-bit field, or [`ArchiveError::TooLargeToCompress`].
fn fits_in_u32(value: u64) -> Result<u32, ArchiveError> {
    u32::try_from(value).map_err(|_| ArchiveError::TooLargeToCompress)
}

/// The length of an entry name, which must fit its 16-bit field.
fn name_length(name: &str) -> Result<u16, ArchiveError> {
    u16::try_from(name.len()).map_err(|_| ArchiveError::TooLargeToCompress)
}

fn push_u16(buffer: &mut Vec<u8>, value: u16) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(buffer: &mut Vec<u8>, value: u32) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(buffer: &mut Vec<u8>, value: u64) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::archive::zip::ZipArchive;

    /// Every recorded permission leaves a record: 0 would mean none.
    ///
    /// parity: ARC-018, ARC-023
    #[test]
    fn an_item_nobody_may_read_is_recorded_as_private() {
        assert_eq!(file_attributes(0), (0o100_400 << 16) | DOS_READ_ONLY);
        assert_eq!(folder_attributes(0), (0o040_400 << 16) | DOS_FOLDER);
        assert_eq!(file_attributes(0o644), 0o100_644 << 16);
        assert_eq!(folder_attributes(0o755), (0o040_755 << 16) | 0x10);
        assert_eq!(folder_attributes(0o500), (0o040_500 << 16) | DOS_FOLDER);
    }

    /// parity: ARC-023
    #[test]
    fn a_written_archive_reads_back_with_its_names_sizes_and_data() {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let cancel = Cancellation::new();
        let data = b"Synthetic test data\n".repeat(100);

        writer.add_folder("Docs/", DosTime::EARLIEST, 0o755).unwrap();
        writer
            .add_file(
                "Docs/notes é.txt",
                (DosTime::EARLIEST, 0o644),
                data.len() as u64,
                &mut data.as_slice(),
                &cancel,
                &mut |_| {},
            )
            .unwrap();
        let bytes = writer.finish().unwrap().into_inner();

        let mut archive = ZipArchive::open(Cursor::new(bytes), &cancel).unwrap();
        let names: Vec<&str> = archive
            .members()
            .iter()
            .map(|member| member.name.as_str())
            .collect();
        assert_eq!(names, ["Docs/", "Docs/notes é.txt"]);
        assert_eq!(archive.members()[1].size, data.len() as u64);
        let mut member = archive.open_member(1, None).unwrap();
        let mut read_back = Vec::new();
        let mut chunk = vec![0u8; 4096];
        loop {
            let count = member.read_chunk(&mut chunk).unwrap();
            if count == 0 {
                break;
            }
            read_back.extend_from_slice(&chunk[..count]);
        }
        assert_eq!(read_back, data);
    }

    /// An archive of `files` files, those from `other_from` on encrypted with
    /// another password than the rest.
    fn encrypted(files: usize, other_from: usize) -> Vec<u8> {
        let cancel = Cancellation::new();
        let mut writer =
            ZipWriter::new(Cursor::new(Vec::new())).with_password(ArchivePassword::from("tidewater"));
        for index in 0..files {
            if index == other_from {
                writer = writer.with_password(ArchivePassword::from("lighthouse"));
            }
            let data = format!("the tide at {index}");
            writer
                .add_file(
                    &format!("{index}.txt"),
                    (DosTime::EARLIEST, 0o644),
                    data.len() as u64,
                    &mut data.as_bytes(),
                    &cancel,
                    &mut |_| {},
                )
                .unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    /// The data of the member at `index`, or why it cannot be read.
    fn read(
        archive: &mut ZipArchive<Cursor<Vec<u8>>>,
        index: usize,
        password: &str,
    ) -> Result<Vec<u8>, ArchiveError> {
        let mut member = archive.open_member(index, Some(&ArchivePassword::from(password)))?;
        let mut data = vec![0u8; 100];
        let count = member.read_chunk(&mut data)?;
        data.truncate(count);
        Ok(data)
    }

    /// Keys derived ahead are kept for the files their password opens and
    /// for nothing else: a file with another password or a changed salt is
    /// refused as it always was, and another password uses none of them.
    ///
    /// parity: ARC-023
    #[test]
    fn keys_derived_ahead_open_what_their_password_opens_and_nothing_else() {
        let mut bytes = encrypted(40, 30);
        let cancel = Cancellation::new();
        let start = {
            // A salt is the first thing after the local header and name.
            let archive = ZipArchive::open(Cursor::new(bytes.clone()), &cancel).unwrap();
            usize::try_from(archive.members()[5].header_offset).unwrap() + 30 + "5.txt".len() + 11
        };
        bytes[start] ^= 1;
        let mut archive = ZipArchive::open(Cursor::new(bytes), &cancel).unwrap();
        let all: Vec<usize> = (0..40).collect();
        let password = ArchivePassword::from("tidewater");

        archive
            .derive_keys(&all, &password, &mut OrderedPool::new(4))
            .unwrap();

        for index in 0..40 {
            let is_right = index < 30 && index != 5;
            assert_eq!(archive.has_keys(index), is_right, "{index}");
            let expected = if is_right {
                Ok(format!("the tide at {index}").into_bytes())
            } else {
                Err(ArchiveError::WrongPassword)
            };
            assert_eq!(read(&mut archive, index, "tidewater"), expected, "{index}");
        }
        assert_eq!(
            read(&mut archive, 0, "lighthouse"),
            Err(ArchiveError::WrongPassword)
        );
        assert_eq!(
            read(&mut archive, 35, "lighthouse"),
            Ok(b"the tide at 35".to_vec())
        );

        cancel.cancel();
        let cancelled = archive.derive_keys(&all, &password, &mut OrderedPool::new(4));
        assert_eq!(cancelled, Err(ArchiveError::Cancelled));
    }

    /// No two files share a salt, and so a key, though keys are made ahead.
    #[test]
    fn keys_made_ahead_are_each_used_once() {
        let mut keys = KeysAhead::new(ArchivePassword::from("tidewater"));
        let mut verifiers = std::collections::HashSet::new();
        for _ in 0..50 {
            let next = keys.next().unwrap();
            let mut start = Vec::new();
            Encrypting::start(&mut start, &next).unwrap();
            assert!(verifiers.insert(start[..16].to_vec()), "a new salt");
        }
        let mut one = KeysAhead::new(ArchivePassword::from("tidewater"));
        one.next().unwrap();
        assert_eq!(one.pool.len(), 0, "one file makes only its own");
    }

    /// Reads back every member of `bytes` with the app's reader and
    /// returns each name, size and data.
    fn read_back(bytes: Vec<u8>) -> Vec<(String, u64, Vec<u8>)> {
        let cancel = Cancellation::new();
        let mut archive = ZipArchive::open(Cursor::new(bytes), &cancel).unwrap();
        let mut members = Vec::new();
        for index in 0..archive.members().len() {
            let (name, size) = {
                let member = &archive.members()[index];
                (member.name.clone(), member.size)
            };
            let mut reader = archive.open_member(index, None).unwrap();
            let mut data = Vec::new();
            let mut chunk = vec![0u8; 4096];
            loop {
                let count = reader.read_chunk(&mut chunk).unwrap();
                if count == 0 {
                    break;
                }
                data.extend_from_slice(&chunk[..count]);
            }
            members.push((name, size, data));
        }
        members
    }

    /// With the ZIP64 threshold lowered to a few bytes, every size, offset
    /// and the directory are written as ZIP64 values, and the archive
    /// reads back with the app's reader and with Python's `zipfile`, as an
    /// archive over 4 GiB would.
    ///
    /// parity: ARC-023
    #[test]
    fn sizes_and_offsets_past_the_threshold_are_written_as_zip64() {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new())).with_zip64_threshold(16);
        let cancel = Cancellation::new();
        let data = b"Tidewater soundings\n".repeat(50);
        writer.add_folder("Charts/", DosTime::EARLIEST, 0o755).unwrap();
        for name in ["Charts/north.txt", "Charts/south.txt", "east.txt"] {
            writer
                .add_file(
                    name,
                    (DosTime::EARLIEST, 0o644),
                    data.len() as u64,
                    &mut data.as_slice(),
                    &cancel,
                    &mut |_| {},
                )
                .unwrap();
        }
        let bytes = writer.finish().unwrap().into_inner();

        assert!(
            bytes.windows(4).any(|window| window == [0x50, 0x4b, 0x06, 0x06]),
            "a ZIP64 end record"
        );
        let members = read_back(bytes.clone());
        let names: Vec<&str> = members.iter().map(|(name, _, _)| name.as_str()).collect();
        assert_eq!(
            names,
            ["Charts/", "Charts/north.txt", "Charts/south.txt", "east.txt"]
        );
        for (_, size, read) in &members[1..] {
            assert_eq!((*size, read), (data.len() as u64, &data));
        }
        let path = std::env::temp_dir().join(format!("zip64-{}.zip", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let checked = std::process::Command::new("python3")
            .args([
                "-I",
                "-c",
                "import sys, zipfile; z = zipfile.ZipFile(sys.argv[1]); assert z.testzip() is None; \
                 assert all(i.file_size == 1000 for i in z.infolist()[1:]); print(len(z.infolist()))",
            ])
            .arg(&path)
            .output()
            .unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(
            checked.status.success(),
            "{}",
            String::from_utf8_lossy(&checked.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&checked.stdout).trim(), "4");
    }

    #[test]
    fn times_a_zip_cannot_store_become_1980() {
        assert_eq!(DosTime::from_unix_seconds(Some(0)), DosTime::EARLIEST);
        assert_eq!(DosTime::from_unix_seconds(None), DosTime::EARLIEST);
    }
}
