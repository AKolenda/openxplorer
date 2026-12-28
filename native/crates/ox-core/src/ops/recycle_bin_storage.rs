// SPDX-License-Identifier: AGPL-3.0-only
//! Where a Recycle Bin item is kept on disk, so that deleting it for good
//! need not go through the Trash backend of `GVfs` (OPS-042, OPS-043).
//!
//! gvfsd-trash removes one item per request, and while anything watches
//! `trash:///` (the Recycle Bin view, the sidebar's full or empty icon) it
//! reads the whole Trash folder again after each change, so emptying a
//! Recycle Bin of 50,000 items took minutes, slower the more it held. The
//! freedesktop Trash specification describes the folders the backend
//! reads: an item is `$trash/files/NAME`, described by
//! `$trash/info/NAME.trashinfo`, and it leaves the Trash for good when
//! both are removed. Every program that implements the specification may
//! do that itself; the backend notices the change like any other.
//!
//! The safety rules:
//!
//! - The backend says where the item is (`standard::target-uri`); that
//!   place is used only when it is a local file directly in the `files`
//!   folder of a Trash folder the specification names for this user (the
//!   home Trash, a drive's `.Trash-$UID` or `.Trash/$UID`), and the
//!   matching `.trashinfo` is a regular file there. Anything else is
//!   deleted through the backend, as before.
//! - The item is removed with the permanent delete of the transfer engine
//!   (XFER-015): through pinned folder descriptors, never following a
//!   link, never leaving its drive.
//! - An item is deleted only while it is the one that was listed
//!   ([`StoredMark`]), compared right before: the Recycle Bin uses a name
//!   again once its item is gone.
//! - Restoring many items at once renames each back to where it was, never
//!   over another item; one that a rename cannot move, as one on another
//!   drive, goes through the backend.
//! - The item goes first and its `.trashinfo` last, so an item that could
//!   be deleted only in part stays listed, and can still be restored or
//!   deleted again.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gio::prelude::*;
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;

use super::error::OpsError;
use crate::gio_node::FolderDeletion;
use crate::location::TRASH_URI;
use crate::transfer::{keeps_inodes, Cancellation, FileNumber};

/// The `files` and `info` folders of a Trash folder.
const FILES: &str = "files";
const INFO: &str = "info";
/// The suffix of an item's description in `info`.
const TRASHINFO: &str = ".trashinfo";

/// From this many items on, where they are kept is read from one listing
/// of the Recycle Bin rather than asked of the backend one by one.
pub(super) const LISTED_FROM: usize = 64;

/// What tells a Recycle Bin item apart from another one under its name: its
/// description, which says where it came from and when, and the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMark {
    /// The description as it is written; `None` for an item without one.
    description: Option<Vec<u8>>,
    /// The file, where its number stays.
    file: Option<FileNumber>,
    /// Its size and date, only where nothing else tells it apart.
    facts: Option<(u64, SystemTime)>,
}

impl StoredMark {
    /// The mark of the item at `path`, on a drive that keeps the numbers of
    /// its files or not; `None` when it is not there, or what it takes to
    /// tell it apart cannot be read.
    fn of(path: &Path, keeps_inodes: bool) -> Option<Self> {
        let description = read_description(&description_of(path)?).ok()?;
        let file = FileNumber::of(path)?;
        let is_told_apart = description.is_some() || (keeps_inodes && file.has_age());
        let facts = if is_told_apart {
            None
        } else {
            let item = std::fs::symlink_metadata(path).ok()?;
            Some((item.len(), item.modified().ok()?))
        };
        Some(Self {
            description,
            file: keeps_inodes.then_some(file),
            facts,
        })
    }

    /// Whether the item may be the one the Recycle Bin showed as deleted
    /// from `original` at `deleted_at`: what was shown must be so.
    pub(super) fn fits(&self, original: Option<&Path>, deleted_at: Option<u64>) -> bool {
        if original.is_none() && deleted_at.is_none() {
            return true;
        }
        let Some(description) = self.description.as_deref().and_then(parsed) else {
            return false;
        };
        let is_same_time = |shown: u64| {
            let date = value_of(&description, "DeletionDate")?;
            let date = glib::DateTime::from_iso8601(&date, Some(&glib::TimeZone::local())).ok()?;
            Some(u64::try_from(date.to_unix()).ok()? == shown)
        };
        original.is_none_or(|original| is_path_of(&description, original))
            && deleted_at.is_none_or(|shown| is_same_time(shown).unwrap_or(false))
    }
}

