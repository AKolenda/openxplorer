// SPDX-License-Identifier: AGPL-3.0-only
//! The questions about an item that failed for a reason other than a
//! name conflict (OPS-047), in Windows 11's words, asked in the progress
//! window in place of the action's progress ([`TransferPanel::ask_about_failure`]),
//! as Windows 8 and later ask them.
//!
//! | Cause | Caption | Says | Buttons |
//! |---|---|---|---|
//! | The item may not be read or written | File Access Denied (Folder …) | You need permission to perform this action | Try Again · Skip · Cancel |
//! | The folder that holds an item to delete may not be written | File Access Denied (Folder …) | You'll need to provide administrator permission to delete this file (folder) | Continue (shield) · Skip · Cancel |
//! | The destination folder may not be written | Destination Folder Access Denied | You'll need to provide administrator permission to copy to this folder | Continue (shield) · Skip · Cancel |
//! | Another program holds it | File In Use (Folder …) | The action can't be completed because the file is open in another program · Close the file and try again. | Try Again · Skip · Cancel |
//! | It is gone | Item Not Found | Could not find this item · This is no longer located in <folder>. Verify the item's location and try again. | Try Again · Skip · Cancel |
//! | A folder would go into a folder inside it | Interrupted Action | The destination folder is a subfolder of the source folder. | Skip · Cancel |
//! | Another error of the system | Interrupted Action | An unexpected error is keeping you from copying the file. … · Error 0x8007048F: The device is not connected. | Try Again · Skip · Cancel |
//! | A share or drive in the selection that does not answer | Interrupted Action | The folder could not be copied (compressed). · It may be asleep, switched off or out of reach. | Try Again · Skip · Cancel |
//! | A failure the app itself explains | Interrupted Action | The file could not be copied. · what happened | Try Again · Skip · Cancel |
//! | Something to sort out by hand, such as a kept backup | Interrupted Action | what happened and where | OK, shown after Cancel too |
//!
//! Each names the item as Windows does: its icon and name, then its Type,
//! Size and Date modified (a folder's Date created; for the destination
//! folder, the folder's). "Do this for all current items", shown while
//! other items remain, makes Skip skip, and Continue continue, every later
//! item without asking. The system's error is shown only for the
//! unexpected error, as Windows shows it there: its error code line, in
//! Windows' words ([`SystemError::code_line`]). The progress
//! window's More details shows where the item is and where it was going.
//! Windows' "unexpected error" sentence points at that error code, so it
//! is said only above one ([`shows_error_code`]): the app's own messages
//! have none, and say by themselves what happened.
//!
//! Continue, with the administrator shield "Open as administrator" shows,
//! runs the item again under `admin://`, the access Open as administrator
//! uses: a copy or move into the destination folder there
//! ([`ox_core::admin_copy::elevated_destination`]), a delete of the item
//! there ([`ox_core::admin_copy::elevated_item`]), a whole folder through
//! the administrator deletion helper. The location is checked first; one
//! that passes is mounted under `admin://`, which is where the desktop asks
//! for the administrator's password, and the engine checks it again before
//! it runs. Closing that prompt asks the question again. A location the
//! check refuses is answered with Continue all the same, without a prompt,
//! so the engine's refusal is asked about in "Interrupted Action" with its
//! reason. The Recycle Bin has no administrator path, so Continue in a
//! Recycle Bin run first asks, in the same place and whatever the
//! confirm-delete setting says, whether to delete the item permanently
//! ("This file can't be moved to the Recycle Bin. Do you want to
//! permanently delete it?"), and answers for that item alone. Windows'
//! Continue still recycles the item; this one deletes it.
//!
//! A full drive asks in the progress window too, as Windows' "There is
//! not enough space" does ([`TransferPanel::ask_about_space`]).
//!
//! The engine asks from its worker thread and waits (see
//! `worker_question`); a question the window cannot show is answered with
//! Skip, the rule without a question. Cancel and closing the progress
//! window cancel the operation, keeping what is done.
//!
//! [`TransferPanel::ask_about_space`]: crate::window::transfer_panel::TransferPanel::ask_about_space
//! [`TransferPanel::ask_about_failure`]: crate::window::transfer_panel::TransferPanel::ask_about_failure

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use ox_core::entry::{entry_from_info, Entry, ATTRIBUTES};
use ox_core::format;
use ox_core::i18n::{format_message, gettext};
use ox_core::location::parent_location;
use ox_core::ops::{permanent_delete_confirmation, DeleteSubject, FailureAsker, OpsError};
use ox_core::system_error::SystemError;
use ox_core::transfer::{Cancellation, FailedItem, FailureAnswer, FailureCause, TransferMode};

use super::worker_question::worker_question;
use crate::dialog::Dialog;
use crate::icons::{self, FileType, Icon};
use crate::window::transfer_panel::{
    location_name, FailureChoice, FailureView, FirstButton, SpaceTexts, TransferPanel,
};
use crate::window::{BrowserWindow, ButtonStyle};

/// The edge of the item's icon.
const ITEM_ICON_SIZE: i32 = 48;

/// Which of Windows' questions an item gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Question {
    /// "File Access Denied", or "Folder Access Denied".
    AccessDenied,
    /// "File Access Denied" for an item to delete in a folder only an
    /// administrator may change.
    AdminDelete,
    /// "Destination Folder Access Denied".
    DestinationDenied,
    /// "File In Use", or "Folder In Use".
    InUse,
    /// "Item Not Found".
    NotFound,
    /// "Interrupted Action": a folder pasted into a folder inside it,
    /// refused before anything changed (XFER-016). Trying again cannot
    /// help, so it offers Skip and Cancel only.
    InsideSource,
    /// "Interrupted Action": an unexpected error.
    Unexpected,
    /// "Interrupted Action": the destination's drive may not be written.
    WriteProtected,
}

/// What the dialog says, in Windows' words.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wording {
    /// Windows' caption, the dialog's heading and title.
    caption: String,
    /// Windows' main instruction, the first line under it.
    heading: String,
    /// The lines under it, if any.
    message: String,
}

