// SPDX-License-Identifier: AGPL-3.0-only
//! Extracting a ZIP into a new folder, all or nothing. Ports
//! `ZipExtractor` of `v2.0.0:desktop/zip_extraction.py` and the checks the
//! `archiveExtract` branch of `dispatch` in `v2.0.0:desktop/winspace.py` runs
//! before it.
//!
//! An extraction never touches existing content:
//!
//! - ARC-012: the output is always a new folder in a real destination
//!   folder; an existing name, even a file or a dangling link, stops it.
//! - ARC-014 to ARC-017: every member is checked before anything is
//!   written (see `plan`).
//! - ARC-020: the write guard is asked about the destination folder, the
//!   new folder and every path inside it before anything is written.
//! - ARC-013: the contents are built in a private staging folder and
//!   published by a rename that never replaces anything. Any failure,
//!   damaged data or cancellation removes the staging folder (see
//!   `staging`).
//! - ARC-018: files are created new and owner-only through an
//!   [`ExtractionOutput`]. The permissions the archive records only take
//!   rights of group and others away from an item, so what is private in the
//!   archive stays private; they never give any.
//!
//! | Module | Responsibility |
//! |---|---|
//! | `plan` | Checking every member and summarising the archive |
//! | `limits` | [`ExtractionLimits`] and the byte checks while writing |
//! | `staging` | The staging folder: creating, securing, publishing, removing |
//! | `output` | [`ExtractionOutput`]: creating and writing the files |
//! | `unpack` | Writing the planned members into the staging folder |
//! | `lift` | Extract here: a lone top-level folder becomes the output |

mod lift;
mod limits;
mod output;
mod plan;
pub(super) use plan::check_link_target;
mod staging;
mod unpack;

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

pub use lift::{lift_same_named_folder, lift_single_folder, private_extraction_name};
pub use limits::ExtractionLimits;
pub use output::{ExtractionOutput, GioExtractionOutput, OutputFile};
pub use plan::ExtractionSummary;

use super::copies;
use super::pool::OrderedPool;
use super::progress::JobProgress;
use super::source::{open_archive, open_archive_to_extract, ArchiveOpener, OpenedArchive};
use super::worker::on_worker;
use super::{ArchiveError, ArchivePassword};
use crate::location::{is_smb_server, normalise_item, validate_name};
use crate::transfer::{
    Cancellation, Node, NodeFactory, NodeKind, Progress, ProgressScope, TransferError, WriteGuard,
};
use plan::{check_spelling, plan, plan_selected, ExtractionPlan, PathKind};
pub(super) use staging::is_staging_name;
use staging::{ExtractionStaging, Output};
use unpack::Unpacking;

/// How many files of a ZIP have their keys made at once while the password
/// is checked.
const KEYS_AT_ONCE: usize = 64;

/// Receives progress on the worker thread the extraction runs on.
type ProgressCallback = Box<dyn FnMut(Progress) + Send>;

/// What to extract, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionRequest {
    /// The ZIP to extract.
    pub archive_uri: String,
    /// The folder to create the new folder in.
    pub destination_uri: String,
    /// The new folder's name; nothing may have it yet.
    pub folder_name: String,
}

/// A finished extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedFolder {
    /// The new folder holding the archive's contents.
    pub uri: String,
    /// The new folder's name.
    pub name: String,
    /// The archive, which is unchanged.
    pub archive_uri: String,
    /// The folder the new folder was created in.
    pub destination_uri: String,
    /// What was extracted.
    pub summary: ExtractionSummary,
}

/// Checks and extracts ZIP archives.
///
/// Like the transfer engine, it resolves URIs with a [`NodeFactory`], asks
/// an optional write guard before writing, and reports [`Progress`].
pub struct ZipExtractor {
    opener: Arc<dyn ArchiveOpener>,
    factory: NodeFactory,
    output: Arc<dyn ExtractionOutput>,
    /// Named after `self.emit` of the Python extractor.
    emit: ProgressCallback,
    write_guard: Option<Box<WriteGuard>>,
    limits: ExtractionLimits,
    /// The members to extract, as path segments, when only some are:
    /// files, and folders with everything in them.
    selection: Option<Vec<Vec<String>>>,
    /// The new folder is a private step of an extraction into the existing
    /// destination folder.
    into_existing: bool,
    /// The password encrypted members are decrypted with.
    password: Option<ArchivePassword>,
}

impl fmt::Debug for ZipExtractor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ZipExtractor")
            .field("has_write_guard", &self.write_guard.is_some())
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

/// The destination of an extraction, checked and resolved.
struct Destination {
    /// The folder the new folder goes in.
    folder: Box<dyn Node>,
    /// The new folder, which does not exist yet.
    new_folder: Box<dyn Node>,
}