/// The place of the description of the item kept at `path`,
/// `$trash/files/NAME`.
fn description_of(path: &Path) -> Option<PathBuf> {
    let mut name = path.file_name()?.to_owned();
    name.push(TRASHINFO);
    Some(path.parent()?.parent()?.join(INFO).join(name))
}

/// The description at `path`; `None` when there is no regular file. A link
/// is not followed.
fn read_description(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let mut file = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(file) => std::fs::File::from(file),
        Err(Errno::NOENT | Errno::LOOP) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    let mut text = Vec::new();
    file.read_to_end(&mut text)?;
    Ok(Some(text))
}

/// The description `text`, when it is one. What is no text in it, as a
/// path another program wrote unescaped, is read as a replacement sign.
fn parsed(text: &[u8]) -> Option<glib::KeyFile> {
    let description = glib::KeyFile::new();
    // GLib's strings hold no NUL, and are UTF-8.
    let text = String::from_utf8_lossy(text).replace('\0', "\u{fffd}");
    description.load_from_data(&text, glib::KeyFileFlags::NONE).ok()?;
    Some(description)
}

/// What `description` says for `key`; `None` when it says nothing.
fn value_of(description: &glib::KeyFile, key: &str) -> Option<String> {
    let value = description.value("Trash Info", key).ok()?;
    (!value.is_empty()).then(|| value.to_string())
}

/// Whether `description` says that its item was deleted from `original`.
fn is_path_of(description: &glib::KeyFile, original: &Path) -> bool {
    let Some(path) = value_of(description, "Path") else {
        return false;
    };
    let path = percent_encoding::percent_decode_str(&path).collect::<Vec<u8>>();
    let path = PathBuf::from(OsString::from_vec(path));
    if path.is_absolute() {
        path == original
    } else {
        // A drive's own Trash records it below the drive's top folder.
        original.ends_with(&path)
    }
}

/// Reads the marks of items, asking each Trash folder once whether its
/// drive keeps the numbers of its files.
#[derive(Debug, Default)]
pub(super) struct MarkReader {
    keeps_inodes: HashMap<PathBuf, Option<bool>>,
}

impl MarkReader {
    /// The mark of the item kept at `path` now, as [`StoredMark::of`].
    pub(super) fn read(&mut self, path: &Path) -> Option<StoredMark> {
        let folder = path.parent()?;
        if !self.keeps_inodes.contains_key(folder) {
            self.keeps_inodes
                .insert(folder.to_path_buf(), keeps_inodes(folder));
        }
        let keeps = (*self.keeps_inodes.get(folder)?)?;
        StoredMark::of(path, keeps)
    }
}

/// A Recycle Bin item as the Trash folder holding it keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StoredItem {
    /// The item itself, `$trash/files/NAME`.
    pub(super) file: PathBuf,
    /// Its description, `$trash/info/NAME.trashinfo`.
    pub(super) info: PathBuf,
}

impl StoredItem {
    /// The Trash folder holding the item.
    fn trash(&self) -> Option<&Path> {
        self.file.parent()?.parent()
    }

    /// What the description of the item says for `key`; `None` when it says
    /// nothing.
    fn described(&self, key: &str) -> Option<String> {
        let description = read_description(&self.info).ok()??;
        value_of(&parsed(&description)?, key)
    }

    /// Whether the item is described as deleted from `original`.
    pub(super) fn is_from(&self, original: &Path) -> bool {
        let description = read_description(&self.info).ok().flatten();
        let description = description.as_deref().and_then(parsed);
        description.is_some_and(|description| is_path_of(&description, original))
    }

    /// Whether the item is described as deleted at `time`, in seconds since
    /// the Unix epoch, as the backend read it a moment ago.
    pub(super) fn was_deleted_at(&self, time: u64) -> bool {
        let time = i64::try_from(time)
            .ok()
            .and_then(|time| glib::DateTime::from_unix_local(time).ok())
            .and_then(|time| time.format("%Y-%m-%dT%H:%M:%S").ok());
        time.is_some() && self.described("DeletionDate").as_deref() == time.as_deref()
    }

    /// What tells the item apart from one stored under its name later;
    /// `None` when any of it is missing.
    pub(super) fn mark(&self) -> Option<StoredMark> {
        let mark = StoredMark::of(&self.file, keeps_inodes(self.trash()?)?)?;
        let description = parsed(mark.description.as_deref()?)?;
        value_of(&description, "DeletionDate").map(|_| mark)
    }

