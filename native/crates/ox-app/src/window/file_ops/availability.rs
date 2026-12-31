// SPDX-License-Identifier: AGPL-3.0-only
//! When each file command is enabled (CMD-002).
//!
//! Ports `updateToolbar` in `v2.0.0:desktop/ui/app.js`. The rules read a few
//! facts about the selection, the folder and the running operation
//! ([`CommandFacts`]) and decide each [`FileCommand`]; the window gathers
//! the facts and enables the window actions, so the command bar, the
//! menus and the keyboard shortcuts all follow the same rules. The Python
//! rules, word for word:
//!
//! - Copy: something is selected, every selected item can be operated on,
//!   and no operation runs.
//! - Cut and Delete: as Copy, and nothing selected is read-only.
//! - Rename: as Cut, with exactly one item selected. The native app also
//!   takes several: F2 gives them one numbered name, as Windows Explorer
//!   does (OPS-050), and Rename items… (the same command) opens the batch
//!   rename (OPS-014).
//! - Paste: a file clipboard, or a picture to write as one new file
//!   (CLIP-015), no search, no operation, every selected item operable, and
//!   a writable folder.
//! - New: no search, no operation, and a writable folder.
//!
//! The commands the Python app did not have follow the nearest rule:
//! Shift+Delete and Duplicate as Delete, Undo and Redo while no operation
//! runs, and the Recycle Bin's Restore, Restore all items and Empty
//! inside it, the last two while it holds items. In the Recycle
//! Bin, Cut, Copy, Rename and Duplicate are off: its items can only be
//! restored or deleted.

use gtk::gio::prelude::FileExt;
use gtk::subclass::prelude::*;
use ox_core::location::{
    is_archive_location, is_cloud_location, same_location, smb_share_of, LocationContext, TRASH_URI,
};
use ox_core::ops::JournalDirection;

use crate::folder_view::item::FileItem;
use crate::folder_view::model::AddressFactsOfAll;
use crate::window::command_bar::RestoreTarget;
use crate::window::window_action::WindowAction;
use crate::window::BrowserWindow;

use super::ClipboardKind;

/// Whether the drive at a folder's address may be another one, or the same
/// one changed, since it was last asked whether it is read-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::window) enum DriveMayHaveChanged {
    /// The folder was listed again, or its drive or share mounted again.
    Yes,
    /// The window only went to another folder.
    No,
}

/// How long a folder of a share is shown before the share is asked whether
/// it is read-only.
const SHARE_REST: std::time::Duration = std::time::Duration::from_secs(1);

/// How long an answer about a folder's file system is waited for. A share
/// that takes longer is asked again when it has listed the folder.
const FILE_SYSTEM_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether the file system of `folder` is read-only; `None` if it does not
/// say. A path is asked about on a thread of its own, not on one of the few
/// that GIO shares out: each folder opened on a mounted share that stopped
/// answering would keep one of them, and the tenth would leave none for
/// the file operations.
async fn is_on_read_only_file_system(folder: gtk::gio::File) -> Option<bool> {
    let attribute = gtk::gio::FILE_ATTRIBUTE_FILESYSTEM_READONLY;
    if folder.is_native() {
        let uri = folder.uri();
        let asked = uri.clone();
        crate::bounded_io::look_for(&uri, FILE_SYSTEM_WAIT, move || {
            let info =
                gtk::gio::File::for_uri(&asked).query_filesystem_info(attribute, gtk::gio::Cancellable::NONE);
            info.ok().map(|info| info.boolean(attribute))
        })
        .await
        .flatten()
    } else {
        // GVfs answers these over D-Bus, which takes no thread.
        let asked = folder.query_filesystem_info_future(attribute, gtk::glib::Priority::DEFAULT);
        asked.await.ok().map(|info| info.boolean(attribute))
    }
}

/// A command whose enabled state these rules decide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileCommand {
    /// Every item of the New menu, and the menu itself.
    New,
    /// New folder with selection (Ctrl+Alt+N).
    NewFolderWithSelection,
    /// Cut (Ctrl+X).
    Cut,
    /// Copy (Ctrl+C).
    Copy,
    /// Paste (Ctrl+V).
    Paste,
    /// Paste into the one selected folder (CMD-019).
    PasteInto,
    /// Rename (F2).
    Rename,
    /// Delete: Move to Trash, or Delete permanently without a Trash.
    Delete,
    /// Shift+Delete.
    DeletePermanently,
    /// Duplicate.
    Duplicate,
    /// Undo (Ctrl+Z).
    Undo,
    /// Redo (Ctrl+Shift+Z).
    Redo,
    /// Restore, in the Recycle Bin.
    Restore,
    /// Restore all items, in the Recycle Bin.
    RestoreAll,
    /// Empty Recycle Bin.
    EmptyRecycleBin,
    /// Cancel on the transfer panel.
    CancelOperation,
}

impl FileCommand {
    /// Every command, for enabling them all at once.
    pub(crate) const ALL: [FileCommand; 16] = [
        FileCommand::New,
        FileCommand::NewFolderWithSelection,
        FileCommand::Cut,
        FileCommand::Copy,
        FileCommand::Paste,
        FileCommand::PasteInto,
        FileCommand::Rename,
        FileCommand::Delete,
        FileCommand::DeletePermanently,
        FileCommand::Duplicate,
        FileCommand::Undo,
        FileCommand::Redo,
        FileCommand::Restore,
        FileCommand::RestoreAll,
        FileCommand::EmptyRecycleBin,
        FileCommand::CancelOperation,
    ];

