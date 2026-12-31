// SPDX-License-Identifier: AGPL-3.0-only
//! RAR archives (RAR4 and RAR5), read into the same member records as a
//! ZIP so that browsing, opening and extracting apply exactly the same
//! rules (ARC-022, ARC-024), as Windows 11 reads RAR in File Explorer.
//!
//! The app links no RAR decoder: RARLAB's `unrar` licence forbids what
//! the app's licence allows, so RAR is read by a free program the system
//! has, in a sandbox:
//!
//! - libarchive's `bsdtar` (`libarchive-tools`) is preferred. It turns the
//!   RAR, fed to it through a pipe, into a TAR on its standard output,
//!   which the app's own TAR reader reads with every TAR rule: listing
//!   reads every header, which decompresses the archive once, as a
//!   compressed TAR does, and a member is read by converting again up to
//!   it.
//! - Otherwise The Unarchiver's `lsar` lists the archive as JSON and
//!   `unar` writes one member at a time to its standard output, which the
//!   reader checks against the CRC-32 `lsar` lists, since `unar` does not
//!   when it writes there. They need a file they can seek, so they read
//!   only archives with a local path.
//!
//! Each program runs in bubblewrap when it works here, with no network,
//! no other process, none of the user's files and no writable folder,
//! seeing the archive only through its standard input; and within
//! `prlimit` and `nice` when this computer has them. Without either
//! program, opening a RAR says which package to install.

mod made_on;

use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use super::source::ArchiveOpener;
use super::tar::{TarArchive, TarCompression, TarMemberReader};
use super::zip::{CompressionMethod, DosDateTime, ZipMember};
use super::ArchiveError;
use crate::transfer::Cancellation;

/// The start of every RAR archive, RAR4 (then `0x00`) or RAR5 (then
/// `0x01 0x00`).
pub(crate) const SIGNATURE: &[u8; 6] = b"Rar!\x1a\x07";

/// The most bytes of `lsar`'s listing read.
const MAX_LISTING_BYTES: u64 = 64 * 1024 * 1024;
/// The most data memory each program may use: a RAR5 dictionary of the
/// largest size `rar` writes by default many times over.
const MEMORY_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
/// How much lower the programs' priority is than the app's.
const NICENESS: &str = "10";
/// How much of the archive is fed to the program at a time.
const FEED_CHUNK: usize = 64 * 1024;
/// The system folders the sandbox shows read-only, as the thumbnailers'
/// sandbox does: as links into `/usr` on a merged system.
const SYSTEM_FOLDERS: [&str; 5] = ["/bin", "/sbin", "/lib", "/lib32", "/lib64"];
/// The system files and folders shown read-only when this computer has
/// them: the linker's cache, Debian's alternatives and NixOS's store.
const SYSTEM_EXTRAS: [&str; 4] = [
    "/etc/ld.so.cache",
    "/etc/alternatives",
    "/nix/store",
    "/run/current-system",
];
/// Where a program may live to be run in the sandbox as it is.
const SYSTEM_PREFIXES: [&str; 3] = ["/usr/", "/nix/store/", "/run/current-system/"];
/// The flags of a member the reader cannot decrypt.
const ENCRYPTED_FLAGS: u16 = 1 | 1 << 6;
/// The Unix file types, as a ZIP records them.
const REGULAR_FILE: u32 = 0o100_000;
const DIRECTORY: u32 = 0o040_000;
const SYMBOLIC_LINK: u32 = 0o120_000;

/// The programs that read RAR on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Tool {
    /// libarchive's `bsdtar`.
    Bsdtar(PathBuf),
    /// The Unarchiver's `lsar` and `unar`.
    Unar { lsar: PathBuf, unar: PathBuf },
}

impl Tool {
    /// The program this computer has, `bsdtar` first; looked up each time
    /// a RAR is opened, so one installed meanwhile is found.
    fn find() -> Option<Self> {
        let find = |name: &str| glib::find_program_in_path(name).and_then(|path| path.canonicalize().ok());
        if let Some(bsdtar) = find("bsdtar") {
            return Some(Self::Bsdtar(bsdtar));
        }
        Some(Self::Unar {
            lsar: find("lsar")?,
            unar: find("unar")?,
        })
    }
}

