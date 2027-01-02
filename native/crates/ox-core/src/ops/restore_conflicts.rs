// SPDX-License-Identifier: AGPL-3.0-only
//! Restore from the Recycle Bin onto names that are taken again, as
//! Windows 11 asks about it (OPS-041, OPS-026, OPS-028).
//!
//! Windows restores an item by moving it back into its original folder,
//! so a name taken there meets the same "Replace or Skip Files" question
//! as any move ("Moving 1 item to Desktop", "The destination already has
//! a file named ..."). The plan is a [`ConflictScan`] like a paste's, so
//! the progress window's question and the File Conflict window ask about
//! it unchanged:
//!
//! - Each item goes back into the folder it was deleted from, under its
//!   original name; one whose name is free goes first, before the user
//!   answers, as Windows queues the conflicts to the end of the job.
//! - Two items deleted from the same place, restored together onto a free
//!   name: the first goes back, and the second meets it, so it is asked
//!   about as any taken name is, as Windows asks about it. Replace then
//!   puts the second in the first one's place, and the first goes back to
//!   the Recycle Bin; of several answered Replace for one name, the last
//!   one is restored.
//! - Skip leaves the item in the Recycle Bin and says nothing more, as
//!   in Windows.
//! - With [`ReplacedFiles::RecycleBin`] (the default, the owner's
//!   choice), Replace moves the item in the original folder to the Recycle Bin
//!   first, then restores the incoming one, as a paste's Replace does
//!   ([`replace_through_recycle_bin`]); should it not arrive, the
//!   replaced item comes back at once. Where nothing can go to the
//!   Recycle Bin, or a file meets a folder, nothing is replaced and the
//!   item stays in the Recycle Bin.
//! - With [`ReplacedFiles::Overwrite`] (Settings > Files & folders, as
//!   Windows does it), a file restored over a file overwrites it, and the
//!   replaced file is gone ([`restore_over`]); Undo says it can't bring it
//!   back. The file the Recycle Bin keeps takes the old file's name in one rename, so a restore stopped
//!   or failed before it leaves the old file as it was and the item in
//!   the Recycle Bin. A folder in the way still goes
//!   to the Recycle Bin: the setting is about files, and a folder is
//!   never deleted as a side effect of Replace.
//! - Both kept in the File Conflict window: the restored item takes
//!   Windows' number, `report (2).txt`, the first free one.
//! - A folder meeting a folder of its name is a conflict too: the insides
//!   of a trashed folder are part of that item, so they cannot be merged
//!   one by one.
//!
//! Every step moves the item natively and, but for that chosen
//! overwrite, never overwrites ([`super::recycle_bin`]), and Undo puts
//! the restored items back in the Recycle Bin, then restores the replaced
//! ones that went there.
//!
//! The Trash backend of `GVfs` answers one request at a time, and planning
//! and restoring an item took several. So each item is read, and moved
//! back, in the Trash folder holding it where that is certain to be the same
//! ([`StoreFinder`]); the backend does the rest, and says why it cannot.
//! Either way only the very item that was listed is moved: another one that
//! took its name in the Recycle Bin since is left alone.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gio::prelude::*;

use super::conflicts::{facts, ConflictScan, NameConflict, PlannedItem, PlannedKind};
use super::context::{on_worker, OperationContext, ReplacedFiles};
use super::error::OpsError;
use super::recycle_bin::{
    forget_removed_items, move_out, path_name, recreate_original_folder, restore_item, top_level_item,
    RecycledItem, TrashedItem,
};
use super::recycle_bin_storage::{gone_from_recycle_bin, FoundItem, Seen, StoreFinder};
use super::resolved_transfer::{
    check_answers, failed, replace_through_recycle_bin, Replaced, Resolution, MAX_KEPT_NUMBER,
};
use super::results::{merge_results, AskedItem, ItemQuestions};
use super::run_transfer::{unix_seconds_now, TransferOutcome};
use super::undo::{Operation, UndoRecord};
use crate::entry::{entry_from_info, ATTRIBUTES};
use crate::gio_node::GioNode;
use crate::location::{kept_both_name, ItemKind};
use crate::transfer::{
    changed_since_asked, is_same_file, AskedAbout, Cancellation, Node, SourceChange, TransferMode,
    TrashedFiles,
};

/// The plan of restoring the Recycle Bin items `uris`: each item goes
/// into the folder it was deleted from, and each one whose original name
/// is taken there, or goes to an earlier item of `uris` first, is a
/// conflict to ask about. An item the Recycle Bin cannot place is planned
/// as free, and its restore says why it failed.
///
/// The plan's `destination_folder` is the folder of its first conflict,
/// or of its first item; [`restores_into_one_folder`] tells whether every
/// item goes there.
///
/// # Errors
///
/// Only cancellation.
pub async fn scan_restore_conflicts(
    uris: &[String],
    cancel: &Cancellation,
) -> Result<ConflictScan, OpsError> {
    let uris = uris.to_vec();
    let cancel = cancel.clone();
    on_worker(move || scan_blocking(&uris, None, &cancel)).await
}

/// The plan of moving the Recycle Bin items `uris`, dragged out of it,
/// into the folder at `folder_uri` under their original names (OPS-046):
/// as [`scan_restore_conflicts`], with that folder in place of each
/// item's original one, so a name taken there asks "Replace or Skip
/// Files" as Windows does, and the restore functions below move them.
///
/// # Errors
///
/// An invalid folder address, or cancellation.
pub async fn scan_drag_out_conflicts(
    uris: &[String],
    folder_uri: &str,
    cancel: &Cancellation,
) -> Result<ConflictScan, OpsError> {
    let folder = crate::location::normalise_item(folder_uri)?;
    let uris = uris.to_vec();
    let cancel = cancel.clone();
    on_worker(move || scan_blocking(&uris, Some(&folder), &cancel)).await
}

