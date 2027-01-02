// SPDX-License-Identifier: AGPL-3.0-only
//! The This PC page.
//!
//! Draws This PC as Windows 11 File Explorer does: an item view of tiles
//! under collapsible group headers, with no page heading. Devices and
//! drives come first (Local Disk, then drives, devices and volumes to
//! connect), then Network locations, the saved network locations; a group
//! with nothing in it is left out. Quick access lives in the sidebar and on
//! Home, as Windows 11 moved it there. Network is listed like a folder
//! instead ([`super::loading`]).
//!
//! A tile looks like an item of the Tiles view (VIEW-071): a 48-pixel icon
//! left of the name and, once GIO has measured the drive, a thin capacity
//! bar, red when nearly full, and "N free of M". A saved location shows
//! the art of its sidebar row, on the network bar and crossed out while it
//! is not mounted (the owner's icon mapping, 2026-09-28), and is named as
//! Windows names a mapped drive.
//!
//! Tiles are selected with a click and the arrow keys, one group at a time,
//! and opened with a double-click or Enter ([`WindowAction::GoTo`], or
//! [`WindowAction::MountVolume`] for a volume); a middle-click opens a
//! folder in a background tab. A right-click, the Menu key or Shift+F10
//! opens the drive's menu ([`super::place_menus`]), and Alt+Enter its
//! Properties. A group heading's right-click, Menu key or Shift+F10
//! opens its menu, as Explorer's: Collapse group (or Expand group),
//! Expand all groups and Collapse all groups, the commands of a folder's
//! group headings (`group_headings.rs`). Select all (Ctrl+A), Select none
//! (Escape) and Invert selection act on the tiles of both groups, as in
//! Windows 11's This PC ([`change_tile_selection`]).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use ox_core::format;
use ox_core::location::{is_smb_location, split_location, LocationContext};
use ox_core::places::{NetworkKind, NetworkLocation, SavedShare};
use ox_core::shares::Shares;

use super::this_pc_views::{self, CapacitySlot, DriveFacts, GroupKey, Shape, ThisPcLayout, TileParts};
use crate::icons::{self, Art, ArtImage, Connection, Icon};
use crate::locations::Page;
use crate::places::Places;
use crate::share_questions::Questions;
use crate::text_size::TextSize;
use crate::volumes::{MountControls, VolumeKind, VolumeRow, VolumeState};

use super::context_menu::{MENU_KEY, SHIFT_F10_KEY};
use super::gestures;
use super::menu_popover::{MenuPopover, MenuStyle};
use super::place_menus::{classic_or_compact, popup_place_menu, PlaceMenu};
use super::selection_keys::SelectionChange;
use super::widget_tree::remove_children;
use super::window_action::WindowAction;
use super::BrowserWindow;

/// Share of used space from which the capacity bar turns red.
const NEARLY_FULL: f64 = 0.9;

/// Pixels between a tile's icon and its lines: Windows 11's This PC sets
/// the bar 71 pixels and the name 73 pixels into the page (ref-25).
pub(super) const TILE_ICON_GAP: i32 = 7;

/// Pixels between a group header's chevron and its title, as Windows 11's
/// This PC sets them (ref-25: the chevron's ink 7 pixels into the page,
/// the title's 24).
const HEADER_CHEVRON_GAP: i32 = 2;
/// A tile's padding and margin across (8 and 2 on each side) and down
/// (8 and 1 on each side), as `gridview.files.tiles > child` has them.
pub(super) const TILE_CHROME: (i32, i32) = (20, 18);
/// The chevron of a group header.
const CHEVRON: i32 = 16;
/// Most tiles a row of a group holds; the pane's width decides.
const MOST_TILES_PER_ROW: u32 = 32;
/// The class This PC's page carries, for its tighter padding.
const THIS_PC_CLASS: &str = "this-pc";
/// The class of a mounted drive's tile, which Copy copies when selected.
const DRIVE_TILE_CLASS: &str = "drive-tile";

/// The class of a phone's or camera's tile, which the Details pane draws
/// with the phone.
const DEVICE_TILE_CLASS: &str = "device-tile";

/// How full a file system is, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Capacity {
    /// The file system's size; never zero.
    pub(super) size: u64,
    /// The space still free; at most `size`.
    pub(super) free: u64,
}

impl Capacity {
    /// The share of the file system in use, from 0 to 1.
    pub(super) fn used_share(self) -> f64 {
        #[expect(clippy::cast_precision_loss, reason = "a bar needs no byte precision")]
        let share = (self.size - self.free) as f64 / self.size as f64;
        share
    }

    /// Whether the bar turns red (`.capacity.full`).
    pub(super) fn is_nearly_full(self) -> bool {
        self.used_share() >= NEARLY_FULL
    }

    /// "N free of M", as Windows 11 says it under a drive, and as the
    /// drive's Properties says it.
    pub(super) fn text(self) -> String {
        format::free_of_text(self.free, self.size)
    }
}

fn label(text: &str, css_class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .single_line_mode(true)
        .css_classes([css_class])
        .build()
}

/// Adds a bar under `texts` that says how full the file system at `uri`
/// is, as last measured, and sets it right once it is measured again. Never
/// blocks: the row is drawn first.
pub(super) fn show_capacity(texts: &gtk::Box, uri: &str) {
    let add_bar = |texts: &gtk::Box, capacity: Capacity| {
        let bar = capacity_bar(capacity);
        // Windows' navigation pane shows no tooltip; screen readers hear
        // how full the drive is.
        bar.update_property(&[gtk::accessible::Property::Description(&capacity.text())]);
        texts.append(&bar);
        bar.downgrade()
    };
    let known = measured(uri);
    let shown = known.map(|capacity| add_bar(texts, capacity));
    // Held weakly until it is measured, so measuring never keeps a row that
    // was replaced meanwhile.
    let texts = texts.downgrade();
    let uri = uri.to_owned();
    glib::spawn_future_local(async move {
        let capacity = measure_capacity(&uri).await;
        let Some(texts) = texts.upgrade().filter(|_| capacity != known) else {
            return;
        };
        if let Some(bar) = shown.and_then(|bar| bar.upgrade()) {
            texts.remove(&bar);
        }
        if let Some(capacity) = capacity {
            add_bar(&texts, capacity);
        }
    });
}

/// How full the file system at `uri` is, or `None` when GIO cannot tell or
/// it has no size (`if(m.total)` in app.js).
pub(super) async fn measure_capacity(uri: &str) -> Option<Capacity> {
    let capacity_of = |filesystem: gio::FileInfo| {
        let (free, size) = crate::volumes::space_of(&filesystem)?;
        Some(Capacity { size, free })
    };
    let file = gio::File::for_uri(uri);
    let asked = uri.to_owned();
    Questions::ask(
        &CAPACITIES,
        uri,
        &Shares::mounted(),
        move || {
            let file = gio::File::for_uri(&asked);
            let filesystem =
                file.query_filesystem_info(crate::volumes::SPACE_ATTRIBUTES, gio::Cancellable::NONE);
            capacity_of(filesystem.ok()?)
        },
        async move {
            let filesystem =
                file.query_filesystem_info_future(crate::volumes::SPACE_ATTRIBUTES, glib::Priority::LOW);
            capacity_of(filesystem.await.ok()?)
        },
    )
    .await
}

