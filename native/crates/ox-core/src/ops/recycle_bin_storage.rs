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
//! - Restoring renames each item back to where it was, never over another
//!   item; one that a rename cannot move, as one on another drive, goes
//!   through the backend. A Trash folder that is a link, or on a drive one
//!   that is not the user's own or is in a `.Trash` without the sticky bit,
//!   and a description that is not plain are left to the backend too
//!   ([`StoreFinder`]). The item is compared with its mark right before,
//!   as before a deletion, and another one there is never moved, neither
//!   by the rename nor by the backend after it.
//! - The item goes first and its `.trashinfo` last, so an item that could
//!   be deleted only in part stays listed, and can still be restored or
//!   deleted again.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirEntryExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gio::prelude::*;
use rustix::fs::{Mode, OFlags, RenameFlags, CWD};
use rustix::io::Errno;

use super::error::OpsError;
use super::recycle_bin::RecycledItem;
use crate::gio_node::{FolderDeletion, GioNode};
use crate::location::TRASH_URI;
use crate::transfer::{keeps_inodes, Cancellation, FileNumber};

/// The `files` and `info` folders of a Trash folder.
const FILES: &str = "files";
const INFO: &str = "info";
/// The suffix of an item's description in `info`.
const TRASHINFO: &str = ".trashinfo";
/// The folder at the top of a drive holding a Trash folder for each user,
/// and the bit of its mode that keeps them from each other.
const SHARED: &str = ".Trash";
const STICKY: u32 = 0o1000;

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

    /// Whether the item with this mark is the one at `path` now.
    pub(super) fn is_at(&self, path: &Path) -> bool {
        Self::of(path, self.file.is_some()).as_ref() == Some(self)
    }

    /// Whether the description is written as the specification says, so that
    /// this app certainly reads the same in it as the backend: any program
    /// that puts an item there writes it so.
    fn is_plain(&self) -> bool {
        let description = self.description.as_deref().unwrap_or_default();
        let path = plain_value(description, "Path").and_then(|path| unescaped(&path));
        path.is_some_and(|path| has_plain_names(&path))
            && plain_value(description, "DeletionDate").is_some_and(|date| is_plain_date(&date))
    }

    /// Whether the item may be the one the Recycle Bin showed as deleted
    /// from `original` on `date`: what was shown must be so. The date is
    /// compared as it is written, which has no time zone: read as a time, it
    /// would be another one once the computer's zone changes.
    pub(super) fn fits(&self, original: Option<&Path>, date: Option<&str>) -> bool {
        if original.is_none() && date.is_none() {
            return true;
        }
        let Some(description) = self.description.as_deref().and_then(parsed) else {
            return false;
        };
        original.is_none_or(|original| is_path_of(&description, original))
            && date.is_none_or(|date| value_of(&description, "DeletionDate").as_deref() == Some(date))
    }
}

/// The place of the description of the item kept at `path`,
/// `$trash/files/NAME`.
fn description_of(path: &Path) -> Option<PathBuf> {
    let mut name = path.file_name()?.to_owned();
    name.push(TRASHINFO);
    Some(path.parent()?.parent()?.join(INFO).join(name))
}

