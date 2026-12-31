// SPDX-License-Identifier: AGPL-3.0-only
//! An XZ stream of several blocks, decompressed several blocks at a time.
//!
//! `xz` with threads, the default since 5.6, cuts its data into blocks that
//! know nothing of each other, and lists them in an index at the end of the
//! file. Here each block is handed to a worker as an `.xz` file of its own:
//! the header the archive has, the block, and an index of that one block.
//! The decoder is the one that reads any other XZ stream, so every check it
//! makes is made here too: the block's checksum, the sizes the index lists
//! and the limit on its window. (The threaded reader of `lzma-rust2` checks
//! no checksum and keeps what it unpacked without a limit.)
//!
//! Only a file that is exactly one stream with a sound index is read this
//! way, and only when a few of its blocks fit in the memory allowed for
//! them. Any other goes to the ordinary reader, which says what is wrong
//! with it.

use std::io::{self, Cursor, Read, Seek, SeekFrom};

use crate::archive::pool::OrderedPool;
use crate::archive::source::available_memory;
use crate::archive::{ArchiveError, MAX_DECODER_MEMORY_KIB};

/// The bytes of the header and of the footer of a stream.
const ENDS: u64 = 12;
/// What a stream header starts with, before its two bytes of flags.
const HEADER_MAGIC: [u8; 6] = [0xfd, b'7', b'z', b'X', b'Z', 0];
/// What a stream footer ends with.
const FOOTER_MAGIC: [u8; 2] = *b"YZ";
/// The most memory for blocks being decompressed or waiting to be read.
const MOST_MEMORY: u64 = 512 * 1024 * 1024;
/// The largest index read: more blocks than any archive has.
const MOST_INDEX: u64 = 1024 * 1024;

/// A block, as the index lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Block {
    start: u64,
    /// Its size without its padding, which the index lists.
    unpadded: u64,
    unpacked: u64,
}

impl Block {
    /// Its size in the file, a multiple of four.
    fn packed(self) -> u64 {
        self.unpadded.next_multiple_of(4)
    }

    /// The packed and unpacked data, the decoder's window and its buffers.
    fn memory(self) -> u64 {
        // lzma-rust2 0.27's LzDecoder::grow_slow starts at 64 KiB and
        // doubles as output is produced, up to the declared dictionary.
        // Allow for filter read-ahead and the extra byte checked by unpack.
        let window = self
            .unpacked
            .saturating_add(64 * 1024)
            .saturating_mul(2)
            .min(u64::from(MAX_DECODER_MEMORY_KIB) * 1024);
        self.packed()
            .saturating_add(self.unpacked)
            .saturating_add(window)
            .saturating_add(256 * 1024)
    }
}

/// What a worker makes of a block.
type Unpacked = io::Result<Vec<u8>>;

/// Reads the blocks of one stream, in order.
pub(super) struct XzBlocks<S> {
    source: S,
    /// The stream's header, which every block is given.
    header: [u8; 12],
    blocks: std::vec::IntoIter<Block>,
    pool: OrderedPool<Unpacked>,
    /// The memory of each block handed out, oldest first, and of all.
    handed_out: std::collections::VecDeque<u64>,
    memory: u64,
    most_memory: u64,
    current: Cursor<Vec<u8>>,
}

impl<S: Read + Seek> XzBlocks<S> {
    /// A reader of the stream in `source`, when it is one whose blocks can
    /// be read side by side; `None` for any other, and for one that cannot
    /// be read, which the ordinary reader then reports.
    pub(super) fn open(source: S) -> Option<Self> {
        Self::within(source, MOST_MEMORY.min(available_memory() / 8))
    }

    /// [`Self::open`], using at most `most_memory`.
    fn within(mut source: S, most_memory: u64) -> Option<Self> {
        if std::thread::available_parallelism().is_ok_and(|processors| processors.get() == 1) {
            return None;
        }
        let (header, blocks) = read_index(&mut source).ok()??;
        // At least two at a time, whichever they are.
        let largest = blocks.iter().map(|block| block.memory()).max()?;
        if blocks.len() < 2 || largest > most_memory / 2 {
            return None;
        }
        Some(Self {
            source,
            header,
            blocks: blocks.into_iter(),
            pool: OrderedPool::new(usize::MAX),
            handed_out: std::collections::VecDeque::new(),
            memory: 0,
            most_memory,
            current: Cursor::default(),
        })
    }

