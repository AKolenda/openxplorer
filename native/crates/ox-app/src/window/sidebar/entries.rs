// SPDX-License-Identifier: AGPL-3.0-only
//! The sidebar's rows as data, in the order of Windows 11's navigation
//! pane: Home and Gallery; a divider; the pinned folders (the standard folders and
//! the user's pins, each with the pin glyph); a divider; This PC with
//! Local Disk, the drives and devices and the saved and mapped network
//! locations, then Network with the computers on the network, each
//! expanding to its shares ([`network_tree`](super::network_tree)), in
//! one group as Windows 11 lists them. The places
//! Windows has no twin of follow in a last group of their own after
//! Network: the searches saved to the sidebar (SRCH-038), then Recent
//! files, Recent locations and the Recycle Bin
//! ([`recent_and_bin_entries`]). Mounted SMB shares appear once, under
//! Network. Gallery, the photos of the Pictures folder (HOME-017), comes
//! right under Home, in Home's group.
//!
//! [`sidebar_entries`] turns composed [`Places`] into rows without GTK, so
//! the order is tested on its own. Drives and network locations carry
//! their context menu ([`PlaceMenu`]), and a drive that can be removed its
//! eject button (DEV-007).

use ox_core::location::{
    is_server_location, LocationContext, GALLERY_URI, HOME_URI, NETWORK_URI, PC_URI, RECENT_LOCATIONS_URI,
    RECENT_URI, TRASH_URI,
};
use ox_core::places::{NetworkLocation, Place};
use ox_core::search::SavedSearch;
use ox_core::tags::TagColour;

use crate::devices::Removal;
use crate::i18n::message_id;
use crate::icons::{Art, Icon, Storage, Tint};
use crate::locations::Page;
use crate::places::Places;

use super::network_tree::{is_this_pc_location, ComputerChild, ComputerNode};
use crate::volumes::{MountControls, VolumeKind, VolumeRow, VolumeState};
use crate::window::place_menus::PlaceMenu;

/// A group of rows; a separator is drawn where the group changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::window) enum Section {
    /// The home folder.
    Home,
    /// Known folders and pins.
    QuickAccess,
    /// Searches saved to the sidebar, as Dolphin lists them among its
    /// places (SRCH-038).
    SavedSearches,
    /// The colour tags, each searching the home folder for its items
    /// (`ox_core::tags`), above This PC while colour tags are on.
    Tags,
    /// This PC, Local Disk and the drives and devices.
    ThisPc,
    /// Network and the network locations.
    Network,
    /// Recent files and the Recycle Bin, as Dolphin's Places panel lists
    /// Recent Files and Trash (SIDE-025, SIDE-026).
    RecentAndBin,
}

impl Section {
    /// The key a hidden section is saved under, and its name in "Hide
    /// section"; `None` for Home, which cannot be hidden (SIDE-010).
    pub(in crate::window) fn hiding(self) -> Option<(&'static str, &'static str)> {
        match self {
            Section::Home => None,
            Section::QuickAccess => Some(("quickAccess", ox_core::i18n::gettext_static("Quick access"))),
            Section::SavedSearches => {
                Some(("savedSearches", ox_core::i18n::gettext_static("Saved searches")))
            }
            Section::Tags => Some(("tags", ox_core::i18n::gettext_static("Tags"))),
            Section::ThisPc => Some(("thisPc", ox_core::i18n::gettext_static("This PC"))),
            Section::Network => Some(("network", ox_core::i18n::gettext_static("Network"))),
            Section::RecentAndBin => Some((
                "recent",
                ox_core::i18n::gettext_static("Recent files and Recycle Bin"),
            )),
        }
    }

    /// The group of the navigation pane the section is drawn in; a
    /// divider separates two groups, as in Windows 11: Home, the pinned
    /// folders, This PC with Network, and the places Windows has no twin
    /// of (saved searches, Recent files, Recent locations, Recycle Bin).
    pub(in crate::window) fn group(self) -> u8 {
        match self {
            Section::Home => 0,
            Section::QuickAccess => 1,
            Section::Tags => 2,
            Section::ThisPc | Section::Network => 3,
            Section::SavedSearches | Section::RecentAndBin => 4,
        }
    }
}

/// How a row sits in the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::window) enum RowLevel {
    /// A top-level place (Home, a Quick access folder).
    Place,
    /// A group head with an expander (This PC, Network).
    Group,
    /// A row inside a group, indented.
    Child,
    /// A row inside a row of a group, such as a share inside a computer
    /// under Network, indented twice.
    Grandchild,
    /// A folder further down a drive's or a share's tree, this many
    /// levels inside its group (3 or more).
    Nested(u8),
}

impl RowLevel {
    /// Whether the row is inside a group, so collapsing the group hides
    /// it.
    pub(in crate::window) fn is_inside(self) -> bool {
        matches!(self, RowLevel::Child | RowLevel::Grandchild | RowLevel::Nested(_))
    }

    /// How many levels inside its group the row is: 0 for a top-level
    /// row or a group head, 1 for a drive or a computer, and one more
    /// for each folder below.
    pub(in crate::window) fn depth(self) -> u8 {
        match self {
            RowLevel::Place | RowLevel::Group => 0,
            RowLevel::Child => 1,
            RowLevel::Grandchild => 2,
            RowLevel::Nested(depth) => depth,
        }
    }