/// The bar that shows how full a drive is, red when it is nearly full.
pub(super) fn capacity_bar(capacity: Capacity) -> gtk::ProgressBar {
    let bar = gtk::ProgressBar::builder()
        .fraction(capacity.used_share())
        .css_classes(["capacity"])
        .build();
    if capacity.is_nearly_full() {
        bar.add_css_class("full");
    }
    bar
}

/// One of This PC's groups: "Devices and drives" and "Network
/// locations" by type, or the groups of another Group by.
type Group = GroupKey;

/// What opening a tile does: an action and its target.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Opening {
    action: WindowAction,
    target: String,
}

/// The class of a tile whose Properties Alt+Enter opens: the location
/// its widget is named by.
const PROPERTIES_TILE_CLASS: &str = "tile-properties";

/// One tile of This PC and what it does.
struct Tile {
    child: gtk::FlowBoxChild,
    /// Double-click and Enter.
    open: Opening,
    /// The right-click menu.
    menu: PlaceMenu,
    /// The location Alt+Enter shows the Properties of, if it can.
    properties: Option<String>,
    /// What This PC sorts the tile by.
    facts: DriveFacts,
    /// The location to measure and where to show how full it is.
    measure: Option<(String, CapacitySlot)>,
}

impl Tile {
    /// Runs `opening` from the tile.
    fn open(&self) {
        let target = self.open.target.to_variant();
        self.open.action.activate_from(&self.child, Some(&target));
    }

    /// Opens the tile's menu at `x`, `y` in the tile, in `style`.
    fn popup_menu(&self, x: f64, y: f64, style: MenuStyle) {
        popup_place_menu(&self.menu, &self.child, x, y, style);
    }

    /// The style the window's file list opens its right-click menu in,
    /// the classic one when `classic` asks for it (Shift held, or
    /// Shift+F10 with the Settings choice "Shift+F10 opens the classic
    /// menu" on).
    fn menu_style(&self, classic: bool) -> MenuStyle {
        if classic {
            return MenuStyle::Classic;
        }
        self.child
            .root()
            .and_downcast::<BrowserWindow>()
            .map_or(MenuStyle::Compact, |window| window.preferred_menu_style())
    }
}

/// A drive's tile: Local Disk, a drive, a device, or a volume to connect,
/// in `shape`, the `order`th in This PC.
fn drive_tile(row: &VolumeRow, shape: Shape, order: usize) -> Tile {
    let art = row.art();
    let glyph = match row.kind {
        VolumeKind::Device => Icon::Phone,
        VolumeKind::Drive => Icon::HardDrive,
        VolumeKind::Cloud => Icon::Cloud,
    };
    let key = match &row.state {
        VolumeState::Mounted { uri, .. } => uri,
        VolumeState::Mountable { id } => id,
    };
    // The drive's picture from the user's Windows icon files, when they
    // chose some (LOOK-030): a fixed, removable or optical drive.
    let pixels = shape.icon_pixels();
    let icon = match art {
        _ if icons::system_icons::enabled() => icons::ArtImage::new(art, pixels).upcast(),
        _ => match icons::user_icons::role_of(art) {
            Some(role) => icons::user_icons::role_image(role, glyph, pixels).upcast(),
            None => icons::image(glyph, pixels).upcast(),
        },
    };
    let (kind, filesystem) = drive_kind(row);
    let TileParts {
        child,
        lines,
        capacity,
    } = this_pc_views::tile(&icon, &row.label, &kind, key, shape);
    let measured_uri = match &row.state {
        VolumeState::Mounted { uri, .. } => Some(uri.as_str()),
        VolumeState::Mountable { .. } => None,
    };
    let facts = DriveFacts {
        order,
        name: row.label.clone(),
        kind,
        network: false,
        filesystem,
        location: String::new(),
        capacity: measured_uri.and_then(measured),
    };
    if row.kind == VolumeKind::Device {
        child.add_css_class(DEVICE_TILE_CLASS);
    }
    match &row.state {
        VolumeState::Mounted { uri, controls } => {
            gestures::open_folder_on_middle_click(&child, uri);
            // What Copy copies while the tile is selected, and what a drag
            // of it carries ([`drive_tile_at`]): a shortcut to the drive,
            // never its contents ([`super::drive_shortcuts`]).
            child.add_css_class(DRIVE_TILE_CLASS);
            Tile {
                child,
                open: Opening {
                    action: WindowAction::GoTo,
                    target: uri.clone(),
                },
                menu: PlaceMenu::Drive {
                    uri: uri.clone(),
                    kind: row.kind,
                    controls: *controls,
                },
                properties: Some(uri.clone()),
                facts,
                measure: Some((uri.clone(), capacity)),
            }
        }
        VolumeState::Mountable { id } => {
            if shows_notes(shape) {
                lines.append(&label(
                    ox_core::i18n::gettext_static("Click to connect"),
                    "card-sub",
                ));
            }
            Tile {
                child,
                open: Opening {
                    action: WindowAction::MountVolume,
                    target: id.clone(),
                },
                menu: PlaceMenu::Volume { id: id.clone() },
                properties: None,
                facts,
                measure: None,
            }
        }
    }
}

/// Whether a tile in `shape` shows a note such as "Click to connect"
/// under its name: Small icons, List and Details show the name alone.
fn shows_notes(shape: Shape) -> bool {
    matches!(shape, Shape::Tile(_) | Shape::Content(_) | Shape::Icon(..))
}

/// The drive's type, as This PC's Type column writes it: Windows' words
/// for the kind of drive mounted there ("Local Disk", "Removable Disk",
/// "Network Drive", "CD Drive"), "Portable Device" for a phone or camera;
/// and its file system where the kernel mounts it, else empty.
fn drive_kind(row: &VolumeRow) -> (String, String) {
    match (row.kind, &row.state) {
        (VolumeKind::Device, _) => (ox_core::i18n::gettext("Portable Device"), String::new()),
        (VolumeKind::Cloud, _) => (ox_core::i18n::gettext("Network Drive"), String::new()),
        (VolumeKind::Drive, VolumeState::Mounted { uri, .. }) => {
            crate::properties::drive_kind_and_filesystem(uri)
                .unwrap_or_else(|| (ox_core::i18n::gettext("Local Disk"), String::new()))
        }
        (VolumeKind::Drive, VolumeState::Mountable { .. }) => {
            (ox_core::i18n::gettext("Local Disk"), String::new())
        }
    }
}

thread_local! {
    /// How full each drive is. The last answer has This PC drawn again sort
    /// and group by size at once.
    static CAPACITIES: Questions<Capacity> = Questions::new();
}

/// How full the drive at `uri` was when last measured, if it was.
fn measured(uri: &str) -> Option<Capacity> {
    Questions::last(&CAPACITIES, uri)
}

fn local_disk() -> VolumeRow {
    VolumeRow {
        label: ox_core::i18n::gettext_static("Local Disk").to_owned(),
        kind: VolumeKind::Drive,
        state: VolumeState::Mounted {
            uri: "file:///".to_owned(),
            controls: MountControls::FIXED,
        },
    }
}

/// 网络位置磁贴的描述参数，供共享磁贴与 fstab 挂载磁贴复用同一套视图构造逻辑。
struct NetworkTile<'a> {
    art: Art,
    name: String,
    uri: &'a str,
    is_connected: bool,
    filesystem: String,
    menu: PlaceMenu,
}

