// SPDX-License-Identifier: AGPL-3.0-only
//! Checks the Zstandard history window before the decoder may retain it, and
//! computes the checksum of a frame ([`XxHash64`]), which the decoder reads
//! and does not compare.
//!
//! The window is a frame-header field, independent of TAR member sizes.
//! A stream with a large window can make a streaming read retain that
//! much output before yielding its first byte, so extraction's output
//! limits cannot protect this allocation.

use std::io::{self, Read};

use crate::archive::MAX_DECODER_MEMORY_KIB;

/// Checks one frame's window and returns the header bytes already read.
/// The decoder must replay these bytes instead of rereading a source that
/// could change in between. Other magic values, including skippable frames,
/// are left to the decoder. No compressed block is read here.
pub(super) fn checked_header(source: &mut (impl Read + ?Sized)) -> io::Result<Vec<u8>> {
    let mut header = RecordedHeader {
        source,
        bytes: Vec::with_capacity(18),
    };
    let window = read_window(&mut header)?;
    if window > u64::from(MAX_DECODER_MEMORY_KIB) * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::OutOfMemory,
            "Zstandard window exceeds the archive decoder memory limit",
        ));
    }
    Ok(header.bytes)
}

/// Retains the at most 18 bytes the window parser consumes for replay.
struct RecordedHeader<'a, R: ?Sized> {
    source: &'a mut R,
    bytes: Vec<u8>,
}

impl<R: Read + ?Sized> Read for RecordedHeader<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.source.read(buffer)?;
        self.bytes.extend_from_slice(&buffer[..count]);
        Ok(count)
    }
}

/// The frame's history window. In a single-segment frame it is the
/// content size; otherwise it is computed from the window descriptor.
fn read_window(source: &mut (impl Read + ?Sized)) -> io::Result<u64> {
    let mut magic = [0; 4];
    source.read_exact(&mut magic)?;
    if magic != [0x28, 0xb5, 0x2f, 0xfd] {
        return Ok(0);
    }
    let mut descriptor = [0];
    source.read_exact(&mut descriptor)?;
    let descriptor = descriptor[0];
    if descriptor & 0x20 == 0 {
        let mut window = [0];
        source.read_exact(&mut window)?;
        let base = 1u64 << (10 + (window[0] >> 3));
        return Ok(base + (base / 8) * u64::from(window[0] & 7));
    }
    let dictionary_bytes = [0, 1, 2, 4][usize::from(descriptor & 3)];
    let mut dictionary = [0; 4];
    source.read_exact(&mut dictionary[..dictionary_bytes])?;
    let size_bytes = [1, 2, 4, 8][usize::from(descriptor >> 6)];
    let mut size = [0; 8];
    source.read_exact(&mut size[..size_bytes])?;
    let size = u64::from_le_bytes(size);
    // Two-byte content sizes store their value minus 256.
    Ok(if size_bytes == 2 { size + 256 } else { size })
}

const PRIME_1: u64 = 0x9e37_79b1_85eb_ca87;
const PRIME_2: u64 = 0xc2b2_ae3d_27d4_eb4f;
const PRIME_3: u64 = 0x1656_67b1_9e37_79f9;
const PRIME_4: u64 = 0x85eb_ca77_c2b2_ae63;
const PRIME_5: u64 = 0x27d4_eb2f_1656_67c5;
/// What is hashed at a time: eight bytes for each of four lanes.
const STRIPE: usize = 32;

/// XXH64 with the seed 0, by its specification
/// (`github.com/Cyan4973/xxHash`, `doc/xxhash_spec.md`): the hash whose low
/// four bytes end a Zstandard frame (RFC 8878, 3.1.1).
pub(super) struct XxHash64 {
    lanes: [u64; 4],
    /// The bytes that are no whole stripe yet.
    rest: [u8; STRIPE],
    rest_length: usize,
    length: u64,
}

impl Default for XxHash64 {
    fn default() -> Self {
        Self {
            lanes: [
                PRIME_1.wrapping_add(PRIME_2),
                PRIME_2,
                0,
                0u64.wrapping_sub(PRIME_1),
            ],
            rest: [0; STRIPE],
            rest_length: 0,
            length: 0,
        }
    }
}

fn round(lane: u64, input: u64) -> u64 {
    lane.wrapping_add(input.wrapping_mul(PRIME_2))
        .rotate_left(31)
        .wrapping_mul(PRIME_1)
}

impl XxHash64 {
    fn add_stripe(&mut self, stripe: &[u8; STRIPE]) {
        let (words, _) = stripe.as_chunks::<8>();
        for (lane, word) in self.lanes.iter_mut().zip(words) {
            *lane = round(*lane, u64::from_le_bytes(*word));
        }
    }

    /// Adds `bytes`.
    pub(super) fn update(&mut self, mut bytes: &[u8]) {
        self.length += bytes.len() as u64;
        if self.rest_length > 0 {
            let count = bytes.len().min(STRIPE - self.rest_length);
            self.rest[self.rest_length..][..count].copy_from_slice(&bytes[..count]);
            self.rest_length += count;
            bytes = &bytes[count..];
            if self.rest_length < STRIPE {
                return;
            }
            let stripe = self.rest;
            self.add_stripe(&stripe);
            self.rest_length = 0;
        }
        let (stripes, rest) = bytes.as_chunks::<STRIPE>();
        for stripe in stripes {
            self.add_stripe(stripe);
        }
        self.rest[..rest.len()].copy_from_slice(rest);
        self.rest_length = rest.len();
    }