/// The wording of `question` about `item`, a folder when `is_folder`, whose
/// folder reads `folder` where it is shown.
fn wording(question: Question, item: &FailedItem, is_folder: bool, folder: &str) -> Wording {
    let (caption, heading, message) = match question {
        Question::AccessDenied => (
            if is_folder {
                gettext("Folder Access Denied")
            } else {
                gettext("File Access Denied")
            },
            gettext("You need permission to perform this action"),
            String::new(),
        ),
        Question::AdminDelete => (
            if is_folder {
                gettext("Folder Access Denied")
            } else {
                gettext("File Access Denied")
            },
            if is_folder {
                gettext("You'll need to provide administrator permission to delete this folder")
            } else {
                gettext("You'll need to provide administrator permission to delete this file")
            },
            String::new(),
        ),
        Question::DestinationDenied => (
            gettext("Destination Folder Access Denied"),
            if item.mode == TransferMode::Move {
                gettext("You'll need to provide administrator permission to move to this folder")
            } else {
                gettext("You'll need to provide administrator permission to copy to this folder")
            },
            String::new(),
        ),
        Question::InUse if is_folder => (
            gettext("Folder In Use"),
            gettext(
                "The action can't be completed because the folder or a file in it is open in another program",
            ),
            gettext("Close the folder or file and try again."),
        ),
        Question::InUse => (
            gettext("File In Use"),
            gettext("The action can't be completed because the file is open in another program"),
            gettext("Close the file and try again."),
        ),
        Question::NotFound => (
            gettext("Item Not Found"),
            gettext("Could not find this item"),
            // Where it was is unknown, as for an item gone from the Recycle
            // Bin, whose message says so.
            if folder.is_empty() {
                item.error.clone()
            } else {
                format_message(
                    "This is no longer located in {folder}. Verify the item's location and try again.",
                    &[("folder", folder)],
                )
            },
        ),
        Question::InsideSource => (
            gettext("Interrupted Action"),
            // Windows 11's own sentence, for a copy and a move alike.
            gettext("The destination folder is a subfolder of the source folder."),
            String::new(),
        ),
        Question::WriteProtected => (
            gettext("Interrupted Action"),
            gettext("The disk is write-protected."),
            gettext("Remove the write-protection or use another disk."),
        ),
        Question::Unexpected => {
            let (heading, message) = if item.cause == FailureCause::Compressing {
                // A share or drive is mounted on a folder, and a link to one
                // is stored as the folder it leads to.
                let heading = gettext("The folder could not be compressed.");
                (heading, error_code_line(&item.error))
            } else if shows_error_code(item) {
                let heading = if item.cause == FailureCause::Renaming {
                    unexpected_rename_heading(is_folder)
                } else {
                    unexpected_heading(item.mode, is_folder)
                };
                (heading, error_code_line(&item.error))
            } else if item.cause == FailureCause::NeedsAttention {
                // It says what happened to the item, which may well have
                // been copied or moved.
                (String::new(), item.error.clone())
            } else if item.cause == FailureCause::Renaming {
                (failed_rename_heading(is_folder), item.error.clone())
            } else {
                (failed_heading(item.mode, is_folder), item.error.clone())
            };
            (gettext("Interrupted Action"), heading, message)
        }
    };
    Wording {
        caption,
        heading,
        message,
    }
}

/// Whether `error` is the system's "The media is write protected.",
/// after the path of the item it names, if any.
fn is_write_protected(error: &str) -> bool {
    let sentence = error.rsplit_once(": ").map_or(error, |(_, sentence)| sentence);
    SystemError::from_sentence(sentence) == Some(ox_core::system_error::WRITE_PROTECT)
}

/// The line under "An unexpected error…": Windows' error code line
/// ("Error 0x8007048F: The device is not connected.") for an error the
/// system reported, or `error` itself, a message of the app's own that has
/// no code.
fn error_code_line(error: &str) -> String {
    // The item is named above the line, so a path the error names is left
    // out of it.
    let sentence = error.rsplit_once(": ").map_or(error, |(_, sentence)| sentence);
    SystemError::from_sentence(sentence).map_or_else(|| error.to_owned(), SystemError::code_line)
}

/// The line under "An unexpected error…" about something the user must sort
/// out by hand: all of `error`, which says what happened, where the item is
/// now and what to do, also when it ends in the system's reason. Only a
/// reason that stands alone, or after nothing but the item's place, which
/// is named above it, gets Windows' error code line.
fn attention_line(error: &str) -> String {
    let is_place = |place: &str| place.starts_with('/') || place.starts_with("file://");
    match error.rsplit_once(": ") {
        Some((before, _)) if !is_place(before) => error.to_owned(),
        _ => error_code_line(error),
    }
}

/// What Windows asks when renaming `name`, a folder when `is_folder`, in
/// `folder` failed with `error`, or `None` for a failure that is said
/// another way: a cancellation, or a taken name, which has questions of
/// its own. Access denied, an item in use and an item gone have Windows'
/// own questions; anything else is "Interrupted Action" with the error
/// code line, or what the app itself says about it.
fn rename_wording(error: &OpsError, is_folder: bool, folder: &str) -> Option<Wording> {
    let said = error.to_string();
    let sentence = said
        .rsplit_once(": ")
        .map_or(said.as_str(), |(_, sentence)| sentence);
    let in_use = SystemError::from_sentence(sentence) == Some(ox_core::system_error::SHARING_VIOLATION);
    let question = match error {
        OpsError::Cancelled | OpsError::Exists(_) => return None,
        OpsError::PermissionDenied(_) => Question::AccessDenied,
        OpsError::NotFound(_) => Question::NotFound,
        _ if in_use => Question::InUse,
        _ => Question::Unexpected,
    };
    let renamed = FailedItem {
        mode: TransferMode::Move,
        name: String::new(),
        error: said.clone(),
        more_items: false,
        cause: FailureCause::Renaming,
        uri: String::new(),
        destination_folder: None,
        needed: None,
        administrator: false,
    };
    Some(wording(question, &renamed, is_folder, folder))
}

