// SPDX-License-Identifier: AGPL-3.0-only
//! ISO 9660 disc images, read into the same member records as a ZIP so
//! that browsing, opening and extracting apply exactly the same rules
//! (ARC-022, ARC-024), as Windows 11 shows the files of an `.iso`.
//!
//! The reader is the app's own and reads the image in place: its volume
//! descriptors, then each folder's records, never a file's data. Names come
//! from Rock Ridge when the image has it (the full POSIX names and modes
//! Linux writes), else from the Joliet tree (the Unicode names Windows
//! writes), else from the plain ISO 9660 records without their `;1`
//! version. Every folder is read at most once, so a folder record that
//! points back up the tree cannot loop, and the folders' records add up
//! to at most [`MAX_DIRECTORY_BYTES`].
//!
//! A file's data is read straight from its extents, so opening one member
//! reads that member alone. Files that span several extents are read as
//! one; interleaved files, which no current tool writes, are listed and
//! refused when opened. Rock Ridge links keep their targets, which are
//! extracted only as a TAR's are: inside the new folder (ARC-016); special
//! files are left out, as every other archive's are (ARC-004).

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};

use super::source::ArchiveStream;
use super::zip::{CompressionMethod, DosDateTime, ZipMember};
use super::ArchiveError;
use crate::transfer::Cancellation;

/// The size of a sector, where the volume descriptors are.
const SECTOR: u64 = 2048;
/// The sector of the first volume descriptor.
const FIRST_DESCRIPTOR: u64 = 16;
/// The most volume descriptors read before giving up on a terminator.
const MAX_DESCRIPTORS: u64 = 64;
/// Where the first volume descriptor says `CD001`.
pub(crate) const SIGNATURE_OFFSET: u64 = FIRST_DESCRIPTOR * SECTOR + 1;
/// The standard identifier of every volume descriptor.
const SIGNATURE: &[u8; 5] = b"CD001";
/// Volume descriptor types.
const PRIMARY: u8 = 1;
const SUPPLEMENTARY: u8 = 2;
const TERMINATOR: u8 = 255;
/// The escape sequences of a Joliet supplementary descriptor (UCS-2
/// levels 1, 2 and 3).
const JOLIET_ESCAPES: [&[u8; 3]; 3] = [b"%/@", b"%/C", b"%/E"];
/// ARC-005: the most bytes of folder records read, as many as the largest
/// ZIP directory the viewer reads.
const MAX_DIRECTORY_BYTES: u64 = 32 * 1024 * 1024;
/// ARC-005: the most bytes of expanded member paths, link targets and
/// folder paths waiting to be read that are kept, as for a TAR: a small,
/// deeply nested image names every member by its whole path.
const MAX_NAME_BYTES: usize = 32 * 1024 * 1024;
/// The most folders deep the tree is read; extraction refuses deeper
/// paths anyway (ARC-017).
const MAX_DEPTH: usize = 256;
/// The most Rock Ridge continuation areas read for one record.
const MAX_CONTINUATIONS: usize = 16;
/// Record flags.
const FLAG_DIRECTORY: u8 = 0x02;
const FLAG_ASSOCIATED: u8 = 0x04;
const FLAG_MULTI_EXTENT: u8 = 0x80;
/// The Unix file types, as a ZIP records them.
const FILE_TYPE_MASK: u32 = 0o170_000;
const REGULAR_FILE: u32 = 0o100_000;
const DIRECTORY: u32 = 0o040_000;
const SYMBOLIC_LINK: u32 = 0o120_000;
/// The modes given when the image records none.
const FILE_MODE: u32 = 0o644;
const DIRECTORY_MODE: u32 = 0o755;
/// The method of an interleaved file, which is refused when opened.
const INTERLEAVED: CompressionMethod = CompressionMethod::Other(u16::MAX);