/// True when every item of the restore `scan` goes into its
/// `destination_folder`.
pub fn restores_into_one_folder(scan: &ConflictScan) -> bool {
    scan.items
        .iter()
        .all(|item| item.destination_folder == scan.destination_folder)
}

/// The questions the restore `scan` asks, in order: one per original
/// folder that has conflicts, each a plan of that folder's conflicts
/// alone, with where they are in `scan.conflicts`. Each question and its
/// File Conflict window name one destination, as Windows' do, so
/// conflicts in several folders are asked about folder by folder.
pub fn restore_questions(scan: &ConflictScan) -> Vec<(ConflictScan, Vec<usize>)> {
    let mut questions: Vec<(ConflictScan, Vec<usize>)> = Vec::new();
    for item in &scan.items {
        let PlannedKind::Conflict(index) = item.kind else {
            continue;
        };
        let asked = questions
            .iter()
            .position(|(question, _)| question.destination_folder == item.destination_folder);
        let at = asked.unwrap_or_else(|| {
            let question = ConflictScan {
                mode: scan.mode,
                destination_folder: item.destination_folder.clone(),
                selection: Vec::new(),
                items: Vec::new(),
                conflicts: Vec::new(),
                merged_folders: Vec::new(),
                renamed_folders: Vec::new(),
            };
            questions.push((question, Vec::new()));
            questions.len() - 1
        });
        let (question, indices) = &mut questions[at];
        question.selection.push(item.uri.clone());
        question.items.push(PlannedItem {
            uri: item.uri.clone(),
            destination_folder: item.destination_folder.clone(),
            name: None,
            kind: PlannedKind::Conflict(question.conflicts.len()),
        });
        question.conflicts.push(scan.conflicts[index].clone());
        indices.push(index);
    }
    questions
}

/// [`scan_restore_conflicts`] on the calling thread, or, with `into`,
/// [`scan_drag_out_conflicts`].
fn scan_blocking(
    uris: &[String],
    into: Option<&str>,
    cancel: &Cancellation,
) -> Result<ConflictScan, OpsError> {
    let mut scan = ConflictScan {
        mode: TransferMode::Move,
        destination_folder: String::new(),
        selection: uris.to_vec(),
        items: Vec::new(),
        conflicts: Vec::new(),
        merged_folders: Vec::new(),
        renamed_folders: Vec::new(),
    };
    let mut finder = StoreFinder::new(uris.iter().map(String::as_str), cancel)?;
    let mut earlier: HashMap<PathBuf, GioNode> = HashMap::new();
    for uri in uris {
        cancel.check()?;
        let (destination_folder, conflict) = match plan_item(uri, into, &earlier, &mut finder, cancel) {
            Ok((target_path, incoming, folder, conflict)) => {
                // A later item of that name meets the first.
                earlier.entry(target_path).or_insert(incoming);
                (folder, conflict)
            }
            Err(error) if error.is_cancelled() => return Err(error),
            // The restore itself asks about it.
            Err(_) => (into.unwrap_or_default().to_owned(), None),
        };
        let kind = match conflict {
            Some(conflict) => {
                scan.conflicts.push(conflict);
                PlannedKind::Conflict(scan.conflicts.len() - 1)
            }
            None => PlannedKind::Free,
        };
        scan.items.push(PlannedItem {
            uri: uri.clone(),
            destination_folder,
            name: None,
            kind,
        });
    }
    let first_conflict = scan
        .items
        .iter()
        .find(|item| matches!(item.kind, PlannedKind::Conflict(_)));
    if let Some(item) = first_conflict.or_else(|| scan.items.first()) {
        scan.destination_folder.clone_from(&item.destination_folder);
    }
    Ok(scan)
}

/// The path the Recycle Bin item `uri` goes to in the folder it goes back
/// into, its original one or `into`, the item itself, that folder, and its
/// conflict when that name is taken, or will be: an item of `earlier`, the
/// items planned before it by the paths they go to, goes to that name first
/// and is the item it meets.
fn plan_item(
    uri: &str,
    into: Option<&str>,
    earlier: &HashMap<PathBuf, GioNode>,
    finder: &mut StoreFinder,
    cancel: &Cancellation,
) -> Result<(PathBuf, GioNode, String, Option<NameConflict>), OpsError> {
    let item = top_level_item(uri)?;
    let (original_path, incoming) = match finder.find(uri, cancel) {
        Some(found) => (found.original, found.stored.node()),
        None => (original_path(&item, cancel)?, GioNode::from_file(item)),
    };
    let target = match into {
        Some(folder) => named_in(folder, &original_path),
        None => gio::File::for_path(&original_path),
    };
    let folder = target
        .parent()
        .map(|parent| parent.uri().to_string())
        .unwrap_or_default();
    let target_path = target.path().unwrap_or(original_path);
    let existing = GioNode::from_file(target);
    let existing_facts = if existing.exists(Some(cancel)) {
        facts(&existing, cancel)?
    } else if let Some(first) = earlier.get(&target_path) {
        facts(first, cancel)?
    } else {
        cancel.check()?;
        return Ok((target_path, incoming, folder, None));
    };
    let conflict = NameConflict {
        incoming_uri: uri.to_owned(),
        existing_uri: existing.uri(),
        incoming: facts(&incoming, cancel)?,
        existing: existing_facts,
    };
    Ok((target_path, incoming, folder, Some(conflict)))
}

