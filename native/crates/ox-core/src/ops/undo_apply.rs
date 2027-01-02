// SPDX-License-Identifier: AGPL-3.0-only
//! Carrying out an Undo (OPS-029). Each step reuses the operation that
//! reverses it, with all of that operation's safety rules:
//!
//! - A rename goes back through the rename rules: the write protection
//!   first, then a same-folder move that never overwrites. A batch rename
//!   goes back item by item, the last renamed first.
//! - Links go to the Trash as links; what they point to is never
//!   touched.
//! - Created items and copies go to the Trash through the transfer engine,
//!   which never falls back to a permanent delete (XFER-014).
//! - Moved items go back through a transfer-engine move with the Skip
//!   policy, under the name they had before the move (a Keep both or a
//!   name made valid for the destination is taken back too), so an item
//!   whose old name is taken again stays where it is and is reported as
//!   skipped.
//! - Trashed items come back through the Recycle Bin's restore, which
//!   never overwrites either.
//! - A copy or move that replaced files is undone step by step, then the
//!   replaced files come back from the Recycle Bin, once the steps took
//!   their replacements away.
//! - A moved item goes back into its folder even when the move removed
//!   that folder, as a merging move does once it emptied it: the folder
//!   is made again first.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use gio::prelude::*;

use super::context::{on_worker, MoveByCopyingAsker, OperationContext, WriteProtection};
use super::error::OpsError;
use super::folder_groups::{FolderGroup, FolderGroups};
use super::place::{folders_around, is_same_spelling, place_key, Places};
use super::recycle_bin::{find_trashed_since, restore_found, restore_trashed_since, TrashedItem};
use super::rename::{rename_back, ListedNames};
use super::resolved_transfer::canonical_item;
use super::results::{merge_results, AskedItem, ItemQuestions};
use super::run_transfer::{gio_transfer_engine, recycling_order, unix_seconds_now};
use super::undo::{not_restored, ExpectedItem, MovedItem, RenamedPair, UndoRecord};
use crate::gio_node::GioNode;
use crate::transfer::{
    is_own_rename_name, Cancellation, ConflictPolicy, ItemMark, MoveByCopyingItem, Node, Operation, Progress,
    TransferEngine, TransferError, TransferMode, TransferResult, TrashedFiles,
};

/// What reversing a journal step did, and how to take that back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reversal {
    /// Every item's outcome.
    pub result: TransferResult,
    /// The record that takes this reversal back: Redo after an Undo, Undo
    /// after a Redo. `None` when nothing was reversed.
    pub inverse: Option<UndoRecord>,
    /// What the user's Cancel left of the record, which stays the next step
    /// of the same command. `None` when the reversal ran to its end, also
    /// past items the user skipped, and when nothing is left.
    pub remaining: Option<UndoRecord>,
}

impl Reversal {
    /// What reversing `record`, which is no Replace, did, given its
    /// `result` and the part of it that can be taken back (`finished`).
    fn of(
        record: &UndoRecord,
        result: TransferResult,
        finished: &TransferResult,
        reversed_since: u64,
        context: &OperationContext,
    ) -> Self {
        Self {
            inverse: record.inverse(finished, reversed_since),
            remaining: was_cancelled(&result, context)
                .then(|| record.remaining(&result))
                .flatten(),
            result,
        }
    }
}

/// `context`, whose question "Move by copying?" cancels the whole reversal
/// when it is answered Cancel. A paste leaves such items out and goes on
/// with the others; a reversal keeps them as its rest.
fn cancelled_with_its_question(context: &OperationContext) -> OperationContext {
    let Some(asker) = context.move_by_copying.clone() else {
        return context.clone();
    };
    let cancel = context.cancel.clone();
    let asking = move |item: &MoveByCopyingItem| {
        let agrees = asker.ask(item);
        if !agrees {
            cancel.cancel();
        }
        agrees
    };
    OperationContext {
        move_by_copying: Some(MoveByCopyingAsker::new(asking)),
        ..context.clone()
    }
}

/// Whether the user stopped the operation of `context`, at a question or in
/// the progress window, also in the moment after its last item.
fn was_cancelled(result: &TransferResult, context: &OperationContext) -> bool {
    result.cancelled || context.cancel.is_cancelled()
}

