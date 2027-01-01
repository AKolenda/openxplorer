// SPDX-License-Identifier: AGPL-3.0-only
//! The `.7z` format, as Windows 11's Compress to › 7z File writes it: each
//! file an LZMA2 stream of its own, then the 7z headers (`7zFormat.txt` of
//! 7-Zip).
//!
//! The LZMA2 data is made by the `lzma-rust2` crate on several workers
//! ([`Parts`]), a large file's in parts, as 7-Zip makes it; the headers
//! are written here, as `sevenz-rust2` takes no data that is compressed
//! already.
//!
//! A 7z archive starts with a header that says where its last header is,
//! so the writer goes back to the start once every entry is written: the
//! output must be seekable. A local file is, and so is a file on a share
//! that `GVfs` writes; an output that is not is refused before anything is
//! compressed.
//!
//! With a password, the files are encrypted with AES-256
//! ([`SevenZipEncryption`]) and packed into one solid block, as 7-Zip packs
//! them by default: its LZMA2 parts run across the files, are compressed on
//! the same workers and encrypted as they are written. The headers stay
//! readable, so the archive is listed without the password, as a
//! password-protected ZIP is.

use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom, Write};

use gio::prelude::*;
use lzma_rust2::{LzmaOptions, LzmaWriter};

use super::super::seven_zip::SevenZipDetails;
use super::super::{ArchiveError, ArchivePassword};
use super::chunks::{lzma2, lzma_options, lzma_part, lzma_workers, read_part, Packing, Parts};
use super::seven_zip_aes::{SevenZipEncryption, PROPERTIES};
use crate::transfer::Cancellation;

/// The level a 7z gets unless one is asked for: 7-Zip's "Normal".
const DEFAULT_LEVEL: u32 = 5;

/// Windows' attribute of a folder.
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
/// The attribute 7-Zip and p7zip set when the high 16 bits hold the item's
/// Unix mode.
const FILE_ATTRIBUTE_UNIX_EXTENSION: u32 = 0x8000;
/// Hundreds of nanoseconds in a second, the unit of a 7z time.
const NT_TICKS_PER_SECOND: u64 = 10_000_000;
/// Hundreds of nanoseconds from 1601-01-01 to 1970-01-01.
const NT_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

/// The signature and the format's version, 0.4.
const SIGNATURE: [u8; 8] = [b'7', b'z', 0xbc, 0xaf, 0x27, 0x1c, 0, 4];
/// The bytes before the packed data.
const START_HEADER_BYTES: usize = 32;

// Property ids of `7zFormat.txt`.
const K_END: u8 = 0x00;
const K_HEADER: u8 = 0x01;
const K_MAIN_STREAMS_INFO: u8 = 0x04;
const K_FILES_INFO: u8 = 0x05;
const K_PACK_INFO: u8 = 0x06;
const K_UNPACK_INFO: u8 = 0x07;
const K_SUB_STREAMS_INFO: u8 = 0x08;
const K_SIZE: u8 = 0x09;
const K_CRC: u8 = 0x0a;
const K_FOLDER: u8 = 0x0b;
const K_CODERS_UNPACK_SIZE: u8 = 0x0c;
const K_NUM_UNPACK_STREAM: u8 = 0x0d;
const K_EMPTY_STREAM: u8 = 0x0e;
const K_EMPTY_FILE: u8 = 0x0f;
const K_NAME: u8 = 0x11;
const K_C_TIME: u8 = 0x12;
const K_A_TIME: u8 = 0x13;
const K_M_TIME: u8 = 0x14;
const K_WIN_ATTRIBUTES: u8 = 0x15;
const K_ENCODED_HEADER: u8 = 0x17;

/// One file or folder, for the last header.
struct Entry {
    name: String,
    is_folder: bool,
    modified: u64,
    attributes: u32,
    /// What another archive recorded of it instead.
    details: Option<SevenZipDetails>,
    /// Its data; `None` for a folder or an empty file.
    stream: Option<Stream>,
}

/// The data of one file: an LZMA2 stream of its own, or, in an encrypted
/// archive, its share of the [`Solid`] block.
#[derive(Default)]
struct Stream {
    /// What it is packed into; 0 in a solid block.
    packed: u64,
    size: u64,
    crc: u32,
    /// The property byte that says how large its window is; 0 in a solid
    /// block.
    window: u8,
}

