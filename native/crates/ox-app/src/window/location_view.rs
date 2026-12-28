// SPDX-License-Identifier: AGPL-3.0-only
//! What the frame shows for the active tab's location: the window title,
//! the history buttons, the address bar, the tabs, the search box and the
//! sidebar highlight.
//!
//! Ports `renderNavigation` and `renderTabs` in `v2.0.0:desktop/ui/app.js`, and
//! `editAddress` and `finishAddress`. Titles, addresses and crumbs come
//! from the window's [`LocationContext`], so a phone is called by its mount
//! name everywhere.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::location::{
    self, is_archive_location, is_device_location, is_server_location, parent_location, LocationContext,
    VirtualPlace,
};
use ox_core::ops::JournalDirection;
use ox_core::places::{KnownFolder, NetworkLocation, Place};

use crate::icons::{Art, Icon, Storage, Tint};
use crate::locations::Page;
use crate::settings_page::SettingsView;
use crate::volumes::VolumeKind;

use super::address_bar::CrumbButton;
use super::command_bar::{FolderPin, MoreMenuState, MorePlace, NetworkDrive};
use super::session::{Session, Tab};
use super::tab_strip::TabView;
use super::window_action::WindowAction;
use super::BrowserWindow;

/// Where the active tab is and where its history can go from there.
#[derive(Debug)]
struct ActiveLocation {
    uri: String,
    can_go_back: bool,
    can_go_forward: bool,
}

/// The address-bar icon for a location (`address-icon` in
/// `renderNavigation`): the page's glyph, the glyph of the Recycle Bin's,
/// Recent files' or Recent locations' navigation pane row, the house for
/// the home folder at `home_uri` (the Home of app.js), the network glyph
/// for SMB and the other network protocols, as their tabs show, a phone
/// for devices, else the colour folder.
pub(super) fn address_icon(uri: &str, home_uri: &str) -> Icon {
    if let Some(page) = Page::from_uri(uri) {
        return page.icon();
    }
    if let Some(glyph) = listed_place_glyph(uri) {
        return glyph;
    }
    if location::same_location(uri, home_uri) {
        Icon::Home
    } else if is_drive_root(uri) {
        Icon::HardDrive
    } else if is_archive_location(uri) {
        Icon::FolderZip
    } else if is_server_location(uri) {
        Icon::Organization
    } else if is_device_location(uri) {
        Icon::Phone
    } else {
        Icon::FileFolder
    }
}

/// The icon at the left end of the address bar for `uri`, whose crumbs
/// start at `first_crumb`: the root of the location's chain, as Windows 11
/// File Explorer draws it (reference shots of build 26200, dark, 1x): a
/// monochrome glyph, which the symbol font the user chose replaces
/// (LOOK-031).
pub(super) fn address_root_icon(uri: &str, first_crumb: Option<&str>, home_uri: &str) -> Icon {
    const THIS_PC: Icon = Icon::Desktop;
    const HOME: Icon = Icon::Home;
    match Page::from_uri(uri) {
        Some(Page::Home) => return HOME,
        Some(Page::Network) => return Icon::GlobeDesktop,
        Some(Page::Settings) => return Icon::Settings,
        Some(Page::ThisPc) | None => {}
    }
    if VirtualPlace::from_uri(uri) == Some(VirtualPlace::Gallery) {
        return Icon::Image;
    }
    if is_server_location(uri) {
        return Icon::GlobeDesktop;
    }
    // Crumbs that start at a Home crumb are Home's; everything else on
    // this computer is This PC's, the Recycle Bin too (ref-26).
    let starts_at_home = first_crumb.is_some_and(|first| location::same_location(first, home_uri));
    if starts_at_home {
        HOME
    } else {
        THIS_PC
    }
}

/// The title of a history step at `uri`, as its tab, the window and the
/// Back and Forward menus name it: the location's title, or for a search
/// there "Search Results in Documents", as Windows 11 File Explorer names
/// it.
pub(super) fn step_title(locations: &LocationContext, uri: &str, is_search: bool) -> String {
    let place = locations.title_for(uri);
    if is_search {
        ox_core::i18n::format_message("Search Results in {place}", &[("place", &place)])
    } else {
        place
    }
}

/// The title of `tab`'s tab and of the window while it is in front: its
/// step's title, which in Windows 11's search layout (SRCH-046) names the
/// query first, "notes - Search Results in Documents", as Windows 11 File
/// Explorer titles its tab; `names_query` is false while the search filter
/// bar shows, which keeps "Search Results in Documents".
pub(super) fn tab_title(locations: &LocationContext, tab: &Tab, names_query: bool) -> String {
    let uri = tab.uri();
    let search = tab.history.current_search();
    let title = step_title(locations, uri, search.is_some());
    match search {
        Some(step) if names_query && !step.query.trim().is_empty() => ox_core::i18n::format_message(
            "{query} - {results}",
            &[("query", step.query.trim()), ("results", &title)],
        ),
        _ => title,
    }
}

/// The address-bar icon of a history step at `uri`: the magnifier for a
/// search, as Windows 11 File Explorer shows it, else [`address_icon`].
pub(super) fn step_icon(uri: &str, home_uri: &str, is_search: bool) -> Icon {
    if is_search {
        Icon::Search
    } else {
        address_icon(uri, home_uri)
    }
}