/// Reverses `record`, as Undo or Redo does, and works out how to take the
/// reversal back. Take the step from the
/// [`UndoJournal`](super::UndoJournal) first, and record the inverse
/// there afterwards.
///
/// # Errors
///
/// As [`undo`].
pub async fn reverse(
    record: &UndoRecord,
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<Reversal, OpsError> {
    reverse_deleting(record, &[], context, progress).await
}

/// The items an Undo of `record` removes: the items it created, linked,
/// copied, duplicated or restored. Where a folder has no Recycle Bin, as
/// on a share, the window asks before they are deleted permanently and
/// passes them to [`reverse_deleting`].
pub fn removed_by_undo(record: &UndoRecord) -> Vec<String> {
    match record {
        UndoRecord::Create { uri, .. } => vec![uri.clone()],
        UndoRecord::Link { links: uris }
        | UndoRecord::Copy { copies: uris }
        | UndoRecord::Duplicate { copies: uris }
        | UndoRecord::Restore { restored: uris } => uris.clone(),
        // A copy or restore that replaced files removes what its steps do.
        UndoRecord::Replace { steps, .. } => steps.iter().flat_map(removed_by_undo).collect(),
        _ => Vec::new(),
    }
}

/// [`reverse`], except that the items of [`removed_by_undo`] listed in
/// `delete_permanently` are deleted permanently instead of moved to the
/// Trash. Pass only items the user agreed to delete permanently, as
/// Delete asks where a folder has no Recycle Bin: the engine itself never
/// falls back to a permanent delete (XFER-014). Redo brings back only the
/// items that went to the Recycle Bin.
///
/// # Errors
///
/// As [`undo`].
pub async fn reverse_deleting(
    record: &UndoRecord,
    delete_permanently: &[String],
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<Reversal, OpsError> {
    let context = &cancelled_with_its_question(context);
    let deleted: HashSet<String> = delete_permanently.iter().cloned().collect();
    let is_replace = matches!(record, UndoRecord::Replace { .. });
    if !is_replace && !deleted.is_empty() && !removed_by_undo(record).is_empty() {
        let reversed_since = unix_seconds_now();
        let record = record.clone();
        let context = context.clone();
        return on_worker(move || {
            let (result, in_recycle_bin) = remove_deleting(&record, &deleted, &context, progress);
            Ok(Reversal::of(
                &record,
                result,
                &in_recycle_bin,
                reversed_since,
                &context,
            ))
        })
        .await;
    }
    // Taken before anything moves, so a Redo restores exactly the items
    // this reversal moves to the Trash.
    let reversed_since = unix_seconds_now();
    if is_replace {
        let record = record.clone();
        let context = context.clone();
        return on_worker(move || {
            let ReplaceUndone {
                steps,
                restored,
                remaining,
            } = undo_replace(&record, &deleted, &context, Box::new(progress))?;
            let UndoRecord::Replace { operation, .. } = record else {
                unreachable!("only a Replace record is reversed here");
            };
            let mut result = TransferResult::default();
            for (_, part) in &steps {
                merge_results(&mut result, part.clone());
            }
            merge_results(&mut result, restored.clone());
            let inverse = UndoRecord::replace_inverse(operation, &steps, &restored, reversed_since);
            Ok(Reversal {
                result,
                inverse,
                remaining,
            })
        })
        .await;
    }
    let record = record.clone();
    let context = context.clone();
    on_worker(move || {
        let result = undo_blocking(&record, &context, progress)?;
        // Worked out here as well: it goes through every item.
        let finished = result.clone();
        Ok(Reversal::of(&record, result, &finished, reversed_since, &context))
    })
    .await
}

/// Moves the items an Undo of `record` removes ([`removed_by_undo`]) to
/// the Trash, but deletes those in `deleted` permanently, as the user
/// agreed where they have no Recycle Bin. Returns the result, and the
/// part of it that went to the Recycle Bin, which alone can come back.
fn remove_deleting(
    record: &UndoRecord,
    deleted: &HashSet<String>,
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> (TransferResult, TransferResult) {
    let mut engine = gio_transfer_engine(context, progress);
    let removed = removed_by_undo(record);
    let (gone, trashed): (Vec<String>, Vec<String>) =
        removed.into_iter().partition(|uri| deleted.contains(uri));
    let gone_set: HashSet<&str> = gone.iter().map(String::as_str).collect();
    let mut result = move_to_trash(&mut engine, &trashed, context);
    if !result.cancelled && !gone.is_empty() {
        let deleted_now = engine
            .run(Operation::Delete, &gone, &context.cancel)
            .unwrap_or_else(|error| failed_request(&error.into(), context));
        merge_results(&mut result, deleted_now);
    }
    let in_recycle_bin = TransferResult {
        done: result
            .done
            .iter()
            .filter(|uri| !gone_set.contains(uri.as_str()))
            .cloned()
            .collect(),
        trashed: result.trashed.clone(),
        ..TransferResult::default()
    };
    (result, in_recycle_bin)
}

/// What undoing a Replace did.
#[derive(Default)]
struct ReplaceUndone {
    /// Each step it came to, with its result.
    steps: Vec<(UndoRecord, TransferResult)>,
    /// The result of restoring the replaced files.
    restored: TransferResult,
    /// What the user's Cancel left ([`Reversal::remaining`]).
    remaining: Option<UndoRecord>,
}

/// Undoes the steps of the Replace `record`, then restores its replaced
/// files. A step's items in `deleted`, which have no Recycle Bin, are
/// deleted permanently, as the user agreed; the result kept for a step then
/// lists only what went to the Recycle Bin as done, so a Redo never looks
/// for the others.
fn undo_replace(
    record: &UndoRecord,
    deleted: &HashSet<String>,
    context: &OperationContext,
    progress: Box<dyn FnMut(Progress) + Send>,
) -> Result<ReplaceUndone, OpsError> {
    let UndoRecord::Replace {
        steps,
        replaced,
        replaced_files,
        replaced_since,
        ..
    } = record
    else {
        return Ok(ReplaceUndone::default());
    };
    // Looked up first: the steps may move other items from these paths
    // to the Trash.
    let found = if replaced.is_empty() {
        Vec::new()
    } else {
        find_trashed_since(replaced, *replaced_since, replaced_files, &context.cancel)?
    };
    let progress = Arc::new(Mutex::new(progress));
    let mut done = Vec::new();
    // The rest of each step so far.
    let mut left: Vec<UndoRecord> = Vec::new();
    let mut held = HeldPlaces::of(steps);
    let expected = ExpectedItems::of(steps);
    for (index, step) in steps.iter().enumerate() {
        let planned = step;
        let (step, told) = held.without_held(step, context);
        let step = &step;
        let context = &expected.guarding(step, context);
        let sink = Arc::clone(&progress);
        let report = move |report| {
            if let Ok(mut progress) = sink.lock() {
                progress(report);
            }
        };
        let deletes = removed_by_undo(step).iter().any(|uri| deleted.contains(uri));
        let result = if deletes {
            let (result, in_recycle_bin) = remove_deleting(step, deleted, context, report);
            left.extend(planned.remaining(&result));
            TransferResult {
                done: in_recycle_bin.done,
                ..result
            }
        } else {
            let result = undo_blocking(step, context, report)?;
            left.extend(planned.remaining(&result));
            result
        };
        held.note(planned, &result);
        let mut result = result;
        merge_results(&mut result, told);
        let cancelled = was_cancelled(&result, context);
        done.push((step.clone(), result));
        if cancelled {
            left.extend(steps[index + 1..].iter().cloned());
            let is_untouched = done.iter().all(|(_, result)| result.done.is_empty()) && deleted.is_empty();
            let remaining = if is_untouched {
                Some(record.clone())
            } else {
                rest_of_replace(record, left, replaced.iter().zip(&found))
            };
            return Ok(ReplaceUndone {
                steps: done,
                restored: TransferResult::default(),
                remaining,
            });
        }
    }
    let restored = if replaced.is_empty() {
        TransferResult::default()
    } else {
        restore_found(replaced, &found, context)
    };
    let remaining = if was_cancelled(&restored, context) {
        let waiting: HashSet<PathBuf> = not_restored(replaced, &restored)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let is_waiting = |(path, _): &(&PathBuf, _)| waiting.contains(*path);
        rest_of_replace(record, left, replaced.iter().zip(&found).filter(is_waiting))
    } else {
        None
    };
    Ok(ReplaceUndone {
        steps: done,
        restored,
        remaining,
    })
}

/// The rest of the Replace `record` after a Cancel: the steps `left`, then
/// the replaced files `waiting`, each as it was found in the Recycle Bin.
/// They come back by what was found: a copy that replaced one has gone there
/// from the same place by now, and where the drive does not tell its files
/// apart another look would find that. `None` when nothing is left to do.
fn rest_of_replace<'a>(
    record: &UndoRecord,
    mut left: Vec<UndoRecord>,
    waiting: impl Iterator<Item = (&'a PathBuf, &'a Option<TrashedItem>)>,
) -> Option<UndoRecord> {
    let UndoRecord::Replace {
        operation,
        steps,
        overwritten,
        ..
    } = record
    else {
        return None;
    };
    let (found, gone): (Vec<_>, Vec<_>) = waiting.partition(|(_, item)| item.is_some());
    let items: Vec<TrashedItem> = found
        .into_iter()
        .filter_map(|(_, item)| item.clone())
        .map(|item| item.clone().kept().unwrap_or(item))
        .collect();
    if !items.is_empty() {
        left.push(UndoRecord::Recycled { items });
    }
    if left.is_empty() && gone.is_empty() {
        return None;
    }
    // What the steps expect at their places holds for the rest of them.
    let expects = steps
        .iter()
        .find(|step| matches!(step, UndoRecord::Expects { .. }));
    if let Some(expects) = expects {
        left.retain(|step| step != expects);
        left.insert(0, expects.clone());
    }
    Some(UndoRecord::Replace {
        operation: *operation,
        steps: left,
        // Those not found are said to be gone again: nothing in the Recycle
        // Bin is taken for one.
        replaced: gone.into_iter().map(|(path, _)| path.clone()).collect(),
        replaced_files: TrashedFiles::default(),
        replaced_since: u64::MAX,
        overwritten: overwritten.clone(),
    })
}

/// The places an Undo of several steps could not clear, or could not bring
/// the item back to: a later step must not take what is there now for the
/// item it expects, and put it where that one was.
struct HeldPlaces {
    /// The places, and every folder around one.
    places: Places<Held>,
    /// Whether any step goes on from an earlier one.
    watches: bool,
}

/// What a held address is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// The place itself.
    Place,
    /// A folder around one.
    Around,
}

impl HeldPlaces {
    /// None yet, of an Undo of `steps`.
    fn of(steps: &[UndoRecord]) -> Self {
        let moves = |step: &&UndoRecord| matches!(step, UndoRecord::Move { .. });
        Self {
            places: Places::default(),
            watches: steps
                .iter()
                .any(|step| matches!(step, UndoRecord::Expects { .. }))
                || steps.iter().filter(moves).count() > 1
                || steps
                    .iter()
                    .any(|step| matches!(step, UndoRecord::Recycled { .. })),
        }
    }

    /// Notes each item `step` left where it was, given its `result`.
    fn note(&mut self, step: &UndoRecord, result: &TransferResult) {
        if !self.watches {
            return;
        }
        let expected: Vec<String> = match step {
            UndoRecord::Move { items } => items.iter().map(|item| item.moved_uri.clone()).collect(),
            UndoRecord::Recycled { .. } => step.locations(),
            _ => return,
        };
        let mut done: HashMap<String, Vec<&String>> = HashMap::new();
        for uri in &result.done {
            done.entry(place_key(uri)).or_default().push(uri);
        }
        for uri in expected {
            let candidates = done.get(&place_key(&uri));
            if candidates.is_some_and(|done| done.iter().any(|done| is_same_spelling(done, &uri))) {
                continue;
            }
            for folder in folders_around(&uri) {
                self.places.add(folder, Held::Around);
            }
            self.places.add(&uri, Held::Place);
        }
    }

    /// `step` without the items at a held place, which are not there, or
    /// around one, which hold an item that is not theirs; the user is told
    /// about the latter, as the former was asked about already.
    fn without_held(&self, step: &UndoRecord, context: &OperationContext) -> (UndoRecord, TransferResult) {
        let mut told = TransferResult::default();
        let (UndoRecord::Move { items }, false) = (step, self.places.is_empty()) else {
            return (step.clone(), told);
        };
        let mut questions = ItemQuestions::new(context, TransferMode::Move);
        let mut goes = |item: &&MovedItem| {
            let is = |held: Held| {
                self.places
                    .find(&item.moved_uri, |found| *found == held)
                    .is_some()
            };
            if is(Held::Place) {
                return false;
            }
            if !is(Held::Around) {
                return true;
            }
            let node = GioNode::new(&item.moved_uri);
            let name = node.display_name();
            let folder = node.parent().map(|parent| parent.display_name());
            let asked = AskedItem {
                name: &name,
                uri: &item.moved_uri,
                more_items: false,
            };
            let left = OpsError::failed(crate::i18n::format_message(
                "Undo left “{name}” in “{folder}”, because an item in it could not go back first.",
                &[("name", &name), ("folder", &folder.unwrap_or_default())],
            ));
            questions.tell(&mut told, asked, &left);
            false
        };
        let items = items.iter().filter(&mut goes).cloned().collect();
        (UndoRecord::Move { items }, told)
    }
}

/// What an operation put where its Undo takes items from
/// ([`UndoRecord::Expects`]), by where each was before and where it was put.
struct ExpectedItems<'a> {
    /// `None` for an operation whose items did not meet: nothing is checked.
    items: Option<ByPlaces<'a>>,
}

