// SPDX-License-Identifier: AGPL-3.0-only
//! Compressing items into a new ZIP (ARC-023).
//!
//! New in the native app, from the Dolphin baseline and Explorer's
//! "Compress to ZIP file"; the Python app could only extract. The safety
//! rules mirror the extractor's:
//!
//! - The new ZIP never replaces anything: a taken name stops before
//!   anything is written, and the file is created only where no item has
//!   the name, so one another program created meanwhile keeps it.
//! - In a local folder it is created under its final name at once and
//!   grows there, as Explorer writes it; a failure or cancellation removes
//!   it, but only while the name still leads to the file it created (its
//!   device and inode), so another program's item is never removed.
//! - On shares and devices, whose items have no identity to check, it is
//!   written under a hidden, random staging name instead, removed on any
//!   failure or cancellation and published by a rename that never
//!   replaces anything ([`Node::publish`]).
//! - Progress is reported in bytes, files and the file's name, as a copy
//!   reports it, so the progress window moves through one large file.
//! - A link is stored as what it points to, under the link's name, as
//!   Windows' Compressed (zipped) Folder stores it and its Create archive
//!   dialog does with "Retain symbolic links" clear. A link that would
//!   put a folder into itself, a dangling link, a link on a share and a
//!   special file (FIFO, socket, device) cannot be stored: each is left
//!   out and named in [`CreatedArchive::left_out`], so the app can say
//!   what the archive lacks. Special files are never opened, and sources
//!   are only read.
//! - The write guard is asked about the destination folder and the new
//!   ZIP, so nothing is written into a previous version (PROP-024).
//!
//! A name ending in `.tar.xz` gives an XZ-compressed TAR instead of a ZIP,
//! with the same rules (Dolphin's "Compress to…" formats), and one ending
//! in `.7z` a 7z archive, as Windows 11's Compress to › 7z File writes.
//!
//! | Module | Responsibility |
//! |---|---|
//! | `chunks` | Compressing the parts of an archive on several processors |
//! | `report` | How far the compression is, file by file |
//! | `shares` | The shares and drives mounted in the selection, asked before they are entered |
//! | `zip_writer` | The ZIP format: headers, deflated data, the central directory |
//! | `tar_writer` | The `.tar.xz` format: ustar headers in an XZ stream |
//! | `seven_zip_aes` | The AES-256 encryption of a `.7z` with a password |
//! | `seven_zip_writer` | The `.7z` format: LZMA2 streams and the 7z headers |

pub(super) mod chunks;
mod report;
mod seven_zip_aes;
pub(super) mod seven_zip_writer;
mod shares;
pub(super) mod tar_writer;
pub(super) mod zip_writer;

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{File, OpenOptions, Permissions};
use std::io::{self, BufWriter, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use gio::prelude::*;
use rustix::fs::OFlags;
use rustix::io::Errno;

use super::progress::JobProgress;
use super::tar::TarCompression;
use super::worker::on_worker;
use super::{ArchiveError, ArchivePassword};
use crate::gio_node::GioNode;
use crate::location::{is_smb_server, normalise_item, validate_name};
use crate::private_storage::KernelOpenFlags;
use crate::random::{random_hex, NAME_BYTES};
use crate::transfer::{
    already_removed, stores_unix_modes, Cancellation, FailedItem, FailureAnswer, FailureQuestion,
    ItemIdentity, Node, NodeKind, Progress, ProgressScope, StagedName, TransferError, WriteGuard,
};
use chunks::Packing;
use report::Reporter;
use seven_zip_writer::SevenZipWriter;
pub(super) use shares::MountedShares;
use tar_writer::TarWriter;
use zip_writer::{DosTime, ParallelZipWriter, ZipWriter};

/// The endings that ask for a TAR instead of a ZIP: compressed with XZ,
/// gzip or bzip2 (the Create archive dialog's methods), or plain, as
/// Compress to › TAR File writes it.
const TAR_XZ_ENDING: &str = ".tar.xz";
const TAR_GZ_ENDINGS: [&str; 2] = [".tar.gz", ".tgz"];
const TAR_BZ2_ENDINGS: [&str; 2] = [".tar.bz2", ".tbz2"];
const TAR_ENDING: &str = ".tar";
/// The ending that asks for a 7z archive.
const SEVEN_ZIP_ENDING: &str = ".7z";

/// Staging files are `.openxplorer-compress-<32 hex digits>.part`.
const STAGING_PREFIX: &str = ".openxplorer-compress-";
const STAGING_SUFFIX: &str = ".part";

/// The bytes gathered for one write into the new archive.
const OUTPUT_BUFFER_BYTES: usize = 256 * 1024;
/// The fewest bytes to compress worth starting several workers for.
const MIN_PARALLEL_BYTES: u64 = 4 * 1024 * 1024;

/// What a walk reads about each item.
const WALK_ATTRIBUTES: &str = "standard::name,standard::type,standard::size,time::modified,unix::mode,\
                               id::filesystem";

/// What to compress, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressionRequest {
    /// The items to put in the ZIP, each at its top.
    pub uris: Vec<String>,
    /// The folder the new ZIP goes in.
    pub destination_uri: String,
    /// The new ZIP's name; nothing may have it yet.
    pub archive_name: String,
}

/// A finished compression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedArchive {
    /// The new ZIP.
    pub uri: String,
    /// Its name.
    pub name: String,
    /// The files and folders it holds.
    pub item_count: usize,
    /// What the archive could not hold, by its path inside the archive.
    pub left_out: Vec<LeftOutItem>,
}

/// An item inside the selection that a new archive does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOutItem {
    /// Its path as the archive would have named it: `Special/pipe.txt`.
    pub name: String,
    /// Why it is not there.
    pub reason: LeftOutReason,
}

/// Why an item is not in a new archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeftOutReason {
    /// A FIFO, socket or device, which holds no data to store.
    SpecialFile,
    /// A link whose target is missing, or links that lead to each other.
    TargetMissing,
    /// A link to a folder that holds it, which would repeat without end.
    Loop,
    /// A link on a share or device, where its target cannot be resolved.
    RemoteLink,
    /// A name that is not valid text, which an archive cannot hold.
    UnreadableName,
    /// A share or drive that does not answer or is gone, or a link that
    /// leads there, which the user skipped.
    NotAvailable,
}

/// One entry of the new ZIP.
#[derive(Debug, Clone)]
pub(super) struct PlannedEntry {
    /// The item to read; `None` for a folder.
    pub(super) source: Option<gio::File>,
    /// The entry's name: `Photos/`, `Photos/a.jpg`.
    pub(super) name: String,
    /// When the item was last modified, in seconds since the Unix epoch.
    pub(super) modified: Option<u64>,
    /// The file's size, for progress.
    pub(super) size: u64,
    /// The item's `rwx` bits, where the system names any.
    pub(super) mode: Option<u32>,
    /// True when `mode` is the item's own, and not one the system makes up
    /// for a drive or share that stores none.
    pub(super) is_own_mode: bool,
}

impl PlannedEntry {
    /// The `rwx` bits a ZIP records for the item: `None` for one that has
    /// none of its own, so nothing is said of it that is not true.
    pub(super) fn own_mode(&self) -> Option<u32> {
        self.mode.filter(|_| self.is_own_mode)
    }
}

/// Everything a compression will write.
#[derive(Debug, Default)]
pub(super) struct CompressionPlan {
    pub(super) entries: Vec<PlannedEntry>,
    pub(super) left_out: Vec<LeftOutItem>,
    pub(super) total_bytes: u64,
    /// Whether each file system met so far stores Unix permissions, by
    /// GIO's `id::filesystem`.
    stores_modes: HashMap<String, bool>,
}

