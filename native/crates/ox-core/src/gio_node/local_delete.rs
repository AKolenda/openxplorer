// SPDX-License-Identifier: AGPL-3.0-only
//! Deletion of local items relative to pinned folder descriptors: the
//! user's confirmed permanent deletions and the engine's own staging.
//!
//! Ports `GioNode._delete_recursive` in `v2.0.0:desktop/gio_backend.py` and
//! `_clean_staging` in `v2.0.0:desktop/operations.py` for `file:` items, with
//! stronger protection than the Python app's path-based walks.
//!
//! Rules enforced here (XFER-015 for the user's deletions, XFER-002 for
//! staging cleanup):
//! - The folder that holds the item is opened once, following symbolic
//!   links like the path the user saw (`~/Music` may be a link to a data
//!   drive). Everything below it is reached through descriptors without
//!   following links, so renaming a folder or swapping it for a link during
//!   the deletion cannot redirect it into another tree.
//! - A symbolic link is removed as a link; its target is never touched.
//! - A folder is checked to still be the folder that was opened before each
//!   of its items and before it is removed; otherwise the deletion stops.
//! - A user deletion asks the write guard about every item (XFER-020) and
//!   can be cancelled; the nesting limit applies.
//! - Staging cleanup starts only while the staging name still leads to the
//!   folder the engine created, and makes each of its folders owner-only
//!   before emptying it (a copied read-only mode must not block cleanup).
//!   It ignores cancellation: it runs after a cancelled copy.
//! - A deletion never leaves the drive the item is on. A mount point (a
//!   drive, share or bind mount) is refused as the item, and a mount inside
//!   the item stops the deletion before anything is removed when the mount
//!   table shows it, or before the walk enters it otherwise.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;

use crate::admin_delete::is_the_item;
use crate::safe_walk::{identity_of, mount_of, require_same_item, require_still_named, Mount};
use crate::transfer::{
    check_cancelled, keep_without_modes, keeps_inodes, nesting_error, not_the_chosen_item, Cancellation,
    ItemIdentity, NodeKind, TransferError, WriteGuard, MAX_DEPTH, PRIVATE_DIRECTORY_MODE, STAGING_LEVELS,
};

/// Permanently deletes the local item at `path` and everything inside it.
/// When the caller found it to be something other than a folder (`kind`),
/// nothing inside it is touched: a folder that has taken its place since
/// is removed only while it is empty. `selected` is the item that was found
/// there: another one is left alone, where the drive tells them apart. `removed` is set once anything is
/// gone, also when the deletion then fails.
///
/// # Errors
///
/// The first failure, the guard's refusal, the nesting limit or
/// [`TransferError::Cancelled`]; items not yet reached stay in place.
pub(super) fn delete_tree(
    path: &Path,
    kind: Option<NodeKind>,
    selected: Option<ItemIdentity>,
    cancel: &Cancellation,
    guard: Option<&WriteGuard>,
    removed: Option<&AtomicBool>,
) -> Result<(), TransferError> {
    cancel.check()?;
    refuse_mounts_in(path)?;
    let mut deletion = Deletion {
        cancel: Some(cancel),
        guard,
        max_depth: MAX_DEPTH,
        folders: FolderAccess::AsFound,
        enter_root: kind.is_none_or(|kind| kind == NodeKind::Directory),
        root_identity: None,
        selected: selected.filter(|_| path.parent().and_then(keeps_inodes).unwrap_or(false)),
        drive: None,
        removed,
    };
    deletion.delete_path(path)
}

/// The items directly in one local folder, deleted one at a time by the
/// rules of [`delete_tree`], with the folder opened and the mount table
/// read once for all of them: emptying a Recycle Bin of thousands of items
/// otherwise reads the mount table once per item.
///
/// The mount table is only the first check: the walk still compares each
/// item's drive with the folder's, so a mount made since is refused too.
///
/// Meant for items that leave the Trash for good: as the Trash backend of
/// `GVfs` does when it empties a trashed folder, each folder inside an
/// item is made owner-only before it is emptied, so a read-only folder
/// the user owns does not keep the rest. A folder the user may not change
/// still stops the deletion.
pub(crate) struct FolderDeletion {
    /// The folder, as given.
    folder: PathBuf,
    /// The folder with its links resolved, as the mount table names it.
    resolved: Option<PathBuf>,
    /// The pinned folder.
    pinned: OwnedFd,
    /// Its drive; nothing on another one is deleted.
    drive: Mount,
    /// The mount points when the folder was opened, if they could be read.
    mount_points: Option<std::collections::HashSet<PathBuf>>,
    /// Whether anything in it was deleted.
    removed: AtomicBool,
}