/// The mark of each item, `None` for one that could not be read, by where it
/// was before a move and where it was put.
type ByPlaces<'a> = HashMap<(Option<&'a str>, &'a str), Option<&'a ItemMark>>;

impl<'a> ExpectedItems<'a> {
    /// What `steps` expect.
    fn of(steps: &'a [UndoRecord]) -> Self {
        let expected = steps.iter().find_map(|step| match step {
            UndoRecord::Expects { items } => Some(items),
            _ => None,
        });
        let by_places = |items: &'a Vec<ExpectedItem>| {
            let place = |item: &'a ExpectedItem| (item.original_uri.as_deref(), item.uri.as_str());
            items
                .iter()
                .map(|item| (place(item), item.mark.as_ref()))
                .collect()
        };
        Self {
            items: expected.map(by_places),
        }
    }

    /// `context` for `step`, in which each of its items is looked at right
    /// before it is touched: another one there now, or one that is not for
    /// certain the item expected, is left alone, and the user is told.
    fn guarding(&self, step: &UndoRecord, context: &OperationContext) -> OperationContext {
        let Some(expected) = &self.items else {
            return context.clone();
        };
        // An item nothing is known of is one that cannot be verified.
        let item = |original: Option<&str>, uri: &str| {
            let mark = expected.get(&(original, uri)).copied().flatten();
            (canonical_item(uri), mark.cloned())
        };
        let marks: HashMap<String, Option<ItemMark>> = match step {
            UndoRecord::Move { items } => items
                .iter()
                .map(|moved| item(Some(&moved.original_uri), &moved.moved_uri))
                .collect(),
            UndoRecord::Copy { copies } => copies.iter().map(|copy| item(None, copy)).collect(),
            _ => return context.clone(),
        };
        let protection = context.protection.clone();
        // The item asked about last: the engine asks about its other places
        // before it moves it.
        let current: Mutex<Option<String>> = Mutex::new(None);
        let guard = move |uri: &str| {
            protection.check_item(uri)?;
            let mut current = current.lock().unwrap_or_else(PoisonError::into_inner);
            let asked = canonical_item(uri);
            if marks.contains_key(&asked) {
                *current = Some(asked);
            }
            let Some((uri, mark)) = current.as_ref().and_then(|uri| marks.get_key_value(uri)) else {
                return Ok(());
            };
            let node = GioNode::new(uri);
            // Gone altogether, for certain: the engine says so itself.
            let is_gone = || node.info(None).is_err_and(|error| error.is_not_found());
            if mark.as_ref().is_some_and(|mark| mark.is_at(&node)) || is_gone() {
                return Ok(());
            }
            Err(changed_on_undo(uri))
        };
        OperationContext {
            protection: WriteProtection::new(guard),
            ..context.clone()
        }
    }
}