fn network_tile(spec: NetworkTile<'_>, locations: &LocationContext, shape: Shape, order: usize) -> Tile {
    let art = ArtImage::new(spec.art, shape.icon_pixels());
    let kind = ox_core::i18n::gettext("Network Drive");
    let TileParts {
        child,
        lines,
        capacity,
    } = this_pc_views::tile(art.upcast_ref(), &spec.name, &kind, spec.uri, shape);
    child.set_tooltip_text(Some(&locations.display_location(spec.uri)));
    // Measuring never mounts: only a share that is mounted is asked.
    let measure = spec.is_connected.then(|| (spec.uri.to_owned(), capacity));
    if !spec.is_connected && shows_notes(shape) {
        lines.append(&label(
            ox_core::i18n::gettext_static("Connect on open"),
            "card-sub",
        ));
    }
    gestures::open_folder_on_middle_click(&child, spec.uri);
    Tile {
        child,
        open: Opening {
            action: WindowAction::GoTo,
            target: spec.uri.to_owned(),
        },
        menu: spec.menu,
        properties: spec.is_connected.then(|| spec.uri.to_owned()),
        facts: DriveFacts {
            order,
            name: spec.name,
            kind,
            network: true,
            filesystem: spec.filesystem,
            location: locations.display_location(spec.uri),
            capacity: spec.is_connected.then(|| measured(spec.uri)).flatten(),
        },
        measure,
    }
}

/// A saved share's tile, as Windows 11 draws a mapped drive in This PC:
/// its name with its server and letter, and, while it is connected, how
/// full it is, else that it connects on open. Its address is its tooltip.
/// `places` says whether its drive letter is shown. It is laid out in
/// `shape`, the `order`th in This PC.
fn share_tile(
    share: &SavedShare,
    places: &Places,
    locations: &LocationContext,
    shape: Shape,
    order: usize,
) -> Tile {
    let uri = &share.bookmark.uri;
    let name = share_card_name(places.shown_label(&share.bookmark.label), uri);
    network_tile(
        NetworkTile {
            art: saved_share_art(share),
            name,
            uri,
            is_connected: share.is_connected,
            filesystem: String::new(),
            menu: PlaceMenu::SavedShare {
                uri: uri.clone(),
                mount: None,
            },
        },
        locations,
        shape,
        order,
    )
}

/// 内核挂载的 fstab 网络共享磁贴，归入“此电脑”的“网络位置”分组并显示容量条。
fn mount_tile(
    location: &NetworkLocation,
    places: &Places,
    locations: &LocationContext,
    shape: Shape,
    order: usize,
) -> Tile {
    let name = places.shown_label(&location.label).to_owned();
    let filesystem = crate::properties::drive_kind_and_filesystem(&location.uri)
        .filter(|(kind, _)| kind == &ox_core::i18n::gettext("Network Drive"))
        .map_or_else(String::new, |(_, fs)| fs);
    let tile = network_tile(
        NetworkTile {
            art: Art::for_network_row(location),
            name,
            uri: &location.uri,
            is_connected: location.is_connected,
            filesystem,
            menu: PlaceMenu::Network(location.clone()),
        },
        locations,
        shape,
        order,
    );
    tile.child.add_css_class(DRIVE_TILE_CLASS);
    tile
}

/// A saved share's art: the share, or the drive its label maps it to, on
/// the network bar, crossed out while it is not mounted. The Network list
/// counts every saved location as a share, so the tile and the sidebar row
/// show the same.
fn saved_share_art(share: &SavedShare) -> Art {
    let connection = Connection::from_mounted(share.is_connected);
    Art::for_network_location(NetworkKind::Share, &share.bookmark.label, connection)
}

/// A saved share's name, as Windows 11 names a mapped drive in This PC:
/// its label, then its server, before the drive letter the label ends
/// with, if any, such as `Backup (\\fileserver) (S:)`. An SMB server is
/// written `\\server`, any other by its host name; a label that already
/// names the server is kept as it is.
pub(super) fn share_card_name(label: &str, uri: &str) -> String {
    let Some(host) = split_location(uri).ok().and_then(|parts| parts.hostname()) else {
        return label.to_owned();
    };
    let server = if is_smb_location(uri) {
        format!("\\\\{host}")
    } else {
        host
    };
    if label.contains(&format!("({server})")) {
        return label.to_owned();
    }
    let letter = label
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once(" ("))
        .filter(|(_, letter)| is_drive_letter(letter));
    match letter {
        Some((name, letter)) => format!("{name} ({server}) ({letter})"),
        None => format!("{label} ({server})"),
    }
}

/// Whether `text` is a drive letter as a label writes it, such as `S:`.
fn is_drive_letter(text: &str) -> bool {
    let mut characters = text.chars();
    matches!(
        (characters.next(), characters.next(), characters.next()),
        (Some(letter), Some(':'), None) if letter.is_ascii_alphabetic()
    )
}

/// A group's header: a chevron and the title, "Devices and drives", as
/// Windows 11's This PC heads its groups, with no count and no line beside
/// it (measured on its capture). Clicking it, Enter or Space collapses or
/// expands `tiles`; with the keyboard on it, Left collapses them and Right expands them, as
/// in Explorer ([`connect_header_keys`]).
fn group_header(page: &gtk::Box, group: &Group, tiles: &gtk::FlowBox) -> gtk::Button {
    let collapsed_class = group.collapsed_class();
    let header_class = group.header_class();
    let collapsed = page.has_css_class(&collapsed_class);
    let chevron_of = |collapsed: bool| {
        if collapsed {
            Icon::ChevronRight16
        } else {
            Icon::ChevronDown16
        }
    };
    let chevron = icons::image(chevron_of(collapsed), CHEVRON);
    let title = gtk::Label::builder()
        .label(group.title.as_str())
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["group-title"])
        .build();
    let row = gtk::Box::new(gtk::Orientation::Horizontal, HEADER_CHEVRON_GAP);
    row.append(&chevron);
    row.append(&title);
    // Not a Tab stop while its group is expanded, as in Explorer: Tab goes
    // to the tiles, and the arrows reach the header from its group's first
    // row ([`focus_header`]). A collapsed group's header is one, so the
    // keyboard can always come back to a page whose groups are collapsed.
    let header = gtk::Button::builder()
        .child(&row)
        .focusable(collapsed)
        .css_classes(["group-header", header_class.as_str()])
        .build();
    header.update_state(&[gtk::accessible::State::Expanded(Some(!collapsed))]);
    tiles.set_visible(!collapsed);
    header.connect_clicked(glib::clone!(
        #[weak]
        page,
        #[weak]
        tiles,
        move |header| {
            let collapse = tiles.is_visible();
            tiles.set_visible(!collapse);
            if collapse {
                page.add_css_class(&collapsed_class);
            } else {
                page.remove_css_class(&collapsed_class);
            }
            icons::set_icon(&chevron, chevron_of(collapse), CHEVRON);
            if collapse {
                header.set_focusable(true);
            } else if !header.has_focus() {
                header.set_focusable(false);
            }
            header.update_state(&[gtk::accessible::State::Expanded(Some(!collapse))]);
        }
    ));
    connect_header_keys(&header, tiles);
    connect_header_menu(&header, group, page);
    header
}