/// The description at `path`; `None` when there is no regular file, also
/// because an item's name leaves no room for `.trashinfo` after it. A link is
/// not followed.
fn read_description(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let mut file = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(file) => std::fs::File::from(file),
        Err(Errno::NOENT | Errno::LOOP | Errno::NAMETOOLONG) => return Ok(None),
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

/// What the description `text` says for `key`, when it is written so that the
/// backend certainly reads the same: as text, without the escapes of a key
/// file.
fn plain_value(text: &[u8], key: &str) -> Option<String> {
    let is_text = std::str::from_utf8(text).is_ok() && !text.contains(&0);
    let description = parsed(text).filter(|_| is_text)?;
    value_of(&description, key).filter(|value| !value.contains('\\'))
}

/// Whether `date` is written as `2026-05-04T03:02:01`.
fn is_plain_date(date: &str) -> bool {
    const FORM: &[u8] = b"0000-00-00T00:00:00";
    date.len() == FORM.len()
        && date.bytes().zip(FORM).all(|(is, form)| match form {
            b'0' => is.is_ascii_digit(),
            _ => is == *form,
        })
}

/// Whether every name in the path `path` is an ordinary one.
fn has_plain_names(path: &[u8]) -> bool {
    path.strip_prefix(b"/")
        .unwrap_or(path)
        .split(|byte| *byte == b'/')
        .all(|name| !matches!(name, b"" | b"." | b".."))
}

/// The bytes of `value`, percent-encoded as the backend decodes it; `None`
/// where it would refuse: a `%` without two digits, or an encoded NUL.
fn unescaped(value: &str) -> Option<Vec<u8>> {
    let is_valid = value.split('%').skip(1).all(|part| {
        let digits = part.as_bytes().get(..2);
        digits.is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit) && digits != b"00")
    });
    is_valid.then(|| percent_encoding::percent_decode_str(value).collect())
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

    /// The item as a local file.
    pub(super) fn node(&self) -> GioNode {
        GioNode::from_file(gio::File::for_path(&self.file))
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

    /// The path that `description`, the item's, says it was deleted from, as the
    /// backend reads it; `None` when that is not certain: a description
    /// that is damaged, escaped in another way than the specification's, or
    /// names no plain path.
    fn original(&self, description: &[u8]) -> Option<PathBuf> {
        let path = plain_value(description, "Path")?;
        let path = PathBuf::from(OsString::from_vec(unescaped(&path)?));
        if !has_plain_names(path.as_os_str().as_bytes()) {
            return None;
        }
        if path.is_absolute() {
            return Some(path);
        }
        // A drive's own Trash records it below the drive's top folder.
        let trash = self.trash()?;
        let folder = trash.parent()?;
        let top = match trash.file_name()?.as_bytes() {
            name if name.starts_with(b".Trash-") => folder,
            _ if folder.file_name()? == SHARED => folder.parent()?,
            _ => return None,
        };
        Some(top.join(path))
    }

    /// When the item is described as deleted, in seconds since the Unix epoch.
    pub(super) fn deleted_at(&self) -> Option<u64> {
        let date = self.described("DeletionDate")?;
        let time = glib::DateTime::from_iso8601(&date, Some(&glib::TimeZone::local())).ok()?;
        u64::try_from(time.to_unix()).ok()
    }

    /// Whether no other name leads to the item's file: then that file is this
    /// item, and no other one in the Trash.
    pub(super) fn has_one_name(&self) -> bool {
        std::fs::symlink_metadata(&self.file).is_ok_and(|item| item.is_dir() || item.nlink() == 1)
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
    /// why not. The kernel checks the name and renames in one step, so an
    /// item another program put there a moment ago is never replaced.
    ///
    /// The backend moves no desktop metadata with a restored item, so none
    /// is asked about here.
    ///
    /// # Errors
    ///
    /// Another item here than the one marked `mark`, or none: it is not
    /// moved, and must not be by the backend either, which moves whatever is
    /// at the address. Compared last of all, so that the time in which
    /// another program could put another item here is as short as it can be.
    pub(super) fn put_back(&self, original: &Path, mark: Option<&StoredMark>) -> Result<bool, OpsError> {
        let is_still = || mark.is_none_or(|mark| mark.is_at(&self.file));
        if !is_still() {
            return Err(gone_from_recycle_bin());
        }
        if rustix::fs::renameat_with(CWD, &self.file, CWD, original, RenameFlags::NOREPLACE).is_err() {
            return if is_still() {
                Ok(false)
            } else {
                Err(gone_from_recycle_bin())
            };
        }
        // One left behind describes nothing, and the backend lists only
        // items that are there.
        let _ = std::fs::remove_file(&self.info);
        Ok(true)
    }
}

#[cfg(test)]
thread_local! {
    /// How often [`target_uri`] asked the backend on this thread.
    static ASKED_HERE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Where the Recycle Bin item `item` is kept, when the backend reports a
/// place [`stored_at`] accepts; `None` sends the item through the backend.
pub(super) fn stored_item(item: &gio::File, cancel: &Cancellation) -> Option<StoredItem> {
    stored_target(&target_uri(item, cancel)?)
}

/// Where the backend says that the Recycle Bin item `item` is kept.
pub(super) fn target_uri(item: &gio::File, cancel: &Cancellation) -> Option<String> {
    #[cfg(test)]
    ASKED_HERE.with(|asked| asked.set(asked.get() + 1));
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
            .is_some_and(|parent| parent == SHARED)
}

/// A Recycle Bin item found in the Trash folder holding it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FoundItem {
    /// Where it is kept.
    pub(super) stored: StoredItem,
    /// What tells it apart from another one there later.
    pub(super) mark: StoredMark,
    /// The path that very item was deleted from.
    pub(super) original: PathBuf,
}

/// Which item a Recycle Bin address is expected to hold, seen once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Seen {
    /// The one with this mark.
    Item(StoredMark),
    /// One whose mark cannot be read, or none.
    Unmarked,
    /// Another one than was shown there: whatever it is, it is not to be
    /// touched.
    Another,
}