impl FolderDeletion {
    /// Opens the folder at the absolute `folder`.
    ///
    /// # Errors
    ///
    /// A path that is not absolute or holds `..`, and a folder that cannot
    /// be opened.
    pub(crate) fn open(folder: &Path) -> Result<Self, TransferError> {
        let pinned = open_parent(folder)?;
        let drive = mount_of(pinned.as_fd(), c"", AtFlags::EMPTY_PATH)?;
        Ok(Self {
            folder: folder.to_path_buf(),
            resolved: std::fs::canonicalize(folder).ok(),
            pinned,
            drive,
            mount_points: crate::sizes::mounts::read_mount_points().ok(),
            removed: AtomicBool::new(false),
        })
    }

    /// Whether [`Self::delete`] deleted anything, also inside an item it
    /// could not delete whole.
    pub(crate) fn has_removed(&self) -> bool {
        self.removed.load(Ordering::Relaxed)
    }

    /// Permanently deletes `name`, one component directly in the folder,
    /// and everything inside it, as [`delete_tree`] deletes an item whose
    /// kind the caller did not find.
    ///
    /// # Errors
    ///
    /// As [`delete_tree`]; a `name` that is not one component is refused.
    pub(crate) fn delete(&self, name: &OsStr, cancel: &Cancellation) -> Result<(), TransferError> {
        cancel.check()?;
        let is_one_component =
            !name.is_empty() && name != "." && name != ".." && !name.as_bytes().contains(&b'/');
        if !is_one_component {
            return Err(TransferError::failed(crate::i18n::gettext(
                "Choose a file or folder to delete.",
            )));
        }
        let path = self.folder.join(name);
        if let (Some(mount_points), Some(resolved)) = (&self.mount_points, &self.resolved) {
            let item = resolved.join(name);
            match first_mount_in(&item, mount_points) {
                Some(mount_point) if *mount_point == item => return Err(mount_point_refusal(&path)),
                Some(mount_point) => {
                    let inside = mount_point.strip_prefix(&item).unwrap_or(mount_point);
                    return Err(mount_inside_refusal(&path.join(inside)));
                }
                None => {}
            }
        }
        let deletion = Deletion {
            cancel: Some(cancel),
            guard: None,
            max_depth: MAX_DEPTH,
            folders: FolderAccess::MadePrivate,
            enter_root: true,
            root_identity: None,
            selected: None,
            drive: Some(self.drive),
            removed: Some(&self.removed),
        };
        deletion.delete_at(self.pinned.as_fd(), name, &path, 0, FileType::Unknown)
    }

    /// Removes the file or link `name`, one component directly in the
    /// folder; a folder of that name is refused, never entered.
    ///
    /// # Errors
    ///
    /// The system's error, also for a folder, and for a `name` that is
    /// not one component.
    pub(crate) fn remove_file(&self, name: &OsStr) -> Result<(), TransferError> {
        if name.is_empty() || name.as_bytes().contains(&b'/') {
            return Err(TransferError::failed(crate::i18n::gettext(
                "Choose a file or folder to delete.",
            )));
        }
        fs::unlinkat(self.pinned.as_fd(), name, AtFlags::empty())?;
        Ok(())
    }
}

/// Removes the staging tree at `path`, which the engine created. With
/// `created`, the tree is removed only while its name still leads to that
/// folder.
///
/// # Errors
///
/// The first item that cannot be removed, or a staging name that now leads
/// to another item; the rest stays for the caller to report.
pub(super) fn delete_staging(path: &Path, created: Option<ItemIdentity>) -> Result<(), TransferError> {
    let mut deletion = Deletion {
        cancel: None,
        guard: None,
        // The staging folder and its payload add two levels to the tree.
        max_depth: MAX_DEPTH + STAGING_LEVELS,
        folders: FolderAccess::MadePrivate,
        enter_root: true,
        root_identity: created,
        selected: None,
        drive: None,
        removed: None,
    };
    deletion.delete_path(path)
}