/// An open RAR archive.
pub(crate) enum RarArchive {
    /// Read as the TAR `bsdtar` converts it to.
    Converted {
        tar: TarArchive,
        /// Why the conversion stopped, when reading the archive failed.
        failure: Failure,
    },
    /// Listed by `lsar`, read a member at a time by `unar`.
    Unar(UnarArchive),
}

impl std::fmt::Debug for RarArchive {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RarArchive")
            .field("members", &self.members().len())
            .finish_non_exhaustive()
    }
}

impl RarArchive {
    /// Lists the RAR at `uri`, which `opener` opens and is `packed`
    /// bytes long.
    ///
    /// # Errors
    ///
    /// [`ArchiveError::RarToolMissing`] when neither program is
    /// installed, [`ArchiveError::DamagedRar`] when the program cannot
    /// read the archive (damaged, encrypted or of a kind it lacks),
    /// [`ArchiveError::RarNotLocal`] for `unar` and an archive without a
    /// local path, [`ArchiveError::TooManyMembers`], the source's error or
    /// [`ArchiveError::Cancelled`].
    pub(crate) fn open(
        opener: Arc<dyn ArchiveOpener>,
        uri: &str,
        packed: u64,
        max_members: usize,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        Self::open_with(Tool::find(), opener, uri, packed, max_members, cancel)
    }

    /// [`Self::open`] with `tool`, the program found.
    fn open_with(
        tool: Option<Tool>,
        opener: Arc<dyn ArchiveOpener>,
        uri: &str,
        packed: u64,
        max_members: usize,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        match tool.ok_or(ArchiveError::RarToolMissing)? {
            Tool::Bsdtar(bsdtar) => {
                let failure = Failure::default();
                let source = Arc::clone(&opener);
                let stream = Converted::new(bsdtar, opener, uri.to_owned(), cancel.clone(), failure.clone());
                // A RAR cut short or failing its checks still makes a
                // well-formed TAR, and `bsdtar` says so only by how it
                // ends, after the TAR's end blocks.
                let mut tar = TarArchive::open(Box::new(stream), TarCompression::None, max_members, cancel)
                    .and_then(|mut tar| tar.read_to_end().map(|()| tar))
                    .map_err(|error| failure.explain(error, cancel))?;
                // ARC-017: each member costs its share of the RAR, so the
                // ratio limits apply as they do to a compressed TAR.
                tar.share_packed_size(packed);
                if made_on::is_all_from_windows(source.open(uri, cancel)?, cancel)? {
                    tar.forget_permissions();
                }
                Ok(Self::Converted { tar, failure })
            }
            Tool::Unar { lsar, unar } => Ok(Self::Unar(UnarArchive::open(
                &lsar,
                unar,
                uri,
                max_members,
                cancel,
            )?)),
        }
    }

    /// Every member, in archive order.
    pub(crate) fn members(&self) -> &[ZipMember] {
        match self {
            Self::Converted { tar, .. } => tar.members(),
            Self::Unar(archive) => &archive.members,
        }
    }

    /// The targets of the members that are symbolic links, by index, as
    /// a TAR's (ARC-016); `None` from `lsar`, whose links are all refused.
    pub(crate) fn link_targets(&self) -> Option<&std::collections::HashMap<usize, String>> {
        match self {
            Self::Converted { tar, .. } => Some(tar.link_targets()),
            Self::Unar(_) => None,
        }
    }

    /// Starts reading the data of the member at `index`.
    ///
    /// # Errors
    ///
    /// The program's failure, the source's error or a cancellation.
    pub(crate) fn open_member(&mut self, index: usize) -> Result<RarMemberReader<'_>, ArchiveError> {
        match self {
            Self::Converted { tar, failure } => {
                let cancel = tar.cancellation().clone();
                let reader = tar
                    .open_member(index)
                    .map_err(|error| failure.explain(error, &cancel))?;
                Ok(RarMemberReader::Converted {
                    reader,
                    failure: failure.clone(),
                    cancel,
                })
            }
            Self::Unar(archive) => archive.open_member(index).map(RarMemberReader::Unar),
        }
    }
}

/// The data of one RAR member being read.
pub(crate) enum RarMemberReader<'a> {
    Converted {
        reader: TarMemberReader<'a>,
        failure: Failure,
        cancel: Cancellation,
    },
    Unar(UnarMemberReader),
}

