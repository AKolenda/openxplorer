// SPDX-License-Identifier: AGPL-3.0-only
//! The window actions of the file commands, and what keeps their enabled
//! state current.
//!
//! Each command that asks or waits runs as a task on the main loop, so a
//! dialog or a running operation never blocks the window. The commands
//! are enabled by [`super::availability`], which runs again whenever the
//! selection, the folder, the clipboard, the undo journal or the running
//! operation changes.

use std::future::Future;

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::clipboard::ClipboardMode;
use ox_core::ops::{JournalDirection, NewDocument, TemplateId};

use super::new_items::NewFile;
use super::opendocuments::is_offered;
use crate::window::actions::{plain_action, text_action};
use crate::window::window_action::WindowAction;
use crate::window::BrowserWindow;

/// An action that runs `task` on the main loop.
fn task_action<Task>(
    window_action: WindowAction,
    task: impl Fn(BrowserWindow) -> Task + 'static,
) -> gio::ActionEntry<BrowserWindow>
where
    Task: Future<Output = ()> + 'static,
{
    plain_action(window_action, move |window| {
        glib::spawn_future_local(task(window.clone()));
    })
}

/// An action on the location in its string target that runs `task` on
/// the main loop.
fn location_task_action<Task>(
    window_action: WindowAction,
    task: impl Fn(BrowserWindow, String) -> Task + 'static,
) -> gio::ActionEntry<BrowserWindow>
where
    Task: Future<Output = ()> + 'static,
{
    text_action(window_action, move |window, uri| {
        glib::spawn_future_local(task(window.clone(), uri.to_owned()));
    })
}

/// A New menu item that makes `document` in place.
fn new_document_action(
    window_action: WindowAction,
    document: NewDocument,
) -> gio::ActionEntry<BrowserWindow> {
    task_action(window_action, move |window| async move {
        // Rich Text Document only while an application opens RTF files.
        if is_offered(document) {
            window.create_new_file(NewFile::Document(document)).await;
        }
    })
}

