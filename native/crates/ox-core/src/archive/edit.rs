// SPDX-License-Identifier: AGPL-3.0-only
//! Changing an archive in place (ARC-030): adding items, creating a
//! folder, renaming and removing members of a ZIP, a TAR (plain, gzip,
//! bzip2 or XZ) or a 7z on this PC, as Windows 11 File Explorer changes a
//! "Compressed (zipped) Folder" opened like a folder.
//!
//! New in the native app. An archive is never changed where it lies:
//!
//! - The new archive is written beside it under a hidden, random,
//!   private (0600) name, `.openxplorer-edit-<32 hex digits>.part`, and
//!   replaces it only once it is complete, by one atomic rename, so a
//!   failure, a cancellation or a crash leaves the archive as it was.
//!   The staging file is removed on any failure or cancellation.
//! - The archive is read only while it is still the file the edit
//!   started with: its device, inode, size and modification time are
//!   checked whenever it is opened, and again at the very moment it is
//!   replaced (the rename exchanges the two names, then checks what it
//!   took out, and puts it back when another program changed it), so a
//!   change made meanwhile is never lost. Two running copies of the app
//!   take turns at that moment, by a lock on the folder: each putting back
//!   what the other had just put in place lost one of the two changes.
//! - Members a ZIP keeps are copied as they are stored, never
//!   decompressed and compressed again: their method, data and CRC-32
//!   stay byte for byte, and so do its comment and extra fields, which hold
//!   its exact dates and owner. A TAR or a 7z, compressed as a whole, is written
//!   again with the writers that create new archives, keeping each
//!   member's name, data, time and permissions, and a TAR's symbolic
//!   links and pax records, which hold exact dates, attributes and more.
//! - Only what can be kept is changed: an encrypted archive, a TAR with
//!   hard links or special files, a 7z with links, an archive whose names
//!   the reader altered, a `.tar.zst`, a RAR, an ISO image and any archive
//!   not stored on this PC are refused before anything is written.
//! - So is an archive with other data in its file, in front of it or behind
//!   it: a program that unpacks it, or a second TAR joined to it. The new
//!   archive would hold only its members.
//! - The write guard is asked about the archive and its folder, so a
//!   previous version is never changed (PROP-024).
//! - Nothing is replaced inside the archive either: an added item or a
//!   new name that an item already has refuses the edit.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use rustix::fs::{flock, renameat_with, FlockOperation, OFlags, RenameFlags, CWD};

use super::copies::Origin;
use super::create::chunks::Packing;
use super::create::seven_zip_writer::SevenZipWriter;
use super::create::tar_writer::TarWriter;
use super::create::zip_writer::{DosTime, MemberCopy, RawMember, ZipWriter};
use super::create::{
    fraction, open_source, plan as plan_items, CompressionPlan, LeftOutItem, MountedShares, PlannedEntry,
};
use super::path_set::PathSet;
use super::progress::JobProgress;
use super::source::{open_archive_checked, ArchiveOpener, ArchiveStream, MemberData, OpenedArchive};
use super::tar::{TarCompression, TarOwner};
use super::worker::on_worker;
use super::zip::{CompressionMethod, Encryption, MemberFileType, SevenZipCoding, ZipMember};
use super::{create, ArchiveError};
use crate::location::{file_uri, normalise_item, validate_name};
use crate::private_storage::KernelOpenFlags;
use crate::random::{random_hex, NAME_BYTES};
use crate::transfer::{Cancellation, Progress, ProgressScope, TransferError, WriteGuard};

/// Staging files are `.openxplorer-edit-<32 hex digits>.part`.
const STAGING_PREFIX: &str = ".openxplorer-edit-";
const STAGING_SUFFIX: &str = ".part";
/// How long another running copy of the app may take to put its archive in
/// place before this one goes on. It takes a moment, unless it hangs.
const TURN_LIMIT: Duration = Duration::from_secs(2);
const TURN_POLL: Duration = Duration::from_millis(5);
/// The archive endings the editor writes; `.tar.zst`, RAR and ISO stay
/// read-only.
const EDITABLE_ENDINGS: [&str; 10] = [
    ".zip", ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz2", ".tbz", ".tar.xz", ".txz", ".7z",
];
/// The longest user or group name a ustar header holds.
const OWNER_NAME_BYTES: usize = 32;
/// The buffer between the writers and the staging file.
const OUTPUT_BUFFER_BYTES: usize = 256 * 1024;
/// The mode a kept folder or file gets when the archive records none.
const FOLDER_MODE: u32 = 0o755;
const FILE_MODE: u32 = 0o644;
/// The ZIP versions needed to extract bzip2 and LZMA members.
const BZIP2_VERSION: u16 = 46;
const LZMA_VERSION: u16 = 63;

/// One change to an archive's members. Member paths are the archive
/// browser's: `Docs/a.txt` for a file, `Docs/` for a folder, and `""` or
/// a path ending with `/` for the folder an item goes in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveEdit {
    /// Copies the files and folders at `uris` into the archive's folder
    /// `folder`, as Paste and a drop do.
    AddItems {
        /// The items to add, each with everything inside it.
        uris: Vec<String>,
        /// The folder inside the archive they go in.
        folder: String,
    },
    /// Removes the members: a file, or a folder with everything in it.
    DeleteMembers {
        /// The members to remove.
        members: Vec<String>,
    },
    /// Gives a file or folder another name in its folder.
    RenameMember {
        /// The member to rename.
        member: String,
        /// Its new name: one name, not a path.
        new_name: String,
    },
    /// Creates an empty folder.
    CreateFolder {
        /// The folder inside the archive it goes in.
        folder: String,
        /// The new folder's name.
        name: String,
    },
}

/// A finished edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditedArchive {
    /// The archive.
    pub uri: String,
    /// The members the edit added or renamed, each at the top of its
    /// folder (`Docs/b.txt`, `New folder/`), for the view to select.
    pub changed: Vec<String>,
    /// What an added folder held that the archive cannot hold.
    pub left_out: Vec<LeftOutItem>,
    /// Whether the archive holds something else now: not after a rename to
    /// the same name, nor when nothing of the added items could go in.
    pub is_changed: bool,
    /// Where the previous archive remains when it could not be removed
    /// after the new one replaced it.
    pub previous_left_at: Option<String>,
}