/// The rights on an archive that `items` withhold from group and others,
/// each by its permissions and whether it is a folder: a class that may not
/// read one of them may do nothing with the archive, which holds it. What is
/// in a folder can be read only by those who may also enter it. An item
/// without permissions of its own withholds nothing.
pub(super) fn withheld_by(items: impl Iterator<Item = (Option<u32>, bool)>) -> u32 {
    items.fold(0, |withheld, (mode, is_folder)| {
        let Some(mode) = mode else {
            return withheld;
        };
        let reading = if is_folder { 0o5 } else { 0o4 };
        let classes = [3, 0].into_iter();
        let unable = classes.filter(|class| (mode >> class) & reading != reading);
        unable.fold(withheld, |withheld, class| withheld | (0o7 << class))
    })
}

impl CompressionPlan {
    /// The rights the new archive withholds ([`withheld_by`]).
    fn withheld(&self) -> u32 {
        let entries = self.entries.iter();
        withheld_by(entries.map(|entry| (entry.own_mode(), entry.source.is_none())))
    }

    /// The files to compress, for the items remaining; folders are not
    /// counted, as a copy counts only files.
    fn file_count(&self) -> u64 {
        let files = self.entries.iter().filter(|entry| entry.source.is_some()).count();
        u64::try_from(files).unwrap_or(u64::MAX)
    }
}

/// The checked destination of a compression.
struct Destination {
    /// The folder the new ZIP goes in.
    folder: Box<dyn Node>,
    /// The new ZIP, which does not exist yet.
    archive: Box<dyn Node>,
}

/// Compresses items into new ZIP archives.
pub struct ZipCompressor {
    /// Receives progress on the worker thread.
    emit: Box<dyn FnMut(Progress) + Send>,
    write_guard: Option<Box<WriteGuard>>,
    /// Asks about a share in the selection that does not answer.
    question: Option<Box<FailureQuestion>>,
    /// The compression level, 1 (faster) to 9 (smaller); each format's
    /// default without one.
    level: Option<u32>,
    /// Encrypts a ZIP or 7z with this password: `WinZip` AES-256 in a ZIP,
    /// 7-Zip's AES-256 in a 7z. A TAR cannot hold one.
    password: Option<ArchivePassword>,
}

