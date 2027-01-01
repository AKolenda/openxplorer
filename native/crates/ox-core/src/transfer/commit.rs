// SPDX-License-Identifier: AGPL-3.0-only
//! Installing a completed item under its final name.
//!
//! Ports `_publish_staged`, `_commit_replace` and `_replace_via_backup` in
//! `v2.0.0:desktop/operations.py`.
//!
//! Rules enforced here:
//! - XFER-007: publishing ([`Node::publish`]) is a native rename that never
//!   overwrites. If another program took the name meanwhile, publishing
//!   fails and nothing is overwritten. On local disks the kernel checks the
//!   name and renames in one step; filesystems without that fall back to
//!   GIO's check-then-rename, which leaves a window of microseconds, as in
//!   the Python app (see `gio_node::move_item`).
//! - XFER-009: Replace (an explicit user choice) merges same-name folders,
//!   keeping destination-only items, and overwrites files only through the
//!   backend's explicit overwrite move. A file/folder type mismatch is left
//!   untouched rather than deleting a tree as a side effect of a batch
//!   choice.
//! - XFER-010: where one-step overwrite is unsupported (MTP), the old file
//!   is renamed aside to an unguessable backup name, the new one installed,
//!   and the old name restored if installing fails. These renames are not
//!   interruptible: a device can finish a rename after the client stopped
//!   waiting, and stopping midway would leave the public name empty.

use std::cell::Cell;
use std::fs::File;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use super::cancellation::Cancellation;
use super::error::TransferError;
use super::guard::{nesting_error, MAX_DEPTH};
use super::modes::{
    open_directory_nofollow, restore_directory_modes, set_admin_mode, set_mode, DirectoryModes, ModeTarget,
    PRIVATE_DIRECTORY_MODE,
};
use super::names::{backup_name, child_node};
use super::node::{Node, NodeInfo, NodeKind, WriteGuard};

/// Attempts to find a free backup name before giving up.
const BACKUP_NAME_ATTEMPTS: usize = 100;

/// How long to wait before each further question to a server, or try to give
/// a replaced file its name back there: the connection that broke is often
/// back at once.
const RESTORE_DELAYS: [Duration; 3] = [
    Duration::from_millis(300),
    Duration::from_secs(1),
    Duration::from_secs(3),
];

/// A staged local folder, opened before publishing, and its final mode.
struct StagedFolder {
    /// Opened without following links, so the mode lands on the folder the
    /// engine built even after it moved.
    directory: File,
    /// The source folder's permission bits, applied once it is published.
    mode: u32,
}

/// Moves a completed staged item to `destination` without overwriting
/// (XFER-007), then gives a staged local folder tree its final permissions
/// (XFER-005).
///
/// Linux requires owner write access when moving a directory between
/// parents, so the root keeps it just for the rename and gets its exact
/// mode afterwards through the already opened descriptor. Descendants get
/// their exact modes before the rename. Group and other access only appears
/// once the staging parent stops being the only way in (it is `0700`), so
/// private contents are never exposed.
///
/// # Errors
///
/// [`TransferError::Exists`] when the name was taken meanwhile, any other
/// failure to publish, or [`TransferError::RecoveryRequired`] when the
/// published folder could not get its final mode.
pub(crate) fn publish_staged(
    source: &dyn Node,
    destination: &dyn Node,
    modes: &mut DirectoryModes,
    cancel: &Cancellation,
) -> Result<(), TransferError> {
    // Only local staged folders have a recorded mode; everything else (files,
    // links, device and network items) is published by a plain rename.
    let Some(root) = modes.take(&source.uri()) else {
        return source.publish(destination, Some(cancel));
    };
    let path = match root.target {
        ModeTarget::Local(path) => path,
        ModeTarget::Admin(_) => return publish_admin_folder(source, destination, modes, root.mode, cancel),
    };
    let staged = StagedFolder {
        directory: open_directory_nofollow(&path)?,
        mode: root.mode,
    };
    let moved = move_with_owner_access(source, destination, modes, cancel, &staged);
    // Always leave the exact final mode, whether or not the rename worked.
    match set_mode(&staged.directory, staged.mode) {
        Ok(()) => moved,
        Err(error) if moved.is_ok() => Err(TransferError::RecoveryRequired(crate::i18n::format_message(
            "The copied folder exists at {uri}, but its final permissions could not be restored. {error}",
            &[("uri", &destination.uri()), ("error", &(error).to_string())],
        ))),
        // Like the Python engine, a failure to restore the mode after a
        // failed rename is what gets reported.
        Err(error) => Err(error.into()),
    }
}

