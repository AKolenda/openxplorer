// SPDX-License-Identifier: AGPL-3.0-only
//! The context menus of places: the drives and network locations of the
//! sidebar and This PC.
//!
//! Ports `driveMenu`, `networkLocationMenu` and the menus of This PC's
//! cards (`shares()` and the Devices and drives cards of `renderLanding`)
//! in `v2.0.0:desktop/ui/app.js`, with Dolphin's Eject and Safely remove added
//! where a drive allows them. A menu is data ([`PlaceMenu`]); its items
//! run window actions with the place as their target, and the menu opens
//! where the pointer is ([`popup_place_menu`]).
//!
//! Drives and network places also offer Open in Terminal
//! (`terminalMenuItem`, disabled where no terminal can open: phones,
//! cameras and a server's share list), "Cache this folder for search"
//! where the folder can be indexed (`cacheMenuItems`) and Properties. The
//! Python app had the Terminal item on network places only, and the cache
//! item on drives only. A removable drive also offers Format…, the app's
//! own Format dialog, and Open in Disks where GNOME Disks is installed.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib, graphene};
use ox_core::location::{
    is_device_location, is_remote_location, is_smb_location, is_smb_server, is_smb_share_root,
    RECENT_LOCATIONS_URI, RECENT_URI, TRASH_URI,
};
use ox_core::places::{NetworkKind, NetworkLocation};
use ox_core::search::Caching;

use crate::devices::Removal;
use crate::icons::Icon;
use crate::volumes::{MountControls, VolumeKind};

use super::cache_folder::cache_item;
use super::context_menu::{classic_look, more_options_item};
use super::folder_pane::FolderPane;
use super::menu_popover::{MenuEntry, MenuItem, MenuPopover, MenuStyle};
use super::sidebar::menu::{compress_to_item, pin_menu};
use super::window_action::WindowAction;
use super::BrowserWindow;

/// What a place's menu is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PlaceMenu {
    /// A mounted drive or device in the sidebar, Local Disk included
    /// (`driveMenu`).
    Drive {
        /// Its root.
        uri: String,
        /// A drive or a phone.
        kind: VolumeKind,
        /// What the mount allows.
        controls: MountControls,
    },
    /// A volume still to be mounted (`driveMenu` with a volume).
    Volume {
        /// The volume's id for the mount request.
        id: String,
    },
    /// A network location in the sidebar (`networkLocationMenu`).
    Network(NetworkLocation),
    /// A saved share's card on This PC (`shares()`).
    SavedShare {
        /// The saved share.
        uri: String,
        /// The root of the mount that serves it while it is connected,
        /// which Disconnect ends: the window finds it as the menu opens
        /// ([`popup_place_menu_in`]).
        mount: Option<String>,
    },
    /// The sidebar's Recycle Bin (Dolphin's Trash place, SIDE-025).
    RecycleBin {
        /// Whether anything is in it; Empty Recycle Bin is disabled if not.
        has_items: bool,
    },
    /// The sidebar's Recent files.
    RecentFiles,
    /// The Recent locations row (SIDE-026).
    RecentLocations,
    /// A Quick access tile of Home: a pinned folder, `editable` when the
    /// user pinned it (SIDE-011), not for a standard folder.
    QuickAccessPin {
        /// The folder it opens.
        uri: String,
        /// Whether Edit… can change it.
        editable: bool,
    },
    /// A row of Home's Recent or Favorites list: the file at `uri`
    /// (HOME-036).
    HomeFile {
        /// The file it stands for.
        uri: String,
        /// Whether it is among the Favorites.
        favorite: bool,
        /// Whether it is a row of Recent, which offers Remove from list.
        recent: bool,
    },
}

/// Open on the folder, drive or share at `uri`, which the app opens itself.
pub(super) fn open_place_item(uri: &str) -> MenuEntry {
    MenuItem::with_text_target(
        ox_core::i18n::gettext_static("Open"),
        Icon::Folder,
        WindowAction::GoTo,
        uri,
    )
    .opening_in_the_app()
    .into()
}

/// An item that runs `action` with the place `target`.
fn item(label: &str, glyph: Icon, action: WindowAction, target: &str) -> MenuEntry {
    let item = MenuItem {
        target: Some(target.to_variant()),
        ..MenuItem::new(label, glyph, action)
    };
    MenuEntry::Item(item)
}

/// The window action of `removal`.
pub(super) fn removal_action(removal: Removal) -> WindowAction {
    match removal {
        Removal::Disconnect => WindowAction::Disconnect,
        Removal::Eject => WindowAction::Eject,
        Removal::SafelyRemove => WindowAction::SafelyRemove,
    }
}

/// Disconnect, Eject and Safely remove, as `controls` allow them. Without
/// the app's own commands (`own_commands`) there is no Safely remove, as
/// Windows has it in the notification area only: a drive that can also
/// be ejected keeps Eject, and one that can only be powered off offers
/// that as Eject, as Windows' Eject of a USB disk does.
fn removal_items(uri: &str, kind: VolumeKind, controls: MountControls, own_commands: bool) -> Vec<MenuEntry> {
    let offered = Removal::offered(controls);
    let has_eject = offered.contains(&Removal::Eject);
    let items = offered.into_iter().filter_map(|removal| {
        let label = match removal {
            Removal::SafelyRemove if !own_commands && has_eject => return None,
            Removal::SafelyRemove if !own_commands => Removal::Eject.label(kind),
            _ => removal.label(kind),
        };
        Some(item(label, Icon::ArrowEject, removal_action(removal), uri))
    });
    items.collect()
}