    /// Hands out the next blocks, as many as there is room for.
    fn hand_out(&mut self) -> io::Result<()> {
        while !self.pool.is_full() {
            let Some(&block) = self.blocks.as_slice().first() else {
                return Ok(());
            };
            if self.memory + block.memory() > self.most_memory {
                return Ok(());
            }
            self.blocks.next();
            // Reserve both buffers at their known sizes to avoid doubling
            // them as they fill. The header, single-entry index and footer
            // together take at most 48 bytes.
            let mut stream = Vec::with_capacity(usize::try_from(block.packed() + 48).expect("bounded block"));
            stream.extend_from_slice(&self.header);
            self.source.seek(SeekFrom::Start(block.start))?;
            (&mut self.source).take(block.packed()).read_to_end(&mut stream)?;
            if stream.len() as u64 != ENDS + block.packed() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            end_stream(&mut stream, &self.header, block);
            self.pool.submit(move || unpack(&stream, block.unpacked));
            self.handed_out.push_back(block.memory());
            self.memory += block.memory();
        }
        Ok(())
    }
}

impl<S: Read + Seek> Read for XzBlocks<S> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let count = self.current.read(buffer)?;
            if count > 0 || buffer.is_empty() {
                return Ok(count);
            }
            self.current = Cursor::default();
            self.hand_out()?;
            let Some(unpacked) = self.pool.next() else {
                return Ok(0);
            };
            self.memory -= self.handed_out.pop_front().unwrap_or(0);
            self.current = Cursor::new(unpacked.map_err(stopped)??);
        }
    }
}

/// A worker that panicked met data that is damaged.
fn stopped(_: ArchiveError) -> io::Error {
    io::ErrorKind::InvalidData.into()
}

