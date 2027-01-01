// SPDX-License-Identifier: AGPL-3.0-only
//! The private folder an extraction is built in, and how it is published
//! or removed. Ports the staging steps of `ZipExtractor.extract` in
//! `v2.0.0:desktop/zip_extraction.py`. Like the Python extractor, which calls
//! `_secure_local_staging` and `_clean_staging` of `v2.0.0:desktop/operations.py`,
//! it applies the transfer engine's own staging rules: its random names,
//! `secure_local_staging` and [`Node::delete_staging`].
//!
//! Safety rules (ARC-013, ARC-018):
//!
//! - The staging folder gets an unpredictable name and is created
//!   exclusively, so only a folder this extraction created is ever removed.
//! - On local disks it is owner-only (`0700`) while it is built. Just
//!   before it is published it gets the mode any new folder gets, 0777
//!   less the umask, so the extracted files are as readable as other new
//!   files where the archive is unpacked, except those the archive records
//!   as private: they have their final modes by then.
//! - A local one stays open while it is built, and everything in it is
//!   created through the open folder, never by the folder's path.
//! - It is published by a rename that never replaces an existing item.
//! - Any failure removes it; a folder that cannot be removed is reported
//!   with its location.
//! - Every other error names the new folder, never the staging folder.
//!   An extraction into an existing folder goes through a private folder
//!   inside it, which errors leave out too: they name the existing folder.

use std::ffi::OsStr;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;

use rustix::fs::{AtFlags, Mode, OFlags};

use super::output::ExtractionOutput;
use crate::archive::ArchiveError;
use crate::gio_node::GioNode;
use crate::random::{random_hex, NAME_BYTES};
use crate::transfer::{
    already_removed, open_local_staging, secure_local_staging, Cancellation, ItemIdentity, Node, StagedName,
    TransferError,
};

/// The mode `mkdir(2)` asks for a new folder, before the umask.
const NEW_FOLDER_MODE: u32 = 0o777;

/// Names a drive that ignores case, or the way an accent is composed,
/// takes for one another: the first two, and the last two.
const SPELLING_PROBES: [&str; 4] = ["spelling", "SPELLING", "\u{e9}", "e\u{301}"];

/// Staging folders are `.openxplorer-extract-<32 hex digits>.part`.
const STAGING_PREFIX: &str = ".openxplorer-extract-";
const STAGING_SUFFIX: &str = ".part";