/// Open in Disks, where GNOME Disks is installed, and Format…, the app's
/// own dialog, for the removable drive at `uri` (DEV-012), as Dolphin
/// offers its partition manager.
fn disks_items(uri: &str, controls: MountControls) -> Vec<MenuEntry> {
    let open = controls.can_open_in_disks.then(|| {
        item(
            ox_core::i18n::gettext_static("Open in Disks"),
            Icon::Settings,
            WindowAction::OpenInDisks,
            uri,
        )
    });
    let format = controls.can_format.then(|| {
        item(
            ox_core::i18n::gettext_static("Format…"),
            Icon::HardDrive,
            WindowAction::FormatDrive,
            uri,
        )
    });
    open.into_iter().chain(format).collect()
}

/// Open in Terminal for the place at `uri`, disabled where no terminal
/// can open there (`terminalMenuItem`): anywhere but a local folder, an
/// SMB share or an SFTP, FTP, WebDAV or NFS place.
fn terminal_item(uri: &str) -> MenuEntry {
    let can_open = terminal_opens_at(uri);
    let terminal = MenuItem::with_text_target(
        &ox_core::i18n::gettext("Open in Terminal"),
        Icon::WindowConsole,
        WindowAction::OpenInTerminalOf,
        uri,
    );
    terminal.disabled_when(!can_open).into()
}

/// Whether a terminal can open at `uri` (`terminalMenuItem`): a local
/// folder, an SMB share or an SFTP, FTP, WebDAV or NFS place, not a
/// server's share list or a page such as Network or Gallery.
pub(super) fn terminal_opens_at(uri: &str) -> bool {
    let is_share = (is_smb_location(uri) || is_remote_location(uri)) && !is_smb_server(uri);
    uri.starts_with("file:") || is_share
}

/// "Cache this folder for search" for the place at `uri`, where it can be
/// indexed.
fn cache_entries(uri: &str, caching: Option<Caching>) -> Vec<MenuEntry> {
    caching
        .map(|caching| cache_item(uri, caching).into())
        .into_iter()
        .collect()
}

/// Why a phone's or a camera's root cannot be copied: it has no path on
/// this computer that a shortcut could point to.
const DEVICE_NOT_COPIED: &str =
    crate::i18n::message_id("A phone or camera cannot be copied. Open it and select what to copy.");

/// Why a drive cannot be renamed from its menu.
const DRIVE_NOT_RENAMED: &str = crate::i18n::message_id("Only a removable drive can be renamed here.");

/// Copy and Rename, the icon strip Windows 11 shows on a drive. Copy
/// copies the drive as Windows Explorer does: a paste of it into a folder
/// makes a shortcut to the drive there, never a copy of what it holds
/// ([`super::drive_shortcuts`]). A phone's or a camera's Copy is greyed
/// out, saying why: its root has no path a shortcut could point to.
/// Rename changes a removable drive's volume label ([`rename_drive_item`]).
pub(super) fn drive_strip(uri: &str, controls: MountControls) -> Vec<MenuItem> {
    vec![
        MenuItem::with_text_target(
            &ox_core::i18n::gettext("Copy"),
            Icon::Copy,
            WindowAction::CopyFolder,
            uri,
        )
        .with_shortcut("Ctrl+C")
        .disabled_because(
            is_device_location(uri),
            ox_core::i18n::gettext_static(DEVICE_NOT_COPIED),
        ),
        rename_drive_item(uri, controls),
    ]
}

/// Rename for the drive at `uri`: it changes the volume label of a
/// removable drive, as Windows' Rename of a drive does, and is grayed out,
/// saying why, for Local Disk and other drives the app cannot relabel.
fn rename_drive_item(uri: &str, controls: MountControls) -> MenuItem {
    if controls.can_format {
        return MenuItem::with_text_target(
            &ox_core::i18n::gettext("Rename"),
            Icon::Rename,
            WindowAction::RenameDrive,
            uri,
        );
    }
    MenuItem::with_text_target(
        &ox_core::i18n::gettext("Rename"),
        Icon::Rename,
        WindowAction::RenameFolder,
        uri,
    )
    .disabled_because(true, ox_core::i18n::gettext_static(DRIVE_NOT_RENAMED))
}

/// Pin to Quick access for the drive at `uri`, or Unpin while it is
/// `pinned`.
fn drive_pin_item(uri: &str, pinned: bool) -> MenuEntry {
    let (label, action) = if pinned {
        ("Unpin from Quick access", WindowAction::Unpin)
    } else {
        ("Pin to Quick access", WindowAction::PinLocation)
    };
    MenuItem::with_text_target(&ox_core::i18n::gettext(label), Icon::Pin, action, uri).into()
}

/// A drive's Properties, with its key.
fn drive_properties(uri: &str) -> MenuEntry {
    MenuItem::with_text_target(
        &ox_core::i18n::gettext("Properties"),
        Icon::Wrench,
        WindowAction::PropertiesOf,
        uri,
    )
    .with_shortcut("Alt+Enter")
    .into()
}

/// Analyze disk usage…, the app's own, which Windows 11 does not have.
fn analyze_item(uri: &str) -> MenuEntry {
    item(
        ox_core::i18n::gettext_static("Analyze disk usage…"),
        Icon::HardDrive,
        WindowAction::AnalyzeDiskUsageOf,
        uri,
    )
}