/// OPS-047: publishes a folder built under `admin://`. Its descendants get
/// their final modes while it is still owner-only in its private staging
/// folder; once renamed into place it gets its own through `gvfsd-admin`,
/// by the path [`crate::admin_copy`] vouched for. Root needs no owner
/// write to rename it.
fn publish_admin_folder(
    source: &dyn Node,
    destination: &dyn Node,
    modes: &mut DirectoryModes,
    mode: u32,
    cancel: &Cancellation,
) -> Result<(), TransferError> {
    if !modes.is_empty() {
        restore_directory_modes(source, modes, cancel)?;
    }
    source.publish(destination, Some(cancel))?;
    set_admin_mode(&destination.uri(), mode).map_err(|error| {
        TransferError::RecoveryRequired(crate::i18n::format_message(
            "The copied folder exists at {uri}, but its final permissions could not be restored. {error}",
            &[("uri", &destination.uri()), ("error", &error.to_string())],
        ))
    })
}

/// Restores the descendants' final modes, gives the staged root owner write
/// access for the rename, then publishes it.
fn move_with_owner_access(
    source: &dyn Node,
    destination: &dyn Node,
    modes: &mut DirectoryModes,
    cancel: &Cancellation,
    staged: &StagedFolder,
) -> Result<(), TransferError> {
    if !modes.is_empty() {
        restore_directory_modes(source, modes, cancel)?;
    }
    set_mode(&staged.directory, staged.mode | PRIVATE_DIRECTORY_MODE)?;
    // Never overwrites: another program that took the name meanwhile keeps
    // it, and the staged copy stays private for cleanup.
    source.publish(destination, Some(cancel))
}

/// The file the user agreed to replace, as the question showed it. While the
/// question is open, or a big copy runs, another program can save a new version
/// there, which the user never saw and which would be gone for good.
#[derive(Debug, Default)]
pub(crate) struct AskedAbout(Cell<Option<FileFacts>>);

/// A file's size and its date in seconds since the Unix epoch, as far as they
/// are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileFacts {
    size: u64,
    modified: u64,
}

impl AskedAbout {
    /// A file of `size` bytes and the date `modified`; one of which either is
    /// not known is not compared.
    pub(crate) fn file(size: Option<u64>, modified: Option<u64>) -> Self {
        let facts = size
            .zip(modified)
            .map(|(size, modified)| FileFacts { size, modified });
        Self(Cell::new(facts))
    }

    /// Whether the file `now` describes is not the one asked about any more.
    /// It is from then on: the user is told, and may go on.
    pub(crate) fn has_changed(&self, now: &NodeInfo) -> bool {
        let modified = now.modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        let Some((asked, modified)) = self.0.get().zip(modified) else {
            return false;
        };
        let now = FileFacts {
            size: now.size,
            modified: modified.as_secs(),
        };
        self.0.set(Some(now));
        asked != now
    }
}

/// The refusal to replace the file `name`, which is not what the question
/// showed any more.
pub(crate) fn changed_since_asked(name: &str) -> TransferError {
    TransferError::failed(crate::i18n::format_message(
        "“{name}” was not replaced, because it has changed since you were asked. Look at it, then try again.",
        &[("name", name)],
    ))
}

