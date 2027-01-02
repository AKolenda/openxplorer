// SPDX-License-Identifier: AGPL-3.0-only
//! Paste (Ctrl+V), and copies and moves into a folder with the
//! name-conflict check (CLIP-003, OPS-026, OPS-027, OPS-028, OPS-036).
//!
//! Ports `paste` and `transferWithConflicts` of `v2.0.0:desktop/ui/app.js`.
//! Paste reads the desktop's clipboard again first: its file list is
//! copied or moved, and a picture is written as one new file (CLIP-015,
//! [`BrowserWindow::paste_clipboard_image`]). The copy or move then
//! takes its action in the progress window, and before anything is
//! copied, the destination is checked for every incoming name, inside the
//! folders it merges into too ([`scan_name_conflicts`]); without a
//! conflict the copy starts at once with the Skip policy, so a name that
//! appears after the check is still never overwritten. With conflicts the
//! items without one are copied first and the action then asks "Replace
//! or Skip Files" in place of its progress, as Windows does, and "Compare info for both files" or "Let me decide for
//! each file" opens the File Conflict window
//! ([`crate::window::conflict_window`]); items without a conflict keep
//! the Skip policy whatever the answers. A copy of an item into its own
//! folder is kept as "name - Copy" without asking, as Windows Explorer
//! does: the only name it meets there is its own. An item moved (cut and
//! pasted) into its own folder stays where it is, without asking, as in
//! Windows Explorer; the other items move. The question holds the job's
//! place among the four that may run at once, and never the browsing
//! window. After a move, the moved items leave a cut clipboard.

use std::cell::Cell;
use std::rc::Rc;

use gtk::gio::prelude::*;
use gtk::prelude::WidgetExt;
use gtk::subclass::prelude::*;
use ox_core::clipboard::{ClipboardFiles, ClipboardMode, TOO_LARGE_TO_PASTE};
use ox_core::location::{parent_location, same_location};
use ox_core::ops::{
    run_answered_items, run_free_items, scan_name_conflicts, starting_label, ConflictScan, Operation,
    OperationContext, OpsError, TransferOutcome, UndoRecord,
};
use ox_core::transfer::{Cancellation, JournalRun, ResumePoint, TransferMode};

use super::running::FinishedOperation;
use super::running::OperationStart;
use super::unfinished::{mark_unfinished, start_journal};
use super::ClipboardContent;
use crate::dialog;
use crate::search::changed_folders;
use crate::window::transfer_panel::{Action, Verb};
use crate::window::BrowserWindow;

/// The title of the dialog shown when the destination cannot be checked.
const CHECK_FAILED_TITLE: &str = crate::i18n::message_id("Could not check destination");

/// A copy or move of some items into one folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IncomingItems {
    /// Copy or move.
    pub(crate) mode: TransferMode,
    /// The items, in the order they were selected.
    pub(crate) uris: Vec<String>,
    /// The folder they go into.
    pub(crate) destination_folder: String,
}

/// The interrupted run a copy or move resumes.
pub(super) struct Resumed {
    /// Its journal, continued.
    run: JournalRun,
    /// The item it was copying, when it had staging.
    point: Option<ResumePoint>,
    /// Set once the run starts.
    started: Rc<Cell<bool>>,
}

impl IncomingItems {
    /// The items that a move would really move: an item moved into the
    /// folder it is already in stays where it is, without asking, as in
    /// Windows Explorer. `None` when nothing is left to move.
    fn without_items_already_there(mut self) -> Option<Self> {
        if self.mode == TransferMode::Move {
            let destination = self.destination_folder.clone();
            self.uris.retain(|uri| {
                !parent_location(uri).is_some_and(|parent| same_location(&parent, &destination))
            });
        }
        (!self.uris.is_empty()).then_some(self)
    }
}