    /// The window actions the command enables and disables.
    pub(crate) const fn actions(self) -> &'static [WindowAction] {
        match self {
            FileCommand::New => &[
                WindowAction::NewFolder,
                WindowAction::NewLink,
                WindowAction::NewBitmapImage,
                WindowAction::NewRichTextDocument,
                WindowAction::NewTextDocument,
                WindowAction::NewCompressedFolder,
                WindowAction::NewOpenDocument,
                WindowAction::NewFromUserTemplate,
                WindowAction::ShowNewMenu,
            ],
            FileCommand::NewFolderWithSelection => &[WindowAction::NewFolderWithSelection],
            FileCommand::Cut => &[WindowAction::Cut],
            FileCommand::Copy => &[WindowAction::Copy],
            FileCommand::Paste => &[WindowAction::Paste],
            FileCommand::PasteInto => &[WindowAction::PasteInto],
            FileCommand::Rename => &[
                WindowAction::Rename,
                WindowAction::RenameItems,
                WindowAction::BulkRename,
            ],
            FileCommand::Delete => &[WindowAction::Trash],
            FileCommand::DeletePermanently => &[WindowAction::DeletePermanently],
            FileCommand::Duplicate => &[WindowAction::Duplicate],
            FileCommand::Undo => &[WindowAction::Undo],
            FileCommand::Redo => &[WindowAction::Redo],
            FileCommand::Restore => &[WindowAction::Restore],
            FileCommand::RestoreAll => &[WindowAction::RestoreAllItems],
            FileCommand::EmptyRecycleBin => &[WindowAction::EmptyRecycleBin],
            FileCommand::CancelOperation => &[WindowAction::CancelOperation],
        }
    }
}

/// What the selection is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SelectionFacts {
    /// How many items are selected.
    pub(crate) count: usize,
    /// Some selected item cannot be operated on: a share or device root,
    /// or a virtual entry (`canOperate`).
    pub(crate) has_inoperable: bool,
    /// Some selected item is in a read-only previous version
    /// (`readonlyLocation`).
    pub(crate) has_read_only: bool,
    /// Some selected item is a row of Recent files, which may be copied,
    /// not cut, duplicated, renamed or deleted.
    pub(crate) has_recent: bool,
}

/// What the folder the tab shows is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent fact that updateToolbar reads, not a state"
)]
pub(crate) struct FolderFacts {
    /// New and Paste may create items in it (`writableLocation`).
    pub(crate) is_writable: bool,
    /// The search box filters it (`state.query`).
    pub(crate) is_searching: bool,
    /// It is the Recycle Bin itself.
    pub(crate) is_recycle_bin: bool,
    /// It shows at least one item, or it is the Recycle Bin and holds
    /// items a search hides.
    pub(crate) has_items: bool,
    /// It is inside a ZIP opened like a folder, read-only (ARC-026).
    pub(crate) is_zip: bool,
    /// It is inside an archive the app can change: a ZIP, TAR or 7z on
    /// this PC (ARC-030).
    pub(crate) is_editable_archive: bool,
    /// Its drive's file system may not be written, as a write-protected
    /// USB stick's.
    pub(crate) is_on_read_only_drive: bool,
    /// It is on Google Drive or `OneDrive`, read-only for now (DEV-013).
    pub(crate) is_cloud: bool,
}

/// Everything the rules read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent fact that updateToolbar reads, not a state"
)]
pub(crate) struct CommandFacts {
    /// The selection.
    pub(crate) selection: SelectionFacts,
    /// The folder.
    pub(crate) folder: FolderFacts,
    /// An operation runs or a paste is being planned (`state.operation`).
    pub(crate) is_busy: bool,
    /// What the desktop's clipboard holds: files, a picture or nothing
    /// (`state.clipboard`, CLIP-009, CLIP-015).
    pub(crate) clipboard: ClipboardKind,
    /// Undo has something to reverse.
    pub(crate) can_undo: bool,
    /// Redo has something to take back.
    pub(crate) can_redo: bool,
    /// A drive's tile is selected on This PC, which Copy copies: a paste
    /// of it makes a shortcut to the drive, as in Windows Explorer.
    pub(crate) drive_selected: bool,
    /// Whether a row of Home's Recent or Favorites is selected, whose file
    /// Copy acts on (HOME-036).
    pub(crate) home_file_selected: bool,
    /// Whether that row is a Favorites row, whose file Cut, Rename and
    /// Delete also act on; Windows 11 offers none of them on a Recent row
    /// (checked on Windows 11, 2026-11-22).
    pub(crate) home_file_changeable: bool,
    /// Settings' "Commands from other Linux file managers" is on, which
    /// New folder with selection needs (OPS-052).
    pub(crate) linux_file_manager_commands: bool,
}