/// Commits one completed item using Windows-like Replace semantics.
///
/// `modes` is `Some` for staged copies (their folders get final modes when
/// published) and `None` for moves of the user's own items. `guard` is
/// asked about every destination before it changes. `merge_check`, given
/// when the item is written as administrator (OPS-047), is asked about
/// every existing folder before anything is written into it.
///
/// # Errors
///
/// The guard's refusal, a file/folder type mismatch, the nesting limit,
/// [`TransferError::Cancelled`] before the uninterruptible steps, or a
/// failure to install; [`TransferError::RecoveryRequired`] names the backup
/// that holds the old file when it could not be put back or removed.
///
/// Returns whether an item of that name was there when the commit ran,
/// and was overwritten or merged into; `false` when the name was free,
/// as when another program removed the item after the conflict was
/// found, and the item was published as for any copy. A file that is not the
/// one `asked` about any more stays.
pub(crate) fn commit_replace(
    source: &dyn Node,
    destination: &dyn Node,
    cancel: &Cancellation,
    guard: Option<&WriteGuard>,
    modes: Option<&mut DirectoryModes>,
    merge_check: Option<&WriteGuard>,
    asked: &AskedAbout,
) -> Result<bool, TransferError> {
    Replacement {
        cancel,
        guard,
        merge_check,
        asked,
    }
    .replace(source, destination, modes, 0)
}

/// One Replace commit of a top-level item.
struct Replacement<'a> {
    cancel: &'a Cancellation,
    /// Asked about every destination before it changes (XFER-020).
    guard: Option<&'a WriteGuard>,
    /// Asked about every existing folder before a merge writes into it,
    /// when the item is written as administrator (OPS-047).
    merge_check: Option<&'a WriteGuard>,
    /// The file the user agreed to replace.
    asked: &'a AskedAbout,
}

impl Replacement<'_> {
    /// Commits `source` over `destination`, at nesting `depth`; true when
    /// `destination` was there and was overwritten or merged into.
    fn replace(
        &self,
        source: &dyn Node,
        destination: &dyn Node,
        modes: Option<&mut DirectoryModes>,
        depth: usize,
    ) -> Result<bool, TransferError> {
        self.cancel.check()?;
        if depth > MAX_DEPTH {
            return Err(nesting_error());
        }
        if let Some(guard) = self.guard {
            guard(&destination.uri())?;
        }
        // Asked once: what is there says that the name is taken too.
        let Ok(existing) = destination.info(Some(self.cancel)) else {
            return match modes {
                Some(modes) => publish_staged(source, destination, modes, self.cancel),
                None => source.move_native(destination, Some(self.cancel)),
            }
            .map(|()| false);
        };
        let incoming = source.info(Some(self.cancel))?;
        let is_same = incoming.identity.is_some() && incoming.identity == existing.identity;
        match (incoming.kind, existing.kind) {
            // One folder seen in two places: merged into itself, each file
            // would meet itself and go.
            (NodeKind::Directory, NodeKind::Directory) if is_same => Err(TransferError::failed(
                crate::i18n::gettext("An item cannot replace itself."),
            )),
            (NodeKind::Directory, NodeKind::Directory) => {
                self.merge(source, destination, modes, depth).map(|()| true)
            }
            // XFER-009: never delete a tree as a side effect of Replace.
            (NodeKind::Directory, _) | (_, NodeKind::Directory) => {
                Err(TransferError::failed(crate::i18n::gettext(
                    "A file and folder have the same name. Rename or remove one of them, then try again.",
                )))
            }
            (NodeKind::File | NodeKind::Symlink, NodeKind::File | NodeKind::Symlink) => {
                // Two names of one file (hard links): a rename between them
                // changes nothing and still reports success, which would
                // leave the source in place. The destination already holds
                // the file, so only the source name goes, as the move asked.
                if is_same {
                    if !is_another_name(source, destination) {
                        return Err(TransferError::failed(crate::i18n::format_message(
                            "“{name}” and the file it would replace are the same file, so nothing was moved.",
                            &[("name", &source.display_name())],
                        )));
                    }
                    return source.delete().map(|()| true);
                }
                // Last of all: what is there is gone afterwards.
                if depth == 0 && self.asked.has_changed(&existing) {
                    return Err(changed_since_asked(&destination.display_name()));
                }
                self.overwrite(source, destination).map(|()| true)
            }
            _ => Err(TransferError::failed(crate::i18n::gettext(
                "This item type cannot be replaced automatically.",
            ))),
        }
    }

    /// Merges the folder `source` into the existing folder `destination`:
    /// each child is committed, destination-only items stay, and the then
    /// empty incoming folder is removed (a plain delete cannot remove a
    /// folder that still has contents).
    fn merge(
        &self,
        source: &dyn Node,
        destination: &dyn Node,
        mut modes: Option<&mut DirectoryModes>,
        depth: usize,
    ) -> Result<(), TransferError> {
        // Written as administrator, an existing folder is written into
        // only when nobody but root can change it or its path.
        if let Some(check) = self.merge_check {
            check(&destination.uri())?;
        }
        for child in source.children(Some(self.cancel))? {
            let target = child_node(destination, child.name())?;
            self.replace(child.as_ref(), target.as_ref(), modes.as_deref_mut(), depth + 1)?;
        }
        source.delete()?;
        if let Some(modes) = modes {
            modes.take(&source.uri());
        }
        Ok(())
    }

    /// Overwrites one file or link through the backend's explicit overwrite
    /// move, or reversibly (XFER-010) where the backend cannot do it in one
    /// step.
    fn overwrite(&self, source: &dyn Node, destination: &dyn Node) -> Result<(), TransferError> {
        if destination.replaces_by_deleting() {
            return replace_via_backup(source, destination, self.cancel, Reports::Trusted);
        }
        match source.replace_native(destination, Some(self.cancel)) {
            Err(TransferError::ReplaceUnsupported(_)) => {
                replace_via_backup(source, destination, self.cancel, Reports::Checked)
            }
            other => other,
        }
    }
}