/// A drive's menu in `style`, in Windows 11's order (checked on Windows 11
/// on 2026-11-07: Copy and Rename in the strip, then Open, Open in new tab,
/// Open in new window, Turn on `BitLocker`, Format…, Pin to Quick access,
/// Pin to Start, Properties and Show more options), without `BitLocker` and
/// Pin to Start, which the app has no counterpart of. Format… shows where
/// the app formats the drive, and Eject, Safely remove or Disconnect
/// where the drive allows them, as Windows lists Eject after Format….
///
/// The classic menu ("Show more options") lists every item: the same, then
/// Open in Terminal and "Cache this folder for search" (`driveMenu`), Open
/// in Disks, and Copy and Rename as rows. Without the app's own commands
/// (CMD-041) it has no cache item, Open in Disks or Safely remove.
fn drive_menu(
    uri: &str,
    kind: VolumeKind,
    controls: MountControls,
    facts: PlaceFacts,
    style: MenuStyle,
) -> (Vec<MenuEntry>, Vec<MenuItem>) {
    let open = MenuItem::with_text_target(
        &ox_core::i18n::gettext("Open"),
        Icon::Folder,
        WindowAction::GoTo,
        uri,
    )
    .opening_in_the_app()
    .with_shortcut("Enter");
    let mut entries: Vec<MenuEntry> = vec![
        open.into(),
        item(
            ox_core::i18n::gettext_static("Open in new tab"),
            Icon::OpenInNewTab,
            WindowAction::OpenTab,
            uri,
        ),
        item(
            ox_core::i18n::gettext_static("Open in new window"),
            Icon::OpenInNewWindow,
            WindowAction::OpenWindow,
            uri,
        ),
    ];
    let format = controls.can_format.then(|| {
        item(
            ox_core::i18n::gettext_static("Format…"),
            Icon::HardDrive,
            WindowAction::FormatDrive,
            uri,
        )
    });
    let removals = removal_items(uri, kind, controls, facts.own_commands);
    let properties = drive_properties(uri);
    let analyze = facts.disk_usage.then(|| analyze_item(uri));
    match style {
        MenuStyle::Compact => {
            entries.extend(format);
            entries.extend(removals);
            entries.push(drive_pin_item(uri, facts.pinned));
            entries.extend(analyze);
            entries.push(properties);
            (entries, drive_strip(uri, controls))
        }
        MenuStyle::Classic => {
            entries.push(drive_pin_item(uri, facts.pinned));
            entries.push(terminal_item(uri));
            if !is_device_location(uri) && facts.own_commands {
                entries.extend(cache_entries(uri, facts.caching));
            }
            entries.extend(analyze);
            let mut drive_tools: Vec<MenuEntry> = format.into_iter().collect();
            let disks = disks_items(uri, controls).into_iter().filter(|entry| {
                !matches!(entry, MenuEntry::Item(item) if item.label == ox_core::i18n::gettext_static("Format…"))
            });
            drive_tools.extend(disks.filter(|_| facts.own_commands));
            drive_tools.extend(removals);
            if !drive_tools.is_empty() {
                entries.push(MenuEntry::Divider);
                entries.extend(drive_tools);
            }
            entries.push(MenuEntry::Divider);
            entries.extend(drive_strip(uri, controls).into_iter().map(MenuEntry::from));
            entries.push(MenuEntry::Divider);
            entries.push(properties);
            (entries, Vec::new())
        }
    }
}

/// A Home Quick access tile's menu in `style`, in Windows 11's order
/// (checked on Windows 11 on 2026-11-14): Copy alone in the strip, then
/// Open (Enter), Open in new tab, Open in new window, Unpin from Quick
/// access, Compress to, Copy as path (Ctrl+Shift+C), Properties
/// (Alt+Enter) and Open in Terminal, without Pin to Start, which is
/// Windows' own. A share's root has no Copy, as in the navigation pane.
///
/// The classic menu ("Show more options") is the pin's whole menu, with
/// the app's own items Windows does not list (Open folder with…, "Cache
/// this folder for search", Sign out of server…, Edit…), unless the menus
/// list Windows' commands only, and Copy as a row.
fn quick_access_pin_menu(
    uri: &str,
    editable: bool,
    facts: PlaceFacts,
    style: MenuStyle,
) -> (Vec<MenuEntry>, Vec<MenuItem>) {
    let target = |label: &str, glyph: Icon, action: WindowAction| -> MenuItem {
        MenuItem::with_text_target(&ox_core::i18n::gettext(label), glyph, action, uri)
    };
    let copy: Vec<MenuItem> = (!is_smb_share_root(uri))
        .then(|| target("Copy", Icon::Copy, WindowAction::CopyFolder).with_shortcut("Ctrl+C"))
        .into_iter()
        .collect();
    match style {
        MenuStyle::Compact => {
            let entries = vec![
                target("Open", Icon::Folder, WindowAction::GoTo)
                    .opening_in_the_app()
                    .with_shortcut("Enter")
                    .into(),
                target("Open in new tab", Icon::OpenInNewTab, WindowAction::OpenTab).into(),
                target(
                    "Open in new window",
                    Icon::OpenInNewWindow,
                    WindowAction::OpenWindow,
                )
                .into(),
                target("Unpin from Quick access", Icon::Unpin, WindowAction::Unpin).into(),
                compress_to_item(uri, facts.compress_dialog).into(),
                target("Copy as path", Icon::CopyAsPath, WindowAction::CopyPathOf)
                    .with_shortcut("Ctrl+Shift+C")
                    .into(),
                target("Properties", Icon::Wrench, WindowAction::PropertiesOf)
                    .with_shortcut("Alt+Enter")
                    .into(),
                MenuEntry::Divider,
                terminal_item(uri),
            ];
            (entries, copy)
        }
        MenuStyle::Classic => {
            let mut entries = pin_menu(uri, facts, editable);
            if !copy.is_empty() {
                entries.push(MenuEntry::Divider);
                entries.extend(copy.into_iter().map(MenuEntry::from));
            }
            (entries, Vec::new())
        }
    }
}

