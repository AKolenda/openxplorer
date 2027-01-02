// SPDX-License-Identifier: AGPL-3.0-only
//! Copies and moves the app never finished (OPS-038).
//!
//! The native counterpart of the Python app's "The interface stopped
//! unexpectedly." dialog: while a copy or move into a folder runs, a mark
//! names its destination ([`ox_core::ops::UnfinishedMarks`]), and a
//! transfer journal records what it has done
//! ([`ox_core::transfer::JournalFolder`]). When the app starts after a run
//! that never ended, the first window asks about each journal,
//! "Unfinished file operation":
//!
//! - Resume (the accent button) copies or moves the items that did not
//!   end, as a paste does, with the same conflict questions; the file the
//!   run was copying continues from its last checkpoint where everything
//!   still matches.
//! - Discard staging removes the private staging the journal names, only
//!   while it is still the app's own, and forgets the run. After an
//!   interrupted move it is unavailable, because that staging may hold the
//!   only copy of an item; Inspect folder opens the destination instead,
//!   and Forget forgets the run, leaving every source and staging folder
//!   where it is.
//! - Later, Escape, closing and Inspect folder keep the journal for the
//!   next start.
//!
//! The staging and backup items that runs left without a journal to say
//! so are then listed, as before, and nothing of them is deleted.

use std::collections::HashSet;

use ox_core::ops::{
    clean_up_resumed, collect_unfinished_transfers, discard_unfinished, forget_unfinished, items_to_resume,
    leftovers_message, unfinished_transfer_message, UnfinishedMark, UnfinishedMarks, UNFINISHED_MOVE_NOTE,
    UNFINISHED_TITLE, UNFINISHED_TRANSFER_TITLE,
};
use ox_core::transfer::{JournalFolder, JournalRun, TransferMode, UnfinishedTransfer};

use super::transfer::IncomingItems;
use crate::dialog::{self, Dialog};
use crate::window::transfer_panel::location_name;
use crate::window::{BrowserWindow, ButtonStyle};

/// Marks a copy or move into `destination` as running until the mark is
/// dropped; nothing for Trash and delete, which stage nothing. A mark
/// that cannot be written only loses the report after a crash.
pub(super) fn mark_unfinished(destination: Option<&str>) -> Option<UnfinishedMark> {
    let destination = destination?.to_owned();
    UnfinishedMarks::in_cache_directory().mark(&[destination]).ok()
}

/// Marks a rename or an Undo that touches the items at `uris` as running
/// until the mark is dropped. Two names that are swapped, and one that only
/// changes its case on some drives, go through a hidden name; after a crash
/// the file is still there, and the mark is why it is found.
pub(super) fn mark_folders_of(uris: &[String]) -> Option<UnfinishedMark> {
    UnfinishedMarks::in_cache_directory().mark(&folders_of(uris)).ok()
}

/// The folders of the items at `uris`, each once: a batch may name items of
/// very many, and this runs on the main thread.
fn folders_of(uris: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let folders = uris
        .iter()
        .filter_map(|uri| ox_core::location::parent_location(uri));
    folders.filter(|folder| seen.insert(folder.clone())).collect()
}

/// Starts the journal of a `mode` run of `uris` into `destination`, which
/// is removed when the returned run is dropped. A journal that cannot be
/// written only loses the offer to resume after a crash.
pub(super) fn start_journal(mode: TransferMode, destination: &str, uris: &[String]) -> Option<JournalRun> {
    JournalFolder::in_cache_directory()
        .start(mode, destination, uris)
        .ok()
}

/// A run that never finished, with the items a resumed run still has.
struct Unfinished {
    transfer: UnfinishedTransfer,
    remaining: Vec<String>,
}

/// The answer to "Unfinished file operation".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Resume,
    Discard,
    Inspect,
    Forget,
    Later,
}

impl BrowserWindow {
    /// Tells the user what copies and moves that never finished left
    /// behind, if anything: first each one with a journal, offering to
    /// resume it, then the leftovers of the others.
    pub(crate) async fn report_unfinished_operations(&self) {
        let transfers = collect_unfinished_transfers(JournalFolder::in_cache_directory())
            .await
            .unwrap_or_default();
        let mut offered = Vec::new();
        for transfer in transfers {
            let remaining = items_to_resume(transfer.mode(), transfer.remaining())
                .await
                .unwrap_or_default();
            if remaining.is_empty() {
                // Everything ended; the journal was only not removed yet.
                forget_unfinished(transfer).await;
                continue;
            }
            offered.push(Unfinished { transfer, remaining });
        }
        // Collected before anything resumes, so a resumed run's own
        // staging is never reported as left behind.
        let journalled: Vec<String> = offered
            .iter()
            .filter_map(|unfinished| unfinished.transfer.staging().map(str::to_owned))
            .collect();
        let leftovers = UnfinishedMarks::in_cache_directory()
            .collect_leftovers_besides(journalled)
            .await
            .unwrap_or_default();
        for unfinished in offered {
            self.offer_to_resume(unfinished).await;
        }
        if !leftovers.is_empty() {
            dialog::show_message(
                self,
                ox_core::i18n::gettext_static(UNFINISHED_TITLE),
                &leftovers_message(&leftovers),
            )
            .await;
        }
    }

