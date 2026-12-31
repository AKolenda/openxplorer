// SPDX-License-Identifier: AGPL-3.0-only
//! What the folder views' context menus list (CMD-009, CMD-010,
//! CMD-011, CMD-016, OPS-040).
//!
//! Ports `entryMenu`, `backgroundMenu` and `terminalMenuItem` of
//! `v2.0.0:desktop/ui/app.js`, item for item and in their order, with their
//! shortcuts and the items a multi-selection disables. The menus are
//! plain data built from a few facts ([`ItemFacts`]), so their order is
//! tested without a window. Beyond the Python app: Duplicate after
//! Delete, Undo and Redo in the folder's menu (as Windows offers "Undo
//! Rename" there), and the Recycle Bin's own menus (Restore, Delete,
//! Empty).

use ox_core::integration::DiskTool;
use ox_core::search::Caching;
use ox_core::tags::{ColourTags, TagColour};

use crate::icons::Icon;
use crate::integration::{ApplicationChoice, EditorShortcut};
use crate::window::cache_folder::cache_item;
use crate::window::menu_popover::{ItemCheck, MenuAction, MenuEntry, MenuItem, MenuStyle};
use crate::window::window_action::WindowAction;

/// What the right-clicked item is, as far as its menu cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemShape {
    /// It opens as a folder.
    Folder,
    /// A ZIP archive (`isZipEntry`), which can be extracted.
    ZipArchive,
    /// Any other file.
    File,
}

/// Where the right-clicked item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemLocation {
    /// On this computer, a phone or another backend.
    Local,
    /// On an SMB share, whose server the user can sign out of.
    SmbShare,
    /// An SMB server itself, whose size cannot be measured.
    SmbServer,
}

/// Whether Compare files is offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Comparison {
    /// Not two files, or no comparison tool is installed.
    Unavailable,
    /// Exactly two files are selected and a comparison tool is installed.
    TwoFiles,
}

/// What a file or folder's menu depends on: the right-clicked item and
/// the selection it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent selection and location facts determine menu availability"
)]
pub(crate) struct ItemFacts {
    /// Where the item opens: a folder's, share's or shortcut's target.
    pub(crate) navigation_uri: String,
    /// A folder, a ZIP archive or another file.
    pub(crate) shape: ItemShape,
    /// Where it is.
    pub(crate) location: ItemLocation,
    /// It is in a read-only previous version.
    pub(crate) is_read_only: bool,
    /// At most one item is selected (`state.selection.size<=1`).
    pub(crate) is_single: bool,
    /// It is a search result, listed away from its folder
    /// (`state.query`), or a Recent row, which stands for a file
    /// elsewhere.
    pub(crate) has_file_location: bool,
    /// It is a symbolic link, whose target "Show target" opens (CMD-030).
    pub(crate) is_symlink: bool,
    /// Whether the selection can be compared (Dolphin's Compare Files).
    pub(crate) comparison: Comparison,
    /// The installed code editors, each offered as "Open in <editor>".
    pub(crate) editors: Vec<EditorShortcut>,
    /// For one text file, the default text editor, offered as "Edit in
    /// <editor>" as Windows offers "Edit in Notepad".
    pub(crate) text_editor: Option<EditorShortcut>,
    /// The other applications for the item, each offered as "Open with
    /// <app>" (OPEN-013).
    pub(crate) applications: Vec<ApplicationChoice>,
    /// Whether a folder is cached for search; `None` for a file or a
    /// folder the search cache cannot take.
    pub(crate) caching: Option<Caching>,
    /// Delete's label: "Delete", or "Delete permanently" in the Recycle Bin.
    pub(crate) delete_label: &'static str,
    /// The installed disk tool the item offers: Mount disk image for a
    /// local `.iso` or `.img` file (DEV-011), Analyse disk usage for a
    /// local folder (PROP-015).
    pub(crate) disk_tool: Option<DiskTool>,
    /// Where Send to can send the selection (CMD-038).
    pub(crate) send_to: SendToTargets,
    /// The desktop can share files, so the menus offer Share (CMD-037).
    pub(crate) can_share: bool,
    /// For one file (HOME-014): the file it adds or removes and whether it
    /// is a favorite already; `None` offers neither.
    pub(crate) favorite: Option<(String, bool)>,
    /// It is a row of Recent files, which may be copied and shared, not
    /// cut, renamed or deleted.
    pub(crate) is_recent: bool,
    /// The menus list the app's own commands beside Windows 11's (the
    /// Settings switch `ownMenuCommands`, CMD-041). Off, they list only
    /// what Windows 11's do: no Extract here, Compare files, Duplicate,
    /// New folder with selection, tools or Rename items…, one Open file
    /// location, a link's "Open file location" for Show target, and no
    /// Open with on a folder. The keys still work.
    pub(crate) own_commands: bool,
    /// A folder the app's own Analyze disk usage… can open: Settings'
    /// "Show Analyze disk usage in menus" and the app's own commands are
    /// on. It takes the place of an installed analyser's Analyse disk
    /// usage.
    pub(crate) disk_usage: bool,
    /// Settings' "Commands from other Linux file managers" is on, so the
    /// classic menu offers New folder with selection (OPS-052) and, with
    /// the app's own commands, the compact menu offers Open with on a
    /// folder, as GNOME Files does (#595).
    pub(crate) linux_file_manager_commands: bool,
    /// Settings offers Bulk rename for several selected items (the switch
    /// `advancedBulkRename`, OPS-053), a power tool Windows lacks.
    pub(crate) bulk_rename: bool,
    /// While colour tags are on and every selected item is on this
    /// computer, the colours they all carry, which the menus' Tags
    /// checks; `None` offers no Tags.
    pub(crate) colour_tags: Option<ColourTags>,
    /// Settings' "Compress to opens the Create archive dialog" is on: the
    /// compact menu's Compress to… opens it at once instead of Windows
    /// 11's submenu.
    pub(crate) compress_dialog: bool,
}

/// A drive or network location Send to copies to, named as This PC
/// names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SendToDrive {
    /// Its This PC name, such as `Backup (\\fileserver) (S:)`.
    pub(crate) label: String,
    /// Its root.
    pub(crate) uri: String,
    /// A saved network location rather than a removable drive. One that
    /// is not connected is offered too: choosing it connects it first.
    pub(crate) is_network: bool,
}

/// A phone Send to can send files to: one paired with KDE Connect or
/// GSConnect and connected now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SendToPhone {
    /// The name the phone has there, such as `Pixel 8`.
    pub(crate) label: String,
    /// The target of Send to ▸ the phone
    /// ([`ox_core::integration::Phone::target`]).
    pub(crate) target: String,
}

/// What Send to offers beside Compressed (zipped) folder, which is always
/// there (CMD-038): only what the computer has, as Windows lists only
/// what is set up.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag says whether one independent destination exists"
)]
pub(crate) struct SendToTargets {
    /// A Bluetooth adapter and the desktop's sender exist.
    pub(crate) bluetooth: bool,
    /// The desktop has a Desktop folder.
    pub(crate) desktop: bool,
    /// The Documents folder, when the desktop has one.
    pub(crate) documents: Option<String>,
    /// The desktop's Email portal can attach files.
    pub(crate) mail: bool,
    /// The phones paired with KDE Connect or GSConnect and connected, while
    /// the app's own commands are shown, as Windows' Send to lists none.
    pub(crate) phones: Vec<SendToPhone>,
    /// The removable drives, then the saved network locations.
    pub(crate) drives: Vec<SendToDrive>,
    /// The selection holds a folder, which only files can be sent as.
    pub(crate) has_folder: bool,
    /// Why a copy cannot start now, when it cannot: Documents, the drives
    /// and the network locations wait for a transfer slot.
    pub(crate) copy_refusal: Option<&'static str>,
    /// Why Desktop (create shortcut) cannot start now, when it cannot: it
    /// runs as the window's one exclusive operation.
    pub(crate) shortcut_refusal: Option<&'static str>,
}

/// A context menu: its rows, and the icon strip of the compact style.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ContextMenu {
    /// The rows, dividers included.
    pub(crate) entries: Vec<MenuEntry>,
    /// Cut, Copy, Rename, Share and Delete (and Paste on a folder) in the
    /// compact style; empty in the classic one, which lists them.
    pub(crate) strip: Vec<MenuItem>,
}

/// Why a command for one item is disabled while several are selected.
const ONE_ITEM_AT_A_TIME: &str = crate::i18n::message_id("Select only one item for this command.");

/// Why a command that runs or changes an item is disabled in a previous
/// version.
const READ_ONLY_VERSION: &str = crate::i18n::message_id("Items in a previous version are read-only.");

/// Why Compress to and Share with are grayed in the Recycle Bin.
const RESTORE_FIRST: &str = crate::i18n::message_id("Restore the item to compress or share it.");

/// Why Send to ▸ Bluetooth device is disabled for a folder.
const BLUETOOTH_FILES_ONLY: &str = crate::i18n::message_id("Only files can be sent to a Bluetooth device.");

/// Why Send to ▸ a phone is disabled for a folder.
const PHONE_FILES_ONLY: &str = crate::i18n::message_id("Only files can be sent to a phone.");

/// An item that runs `action`.
fn item(label: &str, glyph: Icon, action: WindowAction) -> MenuItem {
    MenuItem::new(label, glyph, action)
}

/// `item`, which acts on one item: disabled, saying why, while several
/// are selected, and where `needs_writable` holds, in a previous version.
fn for_one_item(item: MenuItem, facts: &ItemFacts, needs_writable: bool) -> MenuItem {
    if !facts.is_single {
        return item.disabled_because(true, ox_core::i18n::gettext_static(ONE_ITEM_AT_A_TIME));
    }
    item.disabled_because(
        needs_writable && facts.is_read_only,
        ox_core::i18n::gettext_static(READ_ONLY_VERSION),
    )
}

/// Open, the command Enter and a double-click run, with the app's own icon
/// for a folder, which the app opens itself.
fn open_item(facts: &ItemFacts) -> MenuEntry {
    let open = item(
        ox_core::i18n::gettext_static("Open"),
        Icon::Folder,
        WindowAction::Open,
    );
    let open = if facts.shape == ItemShape::Folder {
        open.opening_in_the_app()
    } else {
        open.without_action_picture()
    };
    open.with_shortcut("Enter")
        .disabled_because(
            facts.shape != ItemShape::Folder && facts.is_read_only,
            ox_core::i18n::gettext_static(READ_ONLY_VERSION),
        )
        .into()
}

/// Mount disk image, for a local disk image where the tool is installed
/// (Windows' Mount).
fn mount_item(facts: &ItemFacts) -> Option<MenuEntry> {
    (facts.disk_tool == Some(DiskTool::MountImage)).then(|| {
        let mount = MenuItem::with_text_target(
            &ox_core::i18n::gettext("Mount disk image"),
            Icon::HardDrive,
            WindowAction::MountDiskImage,
            &facts.navigation_uri,
        );
        for_one_item(mount, facts, false).into()
    })
}

/// A folder's Open in new tab (Open in new tabs for several, TAB-027),
/// Open in new window (TAB-028) and Pin to Quick access, in Windows 11's
/// order; nothing for a file.
fn folder_open_items(facts: &ItemFacts) -> Vec<MenuEntry> {
    if facts.shape != ItemShape::Folder {
        return Vec::new();
    }
    let new_tab = if facts.is_single {
        MenuItem::with_text_target(
            &ox_core::i18n::gettext("Open in new tab"),
            Icon::OpenInNewTab,
            WindowAction::OpenTab,
            &facts.navigation_uri,
        )
    } else {
        item(
            ox_core::i18n::gettext_static("Open in new tabs"),
            Icon::Add,
            WindowAction::OpenSelectionInTabs,
        )
    };
    let new_window = MenuItem::with_text_target(
        &ox_core::i18n::gettext("Open in new window"),
        Icon::OpenInNewWindow,
        WindowAction::OpenWindow,
        &facts.navigation_uri,
    );
    let pin = item(
        ox_core::i18n::gettext_static("Pin to Quick access"),
        Icon::Pin,
        WindowAction::PinSelected,
    );
    vec![
        new_tab.into(),
        for_one_item(new_window, facts, false).into(),
        for_one_item(pin, facts, false).into(),
    ]
}

/// Add to Favorites, or Remove from Favorites for a favorite (HOME-014).
fn favorite_item(facts: &ItemFacts) -> Option<MenuEntry> {
    let (uri, is_favorite) = facts.favorite.as_ref()?;
    let (label, glyph, action) = if *is_favorite {
        (
            crate::i18n::message_id("Remove from Favorites"),
            Icon::StarFilled,
            WindowAction::RemoveFromFavorites,
        )
    } else {
        (
            crate::i18n::message_id("Add to Favorites"),
            Icon::Star,
            WindowAction::AddToFavorites,
        )
    };
    Some(MenuItem::with_text_target(&ox_core::i18n::gettext(label), glyph, action, uri).into())
}

/// The app's own commands beside Open, which Windows does not have:
/// Compare files for two files and Show target for a link (CMD-030).
/// Without the app's own commands, a link offers Windows' "Open file
/// location" of a shortcut, which does the same, unless it is a search
/// result, whose one Open file location goes to the target then
/// ([`file_location_items`]).
fn other_open_items(facts: &ItemFacts) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    if facts.own_commands && facts.comparison == Comparison::TwoFiles {
        entries.push(
            item(
                ox_core::i18n::gettext_static("Compare files"),
                Icon::DocumentCopy,
                WindowAction::CompareFiles,
            )
            .into(),
        );
    }
    if facts.is_symlink && (facts.own_commands || !facts.has_file_location) {
        let show_target = if facts.own_commands {
            item(
                ox_core::i18n::gettext_static("Show target"),
                Icon::Open,
                WindowAction::ShowTarget,
            )
        } else {
            item(
                ox_core::i18n::gettext_static("Open file location"),
                Icon::Folder,
                WindowAction::ShowTarget,
            )
        };
        entries.push(for_one_item(show_target, facts, false).into());
    }
    entries
}

/// Open file location for a search result or a Recent row, which stand for
/// a file elsewhere (SRCH-015), also in a new tab or window (SRCH-016):
/// right after Open, where Windows lists it. Without the app's own
/// commands, Open file location alone, as Windows lists it, which for a
/// link is its Show target, as a Windows shortcut's is.
fn file_location_items(facts: &ItemFacts) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    if facts.has_file_location {
        let locations = [
            (
                ox_core::i18n::gettext_static("Open file location"),
                Icon::Folder,
                WindowAction::OpenFileLocation,
            ),
            (
                ox_core::i18n::gettext_static("Open file location in new tab"),
                Icon::Add,
                WindowAction::OpenFileLocationInTab,
            ),
            (
                ox_core::i18n::gettext_static("Open file location in new window"),
                Icon::WindowNew,
                WindowAction::OpenFileLocationInWindow,
            ),
        ];
        let shown = if facts.own_commands { locations.len() } else { 1 };
        for (label, glyph, action) in locations.into_iter().take(shown) {
            let action = if !facts.own_commands && facts.is_symlink {
                WindowAction::ShowTarget
            } else {
                action
            };
            entries.push(for_one_item(item(label, glyph, action), facts, false).into());
        }
    }
    entries
}