/// Whether `stream` holds an ISO 9660 image: `CD001` in its first volume
/// descriptor. The stream is left at its start.
///
/// # Errors
///
/// The source's seek or read error.
pub(crate) fn has_signature(stream: &mut dyn ArchiveStream) -> Result<bool, ArchiveError> {
    let length = stream.seek(SeekFrom::End(0))?;
    let mut found = false;
    if length >= SIGNATURE_OFFSET + SIGNATURE.len() as u64 {
        stream.seek(SeekFrom::Start(SIGNATURE_OFFSET))?;
        let mut identifier = [0u8; 5];
        stream.read_exact(&mut identifier)?;
        found = &identifier == SIGNATURE;
    }
    stream.seek(SeekFrom::Start(0))?;
    Ok(found)
}

/// How the names of a tree are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Naming {
    /// Plain ISO 9660 names, with their `;1` version.
    Plain,
    /// Joliet's UCS-2 names.
    Joliet,
    /// Rock Ridge names in each record's system use area, after `skip`
    /// bytes.
    RockRidge { skip: usize },
}

/// One folder record, as far as the reader cares.
#[derive(Debug, Clone)]
struct Record {
    /// The first logical block of the data, after any extended attributes.
    block: u64,
    /// The data's length in bytes.
    length: u64,
    flags: u8,
    /// Nonzero for an interleaved file.
    unit_size: u8,
    /// The file identifier.
    identifier: Vec<u8>,
    /// The system use area, where Rock Ridge is.
    system_use: Vec<u8>,
    /// The recording time, in seconds since the Unix epoch.
    recorded: Option<u64>,
}

impl Record {
    /// The record at the start of `bytes`, which holds it whole.
    fn parse(bytes: &[u8]) -> Option<Self> {
        let length = usize::from(*bytes.first()?);
        let name_length = usize::from(*bytes.get(32)?);
        let name_end = 33 + name_length;
        if length < 34 || name_end > length || length > bytes.len() {
            return None;
        }
        let padding = usize::from(name_length % 2 == 0);
        let system_use = bytes.get(name_end + padding..length).unwrap_or_default().to_vec();
        Some(Self {
            block: u64::from(both_endian_u32(&bytes[2..10])?) + u64::from(bytes[1]),
            length: u64::from(both_endian_u32(&bytes[10..18])?),
            flags: bytes[25],
            unit_size: bytes[26],
            identifier: bytes[33..name_end].to_vec(),
            system_use,
            recorded: recording_time(&bytes[18..25]),
        })
    }

    /// True for the `.` and `..` records that start each folder.
    fn is_self_or_parent(&self) -> bool {
        matches!(self.identifier.as_slice(), [0 | 1])
    }

    fn is_directory(&self) -> bool {
        self.flags & FLAG_DIRECTORY != 0
    }
}

/// What Rock Ridge says of one record.
#[derive(Debug, Default)]
struct RockRidge {
    /// The name, from its `NM` entries.
    name: Option<Vec<u8>>,
    /// The POSIX mode, from `PX`.
    mode: Option<u32>,
    /// The target of a symbolic link, from its `SL` entries.
    link: Option<String>,
    /// Whether the last `SL` component continues in the next one, which
    /// then joins it without a slash.
    link_continues: bool,
    /// An `RE` entry: a relocated folder, listed where its `CL` points.
    is_relocated: bool,
    /// A `CL` entry: the block of the folder relocated from here.
    child: Option<u64>,
}

/// An open ISO 9660 image.
pub(crate) struct IsoArchive {
    stream: Box<dyn ArchiveStream>,
    block_size: u64,
    members: Vec<ZipMember>,
    /// Each member's data: byte offset and length of each extent.
    extents: Vec<Vec<(u64, u64)>>,
    /// The targets of the members that are symbolic links, by index.
    link_targets: HashMap<usize, String>,
    cancel: Cancellation,
}

impl std::fmt::Debug for IsoArchive {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IsoArchive")
            .field("members", &self.members.len())
            .finish_non_exhaustive()
    }
}

/// A folder waiting to be read.
struct Pending {
    /// Its member path as shown and as recorded, each ending with `/`, or
    /// empty for the root. They differ below a folder whose own name shows
    /// otherwise than recorded, so everything in it is left out too.
    shown: String,
    prefix: String,
    block: u64,
    length: u64,
    depth: usize,
}