/// Where an item deleted from `original_path` goes in the folder at
/// `folder`: under its own name, byte for byte on this computer.
fn named_in(folder: &str, original_path: &Path) -> gio::File {
    let folder = gio::File::for_uri(folder);
    match original_path.file_name() {
        Some(name) if folder.has_uri_scheme("file") => folder.child(name),
        _ => folder.child(path_name(original_path)),
    }
}

/// Where the Recycle Bin item `item` was deleted from.
fn original_path(item: &gio::File, cancel: &Cancellation) -> Result<PathBuf, OpsError> {
    let info = item.query_info(
        ATTRIBUTES,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel.cancellable()),
    )?;
    entry_from_info(item, &info)
        .trash_orig_path
        .ok_or_else(|| OpsError::failed(String::new()))
}

/// One item to restore, which is restored only while the Recycle Bin has
/// this very one at its address ([`RestoreSoFar::expecting`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestorableItem {
    /// Its `trash:///` URI.
    pub uri: String,
    what: What,
}

/// What an address of the Recycle Bin is expected to hold.
#[derive(Debug, Clone, PartialEq, Eq)]
enum What {
    /// An item an Undo looked up.
    Trashed(TrashedItem),
    /// An item that was listed.
    Seen(Seen),
}

/// What each address is expected to hold, by its URI.
type Expected = HashMap<String, What>;

impl From<TrashedItem> for RestorableItem {
    fn from(item: TrashedItem) -> Self {
        Self {
            uri: item.uri.clone(),
            what: What::Trashed(item),
        }
    }
}

/// What a restore with conflicts did so far: the items restored while
/// the user has not answered yet, and those answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreSoFar {
    /// Its outcome so far.
    outcome: TransferOutcome,
    /// The local paths of the replaced items, now in the Recycle Bin.
    replaced: Vec<PathBuf>,
    /// Which files they are, where that is certain.
    replaced_files: TrashedFiles,
    /// Each Recycle Bin item restored so far, with the URI it went to.
    placed: Vec<(String, String)>,
    /// Where restored items overwrote files that are gone.
    overwritten: Vec<String>,
    /// When the restore started, in seconds since the Unix epoch.
    started: u64,
    /// The Recycle Bin items whose names were found free but were taken
    /// when they were restored, as by an item restored before them from
    /// the same place: asked about as conflicts next
    /// ([`RestoreSoFar::take_taken`]).
    taken: Vec<String>,
    /// Whether the user answered a failure Skip with "Do this for all
    /// current items", which holds for the rest of the restore.
    skip_all: bool,
    /// The Recycle Bin items as they were found ([`RestoreSoFar::expecting`]):
    /// each is restored only while its address still holds it.
    found: Expected,
}

impl Default for RestoreSoFar {
    fn default() -> Self {
        Self::new()
    }
}

impl RestoreSoFar {
    /// Takes the item restored as number `at` off the list: another one took
    /// its place.
    fn no_longer_restored(&mut self, at: usize) {
        let (earlier, _) = self.placed.remove(at);
        self.outcome.result.done.retain(|done| *done != earlier);
    }

    /// A restore that starts now.
    pub fn new() -> Self {
        Self {
            outcome: TransferOutcome::default(),
            replaced: Vec::new(),
            replaced_files: TrashedFiles::default(),
            overwritten: Vec::new(),
            placed: Vec::new(),
            started: unix_seconds_now(),
            taken: Vec::new(),
            skip_all: false,
            found: Expected::new(),
        }
    }

    /// A restore of the Recycle Bin items `found`, as they were found: an
    /// Undo's items, or those Restore was chosen for. The question may
    /// show for a long time, and meanwhile the Recycle Bin may lose an
    /// item and give its address to another. Right before each item is
    /// restored, and before Replace moves or overwrites the file in its
    /// way, the item at that address must still be the one found; one
    /// that is not is left alone and said to be gone, and the file in the
    /// folder stays as it is. An item not in `found` is the one its address
    /// holds when its turn comes.
    pub fn expecting<T: Into<RestorableItem>>(found: Vec<T>) -> Self {
        let expected = |item: T| {
            let item: RestorableItem = item.into();
            (item.uri, item.what)
        };
        Self {
            found: found.into_iter().map(expected).collect(),
            ..Self::new()
        }
    }

    /// True when the user cancelled while the free items were restored.
    pub fn cancelled(&self) -> bool {
        self.outcome.result.cancelled
    }

    /// The items whose names were taken when they were restored, which
    /// stay in the Recycle Bin until the user answers about them: Windows
    /// asks "Replace or Skip Files" about such an item as it meets it, so
    /// the restore scans them again ([`scan_restore_conflicts`]) and asks.
    pub fn take_taken(&mut self) -> Vec<String> {
        std::mem::take(&mut self.taken)
    }

    /// True while an item waits because its name was taken
    /// ([`Self::take_taken`]).
    pub fn has_taken(&self) -> bool {
        !self.taken.is_empty()
    }

    /// The outcome of the restore stopped at the question: only these
    /// items count, and it reads as cancelled.
    pub fn into_outcome(mut self) -> TransferOutcome {
        self.outcome.result.cancelled = true;
        self.finish()
    }