/// Opens a heading's menu for `group` of This PC drawn in `page`, at
/// `point` in `page`, in the right-click menu's style, or the classic one
/// when `classic` asks for it. It reads the group's state from `page`,
/// and hangs from the folder pane, both of which outlive a redraw of This
/// PC: a press in the other pane of a split tab makes that pane active,
/// which draws This PC again before the heading sees the press.
fn popup_heading_menu(page: &gtk::Box, group: &Group, point: gtk::graphene::Point, classic: bool) {
    let style = if classic {
        MenuStyle::Classic
    } else {
        page.root()
            .and_downcast::<BrowserWindow>()
            .map_or(MenuStyle::Compact, |window| window.preferred_menu_style())
    };
    let owner = page
        .ancestor(super::folder_pane::FolderPane::static_type())
        .unwrap_or_else(|| page.clone().upcast());
    let point = page.compute_point(&owner, &point).unwrap_or(point);
    let collapsed = page.has_css_class(&group.collapsed_class());
    if let Some(window) = page.root().and_downcast::<BrowserWindow>() {
        window.set_this_pc_menu_group(group.header_class());
    }
    // The folder view's heading menu, as Windows 11 words both
    // (`group_headings.rs`), with nothing below it.
    let entries = super::group_headings::this_pc_heading_entries(collapsed);
    // The pane keeps one heading menu and shows it again each time
    // ([`MenuPopover::kept_by`]).
    let popover = MenuPopover::kept_by(&owner, "heading-menu");
    popover.set_legacy_look(
        style == MenuStyle::Classic,
        super::place_menus::opened_by_keyboard(&owner, &popover),
    );
    popover.set_windows_10_look(super::context_menu::windows_10_menus(&owner));
    popover.set_entries(classic_or_compact(entries, style));
    popover.set_style_and_strip(style, Vec::new());
    popover.set_offset(0, 0);
    popover.set_position(gtk::PositionType::Bottom);
    #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
    let pointing_to = gtk::gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1);
    popover.set_pointing_to(Some(&pointing_to));
    popover.popup();
}

/// Where `gesture`'s press on `group`'s heading landed, in `page`: from
/// the heading it pressed
/// while that is still drawn there, else from the press's place in the
/// window, as This PC was drawn again under it.
fn press_point_in(
    page: &gtk::Box,
    group: &Group,
    gesture: &gtk::GestureClick,
    x: f64,
    y: f64,
) -> Option<gtk::graphene::Point> {
    #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
    let at = gtk::graphene::Point::new(x as f32, y as f32);
    if let Some(header) = gesture.widget().filter(|header| header.is_ancestor(page)) {
        return header.compute_point(page, &at);
    }
    let native = page.native()?;
    if let Some((surface_x, surface_y)) = gesture.current_event().and_then(|event| event.position()) {
        let (offset_x, offset_y) = native.surface_transform();
        #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
        let in_native =
            gtk::graphene::Point::new((surface_x - offset_x) as f32, (surface_y - offset_y) as f32);
        return native.compute_point(page, &in_native);
    }
    // No event to read, as when a test emits the press: the group's
    // heading as drawn now, at the same place in it.
    let header =
        super::widget_tree::children(page).find(|child| child.has_css_class(&group.header_class()))?;
    header.compute_point(page, &at)
}

/// Gives `header`, drawn in `page`, its menu: a right-click (Shift for the
/// classic style), opened on the press as a tile's menu is, the Menu key
/// and Shift+F10.
fn connect_header_menu(header: &gtk::Button, group: &Group, page: &gtk::Box) {
    let right_click = gtk::GestureClick::new();
    right_click.set_button(gtk::gdk::BUTTON_SECONDARY);
    let pressed = group.clone();
    right_click.connect_pressed(glib::clone!(
        #[weak]
        page,
        move |gesture, _, x, y| {
            let group = &pressed;
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let shift = gesture
                .current_event_state()
                .contains(gtk::gdk::ModifierType::SHIFT_MASK);
            if let Some(point) = press_point_in(&page, group, gesture, x, y) {
                popup_heading_menu(&page, group, point, shift);
            }
        }
    ));
    header.add_controller(right_click);
    let shortcuts = gtk::ShortcutController::new();
    for (key, shift_f10) in [(MENU_KEY, false), (SHIFT_F10_KEY, true)] {
        let keyed = group.clone();
        let action = gtk::CallbackAction::new(glib::clone!(
            #[weak]
            page,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |header, _| {
                #[expect(clippy::cast_precision_loss, reason = "a heading is a few pixels high")]
                let below = gtk::graphene::Point::new(24.0, header.height() as f32);
                let Some(point) = header.compute_point(&page, &below) else {
                    return glib::Propagation::Proceed;
                };
                let classic = shift_f10 && shift_f10_opens_classic(&page);
                popup_heading_menu(&page, &keyed, point, classic);
                glib::Propagation::Stop
            }
        ));
        shortcuts.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string(key),
            Some(action),
        ));
    }
    header.add_controller(shortcuts);
}

/// Collapses or expands the groups of This PC drawn in `body`: the one
/// whose header carries the class `header`, or every one without it;
/// toggled, or as `collapse` says.
pub(super) fn collapse_groups(body: &gtk::Box, header: Option<&str>, collapse: Option<bool>) {
    let headers = super::widget_tree::children(body)
        .filter_map(|child| child.downcast::<gtk::Button>().ok())
        .filter(|child| child.has_css_class("group-header"))
        .filter(|child| header.is_none_or(|class| child.has_css_class(class)));
    for button in headers {
        let tiles = button.next_sibling().and_downcast::<gtk::FlowBox>();
        let expanded = tiles.is_some_and(|tiles| tiles.is_visible());
        if collapse.is_none_or(|collapse| collapse == expanded) {
            button.emit_clicked();
        }
    }
}

/// Gives `header` the keyboard. An expanded group's header is no Tab
/// stop, so it takes focus only while it has it.
fn focus_header(header: &gtk::Button) {
    header.set_focusable(true);
    header.grab_focus();
}

/// Selects `child` and gives it the keyboard, as the arrows do. The box
/// moves its own cursor, which the arrows and Enter start from, only when
/// the tile takes focus through its focus chain; a plain `grab_focus`
/// would leave the cursor behind.
fn focus_tile(child: &gtk::FlowBoxChild) {
    child.child_focus(gtk::DirectionType::TabForward);
}

/// Gives This PC's `page` the keyboard, on its first tile, as a folder
/// view takes it when it opens: GTK's tile box selects the tile it moves
/// to, so a page with nothing selected keeps nothing selected, as Windows
/// 11's This PC opens ("2 items", no selection). The tile keeps the box's
/// cursor, which the arrows and Space start from. `false` when nothing on
/// the page could take the keyboard.
pub(super) fn focus_page(page: &gtk::Box) -> bool {
    let nothing_selected = tile_boxes(page).all(|flow| flow.selected_children().is_empty());
    let focused = page.child_focus(gtk::DirectionType::TabForward);
    if nothing_selected && page.has_css_class(THIS_PC_CLASS) {
        across_groups(|| {
            for flow in tile_boxes(page) {
                flow.unselect_all();
            }
        });
    }
    focused
}

/// The first or last tile of `flow`.
fn end_tile(flow: &gtk::FlowBox, last: bool) -> Option<gtk::FlowBoxChild> {
    let count = super::widget_tree::children(flow).count();
    let index = if last { count.checked_sub(1)? } else { 0 };
    flow.child_at_index(i32::try_from(index).ok()?)
}

/// The header after `flow`, of the next group.
fn next_header(flow: &gtk::FlowBox) -> Option<gtk::Button> {
    flow.next_sibling().and_downcast::<gtk::Button>()
}