/// The one block of an encrypted archive: its files' data, one after the
/// other, as one LZMA2 stream, encrypted.
struct Solid {
    encryption: SevenZipEncryption,
    /// The data of the part being filled.
    part: Vec<u8>,
    /// How its parts are compressed; `None` before the first.
    options: Option<LzmaOptions>,
    /// The size of its data.
    size: u64,
    /// The size of the LZMA2 stream, before it is filled up to whole
    /// cipher blocks.
    compressed: u64,
}

/// A part being compressed.
enum Pending {
    /// A part of the file at `entry`; the last one ends the file.
    File { entry: usize, last: bool },
    /// A part of the [`Solid`] block.
    Solid,
}

/// A new 7z archive being written into a GIO output stream.
pub(in crate::archive) struct SevenZipWriter {
    output: SeekableOutput,
    level: u32,
    entries: Vec<Entry>,
    /// The bytes of packed data written.
    packed: u64,
    parts: Parts,
    pending: VecDeque<Pending>,
    /// The CRC of the file being written so far.
    checksum: crc32fast::Hasher,
    /// Holds every file when the archive has a password.
    solid: Option<Solid>,
}

impl SevenZipWriter {
    /// A writer into `output`, compressing at `level` (1 to 9) on workers
    /// that `packing` stops and counts, and encrypting the files with
    /// `password` when there is one.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::SevenZipNotSeekable`] when `output` cannot seek back to the
    /// start, the kernel's random source failing, or the output's error.
    pub(in crate::archive) fn new(
        output: &gio::FileOutputStream,
        level: Option<u32>,
        packing: Packing,
        password: Option<&ArchivePassword>,
    ) -> Result<Self, ArchiveError> {
        if !output.can_seek() {
            return Err(ArchiveError::SevenZipNotSeekable);
        }
        let mut output = SeekableOutput(output.clone());
        // Filled in at the end; until then this is no 7z archive.
        output.write_all(&[0; START_HEADER_BYTES])?;
        let level = level.unwrap_or(DEFAULT_LEVEL).clamp(1, 9);
        let solid = match password {
            Some(password) => Some(Solid {
                encryption: SevenZipEncryption::new(password)?,
                part: Vec::new(),
                options: None,
                size: 0,
                compressed: 0,
            }),
            None => None,
        };
        Ok(Self {
            output,
            level,
            entries: Vec::new(),
            packed: 0,
            parts: Parts::new(packing, lzma_workers(level)),
            pending: VecDeque::new(),
            checksum: crc32fast::Hasher::new(),
            solid,
        })
    }

    /// Adds the folder `name` (`Photos/`), modified at `modified` seconds
    /// since the Unix epoch, with the `rwx` bits `mode`.
    pub(in crate::archive) fn add_folder(&mut self, name: &str, (modified, mode): (u64, u32)) {
        self.entries.push(Entry {
            name: name.trim_end_matches('/').to_owned(),
            is_folder: true,
            modified,
            attributes: FILE_ATTRIBUTE_DIRECTORY | unix_mode(0o040_000 | mode),
            details: None,
            stream: None,
        });
    }

    /// Has the entry added last record `details`, those another archive has of
    /// it, instead of its date and mode.
    pub(in crate::archive) fn set_last_details(&mut self, details: SevenZipDetails) {
        if let Some(entry) = self.entries.last_mut() {
            entry.details = Some(details);
        }
    }

    /// Adds the file `name` with `content`, returning once it is read and
    /// handed out; stops when `cancel` is. `waiting` is called now and
    /// then while this reads or waits.
    pub(in crate::archive) fn add_file(
        &mut self,
        name: &str,
        (modified, mode): (u64, u32),
        content: &mut dyn Read,
        cancel: &Cancellation,
        waiting: &mut dyn FnMut(),
    ) -> Result<(), ArchiveError> {
        if self.solid.is_some() {
            return self.add_solid_file(name, (modified, mode), content, cancel, waiting);
        }
        let entry = self.entries.len();
        let part_size = lzma_part(self.level);
        let mut data = read_part(content, part_size, cancel, waiting)?;
        self.entries.push(Entry {
            name: name.to_owned(),
            is_folder: false,
            modified,
            attributes: unix_mode(0o100_000 | mode),
            details: None,
            stream: (!data.is_empty()).then(Stream::default),
        });
        // One window for every part of the file, no larger than a file of
        // one part.
        let options = lzma_options(self.level, data.len() as u64);
        if let Some(stream) = &mut self.entries[entry].stream {
            stream.window = window_property(options.dict_size);
        }
        while !data.is_empty() {
            let next = if data.len() < part_size {
                Vec::new()
            } else {
                read_part(content, part_size, cancel, waiting)?
            };
            let last = next.is_empty();
            while self.parts.is_full() {
                self.write_part(waiting)?;
            }
            let options = options.clone();
            self.parts
                .submit(data, move |packing, data| lzma2(packing, data, options, last));
            self.pending.push_back(Pending::File { entry, last });
            data = next;
        }
        Ok(())
    }