/// Unpacks `stream`, which holds one block of `size` bytes.
fn unpack(stream: &[u8], size: u64) -> Unpacked {
    let mut data = Vec::with_capacity(usize::try_from(size + 1).expect("bounded block"));
    // To the end, where the checksum and the sizes are checked; a byte more
    // than the index lists is already too much.
    let read = lzma_rust2::XzReader::new_mem_limit(stream, false, MAX_DECODER_MEMORY_KIB)
        .take(size.saturating_add(1))
        .read_to_end(&mut data);
    match read {
        Ok(_) if data.len() as u64 == size => Ok(data),
        Err(error) if error.kind() == io::ErrorKind::OutOfMemory => Err(error),
        // Data in memory cannot fail to be read, only be damaged.
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// Ends `stream`, a header and `block`, with an index of the block and a
/// footer.
fn end_stream(stream: &mut Vec<u8>, header: &[u8; 12], block: Block) {
    let mut index = vec![0, 1];
    put_number(&mut index, block.unpadded);
    put_number(&mut index, block.unpacked);
    index.resize(index.len().next_multiple_of(4), 0);
    let checksum = crc32fast::hash(&index);
    index.extend_from_slice(&checksum.to_le_bytes());
    let backward = u32::try_from(index.len() / 4 - 1).expect("an index of a few bytes");
    let mut fields = backward.to_le_bytes().to_vec();
    fields.extend_from_slice(&header[6..8]);
    stream.extend_from_slice(&index);
    stream.extend_from_slice(&crc32fast::hash(&fields).to_le_bytes());
    stream.extend_from_slice(&fields);
    stream.extend_from_slice(&FOOTER_MAGIC);
}

/// The header and the blocks of the stream that is all of `source`; `None`
/// when it is not exactly one stream with a sound index.
fn read_index(source: &mut (impl Read + Seek)) -> io::Result<Option<([u8; 12], Vec<Block>)>> {
    let length = source.seek(SeekFrom::End(0))?;
    if length < 2 * ENDS || !length.is_multiple_of(4) {
        return Ok(None);
    }
    let (mut header, mut footer) = ([0; 12], [0; 12]);
    source.seek(SeekFrom::Start(0))?;
    source.read_exact(&mut header)?;
    source.seek(SeekFrom::Start(length - ENDS))?;
    source.read_exact(&mut footer)?;
    let is_stream = header[..6] == HEADER_MAGIC
        && header[8..] == crc32fast::hash(&header[6..8]).to_le_bytes()
        && footer[10..] == FOOTER_MAGIC
        && footer[8..10] == header[6..8]
        && footer[..4] == crc32fast::hash(&footer[4..10]).to_le_bytes();
    let backward = u32::from_le_bytes([footer[4], footer[5], footer[6], footer[7]]);
    let index_size = (u64::from(backward) + 1) * 4;
    if !is_stream || index_size > MOST_INDEX || index_size > length - 2 * ENDS {
        return Ok(None);
    }
    let index_start = length - ENDS - index_size;
    source.seek(SeekFrom::Start(index_start))?;
    let mut index = Vec::new();
    source.take(index_size).read_to_end(&mut index)?;
    Ok(blocks_of(&index, index_start).map(|blocks| (header, blocks)))
}

/// The blocks `index` lists, which follow the stream's header without a gap
/// up to `end`; `None` for an index that is not sound.
fn blocks_of(index: &[u8], end: u64) -> Option<Vec<Block>> {
    let (listed, checksum) = index.split_last_chunk::<4>()?;
    if *checksum != crc32fast::hash(listed).to_le_bytes() {
        return None;
    }
    let mut rest = listed.strip_prefix(&[0])?;
    let count = take_number(&mut rest)?;
    let mut blocks = Vec::new();
    let mut start = ENDS;
    for _ in 0..count {
        let block = Block {
            start,
            unpadded: take_number(&mut rest).filter(|size| *size > 0)?,
            unpacked: take_number(&mut rest)?,
        };
        start = start.checked_add(block.unpadded.checked_next_multiple_of(4)?)?;
        blocks.push(block);
    }
    let is_padding = rest.len() < 4 && rest.iter().all(|byte| *byte == 0);
    (is_padding && start == end).then_some(blocks)
}

/// Takes a number of XZ's variable length off the start of `data`.
fn take_number(data: &mut &[u8]) -> Option<u64> {
    let mut number = 0_u64;
    for place in 0..9 {
        let (byte, rest) = data.split_first()?;
        *data = rest;
        number |= u64::from(byte & 0x7f) << (7 * place);
        if byte & 0x80 == 0 {
            // One way to write each number.
            return (*byte != 0 || place == 0).then_some(number);
        }
    }
    None
}

/// Appends `number` to `data` in XZ's variable length.
fn put_number(data: &mut Vec<u8>, mut number: u64) {
    while number >= 0x80 {
        data.push(number.to_le_bytes()[0] | 0x80);
        number >>= 7;
    }
    data.push(number.to_le_bytes()[0]);
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use lzma_rust2::{CheckType, XzOptions, XzWriter};

    use super::*;

    const MIB: u64 = 1024 * 1024;

    /// `data` as an XZ stream of blocks of `block` bytes.
    fn packed(data: &[u8], block: u64, check: CheckType) -> Vec<u8> {
        let mut options = XzOptions::with_preset(1);
        // No block is smaller than the window.
        options.lzma_options.dict_size = 64 * 1024;
        options.set_check_sum_type(check);
        options.set_block_size(std::num::NonZeroU64::new(block));
        let mut writer = XzWriter::new(Vec::new(), options).unwrap();
        writer.write_all(data).unwrap();
        writer.finish().unwrap()
    }

    /// Text that packs, of `size` bytes.
    fn text(size: usize) -> Vec<u8> {
        let mut state = 5_u32;
        (0..size)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                b'a' + state.to_le_bytes()[2] % 7
            })
            .collect()
    }

    fn read(stream: Vec<u8>, most_memory: u64) -> Option<io::Result<Vec<u8>>> {
        let mut data = Vec::new();
        let mut reader = XzBlocks::within(Cursor::new(stream), most_memory)?;
        Some(reader.read_to_end(&mut data).map(|_| data))
    }

    /// Whether this computer reads blocks side by side at all.
    fn has_processors() -> bool {
        std::thread::available_parallelism().is_ok_and(|processors| processors.get() > 1)
    }

    /// parity: ARC-024
    #[test]
    fn a_stream_of_blocks_unpacks_to_what_was_packed() {
        if !has_processors() {
            return;
        }
        let data = text(700_001);
        for check in [
            CheckType::None,
            CheckType::Crc32,
            CheckType::Crc64,
            CheckType::Sha256,
        ] {
            for block in [100_000, 350_000, 700_000] {
                let unpacked = read(packed(&data, block, check), 64 * MIB);
                assert!(
                    unpacked.expect("several blocks").expect("sound") == data,
                    "{check:?} {block}"
                );
            }
        }
    }

    /// One block, blocks too large for the memory allowed, two streams, and
    /// a file that is not whole are left to the ordinary reader.
    #[test]
    fn anything_else_is_left_to_the_ordinary_reader() {
        let data = text(400_000);
        let stream = packed(&data, 100_000, CheckType::Crc64);
        let one = packed(&data, 500_000, CheckType::Crc64);
        assert!(read(one, 64 * MIB).is_none(), "one block");
        assert!(read(stream.clone(), 300_000).is_none(), "little memory");
        assert!(read([stream.clone(), stream.clone()].concat(), 64 * MIB).is_none());
        assert!(read([stream.clone(), vec![0; 4]].concat(), 64 * MIB).is_none());
        assert!(read(stream[..stream.len() - 4].to_vec(), 64 * MIB).is_none());
        assert!(read(Vec::new(), 64 * MIB).is_none());
        // Every changed bit of the header, the index and the footer.
        let (_, blocks) = read_index(&mut Cursor::new(&stream)).unwrap().unwrap();
        assert_eq!(blocks.len(), 4);
        let index = usize::try_from(blocks[3].start + blocks[3].packed()).unwrap();
        for place in (0..12).chain(index..stream.len()) {
            for bit in 0..8 {
                let mut changed = stream.clone();
                changed[place] ^= 1 << bit;
                let index = read_index(&mut Cursor::new(changed)).unwrap();
                assert!(index.is_none(), "{place} {bit}");
            }
        }
    }

    /// Changed data never passes: every block's checksum is checked, which
    /// the crate's own threaded reader does not do.
    #[test]
    fn a_changed_block_is_damaged() {
        if !has_processors() {
            return;
        }
        let data = text(300_000);
        let stream = packed(&data, 100_000, CheckType::Crc64);
        for place in (12..stream.len() - 60).step_by(4_999) {
            let mut changed = stream.clone();
            changed[place] ^= 0x10;
            let error = read(changed, 64 * MIB).expect("several blocks").unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{place}");
        }
        // Only the checksum of the first block is changed.
        let (_, blocks) = read_index(&mut Cursor::new(&stream)).unwrap().unwrap();
        let checksum = usize::try_from(blocks[1].start).unwrap() - 1;
        let mut changed = stream;
        changed[checksum] ^= 1;
        assert!(read(changed, 64 * MIB).unwrap().is_err());
    }

    #[test]
    fn numbers_are_read_as_they_are_written_and_in_one_way_only() {
        for number in [0, 1, 127, 128, 300, 1 << 40, (1 << 63) - 1] {
            let mut bytes = Vec::new();
            put_number(&mut bytes, number);
            assert_eq!(take_number(&mut bytes.as_slice()), Some(number));
        }
        assert_eq!(take_number(&mut [0x80, 0].as_slice()), None);
        assert_eq!(take_number(&mut [0xff; 12].as_slice()), None);
        assert_eq!(take_number(&mut [0x80].as_slice()), None);
    }
}