impl BrowserWindow {
    /// Paste: reads the clipboard, then copies or moves its items, or
    /// writes its picture as one new file (CLIP-015), into `into`, a
    /// selected folder (Dolphin's "Paste into folder", CMD-019), or
    /// without one into the folder shown (`paste`).
    pub(crate) async fn paste(&self, into: Option<String>) {
        if into.is_none() && self.is_searching() {
            self.show_message(ox_core::i18n::gettext_static(
                "Open the destination folder before pasting.",
            ));
            return;
        }
        // Ctrl+V pastes without the Paste button, which a folder that
        // could not be read disables: it takes nothing either.
        if into.is_none() && self.shown_folder_is_unreadable() {
            self.show_message(ox_core::i18n::gettext_static("This location is unavailable"));
            return;
        }
        // The folder the user pasted in is settled before the clipboard is
        // read: that may take a moment, and another folder may show by then.
        let Some(destination_folder) = into.or_else(|| self.current_uri()) else {
            return;
        };
        let start = self.operation_start();
        let content = self.refresh_file_clipboard().await;
        // Inside an archive the items are copied into it (ARC-030).
        if crate::window::archive_edit::is_editable_archive_folder(&destination_folder) {
            match content {
                ClipboardContent::Files(files) => {
                    self.await_items(files.uris(), start);
                    self.add_to_archive(files.uris().to_vec(), &destination_folder)
                        .await;
                }
                ClipboardContent::Image(_)
                | ClipboardContent::TooLarge
                | ClipboardContent::OfferedImage
                | ClipboardContent::UnreadableImage => {
                    self.show_message(ox_core::i18n::gettext_static(
                        "Only files and folders can be pasted into an archive.",
                    ));
                }
                ClipboardContent::Nothing => {}
            }
            return;
        }
        self.paste_content(content, destination_folder, start).await;
    }

    /// Paste into the folder at `uri`, from the folder tree's menu
    /// (SIDE-028), as Dolphin's "Paste" on a folder pastes into it.
    pub(crate) async fn paste_into(&self, uri: &str) {
        let start = self.operation_start();
        let content = self.refresh_file_clipboard().await;
        self.paste_content(content, uri.to_owned(), start).await;
    }

    /// Puts what the clipboard holds into `destination_folder`: a file
    /// list is copied or moved item by item, and a picture becomes one new
    /// file (CLIP-015). The paste was asked for at `start`.
    async fn paste_content(
        &self,
        content: ClipboardContent,
        destination_folder: String,
        start: OperationStart,
    ) {
        match content {
            // A clipboard without files or a picture has nothing to write;
            // a picture over the size the app accepts says so rather than
            // writing half of it, and so does one its owner offered, which
            // enabled Paste, but did not deliver.
            ClipboardContent::Nothing => {}
            ClipboardContent::OfferedImage | ClipboardContent::UnreadableImage => {
                self.show_message(ox_core::i18n::gettext_static("The picture could not be opened."));
            }
            ClipboardContent::TooLarge => {
                self.show_message(ox_core::i18n::gettext_static(TOO_LARGE_TO_PASTE));
            }
            ClipboardContent::Image(image) => {
                if self.takes_pasted_items(&destination_folder) {
                    self.paste_clipboard_image(image, destination_folder, &start)
                        .await;
                }
            }
            ClipboardContent::Files(files) => {
                self.await_items(files.uris(), start);
                self.paste_files(files, destination_folder).await;
            }
        }
    }

    /// Whether `folder` takes what a paste writes, saying why not when it
    /// is read-only.
    fn takes_pasted_items(&self, folder: &str) -> bool {
        if self.imp().locations.borrow().is_writable_location(folder) {
            return true;
        }
        self.show_message(ox_core::i18n::gettext_static("This folder is read-only."));
        false
    }

    /// Copies or moves the clipboard's `files` into `destination_folder`
    /// where it is writable.
    ///
    /// Safety rule "a drive is never copied whole": a drive on the
    /// clipboard becomes a shortcut in the folder, "Local Disk -
    /// Shortcut", as Windows Explorer pastes a copied drive; only the
    /// other items are copied or moved ([`crate::window::drive_shortcuts`]).
    async fn paste_files(&self, files: ClipboardFiles, destination_folder: String) {
        if !self.takes_pasted_items(&destination_folder) {
            return;
        }
        let mode = match files.mode() {
            ClipboardMode::Copy => TransferMode::Copy,
            ClipboardMode::Cut => TransferMode::Move,
        };
        let split = self.split_drives(files.uris());
        let made = self
            .make_drive_shortcuts(split.drives, destination_folder.clone())
            .await;
        if !made || split.others.is_empty() {
            return;
        }
        let incoming = IncomingItems {
            mode,
            uris: split.others,
            destination_folder,
        };
        let Some(outcome) = self.transfer_with_conflicts(incoming).await else {
            return;
        };
        if mode == TransferMode::Move && !outcome.result.done.is_empty() {
            self.consume_cut(&files, &outcome.result.done).await;
        }
    }