/// "An unexpected error is keeping you from copying the file. …", by what
/// the run does to a file or a folder.
fn unexpected_heading(mode: TransferMode, is_folder: bool) -> String {
    let template = match (mode, is_folder) {
        (TransferMode::Copy, false) => crate::i18n::message_id("An unexpected error is keeping you from copying the file. If you continue to receive this error, you can use the error code to search for help with this problem."),
        (TransferMode::Copy, true) => crate::i18n::message_id("An unexpected error is keeping you from copying the folder. If you continue to receive this error, you can use the error code to search for help with this problem."),
        (TransferMode::Move, false) => crate::i18n::message_id("An unexpected error is keeping you from moving the file. If you continue to receive this error, you can use the error code to search for help with this problem."),
        (TransferMode::Move, true) => crate::i18n::message_id("An unexpected error is keeping you from moving the folder. If you continue to receive this error, you can use the error code to search for help with this problem."),
        (TransferMode::Trash | TransferMode::Delete, false) => crate::i18n::message_id("An unexpected error is keeping you from deleting the file. If you continue to receive this error, you can use the error code to search for help with this problem."),
        (TransferMode::Trash | TransferMode::Delete, true) => crate::i18n::message_id("An unexpected error is keeping you from deleting the folder. If you continue to receive this error, you can use the error code to search for help with this problem."),
    };
    gettext(template)
}

/// "An unexpected error is keeping you from renaming the file. …".
fn unexpected_rename_heading(is_folder: bool) -> String {
    gettext(if is_folder {
        crate::i18n::message_id("An unexpected error is keeping you from renaming the folder. If you continue to receive this error, you can use the error code to search for help with this problem.")
    } else {
        crate::i18n::message_id("An unexpected error is keeping you from renaming the file. If you continue to receive this error, you can use the error code to search for help with this problem.")
    })
}

/// "The file could not be renamed.", above a message of the app's own.
fn failed_rename_heading(is_folder: bool) -> String {
    gettext(if is_folder {
        crate::i18n::message_id("The folder could not be renamed.")
    } else {
        crate::i18n::message_id("The file could not be renamed.")
    })
}

/// "The file could not be copied.", by what the run does to a file or a
/// folder: above a message of the app's own, which says why.
fn failed_heading(mode: TransferMode, is_folder: bool) -> String {
    let template = match (mode, is_folder) {
        (TransferMode::Copy, false) => crate::i18n::message_id("The file could not be copied."),
        (TransferMode::Copy, true) => crate::i18n::message_id("The folder could not be copied."),
        (TransferMode::Move, false) => crate::i18n::message_id("The file could not be moved."),
        (TransferMode::Move, true) => crate::i18n::message_id("The folder could not be moved."),
        (TransferMode::Trash | TransferMode::Delete, false) => {
            crate::i18n::message_id("The file could not be deleted.")
        }
        (TransferMode::Trash | TransferMode::Delete, true) => {
            crate::i18n::message_id("The folder could not be deleted.")
        }
    };
    gettext(template)
}

/// Whether the question about `item` shows the system's error code: not
/// for a message of the app's own, also one that ends in the system's
/// reason after telling the user what to sort out.
fn shows_error_code(item: &FailedItem) -> bool {
    let is_place = |text: &str| text.starts_with('/') || text.starts_with("file://");
    let sentence = match item.error.rsplit_once(": ") {
        Some((before, _)) if item.cause == FailureCause::NeedsAttention && !is_place(before) => &item.error,
        Some((_, sentence)) => sentence,
        None => &item.error,
    };
    SystemError::from_sentence(sentence).is_some()
}

/// "There is not enough space on {drive}.", then what `needed` bytes the
/// run needs, as Windows says it.
fn space_texts(
    mode: TransferMode,
    drive: &str,
    needed: Option<u64>,
    space: Option<(u64, u64)>,
) -> SpaceTexts {
    let summary = format_message("There is not enough space on {drive}.", &[("drive", drive)]);
    let advice = gettext("Delete or move files so you have enough space.");
    let needed = match needed {
        Some(bytes) => {
            let template = if mode == TransferMode::Move {
                crate::i18n::message_id("{size} is needed to move this item.")
            } else {
                crate::i18n::message_id("{size} is needed to copy this item.")
            };
            let size = format::pretty_bytes(bytes);
            format!("{} {advice}", format_message(template, &[("size", &size)]))
        }
        None => advice,
    };
    let drive = space
        .map(|(free, total)| {
            vec![
                format_message("Space free: {size}", &[("size", &format::pretty_bytes(free))]),
                format_message("Total size: {size}", &[("size", &format::pretty_bytes(total))]),
            ]
        })
        .unwrap_or_default();
    SpaceTexts {
        summary,
        needed,
        drive,
    }
}

/// What `entry` shows under its name: for a picture whose `dimensions`
/// are known, "Item type", "Dimensions" and "Size", as Windows' item
/// lines show a picture; for anything else [`facts_lines`].
fn facts_lines_of(entry: &Entry, dimensions: Option<(i32, i32)>) -> Vec<String> {
    let (Some((width, height)), false) = (dimensions, entry.is_dir) else {
        return facts_lines(entry);
    };
    let mut lines = Vec::new();
    if !entry.type_label.is_empty() {
        lines.push(format_message(
            "Item type: {type}",
            &[("type", &entry.type_label)],
        ));
    }
    let dimensions = format!("{width} x {height}");
    lines.push(format_message(
        "Dimensions: {dimensions}",
        &[("dimensions", &dimensions)],
    ));
    if let Some(size) = entry.size {
        let size = format::size_text(Some(size));
        lines.push(format_message("Size: {size}", &[("size", &size)]));
    }
    lines
}