/// The crumbs the address bar shows for `uri`, divided as
/// `renderNavigation` divides them. Inside the home folder they start at
/// it, as "Home › Documents" in Dolphin and Explorer, unless `full_path`
/// asks for the path from `/` (NAV-024).
/// A mounted drive the address bar names in its crumbs, as This PC names
/// it: its root, and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DriveCrumb {
    /// The drive's canonical root.
    pub(super) root: String,
    /// Its name, as This PC and the navigation pane show it.
    pub(super) label: String,
}

impl DriveCrumb {
    /// The drives among `volumes` whose crumbs start at them: mounted
    /// drives on this computer other than Local Disk, which a path below
    /// shows from `/`.
    pub(super) fn of_volumes(volumes: &[crate::volumes::VolumeRow]) -> Vec<DriveCrumb> {
        volumes
            .iter()
            .filter(|row| row.kind == crate::volumes::VolumeKind::Drive && !row.is_network())
            .filter_map(|row| {
                let root = row.uri()?;
                (root.starts_with("file:") && !location::same_location(root, "file:///")).then(|| {
                    DriveCrumb {
                        root: root.to_owned(),
                        label: row.label.clone(),
                    }
                })
            })
            .collect()
    }
}

pub(super) fn crumb_buttons(
    locations: &LocationContext,
    uri: &str,
    full_path: bool,
    known_folders: &[Place],
    drives: &[DriveCrumb],
) -> Vec<CrumbButton> {
    let mut breadcrumbs = locations.breadcrumbs(uri);
    let home = locations.home_uri();
    // A standard folder and what is inside it start at the standard
    // folder, as Windows 11 File Explorer shows "Documents > Letters"
    // (NAV-024); other folders below the home folder start at Home.
    let standard_at = breadcrumbs.iter().enumerate().rev().find_map(|(index, crumb)| {
        let place = known_folders.iter().find(|place| {
            place
                .known_folder
                .is_some_and(|folder| KnownFolder::QUICK_ACCESS.contains(&folder))
                && !location::same_location(&place.uri, &home)
                && location::same_location(&place.uri, &crumb.uri)
        })?;
        Some((index, place.label.clone()))
    });
    let home_at = breadcrumbs
        .iter()
        .position(|crumb| location::same_location(&crumb.uri, &home))
        .map(|index| (index, locations.title_for(&home)));
    // A drive mounted on this computer, a USB stick most often, and what
    // is inside it start at This PC and the drive, as Windows 11 File
    // Explorer shows "This PC > USB Drive (E:) > Photos": the drive is
    // the closest place, unless a standard folder or Home is inside it.
    let drive_at = breadcrumbs.iter().enumerate().rev().find_map(|(index, crumb)| {
        let drive = drives
            .iter()
            .find(|drive| location::same_location(&drive.root, &crumb.uri))?;
        Some((index, drive.label.clone()))
    });
    let place_at = standard_at.or(home_at);
    let is_drive_closest = drive_at
        .as_ref()
        .is_some_and(|(drive, _)| place_at.as_ref().is_none_or(|(place, _)| drive > place));
    let start =
        if is_drive_closest { drive_at } else { place_at }.filter(|&(index, _)| !full_path && index > 0);
    let mut skipped = start.as_ref().map_or(0, |(index, _)| *index);
    if let Some((index, label)) = start {
        breadcrumbs.drain(..index);
        breadcrumbs[0].label = label;
        if is_drive_closest {
            let this_pc = Page::ThisPc;
            breadcrumbs.insert(0, ox_core::location::Crumb::new(this_pc.title(), this_pc.uri()));
            skipped -= 1;
        }
    }
    breadcrumbs
        .into_iter()
        .enumerate()
        .map(|(index, crumb)| CrumbButton {
            address: locations.display_location(&crumb.uri),
            divider_before: (index > 0)
                .then(|| location::crumb_divider(uri, index + skipped))
                .flatten(),
            crumb,
            refreshes: false,
        })
        .collect()
}

/// The crumb a search of `uri` adds after the folder's, as Windows 11
/// File Explorer shows "Documents › Search Results in Documents";
/// clicking it runs the search again, as Refresh does.
fn search_crumb(locations: &LocationContext, uri: &str) -> CrumbButton {
    CrumbButton {
        crumb: ox_core::location::Crumb::new(step_title(locations, uri, true), uri),
        address: locations.display_location(uri),
        // Past the first crumbs, which a local path draws without one.
        divider_before: location::crumb_divider(uri, 2),
        refreshes: true,
    }
}

/// The glyph of the navigation pane row of the Recycle Bin (the empty
/// bin), Recent files or Recent locations, the places listed like folders
/// that have a row of their own; `None` for any other location.
fn listed_place_glyph(uri: &str) -> Option<Icon> {
    match VirtualPlace::from_uri(uri)? {
        VirtualPlace::RecycleBin => Some(Icon::Delete),
        VirtualPlace::Recent => Some(Icon::History),
        VirtualPlace::RecentLocations => Some(Icon::Clock),
        VirtualPlace::Gallery => Some(Icon::Image),
        VirtualPlace::Home | VirtualPlace::ThisPc | VirtualPlace::Network | VirtualPlace::Settings => None,
    }
}