/// Reverses the operation `record` describes, sending throttled progress
/// to `progress` on the worker thread. Take the record from the
/// [`UndoJournal`](super::UndoJournal) first.
///
/// # Errors
///
/// When the Recycle Bin cannot be listed to undo Move to Trash. Every
/// other failure is reported per item in the result.
pub async fn undo(
    record: &UndoRecord,
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<TransferResult, OpsError> {
    let record = record.clone();
    let context = context.clone();
    on_worker(move || undo_blocking(&record, &context, progress)).await
}

/// [`undo`] on the calling thread.
fn undo_blocking(
    record: &UndoRecord,
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<TransferResult, OpsError> {
    let mut engine = gio_transfer_engine(context, progress);
    let result = match record {
        UndoRecord::Rename {
            original_uri,
            renamed_uri,
        } => undo_rename(original_uri, renamed_uri, context),
        UndoRecord::BatchRename { items } => undo_batch_rename(items, context),
        UndoRecord::Create { uri, .. } => move_to_trash(&mut engine, std::slice::from_ref(uri), context),
        UndoRecord::Link { links } => move_to_trash(&mut engine, links, context),
        UndoRecord::Copy { copies } | UndoRecord::Duplicate { copies } => {
            move_to_trash(&mut engine, copies, context)
        }
        UndoRecord::Restore { restored } => move_to_trash(&mut engine, restored, context),
        UndoRecord::Move { items } => move_back(&mut engine, items, context),
        UndoRecord::Trash {
            original_paths,
            trashed_since,
            files,
        } => restore_trashed_since(original_paths, *trashed_since, files, context)?,
        UndoRecord::Recycled { items } => {
            let (paths, found): (Vec<_>, Vec<_>) = items
                .iter()
                .map(|item| (item.original_path.clone(), Some(item.clone())))
                .unzip();
            restore_found(&paths, &found, context)
        }
        // The first is read by the steps after it (`undo_replace`); nothing
        // can take back the second, and the window says so.
        UndoRecord::Expects { .. } | UndoRecord::Final { .. } => TransferResult::default(),
        UndoRecord::EmptiedFolders { folders } => make_folders_again(folders, context),
        UndoRecord::RemadeFolders { folders } => remove_empty_folders(folders, context),
        UndoRecord::Replace { .. } => {
            drop(engine);
            let undone = undo_replace(record, &HashSet::new(), context, Box::new(|_| {}))?;
            let mut total = TransferResult::default();
            for (_, part) in undone.steps {
                merge_results(&mut total, part);
            }
            merge_results(&mut total, undone.restored);
            total
        }
    };
    Ok(result)
}

/// Renames the item back, as one item; a failure is asked about in the
/// progress window (OPS-047).
fn undo_rename(original_uri: &str, renamed_uri: &str, context: &OperationContext) -> TransferResult {
    let pair = RenamedPair {
        original_uri: original_uri.to_owned(),
        renamed_uri: renamed_uri.to_owned(),
    };
    undo_batch_rename(std::slice::from_ref(&pair), context)
}

/// Renames each of `items` back, the last renamed first, so a name the
/// batch freed is free again when an earlier item takes it back. Each
/// failure is asked about in the progress window.
pub(super) fn undo_batch_rename(items: &[RenamedPair], context: &OperationContext) -> TransferResult {
    let mut total = TransferResult::default();
    let mut questions = ItemQuestions::new(context, TransferMode::Move).renaming();
    let mut listed = ListedNames::default();
    for (index, item) in items.iter().rev().enumerate() {
        if context.cancel.is_cancelled() {
            total.cancelled = true;
            break;
        }
        let name = GioNode::new(&item.renamed_uri).display_name();
        let asked = AskedItem {
            name: &name,
            uri: &item.renamed_uri,
            more_items: index + 1 < items.len(),
        };
        let renamed = questions.run(&mut total, asked, || {
            rename_back(&item.original_uri, &item.renamed_uri, context, &mut listed)
        });
        if renamed.is_some() {
            total.done.push(item.original_uri.clone());
        }
        if total.cancelled {
            break;
        }
    }
    give_back_staged_names(items, context, &mut questions, &mut total);
    total
}

/// The steps of `items` whose Undo gave an item a hidden name, with `done`
/// the names given back, and whose item kept it. A batch can hold many
/// thousand steps, so the names are looked up, not searched for.
fn left_under_hidden_names<'a>(items: &'a [RenamedPair], done: &[String]) -> Vec<&'a RenamedPair> {
    let is_hidden = |uri: &str| is_own_rename_name(&GioNode::new(uri).name().to_string_lossy());
    let staged: Vec<&RenamedPair> = items
        .iter()
        .filter(|step| is_hidden(&step.original_uri))
        .collect();
    if staged.is_empty() {
        return staged;
    }
    let done: HashSet<&str> = done.iter().map(String::as_str).collect();
    // Each item's step before it got the hidden name, by that name.
    let before: HashMap<&str, &str> = items
        .iter()
        .map(|step| (step.renamed_uri.as_str(), step.original_uri.as_str()))
        .collect();
    let is_left = |step: &&RenamedPair| {
        let hidden = step.original_uri.as_str();
        done.contains(hidden) && before.get(hidden).is_some_and(|name| !done.contains(name))
    };
    staged.into_iter().filter(is_left).collect()
}