/// `networkLocationMenu`: opening, a computer's Pin to Quick access (or
/// Unpin while `pinned`), Open in Terminal, the cache item,
/// keeping or removing a share, Sign out for SMB, Disconnect for a
/// connected SFTP, FTP, WebDAV or NFS place and for any mount the volume
/// monitor can end (Eject where it can eject it), and Properties of a mount or
/// a connected share. Without the app's own commands (CMD-041) it has no
/// cache item, Keep in Network or Sign out of server….
fn network_entries(location: &NetworkLocation, facts: PlaceFacts) -> Vec<MenuEntry> {
    let uri = location.uri.as_str();
    let mut entries = vec![
        open_place_item(uri),
        item(
            ox_core::i18n::gettext_static("Open in new tab"),
            Icon::OpenInNewTab,
            WindowAction::OpenTab,
            uri,
        ),
        item(
            ox_core::i18n::gettext_static("Open in new window"),
            Icon::OpenInNewWindow,
            WindowAction::OpenWindow,
            uri,
        ),
    ];
    // A computer's Pin to Quick access, as Windows 11's (checked on build
    // 26200); Windows' Create shortcut is not offered yet.
    if location.kind == NetworkKind::Server {
        entries.push(drive_pin_item(uri, facts.pinned));
    }
    entries.push(terminal_item(uri));
    if facts.own_commands {
        entries.extend(cache_entries(uri, facts.caching));
    }
    entries.extend(remove_saved_item(location));
    entries.extend(own_network_items(location, facts));
    entries.extend(disconnect_item(location, facts));
    entries.extend(network_properties(location));
    entries
}

/// Whether `location` is a share or a folder on a server, not a computer.
fn is_network_share(location: &NetworkLocation) -> bool {
    let uri = location.uri.as_str();
    (is_smb_location(uri) || is_remote_location(uri))
        && !is_smb_server(uri)
        && location.kind != NetworkKind::Server
}

/// Remove saved location, for a share the user keeps.
fn remove_saved_item(location: &NetworkLocation) -> Option<MenuEntry> {
    (is_network_share(location) && location.is_saved).then(|| {
        item(
            ox_core::i18n::gettext_static("Remove saved location"),
            Icon::Pin,
            WindowAction::RemoveSavedLocation,
            &location.uri,
        )
    })
}

/// The app's own commands on a network location (CMD-041): Keep in Network
/// for a browsed share, which Windows keeps with Map network drive, and Sign
/// out of server…; none while the menus list Windows' commands only.
fn own_network_items(location: &NetworkLocation, facts: PlaceFacts) -> Vec<MenuEntry> {
    let uri = location.uri.as_str();
    let mut entries = Vec::new();
    if !facts.own_commands {
        return entries;
    }
    if is_network_share(location) && !location.is_saved {
        entries.push(item(
            ox_core::i18n::gettext_static("Keep in Network"),
            Icon::Pin,
            WindowAction::KeepInNetwork,
            uri,
        ));
    }
    if is_smb_location(uri) {
        entries.push(item(
            ox_core::i18n::gettext_static("Sign out of server…"),
            Icon::ArrowEject,
            WindowAction::SignOut,
            uri,
        ));
    }
    entries
}

/// Disconnect, or Eject where that is how the connection ends.
fn disconnect_item(location: &NetworkLocation, facts: PlaceFacts) -> Option<MenuEntry> {
    let uri = location.uri.as_str();
    // SFTP, FTP, WebDAV and NFS keep no OpenXplorer credentials to forget:
    // their connection is ended as a mount, as Dolphin and Files do.
    // 内核挂载的 fstab 网络共享同样由会话卸载，仅在卷监视器允许卸载时提供断开。
    // Any other mount, an SMB share too, ends as the button of its row in
    // the navigation pane ends it, which the pane may leave out (SIDE-034).
    let without_controls = (is_remote_location(uri) && location.is_connected).then_some(Removal::Disconnect);
    let removal = facts.removal.or(without_controls)?;
    Some(item(
        removal.label(VolumeKind::Drive),
        Icon::ArrowEject,
        removal_action(removal),
        uri,
    ))
}

/// Whether the place itself can be read now: a mount, or a connected share.
fn is_connected_share(location: &NetworkLocation) -> bool {
    location.kind == NetworkKind::Mount || (is_network_share(location) && location.is_connected)
}

/// Properties, for a place that can be read now.
fn network_properties(location: &NetworkLocation) -> Option<MenuEntry> {
    is_connected_share(location).then(|| {
        item(
            ox_core::i18n::gettext_static("Properties"),
            Icon::Wrench,
            WindowAction::PropertiesOf,
            &location.uri,
        )
    })
}

/// What a drive's or a network drive's row in the navigation pane adds to
/// its menu, as the pane knows it.
pub(super) struct TreeRow {
    /// Expand or Collapse; without one the row has Open.
    pub expander: Option<MenuItem>,
    /// Copy, Paste and Rename, those the place allows.
    pub strip: Vec<MenuItem>,
    /// New, where the place takes new items.
    pub new: Option<MenuItem>,
}