    /// Checks `incoming` for name conflicts, asks about them, then runs the
    /// copy or move and reports it (`transferWithConflicts`). Returns the
    /// outcome of a run that finished; `None` when another operation runs,
    /// the check failed or the user cancelled.
    pub(crate) async fn transfer_with_conflicts(&self, incoming: IncomingItems) -> Option<TransferOutcome> {
        self.transfer_checked(incoming, None, None, None, None).await
    }

    /// [`Self::transfer_with_conflicts`] for Send to (CMD-038): the copies
    /// go to another folder, so the rows at `selected`, the sent items' own
    /// rows, stay selected, as in Windows Explorer.
    pub(in crate::window) async fn send_copies(
        &self,
        incoming: IncomingItems,
        selected: Vec<String>,
    ) -> Option<TransferOutcome> {
        self.transfer_checked(incoming, Some(selected), None, None, None)
            .await
    }

    /// [`Self::transfer_with_conflicts`] for a move that is one step of a
    /// larger operation, which Undo cannot reverse on its own: the items
    /// of an extraction into an existing folder come from a private folder
    /// that is removed afterwards, so the journal does not record it. The
    /// progress window and its Replace or Skip question say the items are
    /// extracted from `archive` ("Extracting 2 items from Bundle.zip to
    /// Backup"), never moved out of the private folder.
    pub(crate) async fn move_extracted_items(
        &self,
        incoming: IncomingItems,
        archive: &str,
    ) -> Option<TransferOutcome> {
        self.transfer_checked(incoming, None, Some(archive), None, None)
            .await
    }

    /// Merges the folder at `source` into the folder at `target`, as Yes
    /// to Windows' "Confirm Folder Replace" does when a folder is renamed
    /// to the name of another folder (OPS-008): its items move into
    /// `target` as a move does, asking Replace or Skip about a file whose
    /// name is taken there and merging folders of the same name, and
    /// `source` goes once it is empty. An item skipped or not moved keeps
    /// `source` where it is, so nothing is lost. One Undo, "Undo Rename",
    /// makes `source` again and moves its items back. `target` is selected
    /// afterwards.
    pub(crate) async fn merge_folder_into(&self, source: &str, target: &str) {
        let items = match folder_items(source).await {
            Ok(items) => items,
            Err(error) => {
                self.show_message(&error);
                return;
            }
        };
        if items.is_empty() {
            let start = self.operation_start();
            let removed = remove_if_empty(source).await.map_err(OpsError::from);
            let finished = removed.map(|()| FinishedOperation {
                undo: Some(
                    UndoRecord::Replace {
                        operation: Operation::Rename,
                        steps: Vec::new(),
                        replaced: Vec::new(),
                        replaced_files: ox_core::transfer::TrashedFiles::default(),
                        replaced_since: 0,
                        overwritten: Vec::new(),
                    }
                    .with_emptied_folder(source.to_owned()),
                ),
                select_after: vec![target.to_owned()],
            });
            self.conclude_operation_in(finished, &start).await;
            return;
        }
        let incoming = IncomingItems {
            mode: TransferMode::Move,
            uris: items,
            destination_folder: target.to_owned(),
        };
        self.transfer_checked(incoming, Some(vec![target.to_owned()]), None, Some(source), None)
            .await;
    }