/// Pins the folder that contains the item, resolving symbolic links in its
/// path once, as the user's view of the path does. The descriptor is
/// `O_PATH`: it only anchors the `*at` calls below it.
fn open_parent(path: &Path) -> Result<OwnedFd, TransferError> {
    // XFER-015: GIO paths are absolute and free of `..`. Anything else means
    // the path is not the one the user saw, and `..` after a link would
    // resolve to the link target's parent, not the folder shown.
    let has_parent_reference = path.components().any(|part| part == Component::ParentDir);
    if !path.is_absolute() || has_parent_reference {
        return Err(TransferError::failed(crate::i18n::gettext(
            "Open the actual folder before deleting its contents.",
        )));
    }
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    fs::open(path, flags, Mode::empty()).map_err(|errno| {
        TransferError::failed(crate::i18n::format_message(
            "The folder {path} could not be opened for deletion. {error}",
            &[
                ("path", &path.display().to_string()),
                ("error", &std::io::Error::from(errno).to_string()),
            ],
        ))
    })
}

/// Whether folders keep their modes while they are emptied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderAccess {
    /// The user's folders are never changed; a read-only one stops the
    /// deletion.
    AsFound,
    /// The engine's own staging folders become owner-only first.
    MadePrivate,
}

/// One descriptor-pinned deletion and its rules.
struct Deletion<'a> {
    /// Stops between items once cancelled; `None` for staging cleanup.
    cancel: Option<&'a Cancellation>,
    /// Asked about every item before it is removed.
    guard: Option<&'a WriteGuard>,
    /// The deepest nesting walked.
    max_depth: usize,
    /// Whether folders are made owner-only before they are emptied.
    folders: FolderAccess,
    /// Whether the deleted item may be entered when it is a folder.
    enter_root: bool,
    /// The identity the deleted item itself must have, when known.
    root_identity: Option<ItemIdentity>,
    /// The item the user chose, when known: no other is deleted.
    selected: Option<ItemIdentity>,
    /// The mount of the folder that holds the item, once it is opened;
    /// nothing on another mount is deleted.
    drive: Option<Mount>,
    /// Set once anything is gone.
    removed: Option<&'a AtomicBool>,
}

