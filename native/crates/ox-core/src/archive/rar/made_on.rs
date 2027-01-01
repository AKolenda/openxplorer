// SPDX-License-Identifier: AGPL-3.0-only
//! The systems the members of a RAR were made on. A RAR records Unix
//! permissions only for a member made on Unix; `bsdtar` makes some up for
//! any other and does not say so (ARC-018).

use std::io::{self, BufRead, BufReader, Read};

use super::super::source::ArchiveStream;
use super::super::ArchiveError;
use crate::transfer::Cancellation;

/// The start of a RAR4 archive, and of a RAR5 archive.
const RAR4: &[u8] = b"Rar!\x1a\x07\x00";
const RAR5: &[u8] = b"Rar!\x1a\x07\x01\x00";
/// The largest header of a RAR5 block, by its format.
const MAX_HEADER_BYTES: u64 = 2 * 1024 * 1024;

/// Whether every member of the RAR `archive` was made on DOS, OS/2 or
/// Windows, so that it records no permissions. `false` as soon as one was
/// not, and where that cannot be told, as with encrypted headers: what
/// `bsdtar` says is believed then, which only ever takes rights away.
///
/// # Errors
///
/// [`ArchiveError::Cancelled`].
pub(super) fn is_all_from_windows(
    archive: Box<dyn ArchiveStream>,
    cancel: &Cancellation,
) -> Result<bool, ArchiveError> {
    let mut archive = BufReader::new(archive);
    let is_all = read_all(&mut archive, cancel);
    if cancel.is_cancelled() {
        return Err(ArchiveError::Cancelled);
    }
    Ok(is_all.unwrap_or(false))
}

/// What the header of a block says.
enum Block {
    /// A file or folder.
    Member { is_from_windows: bool },
    /// Anything else, such as a comment.
    Other,
    /// Nothing follows, or nothing that can be read.
    End { is_encrypted: bool },
}