/// Gives an item the Undo of a swap left under the hidden name it passed
/// through, because a later step failed or the user cancelled, the name it
/// had before the Undo, as if its step had not run. One whose name was
/// taken meanwhile keeps the hidden name, and that is told.
fn give_back_staged_names(
    items: &[RenamedPair],
    context: &OperationContext,
    questions: &mut ItemQuestions,
    total: &mut TransferResult,
) {
    // Cancel stops the Undo, not the step that takes the hidden name back.
    let uncancelled = OperationContext {
        cancel: Cancellation::new(),
        ..context.clone()
    };
    for staged in left_under_hidden_names(items, &total.done) {
        let kept = &staged.original_uri;
        let given = rename_back(
            &staged.renamed_uri,
            kept,
            &uncancelled,
            &mut ListedNames::default(),
        );
        match given {
            Ok(()) => total.done.retain(|done| done != kept),
            Err(error) => {
                let message = crate::i18n::format_message(
                    "It was left as {kept}, as its name was taken: {reason} Undo or rename it by hand.",
                    &[
                        ("kept", &GioNode::new(kept).display_name()),
                        ("reason", &error.to_string()),
                    ],
                );
                let asked = AskedItem {
                    name: &GioNode::new(&staged.renamed_uri).display_name(),
                    uri: kept,
                    more_items: false,
                };
                questions.tell(total, asked, &OpsError::failed(message));
            }
        }
    }
}