/// What a tab's icon depends on besides its location: the network
/// locations of the navigation pane, the standard folders of Quick access
/// and the roots of the mounted drives.
pub(in crate::window) type TabPlaces<'a> = (&'a [NetworkLocation], &'a [Place], &'a [String]);

/// Whether `uri` is the root of the file system, which the navigation pane
/// and This PC show as the Local Disk.
fn is_drive_root(uri: &str) -> bool {
    location::same_location(uri, "file:///")
}

/// The standard folder with a navigation pane glyph of its own (Desktop,
/// Downloads, Documents, Pictures, Music, Videos) that `known_folders`,
/// the Quick access rows of the standard folders, place at `uri`.
fn standard_folder_at(uri: &str, known_folders: &[Place]) -> Option<KnownFolder> {
    known_folders
        .iter()
        .filter(|place| location::same_location(&place.uri, uri))
        .find_map(|place| place.known_folder)
        .filter(|folder| KnownFolder::QUICK_ACCESS.contains(folder))
}

/// A tab's icon: the network glyph on Network, the gear on Settings,
/// This PC's own icon on This PC and the Recycle Bin's on the Recycle
/// Bin, as Windows 11 File Explorer's tabs show them, the glyph of their
/// navigation pane row on Recent files and Recent locations, and, as
/// Windows 11 shows them (checked on Windows 11 on 2026-11-14: the
/// Downloads tab shows the green Downloads glyph), a standard folder's
/// navigation pane glyph on a tab of Desktop, Downloads, Documents,
/// Pictures, Music or Videos (of `known_folders`) and Home's on the home
/// folder, which Home opens while Quick access is off. A phone for
/// devices, the colour folder everywhere else, and for a network location
/// (SMB, or a folder under a kernel CIFS/SMB3 mount, NET-006) the location
/// on the network bar as its row of `network` shows it in the sidebar.
/// The root of the file system, the Local Disk, and the root of a mounted
/// drive of `drives` show the drive, as their navigation pane rows do and
/// Windows 11's tab of a drive does.
pub(in crate::window) fn tab_icon(uri: &str, locations: &LocationContext, places: TabPlaces<'_>) -> Art {
    let (network, known_folders, drives) = places;
    match Page::from_uri(uri) {
        Some(page @ (Page::Home | Page::Network | Page::Settings)) => return Art::Glyph(page.icon()),
        Some(Page::ThisPc) => return Art::TintedGlyph(Page::ThisPc.icon(), Tint::ThisPc),
        None => {}
    }
    if VirtualPlace::from_uri(uri) == Some(VirtualPlace::Gallery) {
        // In its navigation pane row's blue (HOME-017).
        return Art::TintedGlyph(Icon::Image, Tint::Home);
    }
    if let Some(glyph) = listed_place_glyph(uri) {
        return Art::Glyph(glyph);
    }
    // Home first: `user-dirs.dirs` may put a standard folder at the home
    // folder (`XDG_DESKTOP_DIR="$HOME"`), whose tab still shows Home.
    if location::same_location(uri, &locations.home_uri()) {
        return Art::Glyph(Page::Home.icon());
    }
    if let Some(folder) = standard_folder_at(uri, known_folders) {
        // On the network, as the navigation pane's row shows it.
        return if locations.is_network_location(uri) {
            Art::for_quick_access(Some(folder), Storage::Network)
        } else {
            Art::for_known_folder(folder)
        };
    }
    if is_device_location(uri) {
        Art::Glyph(Icon::Phone)
    } else if is_drive_root(uri) {
        Art::SystemDrive
    } else if drives.iter().any(|drive| location::same_location(drive, uri)) {
        Art::Glyph(Icon::HardDrive)
    } else if is_archive_location(uri) {
        Art::ZipFolder
    } else if locations.is_network_location(uri) {
        Art::for_smb_location(uri, network)
    } else {
        Art::Folder
    }
}

/// How the strip shows `tab`: its title, its address (with "Network
/// location" for a network location) and its icon, which for a network
/// location comes from `network` and for a standard folder from
/// `known_folders`.
fn tab_view(
    tab: &Tab,
    session: &Session,
    locations: &LocationContext,
    places: TabPlaces<'_>,
    names_query: bool,
    busy: bool,
) -> TabView {
    let uri = tab.uri();
    let is_search = tab.history.current_search().is_some();
    let mut tooltip = locations.display_location(uri);
    if locations.is_network_location(uri) {
        tooltip.push_str(" · ");
        tooltip.push_str(ox_core::i18n::gettext_static("Network location"));
    }
    TabView {
        id: tab.id,
        uri: uri.to_owned(),
        title: tab_title(locations, tab, names_query),
        tooltip,
        icon: if is_search {
            Art::Glyph(Icon::Search)
        } else {
            tab_icon(uri, locations, places)
        },
        active: session.is_active(tab.id),
        previous_version: None,
        busy,
    }
}

/// What the "…" menu keeps of the places the sidebar was last drawn from.
#[derive(Debug, Default)]
pub(super) struct MoreMenuPlaces {
    /// The connected network shares, for Disconnect network drive.
    network_drives: Vec<NetworkDrive>,
}