impl RarMemberReader<'_> {
    /// Reads the next bytes into `buffer`; 0 at the member's end.
    ///
    /// # Errors
    ///
    /// The program's failure, the source's error or a cancellation.
    pub(crate) fn read_chunk(&mut self, buffer: &mut [u8]) -> Result<usize, ArchiveError> {
        match self {
            Self::Converted {
                reader,
                failure,
                cancel,
            } => reader
                .read_chunk(buffer)
                .map_err(|error| failure.explain(error, cancel)),
            Self::Unar(reader) => reader.read_chunk(buffer),
        }
    }
}

/// Why feeding or converting an archive stopped, shared by the stream and
/// the thread feeding the program.
#[derive(Debug, Clone, Default)]
pub(crate) struct Failure(Arc<Mutex<Option<ArchiveError>>>);

impl Failure {
    fn set(&self, error: ArchiveError) {
        if let Ok(mut slot) = self.0.lock() {
            slot.get_or_insert(error);
        }
    }

    /// Forgets the failure of an earlier conversion.
    fn clear(&self) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = None;
        }
    }

    /// The error to report for `error` of the TAR reader: a cancellation,
    /// the source's error that stopped the feeding, or the program's
    /// failure to read the RAR, which the TAR reader takes for a damaged
    /// TAR.
    fn explain(&self, error: ArchiveError, cancel: &Cancellation) -> ArchiveError {
        if cancel.is_cancelled() {
            return ArchiveError::Cancelled;
        }
        if let Some(cause) = self.0.lock().ok().and_then(|slot| slot.clone()) {
            return cause;
        }
        match error {
            ArchiveError::DamagedArchive | ArchiveError::TruncatedMember => ArchiveError::DamagedRar,
            other => other,
        }
    }
}

/// The TAR `bsdtar` converts the RAR to, as a stream the TAR reader reads
/// from its start: going back to the start converts again.
struct Converted {
    bsdtar: PathBuf,
    opener: Arc<dyn ArchiveOpener>,
    uri: String,
    cancel: Cancellation,
    failure: Failure,
    running: Option<Running>,
    position: u64,
}

/// A running program and its output.
struct Running {
    child: Child,
    stdout: ChildStdout,
}

impl Drop for Running {
    fn drop(&mut self) {
        // The sandbox ends with bubblewrap (`--die-with-parent`); the
        // thread feeding it ends at its next write.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Converted {
    fn new(
        bsdtar: PathBuf,
        opener: Arc<dyn ArchiveOpener>,
        uri: String,
        cancel: Cancellation,
        failure: Failure,
    ) -> Self {
        Self {
            bsdtar,
            opener,
            uri,
            cancel,
            failure,
            running: None,
            position: 0,
        }
    }

    /// Starts `bsdtar`, writing the RAR on its standard input as a pax
    /// TAR to its standard output, and a thread that feeds it the
    /// archive.
    fn start(&mut self) -> io::Result<Running> {
        // `-P` keeps every name as the RAR records it, so the TAR reader
        // hides and refuses unsafe ones by the rules of every archive
        // (ARC-004), rather than `bsdtar` rewriting them.
        let arguments = ["-c", "-P", "-f", "-", "--format", "pax", "@-"].map(OsStr::new);
        let mut child = command(&self.bsdtar, &arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no standard input"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no standard output"))?;
        let (opener, uri, cancel, failure) = (
            Arc::clone(&self.opener),
            self.uri.clone(),
            self.cancel.clone(),
            self.failure.clone(),
        );
        std::thread::Builder::new()
            .name("rar-feed".to_owned())
            .spawn(move || {
                if let Err(error) = feed(opener.as_ref(), &uri, &cancel, stdin) {
                    failure.set(error);
                }
            })?;
        Ok(Running { child, stdout })
    }
}

/// Copies the archive at `uri` into `stdin` until it ends, the program
/// stops reading or `cancel` is cancelled.
fn feed(
    opener: &dyn ArchiveOpener,
    uri: &str,
    cancel: &Cancellation,
    mut stdin: std::process::ChildStdin,
) -> Result<(), ArchiveError> {
    let mut source = opener.open(uri, cancel)?;
    let mut buffer = vec![0u8; FEED_CHUNK];
    loop {
        cancel.check()?;
        let count = match source.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        };
        // The program stopped reading: it failed, or was stopped.
        if stdin.write_all(&buffer[..count]).is_err() {
            return Ok(());
        }
    }
}