    /// Checks, asks, runs and reports `incoming`, and the journal records
    /// it: as the copy it is to the user when its items come `extracted_from`
    /// an archive, out of the extraction's private folder. Afterwards the
    /// copies are selected, or the rows `kept` lists. With `merged_from`,
    /// the folder whose items `incoming` moves in, that folder is removed
    /// once the move emptied it, and Undo makes it again first
    /// ([`Self::merge_folder_into`]).
    ///
    /// The job claims its action in the progress window first, as Windows
    /// shows "Copying 1 item from Downloads to Desktop" before it asks, so
    /// the four-job limit and the overlap check count it while it checks
    /// and asks, and the browsing windows stay free meanwhile.
    ///
    /// A plain copy or move keeps a transfer journal while it runs, so it
    /// can be resumed after a crash; `resumed` continues the journal of an
    /// interrupted one instead.
    async fn transfer_checked(
        &self,
        incoming: IncomingItems,
        kept: Option<Vec<String>>,
        extracted_from: Option<&str>,
        merged_from: Option<&str>,
        resumed: Option<Resumed>,
    ) -> Option<TransferOutcome> {
        let incoming = incoming.without_items_already_there()?;
        let start = self.start_of(&incoming.uris);
        let mode = incoming.mode;
        let destination = incoming.destination_folder.clone();
        let label = match extracted_from {
            Some(_) => ox_core::i18n::gettext_static("Preparing extraction…"),
            None => starting_label(mode),
        };
        let mut context = self.begin_transfer(label, &incoming.uris, Some(&destination))?;
        // A player of a file the job moves or may overwrite stops before
        // the job starts; a copy's source keeps playing.
        let _players = crate::media_player::hold_players_within(&super::jobs::changed_locations(
            mode,
            &incoming.uris,
            Some(&destination),
        ))
        .await;
        let action = match extracted_from {
            Some(archive) => Some(Action::extracted_items(archive, &incoming.uris, &destination)),
            None => Action::of(Verb::of_mode(mode), &incoming.uris, Some(&destination)),
        };
        self.describe_operation(&context.cancel, action);
        let Some(scan) = self.check(&incoming, &context.cancel).await else {
            self.end_transfer(&context.cancel);
            return None;
        };
        // An extraction's items come from a private folder removed
        // afterwards, and a merge's folder goes once it is empty: neither
        // can be resumed on its own.
        let journal = match resumed {
            Some(resumed) => {
                resumed.started.set(true);
                context.resume = resumed.point;
                let mut run = resumed.run;
                run.remove_when_dropped();
                Some(run)
            }
            None if extracted_from.is_none() && merged_from.is_none() => {
                start_journal(mode, &destination, &incoming.uris)
            }
            None => None,
        };
        context.journal = journal.as_ref().map(JournalRun::journal);
        let mark = mark_unfinished(Some(&destination));
        let outcome = self.run_and_ask(&scan, &context).await;
        drop(mark);
        drop(journal);
        self.end_transfer(&context.cancel);
        let written = scan
            .items
            .iter()
            .map(|item| item.destination_folder.as_str())
            .chain([destination.as_str()]);
        let changed = changed_folders(written, incoming.uris.iter().map(String::as_str));
        self.context().search_cache().folders_written(changed);
        // The merged folder goes only when nothing is left in it. One that
        // still holds an item skipped or not moved stays without a word;
        // any other failure to remove it, such as a permission or a drive
        // error, is said once the move is reported, and Undo then moves
        // the items back without making the folder again.
        let (emptied, not_removed) = match (merged_from, &outcome) {
            (Some(folder), Ok(done)) if !done.result.cancelled => match remove_if_empty(folder).await {
                Ok(()) => (Some(folder.to_owned()), None),
                Err(error)
                    if error.matches(gtk::gio::IOErrorEnum::NotEmpty)
                        || error.matches(gtk::gio::IOErrorEnum::NotFound) =>
                {
                    (None, None)
                }
                Err(error) => (None, Some(self.merged_folder_kept(folder, &error))),
            },
            _ => (None, None),
        };
        let finished = outcome.clone().map(|outcome| {
            let mut finished = FinishedOperation::of_transfer(outcome);
            if let Some(kept) = kept {
                finished.select_after = kept;
            }
            if let Some(folder) = emptied {
                finished.undo = finished.undo.map(|undo| undo.with_emptied_folder(folder));
            }
            if extracted_from.is_some() {
                finished.undo = finished.undo.and_then(UndoRecord::as_extraction);
            }
            finished
        });
        self.conclude_operation_in(finished, &start).await;
        if let Some(message) = not_removed {
            self.show_message(&message);
        }
        outcome.ok()
    }

    /// What the window says when the folder at `folder`, whose items a
    /// merge moved out, could not be removed for `error`: the items were
    /// moved, and the folder, left empty, is still there.
    fn merged_folder_kept(&self, folder: &str, error: &gtk::glib::Error) -> String {
        let shown = self.imp().locations.borrow().display_location(folder);
        ox_core::i18n::format_message(
            "The items were moved, but the folder {folder} could not be removed. {error}",
            &[
                ("folder", &shown),
                ("error", &ox_core::system_error::message_of(error)),
            ],
        )
    }

    /// Resume: [`Self::transfer_with_conflicts`] for `incoming`, the items
    /// of an interrupted run that did not end, continuing its journal.
    /// Returns whether the run started; one that could not (another job
    /// holds its files, its destination cannot be checked) keeps the
    /// journal for the next start.
    pub(super) async fn transfer_resumed(
        &self,
        incoming: IncomingItems,
        run: JournalRun,
        point: Option<ResumePoint>,
    ) -> bool {
        let started = Rc::new(Cell::new(false));
        let resumed = Resumed {
            run,
            point,
            started: Rc::clone(&started),
        };
        self.transfer_checked(incoming, None, None, None, Some(resumed))
            .await;
        started.get()
    }

