// SPDX-License-Identifier: AGPL-3.0-only
//! The Recycle Bin's commands: Restore, Restore all items, Delete
//! permanently and Empty Recycle Bin (OPS-040 to OPS-043).
//!
//! New in the native app, from the Dolphin baseline; the Python app could
//! only move items to the Trash. The window lists `trash:///` like any
//! folder, with each item's original location and deletion date; these
//! commands act on it through ox-core's Recycle Bin service, which never
//! overwrites unless the user chose Replace. Each runs as the window's one operation,
//! with the transfer panel and Cancel. Restore moves each item back into
//! its folder as Windows does, asking "Replace or Skip Files" about a
//! name taken there (`ox_core::ops::scan_restore_conflicts`), also one
//! taken while the restore runs, and deleting asks first unless the
//! settings say not to (SET-010). Every other failure is asked about in
//! the progress window, as Windows asks (OPS-047), and nothing is said
//! once it ends. Empty Recycle Bin asks Windows'
//! question: "Are you sure you want to permanently delete these N
//! items?", with Yes and No.

use ox_core::location::TRASH_URI;
use ox_core::ops::{
    delete_from_recycle_bin_reporting, empty_recycle_bin_reporting, end_restore, everything_to_delete,
    found_in_recycle_bin, list_recycle_bin_names, permanent_delete_confirmation, restore_answered_items,
    restore_free_items, restore_questions, restores_into_one_folder, scan_drag_out_conflicts,
    scan_restore_conflicts, selected_to_delete, shown_in_recycle_bin, starting_label, tell_taken_items,
    ConflictScan, DeletableItem, DeleteItem, OperationContext, OpsError, RecycledItem, Resolution,
    RestorableItem, RestoreSoFar, TransferOutcome,
};
use ox_core::transfer::{Cancellation, TransferMode};

use super::running::FinishedOperation;
use super::FileCommand;
use crate::window::transfer_panel::{Action, Verb};
use crate::window::BrowserWindow;

/// The panel's label while items are restored.
const RESTORING: &str = crate::i18n::message_id("Restoring items…");

/// How many times a restore asks again about items whose names were
/// taken while it ran, as by an item restored before them from the same
/// place; beyond that, another program keeps taking the names, and such
/// an item is asked about as a failure.
const TAKEN_ROUNDS: usize = 4;

/// The files a restore `scan` may replace: those of its conflicts.
fn replaceable(scan: &ConflictScan) -> Vec<String> {
    scan.conflicts
        .iter()
        .map(|conflict| conflict.existing_uri.clone())
        .collect()
}

/// `items` as the question about them names them.
fn asked_about(items: &[DeletableItem]) -> Vec<DeleteItem> {
    let asked = |item: &DeletableItem| DeleteItem {
        uri: item.uri.clone(),
        name: item.name.clone(),
        can_trash: None,
    };
    items.iter().map(asked).collect()
}

impl BrowserWindow {
    /// Restore: puts the selected items back where they were deleted from,
    /// recreating missing folders (OPS-041); a taken name asks Windows'
    /// "Replace or Skip Files" question (OPS-026).
    pub(crate) async fn restore_selected_items(&self) {
        if !self.allows(FileCommand::Restore) {
            return;
        }
        let shown = self.selected_recycled_items();
        let uris: Vec<String> = shown.iter().map(|item| item.uri.clone()).collect();
        let Some(context) = self.begin_operation(ox_core::i18n::gettext_static(RESTORING)) else {
            return;
        };
        let outcome = match shown_in_recycle_bin(shown, &context.cancel).await {
            Ok(found) => self.restore_asking(&uris, None, found, &context).await,
            Err(error) => Err(error),
        };
        self.end_restore(outcome).await;
    }