/// The menu of the row `row` of the drive or network drive `place` in the
/// navigation pane, in `style`, in Windows 11's order (measured on build
/// 26200.9974, 2026-12-31), which is one for both but for the lines of the
/// classic menu:
///
/// - compact: Copy, Paste and Rename in the strip; Expand; a line; Open in
///   new tab and window, Format… or Disconnect, Pin to Quick access, New and
///   Properties;
/// - classic: Expand in bold; Pin to Quick access; Open in new tab and
///   window, Restore previous versions, Format… or Disconnect; Open in
///   Terminal; Copy and Paste; Rename; New; Properties, with a network
///   drive's pin and Restore previous versions first in the group of the
///   Open commands.
///
/// The app's own commands (CMD-041) have a group of their own after Open in
/// Terminal; Analyze disk usage… is in the compact menu too. `None` for a
/// place that is neither, such as a computer.
pub(super) fn tree_row_menu(
    place: &PlaceMenu,
    row: TreeRow,
    facts: PlaceFacts,
    style: MenuStyle,
) -> Option<(Vec<MenuEntry>, Vec<MenuItem>)> {
    let (uri, changes, own, analyze, properties, is_network) = match place {
        PlaceMenu::Drive { uri, kind, controls } => {
            let (disks, format): (Vec<_>, Vec<_>) = disks_items(uri, *controls).into_iter().partition(
                |entry| matches!(entry, MenuEntry::Item(item) if item.action == WindowAction::OpenInDisks.into()),
            );
            let mut changes = format;
            changes.extend(removal_items(uri, *kind, *controls, facts.own_commands));
            let mut own = Vec::new();
            if facts.own_commands {
                if !is_device_location(uri) {
                    own.extend(cache_entries(uri, facts.caching));
                }
                own.extend(disks);
            }
            let analyze = facts.disk_usage.then(|| analyze_item(uri));
            (
                uri.as_str(),
                changes,
                own,
                analyze,
                Some(drive_properties(uri)),
                false,
            )
        }
        PlaceMenu::Network(location) if location.kind != NetworkKind::Server => {
            let uri = location.uri.as_str();
            let changes = disconnect_item(location, facts)
                .into_iter()
                .chain(remove_saved_item(location))
                .collect();
            let mut own = Vec::new();
            if facts.own_commands {
                own.extend(cache_entries(uri, facts.caching));
            }
            own.extend(own_network_items(location, facts));
            let properties = is_connected_share(location).then(|| drive_properties(uri));
            (uri, changes, own, None, properties, true)
        }
        _ => return None,
    };
    let first: MenuEntry = match row.expander {
        Some(expander) if style == MenuStyle::Classic => expander.emphasised().into(),
        Some(expander) => expander.into(),
        None => open_place_item(uri),
    };
    let elsewhere = open_elsewhere(uri);
    let pin = drive_pin_item(uri, facts.pinned);
    let new = row.new.map(MenuEntry::from);
    if style == MenuStyle::Compact {
        let mut opens = Vec::from(elsewhere);
        opens.extend(changes);
        opens.push(pin);
        opens.extend(analyze);
        opens.extend(new);
        opens.extend(properties);
        return Some((in_groups(vec![vec![first], opens]), row.strip));
    }
    let versions = properties.is_some().then(|| {
        item(
            ox_core::i18n::gettext_static("Restore previous versions"),
            Icon::History,
            WindowAction::PreviousVersionsOf,
            uri,
        )
    });
    let mut groups = vec![vec![first]];
    if is_network {
        let mut opens = vec![pin];
        opens.extend(versions);
        opens.extend(elsewhere);
        opens.extend(changes);
        groups.push(opens);
    } else {
        groups.push(vec![pin]);
        let mut opens = Vec::from(elsewhere);
        opens.extend(versions);
        opens.extend(changes);
        groups.push(opens);
    }
    groups.push(vec![terminal_item(uri)]);
    groups.push(own.into_iter().chain(analyze).collect());
    let (rename, copies): (Vec<_>, Vec<_>) = row.strip.into_iter().partition(|item| {
        [WindowAction::RenameFolder, WindowAction::RenameDrive]
            .into_iter()
            .any(|action| item.action == action.into())
    });
    groups.push(copies.into_iter().map(MenuEntry::from).collect());
    groups.push(rename.into_iter().map(MenuEntry::from).collect());
    groups.push(new.into_iter().collect());
    groups.push(properties.into_iter().collect());
    Some((in_groups(groups), Vec::new()))
}

/// Open in new tab and Open in new window for the place at `uri`.
fn open_elsewhere(uri: &str) -> [MenuEntry; 2] {
    [
        item(
            ox_core::i18n::gettext_static("Open in new tab"),
            Icon::OpenInNewTab,
            WindowAction::OpenTab,
            uri,
        ),
        item(
            ox_core::i18n::gettext_static("Open in new window"),
            Icon::OpenInNewWindow,
            WindowAction::OpenWindow,
            uri,
        ),
    ]
}

/// `groups` one after the other with a line between each two that have
/// something.
fn in_groups(groups: Vec<Vec<MenuEntry>>) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    for group in groups.into_iter().filter(|group| !group.is_empty()) {
        if !entries.is_empty() {
            entries.push(MenuEntry::Divider);
        }
        entries.extend(group);
    }
    entries
}

/// Recent files' menu: the Open items, then Clear recent files, which
/// empties the recent files of the app and the desktop (SAFE-022).
fn recent_files_entries() -> Vec<MenuEntry> {
    vec![
        item(
            ox_core::i18n::gettext_static("Open"),
            Icon::History,
            WindowAction::GoTo,
            RECENT_URI,
        ),
        item(
            ox_core::i18n::gettext_static("Open in new tab"),
            Icon::OpenInNewTab,
            WindowAction::OpenTab,
            RECENT_URI,
        ),
        item(
            ox_core::i18n::gettext_static("Open in new window"),
            Icon::OpenInNewWindow,
            WindowAction::OpenWindow,
            RECENT_URI,
        ),
        MenuEntry::Divider,
        MenuItem::new(
            &ox_core::i18n::gettext("Clear recent files"),
            Icon::Delete,
            WindowAction::ClearRecentFiles,
        )
        .into(),
    ]
}

/// The Recycle Bin's menu: the Open items, then Empty Recycle Bin,
/// disabled while it is empty (Dolphin's "Empty Trash").
fn recycle_bin_entries(has_items: bool) -> Vec<MenuEntry> {
    let empty = MenuItem::new(
        &ox_core::i18n::gettext("Empty Recycle Bin"),
        Icon::Delete,
        WindowAction::EmptyTrash,
    );
    vec![
        item(
            ox_core::i18n::gettext_static("Open"),
            Icon::Delete,
            WindowAction::GoTo,
            TRASH_URI,
        ),
        item(
            ox_core::i18n::gettext_static("Open in new tab"),
            Icon::OpenInNewTab,
            WindowAction::OpenTab,
            TRASH_URI,
        ),
        item(
            ox_core::i18n::gettext_static("Open in new window"),
            Icon::OpenInNewWindow,
            WindowAction::OpenWindow,
            TRASH_URI,
        ),
        MenuEntry::Divider,
        empty.disabled_when(!has_items).into(),
    ]
}