/// Extract all… and, beyond the Python app, Dolphin's Extract here,
/// which Windows does not have.
fn extraction_items(facts: &ItemFacts) -> Vec<MenuEntry> {
    if facts.shape != ItemShape::ZipArchive {
        return Vec::new();
    }
    let extract_all = item(
        ox_core::i18n::gettext_static("Extract all…"),
        Icon::ExtractAll,
        WindowAction::ExtractAll,
    );
    let extract_here = item(
        ox_core::i18n::gettext_static("Extract here"),
        Icon::FolderZip,
        WindowAction::ExtractHere,
    );
    let mut entries = vec![for_one_item(extract_all, facts, false).into()];
    if facts.own_commands {
        entries.push(for_one_item(extract_here, facts, false).into());
    }
    entries
}

/// "Edit in <editor>" for a text file's default text editor, as Windows
/// lists "Edit in Notepad", then one "Open in <editor>" per installed code
/// editor (`uniqueEditors`), as Windows lists an editor's own "Open with
/// Code" for a folder, each with the editor's own icon: one item at a time,
/// outside a previous version. An editor is offered once.
pub(super) fn editor_items(facts: &ItemFacts) -> Vec<MenuEntry> {
    let text_editor = facts.text_editor.iter().map(|editor| {
        let label = ox_core::i18n::format_message("Edit in {name}", &[("name", &editor.name)]);
        let edit = MenuItem::with_text_target(&label, Icon::Document, WindowAction::OpenInEditor, &editor.id)
            .with_application_icon(editor.icon.as_deref());
        MenuEntry::from(for_one_item(edit, facts, true))
    });
    let text_editor_id = facts.text_editor.as_ref().map(|editor| editor.id.as_str());
    let code_editors = facts
        .editors
        .iter()
        .filter(move |editor| Some(editor.id.as_str()) != text_editor_id)
        .map(|editor| {
            let label = ox_core::i18n::format_message("Open in {name}", &[("name", &editor.name)]);
            let open_in_editor =
                MenuItem::with_text_target(&label, Icon::Document, WindowAction::OpenInEditor, &editor.id)
                    .with_application_icon(editor.icon.as_deref());
            MenuEntry::from(for_one_item(open_in_editor, facts, true))
        });
    text_editor.chain(code_editors).collect()
}

/// The Terminal entry (`terminalMenuItem`): Open in Terminal for a
/// folder, Open containing folder in Terminal for a file.
fn terminal_item(facts: &ItemFacts) -> MenuEntry {
    let label = if facts.shape == ItemShape::Folder {
        ox_core::i18n::gettext_static("Open in Terminal")
    } else {
        ox_core::i18n::gettext_static("Open containing folder in Terminal")
    };
    for_one_item(
        item(label, Icon::WindowConsole, WindowAction::OpenInTerminal),
        facts,
        true,
    )
    .into()
}

/// "Open with…", the chooser, named for a folder or a file.
fn open_with_chooser(facts: &ItemFacts) -> MenuItem {
    let label = if facts.shape == ItemShape::Folder {
        ox_core::i18n::gettext_static("Open folder with…")
    } else {
        ox_core::i18n::gettext_static("Open with…")
    };
    for_one_item(item(label, Icon::OpenWith, WindowAction::OpenWith), facts, true)
}

/// The classic menu's applications. For a file, "Open with…", or with
/// several applications the "Open with" submenu, as the compact menu has
/// it; for a
/// folder, which Windows offers no apps for, one "Open with <app>" each,
/// then Open folder with… (OPEN-013); nothing without the app's own
/// commands, as in Windows.
pub(super) fn classic_application_items(facts: &ItemFacts) -> Vec<MenuEntry> {
    if facts.shape != ItemShape::Folder {
        // Windows' classic menu shows "Open with..." (the chooser) for a
        // file with one application, as for a text file, and the submenu
        // only where there are several to choose from.
        if facts.applications.len() < 2 {
            return vec![open_with_chooser(facts).into()];
        }
        return vec![open_with_submenu(facts)];
    }
    if !facts.own_commands {
        return Vec::new();
    }
    let mut entries: Vec<MenuEntry> = facts
        .applications
        .iter()
        .map(|application| for_one_item(open_with_application(application), facts, true).into())
        .collect();
    entries.push(open_with_chooser(facts).into());
    entries
}

/// The compact menu's "Open with" submenu, as Windows 11 Explorer's. Windows
/// 11's compact menu has no Open with on a folder; the classic menu keeps
/// it, and the compact menu offers it too while Settings' "Commands from
/// other Linux file managers" and the app's own commands are on, as GNOME
/// Files' folder menu has Open With (#595).
fn compact_open_with(facts: &ItemFacts) -> Option<MenuEntry> {
    let offered =
        facts.shape != ItemShape::Folder || (facts.own_commands && facts.linux_file_manager_commands);
    // Left out, not grayed, for several items, as Windows 11's menu has
    // none for a multi-selection.
    (offered && facts.is_single).then(|| open_with_submenu(facts))
}

/// A file's "Open with" submenu, as Windows 11 lists it: each of its apps
/// by name, its default first, then "Choose another app" (Open with…);
/// "Open with…" alone when it has none.
pub(super) fn open_with_submenu(facts: &ItemFacts) -> MenuEntry {
    let mut choices: Vec<MenuEntry> = facts
        .applications
        .iter()
        .map(|application| for_one_item(application_choice(application), facts, true).into())
        .collect();
    if choices.is_empty() {
        return open_with_chooser(facts).into();
    }
    let another = item(
        ox_core::i18n::gettext_static("Choose another app"),
        Icon::Apps,
        WindowAction::OpenWith,
    );
    choices.extend([MenuEntry::Divider, for_one_item(another, facts, true).into()]);
    let open_with = MenuItem::submenu(
        ox_core::i18n::gettext_static("Open with"),
        Icon::OpenWith,
        WindowAction::OpenWith,
        choices,
    );
    for_one_item(open_with, facts, true).into()
}

/// Share, the desktop's email share (CMD-037): offered where the desktop
/// can share and on files only, as Windows offers it for what it can
/// share. Its action decides when it is enabled.
pub(super) fn share_item(facts: &ItemFacts) -> Option<MenuItem> {
    // Not for a selection with a folder in it, as Windows 11's strip then
    // has no Share.
    (facts.can_share && facts.shape != ItemShape::Folder && !facts.send_to.has_folder).then(|| {
        item(
            ox_core::i18n::gettext_static("Share"),
            Icon::Share,
            WindowAction::Share,
        )
    })
}

/// "Share with", Windows 11's submenu of the ways to share a file: here
/// the computer's own, Bluetooth device, Mail recipient and the phones
/// paired with KDE Connect or GSConnect, where it has them; none on a
/// folder or where the computer has none of them.
pub(super) fn share_with_item(facts: &ItemFacts) -> Option<MenuEntry> {
    // None for a folder or a selection with one, as Windows 11 lists it.
    if facts.shape == ItemShape::Folder || facts.send_to.has_folder {
        return None;
    }
    let mut entries: Vec<MenuEntry> = Vec::new();
    if facts.send_to.bluetooth {
        entries.push(
            item(
                ox_core::i18n::gettext_static("Bluetooth device"),
                Icon::Bluetooth,
                WindowAction::SendToBluetooth,
            )
            .into(),
        );
    }
    if facts.send_to.mail {
        entries.push(
            item(
                ox_core::i18n::gettext_static("Mail recipient"),
                Icon::MailColor20,
                WindowAction::Share,
            )
            .into(),
        );
    }
    entries.extend(facts.send_to.phones.iter().map(|phone| phone_item(phone).into()));
    if entries.is_empty() {
        return None;
    }
    Some(
        MenuItem::submenu(
            ox_core::i18n::gettext_static("Share with"),
            Icon::Share,
            WindowAction::SendTo,
            entries,
        )
        .into(),
    )
}

/// The compact menu's strip, as Windows 11 lays it out: Cut, Copy, Paste
/// (into a folder, only while there is something to paste), Rename,
/// Share (where offered, for files) and Delete, each with its label under
/// its icon; their actions decide when they are enabled. A row of Recent
/// files has only Copy and Share there.
fn strip_items(facts: &ItemFacts) -> Vec<MenuItem> {
    let [cut, copy, paste, rename, delete] = edit_items(facts);
    if facts.is_recent {
        let mut strip = vec![copy];
        strip.extend(share_item(facts));
        return strip;
    }
    let mut strip = vec![cut, copy];
    if facts.shape == ItemShape::Folder && facts.is_single {
        strip.push(paste.shown_while_enabled());
    }
    strip.push(rename);
    strip.extend(share_item(facts));
    strip.push(delete);
    strip
}

/// Cut, Copy, Paste, Rename and Delete, with their shortcuts; their
/// actions decide when they are enabled. On one folder, Paste pastes into
/// it, as Explorer's does and Dolphin's "Paste into folder" (CMD-019).
fn edit_items(facts: &ItemFacts) -> [MenuItem; 5] {
    let paste = if facts.shape == ItemShape::Folder && facts.is_single {
        MenuItem::with_text_target(
            &ox_core::i18n::gettext("Paste"),
            Icon::ClipboardPaste,
            WindowAction::PasteInto,
            &facts.navigation_uri,
        )
    } else {
        item(
            ox_core::i18n::gettext_static("Paste"),
            Icon::ClipboardPaste,
            WindowAction::Paste,
        )
        .with_shortcut("Ctrl+V")
    };
    [
        item(ox_core::i18n::gettext_static("Cut"), Icon::Cut, WindowAction::Cut).with_shortcut("Ctrl+X"),
        item(
            ox_core::i18n::gettext_static("Copy"),
            Icon::Copy,
            WindowAction::Copy,
        )
        .with_shortcut("Ctrl+C"),
        paste,
        item(
            ox_core::i18n::gettext_static("Rename"),
            Icon::Rename,
            WindowAction::Rename,
        )
        .with_shortcut("F2"),
        item(facts.delete_label, Icon::Delete, WindowAction::Trash).with_shortcut("Delete"),
    ]
}

/// Create shortcut, as Windows' classic menu lists it before Delete and
/// Rename (CMD-040).
pub(super) fn create_shortcut_item() -> MenuEntry {
    item(
        ox_core::i18n::gettext_static("Create shortcut"),
        Icon::Link,
        WindowAction::CreateShortcut,
    )
    .into()
}

/// Duplicate, which the Python app did not have, after Windows' Create
/// shortcut, Delete and Rename.
fn duplicate_item() -> MenuEntry {
    item(
        ox_core::i18n::gettext_static("Duplicate"),
        Icon::DocumentCopy,
        WindowAction::Duplicate,
    )
    .into()
}

/// New folder with selection: makes a new folder here, moves the selected
/// items into it and renames the new folder in place.
fn new_folder_with_selection_item() -> MenuEntry {
    item(
        ox_core::i18n::gettext_static("New folder with selection"),
        Icon::FolderAdd,
        WindowAction::NewFolderWithSelection,
    )
    .with_extra_shortcut("Ctrl+Alt+N")
    .into()
}

/// Copy as path, as Windows names it, one line per selected item
/// (CLIP-014), with Explorer's key (CLIP-013).
fn copy_path_item() -> MenuEntry {
    item(
        ox_core::i18n::gettext_static("Copy as path"),
        Icon::CopyAsPath,
        WindowAction::CopyPath,
    )
    .with_shortcut("Ctrl+Shift+C")
    .into()
}

/// "Compress to…", the dialog that asks for the archive's name and
/// format (ARC-023).
fn compress_to_dialog_item(label: &str) -> MenuEntry {
    item(label, Icon::FolderZip, WindowAction::CompressTo).into()
}

/// "Compress to…", Windows 11's submenu, its rows text alone: ZIP File,
/// 7z File and TAR File
/// (a plain TAR), as Windows 11 creates 7z and TAR archives besides ZIP,
/// and Additional options, the app's Compress dialog, which also writes
/// TAR.XZ. While Settings says so, Compress to… opens that dialog at once
/// instead, as it offers every format.
fn compress_submenu(facts: &ItemFacts) -> MenuEntry {
    if facts.compress_dialog {
        return compress_to_dialog_item(ox_core::i18n::gettext_static("Compress to…"));
    }
    let entries = vec![
        item(
            ox_core::i18n::gettext_static("ZIP File"),
            Icon::FolderZip,
            WindowAction::CompressToZip,
        )
        .without_glyph()
        .into(),
        item(
            ox_core::i18n::gettext_static("7z File"),
            Icon::FolderZip,
            WindowAction::CompressToSevenZip,
        )
        .without_glyph()
        .into(),
        item(
            ox_core::i18n::gettext_static("TAR File"),
            Icon::FolderZip,
            WindowAction::CompressToTar,
        )
        .without_glyph()
        .into(),
        item(
            ox_core::i18n::gettext_static("Additional options"),
            Icon::FolderZip,
            WindowAction::CompressTo,
        )
        .without_glyph()
        .into(),
    ];
    MenuItem::submenu(
        ox_core::i18n::gettext_static("Compress to…"),
        Icon::FolderZip,
        WindowAction::CompressTo,
        entries,
    )
    .into()
}

/// "Tags", colour tags (`ox_core::tags`), which Windows 11 has not: a
/// submenu of the seven colours, each with its dot and checked while
/// every selected item carries it; choosing one adds it to them all, or
/// takes it off when each has it. Only while colour tags are on and the
/// items are on this computer.
fn tags_submenu(facts: &ItemFacts) -> Option<MenuEntry> {
    let colours = facts.colour_tags?;
    let entries = TagColour::ALL
        .into_iter()
        .map(|colour| {
            MenuItem {
                check: ItemCheck::Fixed(colours.contains(colour)),
                swatch: Some(colour),
                ..MenuItem::with_text_target(
                    colour.label(),
                    Icon::Tag,
                    WindowAction::ToggleColourTag,
                    colour.key(),
                )
            }
            .into()
        })
        .collect();
    Some(
        MenuItem::submenu(
            ox_core::i18n::gettext_static("Tags"),
            Icon::Tag,
            WindowAction::ToggleColourTag,
            entries,
        )
        .into(),
    )
}

