// SPDX-License-Identifier: AGPL-3.0-only
//! The name-conflict check before a paste or drop (OPS-026, OPS-027), as
//! Windows Explorer makes it.
//!
//! The Python app asked once about the top-level items whose names were
//! taken (`transferConflicts` in `dispatch` of `v2.0.0:desktop/winspace.py`).
//! Windows instead merges a folder into the folder of its name without
//! asking (Folder Options' "Hide folder merge conflicts" is on by
//! default) and asks only about the files with taken names, inside merged
//! folders too: "The destination has 3 files with the same names". So the
//! check looks inside each folder that meets a folder of its name, and
//! the plan it returns says where every item goes: free items into their
//! folder with the Skip policy, so a name that appears after the check is
//! still never overwritten, a copy into the item's own folder as `name -
//! Copy` without asking, and each conflict as the user answers it
//! ([`super::resolved_transfer`]). A file meeting a folder's name, or a
//! folder a file's, is a conflict, never a merge.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use super::context::{on_worker, unless_cancelled};
use super::error::OpsError;
use crate::clipboard::{ClipboardFiles, ClipboardMode};
use crate::gio_node::GioNode;
use crate::location::{normalise_item, parent_location, require_item_uri, same_location};
use crate::mounted_shares::MountPoints;
use crate::transfer::{
    Cancellation, FreeNames, Node, NodeInfo, NodeKind, TransferMode, MAX_DEPTH, MAX_ITEMS,
};

/// What the File Conflict window shows of one side of a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ItemFacts {
    /// A folder rather than a file.
    pub is_folder: bool,
    /// A file's size in bytes.
    pub size: Option<u64>,
    /// Last modified, in seconds since the Unix epoch.
    pub modified: Option<u64>,
    /// The same moment as exactly as the drive keeps it. It is not shown, but
    /// tells a version saved within the same second apart.
    pub modified_exactly: Option<std::time::SystemTime>,
}

/// One incoming item whose name is taken in the folder it goes into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameConflict {
    /// The incoming item.
    pub incoming_uri: String,
    /// The item of that name already in the destination.
    pub existing_uri: String,
    /// The incoming item's type, size and date.
    pub incoming: ItemFacts,
    /// The existing item's.
    pub existing: ItemFacts,
}

impl NameConflict {
    /// True when both are files of the same size and modification time,
    /// the ones "Skip N files with the same date and size" skips.
    pub fn same_date_and_size(&self) -> bool {
        let (incoming, existing) = (self.incoming, self.existing);
        !incoming.is_folder
            && !existing.is_folder
            && incoming.size.is_some()
            && incoming.modified.is_some()
            && incoming.size == existing.size
            && incoming.modified == existing.modified
    }

    /// The name both items have, as the destination has it: a Recycle
    /// Bin item's own URI need not end in the name it is restored under.
    pub fn name(&self) -> String {
        GioNode::new(&self.existing_uri).display_name()
    }
}

/// How one item of the plan goes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlannedKind {
    /// Its name is free: it goes in with Skip.
    Free,
    /// A copy into the folder it is in: `name - Copy`, without asking.
    OwnFolderCopy,
    /// Its name is taken: the conflict of this index decides.
    Conflict(usize),
}

/// One item of the plan and the folder it goes into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedItem {
    /// The item.
    pub uri: String,
    /// The folder it goes into: the destination, or a merged folder in it.
    pub destination_folder: String,
    /// The name it goes in under when that is not its own: the one made
    /// storable on the destination's drive (XFER-028).
    pub name: Option<OsString>,
    /// How it goes in.
    pub kind: PlannedKind,
}

/// An item and the folder it goes into, which tell planned items apart: a
/// folder and a file in it may both be chosen, and the file then goes both
/// into the folder's copy and beside it.
pub(super) type PlannedPlace = (String, String);

impl PlannedItem {
    /// Which planned item this is.
    pub(super) fn place(&self) -> PlannedPlace {
        (self.uri.clone(), self.destination_folder.clone())
    }
}