impl IsoArchive {
    /// Reads the volume descriptors and every folder of the image in
    /// `stream`.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::DamagedIso`] for a damaged or cut image,
    /// [`ArchiveError::TooManyMembers`] for more than `max_members`
    /// members or folder records over [`MAX_DIRECTORY_BYTES`], the
    /// source's read error or [`ArchiveError::Cancelled`].
    pub(crate) fn open(
        stream: Box<dyn ArchiveStream>,
        max_members: usize,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        let mut archive = Self {
            stream,
            block_size: SECTOR,
            members: Vec::new(),
            extents: Vec::new(),
            link_targets: HashMap::new(),
            cancel: cancel.clone(),
        };
        let (root, naming) = archive.volume()?;
        archive.read_tree(&root, naming, max_members)?;
        Ok(archive)
    }

    /// Every file and folder, folder by folder.
    pub(crate) fn members(&self) -> &[ZipMember] {
        &self.members
    }

    /// The targets of the Rock Ridge symbolic links among the members, by
    /// index.
    pub(crate) fn link_targets(&self) -> &HashMap<usize, String> {
        &self.link_targets
    }

    /// Starts reading the data of the member at `index`; reading reports
    /// a cut image.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::UnsupportedCompression`] for an interleaved file.
    ///
    /// # Panics
    ///
    /// When `index` is not an index of [`Self::members`].
    pub(crate) fn open_member(&mut self, index: usize) -> Result<IsoMemberReader<'_>, ArchiveError> {
        if self.members[index].method == INTERLEAVED {
            return Err(ArchiveError::UnsupportedCompression);
        }
        let extents = self.extents[index].clone();
        Ok(IsoMemberReader {
            archive: self,
            extents,
            current: 0,
            done: 0,
        })
    }

    /// The root folder record and the naming of the tree to read: the
    /// primary tree with Rock Ridge, else the Joliet tree, else the
    /// primary tree's plain names.
    fn volume(&mut self) -> Result<(Record, Naming), ArchiveError> {
        let mut primary: Option<(Record, u64)> = None;
        let mut joliet: Option<(Record, u64)> = None;
        for index in 0..MAX_DESCRIPTORS {
            self.cancel.check()?;
            let descriptor = self.read_at((FIRST_DESCRIPTOR + index) * SECTOR, SECTOR)?;
            if &descriptor[1..6] != SIGNATURE {
                return Err(ArchiveError::DamagedIso);
            }
            match descriptor[0] {
                TERMINATOR => break,
                PRIMARY if primary.is_none() => primary = Some(root_of(&descriptor)?),
                SUPPLEMENTARY
                    if joliet.is_none() && JOLIET_ESCAPES.iter().any(|e| &descriptor[88..91] == *e) =>
                {
                    joliet = Some(root_of(&descriptor)?);
                }
                _ => {}
            }
        }
        let (primary_root, primary_block) = primary.ok_or(ArchiveError::DamagedIso)?;
        self.block_size = primary_block;
        if let Some(skip) = self.rock_ridge_skip(&primary_root)? {
            return Ok((primary_root, Naming::RockRidge { skip }));
        }
        if let Some((root, block)) = joliet {
            self.block_size = block;
            return Ok((root, Naming::Joliet));
        }
        Ok((primary_root, Naming::Plain))
    }

    /// The bytes Rock Ridge entries are preceded by in each record, when
    /// the root's `.` record starts with an `SP` entry, as SUSP requires.
    fn rock_ridge_skip(&mut self, root: &Record) -> Result<Option<usize>, ArchiveError> {
        let first = self.read_at(
            root.block * self.block_size,
            self.block_size.min(root.length.max(34)),
        )?;
        let Some(dot) = Record::parse(&first) else {
            return Err(ArchiveError::DamagedIso);
        };
        let area = dot.system_use;
        let is_sp = area.len() >= 7 && &area[..2] == b"SP" && area[2] >= 7 && area[4..6] == [0xbe, 0xef];
        Ok(is_sp.then(|| usize::from(area[6])))
    }

    /// Reads every folder from `root`, breadth first.
    fn read_tree(&mut self, root: &Record, naming: Naming, max_members: usize) -> Result<(), ArchiveError> {
        let mut pending = VecDeque::from([Pending {
            shown: String::new(),
            prefix: String::new(),
            block: root.block,
            length: root.length,
            depth: 0,
        }]);
        let mut visited = HashSet::new();
        let mut directory_bytes = 0u64;
        let mut name_bytes = 0usize;
        while let Some(folder) = pending.pop_front() {
            self.cancel.check()?;
            // A folder reached twice, through a record pointing back up
            // the tree or a relocation, is read once.
            if !visited.insert(folder.block) {
                continue;
            }
            directory_bytes = directory_bytes.saturating_add(folder.length);
            if directory_bytes > MAX_DIRECTORY_BYTES {
                return Err(ArchiveError::TooManyMembers);
            }
            let bytes = self.read_at(folder.block * self.block_size, folder.length)?;
            // The file whose next extent the next record may be, by its
            // recorded name.
            let mut previous_multi_extent: Option<(usize, Vec<u8>)> = None;
            for record in records(&bytes, self.block_size) {
                let record = record?;
                if record.is_self_or_parent() || record.flags & FLAG_ASSOCIATED != 0 {
                    continue;
                }
                let rock_ridge = match naming {
                    Naming::RockRidge { skip } => self.rock_ridge(&record.system_use, skip)?,
                    _ => RockRidge::default(),
                };
                if rock_ridge.is_relocated {
                    continue;
                }
                let raw_name = match (&rock_ridge.name, naming) {
                    (Some(name), _) => name.clone(),
                    (None, Naming::Joliet) => joliet_name(&record.identifier).into_bytes(),
                    (None, _) => plain_name(&record.identifier).to_vec(),
                };
                // The later records of a file that spans several extents
                // add their extents to the first.
                if let Some((index, name)) = previous_multi_extent.take() {
                    if name == raw_name && !record.is_directory() {
                        self.add_extent(index, &record)?;
                        if record.flags & FLAG_MULTI_EXTENT != 0 {
                            previous_multi_extent = Some((index, name));
                        }
                        continue;
                    }
                }
                let (block, length, is_directory) = match rock_ridge.child {
                    Some(child) => (child, self.directory_length(child)?, true),
                    None => (record.block, record.length, record.is_directory()),
                };
                if self.members.len() >= max_members {
                    return Err(ArchiveError::TooManyMembers);
                }
                let name = member_name(&folder, &raw_name, is_directory);
                let member = member_of(name, &record, &rock_ridge, is_directory, length);
                let link = rock_ridge.link.filter(|_| !is_directory);
                let descends = is_directory && folder.depth < MAX_DEPTH;
                // ARC-005: both paths, the link's target, and the folder's
                // paths again while it waits to be read.
                let paths = member.name.len() + member.original_name.len();
                let copies = if descends { 2 } else { 1 };
                let kept = paths * copies + link.as_ref().map_or(0, String::len);
                name_bytes = name_bytes.saturating_add(kept);
                if name_bytes > MAX_NAME_BYTES {
                    return Err(ArchiveError::TarNamesTooLarge);
                }
                if let Some(target) = link {
                    self.link_targets.insert(self.members.len(), target);
                }
                if is_directory {
                    if descends {
                        pending.push_back(Pending {
                            shown: member.name.clone(),
                            prefix: member.original_name.clone(),
                            block,
                            length,
                            depth: folder.depth + 1,
                        });
                    }
                    self.extents.push(Vec::new());
                } else {
                    self.extents
                        .push(vec![(record.block * self.block_size, record.length)]);
                    if record.flags & FLAG_MULTI_EXTENT != 0 {
                        previous_multi_extent = Some((self.members.len(), raw_name.clone()));
                    }
                }
                self.members.push(member);
            }
        }
        Ok(())
    }

    /// Adds the extent of `record` to the file at `index`.
    fn add_extent(&mut self, index: usize, record: &Record) -> Result<(), ArchiveError> {
        let member = &mut self.members[index];
        member.size = member
            .size
            .checked_add(record.length)
            .ok_or(ArchiveError::DamagedIso)?;
        member.compressed_size = member.size;
        self.extents[index].push((record.block * self.block_size, record.length));
        Ok(())
    }

    /// The length of the folder at `block`, as its `.` record says.
    fn directory_length(&mut self, block: u64) -> Result<u64, ArchiveError> {
        let first = self.read_at(block * self.block_size, 34)?;
        Record::parse(&first)
            .filter(Record::is_self_or_parent)
            .map(|dot| dot.length)
            .ok_or(ArchiveError::DamagedIso)
    }

    /// The Rock Ridge entries of a record's system use `area`, after
    /// `skip` bytes, following its continuation areas.
    fn rock_ridge(&mut self, area: &[u8], skip: usize) -> Result<RockRidge, ArchiveError> {
        let mut found = RockRidge::default();
        let mut next = Some(area.get(skip..).unwrap_or_default().to_vec());
        let mut continuations = 0;
        while let Some(area) = next.take() {
            let mut position = 0;
            while position + 4 <= area.len() {
                let length = usize::from(area[position + 2]);
                if length < 4 || position + length > area.len() {
                    break;
                }
                let data = &area[position + 4..position + length];
                match &area[position..position + 2] {
                    b"NM" => {
                        let flags = data.first().copied().unwrap_or(0);
                        let part: &[u8] = match flags {
                            flags if flags & 0x02 != 0 => b".",
                            flags if flags & 0x04 != 0 => b"..",
                            _ => data.get(1..).unwrap_or_default(),
                        };
                        found.name.get_or_insert_with(Vec::new).extend_from_slice(part);
                    }
                    b"PX" => {
                        found.mode = data
                            .get(..4)
                            .map(|mode| u32::from_le_bytes(mode.try_into().unwrap_or_default()));
                    }
                    b"SL" => {
                        if found.link.is_none() {
                            found.link_continues = true;
                        }
                        let target = found.link.get_or_insert_with(String::new);
                        link_components(data, target, &mut found.link_continues);
                    }
                    b"RE" => found.is_relocated = true,
                    b"CL" => found.child = both_endian_u32(data.get(..8).unwrap_or_default()).map(u64::from),
                    b"CE" if continuations < MAX_CONTINUATIONS => {
                        continuations += 1;
                        let field = |at: usize| data.get(at..at + 8).and_then(both_endian_u32).map(u64::from);
                        let (Some(block), Some(offset), Some(length)) = (field(0), field(8), field(16))
                        else {
                            return Err(ArchiveError::DamagedIso);
                        };
                        if offset.saturating_add(length) > self.block_size {
                            return Err(ArchiveError::DamagedIso);
                        }
                        next = Some(self.read_at(block * self.block_size + offset, length)?);
                    }
                    b"ST" => break,
                    _ => {}
                }
                position += length;
            }
        }
        Ok(found)
    }

    /// `length` bytes at `offset`; an image that ends sooner is damaged.
    fn read_at(&mut self, offset: u64, length: u64) -> Result<Vec<u8>, ArchiveError> {
        self.stream.seek(SeekFrom::Start(offset))?;
        let length = usize::try_from(length).map_err(|_| ArchiveError::DamagedIso)?;
        let mut bytes = Vec::new();
        self.stream.as_mut().take(length as u64).read_to_end(&mut bytes)?;
        if bytes.len() < length {
            return Err(ArchiveError::DamagedIso);
        }
        Ok(bytes)
    }
}