/// Whether the archive at `archive_uri` is one the editor changes: a
/// ZIP, TAR (plain, gzip, bzip2 or XZ) or 7z, by its name, stored on this
/// PC, that the user may write, in a folder they may write. RAR, ISO and
/// `.tar.zst` archives, read-only ones and archives on shares and devices
/// stay read-only.
pub fn can_edit_archive(archive_uri: &str) -> bool {
    local_path(archive_uri).is_some_and(|path| has_editable_name(&path) && is_writable(&path))
}

/// Whether the user may write the file at `path` and the folder it is in,
/// which replacing it needs.
fn is_writable(path: &Path) -> bool {
    let may_write = |path: &Path| rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok();
    may_write(path) && path.parent().is_some_and(may_write)
}

/// The local path of a `file:` location.
fn local_path(uri: &str) -> Option<PathBuf> {
    let file = gio::File::for_uri(uri);
    file.has_uri_scheme("file").then(|| file.path()).flatten()
}

/// Whether `path` ends like an archive the editor writes.
fn has_editable_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    EDITABLE_ENDINGS
        .iter()
        .any(|ending| name.len() > ending.len() && name.ends_with(ending))
}

/// Changes archives in place.
pub struct ArchiveEditor {
    /// Receives progress on the worker thread.
    emit: Box<dyn FnMut(Progress) + Send>,
    write_guard: Option<Box<WriteGuard>>,
}