/// The plan of a copy or move and its conflicts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictScan {
    /// Copy or move.
    pub mode: TransferMode,
    /// The folder the user chose.
    pub destination_folder: String,
    /// The items the user chose, in order.
    pub selection: Vec<String>,
    /// Every item that goes somewhere, in the order of the selection,
    /// each merged folder's contents by name in its place.
    pub items: Vec<PlannedItem>,
    /// The items whose names are taken, in the same order.
    pub conflicts: Vec<NameConflict>,
    /// The incoming folders merged into a folder of their name, the
    /// deepest first. A move removes each once it is empty.
    pub merged_folders: Vec<String>,
    /// The incoming folders of `merged_folders` that merged into a folder
    /// of another name than their own ([`PlannedItem::name`]), each with
    /// that folder.
    pub renamed_folders: Vec<(String, String)>,
}

impl ConflictScan {
    /// The conflicts the user is asked about.
    pub fn has_conflicts(&self) -> bool {
        !self.conflicts.is_empty()
    }

    /// This plan once the names of the planned items `taken`, each the one
    /// the destination gives the item, turned out to be taken, though the check found them free: each is checked again
    /// and planned as [`scan_name_conflicts`] plans it, so a folder merges
    /// and a file is asked about after the conflicts known before. With
    /// `ask`, each of them is asked about whatever it is, for names that
    /// keep changing hands.
    ///
    /// # Errors
    ///
    /// As [`scan_name_conflicts`].
    pub(super) fn with_names_taken(
        &self,
        taken: &HashMap<PlannedPlace, OsString>,
        ask: bool,
        cancel: &Cancellation,
    ) -> Result<Self, OpsError> {
        let mut next = Self {
            items: Vec::with_capacity(self.items.len()),
            ..self.clone()
        };
        let mounts = MountPoints::read();
        for item in &self.items {
            let name = taken
                .get(&item.place())
                .filter(|_| item.kind == PlannedKind::Free);
            let Some(name) = name else {
                next.items.push(item.clone());
                continue;
            };
            let items_before = next.items.len();
            let merged_before = next.merged_folders.len();
            let source = GioNode::new(&item.uri);
            let folder = GioNode::new(&item.destination_folder);
            let mut scanner = Scanner {
                scan: &mut next,
                cancel,
                name: Some(name.clone()),
                mounts: &mounts,
            };
            if ask {
                let existing = folder.item(name);
                scanner.conflict(
                    item.uri.clone(),
                    item.destination_folder.clone(),
                    canonical_uri(&existing),
                    facts(&source, cancel).unwrap_or_default(),
                    facts(&existing, cancel).unwrap_or_default(),
                );
            } else {
                scanner.place(
                    &source,
                    item.uri.clone(),
                    &folder,
                    item.destination_folder.clone(),
                    &FreeNames::default(),
                    0,
                )?;
                // A folder that merges now may be inside one that merged
                // before, never around it: it was planned whole.
                let merged_now = next.merged_folders.split_off(merged_before);
                next.merged_folders.splice(0..0, merged_now);
            }
            if *name == source.name() {
                continue;
            }
            // Not its own name: said to whatever goes on with it.
            if next.merged_folders.contains(&item.uri) {
                let folder = canonical_uri(&folder.item(name));
                next.renamed_folders.push((item.uri.clone(), folder));
            }
            for planned in &mut next.items[items_before..] {
                if planned.place() == item.place() {
                    planned.name = Some(name.clone());
                }
            }
        }
        Ok(next)
    }
}

/// Source addresses prepared on Copy. Keep one bounded selection, with
/// no file data, handles or filesystem observations that can go stale.
pub struct PreparedCopy {
    files: ClipboardFiles,
    parents: OnceLock<Vec<Option<String>>>,
}

impl PreparedCopy {
    /// Keep the already validated list and derive its source folders in
    /// the background. A queued task holds no selection after replacement.
    pub fn start(files: &ClipboardFiles) -> Option<Arc<Self>> {
        let uris = files.uris();
        if files.mode() != ClipboardMode::Copy
            || uris.len() > 1024
            || uris.iter().map(String::len).sum::<usize>() > 256 * 1024
        {
            return None;
        }
        let copy = Arc::new(Self {
            files: files.clone(),
            parents: OnceLock::new(),
        });
        let pending = Arc::downgrade(&copy);
        drop(gio::spawn_blocking(move || {
            if let Some(copy) = pending.upgrade() {
                let parents = copy.files.uris().iter().map(|uri| parent_location(uri)).collect();
                let _ = copy.parents.set(parents);
            }
        }));
        Some(copy)
    }