/// The records of a folder's data `bytes`. A record never crosses a
/// block: a zero length byte means the rest of the block is padding.
fn records(bytes: &[u8], block_size: u64) -> impl Iterator<Item = Result<Record, ArchiveError>> + '_ {
    let block_size = usize::try_from(block_size).unwrap_or(usize::MAX);
    let mut position = 0usize;
    std::iter::from_fn(move || {
        while position < bytes.len() {
            let length = usize::from(bytes[position]);
            if length == 0 {
                position = (position / block_size + 1).saturating_mul(block_size);
                continue;
            }
            let record = Record::parse(&bytes[position..]);
            position += length;
            return Some(record.ok_or(ArchiveError::DamagedIso));
        }
        None
    })
}

/// The root folder record and logical block size of a primary or
/// supplementary volume descriptor.
fn root_of(descriptor: &[u8]) -> Result<(Record, u64), ArchiveError> {
    let block_size = u64::from(u16::from_le_bytes([descriptor[128], descriptor[129]]));
    if !matches!(block_size, 512 | 1024 | 2048) {
        return Err(ArchiveError::DamagedIso);
    }
    let root = Record::parse(&descriptor[156..190]).ok_or(ArchiveError::DamagedIso)?;
    if !root.is_directory() {
        return Err(ArchiveError::DamagedIso);
    }
    Ok((root, block_size))
}