/// The Recent locations row's menu: open it, or forget the folders.
fn recent_locations_entries() -> Vec<MenuEntry> {
    let uri = RECENT_LOCATIONS_URI;
    vec![
        item(
            ox_core::i18n::gettext_static("Open"),
            Icon::Clock,
            WindowAction::GoTo,
            uri,
        ),
        item(
            ox_core::i18n::gettext_static("Open in new tab"),
            Icon::OpenInNewTab,
            WindowAction::OpenTab,
            uri,
        ),
        item(
            ox_core::i18n::gettext_static("Open in new window"),
            Icon::OpenInNewWindow,
            WindowAction::OpenWindow,
            uri,
        ),
        MenuEntry::Divider,
        MenuItem::new(
            &ox_core::i18n::gettext("Clear recent locations"),
            Icon::DeleteDismiss,
            WindowAction::ClearRecentLocations,
        )
        .into(),
    ]
}

/// What a place's menu shows besides the place itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent fact about the place"
)]
pub(in crate::window) struct PlaceFacts {
    /// Whether the place is cached for search; `None` where it cannot be.
    pub caching: Option<Caching>,
    /// Whether the place is pinned to Quick access.
    pub pinned: bool,
    /// The menus list the app's own commands beside Windows 11's (the
    /// Settings switch `ownMenuCommands`, CMD-041). Off, a place's menu
    /// has no "Cache this folder for search", Sign out of server…, Open
    /// in Disks, Safely remove, Open folder with… or Edit….
    pub own_commands: bool,
    /// A drive's menu offers the app's own Analyze disk usage… (Settings'
    /// "Show Analyze disk usage in menus", with the app's own commands).
    pub disk_usage: bool,
    /// What ends a connected network location's mount, as the volume
    /// monitor allows it: what its row's eject button does in the
    /// navigation pane. 内核挂载的 fstab 网络共享同样如此。
    pub removal: Option<Removal>,
    /// Compress to opens the Create archive dialog at once (Settings'
    /// "Compress to opens the Create archive dialog"); off, Windows 11's
    /// submenu.
    pub compress_dialog: bool,
}

impl Default for PlaceFacts {
    /// Not cached, not pinned, with the app's own commands, as the menus
    /// are by default.
    fn default() -> Self {
        Self {
            caching: None,
            pinned: false,
            own_commands: true,
            disk_usage: false,
            removal: None,
            compress_dialog: false,
        }
    }
}

impl PlaceMenu {
    /// The menu in `style` and, in the compact style, its icon strip: a
    /// drive's as Windows 11 lays it out ([`drive_menu`]); any other
    /// place's lines, with no strip.
    pub(super) fn styled(&self, facts: PlaceFacts, style: MenuStyle) -> (Vec<MenuEntry>, Vec<MenuItem>) {
        match self {
            PlaceMenu::Drive { uri, kind, controls } => drive_menu(uri, *kind, *controls, facts, style),
            PlaceMenu::QuickAccessPin { uri, editable } => {
                quick_access_pin_menu(uri, *editable, facts, style)
            }
            PlaceMenu::HomeFile {
                uri,
                favorite,
                recent,
            } => super::home_page::file_menu(uri, *favorite, *recent, facts.compress_dialog, style),
            PlaceMenu::Network(location) => (network_entries(location, facts), Vec::new()),
            _ => (self.entries(facts), Vec::new()),
        }
    }

    /// The location the menu is about, which may be cached for search.
    fn location(&self) -> Option<&str> {
        match self {
            PlaceMenu::Drive { uri, .. }
            | PlaceMenu::SavedShare { uri, .. }
            | PlaceMenu::QuickAccessPin { uri, .. } => Some(uri),
            PlaceMenu::Network(location) => Some(&location.uri),
            PlaceMenu::Volume { .. }
            | PlaceMenu::RecycleBin { .. }
            | PlaceMenu::RecentFiles
            | PlaceMenu::RecentLocations
            | PlaceMenu::HomeFile { .. } => None,
        }
    }

    /// The menu's lines, with the cache item as `facts.caching` says:
    /// `None` where the place cannot be indexed.
    pub(super) fn entries(&self, facts: PlaceFacts) -> Vec<MenuEntry> {
        let caching = facts.caching;
        match self {
            PlaceMenu::Drive { uri, kind, controls } => {
                let facts = PlaceFacts {
                    pinned: false,
                    ..facts
                };
                drive_menu(uri, *kind, *controls, facts, MenuStyle::Classic).0
            }
            PlaceMenu::Volume { id } => vec![item(
                ox_core::i18n::gettext_static("Mount volume"),
                Icon::HardDrive,
                WindowAction::MountVolume,
                id,
            )],
            PlaceMenu::Network(location) => network_entries(
                location,
                PlaceFacts {
                    pinned: false,
                    ..facts
                },
            ),
            PlaceMenu::RecycleBin { has_items } => recycle_bin_entries(*has_items),
            PlaceMenu::RecentFiles => recent_files_entries(),
            PlaceMenu::RecentLocations => recent_locations_entries(),
            PlaceMenu::QuickAccessPin { uri, editable } => pin_menu(uri, facts, *editable),
            PlaceMenu::HomeFile {
                uri,
                favorite,
                recent,
            } => {
                super::home_page::file_menu(
                    uri,
                    *favorite,
                    *recent,
                    facts.compress_dialog,
                    MenuStyle::Classic,
                )
                .0
            }
            PlaceMenu::SavedShare { uri, mount } => {
                let mut entries = vec![
                    open_place_item(uri),
                    item(
                        ox_core::i18n::gettext_static("Open in new tab"),
                        Icon::OpenInNewTab,
                        WindowAction::OpenTab,
                        uri,
                    ),
                ];
                if facts.own_commands {
                    entries.extend(cache_entries(uri, caching));
                }
                entries.push(item(
                    ox_core::i18n::gettext_static("Remove saved location"),
                    Icon::Pin,
                    WindowAction::RemoveSavedLocation,
                    uri,
                ));
                if facts.own_commands {
                    entries.push(item(
                        ox_core::i18n::gettext_static("Sign out of server…"),
                        Icon::ArrowEject,
                        WindowAction::SignOut,
                        uri,
                    ));
                } else if let Some(mount) = mount {
                    // Without Sign out, a connected share is ended as
                    // Windows' mapped drive menu ends it (CMD-041).
                    entries.push(item(
                        ox_core::i18n::gettext_static("Disconnect"),
                        Icon::ArrowEject,
                        WindowAction::Disconnect,
                        mount,
                    ));
                }
                entries
            }
        }
    }
}