/// Moves `uris` to the Trash with the transfer engine.
fn move_to_trash(engine: &mut TransferEngine, uris: &[String], context: &OperationContext) -> TransferResult {
    if uris.is_empty() {
        return TransferResult::default();
    }
    engine
        .run(Operation::Trash, &recycling_order(uris.to_vec()), &context.cancel)
        .unwrap_or_else(|error| failed_request(&error.into(), context))
}

/// Moves each item of `items` back into the folder it came from, never
/// overwriting: one engine run per folder for the items that kept their
/// name, and one renamed run per item that landed under another name. An
/// item whose old name is taken again stays where the move took it, and
/// the progress window says so, with Try Again, Skip and Cancel, as
/// Windows asks about a name in the way rather than leaving it unsaid.
fn move_back(engine: &mut TransferEngine, items: &[MovedItem], context: &OperationContext) -> TransferResult {
    let mut total = TransferResult::default();
    let mut questions = ItemQuestions::new(context, TransferMode::Move);
    let (kept_name, renamed): (Vec<&MovedItem>, Vec<&MovedItem>) =
        items.iter().partition(|item| moved_name(item).is_none());
    // Each item still to move by itself: blocked by a name in the way, or
    // going back under another name. As Windows asks at the end of a job,
    // they follow the items that went back at once.
    let mut one_by_one: Vec<(String, String, OsString)> = Vec::new();
    for group in group_by_original_folder(&kept_name) {
        // The folder the items go back into, asked about as one item.
        let folder = AskedItem {
            name: &GioNode::new(&group.folder_uri).display_name(),
            uri: &group.folder_uri,
            more_items: true,
        };
        if questions
            .run(&mut total, folder, || recreate_folder(&group.folder_uri, context))
            .is_none()
        {
            if total.cancelled {
                return total;
            }
            continue;
        }
        let operation = Operation::Move {
            destination_folder: &group.folder_uri,
            policy: ConflictPolicy::Skip,
        };
        let mut part = engine
            .run(operation, &group.uris, &context.cancel)
            .unwrap_or_else(|error| failed_request(&error.into(), context));
        let blocked = take_blocked(&mut part, &group.folder_uri, context);
        merge_results(&mut total, part);
        if total.cancelled {
            return total;
        }
        for uri in blocked {
            let name = GioNode::new(&uri).name();
            one_by_one.push((uri, group.folder_uri.clone(), name));
        }
    }
    for item in renamed {
        let original = GioNode::new(&item.original_uri);
        let Some(folder) = original.parent() else {
            continue;
        };
        let asked = AskedItem {
            name: &GioNode::new(&item.moved_uri).display_name(),
            uri: &item.moved_uri,
            more_items: true,
        };
        if questions
            .run(&mut total, asked, || recreate_folder(&folder.uri(), context))
            .is_none()
        {
            if total.cancelled {
                return total;
            }
            continue;
        }
        one_by_one.push((item.moved_uri.clone(), folder.uri(), original.name()));
    }
    let count = one_by_one.len();
    for (index, (uri, folder_uri, name)) in one_by_one.iter().enumerate() {
        let item = (uri.as_str(), folder_uri.as_str(), name.as_os_str());
        move_back_asking(
            engine,
            &mut questions,
            &mut total,
            item,
            index + 1 < count,
            context,
        );
        if total.cancelled {
            break;
        }
    }
    total
}