    /// Adds `restored`, the Recycle Bin item `uri` restored, if it was.
    fn add(&mut self, uri: &str, restored: Option<String>) {
        if let Some(restored) = restored {
            self.outcome.result.done.push(uri.to_owned());
            self.placed.push((uri.to_owned(), restored.clone()));
            self.outcome.created.push(restored);
        }
    }

    /// The outcome, with how Undo reverses it: the restored items go to
    /// the Trash again, then the items they replaced come back.
    pub fn finish(mut self) -> TransferOutcome {
        if self.outcome.created.is_empty() {
            return self.outcome;
        }
        forget_removed_items();
        let restored = UndoRecord::Restore {
            restored: self.outcome.created.clone(),
        };
        // Only the files still holding a restored item count as
        // overwritten.
        let overwritten: Vec<String> = self
            .overwritten
            .into_iter()
            .filter(|uri| self.outcome.created.contains(uri))
            .collect();
        self.outcome.undo = Some(if self.replaced.is_empty() && overwritten.is_empty() {
            restored
        } else {
            UndoRecord::Replace {
                operation: Operation::Restore,
                steps: vec![restored],
                replaced: self.replaced,
                replaced_files: self.replaced_files,
                replaced_since: self.started,
                overwritten,
            }
        });
        self.outcome
    }
}

/// Restores the items of the restore `scan` whose names are free, adding
/// them to `so_far`, before the user answers about the others. A failure
/// is asked about in the progress window, as Windows asks (OPS-047); an
/// item whose name was taken meanwhile waits in
/// [`RestoreSoFar::take_taken`].
///
/// # Errors
///
/// None for the whole request; each item's failure is in the outcome.
pub async fn restore_free_items(
    scan: &ConflictScan,
    so_far: RestoreSoFar,
    context: &OperationContext,
) -> Result<RestoreSoFar, OpsError> {
    let scan = scan.clone();
    let context = context.clone();
    on_worker(move || {
        let mut so_far = so_far;
        let mut questions = ItemQuestions::new(&context, TransferMode::Move).skipping_all(so_far.skip_all);
        let free: Vec<&PlannedItem> = scan
            .items
            .iter()
            .filter(|item| item.kind == PlannedKind::Free)
            .collect();
        let uris = free.iter().map(|item| item.uri.as_str());
        let Ok(mut finder) = StoreFinder::new(uris, &context.cancel) else {
            so_far.outcome.result.cancelled = true;
            return Ok(so_far);
        };
        for (index, item) in free.iter().enumerate() {
            let cancel = &context.cancel;
            // Looked up for its name too, and again by Try Again.
            let mut first = Some(expected_item(&so_far.found, &item.uri, &mut finder, cancel));
            let name = match &first {
                Some(Ok(Some(found))) => path_name(&found.original),
                _ => original_name(&item.uri),
            };
            let asked = AskedItem {
                name: &name,
                uri: &item.uri,
                // The conflicts asked about next are current items too.
                more_items: index + 1 < free.len() || scan.has_conflicts(),
            };
            let restore = || {
                let found = first
                    .take()
                    .unwrap_or_else(|| expected_item(&so_far.found, &item.uri, &mut finder, cancel))?;
                match restore_into(item, found.as_ref(), &so_far.found, &mut finder, &context) {
                    Ok(restored) => Ok(Some(restored)),
                    Err(OpsError::Exists(_)) => Ok(None),
                    Err(error) => Err(error),
                }
            };
            match questions.run(&mut so_far.outcome.result, asked, restore) {
                Some(None) => so_far.taken.push(item.uri.clone()),
                restored => so_far.add(&item.uri, restored.flatten()),
            }
            if so_far.cancelled() {
                break;
            }
        }
        so_far.skip_all = questions.skips_all();
        Ok(so_far)
    })
    .await
}

/// Asks, in the progress window, about each item of `so_far` still
/// waiting because its name was taken after it was planned
/// ([`RestoreSoFar::take_taken`]), when the restore stops planning them
/// again: another program keeps taking the names. Each stays in the
/// Recycle Bin, and "Interrupted Action" says so, as nothing is said once
/// the restore ends.
///
/// # Errors
///
/// None for the whole request; each item is in the outcome.
pub async fn tell_taken_items(
    so_far: RestoreSoFar,
    context: &OperationContext,
) -> Result<RestoreSoFar, OpsError> {
    let context = context.clone();
    on_worker(move || {
        let mut so_far = so_far;
        let mut questions = ItemQuestions::new(&context, TransferMode::Move);
        for uri in so_far.take_taken() {
            let name = original_name(&uri);
            let asked = AskedItem {
                name: &name,
                uri: &uri,
                more_items: false,
            };
            let taken = OpsError::Exists(crate::i18n::format_message(
                "An item named “{name}” already exists here. It was left in the Recycle Bin.",
                &[("name", &name)],
            ));
            questions.tell(&mut so_far.outcome.result, asked, &taken);
        }
        Ok(so_far)
    })
    .await
}