/// Finds Recycle Bin items in the Trash folders holding them, for one run
/// over them, so that restoring one costs no request to the backend.
///
/// The backend names an item of the home Trash after its file there, but
/// for a name that starts with `\` or `` ` ``, and starts every item of a
/// drive's Trash with `\`. So once it said that one item of the home Trash
/// is where this process looks for it, the others are read there without
/// asking. Any other item is where the backend says.
pub(super) struct StoreFinder {
    data_home: PathBuf,
    uid: u32,
    /// Whether the backend keeps the home Trash where `data_home` is, once
    /// it said so.
    home: Option<bool>,
    /// Where the items of drives are kept, by URI, when there are many.
    targets: HashMap<String, String>,
    /// Whether each Trash folder is one to take items out of directly.
    trusted: HashMap<PathBuf, bool>,
    marks: MarkReader,
}

impl StoreFinder {
    /// A finder for a run over the items `uris`.
    ///
    /// # Errors
    ///
    /// Only a cancellation.
    pub(super) fn new<'a>(
        uris: impl Iterator<Item = &'a str>,
        cancel: &Cancellation,
    ) -> Result<Self, OpsError> {
        let elsewhere = uris.filter(|uri| home_name(&gio::File::for_uri(uri)).is_none());
        let targets = if elsewhere.count() >= LISTED_FROM {
            listed_targets(cancel)?
        } else {
            HashMap::new()
        };
        Ok(Self {
            data_home: crate::integration::host_data_home(),
            uid: rustix::process::getuid().as_raw(),
            home: None,
            targets,
            trusted: HashMap::new(),
            marks: MarkReader::default(),
        })
    }

    /// The item at `uri`, directly in the Recycle Bin, as its Trash folder
    /// has it now; `None` leaves it to the backend.
    pub(super) fn find(&mut self, uri: &str, cancel: &Cancellation) -> Option<FoundItem> {
        let path = self.place(uri, cancel)?;
        let stored = stored_at(&path, &self.data_home, self.uid)?;
        let trash = stored.trash()?;
        let trusted = self.trusted.get(trash).copied().unwrap_or_else(|| {
            let trusted = is_trusted(trash, self.uid);
            self.trusted.insert(trash.to_path_buf(), trusted);
            trusted
        });
        if !trusted {
            return None;
        }
        // The path is read from the description that is part of the mark, so
        // that no other item's is taken for this one's.
        let mark = self.marks.read(&path)?;
        let original = stored.original(mark.description.as_deref()?)?;
        Some(FoundItem {
            stored,
            mark,
            original,
        })
    }

    /// The mark of the item at `uri` now, wherever it is kept.
    pub(super) fn mark(&mut self, uri: &str, cancel: &Cancellation) -> Option<StoredMark> {
        let path = self.place(uri, cancel)?;
        self.marks.read(&path)
    }

    /// The item at `uri` now, for [`Self::is_still`]. With `shown`, only
    /// when it is the one the Recycle Bin showed.
    pub(super) fn see(&mut self, uri: &str, shown: Option<&RecycledItem>, cancel: &Cancellation) -> Seen {
        let Some(mark) = self.mark(uri, cancel) else {
            return Seen::Unmarked;
        };
        let is_shown = shown.is_none_or(|shown| {
            mark.fits(shown.original_path.as_deref(), shown.deletion_date.as_deref())
                // Only the backend reads a description that is not plain as
                // it was shown.
                || (!mark.is_plain() && shown.is_listed(cancel))
        });
        if is_shown {
            Seen::Item(mark)
        } else {
            Seen::Another
        }
    }

    /// Whether the item at `uri` is the one `seen` there.
    pub(super) fn is_still(&mut self, uri: &str, seen: &Seen, cancel: &Cancellation) -> bool {
        match seen {
            Seen::Item(mark) => self.mark(uri, cancel).as_ref() == Some(mark),
            // The backend says what is wrong with it.
            Seen::Unmarked => self.mark(uri, cancel).is_none(),
            Seen::Another => false,
        }
    }

    /// The file that holds the item at `uri`, or would.
    fn place(&mut self, uri: &str, cancel: &Cancellation) -> Option<PathBuf> {
        let item = gio::File::for_uri(uri);
        let home = home_name(&item)
            .filter(|_| self.home != Some(false))
            .map(|name| self.data_home.join("Trash").join(FILES).join(name));
        if self.home == Some(true) && home.is_some() {
            return home;
        }
        let target = match self.targets.get(uri) {
            Some(target) => target.clone(),
            None => target_uri(&item, cancel)?,
        };
        let path = gio::File::for_uri(&target).path()?;
        if let Some(home) = home {
            self.home = Some(path == home);
        }
        Some(path)
    }
}