impl std::fmt::Debug for ArchiveEditor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ArchiveEditor")
            .field("has_write_guard", &self.write_guard.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for ArchiveEditor {
    fn default() -> Self {
        Self::new()
    }
}

impl ArchiveEditor {
    /// An editor without progress reports or a write guard.
    pub fn new() -> Self {
        Self {
            emit: Box::new(|_| {}),
            write_guard: None,
        }
    }

    /// Receives progress; it is called on the thread the edit runs on.
    #[must_use]
    pub fn with_progress(mut self, emit: impl FnMut(Progress) + Send + 'static) -> Self {
        self.emit = Box::new(emit);
        self
    }

    /// Rejects writes into protected locations such as snapshot folders.
    #[must_use]
    pub fn with_write_guard(
        mut self,
        guard: impl Fn(&str) -> Result<(), TransferError> + Send + Sync + 'static,
    ) -> Self {
        self.write_guard = Some(Box::new(guard));
        self
    }

    /// Applies `edit` to the archive at `archive_uri`. Blocking; see
    /// [`Self::edit_in_background`].
    ///
    /// # Errors
    ///
    /// [`ArchiveError::EditNotSupported`], [`ArchiveError::EditEncrypted`]
    /// or [`ArchiveError::EditWouldLoseItems`] for an archive the editor
    /// does not change, [`ArchiveError::MemberExists`] for a name already
    /// taken inside it, [`ArchiveError::MemberMissing`],
    /// [`ArchiveError::ArchiveChangedDuringEdit`], the write guard's
    /// refusal, the errors of reading the archive and the added items or
    /// of writing, or [`ArchiveError::Cancelled`]. The archive is
    /// unchanged after any error, and the staging file is gone, except
    /// one that could not be removed, which
    /// [`ArchiveError::ArchiveLeftBehind`] reports.
    pub fn edit(
        &mut self,
        archive_uri: &str,
        edit: &ArchiveEdit,
        cancel: &Cancellation,
    ) -> Result<EditedArchive, ArchiveError> {
        let uri = normalise_item(archive_uri)?;
        let path = local_path(&uri)
            .filter(|path| has_editable_name(path))
            .ok_or(ArchiveError::EditNotSupported)?;
        let folder = path
            .parent()
            .map(Path::to_path_buf)
            .ok_or(ArchiveError::EditNotSupported)?;
        self.check_writable(&file_uri(&folder))?;
        self.check_writable(&uri)?;
        let original = Fingerprint::at(&path)?;
        // A file the user made read-only is not replaced, though its
        // folder would let it be.
        if !is_writable(&path) {
            return Err(ArchiveError::ArchiveReadOnly);
        }
        let opener: Arc<dyn ArchiveOpener> = Arc::new(PinnedOpener {
            path: path.clone(),
            fingerprint: original,
        });
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.report(
            crate::i18n::format_message("Preparing {name}…", &[("name", &name)]),
            0.0,
        );
        let mut archive = open_archive_checked(&opener, &uri, cancel)?;
        let format = Format::of(&archive)?;
        check_keepable(&archive, format)?;
        if archive.holds_other_data()? {
            return Err(ArchiveError::EditWouldLoseItems);
        }
        let added = match edit {
            ArchiveEdit::AddItems { uris, .. } => {
                let mut quiet = |_| {};
                Some(plan_items(
                    uris,
                    &mut MountedShares::new(None, &mut quiet),
                    cancel,
                )?)
            }
            _ => None,
        };
        let plan = plan_edit(archive.members(), edit, added, now_seconds())?;
        if plan.is_unchanged {
            return Ok(EditedArchive {
                uri,
                changed: plan.changed,
                left_out: Vec::new(),
                is_changed: false,
                previous_left_at: None,
            });
        }
        let mode = original.mode & !plan.withheld();
        let (staging, output) = Staging::create(&folder, cancel)?;
        // A Cancel at any point before the archive is replaced keeps it:
        // it is checked after the writing, after the file reaches the
        // disk and just before the replacement, which cannot be undone.
        let written = self
            .write(&mut archive, format, &plan, &output, (&name, cancel))
            .and_then(|()| Ok(cancel.check()?))
            .and_then(|()| staging.finish(mode))
            .and_then(|()| Ok(cancel.check()?));
        // The archive's file is closed before it is replaced.
        drop(archive);
        if let Err(error) = written.and_then(|()| Ok(cancel.check()?)) {
            return Err(staging.discard(error.unless_cancelled(cancel)));
        }
        let previous_left_at = publish(&staging, &path, original, cancel)?;
        sync_folder(&folder);
        let files_total = plan.file_count();
        let finished = JobProgress {
            files_total,
            ..JobProgress::default()
        };
        (self.emit)(
            finished.finished_report(crate::i18n::format_message("Updated {name}", &[("name", &name)])),
        );
        Ok(EditedArchive {
            uri,
            is_changed: !matches!(edit, ArchiveEdit::AddItems { .. }) || !plan.changed.is_empty(),
            changed: plan.changed,
            left_out: plan.added.map(|added| added.left_out).unwrap_or_default(),
            previous_left_at,
        })
    }

    /// [`Self::edit`] on a GIO worker thread, for the main loop to await.
    ///
    /// # Errors
    ///
    /// See [`Self::edit`].
    pub async fn edit_in_background(
        mut self,
        archive_uri: String,
        edit: ArchiveEdit,
        cancel: Cancellation,
    ) -> Result<EditedArchive, ArchiveError> {
        on_worker(move || self.edit(&archive_uri, &edit, &cancel)).await
    }

    /// Writes the planned archive into `output`, the staging file.
    fn write(
        &mut self,
        archive: &mut OpenedArchive,
        format: Format,
        plan: &EditPlan,
        output: &gio::FileOutputStream,
        (name, cancel): (&str, &Cancellation),
    ) -> Result<(), ArchiveError> {
        let comment = match &*archive {
            OpenedArchive::Zip(zip) => zip.comment().to_vec(),
            _ => Vec::new(),
        };
        let mut sink = Sink::new(format, comment, output, cancel)?;
        if let (OpenedArchive::Tar(tar), Sink::Tar(writer)) = (&*archive, &mut sink) {
            writer.add_archive_records(tar.archive_records())?;
        }
        let members = archive.members().to_vec();
        let mut job = JobProgress {
            bytes_total: plan.total_bytes(&members, format),
            files_total: plan.file_count(),
            ..JobProgress::default()
        };
        let count = plan.outputs.len();
        for (position, entry) in plan.outputs.iter().enumerate() {
            cancel.check()?;
            let entry_name = entry.name(plan);
            let label = crate::i18n::format_message(
                "Updating {name} ({number}/{count})",
                &[
                    ("name", name),
                    ("number", &(position + 1).to_string()),
                    ("count", &count.to_string()),
                ],
            );
            let is_file = entry.is_file(&members, plan);
            let size = entry.bytes(&members, plan, format);
            if !is_file {
                self.report(label.clone(), fraction(job.bytes_done, job.bytes_total));
            }
            let start = job;
            let emit = &mut self.emit;
            let mut report = |written: u64| {
                let written = written.min(size);
                let current = JobProgress {
                    bytes_done: start.bytes_done + written,
                    ..start
                };
                emit(current.file_report(label.clone(), entry_name, (written, size)));
            };
            if is_file {
                report(0);
            }
            // Only a kept TAR member keeps its owner; anything new is
            // root's, as a new TAR's items are.
            sink.set_owner(None);
            match entry {
                Output::Keep { index, name } => {
                    keep_member(
                        archive,
                        &mut sink,
                        (*index, &members[*index], name),
                        cancel,
                        &mut report,
                    )?;
                    if let (OpenedArchive::SevenZip(from), Sink::SevenZip(writer)) = (&*archive, &mut sink) {
                        writer.set_last_details(from.details(*index));
                    }
                }
                Output::Folder { name, modified } => sink.folder(name, *modified, FOLDER_MODE)?,
                Output::Added(index) => {
                    let added = plan.added.as_ref().ok_or(ArchiveError::MemberMissing)?;
                    let added = &added.entries[*index];
                    let mode = plan.permissions(added, matches!(sink, Sink::Zip(_)));
                    add_external(&mut sink, (added, mode), cancel, &mut report)?;
                }
            }
            job.bytes_done += size;
            if is_file {
                job.files_done += 1;
            }
        }
        sink.finish()?;
        // Closed without the cancellable, so the file is flushed and
        // released however the edit ends.
        output.close(gio::Cancellable::NONE)?;
        Ok(())
    }

    /// Asks the write guard, if there is one, about `uri`.
    fn check_writable(&self, uri: &str) -> Result<(), ArchiveError> {
        match &self.write_guard {
            Some(guard) => Ok(guard(uri)?),
            None => Ok(()),
        }
    }

    fn report(&mut self, label: String, fraction: f64) {
        (self.emit)(Progress {
            label,
            fraction,
            scope: ProgressScope::Batch,
            bytes: None,
            items: None,
            name: None,
        });
    }
}

/// What identifies the archive's file and its contents: the edit goes
/// ahead only while all of it stays the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fingerprint {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    /// Not compared: the permissions the rewritten archive gets.
    mode: u32,
}

impl Fingerprint {
    fn of(metadata: &std::fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            mode: metadata.mode() & 0o7777,
        }
    }

    /// The fingerprint of the regular file at `path`, never following a
    /// link: an archive reached through a link is not replaced.
    fn at(path: &Path) -> Result<Self, ArchiveError> {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.file_type().is_file() {
            return Err(ArchiveError::EditNotSupported);
        }
        Ok(Self::of(&metadata))
    }

    /// True when `other` is the same file with the same contents.
    fn is_same(&self, other: &Self) -> bool {
        (self.device, self.inode, self.size, self.modified)
            == (other.device, other.inode, other.size, other.modified)
    }
}

/// Opens the archive only while it is the file the edit started with.
struct PinnedOpener {
    path: PathBuf,
    fingerprint: Fingerprint,
}

impl ArchiveOpener for PinnedOpener {
    fn open(&self, _uri: &str, cancel: &Cancellation) -> Result<Box<dyn ArchiveStream>, ArchiveError> {
        cancel.check()?;
        // `O_NONBLOCK`: a FIFO put in its place fails instead of waiting.
        let file = OpenOptions::new()
            .read(true)
            .kernel_flags(OFlags::NOFOLLOW | OFlags::NONBLOCK)
            .open(&self.path)?;
        if !self.fingerprint.is_same(&Fingerprint::of(&file.metadata()?)) {
            return Err(ArchiveError::ArchiveChangedDuringEdit);
        }
        Ok(Box::new(file))
    }
}

