// SPDX-License-Identifier: AGPL-3.0-only
//! The Recycle Bin (`trash:///`): what it holds, putting items back where
//! they came from, deleting them for good and emptying it (OPS-040 to
//! OPS-043).
//!
//! New in the native app, from the Dolphin baseline; the Python app could
//! only move items to the Trash. Everything goes through GIO's `trash:///`
//! backend (gvfsd-trash), so items trashed by Nautilus, Dolphin or any
//! other freedesktop Trash user appear, restore and empty the same way.
//! The safety rules:
//!
//! - Restoring never overwrites: an item whose original name is taken
//!   again stays in the Recycle Bin, and the error says so. Restore and
//!   Restore all items first ask about such names as Windows does
//!   ([`super::restore_conflicts`]); only Replace there moves the item in
//!   the way, to the Recycle Bin.
//! - Missing parent folders of the original location are created again
//!   (OPS-041). Before anything changes, the write protection is asked
//!   about the original location and every location the item's tree
//!   recreates below it (XFER-020).
//! - Deleting for good, one by one or all at once, deletes only the very
//!   items that were listed when the question about them was made, never
//!   another one that took a name since.
//! - Only whole items, directly in the Recycle Bin, are restored or
//!   deleted: the backend treats the insides of a trashed folder as part of
//!   that item.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use gio::prelude::*;

use super::context::{on_worker, unless_cancelled, OperationContext};
use super::error::OpsError;
use super::progress::PROGRESS_INTERVAL;
use super::recycle_bin_storage::{
    deletion_order, gone_from_recycle_bin, home_name, listed_targets, still_in_home_trash,
    stored_in_home_trash, stored_item, stored_target, target_uri, MarkReader, StoreDeleter, StoredItem,
    StoredMark, LISTED_FROM,
};
use super::results::{AskedItem, ItemQuestions};
use super::run_transfer::TransferOutcome;
use super::undo::UndoRecord;
use crate::entry::{entry_from_info, ATTRIBUTES};
use crate::gio_node::GioNode;
use crate::location::TRASH_URI;
use crate::transfer::item_label;
use crate::transfer::{
    Blocked, Cancellation, Emptied, FileNumber, ItemCount, Node, Progress, ProgressScope, SourceChange,
    TransferMode, TransferResult, TrashedFile, TrashedFiles,
};

/// How often Undo of Move to Trash lists the Recycle Bin again when an
/// item it restores is not listed yet, and how long it waits each time:
/// while a window watches `trash:///`, the backend may list a moment
/// after the Move to Trash finished.
const RELISTS: u32 = 4;
const RELIST_WAIT: Duration = Duration::from_millis(250);

/// How long the listing that makes the backend forget removed items may
/// take ([`forget_removed_items`]).
const FORGET_WAIT: Duration = Duration::from_secs(3);

/// What a listing by name reads of each item.
const NAME_ATTRIBUTES: &str = "standard::name,standard::display-name";

/// One item in the Recycle Bin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecycledItem {
    /// The item's `trash:///` URI.
    pub uri: String,
    /// The name it is shown with.
    pub name: String,
    /// Where Restore puts it back, when the Recycle Bin recorded it.
    pub original_path: Option<PathBuf>,
    /// When it was deleted, in seconds since the Unix epoch.
    pub deleted_at: Option<u64>,
    /// The same as its description says it, without a time zone.
    pub deletion_date: Option<String>,
}

impl RecycledItem {
    /// Whether the backend still says the same of the item at its address.
    pub(super) fn is_listed(&self, cancel: &Cancellation) -> bool {
        let item = gio::File::for_uri(&self.uri);
        let info = item.query_info(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancel.cancellable()),
        );
        info.is_ok_and(|info| {
            let entry = entry_from_info(&item, &info);
            entry.trash_orig_path == self.original_path && entry.meta.trash_date == self.deletion_date
        })
    }
}

/// One item in the Recycle Bin, told apart from any other that is there
/// under the same address later: the Recycle Bin uses a name again once
/// its item is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashedItem {
    /// Its `trash:///` URI.
    pub uri: String,
    /// The local path it was deleted from.
    pub original_path: PathBuf,
    /// When it was deleted, in seconds since the Unix epoch.
    pub deleted_at: u64,
    /// What the Trash folder itself says of it, for one kept for long;
    /// `None` only for one found a moment ago.
    pub mark: Option<StoredMark>,
    /// Where it was found without asking the backend, which may not have
    /// heard of it yet.
    stored: Option<StoredItem>,
    /// Which file it is and where the backend listed it, when it was noted.
    file: Option<TrashedFile>,
}

impl TrashedItem {
    /// `item`, when the Recycle Bin recorded where it came from and when.
    fn of(item: &RecycledItem) -> Option<Self> {
        Some(Self {
            uri: item.uri.clone(),
            original_path: item.original_path.clone()?,
            deleted_at: item.deleted_at?,
            mark: None,
            stored: None,
            file: None,
        })
    }

    /// The item with its mark, to be told apart for as long as an Undo is
    /// kept; `None` when what it takes for that cannot be read.
    pub(super) fn kept(mut self) -> Option<Self> {
        let stored = stored_item(&gio::File::for_uri(&self.uri), &Cancellation::new())?;
        self.mark = Some(stored.mark()?);
        Some(self)
    }

    /// Whether the item at its address is still this one. Asks the Trash
    /// folder itself where the item is `stored`, as the backend may still
    /// answer for the item that was there before.
    pub(super) fn is_there(&self, stored: Option<&StoredItem>, cancel: &Cancellation) -> bool {
        if self.file.as_ref().is_some_and(|file| !file.is_there()) {
            return false;
        }
        let item = gio::File::for_uri(&self.uri);
        let asked = match stored {
            Some(_) => None,
            None => stored_item(&item, cancel),
        };
        if let Some(stored) = stored.or(asked.as_ref()) {
            return match &self.mark {
                Some(mark) => stored.is_from(&self.original_path) && stored.mark().as_ref() == Some(mark),
                None => stored.is_from(&self.original_path) && stored.was_deleted_at(self.deleted_at),
            };
        }
        if self.mark.is_some() {
            // It was in a Trash folder, and cannot be compared now.
            return false;
        }
        let info = item.query_info(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancel.cancellable()),
        );
        info.is_ok_and(|info| {
            let entry = entry_from_info(&item, &info);
            let deleted_at = entry.trash_deletion_date.and_then(|at| u64::try_from(at).ok());
            entry.trash_orig_path.as_deref() == Some(self.original_path.as_path())
                && deleted_at == Some(self.deleted_at)
        })
    }
}

