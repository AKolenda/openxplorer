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

use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom, Write};

use gio::prelude::*;
use lzma_rust2::{LzmaOptions, LzmaWriter};

use super::super::ArchiveError;
use super::chunks::{lzma2, lzma_options, lzma_part, lzma_workers, read_part, Packing, Parts};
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
const K_EMPTY_STREAM: u8 = 0x0e;
const K_EMPTY_FILE: u8 = 0x0f;
const K_NAME: u8 = 0x11;
const K_M_TIME: u8 = 0x14;
const K_WIN_ATTRIBUTES: u8 = 0x15;
const K_ENCODED_HEADER: u8 = 0x17;

/// One file or folder, for the last header.
struct Entry {
    name: String,
    is_folder: bool,
    modified: u64,
    attributes: u32,
    /// Its data; `None` for a folder or an empty file.
    stream: Option<Stream>,
}

/// The LZMA2 stream of one file.
#[derive(Default)]
struct Stream {
    packed: u64,
    size: u64,
    crc: u32,
    /// The property byte that says how large its window is.
    window: u8,
}

/// A part of a file being compressed; the last one ends the file.
struct Pending {
    entry: usize,
    last: bool,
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
}

impl SevenZipWriter {
    /// A writer into `output`, compressing at `level` (1 to 9) on workers
    /// that `packing` stops and counts.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::SevenZipNotSeekable`] when `output` cannot seek back to the
    /// start, or the output's error.
    pub(in crate::archive) fn new(
        output: &gio::FileOutputStream,
        level: Option<u32>,
        packing: Packing,
    ) -> Result<Self, ArchiveError> {
        if !output.can_seek() {
            return Err(ArchiveError::SevenZipNotSeekable);
        }
        let mut output = SeekableOutput(output.clone());
        // Filled in at the end; until then this is no 7z archive.
        output.write_all(&[0; START_HEADER_BYTES])?;
        let level = level.unwrap_or(DEFAULT_LEVEL).clamp(1, 9);
        Ok(Self {
            output,
            level,
            entries: Vec::new(),
            packed: 0,
            parts: Parts::new(packing, lzma_workers(level)),
            pending: VecDeque::new(),
            checksum: crc32fast::Hasher::new(),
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
            stream: None,
        });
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
        let entry = self.entries.len();
        let part_size = lzma_part(self.level);
        let mut data = read_part(content, part_size, cancel, waiting)?;
        self.entries.push(Entry {
            name: name.to_owned(),
            is_folder: false,
            modified,
            attributes: unix_mode(0o100_000 | mode),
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
            self.pending.push_back(Pending { entry, last });
            data = next;
        }
        Ok(())
    }

    /// Waits for the next part and writes it.
    fn write_part(&mut self, waiting: &mut dyn FnMut()) -> Result<(), ArchiveError> {
        let (Some(part), Some(pending)) = (self.parts.next(waiting), self.pending.pop_front()) else {
            return Err(ArchiveError::IncompleteWrite);
        };
        let part = part?;
        self.output.write_all(&part.bytes)?;
        self.packed += part.bytes.len() as u64;
        self.checksum.combine(&part.checksum);
        if let Some(stream) = &mut self.entries[pending.entry].stream {
            stream.packed += part.bytes.len() as u64;
            stream.size += part.size;
            if pending.last {
                stream.crc = std::mem::take(&mut self.checksum).finalize();
            }
        }
        Ok(())
    }

    /// Writes the headers and goes back to write the start header, once
    /// every file is written; `waiting` is called now and then until then.
    pub(in crate::archive) fn finish(mut self, waiting: &mut dyn FnMut()) -> Result<(), ArchiveError> {
        while !self.pending.is_empty() {
            self.write_part(waiting)?;
        }
        let header = header(&self.entries);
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
/// order after the start header.
fn header(entries: &[Entry]) -> Vec<u8> {
    let mut header = vec![K_HEADER];
    let streams: Vec<&Stream> = entries.iter().filter_map(|entry| entry.stream.as_ref()).collect();
    if !streams.is_empty() {
        push_streams(&mut header, &streams);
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
    // Each begins with 1: every entry has the value.
    let mut times = vec![1, 0];
    let mut attributes = vec![1, 0];
    for entry in entries {
        for unit in entry.name.encode_utf16().chain([0]) {
            names.extend_from_slice(&unit.to_le_bytes());
        }
        let ticks = entry
            .modified
            .saturating_mul(NT_TICKS_PER_SECOND)
            .saturating_add(NT_UNIX_EPOCH);
        times.extend_from_slice(&ticks.to_le_bytes());
        attributes.extend_from_slice(&entry.attributes.to_le_bytes());
    }
    push_property(&mut header, K_NAME, &names);
    push_property(&mut header, K_M_TIME, &times);
    push_property(&mut header, K_WIN_ATTRIBUTES, &attributes);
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
