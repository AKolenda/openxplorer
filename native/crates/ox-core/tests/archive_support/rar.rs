// SPDX-License-Identifier: AGPL-3.0-only
//! A small RAR 4 writer for the tests: members stored without
//! compression, which every program reading RAR reads. RAR's own `rar` is
//! not free software, so the tests write their archives themselves.

/// The start of every RAR 4 archive.
const MARKER: &[u8] = b"Rar!\x1a\x07\x00";
/// Block types.
const MAIN_HEADER: u8 = 0x73;
const FILE_HEADER: u8 = 0x74;
const END_OF_ARCHIVE: u8 = 0x7b;
/// A block followed by data whose size is in its header.
const LONG_BLOCK: u16 = 0x8000;
/// The dictionary bits that mark a folder.
const DIRECTORY: u16 = 0x00e0;
/// The method "store".
const STORED: u8 = 0x30;
/// The host systems: Windows, and the one whose attributes are Unix modes.
const WINDOWS: u8 = 2;
const UNIX: u8 = 3;
/// 2026-12-08 06:00:00 as an MS-DOS date and time.
const MODIFIED: u32 = (46 << 25) | (12 << 21) | (8 << 16) | (6 << 11);

/// One member of a test RAR.
#[derive(Debug, Clone)]
pub enum RarEntry {
    /// A folder at this path.
    Folder(String),
    /// A file at this path.
    File(String, Vec<u8>),
    /// A symbolic link at this path to this target.
    Link(String, String),
    /// A file or folder at this path with this Unix mode.
    WithMode(String, u32),
    /// A file, or with `true` a folder, made on Windows at this path.
    FromWindows(String, bool),
}

impl RarEntry {
    /// A folder.
    pub fn folder(path: &str) -> Self {
        Self::Folder(path.to_owned())
    }

    /// A file.
    pub fn file(path: &str, data: &[u8]) -> Self {
        Self::File(path.to_owned(), data.to_vec())
    }
}

/// A RAR 4 archive of `entries`, every one stored.
pub fn rar_bytes(entries: &[RarEntry]) -> Vec<u8> {
    let mut bytes = MARKER.to_vec();
    bytes.extend(block(MAIN_HEADER, 0, &[0; 6]));
    for entry in entries {
        let (name, data, flags, attributes): (&str, &[u8], u16, u32) = match entry {
            RarEntry::Folder(name) => (name, &[], DIRECTORY, 0o040_755),
            RarEntry::File(name, data) => (name, data, 0, 0o100_644),
            RarEntry::WithMode(name, mode) if *mode >> 12 == 0o4 => (name, &[], DIRECTORY, *mode),
            RarEntry::WithMode(name, mode) => (name, b"recorded", 0, *mode),
            RarEntry::Link(name, target) => (name, target.as_bytes(), 0, 0o120_777),
            RarEntry::FromWindows(name, true) => (name, &[], DIRECTORY, 0x10),
            RarEntry::FromWindows(name, false) => (name, b"data", 0, 0x20),
        };
        let is_from_windows = matches!(entry, RarEntry::FromWindows(..));
        let size = u32::try_from(data.len()).expect("a small member");
        let mut fields = Vec::new();
        fields.extend_from_slice(&size.to_le_bytes());
        fields.extend_from_slice(&size.to_le_bytes());
        fields.push(if is_from_windows { WINDOWS } else { UNIX });
        fields.extend_from_slice(&crc32fast::hash(data).to_le_bytes());
        fields.extend_from_slice(&MODIFIED.to_le_bytes());
        fields.push(20);
        fields.push(STORED);
        fields.extend_from_slice(&u16::try_from(name.len()).expect("a short name").to_le_bytes());
        fields.extend_from_slice(&attributes.to_le_bytes());
        fields.extend_from_slice(name.as_bytes());
        bytes.extend(block(FILE_HEADER, LONG_BLOCK | flags, &fields));
        bytes.extend_from_slice(data);
    }
    bytes.extend(block(END_OF_ARCHIVE, 0x4000, &[]));
    bytes
}

/// A block of `kind` with `flags` and `fields`, after its checksum: the
/// low half of the CRC-32 of everything from the type on.
fn block(kind: u8, flags: u16, fields: &[u8]) -> Vec<u8> {
    let size = u16::try_from(7 + fields.len()).expect("a short header");
    let mut header = vec![kind];
    header.extend_from_slice(&flags.to_le_bytes());
    header.extend_from_slice(&size.to_le_bytes());
    header.extend_from_slice(fields);
    let checksum = (crc32fast::hash(&header) & 0xffff) as u16;
    let mut block = checksum.to_le_bytes().to_vec();
    block.extend(header);
    block
}