impl Deletion<'_> {
    /// Removes `name` in `parent`, and notes that something is gone.
    fn unlink(&self, parent: BorrowedFd<'_>, name: &OsStr, flags: AtFlags) -> Result<(), Errno> {
        fs::unlinkat(parent, name, flags)?;
        if let Some(removed) = self.removed {
            removed.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Deletes the item at the absolute `path`.
    fn delete_path(&mut self, path: &Path) -> Result<(), TransferError> {
        let parent = path.parent().ok_or_else(|| {
            TransferError::failed(crate::i18n::gettext("Filesystem roots cannot be deleted."))
        })?;
        let name = path.file_name().ok_or_else(|| {
            TransferError::failed(crate::i18n::gettext("Choose a file or folder to delete."))
        })?;
        let parent_folder = open_parent(parent)?;
        self.drive = Some(mount_of(parent_folder.as_fd(), c"", AtFlags::EMPTY_PATH)?);
        self.delete_at(parent_folder.as_fd(), name, path, 0, FileType::Unknown)
    }

    /// Deletes `name` inside the pinned folder `parent`; `path` is its full
    /// path, used only for the write guard. `listed` is what the folder's
    /// listing said it is.
    fn delete_at(
        &self,
        parent: BorrowedFd<'_>,
        name: &OsStr,
        path: &Path,
        depth: usize,
        listed: FileType,
    ) -> Result<(), TransferError> {
        check_cancelled(self.cancel)?;
        if depth > self.max_depth {
            return Err(nesting_error());
        }
        if let Some(guard) = self.guard {
            guard(&super::local_tree::uri_of(path))?;
        }
        // A file or link inside the item goes in one step. unlinkat never
        // removes a folder, so one that took the name since is found out
        // here and treated as the folder it is.
        if depth > 0 && !matches!(listed, FileType::Directory | FileType::Unknown) {
            check_cancelled(self.cancel)?;
            match self.unlink(parent, name, AtFlags::empty()) {
                Err(Errno::ISDIR | Errno::PERM) => {}
                removed => return Ok(removed?),
            }
        }
        let seen = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if depth == 0 {
            // XFER-002: cleanup refuses a folder moved in under the staging
            // name; only the folder the engine created is removed.
            self.require_root_identity(&seen)?;
            if self
                .selected
                .is_some_and(|selected| !is_the_item(selected, &seen))
            {
                return Err(not_the_chosen_item(&name.to_string_lossy()));
            }
            // A file can be a mount point too (a bind mount of a file).
            self.require_same_drive(parent, name, path, depth)?;
        }
        if FileType::from_raw_mode(seen.st_mode) == FileType::Directory {
            if depth == 0 && !self.enter_root {
                // The caller found no folder here and checked nothing
                // inside it: a folder that took its place goes only while
                // it is empty.
                check_cancelled(self.cancel)?;
                self.unlink(parent, name, AtFlags::REMOVEDIR)?;
                return Ok(());
            }
            return self.delete_folder(parent, name, path, &seen, depth);
        }
        // unlinkat removes a link itself. If the name raced into a folder,
        // it fails rather than traversing or recursively removing it.
        check_cancelled(self.cancel)?;
        self.unlink(parent, name, AtFlags::empty())?;
        Ok(())
    }

    /// Empties and removes the folder `name`, which was `seen` as a folder
    /// without following links.
    fn delete_folder(
        &self,
        parent: BorrowedFd<'_>,
        name: &OsStr,
        path: &Path,
        seen: &Stat,
        depth: usize,
    ) -> Result<(), TransferError> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let folder = fs::openat(parent, name, flags, Mode::empty())?;
        let opened = fs::fstat(&folder)?;
        // XFER-015: the name was swapped for another folder between the
        // `lstat` and the open; stop before touching anything inside it.
        require_same_item(seen, &opened)?;
        // A drive mounted on this folder (also one mounted after the mount
        // table was read): the descriptor is on that drive, so stop before
        // reading anything inside it.
        self.require_drive(mount_of(folder.as_fd(), c"", AtFlags::EMPTY_PATH)?, path, depth)?;
        if self.folders == FolderAccess::MadePrivate {
            // Through the pinned descriptor, so the mode lands on this folder.
            // A file system without Unix modes (a FAT stick) refuses, and
            // the engine's own folder there is emptied as it is.
            let changed = fs::fchmod(&folder, Mode::from_raw_mode(PRIVATE_DIRECTORY_MODE));
            keep_without_modes(changed.map_err(std::io::Error::from), || Ok(opened.st_uid))?;
        }
        // Collect all child names and drop the directory stream before
        // unlinking anything: removing entries mid-iteration shifts directory
        // cursors on filesystems such as Linux `ntfs3`, skipping entries and
        // failing `rmdir` with `ENOTEMPTY`.
        let mut child_names = Vec::new();
        for entry in Dir::read_from(&folder)? {
            check_cancelled(self.cancel)?;
            let entry = entry?;
            let child_name = entry.file_name();
            if child_name == c"." || child_name == c".." {
                continue;
            }
            child_names.push((child_name.to_owned(), entry.file_type()));
        }
        for (listed, kind) in child_names {
            check_cancelled(self.cancel)?;
            let child_name = OsStr::from_bytes(listed.as_bytes());
            // Stop if the folder's name was swapped after opening. All I/O
            // still goes through its descriptor, so even a swap after this
            // check cannot redirect the next item's deletion.
            require_still_named(parent, name, &opened)?;
            self.delete_at(
                folder.as_fd(),
                child_name,
                &path.join(child_name),
                depth + 1,
                kind,
            )?;
        }
        check_cancelled(self.cancel)?;
        require_still_named(parent, name, &opened)?;
        self.unlink(parent, name, AtFlags::REMOVEDIR)?;
        Ok(())
    }

    /// Refuses to go on when `name` in `parent` is on another mount than
    /// the folder that holds the deleted item: it is a mount point.
    fn require_same_drive(
        &self,
        parent: BorrowedFd<'_>,
        name: &OsStr,
        path: &Path,
        depth: usize,
    ) -> Result<(), TransferError> {
        let mount = mount_of(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        self.require_drive(mount, path, depth)
    }

    /// Refuses `mount`, the mount of the item at `path`, unless it is the
    /// drive the deletion started on.
    fn require_drive(&self, mount: Mount, path: &Path, depth: usize) -> Result<(), TransferError> {
        match self.drive {
            Some(drive) if !drive.is_same_as(mount) => Err(if depth == 0 {
                mount_point_refusal(path)
            } else {
                contained_mount_refusal(path)
            }),
            _ => Ok(()),
        }
    }

    /// Refuses an item other than the one the engine recorded, for example
    /// another folder moved in under the staging name by someone who can
    /// write to the destination.
    fn require_root_identity(&self, seen: &Stat) -> Result<(), TransferError> {
        match self.root_identity {
            Some(expected) if expected != identity_of(seen) => Err(TransferError::failed(
                crate::i18n::gettext("Another item now has the staging folder's name. It was left in place."),
            )),
            _ => Ok(()),
        }
    }
}

/// Refuses to delete the item at `path` when the mount table shows that it
/// is a mount point or that something is mounted inside it. Nothing has
/// been deleted yet. When the mount table cannot be read, the walk's own
/// checks still keep the deletion on its drive.
fn refuse_mounts_in(path: &Path) -> Result<(), TransferError> {
    let Ok(mount_points) = crate::sizes::mounts::read_mount_points() else {
        return Ok(());
    };
    let Some(item) = resolved_item_path(path) else {
        return Ok(());
    };
    match first_mount_in(&item, &mount_points) {
        Some(mount_point) if *mount_point == item => Err(mount_point_refusal(path)),
        Some(mount_point) => {
            let inside = mount_point.strip_prefix(&item).unwrap_or(mount_point);
            Err(mount_inside_refusal(&path.join(inside)))
        }
        None => Ok(()),
    }
}

/// `path` with the symbolic links of its folder resolved, as the mount
/// table names mount points. The item itself is not followed: a link is
/// deleted as a link.
fn resolved_item_path(path: &Path) -> Option<PathBuf> {
    let folder = std::fs::canonicalize(path.parent()?).ok()?;
    Some(folder.join(path.file_name()?))
}

/// The mount point that is `item` itself, or else the first one inside it
/// in path order.
fn first_mount_in<'m>(
    item: &Path,
    mount_points: impl IntoIterator<Item = &'m PathBuf>,
) -> Option<&'m PathBuf> {
    mount_points
        .into_iter()
        .filter(|mount_point| mount_point.starts_with(item))
        .min()
}