impl fmt::Debug for ZipCompressor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ZipCompressor")
            .field("has_write_guard", &self.write_guard.is_some())
            .field("has_password", &self.password.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for ZipCompressor {
    fn default() -> Self {
        Self::new()
    }
}

impl ZipCompressor {
    /// A compressor without progress reports or a write guard.
    pub fn new() -> Self {
        Self {
            emit: Box::new(|_| {}),
            write_guard: None,
            question: None,
            level: None,
            password: None,
        }
    }

    /// Protects the new archive with `password`: a ZIP or 7z is encrypted
    /// with AES-256, which 7-Zip, `WinRAR`, Ark and `HatchZip` open with the
    /// password; its names stay readable. An empty password protects
    /// nothing and is ignored. A TAR cannot be encrypted: compressing one
    /// with a password fails with [`ArchiveError::PasswordNotSupported`]
    /// before anything is written.
    #[must_use]
    pub fn with_password(mut self, password: ArchivePassword) -> Self {
        self.password = (!password.is_empty()).then_some(password);
        self
    }

    /// Compresses at `level`, 1 (faster) to 9 (smaller), as the Create
    /// archive dialog's Compression level slider asks; a plain TAR is not
    /// compressed at all.
    #[must_use]
    pub fn with_level(mut self, level: u32) -> Self {
        self.level = Some(level.clamp(1, 9));
        self
    }

    /// Receives progress; it is called on the thread the compression runs
    /// on.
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

    /// Asks what to do about a share or drive in the selection that does
    /// not answer or is gone: try it again, leave it out of the archive, or
    /// cancel. It runs on the thread the compression runs on and blocks it
    /// until it answers. Without it the compression fails.
    #[must_use]
    pub fn with_failure_question(
        mut self,
        question: impl FnMut(&FailedItem) -> FailureAnswer + Send + 'static,
    ) -> Self {
        self.question = Some(Box::new(question));
        self
    }

    /// Compresses the request's items into a new ZIP. Blocking; see
    /// [`Self::compress_in_background`].
    ///
    /// # Errors
    ///
    /// [`ArchiveError::NotARealFolder`] for a destination that is not a
    /// folder, [`ArchiveError::ArchiveExists`] for a taken name,
    /// [`ArchiveError::NothingToCompress`],
    /// [`ArchiveError::DuplicateSelectedNames`],
    /// [`ArchiveError::TooLargeToCompress`], the write guard's refusal,
    /// the errors of reading the items or writing the ZIP, or
    /// [`ArchiveError::Cancelled`]. Nothing is left behind on failure,
    /// except a staging file that could not be removed, which
    /// [`ArchiveError::ArchiveLeftBehind`] reports.
    pub fn compress(
        &mut self,
        request: &CompressionRequest,
        cancel: &Cancellation,
    ) -> Result<CreatedArchive, ArchiveError> {
        let destination_uri = normalise_item(&request.destination_uri)?;
        let name = validate_name(&request.archive_name)?.to_owned();
        if self.password.is_some() && ArchiveFormat::for_name(&name).is_tar() {
            return Err(ArchiveError::PasswordNotSupported);
        }
        let destination = self.prepare_destination(&destination_uri, &name, cancel)?;
        self.report(
            crate::i18n::format_message("Preparing {name}…", &[("name", &name)]),
            0.0,
        );
        let mut shares = MountedShares::new(self.question.as_deref_mut(), &mut *self.emit);
        let mut plan = plan(&request.uris, &mut shares, cancel)?;
        if is_local(destination.archive.as_ref()) {
            self.compress_in_place(&plan, destination.archive.as_ref(), &name, cancel)?;
        } else {
            self.compress_staged(&plan, &destination, &name, cancel)?;
        }
        let finished = JobProgress {
            files_total: plan.file_count(),
            ..JobProgress::default()
        };
        (self.emit)(finished.finished_report(crate::i18n::format_message(
            "Compressed {name}",
            &[("name", &name)],
        )));
        Ok(CreatedArchive {
            uri: destination.archive.uri(),
            name,
            item_count: plan.entries.len(),
            left_out: std::mem::take(&mut plan.left_out),
        })
    }

    /// Writes the new archive under its final name, as Explorer does: it
    /// is created there at once, never over an existing item, and grows
    /// until it is finished. A failure or cancellation removes it again,
    /// unless another item has taken its name meanwhile, which is left
    /// alone. Only for local folders, where the created file's identity
    /// confirms that the name still leads to it before it is removed.
    fn compress_in_place(
        &mut self,
        plan: &CompressionPlan,
        archive: &dyn Node,
        name: &str,
        cancel: &Cancellation,
    ) -> Result<(), ArchiveError> {
        // Safety rule ARC-023: created new, so an item another program
        // created under the name since the check keeps it. Nobody else reads
        // the archive while it is written.
        let output = match gio::File::for_uri(&archive.uri())
            .create(gio::FileCreateFlags::PRIVATE, Some(cancel.cancellable()))
        {
            Ok(output) => output,
            Err(error) if error.matches(gio::IOErrorEnum::Exists) => return Err(ArchiveError::ArchiveExists),
            Err(error) => return Err(ArchiveError::from(error).unless_cancelled(cancel)),
        };
        let created = created_identity(&output);
        let written = self
            .write_archive(plan, &output, ArchiveFormat::for_name(name), cancel)
            .and_then(|()| give_mode(archive, created, plan.withheld()));
        if let Err(error) = written {
            return Err(discard_created(archive, created, error.unless_cancelled(cancel)));
        }
        still_named(archive, created)
    }

    /// Writes the new archive under a hidden, random staging name and
    /// publishes it by a rename that never replaces anything. For shares
    /// and devices, whose items have no identity to check before a partial
    /// archive under its final name is removed.
    fn compress_staged(
        &mut self,
        plan: &CompressionPlan,
        destination: &Destination,
        name: &str,
        cancel: &Cancellation,
    ) -> Result<(), ArchiveError> {
        let stage_name = staging_name()?;
        // An error names the new archive, never its staging.
        let staged = StagedName::new(&stage_name, &[], name);
        let staging = destination.folder.child(OsStr::new(&stage_name));
        // A server does not say what mode it would have given the file, so an
        // archive that holds private items stays the user's alone there.
        let flags = if plan.withheld() == 0 {
            gio::FileCreateFlags::NONE
        } else {
            gio::FileCreateFlags::PRIVATE
        };
        let written = gio::File::for_uri(&staging.uri())
            .create(flags, Some(cancel.cancellable()))
            .map_err(ArchiveError::from)
            .and_then(|output| self.write_archive(plan, &output, ArchiveFormat::for_name(name), cancel));
        if let Err(error) = written {
            return Err(discard(
                staging.as_ref(),
                error.naming(&staged).unless_cancelled(cancel),
            ));
        }
        // Safety rule ARC-023: the rename never replaces an item another
        // program created under the name meanwhile.
        if let Err(error) = staging.publish(destination.archive.as_ref(), Some(cancel)) {
            let cause = match error {
                TransferError::Exists(_) => ArchiveError::ArchiveExists,
                other => ArchiveError::from(other).naming(&staged).unless_cancelled(cancel),
            };
            return Err(discard(staging.as_ref(), cause));
        }
        Ok(())
    }

    /// [`Self::compress`] on a GIO worker thread, for the main loop to
    /// await.
    ///
    /// # Errors
    ///
    /// See [`Self::compress`].
    pub async fn compress_in_background(
        mut self,
        request: CompressionRequest,
        cancel: Cancellation,
    ) -> Result<CreatedArchive, ArchiveError> {
        on_worker(move || self.compress(&request, &cancel)).await
    }

    /// Checks the destination folder and the new name before anything is
    /// read or written.
    fn prepare_destination(
        &self,
        destination_uri: &str,
        name: &str,
        cancel: &Cancellation,
    ) -> Result<Destination, ArchiveError> {
        self.check_writable(destination_uri)?;
        let folder: Box<dyn Node> = Box::new(GioNode::new(destination_uri));
        let is_folder = folder.info(Some(cancel))?.kind == NodeKind::Directory;
        if is_smb_server(destination_uri) || !is_folder {
            return Err(ArchiveError::NotARealFolder);
        }
        let archive = folder.child(OsStr::new(name));
        self.check_writable(&archive.uri())?;
        // Safety rule ARC-023: an existing item, even a dangling link,
        // keeps its name.
        if archive.exists(Some(cancel)) {
            return Err(ArchiveError::ArchiveExists);
        }
        Ok(Destination { folder, archive })
    }

    /// Writes every planned entry into `output`, a new file, in `format`.
    fn write_archive(
        &mut self,
        plan: &CompressionPlan,
        output: &gio::FileOutputStream,
        format: ArchiveFormat,
        cancel: &Cancellation,
    ) -> Result<(), ArchiveError> {
        let stream = BufWriter::with_capacity(
            OUTPUT_BUFFER_BYTES,
            output.clone().upcast::<gio::OutputStream>().into_write(),
        );
        let packing = Packing::new(cancel);
        // Small jobs are done before the workers have started.
        let parallel = plan.total_bytes >= MIN_PARALLEL_BYTES;
        let mut writer = match format {
            ArchiveFormat::SevenZip => EntryWriter::SevenZip(Box::new(SevenZipWriter::new(
                output,
                self.level,
                packing.clone(),
                self.password.as_ref(),
            )?)),
            ArchiveFormat::Zip => {
                let mut writer = ZipWriter::new(stream);
                if let Some(level) = self.level {
                    writer = writer.with_level(level);
                }
                if let Some(password) = &self.password {
                    writer = writer.with_password(password.clone());
                }
                if parallel {
                    EntryWriter::ParallelZip(Box::new(ParallelZipWriter::new(writer, packing.clone())))
                } else {
                    EntryWriter::Zip(writer)
                }
            }
            ArchiveFormat::Tar => EntryWriter::Tar(Box::new(TarWriter::plain(stream))),
            ArchiveFormat::TarGz | ArchiveFormat::TarBz2 | ArchiveFormat::TarXz if parallel => {
                let compression = match format {
                    ArchiveFormat::TarGz => TarCompression::Gzip,
                    ArchiveFormat::TarBz2 => TarCompression::Bzip2,
                    _ => TarCompression::Xz,
                };
                let writer = TarWriter::parallel(stream, compression, self.level, packing.clone())?;
                EntryWriter::Tar(Box::new(writer))
            }
            ArchiveFormat::TarXz => EntryWriter::Tar(Box::new(TarWriter::xz(stream, self.level)?)),
            ArchiveFormat::TarGz => EntryWriter::Tar(Box::new(TarWriter::gzip(stream, self.level))),
            ArchiveFormat::TarBz2 => EntryWriter::Tar(Box::new(TarWriter::bzip2(stream, self.level))),
        };
        let counts_workers = match format {
            ArchiveFormat::SevenZip => true,
            ArchiveFormat::Tar => false,
            _ => parallel,
        };
        let mut reporter = Reporter::new(
            &mut *self.emit,
            (plan.total_bytes, plan.file_count()),
            counts_workers.then_some(packing),
        );
        for (index, entry) in plan.entries.iter().enumerate() {
            cancel.check()?;
            let label = crate::i18n::format_message(
                "Compressing {name} ({number}/{count})",
                &[
                    ("name", &entry.name),
                    ("number", &(index + 1).to_string()),
                    ("count", &plan.entries.len().to_string()),
                ],
            );
            let Some(source) = &entry.source else {
                reporter.folder(label);
                writer.add_folder(entry)?;
                continue;
            };
            reporter.start_file(label, &entry.name, entry.size);
            let mut content = open_source(source, cancel)?;
            writer.add_file(entry, &mut content, cancel, &mut |read| reporter.read(read))?;
            reporter.end_file();
        }
        writer.finish(&mut || reporter.read(0))?;
        reporter.finish();
        // Closed without the cancellable, so the file is flushed and
        // released however the compression ends.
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

/// Opens a planned source, which may have changed since the tree was read.
pub(super) fn open_source(source: &gio::File, cancel: &Cancellation) -> Result<Box<dyn Read>, ArchiveError> {
    cancel.check()?;
    if source.uri_scheme().as_deref() == Some("file") {
        if let Some(path) = source.path() {
            // Check the opened file itself: a replacement link must not be
            // followed, and a replacement FIFO must not wait for a writer.
            let file = OpenOptions::new()
                .read(true)
                .kernel_flags(OFlags::NOFOLLOW | OFlags::NONBLOCK)
                .open(path)?;
            if !file.metadata()?.is_file() {
                return Err(ArchiveError::SourceChanged);
            }
            return Ok(Box::new(file));
        }
    }
    // GIO has no atomic no-follow read for remote backends. Refresh its
    // metadata before opening, without claiming protection against a
    // server changing the item between these calls.
    let info = source.query_info(
        "standard::type",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel.cancellable()),
    )?;
    if info.file_type() != gio::FileType::Regular {
        return Err(ArchiveError::SourceChanged);
    }
    let stream = source.read(Some(cancel.cancellable()))?;
    Ok(Box::new(stream.upcast::<gio::InputStream>().into_read()))
}

/// `done` of `total`, between 0 and 1.
#[expect(clippy::cast_precision_loss, reason = "a progress bar needs no exact bytes")]
pub(super) fn fraction(done: u64, total: u64) -> f64 {
    if total == 0 {
        return 0.0;
    }
    done as f64 / total as f64
}

/// Every entry the items at `uris` give, folders before their contents.
/// `shares` is asked before anything mounted in them is entered.
pub(super) fn plan(
    uris: &[String],
    shares: &mut MountedShares,
    cancel: &Cancellation,
) -> Result<CompressionPlan, ArchiveError> {
    let mut plan = CompressionPlan::default();
    shares.look_up(uris, cancel)?;
    let mut top_names: Vec<String> = Vec::new();
    for uri in uris {
        let file = gio::File::for_uri(&normalise_item(uri)?);
        let Some(name) = file.basename().and_then(|name| name.to_str().map(str::to_owned)) else {
            let shown = file.basename().map(|name| name.to_string_lossy().into_owned());
            plan.leave_out(shown.unwrap_or_default(), LeftOutReason::UnreadableName);
            continue;
        };
        if top_names.contains(&name) {
            return Err(ArchiveError::DuplicateSelectedNames);
        }
        top_names.push(name.clone());
        // The folder that holds the selection counts as walked, so a
        // selected link to it or above it is a loop too.
        let mut walked: Vec<PathBuf> = file
            .parent()
            .and_then(|parent| parent.path())
            .and_then(|parent| parent.canonicalize().ok())
            .into_iter()
            .collect();
        add_item(&mut plan, &file, name, &mut walked, shares, cancel)?;
    }
    if plan.entries.is_empty() {
        return Err(ArchiveError::NothingToCompress);
    }
    plan.left_out
        .sort_by(|first, second| first.name.cmp(&second.name));
    Ok(plan)
}

impl CompressionPlan {
    fn leave_out(&mut self, name: String, reason: LeftOutReason) {
        self.left_out.push(LeftOutItem { name, reason });
    }

    /// True when the file system that holds `file` stores Unix permissions,
    /// asked once for each; one that does not say what it is counts as one
    /// that does.
    fn stores_modes(&mut self, file: &gio::File, info: &gio::FileInfo, cancel: &Cancellation) -> bool {
        let ask = || {
            let filesystem = GioNode::new(&file.uri()).filesystem(Some(cancel));
            filesystem.is_none_or(|filesystem| stores_unix_modes(filesystem.kind.as_deref()))
        };
        match info.attribute_string("id::filesystem") {
            Some(id) => *self.stores_modes.entry(id.into()).or_insert_with(ask),
            None => ask(),
        }
    }
}

/// Adds `file`, named `name` in the archive, and everything inside it.
/// `walked` holds the real paths of the local folders being walked, from
/// the selection's folder down, so a link back up is not followed.
fn add_item(
    plan: &mut CompressionPlan,
    file: &gio::File,
    name: String,
    walked: &mut Vec<PathBuf>,
    shares: &mut MountedShares,
    cancel: &Cancellation,
) -> Result<(), ArchiveError> {
    if !shares.may_enter(file, &name, cancel)? {
        plan.leave_out(name, LeftOutReason::NotAvailable);
        return Ok(());
    }
    let info = file.query_info(
        WALK_ATTRIBUTES,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel.cancellable()),
    )?;
    let modified = modified_seconds(&info);
    let mode = info
        .has_attribute("unix::mode")
        .then(|| info.attribute_uint32("unix::mode") & 0o777);
    let mode = (mode, mode.is_some() && plan.stores_modes(file, &info, cancel));
    match info.file_type() {
        gio::FileType::Regular => {
            let size = u64::try_from(info.size()).unwrap_or(0);
            plan.total_bytes += size;
            push_entry(plan, Some(file.clone()), name, (modified, mode), size)
        }
        gio::FileType::Directory => {
            let real = file.path().and_then(|path| path.canonicalize().ok());
            // A folder that holds this one, reached again through a link.
            if let Some(real) = &real {
                if walked.iter().any(|folder| folder.starts_with(real)) {
                    plan.leave_out(name, LeftOutReason::Loop);
                    return Ok(());
                }
            }
            push_entry(plan, None, format!("{name}/"), (modified, mode), 0)?;
            let pushed = real.is_some();
            walked.extend(real);
            let added = add_folder_contents(plan, file, &name, walked, shares, cancel);
            if pushed {
                walked.pop();
            }
            added
        }
        // Stored as what it points to, as Windows stores a link. The real
        // path is read once here; its last part is no link, so the writer's
        // no-follow open refuses one put there since.
        gio::FileType::SymbolicLink => {
            let Some(path) = file.path().filter(|_| file.has_uri_scheme("file")) else {
                plan.leave_out(name, LeftOutReason::RemoteLink);
                return Ok(());
            };
            if !shares.may_follow(&path, &name, cancel)? {
                plan.leave_out(name, LeftOutReason::NotAvailable);
                return Ok(());
            }
            let Ok(target) = path.canonicalize() else {
                plan.leave_out(name, LeftOutReason::TargetMissing);
                return Ok(());
            };
            add_item(plan, &gio::File::for_path(target), name, walked, shares, cancel)
        }
        // Special files are never opened.
        _ => {
            plan.leave_out(name, LeftOutReason::SpecialFile);
            Ok(())
        }
    }
}

/// Adds the items inside the folder `folder`, named `name` in the archive.
fn add_folder_contents(
    plan: &mut CompressionPlan,
    folder: &gio::File,
    name: &str,
    walked: &mut Vec<PathBuf>,
    shares: &mut MountedShares,
    cancel: &Cancellation,
) -> Result<(), ArchiveError> {
    let children = folder.enumerate_children(
        "standard::name",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel.cancellable()),
    )?;
    while let Some(info) = children.next_file(Some(cancel.cancellable()))? {
        cancel.check()?;
        let child = children.child(&info);
        let Some(child_name) = info.name().to_str().map(str::to_owned) else {
            let shown = format!("{name}/{}", info.name().to_string_lossy());
            plan.leave_out(shown, LeftOutReason::UnreadableName);
            continue;
        };
        add_item(
            plan,
            &child,
            format!("{name}/{child_name}"),
            walked,
            shares,
            cancel,
        )?;
    }
    Ok(())
}