impl ZipExtractor {
    /// An extractor reading archives with `opener`, resolving destination
    /// URIs with `factory` and writing files with `output`, without
    /// progress reports or a write guard, and with the default limits.
    pub fn new(
        opener: Arc<dyn ArchiveOpener>,
        factory: NodeFactory,
        output: Arc<dyn ExtractionOutput>,
    ) -> Self {
        Self {
            opener,
            factory,
            output,
            emit: Box::new(|_| {}),
            write_guard: None,
            limits: ExtractionLimits::default(),
            selection: None,
            into_existing: false,
            password: None,
        }
    }

    /// Extracts only `members` (as the archive browser names them: `Docs/`
    /// for a folder and everything in it, `Docs/a.txt` for a file), at
    /// their paths inside the new folder, for copying items out of a ZIP
    /// (ARC-026). Only those members are checked, with every rule; a
    /// link, special file or unsafe name inside them, which the archive
    /// browser hides, is left out and counted in
    /// [`ExtractionSummary::left_out`].
    #[must_use]
    pub fn with_selection(mut self, members: &[String]) -> Self {
        let selected = members
            .iter()
            .map(|member| {
                member
                    .trim_end_matches('/')
                    .split('/')
                    .map(str::to_owned)
                    .collect::<Vec<String>>()
            })
            .filter(|segments| segments.iter().all(|segment| !segment.is_empty()))
            .collect();
        self.selection = Some(selected);
        self
    }

    /// Marks the new folder as the private folder of an extraction into
    /// the existing destination folder, whose items the caller then moves
    /// in (see [`private_extraction_name`]). Errors then name the
    /// destination folder rather than the private folder.
    #[must_use]
    pub fn into_existing_folder(mut self) -> Self {
        self.into_existing = true;
        self
    }

    /// Decrypts encrypted members with `password` (ARC-016). Without it,
    /// an archive with an encrypted member to extract is refused with
    /// [`ArchiveError::PasswordRequired`] before anything is written.
    #[must_use]
    pub fn with_password(mut self, password: ArchivePassword) -> Self {
        self.password = Some(password);
        self
    }

    /// Receives progress for the transfer panel. It is called on the
    /// thread the extraction runs on.
    #[must_use]
    pub fn with_progress(mut self, emit: impl FnMut(Progress) + Send + 'static) -> Self {
        self.emit = Box::new(emit);
        self
    }

    /// ARC-020: rejects writes into protected locations such as snapshot
    /// folders.
    #[must_use]
    pub fn with_write_guard(
        mut self,
        guard: impl Fn(&str) -> Result<(), TransferError> + Send + Sync + 'static,
    ) -> Self {
        self.write_guard = Some(Box::new(guard));
        self
    }

    /// Replaces the default [`ExtractionLimits`].
    #[must_use]
    pub fn with_limits(mut self, limits: ExtractionLimits) -> Self {
        self.limits = limits;
        self
    }

    /// ARC-008: checks the whole archive at `archive_uri` with the
    /// extraction rules and summarises it. Nothing is written. Blocking;
    /// see [`Self::inspect_in_background`].
    ///
    /// # Errors
    ///
    /// The errors of reading the archive, the first refusal of the
    /// extraction rules, or [`ArchiveError::Cancelled`].
    pub fn inspect(
        &self,
        archive_uri: &str,
        cancel: &Cancellation,
    ) -> Result<ExtractionSummary, ArchiveError> {
        let archive = open_archive(&self.opener, archive_uri, cancel)
            .map_err(|error| error.unless_cancelled(cancel))?;
        let plan = plan(archive.members(), archive.link_targets(), &self.limits, cancel)?;
        Ok(plan.summary)
    }

    /// [`Self::inspect`] on a GIO worker thread, for the main loop to await.
    ///
    /// # Errors
    ///
    /// See [`Self::inspect`].
    pub async fn inspect_in_background(
        self,
        archive_uri: String,
        cancel: Cancellation,
    ) -> Result<ExtractionSummary, ArchiveError> {
        on_worker(move || self.inspect(&archive_uri, &cancel)).await
    }

