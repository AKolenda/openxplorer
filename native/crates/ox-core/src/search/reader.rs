// SPDX-License-Identifier: AGPL-3.0-only
//! Reading one folder for the index.
//!
//! Ports `index_directory` in `v2.0.0:desktop/gio_backend.py`, which the Python
//! service receives as its `list_directory` function. The service takes
//! any [`FolderReader`]; the app passes [`GioFolderReader`].

use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::{fs, io, mem};

use gio::prelude::*;
use rustix::fs::{FsWord, Mode, OFlags};

use super::changes::HIDDEN_LIST;
use super::error::{check_cancelled, SearchError};
use super::root::HiddenItems;
use super::scan::ListedItem;
use crate::entry::{entry_from_info, EntryError, FolderSpelling, ATTRIBUTES};
use crate::location::normalise;

/// Items handed to the index at once.
const BATCH_SIZE: usize = 256;

/// The attributes behind the fields a [`ListedItem`] keeps, asked for in a
/// local folder. Every other one of [`ATTRIBUTES`], such as the icon, the
/// owner and what the user may do with the item, costs GIO system calls or
/// look-ups for each item, and the index stores none of them.
const LOCAL_ATTRIBUTES: &str = concat!(
    "standard::name,standard::display-name,standard::type,standard::is-hidden,",
    "standard::is-symlink,standard::is-virtual,standard::size,standard::content-type,",
    "standard::target-uri,time::modified",
);

/// Reads the items of one folder, in batches.
pub trait FolderReader: Send + Sync {
    /// Calls `receive` with each batch of the items in `folder`, leaving
    /// out hidden items unless `hidden_items` includes them.
    ///
    /// # Errors
    ///
    /// Why the folder could not be read, [`SearchError::Cancelled`] once
    /// `cancellable` is cancelled, or the first error `receive` returns,
    /// which stops the reading.
    fn read_folder(
        &self,
        folder: &str,
        hidden_items: HiddenItems,
        cancellable: &gio::Cancellable,
        receive: &mut dyn FnMut(Vec<ListedItem>) -> Result<(), SearchError>,
    ) -> Result<(), SearchError>;

    /// The items of [`FolderReader::read_folder`] among the files `names` of
    /// `folder`; one that is gone is left out. `None` when only reading the
    /// whole folder tells, which is always right and the default.
    ///
    /// # Errors
    ///
    /// [`SearchError::Cancelled`] once `cancellable` is cancelled.
    fn read_files(
        &self,
        _folder: &str,
        _names: &[&OsStr],
        _hidden_items: HiddenItems,
        _cancellable: &gio::Cancellable,
    ) -> Result<Option<Vec<ListedItem>>, SearchError> {
        Ok(None)
    }
}

/// Reads folders through GIO, for local folders and `GVfs` shares alike.
///
/// Safety rules of `index_directory`: metadata only (no file is opened),
/// symlinks are neither followed nor listed, virtual items are left out,
/// and nothing is ever mounted. An unmounted share fails with
/// [`EntryError::NotMounted`], which ends the scan of that root.
#[derive(Debug, Clone, Copy, Default)]
pub struct GioFolderReader;

impl FolderReader for GioFolderReader {
    fn read_folder(
        &self,
        folder: &str,
        hidden_items: HiddenItems,
        cancellable: &gio::Cancellable,
        receive: &mut dyn FnMut(Vec<ListedItem>) -> Result<(), SearchError>,
    ) -> Result<(), SearchError> {
        let folder = normalise(folder)?;
        let file = gio::File::for_uri(&folder);
        // A native file is one GIO reads itself: a path on a `GVfs` FUSE
        // mount is not, and its backend may report less than was asked for.
        let is_native = file.is_native();
        let attributes = if is_native { LOCAL_ATTRIBUTES } else { ATTRIBUTES };
        let hidden_list = is_native.then(|| HiddenList::read(&file)).flatten();
        let enumerator = file
            .enumerate_children(
                attributes,
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                Some(cancellable),
            )
            .map_err(EntryError::from)?;
        let spelling = FolderSpelling::new(&folder, &enumerator.container());
        let shown = Shown {
            hidden_list,
            hidden_items,
        };
        let result = read_batches(&enumerator, &spelling, &shown, cancellable, receive);
        // Closing only releases the enumerator; the listing's own result is
        // what the scan reports.
        let _ = enumerator.close(gio::Cancellable::NONE);
        result
    }