/// True when `source` and `destination`, which are one file, are surely two
/// names of it, so that one can go: the file has two names or more, and they
/// are in different folders of this computer. One name shows in two places
/// through a link to its folder, when the folder or its drive is mounted
/// twice, and on a drive that ignores case; on a server nobody can tell.
/// Deleting it there would delete the only one.
fn is_another_name(source: &dyn Node, destination: &dyn Node) -> bool {
    let folder_of = |node: &dyn Node| node.parent()?.info(None).ok()?.identity;
    let folders = folder_of(source).zip(folder_of(destination));
    if folders.is_none_or(|(source, destination)| source == destination) {
        return false;
    }
    let has_more_names = |node: &dyn Node| {
        let file = node.path().and_then(|path| path.symlink_metadata().ok());
        file.is_some_and(|file| std::os::unix::fs::MetadataExt::nlink(&file) > 1)
    };
    if !has_more_names(source) {
        return false;
    }
    let real = |node: &dyn Node| {
        let path = node.path().filter(|_| !node.is_on_share())?;
        let is_mounted_share = crate::network::mounted_share_address(&path).is_some();
        let folder = path.parent()?.canonicalize().ok()?;
        (!is_mounted_share).then(|| folder.join(path.file_name().unwrap_or_default()))
    };
    matches!((real(source), real(destination)), (Some(source), Some(destination)) if source != destination)
}

/// True when `source` and `destination` are two names of one file: both
/// report the same device and inode. A backend that reports no identity
/// never counts as the same file.
///
/// # Errors
///
/// A failure to query either item.
pub(crate) fn is_same_file(
    source: &dyn Node,
    destination: &dyn Node,
    cancel: &Cancellation,
) -> Result<bool, TransferError> {
    let Some(source_identity) = source.info(Some(cancel))?.identity else {
        return Ok(false);
    };
    Ok(destination.info(Some(cancel))?.identity == Some(source_identity))
}