    /// Extracts the archive into a new folder, all or nothing. Blocking;
    /// see [`Self::extract_in_background`].
    ///
    /// # Errors
    ///
    /// A refusal of the rules in the module documentation, the errors of
    /// reading the archive or writing the destination, or
    /// [`ArchiveError::Cancelled`]. Nothing is left behind, except a
    /// staging folder that could not be removed, which
    /// [`ArchiveError::StagingLeftBehind`] reports.
    pub fn extract(
        &mut self,
        request: &ExtractionRequest,
        cancel: &Cancellation,
    ) -> Result<ExtractedFolder, ArchiveError> {
        // Once the user cancelled, GIO aborts the call in progress with an
        // error of its own; each step that asks GIO maps it to Cancelled.
        let archive_uri = normalise_item(&request.archive_uri)?;
        let destination_uri = normalise_item(&request.destination_uri)?;
        let destination = self
            .prepare_destination(&destination_uri, &request.folder_name, cancel)
            .map_err(|error| error.unless_cancelled(cancel))?;
        let name = request.folder_name.clone();
        self.report(crate::i18n::gettext("Checking the archive…"), 0.0);
        let mut archive = open_archive_to_extract(&self.opener, &archive_uri, cancel)
            .map_err(|error| error.unless_cancelled(cancel))?;
        // ARC-026: a copy out of the archive checks only what it copies.
        let plan = match &self.selection {
            Some(selected) => plan_selected(archive.members(), selected, &self.limits, cancel)?,
            None => plan(archive.members(), archive.link_targets(), &self.limits, cancel)?,
        };
        // ARC-015: names that differ only in case are a clash only where the
        // destination cannot keep both, which a local folder is asked below.
        let clash = match check_spelling(&plan, cancel) {
            Err(ArchiveError::Cancelled) => return Err(ArchiveError::Cancelled),
            Err(clash) if !destination.folder.uri().starts_with("file:") => return Err(clash),
            clash => clash.err(),
        };
        // ARC-012, ARC-016: a link is checked against the folder the
        // archive is unpacked in. Into an existing folder that is a private
        // folder whose items are then moved in beside what the folder
        // already holds, through which a link could lead anywhere, so an
        // archive with a link is refused there before anything is written.
        if self.into_existing {
            if let Some(link) = plan.members.iter().find(|member| member.kind == PathKind::Link) {
                return Err(ArchiveError::LinkIntoExistingFolder(link.segments.join("/")));
            }
        }
        self.check_password(&mut archive, &plan)
            .map_err(|error| error.unless_cancelled(cancel))?;
        self.check_member_destinations(destination.new_folder.as_ref(), &plan, cancel)
            .map_err(|error| error.unless_cancelled(cancel))?;
        cancel.check()?;
        let output = if self.into_existing {
            Output::InsideExisting(&name)
        } else {
            Output::NewFolder(&name)
        };
        let mut staging = ExtractionStaging::create(destination.folder.as_ref(), output, cancel)
            .map_err(|error| error.unless_cancelled(cancel))?;
        if let Some(clash) = clash {
            // Its identity is known then, so refusing removes no other folder.
            if let Err(error) = staging.make_private() {
                return Err(staging.discard(error.unless_cancelled(cancel)));
            }
            if !staging.keeps_every_spelling(self.output.as_ref()) {
                return Err(staging.discard(clash.unless_cancelled(cancel)));
            }
        }
        let mut unpacking = Unpacking::new(self, plan.summary, cancel);
        if let Err(error) = unpacking.run(&mut archive, &plan, &mut staging, destination.new_folder.as_ref())
        {
            return Err(staging.discard(error.unless_cancelled(cancel)));
        }
        if self.selection.is_some() {
            remember_copied(&archive, &plan, destination.new_folder.as_ref());
        }
        let files = plan.summary.file_count;
        let finished = JobProgress {
            files_total: unpack::count(files),
            ..JobProgress::default()
        };
        let label = crate::i18n::ngettext(
            "Extracted {count} file into {name}",
            "Extracted {count} files into {name}",
            unpack::count(files),
        );
        let label = crate::i18n::format_message(&label, &[("count", &files.to_string()), ("name", &name)]);
        self.emit(finished.finished_report(label));
        Ok(ExtractedFolder {
            uri: destination.new_folder.uri(),
            name,
            archive_uri,
            destination_uri,
            summary: plan.summary,
        })
    }

    /// [`Self::extract`] on a GIO worker thread, for the main loop to await.
    ///
    /// # Errors
    ///
    /// See [`Self::extract`].
    pub async fn extract_in_background(
        mut self,
        request: ExtractionRequest,
        cancel: Cancellation,
    ) -> Result<ExtractedFolder, ArchiveError> {
        on_worker(move || self.extract(&request, &cancel)).await
    }