/// The format the archive is written in again: the one it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Zip,
    Tar(TarCompression),
    SevenZip,
}

impl Format {
    /// The format of `archive`, when the editor writes it.
    fn of(archive: &OpenedArchive) -> Result<Self, ArchiveError> {
        match archive {
            OpenedArchive::Zip(_) => Ok(Self::Zip),
            OpenedArchive::Tar(tar) if tar.compression() != TarCompression::Zstd => {
                Ok(Self::Tar(tar.compression()))
            }
            OpenedArchive::SevenZip(_) => Ok(Self::SevenZip),
            // A `.tar.zst`, a RAR and an ISO image stay read-only.
            OpenedArchive::Tar(_) | OpenedArchive::Rar(_) | OpenedArchive::Iso(_) => {
                Err(ArchiveError::EditNotSupported)
            }
        }
    }
}

/// Refuses an archive the rewritten one could not hold entirely.
fn check_keepable(archive: &OpenedArchive, format: Format) -> Result<(), ArchiveError> {
    if let OpenedArchive::Tar(tar) = archive {
        // A sparse file, or an owner's name longer than a ustar field,
        // could not be written back as it is.
        let has_long_owner = (0..tar.members().len()).any(|index| {
            tar.owner(index).is_some_and(|owner| {
                owner.uname.len() > OWNER_NAME_BYTES || owner.gname.len() > OWNER_NAME_BYTES
            })
        });
        if tar.has_sparse_members() || tar.has_lost_records() || has_long_owner {
            return Err(ArchiveError::EditWouldLoseItems);
        }
    }
    if matches!(archive, OpenedArchive::SevenZip(archive) if archive.has_anti_items()) {
        return Err(ArchiveError::EditWouldLoseItems);
    }
    let link_targets = archive.link_targets();
    for (index, member) in archive.members().iter().enumerate() {
        let is_encrypted = member.encryption() != Encryption::None
            || member.method == CompressionMethod::SevenZip(SevenZipCoding::Encrypted);
        if is_encrypted {
            return Err(ArchiveError::EditEncrypted);
        }
        if !member.has_unaltered_name() || member.name.is_empty() {
            return Err(ArchiveError::EditWouldLoseItems);
        }
        let is_link_or_special = member.file_type() == MemberFileType::LinkOrSpecial;
        match format {
            // Copied as stored, whatever it holds.
            Format::Zip => {}
            Format::Tar(_) => {
                let is_link = link_targets.is_some_and(|targets| targets.contains_key(&index));
                if is_link_or_special && !is_link {
                    return Err(ArchiveError::EditWouldLoseItems);
                }
            }
            Format::SevenZip => {
                if is_link_or_special {
                    return Err(ArchiveError::EditWouldLoseItems);
                }
                if let Some(refusal) = member.method_refusal() {
                    return Err(refusal);
                }
            }
        }
    }
    Ok(())
}

/// One entry of the rewritten archive.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Output {
    /// The member at `index`, under `name`.
    Keep { index: usize, name: String },
    /// A new empty folder.
    Folder { name: String, modified: u64 },
    /// The added item at this index of [`EditPlan::added`].
    Added(usize),
}

impl Output {
    /// The entry's name in the rewritten archive.
    fn name<'a>(&'a self, plan: &'a EditPlan) -> &'a str {
        match self {
            Self::Keep { name, .. } | Self::Folder { name, .. } => name,
            Self::Added(index) => plan
                .added
                .as_ref()
                .map_or("", |added| added.entries[*index].name.as_str()),
        }
    }

    /// Whether the entry holds data, as a file does.
    fn is_file(&self, members: &[ZipMember], plan: &EditPlan) -> bool {
        match self {
            Self::Keep { index, .. } => !members[*index].is_directory(),
            Self::Folder { .. } => false,
            Self::Added(index) => plan
                .added
                .as_ref()
                .is_some_and(|added| added.entries[*index].source.is_some()),
        }
    }

    /// The bytes writing the entry reads, for progress.
    fn bytes(&self, members: &[ZipMember], plan: &EditPlan, format: Format) -> u64 {
        match self {
            Self::Keep { index, .. } => {
                let member = &members[*index];
                match format {
                    Format::Zip => member.compressed_size,
                    _ if member.is_directory() => 0,
                    _ => member.size,
                }
            }
            Self::Folder { .. } => 0,
            Self::Added(index) => plan.added.as_ref().map_or(0, |added| added.entries[*index].size),
        }
    }
}

/// Everything an edit writes.
#[derive(Debug, Default)]
struct EditPlan {
    outputs: Vec<Output>,
    /// What [`EditedArchive::changed`] reports.
    changed: Vec<String>,
    /// The items being added, named as they go in the archive.
    added: Option<CompressionPlan>,
    /// Where each added item at the top is, by its name in the archive
    /// without a slash.
    added_from: HashMap<String, PathBuf>,
    /// The edit changes nothing, as a rename to the same name.
    is_unchanged: bool,
}

impl EditPlan {
    /// The permissions to record for `entry`, an added item: its own, but
    /// for one taken out of another archive those that archive recorded.
    /// Items moved or copied from one archive into another keep them,
    /// though the copies in between have only some (ARC-018). `None` for
    /// those of a new item; a ZIP (`is_zip`) takes no made-up ones.
    fn permissions(&self, entry: &PlannedEntry, is_zip: bool) -> Option<u32> {
        match self.origin(entry) {
            Origin::Recorded(Some(permissions)) => Some(permissions),
            Origin::Recorded(None) if is_zip => None,
            Origin::NoCopy if is_zip => entry.own_mode(),
            Origin::Recorded(None) | Origin::NoCopy | Origin::Forgotten => entry.mode,
        }
    }

    /// The rights the added items withhold from the archive
    /// ([`create::withheld_by`]).
    fn withheld(&self) -> u32 {
        let entries = self.added.iter().flat_map(|added| &added.entries);
        create::withheld_by(entries.map(|entry| (self.permissions(entry, true), entry.source.is_none())))
    }