    /// Restore all items: puts every item in the Recycle Bin back where it
    /// was deleted from, as Restore does (OPS-041).
    pub(crate) async fn restore_all_items(&self) {
        if !self.allows(FileCommand::RestoreAll) {
            return;
        }
        let Some(context) = self.begin_operation(ox_core::i18n::gettext_static(RESTORING)) else {
            return;
        };
        let outcome = match list_recycle_bin_names(&context.cancel).await {
            Ok(items) => {
                let uris: Vec<String> = items.into_iter().map(|item| item.uri).collect();
                match found_in_recycle_bin(&uris, &context.cancel).await {
                    Ok(found) => self.restore_asking(&uris, None, found, &context).await,
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        };
        self.end_restore(outcome).await;
    }

    /// The plan of restoring `uris`, into their original folders, or into
    /// `into` for items dragged out of the Recycle Bin.
    async fn restore_scan(
        uris: &[String],
        into: Option<&str>,
        cancel: &Cancellation,
    ) -> Result<ConflictScan, OpsError> {
        match into {
            Some(folder) => scan_drag_out_conflicts(uris, folder, cancel).await,
            None => scan_restore_conflicts(uris, cancel).await,
        }
    }

    /// Restores `uris` as the operation of `context`, as Windows moves
    /// them back into their folders, or into `into` for items dragged out
    /// of the Recycle Bin: the action reads "Moving 2 items to Desktop",
    /// the items whose names are free go first, then a taken name asks
    /// "Replace or Skip Files" in the progress window, whose answers
    /// decide the rest. A name taken while the restore runs, as by an
    /// item restored before it from the same place, is asked about the
    /// same way, as Windows asks as it meets it. Every other failure is
    /// asked about in the progress window too (OPS-047). Cancel at a
    /// question keeps what was restored, and says nothing. Each of `found`,
    /// the items as they were found, is restored only while its address
    /// still holds it ([`RestoreSoFar::expecting`]).
    pub(super) async fn restore_asking(
        &self,
        uris: &[String],
        into: Option<&str>,
        found: Vec<RestorableItem>,
        context: &OperationContext,
    ) -> Result<TransferOutcome, OpsError> {
        let mut scan = Self::restore_scan(uris, into, &context.cancel).await?;
        // The files each plan may replace are held, their players stopped,
        // from before the question about them until the restore ends.
        let mut players = vec![crate::media_player::hold_players_within(&replaceable(&scan)).await];
        let destination = restores_into_one_folder(&scan).then(|| scan.destination_folder.clone());
        let action = Action {
            verb: Verb::Restoring,
            count: Some(u64::try_from(uris.len()).unwrap_or(u64::MAX)),
            source: TRASH_URI.to_owned(),
            destination,
        };
        self.describe_operation(&context.cancel, Some(action.clone()));
        let mut so_far = restore_free_items(&scan, RestoreSoFar::expecting(found), context).await?;
        for round in 1..=TAKEN_ROUNDS {
            if so_far.cancelled() {
                return end_restore(so_far, true).await;
            }
            // Every plan's conflicts are asked about, the last one's too.
            let Some(answers) = self.ask_restore_conflicts(&scan, &action, context).await else {
                return end_restore(so_far, true).await;
            };
            so_far = restore_answered_items(&scan, &answers, so_far, context).await?;
            if !so_far.has_taken() || so_far.cancelled() || round == TAKEN_ROUNDS {
                break;
            }
            let taken = so_far.take_taken();
            // Cancel while the taken items are planned again keeps what
            // was restored, and Undo with it.
            scan = match Self::restore_scan(&taken, into, &context.cancel).await {
                Ok(scan) => scan,
                Err(error) if error.is_cancelled() => return end_restore(so_far, true).await,
                Err(error) => return Err(error),
            };
            players.push(crate::media_player::hold_players_within(&replaceable(&scan)).await);
            so_far = restore_free_items(&scan, so_far, context).await?;
        }
        // Another program keeps taking the names: each item still waiting
        // is asked about now, never left in the Recycle Bin without a word.
        if so_far.has_taken() && !so_far.cancelled() {
            so_far = tell_taken_items(so_far, context).await?;
        }
        end_restore(so_far, false).await
    }

    /// Asks "Replace or Skip Files" about the conflicts of the restore
    /// `scan`, one question per folder, each naming its folder: an answer
    /// per conflict, or `None` when the user cancelled.
    async fn ask_restore_conflicts(
        &self,
        scan: &ConflictScan,
        action: &Action,
        context: &OperationContext,
    ) -> Option<Vec<Resolution>> {
        let mut answers = vec![Resolution::Skip; scan.conflicts.len()];
        if !scan.has_conflicts() {
            return Some(answers);
        }
        let panel = self.panel_for_operation(&context.cancel);
        let several = action.destination.is_none();
        for (question, indices) in restore_questions(scan) {
            if several {
                let going = scan
                    .items
                    .iter()
                    .filter(|item| item.destination_folder == question.destination_folder)
                    .count();
                // "Moving 2 items to Documents": the folder asked about.
                let asked = Action {
                    count: Some(u64::try_from(going).unwrap_or(u64::MAX)),
                    destination: Some(question.destination_folder.clone()),
                    ..action.clone()
                };
                self.describe_operation(&context.cancel, Some(asked));
            }
            let answered = panel.ask_about_conflicts(&question).await?;
            for (index, answer) in indices.into_iter().zip(answered) {
                answers[index] = answer;
            }
        }
        if several {
            self.describe_operation(&context.cancel, Some(action.clone()));
        }
        Some(answers)
    }

    /// Ends a restore: Undo remembers it and the restored items are
    /// selected.
    async fn end_restore(&self, outcome: Result<TransferOutcome, OpsError>) {
        self.end_operation();
        let finished = outcome.map(|outcome| FinishedOperation {
            undo: outcome.undo,
            select_after: outcome.created,
        });
        self.conclude_operation(finished).await;
    }

    /// Recycle Bin items dropped into `folder`: moved there under their
    /// original names, never overwriting, a taken name asking "Replace or
    /// Skip Files" as a restore does (OPS-046).
    pub(crate) async fn move_out_of_recycle_bin(&self, uris: Vec<String>, folder: String) {
        let Some(context) = self.begin_operation(ox_core::i18n::gettext_static(RESTORING)) else {
            return;
        };
        let outcome = match found_in_recycle_bin(&uris, &context.cancel).await {
            Ok(found) => self.restore_asking(&uris, Some(&folder), found, &context).await,
            Err(error) => Err(error),
        };
        self.end_restore(outcome).await;
    }

    /// The selected items of the Recycle Bin, as it shows them.
    fn selected_recycled_items(&self) -> Vec<RecycledItem> {
        let items = self.folder_pane().model().selected_items();
        let shown = |entry: &ox_core::entry::Entry| RecycledItem {
            uri: entry.uri.clone(),
            name: entry.name.clone(),
            original_path: entry.trash_orig_path.clone(),
            deleted_at: entry.trash_deletion_date.and_then(|at| u64::try_from(at).ok()),
            deletion_date: entry.meta.trash_date.clone(),
        };
        items.iter().map(|item| shown(item.entry())).collect()
    }

    /// Delete in the Recycle Bin: asks, then deletes the selected items for
    /// good (OPS-043).
    pub(super) async fn delete_from_recycle_bin(&self) {
        let shown = self.selected_recycled_items();
        // Told apart before the question, so that Yes is about these very
        // items. Only a cancellation fails it, and nothing cancels it here.
        let Ok(deletable) = selected_to_delete(shown, &Cancellation::new()).await else {
            return;
        };
        if !self.confirms_permanent_delete(&asked_about(&deletable)).await {
            return;
        }
        let uris: Vec<String> = deletable.iter().map(|item| item.uri.clone()).collect();
        let Some(context) = self.begin_operation(starting_label(TransferMode::Delete)) else {
            return;
        };
        // "Deleting 2 items from Recycle Bin", as Windows reads it.
        self.describe_operation(&context.cancel, Action::of(Verb::Deleting, &uris, None));
        let progress = self.progress_reporter(&context.cancel);
        let outcome = delete_from_recycle_bin_reporting(deletable, &context, progress).await;
        self.end_operation();
        if let Ok(result) = &outcome {
            self.note_permanent_delete(result);
        }
        let finished = outcome.map(|_| FinishedOperation {
            undo: None,
            select_after: Vec::new(),
        });
        self.conclude_operation(finished).await;
    }

    /// Empty Recycle Bin: asks, then deletes everything in it for good
    /// (OPS-042).
    pub(crate) async fn empty_recycle_bin(&self) {
        if !self.allows(FileCommand::EmptyRecycleBin) {
            return;
        }
        self.empty_trash().await;
    }

    /// Empty Recycle Bin from the sidebar's Recycle Bin (SIDE-025), from
    /// any folder: asks, then deletes for good the items it asked about,
    /// or, when the settings say not to ask, everything in it.
    pub(crate) async fn empty_trash(&self) {
        let asks = self.context().settings_data().preferences.confirm_empty_trash;
        let confirmed = if asks {
            match self.confirm_emptying().await {
                Ok(Some(items)) => Some(items),
                Ok(None) => return,
                Err(error) => {
                    self.conclude_operation(Err(error)).await;
                    return;
                }
            }
        } else {
            None
        };
        let Some(context) = self.begin_operation(starting_label(TransferMode::Delete)) else {
            return;
        };
        // The progress window counts the items as Windows' does.
        let progress = self.progress_reporter(&context.cancel);
        let outcome = match confirmed {
            Some(items) => {
                let uris: Vec<String> = items.iter().map(|item| item.uri.clone()).collect();
                self.describe_operation(&context.cancel, Action::of(Verb::Deleting, &uris, None));
                delete_from_recycle_bin_reporting(items, &context, progress).await
            }
            None => empty_recycle_bin_reporting(&context, progress).await,
        };
        self.end_operation();
        if let Ok(result) = &outcome {
            self.note_permanent_delete(result);
        }
        let finished = outcome.map(|_| FinishedOperation {
            undo: None,
            select_after: Vec::new(),
        });
        self.conclude_operation(finished).await;
    }

    /// Asks about the items in the Recycle Bin as Windows Explorer does
    /// when it empties it: "Delete Multiple Items", "Are you sure you want
    /// to permanently delete these N items?" (one item is asked about as a
    /// file or a folder, with its details), Yes and No. The items asked
    /// about for Yes, so that an item deleted while the question shows is
    /// kept, also under a name that became free; `None` for No, and when there is nothing to
    /// empty.
    ///
    /// # Errors
    ///
    /// The Recycle Bin could not be listed, so nothing was asked.
    async fn confirm_emptying(&self) -> Result<Option<Vec<DeletableItem>>, OpsError> {
        let items = everything_to_delete(&Cancellation::new()).await?;
        if items.is_empty() {
            return Ok(None);
        }
        let confirmed = self
            .confirm_deletion(&asked_about(&items), permanent_delete_confirmation)
            .await;
        Ok(confirmed.then_some(items))
    }
}