/// The most items one compression plans. ZIP64 has no practical limit;
/// this keeps the plan's memory bounded.
const MAX_ENTRIES: usize = 1_000_000;

/// Adds one entry, within [`MAX_ENTRIES`].
fn push_entry(
    plan: &mut CompressionPlan,
    source: Option<gio::File>,
    name: String,
    (modified, (mode, is_own_mode)): (Option<u64>, (Option<u32>, bool)),
    size: u64,
) -> Result<(), ArchiveError> {
    if plan.entries.len() >= MAX_ENTRIES {
        return Err(ArchiveError::TooLargeToCompress);
    }
    plan.entries.push(PlannedEntry {
        source,
        name,
        modified,
        size,
        mode,
        is_own_mode,
    });
    Ok(())
}

/// The format a compression writes.
enum EntryWriter<W: std::io::Write> {
    Zip(ZipWriter<W>),
    ParallelZip(Box<ParallelZipWriter<W>>),
    Tar(Box<TarWriter<W>>),
    /// Writes to the output stream itself, as it seeks.
    SevenZip(Box<SevenZipWriter>),
}

impl<W: std::io::Write> EntryWriter<W> {
    fn add_folder(&mut self, entry: &PlannedEntry) -> Result<(), ArchiveError> {
        match self {
            Self::Zip(writer) => writer.add_folder(
                &entry.name,
                DosTime::from_unix_seconds(entry.modified),
                entry.own_mode().unwrap_or(0o755),
            ),
            Self::Tar(writer) => writer.add_folder(
                &entry.name,
                entry.modified.unwrap_or(0),
                entry.mode.unwrap_or(0o755),
            ),
            Self::ParallelZip(writer) => writer.add_folder(
                &entry.name,
                DosTime::from_unix_seconds(entry.modified),
                entry.own_mode().unwrap_or(0o755),
            ),
            Self::SevenZip(writer) => {
                writer.add_folder(
                    &entry.name,
                    (entry.modified.unwrap_or(0), entry.mode.unwrap_or(0o755)),
                );
                Ok(())
            }
        }
    }