impl Read for Converted {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.running.is_none() {
            self.running = Some(self.start()?);
        }
        let Some(running) = self.running.as_mut() else {
            return Ok(0);
        };
        let count = running.stdout.read(buffer)?;
        if count == 0 && !buffer.is_empty() {
            // The output ended: well only when the program succeeded.
            let status = running.child.wait()?;
            if !status.success() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "bsdtar could not read the archive",
                ));
            }
        }
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for Converted {
    /// Only going back to the start, which converts again, and asking
    /// where the stream is: all the TAR reader of an uncompressed TAR does.
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        match position {
            SeekFrom::Start(0) => {
                self.running = None;
                self.failure.clear();
                self.position = 0;
                Ok(0)
            }
            SeekFrom::Current(0) => Ok(self.position),
            _ => Err(io::Error::from(io::ErrorKind::Unsupported)),
        }
    }
}

/// A RAR listed by `lsar`.
pub(crate) struct UnarArchive {
    members: Vec<ZipMember>,
    /// Each member's index for `unar`, and the CRC-32 of its data when
    /// the archive records one.
    indexes: Vec<UnarIndex>,
    unar: PathBuf,
    path: PathBuf,
    cancel: Cancellation,
}

impl UnarArchive {
    /// Lists the RAR at `uri` with `lsar`.
    fn open(
        lsar: &Path,
        unar: PathBuf,
        uri: &str,
        max_members: usize,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        let path = crate::network::local_path(uri).ok_or(ArchiveError::RarNotLocal)?;
        let archive = std::fs::File::open(&path)?;
        let arguments = ["-nr", "-j", "/dev/stdin"].map(OsStr::new);
        let mut child = command(lsar, &arguments)
            .stdin(archive)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(ArchiveError::from)?;
        let mut listing = Vec::new();
        let read = child
            .stdout
            .take()
            .map(|stdout| stdout.take(MAX_LISTING_BYTES + 1).read_to_end(&mut listing));
        // At the end of its output `lsar` is ending: it is stopped only when
        // it wrote too much or could not be read, so a listing that ends
        // well is never cut short by a kill.
        let is_whole = matches!(read, Some(Ok(_))) && listing.len() as u64 <= MAX_LISTING_BYTES;
        if !is_whole {
            let _ = child.kill();
        }
        let status = child.wait()?;
        cancel.check()?;
        read.transpose()?;
        if listing.len() as u64 > MAX_LISTING_BYTES {
            return Err(ArchiveError::TarNamesTooLarge);
        }
        if !status.success() {
            return Err(ArchiveError::DamagedRar);
        }
        let (members, indexes) = lsar_members(&listing, max_members)?;
        Ok(Self {
            members,
            indexes,
            unar,
            path,
            cancel: cancel.clone(),
        })
    }

    /// Starts `unar` writing the member at `index` to its output.
    fn open_member(&mut self, index: usize) -> Result<UnarMemberReader, ArchiveError> {
        let remaining = self.members[index].size;
        let (member, checksum) = self.indexes[index];
        if remaining == 0 {
            return Ok(UnarMemberReader {
                running: None,
                remaining,
                checksum: None,
                hasher: crc32fast::Hasher::new(),
                cancel: self.cancel.clone(),
            });
        }
        let archive = std::fs::File::open(&self.path)?;
        let member = member.to_string();
        let arguments = ["-q", "-nr", "-D", "-o", "-", "-i", "/dev/stdin", &member].map(OsStr::new);
        let mut child = command(&self.unar, &arguments)
            .stdin(archive)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().ok_or(ArchiveError::DamagedRar)?;
        Ok(UnarMemberReader {
            running: Some(Running { child, stdout }),
            remaining,
            checksum,
            hasher: crc32fast::Hasher::new(),
            cancel: self.cancel.clone(),
        })
    }
}

/// A member's index for `unar`, and the CRC-32 of its data when the
/// archive records one.
type UnarIndex = (u64, Option<u32>);

/// One member `unar` writes.
pub(crate) struct UnarMemberReader {
    running: Option<Running>,
    remaining: u64,
    /// The CRC-32 the data must have, and the one it has so far.
    checksum: Option<u32>,
    hasher: crc32fast::Hasher,
    cancel: Cancellation,
}