impl CommandFacts {
    /// Whether `command` is enabled.
    pub(crate) fn allows(&self, command: FileCommand) -> bool {
        let selection = self.selection;
        let folder = self.folder;
        // `busy` in updateToolbar: an operation runs, or an item cannot be
        // operated on.
        let busy = self.is_busy || selection.has_inoperable;
        let can_copy = selection.count > 0 && !busy && !folder.is_recycle_bin;
        let can_change = selection.count > 0 && !busy && !selection.has_read_only;
        if folder.is_zip && folder.is_editable_archive {
            return self.allows_in_archive(command);
        }
        match command {
            FileCommand::New => {
                !folder.is_searching && !self.is_busy && folder.is_writable && !folder.is_on_read_only_drive
            }
            FileCommand::NewFolderWithSelection => {
                self.linux_file_manager_commands
                    && !folder.is_searching
                    && !self.is_busy
                    && folder.is_writable
                    && !folder.is_on_read_only_drive
                    && selection.count > 0
                    && !selection.has_inoperable
                    && !selection.has_read_only
                    && !selection.has_recent
                    && !folder.is_recycle_bin
            }
            FileCommand::Copy => {
                can_copy || ((self.drive_selected || self.home_file_selected) && !self.is_busy)
            }
            FileCommand::Cut | FileCommand::Rename => {
                (can_copy && !selection.has_read_only && !selection.has_recent)
                    || (self.home_file_changeable && !self.is_busy)
            }
            FileCommand::Duplicate => can_copy && !selection.has_read_only && !selection.has_recent,
            FileCommand::Delete | FileCommand::DeletePermanently => {
                (can_change && !selection.has_recent) || (self.home_file_changeable && !self.is_busy)
            }
            FileCommand::Paste => {
                self.clipboard.is_pasteable() && !folder.is_searching && !busy && folder.is_writable
            }
            // The selected folder is the destination, so a search does not
            // matter; whether it takes items is checked when pasting.
            FileCommand::PasteInto => {
                let is_one_item = selection.count == 1 && !selection.has_read_only;
                self.clipboard.is_pasteable() && !busy && !folder.is_recycle_bin && is_one_item
            }
            FileCommand::Undo => self.can_undo && !self.is_busy,
            FileCommand::Redo => self.can_redo && !self.is_busy,
            FileCommand::Restore => folder.is_recycle_bin && can_change,
            FileCommand::RestoreAll | FileCommand::EmptyRecycleBin => {
                folder.is_recycle_bin && folder.has_items && !self.is_busy
            }
            FileCommand::CancelOperation => self.is_busy,
        }
    }

    /// Whether `command` is enabled inside an archive the app can change
    /// (ARC-030): New ▸ Folder, Paste, Rename of one item and Delete, as
    /// Windows 11 offers them in a zipped folder; Cut, Duplicate and the
    /// app's extra commands stay off, as its items are not files on disk.
    fn allows_in_archive(&self, command: FileCommand) -> bool {
        let selection = self.selection;
        let idle = !self.is_busy && !selection.has_inoperable;
        match command {
            FileCommand::New => !self.is_busy && !self.folder.is_searching,
            FileCommand::Paste => {
                self.clipboard == ClipboardKind::Files && !self.is_busy && !self.folder.is_searching
            }
            FileCommand::Copy | FileCommand::Delete | FileCommand::DeletePermanently => {
                selection.count > 0 && idle
            }
            FileCommand::Rename => selection.count == 1 && idle,
            FileCommand::Undo => self.can_undo && !self.is_busy,
            FileCommand::Redo => self.can_redo && !self.is_busy,
            FileCommand::CancelOperation => self.is_busy,
            FileCommand::Cut
            | FileCommand::Duplicate
            | FileCommand::NewFolderWithSelection
            | FileCommand::PasteInto
            | FileCommand::Restore
            | FileCommand::RestoreAll
            | FileCommand::EmptyRecycleBin => false,
        }
    }

