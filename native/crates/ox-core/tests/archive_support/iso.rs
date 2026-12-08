// SPDX-License-Identifier: AGPL-3.0-only
//! A small ISO 9660 writer for the tests: a primary volume with plain
//! names and, when asked, Rock Ridge entries, and a Joliet volume over the
//! same files. Every folder takes one sector, so a test folder holds a
//! few dozen entries at most.

/// The size of a sector and a logical block.
const SECTOR: usize = 2048;
/// The recording time of every record: 2026-12-08 06:00:00 at GMT+1.
const RECORDED: [u8; 7] = [126, 12, 8, 6, 0, 0, 4];
/// [`RECORDED`] in seconds since the Unix epoch.
pub const ISO_RECORDED: u64 = 1_796_706_000;

/// One entry of a test image.
#[derive(Debug, Clone)]
pub enum IsoEntry {
    /// A folder at this path.
    Folder(String),
    /// A file at this path.
    File(String, Vec<u8>),
    /// A file at this path stored in two extents.
    Split(String, Vec<u8>),
    /// A Rock Ridge symbolic link at this path to this relative target.
    Link(String, String),
    /// A file in this folder whose Rock Ridge name is these bytes.
    RawName(String, Vec<u8>, Vec<u8>),
    /// A folder at this path whose record points back at the root.
    Loop(String),
}

impl IsoEntry {
    /// A folder.
    pub fn folder(path: &str) -> Self {
        Self::Folder(path.to_owned())
    }

    /// A file.
    pub fn file(path: &str, data: &[u8]) -> Self {
        Self::File(path.to_owned(), data.to_vec())
    }
}

/// What the image's volumes name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsoNaming {
    /// Rock Ridge names, modes and links in the primary volume.
    pub rock_ridge: bool,
    /// A Joliet volume.
    pub joliet: bool,
}

#[derive(Debug, Clone)]
enum Kind {
    Folder(Vec<Node>),
    File { data: Vec<u8>, split: bool },
    Link(String),
    Loop,
}

#[derive(Debug, Clone)]
struct Node {
    /// The Rock Ridge and Joliet name.
    name: Vec<u8>,
    /// The plain ISO 9660 identifier.
    plain: Vec<u8>,
    kind: Kind,
    /// The first sector of the data (files) or the primary record (folders).
    sector: usize,
    /// The sector of a folder's Joliet records.
    joliet_sector: usize,
}

impl Node {
    fn folder(name: &[u8]) -> Self {
        Self {
            name: name.to_vec(),
            plain: plain_identifier(name, true),
            kind: Kind::Folder(Vec::new()),
            sector: 0,
            joliet_sector: 0,
        }
    }

    fn children(&mut self) -> &mut Vec<Node> {
        match &mut self.kind {
            Kind::Folder(children) => children,
            _ => panic!("not a folder"),
        }
    }

    /// The folder at `path` below this one, made when missing.
    fn folder_at(&mut self, path: &str) -> &mut Node {
        let mut node = self;
        for part in path.split('/').filter(|part| !part.is_empty()) {
            let at = node
                .children()
                .iter()
                .position(|child| child.name == part.as_bytes());
            let at = at.unwrap_or_else(|| {
                node.children().push(Node::folder(part.as_bytes()));
                node.children().len() - 1
            });
            node = &mut node.children()[at];
        }
        node
    }

    fn add(&mut self, path: &str, name: &[u8], kind: Kind) {
        let is_folder = matches!(kind, Kind::Folder(_) | Kind::Loop);
        let count = self.folder_at(path).children().len();
        let mut plain = plain_identifier(name, is_folder);
        if name.contains(&b'/') || name.starts_with(b".") {
            plain = format!("RAW{count}.TXT;1").into_bytes();
        }
        self.folder_at(path).children().push(Node {
            name: name.to_vec(),
            plain,
            kind,
            sector: 0,
            joliet_sector: 0,
        });
    }
}

/// An uppercase ISO 9660 identifier for `name`, with `;1` for a file.
fn plain_identifier(name: &[u8], is_folder: bool) -> Vec<u8> {
    let mut plain = name.to_ascii_uppercase();
    if !is_folder {
        if !plain.contains(&b'.') {
            plain.push(b'.');
        }
        plain.extend_from_slice(b";1");
    }
    plain
}