    fn add_file(
        &mut self,
        entry: &PlannedEntry,
        content: &mut dyn std::io::Read,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), ArchiveError> {
        match self {
            Self::Zip(writer) => {
                let modified = DosTime::from_unix_seconds(entry.modified);
                let recorded = (modified, entry.own_mode().unwrap_or(0o644));
                writer.add_file(&entry.name, recorded, entry.size, content, cancel, progress)
            }
            Self::Tar(writer) => writer.add_file(
                &entry.name,
                (entry.modified.unwrap_or(0), entry.mode.unwrap_or(0o644)),
                entry.size,
                content,
                cancel,
                progress,
            ),
            // Both report what their workers took in, not what was read.
            Self::ParallelZip(writer) => {
                let modified = DosTime::from_unix_seconds(entry.modified);
                let recorded = (modified, entry.own_mode().unwrap_or(0o644));
                writer.add_file(&entry.name, recorded, entry.size, content, cancel, &mut || {
                    progress(0);
                })
            }
            Self::SevenZip(writer) => writer.add_file(
                &entry.name,
                (entry.modified.unwrap_or(0), entry.mode.unwrap_or(0o644)),
                content,
                cancel,
                &mut || progress(0),
            ),
        }
    }

    /// Ends the archive and flushes it into its file; `waiting` is called
    /// now and then until every worker is done.
    fn finish(self, waiting: &mut dyn FnMut()) -> Result<(), ArchiveError> {
        match self {
            Self::Zip(writer) => writer.finish()?.flush()?,
            Self::ParallelZip(writer) => writer.finish(waiting)?.flush()?,
            Self::Tar(writer) => writer.finish_waiting(waiting)?.flush()?,
            Self::SevenZip(writer) => writer.finish(waiting)?,
        }
        Ok(())
    }
}

/// The format a new archive is written in, by its name's ending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    SevenZip,
}

impl ArchiveFormat {
    /// A TAR, plain or compressed, which cannot hold a password.
    fn is_tar(self) -> bool {
        matches!(self, Self::Tar | Self::TarGz | Self::TarBz2 | Self::TarXz)
    }

    /// `.tar.xz`, `.tar.gz` or `.tgz`, `.tar.bz2` or `.tbz2`, and `.tar`
    /// (in any case) ask for a TAR, `.7z` for a 7z; anything else is a
    /// ZIP.
    fn for_name(name: &str) -> Self {
        let ends_with = |ending: &str| {
            name.len() >= ending.len()
                && name
                    .get(name.len() - ending.len()..)
                    .is_some_and(|tail| tail.eq_ignore_ascii_case(ending))
        };
        if ends_with(TAR_XZ_ENDING) {
            Self::TarXz
        } else if TAR_GZ_ENDINGS.iter().any(|ending| ends_with(ending)) {
            Self::TarGz
        } else if TAR_BZ2_ENDINGS.iter().any(|ending| ends_with(ending)) {
            Self::TarBz2
        } else if ends_with(TAR_ENDING) {
            Self::Tar
        } else if ends_with(SEVEN_ZIP_ENDING) {
            Self::SevenZip
        } else {
            Self::Zip
        }
    }
}

/// `time::modified`, in seconds since the Unix epoch.
fn modified_seconds(info: &gio::FileInfo) -> Option<u64> {
    info.has_attribute("time::modified")
        .then(|| info.attribute_uint64("time::modified"))
}

/// A new staging name: hidden, random and unpredictable, like the
/// extractor's.
fn staging_name() -> Result<String, ArchiveError> {
    let digits = random_hex(NAME_BYTES).map_err(|error| {
        TransferError::failed(crate::i18n::format_message(
            "Could not reserve a private staging name. {error}",
            &[("error", &error.to_string())],
        ))
    })?;
    Ok(format!("{STAGING_PREFIX}{digits}{STAGING_SUFFIX}"))
}

/// Removes a staging file this compression created. The first error is
/// the one the user needs; the hidden leftover names itself.
/// Removes the staging file after `cause` stopped the compression, and
/// returns the error to report: `cause`, or
/// [`ArchiveError::ArchiveLeftBehind`] with the file's exact location when
/// it could not be removed.
fn discard(staging: &dyn Node, cause: ArchiveError) -> ArchiveError {
    match staging.delete() {
        Ok(()) => cause,
        // A staging file that was never created, or that is confirmed gone,
        // leaves nothing behind.
        Err(cleanup) if already_removed(staging, &cleanup) => cause,
        Err(cleanup) => ArchiveError::ArchiveLeftBehind {
            cause: Box::new(cause),
            staging_uri: staging.uri(),
            cleanup,
        },
    }
}

/// Whether `archive` is in a local folder, where it is written in place.
fn is_local(archive: &dyn Node) -> bool {
    gio::File::for_uri(&archive.uri()).has_uri_scheme("file") && archive.path().is_some()
}

/// The device and inode of the file `output` writes, from the open file
/// itself.
fn created_identity(output: &gio::FileOutputStream) -> Option<ItemIdentity> {
    let info = output
        .query_info("unix::device,unix::inode", gio::Cancellable::NONE)
        .ok()?;
    (info.has_attribute("unix::device") && info.has_attribute("unix::inode")).then(|| ItemIdentity {
        device: u64::from(info.attribute_uint32("unix::device")),
        inode: info.attribute_uint64("unix::inode"),
    })
}

/// Removes the partial archive this compression created under its final
/// name after `cause` stopped it, and returns the error to report:
/// `cause`, or [`ArchiveError::ArchiveLeftBehind`] with its location when
/// it could not be removed. An item that has taken the name since, which
/// is not the file `created` describes, is never removed.
fn discard_created(archive: &dyn Node, created: Option<ItemIdentity>, cause: ArchiveError) -> ArchiveError {
    let Some(created) = created else {
        // Without the file's identity, nothing under the name is known to
        // be ours; it is reported rather than removed.
        return left_behind(archive, cause, unidentified());
    };
    match archive.info(None) {
        Ok(info) if info.identity == Some(created) => {}
        // GIO answers with an empty info when the folder cannot be
        // searched: not known either way, so the archive may remain.
        Ok(info) if info.identity.is_none() => return left_behind(archive, cause, unidentified()),
        // Another program's item: nothing of ours to remove.
        Ok(_) => return cause,
        // Confirmed gone: nothing left behind.
        Err(lookup) if already_removed(archive, &lookup) => return cause,
        // Not known either way: the partial archive may still be there.
        Err(lookup) => return left_behind(archive, cause, lookup),
    }
    match archive.delete_staging(Some(created)) {
        Ok(()) => cause,
        Err(cleanup) if already_removed(archive, &cleanup) => cause,
        Err(cleanup) => left_behind(archive, cause, cleanup),
    }
}