/// Left collapses the group and Right expands it; Down goes to its first
/// tile, or past a collapsed group to the next header; Up goes to the
/// previous group's last tile, or its header while it is collapsed.
fn connect_header_keys(header: &gtk::Button, tiles: &gtk::FlowBox) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        header,
        #[weak]
        tiles,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, modifiers| {
            if !modifiers.is_empty() {
                return glib::Propagation::Proceed;
            }
            let expanded = tiles.is_visible();
            match key {
                gtk::gdk::Key::Left if expanded => header.emit_clicked(),
                gtk::gdk::Key::Right if !expanded => header.emit_clicked(),
                gtk::gdk::Key::Left | gtk::gdk::Key::Right => {}
                gtk::gdk::Key::Down => {
                    if let Some(first) = end_tile(&tiles, false).filter(|_| expanded) {
                        focus_tile(&first);
                    } else if let Some(next) = next_header(&tiles) {
                        focus_header(&next);
                    }
                }
                gtk::gdk::Key::Up => {
                    let previous = header.prev_sibling().and_downcast::<gtk::FlowBox>();
                    if let Some(previous) = previous {
                        match end_tile(&previous, true).filter(|_| previous.is_visible()) {
                            Some(last) => focus_tile(&last),
                            None => {
                                if let Some(above) = previous.prev_sibling().and_downcast::<gtk::Button>() {
                                    focus_header(&above);
                                }
                            }
                        }
                    }
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }
    ));
    header.add_controller(keys);
    // Out of the Tab order again once the keyboard leaves it, unless its
    // group is collapsed.
    let focus = gtk::EventControllerFocus::new();
    focus.connect_leave(glib::clone!(
        #[weak]
        tiles,
        move |focus| {
            if let Some(header) = focus.widget() {
                header.set_focusable(!tiles.is_visible());
            }
        }
    ));
    header.add_controller(focus);
}

/// Up from a group's first row goes to its header and Down from its last
/// row to the next group's header, as in Explorer; the box moves the
/// keyboard everywhere else.
fn connect_edge_keys(flow: &gtk::FlowBox) {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        flow,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, modifiers| {
            let up = match key {
                gtk::gdk::Key::Up => true,
                gtk::gdk::Key::Down => false,
                _ => return glib::Propagation::Proceed,
            };
            if !modifiers.is_empty() {
                return glib::Propagation::Proceed;
            }
            let Some(focused) = flow.focus_child() else {
                return glib::Propagation::Proceed;
            };
            let Some(end) = end_tile(&flow, !up) else {
                return glib::Propagation::Proceed;
            };
            let row_of = |tile: &gtk::Widget| tile.compute_bounds(&flow).map(|bounds| bounds.y());
            if row_of(&focused) != row_of(end.upcast_ref()) {
                return glib::Propagation::Proceed;
            }
            let header = if up {
                flow.prev_sibling().and_downcast::<gtk::Button>()
            } else {
                next_header(&flow)
            };
            match header {
                Some(header) => {
                    focus_header(&header);
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        }
    ));
    flow.add_controller(keys);
}

/// The tile `child` is, among `tiles`.
fn tile_of<'a>(tiles: &'a [Tile], child: &gtk::FlowBoxChild) -> Option<&'a Tile> {
    tiles.iter().find(|tile| tile.child == *child)
}

/// The selected tile of `flow`, among `tiles`.
fn selected_tile<'a>(flow: &gtk::FlowBox, tiles: &'a [Tile]) -> Option<&'a Tile> {
    let child = flow.selected_children().into_iter().next()?;
    tile_of(tiles, &child)
}

/// Gives every tile its right-click menu, which selects it first, as
/// Explorer does.
fn connect_menus(flow: &gtk::FlowBox, tiles: &Rc<Vec<Tile>>) {
    for tile in tiles.iter() {
        let right_click = gtk::GestureClick::new();
        right_click.set_button(gtk::gdk::BUTTON_SECONDARY);
        right_click.connect_pressed(glib::clone!(
            #[weak]
            flow,
            #[weak]
            tiles,
            move |gesture, _, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let Some(child) = gesture.widget().and_downcast::<gtk::FlowBoxChild>() else {
                    return;
                };
                // A tile already selected keeps the selection it is part
                // of, as in Explorer.
                if !child.is_selected() {
                    flow.unselect_all();
                    flow.select_child(&child);
                }
                focus_tile(&child);
                if let Some(tile) = tile_of(&tiles, &child) {
                    let shift = gesture
                        .current_event_state()
                        .contains(gtk::gdk::ModifierType::SHIFT_MASK);
                    tile.popup_menu(x, y, tile.menu_style(shift));
                }
            }
        ));
        tile.child.add_controller(right_click);
    }
}

/// Whether Shift+F10 opens the classic menu in the window `widget` is
/// in: the Settings choice "Shift+F10 opens the classic menu"; otherwise
/// it opens the right-click menu's style, as the Menu key does.
fn shift_f10_opens_classic(widget: &impl IsA<gtk::Widget>) -> bool {
    widget
        .root()
        .and_downcast::<BrowserWindow>()
        .is_some_and(|window| window.shift_f10_menu_style() == MenuStyle::Classic)
}

/// The Menu key and Shift+F10 open the selected tile's menu under it;
/// Alt+Enter opens its Properties.
fn connect_keys(flow: &gtk::FlowBox, tiles: &Rc<Vec<Tile>>) {
    let shortcuts = gtk::ShortcutController::new();
    for (key, shift_f10) in [(MENU_KEY, false), (SHIFT_F10_KEY, true)] {
        let menu = gtk::CallbackAction::new(glib::clone!(
            #[strong]
            tiles,
            move |flow, _| {
                let Some(flow) = flow.downcast_ref::<gtk::FlowBox>() else {
                    return glib::Propagation::Proceed;
                };
                let Some(tile) = selected_tile(flow, &tiles) else {
                    return glib::Propagation::Proceed;
                };
                let width = f64::from(tile.child.width());
                let height = f64::from(tile.child.height());
                let classic = shift_f10 && shift_f10_opens_classic(flow);
                tile.popup_menu(width / 2.0, height / 2.0, tile.menu_style(classic));
                glib::Propagation::Stop
            }
        ));
        let trigger = gtk::ShortcutTrigger::parse_string(key);
        shortcuts.add_shortcut(gtk::Shortcut::new(trigger, Some(menu)));
    }
    // Held weakly: the registry keeps this action while the view lives,
    // and the Menu key's own actions keep `tiles` as long as the view.
    let properties = gtk::CallbackAction::new(glib::clone!(
        #[weak]
        tiles,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |flow, _| {
            let Some(flow) = flow.downcast_ref::<gtk::FlowBox>() else {
                return glib::Propagation::Proceed;
            };
            let Some((tile, uri)) =
                selected_tile(flow, &tiles).and_then(|tile| Some((tile, tile.properties.as_ref()?)))
            else {
                return glib::Propagation::Proceed;
            };
            WindowAction::PropertiesOf.activate_from(&tile.child, Some(&uri.to_variant()));
            glib::Propagation::Stop
        }
    ));
    // Alt+Enter, or the keys the user gave Properties.
    let keys = || super::shortcut_registry::command_keys("win.properties", &["<Alt>Return", "<Alt>KP_Enter"]);
    super::shortcut_registry::add_live_shortcuts(&shortcuts, keys, &properties);
    flow.add_controller(shortcuts);
}