    /// The level of a row `depth` levels inside its group.
    pub(in crate::window) fn at_depth(depth: u8) -> Self {
        match depth {
            0 => RowLevel::Place,
            1 => RowLevel::Child,
            2 => RowLevel::Grandchild,
            depth => RowLevel::Nested(depth),
        }
    }
}

/// What a row's own chevron expands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::window) enum ExpanderKind {
    /// A computer under Network, to its shares.
    Computer,
    /// A drive, a share or a folder, to its subfolders.
    Folder,
}

/// The chevron of a row inside a group that expands on its own, such as
/// a computer under Network, which expands to its shares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::window) struct RowExpander {
    /// What the chevron toggles: the computer's or the folder's location.
    pub uri: String,
    /// Whether the rows inside it show.
    pub expanded: bool,
    /// Whether it expands a computer or a folder.
    pub kind: ExpanderKind,
}

/// A subfolder listed under an expanded drive, share or folder of the
/// navigation pane, as Windows 11's tree lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::window) struct FolderNode {
    /// The name shown.
    pub name: String,
    /// Its location.
    pub uri: String,
    /// Whether it has subfolders of its own: its chevron shows unless
    /// that is known to be false.
    pub has_subfolders: Option<bool>,
}

/// The row of the subfolder `node`, `depth` levels inside `section`,
/// with a chevron unless it is known to hold no folder; `expanded` while
/// its own subfolders are listed under it.
pub(in crate::window) fn folder_entry(
    section: Section,
    depth: u8,
    node: &FolderNode,
    expanded: bool,
    locations: &LocationContext,
) -> SidebarEntry {
    SidebarEntry {
        section,
        level: RowLevel::at_depth(depth),
        label: node.name.clone(),
        icon: Art::Folder,
        target: RowTarget::Location(node.uri.clone()),
        tooltip: locations.display_location(&node.uri),
        pinned: false,
        menu: None,
        eject: None,
        expander: (node.has_subfolders != Some(false) || expanded).then(|| RowExpander {
            uri: node.uri.clone(),
            expanded,
            kind: ExpanderKind::Folder,
        }),
    }
}

/// What activating a row does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::window) enum RowTarget {
    /// Opens a location.
    Location(String),
    /// Mounts the volume with this identifier, then opens it.
    MountVolume(String),
    /// Nothing: the drop tail of an empty Quick access, which only takes
    /// dropped folders to pin (DND-014).
    PinDropTail,
    /// Opens the folder of a saved search and runs it again (SRCH-038).
    SavedSearch(SavedSearch),
    /// Searches the home folder for the items tagged with a colour.
    TagSearch(TagColour),
    /// Collapses or expands the section whose key this is, as its chevron
    /// does: the head of Tags, which opens no place of its own.
    ToggleSection(&'static str),
}

/// One sidebar row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::window) struct SidebarEntry {
    /// The group the row belongs to.
    pub section: Section,
    /// A place, a group head or an indented row.
    pub level: RowLevel,
    /// The visible name, which is also the accessible name.
    pub label: String,
    /// The row's icon: a glyph, in its place's colour for Home, This PC,
    /// Network and the standard folders, or colour art.
    pub icon: Art,
    /// What activating the row does.
    pub target: RowTarget,
    /// Hover text and accessible description.
    pub tooltip: String,
    /// Shows the pin glyph of a Quick access row.
    pub pinned: bool,
    /// The row's context menu, for drives and network locations.
    pub menu: Option<PlaceMenu>,
    /// The eject button of a drive that can be removed.
    pub eject: Option<EjectButton>,
    /// The chevron of a row that expands on its own.
    pub expander: Option<RowExpander>,
}

/// The eject button at the end of a removable drive's row, as GNOME's
/// places sidebar and Dolphin's show it (DEV-007).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::window) struct EjectButton {
    /// Eject the medium, or unmount a drive that cannot be ejected.
    pub removal: Removal,
    /// The drive's root.
    pub uri: String,
    /// The tooltip and accessible name, such as "Eject".
    pub label: &'static str,
}

impl EjectButton {
    /// The button of the mounted drive at `uri`, or `None` when the drive
    /// can be neither ejected nor unmounted.
    fn for_drive(uri: &str, kind: VolumeKind, controls: MountControls) -> Option<Self> {
        let removal = Removal::for_eject_button(controls)?;
        Some(Self {
            removal,
            uri: uri.to_owned(),
            label: removal.label(kind),
        })
    }
}

/// The Quick access row of `place`.
pub(in crate::window) fn place_entry(place: &Place, locations: &LocationContext) -> SidebarEntry {
    let storage = if place.is_shared || is_server_location(&place.uri) {
        Storage::Network
    } else {
        Storage::Local
    };
    SidebarEntry {
        section: Section::QuickAccess,
        level: RowLevel::Place,
        label: place.label.clone(),
        icon: Art::for_quick_access(place.known_folder, storage),
        target: RowTarget::Location(place.uri.clone()),
        tooltip: locations.display_location(&place.uri),
        pinned: true,
        menu: None,
        eject: None,
        expander: None,
    }
}