/// The width and height of the picture at `uri`, read from its header off
/// the main thread, when it is a local file the system can decode; a
/// share's picture is not read, so a slow share never holds the question.
async fn picture_dimensions(uri: &str) -> Option<(i32, i32)> {
    let path = gio::File::for_uri(uri)
        .path()
        .filter(|_| !uri.contains("/gvfs/"))?;
    if !uri.starts_with("file://") {
        return None;
    }
    let read = gio::spawn_blocking(move || {
        gtk::gdk_pixbuf::Pixbuf::file_info(&path).map(|(_, width, height)| (width, height))
    });
    glib::future_with_timeout(crate::bounded_io::MAIN_THREAD_WAIT, read)
        .await
        .ok()
        .and_then(Result::ok)
        .flatten()
        .filter(|&(width, height)| width > 0 && height > 0)
}

/// What `entry` shows under its name: "Type", "Size" and "Date modified"
/// for a file, "Date created" for a folder, each only when known, as
/// Explorer's infotip and its questions list them.
fn facts_lines(entry: &Entry) -> Vec<String> {
    let mut lines = Vec::new();
    if entry.is_dir {
        if let Some(created) = entry.meta.created {
            let date = format::date_short_time_text(Some(created));
            lines.push(format_message("Date created: {date}", &[("date", &date)]));
        }
        return lines;
    }
    if !entry.type_label.is_empty() {
        lines.push(format_message("Type: {type}", &[("type", &entry.type_label)]));
    }
    if let Some(size) = entry.size {
        let size = format::size_text(Some(size));
        lines.push(format_message("Size: {size}", &[("size", &size)]));
    }
    if entry.modified.is_some() {
        let date = format::date_short_time_text(entry.modified);
        lines.push(format_message("Date modified: {date}", &[("date", &date)]));
    }
    lines
}

/// The entry at `uri`, `None` when it cannot be read, as an item that is
/// gone.
async fn read_entry(uri: &str) -> Option<Entry> {
    if uri.is_empty() {
        return None;
    }
    let file = gio::File::for_uri(uri);
    let info = file
        .query_info_future(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            glib::Priority::DEFAULT,
        )
        .await
        .ok()?;
    Some(entry_from_info(&file, &info))
}

/// Whether the folder at `uri` may be written to; true when that cannot be
/// read, so an unknown answer never blames the destination.
async fn can_write(uri: &str) -> bool {
    let info = gio::File::for_uri(uri)
        .query_info_future(
            gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE,
            gio::FileQueryInfoFlags::NONE,
            glib::Priority::DEFAULT,
        )
        .await;
    match info {
        Ok(info) if info.has_attribute(gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE) => {
            info.boolean(gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE)
        }
        _ => true,
    }
}

/// The drive that holds `uri`, as the question names it: its mount's name,
/// or "Local Disk" for the system's own disk; and its free and total
/// bytes, when known.
async fn drive_of(uri: &str) -> (String, Option<(u64, u64)>) {
    let file = gio::File::for_uri(uri);
    // Local and GVfs mounts answer from their mount tables, but a kernel
    // mount of a share may be asked too: the question waits for it at most
    // a moment, off the main thread.
    let looked = file.clone();
    let asked = gio::spawn_blocking(move || {
        if !crate::volume_monitor::made_in_time() {
            return None;
        }
        looked
            .find_enclosing_mount(gio::Cancellable::NONE)
            .map(|mount| mount.name().to_string())
            .ok()
    });
    let mount = glib::future_with_timeout(crate::bounded_io::MAIN_THREAD_WAIT, asked)
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
    let name = match mount {
        Some(mount) => mount,
        None if uri.starts_with("file://") => gettext("Local Disk"),
        None => location_name(uri),
    };
    let space = file
        .query_filesystem_info_future(
            &format!(
                "{},{}",
                gio::FILE_ATTRIBUTE_FILESYSTEM_FREE,
                gio::FILE_ATTRIBUTE_FILESYSTEM_SIZE
            ),
            glib::Priority::DEFAULT,
        )
        .await
        .ok()
        .filter(|info| {
            info.has_attribute(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE)
                && info.has_attribute(gio::FILE_ATTRIBUTE_FILESYSTEM_SIZE)
        })
        .map(|info| {
            (
                info.attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_FREE),
                info.attribute_uint64(gio::FILE_ATTRIBUTE_FILESYSTEM_SIZE),
            )
        });
    (name, space)
}

/// The item's icon and name, with `lines` under the name, as Windows'
/// questions show the item.
fn item_card(name: &str, icon: Icon, lines: &[String]) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    card.add_css_class("failed-item");
    let image = gtk::Image::new();
    image.set_valign(gtk::Align::Start);
    image.set_accessible_role(gtk::AccessibleRole::Presentation);
    icons::set_icon(&image, icon, ITEM_ICON_SIZE);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
    // The facts take the card's width rather than wrapping at their
    // narrowest.
    text.set_hexpand(true);
    let title = gtk::Label::new(Some(name));
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    // Plain text, as Windows shows it: a selectable label would take the
    // focus and show its text selected when the question appears.
    title.add_css_class("failed-item-name");
    text.append(&title);
    for line in lines {
        let label = gtk::Label::new(Some(line));
        label.set_xalign(0.0);
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        text.append(&label);
    }
    card.append(&image);
    card.append(&text);
    card
}

/// The icon of `entry`, called `name`: a folder's, or its type's.
fn icon_of(entry: Option<&Entry>, name: &str) -> Icon {
    match entry {
        Some(entry) if entry.is_dir => Icon::FileFolder,
        Some(entry) => FileType::of(name, entry.content_type.as_deref()).icon(ITEM_ICON_SIZE),
        None => FileType::of(name, None).icon(ITEM_ICON_SIZE),
    }
}

/// Windows' question about an item the Recycle Bin can't take, a folder
/// when `is_folder`.
fn unrecyclable_question(is_folder: bool) -> String {
    if is_folder {
        gettext("This folder can't be moved to the Recycle Bin. Do you want to permanently delete it?")
    } else {
        gettext("This file can't be moved to the Recycle Bin. Do you want to permanently delete it?")
    }
}

/// The last part of `name`, an item's path below the item the run handles.
fn last_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// What the user answered about a rename that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::window) enum RenameAnswer {
    /// Rename to the same name once more.
    TryAgain,
    /// Cancel, Escape or closing it: the item keeps its old name.
    Cancel,
    /// Not asked: the message line says why.
    NotAsked,
}