/// The refusal to delete an item because the mount table shows a mount
/// at `path` inside it, before anything was deleted.
fn mount_inside_refusal(path: &Path) -> TransferError {
    TransferError::failed(crate::i18n::format_message(
        "A drive or share is mounted at {path}, inside the item being deleted. Nothing was \
         deleted. Unmount it first.",
        &[("path", &path.display().to_string())],
    ))
}

/// The refusal to delete a mount point.
fn mount_point_refusal(path: &Path) -> TransferError {
    TransferError::failed(crate::i18n::format_message(
        "{path} is where a drive or share is mounted, so it was not deleted. Unmount it first.",
        &[("path", &path.display().to_string())],
    ))
}

/// The refusal to enter the mount point at `path` inside the deleted item.
fn contained_mount_refusal(path: &Path) -> TransferError {
    TransferError::failed(crate::i18n::format_message(
        "A drive or share is mounted at {path}. Deleting never goes into another drive, so it \
         stopped there. Unmount it first.",
        &[("path", &path.display().to_string())],
    ))
}

#[cfg(test)]
mod mount_tests;

#[cfg(test)]
mod tests {
    //! GIO only produces absolute paths without `..`, so the integration
    //! tests in `tests/gio_node_cases/removal.rs` cannot reach the refusal
    //! of other paths; it is tested here.

    use super::*;
    use crate::test_support::temporary_folder;

    /// parity: XFER-015
    #[test]
    fn a_relative_or_dotdot_path_is_refused_before_anything_is_opened() {
        let refusal = TransferError::failed("Open the actual folder before deleting its contents.");

        let relative = open_parent(Path::new("relative")).err();
        let through_parent = open_parent(Path::new("/tmp/a/../b")).err();

        assert_eq!(relative, Some(refusal.clone()));
        assert_eq!(through_parent, Some(refusal));
    }