    /// What is known of `entry`, an added item, in the archive it was taken
    /// out of, if it was.
    fn origin(&self, entry: &PlannedEntry) -> Origin {
        let name = entry.name.trim_end_matches('/');
        let ends = name.match_indices('/').map(|(slash, _)| slash);
        let found = ends
            .chain([name.len()])
            .find_map(|end| Some((end, self.added_from.get(&name[..end])?)));
        let Some((end, from)) = found else {
            return Origin::NoCopy;
        };
        let inside = name[end..].split('/').filter(|segment| !segment.is_empty());
        let path = inside.fold(from.clone(), |path, segment| path.join(segment));
        Origin::of(&path)
    }

    fn file_count(&self) -> u64 {
        let files = self
            .outputs
            .iter()
            .filter(|output| match output {
                Output::Keep { name, .. } => !name.ends_with('/'),
                Output::Folder { .. } => false,
                Output::Added(index) => self
                    .added
                    .as_ref()
                    .is_some_and(|added| added.entries[*index].source.is_some()),
            })
            .count();
        u64::try_from(files).unwrap_or(u64::MAX)
    }

    fn total_bytes(&self, members: &[ZipMember], format: Format) -> u64 {
        self.outputs
            .iter()
            .map(|output| output.bytes(members, self, format))
            .fold(0u64, u64::saturating_add)
    }

    /// Every member kept under its own name.
    fn keeping_all(members: &[ZipMember]) -> Vec<Output> {
        members
            .iter()
            .enumerate()
            .map(|(index, member)| Output::Keep {
                index,
                name: member.name.clone(),
            })
            .collect()
    }
}

/// True when `name` is `target` or, for a folder, inside it.
fn is_within(name: &str, target: &str) -> bool {
    name == target || (target.ends_with('/') && name.starts_with(target))
}

/// The folder `member` is in: `Docs/` for `Docs/a.txt` and `Docs/b/`.
fn parent_of(member: &str) -> &str {
    let trimmed = member.trim_end_matches('/');
    trimmed.rfind('/').map_or("", |slash| &member[..=slash])
}

/// True when some member is named `path` (`Docs/a`), as a file or a
/// folder, or is inside a folder of that name.
fn is_taken<'a>(mut names: impl Iterator<Item = &'a str>, path: &str) -> bool {
    let folder = format!("{path}/");
    names.any(|name| name == path || name.starts_with(&folder))
}

/// The first of `paths` (`Docs/a` or `Docs/a/`) whose name some member
/// has, as a file or a folder ([`is_taken`]).
fn first_taken(members: &[ZipMember], paths: &[String]) -> Option<usize> {
    let either: Vec<String> = paths
        .iter()
        .map(|path| path.strip_suffix('/').unwrap_or(path))
        .flat_map(|path| [path.to_owned(), format!("{path}/")])
        .collect();
    let either = PathSet::of(either.iter().map(String::as_str));
    let mut first = None;
    for member in members {
        either.each_holding(&member.name, |position| {
            let position = position / 2;
            first = Some(first.map_or(position, |first: usize| first.min(position)));
        });
    }
    first
}

/// A folder path inside the archive: `""`, or a safe path ending with `/`.
fn folder_path(folder: &str) -> Result<String, ArchiveError> {
    if folder.is_empty() {
        return Ok(String::new());
    }
    let trimmed = folder.trim_end_matches('/');
    if trimmed.is_empty() || !super::member_names::is_safe_member(trimmed) {
        return Err(ArchiveError::InvalidFolder);
    }
    Ok(format!("{trimmed}/"))
}

/// Plans `edit` of an archive holding `members`; `added` holds the items
/// an [`ArchiveEdit::AddItems`] adds, named from their top; `now` dates
/// new folders.
fn plan_edit(
    members: &[ZipMember],
    edit: &ArchiveEdit,
    added: Option<CompressionPlan>,
    now: u64,
) -> Result<EditPlan, ArchiveError> {
    let names = || members.iter().map(|member| member.name.as_str());
    match edit {
        ArchiveEdit::CreateFolder { folder, name } => {
            let folder = folder_path(folder)?;
            let name = validate_name(name)?;
            let path = format!("{folder}{name}");
            if is_taken(names(), &path) {
                return Err(ArchiveError::MemberExists {
                    name: name.to_owned(),
                });
            }
            let mut outputs = EditPlan::keeping_all(members);
            let path = format!("{path}/");
            outputs.push(Output::Folder {
                name: path.clone(),
                modified: now,
            });
            Ok(EditPlan {
                outputs,
                changed: vec![path],
                ..EditPlan::default()
            })
        }
        ArchiveEdit::RenameMember { member, new_name } => plan_rename(members, member, new_name),
        ArchiveEdit::DeleteMembers { members: targets } => plan_delete(members, targets, now),
        ArchiveEdit::AddItems { uris, folder } => {
            let folder = folder_path(folder)?;
            let paths = uris.iter().filter_map(|uri| local_path(uri));
            let added_from = paths.filter_map(|path| {
                let name = path.file_name()?.to_str()?;
                Some((format!("{folder}{name}"), path.clone()))
            });
            let added_from = added_from.collect();
            let mut added = added.unwrap_or_default();
            // The items themselves, without what is inside them.
            let tops: Vec<&str> = added
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .filter(|name| !name.strip_suffix('/').unwrap_or(name).contains('/'))
                .collect();
            let changed: Vec<String> = tops.iter().map(|name| format!("{folder}{name}")).collect();
            if let Some(position) = first_taken(members, &changed) {
                return Err(ArchiveError::MemberExists {
                    name: tops[position].trim_end_matches('/').to_owned(),
                });
            }
            for entry in &mut added.entries {
                entry.name = format!("{folder}{}", entry.name);
            }
            let mut outputs = EditPlan::keeping_all(members);
            outputs.extend((0..added.entries.len()).map(Output::Added));
            Ok(EditPlan {
                outputs,
                changed,
                added: Some(added),
                added_from,
                is_unchanged: false,
            })
        }
    }
}