impl BrowserWindow {
    /// Updates the frame after the active tab moved: the address bar
    /// returns to breadcrumbs.
    pub(super) fn render_navigation(&self) {
        self.keep_quick_preview_in_place();
        self.render_location();
        if let Some(uri) = self.current_uri() {
            let address = self.imp().locations.borrow().display_location(&uri);
            self.address_bar().show_crumbs(&address);
        }
    }

    /// Updates the window title, history buttons, breadcrumbs, tabs,
    /// sidebar highlight and landing page for the active tab's location,
    /// and shows the Settings page while that location is in Settings.
    pub(super) fn render_location(&self) {
        self.settle_settings_location();
        let Some(location) = self.active_location() else {
            return;
        };
        let uri = location.uri.as_str();
        let on_page = Page::from_uri(uri).is_some();
        // Up from a page one of a category's rows opens goes to the
        // category; a category has nothing above it but Settings, which
        // is General.
        let has_parent = match SettingsView::from_uri(uri) {
            Some(view) => view.parent().is_some(),
            None => parent_location(uri).is_some(),
        };
        let title = self.imp().locations.borrow().title_for(uri);
        // No tooltip of the place left stays over the one shown now
        // (VIEW-073).
        self.hide_tooltip();
        self.render_title();
        self.set_action_enabled(WindowAction::Back, location.can_go_back);
        self.set_action_enabled(WindowAction::Forward, location.can_go_forward);
        self.set_action_enabled(WindowAction::Up, has_parent);
        self.show_navigation_tooltips();
        let in_zip = is_archive_location(uri);
        // A ZIP opened like a folder is neither pinned nor searched: its
        // location is the app's own, and search reads real folders.
        self.set_action_enabled(WindowAction::PinFolder, !on_page && !in_zip);
        self.render_address(uri);
        let search = self.search_box();
        // "Search PC" for a computer, whose tab says "\\\\PC"; "Search
        // Settings" on every page of Settings.
        if Page::from_uri(uri) == Some(Page::Settings) {
            search.set_folder_title(Page::Settings.title());
        } else {
            search.set_folder_title(title.trim_start_matches('\\'));
        }
        // Windows 11's Home searches the home folder (HOME-035); the other
        // pages search nothing.
        let searches_home = Page::from_uri(uri) == Some(Page::Home);
        // Settings searches its own settings there (`show_page_for`).
        let on_settings = Page::from_uri(uri) == Some(Page::Settings);
        search.set_enabled((!on_page || searches_home || on_settings) && !in_zip && !is_device_location(uri));
        self.show_extract_button();
        self.update_more_menu();
        let tab = self.imp().session.borrow().active_id();
        self.command_bar().follow_shown_location(tab, uri);
        // This PC sorts and groups its drives by Windows' choices there.
        self.command_bar()
            .show_this_pc_menus(Page::from_uri(uri) == Some(Page::ThisPc));
        self.update_cache_folder_action();
        self.render_tabs();
        self.show_pane_captions();
        self.show_snapshot_banner();
        self.show_network_info_bar();
        self.show_organizer_suggestion();
        self.update_properties_actions();
        self.sidebar().select(uri);
        self.expand_pane_to(uri);
        self.follow_with_folder_tree();
        self.render_landing();
        self.show_page_for(uri);
        self.picker_selection_changed();
    }

    /// Keeps what "…" needs once the sidebar has been drawn: for
    /// Disconnect network drive, the network mounts themselves, one per
    /// mount, so a saved share inside a mount is not listed as a drive of
    /// its own.
    pub(super) fn remember_more_menu_places(&self) {
        let network_drives = crate::places::network_drive_mounts(&self.imp().volumes.borrow())
            .into_iter()
            .map(|mount| NetworkDrive {
                label: mount.label,
                uri: mount.uri,
            })
            .collect();
        self.imp()
            .more_menu_places
            .replace(Some(MoreMenuPlaces { network_drives }));
    }

    /// The connected network shares, one per mount, for the navigation
    /// pane's Disconnect network drive, as "…" lists them.
    pub(super) fn network_drives(&self) -> Vec<NetworkDrive> {
        if self.imp().more_menu_places.borrow().is_none() {
            self.remember_more_menu_places();
        }
        self.imp()
            .more_menu_places
            .borrow()
            .as_ref()
            .map(|sources| sources.network_drives.clone())
            .unwrap_or_default()
    }