/// The record of the member named `name` (its path, ending with `/` for a
/// folder). Rock Ridge's mode and link entry give the member's type; a
/// record without them is a plain file or folder.
fn member_of(
    name: (String, String),
    record: &Record,
    rock_ridge: &RockRidge,
    is_directory: bool,
    length: u64,
) -> ZipMember {
    let (name, original_name) = name;
    let permissions = rock_ridge.mode.map(|mode| mode & 0o7777);
    let recorded_type = rock_ridge.mode.map(|mode| mode & FILE_TYPE_MASK);
    let file_type = if is_directory {
        DIRECTORY
    } else if rock_ridge.link.is_some() {
        SYMBOLIC_LINK
    } else {
        // A device, FIFO or socket stays one, and is left out.
        recorded_type
            .filter(|kind| *kind != 0 && *kind != DIRECTORY)
            .unwrap_or(REGULAR_FILE)
    };
    let default_mode = if is_directory { DIRECTORY_MODE } else { FILE_MODE };
    let size = if file_type == REGULAR_FILE { length } else { 0 };
    ZipMember {
        name,
        original_name,
        flags: 0,
        method: if record.unit_size == 0 {
            CompressionMethod::Stored
        } else {
            INTERLEAVED
        },
        crc32: 0,
        compressed_size: size,
        size,
        header_offset: 0,
        data_limit: 0,
        external_attributes: (file_type | permissions.unwrap_or(default_mode)) << 16,
        version_made_by: 0,
        modified: record
            .recorded
            .map_or(DosDateTime::UNKNOWN, DosDateTime::from_unix_seconds),
    }
}