/// Opens `menu` at `x`, `y` in `anchor` in `style`, as the file list
/// opens its right-click menu at the pointer: the compact style ends with
/// "Show more options", which opens the classic menu in its place
/// ([`BrowserWindow::show_place_more_options`]). A menu without items
/// opens nothing, as a This PC card that cannot be removed has no menu.
///
/// The menu belongs to the folder pane around `anchor`, not to the card:
/// This PC and Network are drawn again whenever a drive, a share or a
/// found server changes, which destroys their cards, also while a menu is
/// open or its item runs. The pane stays.
pub(super) fn popup_place_menu(
    menu: &PlaceMenu,
    anchor: &impl IsA<gtk::Widget>,
    x: f64,
    y: f64,
    style: MenuStyle,
) -> Option<MenuPopover> {
    let anchor = anchor.upcast_ref::<gtk::Widget>();
    let owner = menu_owner(anchor);
    #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
    let point = anchor
        .compute_point(&owner, &graphene::Point::new(x as f32, y as f32))
        .unwrap_or_else(|| graphene::Point::new(x as f32, y as f32));
    popup_place_menu_in(menu, &owner, point, style, None)
}

/// [`popup_place_menu`] for the menu of `item`, which takes the keyboard
/// back when the menu closes, Escape included, as the file list's items,
/// the tabs and the navigation pane's rows do, also after "Show more
/// options" when that menu closes; unless the item is gone, as when its
/// Open item opened the folder.
pub(super) fn popup_item_place_menu(
    menu: &PlaceMenu,
    item: &impl IsA<gtk::Widget>,
    x: f64,
    y: f64,
    style: MenuStyle,
) -> Option<MenuPopover> {
    let item = item.upcast_ref::<gtk::Widget>();
    let owner = menu_owner(item);
    #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
    let point = item
        .compute_point(&owner, &graphene::Point::new(x as f32, y as f32))
        .unwrap_or_else(|| graphene::Point::new(x as f32, y as f32));
    popup_place_menu_in(menu, &owner, point, style, Some(item))
}

/// Opens `menu` in `style` at `point` of `owner`, its folder pane; the
/// `opener`, if any, takes the keyboard back when it closes. Nothing
/// opens for an owner no longer in a window: a tile This PC drew again
/// meanwhile (the places change while it shows) has no folder pane, and
/// GTK cannot show a menu there (`gtk_native_get_surface` fails).
pub(super) fn popup_place_menu_in(
    menu: &PlaceMenu,
    owner: &gtk::Widget,
    point: graphene::Point,
    style: MenuStyle,
    opener: Option<&gtk::Widget>,
) -> Option<MenuPopover> {
    owner.root()?;
    let (entries, strip) = match (menu, owner.root().and_downcast::<BrowserWindow>()) {
        // A Recent row offers what this computer has for its file.
        (
            PlaceMenu::HomeFile {
                uri,
                favorite,
                recent: true,
            },
            Some(window),
        ) => window.home_recent_menu(uri, *favorite, style),
        // A saved share's card ends its mount with Disconnect.
        (PlaceMenu::SavedShare { uri, .. }, Some(window)) => {
            let share = PlaceMenu::SavedShare {
                uri: uri.clone(),
                mount: mount_serving(&window, uri),
            };
            share.styled(facts_in(menu, owner), style)
        }
        _ => menu.styled(facts_in(menu, owner), style),
    };
    if entries.is_empty() {
        return None;
    }
    // Windows 10's order and shortcut text too (a Recent file's Share
    // above Open with) under the Windows 10 choice.
    let windows_10 = style == MenuStyle::Classic && super::context_menu::windows_10_menus(owner);
    let entries = if windows_10 {
        super::context_menu::windows_10_look(entries)
    } else {
        finish_menu(entries, style, WindowAction::PlaceMoreOptions)
    };
    if let Some(window) = owner.root().and_downcast::<BrowserWindow>() {
        window.remember_place_menu(menu.clone(), owner, point, opener);
    }
    // The pane keeps one place menu and shows it again each time
    // ([`MenuPopover::kept_by`]).
    let popover = MenuPopover::kept_by(owner, PLACE_MENU);
    popover.set_legacy_look(style == MenuStyle::Classic, opened_by_keyboard(owner, &popover));
    popover.set_windows_10_look(windows_10);
    popover.set_entries(entries);
    popover.set_style_and_strip(style, strip);
    popover.set_offset(0, 0);
    popover.set_position(gtk::PositionType::Bottom);
    #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
    let pointing_to = gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1);
    popover.set_pointing_to(Some(&pointing_to));
    let opener = opener.map(ObjectExt::downgrade);
    popover.after_close(move |_| {
        if let Some(opener) = opener.as_ref().and_then(glib::WeakRef::upgrade) {
            // On Wayland the menu's grab takes the button's release, so a
            // tile or row would stay drawn as pressed.
            opener.unset_state_flags(gtk::StateFlags::ACTIVE);
            if opener.is_drawable() {
                opener.grab_focus();
            }
        }
    });
    popover.popup();
    Some(popover)
}