impl BrowserWindow {
    /// Asks, as Windows does when a rename fails, whether to try renaming
    /// the item at `uri`, called `name`, again: its caption, what went
    /// wrong, the item, and Try Again or Cancel. A failure Windows has no
    /// such question for (a cancellation, a taken name) is shown in the
    /// message line instead.
    pub(in crate::window) async fn ask_to_rename_again(
        &self,
        uri: &str,
        name: &str,
        is_folder: bool,
        error: &OpsError,
    ) -> RenameAnswer {
        let folder = parent_location(uri)
            .map(|folder| self.imp().locations.borrow().display_location(&folder))
            .unwrap_or_default();
        let Some(said) = rename_wording(error, is_folder, &folder) else {
            if !error.is_cancelled() {
                self.show_message(&error.to_string());
            }
            return RenameAnswer::NotAsked;
        };
        let text = [said.heading.as_str(), name, said.message.as_str()]
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let dialog = Dialog::new(self, &said.caption, &text);
        let again = dialog.add_button(&gettext("Try Again"), ButtonStyle::Accent);
        dialog.add_button(&gettext("Cancel"), ButtonStyle::Bordered);
        dialog.open();
        let answer = dialog.next_response().await;
        dialog.finish();
        if answer == Some(again) {
            RenameAnswer::TryAgain
        } else {
            RenameAnswer::Cancel
        }
    }

    /// An asker for the worker of the operation `cancel` stops: each
    /// question opens over this window, or in that operation's action for a
    /// full drive, and waits.
    pub(in crate::window) fn failure_asker(&self, cancel: &Cancellation) -> FailureAsker {
        let cancel = cancel.clone();
        FailureAsker::new(worker_question(
            self,
            FailureAnswer::Skip,
            move |window, item: FailedItem| {
                let cancel = cancel.clone();
                async move { window.ask_about_failure(&item, &cancel).await }
            },
        ))
    }

    /// Windows' "Location is not available" about the destination folder
    /// of `item`, whose drive went away after the user skipped an item
    /// there, as Windows 11's copy says it then (checked in the VM on
    /// 2026-11-22): a message box with the red error icon and OK alone,
    /// over the progress window; OK ends the copy.
    async fn tell_location_unavailable(&self, item: &FailedItem) -> FailureAnswer {
        let folder = item.destination_folder.as_deref().unwrap_or(&item.uri);
        let mut location = self.imp().locations.borrow().display_location(folder);
        if !location.ends_with(['/', '\\']) {
            location.push(if location.starts_with("\\\\") { '\\' } else { '/' });
        }
        let text = format_message(
            "{location} is unavailable. If the location is on this PC, make sure the device or drive is \
             connected or the disc is inserted, and then try again. If the location is on a network, make \
             sure you're connected to the network or Internet, and then try again. If the location still \
             can't be found, it might have been moved or deleted.",
            &[("location", &location)],
        );
        let title = gettext("Location is not available");
        let progress = self
            .context()
            .progress_window()
            .filter(|progress| !progress.actions().is_empty());
        let dialog = match &progress {
            Some(progress) => {
                progress.show_question();
                let dialog = crate::dialog::Dialog::error_box(progress, &title, &text);
                progress.group_for_questions().add_window(&dialog);
                dialog
            }
            None => crate::dialog::Dialog::error_box(self, &title, &text),
        };
        dialog.add_button(&gettext("OK"), crate::window::ButtonStyle::Accent);
        dialog.open();
        dialog.next_response().await;
        dialog.finish();
        FailureAnswer::Cancel
    }

    /// Asks about `item` in its operation's action; Cancel and closing the
    /// progress window cancel the operation.
    async fn ask_about_failure(&self, item: &FailedItem, cancel: &Cancellation) -> FailureAnswer {
        match item.cause {
            FailureCause::NoSpace => return self.ask_about_space(item, cancel).await,
            FailureCause::NeedsAttention => return self.tell_about_failure(item, cancel).await,
            FailureCause::LocationUnavailable => return self.tell_location_unavailable(item).await,
            _ => {}
        }
        let (question, shown_uri) = self.question_about(item).await;
        // Nothing is asked of a share that does not answer: it would hold
        // the question too. It is mounted on a folder.
        let is_absent = matches!(item.cause, FailureCause::NotAnswering | FailureCause::Compressing);
        let entry = if is_absent {
            None
        } else {
            read_entry(&shown_uri).await
        };
        let is_folder = is_absent || entry.as_ref().is_some_and(|entry| entry.is_dir);
        let folder = parent_location(&item.uri)
            .map(|folder| self.imp().locations.borrow().display_location(&folder))
            .unwrap_or_default();
        let wording = wording(question, item, is_folder, &folder);
        let name = match (question, &entry) {
            (Question::DestinationDenied, Some(entry)) => entry.name.clone(),
            (Question::DestinationDenied, None) => location_name(&shown_uri),
            _ => last_name(&item.name).to_owned(),
        };
        let text = [wording.heading.as_str(), wording.message.as_str()]
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let lines = match &entry {
            Some(entry) => facts_lines_of(entry, picture_dimensions(&shown_uri).await),
            None => Vec::new(),
        };
        let icon = || {
            if is_absent {
                Icon::FileFolder
            } else {
                icon_of(entry.as_ref(), &name)
            }
        };
        let card = || item_card(&name, icon(), &lines).upcast::<gtk::Widget>();
        let panel = self.panel_for_operation(cancel);
        // Windows asks about a write-protected drive without "Do this for
        // all current items", and with More details greyed.
        let write_protected = question == Question::WriteProtected;
        let administrator = matches!(question, Question::DestinationDenied | Question::AdminDelete);
        // A refusal cannot be tried again: Skip comes first, then Cancel.
        let refused = question == Question::InsideSource;
        loop {
            // Windows' Continue asks for administrator permission; the
            // other questions keep Try Again.
            let first = if administrator {
                FirstButton::Administrator(gettext("Continue"))
            } else if refused {
                FirstButton::Plain(gettext("Skip"))
            } else {
                FirstButton::Plain(gettext("Try Again"))
            };
            let view = FailureView {
                caption: wording.caption.clone(),
                text: text.clone(),
                card: card(),
                details: if write_protected {
                    Vec::new()
                } else {
                    self.failure_details(item)
                },
                for_all: item.more_items && !write_protected,
                first,
                second: (!refused).then(|| gettext("Skip")),
                cancel: true,
                after_cancel: false,
            };
            let (choice, for_all) = panel.ask_about_failure(view).await;
            return match choice {
                FailureChoice::First if refused && for_all => FailureAnswer::SkipAll,
                FailureChoice::First if refused => FailureAnswer::Skip,
                FailureChoice::First if administrator => {
                    // The Recycle Bin has no administrator path: the item
                    // is deleted permanently, once the user agrees.
                    let trash = item.mode == TransferMode::Trash;
                    if trash && !self.agrees_to_delete_permanently(&panel, is_folder, card()).await {
                        continue;
                    }
                    let admin = if question == Question::DestinationDenied {
                        let destination = item.destination_folder.as_deref().unwrap_or_default();
                        ox_core::admin_copy::elevated_destination(destination)
                    } else {
                        ox_core::admin_copy::elevated_item(&item.uri)
                    };
                    if !self.authorize_administrator(admin.ok()).await {
                        // The administrator prompt was closed: ask again.
                        continue;
                    }
                    if for_all && !trash {
                        FailureAnswer::ElevateAll
                    } else {
                        FailureAnswer::Elevate
                    }
                }
                FailureChoice::First => FailureAnswer::Retry,
                FailureChoice::Second if for_all => FailureAnswer::SkipAll,
                FailureChoice::Second => FailureAnswer::Skip,
                FailureChoice::Cancel => FailureAnswer::Cancel,
            };
        }
    }