    /// Why `command` is disabled, in the words a menu item's accessible
    /// description or a command bar button's tooltip gives; `None` while
    /// it is enabled.
    pub(crate) fn refusal(&self, command: FileCommand) -> Option<&'static str> {
        if self.allows(command) {
            return None;
        }
        let selection = self.selection;
        let folder = self.folder;
        let reason = match command {
            FileCommand::CancelOperation => ox_core::i18n::gettext_static("No file operation is running."),
            FileCommand::NewFolderWithSelection if !self.linux_file_manager_commands => {
                ox_core::i18n::gettext_static(
                    "Turn on Commands from other Linux file managers in Settings to use this.",
                )
            }
            FileCommand::Undo if !self.can_undo => ox_core::i18n::gettext_static("Nothing to undo."),
            FileCommand::Redo if !self.can_redo => ox_core::i18n::gettext_static("Nothing to redo."),
            // A picture is pasted as a file (CLIP-015); text, as in
            // Windows Explorer, is nothing to paste.
            FileCommand::Paste | FileCommand::PasteInto if self.clipboard == ClipboardKind::TooLarge => {
                ox_core::i18n::gettext_static(ox_core::clipboard::TOO_LARGE_TO_PASTE)
            }
            FileCommand::Paste | FileCommand::PasteInto if !self.clipboard.is_pasteable() => {
                ox_core::i18n::gettext_static("Nothing to paste here.")
            }
            FileCommand::Restore | FileCommand::RestoreAll if !folder.is_recycle_bin => {
                ox_core::i18n::gettext_static("Only items in the Recycle Bin can be restored.")
            }
            FileCommand::EmptyRecycleBin if !folder.is_recycle_bin => {
                ox_core::i18n::gettext_static("This is not the Recycle Bin.")
            }
            FileCommand::RestoreAll | FileCommand::EmptyRecycleBin if !folder.has_items => {
                ox_core::i18n::gettext_static("The Recycle Bin is empty.")
            }
            _ if self.is_busy => {
                ox_core::i18n::gettext_static("Wait for the running file operation to finish.")
            }
            FileCommand::New | FileCommand::NewFolderWithSelection | FileCommand::Paste
                if folder.is_searching =>
            {
                ox_core::i18n::gettext_static("Clear the search to add items to this folder.")
            }
            FileCommand::Paste if folder.is_zip && folder.is_editable_archive => {
                ox_core::i18n::gettext_static("Only files and folders can be pasted into an archive.")
            }
            FileCommand::New | FileCommand::NewFolderWithSelection | FileCommand::Paste
                if folder.is_zip && !folder.is_editable_archive =>
            {
                ox_core::i18n::gettext_static("An archive is read-only. Extract it to add items.")
            }
            FileCommand::New | FileCommand::NewFolderWithSelection | FileCommand::Paste
                if folder.is_cloud =>
            {
                ox_core::i18n::gettext_static(
                    "Google Drive and OneDrive are read-only for now. Copy items to this PC to change them.",
                )
            }
            FileCommand::New => ox_core::i18n::gettext_static("This folder is read-only."),
            FileCommand::NewFolderWithSelection if folder.is_recycle_bin => {
                ox_core::i18n::gettext_static("Items in the Recycle Bin can only be restored or deleted.")
            }
            FileCommand::NewFolderWithSelection if !folder.is_writable || folder.is_on_read_only_drive => {
                ox_core::i18n::gettext_static("This folder is read-only.")
            }
            FileCommand::Paste if !selection.has_inoperable => {
                ox_core::i18n::gettext_static("This folder is read-only.")
            }
            FileCommand::PasteInto if selection.count != 1 => {
                ox_core::i18n::gettext_static("Select one folder to paste into.")
            }
            _ if selection.count == 0 => ox_core::i18n::gettext_static("Select an item first."),
            _ if selection.has_inoperable => {
                ox_core::i18n::gettext_static("Drives, shares and virtual items cannot be changed here.")
            }
            FileCommand::Cut
            | FileCommand::Duplicate
            | FileCommand::NewFolderWithSelection
            | FileCommand::Rename
            | FileCommand::Delete
            | FileCommand::DeletePermanently
                if selection.has_recent =>
            {
                ox_core::i18n::gettext_static("Items in Recent files can be opened and copied, not changed.")
            }
            FileCommand::Copy | FileCommand::Cut | FileCommand::Rename | FileCommand::Duplicate
                if folder.is_recycle_bin =>
            {
                ox_core::i18n::gettext_static("Items in the Recycle Bin can only be restored or deleted.")
            }
            FileCommand::Rename if folder.is_zip && folder.is_editable_archive && selection.count > 1 => {
                ox_core::i18n::gettext_static("Rename one item at a time.")
            }
            _ if folder.is_zip && folder.is_editable_archive => ox_core::i18n::gettext_static(
                "Items in an archive can be copied, renamed or deleted. Extract them to do more.",
            ),
            _ if selection.has_read_only && folder.is_zip => ox_core::i18n::gettext_static(
                "Items in an archive are read-only. Copy them out or use Extract all.",
            ),
            _ if selection.has_read_only && folder.is_cloud => ox_core::i18n::gettext_static(
                "Google Drive and OneDrive are read-only for now. Copy items to this PC to change them.",
            ),
            _ if selection.has_read_only => ox_core::i18n::gettext_static("A previous version is read-only."),
            _ => ox_core::i18n::gettext_static("Rename one item at a time."),
        };
        Some(reason)
    }
}

/// Whether the jobs that run keep `command` waiting.
///
/// A copy, a cut and a paste of a file list queue behind them, up to
/// [`MAX_JOBS`](super::jobs::MAX_JOBS). A picture is written as the
/// window's own quick write, which runs only while no job does, so such a
/// paste waits for them instead: enabled, it would do nothing (CLIP-015).
fn waits_for_running_jobs(command: FileCommand, clipboard: ClipboardKind, jobs: usize) -> bool {
    match command {
        FileCommand::Copy | FileCommand::Cut => false,
        FileCommand::Paste | FileCommand::PasteInto if clipboard != ClipboardKind::Files => true,
        FileCommand::Paste
        | FileCommand::PasteInto
        | FileCommand::Delete
        | FileCommand::DeletePermanently => jobs >= super::jobs::MAX_JOBS,
        _ => true,
    }
}

/// The facts about `items`, the selected items, whose addresses say
/// `addresses` (`canOperate` and `readonlyLocation` in app.js).
pub(crate) fn selection_facts(
    items: &[FileItem],
    addresses: AddressFactsOfAll,
    locations: &LocationContext,
) -> SelectionFacts {
    // What each item's address says is worked out once per item and once
    // per selection, so updating the commands for 100,000 selected items
    // does not read 100,000 addresses each time.
    let in_snapshot_root = !locations.snapshot_roots.is_empty()
        && items
            .iter()
            .any(|item| locations.is_snapshot_location(&item.entry().uri));
    SelectionFacts {
        count: items.len(),
        has_inoperable: addresses.has_inoperable,
        has_read_only: addresses.has_read_only || in_snapshot_root,
        // Its Cut, Duplicate, Rename and Delete are refused.
        has_recent: addresses.has_recent,
    }
}

impl BrowserWindow {
    /// True while the folder shown could not be read ("This location is
    /// unavailable"): its listing failed, or it is listed again from that
    /// page and has not been read yet. It takes no new items then, as it
    /// takes no drop.
    pub(crate) fn shown_folder_is_unreadable(&self) -> bool {
        let failed = {
            let session = self.imp().session.borrow();
            session.active().is_some_and(|tab| tab.error.is_some())
        };
        failed || self.folder_pane().shows_unavailable_page()
    }