impl UnarMemberReader {
    fn read_chunk(&mut self, buffer: &mut [u8]) -> Result<usize, ArchiveError> {
        if self.remaining == 0 {
            return Ok(0);
        }
        self.cancel.check()?;
        let Some(running) = self.running.as_mut() else {
            return Ok(0);
        };
        let wanted = usize::try_from(self.remaining.min(buffer.len() as u64)).unwrap_or(buffer.len());
        let count = running.stdout.read(&mut buffer[..wanted])?;
        if count == 0 {
            // Fewer bytes than listed: the program failed, or the archive
            // is damaged.
            return Err(ArchiveError::DamagedRar);
        }
        self.remaining -= count as u64;
        self.hasher.update(&buffer[..count]);
        let is_whole = self.remaining > 0
            || self
                .checksum
                .is_none_or(|checksum| checksum == self.hasher.clone().finalize());
        if !is_whole {
            return Err(ArchiveError::DamagedRar);
        }
        Ok(count)
    }
}

/// The members of `lsar`'s JSON `listing`, and each one's index.
fn lsar_members(
    listing: &[u8],
    max_members: usize,
) -> Result<(Vec<ZipMember>, Vec<UnarIndex>), ArchiveError> {
    let listing: serde_json::Value = serde_json::from_slice(listing).map_err(|_| ArchiveError::DamagedRar)?;
    if listing
        .get("lsarError")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0)
        != 0
    {
        return Err(ArchiveError::DamagedRar);
    }
    let contents = listing
        .get("lsarContents")
        .and_then(serde_json::Value::as_array)
        .ok_or(ArchiveError::DamagedRar)?;
    if contents.len() > max_members {
        return Err(ArchiveError::TooManyMembers);
    }
    let mut members = Vec::with_capacity(contents.len());
    let mut indexes = Vec::with_capacity(contents.len());
    for entry in contents {
        let number = |key: &str| entry.get(key).and_then(serde_json::Value::as_u64);
        let flag = |key: &str| number(key).unwrap_or(0) != 0;
        let name = entry
            .get("XADFileName")
            .and_then(serde_json::Value::as_str)
            .ok_or(ArchiveError::DamagedRar)?;
        let index = number("XADIndex").ok_or(ArchiveError::DamagedRar)?;
        let is_directory = flag("XADIsDirectory");
        let file_type = if is_directory {
            DIRECTORY
        } else if flag("XADIsLink") {
            SYMBOLIC_LINK
        } else {
            REGULAR_FILE
        };
        // `lsar` gives those of a RAR5 made on Unix only as its attributes.
        let permissions = number("XADPosixPermissions")
            .or_else(|| number("RAR5Attributes").filter(|_| number("RAR5OS") == Some(1)))
            .and_then(|mode| u32::try_from(mode & 0o7777).ok())
            // None recorded, as in a RAR made on Windows (ARC-018).
            .unwrap_or(0);
        let mut name = name.to_owned();
        if is_directory && !name.ends_with('/') {
            name.push('/');
        }
        let size = if file_type == REGULAR_FILE {
            number("XADFileSize").unwrap_or(0)
        } else {
            0
        };
        members.push(ZipMember {
            original_name: name.clone(),
            name,
            flags: if flag("XADIsEncrypted") {
                ENCRYPTED_FLAGS
            } else {
                0
            },
            method: CompressionMethod::Rar,
            crc32: 0,
            compressed_size: number("XADCompressedSize").unwrap_or(size),
            size,
            header_offset: 0,
            data_limit: 0,
            external_attributes: (file_type | permissions) << 16,
            version_made_by: 0,
            modified: entry
                .get("XADLastModificationDate")
                .and_then(serde_json::Value::as_str)
                .and_then(lsar_time)
                .map_or(DosDateTime::UNKNOWN, DosDateTime::from_unix_seconds),
        });
        let checksum = number("RAR5CRC32")
            .or_else(|| number("RARCRC32"))
            .and_then(|checksum| u32::try_from(checksum).ok());
        indexes.push((index, checksum));
    }
    Ok((members, indexes))
}

/// `lsar`'s `2011-06-26 14:53:46 +0000`, in seconds since the Unix epoch.
fn lsar_time(text: &str) -> Option<u64> {
    let time = glib::DateTime::from_iso8601(&text.replacen(' ', "T", 1).replacen(' ', "", 1), None).ok()?;
    u64::try_from(time.to_unix()).ok()
}