/// The parent folder and name of `path`.
fn split_path(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// An ISO 9660 image of `entries`.
pub fn iso_image(entries: &[IsoEntry], naming: IsoNaming) -> Vec<u8> {
    let mut root = Node::folder(b"");
    for entry in entries {
        match entry {
            IsoEntry::Folder(path) => {
                root.folder_at(path);
            }
            IsoEntry::File(path, data) | IsoEntry::Split(path, data) => {
                let (folder, name) = split_path(path);
                let split = matches!(entry, IsoEntry::Split(..));
                root.add(
                    folder,
                    name.as_bytes(),
                    Kind::File {
                        data: data.clone(),
                        split,
                    },
                );
            }
            IsoEntry::Link(path, target) => {
                let (folder, name) = split_path(path);
                root.add(folder, name.as_bytes(), Kind::Link(target.clone()));
            }
            IsoEntry::RawName(folder, name, data) => {
                root.add(
                    folder,
                    name,
                    Kind::File {
                        data: data.clone(),
                        split: false,
                    },
                );
            }
            IsoEntry::Loop(path) => {
                let (folder, name) = split_path(path);
                root.add(folder, name.as_bytes(), Kind::Loop);
            }
        }
    }
    let descriptors = if naming.joliet { 3 } else { 2 };
    let mut next = 16 + descriptors;
    allocate(&mut root, &mut next, naming.joliet);
    let mut image = vec![0u8; next * SECTOR];
    let root_length = SECTOR;
    write_tree(&mut image, &root, &root, naming, false);
    write_descriptor(
        &mut image,
        16,
        1,
        &record(&[0], root.sector, root_length, 0x02, &[]),
        next,
    );
    if naming.joliet {
        write_tree(&mut image, &root, &root, naming, true);
        let descriptor = record(&[0], root.joliet_sector, root_length, 0x02, &[]);
        write_descriptor(&mut image, 17, 2, &descriptor, next);
        image[17 * SECTOR + 88..17 * SECTOR + 91].copy_from_slice(b"%/E");
    }
    let terminator = (16 + descriptors - 1) * SECTOR;
    image[terminator] = 255;
    image[terminator + 1..terminator + 6].copy_from_slice(b"CD001");
    image[terminator + 6] = 1;
    image
}

/// Gives every folder its sectors and every file its data's.
fn allocate(node: &mut Node, next: &mut usize, joliet: bool) {
    match &mut node.kind {
        Kind::Folder(children) => {
            node.sector = *next;
            *next += 1;
            if joliet {
                node.joliet_sector = *next;
                *next += 1;
            }
            for child in children {
                allocate(child, next, joliet);
            }
        }
        Kind::File { data, .. } => {
            node.sector = *next;
            *next += data.len().div_ceil(SECTOR).max(1) + 1;
        }
        Kind::Link(_) | Kind::Loop => {}
    }
}

/// Writes the records of `node` and every folder below it, and the data
/// of its files.
fn write_tree(image: &mut [u8], node: &Node, root: &Node, naming: IsoNaming, joliet: bool) {
    let Kind::Folder(children) = &node.kind else {
        return;
    };
    let rock_ridge = naming.rock_ridge && !joliet;
    let sector_of = |node: &Node| if joliet { node.joliet_sector } else { node.sector };
    let mut records = Vec::new();
    let mut dot_use = Vec::new();
    if rock_ridge && std::ptr::eq(node, root) {
        dot_use.extend(entry(*b"SP", &[0xbe, 0xef, 0]));
    }
    if rock_ridge {
        dot_use.extend(px(0o040_755));
    }
    records.extend(record(&[0], sector_of(node), SECTOR, 0x02, &dot_use));
    records.extend(record(&[1], sector_of(root), SECTOR, 0x02, &[]));
    for child in children {
        let identifier = if joliet {
            joliet_identifier(&child.name, !matches!(child.kind, Kind::Folder(_) | Kind::Loop))
        } else {
            child.plain.clone()
        };
        let mut system_use = Vec::new();
        if rock_ridge {
            let mut nm = vec![0];
            nm.extend_from_slice(&child.name);
            system_use.extend(entry(*b"NM", &nm));
        }
        match &child.kind {
            Kind::Folder(_) => {
                if rock_ridge {
                    system_use.extend(px(0o040_755));
                }
                records.extend(record(&identifier, sector_of(child), SECTOR, 0x02, &system_use));
            }
            Kind::Loop => {
                records.extend(record(&identifier, sector_of(root), SECTOR, 0x02, &system_use));
            }
            Kind::File { data, split } => {
                if rock_ridge {
                    system_use.extend(px(0o100_640));
                }
                let start = child.sector * SECTOR;
                image[start..start + data.len()].copy_from_slice(data);
                if *split {
                    // The second half goes one sector after the first's
                    // sectors, so its extent starts on a sector.
                    let half = data.len() / 2;
                    let first_sectors = half.div_ceil(SECTOR).max(1);
                    let second = child.sector + first_sectors;
                    image[start..start + data.len()].fill(0);
                    image[start..start + half].copy_from_slice(&data[..half]);
                    image[second * SECTOR..second * SECTOR + data.len() - half]
                        .copy_from_slice(&data[half..]);
                    records.extend(record(&identifier, child.sector, half, 0x80, &system_use));
                    records.extend(record(&identifier, second, data.len() - half, 0, &system_use));
                } else {
                    records.extend(record(&identifier, child.sector, data.len(), 0, &system_use));
                }
            }
            Kind::Link(target) => {
                system_use.extend(px(0o120_777));
                system_use.extend(entry(*b"SL", &link_components(target)));
                records.extend(record(&identifier, 0, 0, 0, &system_use));
            }
        }
    }
    assert!(records.len() <= SECTOR, "a test folder fits in one sector");
    let start = sector_of(node) * SECTOR;
    image[start..start + records.len()].copy_from_slice(&records);
    for child in children {
        write_tree(image, child, root, naming, joliet);
    }
}

/// The data of an `SL` entry for the relative `target`.
fn link_components(target: &str) -> Vec<u8> {
    let mut components = vec![0];
    for component in target.split('/') {
        let flags = match component {
            "." => 0x02,
            ".." => 0x04,
            _ => 0,
        };
        let text = if flags == 0 { component.as_bytes() } else { b"" };
        components.extend([flags, u8::try_from(text.len()).expect("a short component")]);
        components.extend_from_slice(text);
    }
    components
}

/// A folder record.
fn record(identifier: &[u8], sector: usize, length: usize, flags: u8, system_use: &[u8]) -> Vec<u8> {
    let mut record = vec![0u8; 33];
    record[2..10].copy_from_slice(&both_u32(u32::try_from(sector).expect("a sector")));
    record[10..18].copy_from_slice(&both_u32(u32::try_from(length).expect("a short length")));
    record[18..25].copy_from_slice(&RECORDED);
    record[25] = flags;
    record[28..32].copy_from_slice(&[1, 0, 0, 1]);
    record[32] = u8::try_from(identifier.len()).expect("a short identifier");
    record.extend_from_slice(identifier);
    if identifier.len().is_multiple_of(2) {
        record.push(0);
    }
    record.extend_from_slice(system_use);
    if record.len() % 2 == 1 {
        record.push(0);
    }
    record[0] = u8::try_from(record.len()).expect("a record under 256 bytes");
    record
}

/// A primary (1) or supplementary (2) volume descriptor at `sector`.
fn write_descriptor(image: &mut [u8], sector: usize, kind: u8, root: &[u8], sectors: usize) {
    let start = sector * SECTOR;
    let descriptor = &mut image[start..start + SECTOR];
    descriptor[0] = kind;
    descriptor[1..6].copy_from_slice(b"CD001");
    descriptor[6] = 1;
    descriptor[80..88].copy_from_slice(&both_u32(u32::try_from(sectors).expect("sectors")));
    descriptor[128..132].copy_from_slice(&[0x00, 0x08, 0x08, 0x00]);
    descriptor[156..156 + 34].copy_from_slice(&root[..34]);
    descriptor[156] = 34;
}

/// A Joliet identifier: UCS-2 big-endian, with `;1` for a file.
fn joliet_identifier(name: &[u8], is_file: bool) -> Vec<u8> {
    let mut name = String::from_utf8_lossy(name).into_owned();
    if is_file {
        name.push_str(";1");
    }
    name.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

/// A System Use Sharing Protocol entry.
fn entry(signature: [u8; 2], data: &[u8]) -> Vec<u8> {
    let mut entry = vec![
        signature[0],
        signature[1],
        u8::try_from(4 + data.len()).expect("a short entry"),
        1,
    ];
    entry.extend_from_slice(data);
    entry
}

/// A Rock Ridge `PX` entry for `mode`.
fn px(mode: u32) -> Vec<u8> {
    let mut data = both_u32(mode).to_vec();
    for value in [1, 1000, 1000] {
        data.extend_from_slice(&both_u32(value));
    }
    entry(*b"PX", &data)
}

/// `value` little-endian then big-endian.
fn both_u32(value: u32) -> [u8; 8] {
    let mut bytes = [0u8; 8];
    bytes[..4].copy_from_slice(&value.to_le_bytes());
    bytes[4..].copy_from_slice(&value.to_be_bytes());
    bytes
}