/// "Restore previous versions", the item's earlier versions from the
/// file system's snapshots (Windows' wording for its Previous Versions).
fn previous_versions_item(facts: &ItemFacts) -> MenuEntry {
    let versions = item(
        ox_core::i18n::gettext_static("Restore previous versions"),
        Icon::History,
        WindowAction::PreviousVersions,
    );
    for_one_item(versions, facts, false).into()
}

/// The app's own tools for the item, which Windows does not have, in the
/// classic menu above Properties: Compress to…, Calculate folder size and
/// Analyse disk usage for a folder, the folder's cache entry and an SMB
/// item's Sign out (CMD-009).
fn tool_items(facts: &ItemFacts) -> Vec<MenuEntry> {
    let mut entries = vec![compress_to_dialog_item(ox_core::i18n::gettext_static(
        "Compress to…",
    ))];
    let is_measurable = facts.location != ItemLocation::SmbServer;
    if facts.shape == ItemShape::Folder && is_measurable {
        entries.push(
            item(
                ox_core::i18n::gettext_static("Calculate folder size"),
                Icon::HardDrive,
                WindowAction::CalculateFolderSize,
            )
            .into(),
        );
    }
    if facts.disk_usage {
        entries.push(disk_usage_item(facts));
    } else if facts.disk_tool == Some(DiskTool::AnalyseUsage) {
        let analyse = MenuItem::with_text_target(
            &ox_core::i18n::gettext("Analyse disk usage"),
            Icon::HardDrive,
            WindowAction::AnalyseDiskUsage,
            &facts.navigation_uri,
        );
        entries.push(for_one_item(analyse, facts, false).into());
    }
    if let Some(caching) = facts.caching {
        entries.push(cache_item(&facts.navigation_uri, caching).into());
    }
    if facts.location != ItemLocation::Local {
        let sign_out = MenuItem::with_text_target(
            &ox_core::i18n::gettext("Sign out of server…"),
            Icon::ArrowEject,
            WindowAction::SignOut,
            &facts.navigation_uri,
        );
        entries.push(sign_out.into());
    }
    entries
}

/// "Send to", Windows Explorer's submenu in the classic menu (CMD-038), in
/// its order: Bluetooth device, Compressed (zipped) folder, Desktop
/// (create shortcut), Documents, Mail recipient, then each removable
/// drive and saved network location as This PC names it. Bluetooth,
/// Desktop, Documents and Mail recipient appear only where the computer
/// has them; no other application adds entries. The app's own commands
/// add each phone paired with KDE Connect or GSConnect after Mail
/// recipient, as Windows 11 sends to a phone linked with Phone Link. Documents and Mail
/// recipient show Fluent's colour art, as Windows shows colour glyphs;
/// the others keep their glyphs, as Fluent has no colour art for them.
pub(super) fn send_to_item(facts: &ItemFacts) -> MenuEntry {
    let targets = &facts.send_to;
    let mut entries: Vec<MenuEntry> = Vec::new();
    if targets.bluetooth {
        let bluetooth = item(
            ox_core::i18n::gettext_static("Bluetooth device"),
            Icon::Bluetooth,
            WindowAction::SendToBluetooth,
        )
        .disabled_because(
            targets.has_folder,
            ox_core::i18n::gettext_static(BLUETOOTH_FILES_ONLY),
        );
        entries.push(bluetooth.into());
    }
    entries.push(
        item(
            ox_core::i18n::gettext_static("Compressed (zipped) folder"),
            Icon::FolderZip,
            WindowAction::CompressToZip,
        )
        .into(),
    );
    if targets.desktop {
        let desktop = item(
            ox_core::i18n::gettext_static("Desktop (create shortcut)"),
            Icon::Desktop,
            WindowAction::SendToDesktop,
        )
        .disabled_because(
            facts.is_read_only,
            ox_core::i18n::gettext_static(READ_ONLY_VERSION),
        );
        let desktop = match targets.shortcut_refusal {
            Some(reason) => desktop.disabled_because(true, reason),
            None => desktop,
        };
        entries.push(desktop.into());
    }
    if let Some(documents) = &targets.documents {
        // Windows draws Send to's destinations in colour; Fluent's colour
        // document art stands for Documents.
        let glyph = Icon::DocumentColor20;
        entries.push(
            copy_item(
                MenuItem::with_text_target(
                    &ox_core::i18n::gettext("Documents"),
                    glyph,
                    WindowAction::SendTo,
                    documents,
                ),
                targets,
            )
            .into(),
        );
    }
    if targets.mail {
        entries.push(
            item(
                ox_core::i18n::gettext_static("Mail recipient"),
                Icon::MailColor20,
                WindowAction::Share,
            )
            .into(),
        );
    }
    for phone in &targets.phones {
        let phone = phone_item(phone).disabled_because(
            targets.has_folder,
            ox_core::i18n::gettext_static(PHONE_FILES_ONLY),
        );
        entries.push(phone.into());
    }
    for drive in &targets.drives {
        let glyph = if drive.is_network {
            Icon::Organization
        } else {
            Icon::HardDrive
        };
        let copy = MenuItem::with_text_target(&drive.label, glyph, WindowAction::SendTo, &drive.uri);
        entries.push(copy_item(copy, targets).into());
    }
    MenuItem::submenu(
        ox_core::i18n::gettext_static("Send to"),
        Icon::Share,
        WindowAction::SendTo,
        entries,
    )
    .into()
}

/// Send to ▸ `phone`, named as KDE Connect or GSConnect names it.
fn phone_item(phone: &SendToPhone) -> MenuItem {
    MenuItem::with_text_target(
        &phone.label,
        Icon::Phone,
        WindowAction::SendToPhone,
        &phone.target,
    )
}

/// `item`, a destination Send to copies to, disabled with the reason
/// while no copy can start.
fn copy_item(item: MenuItem, targets: &SendToTargets) -> MenuItem {
    match targets.copy_refusal {
        Some(reason) => item.disabled_because(true, reason),
        None => item,
    }
}

/// The app's own Analyze disk usage… for a folder, which Windows lacks.
fn disk_usage_item(facts: &ItemFacts) -> MenuEntry {
    let analyze = MenuItem::with_text_target(
        &ox_core::i18n::gettext("Analyze disk usage…"),
        Icon::HardDrive,
        WindowAction::AnalyzeDiskUsageOf,
        &facts.navigation_uri,
    );
    for_one_item(analyze, facts, false).into()
}

/// Properties, of the selection or of the folder.
fn properties_item() -> MenuEntry {
    item(
        ox_core::i18n::gettext_static("Properties"),
        Icon::Wrench,
        WindowAction::Properties,
    )
    .with_shortcut("Alt+Enter")
    .into()
}

/// "Show more options", the compact menu's last item, which opens the
/// classic menu in its place.
fn show_more_options_item() -> MenuEntry {
    more_options_item(WindowAction::ShowMoreOptions)
}

/// "Show more options" that runs `action`, which opens its menu's classic
/// style in its place: the file list's, or the navigation pane's. It shows
/// no key, as in Windows 11, where Shift+F10 opens the new menu; the menu
/// shows "Shift+F10" beside it only while the Settings choice "Shift+F10
/// opens the classic menu" makes that key open what the row opens
/// (`menu_popover.rs`, `with_more_options_key`).
pub(crate) fn more_options_item(action: WindowAction) -> MenuEntry {
    item(
        ox_core::i18n::gettext_static("Show more options"),
        Icon::ShowMoreOptions,
        action,
    )
    .into()
}

/// Windows' own commands that its classic menu ("Show more options",
/// Shift+F10) draws as text alone: Open, Open in new tab and window, Pin
/// to Quick access, Cut, Copy, Paste, Rename, Delete, Copy as path,
/// Restore previous versions, Extract All…, Mount, View, Sort by, Group
/// by, New, Refresh, Undo, Redo, Open file location (and the app's Open
/// file location in a new tab or window, as Open in new tab and window)
/// and the Recycle Bin's Restore and Empty Recycle Bin. The other rows
/// keep their glyph here, for the classic style's drop-down menus; the
/// classic right-click menu (`legacy` in `menu_popover.rs`) draws only an
/// application's own icon and Share's glyph, as Windows 11's does
/// (reference/ref-05).
const TEXT_ONLY_IN_CLASSIC: [WindowAction; 35] = [
    WindowAction::Open,
    // A drive's or place's Open in the navigation pane and This PC.
    WindowAction::GoTo,
    WindowAction::OpenTab,
    WindowAction::OpenSelectionInTabs,
    WindowAction::OpenWindow,
    WindowAction::PinSelected,
    WindowAction::PinFolder,
    WindowAction::Cut,
    WindowAction::Copy,
    WindowAction::Paste,
    WindowAction::PasteInto,
    WindowAction::Rename,
    WindowAction::Trash,
    WindowAction::CopyPath,
    WindowAction::PreviousVersions,
    WindowAction::ExtractAll,
    WindowAction::MountDiskImage,
    WindowAction::ShowViewMenu,
    WindowAction::ShowSortMenu,
    WindowAction::GroupBy,
    WindowAction::ShowNewMenu,
    WindowAction::Refresh,
    WindowAction::Undo,
    WindowAction::Redo,
    WindowAction::OpenFileLocation,
    WindowAction::OpenFileLocationInTab,
    WindowAction::OpenFileLocationInWindow,
    WindowAction::Restore,
    // The same commands on a navigation-pane row's location.
    WindowAction::CutFolder,
    WindowAction::CopyFolder,
    WindowAction::PasteIntoFolder,
    WindowAction::RenameFolder,
    WindowAction::TrashFolder,
    WindowAction::EmptyRecycleBin,
    // Windows' classic menu draws Create shortcut as text alone.
    WindowAction::CreateShortcut,
];

/// `entries` as Windows 11 draws its classic menu: no row shows shortcut
/// text, in its submenus either (the keys still work); Open, the command
/// Enter and a double-click run, is in bold, as Windows marks the default
/// command; and only the rows Windows draws with an icon show a glyph
/// ([`TEXT_ONLY_IN_CLASSIC`]). The submenus keep their glyphs, as the
/// command bar's menus and Windows' Send to and New draw them.
pub(crate) fn classic_look(entries: Vec<MenuEntry>) -> Vec<MenuEntry> {
    entries
        .into_iter()
        .map(|entry| match entry {
            MenuEntry::Item(item) => {
                let text_only = matches!(item.action, MenuAction::Window(action) if TEXT_ONLY_IN_CLASSIC.contains(&action));
                // Open, and a drive's or place's Open (Go to), in bold.
                let is_default = item.action == MenuAction::Window(WindowAction::Open)
                    || (item.action == MenuAction::Window(WindowAction::GoTo)
                        && item.label == ox_core::i18n::gettext_static("Open"));
                MenuEntry::Item(MenuItem {
                    shows_glyph: item.shows_glyph && !text_only,
                    emphasised: item.emphasised || is_default,
                    ..without_shortcut(item)
                })
            }
            MenuEntry::Divider => MenuEntry::Divider,
        })
        .collect()
}

/// The rows whose shortcut text Windows 10's menu shows: Undo and Redo,
/// as "Undo Move  Ctrl+Z" (ui-spec.md §4.9).
const SHORTCUT_SHOWN_IN_WINDOWS_10: [WindowAction; 2] = [WindowAction::Undo, WindowAction::Redo];

/// `entries` as Windows 10 File Explorer orders and draws its context menu
/// (Settings › Menus & shortcuts › Right-click menu › Windows 10): as
/// [`classic_look`], except that Undo and Redo keep their shortcut text,
/// as Windows 10 lists "Undo Move  Ctrl+Z", and a file's Share sits just
/// above Open with, in the group of the commands that open it, where
/// Windows 10 (1903 and later) lists it, not below Open with beside
/// Restore previous versions as Windows 11's classic menu does.
pub(crate) fn windows_10_look(entries: Vec<MenuEntry>) -> Vec<MenuEntry> {
    let shortcuts: Vec<Option<&'static str>> = entries
        .iter()
        .map(|entry| match entry {
            MenuEntry::Item(item)
                if matches!(item.action, MenuAction::Window(action) if SHORTCUT_SHOWN_IN_WINDOWS_10.contains(&action)) =>
            {
                item.shortcut
            }
            _ => None,
        })
        .collect();
    let mut entries: Vec<MenuEntry> = classic_look(entries)
        .into_iter()
        .zip(shortcuts)
        .map(|(entry, shortcut)| match entry {
            MenuEntry::Item(item) if shortcut.is_some() => MenuEntry::Item(MenuItem { shortcut, ..item }),
            entry => entry,
        })
        .collect();
    let is_action = |entry: &MenuEntry, wanted: WindowAction| matches!(entry, MenuEntry::Item(item) if item.action == MenuAction::Window(wanted));
    let share = entries
        .iter()
        .position(|entry| is_action(entry, WindowAction::Share));
    let open_with = entries
        .iter()
        .position(|entry| is_action(entry, WindowAction::OpenWith));
    if let Some((share, open_with)) = share
        .zip(open_with)
        .filter(|(share, open_with)| share > open_with)
    {
        let share = entries.remove(share);
        entries.insert(open_with, share);
    }
    entries
}

/// `item` without shortcut text, nor its submenu's rows.
fn without_shortcut(item: MenuItem) -> MenuItem {
    let submenu = item
        .submenu
        .into_iter()
        .map(|entry| match entry {
            MenuEntry::Item(inner) => MenuEntry::Item(without_shortcut(inner)),
            MenuEntry::Divider => MenuEntry::Divider,
        })
        .collect();
    MenuItem {
        shortcut: None,
        submenu,
        ..item
    }
}

/// The submenus of the folder's compact menu: the command bar's View,
/// Sort and New menus and Sort's Group by.
pub(crate) struct BackgroundSubmenus {
    /// View.
    pub view: Vec<MenuEntry>,
    /// Sort by.
    pub sort: Vec<MenuEntry>,
    /// Group by.
    pub group: Vec<MenuEntry>,
    /// New.
    pub new: Vec<MenuEntry>,
}

/// The folder menus' View, Sort by, Group by and New items, which open
/// `submenus` beside the menu.
fn background_submenu_items(submenus: BackgroundSubmenus) -> [MenuEntry; 4] {
    let BackgroundSubmenus {
        view,
        sort,
        group,
        new,
    } = submenus;
    [
        MenuItem::submenu(
            ox_core::i18n::gettext_static("View"),
            Icon::Grid,
            WindowAction::ShowViewMenu,
            view,
        )
        .into(),
        MenuItem::submenu(
            ox_core::i18n::gettext_static("Sort by"),
            Icon::ArrowSort,
            WindowAction::ShowSortMenu,
            sort,
        )
        .into(),
        MenuItem::submenu(
            ox_core::i18n::gettext_static("Group by"),
            Icon::TextBulletList,
            WindowAction::GroupBy,
            group,
        )
        .into(),
        MenuItem::submenu(
            ox_core::i18n::gettext_static("New"),
            Icon::Add,
            WindowAction::ShowNewMenu,
            new,
        )
        .into(),
    ]
}