/// Adds `group`'s header and its `tiles` to `page`, laid out and sorted
/// as `layout` says; a group without tiles is left out, as Windows 11
/// leaves out an empty group. Without a group, the tiles follow the
/// Details' titles or the page's top, ungrouped.
fn tile_group(page: &gtk::Box, group: Option<Group>, mut tiles: Vec<Tile>, layout: ThisPcLayout) {
    if tiles.is_empty() {
        return;
    }
    let flow = gtk::FlowBox::builder()
        // Several tiles, for Select all and Invert selection; a click or
        // an arrow still selects one.
        .selection_mode(gtk::SelectionMode::Multiple)
        .activate_on_single_click(false)
        .homogeneous(true)
        .min_children_per_line(1)
        .max_children_per_line(if layout.one_per_row() {
            1
        } else {
            MOST_TILES_PER_ROW
        })
        .column_spacing(0)
        .row_spacing(layout.icon_row_spacing())
        .valign(gtk::Align::Start)
        .css_classes(["drive-tiles", layout.css_class()])
        .build();
    crate::flow_box_keys::ignore_keys_before_layout(&flow);
    let title = group
        .as_ref()
        .map_or_else(|| Page::ThisPc.title().to_owned(), |group| group.title.clone());
    flow.update_property(&[gtk::accessible::Property::Label(&title)]);
    if let Some(group) = group {
        page.append(&group_header(page, &group, &flow));
    }
    page.append(&flow);
    sort_tiles(&flow, &mut tiles, layout);
    for tile in &tiles {
        flow.append(&tile.child);
        // The Details pane's Properties opens what Alt+Enter does: the
        // location a tile is named by ([`tile_facts`]).
        if tile.properties.as_deref() == Some(tile.child.widget_name().as_str()) {
            tile.child.add_css_class(PROPERTIES_TILE_CLASS);
        }
    }
    let tiles = Rc::new(tiles);
    // The tiles are held by the box's own handlers; their gestures hold
    // them weakly, so no tile keeps itself alive.
    flow.connect_child_activated(glib::clone!(
        #[strong]
        tiles,
        move |_, child| {
            if let Some(tile) = tile_of(&tiles, child) {
                tile.open();
            }
        }
    ));
    connect_menus(&flow, &tiles);
    connect_keys(&flow, &tiles);
    recount_on_selection(&flow);
    connect_edge_keys(&flow);
}

/// The tile boxes `page` shows, one per group.
fn tile_boxes(page: &gtk::Box) -> impl Iterator<Item = gtk::FlowBox> {
    super::widget_tree::children(page).filter_map(|child| child.downcast::<gtk::FlowBox>().ok())
}

/// The class This PC's page carries once its drive tiles can be dragged.
const DRIVE_DRAG_CLASS: &str = "drive-tiles-drag";

/// The drive whose tile is at `x`, `y` of `page`, for a drag of it.
fn drive_tile_at(page: &gtk::Box, x: f64, y: f64) -> Option<String> {
    let picked = page.pick(x, y, gtk::PickFlags::DEFAULT)?;
    let tile = std::iter::successors(Some(picked), WidgetExt::parent)
        .take_while(|widget| widget != page.upcast_ref::<gtk::Widget>())
        .find(|widget| widget.has_css_class(DRIVE_TILE_CLASS))?;
    Some(tile.widget_name().to_string())
}

/// Lets `page`'s drive tiles be dragged, once for the page, which is
/// drawn again whenever a drive comes or goes.
fn allow_drive_drags(page: &gtk::Box) {
    if page.has_css_class(DRIVE_DRAG_CLASS) {
        return;
    }
    page.add_css_class(DRIVE_DRAG_CLASS);
    super::file_drag::attach_drive_tile_drag(page, drive_tile_at);
}

/// The drives whose tiles are selected on `page`, in order: what Copy
/// copies on This PC, for a paste to make a shortcut to each.
pub(super) fn selected_drives(page: &gtk::Box) -> Vec<String> {
    tile_boxes(page)
        .flat_map(|flow| flow.selected_children())
        .filter(|child| child.has_css_class(DRIVE_TILE_CLASS))
        .map(|child| child.widget_name().to_string())
        .collect()
}

/// What This PC shows, as the status bar and the Details pane count and
/// describe it: its tiles as items, as Windows 11 counts them.
pub(super) struct ThisPcTiles {
    /// Every tile, a collapsed group's too.
    pub(super) count: u32,
    /// The selected tiles, in order.
    pub(super) selected: Vec<TileFacts>,
}

/// A tile as the Details pane describes it.
pub(super) struct TileFacts {
    /// The drive's, device's or share's name.
    pub(super) name: String,
    /// Its picture.
    pub(super) art: Art,
    /// What the tile says under its name: "27.6 GB free of 252 GB", or
    /// that it connects when opened.
    pub(super) note: Option<String>,
    /// The location Alt+Enter shows the Properties of, if it can.
    pub(super) properties: Option<String>,
}

/// The tiles of This PC in `page`, or `None` when `page` shows another
/// page.
pub(super) fn this_pc_tiles(page: &gtk::Box) -> Option<ThisPcTiles> {
    if !page.has_css_class(THIS_PC_CLASS) {
        return None;
    }
    let mut count = 0_u32;
    let mut selected = Vec::new();
    for flow in tile_boxes(page) {
        for child in tiles_in(&flow) {
            count = count.saturating_add(1);
            if child.is_selected() {
                selected.push(tile_facts(&child));
            }
        }
    }
    Some(ThisPcTiles { count, selected })
}

/// The name, picture and note of the tile `child`.
fn tile_facts(child: &gtk::FlowBoxChild) -> TileFacts {
    let labels = super::widget_tree::descendants::<gtk::Label>(child);
    let text_with = |class: &str| {
        labels
            .iter()
            .find(|label| label.has_css_class(class))
            .map(|label| label.text().to_string())
    };
    let art = super::widget_tree::descendants::<ArtImage>(child)
        .iter()
        .find_map(ArtImage::art)
        .unwrap_or(if child.has_css_class(DEVICE_TILE_CLASS) {
            Art::Glyph(Icon::Phone)
        } else {
            Art::Glyph(Icon::HardDrive)
        });
    TileFacts {
        name: text_with("tile-name").unwrap_or_default(),
        art,
        note: text_with("card-sub"),
        properties: child
            .has_css_class(PROPERTIES_TILE_CLASS)
            .then(|| child.widget_name().to_string()),
    }
}

/// Selects only This PC's tile named `name` in `page`, as the snapshot
/// hook's scene asks; `false` when `page` shows no such tile.
pub(super) fn select_named(page: &gtk::Box, name: &str) -> bool {
    if !page.has_css_class(THIS_PC_CLASS) {
        return false;
    }
    let found = tile_boxes(page).find_map(|flow| {
        let child = tiles_in(&flow).find(|child| tile_facts(child).name == name)?;
        Some((flow, child))
    });
    let Some((flow, child)) = found else {
        return false;
    };
    flow.unselect_all();
    flow.select_child(&child);
    child.grab_focus();
    true
}

/// Has the window count This PC's tiles again whenever `flow`'s selection
/// changes.
fn recount_on_selection(flow: &gtk::FlowBox) {
    flow.connect_selected_children_changed(|flow| {
        if let Some(window) = flow.root().and_downcast::<BrowserWindow>() {
            window.update_status();
            window.update_details_pane();
        }
    });
}

