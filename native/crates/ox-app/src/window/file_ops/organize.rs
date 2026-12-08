// SPDX-License-Identifier: AGPL-3.0-only
//! Running the file organizer's preview as the window's one file
//! operation: its progress panel, Cancel and the one Undo that reverses
//! the whole run, as for a paste (`ox_core::ops::organizer`).

use ox_core::ops::organizer::{run_organizer, OrganizePreview};
use ox_core::ops::starting_label;
use ox_core::transfer::TransferMode;

use super::running::FinishedOperation;
use crate::window::BrowserWindow;

impl BrowserWindow {
    /// Moves and copies the files of `preview` that its rules organize,
    /// then lists the folder again; Undo reverses the run in one step.
    /// Every file that fails was asked about in the progress window while
    /// it ran, as for any copy or move.
    pub(in crate::window) async fn run_organizer_preview(&self, preview: &OrganizePreview) {
        if preview.runnable() == 0 {
            return;
        }
        let Some(context) = self.begin_operation(starting_label(TransferMode::Move)) else {
            return;
        };
        // A player of a file the run moves stops first.
        let moved: Vec<String> = preview
            .actions
            .iter()
            .filter(|action| action.runs() && action.moves)
            .map(|action| action.source_uri.clone())
            .collect();
        let _players = crate::media_player::hold_players_within(&moved).await;
        let progress = self.progress_reporter(&context.cancel);
        let outcome = run_organizer(preview, &context, progress).await;
        self.end_operation();
        let mut written: Vec<&str> = vec![preview.folder.as_str()];
        written.extend(
            preview
                .actions
                .iter()
                .map(|action| action.destination_folder.as_str()),
        );
        let changed = crate::search::changed_folders(written, std::iter::empty());
        self.context().search_cache().folders_written(changed);
        let finished = outcome.map(|outcome| FinishedOperation {
            undo: outcome.undo,
            // The files went to other folders: nothing here to select.
            select_after: Vec::new(),
        });
        self.conclude_operation(finished).await;
        self.show_organizer_suggestion();
    }
}