/// The Windows 11 style of the folder's own menu, as Explorer's compact
/// menu on blank space lists it (VM check 2026-11-22): View, Sort by and
/// Group by; Undo of the last step while there is one, New and
/// Properties; Open in Terminal; then "Show more options" for the rest
/// (CMD-011, CMD-012), with Paste alone in the icon row. It has no
/// Refresh; F5 refreshes. View, Sort by, Group by and New open `submenus`
/// beside the menu.
pub(crate) fn compact_background_menu(steps: &UndoRedo, submenus: BackgroundSubmenus) -> ContextMenu {
    let [view, sort, group, new] = background_submenu_items(submenus);
    let undo = UndoRedo {
        redo: None,
        ..steps.clone()
    };
    let mut second = undo.rows();
    second.extend([new, properties_item()]);
    let terminal = item(
        ox_core::i18n::gettext_static("Open in Terminal"),
        Icon::WindowConsole,
        WindowAction::OpenInTerminal,
    )
    .into();
    let paste = item(
        ox_core::i18n::gettext_static("Paste"),
        Icon::ClipboardPaste,
        WindowAction::Paste,
    )
    .with_shortcut("Ctrl+V")
    // Windows 11 shows no strip on blank space while there is nothing to
    // paste, rather than a grayed Paste.
    .shown_while_enabled();
    ContextMenu {
        entries: grouped(vec![
            vec![view, sort, group],
            second,
            vec![terminal],
            vec![show_more_options_item()],
        ]),
        strip: vec![paste],
    }
}

/// The menu of a file or folder, in `style` (`entryMenu`).
pub(crate) fn item_menu(facts: &ItemFacts, style: MenuStyle) -> ContextMenu {
    match style {
        MenuStyle::Compact => compact_item_menu(facts),
        MenuStyle::Classic => classic_item_menu(facts),
    }
}

/// The Windows 11 style, in the order of Explorer's compact menu on a
/// file: Cut, Copy, Rename, Share and Delete in the strip (and Paste on a
/// folder while there is something to paste), then Open, Open with,
/// Share with, Add to Favorites, Compress to, Copy as path and
/// Properties; the applications' own commands (Windows' "Edit in
/// Notepad", here "Edit in <editor>" and "Open in <editor>", and a
/// folder's Open in Terminal); then "Show more options" (CMD-010). A
/// folder lists Open in new tab, Open in new window and Pin to Quick
/// access after Open, as Windows does. A search result or a Recent row
/// lists one Open file location before Add to Favorites, as Windows 11's
/// Gallery does (SRCH-015). The app's other commands are in the classic
/// menu behind "Show more options".
fn compact_item_menu(facts: &ItemFacts) -> ContextMenu {
    // A network computer, as Windows 11 lists it (build 26200): Open, Open
    // in new tab, Open in new window, Pin to Quick access, then "Show more
    // options"; its share list has nothing to cut, compress or describe.
    // Create shortcut puts the shortcut on the Desktop, as Windows offers
    // when it cannot make one in Network. A computer has no Properties
    // (B4).
    if facts.location == ItemLocation::SmbServer {
        let mut entries = vec![open_item(facts)];
        entries.extend(folder_open_items(facts));
        entries.push(
            item(
                ox_core::i18n::gettext_static("Create shortcut"),
                Icon::Link,
                WindowAction::SendToDesktop,
            )
            .into(),
        );
        entries.extend([MenuEntry::Divider, show_more_options_item()]);
        return ContextMenu {
            entries,
            strip: Vec::new(),
        };
    }
    let mut entries = vec![open_item(facts)];
    entries.extend(extraction_items(facts));
    entries.extend(mount_item(facts));
    entries.extend(compact_open_with(facts));
    entries.extend(folder_open_items(facts));
    entries.extend(share_with_item(facts));
    // One Open file location, as Windows 11's Gallery and Home list it:
    // its "in new tab" and "in new window" are in the classic menu.
    entries.extend(file_location_items(facts).into_iter().take(1));
    entries.extend(favorite_item(facts));
    entries.extend(other_open_items(facts));
    entries.push(compress_submenu(facts));
    entries.push(copy_path_item());
    entries.extend(tags_submenu(facts));
    // Properties describe several items together (PROP-002).
    entries.push(properties_item());
    let mut own: Vec<MenuEntry> = editor_items(facts);
    if facts.shape == ItemShape::Folder {
        own.push(terminal_item(facts));
    }
    own.extend(bulk_rename_item(facts));
    if facts.disk_usage {
        own.push(disk_usage_item(facts));
    }
    if !own.is_empty() {
        entries.push(MenuEntry::Divider);
        entries.extend(own);
    }
    entries.push(MenuEntry::Divider);
    entries.push(show_more_options_item());
    ContextMenu {
        entries,
        strip: strip_items(facts),
    }
}

/// A photo's menu in Gallery, as Windows 11 File Explorer's Gallery shows
/// it (HOME-022): Cut, Copy, Share and Delete in the strip, then Open,
/// Open with, Share with, Set as desktop background (grayed: the app has
/// no way to set it yet), Rotate right, Rotate left, Open file location,
/// Add to Favorites, Compress to, Copy as path, Properties and Show more
/// options. Windows-only applications' commands are left out.
pub(crate) fn gallery_photo_menu(facts: &ItemFacts) -> ContextMenu {
    let mut entries = vec![open_item(facts)];
    entries.extend(compact_open_with(facts));
    entries.extend(share_with_item(facts));
    entries.push(
        item(
            ox_core::i18n::gettext_static("Set as desktop background"),
            Icon::Image,
            WindowAction::SetAsBackground,
        )
        .into(),
    );
    entries.push(
        item(
            ox_core::i18n::gettext_static("Rotate right"),
            Icon::RotateRight,
            WindowAction::RotateRight,
        )
        .into(),
    );
    entries.push(
        item(
            ox_core::i18n::gettext_static("Rotate left"),
            Icon::RotateLeft,
            WindowAction::RotateLeft,
        )
        .into(),
    );
    entries.extend(file_location_items(facts).into_iter().take(1));
    entries.extend(favorite_item(facts));
    entries.push(compress_submenu(facts));
    entries.push(copy_path_item());
    entries.push(properties_item());
    entries.push(MenuEntry::Divider);
    entries.push(show_more_options_item());
    let [cut, copy, _, _, delete] = edit_items(facts);
    let mut strip = vec![cut, copy];
    strip.extend(share_item(facts));
    strip.push(delete);
    ContextMenu { entries, strip }
}

/// Rename items…, under Rename while several items are selected: the
/// "Rename items" dialog with its `#` template (OPS-014). Disabled, saying
/// why, in a previous version; its action is off wherever Rename is.
fn rename_items_item(facts: &ItemFacts) -> Option<MenuEntry> {
    if facts.is_single || !facts.own_commands {
        return None;
    }
    let rename_items = item(
        ox_core::i18n::gettext_static("Rename items…"),
        Icon::Rename,
        WindowAction::RenameItems,
    )
    .disabled_because(
        facts.is_read_only,
        ox_core::i18n::gettext_static(READ_ONLY_VERSION),
    );
    Some(rename_items.into())
}

/// Bulk rename…, with the app's own commands while several items are
/// selected, the menus list the app's own commands (CMD-041) and Settings
/// offers it (OPS-053): the "Bulk rename" dialog.
/// Disabled, saying why, in a previous version; its action is off
/// wherever Rename is. Its key, Ctrl+Shift+F2, shows beside it.
fn bulk_rename_item(facts: &ItemFacts) -> Option<MenuEntry> {
    if facts.is_single || !facts.own_commands || !facts.bulk_rename || facts.is_recent {
        return None;
    }
    let bulk_rename = item(
        ox_core::i18n::gettext_static("Bulk rename…"),
        Icon::Rename,
        WindowAction::BulkRename,
    )
    .with_extra_shortcut("Ctrl+Shift+F2")
    .disabled_because(
        facts.is_read_only,
        ox_core::i18n::gettext_static(READ_ONLY_VERSION),
    );
    Some(bulk_rename.into())
}

/// The Windows 10 style ("Show more options", Shift+F10), in the order of
/// Explorer's classic menu: Open (in bold), the editors (as "Edit in
/// Notepad"), a folder's tab, window and pin commands, Open in Terminal,
/// the app's Compare files and Show target, and Open with last; Copy as path, Share and Restore previous versions; Send
/// to (CMD-038); Cut, Copy and Paste; Create shortcut (CMD-040), Delete,
/// Rename and Rename items… for several (OPS-014); the app's own
/// commands (Duplicate, a file's "Open containing folder in Terminal" and
/// the tools), unless the menus list Windows' commands only; and
/// Properties.
fn classic_item_menu(facts: &ItemFacts) -> ContextMenu {
    let [cut, copy, paste, rename, delete] = edit_items(facts);
    let mut entries = vec![open_item(facts)];
    entries.extend(file_location_items(facts));
    entries.extend(extraction_items(facts));
    entries.extend(mount_item(facts));
    entries.extend(editor_items(facts));
    entries.extend(folder_open_items(facts));
    entries.extend(favorite_item(facts));
    // A folder's Open in Terminal, where Windows lists it; a file's "Open
    // containing folder in Terminal", which Windows has no slot for, goes
    // with the app's own tools at the end.
    if facts.shape == ItemShape::Folder {
        entries.push(terminal_item(facts));
    }
    entries.extend(other_open_items(facts));
    // Open with last in its group, as Windows lists "Open with...".
    entries.extend(classic_application_items(facts));
    entries.push(MenuEntry::Divider);
    entries.push(copy_path_item());
    entries.extend(share_item(facts).map(MenuEntry::from));
    entries.push(previous_versions_item(facts));
    entries.extend([MenuEntry::Divider, send_to_item(facts), MenuEntry::Divider]);
    entries.extend([cut.into(), copy.into()]);
    // Windows lists Paste on a folder, which pastes into it.
    if facts.shape == ItemShape::Folder && facts.is_single {
        entries.push(paste.into());
    }
    entries.extend([
        MenuEntry::Divider,
        create_shortcut_item(),
        delete.into(),
        rename.into(),
    ]);
    entries.extend(rename_items_item(facts));
    entries.extend(bulk_rename_item(facts));
    // The app's own commands, which Windows does not have, above
    // Properties: Duplicate, a file's Terminal entry and the tools.
    if facts.own_commands {
        entries.push(MenuEntry::Divider);
        entries.push(duplicate_item());
        if facts.linux_file_manager_commands {
            entries.push(new_folder_with_selection_item());
        }
        if facts.shape != ItemShape::Folder {
            entries.push(terminal_item(facts));
        }
        entries.extend(tool_items(facts));
    }
    if let Some(tags) = tags_submenu(facts) {
        entries.extend([MenuEntry::Divider, tags]);
    }
    entries.push(MenuEntry::Divider);
    // Properties describe several items together (PROP-002).
    entries.push(properties_item());
    ContextMenu {
        entries,
        strip: Vec::new(),
    }
}

/// The menu of blank space in a folder, acting on the folder
/// (`backgroundMenu`, CMD-011, CMD-012), in the groups of Windows'
/// classic menu: View, Sort by, Group by and Refresh; Paste, Undo and
/// Redo; Open in Terminal and the folder's applications; New; the app's
/// own folder tools (Windows' Customize this folder and Give access to
/// have no counterpart here); Properties. `undo_label` and `redo_label`
/// name what Undo and Redo would do, such as "Undo Rename". View, Sort
/// by, Group by and New open `submenus` beside the menu, as in Windows'.
/// Without the app's own commands (`own_commands`, CMD-041) it leaves out
/// the folder's applications, Open folder with… and the folder tools, as
/// Windows' menu has none of them.
pub(crate) fn background_menu(
    undo_label: &str,
    redo_label: &str,
    applications: &[ApplicationChoice],
    submenus: BackgroundSubmenus,
    own_commands: bool,
) -> Vec<MenuEntry> {
    // Explorer's and Dolphin's View and Sort by (CMD-012), as the command
    // bar's menus.
    let [view, sort, group, new] = background_submenu_items(submenus);
    // Windows' groups: View, Sort by, Group by and Refresh; Paste and the
    // steps to undo and redo; Open in Terminal and the folder's
    // applications; New; the app's own folder tools; Properties.
    let mut open_group: Vec<MenuEntry> = vec![item(
        ox_core::i18n::gettext_static("Open in Terminal"),
        Icon::WindowConsole,
        WindowAction::OpenInTerminal,
    )
    .into()];
    // The folder's applications and Open folder with… (OPEN-013).
    if own_commands {
        open_group.extend(
            applications
                .iter()
                .map(|application| open_with_application(application).into()),
        );
        open_group.push(
            item(
                ox_core::i18n::gettext_static("Open folder with…"),
                Icon::OpenWith,
                WindowAction::OpenWith,
            )
            .into(),
        );
    }
    let folder_tools: Vec<MenuEntry> = if own_commands {
        vec![
            item(
                ox_core::i18n::gettext_static("Pin this folder"),
                Icon::Pin,
                WindowAction::PinFolder,
            )
            .into(),
            MenuItem::toggle(
                &ox_core::i18n::gettext("Cache this folder for search"),
                Icon::Search,
                WindowAction::CacheFolder,
            )
            .into(),
            item(
                ox_core::i18n::gettext_static("Calculate folder sizes"),
                Icon::HardDrive,
                WindowAction::CalculateFolderSizes,
            )
            .into(),
            item(
                ox_core::i18n::gettext_static("Previous versions"),
                Icon::History,
                WindowAction::PreviousVersions,
            )
            .into(),
        ]
    } else {
        Vec::new()
    };
    grouped(vec![
        vec![view, sort, group, refresh_item()],
        vec![
            item(
                ox_core::i18n::gettext_static("Paste"),
                Icon::ClipboardPaste,
                WindowAction::Paste,
            )
            .with_shortcut("Ctrl+V")
            .into(),
            item(undo_label, Icon::ArrowUndo, WindowAction::Undo)
                .with_shortcut("Ctrl+Z")
                .into(),
            item(redo_label, Icon::ArrowRedo, WindowAction::Redo)
                .with_shortcut("Ctrl+Y")
                .into(),
        ],
        open_group,
        vec![new],
        folder_tools,
        vec![item(
            ox_core::i18n::gettext_static("Properties"),
            Icon::Wrench,
            WindowAction::Properties,
        )
        .with_shortcut("Alt+Enter")
        .into()],
    ])
}