fn read_all(archive: &mut BufReader<Box<dyn ArchiveStream>>, cancel: &Cancellation) -> io::Result<bool> {
    let mut start = [0; RAR4.len()];
    archive.read_exact(&mut start)?;
    let next_block = if start == RAR4 {
        rar4_block
    } else {
        let mut last = [0; 1];
        archive.read_exact(&mut last)?;
        if [&start[..], &last[..]].concat() != RAR5 {
            return Ok(false);
        }
        rar5_block
    };
    // An archive may also end without saying so.
    while !cancel.is_cancelled() && !archive.fill_buf()?.is_empty() {
        let (block, data) = next_block(archive)?;
        match block {
            Block::Member {
                is_from_windows: false,
            } => return Ok(false),
            Block::End { is_encrypted } => return Ok(!is_encrypted),
            Block::Member { .. } | Block::Other => {}
        }
        archive.seek_relative(i64::try_from(data).map_err(|_| invalid())?)?;
    }
    Ok(true)
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

/// The next block of a RAR4, and the size of the data after it.
fn rar4_block(archive: &mut BufReader<Box<dyn ArchiveStream>>) -> io::Result<(Block, u64)> {
    // A checksum, the type, the flags and the size of the whole header.
    let mut start = [0; 7];
    archive.read_exact(&mut start)?;
    let flags = u16::from_le_bytes([start[3], start[4]]);
    let size = usize::from(u16::from_le_bytes([start[5], start[6]]));
    let mut fields = vec![0; size.checked_sub(start.len()).ok_or_else(invalid)?];
    archive.read_exact(&mut fields)?;
    let number = |at: usize| {
        let bytes = fields.get(at..at + 4).ok_or_else(invalid)?;
        Ok::<_, io::Error>(u64::from(u32::from_le_bytes(
            bytes.try_into().map_err(|_| invalid())?,
        )))
    };
    let kind = start[2];
    let mut data = if flags & 0x8000 == 0 { 0 } else { number(0)? };
    let is_member = kind == 0x74;
    // The upper half of the size of the data of a member or a service block.
    if (is_member || kind == 0x7a) && flags & 0x0100 != 0 {
        data |= number(25)? << 32;
    }
    let block = match kind {
        // DOS, OS/2 and Windows are the first three systems.
        0x74 => Block::Member {
            is_from_windows: *fields.get(8).ok_or_else(invalid)? <= 2,
        },
        // The main header says whether all others are encrypted.
        0x73 if flags & 0x0080 != 0 => Block::End { is_encrypted: true },
        0x7b => Block::End { is_encrypted: false },
        _ => Block::Other,
    };
    Ok((block, data))
}

/// The next block of a RAR5, and the size of the data after it.
fn rar5_block(archive: &mut BufReader<Box<dyn ArchiveStream>>) -> io::Result<(Block, u64)> {
    archive.read_exact(&mut [0; 4])?; // The checksum.
    let size = rar5_number(archive)?;
    if size > MAX_HEADER_BYTES {
        return Err(invalid());
    }
    let mut header = Vec::new();
    archive.take(size).read_to_end(&mut header)?;
    let fields = &mut &header[..];
    let kind = rar5_number(fields)?;
    let flags = rar5_number(fields)?;
    if flags & 1 != 0 {
        rar5_number(fields)?; // The size of the extra area.
    }
    let data = if flags & 2 == 0 { 0 } else { rar5_number(fields)? };
    let block = match kind {
        2 => {
            let has = rar5_number(fields)?;
            rar5_number(fields)?; // The unpacked size.
            rar5_number(fields)?; // The attributes.
            for optional in [2, 4] {
                if has & optional != 0 {
                    fields.read_exact(&mut [0; 4])?; // The date, the checksum.
                }
            }
            rar5_number(fields)?; // The compression.
            Block::Member {
                is_from_windows: rar5_number(fields)? == 0,
            }
        }
        4 => Block::End { is_encrypted: true },
        5 => Block::End { is_encrypted: false },
        _ => Block::Other,
    };
    Ok((block, data))
}

/// A number of a RAR5: seven bits in each byte, the lowest first, and the
/// top bit in every byte but the last.
fn rar5_number(source: &mut impl Read) -> io::Result<u64> {
    let mut number = 0;
    for shift in (0..64).step_by(7) {
        let mut byte = [0; 1];
        source.read_exact(&mut byte)?;
        number |= u64::from(byte[0] & 0x7f) << shift;
        if byte[0] & 0x80 == 0 {
            return Ok(number);
        }
    }
    Err(invalid())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn is_all(bytes: Vec<u8>) -> bool {
        is_all_from_windows(Box::new(Cursor::new(bytes)), &Cancellation::new()).expect("not cancelled")
    }

    /// A RAR4 block whose data, if any, is `fields`' first number long.
    fn old(kind: u8, flags: u16, fields: &[u8], data: &[u8]) -> Vec<u8> {
        let size = u16::try_from(7 + fields.len()).expect("small").to_le_bytes();
        let flags = flags.to_le_bytes();
        let start = [0, 0, kind, flags[0], flags[1], size[0], size[1]];
        [&start[..], fields, data].concat()
    }

    fn old_member(system: u8) -> Vec<u8> {
        let mut fields = vec![3, 0, 0, 0, 3, 0, 0, 0, system];
        fields.extend([0; 16]);
        old(0x74, 0x8000, &fields, b"abc")
    }

    /// A RAR5 block with three bytes of data after a header of `fields`.
    fn new(kind: u8, fields: &[u8]) -> Vec<u8> {
        let size = u8::try_from(3 + fields.len()).expect("small");
        [&[0, 0, 0, 0, size, kind, 2, 3][..], fields, b"abc"].concat()
    }

    fn new_member(system: u8) -> Vec<u8> {
        // A date and a checksum, sizes of two bytes, then the system.
        new(2, &[6, 0x83, 1, 0x20, 0, 0, 0, 0, 0, 0, 0, 0, 0x80, 1, system, 0])
    }

    /// parity: ARC-018
    #[test]
    fn only_a_rar_made_on_windows_throughout_records_no_permissions() {
        let old_archive = |blocks: &[Vec<u8>]| [RAR4, &old(0x73, 0, &[0; 6], b""), &blocks.concat()].concat();
        let new_archive = |blocks: &[Vec<u8>]| [RAR5, &new(1, &[0]), &blocks.concat()].concat();
        let (old_end, new_end) = (old(0x7b, 0, b"", b""), new(5, &[0]));

        for (is_from_windows, old_system, new_system) in [(true, 2, 0), (false, 3, 1)] {
            for has_end in [true, false] {
                let mut members = vec![old_member(0), old(0x7a, 0x8000, &[3, 0, 0, 0], b"abc")];
                members.push(old_member(old_system));
                members.extend(has_end.then(|| old_end.clone()));
                assert_eq!(is_all(old_archive(&members)), is_from_windows, "RAR4");
                let mut members = vec![new_member(0), new(3, &[0]), new_member(new_system)];
                members.extend(has_end.then(|| new_end.clone()));
                assert_eq!(is_all(new_archive(&members)), is_from_windows, "RAR5");
            }
        }
    }

    /// parity: ARC-018
    #[test]
    fn what_cannot_be_read_counts_as_recorded() {
        let encrypted = old(0x73, 0x0080, &[0; 6], b"");
        assert!(!is_all([RAR4, &encrypted, &old_member(2)].concat()));
        assert!(!is_all([RAR5, &new(4, &[0]), &new_member(0)].concat()));
        assert!(!is_all(b"MZ is no RAR".to_vec()));
        assert!(!is_all(Vec::new()));
        let cut = old_member(2);
        assert!(!is_all([RAR4, &cut[..12]].concat()));
        // A size no header has, and a number that never ends.
        assert!(!is_all([RAR4, &[0, 0, 0x74, 0, 0, 1, 0]].concat()));
        assert!(!is_all([RAR5, &[0xff; 40]].concat()));
    }
}