    /// [`Self::add_file`] for an encrypted archive: the file's data goes
    /// on where the last file's ended, and full parts are handed out.
    fn add_solid_file(
        &mut self,
        name: &str,
        (modified, mode): (u64, u32),
        content: &mut dyn Read,
        cancel: &Cancellation,
        waiting: &mut dyn FnMut(),
    ) -> Result<(), ArchiveError> {
        let part_size = lzma_part(self.level);
        let mut checksum = crc32fast::Hasher::new();
        let mut size = 0u64;
        while let Some(solid) = &mut self.solid {
            let wanted = part_size - solid.part.len();
            let data = read_part(content, wanted, cancel, waiting)?;
            checksum.update(&data);
            size += data.len() as u64;
            solid.size += data.len() as u64;
            solid.part.extend_from_slice(&data);
            if data.len() < wanted {
                break;
            }
            self.submit_solid_part(false, waiting)?;
        }
        self.entries.push(Entry {
            name: name.to_owned(),
            is_folder: false,
            modified,
            attributes: unix_mode(0o100_000 | mode),
            details: None,
            stream: (size > 0).then(|| Stream {
                size,
                crc: checksum.finalize(),
                ..Stream::default()
            }),
        });
        Ok(())
    }

    /// Hands out the filled part of the solid block, its `last` or not.
    fn submit_solid_part(&mut self, last: bool, waiting: &mut dyn FnMut()) -> Result<(), ArchiveError> {
        while self.parts.is_full() {
            self.write_part(waiting)?;
        }
        let Some(solid) = &mut self.solid else {
            return Ok(());
        };
        let data = std::mem::take(&mut solid.part);
        // One window for every part, no larger than a block of one part.
        let options = solid
            .options
            .get_or_insert_with(|| lzma_options(self.level, data.len() as u64))
            .clone();
        self.parts
            .submit(data, move |packing, data| lzma2(packing, data, options, last));
        self.pending.push_back(Pending::Solid);
        Ok(())
    }

    /// Waits for the next part and writes it.
    fn write_part(&mut self, waiting: &mut dyn FnMut()) -> Result<(), ArchiveError> {
        let (Some(part), Some(pending)) = (self.parts.next(waiting), self.pending.pop_front()) else {
            return Err(ArchiveError::IncompleteWrite);
        };
        let part = part?;
        let (entry, last) = match pending {
            Pending::File { entry, last } => (entry, last),
            Pending::Solid => return self.write_solid_part(&part.bytes),
        };
        self.output.write_all(&part.bytes)?;
        self.packed += part.bytes.len() as u64;
        self.checksum.combine(&part.checksum);
        if let Some(stream) = &mut self.entries[entry].stream {
            stream.packed += part.bytes.len() as u64;
            stream.size += part.size;
            if last {
                stream.crc = std::mem::take(&mut self.checksum).finalize();
            }
        }
        Ok(())
    }

    /// Encrypts and writes `bytes`, a compressed part of the solid block.
    fn write_solid_part(&mut self, bytes: &[u8]) -> Result<(), ArchiveError> {
        let solid = self.solid.as_mut().ok_or(ArchiveError::IncompleteWrite)?;
        solid.compressed += bytes.len() as u64;
        let encrypted = solid.encryption.encrypt(bytes);
        self.output.write_all(&encrypted)?;
        self.packed += encrypted.len() as u64;
        Ok(())
    }

    /// Ends the solid block, if there is one and a file has data in it.
    fn finish_solid(&mut self, waiting: &mut dyn FnMut()) -> Result<(), ArchiveError> {
        if self.solid.as_ref().is_none_or(|solid| solid.size == 0) {
            return Ok(());
        }
        self.submit_solid_part(true, waiting)?;
        while !self.pending.is_empty() {
            self.write_part(waiting)?;
        }
        if let Some(solid) = &mut self.solid {
            let encrypted = solid.encryption.finish();
            self.output.write_all(&encrypted)?;
            self.packed += encrypted.len() as u64;
        }
        Ok(())
    }