/// The command that runs `program` with `arguments` in the sandbox,
/// within the limits, with a clean environment.
fn command(program: &Path, arguments: &[&OsStr]) -> Command {
    let mut words: Vec<OsString> = limits();
    match sandbox() {
        Some(sandbox) => {
            words.extend(sandbox.arguments(program));
            words.push(program.as_os_str().to_owned());
        }
        None => words.push(program.as_os_str().to_owned()),
    }
    words.extend(arguments.iter().map(|word| (*word).to_owned()));
    let mut command = Command::new(&words[0]);
    command
        .args(&words[1..])
        .env_clear()
        .env("LC_ALL", "C.UTF-8")
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/");
    command
}

/// The words that start the next program within `prlimit`'s and
/// `nice`'s limits, when this computer has them: [`MEMORY_LIMIT`] of
/// data, no core dump and a lower priority.
fn limits() -> Vec<OsString> {
    static LIMITS: OnceLock<Vec<OsString>> = OnceLock::new();
    LIMITS
        .get_or_init(|| {
            let mut words = Vec::new();
            if let Some(prlimit) = glib::find_program_in_path("prlimit") {
                let hard = rustix::process::getrlimit(rustix::process::Resource::Data).maximum;
                let data = hard.map_or(MEMORY_LIMIT, |hard| hard.min(MEMORY_LIMIT));
                words.extend([
                    prlimit.into_os_string(),
                    format!("--data={data}").into(),
                    "--core=0".into(),
                    "--".into(),
                ]);
            }
            if let Some(nice) = glib::find_program_in_path("nice") {
                words.extend([nice.into_os_string(), "-n".into(), NICENESS.into(), "--".into()]);
            }
            words
        })
        .clone()
}

/// bubblewrap, when it can make its sandbox here.
#[derive(Debug, Clone)]
struct Sandbox {
    bwrap: PathBuf,
}

impl Sandbox {
    /// bubblewrap's words before the program: the system read-only, a
    /// `/proc` and `/dev` of its own, every namespace unshared, ending
    /// with the app. The program is shown read-only where it is when it
    /// is not in the system's folders.
    fn arguments(&self, program: &Path) -> Vec<OsString> {
        let mut words: Vec<OsString> = vec![self.bwrap.clone().into_os_string()];
        let mut add = |items: &[&OsStr]| words.extend(items.iter().map(|item| (*item).to_owned()));
        let word = OsStr::new;
        add(&[word("--ro-bind"), word("/usr"), word("/usr")]);
        for extra in SYSTEM_EXTRAS {
            add(&[word("--ro-bind-try"), word(extra), word(extra)]);
        }
        for folder in SYSTEM_FOLDERS {
            if let Ok(target) = std::fs::read_link(folder) {
                add(&[word("--symlink"), target.as_os_str(), word(folder)]);
            } else if Path::new(folder).is_dir() {
                add(&[word("--ro-bind"), word(folder), word(folder)]);
            }
        }
        let in_system = SYSTEM_PREFIXES.iter().any(|prefix| {
            program
                .as_os_str()
                .as_encoded_bytes()
                .starts_with(prefix.as_bytes())
        });
        if !in_system {
            add(&[word("--ro-bind"), program.as_os_str(), program.as_os_str()]);
        }
        add(&[
            word("--proc"),
            word("/proc"),
            word("--dev"),
            word("/dev"),
            word("--chdir"),
            word("/"),
            word("--unshare-all"),
            word("--die-with-parent"),
            word("--new-session"),
            word("--"),
        ]);
        words
    }
}