/// The member path of the entry `raw_name` in `folder`: its shown name
/// and the name as recorded. A name that is not UTF-8, or that holds a
/// slash or a NUL and so would name another path, shows otherwise than
/// recorded, which leaves it out (ARC-004), and so does everything in a
/// folder named so.
fn member_name(folder: &Pending, raw_name: &[u8], is_directory: bool) -> (String, String) {
    let prefix = &folder.prefix;
    let recorded = String::from_utf8_lossy(raw_name);
    let shown: String = recorded
        .chars()
        .map(|character| {
            if matches!(character, '/' | '\0') {
                '\u{fffd}'
            } else {
                character
            }
        })
        .collect();
    let slash = if is_directory { "/" } else { "" };
    let original = if std::str::from_utf8(raw_name).is_ok() {
        format!("{prefix}{recorded}{slash}")
    } else {
        // Not UTF-8: recorded under a name no member shows.
        format!("{prefix}{}{slash}", raw_name.escape_ascii())
    };
    (format!("{}{shown}{slash}", folder.shown), original)
}

/// Adds the components of the data of one `SL` entry to `target`: after
/// its flags, records of a flag byte, a length and the text, the flag
/// naming `.`, `..` or the root instead; a record continuing a component
/// joins the next without a slash, in this entry or the next. `joins`
/// says whether the next component joins the last, and is carried from
/// one entry to the next.
fn link_components(data: &[u8], target: &mut String, joins: &mut bool) {
    let mut position = 1;
    while position + 2 <= data.len() {
        let flags = data[position];
        let length = usize::from(data[position + 1]);
        let Some(text) = data.get(position + 2..position + 2 + length) else {
            break;
        };
        if !*joins {
            target.push('/');
        }
        match flags {
            flags if flags & 0x02 != 0 => target.push('.'),
            flags if flags & 0x04 != 0 => target.push_str(".."),
            // The root: the target is absolute, and refused when extracted.
            flags if flags & 0x08 != 0 => target.push('/'),
            _ => target.push_str(&String::from_utf8_lossy(text)),
        }
        *joins = flags & 0x01 != 0 || flags & 0x08 != 0;
        position += 2 + length;
    }
}