    /// Checks the destination folder and the new folder's name before
    /// anything is read or written, in the order of the Python app.
    fn prepare_destination(
        &self,
        destination_uri: &str,
        folder_name: &str,
        cancel: &Cancellation,
    ) -> Result<Destination, ArchiveError> {
        self.check_writable(destination_uri)?;
        // A server's list of shares cannot hold folders.
        if is_smb_server(destination_uri) {
            return Err(ArchiveError::ServerListingDestination);
        }
        // ARC-012: the new folder's name is one plain path component.
        let folder_name = validate_name(folder_name)?;
        let folder = (self.factory)(destination_uri)?;
        // ARC-012: `info` does not follow links, so a link to a folder is
        // refused too.
        if folder.info(Some(cancel))?.kind != NodeKind::Directory {
            return Err(ArchiveError::NotARealFolder);
        }
        let new_folder = folder.child(OsStr::new(folder_name));
        self.check_writable(&new_folder.uri())?;
        // ARC-012: an existing file, folder or dangling link keeps its name;
        // nothing is ever merged into it.
        if new_folder.exists(Some(cancel)) {
            return Err(ArchiveError::DestinationExists);
        }
        Ok(Destination { folder, new_folder })
    }

    /// ARC-016: before anything is written, an encrypted file to extract
    /// needs the password, and the password must open each one's
    /// encryption header. One wrong password in 256 passes that check; the
    /// file's CRC-32 then stops the extraction, which removes everything.
    /// Files of a 7z encrypted with the same key are checked by the first
    /// of them: checking each would decode a whole solid block here, or
    /// make the slow key once more for every block. Every file of a ZIP has
    /// a key of its own: those are made side by side, and kept for the
    /// extraction, a few at a time, so a wrong password is told at once.
    fn check_password(&self, archive: &mut OpenedArchive, plan: &ExtractionPlan) -> Result<(), ArchiveError> {
        let encrypted: Vec<usize> = plan
            .members
            .iter()
            .filter(|member| member.kind == PathKind::File && archive.members()[member.index].is_encrypted())
            .map(|member| member.index)
            .collect();
        let mut checked_key = None;
        let mut pool = OrderedPool::new(usize::MAX);
        for (place, &index) in encrypted.iter().enumerate() {
            if let (OpenedArchive::Zip(zip), Some(password)) = (&mut *archive, &self.password) {
                if place.is_multiple_of(KEYS_AT_ONCE) {
                    let next = &encrypted[place..encrypted.len().min(place + KEYS_AT_ONCE)];
                    zip.derive_keys(next, password, &mut pool)?;
                }
                if zip.has_keys(index) {
                    continue;
                }
            }
            let key = archive.key_source_of(index);
            if key.is_none() || key != checked_key {
                archive.open_member(index, self.password.as_ref())?;
                checked_key = key;
            }
        }
        Ok(())
    }

    /// ARC-020: asks the write guard about every path the extraction would
    /// create below `folder`, so a member such as `.snapshot/…` stops it
    /// before anything is written.
    fn check_member_destinations(
        &self,
        folder: &dyn Node,
        plan: &ExtractionPlan,
        cancel: &Cancellation,
    ) -> Result<(), ArchiveError> {
        if self.write_guard.is_none() {
            return Ok(());
        }
        let mut checked = HashSet::new();
        for member in &plan.members {
            cancel.check()?;
            for uri in descendant_uris(folder, &member.segments) {
                if !checked.contains(&uri) {
                    self.check_writable(&uri)?;
                    checked.insert(uri);
                }
            }
        }
        Ok(())
    }

    /// Asks the write guard, if there is one, about `uri`.
    fn check_writable(&self, uri: &str) -> Result<(), ArchiveError> {
        match &self.write_guard {
            Some(guard) => Ok(guard(uri)?),
            None => Ok(()),
        }
    }

    /// Sends `progress` to the transfer panel.
    fn emit(&mut self, progress: Progress) {
        (self.emit)(progress);
    }

    /// Reports a step without bytes to the transfer panel.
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

/// Remembers the permissions `archive` records for the members of `plan`,
/// when they were taken out into a `folder` of copies.
fn remember_copied(archive: &OpenedArchive, plan: &ExtractionPlan, folder: &dyn Node) {
    let is_copies = |path: &PathBuf| path.starts_with(copies::copies_root());
    let Some(folder) = folder.path().filter(is_copies) else {
        return;
    };
    let recorded = plan.members.iter().map(|member| {
        let path = member
            .segments
            .iter()
            .fold(folder.clone(), |path, name| path.join(name));
        (path, archive.recorded_permissions(member.index))
    });
    let recorded = recorded.collect();
    copies::remember_permissions(folder, recorded);
}

/// The URIs of `folder`'s descendants along `segments`: `folder/a`,
/// `folder/a/b` and so on.
fn descendant_uris(folder: &dyn Node, segments: &[String]) -> Vec<String> {
    let mut uris = Vec::with_capacity(segments.len());
    let mut current: Option<Box<dyn Node>> = None;
    for segment in segments {
        // ARC-014: every segment is a checked, single path component.
        let parent = current.as_deref().unwrap_or(folder);
        let child = parent.child(OsStr::new(segment));
        uris.push(child.uri());
        current = Some(child);
    }
    uris
}