/// Goes on with the restore `so_far`: the conflicts of `scan` as
/// `answers` says, one per conflict in order, Keep both before Replace.
/// A skipped item stays in the Recycle Bin and is not mentioned again, as
/// in Windows; a failure is asked about in the progress window.
/// [`RestoreSoFar::finish`] ends the restore.
///
/// # Errors
///
/// Answers that do not match the conflicts.
pub async fn restore_answered_items(
    scan: &ConflictScan,
    answers: &[Resolution],
    so_far: RestoreSoFar,
    context: &OperationContext,
) -> Result<RestoreSoFar, OpsError> {
    check_answers(scan, answers)?;
    let scan = scan.clone();
    let answers = answers.to_vec();
    let context = context.clone();
    on_worker(move || {
        let mut so_far = so_far;
        if so_far.cancelled() {
            return Ok(so_far);
        }
        let mut questions = ItemQuestions::new(&context, TransferMode::Move).skipping_all(so_far.skip_all);
        let uris = scan.items.iter().filter_map(|item| match item.kind {
            PlannedKind::Conflict(index) if answers[index] != Resolution::Skip => Some(item.uri.as_str()),
            _ => None,
        });
        let Ok(mut finder) = StoreFinder::new(uris, &context.cancel) else {
            so_far.outcome.result.cancelled = true;
            return Ok(so_far);
        };
        'answers: for resolution in [Resolution::KeepBoth, Resolution::Replace] {
            for item in &scan.items {
                let PlannedKind::Conflict(index) = item.kind else {
                    continue;
                };
                if answers[index] != resolution {
                    continue;
                }
                if resolution == Resolution::Replace && replaced_later(&scan, &answers, index) {
                    continue;
                }
                let conflict = &scan.conflicts[index];
                let name = conflict.name();
                if context.cancel.is_cancelled() {
                    so_far.outcome.result.cancelled = true;
                    break 'answers;
                }
                let asked = AskedItem {
                    name: &name,
                    uri: &item.uri,
                    more_items: true,
                };
                if resolution == Resolution::KeepBoth {
                    let restored = questions.run(&mut so_far.outcome.result, asked, || {
                        keep_both(item, conflict, &so_far.found, &mut finder, &context)
                    });
                    so_far.add(&item.uri, restored);
                } else {
                    // Before the file in the way is touched: a gone or
                    // different item leaves it as it is.
                    let found = &so_far.found;
                    let still = questions.run(&mut so_far.outcome.result, asked, || {
                        still_found(found, &item.uri, &mut finder, &context.cancel)
                    });
                    if still.is_some() {
                        replace(item, conflict, &context, &mut so_far, &mut questions, &mut finder);
                    }
                }
                if so_far.cancelled() {
                    break 'answers;
                }
            }
        }
        so_far.skip_all = questions.skips_all();
        Ok(so_far)
    })
    .await
}

/// Ends the restore `so_far` off the calling thread, as
/// [`RestoreSoFar::into_outcome`] when the user `stopped` it at a question
/// and as [`RestoreSoFar::finish`] otherwise: the backend is waited for
/// until it has followed the restored items, which takes it longer the more
/// they are and the more the Recycle Bin holds.
///
/// # Errors
///
/// None; each item is in the outcome.
pub async fn end_restore(so_far: RestoreSoFar, stopped: bool) -> Result<TransferOutcome, OpsError> {
    on_worker(move || {
        Ok(if stopped {
            so_far.into_outcome()
        } else {
            so_far.finish()
        })
    })
    .await
}

/// True when the conflict `index` of `scan`, answered Replace, meets the
/// same item as a later conflict answered Replace: two or more items
/// deleted from one place. Each Replace would send the item before it to
/// the Recycle Bin, so only the last one's is carried out and the earlier
/// ones stay in the Recycle Bin, where they would end up. The item first
/// in the way is then the only replaced one, and Undo finds it.
fn replaced_later(scan: &ConflictScan, answers: &[Resolution], index: usize) -> bool {
    let existing = &scan.conflicts[index].existing_uri;
    scan.conflicts
        .iter()
        .enumerate()
        .skip(index + 1)
        .any(|(later, conflict)| answers[later] == Resolution::Replace && conflict.existing_uri == *existing)
}

/// Whether the Recycle Bin item at `uri` is still the one of `expected`
/// there, if that has one: else "It is no longer in the Recycle Bin.", as
/// Undo says of an item it cannot find.
fn still_found(
    expected: &Expected,
    uri: &str,
    finder: &mut StoreFinder,
    cancel: &Cancellation,
) -> Result<(), OpsError> {
    let is_still = match expected.get(uri) {
        Some(What::Trashed(item)) => item.is_there(None, cancel),
        Some(What::Seen(seen)) => finder.is_still(uri, seen, cancel),
        None => true,
    };
    if is_still {
        return Ok(());
    }
    cancel.check()?;
    Err(gone_from_recycle_bin())
}

/// The Recycle Bin item `uri` in its Trash folder, unless it is left to the
/// backend, once it is the one of `expected`. Whatever its Trash folder is
/// found to hold is marked, so that it is moved out only while it is still
/// that one ([`StoredItem::put_back`](super::recycle_bin_storage)).
///
/// # Errors
///
/// Another item there, or none.
fn expected_item(
    expected: &Expected,
    uri: &str,
    finder: &mut StoreFinder,
    cancel: &Cancellation,
) -> Result<Option<FoundItem>, OpsError> {
    let found = finder.find(uri, cancel);
    match (expected.get(uri), &found) {
        (Some(What::Seen(Seen::Item(mark))), Some(found)) if found.mark != *mark => {
            return Err(gone_from_recycle_bin());
        }
        (Some(What::Seen(Seen::Item(_))), Some(_)) => {}
        _ => still_found(expected, uri, finder, cancel)?,
    }
    Ok(found)
}

/// That the item about to be moved or to replace a file is still the one
/// `found`, or, left to the backend, the one of `expected`: asked last of
/// all.
///
/// # Errors
///
/// Another item there, or none.
fn unchanged(
    expected: &Expected,
    uri: &str,
    found: Option<&FoundItem>,
    finder: &mut StoreFinder,
    cancel: &Cancellation,
) -> Result<(), OpsError> {
    match found {
        Some(found) if found.mark.is_at(&found.stored.file) => Ok(()),
        Some(_) => Err(gone_from_recycle_bin()),
        None => still_found(expected, uri, finder, cancel),
    }
}

