// SPDX-License-Identifier: AGPL-3.0-only
//! Changing an archive opened like a folder (ARC-030), as Windows 11 File
//! Explorer changes a "Compressed (zipped) Folder": New ▸ Folder, Paste
//! and dropped items copy in, Rename (F2) renames in place, and Delete
//! removes members after asking, always, since what leaves an archive
//! goes to no Recycle Bin and no Undo brings it back. Undo after any of
//! these says so, and never reverses an older operation instead.
//!
//! Windows does this for ZIP files; the app does it for TAR (plain,
//! gzip, bzip2, XZ) and 7z archives as well, the owner's decision (rule
//! 2 of `native/docs/ui-spec.md` §1.2). RAR and ISO archives, `.tar.zst`
//! and archives on shares and devices stay read-only. Each change writes
//! the archive again in the background through
//! [`ox_core::archive::ArchiveEditor`], with the progress window and its
//! Cancel, then lists the folder again.

use gtk::subclass::prelude::*;

use ox_core::archive::{can_edit_archive, ArchiveEdit, ArchiveEditor, ArchiveError, EditedArchive};
use ox_core::entry::EntryKind;
use ox_core::location::ArchiveLocation;
use ox_core::ops::{permanent_delete_confirmation, DeleteSubject, FinalChange};
use ox_core::transfer::Cancellation;

use super::file_ops::OperationStart;
use super::transfer_panel::TransferKind;
use super::BrowserWindow;
use crate::dialog::Dialog;
use crate::window::ButtonStyle;

/// The title of the message that says an edit failed.
const NOT_CHANGED: &str = crate::i18n::message_id("The archive was not changed");

/// Said when a drive is pasted or dropped into an archive.
const DRIVE_REFUSED: &str = crate::i18n::message_id(
    "A whole drive cannot be added to an archive. Open the drive and choose its items.",
);

/// The name a new folder starts with, as in any folder.
const NEW_FOLDER_NAME: &str = crate::i18n::message_id("New folder");

/// Whether `uri` is a folder inside an archive the app can change.
pub(crate) fn is_editable_archive_folder(uri: &str) -> bool {
    ArchiveLocation::from_uri(uri)
        .is_some_and(|inside| inside.is_folder() && can_edit_archive(&inside.archive_uri))
}

/// The first of `base`, `base (2)`, `base (3)`… that `taken` does not
/// hold, ignoring case, as Windows numbers a new folder.
fn free_name(base: &str, taken: &[String]) -> String {
    let is_taken = |name: &str| {
        taken
            .iter()
            .any(|other| other.to_lowercase() == name.to_lowercase())
    };
    if !is_taken(base) {
        return base.to_owned();
    }
    (2..=u32::MAX)
        .map(|number| format!("{base} ({number})"))
        .find(|name| !is_taken(name))
        .unwrap_or_else(|| base.to_owned())
}

impl BrowserWindow {
    /// The folder inside an archive the tab shows, when the app can change
    /// that archive.
    pub(super) fn shown_editable_archive(&self) -> Option<ArchiveLocation> {
        let shown = self.current_uri()?;
        is_editable_archive_folder(&shown)
            .then(|| ArchiveLocation::from_uri(&shown))
            .flatten()
    }

    /// New ▸ Folder inside an archive: adds "New folder" (or the next
    /// free numbered name), then selects it and renames it in place, as
    /// in any folder.
    pub(super) async fn create_archive_folder(&self, inside: ArchiveLocation) {
        let model = self.folder_pane().model();
        let taken: Vec<String> = (0..model.n_items())
            .filter_map(|position| model.item(position))
            .map(|item| item.entry().name.clone())
            .collect();
        let name = free_name(ox_core::i18n::gettext_static(NEW_FOLDER_NAME), &taken);
        let edit = ArchiveEdit::CreateFolder {
            folder: inside.listing_prefix(),
            name,
        };
        let start = self.operation_start();
        if let Some(edited) = self.run_archive_edit(&inside, edit).await {
            if !self.is_in_use_since(&start) {
                if let Some(tab) = self.imp().session.borrow_mut().active_mut() {
                    tab.renames_selection = true;
                }
            }
            self.show_archive_changes(&inside, &edited, &start);
        }
    }