/// Plans renaming `member` to `new_name` in its folder.
fn plan_rename(members: &[ZipMember], member: &str, new_name: &str) -> Result<EditPlan, ArchiveError> {
    let new_name = validate_name(new_name)?;
    if !members.iter().any(|kept| is_within(&kept.name, member)) {
        return Err(ArchiveError::MemberMissing);
    }
    let parent = parent_of(member);
    let slash = if member.ends_with('/') { "/" } else { "" };
    let renamed = format!("{parent}{new_name}{slash}");
    if renamed == member {
        return Ok(EditPlan {
            changed: vec![renamed],
            is_unchanged: true,
            ..EditPlan::default()
        });
    }
    let others = members
        .iter()
        .filter(|other| !is_within(&other.name, member))
        .map(|other| other.name.as_str());
    if is_taken(others, &format!("{parent}{new_name}")) {
        return Err(ArchiveError::MemberExists {
            name: new_name.to_owned(),
        });
    }
    let outputs = members
        .iter()
        .enumerate()
        .map(|(index, kept)| Output::Keep {
            index,
            name: if is_within(&kept.name, member) {
                format!("{renamed}{}", &kept.name[member.len()..])
            } else {
                kept.name.clone()
            },
        })
        .collect();
    Ok(EditPlan {
        outputs,
        changed: vec![renamed],
        ..EditPlan::default()
    })
}

/// Plans removing `targets`. A folder emptied this way stays, as a folder
/// on disk does once its last item is deleted.
fn plan_delete(members: &[ZipMember], targets: &[String], now: u64) -> Result<EditPlan, ArchiveError> {
    let targeted = PathSet::of(targets.iter().map(String::as_str));
    let mut removed = vec![false; members.len()];
    let mut found = vec![false; targets.len()];
    for (member, removed) in members.iter().zip(&mut removed) {
        targeted.each_holding(&member.name, |target| {
            *removed = true;
            found[target] = true;
        });
    }
    if found.contains(&false) {
        return Err(ArchiveError::MemberMissing);
    }
    let mut outputs: Vec<Output> = members
        .iter()
        .enumerate()
        .filter(|(index, _)| !removed[*index])
        .map(|(index, member)| Output::Keep {
            index,
            name: member.name.clone(),
        })
        .collect();
    // The folders the targets are in, each once, and whether something
    // that stays is in it.
    let mut seen = HashSet::new();
    let parents: Vec<&str> = targets
        .iter()
        .map(|target| parent_of(target))
        .filter(|parent| !parent.is_empty() && seen.insert(*parent))
        .collect();
    let folders = PathSet::of(parents.iter().copied());
    let mut still_shown = vec![false; parents.len()];
    for (member, _) in members.iter().zip(&removed).filter(|(_, removed)| !**removed) {
        folders.each_holding(&member.name, |folder| still_shown[folder] = true);
    }
    for (index, parent) in parents.iter().enumerate() {
        if still_shown[index] || targeted.holds(parent) {
            continue;
        }
        // The folder kept shows those it is in as well.
        folders.each_holding(parent, |folder| still_shown[folder] = true);
        outputs.push(Output::Folder {
            name: (*parent).to_owned(),
            modified: now,
        });
    }
    Ok(EditPlan {
        outputs,
        ..EditPlan::default()
    })
}

/// Where the rewritten archive goes: the format's writer over the
/// buffered staging file.
enum Sink {
    Zip(ZipWriter<StagedOutput>),
    Tar(Box<TarWriter<StagedOutput>>),
    SevenZip(Box<SevenZipWriter>),
}

/// The buffered staging file.
type StagedOutput = BufWriter<gio::OutputStreamWrite<gio::OutputStream>>;

impl Sink {
    /// The writer of a `format` archive into `output`. A ZIP ends with
    /// `comment`, the edited archive's own; the other formats have none.
    fn new(
        format: Format,
        comment: Vec<u8>,
        output: &gio::FileOutputStream,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        let buffered = || {
            BufWriter::with_capacity(
                OUTPUT_BUFFER_BYTES,
                output.clone().upcast::<gio::OutputStream>().into_write(),
            )
        };
        Ok(match format {
            Format::Zip => Self::Zip(ZipWriter::new(buffered()).with_comment(comment)),
            Format::Tar(TarCompression::Gzip) => Self::Tar(Box::new(TarWriter::gzip(buffered(), None))),
            Format::Tar(TarCompression::Bzip2) => Self::Tar(Box::new(TarWriter::bzip2(buffered(), None))),
            Format::Tar(TarCompression::Xz) => Self::Tar(Box::new(TarWriter::xz(buffered(), None)?)),
            Format::Tar(TarCompression::None) => Self::Tar(Box::new(TarWriter::plain(buffered()))),
            Format::Tar(TarCompression::Zstd) => return Err(ArchiveError::EditNotSupported),
            Format::SevenZip => Self::SevenZip(Box::new(SevenZipWriter::new(
                output,
                None,
                Packing::new(cancel),
                None,
            )?)),
        })
    }

    /// Has a TAR's next entries owned by `owner`; nothing for the others.
    fn set_owner(&mut self, owner: Option<TarOwner>) {
        if let Self::Tar(writer) = self {
            writer.set_owner(owner);
        }
    }

    /// Adds the folder `name`.
    fn folder(&mut self, name: &str, modified: u64, mode: u32) -> Result<(), ArchiveError> {
        match self {
            Self::Zip(writer) => writer.add_folder(name, DosTime::from_unix_seconds(Some(modified)), mode),
            Self::Tar(writer) => writer.add_folder(name, modified, mode),
            Self::SevenZip(writer) => {
                writer.add_folder(name, (modified, mode));
                Ok(())
            }
        }
    }

    /// Adds the file `name` with the `size` bytes `content` holds.
    fn file(
        &mut self,
        name: &str,
        (modified, mode, size): (u64, u32, u64),
        content: &mut dyn Read,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), ArchiveError> {
        match self {
            Self::Zip(writer) => writer.add_file(
                name,
                (DosTime::from_unix_seconds(Some(modified)), mode),
                size,
                content,
                cancel,
                progress,
            ),
            Self::Tar(writer) => writer.add_file(name, (modified, mode), size, content, cancel, progress),
            Self::SevenZip(writer) => {
                let read = Cell::new(0);
                let mut content = CountedReader { content, read: &read };
                writer.add_file(name, (modified, mode), &mut content, cancel, &mut || {
                    progress(read.get());
                })
            }
        }
    }