    /// Writes the headers and goes back to write the start header, once
    /// every file is written; `waiting` is called now and then until then.
    pub(in crate::archive) fn finish(mut self, waiting: &mut dyn FnMut()) -> Result<(), ArchiveError> {
        self.finish_solid(waiting)?;
        while !self.pending.is_empty() {
            self.write_part(waiting)?;
        }
        let header = header(&self.entries, self.solid.as_ref(), self.packed);
        let (packed, last) = self.packed_header(&header)?;
        self.output.write_all(&packed)?;
        self.output.write_all(&last)?;
        let mut place = Vec::with_capacity(20);
        place.extend_from_slice(&(self.packed + packed.len() as u64).to_le_bytes());
        place.extend_from_slice(&(last.len() as u64).to_le_bytes());
        place.extend_from_slice(&crc32fast::hash(&last).to_le_bytes());
        let mut start = Vec::with_capacity(START_HEADER_BYTES);
        start.extend_from_slice(&SIGNATURE);
        start.extend_from_slice(&crc32fast::hash(&place).to_le_bytes());
        start.extend_from_slice(&place);
        self.output.flush()?;
        self.output.seek(SeekFrom::Start(0))?;
        self.output.write_all(&start)?;
        self.output.flush()?;
        Ok(())
    }

    /// `header` packed with LZMA, as 7-Zip packs it, and the header that
    /// says so and where it is.
    fn packed_header(&self, header: &[u8]) -> Result<(Vec<u8>, Vec<u8>), ArchiveError> {
        let options: LzmaOptions = lzma_options(self.level, header.len() as u64);
        let mut encoder = LzmaWriter::new_no_header(Vec::new(), &options, false)?;
        let mut properties = vec![encoder.props()];
        properties.extend_from_slice(&options.dict_size.to_le_bytes());
        encoder.write_all(header)?;
        let packed = encoder.finish()?;
        let mut last = vec![K_ENCODED_HEADER, K_PACK_INFO];
        push_number(&mut last, self.packed);
        push_number(&mut last, 1);
        last.push(K_SIZE);
        push_number(&mut last, packed.len() as u64);
        last.extend_from_slice(&[K_END, K_UNPACK_INFO, K_FOLDER, 1, 0]);
        // One coder: a method id of three bytes, with properties.
        last.extend_from_slice(&[1, 0x23, 0x03, 0x01, 0x01, 5]);
        last.extend_from_slice(&properties);
        last.push(K_CODERS_UNPACK_SIZE);
        push_number(&mut last, header.len() as u64);
        last.extend_from_slice(&[K_CRC, 1]);
        last.extend_from_slice(&crc32fast::hash(header).to_le_bytes());
        last.extend_from_slice(&[K_END, K_END]);
        Ok((packed, last))
    }
}

/// The header that describes `entries`, whose packed data lies in their
/// order after the start header, or is the `solid` block of `packed`
/// bytes.
fn header(entries: &[Entry], solid: Option<&Solid>, packed: u64) -> Vec<u8> {
    let mut header = vec![K_HEADER];
    let streams: Vec<&Stream> = entries.iter().filter_map(|entry| entry.stream.as_ref()).collect();
    if !streams.is_empty() {
        match solid {
            Some(solid) => push_solid_streams(&mut header, &streams, solid, packed),
            None => push_streams(&mut header, &streams),
        }
    }
    header.push(K_FILES_INFO);
    push_number(&mut header, entries.len() as u64);
    let empty: Vec<&Entry> = entries.iter().filter(|entry| entry.stream.is_none()).collect();
    if !empty.is_empty() {
        let bits = bit_vector(entries.iter().map(|entry| entry.stream.is_none()));
        push_property(&mut header, K_EMPTY_STREAM, &bits);
        if empty.iter().any(|entry| !entry.is_folder) {
            let bits = bit_vector(empty.iter().map(|entry| !entry.is_folder));
            push_property(&mut header, K_EMPTY_FILE, &bits);
        }
    }
    // Each begins with 0: the values follow here, not in another stream.
    let mut names = vec![0];
    let mut times: [Vec<Option<u64>>; 3] = Default::default();
    let mut attributes = Vec::with_capacity(entries.len());
    for entry in entries {
        for unit in entry.name.encode_utf16().chain([0]) {
            names.extend_from_slice(&unit.to_le_bytes());
        }
        let ticks = entry
            .modified
            .saturating_mul(NT_TICKS_PER_SECOND)
            .saturating_add(NT_UNIX_EPOCH);
        let details = entry.details.unwrap_or(SevenZipDetails {
            modified: Some(ticks),
            attributes: Some(entry.attributes),
            ..SevenZipDetails::default()
        });
        times[0].push(details.created);
        times[1].push(details.accessed);
        times[2].push(details.modified);
        attributes.push(details.attributes);
    }
    push_property(&mut header, K_NAME, &names);
    for (id, times) in [K_C_TIME, K_A_TIME, K_M_TIME].into_iter().zip(&times) {
        push_values(&mut header, id, times, u64::to_le_bytes);
    }
    push_values(&mut header, K_WIN_ATTRIBUTES, &attributes, u32::to_le_bytes);
    header.extend_from_slice(&[K_END, K_END]);
    header
}