    /// Tells, in the action of the operation `cancel` stops, about `item`,
    /// a problem the user must sort out by hand or a failure that cannot
    /// be tried again: "Interrupted Action" with what happened and where,
    /// as Windows shows its error text there, and OK. It shows after a
    /// cancellation too, since what it says still holds.
    async fn tell_about_failure(&self, item: &FailedItem, cancel: &Cancellation) -> FailureAnswer {
        let entry = read_entry(&item.uri).await;
        let is_folder = entry.as_ref().is_some_and(|entry| entry.is_dir);
        let mut wording = wording(Question::Unexpected, item, is_folder, "");
        wording.message = attention_line(&item.error);
        let name = last_name(&item.name).to_owned();
        let text = [wording.heading.as_str(), wording.message.as_str()]
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let lines = entry.as_ref().map(facts_lines).unwrap_or_default();
        let card = item_card(&name, icon_of(entry.as_ref(), &name), &lines).upcast::<gtk::Widget>();
        let view = FailureView {
            caption: wording.caption,
            text,
            card,
            details: self.failure_details(item),
            for_all: false,
            first: FirstButton::Plain(gettext("OK")),
            second: None,
            cancel: false,
            after_cancel: true,
        };
        self.panel_for_operation(cancel).ask_about_failure(view).await;
        FailureAnswer::Skip
    }

    /// Asks in `panel` whether the item `card` shows, a folder when
    /// `is_folder`, which can't go to the Recycle Bin as administrator, may
    /// be deleted permanently, as Windows asks about an item too big to
    /// recycle. It is always asked: the confirm-delete setting is about a
    /// permanent delete the user chose, and this one replaces a Recycle
    /// Bin the user chose (SET-010).
    async fn agrees_to_delete_permanently(
        &self,
        panel: &TransferPanel,
        is_folder: bool,
        card: gtk::Widget,
    ) -> bool {
        let confirmation = permanent_delete_confirmation(DeleteSubject::of(1, is_folder));
        let view = FailureView {
            caption: gettext(confirmation.title),
            text: unrecyclable_question(is_folder),
            card,
            details: Vec::new(),
            for_all: false,
            first: FirstButton::Plain(gettext("Yes")),
            second: Some(gettext("No")),
            cancel: false,
            after_cancel: false,
        };
        panel.ask_about_failure(view).await.0 == FailureChoice::First
    }

    /// What More details shows about `item`: where it is, and the folder
    /// a copy or move takes it to, as the user sees each location.
    fn failure_details(&self, item: &FailedItem) -> Vec<(String, String)> {
        let locations = self.imp().locations.borrow();
        let mut rows = Vec::new();
        if !item.uri.is_empty() {
            rows.push((gettext("Source"), locations.display_location(&item.uri)));
        }
        if let Some(destination) = &item.destination_folder {
            rows.push((gettext("Destination"), locations.display_location(destination)));
        }
        rows
    }

    /// Readies Continue for `admin`, the `admin://` location the item is
    /// written to or deleted from: mounts it, which is where the desktop
    /// asks for the administrator's password. False when the user closed
    /// that prompt.
    ///
    /// A location that may not be changed as administrator (`None`) is not
    /// mounted, so no password is asked for: the engine refuses it, with
    /// its reason, in the next question.
    async fn authorize_administrator(&self, admin: Option<String>) -> bool {
        let Some(admin) = admin else {
            return true;
        };
        let file = gio::File::for_uri(&admin);
        let probe = file
            .query_info_future(
                gio::FILE_ATTRIBUTE_STANDARD_TYPE,
                gio::FileQueryInfoFlags::NONE,
                glib::Priority::DEFAULT,
            )
            .await;
        if !matches!(&probe, Err(error) if error.matches(gio::IOErrorEnum::NotMounted)) {
            return true;
        }
        let operation = gtk::MountOperation::new(Some(self));
        let mounted = file
            .mount_enclosing_volume_future(gio::MountMountFlags::NONE, Some(&operation))
            .await;
        // Anything but the user closing the prompt is the engine's to
        // report, in the next question.
        !matches!(&mounted, Err(error)
            if error.matches(gio::IOErrorEnum::Cancelled)
                || error.matches(gio::IOErrorEnum::FailedHandled))
    }