    /// What Restore in the command bar restores while the tab shows the
    /// Recycle Bin: the selected items, else all of them; `None` elsewhere.
    fn recycle_bin_restore_target(&self) -> Option<RestoreTarget> {
        let facts = self.command_facts();
        facts
            .folder
            .is_recycle_bin
            .then_some(if facts.selection.count > 0 {
                RestoreTarget::SelectedItems
            } else {
                RestoreTarget::AllItems
            })
    }

    /// The facts the rules read now.
    pub(crate) fn command_facts(&self) -> CommandFacts {
        let model = self.folder_pane().model();
        let locations = self.imp().locations.borrow();
        let folder_uri = self.current_uri().unwrap_or_default();
        let listing_failed = self.shown_folder_is_unreadable();
        let is_recycle_bin = same_location(&folder_uri, TRASH_URI);
        let folder = FolderFacts {
            is_writable: locations.is_writable_location(&folder_uri) && !listing_failed,
            is_searching: self.is_searching(),
            is_recycle_bin,
            // A search in the Recycle Bin hides items it still holds,
            // which Restore all items and Empty Recycle Bin act on.
            has_items: model.n_items() > 0
                || (is_recycle_bin && self.is_searching() && self.imp().trash_items.get() > 0),
            is_zip: is_archive_location(&folder_uri),
            is_editable_archive: crate::window::archive_edit::is_editable_archive_folder(&folder_uri),
            is_on_read_only_drive: {
                let known = self.imp().read_only_drive.borrow();
                known.1 && known.0 == folder_uri
            },
            is_cloud: is_cloud_location(&folder_uri),
        };
        let operations = self.imp().file_operations.borrow();
        let context = self.context();
        CommandFacts {
            selection: {
                let items = model.selected_items();
                selection_facts(&items, items.address_facts(), &locations)
            },
            folder,
            is_busy: operations.is_busy(),
            clipboard: operations.clipboard,
            can_undo: context.journal_label(JournalDirection::Undo).is_some(),
            can_redo: context.journal_label(JournalDirection::Redo).is_some(),
            drive_selected: self
                .selected_drive_tiles()
                .iter()
                .any(|uri| !ox_core::location::is_device_location(uri)),
            home_file_selected: self.selected_home_file().is_some(),
            home_file_changeable: self.selected_home_file().is_some() && !self.selected_home_file_is_recent(),
            linux_file_manager_commands: self.linux_file_manager_commands(),
        }
    }

    /// Whether `command` is enabled now.
    pub(crate) fn allows(&self, command: FileCommand) -> bool {
        self.facts_for_command(command).allows(command)
    }

    pub(crate) fn facts_for_command(&self, command: FileCommand) -> CommandFacts {
        let mut facts = self.command_facts();
        let jobs = self.imp().file_operations.borrow().jobs.len();
        if jobs > 0 {
            facts.is_busy |= waits_for_running_jobs(command, facts.clipboard, jobs);
        }
        facts
    }

    /// Asks, once per folder shown and off the main loop, whether the
    /// folder's file system is read-only, as a write-protected USB stick
    /// is; the answer greys New and updates the commands.
    fn learn_whether_the_drive_is_read_only(&self) {
        let Some(uri) = self.current_uri() else {
            return;
        };
        if self.imp().read_only_drive.borrow().0 == uri {
            return;
        }
        self.imp().read_only_drive.replace((uri.clone(), false));
        // A share answers one request at a time, and this one takes
        // several times as long as listing a folder: it waits for the
        // listing, whose end asks it.
        let is_being_listed = {
            let session = self.imp().session.borrow();
            let tab = session.active_id().and_then(|id| session.tab(id));
            tab.is_some_and(|tab| tab.listing_state.is_listing())
        };
        if smb_share_of(&uri).is_some() && (is_being_listed || self.is_on_writable_share(&uri)) {
            return;
        }
        self.ask_whether_read_only(uri);
    }

    /// Whether `uri` is on the SMB share last found writable.
    fn is_on_writable_share(&self, uri: &str) -> bool {
        let share = smb_share_of(uri);
        share.is_some() && self.imp().writable_share.borrow().as_deref() == share
    }

    /// Asks again whether the drive of the folder shown is read-only, once
    /// the folder was listed anew (F5, a share reconnected, a drive
    /// mounted again): the drive at the same address may have changed,
    /// as a USB stick plugged back with its write-protect switch moved,
    /// and a first question that failed is asked again. The answer known
    /// holds until the new one comes, so New does not flicker. A share
    /// found writable is asked again only when it `may_have_changed`, not
    /// for each of its folders.
    pub(in crate::window) fn recheck_read_only_drive(&self, may_have_changed: DriveMayHaveChanged) {
        if may_have_changed == DriveMayHaveChanged::Yes {
            self.imp().writable_share.replace(None);
        }
        let Some(uri) = self.current_uri() else {
            return;
        };
        if self.is_on_writable_share(&uri) {
            return;
        }
        if self.imp().read_only_drive.borrow().0 == uri {
            self.ask_whether_read_only(uri);
        }
    }