/// The navigation pane's Tags, above This PC while colour tags are on:
/// its head, which collapses and expands it, then a row per colour, each
/// searching the home folder for the items tagged with it.
pub(in crate::window) fn tag_entries() -> Vec<SidebarEntry> {
    let label = ox_core::i18n::gettext("Tags");
    let head = SidebarEntry {
        section: Section::Tags,
        level: RowLevel::Group,
        label: label.clone(),
        icon: Art::Glyph(Icon::Tag),
        target: RowTarget::ToggleSection("tags"),
        tooltip: label,
        pinned: false,
        menu: None,
        eject: None,
        expander: None,
    };
    let colours = TagColour::ALL.into_iter().map(|colour| SidebarEntry {
        section: Section::Tags,
        level: RowLevel::Child,
        label: colour.label().to_owned(),
        icon: Art::TintedGlyph(Icon::CircleSmallFilled, Tint::Tag(colour)),
        target: RowTarget::TagSearch(colour),
        tooltip: ox_core::i18n::format_message("Items tagged {colour}", &[("colour", colour.label())]),
        pinned: false,
        menu: None,
        eject: None,
        expander: None,
    });
    std::iter::once(head).chain(colours).collect()
}

/// The row of a saved search, in `section`: Saved searches, or Quick
/// access among the pinned folders, where Windows 11 pins a search.
fn saved_search_entry(search: &SavedSearch, section: Section, locations: &LocationContext) -> SidebarEntry {
    SidebarEntry {
        section,
        level: RowLevel::Place,
        label: search.label.clone(),
        icon: Art::Glyph(Icon::Search),
        target: RowTarget::SavedSearch(search.clone()),
        tooltip: locations.display_location(&search.folder),
        pinned: false,
        menu: None,
        eject: None,
        expander: None,
    }
}

fn drive_entry(row: &VolumeRow, locations: &LocationContext) -> SidebarEntry {
    let (target, tooltip) = match &row.state {
        VolumeState::Mounted { uri, .. } => {
            (RowTarget::Location(uri.clone()), locations.display_location(uri))
        }
        VolumeState::Mountable { id } => (RowTarget::MountVolume(id.clone()), row.label.clone()),
    };
    SidebarEntry {
        section: Section::ThisPc,
        level: RowLevel::Child,
        label: row.label.clone(),
        icon: row.art(),
        target,
        tooltip,
        pinned: false,
        menu: Some(drive_menu(row)),
        eject: drive_eject_button(row),
        expander: None,
    }
}

/// A drive's menu (`driveMenu`): a mounted drive's, or Mount volume.
pub(super) fn drive_menu(row: &VolumeRow) -> PlaceMenu {
    match &row.state {
        VolumeState::Mounted { uri, controls } => PlaceMenu::Drive {
            uri: uri.clone(),
            kind: row.kind,
            controls: *controls,
        },
        VolumeState::Mountable { id } => PlaceMenu::Volume { id: id.clone() },
    }
}

/// The eject button of a mounted drive that can be removed.
fn drive_eject_button(row: &VolumeRow) -> Option<EjectButton> {
    let VolumeState::Mounted { uri, controls } = &row.state else {
        return None;
    };
    EjectButton::for_drive(uri, row.kind, *controls)
}

/// The state text of a network row, as `renderSidebar` titles it.
fn network_state(location: &NetworkLocation) -> &'static str {
    if location.is_connected {
        ox_core::i18n::gettext_static("Connected")
    } else if location.is_saved {
        ox_core::i18n::gettext_static("Saved · connect on open")
    } else {
        ox_core::i18n::gettext_static("Opened this session")
    }
}

/// The row of a saved or mapped network location, under This PC as
/// Windows lists mapped drives.
fn network_entry(
    location: &NetworkLocation,
    locations: &LocationContext,
    controls: Option<MountControls>,
) -> SidebarEntry {
    let address = locations.display_location(&location.uri);
    // fstab 挂载或已连接的网络位置在卷监视器允许卸载时同样保留弹出按钮。
    let eject = (location.is_connected || location.kind == ox_core::places::NetworkKind::Mount)
        .then_some(controls)
        .flatten()
        .and_then(|controls| EjectButton::for_drive(&location.uri, VolumeKind::Drive, controls));
    SidebarEntry {
        section: Section::ThisPc,
        level: RowLevel::Child,
        label: location.label.clone(),
        icon: Art::for_network_row(location),
        target: RowTarget::Location(location.uri.clone()),
        tooltip: format!("{address} · {}", network_state(location)),
        pinned: false,
        menu: Some(PlaceMenu::Network(location.clone())),
        eject,
        expander: None,
    }
}

/// The row of a computer under Network, with the chevron that expands it
/// to its shares, as Windows 11's navigation pane shows one.
fn computer_entry(node: &ComputerNode, locations: &LocationContext) -> SidebarEntry {
    SidebarEntry {
        section: Section::Network,
        level: RowLevel::Child,
        label: node.name.clone(),
        icon: Art::COMPUTER,
        target: RowTarget::Location(node.uri.clone()),
        tooltip: locations.display_location(&node.uri),
        pinned: false,
        // The menu of a server, which every network place shares.
        menu: Some(PlaceMenu::Network(NetworkLocation {
            uri: node.uri.clone(),
            label: node.name.clone(),
            is_saved: false,
            is_connected: false,
            kind: ox_core::places::NetworkKind::Server,
        })),
        eject: None,
        expander: Some(RowExpander {
            uri: node.uri.clone(),
            expanded: node.expanded,
            kind: ExpanderKind::Computer,
        }),
    }
}