    /// Shows in "…" what the location shown allows, as Windows 11's "…"
    /// does: in This PC and Network the network drive commands; in a
    /// folder Undo and Redo while each can run, named for the step, and
    /// Pin to Quick access, pinned or not, as Windows 11's "…"; on search
    /// results in Windows 11's search layout
    /// always Pin to Quick access, which saves the search (SRCH-046), as
    /// Windows 11's "…" pins a search to Quick access. It follows the
    /// location, the search, every change to Quick access or the network
    /// shares, and the undo journal.
    pub(super) fn update_more_menu(&self) {
        let Some(uri) = self.current_uri() else {
            return;
        };
        if self.imp().more_menu_places.borrow().is_none() {
            self.remember_more_menu_places();
        }
        let sources = self.imp().more_menu_places.borrow();
        let Some(sources) = sources.as_ref() else {
            return;
        };
        let page = Page::from_uri(&uri);
        let place = match page {
            Some(Page::ThisPc) => MorePlace::ThisPc,
            Some(Page::Network) => MorePlace::Network,
            _ => MorePlace::Folder,
        };
        // Only This PC asks GIO, which lists every application.
        let system_information =
            place == MorePlace::ThisPc && crate::integration::system_information().is_some();
        // A search always saves (SRCH-046); a page such as Home and the
        // inside of a ZIP cannot be pinned, as Pin's action says.
        let pin = if !self.pins_search() && (page.is_some() || is_archive_location(&uri)) {
            FolderPin::Unpinnable
        } else {
            FolderPin::Unpinned
        };
        let context = self.context();
        let state = MoreMenuState {
            place,
            pin,
            can_undo: context.journal_label(JournalDirection::Undo).is_some(),
            can_redo: context.journal_label(JournalDirection::Redo).is_some(),
            network_drives: sources.network_drives.clone(),
            system_information,
            own_commands: self.own_menu_commands(),
            settings_item: !context.settings_data().preferences.show_settings_button,
            select_matching: context.settings_data().preferences.select_matching_in_more_menu,
            command_palette: context.settings_data().preferences.command_palette,
            bulk_rename: self.offers_bulk_rename()
                && self.folder_pane().model().selection().selection().size() > 1,
            organize: self.organizes_shown_folder(),
            disk_usage: place == MorePlace::Folder && self.offers_disk_usage(&uri),
        };
        self.command_bar().show_more_menu(state);
        // Filter shows on Home's own page, not on a search from it, and
        // Sort is grayed there.
        self.command_bar().show_home_commands(
            page == Some(Page::Home)
                && context.settings_data().preferences.home_quick_access
                && !self.is_searching(),
        );
    }

    /// Titles the window after the active tab's location: its name, or
    /// its full path when the settings ask for it (Dolphin's "Show full
    /// path in title bar", SET-011); a page keeps its title.
    pub(super) fn render_title(&self) {
        // A file dialog keeps the caller's title (INT-032).
        if let Some(title) = self.picker_title() {
            self.set_title(Some(&title));
            return;
        }
        let Some(uri) = self.current_uri() else {
            return;
        };
        let full_path = self.context().settings_data().preferences.full_path_in_title;
        let is_search = self.shows_search_step();
        let names_query = !self.shows_search_filter_bar();
        let locations = self.imp().locations.borrow();
        let place = if is_search {
            let session = self.imp().session.borrow();
            match session.active() {
                Some(tab) => tab_title(&locations, tab, names_query),
                None => step_title(&locations, &uri, true),
            }
        } else if full_path && Page::from_uri(&uri).is_none() {
            locations.display_location(&uri)
        } else {
            locations.title_for(&uri)
        };
        self.set_title(Some(&super::title_bar::window_title(&place)));
    }

    fn active_location(&self) -> Option<ActiveLocation> {
        let session = self.imp().session.borrow();
        let tab = session.active()?;
        Some(ActiveLocation {
            uri: tab.uri().to_owned(),
            can_go_back: tab.history.can_go_back(),
            can_go_forward: tab.history.can_go_forward(),
        })
    }

    /// Shows `uri` in the address bar: its icon, and its crumbs divided as
    /// `renderNavigation` divides them.
    fn render_address(&self, uri: &str) {
        self.render_address_of(uri);
    }

    /// Draws the crumbs and the address of `uri`. The crumb of an opened
    /// archive is its real file name, as its tab and the window's title
    /// name it, so the archive has one name wherever it is shown. Search
    /// results add their own crumb and icon.
    pub(super) fn render_address_of(&self, uri: &str) {
        let full_path = self.shows_full_path();
        let is_search = self.current_uri().as_deref() == Some(uri) && self.shows_search_step();
        let locations = self.imp().locations.borrow();
        let known_folders = self.context().known_folders();
        let drives = DriveCrumb::of_volumes(&self.imp().volumes.borrow());
        let mut crumbs = crumb_buttons(&locations, uri, full_path, &known_folders, &drives);
        if is_search {
            crumbs.push(search_crumb(&locations, uri));
        }
        let address = locations.display_location(uri);
        // The root of the location's chain, as Windows 11 draws it: This
        // PC's monitor, Home's house or Network's glyph, also before search
        // results (ref-29); its Windows icon file when the user chose some
        // (LOOK-030).
        let first_crumb = crumbs.first().map(|crumb| crumb.crumb.uri.as_str());
        // Always Windows' monochrome glyph, from the symbol font when the
        // user chose one, never a color picture of the icon files: Windows
        // 11 draws its address bar's first icon as a glyph (ref-01, ref-24,
        // ref-27).
        let icon = address_root_icon(uri, first_crumb, &locations.home_uri());
        self.address_bar().show_location(&crumbs, &address, icon, None);
    }

    /// Redraws the tab strip.
    pub(super) fn render_tabs(&self) {
        let network = self.network_locations();
        let known_folders = self.context().known_folders();
        // The mounted drives' roots, whose tabs show the drive.
        let drives: Vec<String> = self
            .imp()
            .volumes
            .borrow()
            .iter()
            .filter(|row| row.kind == VolumeKind::Drive && !row.is_network())
            .filter_map(|row| row.uri().map(str::to_owned))
            .collect();
        let names_query = !self.shows_search_filter_bar();
        let searching = self.is_searching() && self.imp().search.borrow().is_running();
        let mut views: Vec<TabView> = {
            let session = self.imp().session.borrow();
            let locations = self.imp().locations.borrow();
            let tab_views = session.tabs().iter().map(|tab| {
                // A search runs in the tab in front (SRCH-048).
                let busy = tab.is_busy() || (searching && session.is_active(tab.id));
                tab_view(
                    tab,
                    &session,
                    &locations,
                    (&network, &known_folders, &drives),
                    names_query,
                    busy,
                )
            });
            tab_views.collect()
        };
        self.mark_snapshot_tabs(&mut views);
        self.tab_strip().set_tabs(&views);
    }