    /// Asks about `unfinished` and carries out the answer. A resumed run
    /// goes on by itself, so the next question does not wait for it.
    async fn offer_to_resume(&self, unfinished: Unfinished) {
        let Unfinished { transfer, remaining } = unfinished;
        let answer = self.ask_about_unfinished(&transfer).await;
        match answer {
            Answer::Resume => {
                let window = self.clone();
                gtk::glib::spawn_future_local(async move {
                    window.resume_transfer(transfer, remaining).await;
                });
            }
            Answer::Discard => {
                if let Err(error) = discard_unfinished(transfer).await {
                    dialog::show_message(
                        self,
                        ox_core::i18n::gettext_static(UNFINISHED_TRANSFER_TITLE),
                        &error.to_string(),
                    )
                    .await;
                }
            }
            Answer::Inspect => {
                // Kept, as Later keeps it: the question comes back until
                // the move is resumed.
                let destination = transfer.destination().to_owned();
                drop(transfer);
                // A destination that cannot be opened stays where the
                // window is; the folder is named in the question.
                let _ = self.navigate(&destination);
            }
            // An interrupted move's way out: its journal goes, and every
            // source and staging folder stays where it is.
            Answer::Forget => forget_unfinished(transfer).await,
            Answer::Later => drop(transfer),
        }
    }

    /// "Unfinished file operation": Resume, Discard staging (or, after a
    /// move, Inspect folder) and Later; Escape is Later.
    async fn ask_about_unfinished(&self, transfer: &UnfinishedTransfer) -> Answer {
        let folder = location_name(transfer.destination());
        let message = unfinished_transfer_message(transfer, &folder);
        let dialog = Dialog::new(
            self,
            ox_core::i18n::gettext_static(UNFINISHED_TRANSFER_TITLE),
            &message,
        );
        let is_move = transfer.mode() == TransferMode::Move;
        if is_move {
            dialog.add_note(ox_core::i18n::gettext_static(UNFINISHED_MOVE_NOTE));
        }
        let resume = dialog.add_button(&ox_core::i18n::gettext("Resume"), ButtonStyle::Accent);
        // A copy that stopped between items has no staging to discard:
        // the button only forgets it. A move's stays "Discard staging", as
        // its note names it.
        let discard_label = match transfer.staging() {
            None if !is_move => ox_core::i18n::gettext("Discard"),
            _ => ox_core::i18n::gettext("Discard staging"),
        };
        let discard = dialog.add_button(&discard_label, ButtonStyle::Bordered);
        if let Some(button) = dialog.button(discard) {
            gtk::prelude::WidgetExt::set_sensitive(&button, transfer.can_discard());
        }
        let inspect = is_move
            .then(|| dialog.add_button(&ox_core::i18n::gettext("Inspect folder"), ButtonStyle::Bordered));
        let forget =
            is_move.then(|| dialog.add_button(&ox_core::i18n::gettext("Forget"), ButtonStyle::Bordered));
        let later = dialog.add_button(&ox_core::i18n::gettext("Later"), ButtonStyle::Bordered);
        dialog.open_on_primary_button();
        let pressed = dialog.next_response().await;
        dialog.finish();
        match pressed {
            Some(button) if button == resume => Answer::Resume,
            Some(button) if button == discard => Answer::Discard,
            Some(button) if Some(button) == inspect => Answer::Inspect,
            Some(button) if Some(button) == forget => Answer::Forget,
            Some(button) if button == later => Answer::Later,
            _ => Answer::Later,
        }
    }

    /// Resume: copies or moves `remaining`, the items of `transfer` that
    /// did not end, into its destination as a paste does, continuing its
    /// journal. The staging of the item it was copying is taken over, or
    /// removed once the run ends when it was not.
    async fn resume_transfer(&self, transfer: UnfinishedTransfer, remaining: Vec<String>) {
        let point = transfer.resume_point();
        let incoming = IncomingItems {
            mode: transfer.mode(),
            uris: remaining,
            destination_folder: transfer.destination().to_owned(),
        };
        let run = transfer.resume(&incoming.uris);
        let started = self.transfer_resumed(incoming, run, point.clone()).await;
        // A run that could not start keeps the journal, and its staging,
        // for the next start.
        if let Some(point) = point.filter(|_| started) {
            if let Err(message) = clean_up_resumed(point).await {
                self.show_message(&message);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::folders_of;

    /// Each folder is marked once, in order, also for a batch of very many.
    ///
    /// parity: OPS-038
    #[test]
    fn a_batch_of_very_many_folders_is_marked_at_once() {
        let item = |folder: usize, name: &str| format!("file:///demo/{folder}/{name}");
        let uris: Vec<String> = (0..100_000)
            .flat_map(|folder| [item(folder, "a.txt"), item(folder, "b.txt")])
            .collect();
        let started = std::time::Instant::now();
        let folders = folders_of(&uris);
        assert_eq!(folders.len(), 100_000);
        assert_eq!(folders[..2], ["file:///demo/0", "file:///demo/1"]);
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }
}