    /// Finds the name conflicts of `incoming`, inside merged folders too:
    /// the plan, or `None` when the user cancelled or the check failed,
    /// which opens "Could not check destination".
    async fn check(&self, incoming: &IncomingItems, cancel: &Cancellation) -> Option<ConflictScan> {
        let prepared = super::clipboard::prepared_copy(&self.clipboard())
            .filter(|copy| incoming.mode == TransferMode::Copy && copy.files().uris() == incoming.uris);
        let checked = if let Some(copy) = prepared {
            copy.scan(&incoming.destination_folder, cancel).await
        } else {
            scan_name_conflicts(
                incoming.mode,
                &incoming.uris,
                &incoming.destination_folder,
                cancel,
            )
            .await
        };
        match checked {
            Ok(scan) => Some(scan),
            Err(OpsError::Cancelled) => None,
            Err(error) => {
                dialog::show_message(
                    self,
                    ox_core::i18n::gettext_static(CHECK_FAILED_TITLE),
                    &error.to_string(),
                )
                .await;
                None
            }
        }
    }

    /// Runs `scan` as the job of `context`: the items without a conflict
    /// first, then, as Windows queues the conflicts to the end of the job,
    /// the question in the job's action and the answered items. An item
    /// whose name was taken by the time its turn came is asked about with
    /// them. Cancel at the question keeps what was already copied, and says
    /// nothing.
    async fn run_and_ask(
        &self,
        scan: &ConflictScan,
        context: &OperationContext,
    ) -> Result<TransferOutcome, OpsError> {
        let progress = self.progress_reporter(&context.cancel);
        let first = run_free_items(scan, context, progress).await?;
        if first.cancelled() {
            return Ok(first.into_outcome(context));
        }
        let plan = first.plan();
        if !plan.has_conflicts() {
            return run_answered_items(&[], first, context, |_| {}).await;
        }
        let panel = self.panel_for_operation(&context.cancel);
        let Some(answers) = panel.ask_about_conflicts(&plan).await else {
            return Ok(first.into_outcome(context));
        };
        let progress = self.progress_reporter(&context.cancel);
        run_answered_items(&answers, first, context, progress).await
    }
}

/// The URIs of everything in the folder at `uri`, hidden items included,
/// links as themselves; the message to show when it cannot be listed.
async fn folder_items(uri: &str) -> Result<Vec<String>, String> {
    let folder = gtk::gio::File::for_uri(uri);
    let listing = folder
        .enumerate_children_future(
            "standard::name",
            gtk::gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gtk::glib::Priority::DEFAULT,
        )
        .await
        .map_err(|error| ox_core::system_error::message_of(&error))?;
    let mut items = Vec::new();
    loop {
        let batch = listing
            .next_files_future(256, gtk::glib::Priority::DEFAULT)
            .await
            .map_err(|error| ox_core::system_error::message_of(&error))?;
        if batch.is_empty() {
            return Ok(items);
        }
        items.extend(
            batch
                .iter()
                .map(|info| folder.child(info.name()).uri().to_string()),
        );
    }
}

/// Removes the folder at `uri` when it is empty; a folder that holds
/// anything is never removed (the file system refuses to), so nothing in
/// it is lost.
async fn remove_if_empty(uri: &str) -> Result<(), gtk::glib::Error> {
    gtk::gio::File::for_uri(uri)
        .delete_future(gtk::glib::Priority::DEFAULT)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A move leaves out the items already in the destination folder; a
    /// copy keeps them, to make "name - Copy".
    ///
    /// parity: OPS-026
    #[test]
    fn a_move_leaves_out_the_items_already_in_the_folder() {
        let items = |mode| IncomingItems {
            mode,
            uris: vec![
                "file:///tmp/target/a.txt".to_owned(),
                "file:///tmp/other/b.txt".to_owned(),
            ],
            destination_folder: "file:///tmp/target/".to_owned(),
        };
        let moved = items(TransferMode::Move).without_items_already_there();
        assert_eq!(
            moved.map(|moved| moved.uris),
            Some(vec!["file:///tmp/other/b.txt".to_owned()])
        );
        assert_eq!(
            items(TransferMode::Copy).without_items_already_there(),
            Some(items(TransferMode::Copy))
        );
        let only_there = IncomingItems {
            uris: vec!["file:///tmp/target/a.txt".to_owned()],
            ..items(TransferMode::Move)
        };
        assert_eq!(only_there.without_items_already_there(), None);
    }
}