/// A plain ISO 9660 identifier without its `;1` version and the dot of a
/// name without extension (`README.;1`).
fn plain_name(identifier: &[u8]) -> &[u8] {
    let without_version = match identifier.iter().rposition(|byte| *byte == b';') {
        Some(at) => &identifier[..at],
        None => identifier,
    };
    without_version.strip_suffix(b".").unwrap_or(without_version)
}

/// A Joliet identifier, UCS-2 big-endian, without its `;1` version.
fn joliet_name(identifier: &[u8]) -> String {
    let units: Vec<u16> = identifier
        .chunks(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair.get(1).copied().unwrap_or(0)]))
        .collect();
    let name = String::from_utf16_lossy(&units);
    let without_version = match name.rfind(';') {
        Some(at) if name[at + 1..].bytes().all(|byte| byte.is_ascii_digit()) => &name[..at],
        _ => &name,
    };
    without_version
        .strip_suffix('.')
        .unwrap_or(without_version)
        .to_owned()
}

/// A 32-bit number written both little- and big-endian; its
/// little-endian half, when the halves agree, or `None`.
fn both_endian_u32(bytes: &[u8]) -> Option<u32> {
    let little = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?);
    let big = u32::from_be_bytes(bytes.get(4..8)?.try_into().ok()?);
    (little == big).then_some(little)
}

/// The seven-byte recording time of a folder record, in seconds since the
/// Unix epoch: years since 1900, month, day, hour, minute, second and the
/// offset from GMT in quarter hours. `None` for an impossible date.
fn recording_time(bytes: &[u8]) -> Option<u64> {
    let [years, month, day, hour, minute, second, offset] = *bytes else {
        return None;
    };
    let is_valid = (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour < 24
        && minute < 60
        && second < 61
        && (-48..=52).contains(&i8::from_ne_bytes([offset]));
    if !is_valid {
        return None;
    }
    let days = days_from_civil(1900 + i64::from(years), i64::from(month), i64::from(day));
    let local = days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
    let utc = local - i64::from(i8::from_ne_bytes([offset])) * 15 * 60;
    u64::try_from(utc).ok()
}

/// Days from 1970-01-01 to the given date of the proleptic Gregorian
/// calendar (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The data of one ISO member being read.
pub(crate) struct IsoMemberReader<'a> {
    archive: &'a mut IsoArchive,
    extents: Vec<(u64, u64)>,
    /// The extent being read, and how much of it has been.
    current: usize,
    done: u64,
}