/// Removes from `part` the items it skipped because their name is taken
/// in `folder_uri` and returns them; an item skipped for another reason,
/// as a name the destination cannot store that the user chose to skip,
/// stays skipped.
fn take_blocked(part: &mut TransferResult, folder_uri: &str, context: &OperationContext) -> Vec<String> {
    let (blocked, skipped): (Vec<String>, Vec<String>) = std::mem::take(&mut part.skipped)
        .into_iter()
        .partition(|uri| name_is_taken(folder_uri, &GioNode::new(uri).name(), context));
    part.skipped = skipped;
    blocked
}

/// Whether an item called `name` is in the folder at `folder_uri`; a link
/// counts, even one whose target is gone. The look is made with the
/// operation's cancellable, so Cancel in the progress window stops one
/// waiting on a slow or disconnected server, as it stops the rest of the
/// Undo; a look cancelled finds nothing, and the Undo then ends as
/// cancelled.
fn name_is_taken(folder_uri: &str, name: &std::ffi::OsStr, context: &OperationContext) -> bool {
    gio::File::for_uri(folder_uri).child(name).query_file_type(
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(context.cancellable()),
    ) != gio::FileType::Unknown
}

/// Moves the item at `uri` back into `folder_uri` as `name`, asking
/// while its name is taken there: Try Again looks again, Skip leaves it
/// where the move took it and Cancel stops the Undo. `more_items` says
/// whether others follow, for "Do this for all current items".
fn move_back_asking(
    engine: &mut TransferEngine,
    questions: &mut ItemQuestions,
    total: &mut TransferResult,
    (uri, folder_uri, name): (&str, &str, &std::ffi::OsStr),
    more_items: bool,
    context: &OperationContext,
) {
    let display_name = GioNode::new(uri).display_name();
    let asked = AskedItem {
        name: &display_name,
        uri,
        more_items,
    };
    let attempt = || {
        if name_is_taken(folder_uri, name, context) {
            return Err(name_taken_on_undo(&name.to_string_lossy(), uri, folder_uri));
        }
        let part = engine
            .run_renamed(TransferMode::Move, folder_uri, uri, name, &context.cancel)
            .unwrap_or_else(|error| failed_request(&error.into(), context));
        // Taken in the moment between the look and the move.
        if part.skipped.iter().any(|skipped| skipped == uri) && name_is_taken(folder_uri, name, context) {
            return Err(name_taken_on_undo(&name.to_string_lossy(), uri, folder_uri));
        }
        Ok(part)
    };
    if let Some(part) = questions.run(total, asked, attempt) {
        merge_results(total, part);
    }
}

/// Why Undo left the item at `uri` where it is: it is not, or not for
/// certain, the one the operation put there.
fn changed_on_undo(uri: &str) -> TransferError {
    let node = GioNode::new(uri);
    let folder = node.parent().map(|parent| parent.display_name());
    TransferError::failed(crate::i18n::format_message(
        "Undo left “{name}” in “{folder}”, because it was changed or replaced since.",
        &[
            ("name", &node.display_name()),
            ("folder", &folder.unwrap_or_default()),
        ],
    ))
}

/// Why Undo left the moved item at `uri` where it is: `name` is taken
/// again in `folder_uri`, the folder it came from.
fn name_taken_on_undo(name: &str, uri: &str, folder_uri: &str) -> OpsError {
    let folder = GioNode::new(folder_uri).display_name();
    let left_in = GioNode::new(uri)
        .parent()
        .map(|parent| parent.display_name())
        .unwrap_or_default();
    OpsError::Exists(crate::i18n::format_message(
        "An item named “{name}” is already in “{folder}”, so Undo left it in “{left_in}”.",
        &[("name", name), ("folder", &folder), ("left_in", &left_in)],
    ))
}

