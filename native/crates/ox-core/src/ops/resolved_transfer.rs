// SPDX-License-Identifier: AGPL-3.0-only
//! A copy or move whose name conflicts the user answered, as Windows
//! Explorer carries them out (OPS-026, OPS-028).
//!
//! The plan comes from [`scan_name_conflicts`]: each item goes into its
//! folder, the destination or a folder merged into one there. Every step
//! runs on the transfer engine with all of its safety rules:
//!
//! - Items without a conflict go in with Skip, so a name taken after the
//!   check is still never overwritten (OPS-027): it is asked about with
//!   the other conflicts instead ([`FreeItemsDone::plan`]); a copy into
//!   the item's own folder becomes `name - Copy` (Keep both).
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
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::conflicts::{ConflictScan, NameConflict, PlannedItem, PlannedKind, PlannedPlace};
use super::context::{on_worker, OperationContext, ReplacedFiles};
use super::error::OpsError;
use super::folder_groups::FolderGroups;
use super::place::{folders_around, place_key, Places};
use super::progress::throttled;
use super::recycle_bin::{
    just_trashed_from, put_back_just_trashed, restore_found, restore_trashed_since, trashed_from, TrashedItem,
};
use super::results::{merge_results, ItemQuestions};
use super::run_transfer::{
    gio_transfer_engine, gio_transfer_engine_reporting_all, run_named_on_engine, run_on_engine,
    unix_seconds_now, TransferOutcome, TransferRequest,
};
use super::undo::{ExpectedItem, MovedItem, UndoRecord};
use crate::gio_node::GioNode;
use crate::location::{kept_both_name, require_item_uri, ItemKind};
use crate::mounted_shares::MountPoints;
use crate::transfer::{
    refuse_mounts_in_move, refuse_unmovable_mounts, Blocked, Emptied, FileNumber, ListedFiles, SourceChange,
    Unreadable,
};
use crate::transfer::{
    written_totals, AskedAbout, Cancellation, ConflictPolicy, FilesystemInfo, ItemCount, ItemMark, Landed,
    Node, NodeKind, Operation, Progress, ProgressScope, TransferEngine, TransferMode, TransferResult,
    TrashedFiles, TreeTotals, MAX_ITEMS,
};

/// How often the items whose names were taken since the check are checked
/// and tried again before the user is asked about each that is left.
const NAME_ROUNDS: usize = 3;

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreeItemsDone {
    /// The plan as it is now.
    plan: Arc<ConflictScan>,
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
    /// Whether an item may meet one this transfer put there.
    meets_own: bool,
    /// How far the whole transfer is, which the answered items go on
    /// from.
    job: JobProgress,
}

impl FreeItemsDone {
    /// Nothing done yet of `plan`.
    fn nothing(plan: Arc<ConflictScan>) -> Self {
        Self {
            plan,
            total: TransferOutcome::default(),
            landed: Vec::new(),
            started: unix_seconds_now(),
            before: 0,
            removed_folders: Vec::new(),
            meets_own: false,
            job: JobProgress::default(),
        }
    }

    /// The plan to ask about and to go on with: the one the items were
    /// taken from, where an item whose name was taken by the time its turn
    /// came, by another program or by an item of this very transfer on a
    /// drive that folds case, is a conflict like the others (OPS-027).
    pub fn plan(&self) -> Arc<ConflictScan> {
        Arc::clone(&self.plan)
    }

    /// True when the user cancelled while they were copied or moved.
    pub fn cancelled(&self) -> bool {
        self.total.result.cancelled
    }

    /// The outcome of the transfer stopped before the conflicts were
    /// answered: only these items count, and it reads as cancelled, so
    /// nothing is reported but what needs the user.
    pub fn into_outcome(mut self, context: &OperationContext) -> TransferOutcome {
        self.total.result.cancelled = true;
        let mut run = Run::new(self, &[], context, |_| {});
        if run.scan.mode == TransferMode::Move {
            run.remove_emptied_folders();
        }
        run.finish()
    }
}

/// Runs `scan` with `answers`, one per conflict in order, sending
/// throttled progress to `progress` on the worker thread: the items
/// without a conflict first ([`run_free_items`]), then the answered ones
/// ([`run_answered_items`]). The outcome adds up every step, and its Undo
/// reverses the whole paste as one step. A name taken since the check has
/// no answer here: its item is left alone and listed as skipped.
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
    let scan = Arc::new(scan.clone());
    let answers = answers.to_vec();
    let context = context.clone();
    on_worker(move || {
        preflight(&scan, &context)?;
        let mut run = Run::new(FreeItemsDone::nothing(scan), &answers, &context, progress);
        run.measure()?;
        let ran = run
            .free_items(None)
            .and_then(|cancelled| if cancelled { Ok(()) } else { run.answered_items() });
        run.finish_after(ran)
    })
    .await
}