/// Lists the items in the Recycle Bin.
///
/// # Errors
///
/// Cancellation, or the backend's failure (for example when the Trash
/// backend of `GVfs` is not installed).
pub async fn list_recycle_bin(cancel: &Cancellation) -> Result<Vec<RecycledItem>, OpsError> {
    let cancel = cancel.clone();
    on_worker(move || list_recycle_bin_blocking(&cancel)).await
}

/// The number of items in the Recycle Bin; Empty Recycle Bin is disabled
/// at zero (OPS-042).
///
/// # Errors
///
/// Cancellation, or the backend's failure.
pub async fn recycle_bin_item_count(cancel: &Cancellation) -> Result<u32, OpsError> {
    let cancel = cancel.clone();
    on_worker(move || {
        let bin = gio::File::for_uri(TRASH_URI);
        let info = bin.query_info(
            "trash::item-count",
            gio::FileQueryInfoFlags::NONE,
            Some(cancel.cancellable()),
        )?;
        Ok(info.attribute_uint32("trash::item-count"))
    })
    .await
}

/// One item in the Recycle Bin, as a quick listing names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecycledName {
    /// The item's `trash:///` URI.
    pub uri: String,
    /// The name it is shown with.
    pub name: String,
}

/// One item in the Recycle Bin that is to be deleted for good, as it was
/// when the question about it was made: only this very item is deleted,
/// never another one that took its name meanwhile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletableItem {
    /// The item's `trash:///` URI.
    pub uri: String,
    /// The name it is shown with.
    pub name: String,
    /// Where its Trash folder keeps it, and what tells it apart from
    /// another one there; `None` when it was gone by then, or that cannot
    /// be read: nothing is deleted for it.
    kept: Option<(PathBuf, StoredMark)>,
}

/// What a listing of items to delete reads of each: their names and places.
const DELETABLE_ATTRIBUTES: &str = "standard::name,standard::display-name,standard::target-uri";

/// Everything in the Recycle Bin, to ask about and then to delete with
/// [`delete_from_recycle_bin_reporting`].
///
/// # Errors
///
/// Cancellation, or the backend's failure.
pub async fn everything_to_delete(cancel: &Cancellation) -> Result<Vec<DeletableItem>, OpsError> {
    let cancel = cancel.clone();
    on_worker(move || everything_to_delete_blocking(&cancel)).await
}

/// [`everything_to_delete`] on the calling thread.
fn everything_to_delete_blocking(cancel: &Cancellation) -> Result<Vec<DeletableItem>, OpsError> {
    let listed = listed_blocking(DELETABLE_ATTRIBUTES, cancel, |listing, info| {
        let place = info.attribute_string("standard::target-uri");
        let item = DeletableItem {
            uri: listing.child(info).uri().to_string(),
            name: info.display_name().to_string(),
            kept: None,
        };
        (item, place)
    })?;
    let mut marks = MarkReader::default();
    let mut items = Vec::with_capacity(listed.len());
    for (mut item, place) in listed {
        cancel.check()?;
        let path = place.and_then(|place| gio::File::for_uri(&place).path());
        item.kept = path.and_then(|path| marks.read(&path).map(|mark| (path, mark)));
        items.push(item);
    }
    Ok(items)
}

/// The `shown` items, selected in the Recycle Bin, to ask about and then to
/// delete with [`delete_from_recycle_bin_reporting`]. One whose original
/// location or deletion date is not what was shown is another item by now,
/// and nothing is deleted for it.
///
/// # Errors
///
/// Only a cancellation.
pub async fn selected_to_delete(
    shown: Vec<RecycledItem>,
    cancel: &Cancellation,
) -> Result<Vec<DeletableItem>, OpsError> {
    let cancel = cancel.clone();
    on_worker(move || selected_to_delete_blocking(shown, &cancel)).await
}

/// [`selected_to_delete`] on the calling thread. From [`LISTED_FROM`] items
/// on, where they are kept is read from one listing.
fn selected_to_delete_blocking(
    shown: Vec<RecycledItem>,
    cancel: &Cancellation,
) -> Result<Vec<DeletableItem>, OpsError> {
    let places = if shown.len() >= LISTED_FROM {
        listed_targets(cancel)?
    } else {
        HashMap::new()
    };
    let mut marks = MarkReader::default();
    let mut items = Vec::with_capacity(shown.len());
    for item in shown {
        cancel.check()?;
        let place = places
            .get(&item.uri)
            .cloned()
            .or_else(|| target_uri(&gio::File::for_uri(&item.uri), cancel));
        let path = place.and_then(|place| gio::File::for_uri(&place).path());
        let kept = path.and_then(|path| marks.read(&path).map(|mark| (path, mark)));
        let is_shown = |(_, mark): &(PathBuf, StoredMark)| {
            mark.fits(item.original_path.as_deref(), item.deletion_date.as_deref())
        };
        items.push(DeletableItem {
            kept: kept.filter(is_shown),
            uri: item.uri,
            name: item.name,
        });
    }
    Ok(items)
}

/// Lists the items in the Recycle Bin by name only, which the backend
/// answers many times faster than [`list_recycle_bin`], since it need not
/// read each item's description: what counting them needs.
///
/// # Errors
///
/// Cancellation, or the backend's failure.
pub async fn list_recycle_bin_names(cancel: &Cancellation) -> Result<Vec<RecycledName>, OpsError> {
    let cancel = cancel.clone();
    on_worker(move || {
        listed_blocking(NAME_ATTRIBUTES, &cancel, |listing, info| RecycledName {
            uri: listing.child(info).uri().to_string(),
            name: info.display_name().to_string(),
        })
    })
    .await
}

/// Puts each of the Recycle Bin items `uris` back where it came from. The
/// outcome lists the restored locations, to select them, and Undo moves
/// them to the Trash again.
///
/// # Errors
///
/// None for the whole request; each item's failure is reported in the
/// outcome's result.
pub async fn restore_from_recycle_bin(
    uris: &[String],
    context: &OperationContext,
) -> Result<TransferOutcome, OpsError> {
    let uris = uris.to_vec();
    let context = context.clone();
    on_worker(move || Ok(restore_items_blocking(&uris, &context))).await
}

/// Deletes the Recycle Bin items at `uris` now permanently, leaving the
/// others. After a question, [`delete_from_recycle_bin_reporting`] deletes
/// only what it was about.
/// An item that fails is asked about as Windows asks, in the progress
/// window, through `context`'s question.
///
/// # Errors
///
/// Only a cancellation; each item's failure is in the result.
pub async fn delete_from_recycle_bin(
    uris: &[String],
    context: &OperationContext,
) -> Result<TransferResult, OpsError> {
    let now = |uri: &String| RecycledItem {
        uri: uri.clone(),
        name: GioNode::new(uri).display_name(),
        original_path: None,
        deleted_at: None,
        deletion_date: None,
    };
    let items = selected_to_delete(uris.iter().map(now).collect(), &context.cancel).await?;
    delete_from_recycle_bin_reporting(items, context, |_| {}).await
}