/// A row inside an expanded computer: a share, a service, or a location
/// mounted or browsed on it, which keeps its network location's menu.
fn computer_child_entry(
    child: &ComputerChild,
    locations: &LocationContext,
    controls: Option<MountControls>,
) -> SidebarEntry {
    let address = locations.display_location(&child.uri);
    let tooltip = match &child.location {
        Some(location) => format!("{address} · {}", network_state(location)),
        None => address,
    };
    let eject = child
        .location
        .as_ref()
        .filter(|location| location.is_connected || location.kind == ox_core::places::NetworkKind::Mount)
        .and(controls)
        .and_then(|controls| EjectButton::for_drive(&child.uri, VolumeKind::Drive, controls));
    SidebarEntry {
        section: Section::Network,
        level: RowLevel::Grandchild,
        label: child.label.clone(),
        icon: child.icon,
        target: RowTarget::Location(child.uri.clone()),
        tooltip,
        pinned: false,
        menu: child.location.clone().map(PlaceMenu::Network),
        eject,
        expander: None,
    }
}

/// A top-level row with a coloured glyph: Home, This PC or Network, in
/// the colours of the `add(...)` calls in `renderSidebar`. `label` is a
/// message id, translated here.
fn fixed_entry(section: Section, label: &'static str, icon: Art, uri: &str) -> SidebarEntry {
    let level = if matches!(section, Section::Home | Section::RecentAndBin) {
        RowLevel::Place
    } else {
        RowLevel::Group
    };
    let label = ox_core::i18n::gettext_static(label);
    SidebarEntry {
        section,
        level,
        label: label.to_owned(),
        icon,
        target: RowTarget::Location(uri.to_owned()),
        tooltip: label.to_owned(),
        pinned: false,
        menu: None,
        eject: None,
        expander: None,
    }
}

fn local_disk_entry(locations: &LocationContext) -> SidebarEntry {
    let root = "file:///";
    SidebarEntry {
        section: Section::ThisPc,
        level: RowLevel::Child,
        label: ox_core::i18n::gettext("Local Disk"),
        icon: Art::Glyph(Icon::HardDrive),
        target: RowTarget::Location(root.to_owned()),
        tooltip: locations.display_location(root),
        pinned: false,
        menu: Some(local_disk_menu()),
        eject: None,
        expander: None,
    }
}

/// Local Disk's menu: the root's, a drive that stays mounted.
pub(super) fn local_disk_menu() -> PlaceMenu {
    PlaceMenu::Drive {
        uri: "file:///".to_owned(),
        kind: VolumeKind::Drive,
        controls: MountControls::FIXED,
    }
}

/// The dashed "Pin to Quick access" row an empty Quick access keeps, so
/// folders can still be dropped there to pin them (`.quick-drop-tail` in
/// `.quick-empty`).
fn pin_drop_tail() -> SidebarEntry {
    SidebarEntry {
        section: Section::QuickAccess,
        level: RowLevel::Place,
        label: ox_core::i18n::gettext("Pin to Quick access"),
        icon: Art::Glyph(Icon::Add),
        target: RowTarget::PinDropTail,
        tooltip: ox_core::i18n::gettext("Quick access — drop folders here to pin"),
        pinned: false,
        menu: None,
        eject: None,
        expander: None,
    }
}