    /// Moves the item to the free place `original`, then removes its
    /// description, as the backend does. Returns whether it did; if not,
    /// the item is still in the Trash and the backend moves it or says
    /// why not.
    pub(super) fn put_back(&self, original: &Path) -> bool {
        if !crate::gio_node::rename_local(&self.file, original) {
            return false;
        }
        // One left behind describes nothing, and the backend lists only
        // items that are there.
        let _ = std::fs::remove_file(&self.info);
        true
    }
}

/// Where the Recycle Bin item `item` is kept, when the backend reports a
/// place [`stored_at`] accepts; `None` sends the item through the backend.
pub(super) fn stored_item(item: &gio::File, cancel: &Cancellation) -> Option<StoredItem> {
    stored_target(&target_uri(item, cancel)?)
}

/// Where the backend says that the Recycle Bin item `item` is kept.
pub(super) fn target_uri(item: &gio::File, cancel: &Cancellation) -> Option<String> {
    let info = item
        .query_info(
            "standard::target-uri",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancel.cancellable()),
        )
        .ok()?;
    let target = info.attribute_string("standard::target-uri")?;
    Some(target.to_string())
}

/// [`stored_at`] for the place `target_uri` the backend reported.
pub(super) fn stored_target(target_uri: &str) -> Option<StoredItem> {
    stored_path(&gio::File::for_uri(target_uri).path()?)
}

/// [`stored_at`] for this user.
fn stored_path(path: &Path) -> Option<StoredItem> {
    stored_at(
        path,
        &crate::integration::host_data_home(),
        rustix::process::getuid().as_raw(),
    )
}

/// The item at `path` with its description, when `path` is directly in
/// the `files` folder of a Trash folder of the user `uid` (the home Trash
/// under `data_home`, a drive's `.Trash-$UID` or `.Trash/$UID`) and its
/// `.trashinfo` is a regular file, not a link.
pub(super) fn stored_at(path: &Path, data_home: &Path, uid: u32) -> Option<StoredItem> {
    if !path.is_absolute() || path.components().any(|part| part.as_os_str() == "..") {
        return None;
    }
    let name = path.file_name()?;
    let files = path.parent()?;
    if files.file_name()? != FILES {
        return None;
    }
    let trash = files.parent()?;
    if !is_trash_folder(trash, data_home, uid) {
        return None;
    }
    let mut info_name = OsString::from(name);
    info_name.push(TRASHINFO);
    let info = trash.join(INFO).join(info_name);
    let described = std::fs::symlink_metadata(&info).ok()?;
    described.file_type().is_file().then(|| StoredItem {
        file: path.to_path_buf(),
        info,
    })
}

/// Whether `trash` is a Trash folder the freedesktop Trash specification
/// names for the user `uid`: `$XDG_DATA_HOME/Trash`, `$topdir/.Trash-$uid`
/// or `$topdir/.Trash/$uid`.
fn is_trash_folder(trash: &Path, data_home: &Path, uid: u32) -> bool {
    if trash == data_home.join("Trash") {
        return true;
    }
    let Some(name) = trash.file_name() else {
        return false;
    };
    let uid = uid.to_string();
    if name == format!(".Trash-{uid}").as_str() {
        return true;
    }
    name == uid.as_str()
        && trash
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|parent| parent == ".Trash")
}

/// Where each item of the Recycle Bin is kept, by its `trash:///` URI,
/// from one listing; `None` when the Recycle Bin cannot be listed, and an
/// item missing from the map is asked about by itself.
///
/// # Errors
///
/// Only a cancellation.
pub(super) fn listed_targets(cancel: &Cancellation) -> Result<HashMap<String, String>, OpsError> {
    cancel.check()?;
    let bin = gio::File::for_uri(TRASH_URI);
    let Ok(listing) = bin.enumerate_children(
        "standard::name,standard::target-uri",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel.cancellable()),
    ) else {
        cancel.check()?;
        return Ok(HashMap::new());
    };
    let mut targets = HashMap::new();
    loop {
        cancel.check()?;
        // What the listing read before it failed stays valid.
        let Ok(Some(info)) = listing.next_file(Some(cancel.cancellable())) else {
            break;
        };
        if let Some(target) = info.attribute_string("standard::target-uri") {
            targets.insert(listing.child(&info).uri().to_string(), target.to_string());
        }
    }
    // Closing only releases the listing; what was read stays valid.
    let _ = listing.close(gio::Cancellable::NONE);
    cancel.check()?;
    Ok(targets)
}