    /// Paste or a drop into the folder `folder` inside an archive: copies
    /// the items at `uris` into it. A cut is copied too, and its items
    /// stay where they are, so nothing is lost if the archive cannot take
    /// them.
    pub(super) async fn add_to_archive(&self, uris: Vec<String>, folder: &str) {
        let Some(inside) = ArchiveLocation::from_uri(folder).filter(|_| is_editable_archive_folder(folder))
        else {
            return;
        };
        if uris.is_empty() {
            return;
        }
        // Safety rule "a drive is never copied whole": a drive root is
        // refused before anything is written, as no shortcut can stand
        // for it inside an archive.
        if !self.split_drives(&uris).drives.is_empty() {
            self.show_message(ox_core::i18n::gettext_static(DRIVE_REFUSED));
            return;
        }
        let start = self.start_of(&uris);
        let edit = ArchiveEdit::AddItems {
            uris,
            folder: inside.listing_prefix(),
        };
        if let Some(edited) = self.run_archive_edit(&inside, edit).await {
            self.show_archive_changes(&inside, &edited, &start);
            if !edited.left_out.is_empty() {
                let created = ox_core::archive::CreatedArchive {
                    uri: edited.uri.clone(),
                    name: String::new(),
                    item_count: 0,
                    left_out: edited.left_out.clone(),
                };
                if let Some(text) = crate::archive_view::left_out_text(&created) {
                    self.show_result_dialog(
                        &ox_core::i18n::gettext(crate::archive_view::ITEMS_LEFT_OUT),
                        &text,
                    );
                }
            }
        }
    }

    /// Delete and Shift+Delete inside an archive: asks, always, then
    /// removes the selected members.
    pub(super) async fn delete_archive_members(&self, inside: ArchiveLocation) {
        let selected: Vec<(String, bool)> = self
            .folder_pane()
            .model()
            .selected_items()
            .iter()
            .filter_map(|item| {
                let entry = item.entry();
                let member = ArchiveLocation::from_uri(&entry.uri)?;
                let is_inside = member.archive_uri == inside.archive_uri && !member.member.is_empty();
                is_inside.then(|| (member.member, entry.kind == EntryKind::Directory))
            })
            .collect();
        let Some((_, first_is_folder)) = selected.first() else {
            return;
        };
        let subject = DeleteSubject::of(selected.len(), *first_is_folder);
        if !self.confirms_archive_delete(subject).await {
            return;
        }
        let members = selected.into_iter().map(|(member, _)| member).collect();
        let edit = ArchiveEdit::DeleteMembers { members };
        let start = self.operation_start();
        if let Some(edited) = self.run_archive_edit(&inside, edit).await {
            self.show_archive_changes(&inside, &edited, &start);
        }
    }

    /// Asks before items inside an archive are deleted, which is for
    /// good: the app's question before a permanent delete, with its
    /// caption ([`permanent_delete_confirmation`]). Yes has focus, No and
    /// Escape keep the items.
    async fn confirms_archive_delete(&self, subject: DeleteSubject) -> bool {
        let confirmation = permanent_delete_confirmation(subject);
        let dialog = Dialog::message_box_showing(
            self,
            confirmation.title,
            &confirmation.body,
            ox_core::windows_icons::IconRole::DeleteConfirmation,
        );
        let yes = dialog.add_button(&ox_core::i18n::gettext("Yes"), ButtonStyle::Accent);
        let no = dialog.add_button(&ox_core::i18n::gettext("No"), ButtonStyle::Bordered);
        dialog.also_press_with(yes, 'y');
        dialog.also_press_with(no, 'n');
        dialog.press_with_letters_alone();
        dialog.open();
        let answer = dialog.next_response().await;
        dialog.finish();
        answer == Some(yes)
    }

    /// Renames the member at `uri` inside an archive to `name`; the
    /// member's location under its new name, or the message to show.
    pub(super) async fn rename_archive_member(&self, uri: &str, name: &str) -> Result<String, String> {
        let item = ArchiveLocation::from_uri(uri).ok_or_else(Self::not_renamed_message)?;
        let Some(inside) = item.parent() else {
            return Err(Self::not_renamed_message());
        };
        let edit = ArchiveEdit::RenameMember {
            member: item.member.clone(),
            new_name: name.to_owned(),
        };
        match self.archive_edit_result(&inside, edit).await {
            Some(Ok(edited)) => {
                let renamed = edited.changed.first().cloned().unwrap_or(item.member);
                self.reload_tabs_showing_archive(&inside.archive_uri);
                Ok(inside.member(&renamed).uri())
            }
            Some(Err(ArchiveError::Cancelled)) | None => Err(Self::not_renamed_message()),
            Some(Err(error)) => Err(error.to_string()),
        }
    }