/// The sidebar rows, in Windows 11's order, with the saved `searches`
/// after Network, where the places Windows has no twin of start.
///
/// Home opens the home folder, or the Home page while `home_page` is set
/// (HOME-012). Without `more_items` (Settings' "Show more items in the
/// navigation pane" off, SIDE-034) the pane is Windows 11's: the saved
/// searches follow the pinned folders, as Windows pins a search to Quick
/// access, and an empty Quick access has no "Pin to Quick access" row.
pub(in crate::window) fn sidebar_entries(
    places: &Places,
    computers: &[ComputerNode],
    searches: &[SavedSearch],
    locations: &LocationContext,
    home_page: bool,
    more_items: bool,
) -> Vec<SidebarEntry> {
    let home_uri = locations.home_uri();
    let home_icon = Art::TintedGlyph(Icon::Home, Tint::Home);
    let home_target = if home_page {
        HOME_URI.to_owned()
    } else {
        home_uri.clone()
    };
    let mut home = fixed_entry(Section::Home, message_id("Home"), home_icon, &home_target);
    home.tooltip = if home_page {
        ox_core::i18n::gettext("Home")
    } else {
        locations.display_location(&home_uri)
    };
    let gallery = fixed_entry(
        Section::Home,
        message_id("Gallery"),
        // Windows 11 draws Gallery's picture glyph in Home's blue.
        Art::TintedGlyph(Icon::Image, Tint::Home),
        GALLERY_URI,
    );
    let this_pc_icon = Art::TintedGlyph(Page::ThisPc.icon(), Tint::ThisPc);
    let this_pc = fixed_entry(Section::ThisPc, message_id("This PC"), this_pc_icon, PC_URI);
    let network_icon = Art::TintedGlyph(Page::Network.icon(), Tint::Network);
    let network = fixed_entry(Section::Network, message_id("Network"), network_icon, NETWORK_URI);
    let quick_access = places
        .quick_access
        .iter()
        .map(|place| place_entry(place, locations));
    let drives = places.drives.iter().map(|row| drive_entry(row, locations));
    let network_locations = places
        .network
        .iter()
        .filter(|location| is_this_pc_location(location))
        .map(|row| network_entry(row, locations, places.controls_for(&row.uri)));
    let network_rows = computers.iter().flat_map(|node| {
        std::iter::once(computer_entry(node, locations)).chain(
            node.children
                .iter()
                .map(|child| computer_child_entry(child, locations, places.controls_for(&child.uri))),
        )
    });
    let section = if more_items {
        Section::SavedSearches
    } else {
        Section::QuickAccess
    };
    let mut saved: Vec<SidebarEntry> = searches
        .iter()
        .map(|search| saved_search_entry(search, section, locations))
        .collect();
    let mut entries = vec![home, gallery];
    entries.extend(quick_access);
    if !more_items {
        entries.append(&mut saved);
    } else if places.quick_access.is_empty() {
        entries.push(pin_drop_tail());
    }
    entries.push(this_pc);
    entries.push(local_disk_entry(locations));
    entries.extend(drives);
    entries.extend(network_locations);
    entries.push(network);
    entries.extend(network_rows);
    entries.append(&mut saved);
    // A mapped network folder's letter goes while Settings turns the
    // letters off; the row still opens and maps as before.
    for entry in &mut entries {
        if matches!(entry.menu, Some(PlaceMenu::Network(_))) {
            entry.label = places.shown_label(&entry.label).to_owned();
        }
    }
    entries
}