/// Where each of `streams` is and how it is packed: a block of one LZMA2
/// coder each, holding one file.
fn push_streams(header: &mut Vec<u8>, streams: &[&Stream]) {
    let count = streams.len() as u64;
    header.extend_from_slice(&[K_MAIN_STREAMS_INFO, K_PACK_INFO, 0]);
    push_number(header, count);
    header.push(K_SIZE);
    for stream in streams {
        push_number(header, stream.packed);
    }
    header.extend_from_slice(&[K_END, K_UNPACK_INFO, K_FOLDER]);
    push_number(header, count);
    header.push(0);
    for stream in streams {
        // One coder: a method id of one byte, with one byte of properties.
        header.extend_from_slice(&[1, 0x21, 0x21, 1, stream.window]);
    }
    header.push(K_CODERS_UNPACK_SIZE);
    for stream in streams {
        push_number(header, stream.size);
    }
    header.extend_from_slice(&[K_CRC, 1]);
    for stream in streams {
        header.extend_from_slice(&stream.crc.to_le_bytes());
    }
    header.extend_from_slice(&[K_END, K_SUB_STREAMS_INFO, K_END, K_END]);
}

/// The `solid` block of `packed` bytes, encrypted over LZMA2, and the
/// shares of `streams`, the files in it.
fn push_solid_streams(header: &mut Vec<u8>, streams: &[&Stream], solid: &Solid, packed: u64) {
    header.extend_from_slice(&[K_MAIN_STREAMS_INFO, K_PACK_INFO, 0, 1, K_SIZE]);
    push_number(header, packed);
    header.extend_from_slice(&[K_END, K_UNPACK_INFO, K_FOLDER, 1, 0]);
    // Two coders, listed in the order they are undone: AES, a method id of
    // four bytes with properties, and LZMA2, as in `push_streams`.
    header.extend_from_slice(&[2, 0x24, 0x06, 0xf1, 0x07, 0x01]);
    push_number(header, PROPERTIES as u64);
    header.extend_from_slice(&solid.encryption.properties());
    let window = solid.options.as_ref().map_or(0, |options| options.dict_size);
    header.extend_from_slice(&[0x21, 0x21, 1, window_property(window)]);
    // LZMA2, the second coder, reads what AES, the first, puts out.
    header.extend_from_slice(&[1, 0]);
    header.push(K_CODERS_UNPACK_SIZE);
    push_number(header, solid.compressed);
    push_number(header, solid.size);
    header.extend_from_slice(&[K_END, K_SUB_STREAMS_INFO, K_NUM_UNPACK_STREAM]);
    push_number(header, streams.len() as u64);
    // The last file's size is what the others leave of the block.
    if let Some((_, others)) = streams.split_last().filter(|(_, others)| !others.is_empty()) {
        header.push(K_SIZE);
        for stream in others {
            push_number(header, stream.size);
        }
    }
    header.extend_from_slice(&[K_CRC, 1]);
    for stream in streams {
        header.extend_from_slice(&stream.crc.to_le_bytes());
    }
    header.extend_from_slice(&[K_END, K_END]);
}

/// Adds the property `id` with the value of each entry that has one; nothing
/// when none has.
fn push_values<T: Copy, const N: usize>(
    header: &mut Vec<u8>,
    id: u8,
    values: &[Option<T>],
    bytes: impl Fn(T) -> [u8; N],
) {
    if values.iter().all(Option::is_none) {
        return;
    }
    // It begins with 1 when every entry has the value.
    let mut property = if values.iter().all(Option::is_some) {
        vec![1]
    } else {
        let mut some = vec![0];
        some.extend_from_slice(&bit_vector(values.iter().map(Option::is_some)));
        some
    };
    // The values follow here, not in another stream.
    property.push(0);
    for value in values.iter().flatten() {
        property.extend_from_slice(&bytes(*value));
    }
    push_property(header, id, &property);
}