    fn finish(&self) -> u64 {
        let mut hash = if self.length >= STRIPE as u64 {
            let [first, second, third, fourth] = self.lanes;
            let joined = first
                .rotate_left(1)
                .wrapping_add(second.rotate_left(7))
                .wrapping_add(third.rotate_left(12))
                .wrapping_add(fourth.rotate_left(18));
            self.lanes.iter().fold(joined, |hash, lane| {
                (hash ^ round(0, *lane))
                    .wrapping_mul(PRIME_1)
                    .wrapping_add(PRIME_4)
            })
        } else {
            PRIME_5
        };
        hash = hash.wrapping_add(self.length);
        let (words, mut rest) = self.rest[..self.rest_length].as_chunks::<8>();
        for word in words {
            hash ^= round(0, u64::from_le_bytes(*word));
            hash = hash.rotate_left(27).wrapping_mul(PRIME_1).wrapping_add(PRIME_4);
        }
        if let Some((word, after)) = rest.split_first_chunk::<4>() {
            hash ^= u64::from(u32::from_le_bytes(*word)).wrapping_mul(PRIME_1);
            hash = hash.rotate_left(23).wrapping_mul(PRIME_2).wrapping_add(PRIME_3);
            rest = after;
        }
        for byte in rest {
            hash ^= u64::from(*byte).wrapping_mul(PRIME_5);
            hash = hash.rotate_left(11).wrapping_mul(PRIME_1);
        }
        hash = (hash ^ (hash >> 33)).wrapping_mul(PRIME_2);
        hash = (hash ^ (hash >> 29)).wrapping_mul(PRIME_3);
        hash ^ (hash >> 32)
    }

    /// The low half of the hash, a frame's checksum.
    #[expect(clippy::cast_possible_truncation, reason = "only the low half is recorded")]
    pub(super) fn finish_low(&self) -> u32 {
        self.finish() as u32
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// The values the xxHash library gives for the same bytes, whatever parts
    /// they come in.
    #[test]
    fn the_hash_is_xxh64() {
        let bytes: Vec<u8> = (0..=255).cycle().take(1000).collect();
        for (length, expected) in [
            (0, 0xef46_db37_51d8_e999),
            (1, 0xe934_a84a_db05_2768),
            (3, 0xe5c7_bb45_33bc_65dd),
            (4, 0xffce_d860_4453_cc1e),
            (7, 0x14cc_643f_630c_72d2),
            (8, 0x884a_1736_14b8_1b8d),
            (31, 0xc346_d2b5_9b4d_8ee1),
            (32, 0xcbf5_9c51_16ff_32b4),
            (33, 0x0c53_5d1a_cafb_8ead),
            (63, 0xe26a_a9e2_a95f_8e4f),
            (64, 0xf7c6_7301_db67_13f0),
            (100, 0x6ac1_e580_3216_6597),
            (1000, 0x6ef4_36b0_0eba_4078),
        ] {
            for part in [1, 5, 32, 33, 1000] {
                let mut hash = XxHash64::default();
                for part in bytes[..length].chunks(part) {
                    hash.update(part);
                }
                assert_eq!(hash.finish(), expected, "{length} bytes in parts of {part}");
            }
        }
    }

    #[test]
    fn window_descriptor_boundary_is_checked_without_reading_blocks() {
        // Exponent 17 describes a 128 MiB window; a nonzero mantissa
        // increases it beyond the budget. No compressed block is supplied.
        for (descriptor, allowed) in [(136, true), (137, false), (255, false)] {
            let mut source = Cursor::new([0x28, 0xb5, 0x2f, 0xfd, 0, descriptor]);
            let result = checked_header(&mut source);
            assert_eq!(result.is_ok(), allowed);
            if !allowed {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::OutOfMemory);
            }
            assert_eq!(source.position(), 6);
        }
    }

    #[test]
    fn single_segment_sizes_and_dictionary_fields_are_read_without_allocating() {
        for (flag, size_bytes, size) in [(0, 1, 42u64), (1, 2, 513), (2, 4, 1024), (3, 8, 2048)] {
            for (dictionary_flag, dictionary_bytes) in [(0, 0), (1, 1), (2, 2), (3, 4)] {
                let mut header = vec![0x28, 0xb5, 0x2f, 0xfd, 0x20 | flag << 6 | dictionary_flag];
                header.extend(vec![0; dictionary_bytes]);
                let encoded = if size_bytes == 2 { size - 256 } else { size };
                header.extend_from_slice(&encoded.to_le_bytes()[..size_bytes]);
                assert_eq!(read_window(&mut header.as_slice()).unwrap(), size);
            }
        }
        for size in [128 * 1024 * 1024u64, 128 * 1024 * 1024 + 1, u64::MAX] {
            let mut header = vec![0x28, 0xb5, 0x2f, 0xfd, 0xe0];
            header.extend_from_slice(&size.to_le_bytes());
            let mut source = Cursor::new(header);
            assert_eq!(checked_header(&mut source).is_ok(), size <= 128 * 1024 * 1024);
            assert_eq!(source.position(), 13);
        }
    }

    #[test]
    fn skippable_frames_are_left_for_the_decoder() {
        let mut source = Cursor::new([0x50, 0x2a, 0x4d, 0x18]);
        assert_eq!(checked_header(&mut source).unwrap(), [0x50, 0x2a, 0x4d, 0x18]);
        assert_eq!(source.position(), 4);
    }

    #[test]
    fn replay_uses_the_checked_header_even_if_the_source_changes() {
        let original = [0x28, 0xb5, 0x2f, 0xfd, 0, 0, 42];
        let mut source = Cursor::new(original);
        let header = checked_header(&mut source).unwrap();
        // The source changes after inspection. The decoder receives the
        // inspected prefix, with the unread bytes from the current source.
        source.get_mut()[5] = 255;
        let mut replayed = Vec::new();
        Cursor::new(header)
            .chain(source)
            .read_to_end(&mut replayed)
            .unwrap();
        assert_eq!(replayed, original);
    }
}