    /// The exact selection claimed by the clipboard provider.
    pub fn files(&self) -> &ClipboardFiles {
        &self.files
    }

    /// Check the destination and current filesystem state at paste time.
    /// An immediate paste never waits for the source folders to be ready.
    ///
    /// # Errors
    ///
    /// As [`scan_name_conflicts`].
    pub async fn scan(
        self: Arc<Self>,
        destination_folder: &str,
        cancel: &Cancellation,
    ) -> Result<ConflictScan, OpsError> {
        let destination = destination_folder.to_owned();
        let cancel = cancel.clone();
        on_worker(move || {
            scan_blocking(
                TransferMode::Copy,
                self.files.uris().to_vec(),
                self.parents.get().map(Vec::as_slice),
                &destination,
                &cancel,
            )
        })
        .await
    }
}

/// The plan of copying or moving (`mode`) `uris` into the folder at
/// `destination_folder`, with every name conflict, inside merged folders
/// too. Hidden items and dangling links count: their names are taken too.
/// A destination reached through a symbolic link is the folder, and an
/// item already in it is in its own folder whatever address it came by.
///
/// # Errors
///
/// No items or more than [`MAX_ITEMS`], a share or device root among them,
/// a destination that is not a folder ("Open a destination folder before
/// pasting."), or the backend's failure. A cancelled check is always
/// [`OpsError::Cancelled`], never a shorter plan the interface would read
/// as "no conflicts" and start copying.
pub async fn scan_name_conflicts(
    mode: TransferMode,
    uris: &[String],
    destination_folder: &str,
    cancel: &Cancellation,
) -> Result<ConflictScan, OpsError> {
    let uris = uris.to_vec();
    let destination_folder = destination_folder.to_owned();
    let cancel = cancel.clone();
    on_worker(move || {
        if uris.is_empty() || uris.len() > MAX_ITEMS {
            return Err(OpsError::failed(crate::i18n::gettext(
                "Select between 1 and 100,000 items.",
            )));
        }
        let items = uris
            .iter()
            .map(|uri| require_item_uri(uri))
            .collect::<Result<Vec<String>, _>>()?;
        scan_blocking(mode, items, None, &destination_folder, &cancel)
    })
    .await
}

/// Scan validated item URIs from [`ClipboardFiles`] or [`require_item_uri`].
fn scan_blocking(
    mode: TransferMode,
    items: Vec<String>,
    parents: Option<&[Option<String>]>,
    destination_folder: &str,
    cancel: &Cancellation,
) -> Result<ConflictScan, OpsError> {
    let destination = normalise_item(destination_folder)?;
    let folder = GioNode::new(&destination);
    let kind = unless_cancelled(cancel, || folder.info(Some(cancel)))??.kind;
    // Follows a link: a folder opened through a symbolic link is the
    // folder and takes pasted items like the folder itself, as a drop
    // onto it already did.
    let is_folder = match kind {
        NodeKind::Directory => true,
        NodeKind::Symlink => unless_cancelled(cancel, || folder.is_directory(Some(cancel)))??,
        NodeKind::File | NodeKind::Special => false,
    };
    // The folder's own local path, with every link resolved, so the items
    // already in it are recognised under any of its addresses.
    let destination_place = FolderPlace::of(&folder);
    if !takes_items(is_folder, kind, destination_place.is_some()) {
        return Err(OpsError::failed(crate::i18n::gettext(
            "Open a destination folder before pasting.",
        )));
    }
    let mut asked: HashMap<String, bool> = HashMap::new();
    let free_names = FreeNames::of(&folder, items.len(), cancel);
    let mut scan = ConflictScan {
        mode,
        destination_folder: destination.clone(),
        selection: items.clone(),
        items: Vec::new(),
        conflicts: Vec::new(),
        merged_folders: Vec::new(),
        renamed_folders: Vec::new(),
    };
    let mounts = MountPoints::read();
    for (index, uri) in items.into_iter().enumerate() {
        let is_own = |parent: &str| {
            same_location(parent, &destination)
                || is_folder_at(parent, destination_place.as_ref(), &mut asked)
        };
        let own_folder = match parents {
            Some(parents) => parents[index].as_deref().is_some_and(is_own),
            None => parent_location(&uri).as_deref().is_some_and(is_own),
        };
        if own_folder {
            // A copy into the item's own folder is kept as "name - Copy";
            // a cut item moved into it stays where it is, without asking,
            // and asking would make it meet itself as a name conflict.
            if mode == TransferMode::Copy {
                scan.items.push(PlannedItem {
                    uri,
                    destination_folder: destination.clone(),
                    name: None,
                    kind: PlannedKind::OwnFolderCopy,
                });
            }
            continue;
        }
        let source = GioNode::new(&uri);
        Scanner {
            scan: &mut scan,
            cancel,
            name: None,
            mounts: &mounts,
        }
        .place(&source, uri, &folder, destination.clone(), &free_names, 0)?;
    }
    Ok(scan)
}

