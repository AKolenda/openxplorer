// SPDX-License-Identifier: AGPL-3.0-only
//! The 512-byte headers of a TAR archive: POSIX ustar, with the GNU long
//! names (`L`, `K`) and POSIX pax records (`x`) that `tar` writes for long
//! paths and large files.

/// The size of a header and of the blocks data is padded to.
pub(super) const BLOCK: usize = 512;

/// What a header describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeaderKind {
    /// A regular file.
    File,
    /// A folder.
    Folder,
    /// A symbolic link: extracted only when its target is relative and
    /// stays inside the extracted folder (ARC-016).
    SymbolicLink,
    /// A hard link, device, FIFO or anything else: never extracted.
    Special,
    /// The next header's long name (GNU `L`).
    LongName,
    /// The next header's long link target (GNU `K`).
    LongLink,
    /// The next header's pax records (`x`).
    Pax,
    /// Pax records for the whole archive (`g`), which are ignored.
    GlobalPax,
}

/// Who owns a member, as its header and its pax records say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TarOwner {
    pub(crate) uid: u64,
    pub(crate) gid: u64,
    /// The owner's user name; empty when the archive records none.
    pub(crate) uname: String,
    /// The owner's group name; empty when the archive records none.
    pub(crate) gname: String,
}

/// One parsed header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Header {
    pub(super) kind: HeaderKind,
    /// The path the header names, prefix included.
    pub(super) name: String,
    /// The permission bits.
    pub(super) mode: u32,
    /// The size of the data after the header.
    pub(super) size: u64,
    /// Seconds since the Unix epoch.
    pub(super) modified: u64,
    /// The seconds before the epoch of a date there, for which
    /// [`Self::modified`] is 0.
    pub(super) before_epoch: Option<u64>,
    /// A link's target, as the header records it.
    pub(super) link: String,
    /// Who owns the member.
    pub(super) owner: TarOwner,
}

/// Why a header could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BadHeader;

/// True for the all-zero block that ends an archive.
pub(super) fn is_end(block: &[u8; BLOCK]) -> bool {
    block.iter().all(|&byte| byte == 0)
}

/// Parses `block`, checking its checksum.
pub(super) fn parse(block: &[u8; BLOCK]) -> Result<Header, BadHeader> {
    let recorded = octal(&block[148..156]).ok_or(BadHeader)?;
    let computed: u64 = block
        .iter()
        .enumerate()
        .map(|(index, &byte)| {
            if (148..156).contains(&index) {
                32
            } else {
                u64::from(byte)
            }
        })
        .sum();
    if recorded != computed {
        return Err(BadHeader);
    }
    let kind = match block[156] {
        b'0' | 0 | b'7' => HeaderKind::File,
        b'5' => HeaderKind::Folder,
        b'2' => HeaderKind::SymbolicLink,
        b'L' => HeaderKind::LongName,
        b'K' => HeaderKind::LongLink,
        b'x' => HeaderKind::Pax,
        b'g' => HeaderKind::GlobalPax,
        _ => HeaderKind::Special,
    };
    let mut name = text(&block[0..100]);
    let is_ustar = &block[257..262] == b"ustar";
    let prefix = text(&block[345..500]);
    if is_ustar && !prefix.is_empty() {
        name = format!("{prefix}/{name}");
    }
    Ok(Header {
        kind,
        name,
        mode: u32::try_from(number(&block[100..108]).unwrap_or(0) & 0o7777).unwrap_or(0),
        size: number(&block[124..136]).ok_or(BadHeader)?,
        modified: number(&block[136..148]).unwrap_or(0),
        before_epoch: seconds_before_epoch(&block[136..148]),
        link: text(&block[157..257]),
        owner: TarOwner {
            uid: number(&block[108..116]).unwrap_or(0),
            gid: number(&block[116..124]).unwrap_or(0),
            uname: if is_ustar {
                text(&block[265..297])
            } else {
                String::new()
            },
            gname: if is_ustar {
                text(&block[297..329])
            } else {
                String::new()
            },
        },
    })
}