    fn read_files(
        &self,
        folder: &str,
        names: &[&OsStr],
        hidden_items: HiddenItems,
        cancellable: &gio::Cancellable,
    ) -> Result<Option<Vec<ListedItem>>, SearchError> {
        let file = gio::File::for_uri(folder);
        let Some(path) = file
            .path()
            .filter(|path| file.is_native() && keeps_names_exact(path))
        else {
            return Ok(None);
        };
        let spelling = FolderSpelling::new(folder, &file);
        let shown = Shown {
            hidden_list: HiddenList::read(&file),
            hidden_items,
        };
        let mut items = Vec::new();
        for name in names {
            check_cancelled(cancellable)?;
            match file_named(&path.join(name)) {
                Named::File => {}
                Named::Nothing => continue,
                Named::Unclear => return Ok(None),
            }
            let child = file.child(name);
            let info = child.query_info(
                LOCAL_ATTRIBUTES,
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                Some(cancellable),
            );
            match info {
                Ok(info) => items.extend(shown.listed_item(&spelling, &child, &info)),
                // Deleted since it was looked at.
                Err(error) if error.matches(gio::IOErrorEnum::NotFound) => {}
                Err(_) => return Ok(None),
            }
        }
        Ok(Some(items))
    }
}

/// Which items of a folder a listing hands over.
struct Shown {
    hidden_list: Option<HiddenList>,
    hidden_items: HiddenItems,
}

impl Shown {
    /// The item `child`, unless it is left out.
    fn listed_item(
        &self,
        spelling: &FolderSpelling<'_>,
        child: &gio::File,
        info: &gio::FileInfo,
    ) -> Option<ListedItem> {
        if let Some(list) = &self.hidden_list {
            list.correct(info);
        }
        // Read as an attribute: GVfs's SMB backend sets it only on dot
        // names, and GIO warns on every item that lacks it otherwise.
        if self.hidden_items == HiddenItems::Skip && info.boolean("standard::is-hidden") {
            return None;
        }
        let item = listed_item(spelling, child, info);
        item.is_indexable().then_some(item)
    }
}

/// The names in a local folder's `.hidden` file.
///
/// GIO hides them as well, but it keeps the file for up to twelve seconds
/// after it read it. An update that follows a change of the list would store
/// what the list said before, and nothing would correct that later.
struct HiddenList(HashSet<Vec<u8>>);

impl HiddenList {
    /// The list of the local `folder`, empty when it has none.
    fn read(folder: &gio::File) -> Option<Self> {
        let contents = fs::read(folder.path()?.join(HIDDEN_LIST)).unwrap_or_default();
        Some(Self(
            contents
                .split(|byte| *byte == b'\n')
                .map(<[u8]>::to_vec)
                .collect(),
        ))
    }

    /// Makes `info` say what the list says of the item.
    fn correct(&self, info: &gio::FileInfo) {
        let name = info.name();
        let name = name.as_os_str().as_bytes();
        // GIO also hides the folder a disk check leaves at the top of a disk.
        if name != b"lost+found" {
            info.set_is_hidden(name.starts_with(b".") || self.0.contains(name));
        }
    }
}

/// What a name that changed stands for.
enum Named {
    /// A file, or anything else that is not a folder.
    File,
    /// Nothing any more.
    Nothing,
    /// More than the one name tells.
    Unclear,
}

/// What is at `path`, in a folder that keeps names exact.
fn file_named(path: &Path) -> Named {
    match fs::symlink_metadata(path) {
        // A file with several hard links changed under all its names, of
        // which the event told one.
        Ok(metadata) if metadata.is_dir() || metadata.nlink() > 1 => Named::Unclear,
        Ok(metadata) if is_found_in_other_case(path, &metadata) => Named::Unclear,
        Ok(_) => Named::File,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Named::Nothing,
        Err(_) => Named::Unclear,
    }
}