/// True when a paste may go into a destination that is a folder (`is_folder`,
/// asked following links) of `kind`, whose own local path, every link
/// resolved, is known (`has_path`). A link takes items only where its own path resolves:
/// an address that does not — a share's symbolic link, which no identity
/// check can compare — may be the item's own folder under another name, and
/// the merge planned into it would then remove it.
fn takes_items(is_folder: bool, kind: NodeKind, has_path: bool) -> bool {
    is_folder && (kind != NodeKind::Symlink || has_path)
}

/// Which local folder one is, whatever address it is opened by.
#[derive(Debug)]
struct FolderPlace {
    /// Its own path, every link resolved.
    path: PathBuf,
    /// Its drive and its number there: one folder has several paths when it
    /// or its drive is mounted twice, or its drive ignores case.
    number: Option<(u64, u64)>,
}

impl FolderPlace {
    /// `None` for a location without a local path (a share, a phone), which
    /// is only ever compared by address.
    fn of(node: &GioNode) -> Option<Self> {
        let path = std::fs::canonicalize(node.path()?).ok()?;
        let folder = std::fs::metadata(&path).ok();
        // Some file systems number nothing.
        let number = folder.map(|folder| (folder.dev(), folder.ino()));
        Some(Self {
            path,
            number: number.filter(|(_, number)| *number != 0),
        })
    }

    fn is_same(&self, other: &Self) -> bool {
        self.path == other.path || (self.number.is_some() && self.number == other.number)
    }
}

/// True when `one` and `other` are one local folder.
fn are_one_folder(one: &GioNode, other: &GioNode) -> bool {
    let places = FolderPlace::of(one).zip(FolderPlace::of(other));
    places.is_some_and(|(one, other)| one.is_same(&other))
}

/// True when the folder at `uri` is the local folder at `place`: a folder and
/// its symbolic links are one folder. `asked` keeps the answer of each
/// folder, so a paste of many items from one folder resolves that folder
/// once.
fn is_folder_at(uri: &str, place: Option<&FolderPlace>, asked: &mut HashMap<String, bool>) -> bool {
    let Some(place) = place else {
        return false;
    };
    *asked
        .entry(uri.to_owned())
        .or_insert_with(|| FolderPlace::of(&GioNode::new(uri)).is_some_and(|folder| folder.is_same(place)))
}

/// GIO leaves characters such as `:` and `+` unescaped. Match the
/// spelling of the selected items when descending into merged folders.
fn canonical_uri(node: &GioNode) -> String {
    let uri = node.uri();
    normalise_item(&uri).unwrap_or(uri)
}

/// Walks the incoming items and the folders they merge into.
struct Scanner<'a> {
    scan: &'a mut ConflictScan,
    cancel: &'a Cancellation,
    /// The name the next item placed gets instead of its own.
    name: Option<OsString>,
    /// What is mounted where.
    mounts: &'a MountPoints,
}