/// Deletes the Recycle Bin `items` permanently, each only while it is still
/// the item that was listed: another one that took its name since is left
/// alone, and the one listed is said to be gone. An item that fails is asked
/// about as [`delete_from_recycle_bin`] asks. Reports to `progress` how many
/// items are done, as Windows' progress window counts them while it deletes.
///
/// # Errors
///
/// None for the whole request; each item's failure is in the result.
pub async fn delete_from_recycle_bin_reporting(
    items: Vec<DeletableItem>,
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<TransferResult, OpsError> {
    let context = context.clone();
    on_worker(move || Ok(delete_items_blocking(&items, &context, progress))).await
}

/// Deletes everything in the Recycle Bin permanently, for Empty Recycle Bin
/// without a question.
///
/// # Errors
///
/// When the Recycle Bin cannot be listed. Each item's failure is asked
/// about, as [`delete_from_recycle_bin`] asks, and is in the result.
pub async fn empty_recycle_bin(context: &OperationContext) -> Result<TransferResult, OpsError> {
    empty_recycle_bin_reporting(context, |_| {}).await
}

/// [`empty_recycle_bin`], reporting to `progress` how many items are done.
///
/// # Errors
///
/// When the Recycle Bin cannot be listed.
pub async fn empty_recycle_bin_reporting(
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<TransferResult, OpsError> {
    let context = context.clone();
    on_worker(move || {
        let items = everything_to_delete_blocking(&context.cancel)?;
        Ok(delete_items_blocking(&items, &context, progress))
    })
    .await
}

/// [`list_recycle_bin`] on the calling thread.
fn list_recycle_bin_blocking(cancel: &Cancellation) -> Result<Vec<RecycledItem>, OpsError> {
    Ok(list_with_places(cancel)?.items)
}

/// The Recycle Bin's items, and for each the file holding it, when that is on
/// this computer.
struct Listed {
    items: Vec<RecycledItem>,
    places: Vec<Option<PathBuf>>,
}

impl Listed {
    /// The items that are the files of `files`, by the path each came from,
    /// with the file as it is listed. An item whose place the backend does not
    /// name is taken for it, as only the backend can tell.
    fn noted(&self, files: &TrashedFiles) -> HashMap<&Path, (&RecycledItem, Option<TrashedFile>)> {
        let mut noted = HashMap::new();
        for (item, place) in self.items.iter().zip(&self.places) {
            let path = item.original_path.as_deref();
            let Some((path, file)) = path.and_then(|path| Some((path, files.from(path)?))) else {
                continue;
            };
            let number = file.number;
            let file = place.clone().map(|place| TrashedFile { number, place });
            if file.as_ref().is_none_or(TrashedFile::is_there) {
                noted.insert(path, (item, file));
            }
        }
        noted
    }
}

/// [`list_recycle_bin_blocking`] with the places of the items.
fn list_with_places(cancel: &Cancellation) -> Result<Listed, OpsError> {
    let listed = listed_blocking(ATTRIBUTES, cancel, |listing, info| {
        let entry = entry_from_info(&listing.child(info), info);
        let place = entry.meta.trash_file.as_deref();
        let place = place.and_then(|place| gio::File::for_uri(place).path());
        let item = RecycledItem {
            uri: entry.uri,
            name: entry.name,
            original_path: entry.trash_orig_path,
            deleted_at: entry
                .trash_deletion_date
                .and_then(|seconds| u64::try_from(seconds).ok()),
            deletion_date: entry.meta.trash_date,
        };
        (item, place)
    })?;
    let (items, places) = listed.into_iter().unzip();
    Ok(Listed { items, places })
}

#[cfg(test)]
thread_local! {
    /// How often this thread listed the Recycle Bin.
    static LISTED_HERE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Each item of the Recycle Bin, read with `attributes` and made by
/// `item`. The listing is closed on success, cancellation and error alike.
fn listed_blocking<T>(
    attributes: &str,
    cancel: &Cancellation,
    item: impl FnMut(&gio::FileEnumerator, &gio::FileInfo) -> T,
) -> Result<Vec<T>, OpsError> {
    cancel.check()?;
    // Without a watcher, GVfs skips rescanning when the Trash folder's
    // modification time is unchanged. A rapid delete and new Trash can
    // share even a nanosecond timestamp, leaving the new item invisible.
    keep_trash_watched();
    let bin = gio::File::for_uri(TRASH_URI);
    #[cfg(test)]
    LISTED_HERE.with(|listed| listed.set(listed.get() + 1));
    enumerate_recycle_bin(&bin, attributes, cancel, item)
}

/// How many watches on `trash:///` this process made, for tests.
static WATCHES_MADE: AtomicUsize = AtomicUsize::new(0);

/// Makes sure that the Trash backend of `GVfs` watches the Trash folders,
/// which it does while a program watches `trash:///`: with the process's
/// one watch, made on a thread of its own the first time the Recycle Bin
/// is listed and kept while the process runs. True once it watches.
///
/// Each listing used to make a watch of its own and drop it: the backend
/// kept sending its changes to every watch whose connection had closed,
/// and with thousands of changes it spent minutes on them, listing items
/// that were gone meanwhile.
fn keep_trash_watched() -> bool {
    static WATCHED: OnceLock<bool> = OnceLock::new();
    *WATCHED.get_or_init(|| {
        let (made, is_made) = std::sync::mpsc::channel();
        let watching = thread::Builder::new()
            .name(String::from("recycle-bin-watch"))
            .spawn(move || {
                let context = glib::MainContext::new();
                let _ = context.with_thread_default(|| {
                    let bin = gio::File::for_uri(TRASH_URI);
                    let monitor = bin
                        .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
                        .ok();
                    if monitor.is_some() {
                        WATCHES_MADE.fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = made.send(monitor.is_some());
                    if monitor.is_some() {
                        // The watch's replies arrive on this context.
                        loop {
                            context.iteration(true);
                        }
                    }
                });
            });
        watching.is_ok() && is_made.recv().unwrap_or(false)
    })
}

/// Reads a listing with `attributes`, making each item with `item`.
fn enumerate_recycle_bin<T>(
    bin: &gio::File,
    attributes: &str,
    cancel: &Cancellation,
    item: impl FnMut(&gio::FileEnumerator, &gio::FileInfo) -> T,
) -> Result<Vec<T>, OpsError> {
    let listing = bin.enumerate_children(
        attributes,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel.cancellable()),
    )?;
    let items = read_items(&listing, cancel, item);
    // Closing only releases the listing; what was read stays valid.
    let _ = listing.close(gio::Cancellable::NONE);
    items
}

/// Reads every item of an open Recycle Bin listing.
fn read_items<T>(
    listing: &gio::FileEnumerator,
    cancel: &Cancellation,
    mut item: impl FnMut(&gio::FileEnumerator, &gio::FileInfo) -> T,
) -> Result<Vec<T>, OpsError> {
    let mut items = Vec::new();
    loop {
        cancel.check()?;
        let Some(info) = listing.next_file(Some(cancel.cancellable()))? else {
            return Ok(items);
        };
        items.push(item(listing, &info));
    }
}

/// Restores each item of `uris`, asking about each failure.
fn restore_items_blocking(uris: &[String], context: &OperationContext) -> TransferOutcome {
    let mut outcome = TransferOutcome::default();
    let mut questions = ItemQuestions::new(context, TransferMode::Move);
    for (index, uri) in uris.iter().enumerate() {
        let name = GioNode::new(uri).display_name();
        let item = AskedItem {
            name: &name,
            uri,
            more_items: index + 1 < uris.len(),
        };
        if let Some(restored) = questions.run(&mut outcome.result, item, || restore_item(uri, context)) {
            outcome.result.done.push(uri.clone());
            outcome.created.push(restored);
        }
        if outcome.result.cancelled {
            break;
        }
    }
    if !outcome.created.is_empty() {
        forget_removed_items();
        let restored = outcome.created.clone();
        outcome.undo = Some(UndoRecord::Restore { restored });
    }
    outcome
}

/// Lists the Recycle Bin once, so the Trash backend of `GVfs` forgets the
/// items an operation took out of it.
///
/// While no program watches `trash:///`, gvfsd-trash updates its record of
/// the Trash folder only when the Recycle Bin is listed, and restoring or
/// deleting an item does not update that record. An item trashed later
/// under the same name would then never be listed, although it is in the
/// Trash. A failed listing only leaves this work to the next one; it runs
/// even after a cancellation, because the removals already happened.
///
/// The operation waits for it at most [`FORGET_WAIT`], and it finishes
/// on its own thread after that: a backend that takes longer is busy
/// following the changes for a program that watches `trash:///`, which
/// updates its record anyway, and after thousands of removals it could
/// hold the operation for a minute.
pub(super) fn forget_removed_items() {
    let (done, finished) = std::sync::mpsc::channel::<()>();
    let listing = thread::Builder::new()
        .name(String::from("recycle-bin-forget"))
        .spawn(move || {
            let _ = listed_blocking(NAME_ATTRIBUTES, &Cancellation::new(), |_, _| ());
            let _ = done.send(());
        });
    if listing.is_ok() {
        let _ = finished.recv_timeout(FORGET_WAIT);
    }
}

/// Restores the Recycle Bin item `uri` to its original location and
/// returns that location's URI.
pub(super) fn restore_item(uri: &str, context: &OperationContext) -> Result<String, OpsError> {
    context.cancel.check()?;
    let item = top_level_item(uri)?;
    let info = item.query_info(
        ATTRIBUTES,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(context.cancellable()),
    )?;
    let entry = entry_from_info(&item, &info);
    let Some(original_path) = entry.trash_orig_path else {
        return Err(OpsError::failed(crate::i18n::format_message(
            "The Recycle Bin does not record where “{name}” came from.",
            &[("name", &entry.name)],
        )));
    };
    put_back(&item, &original_path, None, context)
}

/// Where a Trash folder keeps an item, and the mark of the very item that is
/// to be moved out of it, when it was read.
pub(super) type Stored<'a> = (&'a StoredItem, Option<&'a StoredMark>);

/// Moves `item` out of the Recycle Bin to `original_path`, never
/// overwriting, and returns the restored item's URI. An item whose place
/// in a Trash folder is known (`stored`) is moved from there, as the
/// backend would move it, where a rename does it.
fn put_back(
    item: &gio::File,
    original_path: &Path,
    stored: Option<Stored<'_>>,
    context: &OperationContext,
) -> Result<String, OpsError> {
    let target = gio::File::for_path(original_path);
    let taken = || name_taken_in_original_folder(original_path);
    move_out(item, stored, &target, context, taken, |target| {
        recreate_original_folder(target, context)
    })
}

/// Moves the Recycle Bin item `item` to `target`, never overwriting, and
/// returns `target`'s URI: from its Trash folder where it is known to be
/// `stored` and a rename does it, otherwise through the backend. With its
/// mark, only the very item marked is moved, by either. `taken` is the error
/// when `target` exists; `prepare` runs once the checks passed, right before
/// the move.
pub(super) fn move_out(
    item: &gio::File,
    stored: Option<Stored<'_>>,
    target: &gio::File,
    context: &OperationContext,
    taken: impl Fn() -> OpsError,
    prepare: impl FnOnce(&gio::File) -> Result<(), OpsError>,
) -> Result<String, OpsError> {
    let destination = GioNode::from_file(target.clone());
    // A drag may go to a share, where only the backend moves it.
    let direct = stored.zip(destination.walks_by_path());
    // XFER-020: the target and every location the item's tree creates
    // below it. The Recycle Bin itself is no protected location.
    let source = direct.as_ref().map_or_else(
        || GioNode::from_file(item.clone()),
        |((stored, _), _)| stored.node(),
    );
    let protection = &context.protection;
    protection
        .check_tree(&source, &destination, &context.cancel, SourceChange::Kept)
        .map_err(|error| match error {
            // Only the item's own tree is looked at.
            OpsError::NotFound(_) => gone_from_recycle_bin(),
            error => error,
        })?;
    if unless_cancelled(&context.cancel, || destination.exists(Some(&context.cancel)))? {
        return Err(taken());
    }
    prepare(target)?;
    if let Some(((stored, mark), path)) = direct {
        if stored.put_back(&path, mark)? {
            return Ok(target.uri().to_string());
        }
    } else if let Some((stored, Some(mark))) = stored {
        // The backend moves whatever is at the address.
        if !mark.is_at(&stored.file) {
            return Err(gone_from_recycle_bin());
        }
    }
    // Never overwriting (no OVERWRITE flag) and never degrading to a copy
    // that could leave a partial item behind (XFER-011).
    let flags = gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE;
    match item.move_(target, flags, Some(context.cancellable()), None) {
        Ok(()) => Ok(target.uri().to_string()),
        Err(error) if error.matches(gio::IOErrorEnum::Exists) => Err(taken()),
        Err(error) => Err(error.into()),
    }
}

/// OPS-041: creates the missing folders above a restored item's original
/// location.
pub(super) fn recreate_original_folder(
    target: &gio::File,
    context: &OperationContext,
) -> Result<(), OpsError> {
    let Some(folder) = target.parent() else {
        return Ok(());
    };
    match folder.make_directory_with_parents(Some(context.cancellable())) {
        Ok(()) => Ok(()),
        Err(error) if error.matches(gio::IOErrorEnum::Exists) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// The refusal to restore onto a name that is taken again.
fn name_taken_in_original_folder(original_path: &Path) -> OpsError {
    let name = path_name(original_path);
    OpsError::Exists(crate::i18n::format_message(
        "An item named “{name}” already exists in its original folder. It was left in the Recycle Bin.",
        &[("name", &name)],
    ))
}

/// Deletes each of `items` permanently, asking about each failure as
/// Windows does: an item that is gone asks "Item Not Found", one the user
/// may not delete "File Access Denied", anything else "Interrupted
/// Action".
fn delete_items_blocking(
    items: &[DeletableItem],
    context: &OperationContext,
    mut progress: impl FnMut(Progress),
) -> TransferResult {
    let mut result = TransferResult::default();
    let mut store = StoreDeleter::default();
    let mut questions = ItemQuestions::new(context, TransferMode::Delete);
    let mut reports = ItemReports::new(items.len());
    let places: Vec<Option<&Path>> = items
        .iter()
        .map(|item| item.kept.as_ref().map(|(path, _)| path.as_path()))
        .collect();
    for (position, index) in deletion_order(&places).into_iter().enumerate() {
        let item = &items[index];
        let name = GioNode::new(&item.uri).display_name();
        reports.report(position, &name, &mut progress);
        let asked = AskedItem {
            name: &name,
            uri: &item.uri,
            more_items: position + 1 < items.len(),
        };
        if questions
            .run(&mut result, asked, || {
                if let Some((path, _)) = &item.kept {
                    // The Recycle Bin of a mounted share is on its server.
                    let stored = GioNode::new(&crate::location::file_uri(path));
                    if stored.info(None).is_ok() {
                        context.refuse_linked_folders(&stored, Blocked::Deletion, Emptied::Tree)?;
                    }
                }
                delete_item(item, &mut store, &context.cancel)
            })
            .is_some()
        {
            result.done.push(item.uri.clone());
        }
        if result.cancelled {
            break;
        }
    }
    if result.done.is_empty() {
        result.removed_inside = store.has_removed();
    } else {
        forget_removed_items();
    }
    result
}

/// The progress reports of a run over the Recycle Bin's items: one for
/// the first item, then at most one per [`PROGRESS_INTERVAL`], so a run
/// over thousands of items does not flood the window with them.
struct ItemReports {
    /// The items of the run.
    total: usize,
    /// When the last report went.
    last: Option<Instant>,
}

impl ItemReports {
    fn new(total: usize) -> Self {
        Self { total, last: None }
    }

    /// Reports that the item at `index`, called `name`, is under way.
    fn report(&mut self, index: usize, name: &str, progress: &mut impl FnMut(Progress)) {
        let now = Instant::now();
        if self
            .last
            .is_some_and(|last| now.duration_since(last) < PROGRESS_INTERVAL)
        {
            return;
        }
        self.last = Some(now);
        #[expect(clippy::cast_precision_loss, reason = "a fraction for a progress bar")]
        let fraction = index as f64 / self.total.max(1) as f64;
        progress(Progress {
            label: item_label(TransferMode::Delete, name, index + 1, self.total),
            fraction,
            scope: ProgressScope::Batch,
            bytes: None,
            items: Some(ItemCount {
                done: index as u64,
                total: self.total as u64,
            }),
            name: Some(name.to_owned()),
        });
    }
}

/// Deletes the Recycle Bin item `item` permanently, with everything in a
/// trashed folder, when it is still the one listed: from its Trash folder on
/// disk where `store` finds it kept in one, which spares a large Recycle Bin
/// the backend's work per item, otherwise through the backend.
fn delete_item(
    item: &DeletableItem,
    store: &mut StoreDeleter,
    cancel: &Cancellation,
) -> Result<(), OpsError> {
    cancel.check()?;
    let file = top_level_item(&item.uri)?;
    let Some((path, mark)) = &item.kept else {
        return Err(gone_from_recycle_bin());
    };
    if !store.delete(path, mark, cancel)? {
        file.delete(Some(cancel.cancellable()))?;
    }
    Ok(())
}

/// The Recycle Bin item `uri`, when it is directly in the Recycle Bin.
pub(super) fn top_level_item(uri: &str) -> Result<gio::File, OpsError> {
    let item = gio::File::for_uri(uri);
    let bin = gio::File::for_uri(TRASH_URI);
    let is_top_level = item.parent().is_some_and(|parent| parent.equal(&bin));
    if !item.has_uri_scheme("trash") || !is_top_level {
        return Err(OpsError::failed(crate::i18n::gettext(
            "Only whole items in the Recycle Bin can be restored or deleted there.",
        )));
    }
    Ok(item)
}

/// Undo of Move to Trash: restores, for each of `original_paths`, the
/// newest Recycle Bin item deleted from there since `since` (seconds since
/// the Unix epoch). An older item from the same place stays in the
/// Recycle Bin.
///
/// Where `files` says which file went there, that one is restored and no
/// other: from where the home Trash keeps it, or, when it is not certainly
/// there still, as the listing has it. The listing takes longer the more the
/// Recycle Bin holds.
///
/// # Errors
///
/// Only a Recycle Bin that cannot be listed fails the whole Undo; an item
/// that cannot be restored is reported in the result instead.
pub(crate) fn restore_trashed_since(
    original_paths: &[PathBuf],
    since: u64,
    files: &TrashedFiles,
    context: &OperationContext,
) -> Result<TransferResult, OpsError> {
    let mut found: Vec<Option<TrashedItem>> = original_paths
        .iter()
        .map(|path| find_noted(path, files))
        .collect();
    let is_missing = |(path, item): (&PathBuf, &Option<TrashedItem>)| item.is_none().then(|| path.clone());
    let missing: Vec<PathBuf> = original_paths.iter().zip(&found).filter_map(is_missing).collect();
    if !missing.is_empty() {
        let mut listed = find_trashed_since(&missing, since, files, &context.cancel)?.into_iter();
        for item in found.iter_mut().filter(|item| item.is_none()) {
            *item = listed.next().flatten();
        }
    }
    Ok(restore_found(original_paths, &found, context))
}

/// The item of the home Trash that `files` says went there from `path`;
/// `None` when that is not certain: the Recycle Bin must be listed for it.
fn find_noted(path: &Path, files: &TrashedFiles) -> Option<TrashedItem> {
    let (stored, mark) = still_in_home_trash(files.from(path)?, path)?;
    let item = gio::File::for_uri(TRASH_URI).child(stored.file.file_name()?);
    home_name(&item)?;
    Some(TrashedItem {
        uri: item.uri().to_string(),
        original_path: path.to_path_buf(),
        deleted_at: stored.deleted_at()?,
        mark: Some(mark),
        stored: Some(stored),
        file: None,
    })
}

/// Puts the file `number`, which went to the Recycle Bin from
/// `original_path` a moment ago, back there, never overwriting. `None` when
/// the home Trash does not certainly hold it ([`stored_in_home_trash`]):
/// then the backend must be asked for it.
pub(super) fn put_back_just_trashed(
    number: FileNumber,
    original_path: &Path,
    context: &OperationContext,
) -> Option<Result<String, OpsError>> {
    let (stored, mark) = stored_in_home_trash(number, original_path)?;
    let item = gio::File::for_uri(TRASH_URI).child(stored.file.file_name()?);
    home_name(&item)?;
    let back = put_back(&item, original_path, Some((&stored, Some(&mark))), context);
    if back.is_ok() {
        forget_removed_items();
    }
    Some(back)
}

/// What an Undo of Move to Trash finds when a name it restores is taken
/// again ([`trashed_items_for_taken_names`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashedItems {
    /// The Recycle Bin items to restore, each as it was found, so the
    /// restore can tell whether its address still holds it.
    pub items: Vec<TrashedItem>,
    /// The step for the items that are no longer in the Recycle Bin, whose
    /// Undo says so; `None` when every item is there.
    pub gone: Option<UndoRecord>,
}

/// The items an Undo (or Redo) of `record` restores, when `record` is a
/// Move to Trash and something else has one of their names now: the window
/// then restores them as Restore does, which asks "Replace or Skip Files"
/// about each taken name ([`super::scan_restore_conflicts`]). `None` for
/// anything else, which [`super::reverse_deleting`] reverses.
///
/// # Errors
///
/// When the Recycle Bin cannot be listed, and cancellation.
pub async fn trashed_items_for_taken_names(
    record: &UndoRecord,
    cancel: &Cancellation,
) -> Result<Option<TrashedItems>, OpsError> {
    let UndoRecord::Trash {
        original_paths,
        trashed_since,
        files,
    } = record.clone()
    else {
        return Ok(None);
    };
    let cancel = cancel.clone();
    on_worker(move || {
        // A link counts, even one whose target is gone.
        if !original_paths.iter().any(|path| path.symlink_metadata().is_ok()) {
            return Ok(None);
        }
        let found = find_trashed_since(&original_paths, trashed_since, &files, &cancel)?;
        let mut items = TrashedItems {
            items: Vec::new(),
            gone: None,
        };
        let mut gone = Vec::new();
        for (path, item) in original_paths.into_iter().zip(found) {
            match item {
                Some(item) => items.items.push(item),
                None => gone.push(path),
            }
        }
        items.gone = (!gone.is_empty()).then_some(UndoRecord::Trash {
            original_paths: gone,
            trashed_since,
            files,
        });
        Ok(Some(items))
    })
    .await
}

/// The Recycle Bin item, for each of `original_paths`, deleted from it
/// most recently since `since`, or `None` when there is none. Undo of a
/// Replace looks them up before it moves anything else to the Trash
/// from the same paths, so it restores the replaced files, not those. Where
/// `files` says which file it was, no other one counts.
///
/// # Errors
///
/// When the Recycle Bin cannot be listed.
pub(crate) fn find_trashed_since(
    original_paths: &[PathBuf],
    since: u64,
    files: &TrashedFiles,
    cancel: &Cancellation,
) -> Result<Vec<Option<TrashedItem>>, OpsError> {
    let listed = listing_holding(original_paths, since, files, cancel)?;
    let newest = newest_trashed_by_path(&listed.items, since);
    let noted = listed.noted(files);
    Ok(original_paths
        .iter()
        .map(|path| {
            if files.from(path).is_none() {
                return TrashedItem::of(newest.get(path.as_path())?);
            }
            // The very file that went there, never another one from there.
            let (item, file) = noted.get(path.as_path())?;
            let mut item = TrashedItem::of(item)?;
            item.file.clone_from(file);
            Some(item)
        })
        .collect())
}

/// The Recycle Bin items deleted from `path` since `since`, by their
/// addresses, listed again a
/// few times while there are fewer than `expected`: the backend may list
/// an item a moment after it went there.
///
/// # Errors
///
/// When the Recycle Bin cannot be listed.
pub(super) fn trashed_from(
    path: &Path,
    since: u64,
    expected: usize,
    cancel: &Cancellation,
) -> Result<HashMap<String, TrashedItem>, OpsError> {
    let is_from = |item: &RecycledItem| {
        item.original_path.as_deref() == Some(path) && item.deleted_at.is_some_and(|at| at >= since)
    };
    let mut relists = 0;
    loop {
        let items: HashMap<String, TrashedItem> = list_recycle_bin_blocking(cancel)?
            .into_iter()
            .filter(is_from)
            .filter_map(|item| Some((item.uri.clone(), TrashedItem::of(&item)?)))
            .collect();
        if items.len() >= expected || relists == RELISTS {
            return Ok(items);
        }
        relists += 1;
        thread::sleep(RELIST_WAIT);
    }
}

/// The item just deleted from `path`, given those that were `there` from
/// it before: `None` when it cannot be told for certain.
pub(super) fn just_trashed_from(
    path: &Path,
    since: u64,
    there: &HashMap<String, TrashedItem>,
) -> Option<TrashedItem> {
    let now = trashed_from(path, since, there.len() + 1, &Cancellation::new()).ok()?;
    let mut new = now
        .into_values()
        .filter(|item| there.get(&item.uri) != Some(item));
    new.next().filter(|_| new.next().is_none())
}

/// Restores each found Recycle Bin item (`found`, from
/// [`find_trashed_since`]) to its path of `original_paths`, never
/// overwriting, asking about each failure. One that is not the item found
/// any more stays where it is, and the one found is said to be gone.
pub(crate) fn restore_found(
    original_paths: &[PathBuf],
    found: &[Option<TrashedItem>],
    context: &OperationContext,
) -> TransferResult {
    let mut result = TransferResult::default();
    // Only a cancellation fails the listing.
    let is_unknown = |item: &&Option<TrashedItem>| item.as_ref().is_none_or(|item| item.stored.is_none());
    let targets = if found.iter().filter(is_unknown).count() >= LISTED_FROM {
        let Ok(targets) = listed_targets(&context.cancel) else {
            result.cancelled = true;
            return result;
        };
        targets
    } else {
        HashMap::new()
    };
    let mut questions = ItemQuestions::new(context, TransferMode::Move);
    for (index, (original_path, item)) in original_paths.iter().zip(found).enumerate() {
        let name = path_name(original_path);
        let asked = AskedItem {
            name: &name,
            uri: item.as_ref().map_or("", |item| item.uri.as_str()),
            more_items: index + 1 < original_paths.len(),
        };
        let restore = || match item {
            Some(item) => {
                let listed = || targets.get(&item.uri).and_then(|target| stored_target(target));
                let stored = item.stored.clone().or_else(listed);
                // Read before the check, so that the move is of the item checked.
                let noted = item.file.as_ref().and(stored.as_ref());
                let mark = item.mark.clone().or_else(|| noted?.mark());
                if !item.is_there(stored.as_ref(), &context.cancel) {
                    context.cancel.check()?;
                    return Err(gone_from_recycle_bin());
                }
                let trashed = gio::File::for_uri(&item.uri);
                let stored = stored.as_ref().map(|stored| (stored, mark.as_ref()));
                put_back(&trashed, original_path, stored, context)
            }
            None => Err(gone_from_recycle_bin()),
        };
        if let Some(uri) = questions.run(&mut result, asked, restore) {
            result.done.push(uri);
        }
        if result.cancelled {
            break;
        }
    }
    if !result.done.is_empty() {
        forget_removed_items();
    }
    result
}

/// The Recycle Bin's items, listed again a few times while one of
/// `original_paths` deleted since `since` is not listed yet: the backend
/// may list an item a moment after the Move to Trash finished.
fn listing_holding(
    original_paths: &[PathBuf],
    since: u64,
    files: &TrashedFiles,
    cancel: &Cancellation,
) -> Result<Listed, OpsError> {
    let mut listed = list_with_places(cancel)?;
    let mut relists = 0;
    while relists < RELISTS && {
        let newest = newest_trashed_by_path(&listed.items, since);
        let noted = listed.noted(files);
        // Certainly there, while only others from its place are listed.
        let is_late =
            |path: &Path| files.from(path).is_some_and(TrashedFile::is_there) && !noted.contains_key(path);
        original_paths
            .iter()
            .any(|path| !newest.contains_key(path.as_path()) || is_late(path))
    } {
        thread::sleep(RELIST_WAIT);
        listed = list_with_places(cancel)?;
        relists += 1;
    }
    Ok(listed)
}

/// The newest of `items` deleted from each original path since `since`,
/// by that path: one pass over the Recycle Bin, so an Undo of thousands
/// of items does not read the whole listing once per item. Of items
/// deleted in the same second, the one listed last counts.
fn newest_trashed_by_path(items: &[RecycledItem], since: u64) -> HashMap<&Path, &RecycledItem> {
    let mut newest: HashMap<&Path, &RecycledItem> = HashMap::new();
    for item in items {
        let (Some(path), Some(deleted_at)) = (item.original_path.as_deref(), item.deleted_at) else {
            continue;
        };
        if deleted_at < since {
            continue;
        }
        newest
            .entry(path)
            .and_modify(|known| {
                if known.deleted_at <= Some(deleted_at) {
                    *known = item;
                }
            })
            .or_insert(item);
    }
    newest
}

/// The last component of `path`, for messages.
pub(super) fn path_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listings_share_the_process_s_one_watch_of_the_recycle_bin() {
        assert_eq!(std::env::var("OX_ISOLATED_SESSION").as_deref(), Ok("1"));
        let data = PathBuf::from(std::env::var_os("XDG_DATA_HOME").expect("private data directory"));
        assert!(data.starts_with(std::env::temp_dir()));
        assert_eq!(glib::user_data_dir(), data);

        // The real GVfs backend; nothing is trashed or removed.
        for _ in 0..16 {
            listed_blocking(NAME_ATTRIBUTES, &Cancellation::new(), |_, _| ()).unwrap();
        }
        let cancelled = Cancellation::new();
        cancelled.cancel();
        let result = listed_blocking(NAME_ATTRIBUTES, &cancelled, |_, _| ());

        assert_eq!(result, Err(OpsError::Cancelled));
        assert!(keep_trash_watched());
        assert_eq!(
            WATCHES_MADE.load(Ordering::Relaxed),
            1,
            "one watch for every listing"
        );
    }

    fn recycled(uri: &str, original: &str, deleted_at: u64) -> RecycledItem {
        RecycledItem {
            uri: uri.to_owned(),
            name: String::from("a.txt"),
            original_path: Some(PathBuf::from(original)),
            deleted_at: Some(deleted_at),
            deletion_date: None,
        }
    }

    /// Moves `paths` to the private home Trash, as Delete does.
    fn delete(paths: &[PathBuf]) -> TrashedFiles {
        assert_eq!(std::env::var("OX_ISOLATED_SESSION").as_deref(), Ok("1"));
        let data = glib::user_data_dir();
        assert!(data.starts_with(std::env::temp_dir()), "a private Recycle Bin");
        let uris: Vec<String> = paths.iter().map(|path| crate::location::file_uri(path)).collect();
        let context = OperationContext::default();
        let mut engine = super::super::run_transfer::gio_transfer_engine(&context, |_| {});
        let run = engine.run(crate::transfer::Operation::Trash, &uris, &context.cancel);
        assert!(paths.iter().all(|path| !path.exists()));
        run.unwrap().trashed
    }

    /// Undo of a delete finds its files in the home Trash without listing the
    /// Recycle Bin, however many they are, under whatever name they are kept
    /// and also when a file has a second name.
    ///
    /// parity: OPS-029, OPS-041
    #[test]
    fn undo_of_a_delete_lists_no_recycle_bin() {
        let folder = tempfile::tempdir().unwrap();
        let name = |number| format!("{}/Undone {}.txt", number % 2, number / 2);
        let paths: Vec<PathBuf> = (0..70).map(|number| folder.path().join(name(number))).collect();
        for path in &paths {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, path.as_os_str().as_encoded_bytes()).unwrap();
        }
        std::fs::hard_link(&paths[0], folder.path().join("second name")).unwrap();
        let files = delete(&paths);
        if files == TrashedFiles::default() {
            return; // An overlay, as in a container: the Recycle Bin is listed.
        }
        LISTED_HERE.set(0);

        let undone = restore_trashed_since(&paths, 0, &files, &OperationContext::default()).unwrap();

        assert_eq!((undone.done.len(), undone.errors), (70, Vec::new()));
        assert_eq!(LISTED_HERE.get(), 0);
        for path in &paths {
            assert_eq!(std::fs::read(path).unwrap(), path.as_os_str().as_encoded_bytes());
        }
    }

    /// The Recycle Bin is asked, as before, about an item whose address only
    /// the backend knows, and when the Trash folder is not one to take items
    /// out of directly.
    ///
    /// parity: OPS-041
    #[test]
    fn what_is_not_certain_is_left_to_the_listing() {
        let folder = tempfile::tempdir().unwrap();
        let paths = ["Plain name.txt", "\\odd name.txt"].map(|name| folder.path().join(name));
        for path in &paths {
            std::fs::write(path, b"deleted").unwrap();
        }
        let files = delete(&paths);
        if files == TrashedFiles::default() {
            return; // An overlay, as in a container, does not tell files apart.
        }
        // A backend that first looks at an item while its description is away,
        // as below, never learns where it came from.
        let cancel = Cancellation::new();
        let listed = || find_trashed_since(&paths, 0, &TrashedFiles::default(), &cancel).unwrap();
        while listed().contains(&None) {}
        assert!(files.from(&paths[1]).is_some());
        assert_eq!(find_noted(&paths[1], &files), None);
        assert!(find_noted(&paths[0], &files).is_some());
        let description = glib::user_data_dir().join("Trash/info/Plain name.txt.trashinfo");
        let text = std::fs::read_to_string(&description).unwrap();
        std::fs::write(&description, text.replace("Plain", "Another")).unwrap();
        assert_eq!(
            find_noted(&paths[0], &files),
            None,
            "deleted from elsewhere since"
        );
        std::fs::write(&description, text).unwrap();

        let (info, moved) = (
            glib::user_data_dir().join("Trash/info"),
            folder.path().join("info"),
        );
        std::fs::rename(&info, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &info).unwrap();
        let through_a_link = find_noted(&paths[0], &files);
        std::fs::remove_file(&info).unwrap();
        std::fs::rename(&moved, &info).unwrap();

        assert_eq!(through_a_link, None);
        let undone = restore_trashed_since(&paths, 0, &files, &OperationContext::default()).unwrap();
        assert_eq!((undone.done.len(), undone.errors), (2, Vec::new()));
    }

    /// While the deleted file is certainly there, but only another one from its
    /// place is listed yet, the Recycle Bin is listed again; it is never
    /// answered with the other one.
    ///
    /// parity: OPS-029
    #[test]
    fn a_file_listed_late_is_waited_for() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Late.txt");
        std::fs::write(&path, b"another").unwrap();
        delete(std::slice::from_ref(&path));
        // A file that is there and never listed.
        let place = folder.path().join("deleted");
        std::fs::write(&place, b"deleted").unwrap();
        let number = FileNumber::of(&place).unwrap();
        let files = TrashedFiles::of(
            path.clone(),
            TrashedFile {
                number,
                place: place.clone(),
            },
        );
        let paths = [path];
        let cancel = Cancellation::new();
        while find_trashed_since(&paths, 0, &TrashedFiles::default(), &cancel).unwrap()[0].is_none() {}

        LISTED_HERE.set(0);
        assert_eq!(find_trashed_since(&paths, 0, &files, &cancel).unwrap(), [None]);
        assert_eq!(LISTED_HERE.get(), 1 + RELISTS as usize);
        std::fs::remove_file(place).unwrap();
        LISTED_HERE.set(0);
        assert_eq!(find_trashed_since(&paths, 0, &files, &cancel).unwrap(), [None]);
        assert_eq!(
            LISTED_HERE.get(),
            1,
            "it is gone, so there is nothing to wait for"
        );
    }

    /// While the question about a taken name shows, another file from the same
    /// place, deleted in the same second, may get the item's address: it is
    /// not taken for the deleted one.
    ///
    /// parity: OPS-029, OPS-041
    #[test]
    fn the_item_of_a_question_is_the_very_file_that_was_deleted() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Asked about.txt");
        std::fs::write(&path, b"deleted").unwrap();
        let files = delete(std::slice::from_ref(&path));
        if files == TrashedFiles::default() {
            return; // An overlay, as in a container, does not tell files apart.
        }
        std::fs::write(&path, b"in the way").unwrap();
        let record = UndoRecord::Trash {
            original_paths: vec![path.clone()],
            trashed_since: 0,
            files: files.clone(),
        };
        let cancel = Cancellation::new();
        let asked = trashed_items_for_taken_names(&record, &cancel);
        let items = glib::MainContext::new().block_on(asked).unwrap().unwrap().items;
        assert_eq!(items.len(), 1);
        assert!(items[0].is_there(None, &cancel));

        // Its description, with the same place and second, stays.
        let kept = glib::user_data_dir().join("Trash/files/Asked about.txt");
        // Put in its place at once: a backend asked while nothing is there
        // lists nothing, and the listing is rightly repeated.
        let another = glib::user_data_dir().join("another");
        std::fs::write(&another, b"another").unwrap();
        std::fs::rename(&another, &kept).unwrap();

        assert!(!items[0].is_there(None, &cancel));
        // Nor by Undo once the name is free again, which lists no more often
        // for that.
        std::fs::remove_file(&path).unwrap();
        LISTED_HERE.set(0);
        let paths = std::slice::from_ref(&path);
        let undone = restore_trashed_since(paths, 0, &files, &OperationContext::default()).unwrap();
        assert_eq!((undone.done.len(), undone.errors.len()), (0, 1));
        assert_eq!(LISTED_HERE.get(), 1);
        assert!(!path.exists());
        std::fs::remove_file(&kept).unwrap();
        std::fs::remove_file(glib::user_data_dir().join("Trash/info/Asked about.txt.trashinfo")).unwrap();
    }

    #[test]
    fn undo_restores_only_the_newest_item_trashed_by_the_operation() {
        let items = [
            recycled("trash:///a.txt", "/home/user/a.txt", 100),
            recycled("trash:///a.2.txt", "/home/user/a.txt", 205),
            recycled("trash:///a.3.txt", "/home/user/a.txt", 200),
            recycled("trash:///b.txt", "/home/user/b.txt", 300),
        ];

        let found = newest_trashed_by_path(&items, 200);
        let too_old = newest_trashed_by_path(&items, 206);

        let path = Path::new("/home/user/a.txt");
        assert_eq!(
            found.get(path).map(|item| item.uri.as_str()),
            Some("trash:///a.2.txt")
        );
        assert_eq!(too_old.get(path), None);
    }

    #[test]
    fn only_whole_items_in_the_recycle_bin_are_accepted() {
        assert!(top_level_item("trash:///report.txt").is_ok());
        assert!(top_level_item("trash:///folder/inside.txt").is_err());
        assert!(top_level_item("file:///tmp/report.txt").is_err());
    }

    #[test]
    fn a_restore_onto_a_taken_name_says_the_item_stayed_in_the_recycle_bin() {
        let error = name_taken_in_original_folder(Path::new("/home/user/report.txt"));

        assert_eq!(
            error.to_string(),
            "An item named “report.txt” already exists in its original folder. It was left in the Recycle Bin."
        );
    }
}