/// Copies or moves the items of `scan` without a conflict, before the
/// user answers about the others, sending throttled progress to
/// `progress` on the worker thread. One whose name was taken since the
/// check is never skipped unsaid: it joins the conflicts of the plan the
/// answer holds ([`FreeItemsDone::plan`]).
///
/// # Errors
///
/// As [`run_resolved_transfer`].
pub async fn run_free_items(
    scan: &ConflictScan,
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<FreeItemsDone, OpsError> {
    let scan = Arc::new(scan.clone());
    let context = context.clone();
    on_worker(move || {
        preflight(&scan, &context)?;
        let mut run = Run::new(FreeItemsDone::nothing(scan), &[], &context, progress);
        run.measure()?;
        let ran = run.free_items_until_settled();
        run.record_late_error(ran)?;
        Ok(run.into_free_items_done())
    })
    .await
}

/// Goes on with the transfer whose items without a conflict are `done`:
/// the conflicts of its plan ([`FreeItemsDone::plan`]) as `answers` says,
/// one per conflict in order.
///
/// # Errors
///
/// As [`run_resolved_transfer`].
pub async fn run_answered_items(
    answers: &[Resolution],
    done: FreeItemsDone,
    context: &OperationContext,
    progress: impl FnMut(Progress) + Send + 'static,
) -> Result<TransferOutcome, OpsError> {
    check_answers(&done.plan, answers)?;
    let answers = answers.to_vec();
    let context = context.clone();
    on_worker(move || {
        let mut run = Run::new(done, &answers, &context, progress);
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
    // XFER-015: and one that is a drive or share would be emptied for
    // everybody who uses it. A mount further inside moves or is refused
    // with the item it is in.
    if scan.mode == TransferMode::Move {
        for uri in &scan.merged_folders {
            let folder = GioNode::new(uri);
            if folder
                .path()
                .is_some_and(|path| folder.mounted_inside() == Some(path))
            {
                refuse_mounts_in_move(&folder, NodeKind::Directory)?;
            }
        }
    }
    let destination = GioNode::new(&scan.destination_folder);
    let merged_folders = folder_keys(&scan.merged_folders);
    let sources: Vec<GioNode> = scan.selection.iter().map(|uri| GioNode::new(uri)).collect();
    let listed = if context.protection.is_restricted() {
        ListedFiles::of(sources.iter().map(|source| source as &dyn Node), &context.cancel)
    } else {
        ListedFiles::default()
    };
    let mounts = MountPoints::read();
    for (uri, source) in scan.selection.iter().zip(&sources) {
        let target = destination.child(&source.name());
        let merged = !merged_folders.is_empty() && merged_folders.contains(&canonical_item(uri));
        // Refused once its turn comes, from the mount table alone: a share
        // in it that does not answer is not walked first.
        let is_refused = match scan.mode {
            TransferMode::Move => refuse_unmovable_mounts(&mounts, source, &destination).is_err(),
            _ => source.walks_by_path().is_some_and(|path| mounts.is_silent(&path)),
        };
        if is_refused && !merged {
            continue;
        }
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
    // XFER-015: a merge moves what is in these folders item by item, so one
    // that is a link would lose what it leads to.
    if scan.mode == TransferMode::Move {
        for uri in &scan.merged_folders {
            context.refuse_linked_folders(&GioNode::new(uri), Blocked::Move, Emptied::TopFolder)?;
        }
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
    scan: Arc<ConflictScan>,
    answers: &'a [Resolution],
    context: &'a OperationContext,
    engine: TransferEngine,
    /// When the run started, in seconds since the Unix epoch.
    started: u64,
    /// The outcome so far.
    total: TransferOutcome,
    /// Every item that landed, from every step. One that is not local has
    /// its mark only once another item may meet it, as reading it asks the
    /// server.
    landed: Vec<Landed>,
    /// The items without a conflict whose names were taken by their turn,
    /// each with that name, which may be one made storable there.
    name_taken: HashMap<PlannedPlace, OsString>,
    /// The replaced files now in the Recycle Bin.
    kept: Vec<Kept>,
    /// Whether an item may meet one this transfer put there: two items of
    /// one name from different folders.
    meets_own: bool,
    /// Where each item landed, by its index in `landed`, once an item may
    /// meet it, and how many of them are in it.
    places: Places<usize>,
    placed: usize,
    /// Whether an item was to replace one this transfer put there, whatever
    /// came of it: Undo then checks every item before it moves it.
    met_own: bool,
    /// The items of `landed` a later one replaced.
    superseded: HashSet<usize>,
    /// The items of `landed` Undo leaves out: nothing can put them back, for
    /// a copy nothing needs to, or it is not certain what is there now.
    dropped: HashSet<usize>,
    /// Where the items were that this transfer moved and then overwrote.
    lost: Vec<String>,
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
    /// A run with `answers` that goes on from `earlier`, for the plan it
    /// holds.
    fn new(
        earlier: FreeItemsDone,
        answers: &'a [Resolution],
        context: &'a OperationContext,
        progress: impl FnMut(Progress) + Send + 'static,
    ) -> Self {
        let scan = earlier.plan;
        let mode = scan.mode;
        let mut existing = HashSet::new();
        let meets_own = earlier.meets_own
            || scan
                .conflicts
                .iter()
                .any(|conflict| !existing.insert(place_key(&conflict.existing_uri)));
        drop(existing);
        let mut job = earlier.job;
        job.follow(&scan);
        let job = Arc::new(Mutex::new(job));
        let step_job = Arc::clone(&job);
        // Every report is counted, a file's first one too, before the
        // throttle leaves some out.
        let mut deliver = throttled(progress);
        let engine = gio_transfer_engine_reporting_all(context, move |mut report: Progress| {
            lock(&step_job).place(&mut report);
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
            name_taken: HashMap::new(),
            kept: Vec::new(),
            meets_own,
            places: Places::default(),
            placed: 0,
            met_own: false,
            superseded: HashSet::new(),
            dropped: HashSet::new(),
            lost: Vec::new(),
            overwritten: HashSet::new(),
            job,
            before: earlier.before,
            removed_folders: earlier.removed_folders,
            questions: ItemQuestions::new(context, mode),
        }
    }

    /// Measures what the whole transfer writes before its first step,
    /// when it has several.
    ///
    /// # Errors
    ///
    /// Only [`OpsError::Cancelled`].
    fn measure(&mut self) -> Result<(), OpsError> {
        if planned_steps(&self.scan) > 1 {
            let measured = JobProgress::measured(&self.scan, &self.context.cancel)?;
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
            plan: self.scan,
            total: self.total,
            landed: self.landed,
            started: self.started,
            before: self.before,
            removed_folders: self.removed_folders,
            meets_own: self.meets_own,
            job,
        }
    }

    /// [`Self::free_items`], then those a name taken since the check
    /// leaves without a conflict of their own: a folder that is there now
    /// merges as it would have, and the items inside it follow here. What
    /// is left to ask about is in the plan.
    fn free_items_until_settled(&mut self) -> Result<(), OpsError> {
        let mut cancelled = self.free_items(None)?;
        for round in 1..=NAME_ROUNDS {
            let taken = std::mem::take(&mut self.name_taken);
            if cancelled || taken.is_empty() {
                break;
            }
            let pending = self.plan_again(&taken, round == NAME_ROUNDS)?;
            cancelled = self.free_items(Some(&pending))?;
        }
        Ok(())
    }

    /// Plans the items `taken` again, whose names were taken since the
    /// check; the last time (`ask`), all of them as conflicts. Returns the
    /// new items that go in without a question.
    fn plan_again(
        &mut self,
        taken: &HashMap<PlannedPlace, OsString>,
        ask: bool,
    ) -> Result<HashSet<PlannedPlace>, OpsError> {
        let taken: HashMap<PlannedPlace, OsString> = self
            .scan
            .items
            .iter()
            .filter(|item| item.kind == PlannedKind::Free)
            .filter_map(|item| {
                let place = (canonical_item(&item.uri), item.destination_folder.clone());
                Some((item.place(), taken.get(&place)?.clone()))
            })
            .collect();
        let known: HashSet<PlannedPlace> = self.scan.items.iter().map(PlannedItem::place).collect();
        let cancel = &self.context.cancel;
        let next = match self.scan.with_names_taken(&taken, ask, cancel) {
            Ok(next) => next,
            Err(OpsError::Cancelled) => return Err(OpsError::Cancelled),
            // A folder that cannot be looked into to merge it: asked about
            // as a whole.
            Err(_) => self.scan.with_names_taken(&taken, true, cancel)?,
        };
        let is_again = |item: &&PlannedItem| {
            let place = item.place();
            taken.contains_key(&place) || !known.contains(&place)
        };
        let again: Vec<&PlannedItem> = next.items.iter().filter(is_again).collect();
        let measured = JobProgress::measured_items(next.mode, &again, &self.context.cancel)?;
        let pending = again
            .iter()
            .filter(|item| item.kind == PlannedKind::Free)
            .map(|item| item.place())
            .collect();
        // They have not ended: neither counted as handled nor as skipped.
        self.before = self
            .before
            .saturating_sub(u64::try_from(taken.len()).unwrap_or(u64::MAX));
        let ended_early: HashSet<String> = taken.keys().map(|(uri, _)| canonical_item(uri)).collect();
        self.total.result.skipped.retain(|uri| !ended_early.contains(uri));
        let mut job = lock(&self.job);
        let taken: Vec<&String> = taken.keys().map(|(uri, _)| uri).collect();
        let again: Vec<&String> = again.iter().map(|item| &item.uri).collect();
        job.take_back(&taken, &again, measured);
        job.follow(&next);
        drop(job);
        self.scan = Arc::new(next);
        // Once only: a mark missing by now is one that could not be read.
        if !std::mem::replace(&mut self.meets_own, true) {
            self.landed.iter_mut().for_each(note_mark);
        }
        Ok(pending)
    }

    /// The items without a conflict, and copies into their own folder,
    /// `only` those when given; true when the user cancelled.
    fn free_items(&mut self, only: Option<&HashSet<PlannedPlace>>) -> Result<bool, OpsError> {
        let scan = Arc::clone(&self.scan);
        let groups = [
            (PlannedKind::Free, ConflictPolicy::Skip),
            (PlannedKind::OwnFolderCopy, ConflictPolicy::KeepBoth),
        ];
        for (kind, policy) in groups {
            let runs = |item: &PlannedItem| {
                item.kind == kind && only.is_none_or(|only| only.contains(&item.place()))
            };
            for (folder, uris) in grouped(&scan.items, |item| runs(item) && item.name.is_none()) {
                for chunk in uris.chunks(MAX_ITEMS) {
                    let request = TransferRequest {
                        mode: scan.mode,
                        uris: chunk.to_vec(),
                        destination_folder: Some(folder.clone()),
                        policy,
                    };
                    let ran = |run: &mut Self| run_on_engine(&mut run.engine, &request, run.context);
                    if self.free_step(chunk, &folder, ran)? {
                        return Ok(true);
                    }
                }
            }
            for item in scan.items.iter().filter(|item| runs(item) && item.name.is_some()) {
                let ran = |run: &mut Self| run_item(&mut run.engine, scan.mode, item, policy, run.context);
                if self.free_step(std::slice::from_ref(&item.uri), &item.destination_folder, ran)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// [`Self::step`] for items without a conflict going into `folder`:
    /// those whose names were taken are kept, to be planned again.
    fn free_step(
        &mut self,
        uris: &[String],
        folder: &str,
        run: impl FnOnce(&mut Self) -> Result<TransferOutcome, OpsError>,
    ) -> Result<bool, OpsError> {
        let cancelled = self.step(uris, run)?;
        for taken in std::mem::take(&mut self.total.result.name_taken) {
            self.name_taken
                .insert((taken.source, folder.to_owned()), taken.name);
        }
        Ok(cancelled)
    }

    /// The answered conflicts, the safe answers first, then, for a move,
    /// the merged folders it emptied.
    fn answered_items(&mut self) -> Result<(), OpsError> {
        let scan = Arc::clone(&self.scan);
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
    fn add(&mut self, mut part: TransferOutcome) -> bool {
        for landed in &part.result.landed {
            let mut landed = landed.clone();
            if self.meets_own {
                note_mark(&mut landed);
            }
            self.landed.push(landed);
        }
        let total = &mut self.total.result;
        // Each presented message accounts for one error, even when names
        // repeat. Only revisit earlier steps if they left errors unseen
        // (the free items may have run without a question).
        if total.errors.len() == total.presented.len() {
            if part.result.errors.len() != part.result.presented.len() {
                self.questions.tell_unseen(&mut part.result);
            }
            merge_results(total, part.result);
        } else {
            merge_results(total, part.result);
            self.questions.tell_unseen(total);
        }
        total.cancelled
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
        // Numbered as it is called there: a name made storable stays so.
        let own = item.name.clone().unwrap_or_else(|| source.name());
        let Some(name) = own.to_str().map(str::to_owned) else {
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
            return run_named_on_engine(
                &mut self.engine,
                self.scan.mode,
                &item.destination_folder,
                &item.uri,
                (OsStr::new(&candidate), None),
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
    /// the replaced file goes to the Recycle Bin first where there is one,
    /// unless the user chose to overwrite it as Windows does.
    fn replace(&mut self, item: &PlannedItem, conflict: &NameConflict) -> Result<TransferOutcome, OpsError> {
        let own = self.own_landing(&conflict.existing_uri);
        let mode = self.scan.mode;
        let existing = GioNode::new(&conflict.existing_uri);
        let before = own.as_ref().and_then(|_| ItemMark::of(&existing));
        let path = match self.replacement(item, conflict, &existing) {
            Replacement::Recycles(path) => path,
            Replacement::Overwrites => {
                let policy = ConflictPolicy::Replace;
                // This transfer's own item is known by its mark instead.
                if own.is_none() {
                    let shown = conflict.existing;
                    self.engine
                        .replace_only(AskedAbout::file(shown.size, shown.modified_exactly));
                }
                let ran = run_item(&mut self.engine, mode, item, policy, self.context);
                self.engine.replace_only(AskedAbout::default());
                if let Ok(part) = &ran {
                    self.note_overwritten(own.as_ref(), &part.result);
                }
                self.settle_own(own.as_ref(), before.as_ref(), &existing, &ran);
                return ran;
            }
            Replacement::NeedsFreeName => {
                let ran = run_where_free(&mut self.engine, mode, item, &existing, self.context);
                self.settle_own(own.as_ref(), before.as_ref(), &existing, &ran);
                return ran;
            }
        };
        let context = self.context;
        let expected = canonical_item(&item.uri);
        // What went there from this place before tells this one apart.
        let started = self.started;
        let there = own.as_ref().and_then(|_| {
            let recycled = self.recycled_from(&path);
            trashed_from(&path, started, recycled, &context.cancel).ok()
        });
        let engine = &mut self.engine;
        let ran = replace_through_recycle_bin(
            &existing,
            &path,
            there.as_ref().map(|there| (there, started)),
            context,
            || run_where_free(engine, mode, item, &existing, context),
            // Also a move whose original could not be removed: its copy has
            // the name.
            |part| part.result.landed.iter().any(|item| item.source == expected),
        );
        let (part, replaced) = match ran {
            Ok((part, replaced)) => (Ok(part), replaced),
            Err(error) => (Err(error), Replaced::Not),
        };
        match (replaced, own) {
            // Also when neither item is at the place now: Undo brings this
            // transfer's own back from the Recycle Bin.
            (Replaced::ByIncoming(_) | Replaced::ByNone, Some(own)) => {
                self.keep_replaced(&own, path, there.as_ref());
            }
            (Replaced::ByIncoming(file), None) => self.kept.push(Kept {
                path,
                file,
                trashed: None,
                landed_before: self.landed.len(),
            }),
            // The user was told where it is; there is nothing to undo.
            (Replaced::ByNone, None) => {}
            (Replaced::Not, own) => self.settle_own(own.as_ref(), before.as_ref(), &existing, &part),
        }
        part
    }

    /// How `existing` makes room for `item`. With replaced files going to
    /// the Recycle Bin, one is overwritten only where there is none, as on
    /// a share (XFER-014), never because a look at it failed or it is not
    /// what the plan found.
    fn replacement(&self, item: &PlannedItem, conflict: &NameConflict, existing: &GioNode) -> Replacement {
        if self.context.replaced_files != ReplacedFiles::RecycleBin {
            return Replacement::Overwrites;
        }
        let cancel = Some(&self.context.cancel);
        // Both are asked again: an incoming item missing during the scan
        // has unknown facts, and may be back as a folder (XFER-009).
        let is_folder = |node: &GioNode| node.info(cancel).map(|info| info.kind == NodeKind::Directory);
        let (Ok(incoming), Ok(there)) = (is_folder(&GioNode::new(&item.uri)), is_folder(existing)) else {
            return Replacement::NeedsFreeName;
        };
        if incoming || there || conflict.incoming.is_folder || conflict.existing.is_folder {
            // The engine never puts a file in a folder's place, nor the
            // other way round, and says so; two folders it would merge,
            // overwriting the files they share.
            return if incoming == there {
                Replacement::NeedsFreeName
            } else {
                Replacement::Overwrites
            };
        }
        match (existing.path(), existing.can_trash(cancel)) {
            (Some(path), Ok(true)) => Replacement::Recycles(path),
            (_, Ok(false)) | (None, Ok(true)) => Replacement::Overwrites,
            (_, Err(_)) => Replacement::NeedsFreeName,
        }
    }

    /// The item at `uri` when this transfer put it there, by itself or in
    /// a folder.
    fn own_landing(&mut self, uri: &str) -> Option<OwnLanding> {
        if !self.meets_own {
            return None;
        }
        for (index, landed) in self.landed.iter().enumerate().skip(self.placed) {
            self.places.add(&landed.destination, index);
        }
        self.placed = self.landed.len();
        let uri = canonical_item(uri);
        // One replaced since is there no longer.
        let is_there = |index: &usize| !self.superseded.contains(index);
        for place in std::iter::once(uri.as_str()).chain(folders_around(&uri)) {
            if let Some(&index) = self.places.find(place, is_there) {
                self.met_own = true;
                // Another program may have put its own item there since, or
                // it is not certain that none did.
                if self.landed[index]
                    .mark
                    .as_ref()
                    .is_none_or(|mark| !mark.is_at(&GioNode::new(place)))
                {
                    return None;
                }
                let rest = &uri[place.len()..];
                return Some(OwnLanding {
                    index,
                    is_whole: rest.is_empty(),
                    original_uri: format!("{}{rest}", self.landed[index].source),
                });
            }
        }
        None
    }

    /// Notes the file a Replace overwrote, given its `result`: this
    /// transfer's `own`, or one that was there before.
    fn note_overwritten(&mut self, own: Option<&OwnLanding>, result: &TransferResult) {
        // Only what the engine really overwrote: a name found free by
        // then was published as any copy and stays undoable.
        if result.overwritten.is_empty() {
            return;
        }
        // `own` may itself have overwritten a file that was there before: the
        // place is marked for the last item too, which may spell it otherwise.
        let is_marked = own
            .is_none_or(|own| own.is_whole && self.overwritten.contains(&self.landed[own.index].destination));
        if is_marked {
            self.overwritten.extend(result.overwritten.iter().cloned());
        }
        if let Some(own) = own {
            self.forget_replaced(own);
        }
    }

    /// What Undo is to do with this transfer's `own` item at `existing`,
    /// marked `before`, after a Replace of it that `ran` and did not send it
    /// to the Recycle Bin. It goes back only while it is certainly still
    /// there; less Undo is better than a wrong one.
    fn settle_own(
        &mut self,
        own: Option<&OwnLanding>,
        before: Option<&ItemMark>,
        existing: &GioNode,
        ran: &Result<TransferOutcome, OpsError>,
    ) {
        let Some(own) = own else {
            return;
        };
        let result = ran.as_ref().ok().map(|part| &part.result);
        let is_replaced = result.is_some_and(|result| !result.overwritten.is_empty());
        // What is there, and under which name the replaced file is, is for
        // the user to look at: the message says where.
        if result.is_some_and(|result| !result.recovery.is_empty()) {
            if !is_replaced {
                self.forget_replaced(own);
            }
            self.leave_alone(&existing.uri());
            return;
        }
        let has_landed = result.is_some_and(|result| !result.landed.is_empty());
        let is_there = || before.is_some_and(|before| before.is_at(existing));
        if !is_replaced && own.is_whole && (has_landed || !is_there()) {
            self.superseded.insert(own.index);
            self.dropped.insert(own.index);
        }
    }

    /// Undo leaves what this transfer put at `uri`, and every folder of its
    /// around it, where it is.
    fn leave_alone(&mut self, uri: &str) {
        let uri = canonical_item(uri);
        for place in std::iter::once(uri.as_str()).chain(folders_around(&uri)) {
            while let Some(&index) = self.places.find(place, |index| !self.dropped.contains(index)) {
                self.dropped.insert(index);
            }
        }
    }

    /// The transfer overwrote its own item `own`. A moved one is gone; a
    /// copied one still has its original.
    fn forget_replaced(&mut self, own: &OwnLanding) {
        if own.is_whole {
            self.superseded.insert(own.index);
            self.dropped.insert(own.index);
        }
        if self.scan.mode == TransferMode::Move {
            self.lost.push(own.original_uri.clone());
        }
    }

    /// The transfer's own item `own` went to the Recycle Bin from `path`,
    /// where those of `there` had gone from the same place before.
    fn keep_replaced(
        &mut self,
        own: &OwnLanding,
        path: PathBuf,
        there: Option<&HashMap<String, TrashedItem>>,
    ) {
        self.tell_kept_apart(&path, there);
        let trashed = there
            .and_then(|there| just_trashed_from(&path, self.started, there))
            .and_then(TrashedItem::kept);
        // The copy of a file that is still in its place is not needed.
        if self.scan.mode == TransferMode::Copy || trashed.is_none() {
            self.forget_replaced(own);
            return;
        }
        if own.is_whole {
            self.superseded.insert(own.index);
        }
        self.kept.push(Kept {
            path,
            file: TrashedFiles::default(),
            trashed,
            landed_before: self.landed.len(),
        });
    }

    /// How many items this transfer moved to the Recycle Bin from `path`.
    fn recycled_from(&self, path: &Path) -> usize {
        self.kept.iter().filter(|kept| kept.path == path).count()
    }

    /// Finds out which of `there` is the item this transfer replaced at
    /// `path` before, now that it is no longer the only one from there.
    fn tell_kept_apart(&mut self, path: &Path, there: Option<&HashMap<String, TrashedItem>>) {
        let known: HashSet<&String> = self
            .kept
            .iter()
            .filter_map(|kept| kept.trashed.as_ref())
            .map(|item| &item.uri)
            .collect();
        let mut others = there
            .into_iter()
            .flat_map(HashMap::values)
            .filter(|item| !known.contains(&item.uri));
        let only = others.next().filter(|_| others.next().is_none());
        let only = only.cloned().and_then(TrashedItem::kept);
        let is_untold = |kept: &Kept| kept.trashed.is_none() && kept.path == path;
        let Some(index) = self.kept.iter().position(is_untold) else {
            return;
        };
        if only.is_some() {
            self.kept[index].trashed = only;
        } else {
            self.kept.remove(index);
            self.lost.push(crate::location::file_uri(path));
        }
    }

    /// Removes the merged folders a move emptied, the deepest first; one
    /// that still holds an item stays.
    fn remove_emptied_folders(&mut self) {
        let scan = Arc::clone(&self.scan);
        for uri in &scan.merged_folders {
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
        for (index, item) in self.landed.iter().enumerate() {
            if self.superseded.contains(&index) {
                continue;
            }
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
                let mut renamed = self.scan.renamed_folders.iter();
                let renamed = renamed.find(|(folder, _)| canonical_item(folder) == key);
                created.push(match renamed {
                    Some((_, there)) => there.clone(),
                    None => destination.child(&GioNode::new(uri).name()).uri(),
                });
            }
            // A cut paste must also consume each emptied top-level folder.
            if removed.remove(&key) {
                self.total.result.done.push(key);
            }
        }
        drop(landed);
        if self.meets_own {
            // Folders of one name are one folder now.
            let mut seen = HashSet::new();
            created.retain(|uri| seen.insert(uri.clone()));
        }
        self.total.created = created;
        self.total.undo = self.undo_record();
        self.total
    }

    /// The items that landed, as Undo is to find them.
    fn expected_items(&self) -> Vec<ExpectedItem> {
        let is_move = self.scan.mode == TransferMode::Move;
        self.landed
            .iter()
            .map(|landed| ExpectedItem {
                original_uri: is_move.then(|| landed.source.clone()),
                uri: landed.destination.clone(),
                mark: landed.mark.clone(),
            })
            .collect()
    }

    /// The items that landed and Undo takes back.
    fn undone_landings(&self) -> impl Iterator<Item = &Landed> {
        self.landed
            .iter()
            .enumerate()
            .filter(|(index, _)| !self.dropped.contains(index))
            .map(|(_, landed)| landed)
    }

    /// What takes the copies away, and then brings back what they replaced
    /// where that needs its own address.
    fn copy_steps(&self) -> Vec<UndoRecord> {
        let mut copies: Vec<String> = self
            .undone_landings()
            .map(|landed| landed.destination.clone())
            .filter(|copy| !self.overwritten.contains(copy))
            .collect();
        if self.meets_own {
            // One inside a copied folder goes with it.
            let mut places = Places::default();
            for copy in &copies {
                places.add(copy, ());
            }
            copies
                .retain(|copy| !folders_around(copy).any(|folder| places.find(folder, |()| true).is_some()));
        }
        let mut steps = Vec::new();
        if !copies.is_empty() {
            steps.push(UndoRecord::Copy { copies });
        }
        let items: Vec<TrashedItem> = self.kept.iter().rev().filter_map(Kept::place).collect();
        if !items.is_empty() {
            steps.push(UndoRecord::Recycled { items });
        }
        steps
    }

    /// What moves the items back. Where items of this move met each other,
    /// each step goes back over the last one done: an item leaves a place
    /// before the one it replaced there comes back to it, and leaves a
    /// folder before that folder goes.
    fn move_steps(&self) -> Vec<UndoRecord> {
        let moved = |landed: &Landed| MovedItem {
            original_uri: landed.source.clone(),
            moved_uri: landed.destination.clone(),
        };
        if !self.meets_own {
            let items: Vec<MovedItem> = self.undone_landings().map(moved).collect();
            return (!items.is_empty())
                .then_some(UndoRecord::Move { items })
                .into_iter()
                .collect();
        }
        let mut steps = Vec::new();
        let mut items = Vec::new();
        // The keys of `items` and every folder around them: two places
        // that share one only make a step more.
        let mut around: HashSet<String> = HashSet::new();
        let mut kept = self.kept.iter().rev().peekable();
        for count in (0..=self.landed.len()).rev() {
            while let Some(kept) = kept.next_if(|kept| kept.landed_before == count) {
                let Some(place) = kept.place() else {
                    continue;
                };
                if !items.is_empty() {
                    around.clear();
                    steps.push(UndoRecord::Move {
                        items: std::mem::take(&mut items),
                    });
                }
                steps.push(UndoRecord::Recycled { items: vec![place] });
            }
            let Some(index) = count.checked_sub(1).filter(|index| !self.dropped.contains(index)) else {
                continue;
            };
            let landed = &self.landed[index];
            let place = place_key(&landed.destination);
            if around.contains(&place) {
                around.clear();
                steps.push(UndoRecord::Move {
                    items: std::mem::take(&mut items),
                });
            }
            around.extend(folders_around(&landed.destination).map(place_key));
            around.insert(place);
            items.push(moved(landed));
        }
        if !items.is_empty() {
            steps.push(UndoRecord::Move { items });
        }
        steps
    }

    /// How Undo reverses the whole run: copies go to the Trash, moved
    /// items go back, then the replaced files come back from the Recycle
    /// Bin.
    fn undo_record(&self) -> Option<UndoRecord> {
        let mut steps = match self.scan.mode {
            TransferMode::Copy => self.copy_steps(),
            TransferMode::Move => self.move_steps(),
            TransferMode::Trash | TransferMode::Delete => Vec::new(),
        };
        // Items of this run replaced or joined each other, or were to.
        if !steps.is_empty() && (steps.len() > 1 || self.met_own || !self.superseded.is_empty()) {
            let items = self.expected_items();
            steps.insert(0, UndoRecord::Expects { items });
        }
        // Undo makes the removed folders again first, the deepest last, so
        // the items can go back into them.
        let remade = (!self.removed_folders.is_empty()).then(|| UndoRecord::EmptiedFolders {
            folders: self.removed_folders.iter().rev().cloned().collect(),
        });
        // The files Replace overwrote, in the order they arrived.
        let overwritten: Vec<String> = self
            .undone_landings()
            .map(|landed| landed.destination.clone())
            .filter(|uri| self.overwritten.contains(uri))
            .chain(self.lost.iter().cloned())
            .collect();
        let replaced: Vec<PathBuf> = self
            .kept
            .iter()
            .filter(|kept| kept.trashed.is_none())
            .map(|kept| kept.path.clone())
            .collect();
        let mut replaced_files = TrashedFiles::default();
        for kept in self.kept.iter().filter(|kept| kept.trashed.is_none()) {
            replaced_files.extend(kept.file.clone());
        }
        if replaced.is_empty() && remade.is_none() && overwritten.is_empty() && steps.len() < 2 {
            return steps.into_iter().next();
        }
        let steps: Vec<UndoRecord> = remade.into_iter().chain(steps).collect();
        Some(UndoRecord::Replace {
            operation: if self.scan.mode == TransferMode::Move {
                super::undo::Operation::Move
            } else {
                super::undo::Operation::Copy
            },
            steps,
            replaced,
            replaced_files,
            replaced_since: self.started,
            overwritten,
        })
    }
}

/// A replaced file in the Recycle Bin.
struct Kept {
    /// Where it was.
    path: PathBuf,
    /// Which file it is, where that is certain.
    file: TrashedFiles,
    /// Its address in the Recycle Bin, known when another item went there
    /// from the same place, or an item of this transfer was there.
    trashed: Option<TrashedItem>,
    /// How many items had landed before it was replaced.
    landed_before: usize,
}

impl Kept {
    /// How it comes back by its own address, when that is known.
    fn place(&self) -> Option<TrashedItem> {
        self.trashed.clone()
    }
}

/// An item this transfer put where another one is to go now.
struct OwnLanding {
    /// The entry of `landed` it, or the folder it came in, is.
    index: usize,
    /// Whether it landed by itself, not in a folder.
    is_whole: bool,
    /// Where it was before the transfer.
    original_uri: String,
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
    /// The planned items of the whole transfer.
    all_items: u64,
    /// Whether it takes several steps: one step's sizes and item counts
    /// are the transfer's; several steps' are not, and the measure of the
    /// whole replaces them.
    several_steps: bool,
}

impl JobProgress {
    /// What every planned item of `scan` writes, measured as the engine's
    /// free-space check measures a run's items.
    ///
    /// # Errors
    ///
    /// Only [`OpsError::Cancelled`].
    fn measured(scan: &ConflictScan, cancel: &Cancellation) -> Result<Self, OpsError> {
        let items: Vec<&PlannedItem> = scan.items.iter().collect();
        let mut job = Self {
            planned: Self::measured_items(scan.mode, &items, cancel)?,
            ..Self::default()
        };
        job.totals =
            Some(job.planned_by(scan.items.iter().map(|item| &item.uri))).filter(|totals| totals.files > 0);
        job.follow(scan);
        Ok(job)
    }

    /// What each of `items` writes, copied or moved (`mode`), by URI.
    ///
    /// # Errors
    ///
    /// Only [`OpsError::Cancelled`].
    fn measured_items(
        mode: TransferMode,
        items: &[&PlannedItem],
        cancel: &Cancellation,
    ) -> Result<HashMap<String, TreeTotals>, OpsError> {
        let mut planned = HashMap::with_capacity(items.len());
        let mut filesystems: HashMap<&str, FilesystemInfo> = HashMap::new();
        let mounts = MountPoints::read();
        for item in items {
            // Only a move asks: it writes only between file systems.
            let destination = filesystems
                .entry(item.destination_folder.as_str())
                .or_insert_with(|| match mode {
                    TransferMode::Move => GioNode::new(&item.destination_folder)
                        .filesystem(Some(cancel))
                        .unwrap_or_default(),
                    _ => FilesystemInfo::default(),
                });
            let written = written_totals(mode, &GioNode::new(&item.uri), destination, &mounts, cancel)?;
            planned.insert(item.uri.clone(), written);
        }
        Ok(planned)
    }

    /// What `uris` were measured to write in all.
    fn planned_by<'u>(&self, uris: impl IntoIterator<Item = &'u String>) -> TreeTotals {
        uris.into_iter()
            .filter_map(|uri| self.planned.get(uri))
            .fold(TreeTotals::default(), |total, item| total.plus(*item))
    }

    /// Counts the items and steps of `scan`, the plan from now on.
    fn follow(&mut self, scan: &ConflictScan) {
        self.all_items = u64::try_from(scan.items.len()).unwrap_or(u64::MAX).max(1);
        self.several_steps = planned_steps(scan) > 1;
    }

    /// The items `taken` come after all, as the items `again`, which write
    /// what `measured` says: their step had counted their files as done and
    /// their bytes as gone.
    fn take_back(&mut self, taken: &[&String], again: &[&String], measured: HashMap<String, TreeTotals>) {
        let before = self.planned_by(taken.iter().copied());
        self.files_before = self.files_before.saturating_sub(before.files);
        let mut totals = self.totals.unwrap_or(TreeTotals {
            bytes: self.bytes_before,
            files: self.files_before,
        });
        totals.files = totals.files.saturating_sub(before.files);
        self.planned.extend(measured);
        totals = totals.plus(self.planned_by(again.iter().copied()));
        self.totals = Some(totals).filter(|totals| totals.files > 0);
    }

    /// The next step handles `items` planned items, `uris`, after
    /// `items_before` others.
    fn start_step(&mut self, items_before: u64, items: u64, uris: &[String]) {
        self.items_before = items_before;
        self.step_items = items;
        self.step_planned = self.planned_by(uris);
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

    /// Makes `report`, the running step's, the whole transfer's.
    fn place(&mut self, report: &mut Progress) {
        let several_steps = self.several_steps;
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
                / self.all_items.max(1) as f64;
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
pub(super) fn canonical_item(uri: &str) -> String {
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

/// How an existing item makes room for the one that replaces it.
enum Replacement {
    /// It goes to the Recycle Bin from this path.
    Recycles(PathBuf),
    /// The engine puts the incoming item over it.
    Overwrites,
    /// It does not: the incoming item goes in only if its name is free.
    NeedsFreeName,
}

/// Copies or moves `item` alone into its folder, under the name planned
/// for it.
fn run_item(
    engine: &mut TransferEngine,
    mode: TransferMode,
    item: &PlannedItem,
    policy: ConflictPolicy,
    context: &OperationContext,
) -> Result<TransferOutcome, OpsError> {
    let Some(name) = &item.name else {
        let request = TransferRequest {
            mode,
            uris: vec![item.uri.clone()],
            destination_folder: Some(item.destination_folder.clone()),
            policy,
        };
        return run_on_engine(engine, &request, context);
    };
    let folder = &item.destination_folder;
    run_named_on_engine(engine, mode, folder, &item.uri, (name, Some(policy)), context)
}

/// [`run_item`] where nothing may be replaced: a name that is taken, by
/// `existing` or another item, is said, never passed over.
fn run_where_free(
    engine: &mut TransferEngine,
    mode: TransferMode,
    item: &PlannedItem,
    existing: &GioNode,
    context: &OperationContext,
) -> Result<TransferOutcome, OpsError> {
    let mut part = run_item(engine, mode, item, ConflictPolicy::Skip, context)?;
    if !std::mem::take(&mut part.result.name_taken).is_empty() {
        part.result.skipped.clear();
        let name = existing.display_name();
        let taken = OpsError::Exists(crate::i18n::format_message(
            "An item named “{name}” already exists. Nothing was overwritten.",
            &[("name", &name)],
        ));
        super::results::record_failure(&mut part.result, &name, &taken);
    }
    Ok(part)
}

/// Reads the mark of an item that is not local, whose landing gave it none.
/// A local one had it read then; what is there now may be another item.
fn note_mark(landed: &mut Landed) {
    if landed.mark.is_none() && !landed.destination.starts_with("file:") {
        landed.mark = ItemMark::of(&GioNode::new(&landed.destination));
    }
}

/// What became of an existing item that was to be replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Replaced {
    /// It is in its place, as before.
    Not,
    /// It is in the Recycle Bin and the incoming item in its place. With
    /// which file it is there, where that is certain.
    ByIncoming(TrashedFiles),
    /// It is in the Recycle Bin, but the incoming item did not arrive, and
    /// something kept the item from coming back.
    ByNone,
}

/// Replace as the name-conflict answers do it where the desktop's Trash
/// works: the existing item goes to the Recycle Bin, then `place` puts
/// the incoming item at its free name. Should the incoming item not
/// arrive (`arrived` says), the replaced one comes back from the Recycle
/// Bin at once. The step's outcome, and what became of the replaced item,
/// whose local `path` Undo restores from the Recycle Bin.
///
/// `there` holds the items that went there from `path` before, since the
/// time beside it, when there may be some: it tells this one apart.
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
    there: Option<(&HashMap<String, TrashedItem>, u64)>,
    context: &OperationContext,
    place: impl FnOnce() -> Result<TransferOutcome, OpsError>,
    arrived: impl FnOnce(&TransferOutcome) -> bool,
) -> Result<(TransferOutcome, Replaced), OpsError> {
    let existing_uri = existing.uri();
    context.protection.check(&existing_uri)?;
    let number = FileNumber::of(path);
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
        return Ok((outcome, Replaced::Not));
    }
    let placed = place();
    if placed.as_ref().is_ok_and(arrived) {
        return placed.map(|part| (part, Replaced::ByIncoming(trashed.trashed)));
    }
    // The incoming item did not take the name: the replaced item comes
    // back from the Recycle Bin, also when the user cancelled the copy,
    // so it runs with a cancellation of its own and the same write
    // protection.
    let mut part = placed.unwrap_or_else(|error| failed(&existing.display_name(), &error));
    let path = path.to_path_buf();
    let rollback = OperationContext::new(context.protection.clone());
    let paths = std::slice::from_ref(&path);
    let found = || {
        let restored = match there {
            Some((there, started)) => just_trashed_from(&path, started, there)
                .map(|item| restore_found(paths, &[Some(item)], &rollback)),
            None => restore_trashed_since(paths, since, &trashed.trashed, &rollback).ok(),
        };
        restored.is_some_and(|result| result.errors.is_empty())
    };
    // Asked of the home Trash itself first, as the backend hears of what
    // just came and went there a moment late.
    let is_back = number
        .and_then(|number| put_back_just_trashed(number, &path, &rollback))
        .map_or_else(found, |back| back.is_ok());
    if !is_back {
        let message = crate::i18n::format_message(
            "{name}: The file it was to replace is in the Recycle Bin. Restore it from there.",
            &[("name", &existing.display_name())],
        );
        part.result.recovery.push(message.clone());
        part.result.errors.push(message);
    }
    let replaced = if is_back { Replaced::Not } else { Replaced::ByNone };
    Ok((part, replaced))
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
    use crate::transfer::{ByteProgress, NodeInfo, TransferError};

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
        job.all_items = items.len() as u64;
        job.several_steps = true;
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

        job.place(&mut report);
        let bytes = report.bytes.unwrap();
        assert_eq!((bytes.batch_written, bytes.batch_size), (10, Some(60)));
        // "b" failed: its 20 bytes never come.
        job.end_step();
        assert_eq!(job.totals, Some(TreeTotals { bytes: 40, files: 4 }));
        job.skip("c");

        let mut report = written(0);
        job.place(&mut report);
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

        job.place(&mut report);
        let bytes = report.bytes.unwrap();
        assert_eq!((bytes.batch_written, bytes.batch_size), (25, Some(35)));
        job.end_step();
        job.start_step(1, 1, &["b".to_owned()]);
        let mut report = written(5);
        job.place(&mut report);

        let bytes = report.bytes.unwrap();
        assert_eq!((bytes.batch_written, bytes.batch_size), (30, Some(35)));
    }

    /// A run of a copy or move of `names` of `src` into `dst`, an NTFS
    /// folder: names it cannot store are cleaned up, as the user accepts
    /// once for each, and every conflict gets `answer`.
    fn run_onto_ntfs(
        mode: TransferMode,
        (src, dst): (&Path, &Path),
        names: &[&str],
        answer: Resolution,
        recycles: bool,
    ) -> (TransferOutcome, OperationContext, usize) {
        use crate::transfer::UnstorableAnswer;

        let asked = Arc::new(Mutex::new(0));
        let counter = Arc::clone(&asked);
        let context = OperationContext {
            unstorable: Some(super::super::UnstorableAsker::new(move |_| {
                *counter.lock().unwrap() += 1;
                UnstorableAnswer::Replace
            })),
            replaced_files: if recycles {
                ReplacedFiles::RecycleBin
            } else {
                ReplacedFiles::Overwrite
            },
            ..OperationContext::default()
        };
        let uris: Vec<String> = names
            .iter()
            .map(|name| crate::location::file_uri(&src.join(name)))
            .collect();
        let block = |future: std::pin::Pin<Box<dyn std::future::Future<Output = TransferOutcome>>>| {
            gio::glib::MainContext::new().block_on(future)
        };
        let run_context = context.clone();
        let destination = crate::location::file_uri(dst);
        let outcome = block(Box::pin(async move {
            let cancel = crate::transfer::Cancellation::new();
            let scan = super::super::scan_name_conflicts(mode, &uris, &destination, &cancel)
                .await
                .expect("a scan");
            let first = run_free_items(&scan, &run_context, |_| {})
                .await
                .expect("the free items");
            let answers = vec![answer; first.plan().conflicts.len()];
            assert_eq!(answers.len(), 1, "the cleaned name is taken: {:?}", first.plan());
            run_answered_items(&answers, first, &run_context, |_| {})
                .await
                .expect("the answers")
        }));
        let asked = *asked.lock().unwrap();
        (outcome, context, asked)
    }

    /// The files of a phone: it replaces no file in one step, and does not
    /// remove the old file it was renamed to.
    struct PhoneNode(GioNode);

    impl PhoneNode {
        fn boxed(uri: &str) -> Box<dyn Node> {
            Box::new(Self(GioNode::new(uri)))
        }
    }

    impl Node for PhoneNode {
        fn uri(&self) -> String {
            Node::uri(&self.0)
        }

        fn name(&self) -> OsString {
            self.0.name()
        }

        fn path(&self) -> Option<PathBuf> {
            self.0.path()
        }

        fn child(&self, name: &OsStr) -> Box<dyn Node> {
            Self::boxed(&self.0.child(name).uri())
        }

        fn parent(&self) -> Option<Box<dyn Node>> {
            self.0.parent().map(|parent| Self::boxed(&parent.uri()))
        }

        fn exists(&self, cancel: Option<&Cancellation>) -> bool {
            self.0.exists(cancel)
        }

        fn info(&self, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
            self.0.info(cancel)
        }

        fn is_directory(&self, cancel: Option<&Cancellation>) -> Result<bool, TransferError> {
            self.0.is_directory(cancel)
        }

        fn children(&self, cancel: Option<&Cancellation>) -> Result<Vec<Box<dyn Node>>, TransferError> {
            let children = self.0.children(cancel)?;
            Ok(children.iter().map(|child| Self::boxed(&child.uri())).collect())
        }

        fn create_directory(&self, cancel: Option<&Cancellation>) -> Result<(), TransferError> {
            self.0.create_directory(cancel)
        }

        fn copy_file(
            &self,
            target: &dyn Node,
            cancel: &Cancellation,
            progress: &mut dyn FnMut(u64, u64),
        ) -> Result<(), TransferError> {
            self.0.copy_file(target, cancel, progress)
        }

        fn move_native(&self, target: &dyn Node, cancel: Option<&Cancellation>) -> Result<(), TransferError> {
            self.0.move_native(target, cancel)
        }

        fn replace_native(&self, _: &dyn Node, _: Option<&Cancellation>) -> Result<(), TransferError> {
            Err(TransferError::ReplaceUnsupported("not in one step".into()))
        }

        fn delete(&self) -> Result<(), TransferError> {
            if crate::transfer::is_own_backup_name(&self.name().to_string_lossy()) {
                return Err(TransferError::failed("The phone keeps it."));
            }
            self.0.delete()
        }

        fn trash(&self, cancel: &Cancellation) -> Result<(), TransferError> {
            self.0.trash(cancel)
        }

        fn can_trash(&self, cancel: Option<&Cancellation>) -> Result<bool, TransferError> {
            self.0.can_trash(cancel)
        }

        fn delete_tree(
            &self,
            cancel: &Cancellation,
            guard: Option<&crate::transfer::WriteGuard>,
        ) -> Result<(), TransferError> {
            self.0.delete_tree(cancel, guard)
        }
    }

    /// Two items of one name go to a phone, and the second replaces the
    /// first, whose file the phone then keeps under another name: the user
    /// is told that name, and Undo moves nothing, as what is at the place is
    /// not what was put there for the first.
    ///
    /// parity: OPS-028, OPS-029, XFER-010
    #[test]
    fn an_undo_leaves_a_replace_alone_that_left_a_backup() {
        for mode in [TransferMode::Move, TransferMode::Copy] {
            for in_folder in [false, true] {
                let case = format!("{mode:?}, in a folder {in_folder}");
                let folder = tempfile::tempdir().unwrap();
                let (src, dst) = (folder.path().join("src"), folder.path().join("dst"));
                let name = if in_folder { "trip/plan.txt" } else { "plan.txt" };
                for from in ["a", "b"] {
                    let file = src.join(from).join(name);
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(&file, format!("from {from}")).unwrap();
                }
                std::fs::create_dir(&dst).unwrap();
                let top = if in_folder { "trip" } else { "plan.txt" };
                let uris = ["a", "b"].map(|from| crate::location::file_uri(&src.join(from).join(top)));
                let context = OperationContext {
                    replaced_files: ReplacedFiles::Overwrite,
                    ..OperationContext::default()
                };
                let main = gio::glib::MainContext::new();
                let cancel = Cancellation::new();
                let to = crate::location::file_uri(&dst);
                let scan = main
                    .block_on(super::super::scan_name_conflicts(mode, &uris, &to, &cancel))
                    .unwrap();
                let first = main.block_on(run_free_items(&scan, &context, |_| {})).unwrap();
                let answers = vec![Resolution::Replace; first.plan().conflicts.len()];
                assert_eq!(answers.len(), 1, "{case}");
                let mut run = Run::new(first, &answers, &context, |_| {});
                let phone: crate::transfer::NodeFactory = Arc::new(|uri: &str| Ok(PhoneNode::boxed(uri)));
                run.engine = TransferEngine::new(phone);
                let ran = run.answered_items();
                let outcome = run.finish_after(ran).unwrap();

                let after = (held(&src), held(&dst));
                let (backup, _) = after
                    .1
                    .iter()
                    .find(|(_, text)| *text == "from a")
                    .expect("a's file");
                let backup_name = backup.rsplit('/').next().unwrap();
                let told = &outcome.result.recovery;
                assert!(
                    told.iter().any(|told| told.contains(backup_name)),
                    "{case}: {told:?}"
                );
                assert_eq!(after.1.get(name).map(String::as_str), Some("from b"), "{case}");
                if let Some(record) = &outcome.undo {
                    main.block_on(super::super::reverse(record, &context, |_| {}))
                        .unwrap();
                }
                assert_eq!((held(&src), held(&dst)), after, "{case}: {:?}", outcome.undo);
            }
        }
    }

    /// Two items of one name go to one place, and the last one's facts could
    /// not be read once it was there, as on a share that did not answer: it
    /// is not certain what is there later, so Undo leaves it alone and says
    /// so, whether it is the item or another program's.
    ///
    /// parity: OPS-028, OPS-029
    #[test]
    fn an_undo_leaves_an_item_alone_whose_mark_is_missing() {
        for mode in [TransferMode::Move, TransferMode::Copy] {
            for is_replaced in [true, false] {
                let case = format!("{mode:?}, replaced {is_replaced}");
                let folder = tempfile::tempdir().unwrap();
                let (src, dst) = (folder.path().join("src"), folder.path().join("dst"));
                for from in ["a", "b"] {
                    std::fs::create_dir_all(src.join(from)).unwrap();
                    std::fs::write(src.join(from).join("plan.txt"), format!("from {from}")).unwrap();
                }
                std::fs::create_dir(&dst).unwrap();
                let uris = ["a", "b"].map(|from| crate::location::file_uri(&src.join(from).join("plan.txt")));
                let context = OperationContext {
                    replaced_files: ReplacedFiles::Overwrite,
                    ..OperationContext::default()
                };
                let main = gio::glib::MainContext::new();
                let to = crate::location::file_uri(&dst);
                let scan = super::super::scan_name_conflicts(mode, &uris, &to, &context.cancel);
                let scan = main.block_on(scan).unwrap();
                let first = main.block_on(run_free_items(&scan, &context, |_| {})).unwrap();
                let answers = [Resolution::Replace];
                let mut run = Run::new(first, &answers, &context, |_| {});
                let ran = run.answered_items();
                run.landed.last_mut().expect("b's landing").mark = None;
                let outcome = run.finish_after(ran).unwrap();
                if is_replaced {
                    std::fs::write(folder.path().join("other"), "another program's").unwrap();
                    std::fs::rename(folder.path().join("other"), dst.join("plan.txt")).unwrap();
                }
                let before = (held(&src), held(&dst));

                let record = outcome.undo.expect("a record");
                let undone = main
                    .block_on(super::super::reverse(&record, &context, |_| {}))
                    .unwrap();

                assert_eq!((held(&src), held(&dst)), before, "{case}: {record:?}");
                let errors = &undone.result.errors;
                let said = "Undo left “plan.txt” in “dst”, because it was changed or replaced since.";
                assert!(
                    errors.iter().any(|error| error.ends_with(said)),
                    "{case}: {errors:?}"
                );
            }
        }
    }

    /// Two copies of one name in two spellings each replace the file there
    /// on a drive that takes them for one: what is there last stays, and
    /// Undo says that the old file cannot come back.
    ///
    /// parity: OPS-028, OPS-029
    #[test]
    fn what_overwrote_a_file_is_known_in_any_spelling() {
        let context = OperationContext::default();
        let main = gio::glib::MainContext::new();
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("dst")).unwrap();
        std::fs::write(folder.path().join("Report.txt"), "fictional").unwrap();
        let to = crate::location::file_uri(&folder.path().join("dst"));
        let uris = [crate::location::file_uri(&folder.path().join("Report.txt"))];
        let scan = super::super::scan_name_conflicts(TransferMode::Copy, &uris, &to, &context.cancel);
        let scan = main.block_on(scan).unwrap();
        let landed = |from: &str, name: &str| TransferOutcome {
            result: TransferResult {
                landed: vec![Landed {
                    source: format!("file:///fictional/{from}/{name}"),
                    destination: format!("{to}/{name}"),
                    mark: None,
                }],
                overwritten: vec![format!("{to}/{name}")],
                ..TransferResult::default()
            },
            ..TransferOutcome::default()
        };
        let mut first = FreeItemsDone::nothing(Arc::new(scan));
        first.meets_own = true;
        let mut run = Run::new(first, &[], &context, |_| {});
        let one = landed("a", "Report.txt");
        run.note_overwritten(None, &one.result);
        run.add(one);
        let own = OwnLanding {
            index: 0,
            is_whole: true,
            original_uri: "file:///fictional/a/Report.txt".into(),
        };
        let two = landed("b", "report.txt");
        run.note_overwritten(Some(&own), &two.result);
        run.add(two);

        let record = run.undo_record().expect("a record");
        assert!(super::super::removed_by_undo(&record).is_empty(), "{record:?}");
        assert_eq!(record.overwritten(), [format!("{to}/report.txt")]);
    }

    /// What each file below `folder` holds.
    fn held(folder: &Path) -> std::collections::BTreeMap<String, String> {
        let mut found = std::collections::BTreeMap::new();
        let mut folders = vec![folder.to_owned()];
        while let Some(next) = folders.pop() {
            for entry in std::fs::read_dir(next).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    let name = path.strip_prefix(folder).unwrap().to_string_lossy().into_owned();
                    found.insert(name, std::fs::read_to_string(&path).unwrap());
                }
            }
        }
        found
    }

    /// A name cleaned up for an NTFS drive that is taken there: the item
    /// there is the one asked about and answered for. Replace moves it to
    /// the Recycle Bin, or overwrites it as the setting says, Keep both
    /// numbers the cleaned name, Skip changes nothing, and Undo puts back
    /// all that still exists. So for a file in a folder whose cleaned name
    /// is an existing folder's.
    ///
    /// parity: OPS-026, OPS-028, OPS-029, XFER-028
    #[test]
    fn a_name_cleaned_for_the_drive_meets_the_item_of_that_name() {
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
        let temp = std::env::temp_dir();
        assert!(
            data.is_some_and(|data| data.starts_with(&temp)),
            "only with check.py's private Recycle Bin"
        );
        for mode in [TransferMode::Copy, TransferMode::Move] {
            for (item, there) in [
                ("report?.txt", "report_.txt"),
                ("Al:bum/song.txt", "Al_bum/song.txt"),
                ("Al:bum/so?ng.txt", "Al_bum/so_ng.txt"),
            ] {
                for answer in [Resolution::Replace, Resolution::KeepBoth, Resolution::Skip] {
                    for recycles in [true, false] {
                        let case = format!("{mode:?} {item} {answer:?}, recycles {recycles}");
                        let folder = tempfile::tempdir().unwrap();
                        let (src, dst) = (folder.path().join("src"), folder.path().join("dst"));
                        crate::gio_node::pretended::ntfs(&dst);
                        for (path, text) in [(src.join(item), "new"), (dst.join(there), "old")] {
                            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                            std::fs::write(path, text).unwrap();
                        }
                        let before = (held(&src), held(&dst));
                        let top = item.split('/').next().unwrap();

                        let (outcome, context, asked) =
                            run_onto_ntfs(mode, (&src, &dst), &[top], answer, recycles);

                        assert!(
                            outcome.result.errors.is_empty(),
                            "{case}: {:?}",
                            outcome.result.errors
                        );
                        let now = held(&dst);
                        let numbered = there.replace(".txt", " (2).txt");
                        let expected = match answer {
                            Resolution::Replace => vec![(there, "new")],
                            Resolution::KeepBoth => vec![(numbered.as_str(), "new"), (there, "old")],
                            Resolution::Skip => vec![(there, "old")],
                        };
                        let expected: std::collections::BTreeMap<String, String> = expected
                            .into_iter()
                            .map(|(name, text)| (name.to_owned(), text.to_owned()))
                            .collect();
                        assert_eq!(now, expected, "{case}");
                        assert_eq!(
                            outcome.created.is_empty(),
                            item.contains(".txt") && !item.contains('/') && answer == Resolution::Skip,
                            "{case}"
                        );
                        for created in &outcome.created {
                            assert!(GioNode::new(created).exists(None), "{case}: {created}");
                        }
                        // Told after what matters most: nothing was lost.
                        let asked_right = asked == item.matches(['?', ':']).count();
                        let Some(record) = outcome.undo else {
                            assert!(asked_right, "{case}: asked {asked} times");
                            assert_eq!(answer, Resolution::Skip, "{case}");
                            assert_eq!((held(&src), now), before, "{case}");
                            continue;
                        };
                        let overwrites = answer == Resolution::Replace && !recycles;
                        assert_eq!(record.overwritten().len(), usize::from(overwrites), "{case}");
                        let undone = gio::glib::MainContext::new()
                            .block_on(super::super::reverse(&record, &context, |_| {}))
                            .expect("an undo");
                        assert!(
                            undone.result.errors.is_empty(),
                            "{case}: {:?}",
                            undone.result.errors
                        );
                        assert_eq!(held(&src), before.0, "{case}");
                        if !overwrites {
                            assert_eq!(held(&dst), before.1, "{case}");
                        }
                        assert!(asked_right, "{case}: asked {asked} times");
                    }
                }
            }
        }
    }

    /// A Replace whose item does not arrive, while another program takes the
    /// replaced file out of the Recycle Bin and another file from the same
    /// place is there: that one is left alone, and the user is told.
    ///
    /// parity: OPS-026, OPS-041
    #[test]
    fn a_failed_replace_brings_no_other_file_back() {
        assert_eq!(std::env::var("OX_ISOLATED_SESSION").as_deref(), Ok("1"));
        let data = glib::user_data_dir();
        assert!(data.starts_with(std::env::temp_dir()), "a private Recycle Bin");
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Replaced once.txt");
        let context = OperationContext::default();
        let trash = |text: &str| {
            std::fs::write(&path, text).unwrap();
            let uris = [crate::location::file_uri(&path)];
            let mut engine = gio_transfer_engine(&context, |_| {});
            engine
                .run(Operation::Trash, &uris, &context.cancel)
                .unwrap()
                .trashed
        };
        if trash("older") == crate::transfer::TrashedFiles::default() {
            return; // An overlay, as in a container, does not tell files apart.
        }
        std::fs::write(&path, "replaced").unwrap();
        let kept = |name: &str| data.join("Trash/files").join(name);
        let info = |name: &str| data.join("Trash/info").join(format!("{name}.trashinfo"));
        let place = || {
            assert_eq!(std::fs::read(kept("Replaced once.2.txt")).unwrap(), b"replaced");
            std::fs::remove_file(kept("Replaced once.2.txt")).unwrap();
            std::fs::remove_file(info("Replaced once.2.txt")).unwrap();
            trash("later");
            Err(OpsError::NotFound("it did not come".into()))
        };

        let node = GioNode::from_file(gio::File::for_path(&path));
        let ran = replace_through_recycle_bin(&node, &path, None, &context, place, |_| true);
        let (part, replaced) = ran.unwrap();

        assert_eq!(replaced, Replaced::ByNone);
        assert_eq!(part.result.recovery.len(), 1, "{:?}", part.result);
        assert!(!path.exists(), "no other file came back");
        for (name, text) in [("Replaced once.txt", "older"), ("Replaced once.2.txt", "later")] {
            assert_eq!(std::fs::read_to_string(kept(name)).unwrap(), text);
            std::fs::remove_file(kept(name)).unwrap();
            std::fs::remove_file(info(name)).unwrap();
        }
    }
}