/// `entries` finished as the file list finishes its menu in `style`: the
/// compact menu ends with "Show more options", which runs `more`; the
/// classic one is drawn as the classic file menu, its Windows commands as
/// text alone.
pub(super) fn finish_menu(
    mut entries: Vec<MenuEntry>,
    style: MenuStyle,
    more: WindowAction,
) -> Vec<MenuEntry> {
    match style {
        MenuStyle::Compact => {
            entries.extend([MenuEntry::Divider, more_options_item(more)]);
            entries
        }
        MenuStyle::Classic => classic_look(entries),
    }
}

/// `entries` in `style`, for a menu that has nothing behind "Show more
/// options": as they are in the compact style, drawn as the classic file
/// menu in the classic one.
pub(super) fn classic_or_compact(entries: Vec<MenuEntry>, style: MenuStyle) -> Vec<MenuEntry> {
    match style {
        MenuStyle::Compact => entries,
        MenuStyle::Classic => classic_look(entries),
    }
}

/// The name of the place menu a folder pane keeps.
const PLACE_MENU: &str = "place-menu";

/// A place menu as it was opened, for "Show more options".
#[derive(Debug)]
pub(super) struct OpenPlaceMenu {
    menu: PlaceMenu,
    owner: glib::WeakRef<gtk::Widget>,
    point: graphene::Point,
    /// The item that takes the keyboard back, if any.
    opener: Option<glib::WeakRef<gtk::Widget>>,
}

impl BrowserWindow {
    /// Keeps `menu`, opened at `point` of `owner` from `opener`, for
    /// "Show more options".
    fn remember_place_menu(
        &self,
        menu: PlaceMenu,
        owner: &gtk::Widget,
        point: graphene::Point,
        opener: Option<&gtk::Widget>,
    ) {
        self.imp().place_menu.replace(Some(OpenPlaceMenu {
            menu,
            owner: owner.downgrade(),
            point,
            opener: opener.map(ObjectExt::downgrade),
        }));
    }

    /// "Show more options" of a place's menu: its classic menu where the
    /// compact one was.
    pub(super) fn show_place_more_options(&self) {
        let open = self.imp().place_menu.borrow_mut().take();
        let Some(open) = open else {
            return;
        };
        if let Some(owner) = open.owner.upgrade() {
            let opener = open.opener.as_ref().and_then(glib::WeakRef::upgrade);
            popup_place_menu_in(
                &open.menu,
                &owner,
                open.point,
                MenuStyle::Classic,
                opener.as_ref(),
            );
        }
    }
}

/// The widget a card's menu is parented to: the folder pane the card is
/// drawn in, which outlives the card, or the card itself outside a pane.
fn menu_owner(card: &gtk::Widget) -> gtk::Widget {
    card.ancestor(FolderPane::static_type())
        .unwrap_or_else(|| card.clone())
}

/// Whether the place of `menu` is cached for search, as the window of
/// `widget` knows it.
pub(super) fn caching_in(menu: &PlaceMenu, widget: &impl IsA<gtk::Widget>) -> Option<Caching> {
    let window = widget.root().and_downcast::<BrowserWindow>()?;
    window.caching_of(menu.location()?)
}

/// The root of the network mount that serves `uri`, among those "Disconnect
/// network drive" lists, or `None` while no mount does: the deepest one,
/// when mounts nest.
fn mount_serving(window: &BrowserWindow, uri: &str) -> Option<String> {
    let share = gio::File::for_uri(uri);
    let roots = window.network_drives().into_iter().map(|drive| drive.uri);
    roots
        .filter(|root| {
            let root = gio::File::for_uri(root);
            share.equal(&root) || share.has_prefix(&root)
        })
        .max_by_key(String::len)
}

/// What the window of `widget` knows of the place of `menu`: whether it
/// is cached for search, whether it is pinned to Quick access and whether
/// the menus list the app's own commands.
pub(super) fn facts_in(menu: &PlaceMenu, widget: &impl IsA<gtk::Widget>) -> PlaceFacts {
    let window = widget.root().and_downcast::<BrowserWindow>();
    let pinned = window
        .as_ref()
        .zip(menu.location())
        .is_some_and(|(window, uri)| window.is_pinned(uri));
    let disk_usage = match (menu, window.as_ref()) {
        (PlaceMenu::Drive { uri, .. }, Some(window)) => window.offers_disk_usage(uri),
        _ => false,
    };
    let removal = match (menu, window.as_ref()) {
        (PlaceMenu::Network(location), Some(window))
            if location.is_connected || location.kind == NetworkKind::Mount =>
        {
            let controls = window.places().controls_for(&location.uri);
            controls.and_then(Removal::for_eject_button)
        }
        _ => None,
    };
    PlaceFacts {
        caching: caching_in(menu, widget),
        pinned,
        own_commands: window.as_ref().is_none_or(BrowserWindow::own_menu_commands),
        disk_usage,
        removal,
        compress_dialog: window
            .as_ref()
            .is_some_and(BrowserWindow::compress_to_opens_dialog),
    }
}

#[cfg(test)]
mod tests;

/// Whether the keyboard opened the classic menu `popover` is about to show
/// in `owner`'s window, for its underlined access keys: the keyboard was
/// used last in the menu it opens in place of ("Show more options"), or,
/// opening afresh, the window shows where the keyboard is, as it does
/// after a key and not after the pointer rested on a menu.
pub(super) fn opened_by_keyboard(owner: &gtk::Widget, popover: &MenuPopover) -> bool {
    if popover.is_visible() {
        return popover.keyboard_used_last();
    }
    owner
        .root()
        .and_downcast::<gtk::Window>()
        .is_some_and(|window| GtkWindowExt::gets_focus_visible(&window))
}