    /// Ends the archive and flushes it into the staging file.
    fn finish(self) -> Result<(), ArchiveError> {
        match self {
            Self::Zip(writer) => writer.finish()?.flush()?,
            Self::Tar(writer) => writer.finish()?.flush()?,
            Self::SevenZip(writer) => writer.finish(&mut || {})?,
        }
        Ok(())
    }
}

/// Counts the bytes read through it.
struct CountedReader<'a> {
    content: &'a mut dyn Read,
    read: &'a Cell<u64>,
}

impl Read for CountedReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.content.read(buffer)?;
        self.read.set(self.read.get() + count as u64);
        Ok(count)
    }
}

/// Writes the member at `index` into `sink` as `name`: a ZIP's as it is
/// stored, a TAR's or 7z's decompressed and written again.
fn keep_member(
    archive: &mut OpenedArchive,
    sink: &mut Sink,
    (index, member, name): (usize, &ZipMember, &str),
    cancel: &Cancellation,
    progress: &mut dyn FnMut(u64),
) -> Result<(), ArchiveError> {
    if let (OpenedArchive::Zip(zip), Sink::Zip(writer)) = (&mut *archive, &mut *sink) {
        let (date, time) = member.modified.fields();
        let method = member.method.number().unwrap_or(0);
        let raw = RawMember {
            name: name.to_owned(),
            flags: member.flags,
            method,
            version_needed: match member.method {
                CompressionMethod::Bzip2 => BZIP2_VERSION,
                CompressionMethod::Lzma => LZMA_VERSION,
                _ => 0,
            },
            modified: DosTime { date, time },
            crc: member.crc32,
            compressed_size: member.compressed_size,
            size: member.size,
            external_attributes: member.external_attributes,
            version_made_by: member.version_made_by,
        };
        let (details, local_extra) = zip.details(index, name != member.name)?;
        let copy = MemberCopy { details, local_extra };
        let mut data = zip.open_raw(index)?;
        return writer.add_raw(&raw, copy, &mut data, cancel, progress);
    }
    if let OpenedArchive::Tar(tar) = &*archive {
        sink.set_owner(tar.owner(index).cloned());
        if let Sink::Tar(writer) = &mut *sink {
            writer.set_records(tar.other_records(index));
        }
    }
    let modified = exact_modified(archive, index, member);
    let recorded = (member.external_attributes >> 16) & 0o7777;
    if member.is_directory() {
        let mode = if recorded == 0 { FOLDER_MODE } else { recorded };
        return sink.folder(name, modified, mode);
    }
    let mode = if recorded == 0 { FILE_MODE } else { recorded };
    let link_target = archive
        .link_targets()
        .and_then(|targets| targets.get(&index))
        .cloned();
    if let (Some(target), Sink::Tar(writer)) = (link_target, &mut *sink) {
        return writer.add_link(name, &target, modified, mode);
    }
    let mut data = archive.open_member(index, None)?;
    let mut content = MemberRead {
        data: &mut data,
        failure: None,
    };
    let written = sink.file(
        name,
        (modified, mode, member.size),
        &mut content,
        cancel,
        progress,
    );
    match (written, content.failure) {
        (Err(_), Some(failure)) => Err(failure),
        (written, _) => written,
    }
}

/// The member's modification time, exactly as a TAR or 7z records it.
fn exact_modified(archive: &OpenedArchive, index: usize, member: &ZipMember) -> u64 {
    match archive {
        OpenedArchive::Tar(tar) => tar.modified_seconds(index),
        OpenedArchive::SevenZip(seven_zip) => seven_zip.modified_seconds(index).unwrap_or(0),
        OpenedArchive::Zip(_) | OpenedArchive::Rar(_) | OpenedArchive::Iso(_) => {
            member.modified.to_unix_seconds().unwrap_or(0)
        }
    }
}

/// Adds an item from outside the archive with the permissions `mode`;
/// those of a new item without any.
fn add_external(
    sink: &mut Sink,
    (entry, mode): (&PlannedEntry, Option<u32>),
    cancel: &Cancellation,
    progress: &mut dyn FnMut(u64),
) -> Result<(), ArchiveError> {
    let modified = entry.modified.unwrap_or(0);
    match &entry.source {
        None => sink.folder(&entry.name, modified, mode.unwrap_or(FOLDER_MODE))?,
        Some(source) => {
            let mut content = open_source(source, cancel)?;
            sink.file(
                &entry.name,
                (modified, mode.unwrap_or(FILE_MODE), entry.size),
                &mut content,
                cancel,
                progress,
            )?;
        }
    }
    Ok(())
}

/// A member's data as a reader, keeping the archive's own error.
struct MemberRead<'a, 'b> {
    data: &'a mut MemberData<'b>,
    failure: Option<ArchiveError>,
}

impl Read for MemberRead<'_, '_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.data.read_chunk(buffer).map_err(|error| {
            let message = error.to_string();
            self.failure = Some(error);
            io::Error::other(message)
        })
    }
}

/// The staging file the new archive is written into.
struct Staging {
    path: PathBuf,
    /// The device and inode of the file this edit created.
    identity: (u64, u64),
}

impl Staging {
    /// Creates a new private staging file in `folder`, never over an
    /// existing item.
    fn create(folder: &Path, cancel: &Cancellation) -> Result<(Self, gio::FileOutputStream), ArchiveError> {
        let digits = random_hex(NAME_BYTES).map_err(|error| {
            TransferError::failed(crate::i18n::format_message(
                "Could not reserve a private staging name. {error}",
                &[("error", &error.to_string())],
            ))
        })?;
        let path = folder.join(format!("{STAGING_PREFIX}{digits}{STAGING_SUFFIX}"));
        let output = gio::File::for_path(&path)
            .create(gio::FileCreateFlags::PRIVATE, Some(cancel.cancellable()))
            .map_err(|error| ArchiveError::from(error).unless_cancelled(cancel))?;
        // Without its identity the file could not be told apart from
        // another later, so the edit stops before writing anything.
        let Some(identity) = identity_at(&path) else {
            drop(output);
            let _ = std::fs::remove_file(&path);
            return Err(ArchiveError::ArchiveChangedDuringEdit);
        };
        Ok((Self { path, identity }, output))
    }