/// "Recent files" (GIO's `recent:///`, the desktop's recently used files),
/// "Recent locations" (the folders visited lately, SIDE-026) and the
/// Recycle Bin, whose glyph takes the accent colour and whose tooltip
/// counts the items while `trash_items` are in it.
pub(in crate::window) fn recent_and_bin_entries(trash_items: u32) -> [SidebarEntry; 3] {
    let recent = SidebarEntry {
        tooltip: ox_core::i18n::gettext("Recently used files"),
        menu: Some(PlaceMenu::RecentFiles),
        ..fixed_entry(
            Section::RecentAndBin,
            message_id("Recent files"),
            Art::Glyph(Icon::History),
            RECENT_URI,
        )
    };
    let recent_locations = SidebarEntry {
        tooltip: ox_core::i18n::gettext("Recently visited folders"),
        menu: Some(PlaceMenu::RecentLocations),
        ..fixed_entry(
            Section::RecentAndBin,
            message_id("Recent locations"),
            Art::Glyph(Icon::Clock),
            RECENT_LOCATIONS_URI,
        )
    };
    let (icon, state) = match trash_items {
        0 => (Art::Glyph(Icon::Delete), ox_core::i18n::gettext("Empty")),
        1 => (
            Art::TintedGlyph(Icon::Delete, Tint::Home),
            ox_core::i18n::gettext("1 item"),
        ),
        count => (
            Art::TintedGlyph(Icon::Delete, Tint::Home),
            ox_core::i18n::format_message(
                "{count} items",
                &[("count", &ox_core::format::group_digits(u64::from(count)))],
            ),
        ),
    };
    let bin = SidebarEntry {
        tooltip: ox_core::i18n::format_message("Recycle Bin · {state}", &[("state", &state)]),
        menu: Some(PlaceMenu::RecycleBin {
            has_items: trash_items > 0,
        }),
        ..fixed_entry(Section::RecentAndBin, message_id("Recycle Bin"), icon, TRASH_URI)
    };
    [recent, recent_locations, bin]
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ox_core::places::{KnownFolder, StableMount};
    use ox_core::settings::{Bookmark, SettingsData};

    use super::*;
    use crate::icons::Connection;
    use crate::places::{compose, PlaceSources};
    use crate::test_support::mounted_volume;

    fn entries_for(settings: &SettingsData, volumes: &[VolumeRow]) -> Vec<SidebarEntry> {
        let places = compose(PlaceSources {
            settings,
            known_folders: &[],
            volumes,
            stable_mounts: &[],
            visited_network: &[],
        });
        let locations = LocationContext {
            home: Some(PathBuf::from("/home/demo")),
            ..LocationContext::default()
        };
        sidebar_entries(&places, &[], &[], &locations, false, true)
    }

    fn labels(entries: &[SidebarEntry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.label.as_str()).collect()
    }

    /// parity: SIDE-001, SIDE-019
    #[test]
    fn rows_follow_windows_11_order_and_saved_shares_appear_once_under_this_pc() {
        let settings = SettingsData {
            pins: vec![Bookmark {
                uri: "file:///srv/work".into(),
                label: "Work".into(),
            }]
            .into(),
            shares: vec![Bookmark {
                uri: "smb://nas/media".into(),
                label: "Media".into(),
            }]
            .into(),
            ..SettingsData::default()
        };
        let volumes = [
            mounted_volume("USB", "file:///media/u/USB", VolumeKind::Drive),
            mounted_volume("media on nas", "smb://nas/media", VolumeKind::Drive),
            mounted_volume("Pixel 7", "mtp://[usb:001,010]/", VolumeKind::Device),
        ];
        let entries = entries_for(&settings, &volumes);
        assert_eq!(
            labels(&entries),
            [
                "Home",
                "Gallery",
                "Work",
                "This PC",
                "Local Disk",
                "USB",
                "Pixel 7",
                "Media",
                "Network"
            ]
        );
        // A saved share is a network location under This PC, as Windows
        // lists mapped drives and network locations (SIDE-035).
        let media = entries
            .iter()
            .find(|entry| entry.label == "Media")
            .expect("the saved share");
        assert_eq!(media.tooltip, "\\\\nas\\media · Connected");
        assert_eq!(media.section, Section::ThisPc);
    }

    /// Windows 11's navigation pane: Home, a divider, the pins, a divider,
    /// This PC and Network in one group; the places Windows has no twin
    /// of (a saved search, Recent files, Recent locations, the Recycle
    /// Bin) follow after Network in a last group, behind one divider.
    /// Without the app's extra rows, a saved search follows the pins.
    ///
    /// parity: SIDE-001, SRCH-038, SIDE-034
    #[test]
    fn the_places_windows_lacks_follow_network_in_a_group_of_their_own() {
        let settings = SettingsData {
            pins: vec![Bookmark {
                uri: "file:///home/demo/Projects".into(),
                label: "Projects".into(),
            }]
            .into(),
            ..SettingsData::default()
        };
        let places = compose(PlaceSources {
            settings: &settings,
            known_folders: &[],
            volumes: &[],
            stable_mounts: &[],
            visited_network: &[],
        });
        let locations = LocationContext {
            home: Some(PathBuf::from("/home/demo")),
            ..LocationContext::default()
        };
        let search = SavedSearch {
            folder: "file:///home/demo/Projects".into(),
            text: "budget".into(),
            label: "Search for budget in Projects".into(),
            search_in: ox_core::search::SearchIn::default(),
            all_cached_folders: false,
        };
        let mut entries = sidebar_entries(
            &places,
            &[],
            std::slice::from_ref(&search),
            &locations,
            false,
            true,
        );
        entries.extend(recent_and_bin_entries(0));
        assert_eq!(
            labels(&entries),
            [
                "Home",
                "Gallery",
                "Projects",
                "This PC",
                "Local Disk",
                "Network",
                "Search for budget in Projects",
                "Recent files",
                "Recent locations",
                "Recycle Bin"
            ]
        );
        // A divider is drawn where the group changes.
        let dividers: Vec<&str> = entries
            .windows(2)
            .filter(|pair| pair[0].section.group() != pair[1].section.group())
            .map(|pair| pair[1].label.as_str())
            .collect();
        assert_eq!(
            dividers,
            ["Projects", "This PC", "Search for budget in Projects"],
            "no divider between This PC and Network, as in Windows 11"
        );
        // Without the app's extra rows, the search is pinned among the
        // pinned folders, as Windows 11 pins a search to Quick access.
        let entries = sidebar_entries(&places, &[], &[search], &locations, false, false);
        assert_eq!(
            labels(&entries),
            [
                "Home",
                "Gallery",
                "Projects",
                "Search for budget in Projects",
                "This PC",
                "Local Disk",
                "Network"
            ]
        );
        assert_eq!(entries[3].section, Section::QuickAccess);
    }

    /// parity: DND-014
    #[test]
    fn an_empty_quick_access_keeps_a_drop_tail_to_pin_into() {
        let entries = entries_for(&SettingsData::default(), &[]);

        let tail = &entries[2];
        assert_eq!(tail.label, "Pin to Quick access");
        assert_eq!(tail.target, RowTarget::PinDropTail);
        assert_eq!(tail.section, Section::QuickAccess);

        // Windows 11's pane, without the app's extra rows, has no such row.
        let places = compose(PlaceSources {
            settings: &SettingsData::default(),
            known_folders: &[],
            volumes: &[],
            stable_mounts: &[],
            visited_network: &[],
        });
        let entries = sidebar_entries(&places, &[], &[], &LocationContext::default(), false, false);
        assert!(entries.iter().all(|entry| entry.target != RowTarget::PinDropTail));
    }

    #[test]
    fn home_opens_the_home_folder() {
        let entries = entries_for(&SettingsData::default(), &[]);
        assert_eq!(entries[0].target, RowTarget::Location("file:///home/demo".into()));
        assert_eq!(entries[0].tooltip, "/home/demo");
    }

    /// parity: SIDE-025
    #[test]
    fn the_recycle_bin_row_is_drawn_full_or_empty() {
        let [recent, locations, empty] = recent_and_bin_entries(0);
        let [_, _, full] = recent_and_bin_entries(3);
        assert_eq!(recent.target, RowTarget::Location(RECENT_URI.into()));
        assert_eq!(locations.target, RowTarget::Location(RECENT_LOCATIONS_URI.into()));
        assert_eq!(empty.icon, Art::Glyph(Icon::Delete));
        assert_eq!(full.icon, Art::TintedGlyph(Icon::Delete, Tint::Home));
        assert_eq!(full.tooltip, "Recycle Bin · 3 items");
        assert_eq!(empty.menu, Some(PlaceMenu::RecycleBin { has_items: false }));
    }

    #[test]
    fn an_unmounted_volume_mounts_when_clicked() {
        let volume = VolumeRow {
            label: "Backup".into(),
            kind: VolumeKind::Drive,
            state: VolumeState::Mountable { id: "uuid-1".into() },
        };
        let entries = entries_for(&SettingsData::default(), &[volume]);
        let backup = entries
            .iter()
            .find(|entry| entry.label == "Backup")
            .expect("volume row");
        assert_eq!(backup.target, RowTarget::MountVolume("uuid-1".into()));
        assert_eq!(backup.level, RowLevel::Child);
        assert_eq!(backup.menu, Some(PlaceMenu::Volume { id: "uuid-1".into() }));
        assert_eq!(backup.eject, None, "nothing to eject before it is mounted");
    }

    /// A USB stick's row has an eject button and a menu; Local Disk has
    /// the menu only.
    ///
    /// parity: DEV-007, SIDE-017
    #[test]
    fn a_removable_drive_has_an_eject_button_and_every_drive_a_menu() {
        let usb_stick = VolumeRow {
            label: "USB".into(),
            kind: VolumeKind::Drive,
            state: VolumeState::Mounted {
                uri: "file:///media/u/USB".into(),
                controls: MountControls {
                    can_unmount: true,
                    can_eject: true,
                    can_stop: true,
                    can_open_in_disks: false,
                    can_format: false,
                    is_optical: false,
                },
            },
        };
        let entries = entries_for(&SettingsData::default(), &[usb_stick]);
        let entry_of = |label: &str| {
            entries
                .iter()
                .find(|entry| entry.label == label)
                .expect("a drive row")
        };
        let eject = EjectButton {
            removal: Removal::Eject,
            uri: "file:///media/u/USB".into(),
            label: "Eject",
        };
        assert_eq!(entry_of("USB").eject, Some(eject));
        assert_eq!(entry_of("Local Disk").eject, None);
        assert!(matches!(
            entry_of("Local Disk").menu,
            Some(PlaceMenu::Drive { .. })
        ));
    }

    /// parity: SIDE-001
    #[test]
    fn home_this_pc_and_network_show_their_glyphs_in_their_own_colours() {
        let entries = entries_for(&SettingsData::default(), &[]);
        let icon_of = |label: &str| {
            let entry = entries.iter().find(|entry| entry.label == label);
            entry.map(|entry| entry.icon)
        };
        assert_eq!(icon_of("Home"), Some(Art::TintedGlyph(Icon::Home, Tint::Home)));
        // Windows 11 draws Gallery's picture glyph in Home's blue (HOME-017).
        assert_eq!(
            icon_of("Gallery"),
            Some(Art::TintedGlyph(Icon::Image, Tint::Home))
        );
        assert_eq!(
            icon_of("This PC"),
            Some(Art::TintedGlyph(Icon::Laptop, Tint::ThisPc))
        );
        assert_eq!(
            icon_of("Network"),
            Some(Art::TintedGlyph(Icon::Organization, Tint::Network))
        );
        assert_eq!(icon_of("Local Disk"), Some(Art::Glyph(Icon::HardDrive)));
    }

    /// parity: SIDE-006
    #[test]
    fn every_quick_access_folder_has_a_glyph_in_its_colour() {
        for folder in KnownFolder::QUICK_ACCESS {
            let tint = Tint::for_known_folder(folder).expect("Quick access folders have a colour");
            let glyph = Icon::for_known_folder(folder).expect("Quick access folders have a glyph");
            assert_eq!(Art::for_known_folder(folder), Art::TintedGlyph(glyph, tint));
        }
    }

    /// parity: LOOK-016, SIDE-019
    #[test]
    fn a_saved_share_that_is_not_mounted_shows_the_red_cross() {
        let settings = SettingsData {
            shares: vec![Bookmark {
                uri: "smb://studio-nas/projects".into(),
                label: "Studio NAS (Z:)".into(),
            }]
            .into(),
            ..SettingsData::default()
        };
        let entries = entries_for(&settings, &[]);
        let share = entries
            .iter()
            .find(|entry| entry.label == "Studio NAS (Z:)")
            .expect("the saved share's row");
        let disconnected_drive = Art::for_network_location(
            ox_core::places::NetworkKind::Share,
            "Studio NAS (Z:)",
            Connection::Disconnected,
        );
        assert_eq!(share.icon, disconnected_drive);
    }

    /// With Settings' letters off, a mapped share's row is named by its
    /// folder alone; it still opens the share, keeps its menu and the
    /// mapped drive's picture, and a share without a letter is unchanged.
    ///
    /// parity: SET-022
    #[test]
    fn without_letters_a_mapped_share_is_named_by_its_folder() {
        let mut settings = SettingsData {
            shares: vec![
                Bookmark {
                    uri: "smb://studio-nas/projects".into(),
                    label: "Studio NAS (Z:)".into(),
                },
                Bookmark {
                    uri: "smb://studio-nas/media".into(),
                    label: "Media (archive)".into(),
                },
            ]
            .into(),
            ..SettingsData::default()
        };
        let with_letters = entries_for(&settings, &[]);
        settings.preferences.show_drive_letters = false;
        let without = entries_for(&settings, &[]);

        let labels: Vec<&str> = without
            .iter()
            .filter(|entry| matches!(entry.menu, Some(PlaceMenu::Network(_))))
            .map(|entry| entry.label.as_str())
            .collect();
        assert_eq!(labels, ["Studio NAS", "Media (archive)"]);
        let lettered = |entries: &[SidebarEntry], label: &str| {
            entries
                .iter()
                .find(|entry| entry.label == label)
                .map(|entry| (entry.target.clone(), entry.icon))
        };
        assert_eq!(
            lettered(&without, "Studio NAS"),
            lettered(&with_letters, "Studio NAS (Z:)"),
            "the same row, opening the same share with the same picture"
        );
    }

    /// Each network row's tooltip is its UNC address and its state, as
    /// `renderSidebar` titles it.
    ///
    /// parity: SIDE-019
    #[test]
    fn network_rows_say_whether_they_are_connected_saved_or_visited() {
        let connected = NetworkLocation {
            uri: "smb://nas/media".to_owned(),
            label: "Media".to_owned(),
            is_saved: true,
            is_connected: true,
            kind: ox_core::places::NetworkKind::Share,
        };
        let saved = NetworkLocation {
            is_connected: false,
            ..connected.clone()
        };
        let visited = NetworkLocation {
            is_saved: false,
            ..saved.clone()
        };
        let locations = LocationContext::default();
        let tooltip_of = |location: &NetworkLocation| network_entry(location, &locations, None).tooltip;
        assert_eq!(tooltip_of(&connected), "\\\\nas\\media · Connected");
        assert_eq!(tooltip_of(&saved), "\\\\nas\\media · Saved · connect on open");
        assert_eq!(tooltip_of(&visited), "\\\\nas\\media · Opened this session");
    }

    /// A standard folder moved onto a CIFS mount keeps its glyph on the
    /// network pipe, and a standard folder the user hid has no row
    /// (`folder_locations.py`, `hidden_quick`).
    ///
    /// parity: SIDE-006
    #[test]
    fn a_standard_folder_on_a_cifs_mount_shows_the_network_pipe_and_a_hidden_one_no_row() {
        let known_folders = [
            Place {
                label: "Documents".into(),
                uri: "file:///mnt/nas/Documents".into(),
                known_folder: Some(KnownFolder::Documents),
                is_shared: false,
            },
            Place {
                label: "Music".into(),
                uri: "file:///home/demo/Music".into(),
                known_folder: Some(KnownFolder::Music),
                is_shared: false,
            },
        ];
        let settings = SettingsData {
            hidden_quick: vec!["file:///home/demo/Music".into()].into(),
            ..SettingsData::default()
        };
        let cifs_mount = StableMount {
            path: PathBuf::from("/mnt/nas"),
            label: String::new(),
            filesystem: "cifs".into(),
        };
        let places = compose(PlaceSources {
            settings: &settings,
            known_folders: &known_folders,
            volumes: &[],
            stable_mounts: &[cifs_mount],
            visited_network: &[],
        });

        let entries = sidebar_entries(&places, &[], &[], &LocationContext::default(), false, true);

        let documents = entries.iter().find(|entry| entry.label == "Documents");
        let documents = documents.expect("Documents is in Quick access");
        let on_network = Art::for_quick_access(Some(KnownFolder::Documents), Storage::Network);
        assert_eq!(documents.icon, on_network);
        assert!(
            !labels(&entries).contains(&"Music"),
            "a hidden standard folder stays hidden"
        );
        let mount = entries.iter().find(|entry| entry.label == "nas");
        let mount = mount.expect("the CIFS mount has a row");
        assert_eq!(
            mount.section,
            Section::ThisPc,
            "a share the kernel mounted at a folder is listed under This PC, as a mapped drive is"
        );
    }

    #[test]
    fn fstab_cifs_mount_appears_once_under_this_pc_with_network_icon_and_eject() {
        let volumes = [VolumeRow {
            label: "nas".into(),
            kind: VolumeKind::Drive,
            state: VolumeState::Mounted {
                uri: "file:///mnt/nas".into(),
                controls: MountControls::UNMOUNTABLE,
            },
        }];
        let cifs_mount = StableMount {
            path: PathBuf::from("/mnt/nas"),
            label: String::new(),
            filesystem: "cifs".into(),
        };
        let places = compose(PlaceSources {
            settings: &SettingsData::default(),
            known_folders: &[],
            volumes: &volumes,
            stable_mounts: &[cifs_mount],
            visited_network: &[],
        });

        let entries = sidebar_entries(&places, &[], &[], &LocationContext::default(), false, true);
        let nas_rows: Vec<&SidebarEntry> = entries
            .iter()
            .filter(|entry| entry.target == RowTarget::Location("file:///mnt/nas".into()))
            .collect();
        assert_eq!(nas_rows.len(), 1, "fstab 挂载在侧边栏只应出现一次: {nas_rows:?}");
        let nas = nas_rows[0];
        assert_eq!(nas.section, Section::ThisPc);
        assert!(matches!(nas.icon, Art::Network(_)));
        assert_eq!(
            nas.eject,
            Some(EjectButton {
                removal: Removal::Disconnect,
                uri: "file:///mnt/nas".into(),
                label: "Disconnect",
            })
        );
    }
}