    /// Which question `item` gets, and the URI of what it shows: the item,
    /// or the destination folder that may not be written to.
    async fn question_about(&self, item: &FailedItem) -> (Question, String) {
        match item.cause {
            // Only the transfer engine can run an item again as
            // administrator; elsewhere Continue would only fail again.
            FailureCause::AccessDenied if !item.administrator => (Question::AccessDenied, item.uri.clone()),
            FailureCause::AccessDenied => {
                if let Some(destination) = &item.destination_folder {
                    let writes = matches!(item.mode, TransferMode::Copy | TransferMode::Move);
                    if writes && !can_write(destination).await {
                        return (Question::DestinationDenied, destination.clone());
                    }
                }
                // An item to delete from a folder the user may not change.
                let removes = matches!(item.mode, TransferMode::Trash | TransferMode::Delete);
                let folder = parent_location(&item.uri);
                if removes && item.uri.starts_with("file:") {
                    if let Some(folder) = folder {
                        if !can_write(&folder).await {
                            return (Question::AdminDelete, item.uri.clone());
                        }
                    }
                }
                (Question::AccessDenied, item.uri.clone())
            }
            FailureCause::InUse => (Question::InUse, item.uri.clone()),
            FailureCause::NotFound => (Question::NotFound, item.uri.clone()),
            FailureCause::InsideSource => (Question::InsideSource, item.uri.clone()),
            FailureCause::Other | FailureCause::Renaming if is_write_protected(&item.error) => {
                (Question::WriteProtected, item.uri.clone())
            }
            FailureCause::NoSpace
            | FailureCause::Other
            | FailureCause::Renaming
            | FailureCause::NotAnswering
            | FailureCause::Compressing
            | FailureCause::NeedsAttention
            | FailureCause::LocationUnavailable => (Question::Unexpected, item.uri.clone()),
        }
    }