/// Whether the folder of `path` ignores case, as a single folder can on
/// ext4: the file is found by its name in the other case too. The name of
/// an event then need not be the one a listing gives.
fn is_found_in_other_case(path: &Path, metadata: &fs::Metadata) -> bool {
    let Some(name) = path.file_name().and_then(OsStr::to_str) else {
        return false;
    };
    let mut other = name.to_uppercase();
    if other == name {
        other = name.to_lowercase();
    }
    other != name
        && fs::symlink_metadata(path.with_file_name(other))
            .is_ok_and(|other| other.dev() == metadata.dev() && other.ino() == metadata.ino())
}

/// The `statfs` types of the disk filesystems that find a file by the
/// name it was given and no other. FAT, exFAT and NTFS ignore case and
/// have second, short names.
const EXACT_FILESYSTEMS: [FsWord; 8] = [
    0xef53,      // ext2, ext3 and ext4
    0x9123_683e, // Btrfs
    0x5846_5342, // XFS
    0xf2f5_2010, // F2FS
    0x2fc1_2fc1, // ZFS
    0xca45_1a4e, // bcachefs
    0x794c_7630, // overlayfs
    0x0102_1994, // tmpfs
];

/// Whether the folder `path` can be listed and is on a filesystem in
/// [`EXACT_FILESYSTEMS`].
fn keeps_names_exact(path: &Path) -> bool {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let folder = rustix::fs::open(path, flags, Mode::empty());
    let filesystem = folder.and_then(rustix::fs::fstatfs);
    filesystem.is_ok_and(|filesystem| EXACT_FILESYSTEMS.contains(&filesystem.f_type))
}

/// Reads every item of `enumerator` and hands them over in batches.
fn read_batches(
    enumerator: &gio::FileEnumerator,
    spelling: &FolderSpelling<'_>,
    shown: &Shown,
    cancellable: &gio::Cancellable,
    receive: &mut dyn FnMut(Vec<ListedItem>) -> Result<(), SearchError>,
) -> Result<(), SearchError> {
    let mut batch = Vec::with_capacity(BATCH_SIZE);
    loop {
        check_cancelled(cancellable)?;
        let Some(info) = enumerator
            .next_file(Some(cancellable))
            .map_err(EntryError::from)?
        else {
            break;
        };
        batch.extend(shown.listed_item(spelling, &enumerator.child(&info), &info));
        if batch.len() >= BATCH_SIZE {
            receive(mem::take(&mut batch))?;
        }
    }
    if !batch.is_empty() {
        receive(batch)?;
    }
    Ok(())
}

/// The index checks each URI against the chosen root, so the listed
/// address must use the same spelling as the folder being scanned.
fn listed_item(spelling: &FolderSpelling<'_>, child: &gio::File, info: &gio::FileInfo) -> ListedItem {
    let mut entry = entry_from_info(child, info);
    spelling.apply(&mut entry, info);
    ListedItem::from(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::policy::IndexScope;

    /// `GVfs` returns the address of the first mount, even for another
    /// spelling of the share or a literal path in the FUSE export. In
    /// both cases the index must keep the child and descend into it.
    ///
    /// parity: SRCH-007, SRCH-031
    #[test]
    fn a_scan_of_an_smb_share_keeps_children_under_the_chosen_root() {
        let mount = gio::File::for_uri("smb://files.invalid/projects");
        let child = gio::File::for_uri("smb://files.invalid/projects/Plans%20(new)");
        let info = gio::FileInfo::new();
        info.set_name("Plans (new)");
        info.set_display_name("Plans (new)");
        info.set_file_type(gio::FileType::Directory);
        for address in [
            "smb://files.invalid/Projects",
            "smb://files.invalid:445/Projects",
            "file:///fixtures/gvfs/smb-share:server=files.invalid,share=projects",
        ] {
            let root = normalise(address).unwrap();
            let spelling = FolderSpelling::new(&root, &mount);
            let item = listed_item(&spelling, &child, &info);
            let accepted = IndexScope::for_walk(&root, &[]).admit(vec![item]);
            assert_eq!(accepted.len(), 1, "{root}");
            assert_eq!(accepted[0].uri, format!("{root}/Plans%20%28new%29"));
        }
    }
}