/// Gives the finished local archive at `archive` the mode of any new file
/// less the rights `withheld`. Confirms that it is still the file this
/// compression made.
fn give_mode(archive: &dyn Node, created: Option<ItemIdentity>, withheld: u32) -> Result<(), ArchiveError> {
    if let Some(path) = archive.path() {
        let opened = OpenOptions::new()
            .read(true)
            .kernel_flags(OFlags::NOFOLLOW | OFlags::NONBLOCK)
            .open(&path);
        let file = match opened {
            // The folder says that not even the owner may read what is new
            // in it. The archive stays as it is, which lets nobody in.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(()),
            file => file?,
        };
        let metadata = file.metadata()?;
        let opened = ItemIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
        };
        if created.is_some_and(|created| created != opened) {
            return Err(moved_or_replaced());
        }
        let usual = path.parent().map_or(0o600, new_file_mode);
        set_archive_mode(&file, usual & !withheld)?;
    }
    Ok(())
}

/// The mode an ordinary new file gets.
const ORDINARY_MODE: u32 = 0o666;

/// The mode a new file in `folder` gets: asked of the system with a file
/// that never has a name, as the folder may have rules of its own for new
/// items (a default ACL), which the umask says nothing of.
fn new_file_mode(folder: &Path) -> u32 {
    let unnamed = OpenOptions::new()
        .write(true)
        .mode(ORDINARY_MODE)
        .kernel_flags(OFlags::TMPFILE)
        .open(folder)
        .and_then(|file| file.metadata());
    unnamed.map_or_else(|_| named_file_mode(folder), |metadata| metadata.mode() & 0o777)
}

/// [`new_file_mode`] where there are no files without a name: asked with a
/// hidden one that is removed at once. Where that fails too nobody can tell,
/// and the archive stays the user's alone.
fn named_file_mode(folder: &Path) -> u32 {
    const PRIVATE_MODE: u32 = 0o600;
    let Ok(name) = staging_name() else {
        return PRIVATE_MODE;
    };
    let path = folder.join(name);
    let made = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(ORDINARY_MODE)
        .open(&path);
    let Ok(file) = made else {
        return PRIVATE_MODE;
    };
    let mode = file.metadata().map(|metadata| metadata.mode() & 0o777);
    let _ = std::fs::remove_file(&path);
    mode.unwrap_or(PRIVATE_MODE)
}

/// Gives the finished archive `file`, which only the user can access so
/// far, the mode `mode`. A place that keeps no Unix modes refuses, and the
/// file stays as it is there.
pub(super) fn set_archive_mode(file: &File, mode: u32) -> io::Result<()> {
    match file.set_permissions(Permissions::from_mode(mode)) {
        Err(error)
            if [Errno::PERM, Errno::NOSYS, Errno::NOTSUP, Errno::OPNOTSUPP]
                .iter()
                .any(|refusal| error.raw_os_error() == Some(refusal.raw_os_error())) =>
        {
            Ok(())
        }
        result => result,
    }
}

/// Confirms that the finished archive is still the file `created`
/// describes, so a file another program moved in under the name is never
/// reported as the new archive. Nothing is removed either way: the item
/// under the name is not ours, and ours may now be elsewhere.
fn still_named(archive: &dyn Node, created: Option<ItemIdentity>) -> Result<(), ArchiveError> {
    // Without an identity there is nothing to compare; local files have one.
    let Some(created) = created else {
        return Ok(());
    };
    match archive.info(None) {
        Ok(info) if info.identity == Some(created) => Ok(()),
        Ok(info) if info.identity.is_none() => Err(unidentified().into()),
        Ok(_) => Err(moved_or_replaced()),
        Err(lookup) if already_removed(archive, &lookup) => Err(moved_or_replaced()),
        Err(lookup) => Err(lookup.into()),
    }
}

/// The item under the archive's name could not be identified, so it was
/// neither removed nor taken for the new archive.
fn unidentified() -> TransferError {
    TransferError::failed(crate::i18n::gettext(
        "The new archive could not be told apart from another item, so it was left in place.",
    ))
}

/// The new archive was moved, removed or replaced while it was written.
fn moved_or_replaced() -> ArchiveError {
    ArchiveError::Backend(TransferError::failed(crate::i18n::gettext(
        "The new archive was moved or replaced while it was written. Nothing was removed.",
    )))
}