/// Makes the folder at `uri` again, with the folders it is in, when a
/// merging move removed it after emptying it; an existing folder is left
/// as it is.
fn recreate_folder(uri: &str, context: &OperationContext) -> Result<(), OpsError> {
    let folder = gio::File::for_uri(uri);
    if folder.query_exists(gio::Cancellable::NONE) {
        return Ok(());
    }
    context.protection.check(uri)?;
    match folder.make_directory_with_parents(Some(context.cancellable())) {
        Err(error) if !error.matches(gio::IOErrorEnum::Exists) => Err(OpsError::failed(error.to_string())),
        _ => Ok(()),
    }
}

/// Makes each of `folders` again, the outer ones first, where nothing has
/// its name; each made is done. A folder that is there already needs
/// nothing and is skipped without a word; a failure is asked about in the
/// progress window.
fn make_folders_again(folders: &[String], context: &OperationContext) -> TransferResult {
    let mut result = TransferResult::default();
    let mut questions = ItemQuestions::new(context, TransferMode::Move);
    for (index, uri) in folders.iter().enumerate() {
        let folder = gio::File::for_uri(uri);
        if folder.query_exists(gio::Cancellable::NONE) {
            result.skipped.push(uri.clone());
            continue;
        }
        let asked = AskedItem {
            name: &GioNode::new(uri).display_name(),
            uri,
            more_items: index + 1 < folders.len(),
        };
        if questions
            .run(&mut result, asked, || recreate_folder(uri, context))
            .is_some()
        {
            result.done.push(uri.clone());
        }
        if result.cancelled {
            break;
        }
    }
    result
}

/// Removes each of `folders` again, the inner ones first, while it is
/// still empty. One that holds an item now stays, without a word: the
/// user put something there, and the move being redone never removed a
/// folder that held anything. A failure is asked about in the progress
/// window.
fn remove_empty_folders(folders: &[String], context: &OperationContext) -> TransferResult {
    let mut result = TransferResult::default();
    let mut questions = ItemQuestions::new(context, TransferMode::Delete);
    for (index, uri) in folders.iter().enumerate() {
        let folder = GioNode::new(uri);
        let empty = folder.children(None).is_ok_and(|children| children.is_empty());
        if !empty {
            result.skipped.push(uri.clone());
            continue;
        }
        let asked = AskedItem {
            name: &folder.display_name(),
            uri,
            more_items: index + 1 < folders.len(),
        };
        let remove = || {
            context
                .protection
                .check(uri)
                .and_then(|()| folder.delete().map_err(OpsError::from))
        };
        if questions.run(&mut result, asked, remove).is_some() {
            result.done.push(uri.clone());
        }
        if result.cancelled {
            break;
        }
    }
    result
}

/// The name `item` had before the move, when it landed under another one.
fn moved_name(item: &MovedItem) -> Option<OsString> {
    let original = GioNode::new(&item.original_uri).name();
    (GioNode::new(&item.moved_uri).name() != original).then_some(original)
}

/// The moved URIs of `items`, grouped by the folder each came from.
fn group_by_original_folder(items: &[&MovedItem]) -> Vec<FolderGroup> {
    let mut groups = FolderGroups::default();
    for item in items {
        if let Some(folder) = GioNode::new(&item.original_uri).parent() {
            groups.add(folder.uri(), item.moved_uri.clone());
        }
    }
    groups.into_groups()
}

/// A request the engine refused as a whole, as a result with one error,
/// told in the progress window.
fn failed_request(error: &OpsError, context: &OperationContext) -> TransferResult {
    let mut result = TransferResult::default();
    let undo = crate::i18n::gettext("Undo");
    let asked = AskedItem {
        name: &undo,
        uri: "",
        more_items: false,
    };
    ItemQuestions::new(context, TransferMode::Move).tell(&mut result, asked, error);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(original: &str, renamed: &str) -> RenamedPair {
        RenamedPair {
            original_uri: format!("file:///demo/{original}"),
            renamed_uri: format!("file:///demo/{renamed}"),
        }
    }

    /// Only an item whose Undo stopped at the hidden name is left there, and
    /// that is told apart at once in a batch of very many items.
    ///
    /// parity: OPS-029, OPS-053
    #[test]
    fn an_item_left_under_a_hidden_name_is_found_in_a_large_batch() {
        let hidden = crate::transfer::rename_name().expect("a name");
        let mut items = vec![step("a", &hidden), step("b", "a"), step(&hidden, "b")];
        items.extend((0..200_000).map(|number| step(&format!("old {number}"), &format!("new {number}"))));
        let mut done: Vec<String> = items.iter().map(|step| step.original_uri.clone()).collect();
        let started = std::time::Instant::now();
        assert!(left_under_hidden_names(&items, &done).is_empty(), "all went back");

        let first = items[0].original_uri.clone();
        done.retain(|name| *name != first);
        assert_eq!(left_under_hidden_names(&items, &done), [&items[2]]);
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
    }
}