/// An app of the "Open with" submenu, named as Windows names it, which
/// opens the item in `application` (OPEN-013).
fn application_choice(application: &ApplicationChoice) -> MenuItem {
    MenuItem::with_text_target(
        &application.name,
        Icon::Apps,
        WindowAction::OpenWithApp,
        &application.id,
    )
    .with_application_icon(application.icon.as_deref())
}

/// "Open with <app>", opening the item, or the folder when nothing is
/// selected, in `application` (OPEN-013).
fn open_with_application(application: &ApplicationChoice) -> MenuItem {
    let label = ox_core::i18n::format_message("Open with {name}", &[("name", &application.name)]);
    MenuItem::with_text_target(&label, Icon::Apps, WindowAction::OpenWithApp, &application.id)
        .with_application_icon(application.icon.as_deref())
}

/// The menu of items inside a ZIP opened like a folder, as Windows 11
/// lists it inside a "Compressed (zipped) Folder" (checked on build 26200):
/// a short classic menu, in either style, with no "Show more options":
/// Open (in bold, from [`classic_look`]); Cut and Copy, with the app's
/// Copy as path; Delete; the app's Extract all…; Properties. The app
/// reads a ZIP without changing it, so its Cut and Delete actions are off
/// there and the rows show grayed (ARC-026). In an archive the app can
/// change (`editable`), Delete removes the items and Rename follows it,
/// as in Windows' zipped folder (ARC-030).
pub(crate) fn zip_item_menu(editable: bool) -> Vec<MenuEntry> {
    let rename = editable.then(|| {
        item(
            ox_core::i18n::gettext_static("Rename"),
            Icon::Rename,
            WindowAction::Rename,
        )
        .with_shortcut("F2")
        .into()
    });
    let mut entries = vec![
        item(
            ox_core::i18n::gettext_static("Open"),
            Icon::Open,
            WindowAction::Open,
        )
        .with_shortcut("Enter")
        .into(),
        MenuEntry::Divider,
        item(ox_core::i18n::gettext_static("Cut"), Icon::Cut, WindowAction::Cut)
            .with_shortcut("Ctrl+X")
            .into(),
        item(
            ox_core::i18n::gettext_static("Copy"),
            Icon::Copy,
            WindowAction::Copy,
        )
        .with_shortcut("Ctrl+C")
        .into(),
        copy_path_item(),
        MenuEntry::Divider,
        item(
            ox_core::i18n::gettext_static("Delete"),
            Icon::Delete,
            WindowAction::Trash,
        )
        .with_shortcut("Delete")
        .into(),
    ];
    entries.extend(rename);
    entries.extend([
        MenuEntry::Divider,
        item(
            ox_core::i18n::gettext_static("Extract all…"),
            Icon::ExtractAll,
            WindowAction::ExtractAll,
        )
        .into(),
        MenuEntry::Divider,
        properties_item(),
    ]);
    entries
}

/// The rows an archive the app can change adds to its blank space's
/// menus: Paste, and New folder (ARC-030).
fn archive_adding_items() -> Vec<MenuEntry> {
    vec![
        item(
            ox_core::i18n::gettext_static("Paste"),
            Icon::ClipboardPaste,
            WindowAction::Paste,
        )
        .with_shortcut("Ctrl+V")
        .into(),
        item(
            ox_core::i18n::gettext_static("New folder"),
            Icon::FolderAdd,
            WindowAction::NewFolder,
        )
        .with_shortcut("Ctrl+Shift+N")
        .into(),
    ]
}

/// What a page's compact menu lists for Undo and Redo: the label of each
/// that can run now, as Windows 11 lists them only then.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct UndoRedo {
    /// "Undo <step>" while there is a step to undo.
    pub(crate) undo: Option<String>,
    /// "Redo <step>" while there is a step to redo.
    pub(crate) redo: Option<String>,
}

impl UndoRedo {
    /// The rows of the steps that can run.
    fn rows(&self) -> Vec<MenuEntry> {
        let undo = self.undo.as_deref().map(|label| {
            item(label, Icon::ArrowUndo, WindowAction::Undo)
                .with_shortcut("Ctrl+Z")
                .into()
        });
        let redo = self.redo.as_deref().map(|label| {
            item(label, Icon::ArrowRedo, WindowAction::Redo)
                .with_shortcut("Ctrl+Y")
                .into()
        });
        undo.into_iter().chain(redo).collect()
    }
}

/// The app's own Refresh, which the folder menus list after Group by.
fn refresh_item() -> MenuEntry {
    item(
        ox_core::i18n::gettext_static("Refresh"),
        Icon::ArrowClockwise,
        WindowAction::Refresh,
    )
    .with_shortcut("F5")
    .into()
}

/// `groups` joined by dividers, leaving out the empty ones.
fn grouped(groups: Vec<Vec<MenuEntry>>) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    for group in groups.into_iter().filter(|group| !group.is_empty()) {
        if !entries.is_empty() {
            entries.push(MenuEntry::Divider);
        }
        entries.extend(group);
    }
    entries
}

/// The compact menu of blank space inside a ZIP opened like a folder, as
/// Windows 11's (build 26200): View, Sort by, Group by (and the app's
/// Refresh); Extract all… and Undo while it can run; "Show more options",
/// which opens [`zip_background_menu`].
pub(crate) fn compact_zip_background_menu(
    steps: &UndoRedo,
    submenus: BackgroundSubmenus,
    editable: bool,
) -> Vec<MenuEntry> {
    let [view, sort, group, _] = background_submenu_items(submenus);
    let extract = item(
        ox_core::i18n::gettext_static("Extract all…"),
        Icon::ExtractAll,
        WindowAction::ExtractAll,
    )
    .into();
    let undo = UndoRedo {
        redo: None,
        ..steps.clone()
    };
    let mut second = vec![extract];
    second.extend(undo.rows());
    let mut groups = vec![vec![view, sort, group, refresh_item()]];
    if editable {
        groups.push(archive_adding_items());
    }
    groups.extend([second, vec![show_more_options_item()]]);
    grouped(groups)
}

/// The menu of a page's blank space, as Windows 11 lists it (build
/// 26200), in `style`: View, Sort by and Group by, then This PC's Add a
/// network location, Undo and Redo while they can run and Properties
/// (`properties`, the system information app, where one is installed);
/// Home's with Sort by and Group by grayed, as its lists are not sorted
/// or grouped, and Undo and Redo while they can run; Network's with the
/// app's Refresh. The compact style ends with "Show more options", which
/// opens the same menu in the classic style.
pub(crate) fn page_background_menu(
    page: crate::locations::Page,
    steps: &UndoRedo,
    properties: bool,
    submenus: BackgroundSubmenus,
    style: MenuStyle,
) -> Vec<MenuEntry> {
    use crate::locations::Page;
    let [view, sort, group, _] = background_submenu_items(submenus);
    let groups = match page {
        Page::ThisPc => {
            let mut second = vec![item(
                ox_core::i18n::gettext_static("Add a network location"),
                Icon::AddNetworkLocation24,
                WindowAction::AddNetworkLocation,
            )
            .into()];
            second.extend(steps.rows());
            if properties {
                second.push(
                    item(
                        ox_core::i18n::gettext_static("Properties"),
                        Icon::Wrench,
                        WindowAction::SystemProperties,
                    )
                    .into(),
                );
            }
            vec![vec![view, sort, group], second]
        }
        Page::Home => {
            let gray = |entry: MenuEntry| match entry {
                MenuEntry::Item(item) => MenuEntry::Item(item.disabled_when(true)),
                MenuEntry::Divider => MenuEntry::Divider,
            };
            vec![vec![view, gray(sort), gray(group)], steps.rows()]
        }
        // Network's: View, Sort by and Group by, as Windows 11 lists them
        // there (build 26200).
        Page::Network => vec![vec![view, sort, group]],
        Page::Settings => vec![vec![view, sort, group, refresh_item()]],
    };
    let mut groups = groups;
    if style == MenuStyle::Compact {
        groups.push(vec![show_more_options_item()]);
    }
    grouped(groups)
}

/// The Recycle Bin's compact menu of its items, as Windows 11's (build
/// 26200): Cut and Delete in the strip; then Share with, Restore, Compress
/// to and Properties; then "Show more options", which opens
/// [`recycle_bin_item_menu`]. Share with and Compress to are grayed,
/// saying why: they take files, and the Recycle Bin's entries are not
/// files the app can read as such until restored.
pub(crate) fn compact_recycle_bin_item_menu(facts: &ItemFacts) -> ContextMenu {
    let [cut, ..] = edit_items(facts);
    // "Delete", as Windows 11 names it there, which deletes for good.
    let delete = item(
        ox_core::i18n::gettext_static("Delete"),
        Icon::Delete,
        WindowAction::Trash,
    )
    .with_shortcut("Delete");
    // The app compresses and shares files, not the Recycle Bin's entries.
    let restore_first = |entry: MenuEntry| match entry {
        MenuEntry::Item(row) => {
            MenuEntry::Item(row.disabled_because(true, ox_core::i18n::gettext_static(RESTORE_FIRST)))
        }
        MenuEntry::Divider => MenuEntry::Divider,
    };
    let mut entries: Vec<MenuEntry> = share_with_item(facts).map(restore_first).into_iter().collect();
    entries.push(
        item(
            ox_core::i18n::gettext_static("Restore"),
            Icon::ArrowCounterclockwise,
            WindowAction::Restore,
        )
        .into(),
    );
    entries.push(restore_first(compress_submenu(facts)));
    entries.push(properties_item());
    entries.extend([MenuEntry::Divider, show_more_options_item()]);
    ContextMenu {
        entries,
        strip: vec![cut, delete],
    }
}

/// The Recycle Bin's compact menu of its blank space, as Windows 11's
/// (build 26200): View, Sort by, Group by (and the app's Refresh); Empty
/// Recycle Bin, Undo while it can run, and Properties; then "Show more
/// options", which opens [`recycle_bin_background_menu`].
pub(crate) fn compact_recycle_bin_background_menu(
    steps: &UndoRedo,
    submenus: BackgroundSubmenus,
) -> Vec<MenuEntry> {
    let [view, sort, group, _] = background_submenu_items(submenus);
    let mut second = vec![item(
        ox_core::i18n::gettext_static("Empty Recycle Bin"),
        Icon::DeleteDismiss,
        WindowAction::EmptyRecycleBin,
    )
    .into()];
    let undo = UndoRedo {
        redo: None,
        ..steps.clone()
    };
    second.extend(undo.rows());
    second.push(properties_item());
    grouped(vec![
        vec![view, sort, group, refresh_item()],
        second,
        vec![show_more_options_item()],
    ])
}

/// The menu of blank space inside a ZIP opened like a folder: Extract
/// all and Refresh (ARC-026), then Paste and New folder in an archive the
/// app can change (ARC-030).
pub(crate) fn zip_background_menu(editable: bool) -> Vec<MenuEntry> {
    let mut entries = vec![
        item(
            ox_core::i18n::gettext_static("Extract all…"),
            Icon::ExtractAll,
            WindowAction::ExtractAll,
        )
        .into(),
        item(
            ox_core::i18n::gettext_static("Refresh"),
            Icon::ArrowClockwise,
            WindowAction::Refresh,
        )
        .with_shortcut("F5")
        .into(),
    ];
    if editable {
        entries.push(MenuEntry::Divider);
        entries.extend(archive_adding_items());
    }
    entries
}

/// The classic menu of items in the Recycle Bin, as Windows' (OPS-040):
/// Restore; Cut; Delete, which deletes for good; Properties.
pub(crate) fn recycle_bin_item_menu(is_single: bool) -> Vec<MenuEntry> {
    let properties = item(
        ox_core::i18n::gettext_static("Properties"),
        Icon::Wrench,
        WindowAction::Properties,
    )
    .with_shortcut("Alt+Enter");
    vec![
        item(
            ox_core::i18n::gettext_static("Restore"),
            Icon::ArrowCounterclockwise,
            WindowAction::Restore,
        )
        .into(),
        MenuEntry::Divider,
        item(ox_core::i18n::gettext_static("Cut"), Icon::Cut, WindowAction::Cut)
            .with_shortcut("Ctrl+X")
            .into(),
        MenuEntry::Divider,
        // "Delete", as Windows names it there, which deletes for good.
        item(
            ox_core::i18n::gettext_static("Delete"),
            Icon::Delete,
            WindowAction::Trash,
        )
        .with_shortcut("Delete")
        .into(),
        MenuEntry::Divider,
        properties
            .disabled_because(!is_single, ox_core::i18n::gettext_static(ONE_ITEM_AT_A_TIME))
            .into(),
    ]
}

/// The classic menu of blank space in the Recycle Bin (OPS-040,
/// OPS-042), in Windows' groups: View, Sort by, Group by and Refresh;
/// Empty Recycle Bin, and Undo and Redo while they can run; Properties.
pub(crate) fn recycle_bin_background_menu(steps: &UndoRedo, submenus: BackgroundSubmenus) -> Vec<MenuEntry> {
    let [view, sort, group, _] = background_submenu_items(submenus);
    let mut second = vec![item(
        ox_core::i18n::gettext_static("Empty Recycle Bin"),
        Icon::DeleteDismiss,
        WindowAction::EmptyRecycleBin,
    )
    .into()];
    second.extend(steps.rows());
    grouped(vec![
        vec![view, sort, group, refresh_item()],
        second,
        vec![properties_item()],
    ])
}

#[cfg(test)]
mod tests {
    use gtk::prelude::ToVariant;

    use super::*;
    use crate::window::menu_popover::{ItemAvailability, MenuAction};

    /// A single local file, not in a previous version.
    fn file() -> ItemFacts {
        ItemFacts {
            navigation_uri: "file:///home/user/report.pdf".to_owned(),
            shape: ItemShape::File,
            location: ItemLocation::Local,
            is_read_only: false,
            is_single: true,
            has_file_location: false,
            is_symlink: false,
            comparison: Comparison::Unavailable,
            editors: Vec::new(),
            text_editor: None,
            applications: Vec::new(),
            caching: None,
            delete_label: "Delete",
            disk_tool: None,
            send_to: SendToTargets::default(),
            can_share: false,
            favorite: None,
            is_recent: false,
            own_commands: true,
            disk_usage: false,
            linux_file_manager_commands: true,
            bulk_rename: true,
            colour_tags: None,
            compress_dialog: false,
        }
    }