/// The tiles of `flow`.
fn tiles_in(flow: &gtk::FlowBox) -> impl Iterator<Item = gtk::FlowBoxChild> {
    // In the order the box shows them, which its sort sets.
    let flow = flow.clone();
    (0..).map_while(move |index| flow.child_at_index(index))
}

thread_local! {
    /// Set while a command selects tiles in more than one group at once.
    static ACROSS_GROUPS: Cell<bool> = const { Cell::new(false) };
}

/// Runs `select`, which selects tiles in more than one group, without one
/// group's selection clearing the others ([`select_one_group`]).
fn across_groups(select: impl FnOnce()) {
    ACROSS_GROUPS.set(true);
    select();
    ACROSS_GROUPS.set(false);
}

/// Selects every tile of This PC in `page`, none, or every tile that was
/// not selected, in both groups, as Windows 11's This PC does with Select
/// all, Select none and Invert selection. A collapsed group's tiles count
/// too. Whether `page` shows This PC.
pub(super) fn change_tile_selection(page: &gtk::Box, change: SelectionChange) -> bool {
    if !page.has_css_class(THIS_PC_CLASS) {
        return false;
    }
    across_groups(|| {
        for flow in tile_boxes(page) {
            match change {
                SelectionChange::All => flow.select_all(),
                SelectionChange::Clear => flow.unselect_all(),
                SelectionChange::Invert => {
                    for child in tiles_in(&flow) {
                        if child.is_selected() {
                            flow.unselect_child(&child);
                        } else {
                            flow.select_child(&child);
                        }
                    }
                }
            }
        }
    });
    true
}

/// A click or an arrow selects in one group at a time, as in one item
/// view: selecting a tile in one group clears the others. The window's
/// commands follow the selection, as Copy copies the selected drives.
fn select_one_group(page: &gtk::Box) {
    for flow in tile_boxes(page) {
        flow.connect_selected_children_changed(glib::clone!(
            #[weak]
            page,
            move |flow| {
                if let Some(window) = page.root().and_downcast::<BrowserWindow>() {
                    window.update_file_commands();
                }
                if ACROSS_GROUPS.get() || flow.selected_children().is_empty() {
                    return;
                }
                for other in tile_boxes(&page).filter(|other| other != flow) {
                    other.unselect_all();
                }
            }
        ));
    }
}

/// Where the keyboard was on This PC.
#[derive(Debug, Clone, PartialEq, Eq)]
enum KeptFocus {
    /// On the tile with this key.
    Tile(String),
    /// On a group's header.
    /// On the group header with this class.
    Header(String),
}

/// The selected tiles and the keyboard's place on This PC, read before it
/// is drawn again, as a drive coming or going does, and given back
/// afterwards.
#[derive(Debug, Default)]
struct Kept {
    selected: Vec<String>,
    focus: Option<KeptFocus>,
}

impl Kept {
    fn read(page: &gtk::Box) -> Self {
        let selected = tile_boxes(page)
            .flat_map(|flow| flow.selected_children())
            .map(|child| child.widget_name().to_string())
            .collect();
        let focused = page
            .root()
            .and_then(|root| root.focus())
            .filter(|focused| focused.is_ancestor(page));
        let focus = focused.and_then(|focused| {
            if let Some(tile) = focused.ancestor(gtk::FlowBoxChild::static_type()) {
                return Some(KeptFocus::Tile(tile.widget_name().to_string()));
            }
            let header = std::iter::successors(Some(focused), WidgetExt::parent)
                .find(|widget| widget.has_css_class("group-header"))?;
            let class = header
                .css_classes()
                .into_iter()
                .find(|class| class.ends_with("-header") && class.as_str() != "group-header")?;
            Some(KeptFocus::Header(class.to_string()))
        });
        Self { selected, focus }
    }

    /// The tile named `key` and its box, if the page still shows it.
    fn tile(page: &gtk::Box, key: &str) -> Option<(gtk::FlowBox, gtk::FlowBoxChild)> {
        tile_boxes(page).find_map(|flow| {
            let child = tiles_in(&flow).find(|child| child.widget_name() == key)?;
            Some((flow, child))
        })
    }

    fn restore(&self, page: &gtk::Box) {
        match &self.focus {
            Some(KeptFocus::Tile(key)) => {
                if let Some((_, child)) = Self::tile(page, key) {
                    focus_tile(&child);
                }
            }
            Some(KeptFocus::Header(class)) => {
                let header = super::widget_tree::children(page)
                    .find(|child| child.has_css_class(class))
                    .and_downcast::<gtk::Button>();
                if let Some(header) = header {
                    focus_header(&header);
                }
            }
            None => {}
        }
        // Focusing a tile selects it alone, so the selection comes back
        // after the keyboard.
        across_groups(|| {
            for flow in tile_boxes(page) {
                flow.unselect_all();
            }
            for (flow, child) in self.selected.iter().filter_map(|key| Self::tile(page, key)) {
                flow.select_child(&child);
            }
        });
    }
}

/// Keeps `flow`'s tiles in `layout`'s order, and measures each drive,
/// showing how full it is and sorting again once it is known.
fn sort_tiles(flow: &gtk::FlowBox, tiles: &mut [Tile], layout: ThisPcLayout) {
    let facts: Rc<RefCell<HashMap<String, DriveFacts>>> = Rc::new(RefCell::new(
        tiles
            .iter()
            .map(|tile| (tile.child.widget_name().to_string(), tile.facts.clone()))
            .collect(),
    ));
    flow.set_sort_func(glib::clone!(
        #[strong]
        facts,
        move |a, b| {
            let facts = facts.borrow();
            let (Some(a), Some(b)) = (
                facts.get(a.widget_name().as_str()),
                facts.get(b.widget_name().as_str()),
            ) else {
                return gtk::Ordering::Equal;
            };
            layout.compare(a, b).into()
        }
    ));
    for tile in tiles.iter_mut() {
        let Some((uri, slot)) = tile.measure.take() else {
            continue;
        };
        // Measured before: shown at once, and measured again for news.
        let shown = tile.facts.capacity;
        if let Some(capacity) = shown {
            this_pc_views::show_capacity_in(&slot, capacity);
        }
        let key = tile.child.widget_name().to_string();
        let flow = flow.downgrade();
        let facts = Rc::clone(&facts);
        glib::spawn_future_local(async move {
            let Some(capacity) = measure_capacity(&uri).await else {
                // What it was does not stand any more: drawn without.
                let window = flow.upgrade().filter(|_| shown.is_some());
                if let Some(window) = window.and_then(|flow| flow.root().and_downcast::<BrowserWindow>()) {
                    window.render_landing();
                }
                return;
            };
            // A page drawn again while GIO measured shows nothing.
            let Some(flow) = flow.upgrade() else {
                return;
            };
            if shown.is_none() {
                this_pc_views::show_capacity_in(&slot, capacity);
            }
            let regroup = {
                let mut facts = facts.borrow_mut();
                facts.get_mut(&key).is_some_and(|facts| {
                    let before = layout.group.map(|group| facts.group(group).key);
                    facts.capacity = Some(capacity);
                    before != layout.group.map(|group| facts.group(group).key)
                })
            };
            // Grouped by size or fullness, a drive measured into another
            // group than it was drawn in moves there.
            if regroup {
                if let Some(window) = flow.root().and_downcast::<BrowserWindow>() {
                    window.render_landing();
                }
                return;
            }
            flow.invalidate_sort();
            // The Details pane describes a selected tile with its sizes.
            if let Some(window) = flow.root().and_downcast::<BrowserWindow>() {
                window.update_details_pane();
            }
        });
    }
}