/// What a pax record set (`<length> <key>=<value>\n` lines) says about
/// the next member.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PaxRecords {
    pub(super) path: Option<String>,
    pub(super) size: Option<u64>,
    /// A link's target (`linkpath`).
    pub(super) link: Option<String>,
    /// The member is a sparse file (`GNU.sparse.*` or `SCHILY.sparse.*`):
    /// its stored data is a map and the regions it lists, not the file.
    pub(super) is_sparse: bool,
    /// The owner's `uid`, `gid`, `uname` and `gname`, which replace the
    /// header's.
    pub(super) uid: Option<u64>,
    pub(super) gid: Option<u64>,
    pub(super) uname: Option<String>,
    pub(super) gname: Option<String>,
    /// The other records as they are, which say more of the member than this
    /// reader uses: its exact dates, its attributes and access lists.
    pub(super) others: Vec<u8>,
}

/// The keys of the records [`pax_records`] reads, which a changed archive
/// writes in its own way.
const READ_KEYS: [&[u8]; 7] = [b"path", b"size", b"linkpath", b"uid", b"gid", b"uname", b"gname"];

/// The keys of records of a whole archive that would change what is said of
/// each member, new ones included, besides [`READ_KEYS`].
const MEMBER_KEYS: [&[u8]; 5] = [b"mtime", b"atime", b"ctime", b"charset", b"hdrcharset"];

impl PaxRecords {
    /// `owner`, with what these records say about it instead.
    pub(super) fn owning(&self, owner: TarOwner) -> TarOwner {
        TarOwner {
            uid: self.uid.unwrap_or(owner.uid),
            gid: self.gid.unwrap_or(owner.gid),
            uname: self.uname.clone().unwrap_or(owner.uname),
            gname: self.gname.clone().unwrap_or(owner.gname),
        }
    }
}

/// The `path`, `size` and `linkpath` of a pax record set.
pub(super) fn pax_records(records: &[u8]) -> PaxRecords {
    let (mut path, mut size, mut link) = (None, None, None);
    let mut is_sparse = false;
    let (mut uid, mut gid, mut uname, mut gname) = (None, None, None, None);
    let mut others = Vec::new();
    let mut rest = records;
    while let Some(space) = rest.iter().position(|&byte| byte == b' ') {
        let Some(length) = std::str::from_utf8(&rest[..space])
            .ok()
            .and_then(|length| length.parse::<usize>().ok())
        else {
            break;
        };
        if length <= space + 1 || length > rest.len() {
            break;
        }
        let record = &rest[space + 1..length - 1];
        is_sparse |= record.starts_with(b"GNU.sparse.") || record.starts_with(b"SCHILY.sparse.");
        if let Some(value) = record.strip_prefix(b"path=") {
            path = Some(String::from_utf8_lossy(value).into_owned());
        } else if let Some(value) = record.strip_prefix(b"linkpath=") {
            link = Some(String::from_utf8_lossy(value).into_owned());
        } else if let Some(value) = record.strip_prefix(b"size=") {
            size = std::str::from_utf8(value)
                .ok()
                .and_then(|value| value.parse().ok());
        } else if let Some(value) = record.strip_prefix(b"uid=") {
            uid = std::str::from_utf8(value)
                .ok()
                .and_then(|value| value.parse().ok());
        } else if let Some(value) = record.strip_prefix(b"gid=") {
            gid = std::str::from_utf8(value)
                .ok()
                .and_then(|value| value.parse().ok());
        } else if let Some(value) = record.strip_prefix(b"uname=") {
            uname = Some(String::from_utf8_lossy(value).into_owned());
        } else if let Some(value) = record.strip_prefix(b"gname=") {
            gname = Some(String::from_utf8_lossy(value).into_owned());
        }
        if !READ_KEYS.contains(&key_of(record)) {
            others.extend_from_slice(&rest[..length]);
        }
        rest = &rest[length..];
    }
    PaxRecords {
        path,
        size,
        link,
        is_sparse,
        uid,
        gid,
        uname,
        gname,
        others,
    }
}

/// The key of a pax record, `<key>=<value>`.
fn key_of(record: &[u8]) -> &[u8] {
    record.split(|&byte| byte == b'=').next().unwrap_or_default()
}

/// Whether `records`, those of a whole archive, only tell about it, as the
/// comment `git archive` writes, and change nothing said of a member.
pub(super) fn only_describe_the_archive(records: &[u8]) -> bool {
    let read = pax_records(records);
    let mut rest = read.others.as_slice();
    let mut describe = read.others.len() == records.len();
    while let Some(space) = rest.iter().position(|&byte| byte == b' ') {
        let length = std::str::from_utf8(&rest[..space]).ok();
        let Some(length) = length.and_then(|length| length.parse::<usize>().ok()) else {
            break;
        };
        let key = key_of(&rest[space + 1..length]);
        let is_of_members = MEMBER_KEYS.contains(&key) || key.contains(&b'.');
        describe &= !is_of_members;
        rest = &rest[length..];
    }
    describe
}