impl IsoMemberReader<'_> {
    /// Reads the next bytes into `buffer`; 0 at the member's end.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::TruncatedMember`] for an image that ends inside the
    /// member, the source's read error or a cancellation.
    pub(crate) fn read_chunk(&mut self, buffer: &mut [u8]) -> Result<usize, ArchiveError> {
        loop {
            let Some(&(start, length)) = self.extents.get(self.current) else {
                return Ok(0);
            };
            if self.done == length {
                self.current += 1;
                self.done = 0;
                continue;
            }
            self.archive.cancel.check()?;
            if self.done == 0 {
                self.archive.stream.seek(SeekFrom::Start(start))?;
            }
            let wanted =
                usize::try_from((length - self.done).min(buffer.len() as u64)).unwrap_or(buffer.len());
            let count = self.archive.stream.read(&mut buffer[..wanted])?;
            if count == 0 {
                return Err(ArchiveError::TruncatedMember);
            }
            self.done += count as u64;
            return Ok(count);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_joliet_names_drop_their_version() {
        assert_eq!(plain_name(b"README.TXT;1"), b"README.TXT");
        assert_eq!(plain_name(b"MAKEFILE.;1"), b"MAKEFILE");
        assert_eq!(plain_name(b"BOOT"), b"BOOT");
        let joliet: Vec<u8> = "Café notes.txt;1"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        assert_eq!(joliet_name(&joliet), "Café notes.txt");
    }

    #[test]
    fn recording_times_read_their_gmt_offset() {
        // 2026-12-08 06:00:00 at GMT+1 is 05:00:00 UTC.
        let time = recording_time(&[126, 12, 8, 6, 0, 0, 4]).expect("a time");
        assert_eq!(time, 1_796_706_000);
        assert_eq!(recording_time(&[0; 7]), None);
        assert_eq!(days_from_civil(1970, 1, 1), 0);
    }

    #[test]
    fn names_with_slashes_or_other_bytes_show_otherwise_than_recorded() {
        let folder = |shown: &str, prefix: &str| Pending {
            shown: shown.to_owned(),
            prefix: prefix.to_owned(),
            block: 0,
            length: 0,
            depth: 0,
        };
        let docs = folder("Docs/", "Docs/");
        let (shown, recorded) = member_name(&docs, b"a/../../b", false);
        assert_ne!(shown, recorded);
        let (shown, recorded) = member_name(&folder("", ""), b"caf\xe9", false);
        assert_ne!(shown, recorded);
        let (shown, recorded) = member_name(&docs, b"Deep", true);
        assert_eq!((shown.as_str(), recorded.as_str()), ("Docs/Deep/", "Docs/Deep/"));
        // Everything in a folder whose name shows otherwise shows
        // otherwise too, so it is left out with the folder.
        let (folder_shown, folder_recorded) = member_name(&docs, b"x/y", true);
        let inside = folder(&folder_shown, &folder_recorded);
        let (shown, recorded) = member_name(&inside, b"evil.txt", false);
        assert_eq!(recorded, "Docs/x/y/evil.txt");
        assert_ne!(shown, recorded);
    }

    #[test]
    fn link_components_join_into_a_target() {
        let link = |entries: &[&[u8]]| {
            let (mut target, mut joins) = (String::new(), true);
            for entry in entries {
                link_components(entry, &mut target, &mut joins);
            }
            target
        };
        // `../lib/libx.so`, the last name split over two records.
        let split: &[u8] = &[
            0, 4, 0, 0, 3, b'l', b'i', b'b', 1, 3, b'l', b'i', b'b', 0, 4, b'x', b'.', b's', b'o',
        ];
        assert_eq!(link(&[split]), "../lib/libx.so");
        assert_eq!(link(&[&[0, 8, 0, 0, 3, b'e', b't', b'c']]), "/etc");
        assert_eq!(link(&[&[0, 2, 0]]), ".");
    }

    /// A component continued in the next `SL` entry, as a long name is
    /// split, joins it without a slash; a whole component does not.
    #[test]
    fn link_components_continue_across_sl_entries() {
        let (mut target, mut joins) = (String::new(), true);
        link_components(
            &[1, 0, 3, b'l', b'i', b'b', 1, 3, b'l', b'o', b'n'],
            &mut target,
            &mut joins,
        );
        link_components(
            &[0, 0, 4, b'g', b'.', b's', b'o', 0, 1, b'x'],
            &mut target,
            &mut joins,
        );
        assert_eq!(target, "lib/long.so/x");
    }

    #[test]
    fn halves_that_disagree_are_not_a_number() {
        assert_eq!(both_endian_u32(&[1, 0, 0, 0, 0, 0, 0, 1]), Some(1));
        assert_eq!(both_endian_u32(&[1, 0, 0, 0, 0, 0, 0, 2]), None);
    }
}