/// Whether a success the backend reports for a rename is proof of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reports {
    /// A server's answer is.
    Trusted,
    /// A device's is not: both names are looked up after relisting.
    Checked,
}

impl Reports {
    fn verify(self, source: &dyn Node, destination: &dyn Node) -> Result<(), TransferError> {
        match self {
            Reports::Trusted => Ok(()),
            Reports::Checked => verify_installation(source, destination),
        }
    }
}

/// XFER-010: replaces a file on backends such as MTP, and on servers whose
/// own replace deletes the old file first, using reversible renames.
///
/// The old destination is kept under an unguessable sibling name until the
/// completed incoming file is installed. If installing fails, the old name
/// is restored. No copy/delete fallback is used.
fn replace_via_backup(
    source: &dyn Node,
    destination: &dyn Node,
    cancel: &Cancellation,
    reports: Reports,
) -> Result<(), TransferError> {
    let parent = destination
        .parent()
        .ok_or_else(|| TransferError::failed(crate::i18n::gettext("Filesystem roots cannot be replaced.")))?;
    let backup = reserve_backup_name(parent.as_ref(), cancel)?;
    let backup = backup.as_ref();
    // Last chance to stop: from here on, the renames run to completion.
    cancel.check()?;
    move_aside(destination, backup, reports)?;
    // Once the old file is aside, finish the tiny install step even if the
    // user cancels meanwhile: stopping here would leave the public name empty.
    let installed = source
        .move_native(destination, None)
        .and_then(|()| reports.verify(source, destination));
    if let Err(install_error) = installed {
        // A server can finish a rename whose answer was lost.
        let is_installed = reports == Reports::Trusted
            && AsideOutcome::once_told(source, destination, reports) == AsideOutcome::Finished;
        if !is_installed {
            restore_backup(backup, destination, reports)?;
            return Err(install_error);
        }
    }
    // Only now, with the new file installed, is the old one discarded, as the
    // user's Replace asked. A failure leaves it, and the message says where.
    backup.delete().map_err(|cleanup_error| {
        TransferError::RecoveryRequired(crate::i18n::format_message("Replacement completed, but the prior file remains at {uri}. Remove that backup after checking the new file. {cleanup_error}", &[("uri", &backup.uri()), ("cleanup_error", &(cleanup_error).to_string())]))
    })
}

/// Renames the old file to its backup name. The rename gets no
/// cancellation because a device can finish a rename after the client
/// stopped waiting for it; a failure is checked against what actually
/// happened, so the original never stays under the hidden backup name.
fn move_aside(destination: &dyn Node, backup: &dyn Node, reports: Reports) -> Result<(), TransferError> {
    let moved = destination
        .move_native(backup, None)
        .and_then(|()| reports.verify(destination, backup));
    let Err(aside_error) = moved else {
        return Ok(());
    };
    match AsideOutcome::once_told(destination, backup, reports) {
        // The device finished the rename after all: put the original back.
        AsideOutcome::Finished => restore_backup(backup, destination, reports)?,
        AsideOutcome::NotMoved => {}
        // The backup name was taken meanwhile; the original was not moved.
        AsideOutcome::Unknown if matches!(aside_error, TransferError::Exists(_)) => {}
        AsideOutcome::Unknown => {
            return Err(TransferError::RecoveryRequired(crate::i18n::format_message("Replacement stopped before installation. Check {uri} and the possible recovery file at {backup} before retrying. {aside_error}", &[("uri", &destination.uri()), ("backup", &backup.uri()), ("aside_error", &(aside_error).to_string())])));
        }
    }
    Err(aside_error)
}

/// What a move aside that reported an error actually did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AsideOutcome {
    /// The old file is under the backup name only.
    Finished,
    /// The old file is still under its own name only.
    NotMoved,
    /// The two names do not answer definitely.
    Unknown,
}

