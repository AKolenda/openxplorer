// SPDX-License-Identifier: AGPL-3.0-only
//! Reading one folder for the index.
//!
//! Ports `index_directory` in `v2.0.0:desktop/gio_backend.py`, which the Python
//! service receives as its `list_directory` function. The service takes
//! any [`FolderReader`]; the app passes [`GioFolderReader`].

use std::mem;

use gio::prelude::*;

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
        let attributes = if file.is_native() {
            LOCAL_ATTRIBUTES
        } else {
            ATTRIBUTES
        };
        let enumerator = file
            .enumerate_children(
                attributes,
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                Some(cancellable),
            )
            .map_err(EntryError::from)?;
        let spelling = FolderSpelling::new(&folder, &enumerator.container());
        let result = read_batches(&enumerator, &spelling, hidden_items, cancellable, receive);
        // Closing only releases the enumerator; the listing's own result is
        // what the scan reports.
        let _ = enumerator.close(gio::Cancellable::NONE);
        result
    }
}

/// Reads every item of `enumerator` and hands them over in batches.
fn read_batches(
    enumerator: &gio::FileEnumerator,
    spelling: &FolderSpelling<'_>,
    hidden_items: HiddenItems,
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
        // Read as an attribute: GVfs's SMB backend sets it only on dot
        // names, and GIO warns on every item that lacks it otherwise.
        if hidden_items == HiddenItems::Skip && info.boolean("standard::is-hidden") {
            continue;
        }
        let item = listed_item(spelling, &enumerator.child(&info), &info);
        if item.is_indexable() {
            batch.push(item);
        }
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
            let accepted = IndexScope::for_walk(&root, &[]).admit(vec![item]).unwrap();
            assert_eq!(accepted.len(), 1, "{root}");
            assert_eq!(accepted[0].uri, format!("{root}/Plans%20%28new%29"));
        }
    }
}