    /// Asks in the operation's action whether to try a copy or move the
    /// destination's drive has no room for again: Try Again or Cancel, as
    /// Windows offers no Skip there.
    async fn ask_about_space(&self, item: &FailedItem, cancel: &Cancellation) -> FailureAnswer {
        let destination = item.destination_folder.clone().unwrap_or_default();
        let (drive, space) = drive_of(&destination).await;
        let needed = match item.needed {
            Some(bytes) => Some(bytes),
            None => read_entry(&item.uri)
                .await
                .filter(|entry| !entry.is_dir)
                .and_then(|entry| entry.size),
        };
        let texts = space_texts(item.mode, &drive, needed, space);
        let panel = self.panel_for_operation(cancel);
        if panel.ask_about_space(&texts).await {
            FailureAnswer::Retry
        } else {
            FailureAnswer::Cancel
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(mode: TransferMode, cause: FailureCause) -> FailedItem {
        FailedItem {
            mode,
            name: "Reports/2026/plan.docx".into(),
            error: "The request could not be performed because of an I/O device error.".into(),
            more_items: true,
            cause,
            uri: "file:///home/sample/Reports/2026/plan.docx".into(),
            destination_folder: Some("file:///media/sample/USB".into()),
            needed: None,
            administrator: true,
        }
    }

    /// What the user must sort out by hand is said whole, where the copy is
    /// and what to do included, not only the system's reason at its end.
    #[test]
    fn what_needs_attention_is_said_whole() {
        let message = "The item was copied to file:///media/sample/USB/Reports, but the original could \
                       not be removed. Check the copy, then delete the original. \
                       /home/sample/Reports/plan.docx: Access is denied.";
        assert_eq!(attention_line(message), message);
        let reason = "The request could not be performed because of an I/O device error.";
        assert_eq!(attention_line(reason), error_code_line(reason));
        assert_ne!(attention_line(reason), reason, "with its code");
        let placed = format!("/home/sample/plan.docx: {reason}");
        assert_eq!(attention_line(&placed), error_code_line(reason));
    }

    /// Each failure takes Windows 11's caption and words.
    ///
    /// parity: OPS-047
    #[test]
    fn each_failure_takes_windows_wording() {
        let copy = |cause| item(TransferMode::Copy, cause);
        let denied = wording(
            Question::AccessDenied,
            &copy(FailureCause::AccessDenied),
            false,
            "",
        );
        assert_eq!(denied.caption, "File Access Denied");
        assert_eq!(denied.heading, "You need permission to perform this action");
        assert_eq!(
            wording(
                Question::AccessDenied,
                &copy(FailureCause::AccessDenied),
                true,
                ""
            )
            .caption,
            "Folder Access Denied"
        );
        let destination = wording(
            Question::DestinationDenied,
            &copy(FailureCause::AccessDenied),
            true,
            "",
        );
        assert_eq!(destination.caption, "Destination Folder Access Denied");
        assert_eq!(
            destination.heading,
            "You'll need to provide administrator permission to copy to this folder"
        );
        let delete = item(TransferMode::Delete, FailureCause::AccessDenied);
        let file = wording(Question::AdminDelete, &delete, false, "");
        assert_eq!(
            (file.caption.as_str(), file.heading.as_str()),
            (
                "File Access Denied",
                "You'll need to provide administrator permission to delete this file"
            )
        );
        let folder = wording(Question::AdminDelete, &delete, true, "");
        assert_eq!(
            (folder.caption.as_str(), folder.heading.as_str()),
            (
                "Folder Access Denied",
                "You'll need to provide administrator permission to delete this folder"
            )
        );
        let in_use = wording(Question::InUse, &copy(FailureCause::InUse), false, "");
        assert_eq!(
            (
                in_use.caption.as_str(),
                in_use.heading.as_str(),
                in_use.message.as_str()
            ),
            (
                "File In Use",
                "The action can't be completed because the file is open in another program",
                "Close the file and try again."
            )
        );
        let gone = wording(
            Question::NotFound,
            &copy(FailureCause::NotFound),
            false,
            "/home/sample/Reports/2026",
        );
        assert_eq!(gone.caption, "Item Not Found");
        assert_eq!(gone.heading, "Could not find this item");
        assert_eq!(
            gone.message,
            "This is no longer located in /home/sample/Reports/2026. Verify the item's location and try again."
        );
        let unexpected = wording(Question::Unexpected, &copy(FailureCause::Other), false, "");
        assert_eq!(unexpected.caption, "Interrupted Action");
        assert!(unexpected
            .heading
            .starts_with("An unexpected error is keeping you from copying the file."));
        assert_eq!(
            unexpected.message,
            "Error 0x8007045D: The request could not be performed because of an I/O device error."
        );
    }

    /// No question mentions an error code that it does not show: the app's
    /// own messages come without Windows' sentence about one, and a
    /// message with a code keeps it.
    ///
    /// parity: OPS-047
    #[test]
    fn a_message_without_a_code_never_mentions_one() {
        let taken = "An item named “plan.docx” already exists in its original folder. \
                     It was left in the Recycle Bin.";
        let copied = "The item was copied to file:///media/sample/USB/Reports, but the original could \
                      not be removed. Check the copy, then delete the original. \
                      /home/sample/Reports/plan.docx: Access is denied.";
        let reason = "The request could not be performed because of an I/O device error.";
        let placed = format!("/home/sample/Reports/plan.docx: {reason}");
        let modes = [
            TransferMode::Copy,
            TransferMode::Move,
            TransferMode::Trash,
            TransferMode::Delete,
        ];
        let causes = [
            FailureCause::Other,
            FailureCause::Renaming,
            FailureCause::NeedsAttention,
        ];
        for (mode, cause) in modes
            .into_iter()
            .flat_map(|mode| causes.map(|cause| (mode, cause)))
        {
            for is_folder in [false, true] {
                for error in [taken, copied, reason, &placed, "Quota rules changed."] {
                    let failed = FailedItem {
                        error: error.to_owned(),
                        ..item(mode, cause)
                    };
                    let said = wording(Question::Unexpected, &failed, is_folder, "");
                    let shows_code = said.message.starts_with("Error 0x");
                    assert_eq!(said.heading.contains("error code"), shows_code, "{said:?}");
                    assert_eq!(said.heading.contains("unexpected error"), shows_code, "{said:?}");
                    assert!(shows_code || said.message == error, "said whole: {said:?}");
                    if error == reason || error == placed {
                        assert!(shows_code, "{said:?}");
                    }
                }
            }
        }
        let failed = FailedItem {
            error: taken.to_owned(),
            ..item(TransferMode::Move, FailureCause::Other)
        };
        let said = wording(Question::Unexpected, &failed, false, "");
        assert_eq!(said.heading, "The file could not be moved.");
        for (is_folder, heading) in [
            (false, "The file could not be renamed."),
            (true, "The folder could not be renamed."),
        ] {
            let renamed = FailedItem {
                cause: FailureCause::Renaming,
                ..failed.clone()
            };
            let said = wording(Question::Unexpected, &renamed, is_folder, "");
            assert_eq!(said.heading, heading, "Undo of a rename");
        }

        for is_folder in [false, true] {
            let own = rename_wording(
                &OpsError::Failed("Close the archive first.".into()),
                is_folder,
                "/home/sample",
            );
            let own = own.expect("a question");
            assert!(!own.heading.contains("error code"), "{own:?}");
            assert_eq!(own.message, "Close the archive first.");
            let system = rename_wording(&OpsError::Failed(reason.into()), is_folder, "/home/sample");
            let system = system.expect("a question");
            assert!(system.heading.contains("error code"), "{system:?}");
            assert!(system.message.starts_with("Error 0x"), "{system:?}");
        }
    }

    /// An item gone from a place nobody knows names no place: Undo of a
    /// delete after the Recycle Bin was emptied.
    ///
    /// parity: OPS-047, OPS-029
    #[test]
    fn an_item_gone_from_an_unknown_place_says_why() {
        let gone = FailedItem {
            error: "It is no longer in the Recycle Bin.".into(),
            uri: String::new(),
            ..item(TransferMode::Move, FailureCause::NotFound)
        };
        let said = wording(Question::NotFound, &gone, false, "");
        assert_eq!(said.heading, "Could not find this item");
        assert_eq!(said.message, "It is no longer in the Recycle Bin.");
    }

    /// A full drive says how much the item needs and what to do, as
    /// Windows does, and the drive's space when known.
    ///
    /// parity: OPS-047, XFER-028
    #[test]
    fn a_full_drive_says_what_is_needed() {
        let texts = space_texts(
            TransferMode::Copy,
            "USB Drive",
            Some(4_400_000_000),
            Some((3_800_000_000, 7_500_000_000)),
        );
        assert_eq!(texts.summary, "There is not enough space on USB Drive.");
        assert_eq!(
            texts.needed,
            format!(
                "{} is needed to copy this item. Delete or move files so you have enough space.",
                format::pretty_bytes(4_400_000_000)
            )
        );
        assert_eq!(texts.drive.len(), 2);
        assert!(texts.drive[0].starts_with("Space free: "));
        let unknown = space_texts(TransferMode::Move, "Local Disk", None, None);
        assert_eq!(unknown.needed, "Delete or move files so you have enough space.");
        assert!(unknown.drive.is_empty());
    }

    /// A folder pasted into a folder inside it is refused in Windows 11's
    /// words, never as an unexpected error with the system's text.
    ///
    /// parity: XFER-016
    #[test]
    fn a_folder_pasted_into_itself_is_refused_in_windows_words() {
        for mode in [TransferMode::Copy, TransferMode::Move] {
            let inside = wording(
                Question::InsideSource,
                &item(mode, FailureCause::InsideSource),
                true,
                "",
            );
            assert_eq!(
                (
                    inside.caption.as_str(),
                    inside.heading.as_str(),
                    inside.message.as_str()
                ),
                (
                    "Interrupted Action",
                    "The destination folder is a subfolder of the source folder.",
                    ""
                ),
                "no unexpected error, no system error"
            );
        }
    }
}