    /// Runs `edit` on the archive `inside` is in, with the progress window;
    /// the finished edit, or `None` after a failure the user was told
    /// about, a cancellation or a refusal to start.
    async fn run_archive_edit(&self, inside: &ArchiveLocation, edit: ArchiveEdit) -> Option<EditedArchive> {
        match self.archive_edit_result(inside, edit).await? {
            Ok(edited) => Some(edited),
            // Windows Explorer says nothing after Cancel.
            Err(ArchiveError::Cancelled) => {
                self.reload_tabs_showing_archive(&inside.archive_uri);
                None
            }
            Err(error) => {
                self.reload_tabs_showing_archive(&inside.archive_uri);
                self.show_result_dialog(ox_core::i18n::gettext_static(NOT_CHANGED), &error.to_string());
                None
            }
        }
    }

    /// Runs `edit` in the background, or `None` when another operation
    /// runs or writes are refused, which the user is told.
    async fn archive_edit_result(
        &self,
        inside: &ArchiveLocation,
        edit: ArchiveEdit,
    ) -> Option<Result<EditedArchive, ArchiveError>> {
        if !self.may_start_archive_operation() {
            return None;
        }
        let cancel = Cancellation::new();
        let label = ox_core::i18n::gettext("Updating the archive…");
        if !self.claim_transfer_panel(TransferKind::Archive, &label, &cancel) {
            return None;
        }
        self.update_archive_actions();
        let editor = ArchiveEditor::new()
            .with_write_guard(self.context().write_guard())
            .with_progress(self.progress_reporter(&cancel));
        #[cfg(test)]
        crate::test_support::held::wait_while_held(crate::test_support::held::ENDING).await;
        let result = editor
            .edit_in_background(inside.archive_uri.clone(), edit, cancel)
            .await;
        self.finish_archive_operation();
        self.update_file_commands();
        // Undo cannot take the change back, and must not take an older step
        // for it: it stops here and says so.
        if result.as_ref().is_ok_and(|edited| edited.is_changed) {
            self.context().record_final(FinalChange::InArchive {
                archive_uri: inside.archive_uri.clone(),
            });
        }
        Some(result)
    }

    /// Lists the archive's folders again, selecting what the edit added or
    /// renamed in the tab that shows `inside`, unless the user moved on since
    /// `start`, when the edit was asked for ([`Self::show_result`]). An item
    /// deleted here is gone for good, so this matters more than in a folder.
    fn show_archive_changes(&self, inside: &ArchiveLocation, edited: &EditedArchive, start: &OperationStart) {
        if let Some(previous) = &edited.previous_left_at {
            let text = ox_core::i18n::format_message(
                "The archive was changed, but its previous copy could not be removed from {location}.",
                &[("location", previous)],
            );
            self.show_message(&text);
        }
        let shown = self.current_uri();
        let selected: Vec<String> = edited
            .changed
            .iter()
            .map(|member| inside.member(member).uri())
            .collect();
        if shown.is_some_and(|shown| ox_core::location::same_location(&shown, &inside.uri())) {
            self.show_archive_result(selected, start);
        }
        self.reload_tabs_showing_archive(&inside.archive_uri);
    }

    /// Lists the active tab's folder inside an archive again once a change of
    /// `start` ended, selecting `uris`, what it left there, as
    /// [`Self::show_result`] does. A change that left nothing, such as a
    /// delete, changes nothing about what is selected. No search cache covers
    /// what is inside an archive, so none is told.
    pub(in crate::window) fn show_archive_result(&self, uris: Vec<String>, start: &OperationStart) {
        if uris.is_empty() {
            self.list_again_as_it_is(start);
        } else {
            self.list_again_selecting(uris, start);
        }
    }

    /// Lists again every tab that shows a folder of the archive at
    /// `archive_uri`, in every window, but this window's active one, which
    /// reloads with its selection. Nothing watches the inside of an
    /// archive, so no other window would hear of the change.
    pub(in crate::window) fn reload_tabs_showing_archive(&self, archive_uri: &str) {
        for window in self.browser_windows() {
            let is_this = window == *self;
            let tabs: Vec<_> = {
                let session = window.imp().session.borrow();
                let active = session.active_id().filter(|_| is_this);
                session
                    .panes()
                    .filter(|tab| {
                        ArchiveLocation::from_uri(tab.uri())
                            .is_some_and(|shown| shown.archive_uri == archive_uri)
                    })
                    .map(|tab| tab.id)
                    .filter(|id| Some(*id) != active)
                    .collect()
            };
            for id in tabs {
                if is_this {
                    window.load_tab(id, super::loading::LoadMode::Reload);
                } else {
                    window.folder_changed(id);
                }
            }
        }
    }
}