impl Scanner<'_> {
    /// Plans `source` going into `folder`, whose names a listing found free
    /// are `free_names`, at merge `depth`.
    fn place(
        &mut self,
        source: &GioNode,
        source_uri: String,
        folder: &GioNode,
        folder_uri: String,
        free_names: &FreeNames,
        depth: usize,
    ) -> Result<(), OpsError> {
        let cancel = self.cancel;
        let name = self.name.take().unwrap_or_else(|| source.name());
        // Listed as free a moment ago: nothing to ask.
        if free_names.is_free(&name) {
            unless_cancelled(cancel, || ())?;
            self.free(source_uri, folder_uri);
            return Ok(());
        }
        let existing = folder.item(&name);
        // OPS-027: a query the user cancelled answers "free", and "no
        // conflicts" starts the copy at once, so it must not count.
        // Asked once: what is there says that the name is taken too.
        let Ok(present) = unless_cancelled(cancel, || existing.info(Some(cancel)))? else {
            self.free(source_uri, folder_uri);
            return Ok(());
        };
        let present = facts_of(&present);
        let existing_uri = canonical_uri(&existing);
        // A share that does not answer is not asked what it holds: the
        // engine gives it time, asks the user, and finds the name taken.
        let local = source.walks_by_path();
        if local.is_some_and(|path| self.mounts.is_silent(&path)) {
            self.free(source_uri, folder_uri);
            return Ok(());
        }
        // An incoming item that is gone or cannot be read does not stop
        // the check: its name is still taken, so it stays a conflict,
        // with its own facts unknown and never merged, and is answered
        // like any other. Should it be back by its turn, the answer
        // applies; otherwise the copy or move asks about it alone
        // (OPS-047), while the other items are pasted.
        let incoming = match facts(source, cancel) {
            Ok(incoming) => incoming,
            Err(OpsError::NotFound(_) | OpsError::PermissionDenied(_)) => {
                self.conflict(
                    source_uri,
                    folder_uri,
                    existing_uri,
                    ItemFacts::default(),
                    present,
                );
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        // The folder copied into itself or a folder inside it is left to
        // the engine, which refuses it with its own message.
        let inside_itself = existing.uri() == source.uri() || is_inside(&existing.uri(), &source.uri());
        // The very folder, seen in two places: as an item in its own folder,
        // it is copied beside itself, and a move has nothing to do.
        if incoming.is_folder && present.is_folder && !inside_itself && are_one_folder(source, &existing) {
            if self.scan.mode == TransferMode::Copy {
                self.scan.items.push(PlannedItem {
                    uri: source_uri,
                    destination_folder: folder_uri,
                    name: None,
                    kind: PlannedKind::OwnFolderCopy,
                });
            }
            return Ok(());
        }
        if incoming.is_folder && present.is_folder && depth < MAX_DEPTH && !inside_itself {
            let mut children = unless_cancelled(cancel, || source.children(Some(cancel)))??;
            children.sort_by_cached_key(|child| child.display_name().to_lowercase());
            let free_names = FreeNames::of(&existing, children.len(), cancel);
            for child in children {
                let child_node = GioNode::new(&child.uri());
                let child_uri = canonical_uri(&child_node);
                self.place(
                    &child_node,
                    child_uri,
                    &existing,
                    existing_uri.clone(),
                    &free_names,
                    depth + 1,
                )?;
            }
            self.scan.merged_folders.push(source_uri);
            return Ok(());
        }
        if inside_itself {
            self.free(source_uri, folder_uri);
            return Ok(());
        }
        self.conflict(source_uri, folder_uri, existing_uri, incoming, present);
        Ok(())
    }

    /// Plans `source_uri` going into `folder_uri` as a conflict with
    /// `existing_uri`, the item of its name there, with each side's facts.
    fn conflict(
        &mut self,
        source_uri: String,
        folder_uri: String,
        existing_uri: String,
        incoming: ItemFacts,
        present: ItemFacts,
    ) {
        let index = self.scan.conflicts.len();
        self.scan.conflicts.push(NameConflict {
            incoming_uri: source_uri.clone(),
            existing_uri,
            incoming,
            existing: present,
        });
        self.scan.items.push(PlannedItem {
            uri: source_uri,
            destination_folder: folder_uri,
            name: None,
            kind: PlannedKind::Conflict(index),
        });
    }

    /// Plans `source_uri` going into `folder_uri` under its free name.
    fn free(&mut self, source_uri: String, folder_uri: String) {
        self.scan.items.push(PlannedItem {
            uri: source_uri,
            destination_folder: folder_uri,
            name: None,
            kind: PlannedKind::Free,
        });
    }
}

/// True when `uri` is inside the folder at `folder`.
fn is_inside(uri: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    uri.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
}

/// The type, size and date of `node`, read without following a link.
pub(super) fn facts(node: &GioNode, cancel: &Cancellation) -> Result<ItemFacts, OpsError> {
    let info = unless_cancelled(cancel, || node.info(Some(cancel)))??;
    Ok(facts_of(&info))
}

/// What the File Conflict window shows of an item `info` describes.
fn facts_of(info: &NodeInfo) -> ItemFacts {
    let is_folder = info.kind == NodeKind::Directory;
    let modified = info
        .modified
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_secs());
    ItemFacts {
        is_folder,
        size: (!is_folder).then_some(info.size),
        modified,
        modified_exactly: info.modified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(size: u64, modified: u64) -> ItemFacts {
        ItemFacts {
            is_folder: false,
            size: Some(size),
            modified: Some(modified),
            modified_exactly: None,
        }
    }

    fn conflict(incoming: ItemFacts, existing: ItemFacts) -> NameConflict {
        NameConflict {
            incoming_uri: "file:///tmp/in/report.png".into(),
            existing_uri: "file:///tmp/out/report.png".into(),
            incoming,
            existing,
        }
    }

    /// A folder mounted twice, or on a drive that ignores case, is one folder
    /// under any of its paths; a number no file system gave tells nothing.
    ///
    /// parity: OPS-027
    #[test]
    fn a_folder_is_the_same_one_under_another_path() {
        let place = |path: &str, number| FolderPlace {
            path: PathBuf::from(path),
            number,
        };
        let photos = place("/srv/Photos", Some((7, 42)));

        assert!(photos.is_same(&place("/mnt/Photos", Some((7, 42)))));
        assert!(!photos.is_same(&place("/mnt/Photos", Some((8, 42)))));
        assert!(!place("/srv/Photos", None).is_same(&place("/mnt/Photos", None)));
        assert!(place("/srv/Photos", None).is_same(&place("/srv/Photos", None)));
    }

    /// A link is a destination only where its own path resolves, so the
    /// items already in it are recognised under any of its addresses.
    #[test]
    fn a_link_destination_needs_its_own_path() {
        assert!(takes_items(true, NodeKind::Directory, false));
        assert!(takes_items(true, NodeKind::Symlink, true));
        assert!(!takes_items(true, NodeKind::Symlink, false));
        assert!(!takes_items(false, NodeKind::Directory, true));
    }

    /// parity: OPS-028
    #[test]
    fn only_two_files_alike_in_date_and_size_count_as_the_same() {
        let folder = ItemFacts {
            is_folder: true,
            size: None,
            modified: Some(5),
            modified_exactly: None,
        };
        assert!(conflict(file(4, 5), file(4, 5)).same_date_and_size());
        assert!(!conflict(file(4, 5), file(4, 6)).same_date_and_size());
        assert!(!conflict(file(4, 5), file(3, 5)).same_date_and_size());
        assert!(!conflict(folder, folder).same_date_and_size());
        assert!(!conflict(ItemFacts::default(), ItemFacts::default()).same_date_and_size());
        assert_eq!(conflict(file(1, 1), file(1, 1)).name(), "report.png");
    }

    #[test]
    fn inside_means_below_the_folder_not_beside_it() {
        assert!(is_inside("file:///a/Photos/Photos", "file:///a/Photos"));
        assert!(!is_inside("file:///a/Photos 2", "file:///a/Photos"));
        assert!(!is_inside("file:///a/Photos", "file:///a/Photos"));
    }
}