/// The Recycle Bin items `uris` as they are now, for a restore that checks
/// each is still the same item right before it is restored
/// ([`RestoreSoFar::expecting`]).
///
/// # Errors
///
/// Only cancellation.
pub async fn found_in_recycle_bin(
    uris: &[String],
    cancel: &Cancellation,
) -> Result<Vec<RestorableItem>, OpsError> {
    let uris = uris.to_vec();
    let cancel = cancel.clone();
    on_worker(move || {
        let mut finder = StoreFinder::new(uris.iter().map(String::as_str), &cancel)?;
        let mut found = Vec::with_capacity(uris.len());
        for uri in uris {
            cancel.check()?;
            let what = What::Seen(finder.see(&uri, None, &cancel));
            found.push(RestorableItem { uri, what });
        }
        Ok(found)
    })
    .await
}

/// The `shown` items, selected in the Recycle Bin, for a restore that
/// touches only these very items ([`RestoreSoFar::expecting`]). One whose
/// original location or deletion date is not what was shown is another item
/// by now: it is left alone, and the one shown is said to be gone.
///
/// # Errors
///
/// Only cancellation.
pub async fn shown_in_recycle_bin(
    shown: Vec<RecycledItem>,
    cancel: &Cancellation,
) -> Result<Vec<RestorableItem>, OpsError> {
    let cancel = cancel.clone();
    on_worker(move || {
        let mut finder = StoreFinder::new(shown.iter().map(|item| item.uri.as_str()), &cancel)?;
        let mut found = Vec::with_capacity(shown.len());
        for item in shown {
            cancel.check()?;
            let what = What::Seen(finder.see(&item.uri, Some(&item), &cancel));
            found.push(RestorableItem { uri: item.uri, what });
        }
        Ok(found)
    })
    .await
}

/// The name the Recycle Bin item `uri` had where it was deleted from, as
/// the user knows it, for its questions: the Recycle Bin may keep it as
/// "Twin.2.txt" beside another "Twin.txt". Its own name when the Recycle
/// Bin did not record where it came from.
fn original_name(uri: &str) -> String {
    let item = gio::File::for_uri(uri);
    item.query_info(
        ATTRIBUTES,
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        gio::Cancellable::NONE,
    )
    .ok()
    .and_then(|info| entry_from_info(&item, &info).trash_orig_path)
    .map_or_else(|| GioNode::new(uri).display_name(), |path| path_name(&path))
}

/// Moves the Recycle Bin item `item`, `found` in its Trash folder or left to
/// the backend, into the folder it was planned to go to, under its original
/// name, never overwriting, and returns its new URI; with no folder, as for
/// an item the plan could not place, back where it came from, which says
/// why it cannot be. Only the very item found, or the one of `expected`, is
/// moved.
fn restore_into(
    item: &PlannedItem,
    found: Option<&FoundItem>,
    expected: &Expected,
    finder: &mut StoreFinder,
    context: &OperationContext,
) -> Result<String, OpsError> {
    let uri = &item.uri;
    if item.destination_folder.is_empty() {
        unchanged(expected, uri, found, finder, &context.cancel)?;
        return restore_item(uri, context);
    }
    context.cancel.check()?;
    let trashed = top_level_item(uri)?;
    let original_path = if let Some(found) = found {
        found.original.clone()
    } else {
        let info = trashed.query_info(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(context.cancellable()),
        )?;
        let entry = entry_from_info(&trashed, &info);
        entry.trash_orig_path.unwrap_or_else(|| PathBuf::from(entry.name))
    };
    let name = path_name(&original_path);
    let target = named_in(&item.destination_folder, &original_path);
    let taken = || {
        OpsError::Exists(crate::i18n::format_message(
            "An item named “{name}” already exists here. It was left in the Recycle Bin.",
            &[("name", &name)],
        ))
    };
    move_out_expected(&trashed, uri, found, expected, &target, finder, context, taken)
}

/// [`move_out`] of the item `trashed`, at `uri`, into its original folder,
/// made again when it is missing: the very item `found`, or, left to the
/// backend, the one of `expected`.
#[expect(clippy::too_many_arguments, reason = "the item, what it is and where it goes")]
fn move_out_expected(
    trashed: &gio::File,
    uri: &str,
    found: Option<&FoundItem>,
    expected: &Expected,
    target: &gio::File,
    finder: &mut StoreFinder,
    context: &OperationContext,
    taken: impl Fn() -> OpsError,
) -> Result<String, OpsError> {
    let stored = found.map(|found| (&found.stored, Some(&found.mark)));
    move_out(trashed, stored, target, context, taken, |target| {
        recreate_original_folder(target, context)?;
        // The move compares an item found in its Trash folder itself.
        if found.is_none() {
            still_found(expected, uri, finder, &context.cancel)?;
        }
        Ok(())
    })
}

/// [`restore_into`] of `item`, as the Recycle Bin has it now.
fn restore_now(
    item: &PlannedItem,
    expected: &Expected,
    finder: &mut StoreFinder,
    context: &OperationContext,
) -> Result<String, OpsError> {
    let found = expected_item(expected, &item.uri, finder, &context.cancel)?;
    restore_into(item, found.as_ref(), expected, finder, context)
}