    /// Asks off the main loop whether the file system of the folder at
    /// `uri` is read-only, and keeps the answer while that folder is shown,
    /// updating the commands when it changed. A question that fails
    /// changes nothing, and neither does one a newer question overtook:
    /// its answer, from before a drive was mounted again, say, may come
    /// back after the newer one.
    fn ask_whether_read_only(&self, uri: String) {
        let generation = self.imp().read_only_asked.get().wrapping_add(1);
        self.imp().read_only_asked.set(generation);
        let folder = gtk::gio::File::for_uri(&uri);
        gtk::glib::spawn_future_local(gtk::glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                // A share would keep the folder opened next waiting for its
                // rows until it answered this.
                if smb_share_of(&uri).is_some() {
                    gtk::glib::timeout_future(SHARE_REST).await;
                    if window.imp().read_only_asked.get() != generation
                        || window.current_uri().as_ref() != Some(&uri)
                    {
                        return;
                    }
                }
                let Some(read_only) = is_on_read_only_file_system(folder).await else {
                    return;
                };
                if window.imp().read_only_asked.get() != generation {
                    return;
                }
                if let Some(share) = smb_share_of(&uri) {
                    let writable = (!read_only).then(|| share.to_owned());
                    window.imp().writable_share.replace(writable);
                }
                let known = window.imp().read_only_drive.borrow().clone();
                if known.0 == uri && known.1 != read_only {
                    window.imp().read_only_drive.replace((uri, read_only));
                    window.update_file_commands();
                }
            }
        ));
    }

    /// Whether Settings' "Commands from other Linux file managers" is on:
    /// the classic menu's New folder with selection and its Ctrl+Alt+N
    /// (OPS-052), and Add action… in the Service actions dialog (CMD-024).
    pub(crate) fn linux_file_manager_commands(&self) -> bool {
        self.context()
            .settings_data()
            .preferences
            .linux_file_manager_commands
    }

    /// Enables and disables every file command, and labels Delete for the
    /// selection's folder (`updateToolbar`).
    pub(crate) fn update_file_commands(&self) {
        self.learn_whether_the_drive_is_read_only();
        for command in FileCommand::ALL {
            let enabled = self.allows(command);
            for &action in command.actions() {
                self.set_action_enabled(action, enabled);
            }
        }
        // Inside an archive, New makes a folder only (ARC-030).
        if self
            .current_uri()
            .is_some_and(|uri| crate::window::archive_edit::is_editable_archive_folder(&uri))
        {
            let only_folders = FileCommand::New
                .actions()
                .iter()
                .filter(|action| !matches!(action, WindowAction::NewFolder | WindowAction::ShowNewMenu));
            for &action in only_folders {
                self.set_action_enabled(action, false);
            }
        }
        self.command_bar().set_new_enabled(self.allows(FileCommand::New));
        self.command_bar().show_delete_label(self.delete_label());
        self.command_bar()
            .show_recycle_bin_commands(self.recycle_bin_restore_target());
        self.show_gallery_commands();
        // "…" lists Undo and Redo only while each can run.
        self.update_more_menu();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A share that stopped answering keeps the thread that asks it, so
    /// that is never one of GIO's, which the file operations need.
    #[gtk::test]
    fn a_folders_file_system_is_asked_on_a_thread_of_its_own() {
        let folder = tempfile::tempdir().expect("the test home has room for a folder");
        let ask = || {
            let file = gtk::gio::File::for_path(folder.path());
            let asked = gtk::glib::future_with_timeout(
                std::time::Duration::from_secs(5),
                is_on_read_only_file_system(file),
            );
            gtk::glib::MainContext::default().block_on(asked)
        };
        assert_eq!(ask(), Ok(Some(false)), "a folder that answers");

        // Every look through `bounded_io`, each on its own thread, hangs.
        let _stalled = crate::bounded_io::stall::stall(folder.path());

        assert!(ask().is_err(), "another thread asked");
    }

    /// Facts for a writable folder with `count` plain items selected and
    /// nothing running.
    fn selected(count: usize) -> CommandFacts {
        CommandFacts {
            selection: SelectionFacts {
                count,
                ..SelectionFacts::default()
            },
            folder: FolderFacts {
                is_writable: true,
                has_items: true,
                ..FolderFacts::default()
            },
            clipboard: ClipboardKind::Files,
            linux_file_manager_commands: true,
            ..CommandFacts::default()
        }
    }

    /// The commands `facts` enables, in [`FileCommand::ALL`] order.
    fn enabled(facts: &CommandFacts) -> Vec<FileCommand> {
        FileCommand::ALL
            .into_iter()
            .filter(|command| facts.allows(*command))
            .collect()
    }

    fn address_reads() -> u32 {
        crate::folder_view::item::ADDRESS_READS.with(std::cell::Cell::get)
    }

    /// The commands are updated several times after each change of the
    /// selection; each item's address is read only the first time.
    ///
    /// parity: PERF-004
    #[gtk::test]
    fn each_selected_address_is_read_once() {
        let items: Vec<FileItem> = (0..500)
            .map(|number| FileItem::new(crate::test_support::file_entry(&format!("photo {number}.jpg"))))
            .collect();
        let locations = LocationContext::default();
        let before = address_reads();
        for _ in 0..4 {
            let facts = selection_facts(&items, AddressFactsOfAll::of(&items), &locations);
            assert_eq!(facts.count, 500);
            assert!(!facts.has_inoperable && !facts.has_read_only && !facts.has_recent);
        }
        assert_eq!(address_reads() - before, 500);
    }

    /// What an address says stays right with the reading kept: a snapshot
    /// by its path, a ZIP, a share, a row of Recent files, and a folder the
    /// settings name a snapshot root, which is checked each time.
    ///
    /// parity: PERF-004
    #[gtk::test]
    fn kept_address_facts_still_mark_read_only_and_inoperable_items() {
        let item = |uri: &str| {
            let mut entry = crate::test_support::file_entry("item");
            entry.uri = uri.to_owned();
            FileItem::new(entry)
        };
        let plain = LocationContext::default();
        let facts = |uri: &str, locations: &LocationContext| {
            let items = [item(uri)];
            selection_facts(&items, AddressFactsOfAll::of(&items), locations)
        };
        assert!(facts("file:///srv/data/.snapshot/daily/a.txt", &plain).has_read_only);
        let inside_zip = ox_core::location::ArchiveLocation::root("file:///srv/a.zip")
            .member("inside.txt")
            .uri();
        assert!(facts(&inside_zip, &plain).has_read_only);
        assert!(facts("smb://studio-nas/projects", &plain).has_inoperable);
        assert!(facts("recent:///abc", &plain).has_recent);
        assert!(!facts("file:///srv/data/a.txt", &plain).has_read_only);
        let rooted = LocationContext {
            snapshot_roots: vec!["file:///srv/backup".to_owned()],
            ..LocationContext::default()
        };
        assert!(facts("file:///srv/backup/a.txt", &rooted).has_read_only);
    }

    /// parity: CMD-002
    #[test]
    fn one_selected_item_enables_every_edit_command() {
        let facts = selected(1);

        assert_eq!(
            enabled(&facts),
            [
                FileCommand::New,
                FileCommand::NewFolderWithSelection,
                FileCommand::Cut,
                FileCommand::Copy,
                FileCommand::Paste,
                FileCommand::PasteInto,
                FileCommand::Rename,
                FileCommand::Delete,
                FileCommand::DeletePermanently,
                FileCommand::Duplicate,
            ]
        );
    }

    /// A drive selected on This PC can be copied, never cut, renamed or
    /// deleted, as in Windows Explorer; Copy waits for nothing but a
    /// running operation.
    #[test]
    fn a_selected_drive_enables_copy_alone() {
        let drive = CommandFacts {
            drive_selected: true,
            home_file_selected: false,
            home_file_changeable: false,
            ..CommandFacts::default()
        };
        let mut busy = drive;
        busy.is_busy = true;

        assert_eq!(enabled(&drive), [FileCommand::Copy]);
        assert_eq!(drive.refusal(FileCommand::Copy), None);
        assert!(drive.refusal(FileCommand::Cut).is_some());
        assert!(!busy.allows(FileCommand::Copy));
    }

    /// Every disabled command says why, and an enabled one says nothing.
    ///
    /// parity: CMD-031
    #[test]
    fn a_disabled_command_says_why() {
        let none = selected(0);
        let mut busy = selected(1);
        busy.is_busy = true;
        let mut searching = selected(0);
        searching.folder.is_searching = true;

        assert_eq!(none.refusal(FileCommand::Copy), Some("Select an item first."));
        // Several items are renamed together (OPS-014, OPS-050).
        assert_eq!(selected(2).refusal(FileCommand::Rename), None);
        assert_eq!(selected(1).refusal(FileCommand::Rename), None);
        assert_eq!(
            busy.refusal(FileCommand::Delete),
            Some("Wait for the running file operation to finish.")
        );
        assert_eq!(
            searching.refusal(FileCommand::New),
            Some("Clear the search to add items to this folder.")
        );
        for facts in [none, selected(2), busy, searching] {
            for command in FileCommand::ALL {
                assert_eq!(
                    facts.refusal(command).is_some(),
                    !facts.allows(command),
                    "{command:?}"
                );
            }
        }
    }

    /// parity: CMD-002, OPS-014, OPS-050
    #[test]
    fn several_items_are_renamed_together_and_nothing_needs_none() {
        let two = selected(2);
        let none = selected(0);

        assert!(two.allows(FileCommand::Rename));
        assert!(two.allows(FileCommand::Copy));
        assert_eq!(enabled(&none), [FileCommand::New, FileCommand::Paste]);
    }

    /// parity: CMD-002
    #[test]
    fn a_read_only_item_can_be_copied_but_not_changed() {
        let mut facts = selected(1);
        facts.selection.has_read_only = true;

        assert!(facts.allows(FileCommand::Copy));
        for command in [
            FileCommand::Cut,
            FileCommand::Rename,
            FileCommand::Delete,
            FileCommand::DeletePermanently,
            FileCommand::Duplicate,
        ] {
            assert!(!facts.allows(command), "{command:?}");
        }
    }

    /// parity: CMD-002, OPS-024, OPS-035
    #[test]
    fn a_running_operation_or_a_share_root_disables_the_edit_commands() {
        let mut running = selected(1);
        running.is_busy = true;
        let mut share_root = selected(1);
        share_root.selection.has_inoperable = true;

        assert_eq!(enabled(&running), [FileCommand::CancelOperation]);
        assert_eq!(enabled(&share_root), [FileCommand::New]);
    }

    /// parity: CMD-002
    #[test]
    fn search_and_folders_that_are_not_writable_disable_new_and_paste() {
        let mut searching = selected(0);
        searching.folder.is_searching = true;
        let mut read_only_folder = selected(0);
        read_only_folder.folder.is_writable = false;

        assert!(enabled(&searching).is_empty());
        assert!(enabled(&read_only_folder).is_empty());
    }

    /// On a drive that may not be written, New is greyed, as Windows 11
    /// greys it on a write-protected USB stick (checked on a Windows 11
    /// VM); everything else follows its own rule, so Paste stays on and
    /// says the system's error.
    ///
    /// parity: DEV-015
    #[test]
    fn a_read_only_drive_greys_new() {
        let mut stick = selected(0);
        stick.folder.is_on_read_only_drive = true;

        assert_eq!(enabled(&stick), [FileCommand::Paste]);
        assert_eq!(stick.refusal(FileCommand::New), Some("This folder is read-only."));
    }

    /// A paste of a file list queues behind the jobs that run, as a copy does;
    /// one of a picture writes its file as the window's own quick write,
    /// which runs only while no job does, so it waits for them (CLIP-015).
    #[test]
    fn a_paste_of_data_waits_for_the_jobs_that_run() {
        let max = super::super::jobs::MAX_JOBS;
        assert!(!waits_for_running_jobs(
            FileCommand::Paste,
            ClipboardKind::Files,
            max - 1
        ));
        assert!(waits_for_running_jobs(
            FileCommand::Paste,
            ClipboardKind::Files,
            max
        ));
        assert!(
            waits_for_running_jobs(FileCommand::Paste, ClipboardKind::Image, 1),
            "a picture waits for the first job"
        );
        assert!(waits_for_running_jobs(
            FileCommand::PasteInto,
            ClipboardKind::Image,
            1
        ));
        assert!(!waits_for_running_jobs(
            FileCommand::Copy,
            ClipboardKind::Files,
            1
        ));
    }

    /// A picture is pasted as one new file, so it enables Paste as a file
    /// list does; a clipboard with neither has nothing to write.
    ///
    /// parity: CLIP-015, CLIP-016
    #[test]
    fn paste_needs_files_or_a_picture_on_the_clipboard() {
        let mut facts = selected(0);
        facts.clipboard = ClipboardKind::Empty;

        assert!(!facts.allows(FileCommand::Paste));
        assert!(!facts.allows(FileCommand::PasteInto));
        assert_eq!(facts.refusal(FileCommand::Paste), Some("Nothing to paste here."));
        for kind in [ClipboardKind::Files, ClipboardKind::Image] {
            let mut holds = selected(0);
            holds.clipboard = kind;
            assert!(holds.allows(FileCommand::Paste), "{kind:?}");
        }
    }

    /// A clipboard past the size the app accepts refuses Paste in its own
    /// words, so a Ctrl+V that does nothing says why.
    ///
    /// parity: CLIP-015
    #[test]
    fn a_clipboard_over_the_size_limit_says_why_paste_is_off() {
        let mut facts = selected(0);
        facts.clipboard = ClipboardKind::TooLarge;

        assert!(!facts.allows(FileCommand::Paste));
        assert_eq!(
            facts.refusal(FileCommand::Paste),
            Some(ox_core::clipboard::TOO_LARGE_TO_PASTE)
        );
    }

    /// parity: OPS-029, OPS-031
    #[test]
    fn undo_and_redo_follow_the_journal_while_nothing_runs() {
        let mut facts = selected(0);
        facts.can_undo = true;
        facts.can_redo = true;
        let mut running = facts;
        running.is_busy = true;

        assert!(facts.allows(FileCommand::Undo));
        assert!(facts.allows(FileCommand::Redo));
        assert!(!running.allows(FileCommand::Undo));
        assert!(!running.allows(FileCommand::Redo));
    }

    /// parity: OPS-041, OPS-042
    #[test]
    fn the_recycle_bin_restores_and_empties_but_does_not_copy() {
        let mut facts = selected(1);
        facts.folder.is_recycle_bin = true;
        facts.folder.is_writable = false;
        let mut empty = selected(0);
        empty.folder.is_recycle_bin = true;
        empty.folder.has_items = false;

        assert_eq!(
            enabled(&facts),
            [
                FileCommand::Delete,
                FileCommand::DeletePermanently,
                FileCommand::Restore,
                FileCommand::RestoreAll,
                FileCommand::EmptyRecycleBin,
            ]
        );
        assert!(!empty.allows(FileCommand::EmptyRecycleBin));
        assert!(!empty.allows(FileCommand::RestoreAll));
    }

    #[test]
    fn new_folder_with_selection_follows_new_and_move_rules() {
        let writable = selected(2);
        assert!(writable.allows(FileCommand::NewFolderWithSelection));
        assert_eq!(writable.refusal(FileCommand::NewFolderWithSelection), None);

        let none = selected(0);
        let mut searching = selected(1);
        searching.folder.is_searching = true;
        let mut read_only_folder = selected(1);
        read_only_folder.folder.is_writable = false;
        let mut read_only_drive = selected(1);
        read_only_drive.folder.is_on_read_only_drive = true;
        let mut recycle_bin = selected(1);
        recycle_bin.folder.is_recycle_bin = true;
        recycle_bin.folder.is_writable = false;
        let mut recent = selected(1);
        recent.selection.has_recent = true;
        let mut read_only_item = selected(1);
        read_only_item.selection.has_read_only = true;
        let mut inoperable = selected(1);
        inoperable.selection.has_inoperable = true;

        for facts in [
            none,
            searching,
            read_only_folder,
            read_only_drive,
            recycle_bin,
            recent,
            read_only_item,
            inoperable,
        ] {
            assert!(!facts.allows(FileCommand::NewFolderWithSelection), "{facts:?}");
            assert!(
                facts.refusal(FileCommand::NewFolderWithSelection).is_some(),
                "{facts:?}"
            );
        }
    }
}