impl AsideOutcome {
    /// Judges the move from both names. Only a definite "not found" counts
    /// as absence: a query that fails otherwise proves nothing.
    fn of(destination: &dyn Node, backup: &dyn Node) -> Self {
        match (backup.info(None), destination.info(None)) {
            (Ok(_), Err(error)) if error.is_not_found() => AsideOutcome::Finished,
            (Err(error), Ok(_)) if error.is_not_found() => AsideOutcome::NotMoved,
            _ => AsideOutcome::Unknown,
        }
    }

    /// [`Self::of`], asked again for a moment while a server that lost the
    /// connection cannot tell.
    fn once_told(destination: &dyn Node, backup: &dyn Node, reports: Reports) -> Self {
        let mut outcome = Self::of(destination, backup);
        if reports == Reports::Trusted {
            for delay in RESTORE_DELAYS {
                if outcome != AsideOutcome::Unknown {
                    break;
                }
                thread::sleep(delay);
                outcome = Self::of(destination, backup);
            }
        }
        outcome
    }
}

/// Rollback uses the same non-overwriting move and explicit verification as
/// installation. Never claim restoration solely from a backend success code.
fn restore_backup(backup: &dyn Node, destination: &dyn Node, reports: Reports) -> Result<(), TransferError> {
    let restore = || {
        backup
            .move_native(destination, None)
            .and_then(|()| reports.verify(backup, destination))
    };
    let mut restored = restore();
    if reports == Reports::Trusted {
        for delay in RESTORE_DELAYS {
            // Another program's file under the name stays.
            let is_settled = matches!(restored, Ok(()) | Err(TransferError::Exists(_)))
                || AsideOutcome::of(backup, destination) == AsideOutcome::Finished;
            if is_settled {
                break;
            }
            thread::sleep(delay);
            restored = restore();
        }
        if restored.is_err() && AsideOutcome::of(backup, destination) == AsideOutcome::Finished {
            return Ok(());
        }
    }
    restored
        .map_err(|error| {
            TransferError::RecoveryRequired(crate::i18n::format_message("Replacement failed and restoration could not be verified. Check the original at {uri} and restore it manually before retrying. {error}", &[("uri", &backup.uri()), ("error", &(error).to_string())]))
        })
}

/// Checks that a move really happened: `destination` exists and `source`
/// is definitely gone. A device may report success without moving the
/// requested item, so the old file is retained until both names have been
/// checked after rebuilding caches.
///
/// # Errors
///
/// `destination` cannot be found, `source` still exists, or either cannot
/// be queried.
pub(crate) fn verify_installation(source: &dyn Node, destination: &dyn Node) -> Result<(), TransferError> {
    refresh_parent_listings(source, destination)?;
    destination.info(None)?;
    match source.info(None) {
        Err(error) if error.is_not_found() => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(TransferError::failed(crate::i18n::gettext(
            "The backend reported success, but the incoming item was not moved. \
             The prior file was retained.",
        ))),
    }
}

/// Relists the folders of `source` and `destination`, each once, so a
/// device's stale path cache cannot answer for either name.
fn refresh_parent_listings(source: &dyn Node, destination: &dyn Node) -> Result<(), TransferError> {
    let source_parent = source.parent();
    if let Some(parent) = &source_parent {
        parent.refresh_listing(None)?;
    }
    let Some(destination_parent) = destination.parent() else {
        return Ok(());
    };
    let already_refreshed = source_parent
        .as_ref()
        .is_some_and(|parent| parent.uri() == destination_parent.uri());
    if already_refreshed {
        return Ok(());
    }
    destination_parent.refresh_listing(None)
}

/// Finds a free `.winspace-replaced-<32 hex>.backup` name in `parent`.
fn reserve_backup_name(parent: &dyn Node, cancel: &Cancellation) -> Result<Box<dyn Node>, TransferError> {
    for _ in 0..BACKUP_NAME_ATTEMPTS {
        let candidate = child_node(parent, backup_name()?)?;
        if !candidate.exists(Some(cancel)) {
            return Ok(candidate);
        }
    }
    Err(TransferError::failed(crate::i18n::gettext(
        "Could not reserve a temporary replacement name.",
    )))
}