/// Deletes Recycle Bin items from their Trash folders on disk, opening
/// each Trash folder's `files` and `info` once for all of its items.
#[derive(Default)]
pub(super) struct StoreDeleter {
    /// The opened `files` and `info` of each Trash folder, `None` where
    /// one could not be opened.
    folders: HashMap<PathBuf, Option<(FolderDeletion, FolderDeletion)>>,
    marks: MarkReader,
}

/// The order in which to delete the items kept at `places`, as positions in
/// it: by the names their Trash folders keep them under, in byte order,
/// those whose place is not known first in their own order. The Trash
/// backend of `GVfs` keeps its record of a Trash folder sorted by name
/// and looks each removed name up from the start of it; in any other
/// order, a backend watching 50,000 removals spent minutes looking
/// them up, listing items that were gone meanwhile.
pub(super) fn deletion_order(places: &[Option<&Path>]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..places.len()).collect();
    order.sort_by_key(|&index| places[index].and_then(Path::file_name));
    order
}

impl StoreDeleter {
    /// Deletes the item kept at `path` for good from its Trash folder,
    /// when it is still the one marked `mark`: the item, with everything in
    /// it, through the transfer engine's pinned permanent delete
    /// (XFER-015), then its description. The mark is compared right before
    /// that. `Ok(false)` when the item is still that one but not kept where
    /// [`stored_at`] accepts, or its Trash folder cannot be opened: then the
    /// backend deletes it.
    ///
    /// # Errors
    ///
    /// Another item at the place, or none. The item's failure, which leaves
    /// its description, so it stays listed; a description that cannot be
    /// removed.
    pub(super) fn delete(
        &mut self,
        path: &Path,
        mark: &StoredMark,
        cancel: &Cancellation,
    ) -> Result<bool, OpsError> {
        let stored = stored_path(path);
        let opened = stored.as_ref().and_then(|stored| {
            let trash = stored.trash()?;
            if !self.folders.contains_key(trash) {
                let files = FolderDeletion::open(&trash.join(FILES)).ok();
                let info = FolderDeletion::open(&trash.join(INFO)).ok();
                self.folders.insert(trash.to_path_buf(), files.zip(info));
            }
            self.folders.get(trash)?.as_ref()
        });
        // Last of all, so that the time in which another program could put
        // another item there is as short as it can be.
        if self.marks.read(path).as_ref() != Some(mark) {
            return Err(gone_from_recycle_bin());
        }
        let Some((stored, (files, info))) = stored.as_ref().zip(opened) else {
            return Ok(false);
        };
        delete_stored(stored, files, info, cancel).map(|()| true)
    }
}

/// The error for an item that is not in the Recycle Bin any more.
pub(super) fn gone_from_recycle_bin() -> OpsError {
    OpsError::NotFound(crate::i18n::gettext("It is no longer in the Recycle Bin."))
}