/// The item of the home Trash that is the file `number`, which was at
/// `original` until a moment ago, with its mark ([`all_in_home_trash`]).
pub(super) fn stored_in_home_trash(number: FileNumber, original: &Path) -> Option<(StoredItem, StoredMark)> {
    all_in_home_trash(&[(number, original)]).pop()?
}

/// The items of the home Trash that are the files of `wanted`, each with the
/// path it was deleted from, with their marks: each looked for under its own
/// name, then all the others in one pass over the names and numbers there.
///
/// The backend is not asked: it hears of a change in the Trash folder a
/// moment late, so it may know nothing yet of an item that just came, and
/// still list one that is gone.
///
/// `None` for one that is not certainly there, as an item of another drive is
/// not, or one whose drive does not tell its files apart.
pub(super) fn all_in_home_trash(wanted: &[(FileNumber, &Path)]) -> Vec<Option<(StoredItem, StoredMark)>> {
    let mut found = vec![None; wanted.len()];
    let data_home = crate::integration::host_data_home();
    let uid = rustix::process::getuid().as_raw();
    let trash = data_home.join("Trash");
    let files = trash.join(FILES);
    if !is_trusted(&trash, uid) || keeps_inodes(&files) != Some(true) {
        return found;
    }
    let item_at = |path: &Path, (number, original): (FileNumber, &Path)| {
        let is_it = number.has_age() && FileNumber::of(path) == Some(number);
        let stored = is_it.then(|| stored_at(path, &data_home, uid))??;
        let mark = stored.mark()?;
        (mark.file == Some(number) && stored.is_from(original)).then_some((stored, mark))
    };
    let mut elsewhere: HashMap<u64, Vec<usize>> = HashMap::new();
    for (index, &(number, original)) in wanted.iter().enumerate() {
        found[index] = original
            .file_name()
            .and_then(|name| item_at(&files.join(name), (number, original)));
        if found[index].is_none() {
            elsewhere.entry(number.inode()).or_default().push(index);
        }
    }
    if elsewhere.is_empty() {
        return found;
    }
    let Ok(items) = std::fs::read_dir(&files) else {
        return found;
    };
    for item in items.flatten() {
        for &index in elsewhere.get(&item.ino()).into_iter().flatten() {
            if found[index].is_none() {
                found[index] = item_at(&item.path(), wanted[index]);
            }
        }
    }
    found
}

/// The name of the file holding the Recycle Bin item `item` when it is in
/// the home Trash; `None` when it is in another or under a changed name.
pub(super) fn home_name(item: &gio::File) -> Option<PathBuf> {
    let name = item.basename()?;
    let first = *name.as_os_str().as_bytes().first()?;
    (!matches!(first, b'\\' | b'`')).then_some(name)
}