/// Restores the item of `conflict` under the first free "name (N)" name
/// in its original folder.
fn keep_both(
    item: &PlannedItem,
    conflict: &NameConflict,
    expected: &Expected,
    finder: &mut StoreFinder,
    context: &OperationContext,
) -> Result<String, OpsError> {
    let found = expected_item(expected, &item.uri, finder, &context.cancel)?;
    let trashed = top_level_item(&item.uri)?;
    let existing = gio::File::for_uri(&conflict.existing_uri);
    let folder = existing.parent().ok_or_else(|| OpsError::failed(String::new()))?;
    let name = existing
        .path()
        .map_or_else(|| conflict.name(), |path| path_name(&path));
    let kind = if conflict.incoming.is_folder {
        ItemKind::Folder
    } else {
        ItemKind::File
    };
    for number in 2..MAX_KEPT_NUMBER {
        context.cancel.check()?;
        let candidate = kept_both_name(&name, number, kind)?;
        let target = folder.child(&candidate);
        if GioNode::from_file(target.clone()).exists(Some(&context.cancel)) {
            continue;
        }
        let taken = || taken_meanwhile(&candidate);
        let found = found.as_ref();
        return move_out_expected(
            &trashed, &item.uri, found, expected, &target, finder, context, taken,
        );
    }
    Err(OpsError::failed(crate::i18n::gettext(
        "Too many numbered names. Rename the item before keeping both.",
    )))
}

/// The item of `conflict` takes the existing item's place, which goes to
/// the Recycle Bin first; nothing is replaced where it cannot.
///
/// The original folder is read again first, as it is now: the question
/// may have shown for a long time.
///
/// - A name freed meanwhile takes the item as any free name does.
/// - An item there of the other kind now (a folder where a file was, or
///   the other way round) is not replaced.
/// - A name this restore already restored an item into holds that item,
///   and Replace sends it to the Recycle Bin, where it came from, and
///   restores this one in its place, as for any item in the way. It is
///   not a replaced item for Undo: Undo takes this one back, and the
///   earlier item is already where it was before the restore. Nor is it
///   restored any more, so "1 item(s) restored." counts this one alone.
fn replace(
    item: &PlannedItem,
    conflict: &NameConflict,
    context: &OperationContext,
    so_far: &mut RestoreSoFar,
    questions: &mut ItemQuestions,
    finder: &mut StoreFinder,
) {
    let name = conflict.name();
    let asked = AskedItem {
        name: &name,
        uri: &item.uri,
        more_items: true,
    };
    let existing = GioNode::new(&conflict.existing_uri);
    let cancel = &context.cancel;
    if !existing.exists(Some(cancel)) {
        let restored = questions.run(&mut so_far.outcome.result, asked, || {
            restore_now(item, &so_far.found, finder, context)
        });
        so_far.add(&item.uri, restored);
        return;
    }
    // The item this restore already put there, if any.
    let restored_there = existing.path().and_then(|path| {
        so_far
            .placed
            .iter()
            .position(|(_, created)| gio::File::for_uri(created).path().as_ref() == Some(&path))
    });
    let same_kind = facts(&existing, cancel).is_ok_and(|now| {
        now.is_folder == conflict.incoming.is_folder && now.is_folder == conflict.existing.is_folder
    });
    let overwrites = context.replaced_files == ReplacedFiles::Overwrite
        && same_kind
        && !conflict.incoming.is_folder
        && existing.path().is_some();
    if overwrites {
        // A failure changed nothing, so it is asked about in the progress
        // window (OPS-047) and Try Again restores it over again.
        let shown = asked_about(conflict, restored_there.is_some());
        let overwritten = questions.run(&mut so_far.outcome.result, asked, || {
            restore_over(item, (&existing, &shown), &so_far.found, finder, context)
        });
        if let Some(restored) = overwritten {
            // An item this restore already put there is overwritten: it
            // is gone, and no longer restored.
            match restored_there {
                Some(at) => so_far.no_longer_restored(at),
                // A file that was there before the restore is gone.
                None if !so_far.overwritten.contains(&restored) => so_far.overwritten.push(restored.clone()),
                None => {}
            }
            so_far.outcome.result.done.push(item.uri.clone());
            so_far.placed.push((item.uri.clone(), restored.clone()));
            if !so_far.outcome.created.contains(&restored) {
                so_far.outcome.created.push(restored);
            }
        }
        return;
    }
    let kept = existing
        .path()
        .filter(|_| same_kind && existing.can_trash(Some(cancel)).unwrap_or(false));
    let Some(path) = kept else {
        let refusal = OpsError::failed(crate::i18n::format_message(
            "The item named “{name}” in its original folder cannot be replaced. It was left in the Recycle Bin.",
            &[("name", &name)],
        ));
        questions.tell(&mut so_far.outcome.result, asked, &refusal);
        return;
    };
    let place = || {
        let mut part = TransferOutcome::default();
        match restore_now(item, &so_far.found, finder, context) {
            Ok(restored) => {
                part.result.done.push(item.uri.clone());
                part.created.push(restored);
                Ok(part)
            }
            Err(error) => Ok(failed(&name, &error)),
        }
    };
    let arrived = |part: &TransferOutcome| part.result.done.contains(&item.uri);
    match replace_through_recycle_bin(&existing, &path, None, context, place, arrived) {
        Ok((part, replaced)) => {
            // Also when neither is there now: the earlier item is in the
            // Recycle Bin again, and Undo must not take what is there for it.
            if replaced != Replaced::Not {
                match restored_there {
                    // Back in the Recycle Bin, it is no longer restored.
                    Some(at) => so_far.no_longer_restored(at),
                    None => {
                        if let Replaced::ByIncoming(file) = replaced {
                            so_far.replaced.push(path);
                            so_far.replaced_files.extend(file);
                        }
                    }
                }
            }
            if arrived(&part) {
                if let Some(created) = part.created.first() {
                    so_far.placed.push((item.uri.clone(), created.clone()));
                }
            }
            for created in part.created {
                if !so_far.outcome.created.contains(&created) {
                    so_far.outcome.created.push(created);
                }
            }
            merge_results(&mut so_far.outcome.result, part.result);
            // The restore that failed after the item in the way went to
            // the Recycle Bin, and anything to recover by hand, are told
            // now, as nothing is said once the restore ends.
            questions.tell_unseen(&mut so_far.outcome.result);
        }
        Err(error) => questions.tell(&mut so_far.outcome.result, asked, &error),
    }
}