/// Deletes `stored` with the opened `files` and `info` of its Trash
/// folder: the item first, then its description.
fn delete_stored(
    stored: &StoredItem,
    files: &FolderDeletion,
    info: &FolderDeletion,
    cancel: &Cancellation,
) -> Result<(), OpsError> {
    let (Some(name), Some(description)) = (stored.file.file_name(), stored.info.file_name()) else {
        return Err(OpsError::failed(crate::i18n::gettext(
            "Choose a file or folder to delete.",
        )));
    };
    files.delete(name, cancel)?;
    match info.remove_file(description) {
        Err(crate::transfer::TransferError::NotFound(_)) | Ok(()) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UID: u32 = 1000;

    fn delete_for_test(stored: &StoredItem) -> Result<(), OpsError> {
        let trash = stored.trash().unwrap();
        let files = FolderDeletion::open(&trash.join(FILES)).unwrap();
        let info = FolderDeletion::open(&trash.join(INFO)).unwrap();
        delete_stored(stored, &files, &info, &Cancellation::new())
    }

    fn trash_with(root: &Path, trash: &Path, name: &str) -> PathBuf {
        let _ = root;
        std::fs::create_dir_all(trash.join(FILES)).unwrap();
        std::fs::create_dir_all(trash.join(INFO)).unwrap();
        let file = trash.join(FILES).join(name);
        std::fs::write(&file, b"old").unwrap();
        std::fs::write(
            trash.join(INFO).join(format!("{name}{TRASHINFO}")),
            b"[Trash Info]\n",
        )
        .unwrap();
        file
    }

    #[test]
    fn items_of_the_trash_folders_the_specification_names_are_found_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let home = trash_with(root.path(), &data.join("Trash"), "report.txt");
        let drive = trash_with(root.path(), &root.path().join("usb/.Trash-1000"), "photo.jpg");
        let shared = trash_with(root.path(), &root.path().join("disk/.Trash/1000"), "notes.txt");

        for file in [home, drive, shared] {
            let stored = stored_at(&file, &data, UID).expect("a Trash item");
            assert_eq!(stored.file, file);
            let mut info = file.file_name().unwrap().to_owned();
            info.push(TRASHINFO);
            assert_eq!(
                stored.info,
                file.parent().unwrap().parent().unwrap().join(INFO).join(info)
            );
        }
    }

    #[test]
    fn anything_else_is_left_to_the_backend() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        // Another user's Trash, a folder merely called Trash, and an item
        // not directly in files.
        let other = trash_with(root.path(), &root.path().join("usb/.Trash-1001"), "a.txt");
        let named = trash_with(root.path(), &root.path().join("Documents/Trash"), "b.txt");
        let wrong_owner = trash_with(root.path(), &root.path().join("disk/Trash/1000"), "c.txt");
        let home = data.join("Trash");
        let nested = trash_with(root.path(), &home, "folder");
        std::fs::remove_file(&nested).unwrap();
        std::fs::create_dir(&nested).unwrap();
        let inside = nested.join("inside.txt");
        std::fs::write(&inside, b"x").unwrap();
        // No description, or one that is a link.
        let undescribed = home.join(FILES).join("d.txt");
        std::fs::write(&undescribed, b"x").unwrap();
        let linked = home.join(FILES).join("e.txt");
        std::fs::write(&linked, b"x").unwrap();
        std::os::unix::fs::symlink(
            home.join(INFO).join("folder.trashinfo"),
            home.join(INFO).join("e.txt.trashinfo"),
        )
        .unwrap();

        for path in [other, named, wrong_owner, inside, undescribed, linked] {
            assert_eq!(stored_at(&path, &data, UID), None, "{}", path.display());
        }
        assert_eq!(stored_at(Path::new("relative/files/a"), &data, UID), None);
        assert_eq!(stored_at(&home.join("files/../files/a"), &data, UID), None);
    }

    #[test]
    fn a_stored_item_goes_with_everything_in_it_then_its_description() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let home = data.join("Trash");
        let folder = trash_with(root.path(), &home, "Old project");
        std::fs::remove_file(&folder).unwrap();
        std::fs::create_dir_all(folder.join("inner")).unwrap();
        std::fs::write(folder.join("inner/a.txt"), b"a").unwrap();
        // A link inside is removed as a link; what it points at stays.
        let outside = root.path().join("keep.txt");
        std::fs::write(&outside, b"keep").unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("link")).unwrap();
        let stored = stored_at(&folder, &data, UID).unwrap();

        delete_for_test(&stored).unwrap();

        assert!(!folder.exists());
        assert!(!stored.info.exists());
        assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
    }

    #[test]
    fn listed_items_are_deleted_in_the_byte_order_of_their_stored_names() {
        let names = ["b.txt", "été.txt", "a b.txt", "Z.txt"];
        let places = names.map(|name| Path::new("/home/user/.local/share/Trash/files").join(name));
        let mut listed: Vec<Option<&Path>> = places.iter().map(|place| Some(place.as_path())).collect();
        listed.insert(1, None);

        // "Z" < "a b" < "b" < "été" in bytes; the unlisted item goes first.
        assert_eq!(deletion_order(&listed), [1, 4, 3, 0, 2]);
    }

    /// Every item has a mark, also one without a description or on a drive
    /// that keeps no file numbers, and another item under its name has
    /// another one.
    #[test]
    fn another_item_under_the_name_has_another_mark() {
        let root = tempfile::tempdir().unwrap();
        let trash = root.path().join("Trash");
        for keeps_inodes in [true, false] {
            for described in [true, false] {
                let case = format!("numbers {keeps_inodes}, described {described}");
                let file = trash_with(root.path(), &trash, "report.txt");
                let info = description_of(&file).unwrap();
                let describe = |from: &str| {
                    let text = format!("[Trash Info]\nPath=/{from}/report.txt\n");
                    std::fs::write(&info, text).unwrap();
                };
                if described {
                    describe("a");
                } else {
                    std::fs::remove_file(&info).unwrap();
                }
                let mark = StoredMark::of(&file, keeps_inodes);
                assert!(mark.is_some(), "{case}");
                assert_eq!(StoredMark::of(&file, keeps_inodes), mark, "{case}");
                std::fs::write(root.path().join("other"), b"another one").unwrap();
                std::fs::rename(root.path().join("other"), &file).unwrap();
                if described {
                    describe("b");
                }
                assert_ne!(StoredMark::of(&file, keeps_inodes), mark, "{case}");
                std::fs::remove_file(&file).unwrap();
                assert_eq!(StoredMark::of(&file, keeps_inodes), None, "{case}");
            }
        }
    }

    /// An item is the one shown when its description says what was shown.
    #[test]
    fn an_item_fits_what_was_shown_of_it() {
        let root = tempfile::tempdir().unwrap();
        let file = trash_with(root.path(), &root.path().join("Trash"), "report.txt");
        let text = "[Trash Info]\nPath=/srv/My%20notes/report.txt\nDeletionDate=2026-05-04T03:02:01\n";
        std::fs::write(description_of(&file).unwrap(), text).unwrap();
        let mark = StoredMark::of(&file, true).unwrap();
        let shown = glib::DateTime::from_local(2026, 5, 4, 3, 2, 1.0)
            .unwrap()
            .to_unix();
        let shown = u64::try_from(shown).unwrap();
        let from = Path::new("/srv/My notes/report.txt");
        assert!(mark.fits(Some(from), Some(shown)));
        assert!(mark.fits(None, None) && mark.fits(Some(from), None));
        assert!(!mark.fits(Some(from), Some(shown + 1)));
        assert!(!mark.fits(Some(Path::new("/srv/report.txt")), Some(shown)));
        let bare = StoredMark {
            description: None,
            ..mark
        };
        assert!(!bare.fits(Some(from), None) && bare.fits(None, None));
    }

    #[test]
    fn read_only_folders_inside_a_trashed_folder_go_too() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let folder = trash_with(root.path(), &data.join("Trash"), "Read-only inside");
        std::fs::remove_file(&folder).unwrap();
        let locked = folder.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(locked.join("read-only.txt"), b"kept").unwrap();
        std::fs::set_permissions(
            locked.join("read-only.txt"),
            std::fs::Permissions::from_mode(0o444),
        )
        .unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        let stored = stored_at(&folder, &data, UID).unwrap();

        let result = delete_for_test(&stored);

        if locked.exists() {
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        result.unwrap();
        assert!(!folder.exists());
        assert!(!stored.info.exists());
    }

    #[test]
    fn an_item_deleted_only_in_part_keeps_its_description() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let folder = trash_with(root.path(), &data.join("Trash"), "Too deep");
        std::fs::remove_file(&folder).unwrap();
        // Deeper than any deletion walks.
        let mut deepest = folder.clone();
        for _ in 0..=crate::transfer::MAX_DEPTH {
            deepest.push("d");
        }
        std::fs::create_dir_all(&deepest).unwrap();
        std::fs::write(deepest.join("deep.txt"), b"deep").unwrap();
        let stored = stored_at(&folder, &data, UID).unwrap();

        let result = delete_for_test(&stored);

        assert!(result.is_err());
        assert!(deepest.join("deep.txt").exists());
        assert!(stored.info.exists(), "the item stays listed");
    }

    /// An item whose description lacks the path or the date, or that is not
    /// there itself, is never taken for the one it was.
    #[test]
    fn an_item_with_a_missing_fact_is_no_match() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let file = trash_with(root.path(), &data.join("Trash"), "report.txt");
        let stored = stored_at(&file, &data, UID).expect("a Trash item");
        let original = root.path().join("report.txt");
        let describe = |text: String| std::fs::write(&stored.info, format!("[Trash Info]\n{text}")).unwrap();
        let path = format!("Path={}\n", original.display());
        describe(format!("{path}DeletionDate=2026-05-04T03:02:01\n"));
        assert!(stored.is_from(&original) && stored.mark().is_some());
        describe(path.clone());
        assert!(stored.mark().is_none() && !stored.was_deleted_at(0));
        describe(format!("{path}DeletionDate=\n"));
        assert!(stored.mark().is_none());
        describe("Path=\nDeletionDate=2026-05-04T03:02:01\n".to_owned());
        assert!(!stored.is_from(&original));
        describe("DeletionDate=2026-05-04T03:02:01\n".to_owned());
        assert!(!stored.is_from(&original));
        std::fs::remove_file(&file).unwrap();
        assert!(stored.mark().is_none());
    }
}