/// Whether items may be taken straight out of the Trash folder `trash` of
/// the user `uid`: it, its `files` and its `info` are folders, not links,
/// and on a drive it is the user's own, in a `.Trash` that is a folder with
/// the sticky bit when it is in one, as the specification asks.
fn is_trusted(trash: &Path, uid: u32) -> bool {
    let folder = |path: &Path| {
        std::fs::symlink_metadata(path)
            .ok()
            .filter(std::fs::Metadata::is_dir)
    };
    let (Some(own), Some(_), Some(_)) = (
        folder(trash),
        folder(&trash.join(FILES)),
        folder(&trash.join(INFO)),
    ) else {
        return false;
    };
    if trash.file_name().is_some_and(|name| name == "Trash") {
        return true;
    }
    let shared = trash
        .parent()
        .filter(|parent| parent.file_name().is_some_and(|name| name == SHARED));
    own.uid() == uid
        && shared.is_none_or(|shared| folder(shared).is_some_and(|shared| shared.mode() & STICKY != 0))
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

/// Whether the item kept at `target_uri`, as the backend said, is certainly
/// another file than `number`.
pub(super) fn is_another_file(target_uri: &str, number: FileNumber) -> bool {
    let Some(path) = gio::File::for_uri(target_uri).path() else {
        return false;
    };
    let now = FileNumber::of(&path).filter(|now| now.has_age() && keeps_inodes(&path) == Some(true));
    now.is_some_and(|now| now != number)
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
    use crate::ops::context::OperationContext;
    use crate::ops::recycle_bin::put_back_just_trashed;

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
        let shown = "2026-05-04T03:02:01";
        let from = Path::new("/srv/My notes/report.txt");
        assert!(mark.fits(Some(from), Some(shown)));
        assert!(mark.fits(None, None) && mark.fits(Some(from), None));
        assert!(!mark.fits(Some(from), Some("2026-05-04T03:02:02")));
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

    /// Where an item was deleted from is read as the backend reads it, and
    /// anything that is not plain is left to the backend.
    ///
    /// parity: OPS-041
    #[test]
    fn only_a_plain_origin_is_read_from_a_description() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let usb = root.path().join("usb");
        let home = trash_with(root.path(), &data.join("Trash"), "a.txt");
        let drive = trash_with(root.path(), &usb.join(".Trash-1000"), "a.txt");
        let shared = trash_with(root.path(), &usb.join(".Trash/1000"), "a.txt");
        let origin = |file: &Path, path: &[u8]| {
            let stored = stored_at(file, &data, UID).unwrap();
            let text = [b"[Trash Info]\nPath=".as_slice(), path, b"\n"].concat();
            std::fs::write(&stored.info, text).unwrap();
            stored.original(&std::fs::read(&stored.info).unwrap())
        };
        let path = |bytes: &[u8]| Some(PathBuf::from(OsString::from_vec(bytes.to_vec())));

        assert_eq!(origin(&home, b"/w/a%20b%25.txt"), path(b"/w/a b%.txt"));
        assert_eq!(origin(&home, b"/w/caf%E9%0A.txt"), path(b"/w/caf\xe9\n.txt"));
        assert_eq!(
            origin(&home, "/w/\u{e9}t\u{e9}".as_bytes()),
            path("/w/\u{e9}t\u{e9}".as_bytes())
        );
        assert_eq!(origin(&drive, b"Notes/a.txt"), Some(usb.join("Notes/a.txt")));
        assert_eq!(origin(&shared, b"Notes/a.txt"), Some(usb.join("Notes/a.txt")));
        assert_eq!(origin(&drive, b"/w/a.txt"), path(b"/w/a.txt"));
        for odd in [
            b"".as_slice(),
            b"/",
            b"/w/",
            b"/w//a.txt",
            b"/w/./a.txt",
            b"/w/../a.txt",
            b"/w/%2E%2E/a.txt",
            b"/w/a%2",
            b"/w/a%zz.txt",
            b"/w/a%00.txt",
            b"/w/a\\sb.txt",
            b"/w/caf\xe9.txt",
        ] {
            assert_eq!(origin(&home, odd), None, "{}", odd.escape_ascii());
        }
        assert_eq!(origin(&home, b"Notes/a.txt"), None, "below no folder");
        assert_eq!(origin(&drive, b"../a.txt"), None, "outside the drive");
        assert_eq!(stored_at(&home, &data, UID).unwrap().original(b"\0damaged"), None);

        let is_plain = |path: &str, date: &str| {
            let text = format!("[Trash Info]\nPath={path}\nDeletionDate={date}\n");
            std::fs::write(description_of(&home).unwrap(), text).unwrap();
            StoredMark::of(&home, true).unwrap().is_plain()
        };
        assert!(is_plain("/w/a%20b.txt", "2026-05-04T03:02:01"));
        assert!(!is_plain("/w/../a.txt", "2026-05-04T03:02:01"));
        for date in ["", "someday", "2026-05-04T03:02:01.250", "2026-05-04 03:02:01"] {
            assert!(!is_plain("/w/a.txt", date), "{date}");
        }
    }

    /// Items are taken straight out of a Trash folder only when it is one
    /// the specification accepts.
    #[test]
    fn a_trash_folder_that_is_a_link_or_not_the_users_own_is_left_to_the_backend() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let me = rustix::process::getuid().as_raw();
        let home = root.path().join("data/Trash");
        let drive = root.path().join(format!("usb/.Trash-{me}"));
        let shared = root.path().join("disk/.Trash");
        let mine = shared.join(me.to_string());
        for trash in [&home, &drive, &mine] {
            trash_with(root.path(), trash, "a.txt");
        }
        let sticky = |mode| std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(mode)).unwrap();

        sticky(0o1777);
        assert!(is_trusted(&home, me) && is_trusted(&drive, me) && is_trusted(&mine, me));
        assert!(!is_trusted(&drive, me + 1), "another user's");
        sticky(0o777);
        assert!(!is_trusted(&mine, me), "no sticky bit");
        let link = root.path().join(format!("link/.Trash-{me}"));
        std::fs::create_dir(root.path().join("link")).unwrap();
        symlink(&drive, &link).unwrap();
        assert!(!is_trusted(&link, me), "a link");
        std::fs::rename(home.join(INFO), root.path().join("info")).unwrap();
        symlink(root.path().join("info"), home.join(INFO)).unwrap();
        assert!(!is_trusted(&home, me), "its info is a link");
    }

    /// Putting an item back never replaces what is there, and its
    /// description goes only once it is back.
    ///
    /// parity: OPS-041, XFER-007
    #[test]
    fn an_item_that_cannot_be_put_back_keeps_its_description() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let file = trash_with(root.path(), &data.join("Trash"), "a.txt");
        let stored = stored_at(&file, &data, UID).unwrap();
        let original = root.path().join("a.txt");
        std::os::unix::fs::symlink("nowhere", &original).unwrap();

        assert!(
            !stored.put_back(&original, None).unwrap(),
            "a dangling link has the name"
        );
        assert!(!stored.put_back(&root.path().join("gone/a.txt"), None).unwrap());
        assert!(stored.file.exists() && stored.info.exists());
        std::fs::remove_file(&original).unwrap();
        // Another item under the name is not moved, nor left to the backend.
        let mark = StoredMark::of(&file, true).unwrap();
        std::fs::write(root.path().join("other"), b"other").unwrap();
        std::fs::rename(root.path().join("other"), &file).unwrap();
        assert!(stored.put_back(&original, Some(&mark)).is_err());
        assert!(stored.file.exists() && stored.info.exists() && !original.exists());
        std::fs::write(&file, b"old").unwrap();
        assert!(stored.put_back(&original, None).unwrap());
        assert_eq!(std::fs::read(&original).unwrap(), b"old");
        assert!(!stored.file.exists() && !stored.info.exists());
    }

    /// A file that just went to the home Trash is found there by its number
    /// and put back without asking the backend, which may not have heard of
    /// it yet: not another item from the same place, nor one that came from
    /// elsewhere.
    ///
    /// parity: OPS-041, OPS-026
    #[test]
    fn a_file_that_just_went_to_the_home_trash_comes_back_without_the_backend() {
        assert_eq!(std::env::var("OX_ISOLATED_SESSION").as_deref(), Ok("1"));
        let data = glib::user_data_dir();
        assert!(data.starts_with(std::env::temp_dir()), "a private Recycle Bin");
        let folder = tempfile::tempdir().unwrap();
        let original = folder.path().join("Just gone.txt");
        for name in ["Just gone.txt", "Just gone.2.txt"] {
            let file = trash_with(&data, &data.join("Trash"), name);
            std::fs::write(&file, name).unwrap();
            let description = format!(
                "[Trash Info]\nPath={}\nDeletionDate=2026-05-04T03:02:01\n",
                original.display()
            );
            std::fs::write(description_of(&file).unwrap(), description).unwrap();
        }
        let files = data.join("Trash").join(FILES);
        let number = FileNumber::of(&files.join("Just gone.2.txt")).unwrap();
        ASKED_HERE.set(0);

        assert_eq!(
            stored_in_home_trash(number, &folder.path().join("Other.txt")),
            None
        );
        let elsewhere = FileNumber::of(folder.path()).unwrap();
        assert_eq!(stored_in_home_trash(elsewhere, &original), None);
        let context = OperationContext::default();
        let back = put_back_just_trashed(number, &original, &context).expect("it is in the home Trash");

        assert_eq!(back, Ok(crate::location::file_uri(&original)));
        assert_eq!(std::fs::read(&original).unwrap(), b"Just gone.2.txt");
        assert_eq!(ASKED_HERE.get(), 0);
        assert!(!files.join("Just gone.2.txt").exists());
        assert!(files.join("Just gone.txt").exists(), "the other one stays");
        assert_eq!(put_back_just_trashed(number, &original, &context), None);
        for name in ["files/Just gone.txt", "info/Just gone.txt.trashinfo"] {
            std::fs::remove_file(data.join("Trash").join(name)).unwrap();
        }
    }

    /// However many items of the home Trash a restore looks up, the backend
    /// is asked about the first alone; a name it changes is asked about.
    #[test]
    fn many_items_of_the_home_trash_cost_one_request() {
        assert_eq!(std::env::var("OX_ISOLATED_SESSION").as_deref(), Ok("1"));
        let data = glib::user_data_dir();
        assert!(data.starts_with(std::env::temp_dir()), "a private Recycle Bin");
        let originals = tempfile::tempdir().unwrap();
        let mut names: Vec<String> = (0..20).map(|number| format!("Looked up {number}.txt")).collect();
        names.push(String::from("\\looked up.txt"));
        for name in &names {
            let file = trash_with(&data, &data.join("Trash"), name);
            let stored = stored_at(&file, &data, UID).unwrap();
            let path = originals.path().join(name);
            std::fs::write(stored.info, format!("[Trash Info]\nPath={}\n", path.display())).unwrap();
        }
        let bin = gio::File::for_uri(TRASH_URI);
        let cancel = Cancellation::new();
        let uri = |name: &String| bin.child(name).uri().to_string();
        let uris: Vec<String> = names[..20].iter().map(uri).collect();
        // The backend hears of the items a moment late.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let knows_all = || {
            let listed = listed_targets(&cancel).unwrap_or_default();
            uris.iter().all(|uri| listed.contains_key(uri))
        };
        while !knows_all() {
            assert!(std::time::Instant::now() < deadline, "the items are listed");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut finder = StoreFinder::new(uris.iter().map(String::as_str), &cancel).unwrap();
        ASKED_HERE.set(0);

        for (name, uri) in names.iter().zip(&uris) {
            let found = finder.find(uri, &cancel).expect("found on disk");
            assert_eq!(found.stored.file, data.join("Trash/files").join(name));
            assert_eq!(found.original, originals.path().join(name));
        }
        assert_eq!(ASKED_HERE.get(), 1);
        let renamed = bin.child("`\\looked up.txt");
        assert_eq!(finder.find(&renamed.uri(), &cancel), None);
        assert_eq!(ASKED_HERE.get(), 2);

        for name in &names {
            std::fs::remove_file(data.join("Trash/files").join(name)).unwrap();
            std::fs::remove_file(data.join(format!("Trash/info/{name}{TRASHINFO}"))).unwrap();
        }
    }
}