/// The pax record of `key` and `value`: its length counts itself too.
pub(super) fn pax_record(key: &str, value: &str) -> Vec<u8> {
    let content = key.len() + value.len() + 3;
    let mut length = content + 1;
    while content + length.to_string().len() != length {
        length = content + length.to_string().len();
    }
    format!("{length} {key}={value}\n").into_bytes()
}

/// The seconds before the Unix epoch the date field of `block` holds, in
/// GNU's base-256 form with a sign; `None` for any other date.
fn seconds_before_epoch(field: &[u8]) -> Option<u64> {
    let (start, last) = field.split_last_chunk::<8>()?;
    let is_negative = start.iter().all(|&byte| byte == 0xff) && last[0] & 0x80 != 0;
    is_negative.then(|| i64::from_be_bytes(*last).unsigned_abs())
}

/// A NUL-terminated field as text.
pub(super) fn text(field: &[u8]) -> String {
    let end = field.iter().position(|&byte| byte == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// An octal field, or GNU's base-256 form for numbers too large for it.
fn number(field: &[u8]) -> Option<u64> {
    if field.first().is_some_and(|&byte| byte & 0x80 != 0) {
        let mut value: u64 = u64::from(field[0] & 0x7f);
        for &byte in &field[1..] {
            value = value.checked_mul(256)?.checked_add(u64::from(byte))?;
        }
        return Some(value);
    }
    octal(field)
}

/// An octal field padded with spaces or NULs.
fn octal(field: &[u8]) -> Option<u64> {
    let digits = text(field);
    let digits = digits.trim_matches(|character: char| character == ' ' || character == '\0');
    if digits.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(digits, 8).ok()
}

/// A ustar header for `name`, for tests and for writing archives.
#[cfg(test)]
pub(super) fn ustar(name: &str, kind: u8, mode: u32, size: u64) -> [u8; BLOCK] {
    let mut block = [0u8; BLOCK];
    block[..name.len()].copy_from_slice(name.as_bytes());
    block[100..107].copy_from_slice(format!("{mode:07o}").as_bytes());
    block[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
    block[136..147].copy_from_slice(b"15000000000");
    block[156] = kind;
    block[257..263].copy_from_slice(b"ustar\0");
    block[263..265].copy_from_slice(b"00");
    block[148..156].copy_from_slice(b"        ");
    let sum: u32 = block.iter().map(|&byte| u32::from(byte)).sum();
    block[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    block
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ustar_header_reads_back_and_a_damaged_one_is_refused() {
        let block = ustar("docs/plan.txt", b'0', 0o644, 1234);
        let header = parse(&block).expect("a valid header");
        assert_eq!(
            (header.kind, header.name.as_str(), header.mode, header.size),
            (HeaderKind::File, "docs/plan.txt", 0o644, 1234)
        );
        let mut damaged = block;
        damaged[0] = b'x';
        assert_eq!(parse(&damaged), Err(BadHeader));
    }

    #[test]
    fn records_not_read_are_kept_and_those_of_an_archive_only_tell_about_it() {
        let time = pax_record("mtime", "-5.25");
        assert_eq!(time, b"15 mtime=-5.25\n");
        let records = [b"12 uid=1000\n".as_slice(), &time].concat();
        assert_eq!(pax_records(&records).others, time);
        assert!(only_describe_the_archive(&pax_record("comment", "made up")));
        for key in ["mtime", "uid", "path", "SCHILY.xattr.user.note"] {
            assert!(!only_describe_the_archive(&pax_record(key, "1")), "{key}");
        }
        // The length takes one more digit only because it counts itself.
        let long = pax_record("a", &"b".repeat(95));
        assert!(long.starts_with(b"102 a=b") && long.len() == 102);
    }

    #[test]
    fn pax_records_give_long_paths_and_sizes() {
        let records = b"29 path=a/very/long/name.txt\n17 size=99999999\n24 linkpath=../lib/x.so\n";
        assert_eq!(
            pax_records(records),
            PaxRecords {
                path: Some("a/very/long/name.txt".to_owned()),
                size: Some(99_999_999),
                link: Some("../lib/x.so".to_owned()),
                ..PaxRecords::default()
            }
        );
    }
}