/// What the staging folder becomes, which decides what errors name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Output<'a> {
    /// The new folder called this: errors name it.
    NewFolder(&'a str),
    /// The private folder called this, whose items are then moved into
    /// the existing destination folder: errors name that folder.
    InsideExisting(&'a str),
}

/// A staging folder this extraction created, which it alone may remove.
pub(super) struct ExtractionStaging {
    folder: Box<dyn Node>,
    /// The staging folder's name, and the new folder's name errors use
    /// for it.
    name: StagedName,
    /// The local folder's identity, recorded when it was made private, so
    /// cleanup never empties another folder moved in under its name.
    created: Option<ItemIdentity>,
    /// The local folder, held open since it was made private.
    opened: Option<OpenedFolder>,
}

/// A local staging folder held open: what is created through it is created
/// in that very folder, whatever has its name by then.
struct OpenedFolder {
    handle: File,
    /// The folder as this process reaches it through `handle`.
    node: GioNode,
}

impl OpenedFolder {
    /// Opens `folder`, which must still be the folder `created`; `None`
    /// where it has no local path.
    ///
    /// # Errors
    ///
    /// The system's error, or the refusal of another folder or a link.
    fn open(folder: &dyn Node, created: ItemIdentity) -> Result<Option<Self>, TransferError> {
        let Some(path) = folder.path() else {
            return Ok(None);
        };
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let handle = File::from(rustix::fs::open(&path, flags, Mode::empty())?);
        let metadata = handle.metadata()?;
        if (metadata.dev(), metadata.ino()) != (created.device, created.inode) {
            return Err(TransferError::failed(crate::i18n::format_message(
                "{path} was replaced while it was being extracted.",
                &[("path", &path.display().to_string())],
            )));
        }
        let node = GioNode::new(&format!("file://{}", descriptor_path(&handle)));
        Ok(Some(Self { handle, node }))
    }
}

/// The path at which this process reaches what `handle` has open.
fn descriptor_path(handle: &File) -> String {
    format!("/proc/self/fd/{}", handle.as_raw_fd())
}

impl ExtractionStaging {
    /// Creates a new staging folder in `destination` for `output`.
    ///
    /// # Errors
    ///
    /// When no random name can be generated or the folder cannot be
    /// created; nothing needs cleaning up then.
    pub(super) fn create(
        destination: &dyn Node,
        output: Output<'_>,
        cancel: &Cancellation,
    ) -> Result<Self, ArchiveError> {
        let stage = staging_name()?;
        let name = match output {
            Output::NewFolder(folder) => StagedName::new(&stage, &[], folder),
            Output::InsideExisting(private) => {
                StagedName::inside(&stage, private, &destination.display_name())
            }
        };
        let folder = destination.child(OsStr::new(&stage));
        // Only a successful, exclusive creation grants cleanup ownership:
        // a name that was taken is never removed.
        folder
            .create_directory(Some(cancel))
            .map_err(|error| name.apply(error))?;
        Ok(Self {
            folder,
            name,
            created: None,
            opened: None,
        })
    }

    /// ARC-015: whether this folder keeps names that differ only in case, or
    /// only in Unicode normalisation, as different files. The drive's kind
    /// does not say: a folder on ext4 can be set to ignore case, which the
    /// folders made in it inherit, and a mounted share does as its server
    /// does. So two empty files of each kind are created, each only if
    /// nothing has its name, and removed again. Any failure counts as no.
    ///
    /// Asked of a folder made private, which is open: no file of another
    /// folder is created or removed.
    pub(super) fn keeps_every_spelling(&self, output: &dyn ExtractionOutput) -> bool {
        self.opened
            .as_ref()
            .is_some_and(|opened| keeps_every_spelling(&opened.handle, output))
    }

    /// The staging folder, to create items in: through the open folder where
    /// it was made private.
    pub(super) fn folder(&self) -> &dyn Node {
        match &self.opened {
            Some(opened) => &opened.node,
            None => self.folder.as_ref(),
        }
    }

    /// ARC-018: makes a local staging folder owner-only (`0700`) with the
    /// transfer engine's rule for its own staging, as
    /// `v2.0.0:desktop/zip_extraction.py` calls `_secure_local_staging`. Only
    /// `file:` folders with a local path get Unix modes: MTP, AFC and many
    /// SMB backends expose a FUSE path but cannot `chmod` (XFER-004); their
    /// random staging name keeps the folder private instead. The mode is set
    /// through a descriptor opened without following links, so a folder
    /// swapped for a link cannot redirect it, and the folder's identity is
    /// recorded for [`Self::discard`]. The folder then stays open, and
    /// [`Self::folder`] leads to it alone.
    ///
    /// # Errors
    ///
    /// When the folder cannot be opened that way or its mode cannot change.
    pub(super) fn make_private(&mut self) -> Result<(), ArchiveError> {
        // Once is enough, and what has the name later may be another folder.
        if self.created.is_none() {
            self.created = secure_local_staging(self.folder.as_ref())?;
            if let Some(created) = self.created {
                self.opened = OpenedFolder::open(self.folder.as_ref(), created)?;
            }
            // Errors name the folder, never the way it is reached.
            if let (Some(opened), Some(path)) = (&self.opened, self.folder.path()) {
                self.name
                    .also_at(descriptor_path(&opened.handle), path.display().to_string());
            }
        }
        Ok(())
    }

    /// ARC-013: renames the finished staging folder to `target` in the same
    /// folder. The rename never replaces anything, so a folder another
    /// program created under the name meanwhile is kept. ARC-018: a local
    /// staging folder first gets a new folder's mode, 0777 less the umask,
    /// now that everything in it is complete.
    ///
    /// # Errors
    ///
    /// [`TransferError::Exists`] (as [`ArchiveError::Backend`]) when
    /// `target` exists, or the backend's error; the staging folder is then
    /// still there for [`Self::discard`].
    pub(super) fn publish(&mut self, target: &dyn Node, cancel: &Cancellation) -> Result<(), ArchiveError> {
        cancel.check()?;
        let mode = NEW_FOLDER_MODE & !crate::permissions::process_umask();
        open_local_staging(self.folder.as_ref(), self.created, mode)?;
        // A server may refuse to rename a folder that is open.
        self.opened = None;
        self.folder.publish(target, Some(cancel))?;
        Ok(())
    }

    /// ARC-013: removes the staging folder after `cause` stopped the
    /// extraction, and returns the error to report: `cause`, or
    /// [`ArchiveError::StagingLeftBehind`] with the folder's location when
    /// it could not be removed. Removal never follows links inside it.
    pub(super) fn discard(mut self, cause: ArchiveError) -> ArchiveError {
        self.opened = None;
        let cause = cause.naming(&self.name);
        match self.folder.delete_staging(self.created) {
            Ok(()) => cause,
            // A device's "not found" counts only once confirmed (XFER-022).
            Err(cleanup) if already_removed(self.folder.as_ref(), &cleanup) => cause,
            Err(cleanup) => ArchiveError::StagingLeftBehind {
                cause: Box::new(cause),
                staging_uri: self.folder.uri(),
                cleanup,
            },
        }
    }
}

/// [`ExtractionStaging::keeps_every_spelling`] of the open `folder`.
fn keeps_every_spelling(folder: &File, output: &dyn ExtractionOutput) -> bool {
    let mut created = Vec::new();
    let keeps_all = SPELLING_PROBES.iter().all(|name| {
        let is_new = output.create_probe(folder, name).is_ok();
        if is_new {
            created.push(*name);
        }
        is_new
    });
    created.iter().fold(keeps_all, |keeps_all, name| {
        rustix::fs::unlinkat(folder, *name, AtFlags::empty()).is_ok() && keeps_all
    })
}

/// A new `.openxplorer-extract-<32 hex digits>.part` name. The digits come
/// from the kernel's random source, like the transfer engine's staging
/// names, so another program cannot predict the name and prepare an item
/// under it.
///
/// # Errors
///
/// When the kernel's random source cannot be read.
fn staging_name() -> Result<String, ArchiveError> {
    let digits = random_hex(NAME_BYTES).map_err(|error| {
        TransferError::failed(crate::i18n::format_message(
            "Could not reserve a private staging name. {error}",
            &[("error", &error.to_string())],
        ))
    })?;
    Ok(format!("{STAGING_PREFIX}{digits}{STAGING_SUFFIX}"))
}

/// Whether `name` has the form of a staging folder's name, as
/// [`staging_name`] makes them.
pub(in crate::archive) fn is_staging_name(name: &str) -> bool {
    name.strip_prefix(STAGING_PREFIX)
        .and_then(|rest| rest.strip_suffix(STAGING_SUFFIX))
        .is_some_and(|digits| {
            digits.len() == 2 * NAME_BYTES && digits.bytes().all(|digit| digit.is_ascii_hexdigit())
        })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::output::GioExtractionOutput;
    use super::*;
    use crate::gio_node::GioNode;
    use crate::test_support::RemoteStage;

    /// A staging folder on a phone or share, for the cleanup tests.
    fn remote_staging(folder: RemoteStage) -> ExtractionStaging {
        let stage = ".openxplorer-extract-1.part";
        ExtractionStaging {
            folder: Box::new(folder),
            name: StagedName::new(stage, &[], "Unpacked"),
            created: None,
            opened: None,
        }
    }

    fn phone_staging(listed: bool) -> ExtractionStaging {
        remote_staging(RemoteStage::on_phone(".openxplorer-extract-1.part", listed))
    }

    /// A phone's "not found" for the staging folder counts as cleaned up
    /// only when the folder's listing confirms it; the cancellation then
    /// stays a cancellation. Otherwise the folder is reported where it is.
    ///
    /// parity: ARC-013, XFER-022
    #[test]
    fn a_phones_not_found_counts_as_cleaned_up_only_once_confirmed() {
        let gone = phone_staging(false).discard(ArchiveError::Cancelled);
        let still_listed = phone_staging(true).discard(ArchiveError::Cancelled);

        assert_eq!(gone, ArchiveError::Cancelled);
        assert!(
            matches!(&still_listed, ArchiveError::StagingLeftBehind { staging_uri, .. }
                if staging_uri == "mtp://phone.example/Folder/.openxplorer-extract-1.part"),
            "{still_listed:?}"
        );
    }

    /// Another client can remove an item inside the staging folder on a
    /// share while cleanup empties it; cleanup then stops at that item's
    /// "not found" and the staging folder stays. That is reported with the
    /// folder's location; only a staging folder that is itself gone counts
    /// as cleaned up.
    ///
    /// parity: ARC-013, XFER-003
    #[test]
    fn a_not_found_inside_the_staging_folder_still_reports_the_folder() {
        let stage = ".openxplorer-extract-1.part";
        let remains = remote_staging(RemoteStage::on_share(stage, true)).discard(ArchiveError::Cancelled);
        let gone = remote_staging(RemoteStage::on_share(stage, false)).discard(ArchiveError::Cancelled);

        assert!(
            matches!(&remains, ArchiveError::StagingLeftBehind { staging_uri, .. }
                if staging_uri == "smb://server.example/Share/.openxplorer-extract-1.part"),
            "{remains:?}"
        );
        assert_eq!(gone, ArchiveError::Cancelled);
    }

    /// parity: ARC-013
    #[test]
    fn staging_names_are_hidden_random_and_distinct() {
        let first = staging_name().expect("urandom is readable");
        let second = staging_name().expect("urandom is readable");

        let digits = first
            .strip_prefix(".openxplorer-extract-")
            .and_then(|rest| rest.strip_suffix(".part"))
            .expect("the staging name format");
        assert_eq!(digits.len(), 32);
        assert!(digits
            .bytes()
            .all(|digit| digit.is_ascii_hexdigit() && !digit.is_ascii_uppercase()));
        assert_ne!(first, second);
    }

    /// Puts a link to `private` under the name of the staging folder once the
    /// first name was tried, as another user who may write to the destination
    /// can.
    struct Swapping {
        staging: PathBuf,
        private: PathBuf,
    }

    impl ExtractionOutput for Swapping {
        fn create(
            &self,
            file: &dyn Node,
            cancel: &Cancellation,
        ) -> Result<Box<dyn super::super::output::OutputFile>, TransferError> {
            let created = GioExtractionOutput.create(file, cancel)?;
            self.swap();
            Ok(created)
        }

        fn create_probe(&self, folder: &File, name: &str) -> Result<(), rustix::io::Errno> {
            GioExtractionOutput.create_probe(folder, name)?;
            self.swap();
            Ok(())
        }

        fn restrict_folder(&self, folder: &dyn Node, recorded: u32) -> Result<(), TransferError> {
            GioExtractionOutput.restrict_folder(folder, recorded)
        }
    }

    impl Swapping {
        fn swap(&self) {
            if !self.staging.is_symlink() {
                std::fs::rename(&self.staging, self.staging.with_extension("aside")).unwrap();
                std::os::unix::fs::symlink(&self.private, &self.staging).unwrap();
            }
        }
    }

    /// Trying out names never touches another folder, also when another user
    /// puts a link to one under the staging folder's name in the middle of it
    /// or before.
    ///
    /// parity: ARC-013, ARC-015
    #[test]
    fn trying_out_names_stays_in_the_folder_that_was_created() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("shared");
        let private = root.path().join("private");
        std::fs::create_dir(&destination).unwrap();
        std::fs::create_dir(&private).unwrap();
        for name in SPELLING_PROBES {
            std::fs::write(private.join(name), "mine").unwrap();
        }
        let node = GioNode::new(&crate::location::file_uri(&destination));
        let mut staging =
            ExtractionStaging::create(&node, Output::NewFolder("Unpacked"), &Cancellation::new()).unwrap();
        staging.make_private().unwrap();
        let output = Swapping {
            staging: staging.folder.path().unwrap(),
            private: private.clone(),
        };

        // Swapped after the first name, then before all of them.
        for _ in 0..2 {
            staging.keeps_every_spelling(&output);
            for name in SPELLING_PROBES {
                assert_eq!(
                    std::fs::read(private.join(name)).ok().as_deref(),
                    Some(&b"mine"[..])
                );
            }
        }
        let aside = output.staging.with_extension("aside");
        assert_eq!(
            std::fs::read_dir(aside).unwrap().count(),
            0,
            "all are removed again"
        );
    }
}