    /// parity: XFER-015
    #[test]
    fn an_absolute_folder_path_is_opened() {
        let root = temporary_folder();

        let opened = open_parent(root.path());

        assert!(opened.is_ok(), "{:?}", opened.err());
    }

    /// A folder that took the place of an item the caller found to be a
    /// file is never emptied: the caller checked nothing inside it.
    ///
    /// parity: XFER-015, XFER-020
    #[test]
    fn a_folder_found_as_a_file_is_removed_only_while_empty() {
        let root = temporary_folder();
        let full = root.path().join("full");
        std::fs::create_dir(&full).expect("create the folder");
        std::fs::write(full.join("kept"), b"kept").expect("write");
        let empty = root.path().join("empty");
        std::fs::create_dir(&empty).expect("create the folder");

        let full_deleted = delete_tree(
            &full,
            Some(NodeKind::File),
            None,
            &Cancellation::new(),
            None,
            None,
        );
        let empty_deleted = delete_tree(
            &empty,
            Some(NodeKind::File),
            None,
            &Cancellation::new(),
            None,
            None,
        );

        assert!(full_deleted.is_err());
        assert_eq!(std::fs::read(full.join("kept")).expect("read"), b"kept");
        assert_eq!(empty_deleted, Ok(()));
        assert!(!empty.exists());
    }

    /// parity: XFER-015
    #[test]
    fn a_folder_listing_is_closed_before_its_items_are_deleted() {
        use std::os::unix::fs::MetadataExt;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let root = temporary_folder();
        let folder = root.path().join("many");
        std::fs::create_dir(&folder).expect("create the folder");
        for index in 0..100 {
            std::fs::write(folder.join(format!("item-{index:03}")), b"data").expect("write item");
        }
        let target_meta = std::fs::metadata(&folder).expect("stat the folder");
        let target_id = (target_meta.dev(), target_meta.ino());
        let observed_fds = Arc::new(AtomicUsize::new(0));
        let recording = Arc::clone(&observed_fds);
        let guard = move |uri: &str| {
            if uri.contains("/item-") && recording.load(Ordering::Relaxed) == 0 {
                if let Ok(descriptors) = std::fs::read_dir("/proc/self/fd") {
                    let count = descriptors
                        .flatten()
                        .filter(|descriptor| {
                            std::fs::read_link(descriptor.path())
                                .and_then(std::fs::metadata)
                                .is_ok_and(|open| (open.dev(), open.ino()) == target_id)
                        })
                        .count();
                    recording.store(count, Ordering::Relaxed);
                }
            }
            Ok(())
        };

        let result = delete_tree(&folder, None, None, &Cancellation::new(), Some(&guard), None);

        assert_eq!(result, Ok(()));
        assert!(!folder.exists());
        if std::fs::read_dir("/proc/self/fd").is_ok() {
            assert_eq!(
                observed_fds.load(Ordering::Relaxed),
                1,
                "only the pinned folder descriptor should remain open while deleting children"
            );
        }
    }

    /// A Recycle Bin item that lost what is in it but could not go itself
    /// did lose something, and one that is not there did not.
    ///
    /// parity: OPS-029, OPS-042
    #[test]
    fn a_folder_says_whether_anything_in_it_was_deleted() {
        use std::os::unix::fs::PermissionsExt;

        let root = temporary_folder();
        let root = root.path();
        let files = root.join("files");
        std::fs::create_dir_all(files.join("item")).expect("a folder");
        std::fs::write(files.join("item/a.txt"), b"goes").expect("a file");
        let mode = |mode| {
            std::fs::set_permissions(&files, std::fs::Permissions::from_mode(mode)).expect("the mode");
        };
        mode(0o555);
        if std::fs::write(files.join("probe"), b"").is_ok() {
            eprintln!("skipped: this user may write every folder");
            return;
        }
        let deletion = FolderDeletion::open(&files).expect("opened");

        let missing = deletion.delete(OsStr::new("missing"), &Cancellation::new());
        assert!(missing.is_err() && !deletion.has_removed());
        let item = deletion.delete(OsStr::new("item"), &Cancellation::new());

        mode(0o755);
        assert!(item.is_err() && !files.join("item/a.txt").exists());
        assert!(deletion.has_removed());
    }
}