/// Adds the property `id` with the value `value`.
fn push_property(header: &mut Vec<u8>, id: u8, value: &[u8]) {
    header.push(id);
    push_number(header, value.len() as u64);
    header.extend_from_slice(value);
}

/// `bits` as 7z packs them, the first in the highest bit.
fn bit_vector(bits: impl Iterator<Item = bool>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (index, bit) in bits.enumerate() {
        if index % 8 == 0 {
            bytes.push(0);
        }
        if let Some(byte) = bytes.last_mut().filter(|_| bit) {
            *byte |= 0x80 >> (index % 8);
        }
    }
    bytes
}

/// Adds `value` in 7z's form: the first byte says in its highest bits how
/// many bytes follow, and holds the highest bits of the value in the rest.
fn push_number(header: &mut Vec<u8>, value: u64) {
    let bytes = value.to_le_bytes();
    for extra in 0..8_u32 {
        // `extra` bytes and the 7 - `extra` bits left in the first.
        if value < 1 << (7 * (extra + 1)) {
            let marker = !(0xff_u8 >> extra);
            let following = usize::try_from(extra).unwrap_or(0);
            header.push(marker | bytes[following]);
            header.extend_from_slice(&bytes[..following]);
            return;
        }
    }
    header.push(0xff);
    header.extend_from_slice(&bytes);
}

/// The LZMA2 property of the smallest window that holds `size` bytes: 2 or
/// 3 times a power of two.
fn window_property(size: u32) -> u8 {
    (0..40_u8)
        .find(|property| {
            let window = u64::from(2 | (property & 1)) << (property / 2 + 11);
            window >= u64::from(size)
        })
        .unwrap_or(40)
}

/// The attribute bits that carry the Unix `mode` (type and permissions).
fn unix_mode(mode: u32) -> u32 {
    FILE_ATTRIBUTE_UNIX_EXTENSION | ((mode & 0xffff) << 16)
}

/// A GIO output stream that can seek.
struct SeekableOutput(gio::FileOutputStream);

impl Write for SeekableOutput {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self
            .0
            .write(buffer, gio::Cancellable::NONE)
            .map_err(io::Error::other)?;
        usize::try_from(written).map_err(io::Error::other)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush(gio::Cancellable::NONE).map_err(io::Error::other)
    }
}

impl Seek for SeekableOutput {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let (offset, from) = match position {
            SeekFrom::Start(offset) => (
                i64::try_from(offset).map_err(io::Error::other)?,
                glib::SeekType::Set,
            ),
            SeekFrom::Current(offset) => (offset, glib::SeekType::Cur),
            SeekFrom::End(offset) => (offset, glib::SeekType::End),
        };
        self.0
            .seek(offset, from, gio::Cancellable::NONE)
            .map_err(io::Error::other)?;
        u64::try_from(self.0.tell()).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_take_the_bytes_7_zip_gives_them() {
        let number = |value| {
            let mut bytes = Vec::new();
            push_number(&mut bytes, value);
            bytes
        };
        assert_eq!(number(0), [0]);
        assert_eq!(number(0x7f), [0x7f]);
        assert_eq!(number(0x80), [0x80, 0x80]);
        assert_eq!(number(0x3fff), [0xbf, 0xff]);
        assert_eq!(number(0x4000), [0xc0, 0x00, 0x40]);
        assert_eq!(number(0x1234_5678), [0xf0, 0x78, 0x56, 0x34, 0x12][..].to_vec());
        assert_eq!(number(u64::MAX), [0xff; 9]);
        assert_eq!(number(1 << 55)[0], 0xfe);
        assert_eq!(number(1 << 56)[0], 0xff);
    }

    #[test]
    fn a_window_property_is_the_smallest_that_holds_the_size() {
        assert_eq!(window_property(4096), 0);
        assert_eq!(window_property(64 * 1024), 8);
        assert_eq!(window_property(64 * 1024 + 1), 9);
        assert_eq!(window_property(8 * 1024 * 1024), 22);
        assert_eq!(bit_vector([true, false, true].into_iter()), [0b1010_0000]);
    }
}