    /// The staging file, opened without following a link, while it is
    /// still the file this edit created.
    fn open_own(&self) -> Result<File, ArchiveError> {
        let file = OpenOptions::new()
            .read(true)
            .kernel_flags(OFlags::NOFOLLOW | OFlags::NONBLOCK)
            .open(&self.path)?;
        let metadata = file.metadata()?;
        if (metadata.dev(), metadata.ino()) != self.identity {
            return Err(ArchiveError::ArchiveChangedDuringEdit);
        }
        Ok(file)
    }

    /// Gives the finished staging file the mode `mode` and writes it to the
    /// disk.
    fn finish(&self, mode: u32) -> Result<(), ArchiveError> {
        let file = self.open_own()?;
        create::set_archive_mode(&file, mode)?;
        file.sync_all()?;
        Ok(())
    }

    /// Removes the staging file after `cause` stopped the edit, and
    /// returns the error to report: `cause`, or
    /// [`ArchiveError::ArchiveLeftBehind`] when it could not be removed.
    fn discard(&self, cause: ArchiveError) -> ArchiveError {
        match std::fs::symlink_metadata(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return cause,
            Ok(metadata) if (metadata.dev(), metadata.ino()) != self.identity => return cause,
            _ => {}
        }
        match std::fs::remove_file(&self.path) {
            Ok(()) => cause,
            Err(error) if error.kind() == io::ErrorKind::NotFound => cause,
            Err(error) => ArchiveError::ArchiveLeftBehind {
                cause: Box::new(cause),
                staging_uri: file_uri(&self.path),
                cleanup: error.into(),
            },
        }
    }
}

/// Waits until no other running copy of the app replaces an archive in the
/// folder of `path`, and has the others wait until the returned folder is
/// dropped. `None` where a folder cannot be locked, or not in time: the
/// archive is then replaced as before, as a lock is only between copies of
/// the app. A Cancel ends the wait at once.
fn take_turn(path: &Path, cancel: &Cancellation) -> Option<File> {
    let folder = File::open(path.parent()?).ok()?;
    let end = Instant::now() + TURN_LIMIT;
    loop {
        match flock(&folder, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Some(folder),
            Err(rustix::io::Errno::WOULDBLOCK | rustix::io::Errno::INTR)
                if Instant::now() < end && !cancel.is_cancelled() =>
            {
                std::thread::sleep(TURN_POLL);
            }
            Err(_) => return None,
        }
    }
}

/// Replaces the archive at `path` with the finished staging file, only
/// while it is still the file `original` describes. Returns where the
/// previous archive remains when it could not be removed. A Cancel until
/// then, also while another copy of the app has its turn, keeps the archive.
fn publish(
    staging: &Staging,
    path: &Path,
    original: Fingerprint,
    cancel: &Cancellation,
) -> Result<Option<String>, ArchiveError> {
    let _turn = take_turn(path, cancel);
    if let Err(error) = cancel.check() {
        return Err(staging.discard(error.into()));
    }
    match renameat_with(CWD, &staging.path, CWD, path, RenameFlags::EXCHANGE) {
        Ok(()) => {
            // The staging name now holds what was under the archive's name.
            let previous = std::fs::symlink_metadata(&staging.path)
                .ok()
                .filter(|metadata| metadata.file_type().is_file())
                .map(|metadata| Fingerprint::of(&metadata));
            let is_previous_original = previous.is_some_and(|previous| previous.is_same(&original));
            let is_new_archive = identity_at(path) == Some(staging.identity);
            if !is_previous_original || !is_new_archive {
                // Another program's change goes back under its name.
                if let Err(error) = renameat_with(CWD, &staging.path, CWD, path, RenameFlags::EXCHANGE) {
                    return Err(ArchiveError::ArchiveLeftBehind {
                        cause: Box::new(ArchiveError::ArchiveChangedDuringEdit),
                        staging_uri: file_uri(&staging.path),
                        cleanup: io::Error::from(error).into(),
                    });
                }
                return Err(staging.discard(ArchiveError::ArchiveChangedDuringEdit));
            }
            match std::fs::remove_file(&staging.path) {
                Ok(()) => Ok(None),
                Err(_) => Ok(Some(file_uri(&staging.path))),
            }
        }
        // A file system that cannot exchange names: the archive is checked
        // just before the rename replaces it.
        Err(error) if is_unsupported(error) => {
            let current = Fingerprint::at(path);
            let is_ours = identity_at(&staging.path) == Some(staging.identity);
            if !is_ours || !current.is_ok_and(|current| current.is_same(&original)) {
                return Err(staging.discard(ArchiveError::ArchiveChangedDuringEdit));
            }
            std::fs::rename(&staging.path, path).map_err(|error| staging.discard(error.into()))?;
            Ok(None)
        }
        Err(error) => Err(staging.discard(io::Error::from(error).into())),
    }
}

/// The device and inode of the item at `path`, never following a link.
fn identity_at(path: &Path) -> Option<(u64, u64)> {
    std::fs::symlink_metadata(path)
        .ok()
        .map(|metadata| (metadata.dev(), metadata.ino()))
}

/// Whether a rename failed only because the file system cannot exchange.
fn is_unsupported(error: rustix::io::Errno) -> bool {
    use rustix::io::Errno;
    error == Errno::INVAL || error == Errno::NOSYS || error == Errno::OPNOTSUPP
}

/// Writes the folder's new entries to the disk, as far as it can.
fn sync_folder(folder: &Path) {
    if let Ok(folder) = File::open(folder) {
        // The archive is already replaced; a folder that cannot be synced
        // is written out by the system later.
        let _ = folder.sync_all();
    }
}

/// Seconds since the Unix epoch, for new folders.
fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests;
