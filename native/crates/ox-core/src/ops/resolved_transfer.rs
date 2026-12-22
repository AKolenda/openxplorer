// SPDX-License-Identifier: AGPL-3.0-only
//! A copy or move whose name conflicts the user answered, as Windows
//! Explorer carries them out (OPS-026, OPS-028).
//!
//! The plan comes from [`scan_name_conflicts`]: each item goes into its
//! folder, the destination or a folder merged into one there. Every step
//! runs on the transfer engine with all of its safety rules:
//!
//! - Items without a conflict go in with Skip, so a name taken after the
//!   check is still never overwritten (OPS-027); a copy into the item's
//!   own folder becomes `name - Copy` (Keep both).
//! - Skip ("Skip this file") leaves both files as they are.
//! - Both versions kept in the File Conflict window: the copied file gets
//!   Windows' number, `report (2).png`, the first free one.
//! - Replace: Windows overwrites the existing file. With
//!   [`ReplacedFiles::RecycleBin`] (the default, the owner's choice), the
//!   existing file goes to the Recycle Bin first, where the desktop's
//!   Trash works, and the incoming file then takes its free name, so Undo
//!   can bring the replaced file back. Should the incoming file not
//!   arrive, the replaced one is restored at once. With
//!   [`ReplacedFiles::Overwrite`] (Settings > Files & folders, the opt-out,
//!   as Windows does it), where nothing can go to the Recycle Bin (most
//!   shares and devices), or where a file meets a folder, the engine's
//!   own Replace runs: a copy is written into private staging and
//!   swapped in at the end, a move renames over the old file, and a
//!   folder is never replaced by a file or the other way round
//!   (XFER-009, XFER-010). A cancelled or failed copy leaves the
//!   old file as it was. That replaced file is gone, so Undo says it
//!   can't bring it back and leaves its replacement in place.
//!
//! The items without a conflict go first, before the user answers
//! ([`run_free_items`]), as Windows queues the conflicts "to the end of
//! the copy job" (Building Windows 8, 2011); the answered ones follow
//! ([`run_answered_items`]), the safe answers first. A move removes each
//! merged folder it emptied, as Windows does; one still holding a skipped
//! file stays. A cancellation stops the steps that have not started.
//!
//! A transfer of several steps is measured whole before its first step,
//! as Windows counts every item before it copies, so its progress is the
//! whole transfer's from the start: the percentage, the time and the
//! items remaining move while a step copies, not only when it ends
//! (OPS-021). The conflicts count until they are answered; a skipped one
//! is then done, and what a step leaves unwritten no longer comes.
//!
//! [`scan_name_conflicts`]: super::scan_name_conflicts

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::conflicts::{ConflictScan, NameConflict, PlannedItem, PlannedKind};
use super::context::{on_worker, OperationContext, ReplacedFiles};
use super::error::OpsError;
use super::folder_groups::FolderGroups;
use super::progress::throttled;
use super::recycle_bin::restore_trashed_since;
use super::results::{merge_results, ItemQuestions};
use super::run_transfer::{
    gio_transfer_engine, gio_transfer_engine_reporting_all, run_on_engine, run_renamed_on_engine,
    unix_seconds_now, TransferOutcome, TransferRequest,
};
use super::undo::{MovedItem, UndoRecord};
use crate::gio_node::GioNode;
use crate::location::{kept_both_name, require_item_uri, ItemKind};
use crate::transfer::{
    written_totals, Cancellation, ConflictPolicy, FilesystemInfo, ItemCount, Landed, Node, Operation,
    Progress, ProgressScope, TransferEngine, TransferMode, TransferResult, TreeTotals, MAX_ITEMS,
};
use crate::transfer::{ListedFiles, SourceChange, Unreadable};

/// The most numbers tried for a kept-both name.
pub(super) const MAX_KEPT_NUMBER: u32 = 10_000;

/// The user's answer about one conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Keep the existing item; the incoming one stays where it is.
    Skip,
    /// The incoming item takes the existing one's place.
    Replace,
    /// Both stay; the incoming one gets a number added to its name.
    KeepBoth,
}

/// What the first part of a transfer with conflicts did: the items
/// without a conflict, copied or moved while the user has not answered
/// yet. Windows copies those first and asks about the rest at the end
/// ("conflicts are all queued to the end of the copy job", Building
/// Windows 8, 2011).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FreeItemsDone {
    /// Their outcome.
    total: TransferOutcome,
    /// Where they landed.
    landed: Vec<Landed>,
    /// When the transfer started, in seconds since the Unix epoch.
    started: u64,
    /// How many planned items the steps so far handled.
    before: u64,
    /// The merged folders a move emptied and removed.
    removed_folders: Vec<String>,
    /// How far the whole transfer is, which the answered items go on
    /// from.
    job: JobProgress,
}

impl FreeItemsDone {
    /// True when the user cancelled while they were copied or moved.
    pub fn cancelled(&self) -> bool {
        self.total.result.cancelled
    }