    /// A single local folder, not cached for search.
    fn folder() -> ItemFacts {
        ItemFacts {
            navigation_uri: "file:///home/user/Projects".to_owned(),
            shape: ItemShape::Folder,
            caching: Some(Caching::Disabled),
            ..file()
        }
    }

    /// The labels of `entries`, a divider as `-`.
    /// Submenus with one item each, for the folder menus.
    fn submenus() -> BackgroundSubmenus {
        let one = |label: &str| vec![item(label, Icon::ArrowSort, WindowAction::Sort).into()];
        BackgroundSubmenus {
            view: one("Details"),
            sort: one("Name"),
            group: one("Type"),
            new: one("Folder"),
        }
    }

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => item.label.clone(),
                MenuEntry::Divider => "-".to_owned(),
            })
            .collect()
    }

    /// The labels of the items `entries` disables.
    fn disabled(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                MenuEntry::Item(item) if item.availability == ItemAvailability::Disabled => {
                    Some(item.label.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// Every Send to destination this computer has.
    fn everything() -> SendToTargets {
        SendToTargets {
            bluetooth: true,
            desktop: true,
            documents: Some("file:///home/demo/Documents".to_owned()),
            mail: true,
            phones: vec![SendToPhone {
                label: "Pixel 8".to_owned(),
                target: "kdeconnect:/modules/kdeconnect/devices/a1b2c3".to_owned(),
            }],
            drives: vec![
                SendToDrive {
                    label: "Holiday stick".to_owned(),
                    uri: "file:///media/demo/HOLIDAY".to_owned(),
                    is_network: false,
                },
                SendToDrive {
                    label: "Backup (\\\\fileserver) (S:)".to_owned(),
                    uri: "smb://fileserver/backup".to_owned(),
                    is_network: true,
                },
                SendToDrive {
                    label: "Media (M:)".to_owned(),
                    uri: "smb://studio-nas/media".to_owned(),
                    is_network: true,
                },
            ],
            has_folder: false,
            copy_refusal: None,
            shortcut_refusal: None,
        }
    }

    /// The Send to submenu of `facts`' classic menu.
    fn send_to_of(facts: &ItemFacts) -> MenuItem {
        item_menu(facts, MenuStyle::Classic)
            .entries
            .into_iter()
            .find_map(|entry| match entry {
                MenuEntry::Item(item) if item.label == "Send to" => Some(item),
                _ => None,
            })
            .expect("Send to is listed")
    }

    /// Send to lists Windows' destinations in Windows' order, each with
    /// the action and target that sends there, and only the classic menu
    /// has it, as in Windows 11.
    ///
    /// parity: CMD-038
    #[test]
    fn send_to_lists_windows_destinations_in_windows_order() {
        let facts = ItemFacts {
            send_to: everything(),
            ..file()
        };
        let send_to = send_to_of(&facts);

        assert_eq!(
            labels(&send_to.submenu),
            [
                "Bluetooth device",
                "Compressed (zipped) folder",
                "Desktop (create shortcut)",
                "Documents",
                "Mail recipient",
                "Pixel 8",
                "Holiday stick",
                "Backup (\\\\fileserver) (S:)",
                "Media (M:)",
            ]
        );
        let actions: Vec<(MenuAction, Option<String>)> = items_of(&send_to.submenu)
            .map(|item| {
                (
                    item.action,
                    item.target.as_ref().and_then(gtk::glib::Variant::get::<String>),
                )
            })
            .collect();
        let text = |uri: &str| Some(uri.to_owned());
        assert_eq!(
            actions,
            [
                (WindowAction::SendToBluetooth.into(), None),
                (WindowAction::CompressToZip.into(), None),
                (WindowAction::SendToDesktop.into(), None),
                (WindowAction::SendTo.into(), text("file:///home/demo/Documents")),
                (WindowAction::Share.into(), None),
                (
                    WindowAction::SendToPhone.into(),
                    text("kdeconnect:/modules/kdeconnect/devices/a1b2c3"),
                ),
                (WindowAction::SendTo.into(), text("file:///media/demo/HOLIDAY")),
                (WindowAction::SendTo.into(), text("smb://fileserver/backup")),
                (WindowAction::SendTo.into(), text("smb://studio-nas/media")),
            ]
        );
        // A saved location that is not connected stays enabled, as in
        // Windows: choosing it connects first.
        assert!(disabled(&send_to.submenu).is_empty());
        let compact = labels(&item_menu(&facts, MenuStyle::Compact).entries);
        assert!(!compact.contains(&"Send to".to_owned()), "{compact:?}");
    }

    /// As in Windows, Documents and Mail recipient show colour glyphs:
    /// Fluent's own colour art, which exists for these two; the others keep
    /// their Fluent glyphs, as no colour art exists for them.
    ///
    /// parity: CMD-038
    #[test]
    fn send_to_shows_fluent_colour_art_where_it_exists() {
        let facts = ItemFacts {
            send_to: everything(),
            ..file()
        };
        let glyphs: Vec<(String, Icon)> = items_of(&send_to_of(&facts).submenu)
            .map(|item| (item.label.clone(), item.glyph))
            .collect();

        assert_eq!(
            glyphs[..5],
            [
                ("Bluetooth device".to_owned(), Icon::Bluetooth),
                ("Compressed (zipped) folder".to_owned(), Icon::FolderZip),
                ("Desktop (create shortcut)".to_owned(), Icon::Desktop),
                ("Documents".to_owned(), Icon::DocumentColor20),
                ("Mail recipient".to_owned(), Icon::MailColor20),
            ]
        );
    }

    /// Only what the computer has is offered: without a Bluetooth sender,
    /// a mail app, the standard folders or drives, Send to holds
    /// Compressed (zipped) folder alone.
    ///
    /// parity: CMD-038
    #[test]
    fn send_to_leaves_out_what_the_computer_lacks() {
        let send_to = send_to_of(&file());

        assert_eq!(labels(&send_to.submenu), ["Compressed (zipped) folder"]);
    }

    /// Entries that cannot run are disabled and say why: Bluetooth and a
    /// phone for a folder, Desktop (create shortcut) in a previous version.
    ///
    /// parity: CMD-038, CMD-031
    #[test]
    fn send_to_disables_what_cannot_run_and_says_why() {
        let with_folder = ItemFacts {
            send_to: SendToTargets {
                has_folder: true,
                ..everything()
            },
            ..file()
        };
        let in_version = ItemFacts {
            is_read_only: true,
            send_to: everything(),
            ..file()
        };
        let reasons = |facts: &ItemFacts| -> Vec<(String, Option<&'static str>)> {
            items_of(&send_to_of(facts).submenu)
                .filter(|item| item.availability == ItemAvailability::Disabled)
                .map(|item| (item.label.clone(), item.disabled_reason))
                .collect()
        };

        assert_eq!(
            reasons(&with_folder),
            [
                ("Bluetooth device".to_owned(), Some(BLUETOOTH_FILES_ONLY)),
                ("Pixel 8".to_owned(), Some(PHONE_FILES_ONLY)),
            ]
        );
        assert_eq!(
            reasons(&in_version),
            [("Desktop (create shortcut)".to_owned(), Some(READ_ONLY_VERSION)),]
        );
    }

    /// While the window's file operations leave no room, the entries
    /// that would start one are disabled and say why; Bluetooth device,
    /// Compressed (zipped) folder and Mail recipient, which use no
    /// transfer slot, keep their own rules.
    ///
    /// parity: CMD-038, CMD-031
    #[test]
    fn send_to_disables_copies_and_shortcuts_without_room_and_says_why() {
        let wait = "Wait for a running file operation to finish.";
        let facts = ItemFacts {
            send_to: SendToTargets {
                copy_refusal: Some(wait),
                shortcut_refusal: Some(wait),
                ..everything()
            },
            ..file()
        };
        let reasons: Vec<(String, Option<&'static str>)> = items_of(&send_to_of(&facts).submenu)
            .filter(|item| item.availability == ItemAvailability::Disabled)
            .map(|item| (item.label.clone(), item.disabled_reason))
            .collect();

        let disabled = |label: &str| (label.to_owned(), Some(wait));
        assert_eq!(
            reasons,
            [
                disabled("Desktop (create shortcut)"),
                disabled("Documents"),
                disabled("Holiday stick"),
                disabled("Backup (\\\\fileserver) (S:)"),
                disabled("Media (M:)"),
            ]
        );
    }

    /// The items among `entries`.
    fn items_of(entries: &[MenuEntry]) -> impl Iterator<Item = &MenuItem> {
        entries.iter().filter_map(|entry| match entry {
            MenuEntry::Item(item) => Some(item),
            MenuEntry::Divider => None,
        })
    }

    /// Rename items… follows Rename in the classic menu ("Show more
    /// options") only while several items are selected, and is disabled,
    /// saying why, in a previous version.
    ///
    /// parity: OPS-014, CMD-009
    #[test]
    fn rename_items_follows_rename_in_the_classic_menu_for_several_items_only() {
        let several = ItemFacts {
            is_single: false,
            ..file()
        };
        let read_only = ItemFacts {
            is_read_only: true,
            ..several.clone()
        };
        let classic = labels(&item_menu(&several, MenuStyle::Classic).entries);
        let one = labels(&item_menu(&file(), MenuStyle::Classic).entries);
        let compact = labels(&item_menu(&several, MenuStyle::Compact).entries);
        let rename = classic
            .iter()
            .position(|label| label == "Rename")
            .expect("Rename is listed");

        assert_eq!(classic[rename + 1], "Rename items…");
        assert!(!one.iter().any(|label| label == "Rename items…"));
        assert!(!compact.iter().any(|label| label == "Rename items…"));
        assert!(
            !disabled(&item_menu(&several, MenuStyle::Classic).entries).contains(&"Rename items…".to_owned())
        );
        assert!(disabled(&item_menu(&read_only, MenuStyle::Classic).entries)
            .contains(&"Rename items…".to_owned()));
        let action = item_menu(&several, MenuStyle::Classic)
            .entries
            .into_iter()
            .find_map(|entry| match entry {
                MenuEntry::Item(item) if item.label == "Rename items…" => Some(item.action),
                _ => None,
            });
        assert_eq!(action, Some(WindowAction::RenameItems.into()));
    }

    /// parity: CMD-009, CMD-016, TAB-028, CMD-038
    #[test]
    fn a_folder_classic_menu_follows_windows_order_and_keeps_its_shortcuts() {
        let menu = item_menu(&folder(), MenuStyle::Classic);

        assert_eq!(
            labels(&menu.entries),
            [
                "Open",
                "Open in new tab",
                "Open in new window",
                "Pin to Quick access",
                "Open in Terminal",
                "Open folder with…",
                "-",
                "Copy as path",
                "Restore previous versions",
                "-",
                "Send to",
                "-",
                "Cut",
                "Copy",
                "Paste",
                "-",
                "Create shortcut",
                "Delete",
                "Rename",
                "-",
                "Duplicate",
                "New folder with selection",
                "Compress to…",
                "Calculate folder size",
                "Cache this folder for search",
                "-",
                "Properties",
            ]
        );
        assert!(menu.strip.is_empty());
        let shortcuts: Vec<(String, &str)> = menu
            .entries
            .iter()
            .filter_map(|entry| match entry {
                MenuEntry::Item(item) => item.shortcut.map(|keys| (item.label.clone(), keys)),
                MenuEntry::Divider => None,
            })
            .collect();
        let expected = [
            ("Open", "Enter"),
            // A gain: the Python app had no key for Copy path.
            ("Copy as path", "Ctrl+Shift+C"),
            ("Cut", "Ctrl+X"),
            ("Copy", "Ctrl+C"),
            // CMD-019: Paste on one folder pastes into it, without a key.
            ("Delete", "Delete"),
            ("Rename", "F2"),
            ("New folder with selection", "Ctrl+Alt+N"),
            ("Properties", "Alt+Enter"),
        ];
        let expected: Vec<(String, &str)> = expected
            .into_iter()
            .map(|(label, keys)| (label.to_owned(), keys))
            .collect();
        assert_eq!(shortcuts, expected);
    }

    /// As Windows 11 draws its classic menu: no shortcut text, in the
    /// submenus either; Open, the default command, in bold; a glyph only
    /// on the rows Windows draws with an icon (and the app's own), Send
    /// to's destinations keeping theirs. The compact menu is not changed.
    ///
    /// parity: LOOK-019, CMD-038
    #[test]
    fn the_classic_look_drops_shortcut_text_bolds_open_and_keeps_windows_icons() {
        let entries = classic_look(item_menu(&folder(), MenuStyle::Classic).entries);
        let items: Vec<&MenuItem> = items_of(&entries).collect();
        assert!(
            items.iter().all(|item| item.shortcut.is_none()),
            "no shortcut text"
        );
        let bold: Vec<&str> = items
            .iter()
            .filter(|item| item.emphasised)
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(bold, ["Open"]);
        let glyphs: Vec<&str> = items
            .iter()
            .filter(|item| item.shows_glyph)
            .map(|item| item.label.as_str())
            .collect();
        assert_eq!(
            glyphs,
            [
                "Open in Terminal",
                "Open folder with…",
                "Send to",
                "Duplicate",
                "New folder with selection",
                "Compress to…",
                "Calculate folder size",
                "Cache this folder for search",
                "Properties",
            ]
        );
        let send_to = items
            .iter()
            .find(|item| item.label == "Send to")
            .expect("Send to");
        assert!(items_of(&send_to.submenu).all(|item| item.shows_glyph));

        let new_folder =
            item("Folder", Icon::FolderAdd, WindowAction::NewFolder).with_shortcut("Ctrl+Shift+N");
        let submenus = BackgroundSubmenus {
            new: vec![new_folder.into()],
            ..submenus()
        };
        let background = classic_look(background_menu("Undo", "Redo", &[], submenus, true));
        let new = items_of(&background)
            .find(|item| item.label == "New")
            .expect("New");
        assert!(!new.shows_glyph, "New is text alone");
        assert!(
            items_of(&new.submenu).all(|item| item.shortcut.is_none() && item.shows_glyph),
            "its rows keep their glyphs, without shortcut text"
        );

        let compact = item_menu(&folder(), MenuStyle::Compact).entries;
        let open = items_of(&compact).next().expect("Open");
        assert!(open.shows_glyph && !open.emphasised && open.shortcut == Some("Enter"));
    }

    /// parity: CMD-009
    #[test]
    fn a_zip_file_on_a_share_offers_extraction_and_sign_out() {
        let facts = ItemFacts {
            shape: ItemShape::ZipArchive,
            location: ItemLocation::SmbShare,
            delete_label: "Delete permanently",
            ..file()
        };

        let entries = labels(&item_menu(&facts, MenuStyle::Classic).entries);

        assert_eq!(entries[1], "Extract all…");
        assert_eq!(entries[2], "Extract here");
        assert_eq!(entries[3], "Open with…");
        assert!(entries.contains(&"Open containing folder in Terminal".to_owned()));
        assert!(entries.contains(&"Delete permanently".to_owned()));
        assert!(entries.contains(&"Sign out of server…".to_owned()));
        assert!(!entries.contains(&"Calculate folder size".to_owned()));
    }

    /// A folder offers the app's own Analyze disk usage… in both menus
    /// while Settings offers it, in the classic menu in place of an
    /// installed analyser's Analyse disk usage; a file never does.
    ///
    /// parity: PROP-039
    #[test]
    fn folders_offer_analyze_disk_usage_while_settings_offer_it() {
        let analyzer = ItemFacts {
            disk_usage: true,
            disk_tool: Some(DiskTool::AnalyseUsage),
            ..folder()
        };
        let without = ItemFacts {
            disk_usage: false,
            ..analyzer.clone()
        };

        for style in [MenuStyle::Compact, MenuStyle::Classic] {
            let menu = labels(&item_menu(&analyzer, style).entries);
            assert!(
                menu.contains(&"Analyze disk usage…".to_owned()),
                "{style:?}: {menu:?}"
            );
            assert!(
                !menu.contains(&"Analyse disk usage".to_owned()),
                "{style:?}: {menu:?}"
            );
            let menu = labels(&item_menu(&without, style).entries);
            assert!(
                !menu.contains(&"Analyze disk usage…".to_owned()),
                "{style:?}: {menu:?}"
            );
        }
        let classic = labels(&item_menu(&without, MenuStyle::Classic).entries);
        assert!(
            classic.contains(&"Analyse disk usage".to_owned()),
            "the installed tool is back"
        );
        let analyze = item_menu(&analyzer, MenuStyle::Compact)
            .entries
            .into_iter()
            .find_map(|entry| match entry {
                MenuEntry::Item(item) if item.label == "Analyze disk usage…" => Some(item),
                _ => None,
            })
            .expect("the compact menu has it");
        assert_eq!(analyze.action, WindowAction::AnalyzeDiskUsageOf.into());
        assert_eq!(analyze.target, Some(analyzer.navigation_uri.to_variant()));
    }

    /// A disk image offers Mount disk image after Open with, and a folder
    /// Analyse disk usage after Calculate folder size, where their tools
    /// are installed.
    ///
    /// parity: DEV-011, PROP-015
    #[test]
    fn disk_images_mount_and_folders_analyse_their_usage_where_the_tools_exist() {
        let image = ItemFacts {
            navigation_uri: "file:///home/user/distro.iso".to_owned(),
            disk_tool: Some(DiskTool::MountImage),
            ..file()
        };
        let folder = ItemFacts {
            disk_tool: Some(DiskTool::AnalyseUsage),
            ..folder()
        };

        let image_menu = labels(&item_menu(&image, MenuStyle::Classic).entries);
        let folder_menu = labels(&item_menu(&folder, MenuStyle::Classic).entries);

        assert_eq!(
            image_menu[1], "Mount disk image",
            "after Open, as Windows lists Mount"
        );
        let size = folder_menu
            .iter()
            .position(|label| label == "Calculate folder size");
        let analyse = folder_menu.iter().position(|label| label == "Analyse disk usage");
        assert_eq!(analyse, size.map(|size| size + 1));
        assert!(
            !labels(&item_menu(&file(), MenuStyle::Classic).entries).contains(&"Mount disk image".to_owned())
        );
    }

    /// Open stays: it opens each item (OPEN-003).
    ///
    /// parity: CMD-009, TAB-027
    #[test]
    fn several_selected_items_disable_what_acts_on_one() {
        let facts = ItemFacts {
            is_single: false,
            ..folder()
        };

        let menu = item_menu(&facts, MenuStyle::Classic);

        assert_eq!(
            disabled(&menu.entries),
            [
                "Open in new window",
                "Pin to Quick access",
                "Open in Terminal",
                "Open folder with…",
                "Restore previous versions",
            ]
        );
    }

    /// parity: OPEN-015, OPEN-017
    #[test]
    fn each_code_editor_is_offered_after_open_for_one_item_as_edit_in_notepad() {
        let code = EditorShortcut {
            id: "code.desktop".to_owned(),
            name: "Visual Studio Code".to_owned(),
            icon: Some("com.visualstudio.code".to_owned()),
        };
        let facts = ItemFacts {
            editors: vec![code],
            ..file()
        };
        let several = ItemFacts {
            is_single: false,
            ..facts.clone()
        };

        let entries = item_menu(&facts, MenuStyle::Classic).entries;

        assert_eq!(labels(&entries)[1], "Open in Visual Studio Code");
        let MenuEntry::Item(editor) = &entries[1] else {
            panic!("an editor is an item");
        };
        assert_eq!(editor.action, WindowAction::OpenInEditor.into());
        assert_eq!(editor.target, Some("code.desktop".to_variant()));
        let disabled_for_several = disabled(&item_menu(&several, MenuStyle::Classic).entries);
        assert!(disabled_for_several.contains(&"Open in Visual Studio Code".to_owned()));
        // A folder opens in the editor too, as a project, in either style.
        let folder = ItemFacts {
            editors: facts.editors.clone(),
            ..folder()
        };
        for style in [MenuStyle::Classic, MenuStyle::Compact] {
            let names = labels(&item_menu(&folder, style).entries);
            assert!(
                names.contains(&"Open in Visual Studio Code".to_owned()),
                "{names:?}"
            );
        }
    }

    /// In the compact menu the applications go into one "Open with"
    /// submenu ending with "Choose another app", as Windows 11 Explorer's;
    /// the editors sit above "Show more options", where Windows lists
    /// "Edit in Notepad", and a file's Terminal entry stays in the classic
    /// menu.
    ///
    /// parity: CMD-010, OPEN-013
    #[test]
    fn the_compact_menu_keeps_the_applications_in_open_with() {
        let code = EditorShortcut {
            id: "code.desktop".to_owned(),
            name: "Visual Studio Code".to_owned(),
            icon: None,
        };
        let viewer = ApplicationChoice {
            id: "org.gnome.Papers.desktop".to_owned(),
            name: "Papers".to_owned(),
            is_default: false,
            is_recommended: true,
            is_available: true,
            icon: None,
        };
        let facts = ItemFacts {
            editors: vec![code],
            applications: vec![viewer],
            ..file()
        };
        let entries = item_menu(&facts, MenuStyle::Compact).entries;
        let names = labels(&entries);
        assert_eq!(names[..2], ["Open", "Open with"], "{names:?}");
        assert!(!names.iter().any(|name| name.contains("Terminal")), "{names:?}");
        assert_eq!(
            names[names.len() - 4..],
            [
                "Properties",
                "-",
                "Open in Visual Studio Code",
                "-",
                "Show more options"
            ][1..]
        );
        let MenuEntry::Item(open_with) = &entries[1] else {
            panic!("Open with is an item");
        };
        // Windows 11 lists each app by its name, the file's default among
        // them.
        assert_eq!(labels(&open_with.submenu), ["Papers", "-", "Choose another app"]);
        let without_applications = labels(&item_menu(&file(), MenuStyle::Compact).entries);
        assert_eq!(without_applications[1], "Open with…");
    }

    /// A folder's Windows 11 menu has no Open with, as Windows 11's has
    /// none; with Settings' "Commands from other Linux file managers" on,
    /// one folder's has the "Open with" submenu a file has, after Open, as
    /// GNOME Files' folder menu has Open With (#595). Several folders, or
    /// the app's own commands off, leave it out.
    ///
    /// parity: OPEN-013
    #[test]
    fn a_folders_compact_menu_offers_open_with_only_with_the_linux_file_managers_commands() {
        let files = ApplicationChoice {
            id: "org.gnome.Nautilus.desktop".to_owned(),
            name: "Files".to_owned(),
            is_default: true,
            is_recommended: true,
            is_available: true,
            icon: None,
        };
        let on = ItemFacts {
            applications: vec![files],
            linux_file_manager_commands: true,
            ..folder()
        };
        let off = ItemFacts {
            linux_file_manager_commands: false,
            ..on.clone()
        };
        let without_own_commands = ItemFacts {
            own_commands: false,
            ..on.clone()
        };
        let several = ItemFacts {
            is_single: false,
            ..on.clone()
        };

        let entries = item_menu(&on, MenuStyle::Compact).entries;

        let names = labels(&entries);
        assert_eq!(names[..3], ["Open", "Open with", "Open in new tab"], "{names:?}");
        let MenuEntry::Item(open_with) = &entries[1] else {
            panic!("Open with is an item");
        };
        assert_eq!(labels(&open_with.submenu), ["Files", "-", "Choose another app"]);
        for facts in [off, without_own_commands, several] {
            let names = labels(&item_menu(&facts, MenuStyle::Compact).entries);
            assert!(
                !names
                    .iter()
                    .any(|name| name.starts_with("Open with") || name.starts_with("Open folder with")),
                "{names:?}"
            );
        }
        let no_applications = ItemFacts {
            applications: Vec::new(),
            ..on
        };
        let names = labels(&item_menu(&no_applications, MenuStyle::Compact).entries);
        assert_eq!(names[1], "Open folder with…", "{names:?}");
    }

    /// An editor's item carries the editor's desktop ID for its icon, and
    /// every item a menu disables says why.
    ///
    /// parity: CMD-031
    #[test]
    fn editors_show_their_icon_and_disabled_items_say_why() {
        let code = EditorShortcut {
            id: "code.desktop".to_owned(),
            name: "Visual Studio Code".to_owned(),
            icon: Some("com.visualstudio.code".to_owned()),
        };
        let in_version = ItemFacts {
            editors: vec![code],
            is_read_only: true,
            ..file()
        };
        let several = ItemFacts {
            is_single: false,
            ..folder()
        };

        let reasons = |facts: &ItemFacts| -> Vec<(String, Option<&'static str>)> {
            let menu = item_menu(facts, MenuStyle::Classic);
            let items = menu.entries.into_iter().filter_map(|entry| match entry {
                MenuEntry::Item(item) if item.availability == ItemAvailability::Disabled => Some(item),
                _ => None,
            });
            items.map(|item| (item.label, item.disabled_reason)).collect()
        };

        let editor = item_menu(&in_version, MenuStyle::Classic).entries[1].clone();
        let MenuEntry::Item(editor) = editor else {
            panic!("an editor is an item");
        };
        assert_eq!(editor.application_icon.as_deref(), Some("com.visualstudio.code"));
        for (label, reason) in reasons(&in_version) {
            assert_eq!(reason, Some(READ_ONLY_VERSION), "{label}");
        }
        for (label, reason) in reasons(&several) {
            assert_eq!(reason, Some(ONE_ITEM_AT_A_TIME), "{label}");
        }
    }

    /// The classic menu, as Windows 10's and Windows 11's "Show more
    /// options", has an "Open with" submenu after Open in Terminal: each
    /// app by its name, opening the item in that app, then "Choose another
    /// app"; a file with no apps has "Open with…" alone.
    ///
    /// parity: OPEN-013
    #[test]
    fn the_classic_menu_lists_the_items_applications_under_open_with() {
        let viewer = ApplicationChoice {
            id: "org.gnome.Papers.desktop".to_owned(),
            name: "Papers".to_owned(),
            is_default: true,
            is_recommended: true,
            is_available: true,
            icon: None,
        };
        let editor = ApplicationChoice {
            id: "org.gnome.TextEditor.desktop".to_owned(),
            name: "Text Editor".to_owned(),
            is_default: false,
            is_recommended: true,
            is_available: true,
            icon: None,
        };
        let one = ItemFacts {
            applications: vec![viewer.clone()],
            ..file()
        };
        let one = labels(&item_menu(&one, MenuStyle::Classic).entries);
        assert!(one.contains(&"Open with…".to_owned()), "{one:?}");
        assert!(!one.contains(&"Open with".to_owned()), "{one:?}");
        let facts = ItemFacts {
            applications: vec![viewer, editor],
            ..file()
        };

        let entries = item_menu(&facts, MenuStyle::Classic).entries;

        let names = labels(&entries);
        let open_with = names
            .iter()
            .position(|name| name == "Open with")
            .expect("Open with");
        assert_eq!(names[open_with + 1], "-", "{names:?}");
        let MenuEntry::Item(submenu) = &entries[open_with] else {
            panic!("Open with is an item");
        };
        assert_eq!(
            labels(&submenu.submenu),
            ["Papers", "Text Editor", "-", "Choose another app"]
        );
        let MenuEntry::Item(open) = &submenu.submenu[0] else {
            panic!("an application is an item");
        };
        assert_eq!(open.action, WindowAction::OpenWithApp.into());
        assert_eq!(open.target, Some("org.gnome.Papers.desktop".to_variant()));
        let without_applications = labels(&item_menu(&file(), MenuStyle::Classic).entries);
        assert!(
            without_applications.contains(&"Open with…".to_owned()),
            "{without_applications:?}"
        );
        assert!(!without_applications.contains(&"Open with".to_owned()));
    }

    /// parity: OPEN-023
    #[test]
    fn two_files_with_a_comparison_tool_offer_compare_files() {
        let two = ItemFacts {
            is_single: false,
            comparison: Comparison::TwoFiles,
            ..file()
        };
        assert!(labels(&item_menu(&two, MenuStyle::Classic).entries).contains(&"Compare files".to_owned()));
        assert!(
            !labels(&item_menu(&file(), MenuStyle::Classic).entries).contains(&"Compare files".to_owned())
        );
    }

    /// A search result or a Recent row lists Open file location once in
    /// the compact menu, after Share with and before Add to Favorites, as
    /// Windows 11's Gallery and Home list it; the classic menu lists it
    /// right after Open, as Windows' classic menu does, with the app's
    /// own "in new tab" and "in new window" beside it.
    ///
    /// parity: SRCH-015, SRCH-016, HOME-014
    #[test]
    fn a_search_result_offers_open_file_location_once_in_the_compact_menu() {
        let facts = ItemFacts {
            has_file_location: true,
            can_share: true,
            send_to: SendToTargets {
                mail: true,
                ..SendToTargets::default()
            },
            favorite: Some(("file:///home/user/report.pdf".to_owned(), false)),
            ..file()
        };

        assert_eq!(
            labels(&item_menu(&facts, MenuStyle::Compact).entries),
            [
                "Open",
                "Open with…",
                "Share with",
                "Open file location",
                "Add to Favorites",
                "Compress to…",
                "Copy as path",
                "Properties",
                "-",
                "Show more options",
            ]
        );
        let classic = labels(&item_menu(&facts, MenuStyle::Classic).entries);
        assert_eq!(
            classic[..4],
            [
                "Open",
                "Open file location",
                "Open file location in new tab",
                "Open file location in new window",
            ]
        );
        assert!(!labels(&item_menu(&file(), MenuStyle::Classic).entries)
            .contains(&"Open file location".to_owned()));
    }

    /// A folder's compact menu, as Windows 11's: Cut, Copy, Paste (shown
    /// only while there is something to paste), Rename and Delete in the
    /// strip, with no Share, then Open, Open in new tab, Open in new
    /// window, Pin to Quick access, Compress to, Copy as path, Properties,
    /// Open in Terminal and "Show more options". Settings' "Commands from
    /// other Linux file managers" is at its default, off, so there is no
    /// Open with.
    ///
    /// parity: CMD-008, CMD-010
    #[test]
    fn the_compact_menu_puts_the_edit_commands_in_its_strip() {
        let facts = ItemFacts {
            can_share: true,
            linux_file_manager_commands: false,
            ..folder()
        };
        let menu = item_menu(&facts, MenuStyle::Compact);

        let strip: Vec<&str> = menu.strip.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(strip, ["Cut", "Copy", "Paste", "Rename", "Delete"]);
        assert_eq!(menu.strip[2].availability, ItemAvailability::ShownWhileEnabled);
        assert_eq!(
            labels(&menu.entries),
            [
                "Open",
                "Open in new tab",
                "Open in new window",
                "Pin to Quick access",
                "Compress to…",
                "Copy as path",
                "Properties",
                "-",
                "Open in Terminal",
                "-",
                "Show more options",
            ]
        );
    }

    /// A file's compact menu, in the order of Windows 11's on a text file:
    /// Cut, Copy, Rename, Share and Delete in the strip, with their labels;
    /// then Open, Open with, Share with, Compress to (ZIP File and
    /// Additional options), Copy as path and Properties, the editors, and
    /// "Show more options". Several files keep the same strip, without
    /// Paste.
    ///
    /// parity: CMD-008, CMD-010
    #[test]
    fn a_file_compact_menu_follows_windows_11() {
        let facts = ItemFacts {
            can_share: true,
            send_to: SendToTargets {
                bluetooth: true,
                mail: true,
                phones: vec![SendToPhone {
                    label: "Pixel 8".to_owned(),
                    target: "gsconnect:/org/gnome/Shell/Extensions/GSConnect/Device/a1b2c3".to_owned(),
                }],
                ..SendToTargets::default()
            },
            ..file()
        };
        let menu = item_menu(&facts, MenuStyle::Compact);

        let strip: Vec<&str> = menu.strip.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(strip, ["Cut", "Copy", "Rename", "Share", "Delete"]);
        assert_eq!(
            labels(&menu.entries),
            [
                "Open",
                "Open with…",
                "Share with",
                "Compress to…",
                "Copy as path",
                "Properties",
                "-",
                "Show more options",
            ]
        );
        let submenu = |label: &str| {
            menu.entries
                .iter()
                .find_map(|entry| match entry {
                    MenuEntry::Item(item) if item.label == label => Some(labels(&item.submenu)),
                    _ => None,
                })
                .expect("the submenu is listed")
        };
        assert_eq!(
            submenu("Share with"),
            ["Bluetooth device", "Mail recipient", "Pixel 8"]
        );
        assert_eq!(
            submenu("Compress to…"),
            ["ZIP File", "7z File", "TAR File", "Additional options"]
        );
        let several = ItemFacts {
            is_single: false,
            ..facts.clone()
        };
        let strip: Vec<String> = item_menu(&several, MenuStyle::Compact)
            .strip
            .into_iter()
            .map(|item| item.label)
            .collect();
        assert_eq!(strip, ["Cut", "Copy", "Rename", "Share", "Delete"]);
        let unshared = labels(&item_menu(&file(), MenuStyle::Compact).entries);
        assert!(!unshared.contains(&"Share with".to_owned()), "{unshared:?}");
    }

    /// A folder's Open shows the app's folder; a file's, which another
    /// program opens, does not.
    ///
    /// parity: CMD-010
    #[test]
    fn only_a_folders_open_shows_the_apps_folder() {
        let art = |facts: &ItemFacts| {
            let entries = item_menu(facts, MenuStyle::Compact).entries;
            let open = items_of(&entries).next().expect("Open").clone();
            assert_eq!(open.label, "Open");
            open.art
        };
        assert_eq!(art(&folder()), Some(crate::icons::Art::Folder));
        assert_eq!(art(&file()), None);
    }

    /// With Settings' "Compress to opens the Create archive dialog" on,
    /// Compress to… has no submenu and opens the dialog itself.
    #[test]
    fn compress_to_opens_the_dialog_once_chosen() {
        let facts = ItemFacts {
            compress_dialog: true,
            ..file()
        };
        let menu = item_menu(&facts, MenuStyle::Compact);
        let compress = menu
            .entries
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Item(item) if item.label == "Compress to…" => Some(item),
                _ => None,
            })
            .expect("Compress to… is listed");
        assert!(compress.submenu.is_empty(), "no submenu");
        assert_eq!(compress.action, MenuAction::Window(WindowAction::CompressTo));
    }

    /// Drawn as Windows 10 File Explorer's menu (the Windows 10 choice), a
    /// file's Share sits just above Open with, as Windows 10 (1903 and
    /// later) lists it, and the folder menu's Undo and Redo keep their
    /// shortcut text, "Ctrl+Z" and "Ctrl+Y", which no other row shows; the
    /// rest is the classic look.
    ///
    /// parity: CMD-009, CMD-011, LOOK-019
    #[test]
    fn windows_10s_look_puts_share_above_open_with_and_shows_undos_keys() {
        let facts = ItemFacts {
            can_share: true,
            ..file()
        };
        let entries = windows_10_look(item_menu(&facts, MenuStyle::Classic).entries);
        let names = labels(&entries);
        assert_eq!(
            &names[..7],
            [
                "Open",
                "Share",
                "Open with…",
                "-",
                "Copy as path",
                "Restore previous versions",
                "-"
            ],
            "{names:?}"
        );
        assert!(
            items_of(&entries).all(|item| item.shortcut.is_none()),
            "no shortcut text on an item's menu"
        );
        assert_eq!(
            items_of(&entries)
                .filter(|item| item.emphasised)
                .map(|item| item.label.as_str())
                .collect::<Vec<_>>(),
            ["Open"]
        );
        // The classic look of Windows 11 is unchanged.
        let classic = labels(&classic_look(item_menu(&facts, MenuStyle::Classic).entries));
        assert_eq!(
            &classic[..5],
            ["Open", "Open with…", "-", "Copy as path", "Share"]
        );

        let background = windows_10_look(background_menu(
            "Undo Rename",
            "Redo Delete",
            &[],
            submenus(),
            true,
        ));
        let shortcuts: Vec<(&str, &str)> = items_of(&background)
            .filter_map(|item| item.shortcut.map(|keys| (item.label.as_str(), keys)))
            .collect();
        assert_eq!(shortcuts, [("Undo Rename", "Ctrl+Z"), ("Redo Delete", "Ctrl+Y")]);
    }

    /// A file's classic menu, in the order of Windows 11's "Show more
    /// options" on a text file, without what is Windows' own: Open, Open
    /// with; Copy as path, Share and Restore previous versions; Send to;
    /// Cut and Copy; Delete and Rename; Properties.
    ///
    /// parity: CMD-009, CMD-038
    #[test]
    fn a_file_classic_menu_follows_windows_11() {
        let facts = ItemFacts {
            can_share: true,
            ..file()
        };
        let menu = item_menu(&facts, MenuStyle::Classic);

        assert_eq!(
            labels(&menu.entries),
            [
                "Open",
                "Open with…",
                "-",
                "Copy as path",
                "Share",
                "Restore previous versions",
                "-",
                "Send to",
                "-",
                "Cut",
                "Copy",
                "-",
                "Create shortcut",
                "Delete",
                "Rename",
                "-",
                "Duplicate",
                "New folder with selection",
                "Open containing folder in Terminal",
                "Compress to…",
                "-",
                "Properties",
            ]
        );
    }

    /// The folder's compact menu lists what Explorer's does on blank
    /// space and ends with "Show more options", which opens the classic
    /// one with everything else; View, Sort by and New are submenus.
    ///
    /// parity: CMD-010, CMD-011
    #[test]
    fn the_compact_background_menu_ends_with_show_more_options() {
        let sort = vec![item("Name", Icon::ArrowSort, WindowAction::Sort).into()];
        let submenus = BackgroundSubmenus {
            view: Vec::new(),
            sort: sort.clone(),
            group: Vec::new(),
            new: Vec::new(),
        };
        let steps = UndoRedo {
            undo: Some("Undo New".to_owned()),
            redo: Some("Redo Rename".to_owned()),
        };
        let menu = compact_background_menu(&steps, submenus);
        let MenuEntry::Item(sort_by) = &menu.entries[1] else {
            panic!("Sort by is an item");
        };
        assert_eq!(sort_by.submenu, sort, "Sort by opens the sort menu in place");
        assert_eq!(
            labels(&menu.entries),
            [
                "View",
                "Sort by",
                "Group by",
                "-",
                "Undo New",
                "New",
                "Properties",
                "-",
                "Open in Terminal",
                "-",
                "Show more options",
            ]
        );
        let strip: Vec<&str> = menu.strip.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(strip, ["Paste"], "Paste alone in the icon row");
    }

    /// The folder's applications and Open folder with… follow Open in
    /// Terminal (OPEN-013).
    ///
    /// parity: CMD-011, OPS-029, OPEN-013
    #[test]
    fn the_background_menu_acts_on_the_folder() {
        let files = ApplicationChoice {
            id: "org.gnome.Nautilus.desktop".to_owned(),
            name: "Files".to_owned(),
            is_default: true,
            is_recommended: true,
            is_available: true,
            icon: None,
        };
        assert_eq!(
            labels(&background_menu(
                "Undo Rename",
                "Redo",
                &[files],
                submenus(),
                true
            )),
            [
                "View",
                "Sort by",
                "Group by",
                "Refresh",
                "-",
                "Paste",
                "Undo Rename",
                "Redo",
                "-",
                "Open in Terminal",
                "Open with Files",
                "Open folder with…",
                "-",
                "New",
                "-",
                "Pin this folder",
                "Cache this folder for search",
                "Calculate folder sizes",
                "Previous versions",
                "-",
                "Properties",
            ]
        );
    }

    /// With the Settings switch `ownMenuCommands` off, the
    /// item menus in both styles list only Windows 11's commands: Extract
    /// all… without Extract here, one Open file location, a link's "Open
    /// file location" for Show target, also when it is a search result, and
    /// none of the app's tools; the
    /// folder's menu has no applications and no folder tools.
    ///
    /// parity: CMD-041
    #[test]
    fn without_the_apps_own_commands_the_menus_list_windows_commands_only() {
        let own = [
            "Extract here",
            "Compare files",
            "Show target",
            "Open file location in new tab",
            "Open file location in new window",
            "Duplicate",
            "New folder with selection",
            "Open containing folder in Terminal",
            "Compress to…",
            "Calculate folder size",
            "Cache this folder for search",
            "Sign out of server…",
            "Rename items…",
            "Bulk rename…",
            "Open folder with…",
        ];
        let archive = ItemFacts {
            shape: ItemShape::ZipArchive,
            location: ItemLocation::SmbShare,
            has_file_location: true,
            is_symlink: true,
            comparison: Comparison::TwoFiles,
            ..file()
        };
        let folders = ItemFacts {
            location: ItemLocation::SmbShare,
            is_single: false,
            ..folder()
        };
        for facts in [archive, folders] {
            let classic = labels(&item_menu(&facts, MenuStyle::Classic).entries);
            assert!(classic.contains(&"Duplicate".to_owned()), "on by default");
            let windows = ItemFacts {
                own_commands: false,
                ..facts.clone()
            };
            for style in [MenuStyle::Compact, MenuStyle::Classic] {
                let menu = labels(&item_menu(&windows, style).entries);
                for label in own {
                    // The compact menu's "Compress to…" is Windows' own
                    // submenu, not the app's dialog of that name.
                    if style == MenuStyle::Compact && label == "Compress to…" {
                        continue;
                    }
                    assert!(
                        !menu.contains(&label.to_owned()),
                        "{style:?} leaves out {label}: {menu:?}"
                    );
                }
            }
        }
        let windows = ItemFacts {
            own_commands: false,
            ..archive_facts()
        };
        let classic = labels(&item_menu(&windows, MenuStyle::Classic).entries);
        assert_eq!(
            classic[..4],
            ["Open", "Open file location", "Extract all…", "Open with…"]
        );
        let location = item_menu(&windows, MenuStyle::Classic)
            .entries
            .into_iter()
            .find_map(|entry| match entry {
                MenuEntry::Item(item) if item.label == "Open file location" => Some(item.action),
                _ => None,
            });
        assert_eq!(
            location,
            Some(MenuAction::Window(WindowAction::ShowTarget)),
            "a found link's one Open file location goes to its target"
        );
        let link = ItemFacts {
            has_file_location: false,
            ..windows
        };
        let compact = labels(&item_menu(&link, MenuStyle::Compact).entries);
        assert!(
            compact.contains(&"Open file location".to_owned()),
            "a link's Show target: {compact:?}"
        );
        assert_eq!(
            labels(&background_menu("Undo Rename", "Redo", &[], submenus(), false)),
            [
                "View",
                "Sort by",
                "Group by",
                "Refresh",
                "-",
                "Paste",
                "Undo Rename",
                "Redo",
                "-",
                "Open in Terminal",
                "-",
                "New",
                "-",
                "Properties",
            ]
        );
    }

    /// A ZIP search result that is a link.
    fn archive_facts() -> ItemFacts {
        ItemFacts {
            shape: ItemShape::ZipArchive,
            has_file_location: true,
            is_symlink: true,
            ..file()
        }
    }

    /// parity: OPS-040
    #[test]
    fn the_recycle_bin_menus_restore_delete_and_empty() {
        assert_eq!(
            labels(&recycle_bin_item_menu(true)),
            ["Restore", "-", "Cut", "-", "Delete", "-", "Properties"]
        );
        let steps = UndoRedo {
            undo: Some("Undo Delete".to_owned()),
            redo: None,
        };
        assert_eq!(
            labels(&recycle_bin_background_menu(&steps, submenus())),
            [
                "View",
                "Sort by",
                "Group by",
                "Refresh",
                "-",
                "Empty Recycle Bin",
                "Undo Delete",
                "-",
                "Properties"
            ]
        );
    }
}