/// The sandbox of this computer, tried once with `true`, since a
/// container or a strict kernel may refuse the namespaces bubblewrap
/// needs; `None` runs the programs within their limits alone, as inside
/// a Flatpak, which is a sandbox itself.
fn sandbox() -> Option<Sandbox> {
    static SANDBOX: OnceLock<Option<Sandbox>> = OnceLock::new();
    SANDBOX
        .get_or_init(|| {
            let bwrap = glib::find_program_in_path("bwrap")?;
            let probe = glib::find_program_in_path("true")?.canonicalize().ok()?;
            let sandbox = Sandbox { bwrap };
            let mut words = sandbox.arguments(&probe);
            words.push(probe.into_os_string());
            let works = Command::new(&words[0])
                .args(&words[1..])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !works {
                glib::g_warning!(
                    crate::LOG_DOMAIN,
                    "bubblewrap cannot make its sandbox here: RAR archives are read without it"
                );
            }
            works.then_some(sandbox)
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use super::super::ArchiveStream;
    use super::*;

    /// `lsar -j`'s listing of libarchive's `test_read_format_rar.rar`,
    /// cut down to the keys the reader uses.
    const LISTING: &str = r#"{"lsarFormatVersion": 2, "lsarContents": [
        {"XADFileName": "test.txt", "XADPosixPermissions": 33188, "XADLastModificationDate": "2011-06-26 14:53:46 +0000",
         "XADCompressedSize": 20, "XADFileSize": 20, "XADIndex": 0, "RARCRC32": 3200819778},
        {"XADIsLink": 1, "XADIndex": 1, "XADLastModificationDate": "2011-06-24 09:38:34 +0000", "XADFileSize": 8,
         "XADFileName": "testlink", "XADPosixPermissions": 41471, "XADCompressedSize": 8},
        {"XADFileName": "testdir/test.txt", "XADPosixPermissions": 33188, "XADFileSize": 20, "XADIndex": 2},
        {"XADIndex": 3, "XADFileSize": 0, "XADFileName": "testdir", "XADPosixPermissions": 16877, "XADIsDirectory": 1},
        {"XADFileName": "secret.txt", "XADIsEncrypted": 1, "XADFileSize": 16, "XADIndex": 4},
        {"XADFileName": "../escape.txt", "XADFileSize": 4, "XADIndex": 5}
    ]}"#;

    /// parity: ARC-022
    #[test]
    fn an_lsar_listing_is_read_into_member_records() {
        let (members, indexes) = lsar_members(LISTING.as_bytes(), 100).expect("a listing");
        let names: Vec<&str> = members.iter().map(|member| member.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "test.txt",
                "testlink",
                "testdir/test.txt",
                "testdir/",
                "secret.txt",
                "../escape.txt"
            ]
        );
        let numbers: Vec<u64> = indexes.iter().map(|(index, _)| *index).collect();
        assert_eq!(numbers, [0, 1, 2, 3, 4, 5]);
        assert_eq!(indexes[0].1, Some(3_200_819_778));
        assert_eq!(members[0].size, 20);
        assert_eq!(members[0].external_attributes >> 16, 0o100_644);
        assert!(members[0].modified.to_unix_seconds().is_some());
        // A link holds nothing to read, and is left out as a link.
        assert_eq!(
            (members[1].size, members[1].external_attributes >> 16),
            (0, 0o120_777)
        );
        assert!(members[3].is_directory());
        assert_eq!(members[4].encryption_refusal(), Some(ArchiveError::RarEncryption));
        assert_eq!(lsar_time("2011-06-26 14:53:46 +0000"), Some(1_309_100_026));
    }

    /// Without `bsdtar` or `unar`, opening a RAR says which package to
    /// install.
    ///
    /// parity: ARC-022
    #[test]
    fn without_a_program_a_rar_says_what_to_install() {
        let opener: Arc<dyn ArchiveOpener> = Arc::new(
            |_: &str, _: &Cancellation| -> Result<Box<dyn ArchiveStream>, ArchiveError> {
                Ok(Box::new(std::io::Cursor::new(b"Rar!\x1a\x07\x00".to_vec())))
            },
        );
        let opened =
            RarArchive::open_with(None, opener, "file:///fixture/a.rar", 7, 10, &Cancellation::new());
        assert_eq!(opened.map(|_| ()), Err(ArchiveError::RarToolMissing));
        assert_eq!(
            ArchiveError::RarToolMissing.to_string(),
            "Install libarchive-tools (bsdtar) or unar to open RAR archives."
        );
    }

    /// parity: ARC-005
    #[test]
    fn an_lsar_listing_with_too_many_members_or_an_error_is_refused() {
        assert_eq!(
            lsar_members(LISTING.as_bytes(), 5),
            Err(ArchiveError::TooManyMembers)
        );
        assert_eq!(
            lsar_members(br#"{"lsarFormatVersion": 2, "lsarError": 2}"#, 5),
            Err(ArchiveError::DamagedRar)
        );
        assert_eq!(lsar_members(b"not json", 5), Err(ArchiveError::DamagedRar));
    }
}