/// `cause`, adding that the partial archive at `archive` remains.
fn left_behind(archive: &dyn Node, cause: ArchiveError, cleanup: TransferError) -> ArchiveError {
    ArchiveError::ArchiveLeftBehind {
        cause: Box::new(cause),
        staging_uri: archive.uri(),
        cleanup,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;

    use super::*;
    use crate::archive::{ArchiveBrowser, GioArchiveOpener};
    use crate::location::file_uri;
    use crate::permissions::process_umask;

    /// Where the system makes no files without a name, the archive still gets
    /// the mode a new file has in its folder, also in one with rules of its
    /// own, and where nothing can be made there nobody else is let in.
    ///
    /// parity: ARC-018
    #[test]
    fn a_folder_that_cannot_be_asked_quietly_is_asked_with_a_named_file() {
        let folder = tempfile::tempdir().expect("a folder");
        let ordinary = |name: &str| {
            std::fs::write(folder.path().join(name), b"").expect("a file");
            let metadata = std::fs::metadata(folder.path().join(name)).expect("its mode");
            metadata.mode() & 0o777
        };
        assert_eq!(named_file_mode(folder.path()), ordinary("plain"));

        // The owner and the group may read and write, all others nothing.
        let mut rules = 2_u32.to_le_bytes().to_vec();
        for (whom, rights) in [(0x01_u16, 6_u16), (0x04, 6), (0x20, 0)] {
            rules.extend(whom.to_le_bytes());
            rules.extend(rights.to_le_bytes());
            rules.extend(u32::MAX.to_le_bytes());
        }
        if xattr::set(folder.path(), "system.posix_acl_default", &rules).is_ok() {
            assert_eq!(ordinary("ruled"), 0o660, "the test itself");
            assert_eq!(named_file_mode(folder.path()), 0o660);
            assert_eq!(new_file_mode(folder.path()), 0o660);
        }
        let left = std::fs::read_dir(folder.path()).expect("lists");
        let hidden = left
            .map(|item| item.expect("an item").file_name())
            .filter(|name| name.to_string_lossy().starts_with('.'));
        assert_eq!(hidden.count(), 0, "nothing is left");

        assert_eq!(new_file_mode(&folder.path().join("missing")), 0o600);
    }

    /// A folder `Photos` with two files and a dangling link, and a file
    /// beside it.
    fn sources(root: &Path) -> Vec<String> {
        let photos = root.join("Photos");
        fs::create_dir(&photos).unwrap();
        fs::write(photos.join("a.jpg"), b"first picture").unwrap();
        fs::write(photos.join("b.jpg"), b"second picture").unwrap();
        std::os::unix::fs::symlink("deleted.jpg", photos.join("link")).unwrap();
        fs::write(root.join("notes.txt"), b"notes").unwrap();
        vec![file_uri(&photos), file_uri(&root.join("notes.txt"))]
    }

    /// Compress `uris` into `name` in `root`.
    fn request(root: &Path, uris: Vec<String>, name: &str) -> CompressionRequest {
        CompressionRequest {
            uris,
            destination_uri: file_uri(root),
            archive_name: name.to_owned(),
        }
    }

    /// The names in `root`.
    fn names_in(root: &Path) -> Vec<String> {
        let items = fs::read_dir(root).unwrap().filter_map(Result::ok);
        items
            .map(|item| item.file_name().to_string_lossy().into_owned())
            .collect()
    }

    /// Only reading counts, and for a folder entering it; nothing is known
    /// of an item without permissions of its own.
    ///
    /// parity: ARC-018, ARC-023
    #[test]
    fn an_archive_withholds_what_its_items_do() {
        let withheld = |mode, is_folder| withheld_by([(Some(mode), is_folder)].into_iter());
        for (mode, expected) in [
            (0o600, 0o077),
            (0o000, 0o077),
            (0o640, 0o007),
            (0o604, 0o070),
            (0o711, 0o077),
            (0o644, 0),
            (0o444, 0),
            (0o755, 0),
            (0o666, 0),
        ] {
            assert_eq!(withheld(mode, false), expected, "a file {mode:o}");
        }
        for (mode, expected) in [
            (0o700, 0o077),
            (0o750, 0o007),
            (0o711, 0o077),
            (0o744, 0o077),
            (0o755, 0),
            (0o555, 0),
        ] {
            assert_eq!(withheld(mode, true), expected, "a folder {mode:o}");
        }
        assert_eq!(withheld_by([(None, true), (None, false)].into_iter()), 0);
        let both = [(Some(0o640), false), (Some(0o604), false)];
        assert_eq!(withheld_by(both.into_iter()), 0o077);
    }

    /// The archive of a private item is private too, but not for the modes
    /// a drive makes up; and where a mode is refused no error comes up.
    ///
    /// parity: ARC-018, ARC-023
    #[test]
    fn made_up_modes_take_nothing_from_an_archive() {
        let root = tempfile::tempdir().unwrap();
        let stick = root.path().join("stick");
        fs::create_dir(&stick).unwrap();
        fs::write(stick.join("a.txt"), b"a").unwrap();
        fs::set_permissions(stick.join("a.txt"), fs::Permissions::from_mode(0o600)).unwrap();
        let mode_with = |name: &str| {
            let uris = vec![file_uri(&stick.join("a.txt"))];
            ZipCompressor::new()
                .compress(&request(root.path(), uris, name), &Cancellation::new())
                .unwrap();
            fs::metadata(root.path().join(name)).unwrap().mode() & 0o7777
        };
        assert_eq!(mode_with("own.zip"), 0o600);
        crate::gio_node::pretended::ntfs(&stick);
        assert_eq!(mode_with("stick.zip"), 0o666 & !process_umask());

        // procfs refuses a mode with EPERM, as FAT does.
        let refusing = fs::File::open("/proc/self/status").unwrap();
        assert!(refusing.set_permissions(Permissions::from_mode(0o600)).is_err());
        set_archive_mode(&refusing, 0o600).unwrap();
    }

    /// The permissions a drive without any shows for its items are made
    /// up: a ZIP says of them what it says of any new item, whether it is
    /// new itself or items are added to it.
    ///
    /// parity: ARC-023, ARC-030
    #[test]
    fn a_zip_records_no_permissions_a_drive_makes_up() {
        use super::super::edit::{ArchiveEdit, ArchiveEditor};
        use super::super::zip::ZipArchive;

        let root = tempfile::tempdir().unwrap();
        let cancel = Cancellation::new();
        for (drive, file_mode, folder_mode) in [("own", 0o700, 0o700), ("stick", 0o644, 0o755)] {
            let folder = root.path().join(drive).join("Photos");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("a.jpg"), b"picture").unwrap();
            for item in [folder.join("a.jpg"), folder.clone()] {
                fs::set_permissions(item, fs::Permissions::from_mode(0o700)).unwrap();
            }
            if drive == "stick" {
                crate::gio_node::pretended::ntfs(&root.path().join(drive));
            }
            let name = format!("{drive}.zip");
            let uris = vec![file_uri(&folder)];
            let created = ZipCompressor::new()
                .compress(&request(root.path(), uris.clone(), &name), &cancel)
                .unwrap();
            let make = ArchiveEdit::CreateFolder {
                folder: String::new(),
                name: "Added".to_owned(),
            };
            let folder = "Added/".to_owned();
            for edit in [make, ArchiveEdit::AddItems { uris, folder }] {
                ArchiveEditor::new().edit(&created.uri, &edit, &cancel).unwrap();
            }

            let archive =
                ZipArchive::open(fs::File::open(root.path().join(&name)).unwrap(), &cancel).unwrap();
            for name in ["Photos/", "Added/Photos/", "Photos/a.jpg", "Added/Photos/a.jpg"] {
                let mut members = archive.members().iter();
                let member = members.find(|member| member.name == name).unwrap();
                let expected = if name.ends_with('/') {
                    folder_mode
                } else {
                    file_mode
                };
                let mode = (member.external_attributes >> 16) & 0o7777;
                assert_eq!(mode, expected, "{name} from {drive}: {mode:o}");
            }
        }
    }

    /// parity: ARC-023
    #[test]
    fn items_are_compressed_into_a_new_zip_naming_a_dangling_link() {
        let root = tempfile::tempdir().unwrap();
        let uris = sources(root.path());
        let cancel = Cancellation::new();

        let created = ZipCompressor::new()
            .compress(&request(root.path(), uris, "Photos.zip"), &cancel)
            .unwrap();

        assert_eq!(created.name, "Photos.zip");
        assert_eq!(created.item_count, 4);
        let left_out = LeftOutItem {
            name: "Photos/link".to_owned(),
            reason: LeftOutReason::TargetMissing,
        };
        assert_eq!(created.left_out, [left_out]);
        let browser = ArchiveBrowser::new(Arc::new(GioArchiveOpener), root.path().join("previews"));
        let top = browser.list(&created.uri, "", &cancel).unwrap();
        let top_names: Vec<&str> = top.entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(top_names, ["Photos", "notes.txt"]);
        let inside = browser.list(&created.uri, "Photos/", &cancel).unwrap();
        let inside_names: Vec<&str> = inside.entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(inside_names, ["a.jpg", "b.jpg"]);
        let is_staging = |name: &String| name.starts_with(STAGING_PREFIX);
        assert!(!names_in(root.path()).iter().any(is_staging));

        // A `.tar.xz` name writes an XZ-compressed TAR with the same items.
        let long_name = format!("{}.jpg", "n".repeat(120));
        fs::write(root.path().join("Photos").join(&long_name), b"long").unwrap();
        for (name, mode) in [("a.jpg", 0o750), ("b.jpg", 0o640)] {
            let permissions = std::os::unix::fs::PermissionsExt::from_mode(mode);
            fs::set_permissions(root.path().join("Photos").join(name), permissions).unwrap();
        }
        let uris = vec![file_uri(&root.path().join("Photos"))];
        let tar = ZipCompressor::new()
            .compress(&request(root.path(), uris, "Photos.tar.xz"), &cancel)
            .unwrap();
        let inside = browser.list(&tar.uri, "Photos/", &cancel).unwrap();
        let inside_names: Vec<&str> = inside.entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(inside_names, ["a.jpg", "b.jpg", long_name.as_str()]);
        let copy = browser.preview_member(&tar.uri, "Photos/b.jpg", &cancel).unwrap();
        assert_eq!(fs::read(copy.path).unwrap(), b"second picture");
        // A TAR keeps each item's permissions, so a program stays runnable.
        let archive = super::super::tar::TarArchive::open(
            Box::new(fs::File::open(root.path().join("Photos.tar.xz")).unwrap()),
            super::super::tar::TarCompression::Xz,
            100,
            &cancel,
        )
        .unwrap();
        let mode_of = |name: &str| {
            let member = archive
                .members()
                .iter()
                .find(|member| member.name == name)
                .unwrap();
            (member.external_attributes >> 16) & 0o777
        };
        assert_eq!(mode_of("Photos/a.jpg"), 0o750);
        assert_eq!(mode_of("Photos/b.jpg"), 0o640);
    }

    /// parity: ARC-023
    #[test]
    fn an_existing_name_is_never_replaced() {
        let root = tempfile::tempdir().unwrap();
        let uris = sources(root.path());
        fs::write(root.path().join("Photos.zip"), b"keep me").unwrap();

        let refused =
            ZipCompressor::new().compress(&request(root.path(), uris, "Photos.zip"), &Cancellation::new());

        assert_eq!(refused, Err(ArchiveError::ArchiveExists));
        assert_eq!(fs::read(root.path().join("Photos.zip")).unwrap(), b"keep me");
    }

    /// parity: ARC-023, PROP-024
    #[test]
    fn the_write_guard_keeps_the_zip_out_of_protected_folders() {
        let root = tempfile::tempdir().unwrap();
        let uris = sources(root.path());
        let refuse = |_: &str| Err(TransferError::failed("Previous-version locations are read-only."));
        let mut compressor = ZipCompressor::new().with_write_guard(refuse);

        let refused = compressor.compress(&request(root.path(), uris, "Photos.zip"), &Cancellation::new());

        assert!(refused.is_err());
        assert!(!root.path().join("Photos.zip").exists());
    }

    /// parity: ARC-023
    /// A phone can answer "not found" for a staging file it still has, so
    /// that answer only counts as cleaned up once the folder's listing
    /// confirms it; until then the file is reported where it is.
    ///
    /// parity: ARC-023, XFER-022
    #[test]
    fn a_phones_unconfirmed_not_found_still_reports_the_staging_file() {
        use crate::test_support::RemoteStage;

        let still_listed = RemoteStage::on_phone(".openxplorer-compress-1.part", true);
        let gone = RemoteStage::on_phone(".openxplorer-compress-2.part", false);

        let reported = discard(&still_listed, ArchiveError::IncompleteWrite).to_string();
        assert!(
            reported.contains("remains at mtp://phone.example/Folder/.openxplorer-compress-1.part."),
            "{reported}"
        );
        assert_eq!(discard(&gone, ArchiveError::Cancelled), ArchiveError::Cancelled);
    }

    /// The names and contents of the 7z archive at `path`, read back with
    /// the same crate's reader; folders have no contents.
    fn seven_zip_entries(path: &Path) -> Vec<(String, bool, Vec<u8>)> {
        let mut reader = sevenz_rust2::ArchiveReader::open(path, sevenz_rust2::Password::empty()).unwrap();
        let mut entries = Vec::new();
        reader
            .for_each_entries(|entry, content| {
                let mut bytes = Vec::new();
                content.read_to_end(&mut bytes)?;
                entries.push((entry.name().to_owned(), entry.is_directory(), bytes));
                Ok(true)
            })
            .unwrap();
        entries.sort();
        entries
    }

    /// As Windows 11's Compress to › 7z File ("Support for creating 7-zip
    /// and TAR archives", What's new in Windows 11, version 24H2), a name
    /// ending in `.7z` writes a 7z archive with the same items and rules:
    /// folders, empty ones too, files with their contents, names in any
    /// script, a dangling link named and nothing staged left over.
    ///
    /// parity: ARC-023
    #[test]
    fn a_7z_name_writes_a_7z_archive_with_the_same_items() {
        let root = tempfile::tempdir().unwrap();
        let mut uris = sources(root.path());
        fs::create_dir(root.path().join("Empty")).unwrap();
        fs::write(root.path().join("Überblick – 2026 東京.txt"), "über".repeat(5000)).unwrap();
        uris.push(file_uri(&root.path().join("Empty")));
        uris.push(file_uri(&root.path().join("Überblick – 2026 東京.txt")));

        let created = ZipCompressor::new()
            .compress(&request(root.path(), uris, "Bundle.7z"), &Cancellation::new())
            .unwrap();

        assert_eq!(created.name, "Bundle.7z");
        assert_eq!((created.item_count, created.left_out.len()), (6, 1));
        let bytes = fs::read(root.path().join("Bundle.7z")).unwrap();
        assert_eq!(bytes.get(..6), Some(&b"7z\xBC\xAF\x27\x1C"[..]), "a 7z signature");
        let directory = |name: &str| (name.to_owned(), true, Vec::new());
        let file = |name: &str, content: &[u8]| (name.to_owned(), false, content.to_vec());
        assert_eq!(
            seven_zip_entries(&root.path().join("Bundle.7z")),
            [
                directory("Empty"),
                directory("Photos"),
                file("Photos/a.jpg", b"first picture"),
                file("Photos/b.jpg", b"second picture"),
                file("notes.txt", b"notes"),
                file("Überblick – 2026 東京.txt", "über".repeat(5000).as_bytes()),
            ]
        );
        let is_staging = |name: &String| name.starts_with(STAGING_PREFIX);
        assert!(!names_in(root.path()).iter().any(is_staging));
    }

    /// The folders of a new 7z are folders to every reader: none is
    /// marked as an item that deletes another (an "anti-item"), which
    /// 7-Zip and Windows skip when they extract, losing empty folders.
    ///
    /// parity: ARC-023
    #[test]
    fn a_7z_keeps_its_empty_folders_for_every_reader() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("Trip/Empty")).unwrap();
        fs::write(root.path().join("Trip/notes.txt"), "notes").unwrap();
        let uris = vec![file_uri(&root.path().join("Trip"))];

        ZipCompressor::new()
            .compress(&request(root.path(), uris, "Trip.7z"), &Cancellation::new())
            .unwrap();

        let mut file = fs::File::open(root.path().join("Trip.7z")).unwrap();
        let archive = sevenz_rust2::Archive::read(&mut file, &sevenz_rust2::Password::empty()).unwrap();
        let anti: Vec<&str> = archive
            .files
            .iter()
            .filter(|entry| entry.is_anti_item)
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(anti, Vec::<&str>::new());
        let browser = crate::archive::ArchiveBrowser::new(
            std::sync::Arc::new(crate::archive::GioArchiveOpener),
            root.path().join("previews"),
        );
        let listing = browser
            .list(
                &file_uri(&root.path().join("Trip.7z")),
                "Trip",
                &Cancellation::new(),
            )
            .unwrap();
        let names: Vec<&str> = listing.entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["Empty", "notes.txt"]);
    }

    /// Cancelled while it writes a file, a 7z compression stops and
    /// leaves no archive behind, as a ZIP's does.
    ///
    /// parity: ARC-023
    #[test]
    fn a_7z_cancelled_while_it_writes_leaves_nothing_behind() {
        let root = tempfile::tempdir().unwrap();
        let large = root.path().join("large.bin");
        let content: Vec<u8> = (0..8_000_000_u64)
            .map(|value| u8::try_from(value * 7919 % 251).unwrap_or_default())
            .collect();
        fs::write(&large, content).unwrap();
        let cancel = Cancellation::new();
        let cancel_on_progress = cancel.clone();
        let mut compressor = ZipCompressor::new().with_progress(move |progress| {
            if progress.bytes.is_some_and(|bytes| bytes.file_written > 0) {
                cancel_on_progress.cancel();
            }
        });

        let refused = compressor.compress(&request(root.path(), vec![file_uri(&large)], "large.7z"), &cancel);

        assert_eq!(refused, Err(ArchiveError::Cancelled));
        assert_eq!(names_in(root.path()), ["large.bin"]);
    }

    #[test]
    fn a_cancelled_compression_leaves_nothing_behind() {
        let root = tempfile::tempdir().unwrap();
        let uris = sources(root.path());
        let cancel = Cancellation::new();
        cancel.cancel();

        let refused = ZipCompressor::new().compress(&request(root.path(), uris, "Photos.zip"), &cancel);

        assert!(refused.is_err());
        let is_output = |name: &String| {
            let is_zip = Path::new(name)
                .extension()
                .is_some_and(|extension| extension == "zip");
            is_zip || name.starts_with(STAGING_PREFIX)
        };
        assert!(!names_in(root.path()).iter().any(is_output));
    }
}