/// The file in the way of `conflict` as the question showed it; one this
/// restore put there itself (`is_own`) is known.
fn asked_about(conflict: &NameConflict, is_own: bool) -> AskedAbout {
    if is_own {
        return AskedAbout::default();
    }
    AskedAbout::file(conflict.existing.size, conflict.existing.modified_exactly)
}

/// Restores the item of `item` over the file `existing`, which is gone
/// afterwards, as Windows overwrites it ([`ReplacedFiles::Overwrite`]),
/// and returns the restored item's URI.
///
/// The Recycle Bin keeps the item as a file on the same filesystem as its
/// original folder, so that file takes `existing`'s name in one native
/// rename. Before it, nothing has changed, so a cancellation or a failure
/// leaves the item in the Recycle Bin with its own name and origin; no
/// private name is ever left behind. After it, the item's Trash record
/// is removed. Should `existing` be another name of the same file (a hard
/// link), the rename would change nothing, so only the Recycle Bin's name
/// for it goes.
///
/// # Errors
///
/// The write protection, cancellation, the Recycle Bin not keeping the
/// item as a local file, a file in the way that is not the one `shown` in the
/// question any more, or a failed rename; nothing was replaced then.
fn restore_over(
    item: &PlannedItem,
    (existing, shown): (&GioNode, &AskedAbout),
    expected: &Expected,
    finder: &mut StoreFinder,
    context: &OperationContext,
) -> Result<String, OpsError> {
    let found = expected_item(expected, &item.uri, finder, &context.cancel)?;
    context.cancel.check()?;
    let trashed = top_level_item(&item.uri)?;
    let kept = match &found {
        Some(found) => KeptFile {
            file: gio::File::for_path(&found.stored.file),
            record: gio::File::for_path(&found.stored.info),
        },
        None => KeptFile::of(&trashed, context)?,
    };
    let source = GioNode::from_file(kept.file.clone());
    // XFER-020: the original location; the Recycle Bin is no protected one.
    context
        .protection
        .check_tree(&source, existing, &context.cancel, SourceChange::Kept)?;
    context.cancel.check()?;
    let is_same = is_same_file(&source, existing, &context.cancel)?;
    if shown.has_changed(&existing.info(Some(&context.cancel))?) {
        return Err(changed_since_asked(&existing.display_name()).into());
    }
    // Last of all: the file in the way is gone afterwards.
    unchanged(expected, &item.uri, found.as_ref(), finder, &context.cancel)?;
    if is_same {
        source.delete()?;
    } else {
        // One rename: it either happens whole or not at all.
        source.replace_native(existing, None)?;
    }
    // The item is out of the Recycle Bin: its Trash record goes. A record
    // that stays names no file, and the Recycle Bin lists none for it.
    let _ = kept.record.delete(gio::Cancellable::NONE);
    Ok(existing.uri())
}

/// Where the Recycle Bin keeps one of its items: the file in its `files`
/// folder and the `.trashinfo` record in its `info` folder, as the
/// freedesktop.org Trash specification lays them out.
struct KeptFile {
    file: gio::File,
    record: gio::File,
}

impl KeptFile {
    /// Where the Recycle Bin keeps `trashed`.
    ///
    /// # Errors
    ///
    /// Cancellation, a failed query, or an item the Recycle Bin does not
    /// keep as a local file in a `files` folder.
    fn of(trashed: &gio::File, context: &OperationContext) -> Result<Self, OpsError> {
        let info = trashed.query_info(
            "standard::target-uri",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(context.cancellable()),
        )?;
        let file = info
            .attribute_string("standard::target-uri")
            .map(|uri| gio::File::for_uri(&uri))
            .filter(|file| file.path().is_some());
        let layout = file.as_ref().and_then(|file| {
            let name = file.basename()?;
            let files = file.parent()?;
            let trash = files.parent()?;
            (files.basename()?.as_os_str() == "files").then(|| {
                let mut record = name.into_os_string();
                record.push(".trashinfo");
                trash.child("info").child(record)
            })
        });
        match (file, layout) {
            (Some(file), Some(record)) => Ok(Self { file, record }),
            _ => Err(OpsError::failed(crate::i18n::gettext(
                "The Recycle Bin does not keep this item as a file on this computer, so it cannot replace \
                 another file. It was left in the Recycle Bin.",
            ))),
        }
    }
}

/// The refusal when the kept-both name `name` was taken after it was
/// found free.
fn taken_meanwhile(name: &str) -> OpsError {
    OpsError::Exists(crate::i18n::format_message(
        "An item named “{name}” already exists in its original folder. It was left in the Recycle Bin.",
        &[("name", name)],
    ))
}