    /// The outcome of the transfer stopped before the conflicts were
    /// answered: only these items count, and it reads as cancelled, so
    /// nothing is reported but what needs the user.
    pub fn into_outcome(mut self, scan: &ConflictScan, context: &OperationContext) -> TransferOutcome {
        self.total.result.cancelled = true;
        let mut run = Run::new(scan, &[], context, |_| {}, Some(self));
        if scan.mode == TransferMode::Move {
            run.remove_emptied_folders();
        }
        run.finish()
    }
}

/// Runs `scan` with `answers`, one per conflict in order, sending
/// throttled progress to `progress` on the worker thread: the items
/// without a conflict first ([`run_free_items`]), then the answered ones
/// ([`run_answered_items`]). The outcome adds up every step, and its Undo
/// reverses the whole paste as one step.
///
/// # Errors
///
/// A step refused before anything changed, as [`run_transfer`] refuses
/// it, or answers that do not match the conflicts; the steps that already
/// ran stay done.
///
/// [`run_transfer`]: super::run_transfer
pub async fn run_resolved_transfer(
    scan: &ConflictScan,
    answers: &[Resolution],
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<TransferOutcome, OpsError> {
    check_answers(scan, answers)?;
    let scan = scan.clone();
    let answers = answers.to_vec();
    let context = context.clone();
    on_worker(move || {
        preflight(&scan, &context)?;
        let mut run = Run::new(&scan, &answers, &context, progress, None);
        run.measure()?;
        let ran = run
            .free_items()
            .and_then(|cancelled| if cancelled { Ok(()) } else { run.answered_items() });
        run.finish_after(ran)
    })
    .await
}

/// Copies or moves the items of `scan` without a conflict, before the
/// user answers about the others, sending throttled progress to
/// `progress` on the worker thread.
///
/// # Errors
///
/// As [`run_resolved_transfer`].
pub async fn run_free_items(
    scan: &ConflictScan,
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<FreeItemsDone, OpsError> {
    let scan = scan.clone();
    let context = context.clone();
    on_worker(move || {
        preflight(&scan, &context)?;
        let mut run = Run::new(&scan, &[], &context, progress, None);
        run.measure()?;
        let ran = run.free_items().map(|_| ());
        run.record_late_error(ran)?;
        Ok(run.into_free_items_done())
    })
    .await
}

/// Goes on with the transfer whose items without a conflict are `done`:
/// the conflicts of `scan` as `answers` says, one per conflict in order.
///
/// # Errors
///
/// As [`run_resolved_transfer`].
pub async fn run_answered_items(
    scan: &ConflictScan,
    answers: &[Resolution],
    done: FreeItemsDone,
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<TransferOutcome, OpsError> {
    check_answers(scan, answers)?;
    let scan = scan.clone();
    let answers = answers.to_vec();
    let context = context.clone();
    on_worker(move || {
        let mut run = Run::new(&scan, &answers, &context, progress, Some(done));
        let ran = if run.total.result.cancelled {
            Ok(())
        } else {
            run.answered_items()
        };
        run.finish_after(ran)
    })
    .await
}

/// XFER-020 for the whole selection: every selected item, with the item
/// of its name it merges into, is one tree to the write protection, which
/// refuses the transfer before anything changes. The steps then run per
/// folder, which alone would let a free file move before a protected
/// folder merged elsewhere in the same selected tree is refused. An item
/// that is gone or cannot be read does not stop the others: the engine
/// asks about it when its turn comes, as one item, and checks it whole
/// before changing it (OPS-047). A selected folder merged into a folder of
/// its name is no such item: the scan has already turned it into steps
/// for its entries, so it must be read whole here, and a part of it that
/// cannot be read stops the paste before anything changes.
fn preflight(scan: &ConflictScan, context: &OperationContext) -> Result<(), OpsError> {
    let source_change = if scan.mode == TransferMode::Move {
        SourceChange::Changed
    } else {
        SourceChange::Kept
    };
    let destination = GioNode::new(&scan.destination_folder);
    let merged_folders = folder_keys(&scan.merged_folders);
    let sources: Vec<GioNode> = scan.selection.iter().map(|uri| GioNode::new(uri)).collect();
    let listed = if context.protection.is_restricted() {
        ListedFiles::of(sources.iter().map(|source| source as &dyn Node), &context.cancel)
    } else {
        ListedFiles::default()
    };
    for (uri, source) in scan.selection.iter().zip(&sources) {
        let target = destination.child(&source.name());
        let merged = !merged_folders.is_empty() && merged_folders.contains(&canonical_item(uri));
        let unreadable = if merged {
            Unreadable::Fails
        } else {
            Unreadable::NotWalked
        };
        context.protection.check_selected_tree(
            source,
            listed.kind(source),
            target.as_ref(),
            &context.cancel,
            source_change,
            unreadable,
        )?;
    }
    Ok(())
}

/// Refuses answers that are not one per conflict.
pub(super) fn check_answers(scan: &ConflictScan, answers: &[Resolution]) -> Result<(), OpsError> {
    if answers.len() == scan.conflicts.len() {
        return Ok(());
    }
    Err(OpsError::failed(crate::i18n::gettext(
        "Answer every name conflict first.",
    )))
}

/// One run of a resolved transfer.
struct Run<'a> {
    scan: &'a ConflictScan,
    answers: &'a [Resolution],
    context: &'a OperationContext,
    engine: TransferEngine,
    /// When the run started, in seconds since the Unix epoch.
    started: u64,
    /// The outcome so far.
    total: TransferOutcome,
    /// Every item that landed, from every step.
    landed: Vec<Landed>,
    /// The replaced files now in the Recycle Bin.
    kept: Vec<PathBuf>,
    /// Where incoming files overwrote files that are gone.
    overwritten: HashSet<String>,
    /// How far the whole transfer is, which places each step's progress
    /// in it.
    job: Arc<Mutex<JobProgress>>,
    /// How many planned items the steps so far handled.
    before: u64,
    /// The merged folders a move emptied and removed.
    removed_folders: Vec<String>,
    /// Tells about each failure the engine did not ask about, such as a
    /// replaced file left in the Recycle Bin, as it happens.
    questions: ItemQuestions,
}

impl<'a> Run<'a> {
    /// A run of `scan` with `answers`, going on from `earlier` when the
    /// items without a conflict are done.
    fn new(
        scan: &'a ConflictScan,
        answers: &'a [Resolution],
        context: &'a OperationContext,
        progress: impl FnMut(Progress) + Send + 'static,
        earlier: Option<FreeItemsDone>,
    ) -> Self {
        let all_items = u64::try_from(scan.items.len()).unwrap_or(u64::MAX).max(1);
        // One step's sizes and item counts are the transfer's; several
        // steps' are not, and the measure of the whole replaces them.
        let several_steps = planned_steps(scan) > 1;
        let earlier = earlier.unwrap_or_else(|| FreeItemsDone {
            started: unix_seconds_now(),
            ..FreeItemsDone::default()
        });
        let job = Arc::new(Mutex::new(earlier.job));
        let step_job = Arc::clone(&job);
        // Every report is counted, a file's first one too, before the
        // throttle leaves some out.
        let mut deliver = throttled(progress);
        let engine = gio_transfer_engine_reporting_all(context, move |mut report: Progress| {
            lock(&step_job).place(&mut report, several_steps, all_items);
            deliver(report);
        });
        Self {
            scan,
            answers,
            context,
            engine,
            started: earlier.started,
            total: earlier.total,
            landed: earlier.landed,
            kept: Vec::new(),
            overwritten: HashSet::new(),
            job,
            before: earlier.before,
            removed_folders: earlier.removed_folders,
            questions: ItemQuestions::new(context, scan.mode),
        }
    }

    /// Measures what the whole transfer writes before its first step,
    /// when it has several.
    ///
    /// # Errors
    ///
    /// Only [`OpsError::Cancelled`].
    fn measure(&mut self) -> Result<(), OpsError> {
        if planned_steps(self.scan) > 1 {
            let measured = JobProgress::measured(self.scan, &self.context.cancel)?;
            *lock(&self.job) = measured;
        }
        Ok(())
    }

    /// Keeps an error that came after some item was done in the outcome,
    /// which still lists and undoes what was done; an error before
    /// anything was done is the transfer's.
    fn record_late_error(&mut self, ran: Result<(), OpsError>) -> Result<(), OpsError> {
        let Err(error) = ran else {
            return Ok(());
        };
        if self.landed.is_empty() && self.total.result.done.is_empty() {
            return Err(error);
        }
        if error.is_cancelled() {
            self.total.result.cancelled = true;
        } else {
            let folder = GioNode::new(&self.scan.destination_folder).display_name();
            super::results::record_failure(&mut self.total.result, &folder, &error);
            self.questions.tell_unseen(&mut self.total.result);
        }
        Ok(())
    }

    /// The outcome once the steps ended with `ran`.
    fn finish_after(mut self, ran: Result<(), OpsError>) -> Result<TransferOutcome, OpsError> {
        self.record_late_error(ran)?;
        Ok(self.finish())
    }

    /// Runs one step, `run`, over the planned items `uris`, and adds
    /// what it did to the outcome; true when the user cancelled. A step
    /// that fails still ends, so the steps after it count on from it.
    fn step(
        &mut self,
        uris: &[String],
        run: impl FnOnce(&mut Self) -> Result<TransferOutcome, OpsError>,
    ) -> Result<bool, OpsError> {
        let items = u64::try_from(uris.len()).unwrap_or(u64::MAX);
        lock(&self.job).start_step(self.before, items, uris);
        self.before = self.before.saturating_add(items);
        let part = run(self);
        lock(&self.job).end_step();
        Ok(self.add(part?))
    }

    /// What the items without a conflict did, to go on with later.
    fn into_free_items_done(self) -> FreeItemsDone {
        let job = lock(&self.job).clone();
        FreeItemsDone {
            total: self.total,
            landed: self.landed,
            started: self.started,
            before: self.before,
            removed_folders: self.removed_folders,
            job,
        }
    }

    /// The items without a conflict, and copies into their own folder;
    /// true when the user cancelled.
    fn free_items(&mut self) -> Result<bool, OpsError> {
        let scan = self.scan;
        let groups = [
            (PlannedKind::Free, ConflictPolicy::Skip),
            (PlannedKind::OwnFolderCopy, ConflictPolicy::KeepBoth),
        ];
        for (kind, policy) in groups {
            for (folder, uris) in grouped(&scan.items, |item| item.kind == kind) {
                for chunk in uris.chunks(MAX_ITEMS) {
                    let request = TransferRequest {
                        mode: scan.mode,
                        uris: chunk.to_vec(),
                        destination_folder: Some(folder.clone()),
                        policy,
                    };
                    let ran = |run: &mut Self| run_on_engine(&mut run.engine, &request, run.context);
                    if self.step(chunk, ran)? {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    /// The answered conflicts, the safe answers first, then, for a move,
    /// the merged folders it emptied.
    fn answered_items(&mut self) -> Result<(), OpsError> {
        let scan = self.scan;
        let answered: Vec<(&PlannedItem, &NameConflict, Resolution)> = scan
            .items
            .iter()
            .filter_map(|item| match item.kind {
                PlannedKind::Conflict(index) => Some((item, &scan.conflicts[index], self.answers[index])),
                _ => None,
            })
            .collect();
        for (item, conflict, _) in answered
            .iter()
            .filter(|(_, _, answer)| *answer == Resolution::Skip)
        {
            self.total
                .result
                .skipped
                .push(canonical_item(&conflict.incoming_uri));
            self.before = self.before.saturating_add(1);
            lock(&self.job).skip(&item.uri);
        }
        for resolution in [Resolution::KeepBoth, Resolution::Replace] {
            for (item, conflict, _) in answered.iter().filter(|(_, _, answer)| *answer == resolution) {
                let ran = |run: &mut Self| match resolution {
                    Resolution::KeepBoth => run.keep_both(item, conflict),
                    _ => run.replace(item, conflict),
                };
                if self.step(std::slice::from_ref(&item.uri), ran)? {
                    return Ok(());
                }
            }
        }
        if scan.mode == TransferMode::Move {
            self.remove_emptied_folders();
        }
        Ok(())
    }

    /// Adds `part` to the outcome; true when the user cancelled.
    fn add(&mut self, part: TransferOutcome) -> bool {
        self.landed.extend(part.result.landed.iter().cloned());
        merge_results(&mut self.total.result, part.result);
        self.questions.tell_unseen(&mut self.total.result);
        self.total.result.cancelled
    }

    /// The incoming item of `conflict` goes in under the first free
    /// "name (N)" name.
    fn keep_both(
        &mut self,
        item: &PlannedItem,
        conflict: &NameConflict,
    ) -> Result<TransferOutcome, OpsError> {
        let source = GioNode::new(&item.uri);
        let folder = GioNode::new(&item.destination_folder);
        let Some(name) = source.name().to_str().map(str::to_owned) else {
            return Ok(failed(
                &source.display_name(),
                &OpsError::failed(crate::i18n::gettext(
                    "This item's name is not valid UTF-8, so no number can be added to it. \
                     Rename it before keeping both.",
                )),
            ));
        };
        let kind = if conflict.incoming.is_folder {
            ItemKind::Folder
        } else {
            ItemKind::File
        };
        for number in 2..MAX_KEPT_NUMBER {
            self.context.cancel.check()?;
            let candidate = match kept_both_name(&name, number, kind) {
                Ok(candidate) => candidate,
                Err(error) => return Ok(failed(&source.display_name(), &error.into())),
            };
            if folder
                .child(OsStr::new(&candidate))
                .exists(Some(&self.context.cancel))
            {
                continue;
            }
            return run_renamed_on_engine(
                &mut self.engine,
                self.scan.mode,
                &item.destination_folder,
                &item.uri,
                &candidate,
                self.context,
            );
        }
        Ok(failed(
            &source.display_name(),
            &OpsError::failed(crate::i18n::gettext(
                "Too many numbered names. Rename the item before keeping both.",
            )),
        ))
    }

    /// The incoming item of `conflict` takes the existing one's place;
    /// the replaced file goes to the Recycle Bin first where it can,
    /// unless the user chose to overwrite it as Windows does.
    fn replace(&mut self, item: &PlannedItem, conflict: &NameConflict) -> Result<TransferOutcome, OpsError> {
        let request = |policy| TransferRequest {
            mode: self.scan.mode,
            uris: vec![item.uri.clone()],
            destination_folder: Some(item.destination_folder.clone()),
            policy,
        };
        let cancel = &self.context.cancel;
        let existing = GioNode::new(&conflict.existing_uri);
        let path = existing.path();
        // Both are asked again: an incoming item missing during the scan
        // has unknown facts, and may be back as a folder (XFER-009).
        let is_file = |node: &GioNode| node.is_directory(Some(cancel)).is_ok_and(|is_folder| !is_folder);
        let both_files = !conflict.incoming.is_folder
            && !conflict.existing.is_folder
            && is_file(&existing)
            && is_file(&GioNode::new(&item.uri));
        let recycles = self.context.replaced_files == ReplacedFiles::RecycleBin;
        let keepable =
            recycles && both_files && path.is_some() && existing.can_trash(Some(cancel)).unwrap_or(false);
        let (true, Some(path)) = (keepable, path) else {
            let part = run_on_engine(&mut self.engine, &request(ConflictPolicy::Replace), self.context)?;
            // Only what the engine really overwrote: a name found free by
            // then was published as any copy and stays undoable.
            self.overwritten.extend(part.result.overwritten.iter().cloned());
            return Ok(part);
        };
        let context = self.context;
        let skip = request(ConflictPolicy::Skip);
        let engine = &mut self.engine;
        let expected = canonical_item(&item.uri);
        let (part, kept) = replace_through_recycle_bin(
            &existing,
            &path,
            context,
            || run_on_engine(engine, &skip, context),
            |part| part.result.done.contains(&expected),
        )?;
        if kept {
            self.kept.push(path);
        }
        Ok(part)
    }

    /// Removes the merged folders a move emptied, the deepest first; one
    /// that still holds an item stays.
    fn remove_emptied_folders(&mut self) {
        for uri in &self.scan.merged_folders {
            let folder = GioNode::new(uri);
            let empty = folder.children(None).is_ok_and(|children| children.is_empty());
            // A folder that cannot go stays; its items moved.
            if empty && self.context.protection.check(uri).is_ok() && folder.delete().is_ok() {
                self.removed_folders.push(uri.clone());
            }
        }
    }

    /// The outcome, with where the items are now and how to undo them:
    /// each selected item that arrived, and each merged folder.
    fn finish(mut self) -> TransferOutcome {
        let destination = GioNode::new(&self.scan.destination_folder);
        // The engine records the validated source URI. Borrow those
        // strings and keep the first destination for a repeated source.
        let mut landed = HashMap::with_capacity(self.landed.len());
        for item in &self.landed {
            landed.entry(item.source.as_str()).or_insert(&item.destination);
        }
        let merged = folder_keys(&self.scan.merged_folders);
        let mut removed = folder_keys(&self.removed_folders);
        if !removed.is_empty() {
            for uri in &self.total.result.done {
                removed.remove(uri);
            }
        }
        let mut created = Vec::new();
        for uri in &self.scan.selection {
            // Most selections are already canonical. Only parse misses,
            // including merged folders and raw GIO addresses.
            if let Some(&target) = landed.get(uri.as_str()) {
                created.push(target.clone());
                continue;
            }
            let key = canonical_item(uri);
            if let Some(&target) = landed.get(key.as_str()) {
                created.push(target.clone());
            } else if merged.contains(&key) {
                created.push(destination.child(&GioNode::new(uri).name()).uri());
            }
            // A cut paste must also consume each emptied top-level folder.
            if removed.remove(&key) {
                self.total.result.done.push(key);
            }
        }
        self.total.created = created;
        drop(landed);
        self.total.undo = self.undo_record();
        self.total
    }

    /// How Undo reverses the whole run: copies go to the Trash, moved
    /// items go back, then the replaced files come back from the Recycle
    /// Bin.
    fn undo_record(&self) -> Option<UndoRecord> {
        let step = match self.scan.mode {
            TransferMode::Copy => {
                let copies: Vec<String> = self
                    .landed
                    .iter()
                    .map(|landed| landed.destination.clone())
                    .filter(|copy| !self.overwritten.contains(copy))
                    .collect();
                (!copies.is_empty()).then_some(UndoRecord::Copy { copies })
            }
            TransferMode::Move => {
                let items: Vec<MovedItem> = self
                    .landed
                    .iter()
                    .map(|landed| MovedItem {
                        original_uri: landed.source.clone(),
                        moved_uri: landed.destination.clone(),
                    })
                    .collect();
                (!items.is_empty()).then_some(UndoRecord::Move { items })
            }
            TransferMode::Trash | TransferMode::Delete => None,
        };
        // Undo makes the removed folders again first, the deepest last, so
        // the items can go back into them.
        let remade = (!self.removed_folders.is_empty()).then(|| UndoRecord::EmptiedFolders {
            folders: self.removed_folders.iter().rev().cloned().collect(),
        });
        // The files Replace overwrote, in the order they arrived.
        let overwritten: Vec<String> = self
            .landed
            .iter()
            .map(|landed| landed.destination.clone())
            .filter(|uri| self.overwritten.contains(uri))
            .collect();
        if self.kept.is_empty() && remade.is_none() && overwritten.is_empty() {
            return step;
        }
        let steps: Vec<UndoRecord> = remade.into_iter().chain(step).collect();
        if steps.is_empty() && self.kept.is_empty() && overwritten.is_empty() {
            return None;
        }
        Some(UndoRecord::Replace {
            operation: if self.scan.mode == TransferMode::Move {
                super::undo::Operation::Move
            } else {
                super::undo::Operation::Copy
            },
            steps,
            replaced: self.kept.clone(),
            replaced_since: self.started,
            overwritten,
        })
    }
}

/// How many engine runs `scan` plans at most: each folder's items without
/// a conflict, each folder's copies into their own folder, and each
/// conflict.
fn planned_steps(scan: &ConflictScan) -> usize {
    let free = grouped(&scan.items, |item| item.kind == PlannedKind::Free);
    let own = grouped(&scan.items, |item| item.kind == PlannedKind::OwnFolderCopy);
    let chunks = |groups: &[(String, Vec<String>)]| {
        groups
            .iter()
            .map(|(_, uris)| uris.len().div_ceil(MAX_ITEMS))
            .sum::<usize>()
    };
    chunks(&free) + chunks(&own) + scan.conflicts.len()
}

/// How far a transfer is as a whole, across its steps (OPS-021). Each
/// step is a run of the engine, whose reports count from the step's
/// start, and whose own measure is only the step's. They are placed in
/// the whole: the bytes after what earlier steps wrote, the batch
/// fraction at the step's share of the items, and, for a transfer of
/// several steps, the size and the files of the whole, measured before
/// its first step, with the files done so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct JobProgress {
    /// What each planned item writes, by URI, once measured.
    planned: HashMap<String, TreeTotals>,
    /// What the whole transfer writes; `None` when it was not measured
    /// (one step, whose own measure is the transfer's) or holds no file.
    totals: Option<TreeTotals>,
    /// The planned items before the running step, and the step's own.
    items_before: u64,
    step_items: u64,
    /// The bytes the steps that ended wrote.
    bytes_before: u64,
    /// The files of the steps that ended and of the skipped conflicts.
    files_before: u64,
    /// What the running step was measured to write.
    step_planned: TreeTotals,
    /// The bytes the running step has written.
    step_bytes: u64,
    /// The files the running step has started.
    step_files: u64,
}

impl JobProgress {
    /// What every planned item of `scan` writes, measured as the engine's
    /// free-space check measures a run's items.
    ///
    /// # Errors
    ///
    /// Only [`OpsError::Cancelled`].
    fn measured(scan: &ConflictScan, cancel: &Cancellation) -> Result<Self, OpsError> {
        let mut job = Self::default();
        let mut filesystems: HashMap<&str, FilesystemInfo> = HashMap::new();
        let mut totals = TreeTotals::default();
        for item in &scan.items {
            // Only a move asks: it writes only between file systems.
            let destination = filesystems
                .entry(item.destination_folder.as_str())
                .or_insert_with(|| match scan.mode {
                    TransferMode::Move => GioNode::new(&item.destination_folder)
                        .filesystem(Some(cancel))
                        .unwrap_or_default(),
                    _ => FilesystemInfo::default(),
                });
            let written = written_totals(scan.mode, &GioNode::new(&item.uri), destination, cancel)?;
            totals = totals.plus(written);
            job.planned.insert(item.uri.clone(), written);
        }
        job.totals = Some(totals).filter(|totals| totals.files > 0);
        Ok(job)
    }

    /// The next step handles `items` planned items, `uris`, after
    /// `items_before` others.
    fn start_step(&mut self, items_before: u64, items: u64, uris: &[String]) {
        self.items_before = items_before;
        self.step_items = items;
        self.step_planned = uris
            .iter()
            .filter_map(|uri| self.planned.get(uri))
            .fold(TreeTotals::default(), |total, item| total.plus(*item));
        self.step_bytes = 0;
        self.step_files = 0;
    }

    /// The running step ended. Its files are done, and the whole is what
    /// it wrote rather than what it was measured to write: what an item
    /// skipped or failed left unwritten no longer comes, and what it wrote
    /// beyond the measure, a file that grew, came.
    fn end_step(&mut self) {
        let total = self.whole_bytes();
        self.bytes_before = self.bytes_before.saturating_add(self.step_bytes);
        self.files_before = self.files_before.saturating_add(self.step_planned.files);
        let unwritten = self.step_planned.bytes.saturating_sub(self.step_bytes);
        if let (Some(totals), Some(total)) = (self.totals.as_mut(), total) {
            totals.bytes = total;
        }
        self.lower_total(unwritten);
        self.step_planned = TreeTotals::default();
        self.step_bytes = 0;
        self.step_files = 0;
    }

    /// What the whole writes as far as is known now: the measure, and
    /// what the running step wrote beyond its own.
    fn whole_bytes(&self) -> Option<u64> {
        let beyond = self.step_bytes.saturating_sub(self.step_planned.bytes);
        self.totals.map(|totals| totals.bytes.saturating_add(beyond))
    }

    /// The user skipped the conflict `uri`: it writes nothing, and its
    /// files are done.
    fn skip(&mut self, uri: &str) {
        let planned = self.planned.get(uri).copied().unwrap_or_default();
        self.files_before = self.files_before.saturating_add(planned.files);
        self.lower_total(planned.bytes);
    }

    /// `bytes` of the whole will not be written, never below what was.
    fn lower_total(&mut self, bytes: u64) {
        let written = self.bytes_before;
        if let Some(totals) = self.totals.as_mut() {
            totals.bytes = totals.bytes.saturating_sub(bytes).max(written);
        }
    }

    /// Makes `report`, the running step's, the whole transfer's, which
    /// has `all_items` planned items in `several_steps` or one.
    fn place(&mut self, report: &mut Progress, several_steps: bool, all_items: u64) {
        if let Some(bytes) = report.bytes.as_mut() {
            self.step_bytes = bytes.batch_written;
            if bytes.file_started {
                self.step_files = self.step_files.saturating_add(1);
            }
            // The engine's own count of the step's files, once its
            // free-space check counted them, takes back a retried file's
            // first attempt: it is the one kept.
            if let Some(items) = report.items {
                self.step_files = items.done.saturating_add(1);
            }
            bytes.batch_written = self.bytes_before.saturating_add(self.step_bytes);
            if several_steps {
                bytes.batch_size = self.whole_bytes().map(|total| total.max(bytes.batch_written));
            }
        }
        // A step's fraction is its own: the transfer is done only when
        // its last step is, so a step's share of the items places it.
        if report.scope == ProgressScope::Batch {
            #[expect(
                clippy::cast_precision_loss,
                reason = "a progress bar needs far less precision than f64 keeps"
            )]
            let fraction = (self.items_before as f64
                + report.fraction.clamp(0.0, 1.0) * self.step_items as f64)
                / all_items as f64;
            report.fraction = fraction.min(1.0);
        }
        if several_steps {
            report.items = self
                .totals
                .zip(self.files_done(report))
                .map(|(totals, done)| ItemCount {
                    done: done.min(totals.files),
                    total: totals.files,
                });
        }
    }

    /// The files of the whole done when `report` comes, counted as the
    /// engine counts a run's: a byte report's file is not done yet, an
    /// item report's are, and the step's last item report ends all of
    /// its files. `None` for a report that counts nothing.
    fn files_done(&self, report: &Progress) -> Option<u64> {
        let in_step = match (report.bytes, report.items) {
            (Some(_), _) => self.step_files.saturating_sub(1),
            (None, Some(items)) if items.done >= items.total => self.step_planned.files,
            (None, Some(_)) => self.step_files,
            (None, None) => return None,
        };
        Some(
            self.files_before
                .saturating_add(in_step.min(self.step_planned.files)),
        )
    }
}

/// Match the URI spelling the engine records, including when a caller
/// supplied an address straight from GIO.
fn canonical_item(uri: &str) -> String {
    require_item_uri(uri).unwrap_or_else(|_| uri.to_owned())
}

/// Index folder membership once per pass over the selection.
fn folder_keys(folders: &[String]) -> HashSet<String> {
    folders.iter().map(|uri| canonical_item(uri)).collect()
}

/// The progress of the whole transfer, whichever thread holds it.
fn lock(job: &Mutex<JobProgress>) -> MutexGuard<'_, JobProgress> {
    job.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The items `keep` selects, grouped by the folder they go into.
fn grouped(items: &[PlannedItem], keep: impl Fn(&PlannedItem) -> bool) -> Vec<(String, Vec<String>)> {
    let mut groups = FolderGroups::default();
    for item in items.iter().filter(|item| keep(item)) {
        groups.add(item.destination_folder.clone(), item.uri.clone());
    }
    groups
        .into_groups()
        .into_iter()
        .map(|group| (group.folder_uri, group.uris))
        .collect()
}

/// Replace as the name-conflict answers do it where the desktop's Trash
/// works: the existing item goes to the Recycle Bin, then `place` puts
/// the incoming item at its free name. Should the incoming item not
/// arrive (`arrived` says), the replaced one comes back from the Recycle
/// Bin at once. The step's outcome, and true when the replaced item
/// stays in the Recycle Bin, whose local `path` Undo then restores.
///
/// Copy, move and Restore from the Recycle Bin all replace this way.
///
/// # Errors
///
/// The write protection refusing the existing item, or the Trash
/// request failing before anything changed.
pub(super) fn replace_through_recycle_bin(
    existing: &GioNode,
    path: &Path,
    context: &OperationContext,
    place: impl FnOnce() -> Result<TransferOutcome, OpsError>,
    arrived: impl FnOnce(&TransferOutcome) -> bool,
) -> Result<(TransferOutcome, bool), OpsError> {
    let existing_uri = existing.uri();
    context.protection.check(&existing_uri)?;
    let since = unix_seconds_now();
    let trashed = gio_transfer_engine(context, |_| {}).run(
        Operation::Trash,
        std::slice::from_ref(&existing_uri),
        &context.cancel,
    )?;
    if trashed.done.is_empty() {
        // The existing item could not go: nothing was replaced.
        let mut result = trashed;
        result.skipped.clear();
        let outcome = TransferOutcome {
            result,
            ..TransferOutcome::default()
        };
        return Ok((outcome, false));
    }
    let placed = place();
    if placed.as_ref().is_ok_and(arrived) {
        return placed.map(|part| (part, true));
    }
    // The incoming item did not take the name: the replaced item comes
    // back from the Recycle Bin, also when the user cancelled the copy,
    // so it runs with a cancellation of its own and the same write
    // protection.
    let mut part = placed.unwrap_or_else(|error| failed(&existing.display_name(), &error));
    let path = path.to_path_buf();
    let rollback = OperationContext::new(context.protection.clone());
    let restored = restore_trashed_since(std::slice::from_ref(&path), since, &rollback);
    if !restored.is_ok_and(|result| result.errors.is_empty()) {
        let message = crate::i18n::format_message(
            "{name}: The file it was to replace is in the Recycle Bin. Restore it from there.",
            &[("name", &existing.display_name())],
        );
        part.result.recovery.push(message.clone());
        part.result.errors.push(message);
    }
    Ok((part, false))
}

/// An outcome in which the item called `name` failed with `error`.
pub(super) fn failed(name: &str, error: &OpsError) -> TransferOutcome {
    let mut result = TransferResult::default();
    super::results::record_failure(&mut result, name, error);
    TransferOutcome {
        result,
        ..TransferOutcome::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::ByteProgress;

    /// A transfer measured to write `items`, each (URI, bytes, files).
    fn measured(items: &[(&str, u64, u64)]) -> JobProgress {
        let mut job = JobProgress::default();
        let mut totals = TreeTotals::default();
        for &(uri, bytes, files) in items {
            let item = TreeTotals { bytes, files };
            job.planned.insert(uri.to_owned(), item);
            totals = totals.plus(item);
        }
        job.totals = Some(totals);
        job
    }

    /// A step's report after it wrote `written` bytes of its own.
    fn written(written: u64) -> Progress {
        Progress {
            label: String::new(),
            fraction: 0.0,
            scope: ProgressScope::File,
            bytes: Some(ByteProgress {
                file_written: 0,
                file_size: 0,
                batch_written: written,
                batch_size: None,
                file_started: false,
                verifying: false,
                speed_limit_mib: 0,
            }),
            items: None,
            name: None,
        }
    }

    /// What a step leaves unwritten and a skipped conflict no longer come:
    /// their files count as done and their bytes leave the whole, so the
    /// bytes and the time remaining are what is still to be written.
    ///
    /// parity: OPS-021
    #[test]
    fn skipped_and_unwritten_items_leave_the_whole() {
        let mut job = measured(&[("a", 10, 1), ("b", 20, 1), ("c", 30, 2)]);
        let free = ["a".to_owned(), "b".to_owned()];
        job.start_step(0, 2, &free);
        let mut report = written(10);

        job.place(&mut report, true, 3);
        let bytes = report.bytes.unwrap();
        assert_eq!((bytes.batch_written, bytes.batch_size), (10, Some(60)));
        // "b" failed: its 20 bytes never come.
        job.end_step();
        assert_eq!(job.totals, Some(TreeTotals { bytes: 40, files: 4 }));
        job.skip("c");

        let mut report = written(0);
        job.place(&mut report, true, 3);
        let bytes = report.bytes.unwrap();
        assert_eq!((bytes.batch_written, bytes.batch_size), (10, Some(10)));
        assert_eq!(report.items, Some(ItemCount { done: 4, total: 4 }));
    }

    /// An item that writes more than it was measured to, a file that grew
    /// before its copy began, raises the whole, so the bar never reads
    /// full while a later step still copies.
    ///
    /// parity: OPS-021
    #[test]
    fn an_item_that_writes_more_than_measured_raises_the_whole() {
        let mut job = measured(&[("a", 10, 1), ("b", 10, 1)]);
        job.start_step(0, 1, &["a".to_owned()]);
        let mut report = written(25);

        job.place(&mut report, true, 2);
        let bytes = report.bytes.unwrap();
        assert_eq!((bytes.batch_written, bytes.batch_size), (25, Some(35)));
        job.end_step();
        job.start_step(1, 1, &["b".to_owned()]);
        let mut report = written(5);
        job.place(&mut report, true, 2);

        let bytes = report.bytes.unwrap();
        assert_eq!((bytes.batch_written, bytes.batch_size), (30, Some(35)));
    }
}