impl BrowserWindow {
    /// Adds the file commands as window actions and their keys, and keeps
    /// their enabled state current. Returns the handlers on the undo
    /// journal and the clipboard, which outlive the window.
    pub(crate) fn install_file_actions(&self) -> [glib::SignalHandlerId; 2] {
        self.install_new_actions();
        self.install_edit_actions();
        self.install_folder_edit_actions();
        self.install_operation_actions();
        self.install_file_shortcuts();
        let journal = self.context().connect_journal_changed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || window.update_file_commands()
        ));
        let clipboard = self.follow_file_clipboard();
        self.update_file_commands();
        [journal, clipboard]
    }

    /// New ▸ Folder, Shortcut, the documents and the user's templates.
    /// The templates are read now and whenever the New menu opens.
    fn install_new_actions(&self) {
        self.watch_input();
        self.refresh_template_menu();
        if let Some(menu) = self.command_bar().new_menu_popover() {
            menu.connect_show(glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |_| window.refresh_template_menu()
            ));
        }
        self.add_action_entries([
            task_action(WindowAction::NewFolder, |window| async move {
                window.create_folder().await;
            }),
            task_action(WindowAction::NewFolderWithSelection, |window| async move {
                window.create_folder_with_selection().await;
            }),
            task_action(WindowAction::NewLink, |window| async move {
                window.create_link().await;
            }),
            new_document_action(WindowAction::NewBitmapImage, NewDocument::BitmapImage),
            new_document_action(WindowAction::NewRichTextDocument, NewDocument::RichTextDocument),
            new_document_action(WindowAction::NewTextDocument, NewDocument::TextDocument),
            new_document_action(WindowAction::NewCompressedFolder, NewDocument::CompressedFolder),
            // Only a type New offers now, while an application opens it.
            text_action(WindowAction::NewOpenDocument, |window, extension| {
                let document =
                    NewDocument::from_extension(extension).filter(|document| is_offered(*document));
                let Some(document) = document else {
                    return;
                };
                glib::spawn_future_local(glib::clone!(
                    #[weak]
                    window,
                    async move { window.create_new_file(NewFile::Document(document)).await }
                ));
            }),
            text_action(WindowAction::NewFromUserTemplate, |window, id| {
                let Ok(TemplateId::User(path)) = id.parse::<TemplateId>() else {
                    return;
                };
                glib::spawn_future_local(glib::clone!(
                    #[weak]
                    window,
                    async move { window.create_new_file(NewFile::Template(path)).await }
                ));
            }),
        ]);
    }

    /// Cut, Copy, Paste, Paste into folder, Rename, Delete, Shift+Delete
    /// and Duplicate.
    fn install_edit_actions(&self) {
        self.add_action_entries([
            plain_action(WindowAction::Cut, |window| {
                window.copy_selection(ClipboardMode::Cut);
            }),
            plain_action(WindowAction::Copy, |window| {
                window.copy_selection(ClipboardMode::Copy);
            }),
            task_action(WindowAction::Paste, |window| async move {
                window.paste(None).await;
            }),
            text_action(WindowAction::PasteInto, |window, folder| {
                let folder = folder.to_owned();
                glib::spawn_future_local(glib::clone!(
                    #[weak]
                    window,
                    async move { window.paste(Some(folder)).await }
                ));
            }),
            task_action(WindowAction::Rename, |window| async move {
                window.rename_selection().await;
            }),
            task_action(WindowAction::RenameItems, |window| async move {
                window.rename_items_selection().await;
            }),
            plain_action(WindowAction::BulkRename, BrowserWindow::bulk_rename_selection),
            // Shift held while Delete is clicked, in the command bar or a
            // menu, deletes permanently, as Shift+Delete does (OPS-016).
            // Shift is read on the click, not once the task runs.
            task_action(WindowAction::Trash, |window| {
                let permanently = window.shift_is_held();
                async move {
                    if permanently {
                        window.delete_selection_permanently().await;
                    } else {
                        window.delete_selection().await;
                    }
                }
            }),
            task_action(WindowAction::DeletePermanently, |window| async move {
                window.delete_selection_permanently().await;
            }),
            task_action(WindowAction::Duplicate, |window| async move {
                window.duplicate_selection().await;
            }),
        ]);
    }

    /// Cut, Copy, Paste, Rename…, Move to Trash and Delete permanently of
    /// the folder in the target, which the folder tree's menu runs
    /// (SIDE-028).
    fn install_folder_edit_actions(&self) {
        self.add_action_entries([
            text_action(WindowAction::CutFolder, |window, uri| {
                window.copy_folder_at(ClipboardMode::Cut, uri);
            }),
            text_action(WindowAction::CopyFolder, |window, uri| {
                window.copy_folder_at(ClipboardMode::Copy, uri);
            }),
            location_task_action(WindowAction::PasteIntoFolder, |window, uri| async move {
                window.paste_into(&uri).await;
            }),
            location_task_action(WindowAction::RenameFolder, |window, uri| async move {
                window.rename_folder_at(&uri).await;
            }),
            location_task_action(WindowAction::TrashFolder, |window, uri| {
                let permanently = window.shift_is_held();
                async move {
                    if permanently {
                        window.delete_permanently_at(&uri).await;
                    } else {
                        window.trash_dropped(vec![uri]).await;
                    }
                }
            }),
            location_task_action(WindowAction::DeleteFolder, |window, uri| async move {
                window.delete_permanently_at(&uri).await;
            }),
        ]);
    }

    /// Undo, Redo, Cancel and the Recycle Bin's commands.
    fn install_operation_actions(&self) {
        self.add_action_entries([
            task_action(WindowAction::Undo, |window| async move {
                window.walk_journal(JournalDirection::Undo).await;
            }),
            task_action(WindowAction::Redo, |window| async move {
                window.walk_journal(JournalDirection::Redo).await;
            }),
            plain_action(WindowAction::CancelOperation, BrowserWindow::cancel_operation),
            task_action(WindowAction::Restore, |window| async move {
                window.restore_selected_items().await;
            }),
            task_action(WindowAction::RestoreAllItems, |window| async move {
                window.restore_all_items().await;
            }),
            task_action(WindowAction::EmptyRecycleBin, |window| async move {
                window.empty_recycle_bin().await;
            }),
            task_action(WindowAction::EmptyTrash, |window| async move {
                window.empty_trash().await;
            }),
            plain_action(WindowAction::ClearRecentFiles, |window| {
                window.context().clear_recent_files();
            }),
        ]);
    }
}