    /// Replaces the breadcrumbs with the editable address (Ctrl+L, Alt+D),
    /// with the whole address selected, on Settings as in a folder.
    /// Pressing either again while editing
    /// keeps editing and selects the whole text, typed or not, as
    /// Explorer's "Alt+D: Select the address bar": editing ends only with
    /// Enter, Esc or the keyboard moving elsewhere, never with these keys,
    /// so the next keys never reach the file list.
    pub(super) fn edit_address(&self) {
        let Some(uri) = self.current_uri() else { return };
        if self.address_bar().is_typing() {
            self.address_bar().select_whole_text();
            return;
        }
        self.forget_address_completions();
        let address = self.imp().locations.borrow().display_location(&uri);
        self.address_bar().edit(&address);
    }

    /// Ends editing with Enter or Escape: back to the breadcrumbs, with
    /// keyboard focus in the folder view.
    pub(super) fn finish_address(&self) {
        self.forget_address_completions();
        // The keyboard leaves the entry before the entry is hidden: hiding a
        // focused widget makes GTK hand the keyboard to whatever control comes
        // next in the focus chain, such as a crumb or the Details pane's close
        // button, and typing then goes nowhere near the folder.
        if self.shows_settings() {
            self.settings_page().take_focus();
        } else {
            self.folder_pane().focus_view();
        }
        if let Some(uri) = self.current_uri() {
            let address = self.imp().locations.borrow().display_location(&uri);
            self.address_bar().show_crumbs(&address);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Windows 11 draws the address bar's first icon (reference shots
    /// ref-01, ref-24 to ref-27 and ref-29): the This PC monitor before a
    /// standard folder, a drive, This PC, the Recycle Bin and search
    /// results; Home's house before Home; Network's glyph before Network
    /// and its servers. Inside the home folder, whose crumbs start at a
    /// Home crumb, the house; Gallery its own glyph; Settings its gear.
    ///
    /// parity: NAV-025
    #[test]
    fn the_address_bars_icon_is_the_root_of_the_locations_chain() {
        let home = "file:///home/demo";
        let downloads = "file:///home/demo/Downloads";
        let documents = "file:///home/demo/Documents";
        let phone = "mtp://%5Busb%3A001%2C010%5D/";
        let this_pc = Page::ThisPc.uri();
        let cases = [
            (downloads, Some(downloads), Icon::Desktop),
            (
                "file:///home/demo/Documents/RefTest",
                Some(documents),
                Icon::Desktop,
            ),
            ("file:///home/demo/Projects", Some(home), Icon::Home),
            (home, Some(home), Icon::Home),
            ("file:///srv/media", Some("file:///"), Icon::Desktop),
            ("file:///", Some("file:///"), Icon::Desktop),
            (this_pc, Some(this_pc), Icon::Desktop),
            (TRASH_URI, Some(TRASH_URI), Icon::Desktop),
            (phone, Some(phone), Icon::Desktop),
            (Page::Home.uri(), Some(Page::Home.uri()), Icon::Home),
            (Page::Network.uri(), Some(Page::Network.uri()), Icon::GlobeDesktop),
            ("smb://nas/media", Some("smb://nas/"), Icon::GlobeDesktop),
            (
                ox_core::location::GALLERY_URI,
                Some(ox_core::location::GALLERY_URI),
                Icon::Image,
            ),
            (Page::Settings.uri(), Some(Page::Settings.uri()), Icon::Settings),
        ];

        for (uri, first, icon) in cases {
            assert_eq!(address_root_icon(uri, first, home), icon, "{uri}");
        }
    }
    use crate::test_support::{studio_nas_mapped_drive, studio_nas_server};
    use ox_core::location::{RECENT_LOCATIONS_URI, RECENT_URI, TRASH_URI};

    /// parity: NAV-024
    #[test]
    fn crumbs_start_at_home_unless_the_full_path_is_asked_for() {
        let locations = crate::locations::location_context("/home/demo".into(), &[]);
        let shown = |uri: &str, full_path: bool| -> Vec<(String, Option<&str>)> {
            let crumbs = crumb_buttons(&locations, uri, full_path, &[], &[]);
            crumbs
                .into_iter()
                .map(|button| (button.crumb.label, button.divider_before))
                .collect()
        };
        let crumb = |label: &str, divider: Option<&'static str>| (label.to_owned(), divider);

        let relative = shown("file:///home/demo/Documents/Letters", false);
        let full = shown("file:///home/demo/Documents/Letters", true);

        let home = crumb("Home", None);
        assert_eq!(
            relative,
            [home, crumb("Documents", Some("/")), crumb("Letters", Some("/"))]
        );
        assert_eq!(full.len(), 5);
        assert_eq!(full[..2], [crumb("/", None), crumb("home", None)]);
        let outside = shown("file:///srv/media", false);
        assert_eq!(
            outside,
            [crumb("/", None), crumb("srv", None), crumb("media", Some("/"))]
        );
    }

    /// Up from the root of a USB stick opens This PC, where its crumbs
    /// start, as in Windows 11 File Explorer; inside it, it opens the
    /// parent folder, and with the full path shown it goes up the path.
    ///
    /// parity: NAV-024, DEV-004
    #[test]
    fn up_from_a_drives_root_opens_this_pc() {
        let up_from = super::super::navigation::up_from;
        let drives = [DriveCrumb {
            root: "file:///media/demo/1A2B-3C4D".to_owned(),
            label: "Holiday stick".to_owned(),
        }];

        assert_eq!(
            up_from("file:///media/demo/1A2B-3C4D", &drives, false).as_deref(),
            Some(ox_core::location::PC_URI)
        );
        assert_eq!(
            up_from("file:///media/demo/1A2B-3C4D/Photos", &drives, false).as_deref(),
            Some("file:///media/demo/1A2B-3C4D")
        );
        assert_eq!(
            up_from("file:///media/demo/1A2B-3C4D", &drives, true).as_deref(),
            Some("file:///media/demo")
        );
        assert_eq!(
            up_from("file:///media/demo", &drives, false).as_deref(),
            Some("file:///media")
        );
    }

    /// A location and the tab and address-bar icons it shows.
    struct IconCase {
        uri: &'static str,
        tab: Art,
        address: Icon,
    }

    /// parity: TAB-010, DEV-004, NAV-025, LOOK-015, LOOK-016
    #[test]
    fn tabs_and_the_address_bar_show_each_locations_own_icon() {
        let cases = [
            IconCase {
                uri: "file:///tmp/work",
                tab: Art::Folder,
                address: Icon::FileFolder,
            },
            IconCase {
                uri: "file:///home/demo/",
                tab: Art::Folder,
                address: Icon::Home,
            },
            IconCase {
                uri: "smb://nas/media",
                tab: Art::SHARE,
                address: Icon::Organization,
            },
            // The root of the file system is the Local Disk of the
            // navigation pane and This PC, whose drive it shows, as
            // Windows 11 File Explorer's tab of a drive does: the system's
            // own drive, which a Windows icon file draws with its logo.
            IconCase {
                uri: "file:///",
                tab: Art::SystemDrive,
                address: Icon::HardDrive,
            },
            IconCase {
                uri: "mtp://%5Busb%3A001%2C010%5D/",
                tab: Art::Glyph(Icon::Phone),
                address: Icon::Phone,
            },
            // This PC, the Recycle Bin and the recent lists show the icon
            // of their navigation pane row, as Windows 11 File Explorer's
            // This PC and Recycle Bin tabs do.
            IconCase {
                uri: Page::ThisPc.uri(),
                tab: Art::TintedGlyph(Icon::Laptop, Tint::ThisPc),
                address: Icon::Laptop,
            },
            IconCase {
                uri: TRASH_URI,
                tab: Art::Glyph(Icon::Delete),
                address: Icon::Delete,
            },
            IconCase {
                uri: RECENT_URI,
                tab: Art::Glyph(Icon::History),
                address: Icon::History,
            },
            IconCase {
                uri: RECENT_LOCATIONS_URI,
                tab: Art::Glyph(Icon::Clock),
                address: Icon::Clock,
            },
            // Gallery shows its navigation pane row's blue photo glyph
            // (HOME-017).
            IconCase {
                uri: ox_core::location::GALLERY_URI,
                tab: Art::TintedGlyph(Icon::Image, Tint::Home),
                address: Icon::Image,
            },
            IconCase {
                uri: Page::Network.uri(),
                tab: Art::Glyph(Icon::Organization),
                address: Icon::Organization,
            },
            // The gear of `icon('settings')` in renderTabs.
            IconCase {
                uri: Page::Settings.uri(),
                tab: Art::Glyph(Icon::Settings),
                address: Icon::Settings,
            },
        ];
        let locations = LocationContext::default();
        for case in cases {
            assert_eq!(
                tab_icon(case.uri, &locations, (&[], &[], &[])),
                case.tab,
                "{}",
                case.uri
            );
            let address = address_icon(case.uri, "file:///home/demo");
            assert_eq!(address, case.address, "{}", case.uri);
        }
    }

    /// The tab of a standard folder shows its navigation pane glyph, on
    /// the network bar when the folder is on the network, and the home
    /// folder's tab shows Home's; Templates and Public, which have no
    /// navigation pane glyph, and a plain folder keep the yellow folder.
    ///
    /// parity: TAB-010
    #[test]
    fn a_standard_folders_tab_shows_its_navigation_pane_glyph() {
        let place = |uri: &str, folder: KnownFolder| Place {
            label: String::new(),
            uri: uri.to_owned(),
            known_folder: Some(folder),
            is_shared: false,
        };
        let known_folders = [
            place("file:///home/demo/Downloads", KnownFolder::Downloads),
            place("file:///mnt/nas/Documents", KnownFolder::Documents),
            place("file:///home/demo/Templates", KnownFolder::Templates),
            place("file:///home/demo/Public", KnownFolder::Public),
        ];
        let locations = LocationContext {
            home: Some("/home/demo".into()),
            network_mounts: vec!["/mnt/nas".into()],
            ..LocationContext::default()
        };
        let tab_on = |uri: &str| tab_icon(uri, &locations, (&[], &known_folders, &[]));
        assert_eq!(
            tab_on("file:///home/demo/Downloads/"),
            Art::for_known_folder(KnownFolder::Downloads)
        );
        assert_eq!(
            tab_on("file:///mnt/nas/Documents"),
            Art::for_quick_access(Some(KnownFolder::Documents), Storage::Network)
        );
        assert_eq!(tab_on("file:///home/demo"), Art::Glyph(Page::Home.icon()));
        assert_eq!(tab_on("file:///home/demo/Templates"), Art::Folder);
        assert_eq!(tab_on("file:///home/demo/Public"), Art::Folder);
        assert_eq!(tab_on("file:///home/demo/Downloads/Old"), Art::Folder);
    }

    /// When `user-dirs.dirs` puts a standard folder at the home folder
    /// (`XDG_DESKTOP_DIR="$HOME"`, as some desktops write it), the home
    /// folder's tab still shows Home's glyph, not that folder's.
    ///
    /// parity: TAB-010
    #[test]
    fn the_home_folders_tab_shows_home_when_a_standard_folder_is_home() {
        let known_folders = [Place {
            label: String::new(),
            uri: "file:///home/demo".to_owned(),
            known_folder: Some(KnownFolder::Desktop),
            is_shared: false,
        }];
        let locations = LocationContext {
            home: Some("/home/demo".into()),
            ..LocationContext::default()
        };
        assert_eq!(
            tab_icon("file:///home/demo/", &locations, (&[], &known_folders, &[])),
            Art::Glyph(Page::Home.icon())
        );
    }

    /// A location and the title and tooltip of its tab.
    struct TabTextCase {
        uri: &'static str,
        title: &'static str,
        tooltip: &'static str,
    }

    /// Tab titles and tooltips as `renderTabs` writes them: the page
    /// names, the folder's decoded name, "Local Disk" for `/`, and "·
    /// Network location" after an SMB address.
    ///
    /// parity: TAB-010
    #[gtk::test]
    fn tabs_are_titled_and_described_as_render_tabs_does() {
        let locations = crate::locations::location_context("/home/demo".into(), &[]);
        let cases = [
            TabTextCase {
                uri: "file:///home/demo",
                title: "Home",
                tooltip: "/home/demo",
            },
            TabTextCase {
                uri: "file:///",
                title: "Local Disk",
                tooltip: "/",
            },
            TabTextCase {
                uri: "file:///srv/Brand%20assets",
                title: "Brand assets",
                tooltip: "/srv/Brand assets",
            },
            TabTextCase {
                uri: "smb://nas/media",
                title: "media",
                tooltip: "\\\\nas\\media · Network location",
            },
            TabTextCase {
                uri: Page::Settings.uri(),
                title: "Settings",
                tooltip: "Settings",
            },
        ];
        for case in cases {
            let mut session = Session::default();
            let id = session.add(case.uri, super::super::session::TabPlacement::Foreground);
            let tab = session.tab(id).expect("the tab was added");
            let view = tab_view(tab, &session, &locations, (&[], &[], &[]), true, false);
            assert_eq!(view.title, case.title, "{}", case.uri);
            assert_eq!(view.tooltip, case.tooltip, "{}", case.uri);
            assert!(view.active);
        }
    }

    /// The owner's icon mapping (2026-09-28) shows a network location the
    /// same way everywhere, so a tab on a server or a mapped drive shows
    /// what its sidebar row shows.
    ///
    /// parity: LOOK-016
    #[test]
    fn a_tab_on_a_server_or_a_mapped_drive_shows_its_sidebar_art() {
        let server = studio_nas_server();
        let mapped_drive = studio_nas_mapped_drive();
        let network = [server.clone(), mapped_drive.clone()];
        let locations = LocationContext::default();
        let tab_on = |uri: &str| tab_icon(uri, &locations, (&network, &[], &[]));
        assert_eq!(tab_on(&server.uri), Art::for_network_row(&server));
        assert_eq!(tab_on(&mapped_drive.uri), Art::for_network_row(&mapped_drive));
        assert_eq!(tab_on("smb://studio-nas/projects/2024"), Art::SHARE);
    }

    /// A tab at or below a kernel CIFS/SMB3 mount point stands on the
    /// network bar like an SMB tab; a folder whose name only starts like
    /// the mount point does not.
    ///
    /// Ported from `v2.0.0:desktop/tests/ui_v06.py::Mounted CIFS paths are recognized`
    ///
    /// parity: NET-006
    #[test]
    fn a_tab_under_a_cifs_mount_is_a_network_location() {
        let locations = LocationContext {
            network_mounts: vec!["/mnt/nas".into()],
            ..LocationContext::default()
        };
        let tab_on = |uri: &str| tab_icon(uri, &locations, (&[], &[], &[]));
        assert_eq!(tab_on("file:///mnt/nas"), Art::SHARE);
        assert_eq!(tab_on("file:///mnt/nas/Projects"), Art::SHARE);
        assert_eq!(tab_on("file:///mnt/nas-other"), Art::Folder);
        assert_eq!(tab_on("file:///home/demo"), Art::Folder);
    }
}