fn this_pc(
    page: &gtk::Box,
    places: &Places,
    locations: &LocationContext,
    text_size: TextSize,
    layout: ThisPcLayout,
) {
    let shape = layout.shape(text_size);
    let drives = std::iter::once(local_disk()).chain(places.drives.iter().cloned());
    let drive_tiles: Vec<Tile> = drives
        .enumerate()
        .map(|(order, row)| drive_tile(&row, shape, order))
        .collect();
    let first_share = drive_tiles.len();
    let mut share_tiles: Vec<Tile> = places
        .saved_shares
        .iter()
        .enumerate()
        .map(|(order, share)| share_tile(share, places, locations, shape, first_share + order))
        .collect();
    let first_mount = first_share + share_tiles.len();
    // fstab 挂载已从 places.drives 中移出，因此在“网络位置”分组补回，避免重复且保留容量与菜单。
    let mount_tiles: Vec<Tile> = places
        .network
        .iter()
        .filter(|location| {
            location.kind == NetworkKind::Mount
                && !places
                    .saved_shares
                    .iter()
                    .any(|share| ox_core::location::same_location(&share.bookmark.uri, &location.uri))
        })
        .enumerate()
        .map(|(order, location)| mount_tile(location, places, locations, shape, first_mount + order))
        .collect();
    share_tiles.extend(mount_tiles);
    if let Shape::Details(_, scale) = shape {
        page.append(&this_pc_views::details_titles(layout, scale));
    }
    let mut all = drive_tiles;
    all.extend(share_tiles);
    let Some(group) = layout.group else {
        tile_group(page, None, all, layout);
        return;
    };
    let facts: Vec<DriveFacts> = all.iter().map(|tile| tile.facts.clone()).collect();
    let tiles = all.into_iter().zip(facts.iter()).collect();
    for (key, members) in GroupKey::sorted(tiles, group) {
        tile_group(page, Some(key), members, layout);
    }
}

/// Draws `page` into `body`, replacing what it showed.
pub(super) fn render(
    body: &gtk::Box,
    page: Page,
    places: &Places,
    locations: &LocationContext,
    text_size: TextSize,
    layout: ThisPcLayout,
) {
    // A redraw keeps the selected tile and the keyboard's place.
    let kept = Kept::read(body);
    remove_children(body);
    match page {
        Page::ThisPc => {
            body.add_css_class(THIS_PC_CLASS);
            allow_drive_drags(body);
            this_pc(body, places, locations, text_size, layout);
            select_one_group(body);
            kept.restore(body);
        }
        // Network is listed like a folder; the Settings page replaces the
        // whole browsing area, landing pages included
        // (`super::settings_tab`). Neither draws anything here.
        // Home draws itself (`super::home_page`).
        Page::Home | Page::Network | Page::Settings => body.remove_css_class(THIS_PC_CLASS),
    }
}

/// The titles of This PC's Details columns `body` shows, for tests.
#[cfg(test)]
pub(super) fn details_titles(body: &gtk::Box) -> Vec<String> {
    super::widget_tree::descendants::<gtk::Label>(body)
        .into_iter()
        .filter(|label| label.has_css_class("pc-title-text"))
        .map(|label| label.text().to_string())
        .collect()
}

/// The group titles `body` shows, without their counts, for tests.
#[cfg(test)]
pub(super) fn section_titles(body: &gtk::Box) -> Vec<String> {
    group_headers(body)
        .iter()
        .filter_map(|header| {
            let row = header.child()?;
            let title = row.first_child()?.next_sibling().and_downcast::<gtk::Label>()?;
            Some(title.text().to_string())
        })
        .collect()
}

/// The group headers `body` shows, for tests.
#[cfg(test)]
pub(super) fn group_headers(body: &gtk::Box) -> Vec<gtk::Button> {
    super::widget_tree::children(body)
        .filter_map(|child| child.downcast::<gtk::Button>().ok())
        .filter(|child| child.has_css_class("group-header"))
        .collect()
}

/// The tiles of each group `body` shows, for tests.
#[cfg(test)]
pub(super) fn tile_groups(body: &gtk::Box) -> Vec<(gtk::FlowBox, Vec<gtk::FlowBoxChild>)> {
    tile_boxes(body)
        .map(|flow| {
            let tiles = tiles_in(&flow).collect();
            (flow, tiles)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::harness::descendants;
    use crate::test_support::mounted_volume;

    /// The texts of `widget`, in order.
    fn texts_of(widget: &impl IsA<gtk::Widget>) -> Vec<String> {
        let labels = descendants::<gtk::Label>(widget);
        labels.iter().map(|label| label.text().to_string()).collect()
    }

    /// Local Disk comes first, then each drive and device by name; a
    /// volume says "Click to connect" and mounts when opened.
    ///
    /// parity: HOME-003
    #[gtk::test]
    fn drive_tiles_name_each_drive_and_a_volume_connects_when_opened() {
        let volume = VolumeRow {
            label: "Backup".into(),
            kind: VolumeKind::Drive,
            state: VolumeState::Mountable { id: "uuid-1".into() },
        };
        let rows = [
            local_disk(),
            mounted_volume("USB", "file:///media/u/USB", VolumeKind::Drive),
            mounted_volume("Pixel 7", "mtp://[usb:001,010]/", VolumeKind::Device),
            volume,
        ];
        let shape = ThisPcLayout::default().shape(TextSize::from_percent(100));
        let tiles: Vec<Tile> = rows
            .iter()
            .enumerate()
            .map(|(order, row)| drive_tile(row, shape, order))
            .collect();

        let first_lines: Vec<Vec<String>> = tiles.iter().map(|tile| texts_of(&tile.child)).collect();
        assert_eq!(
            first_lines,
            [
                vec!["Local Disk"],
                vec!["USB"],
                vec!["Pixel 7"],
                vec!["Backup", "Click to connect"],
            ]
        );
        let mount = tiles.last().expect("the volume's tile");
        assert_eq!(
            mount.open,
            Opening {
                action: WindowAction::MountVolume,
                target: "uuid-1".into()
            }
        );
        assert_eq!(mount.properties, None);
    }

    #[test]
    fn the_capacity_bar_turns_red_from_ninety_percent_used() {
        let nearly_full = Capacity { size: 100, free: 10 };
        let roomy = Capacity { size: 100, free: 11 };
        assert!(nearly_full.is_nearly_full());
        assert!(!roomy.is_nearly_full());
        assert!((roomy.used_share() - 0.89).abs() < f64::EPSILON);
    }

    /// A drive tile says what the drive's Properties says, truncated as
    /// Explorer truncates sizes: "27.5 GB free of 251 GB", never "27.6 GB
    /// free of 252 GB" beside Properties' "251 GB".
    ///
    /// parity: PROP-004
    #[test]
    fn a_drive_tile_and_its_properties_write_the_same_sizes() {
        let capacity = Capacity {
            size: 270_553_174_016,
            free: 29_600_000_000,
        };
        assert_eq!(capacity.text(), "27.5\u{a0}GB free of 251\u{a0}GB");
        assert_eq!(
            capacity.text(),
            ox_core::format::short_size(29_600_000_000)
                + " free of "
                + &ox_core::format::short_size(270_553_174_016)
        );
    }
}
