// SPDX-License-Identifier: AGPL-3.0-only
//! Home laid out as Windows 11 File Explorer's Home (HOME-012 to
//! HOME-016), while Settings > General > Start up > "Open Quick access
//! on Home" is on. It is off by default: Home then opens the home
//! folder, as the Python app's did (NAV-038).
//!
//! Only what Microsoft documents is drawn:
//!
//! - Quick access: the navigation pane's pinned folders, the same list
//!   ("available by default as pinned folders in Quick access in both
//!   File Explorer Home and the left navigation pane",
//!   support.microsoft.com, File Explorer in Windows), as tiles of the
//!   Tiles view, as This PC draws its drives. A tile's menu is Windows
//!   11's (checked on Windows 11 on 2026-11-14): Copy in the strip, then
//!   Open, the new tab and window items, Unpin from Quick access, Compress
//!   to, Copy as path, Properties, Open in Terminal and "Show more
//!   options", behind which the pin's whole menu keeps the app's own items
//!   ([`PlaceMenu::QuickAccessPin`]); a middle-click opens the folder in
//!   a background tab (Windows Insider blog, 2026-08-17).
//! - A switcher between Recent and Favorites ("File Explorer Home with
//!   new tabs for Recent, Favorites, and Shared", Windows Insider blog,
//!   build 22635.3930). Shared lists files shared through a Microsoft
//!   account, so it is left out.
//! - Recent: the desktop's recently used files, as `GVfs` lists them at
//!   `recent:///`, the same source as the navigation pane's Recent files;
//!   a row opens the real file (`EntryMeta::recent_target`) and offers
//!   Open file location (Windows Insider blog, Release Preview
//!   26100.7015).
//! - Favorites: files the user added (pinned files became Favorites,
//!   Windows Insider blog, builds 22557 and 22593), saved in the
//!   settings file as `favorites`.
//! - Sections fold and stay folded ("Home now preserves whether sections
//!   are expanded or collapsed", Windows Insider blog, 2026-08-17), saved
//!   as `homeFolded`.
//!
//! Nothing here sends anything anywhere: Recent shows only what `GVfs`
//! already lists, and Favorites is a list in the settings file.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::entry::{self, Entry};
use ox_core::location::{LocationContext, RECENT_URI};
use ox_core::places::Place;
use ox_core::settings::{Preferences, SettingsError};

use crate::folder_view::shown_name::{shown_name, Extensions};
use crate::i18n::message_id;
use crate::icons::{self, Art, ArtImage, Icon, Storage};
use crate::places::Places;
use crate::settings_store::Change;

use super::context_menu::{MENU_KEY, SHIFT_F10_KEY};
use super::gestures;
#[cfg(test)]
use super::menu_popover::MenuPopover;
use super::menu_popover::{MenuEntry, MenuItem, MenuStyle};
use super::place_menus::{popup_item_place_menu, PlaceMenu};
use super::result_location::LocationTarget;
use super::sidebar::menu::compress_to_item;
use super::widget_tree::{children, remove_children, toggle_class};
use super::window_action::WindowAction;
use super::BrowserWindow;

/// The class the page carries while it shows Home.
const HOME_CLASS: &str = "home-page";
/// The class the page carries once it has been drawn, after which its
/// own classes, not the saved choice, say what is folded.
const DRAWN_CLASS: &str = "home-drawn";
/// The class the page carries while Favorites is the list shown.
const FAVORITES_SHOWN_CLASS: &str = "home-favorites-shown";
/// Pixels of a chevron.
const CHEVRON: i32 = 16;
/// Pixels of a row's icon in the Recent and Favorites lists, as
/// Windows 11's Home draws them.
const ROW_ICON: i32 = 20;
/// Pixels of a Quick access tile's folder, as Windows 11's Home draws it.
const TILE_ICON: i32 = 48;
/// Pixels of the glyph a standard folder shows on its folder.
const TILE_EMBLEM: i32 = 20;
/// A Quick access tile's box, which the hover and the selection fill,
/// edge included, as Windows 11's Home draws it (references ref-39 and
/// ref-40, measured by script): 264 by 58 pixels, 284 apart across and
/// 60 down (ref-38), so 20 pixels between boxes across and 2 down. A
/// row's last tile needs only its box, and five fit beside the Details
/// pane in a 1920-pixel window, as in Windows.
const TILE_CONTENT: (i32, i32) = (264, 58);
/// The tile box's edge (`flowbox.home-tiles > flowboxchild`), drawn only
/// under the pointer and when selected.
const TILE_EDGE: i32 = 2;
/// Pixels from the box's left edge to its folder's box: Windows draws
/// the folder 79 pixels in, and the drawing starts 3 pixels into its box.
const TILE_FOLDER_INSET: i32 = 76;
/// Pixels between two rows of tiles: the row pitch, 60, less the box.
const TILE_ROW_GAP: i32 = 60 - TILE_CONTENT.1;
/// Pixels between a tile's folder box and its text: the name starts 57
/// pixels right of the folder's drawing, as in Windows (ref-38).
const TILE_TEXT_GAP: i32 = 12;
/// Pixels between the location line and the pin, so the pin's glyph is
/// 15 pixels under the location's top as in Windows (ref-38).
const TILE_PIN_GAP: i32 = 2;
/// A tile's height in Compact view, which draws the tiles closer as it
/// does the list's rows: the folder and its three lines still fit, with
/// a few pixels left above and below, so a pin never touches the name of
/// the tile under it.
const COMPACT_TILE_HEIGHT: i32 = 52;
/// Pixels of the pin glyph under a pinned folder's location.
const PIN_GLYPH: i32 = 12;
/// Most tiles a row of Quick access holds; the pane's width decides.
const MOST_TILES_PER_ROW: u32 = 32;
/// The most recent files the list shows.
const MOST_RECENT: usize = 50;
/// What the Recent list reads of each row: an item's own attributes and
/// when it was used.
const RECENT_ATTRIBUTES: &str = concat!("recent::modified,", "standard::name");

/// A section of Home that folds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    /// The pinned folders.
    QuickAccess,
    /// The Recent and Favorites lists.
    Files,
}

impl Section {
    const ALL: [Section; 2] = [Section::QuickAccess, Section::Files];

    /// The key `homeFolded` saves it under.
    const fn key(self) -> &'static str {
        match self {
            Section::QuickAccess => "quickAccess",
            Section::Files => "files",
        }
    }

    /// The class of its fold button.
    const fn fold_class(self) -> &'static str {
        match self {
            Section::QuickAccess => "home-quick-fold",
            Section::Files => "home-files-fold",
        }
    }

    /// The class of what it folds.
    const fn body_class(self) -> &'static str {
        match self {
            Section::QuickAccess => "home-quick-body",
            Section::Files => "home-files-body",
        }
    }

    /// The class the page carries while it is folded.
    const fn folded_class(self) -> &'static str {
        match self {
            Section::QuickAccess => "home-quick-folded",
            Section::Files => "home-files-folded",
        }
    }
}

/// The lists of the switcher, in the order Microsoft names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Recent,
    Favorites,
}

impl Tab {
    const ALL: [Tab; 2] = [Tab::Recent, Tab::Favorites];

    fn title(self) -> &'static str {
        match self {
            Tab::Recent => ox_core::i18n::gettext_static("Recent"),
            Tab::Favorites => ox_core::i18n::gettext_static("Favorites"),
        }
    }

    /// The glyph before the title: a clock for Recent, a star for
    /// Favorites, as on Windows 11's pills.
    const fn icon(self) -> Icon {
        match self {
            Tab::Recent => Icon::History,
            Tab::Favorites => Icon::Star,
        }
    }

    const fn class(self) -> &'static str {
        match self {
            Tab::Recent => "home-tab-recent",
            Tab::Favorites => "home-tab-favorites",
        }
    }

    const fn list_class(self) -> &'static str {
        match self {
            Tab::Recent => "home-recent",
            Tab::Favorites => "home-favorites",
        }
    }

    /// What the list says while it is empty: the app's own words.
    fn empty_text(self) -> &'static str {
        match self {
            Tab::Recent => ox_core::i18n::gettext_static("Files you open recently show here."),
            Tab::Favorites => ox_core::i18n::gettext_static("Files you add to Favorites show here."),
        }
    }
}

/// One tile or row of Home and what it does.
struct Item {
    child: gtk::FlowBoxChild,
    /// Double-click and Enter: an action and its target.
    open: (WindowAction, String),
    /// The right-click menu: a tile's is the pin's place menu, a row's
    /// the file's ([`PlaceMenu::HomeFile`]); both are Windows 11's, with
    /// their icon strip and "Show more options".
    menu: PlaceMenu,
    /// What Alt+Enter shows the Properties of, and Ctrl+Shift+C copies
    /// the path of.
    properties: String,
}

impl Item {
    fn open(&self) {
        let (action, target) = &self.open;
        action.activate_from(&self.child, Some(&target.to_variant()));
    }

    /// Opens the menu at `x`, `y` in the item, hung from the folder pane,
    /// which outlives a redraw of Home; "Show more options" opens the
    /// classic menu in its place, and the item takes the keyboard back
    /// when it closes.
    fn popup_menu(&self, x: f64, y: f64, classic: bool) {
        let window = self.child.root().and_downcast::<BrowserWindow>();
        let style = if classic {
            MenuStyle::Classic
        } else {
            window.map_or(MenuStyle::Compact, |window| window.preferred_menu_style())
        };
        popup_item_place_menu(&self.menu, &self.child, x, y, style);
    }

    /// Whether it is a row of Recent or Favorites, which stands for a file.
    fn is_file_row(&self) -> bool {
        matches!(self.menu, PlaceMenu::HomeFile { .. })
    }

    /// Whether it is a row of Recent, which Windows 11 neither cuts,
    /// renames nor deletes from Home.
    fn is_recent_row(&self) -> bool {
        matches!(self.menu, PlaceMenu::HomeFile { recent: true, .. })
    }
}

/// The menu of a Favorites row for the file at `uri`, in `style`, and its
/// icon strip (HOME-036): Cut, Copy, Rename and Delete in the strip, which
/// act on the file itself as in its folder; then Open, Open file location,
/// Add to or Remove from Favorites, Copy as path and Properties. The
/// classic menu behind "Show more options" lists the same commands, Cut,
/// Copy, Delete and Rename as rows. A Recent row's, when `is_recent`
/// says so, is [`recent_file_menu`]'s, here without what only the window
/// knows ([`BrowserWindow::home_recent_menu`] adds it).
pub(super) fn file_menu(
    uri: &str,
    is_favorite: bool,
    is_recent: bool,
    compress_dialog: bool,
    style: MenuStyle,
) -> (Vec<MenuEntry>, Vec<MenuItem>) {
    // `label` is a message id ([`message_id`]), translated here.
    let target = |label: &str, glyph: Icon, action: WindowAction| -> MenuItem {
        MenuItem::with_text_target(&ox_core::i18n::gettext(label), glyph, action, uri)
    };
    let favorite = if is_favorite {
        target(
            message_id("Remove from Favorites"),
            Icon::StarFilled,
            WindowAction::RemoveFromFavorites,
        )
    } else {
        target(
            message_id("Add to Favorites"),
            Icon::Star,
            WindowAction::AddToFavorites,
        )
    };
    if is_recent {
        let extras = RecentRowExtras {
            compress_dialog,
            ..RecentRowExtras::default()
        };
        return recent_file_menu(uri, is_favorite, extras, style);
    }
    let open = target(message_id("Open"), Icon::Open, WindowAction::OpenItemAt).with_shortcut("Enter");
    let location = target(
        message_id("Open file location"),
        Icon::Folder,
        WindowAction::OpenFileLocationOf,
    );
    let copy_path = copy_path_item(&target);
    let properties =
        target(message_id("Properties"), Icon::Wrench, WindowAction::PropertiesOf).with_shortcut("Alt+Enter");
    let cut = target(message_id("Cut"), Icon::Cut, WindowAction::CutFolder).with_shortcut("Ctrl+X");
    let copy = target(message_id("Copy"), Icon::Copy, WindowAction::CopyFolder).with_shortcut("Ctrl+C");
    let rename = target(message_id("Rename"), Icon::Rename, WindowAction::RenameFolder).with_shortcut("F2");
    let delete =
        target(message_id("Delete"), Icon::Delete, WindowAction::TrashFolder).with_shortcut("Delete");
    match style {
        MenuStyle::Compact => {
            let entries: Vec<MenuEntry> = vec![
                open.into(),
                location.into(),
                favorite.into(),
                copy_path.into(),
                properties.into(),
            ];
            (entries, vec![cut, copy, rename, delete])
        }
        MenuStyle::Classic => {
            let entries: Vec<MenuEntry> = vec![
                open.into(),
                location.into(),
                MenuEntry::Divider,
                favorite.into(),
                MenuEntry::Divider,
                cut.into(),
                copy.into(),
                MenuEntry::Divider,
                delete.into(),
                rename.into(),
                MenuEntry::Divider,
                copy_path.into(),
                properties.into(),
            ];
            (entries, Vec::new())
        }
    }
}

/// What a Recent row's menu offers that the window knows, built as the
/// file list's menu builds it ([`BrowserWindow::recent_row_extras`]):
/// Share in the strip and Share with where the desktop can share, the
/// text editor's "Edit in" for its type, the default application's icon,
/// the compact menu's Open with submenu and the classic menu's Open
/// with…, Send to and Create shortcut. Each acts on the selected row.
#[derive(Default)]
pub(super) struct RecentRowExtras {
    pub(super) share: Option<MenuItem>,
    pub(super) share_with: Option<MenuEntry>,
    pub(super) editors: Vec<MenuEntry>,
    pub(super) default_icon: Option<String>,
    pub(super) open_with: Option<MenuEntry>,
    pub(super) classic_open_with: Vec<MenuEntry>,
    pub(super) send_to: Option<MenuEntry>,
    pub(super) create_shortcut: Option<MenuEntry>,
    /// Compress to opens the Create archive dialog at once, not the submenu.
    pub(super) compress_dialog: bool,
}

/// The kind of file Home's Recent and Favorites list, chosen with the
/// command bar's Filter on Home, as Windows 11's (HOME-038, reference
/// ref-24). Windows names its kinds for Microsoft's applications; these
/// are named for what they are (the owner's decision).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HomeFilter {
    All,
    Documents,
    Spreadsheets,
    Presentations,
    Images,
    Videos,
    Pdf,
}

impl HomeFilter {
    /// Every kind, in the Filter menu's order.
    pub(super) const ALL: [HomeFilter; 7] = [
        HomeFilter::All,
        HomeFilter::Documents,
        HomeFilter::Spreadsheets,
        HomeFilter::Presentations,
        HomeFilter::Images,
        HomeFilter::Videos,
        HomeFilter::Pdf,
    ];

    /// The action target that chooses this kind.
    pub(super) const fn key(self) -> &'static str {
        match self {
            HomeFilter::All => "all",
            HomeFilter::Documents => "documents",
            HomeFilter::Spreadsheets => "spreadsheets",
            HomeFilter::Presentations => "presentations",
            HomeFilter::Images => "images",
            HomeFilter::Videos => "videos",
            HomeFilter::Pdf => "pdf",
        }
    }

    /// The kind an action target names.
    pub(super) fn from_key(key: &str) -> Option<HomeFilter> {
        HomeFilter::ALL.into_iter().find(|filter| filter.key() == key)
    }

    /// Its row in the Filter menu.
    pub(super) fn label(self) -> &'static str {
        use ox_core::i18n::gettext_static;
        match self {
            HomeFilter::All => gettext_static("All File Types"),
            HomeFilter::Documents => gettext_static("Documents"),
            HomeFilter::Spreadsheets => gettext_static("Spreadsheets"),
            HomeFilter::Presentations => gettext_static("Presentations"),
            HomeFilter::Images => gettext_static("Images"),
            HomeFilter::Videos => gettext_static("Videos"),
            HomeFilter::Pdf => gettext_static("PDF"),
        }
    }

    /// The kind the window `page` is in has chosen; every kind before it
    /// is in a window.
    fn of(page: &gtk::Box) -> HomeFilter {
        page.root()
            .and_downcast::<BrowserWindow>()
            .and_then(|window| window.action_state(WindowAction::HomeFilter.name()))
            .and_then(|state| state.str().and_then(HomeFilter::from_key))
            .unwrap_or(HomeFilter::All)
    }

    /// Whether the file named `name` is of this kind: Documents, Spreadsheets,
    /// Presentations and PDF by the name's extension, Images and Videos
    /// by the type the name suggests.
    pub(super) fn lets_through(self, name: &str) -> bool {
        let extension = name
            .rsplit_once('.')
            .filter(|(stem, _)| !stem.is_empty())
            .map(|(_, extension)| extension.to_ascii_lowercase())
            .unwrap_or_default();
        let one_of = |extensions: &[&str]| extensions.contains(&extension.as_str());
        let guessed = || gio::content_type_guess(Some(name), None::<&[u8]>).0;
        let mime = || {
            let guessed = guessed();
            gio::content_type_get_mime_type(&guessed)
                .map_or_else(|| guessed.to_string(), |mime| mime.to_string())
        };
        match self {
            HomeFilter::All => true,
            HomeFilter::Documents => one_of(&["doc", "docx", "odt", "rtf"]),
            HomeFilter::Spreadsheets => one_of(&["xls", "xlsx", "ods", "csv"]),
            HomeFilter::Presentations => one_of(&["ppt", "pptx", "odp"]),
            HomeFilter::Images => !extension.is_empty() && mime().starts_with("image/"),
            HomeFilter::Videos => !extension.is_empty() && mime().starts_with("video/"),
            HomeFilter::Pdf => extension == "pdf",
        }
    }
}

/// A Home file's Copy as path, with the file list's glyph, which a
/// chosen symbol font draws in both menus alike (LOOK-031); `target`
/// makes the menu's items for the file.
fn copy_path_item(target: &impl Fn(&str, Icon, WindowAction) -> MenuItem) -> MenuItem {
    target(
        message_id("Copy as path"),
        Icon::CopyAsPath,
        WindowAction::CopyPathOf,
    )
    .with_shortcut("Ctrl+Shift+C")
}

/// Whether the file named `name` has a type, as Windows judges it for its
/// Open row: an extension after its name.
fn has_type(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(stem, extension)| !stem.is_empty() && !extension.is_empty())
}

/// The menu of a Recent row for the file at `uri`, in `style`, and its
/// icon strip (HOME-036), as Windows 11's Home has it (checked on Windows
/// 11, Home > Recent, 2026-11-24, reference/ref-34 and ref-35).
///
/// Compact: Copy and Share alone in the strip, then Open (Enter, with the
/// default application's icon) and the Open with submenu, or for a file
/// without a type "Open with" (Enter) alone; Share with, Open file
/// location, Remove from list (which takes the file off the desktop's
/// recently used list and leaves it), Add to or Remove from Favorites,
/// Compress to, Copy as path, Properties, then the text editor's "Edit
/// in" after a divider.
///
/// Classic, behind "Show more options": Open in bold, "Edit in", the
/// Favorites row, Remove from list and Open with…; Copy as path, Share
/// and Restore previous versions; Send to; Copy; Create shortcut; Open
/// file location; Properties. Windows' own Edit, Print, Give access to
/// and Defender scan have no counterpart here.
///
/// Neither has Cut, Rename or Delete: Windows offers none on a Recent
/// file.
pub(super) fn recent_file_menu(
    uri: &str,
    is_favorite: bool,
    extras: RecentRowExtras,
    style: MenuStyle,
) -> (Vec<MenuEntry>, Vec<MenuItem>) {
    // `label` is a message id ([`message_id`]), translated here.
    let target = |label: &str, glyph: Icon, action: WindowAction| -> MenuItem {
        MenuItem::with_text_target(&ox_core::i18n::gettext(label), glyph, action, uri)
    };
    let favorite = if is_favorite {
        target(
            message_id("Remove from Favorites"),
            Icon::StarFilled,
            WindowAction::RemoveFromFavorites,
        )
    } else {
        target(
            message_id("Add to Favorites"),
            Icon::Star,
            WindowAction::AddToFavorites,
        )
    };
    let typed = has_type(&favorite_name(uri));
    let open = if typed {
        target(message_id("Open"), Icon::Open, WindowAction::OpenItemAt)
    } else {
        target(message_id("Open with"), Icon::Open, WindowAction::OpenItemAt)
    }
    .with_shortcut("Enter");
    let location = target(
        message_id("Open file location"),
        Icon::Folder,
        WindowAction::OpenFileLocationOf,
    );
    let remove = target(
        message_id("Remove from list"),
        Icon::Dismiss,
        WindowAction::RemoveFromRecent,
    );
    let copy_path = copy_path_item(&target);
    let properties =
        target(message_id("Properties"), Icon::Wrench, WindowAction::PropertiesOf).with_shortcut("Alt+Enter");
    let copy = target(message_id("Copy"), Icon::Copy, WindowAction::CopyFolder).with_shortcut("Ctrl+C");
    match style {
        MenuStyle::Compact => {
            let mut strip = vec![copy];
            strip.extend(extras.share);
            let mut entries: Vec<MenuEntry> =
                vec![open.with_application_icon(extras.default_icon.as_deref()).into()];
            if typed {
                entries.extend(extras.open_with);
            }
            entries.extend(extras.share_with);
            entries.extend([
                location.into(),
                remove.into(),
                favorite.into(),
                compress_to_item(uri, extras.compress_dialog).into(),
                copy_path.into(),
                properties.into(),
            ]);
            if !extras.editors.is_empty() {
                entries.push(MenuEntry::Divider);
                entries.extend(extras.editors);
            }
            (entries, strip)
        }
        MenuStyle::Classic => {
            // Windows' default command stands in bold.
            let open = MenuItem {
                emphasised: true,
                ..open
            };
            let mut entries: Vec<MenuEntry> = vec![open.into()];
            entries.extend(extras.editors);
            entries.extend([favorite.into(), remove.into()]);
            if typed {
                entries.extend(extras.classic_open_with);
            }
            entries.extend([MenuEntry::Divider, copy_path.into()]);
            entries.extend(extras.share.map(MenuEntry::from));
            entries.push(
                target(
                    message_id("Restore previous versions"),
                    Icon::History,
                    WindowAction::PreviousVersionsOf,
                )
                .into(),
            );
            if let Some(send_to) = extras.send_to {
                entries.extend([MenuEntry::Divider, send_to]);
            }
            entries.extend([MenuEntry::Divider, copy.into()]);
            if let Some(create_shortcut) = extras.create_shortcut {
                entries.extend([MenuEntry::Divider, create_shortcut]);
            }
            entries.extend([
                MenuEntry::Divider,
                location.into(),
                MenuEntry::Divider,
                properties.into(),
            ]);
            (entries, Vec::new())
        }
    }
}

fn label(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes([class])
        .build()
}

/// Where a Quick access folder is, for its tile's second line: "Home"
/// for a folder in the home folder, else the name of the folder it is
/// in. Windows shows its cloud status there, which has no meaning here.
fn folder_location(uri: &str, locations: &LocationContext) -> String {
    match ox_core::location::parent_location(uri) {
        Some(parent) => locations.title_for(&parent),
        None => String::new(),
    }
}

/// A Quick access tile as Windows 11's Home draws it: a 48-pixel folder
/// (a standard folder's glyph on it), then three lines: the name, where
/// the folder is, and the pin glyph; 60 pixels high, 48 in Compact view.
fn folder_tile(place: &Place, locations: &LocationContext, compact: bool) -> Item {
    let art = if place.is_shared {
        ArtImage::new(
            Art::for_quick_access(place.known_folder, Storage::Network),
            TILE_ICON,
        )
    } else {
        // A standard folder is its own tile when Windows icon files draw
        // it (LOOK-030); its glyph then steps aside.
        let art = place.known_folder.map_or(Art::Folder, Art::StandardFolder);
        ArtImage::new(art, TILE_ICON)
    };
    let icon = gtk::Overlay::builder()
        .child(&art)
        .valign(gtk::Align::Center)
        .build();
    if let Some(folder) = place.known_folder.filter(|_| !place.is_shared) {
        let emblem = ArtImage::new(Art::for_known_folder(folder), TILE_EMBLEM);
        emblem.set_halign(gtk::Align::Center);
        emblem.set_valign(gtk::Align::End);
        emblem.set_margin_bottom(6);
        emblem.add_css_class("home-emblem");
        art.connect_drawn(glib::clone!(
            #[weak]
            emblem,
            move |art| emblem.set_visible(!art.shows_user_icon())
        ));
        icon.add_overlay(&emblem);
    }
    let lines = gtk::Box::new(gtk::Orientation::Vertical, 1);
    lines.set_valign(gtk::Align::Center);
    lines.set_hexpand(true);
    lines.append(&label(&place.label, "tile-name"));
    lines.append(&label(
        &folder_location(&place.uri, locations),
        "home-tile-location",
    ));
    let pin = icons::image(Icon::PinFilled, PIN_GLYPH);
    pin.set_halign(gtk::Align::Start);
    pin.add_css_class("home-pin");
    pin.set_margin_top(TILE_PIN_GAP);
    pin.update_property(&[gtk::accessible::Property::Label(ox_core::i18n::gettext_static(
        "Pinned",
    ))]);
    lines.append(&pin);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, TILE_TEXT_GAP);
    content.set_margin_start(TILE_FOLDER_INSET - TILE_EDGE);
    content.append(&icon);
    content.append(&lines);
    let height = if compact {
        COMPACT_TILE_HEIGHT
    } else {
        TILE_CONTENT.1
    };
    content.set_size_request(
        TILE_CONTENT.0 - TILE_FOLDER_INSET - TILE_EDGE,
        height - 2 * TILE_EDGE,
    );
    let child = gtk::FlowBoxChild::builder()
        .child(&content)
        .name(&place.uri)
        .build();
    child.update_property(&[gtk::accessible::Property::Label(&place.label)]);
    gestures::open_folder_on_middle_click(&child, &place.uri);
    Item {
        child,
        open: (WindowAction::GoTo, place.uri.clone()),
        menu: PlaceMenu::QuickAccessPin {
            uri: place.uri.clone(),
            editable: place.known_folder.is_none(),
        },
        properties: place.uri.clone(),
    }
}

/// A file's File location, as Windows 11's Home lists it: the folder it
/// is in, from the home folder down with "/" between folders, "Home" for
/// the home folder itself, and the whole path of a folder elsewhere.
pub(super) fn file_location(uri: &str, home: &std::path::Path) -> String {
    let file = gio::File::for_uri(uri);
    let Some(parent) = file.parent() else {
        return String::new();
    };
    if let Some(path) = parent.path() {
        if path == home {
            return ox_core::i18n::gettext("Home");
        }
        if let Ok(inside) = path.strip_prefix(home) {
            return inside.to_string_lossy().into_owned();
        }
        return path.to_string_lossy().into_owned();
    }
    parent.parse_name().to_string()
}

/// The widths of the list's columns, as Windows 11's Home starts them:
/// Name 484 pixels from its text to Date accessed, Date accessed 298 to
/// File location, File location 300. They are not stretched to the
/// window's edge; a narrow window narrows Name first.
const NAME_WIDTH: i32 = 484;
const DATE_WIDTH: i32 = 298;
const LOCATION_WIDTH: i32 = 300;
/// Home's spacing, measured on Windows 11's Home: its chevrons about 30
/// pixels in from the pane's edge, the first tile's name about 37
/// pixels under the heading's middle, 45 pixels from the last tiles to
/// the pills, 51 from the pills' middle to the column headers', and the
/// first row right under the headers, one row (36 pixels) from theirs.
const SECTION_INDENT: i32 = 14;
/// Quick access's tiles stand further in than the heading: their boxes
/// start 8 pixels in, so their folders are about 92 pixels from the
/// pane's edge, as in Windows 11 (the page's 8 pixels, these 8 and
/// [`TILE_FOLDER_INSET`]).
const TILES_INDENT: i32 = 8;
/// Where "Folders you pin to Quick access show here." starts in Quick
/// access's body: 84 pixels from the pane's edge, as before the tiles'
/// boxes reached left of their folders.
const TILES_EMPTY_INDENT: i32 = 68;
const LIST_INDENT: i32 = 48;
/// Measured on Windows 11's Home with Quick access unfolded (ref-38): the
/// first tile's name 38 pixels under the heading's text, and the pills'
/// middle 33 pixels under the last tile's box.
const TILES_BELOW_HEADING: i32 = 7;
const PILLS_BELOW_TILES: i32 = 21;
const HEADER_BELOW_PILLS: i32 = 19;
/// The narrowest Name gets in a narrow window, and the narrowest Date
/// accessed and File location.
const NARROWEST_NAME: i32 = 140;
const NARROWEST_DETAIL: i32 = 90;
/// The page's own padding across (`.landing .page.home-page`).
const PAGE_PADDING: i32 = 20;

/// Runs `apply` with the width of the pane Home is scrolled in (what is
/// on screen, which a wide page does not widen) once `widget` is shown,
/// and again whenever that width changes, as the pane's horizontal
/// adjustment says. Nothing runs between changes, so an idle window
/// draws nothing.
fn follow_visible_width(widget: &impl IsA<gtk::Widget>, apply: Rc<dyn Fn(i32)>) {
    let watched: Rc<std::cell::RefCell<Option<(gtk::Adjustment, glib::SignalHandlerId)>>> = Rc::default();
    let on_map = watched.clone();
    widget.connect_map(move |widget| {
        let Some(scroller) = widget
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
        else {
            return;
        };
        let adjustment = scroller.hadjustment();
        // Changes asked for while the pane is laid out wait until it is.
        let later = apply.clone();
        let id = adjustment.connect_page_size_notify(move |adjustment| {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a pane is a few thousand pixels wide"
            )]
            let width = adjustment.page_size().round() as i32;
            let later = later.clone();
            glib::idle_add_local_once(move || later(width));
        });
        if let Some((earlier, earlier_id)) = on_map.replace(Some((adjustment, id))) {
            earlier.disconnect(earlier_id);
        }
        let first = apply.clone();
        let scroller = scroller.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(width) = scroller
                .upgrade()
                .map(|scroller| scroller.width())
                .filter(|width| *width > 0)
            {
                first(width);
            }
        });
    });
    widget.connect_unmap(move |_| {
        if let Some((adjustment, id)) = watched.take() {
            adjustment.disconnect(id);
        }
    });
}

/// Name, Date accessed and File location's widths in `room` pixels:
/// Windows' 484, 298 and 300 while they fit; then Name narrows, down to
/// 140; then the other two share what is left, down to 90 each.
fn column_widths(room: i32) -> (i32, i32, i32) {
    let details = DATE_WIDTH + LOCATION_WIDTH;
    if room >= NAME_WIDTH + details {
        return (NAME_WIDTH, DATE_WIDTH, LOCATION_WIDTH);
    }
    if room - details >= NARROWEST_NAME {
        return (room - details, DATE_WIDTH, LOCATION_WIDTH);
    }
    let left = (room - NARROWEST_NAME).max(2 * NARROWEST_DETAIL);
    let date = (left * DATE_WIDTH / details).max(NARROWEST_DETAIL);
    (NARROWEST_NAME, date, (left - date).max(NARROWEST_DETAIL))
}
/// Pixels from one row of the list to the next, as Windows 11's Home
/// spaces them, and in Compact view.
const ROW_PITCH: i32 = 36;
const COMPACT_ROW_PITCH: i32 = 26;
/// Pixels from a row's left edge to its icon, and from the icon to the
/// name: Windows puts names about 90 pixels in from the pane's edge.
const ROW_INDENT: i32 = 34;
const ICON_GAP: i32 = 14;
/// Pixels between the end of a cut text and the next column, as Windows
/// 11 leaves them.
const COLUMN_GAP: i32 = 12;

/// The columns of the Recent and Favorites list: every row's cells and
/// the header's share their widths, which the header sets.
#[derive(Clone)]
struct Columns {
    name: gtk::SizeGroup,
    date: gtk::SizeGroup,
    location: gtk::SizeGroup,
    home: std::path::PathBuf,
    pitch: i32,
    /// Whether names show the extensions of known types, as the file
    /// list shows them (VIEW-069).
    extensions: Extensions,
}

impl Columns {
    /// Columns for the rows of `page`, named as its window names files.
    fn for_page(page: &gtk::Box) -> Self {
        let extensions = page
            .root()
            .and_downcast::<BrowserWindow>()
            .map_or_else(Extensions::default, |window| window.file_name_extensions());
        Self::new(glib::home_dir(), is_compact(page), extensions)
    }

    /// Columns for rows `pitch` pixels apart.
    fn new(home: std::path::PathBuf, compact: bool, extensions: Extensions) -> Self {
        Self {
            name: gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal),
            date: gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal),
            location: gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal),
            home,
            pitch: if compact { COMPACT_ROW_PITCH } else { ROW_PITCH },
            extensions,
        }
    }

    /// A row's or the header's cells, put in their column groups.
    fn cells(&self, name: &impl IsA<gtk::Widget>, date: &gtk::Label, location: &gtk::Label) {
        name.set_hexpand(false);
        for cell in [date, location] {
            cell.set_hexpand(false);
        }
        self.name.add_widget(name);
        self.date.add_widget(date);
        self.location.add_widget(location);
    }

    /// The header: Name, Date accessed, File location, at Windows'
    /// widths, Name narrowed while the list is too narrow for them.
    fn header(&self) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        row.add_css_class("home-list-header");
        row.set_halign(gtk::Align::Start);
        // As tall as a row, and right above the first: no empty band
        // between the titles and the rows, in the Compact view too.
        row.set_size_request(-1, self.pitch);
        row.set_margin_top(HEADER_BELOW_PILLS);
        // Name stands over the rows' icons, as in Windows 11; the rows'
        // indent is a spacer, as a size group counts a cell's margins.
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_size_request(ROW_INDENT, -1);
        row.append(&spacer);
        let name = label(ox_core::i18n::gettext_static("Name"), "home-column");
        name.set_size_request(NAME_WIDTH, -1);
        let date = label(ox_core::i18n::gettext_static("Date accessed"), "home-column");
        date.set_size_request(DATE_WIDTH, -1);
        let location = label(ox_core::i18n::gettext_static("File location"), "home-column");
        location.set_size_request(LOCATION_WIDTH, -1);
        self.cells(&name, &date, &location);
        row.append(&name);
        row.append(&date);
        row.append(&location);
        let cells = [name.downgrade(), date.downgrade(), location.downgrade()];
        follow_visible_width(
            &row,
            Rc::new(move |room| {
                let room = room - LIST_INDENT - ROW_INDENT - PAGE_PADDING;
                let (name_width, date_width, location_width) = column_widths(room);
                for (cell, width) in cells.iter().zip([name_width, date_width, location_width]) {
                    if let Some(cell) = cell.upgrade() {
                        if cell.width_request() != width {
                            cell.set_size_request(width, -1);
                        }
                    }
                }
            }),
        );
        row
    }
}

/// A row of the Recent list, when `recent` says so, or of Favorites, for
/// the file named `name` at `uri`, last used at `accessed`: its icon and
/// name, Date accessed and File location, as Windows 11's Home lists
/// them.
fn file_row(
    name: &str,
    uri: &str,
    accessed: Option<u64>,
    (favorites, recent): (&[String], bool),
    columns: &Columns,
) -> Item {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.add_css_class("home-row");
    row.set_halign(gtk::Align::Start);
    row.set_size_request(-1, columns.pitch);
    let icon = ArtImage::new(Art::for_file_name(name), ROW_ICON);
    icon.set_margin_end(ICON_GAP);
    icon.set_valign(gtk::Align::Center);
    // Named as the file list names it: without a known type's extension
    // while extensions are hidden.
    let shown = shown_name(name, false, columns.extensions);
    let name_text = label(shown, "home-row-name");
    // The icon and the name share the Name column, as in Windows 11.
    let name_cell = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    name_cell.append(&icon);
    name_cell.append(&name_text);
    let date = label(
        &ox_core::format::date_short_time_text(accessed),
        "home-row-detail",
    );
    let location = label(&file_location(uri, &columns.home), "home-row-detail");
    columns.cells(&name_cell, &date, &location);
    name_text.set_valign(gtk::Align::Center);
    for cell in [&date, &location] {
        cell.set_valign(gtk::Align::Center);
    }
    // Each text is cut with "..." at its column's edge, a gap before the
    // next column, as Windows 11 cuts them. The columns share their widths
    // through size groups, which give every cell the widest natural width
    // among them, so a long name's full width would widen its column past
    // the header's and run up to the next.
    for text in [&name_text, &date, &location] {
        text.set_max_width_chars(1);
        text.set_margin_end(COLUMN_GAP);
    }
    // The name fills the Name column, whose width the header sets.
    name_text.set_hexpand(true);
    // The whole name on hover, as Windows shows it.
    name_text.set_tooltip_text(Some(shown));
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_size_request(ROW_INDENT, -1);
    row.append(&spacer);
    row.append(&name_cell);
    row.append(&date);
    row.append(&location);
    let child = gtk::FlowBoxChild::builder().child(&row).name(uri).build();
    child.update_property(&[gtk::accessible::Property::Label(shown)]);
    // Compared by the canonical form Favorites keeps (HOME-014).
    let is_favorite = ox_core::settings::favorite_key(uri).is_some_and(|key| favorites.contains(&key));
    Item {
        child,
        open: (WindowAction::OpenItemAt, uri.to_owned()),
        menu: PlaceMenu::HomeFile {
            uri: uri.to_owned(),
            favorite: is_favorite,
            recent,
        },
        properties: uri.to_owned(),
    }
}

/// The name a favorite shows: its file's name, read from its location
/// alone, so drawing Home reads no drive or share.
fn favorite_name(uri: &str) -> String {
    let file = gio::File::for_uri(uri);
    file.basename().map_or_else(
        || file.parse_name().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// A chevron, pointing right while folded and down while open.
fn chevron(folded: bool) -> Icon {
    if folded {
        Icon::ChevronRight16
    } else {
        Icon::ChevronDown16
    }
}

/// The fold button of `section`, drawn in `page`.
fn fold_button(page: &gtk::Box, section: Section) -> Option<gtk::Button> {
    descendants_with_class(page, section.fold_class())
        .into_iter()
        .next()
        .and_downcast()
}

/// What `section` folds, drawn in `page`.
fn section_body(page: &gtk::Box, section: Section) -> Option<gtk::Widget> {
    children(page).find(|child| child.has_css_class(section.body_class()))
}

/// The widgets under `root` carrying `class`, in order.
fn descendants_with_class(root: &impl IsA<gtk::Widget>, class: &str) -> Vec<gtk::Widget> {
    let mut found = Vec::new();
    let mut stack: Vec<gtk::Widget> = children(root.upcast_ref()).collect();
    stack.reverse();
    while let Some(widget) = stack.pop() {
        if widget.has_css_class(class) {
            found.push(widget.clone());
        }
        let mut below: Vec<gtk::Widget> = children(&widget).collect();
        below.reverse();
        stack.extend(below);
    }
    found
}

/// Folds or unfolds `section` of `page`, and saves the choice when `save`
/// says so.
fn set_folded(page: &gtk::Box, section: Section, folded: bool, save: bool) {
    toggle_class(page, section.folded_class(), folded);
    if let Some(body) = section_body(page, section) {
        body.set_visible(!folded);
    }
    if let Some(button) = fold_button(page, section) {
        if let Some(image) = descendants_of_type::<gtk::Image>(&button).into_iter().next() {
            icons::set_icon(&image, chevron(folded), CHEVRON);
        }
        button.update_state(&[gtk::accessible::State::Expanded(Some(!folded))]);
    }
    if save {
        if let Some(window) = page.root().and_downcast::<BrowserWindow>() {
            window.save_home_folded(section, folded);
        }
    }
}

/// The widgets of type `T` under `root`, in order.
fn descendants_of_type<T: IsA<gtk::Widget>>(root: &impl IsA<gtk::Widget>) -> Vec<T> {
    let mut found = Vec::new();
    let mut stack: Vec<gtk::Widget> = vec![root.clone().upcast()];
    while let Some(widget) = stack.pop() {
        if let Ok(typed) = widget.clone().downcast::<T>() {
            found.push(typed);
        }
        let mut below: Vec<gtk::Widget> = children(&widget).collect();
        below.reverse();
        stack.extend(below);
    }
    found
}

/// Whether `section` of `page` is folded.
fn is_section_folded(page: &gtk::Box, section: Section) -> bool {
    page.has_css_class(section.folded_class())
}

/// Gives `fold` its keys: Left folds, Right unfolds, as a group header
/// does in Explorer; Up and Down move between the sections.
fn connect_fold_keys(fold: &gtk::Button, page: &gtk::Box, section: Section) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        page,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, modifiers| {
            if !modifiers.is_empty() {
                return glib::Propagation::Proceed;
            }
            let folded = is_section_folded(&page, section);
            show_focus(&page);
            match key {
                gtk::gdk::Key::Left if !folded => set_folded(&page, section, true, true),
                gtk::gdk::Key::Right if folded => set_folded(&page, section, false, true),
                gtk::gdk::Key::Left | gtk::gdk::Key::Right => {}
                gtk::gdk::Key::Down => focus_below(&page, section),
                gtk::gdk::Key::Up => focus_above(&page, section),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }
    ));
    fold.add_controller(keys);
}

/// Shows where the keyboard is, as GTK does once a key moves it: these
/// keys are handled here, before the window sees them.
fn show_focus(page: &gtk::Box) {
    if let Some(window) = page.root().and_downcast::<gtk::Window>() {
        window.set_focus_visible(true);
    }
}

/// The item box `section` shows now, if it shows one.
fn shown_items(page: &gtk::Box, section: Section) -> Option<gtk::FlowBox> {
    if is_section_folded(page, section) {
        return None;
    }
    let body = section_body(page, section)?;
    descendants_of_type::<gtk::FlowBox>(&body)
        .into_iter()
        .find(|flow| flow.is_drawable() || flow.parent().is_some_and(|list| list.is_visible()))
}

/// The shown tab of the switcher.
fn shown_tab(page: &gtk::Box) -> Tab {
    if page.has_css_class(FAVORITES_SHOWN_CLASS) {
        Tab::Favorites
    } else {
        Tab::Recent
    }
}

/// The button of `tab`.
fn tab_button(page: &gtk::Box, tab: Tab) -> Option<gtk::ToggleButton> {
    descendants_with_class(page, tab.class())
        .into_iter()
        .next()
        .and_downcast()
}

/// Gives `child` the keyboard and selects it, as the arrows do.
fn focus_item(child: &gtk::FlowBoxChild) {
    child.child_focus(gtk::DirectionType::TabForward);
}

/// The first or last item of `flow`.
fn end_item(flow: &gtk::FlowBox, last: bool) -> Option<gtk::FlowBoxChild> {
    let count = children(flow).count();
    let index = if last { count.checked_sub(1)? } else { 0 };
    flow.child_at_index(i32::try_from(index).ok()?)
}

/// Down from `section`'s heading: its first item, or the next heading.
fn focus_below(page: &gtk::Box, section: Section) {
    if let Some(first) = shown_items(page, section).and_then(|flow| end_item(&flow, false)) {
        focus_item(&first);
    } else if section == Section::QuickAccess {
        focus_switcher(page);
    }
}

/// Up from `section`'s heading: the last item of the section above, or
/// its heading.
fn focus_above(page: &gtk::Box, section: Section) {
    if section == Section::QuickAccess {
        return;
    }
    match shown_items(page, Section::QuickAccess).and_then(|flow| end_item(&flow, true)) {
        Some(last) => focus_item(&last),
        None => {
            if let Some(fold) = fold_button(page, Section::QuickAccess) {
                fold.grab_focus();
            }
        }
    }
}

/// Gives the keyboard to the switcher's shown tab.
fn focus_switcher(page: &gtk::Box) {
    if let Some(button) = tab_button(page, shown_tab(page)) {
        button.grab_focus();
    }
}

/// Shows `tab`'s list.
fn show_tab(page: &gtk::Box, tab: Tab) {
    toggle_class(page, FAVORITES_SHOWN_CLASS, tab == Tab::Favorites);
    for each in Tab::ALL {
        if let Some(list) = descendants_with_class(page, each.list_class()).into_iter().next() {
            list.set_visible(each == tab);
        }
        if let Some(button) = tab_button(page, each) {
            if button.is_active() != (each == tab) {
                button.set_active(each == tab);
            }
        }
    }
    recount(page);
}

/// Left and Right move between the tabs and show the one reached, as a
/// tab list does; Up and Down leave the switcher.
fn connect_tab_keys(button: &gtk::ToggleButton, page: &gtk::Box, tab: Tab) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        page,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, modifiers| {
            if !modifiers.is_empty() {
                return glib::Propagation::Proceed;
            }
            show_focus(&page);
            let other = match tab {
                Tab::Recent => Tab::Favorites,
                Tab::Favorites => Tab::Recent,
            };
            match key {
                gtk::gdk::Key::Left if tab == Tab::Favorites => {
                    show_tab(&page, other);
                    focus_switcher(&page);
                }
                gtk::gdk::Key::Right if tab == Tab::Recent => {
                    show_tab(&page, other);
                    focus_switcher(&page);
                }
                gtk::gdk::Key::Left | gtk::gdk::Key::Right => {}
                gtk::gdk::Key::Down => focus_below(&page, Section::Files),
                gtk::gdk::Key::Up => focus_above(&page, Section::Files),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }
    ));
    button.add_controller(keys);
}

/// Up from the first row of `flow` reaches its section's heading, and
/// Down from Quick access's last row the switcher, as in Explorer.
fn connect_edge_keys(flow: &gtk::FlowBox, page: &gtk::Box, section: Section) {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        flow,
        #[weak]
        page,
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
            let (Some(focused), Some(end)) = (flow.focus_child(), end_item(&flow, !up)) else {
                return glib::Propagation::Proceed;
            };
            let row_of = |item: &gtk::Widget| item.compute_bounds(&flow).map(|bounds| bounds.y());
            if row_of(&focused) != row_of(end.upcast_ref()) {
                return glib::Propagation::Proceed;
            }
            match (up, section) {
                (true, Section::QuickAccess) => {
                    if let Some(fold) = fold_button(&page, section) {
                        fold.grab_focus();
                    }
                }
                (true, Section::Files) | (false, Section::QuickAccess) => focus_switcher(&page),
                (false, Section::Files) => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }
    ));
    flow.add_controller(keys);
}

/// The item `child` is, among `items`.
fn item_of<'a>(items: &'a [Item], child: &gtk::FlowBoxChild) -> Option<&'a Item> {
    items.iter().find(|item| item.child == *child)
}

/// The selected item of `flow`, among `items`.
fn selected_item<'a>(flow: &gtk::FlowBox, items: &'a [Item]) -> Option<&'a Item> {
    let child = flow.selected_children().into_iter().next()?;
    item_of(items, &child)
}

/// The Menu key and Shift+F10 open the selected item's menu under it;
/// Alt+Enter opens its Properties.
fn connect_item_keys(flow: &gtk::FlowBox, items: &Rc<Vec<Item>>) {
    let shortcuts = gtk::ShortcutController::new();
    for (key, shift_f10) in [(MENU_KEY, false), (SHIFT_F10_KEY, true)] {
        let menu = gtk::CallbackAction::new(glib::clone!(
            #[strong]
            items,
            move |flow, _| {
                let Some(item) = flow
                    .downcast_ref::<gtk::FlowBox>()
                    .and_then(|flow| selected_item(flow, &items))
                else {
                    return glib::Propagation::Proceed;
                };
                // Shift+F10 opens the file list's menu, the classic one
                // only with the Settings choice "Shift+F10 opens the
                // classic menu", as on This PC.
                let classic = shift_f10
                    && flow
                        .root()
                        .and_downcast::<BrowserWindow>()
                        .is_some_and(|window| window.shift_f10_menu_style() == MenuStyle::Classic);
                let width = f64::from(item.child.width());
                let height = f64::from(item.child.height());
                item.popup_menu(width / 2.0, height / 2.0, classic);
                glib::Propagation::Stop
            }
        ));
        let trigger = gtk::ShortcutTrigger::parse_string(key);
        shortcuts.add_shortcut(gtk::Shortcut::new(trigger, Some(menu)));
    }
    // Held weakly: the registry keeps this action while the view lives,
    // and the Menu key's own actions keep `items` as long as the view.
    let properties = gtk::CallbackAction::new(glib::clone!(
        #[weak]
        items,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |flow, _| {
            let Some(item) = flow
                .downcast_ref::<gtk::FlowBox>()
                .and_then(|flow| selected_item(flow, &items))
            else {
                return glib::Propagation::Proceed;
            };
            WindowAction::PropertiesOf.activate_from(&item.child, Some(&item.properties.to_variant()));
            glib::Propagation::Stop
        }
    ));
    // Alt+Enter, or the keys the user gave Properties.
    let keys = || super::shortcut_registry::command_keys("win.properties", &["<Alt>Return", "<Alt>KP_Enter"]);
    super::shortcut_registry::add_live_shortcuts(&shortcuts, keys, &properties);
    // Ctrl+Shift+C copies the item's path, as its menu's Copy as path
    // says, as in Windows 11's Home.
    // Held weakly: the registry keeps this action while the view lives,
    // and the Menu key's own actions keep `items` as long as the view.
    let copy_path = gtk::CallbackAction::new(glib::clone!(
        #[weak]
        items,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |flow, _| {
            let Some(item) = flow
                .downcast_ref::<gtk::FlowBox>()
                .and_then(|flow| selected_item(flow, &items))
            else {
                return glib::Propagation::Proceed;
            };
            WindowAction::CopyPathOf.activate_from(&item.child, Some(&item.properties.to_variant()));
            glib::Propagation::Stop
        }
    ));
    let keys = || super::shortcut_registry::command_keys("win.copy-path", &["<Control><Shift>c"]);
    super::shortcut_registry::add_live_shortcuts(&shortcuts, keys, &copy_path);
    // Ctrl+C copies a Quick access tile's folder, as its menu's Copy
    // says, and a row's file; a share's root has no Copy, and is left to
    // the window.
    add_item_shortcut(
        &shortcuts,
        items,
        ("win.copy", &["<Control>c", "<Control>Insert"]),
        |item| {
            if !item.is_file_row() && ox_core::location::is_smb_share_root(&item.properties) {
                return false;
            }
            WindowAction::CopyFolder.activate_from(&item.child, Some(&item.properties.to_variant()));
            true
        },
    );
    // A Favorites row stands for its file, which Ctrl+X cuts, F2 renames
    // and Delete moves to the Recycle Bin (Shift+Delete deletes for good,
    // after its question), as in the file's folder (HOME-036). On a Recent
    // row the keys do nothing, as in Windows 11's Home (checked on Windows
    // 11, 2026-11-22), and go no further, where the window's own Cut,
    // Rename and Delete would act. A tile's folder is left alone.
    // Each with the command whose keys the user may have changed.
    let file_keys: [(ItemKeys, WindowAction); 4] = [
        (("win.cut", &["<Control>x"]), WindowAction::CutFolder),
        (("win.rename", &["F2"]), WindowAction::RenameFolder),
        (("win.trash", &["Delete", "KP_Delete"]), WindowAction::TrashFolder),
        (
            ("win.delete-permanently", &["<Shift>Delete", "<Shift>KP_Delete"]),
            WindowAction::DeleteFolder,
        ),
    ];
    for (keys, action) in file_keys {
        add_item_shortcut(&shortcuts, items, keys, move |item| {
            if !item.is_file_row() {
                return false;
            }
            if !item.is_recent_row() {
                action.activate_from(&item.child, Some(&item.properties.to_variant()));
            }
            true
        });
    }
    flow.add_controller(shortcuts);
}

/// A command, by its detailed name, and its own keys on Home.
type ItemKeys = (&'static str, &'static [&'static str]);

/// Adds to `shortcuts` an action for `keys`, the keys of a command, that
/// runs `run` on the item selected among `items`, and lets the key go on
/// when nothing is selected or `run` declines it. The keys follow those
/// the user gives the command ([`super::shortcut_registry`]).
fn add_item_shortcut(
    shortcuts: &gtk::ShortcutController,
    items: &Rc<Vec<Item>>,
    keys: ItemKeys,
    run: impl Fn(&Item) -> bool + 'static,
) {
    // Held weakly, as Alt+Enter's action is.
    let action = gtk::CallbackAction::new(glib::clone!(
        #[weak]
        items,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |flow, _| {
            let ran = flow
                .downcast_ref::<gtk::FlowBox>()
                .and_then(|flow| selected_item(flow, &items))
                .is_some_and(&run);
            if ran {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
    ));
    let (command, own) = keys;
    let keys = move || super::shortcut_registry::command_keys(command, own);
    super::shortcut_registry::add_live_shortcuts(shortcuts, keys, &action);
}

/// Pixels from one Quick access tile to the next across, as Windows 11's
/// Home places them (ref-24, ref-38).
const TILE_PITCH: i32 = 284;
/// The room between two tiles across: the pitch less a tile's box.
const TILE_GAP: i32 = TILE_PITCH - TILE_CONTENT.0;

/// Keeps Quick access's tiles a tile's width apart, as Windows 11 does,
/// rather than spread over the whole width: the box holds as many tiles
/// per row as fit and stays at the start of the row.
fn keep_tiles_apart(flow: &gtk::FlowBox) {
    flow.set_halign(gtk::Align::Start);
    let weak = flow.downgrade();
    follow_visible_width(
        flow,
        Rc::new(move |room| {
            let Some(flow) = weak.upgrade() else {
                return;
            };
            let per_row = tiles_that_fit(room);
            if flow.max_children_per_line() != per_row {
                flow.set_max_children_per_line(per_row);
            }
        }),
    );
}

/// How many Quick access tiles a row holds in a pane `room` pixels wide:
/// 284 pixels a tile, but the last one needs only its box, not a whole
/// pitch, so a 1442-pixel pane (Home beside the Details pane in a
/// 1920-pixel window) holds five, as Windows 11's 1444-pixel one does
/// (ref-38).
pub(super) fn tiles_that_fit(room: i32) -> u32 {
    let fit = (room - TILES_INDENT - PAGE_PADDING + TILE_GAP) / TILE_PITCH;
    u32::try_from(fit.max(1)).unwrap_or(1).min(MOST_TILES_PER_ROW)
}

/// What a dragged Quick access tile carries before its folder's address,
/// so no text dragged from elsewhere is taken for a tile.
const TILE_DRAG_PREFIX: &str = "openxplorer-quick-access-tile:";

/// Lets the Quick access tiles of `flow` be dragged into a new order
/// (HOME-037), as Windows 11's Home and the navigation pane's Quick
/// access let pins be: a tile dropped on the left half of another goes
/// before it, on the right half after it, and on blank space after the
/// last tile. The order is the navigation pane's, saved as
/// `quickOrder`, so both show it.
fn connect_tile_reordering(flow: &gtk::FlowBox) {
    for child in children(flow).filter_map(|child| child.downcast::<gtk::FlowBoxChild>().ok()) {
        let source = gtk::DragSource::new();
        source.set_actions(gtk::gdk::DragAction::MOVE);
        source.connect_prepare(|source, _, _| {
            let tile = source.widget()?;
            let carried = format!("{TILE_DRAG_PREFIX}{}", tile.widget_name());
            Some(gtk::gdk::ContentProvider::for_value(&carried.to_value()))
        });
        source.connect_drag_begin(|source, _| {
            if let Some(tile) = source.widget() {
                let icon = gtk::WidgetPaintable::new(Some(&tile));
                source.set_icon(Some(&icon), 24, 24);
            }
        });
        child.add_controller(source);
    }
    let target = gtk::DropTarget::new(String::static_type(), gtk::gdk::DragAction::MOVE);
    target.connect_drop(|target, value, x, y| {
        let Some(uri) = value
            .get::<String>()
            .ok()
            .and_then(|carried| carried.strip_prefix(TILE_DRAG_PREFIX).map(str::to_owned))
        else {
            return false;
        };
        let Some(flow) = target.widget().and_downcast::<gtk::FlowBox>() else {
            return false;
        };
        let before = match tile_drop_place(&flow, x, y) {
            TileDrop::Before(before) if before == uri => return true,
            TileDrop::Before(before) => Some(before),
            TileDrop::AtEnd => None,
            TileDrop::Nowhere => return true,
        };
        let Some(window) = flow.root().and_downcast::<BrowserWindow>() else {
            return false;
        };
        if let Err(refusal) = window.pin_dropped(std::slice::from_ref(&uri), before) {
            window.show_message(&refusal.to_string());
        }
        true
    });
    flow.add_controller(target);
}

/// Where a dropped tile goes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TileDrop {
    /// Before the tile of this folder.
    Before(String),
    /// After the last tile.
    AtEnd,
    /// Where it is: dropped on a tile that is not in the box.
    Nowhere,
}

/// Where a tile dropped at `x`, `y` in `flow` goes.
fn tile_drop_place(flow: &gtk::FlowBox, x: f64, y: f64) -> TileDrop {
    let tiles: Vec<gtk::FlowBoxChild> = children(flow)
        .filter_map(|child| child.downcast::<gtk::FlowBoxChild>().ok())
        .collect();
    #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
    let Some(onto) = flow.child_at_pos(x as i32, y as i32) else {
        // In the room right of a tile: after it, as on its right half.
        let after = tiles.iter().position(|tile| {
            tile.compute_bounds(flow).is_some_and(|bounds| {
                let right = f64::from(bounds.x() + bounds.width());
                let (top, bottom) = (f64::from(bounds.y()), f64::from(bounds.y() + bounds.height()));
                (top..bottom).contains(&y) && (right..right + f64::from(TILE_GAP)).contains(&x)
            })
        });
        return after
            .and_then(|index| tiles.get(index + 1))
            .map_or(TileDrop::AtEnd, |tile| {
                TileDrop::Before(tile.widget_name().to_string())
            });
    };
    let (Some(index), Some(bounds)) = (
        tiles.iter().position(|tile| *tile == onto),
        onto.compute_bounds(flow),
    ) else {
        return TileDrop::Nowhere;
    };
    let right_half = x > f64::from(bounds.x() + bounds.width() / 2.0);
    let before = if right_half {
        tiles.get(index + 1)
    } else {
        Some(&onto)
    };
    before.map_or(TileDrop::AtEnd, |tile| {
        TileDrop::Before(tile.widget_name().to_string())
    })
}

/// A box of `items`: tiles for Quick access, one row each for the lists.
/// Double-click and Enter open an item; a right-click (which selects it),
/// the Menu key or Shift+F10 opens its menu, and Alt+Enter its
/// Properties.
fn item_box(page: &gtk::Box, items: Vec<Item>, section: Section, rows: bool) -> gtk::FlowBox {
    let flow = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .activate_on_single_click(false)
        .homogeneous(true)
        .min_children_per_line(1)
        .max_children_per_line(if rows { 1 } else { MOST_TILES_PER_ROW })
        .column_spacing(if rows {
            0
        } else {
            u32::try_from(TILE_GAP).unwrap_or(0)
        })
        .row_spacing(if rows {
            0
        } else {
            u32::try_from(TILE_ROW_GAP).unwrap_or(0)
        })
        .valign(gtk::Align::Start)
        .css_classes(if rows {
            ["drive-tiles", "home-rows"]
        } else {
            ["drive-tiles", "home-tiles"]
        })
        .build();
    for item in &items {
        flow.append(&item.child);
    }
    if !rows {
        keep_tiles_apart(&flow);
        connect_tile_reordering(&flow);
    }
    let items = Rc::new(items);
    flow.connect_child_activated(glib::clone!(
        #[strong]
        items,
        move |_, child| {
            if let Some(item) = item_of(&items, child) {
                item.open();
            }
        }
    ));
    for item in items.iter() {
        let right_click = gtk::GestureClick::new();
        right_click.set_button(gtk::gdk::BUTTON_SECONDARY);
        right_click.connect_pressed(glib::clone!(
            #[weak]
            flow,
            #[weak]
            items,
            move |gesture, _, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let Some(child) = gesture.widget().and_downcast::<gtk::FlowBoxChild>() else {
                    return;
                };
                flow.select_child(&child);
                focus_item(&child);
                if let Some(item) = item_of(&items, &child) {
                    let shift = gesture
                        .current_event_state()
                        .contains(gtk::gdk::ModifierType::SHIFT_MASK);
                    item.popup_menu(x, y, shift);
                }
            }
        ));
        item.child.add_controller(right_click);
    }
    connect_item_keys(&flow, &items);
    connect_edge_keys(&flow, page, section);
    // One selection on the page at a time, as in one item view: selecting
    // in one section clears the other. The command bar follows it.
    flow.connect_selected_children_changed(glib::clone!(
        #[weak]
        page,
        move |flow| {
            if !flow.selected_children().is_empty() {
                for other in descendants_of_type::<gtk::FlowBox>(&page) {
                    if other != *flow {
                        other.unselect_all();
                    }
                }
            }
            if let Some(window) = page.root().and_downcast::<BrowserWindow>() {
                window.update_file_commands();
                window.update_share_command();
                window.update_send_to_actions();
                window.update_archive_actions();
                window.update_properties_actions();
            }
        }
    ));
    flow
}

/// What an empty list or section says.
fn empty_label(text: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["home-empty", "quiet"])
        .build();
    label.update_property(&[gtk::accessible::Property::Label(text)]);
    label
}

/// Fills `list` with `items`, or with what it says while empty.
fn fill_list(page: &gtk::Box, list: &gtk::Box, items: Vec<Item>, tab: Tab, columns: &Columns) {
    remove_children(list);
    if items.is_empty() && HomeFilter::of(page) != HomeFilter::All {
        list.append(&empty_label(ox_core::i18n::gettext_static(
            "No files of this kind. Choose All File Types in Filter to list every file.",
        )));
    } else if items.is_empty() {
        list.append(&empty_label(tab.empty_text()));
    } else {
        list.append(&columns.header());
        list.append(&item_box(page, items, Section::Files, true));
    }
    recount(page);
}

/// The heading of Quick access: a chevron and the title, as This PC's
/// group headers, on a pill as wide as they are.
fn quick_access_heading(page: &gtk::Box, folded: bool) -> gtk::Button {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.append(&icons::image(chevron(folded), CHEVRON));
    row.append(
        &gtk::Label::builder()
            .label(ox_core::i18n::gettext_static("Quick access"))
            .xalign(0.0)
            .css_classes(["group-title"])
            .build(),
    );
    // Windows 11 fills a small rounded pill around the chevron and the
    // title on hover, about 130 by 34 pixels, not the whole row (ref-24).
    let button = gtk::Button::builder()
        .child(&row)
        .halign(gtk::Align::Start)
        .css_classes(["group-header", "home-heading", Section::QuickAccess.fold_class()])
        .build();
    connect_fold(&button, page, Section::QuickAccess, folded);
    button
}

/// Clicking `button` folds or unfolds `section`; it carries its state for
/// screen readers.
fn connect_fold(button: &gtk::Button, page: &gtk::Box, section: Section, folded: bool) {
    button.update_state(&[gtk::accessible::State::Expanded(Some(!folded))]);
    button.connect_clicked(glib::clone!(
        #[weak]
        page,
        move |_| {
            let folded = is_section_folded(&page, section);
            set_folded(&page, section, !folded, true);
        }
    ));
    connect_fold_keys(button, page, section);
}

/// The switcher: a chevron that folds the lists, then a button for each
/// list, the shown one checked, and a line to the right edge.
fn switcher(page: &gtk::Box, folded: bool) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    row.add_css_class("home-switcher");
    let fold = gtk::Button::builder()
        .child(&icons::image(chevron(folded), CHEVRON))
        .css_classes(["group-header", Section::Files.fold_class()])
        .tooltip_text(ox_core::i18n::gettext_static("Recent and Favorites"))
        .build();
    fold.update_property(&[gtk::accessible::Property::Label(ox_core::i18n::gettext_static(
        "Recent and Favorites",
    ))]);
    connect_fold(&fold, page, Section::Files, folded);
    row.append(&fold);
    let mut first: Option<gtk::ToggleButton> = None;
    for tab in Tab::ALL {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        content.append(&icons::image(tab.icon(), 16));
        content.append(&gtk::Label::new(Some(tab.title())));
        let button = gtk::ToggleButton::builder()
            .child(&content)
            .css_classes(["home-tab", tab.class()])
            .build();
        button.update_property(&[gtk::accessible::Property::Label(tab.title())]);
        if let Some(first) = &first {
            button.set_group(Some(first));
        }
        button.connect_toggled(glib::clone!(
            #[weak]
            page,
            move |button| {
                if button.is_active() && shown_tab(&page) != tab {
                    show_tab(&page, tab);
                }
            }
        ));
        connect_tab_keys(&button, page, tab);
        row.append(&button);
        first.get_or_insert(button);
    }
    row
}

/// Where the keyboard was on Home before a redraw, to give it back.
enum KeptFocus {
    Fold(Section),
    Tab(Tab),
    Item(String),
}

impl KeptFocus {
    fn read(page: &gtk::Box) -> Option<Self> {
        let focused = page.root()?.focus()?;
        if !focused.is_ancestor(page) {
            return None;
        }
        if let Some(item) = focused.ancestor(gtk::FlowBoxChild::static_type()) {
            return Some(KeptFocus::Item(item.widget_name().to_string()));
        }
        let widgets: Vec<gtk::Widget> = std::iter::successors(Some(focused), WidgetExt::parent).collect();
        if let Some(section) = Section::ALL.into_iter().find(|section| {
            widgets
                .iter()
                .any(|widget| widget.has_css_class(section.fold_class()))
        }) {
            return Some(KeptFocus::Fold(section));
        }
        Tab::ALL
            .into_iter()
            .find(|tab| widgets.iter().any(|widget| widget.has_css_class(tab.class())))
            .map(KeptFocus::Tab)
    }

    fn restore(&self, page: &gtk::Box) {
        match self {
            KeptFocus::Fold(section) => {
                if let Some(fold) = fold_button(page, *section) {
                    fold.grab_focus();
                }
            }
            KeptFocus::Tab(tab) => {
                if let Some(button) = tab_button(page, *tab) {
                    button.grab_focus();
                }
            }
            KeptFocus::Item(name) => {
                let child = descendants_of_type::<gtk::FlowBoxChild>(page)
                    .into_iter()
                    .find(|child| child.widget_name() == name.as_str() && child.is_visible());
                if let Some(child) = child {
                    focus_item(&child);
                } else {
                    focus_switcher(page);
                }
            }
        }
    }
}

/// Draws Home into `page`, replacing what it showed: Quick access from
/// `places`, Favorites from `preferences`, and Recent once `GVfs` has
/// listed it.
pub(super) fn render(
    page: &gtk::Box,
    places: &Places,
    preferences: &Preferences,
    locations: &LocationContext,
) {
    let kept = KeptFocus::read(page);
    remove_children(page);
    page.add_css_class(HOME_CLASS);
    connect_blank_space_clicks(page);
    let drawn = page.has_css_class(DRAWN_CLASS);
    let folded = |section: Section| {
        if drawn {
            is_section_folded(page, section)
        } else {
            preferences.home_folded.iter().any(|key| key == section.key())
        }
    };
    let quick_folded = folded(Section::QuickAccess);
    let files_folded = folded(Section::Files);
    let heading = quick_access_heading(page, quick_folded);
    heading.set_margin_start(SECTION_INDENT);
    page.append(&heading);
    let quick_body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    quick_body.set_margin_start(TILES_INDENT);
    quick_body.set_margin_top(TILES_BELOW_HEADING);
    quick_body.add_css_class(Section::QuickAccess.body_class());
    let tiles: Vec<Item> = places
        .quick_access
        .iter()
        .map(|place| folder_tile(place, locations, is_compact(page)))
        .collect();
    if tiles.is_empty() {
        let empty = empty_label(ox_core::i18n::gettext_static(
            "Folders you pin to Quick access show here.",
        ));
        empty.set_margin_start(TILES_EMPTY_INDENT);
        quick_body.append(&empty);
    } else {
        quick_body.append(&item_box(page, tiles, Section::QuickAccess, false));
    }
    page.append(&quick_body);

    let pills = switcher(page, files_folded);
    pills.set_margin_start(SECTION_INDENT);
    pills.set_margin_top(PILLS_BELOW_TILES);
    page.append(&pills);
    let files_body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    files_body.set_margin_start(LIST_INDENT);
    files_body.add_css_class(Section::Files.body_class());
    let recent = gtk::Box::new(gtk::Orientation::Vertical, 0);
    recent.add_css_class(Tab::Recent.list_class());
    let favorites = gtk::Box::new(gtk::Orientation::Vertical, 0);
    favorites.add_css_class(Tab::Favorites.list_class());
    files_body.append(&recent);
    files_body.append(&favorites);
    page.append(&files_body);
    list_favorites(page, &favorites, &preferences.favorites);
    list_recent(page, &recent, preferences.favorites.clone());
    watch_recent_files(page);

    for section in Section::ALL {
        set_folded(page, section, folded(section), false);
    }
    show_tab(page, shown_tab(page));
    page.add_css_class(DRAWN_CLASS);
    if let Some(kept) = kept {
        kept.restore(page);
    }
    recount(page);
}

/// The class the page carries once a click on its blank space clears
/// the selection.
const BLANK_SPACE_CLASS: &str = "home-blank-space";

/// A click on Home's blank space, with either button, selects nothing,
/// as in an item view; a right-click then goes on to the menu of Home's
/// blank space, which the folder pane's scroller opens. The page
/// outlives a redraw, so this is done once.
fn connect_blank_space_clicks(page: &gtk::Box) {
    if page.has_css_class(BLANK_SPACE_CLASS) {
        return;
    }
    page.add_css_class(BLANK_SPACE_CLASS);
    let click = gtk::GestureClick::new();
    click.set_button(0);
    click.connect_pressed(|gesture, _, x, y| {
        let Some(page) = gesture.widget().and_downcast::<gtk::Box>() else {
            return;
        };
        let on_item = page.pick(x, y, gtk::PickFlags::DEFAULT).is_some_and(|picked| {
            picked.is::<gtk::FlowBoxChild>() || picked.ancestor(gtk::FlowBoxChild::static_type()).is_some()
        });
        if page.has_css_class(HOME_CLASS) && !on_item {
            for flow in descendants_of_type::<gtk::FlowBox>(&page) {
                flow.unselect_all();
            }
        }
        if !on_item {
            release_text_field(&page);
        }
    });
    page.add_controller(click);
}

/// Takes the keyboard out of the search box, or out of the address being
/// typed, on a click in `area` (Home's or This PC's blank space, or the
/// details pane), as a click on a folder's blank space does: in Windows
/// 11 File Explorer the caret leaves the search box then. Nothing there
/// has to take the keyboard instead, so nothing keeps it, as on a page
/// just opened; what is typed in the search box stays, and an address
/// being typed returns to its crumbs. A text field inside `area` itself
/// keeps the keyboard.
pub(super) fn release_text_field(area: &impl IsA<gtk::Widget>) {
    let Some(window) = area.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let in_text_field = gtk::prelude::GtkWindowExt::focus(&window).is_some_and(|focus| {
        let is_text = focus.is::<gtk::Text>() || focus.ancestor(gtk::Text::static_type()).is_some();
        is_text && !focus.is_ancestor(area)
    });
    if in_text_field {
        gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
    }
}

/// How many items Home shows, as Windows 11's status bar counts them on
/// Home: the Quick access tiles and the rows of the list shown.
pub(super) fn item_count(page: &gtk::Box) -> Option<u32> {
    if !page.has_css_class(HOME_CLASS) {
        return None;
    }
    let tiles = descendants_with_class(page, "home-tiles")
        .iter()
        .flat_map(descendants_of_type::<gtk::FlowBoxChild>)
        .count();
    let rows = descendants_with_class(page, shown_tab(page).list_class())
        .iter()
        .flat_map(descendants_of_type::<gtk::FlowBoxChild>)
        .count();
    u32::try_from(tiles + rows).ok()
}

/// Has the window count Home's items again in its status bar.
fn recount(page: &gtk::Box) {
    if let Some(window) = page.root().and_downcast::<BrowserWindow>() {
        window.update_status();
        // The Details pane counts Home's items too.
        window.update_details_pane();
    }
}

/// Stops showing Home in `page`, which shows another landing page.
pub(super) fn leave(page: &gtk::Box) {
    page.remove_css_class(HOME_CLASS);
}

/// Whether Recent keeps a file last used at `used` (seconds since the
/// epoch), it being `now`, under the desktop's privacy `policy`: none
/// while it remembers no recent files, else those used within its
/// maximum age, as the navigation pane's Recent locations keeps them.
fn kept_by_policy(used: Option<u64>, now: u64, policy: crate::app_context::RecentPolicy) -> bool {
    if !policy.remember {
        return false;
    }
    match policy.max_age_days {
        None => true,
        Some(days) => used.is_some_and(|used| now.saturating_sub(used) <= days * 86_400),
    }
}

/// The recently used files `GVfs` lists, newest first, each with the file
/// it stands for; folders and rows without a file are left out.
async fn recent_files() -> Vec<(Entry, String, Option<u64>)> {
    // The desktop's privacy settings, as the navigation pane's Recent
    // locations follows them: no file while it remembers none, and only
    // those used within its maximum age.
    let policy = crate::app_context::desktop_recent_policy();
    if !policy.remember {
        return Vec::new();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let folder = gio::File::for_uri(RECENT_URI);
    let attributes = format!("{},{RECENT_ATTRIBUTES}", entry::ATTRIBUTES);
    let Ok(enumerator) = folder
        .enumerate_children_future(
            &attributes,
            gio::FileQueryInfoFlags::NONE,
            glib::Priority::DEFAULT,
        )
        .await
    else {
        return Vec::new();
    };
    let mut found: Vec<(i64, Entry, String)> = Vec::new();
    loop {
        let Ok(infos) = enumerator.next_files_future(64, glib::Priority::DEFAULT).await else {
            break;
        };
        if infos.is_empty() {
            break;
        }
        for info in infos {
            let file = enumerator.child(&info);
            let entry = entry::entry_from_info(&file, &info);
            if entry.is_dir {
                continue;
            }
            let Some(target) = entry.meta.recent_target.clone() else {
                continue;
            };
            let used = info.attribute_int64("recent::modified");
            if !kept_by_policy(u64::try_from(used).ok().filter(|used| *used > 0), now, policy) {
                continue;
            }
            found.push((used, entry, target));
        }
    }
    found.sort_by_key(|(used, _, _)| std::cmp::Reverse(*used));
    found.truncate(MOST_RECENT);
    found
        .into_iter()
        .map(|(used, entry, target)| (entry, target, u64::try_from(used).ok().filter(|used| *used > 0)))
        .collect()
}

/// The class the page carries once it follows the desktop's recently
/// used list.
const WATCHED_CLASS: &str = "home-recent-watched";
/// How long Recent waits after the desktop's list changes before it asks
/// `GVfs` again, which reads the same file and may not have yet.
const RECENT_SETTLE: std::time::Duration = std::time::Duration::from_millis(300);

/// Lists Recent again whenever the desktop's recently used list changes,
/// as a file opened elsewhere joins it, while `page` shows Home.
fn watch_recent_files(page: &gtk::Box) {
    if page.has_css_class(WATCHED_CLASS) {
        return;
    }
    page.add_css_class(WATCHED_CLASS);
    let weak = page.downgrade();
    let manager = gtk::RecentManager::default();
    let handler = std::rc::Rc::new(std::cell::Cell::new(None::<glib::SignalHandlerId>));
    let id = manager.connect_changed(glib::clone!(
        #[strong]
        handler,
        move |manager| {
            let Some(page) = weak.upgrade() else {
                if let Some(id) = handler.take() {
                    manager.disconnect(id);
                }
                return;
            };
            let page = page.downgrade();
            glib::timeout_add_local_once(RECENT_SETTLE, move || {
                let Some(page) = page.upgrade() else {
                    return;
                };
                // A pane that went on to a folder keeps its hidden Home
                // until it shows a page again, which draws Home anew.
                if !page.has_css_class(HOME_CLASS) || !page.is_mapped() {
                    return;
                }
                let Some(list) = descendants_with_class(&page, Tab::Recent.list_class())
                    .into_iter()
                    .next()
                    .and_downcast::<gtk::Box>()
                else {
                    return;
                };
                let favorites = page
                    .root()
                    .and_downcast::<BrowserWindow>()
                    .map(|window| window.context().settings_data().preferences.favorites)
                    .unwrap_or_default();
                list_recent(&page, &list, favorites);
            });
        }
    ));
    handler.set(Some(id));
}

/// Whether the window `page` is in shows Compact view.
fn is_compact(page: &gtk::Box) -> bool {
    page.root()
        .is_some_and(|root| root.has_css_class("compact-density"))
}

#[cfg(test)]
thread_local! {
    /// How many Favorites dates were asked for, for tests.
    static FAVORITE_DATE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many Favorites dates have been asked for so far, for tests.
#[cfg(test)]
pub(crate) fn favorite_date_reads() -> usize {
    FAVORITE_DATE_READS.get()
}

/// Shows in `date` when the file at `uri` was last opened
/// (`time::access`), read off the main thread; nothing once `cancellable`
/// is cancelled or the row is gone, "—" for a file that cannot be read.
fn read_favorite_time(uri: &str, date: glib::WeakRef<gtk::Label>, cancellable: &gio::Cancellable) {
    #[cfg(test)]
    FAVORITE_DATE_READS.set(FAVORITE_DATE_READS.get() + 1);
    gio::File::for_uri(uri).query_info_async(
        "time::access",
        gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT,
        Some(cancellable),
        move |result| {
            if matches!(&result, Err(error) if error.matches(gio::IOErrorEnum::Cancelled)) {
                return;
            }
            let accessed = result.ok().and_then(|info| {
                info.has_attribute("time::access")
                    .then(|| info.attribute_uint64("time::access"))
            });
            if let Some(date) = date.upgrade() {
                date.set_text(&ox_core::format::date_short_time_text(accessed));
            }
        },
    );
}

/// Lists `favorites` into `list` at once, from their addresses alone:
/// their dates are read only once the list is shown, each on its own so
/// one slow share delays only its own row, and no longer once Home is
/// drawn again or left.
fn list_favorites(page: &gtk::Box, list: &gtk::Box, favorites: &[String]) {
    let columns = Columns::for_page(page);
    let filter = HomeFilter::of(page);
    let rows: Vec<Item> = favorites
        .iter()
        .filter(|uri| filter.lets_through(&favorite_name(uri)))
        .map(|uri| file_row(&favorite_name(uri), uri, None, (favorites, false), &columns))
        .collect();
    let dates: Vec<(String, glib::WeakRef<gtk::Label>)> = rows
        .iter()
        .filter_map(|row| {
            let date = descendants_with_class(&row.child, "home-row-detail")
                .into_iter()
                .next()
                .and_downcast::<gtk::Label>()?;
            date.set_text("");
            Some((row.properties.clone(), date.downgrade()))
        })
        .collect();
    fill_list(page, list, rows, Tab::Favorites, &columns);
    let cancellable = gio::Cancellable::new();
    let reading = std::cell::Cell::new(false);
    list.connect_map(glib::clone!(
        #[strong]
        cancellable,
        move |_| {
            if reading.replace(true) {
                return;
            }
            for (uri, date) in &dates {
                read_favorite_time(uri, date.clone(), &cancellable);
            }
        }
    ));
    list.connect_destroy(move |_| cancellable.cancel());
}

/// Lists the recent files into `list` once `GVfs` has read them, if `page`
/// still shows this drawing of Home then.
fn list_recent(page: &gtk::Box, list: &gtk::Box, favorites: Vec<String>) {
    let page = page.downgrade();
    let list = list.downgrade();
    glib::spawn_future_local(async move {
        let files = recent_files().await;
        let (Some(page), Some(list)) = (page.upgrade(), list.upgrade()) else {
            return;
        };
        if list.parent().is_none() || !page.has_css_class(HOME_CLASS) {
            return;
        }
        let kept = KeptFocus::read(&page);
        let columns = Columns::for_page(&page);
        let filter = HomeFilter::of(&page);
        let rows = files
            .iter()
            .filter(|(entry, _, _)| filter.lets_through(&entry.name))
            .map(|(entry, target, used)| file_row(&entry.name, target, *used, (&favorites, true), &columns))
            .collect();
        fill_list(&page, &list, rows, Tab::Recent, &columns);
        list.set_visible(shown_tab(&page) == Tab::Recent);
        if let Some(kept) = kept {
            kept.restore(&page);
        }
    });
}

impl BrowserWindow {
    pub(super) fn install_home_page_actions(&self) {
        use super::actions::text_action;
        self.add_action_entries([
            text_action(WindowAction::AddToFavorites, |window, uri| {
                window.set_favorite(uri, true);
            }),
            text_action(WindowAction::RemoveFromFavorites, |window, uri| {
                window.set_favorite(uri, false);
            }),
            text_action(WindowAction::RemoveFromRecent, BrowserWindow::remove_from_recent),
            text_action(WindowAction::OpenItemAt, BrowserWindow::open_item_at),
            super::actions::choice_action(WindowAction::HomeFilter, HomeFilter::All.key(), |window, key| {
                if HomeFilter::from_key(key).is_none() {
                    return false;
                }
                // Home is drawn again once the action holds the new kind.
                glib::idle_add_local_once(glib::clone!(
                    #[weak]
                    window,
                    move || window.render_landing()
                ));
                true
            }),
            text_action(WindowAction::OpenFileLocationOf, |window, uri| {
                window.open_item_location(uri.to_owned(), LocationTarget::ThisTab);
            }),
        ]);
    }

    /// Adds the file at `uri` to Favorites, or removes it, whatever Home
    /// shows, as Windows 11 does; every window draws Home again once it is
    /// saved ([`ox_core::settings::Settings::set_favorite`]).
    fn set_favorite(&self, uri: &str, favorite: bool) {
        let uri = uri.to_owned();
        let change: Change = Box::new(move |settings| settings.set_favorite(&uri, favorite).map(|_| ()));
        self.context().change_settings(
            change,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |result: Result<(), SettingsError>| {
                    if let Err(error) = result {
                        window.show_message(&ox_core::i18n::format_message(
                            "Could not save Favorites: {error}",
                            &[("error", &error.to_string())],
                        ));
                    }
                }
            ),
        );
    }

    /// "Remove from list": takes the file at `uri` off the desktop's
    /// recently used list, which every application shares, and its row
    /// off Home's Recent at once; the file stays (HOME-036). Tests change
    /// only a private data folder's list (native/tools/check.py).
    fn remove_from_recent(&self, uri: &str) {
        #[cfg(test)]
        if !glib::user_data_dir().starts_with(std::env::temp_dir()) {
            return;
        }
        let manager = gtk::RecentManager::default();
        if let Err(error) = manager.remove_item(uri) {
            // Already gone from the list, as another window or
            // application took it off: the row goes all the same.
            if !error.matches(gtk::RecentManagerError::NotFound) {
                self.show_message(&ox_core::i18n::format_message(
                    "Could not remove from Recent: {error}",
                    &[("error", &error.to_string())],
                ));
                return;
            }
        }
        self.drop_recent_row(uri);
    }

    /// Takes the row of the file at `uri` off Recent wherever this window
    /// shows Home, as the file left the list or is gone (HOME-036): the
    /// desktop's list is read again only once it changes, and `GVfs`
    /// leaves out a file that is gone when it next lists it.
    pub(super) fn drop_recent_row(&self, uri: &str) {
        for pane in self.folder_panes() {
            let page = pane.landing();
            if !page.has_css_class(HOME_CLASS) {
                continue;
            }
            for list in descendants_with_class(page, Tab::Recent.list_class()) {
                let Ok(list) = list.downcast::<gtk::Box>() else {
                    continue;
                };
                for child in descendants_of_type::<gtk::FlowBoxChild>(&list) {
                    if child.widget_name() != uri {
                        continue;
                    }
                    if let Some(flow) = child.parent().and_downcast::<gtk::FlowBox>() {
                        flow.remove(&child);
                        if flow.first_child().is_none() {
                            remove_children(&list);
                            list.append(&empty_label(Tab::Recent.empty_text()));
                        }
                    }
                }
            }
            recount(page);
        }
    }

    /// Follows the rename of the item at `from` to `to` (HOME-036): the
    /// desktop's recently used list and Favorites go on naming it, and the
    /// files inside a renamed folder, under its new name, as Windows' Home
    /// follows a renamed file. Tests change only a private data folder's
    /// recently used list (native/tools/check.py).
    pub(super) fn follow_renamed_item(&self, from: &str, to: &str) {
        if from == to {
            return;
        }
        let moved = |kept: &str| -> Option<String> {
            if kept == from {
                return Some(to.to_owned());
            }
            let inside = format!("{}/", from.trim_end_matches('/'));
            kept.strip_prefix(&inside)
                .map(|rest| format!("{}/{rest}", to.trim_end_matches('/')))
        };
        #[cfg(test)]
        let private = glib::user_data_dir().starts_with(std::env::temp_dir());
        #[cfg(not(test))]
        let private = true;
        if private {
            let manager = gtk::RecentManager::default();
            for item in manager.items() {
                let uri = item.uri();
                if let Some(new) = moved(&uri) {
                    // Best effort, as recording is: the list may have
                    // changed meanwhile.
                    let _ = manager.move_item(&uri, Some(&new));
                }
            }
        }
        let (from, to) = (from.to_owned(), to.to_owned());
        let change: Change = Box::new(move |settings| settings.move_favorites(&from, &to).map(|_| ()));
        self.context().remember_change(change);
    }

    /// The menu of the Recent row for the file at `uri`, in `style`, with
    /// what this computer offers for it: Share, Share with and the text
    /// editor of its type, read from its name alone, so the menu reads no
    /// drive or share (HOME-036).
    pub(super) fn home_recent_menu(
        &self,
        uri: &str,
        is_favorite: bool,
        style: MenuStyle,
    ) -> (Vec<MenuEntry>, Vec<MenuItem>) {
        let name = favorite_name(uri);
        let info = gio::FileInfo::new();
        info.set_name(&name);
        info.set_display_name(&name);
        info.set_file_type(gio::FileType::Regular);
        let (content_type, _) = gio::content_type_guess(Some(name.as_str()), None::<&[u8]>);
        info.set_content_type(&content_type);
        let entry = entry::entry_from_info(&gio::File::for_uri(uri), &info);
        let extras = self.recent_row_extras(&entry);
        recent_file_menu(uri, is_favorite, extras, style)
    }

    /// The file of the Recent or Favorites row selected on the Home page
    /// the tab shows, which the command bar's Cut, Copy, Rename and Delete
    /// act on (HOME-036); `None` elsewhere, during a search from Home and
    /// while the lists are folded.
    pub(crate) fn selected_home_file(&self) -> Option<String> {
        let shows_home = self
            .current_uri()
            .is_some_and(|uri| crate::locations::Page::from_uri(&uri) == Some(crate::locations::Page::Home));
        let page = self.folder_pane().landing();
        if !shows_home || self.is_searching() || !page.has_css_class(HOME_CLASS) {
            return None;
        }
        let flow = shown_items(page, Section::Files)?;
        let child = flow.selected_children().into_iter().next()?;
        Some(child.widget_name().to_string())
    }

    /// Whether the row selected on Home is a row of Recent, which Windows
    /// 11 copies and shares but neither cuts, renames nor deletes.
    pub(crate) fn selected_home_file_is_recent(&self) -> bool {
        self.selected_home_file().is_some() && shown_tab(self.folder_pane().landing()) == Tab::Recent
    }

    /// Whether the file at `uri` is among the Favorites.
    pub(super) fn is_favorite(&self, uri: &str) -> bool {
        self.context().settings_data().preferences.is_favorite(uri)
    }

    /// Saves that `section` of Home is folded or not, without drawing
    /// anything again: this window shows it already.
    fn save_home_folded(&self, section: Section, folded: bool) {
        // Changes only this section's key of the file as it is when the
        // change runs, so two folds in a row both stay.
        let key = section.key();
        let change: Change = Box::new(move |settings| settings.set_home_folded(key, folded).map(|_| ()));
        self.context().remember_change(change);
    }

    /// Opens the item at `uri` as a double-click does: a folder in the
    /// tab, a file in its default application. A file that is gone is
    /// said so in a dialog, as the file list says it.
    fn open_item_at(&self, uri: &str) {
        // Only the location is known here: the double-click's steps read
        // the item, mounting its share first, and stand it for that file,
        // as a Recent files row stands for the file it names.
        let file = gio::File::for_uri(uri);
        let mut entry = entry::entry_from_info(&file, &gio::FileInfo::new());
        entry.meta.recent_target = Some(uri.to_owned());
        self.activate_listed_entry(entry);
    }
}

/// Gives the keyboard to Home's first heading, as a page opens with
/// nothing selected; whether `page` shows Home.
pub(super) fn focus_first(page: &gtk::Box) -> bool {
    if !page.has_css_class(HOME_CLASS) {
        return false;
    }
    if let Some(fold) = fold_button(page, Section::QuickAccess) {
        fold.grab_focus();
    }
    true
}

/// Puts the keyboard on what `page`, showing Home, calls `name`: a tab of
/// the switcher, which it shows, Quick access's heading, or a tile or row,
/// which it selects (the snapshot hook's `select=`). Whether it found one.
pub(super) fn select_named(page: &gtk::Box, name: &str) -> bool {
    if !page.has_css_class(HOME_CLASS) || !page.is_drawable() {
        return false;
    }
    if let Some(tab) = Tab::ALL.into_iter().find(|tab| tab.title() == name) {
        show_tab(page, tab);
        focus_switcher(page);
        return true;
    }
    if name == ox_core::i18n::gettext_static("Quick access") {
        return fold_button(page, Section::QuickAccess).is_some_and(|fold| fold.grab_focus());
    }
    let shown = |child: &gtk::FlowBoxChild| {
        child
            .ancestor(gtk::Box::static_type())
            .is_some_and(|list| list.is_drawable())
            && descendants_of_type::<gtk::Label>(child)
                .first()
                .is_some_and(|label| label.text() == name)
    };
    let Some(child) = descendants_of_type::<gtk::FlowBoxChild>(page)
        .into_iter()
        .find(shown)
    else {
        return false;
    };
    if let Some(flow) = child.parent().and_downcast::<gtk::FlowBox>() {
        flow.select_child(&child);
    }
    focus_item(&child);
    true
}

/// The section titles and switcher tabs `page` shows, for tests.
#[cfg(test)]
pub(crate) fn section_titles(page: &gtk::Box) -> Vec<String> {
    let mut titles: Vec<String> = descendants_with_class(page, Section::QuickAccess.fold_class())
        .iter()
        .flat_map(descendants_of_type::<gtk::Label>)
        .map(|label| label.text().to_string())
        .collect();
    titles.extend(Tab::ALL.into_iter().filter_map(|tab| {
        let button = tab_button(page, tab)?;
        descendants_of_type::<gtk::Label>(&button)
            .first()
            .map(|label| label.text().to_string())
    }));
    titles
}

/// The switcher's shown tab, for tests.
#[cfg(test)]
pub(crate) fn shown_tab_title(page: &gtk::Box) -> Option<String> {
    page.has_css_class(HOME_CLASS)
        .then(|| shown_tab(page).title().to_owned())
}

/// Shows the tab titled `title`, by a click on it, for tests.
#[cfg(test)]
pub(crate) fn choose_tab(page: &gtk::Box, title: &str) {
    let tab = Tab::ALL
        .into_iter()
        .find(|tab| tab.title() == title)
        .expect("a tab of that title");
    tab_button(page, tab).expect("the tab's button").set_active(true);
}

/// The names of the Quick access tiles, for tests.
#[cfg(test)]
pub(crate) fn tile_names(page: &gtk::Box) -> Vec<String> {
    descendants_with_class(page, "home-tiles")
        .iter()
        .flat_map(descendants_of_type::<gtk::FlowBoxChild>)
        .filter_map(|child| item_name(&child))
        .collect()
}

/// The pin under a Quick access tile's name and location, for tests.
#[cfg(test)]
pub(crate) fn tile_pin(tile: &gtk::Widget) -> gtk::Widget {
    descendants_with_class(tile, "home-pin")
        .into_iter()
        .next()
        .expect("a tile's pin")
}

/// A Quick access tile's name, for tests.
#[cfg(test)]
pub(crate) fn tile_name_label(tile: &gtk::Widget) -> gtk::Widget {
    descendants_with_class(tile, "tile-name")
        .into_iter()
        .next()
        .expect("a tile's name")
}

/// The names of the rows of the list shown, for tests.
#[cfg(test)]
pub(crate) fn list_names(page: &gtk::Box) -> Vec<String> {
    let tab = shown_tab(page);
    descendants_with_class(page, tab.list_class())
        .iter()
        .flat_map(descendants_of_type::<gtk::FlowBoxChild>)
        .filter_map(|child| item_name(&child))
        .collect()
}

/// What the list shown says while it is empty, for tests.
#[cfg(test)]
pub(crate) fn empty_text(page: &gtk::Box) -> Option<String> {
    let tab = shown_tab(page);
    descendants_with_class(page, tab.list_class())
        .iter()
        .flat_map(|list| descendants_with_class(list, "home-empty"))
        .find_map(|label| label.downcast::<gtk::Label>().ok())
        .map(|label| label.text().to_string())
}

/// The name an item shows, for tests.
#[cfg(test)]
fn item_name(child: &gtk::FlowBoxChild) -> Option<String> {
    descendants_of_type::<gtk::Label>(child)
        .first()
        .map(|label| label.text().to_string())
}

/// The item named `name`, tile or row, for tests.
#[cfg(test)]
pub(crate) fn item_named(page: &gtk::Box, name: &str) -> gtk::FlowBoxChild {
    descendants_of_type::<gtk::FlowBoxChild>(page)
        .into_iter()
        .filter(|child| {
            child.is_visible()
                && child
                    .parent()
                    .and_then(|flow| flow.parent())
                    .is_some_and(|list| list.is_visible())
        })
        .find(|child| item_name(child).as_deref() == Some(name))
        .unwrap_or_else(|| panic!("Home shows an item named {name}"))
}

/// The menu of the item named `name`, opened by `accelerator`, for
/// tests.
#[cfg(test)]
pub(crate) fn item_menu(page: &gtk::Box, name: &str, accelerator: &str) -> MenuPopover {
    let child = item_named(page, name);
    let pane = child
        .ancestor(super::folder_pane::FolderPane::static_type())
        .expect("the folder pane");
    // The pane keeps its menus and shows them again: the one shown now.
    let shown = |pane: &gtk::Widget| -> Option<MenuPopover> {
        children(pane)
            .filter_map(|widget| widget.downcast::<MenuPopover>().ok())
            .find(WidgetExt::is_visible)
    };
    let ran = press_on_item(page, name, accelerator);
    assert!(ran, "{accelerator} opens the item's menu");
    shown(&pane).expect("a menu opened")
}

/// Selects the item named `name` and runs the shortcut of its box that
/// `accelerator` triggers; false when none handles it.
#[cfg(test)]
pub(crate) fn press_on_item(page: &gtk::Box, name: &str, accelerator: &str) -> bool {
    let child = item_named(page, name);
    let flow = child
        .parent()
        .and_downcast::<gtk::FlowBox>()
        .expect("an item's box");
    flow.select_child(&child);
    let (key, modifiers) = gtk::accelerator_parse(accelerator).expect("a valid accelerator");
    flow.observe_controllers()
        .into_iter()
        .filter_map(|controller| controller.ok().and_downcast::<gtk::ShortcutController>())
        .flat_map(|shortcuts| {
            (0..shortcuts.n_items())
                .filter_map(move |index| shortcuts.item(index).and_downcast::<gtk::Shortcut>())
        })
        .find(|shortcut| {
            shortcut.trigger().is_some_and(|trigger| {
                trigger
                    .downcast_ref::<gtk::KeyvalTrigger>()
                    .is_some_and(|keys| keys.keyval() == key && keys.modifiers() == modifiers)
            })
        })
        .and_then(|shortcut| shortcut.action())
        .is_some_and(|action| action.activate(gtk::ShortcutActionFlags::empty(), &flow, None))
}

/// The labels of the menu of the item named `name`, opened by the Menu
/// key, for tests.
#[cfg(test)]
pub(crate) fn menu_labels(page: &gtk::Box, name: &str) -> Vec<String> {
    let menu = item_menu(page, name, MENU_KEY);
    let labels = menu.row_labels();
    menu.popdown();
    labels
}

/// Opens the item named `name` as a double-click does, for tests.
#[cfg(test)]
pub(crate) fn open_item(page: &gtk::Box, name: &str) {
    let child = item_named(page, name);
    child.activate();
}

/// The fold buttons, Quick access first, for tests.
#[cfg(test)]
pub(crate) fn fold_buttons(page: &gtk::Box) -> Vec<gtk::Button> {
    Section::ALL
        .into_iter()
        .filter_map(|section| fold_button(page, section))
        .collect()
}

/// Whether the section at `index` (0 Quick access, 1 the lists) is
/// folded and hidden, for tests.
#[cfg(test)]
pub(crate) fn is_folded(page: &gtk::Box, index: usize) -> bool {
    let section = Section::ALL[index];
    let hidden = section_body(page, section).is_some_and(|body| !body.is_visible());
    is_section_folded(page, section) && hidden
}

/// The tile named `name` in Quick access, for tests.
#[cfg(test)]
pub(crate) fn tile_named(page: &gtk::Box, name: &str) -> gtk::FlowBoxChild {
    descendants_with_class(page, "home-tiles")
        .iter()
        .flat_map(descendants_of_type::<gtk::FlowBoxChild>)
        .find(|child| item_name(child).as_deref() == Some(name))
        .unwrap_or_else(|| panic!("Quick access has a tile named {name}"))
}

/// The lines of text the tile named `name` shows, for tests.
#[cfg(test)]
pub(crate) fn tile_lines(page: &gtk::Box, name: &str) -> Vec<String> {
    descendants_of_type::<gtk::Label>(&tile_named(page, name))
        .iter()
        .map(|label| label.text().to_string())
        .collect()
}

/// Whether the tile named `name` shows the pin glyph, for tests.
#[cfg(test)]
pub(crate) fn tile_has_pin(page: &gtk::Box, name: &str) -> bool {
    !descendants_with_class(&tile_named(page, name), "home-pin").is_empty()
}

/// The pixel size of the folder of the tile named `name`, for tests.
#[cfg(test)]
pub(crate) fn tile_icon_size(page: &gtk::Box, name: &str) -> i32 {
    let tile = tile_named(page, name);
    let overlay = descendants_of_type::<gtk::Overlay>(&tile)
        .into_iter()
        .next()
        .expect("the tile's folder");
    overlay
        .child()
        .expect("the folder's art")
        .measure(gtk::Orientation::Horizontal, -1)
        .1
}

/// Whether the tab titled `title` shows a glyph, for tests.
#[cfg(test)]
pub(crate) fn tab_has_icon(page: &gtk::Box, title: &str) -> bool {
    Tab::ALL
        .into_iter()
        .find(|tab| tab.title() == title)
        .and_then(|tab| tab_button(page, tab))
        .is_some_and(|button| !descendants_of_type::<gtk::Image>(&button).is_empty())
}

/// The column headers of the list shown, for tests.
#[cfg(test)]
pub(crate) fn list_headers(page: &gtk::Box) -> Vec<String> {
    let tab = shown_tab(page);
    descendants_with_class(page, tab.list_class())
        .iter()
        .flat_map(|list| descendants_with_class(list, "home-column"))
        .filter_map(|label| label.downcast::<gtk::Label>().ok())
        .map(|label| label.text().to_string())
        .collect()
}

/// The texts of the row named `name` in the list shown, for tests.
#[cfg(test)]
pub(crate) fn row_cells(page: &gtk::Box, name: &str) -> Vec<String> {
    let tab = shown_tab(page);
    let row = descendants_with_class(page, tab.list_class())
        .iter()
        .flat_map(descendants_of_type::<gtk::FlowBoxChild>)
        .find(|child| item_name(child).as_deref() == Some(name))
        .unwrap_or_else(|| panic!("the list has a row named {name}"));
    descendants_of_type::<gtk::Label>(&row)
        .iter()
        .map(|label| label.text().to_string())
        .collect()
}

/// The name, date and location cells of the row named `name` in the
/// list shown, for tests.
#[cfg(test)]
pub(crate) fn row_cell_widgets(page: &gtk::Box, name: &str) -> Vec<gtk::Widget> {
    let tab = shown_tab(page);
    let row = descendants_with_class(page, tab.list_class())
        .iter()
        .flat_map(descendants_of_type::<gtk::FlowBoxChild>)
        .find(|child| item_name(child).as_deref() == Some(name))
        .unwrap_or_else(|| panic!("the list has a row named {name}"));
    descendants_of_type::<gtk::Label>(&row)
        .into_iter()
        .map(gtk::Label::upcast)
        .collect()
}

/// The icon of the row named `name` in the list shown, for tests.
#[cfg(test)]
pub(crate) fn row_icon(page: &gtk::Box, name: &str) -> gtk::Widget {
    let tab = shown_tab(page);
    let row = descendants_with_class(page, tab.list_class())
        .iter()
        .flat_map(descendants_of_type::<gtk::FlowBoxChild>)
        .find(|child| item_name(child).as_deref() == Some(name))
        .unwrap_or_else(|| panic!("the list has a row named {name}"));
    descendants_of_type::<ArtImage>(&row)
        .into_iter()
        .next()
        .expect("a row's icon")
        .upcast()
}

/// The folder of the tile named `name`, for tests.
#[cfg(test)]
pub(crate) fn tile_folder(page: &gtk::Box, name: &str) -> gtk::Widget {
    descendants_of_type::<gtk::Overlay>(&tile_named(page, name))
        .into_iter()
        .next()
        .expect("the tile's folder")
        .upcast()
}

/// How many tiles a row of Quick access holds now, for tests.
#[cfg(test)]
pub(crate) fn tiles_per_row(page: &gtk::Box) -> u32 {
    descendants_with_class(page, "home-tiles")
        .into_iter()
        .next()
        .and_downcast::<gtk::FlowBox>()
        .map_or(0, |flow| flow.max_children_per_line())
}

/// The widgets the spacing test measures, for tests.
#[cfg(test)]
pub(crate) struct Metrics {
    pub(crate) rows: Vec<gtk::Widget>,
    pub(crate) header: gtk::Widget,
    pub(crate) pills: gtk::Widget,
    pub(crate) columns: Vec<gtk::Widget>,
    pub(crate) tiles: Vec<gtk::Widget>,
    pub(crate) first_tile_name: gtk::Widget,
    pub(crate) heading: gtk::Widget,
    pub(crate) chevron: gtk::Widget,
}

/// The widgets of `page` the spacing test measures, for tests.
#[cfg(test)]
pub(crate) fn metrics(page: &gtk::Box) -> Metrics {
    let list = descendants_with_class(page, shown_tab(page).list_class())
        .into_iter()
        .next()
        .expect("the list shown");
    let header = descendants_with_class(&list, "home-list-header")
        .into_iter()
        .next()
        .expect("the column headers");
    let tiles: Vec<gtk::Widget> = descendants_with_class(page, "home-tiles")
        .iter()
        .flat_map(descendants_of_type::<gtk::FlowBoxChild>)
        .map(gtk::FlowBoxChild::upcast)
        .collect();
    let first_tile_name = descendants_with_class(&tiles[0], "tile-name")
        .into_iter()
        .next()
        .expect("a tile's name");
    let heading = fold_button(page, Section::QuickAccess).expect("Quick access's heading");
    let chevron = descendants_of_type::<gtk::Image>(&heading)
        .into_iter()
        .next()
        .expect("the heading's chevron");
    Metrics {
        rows: descendants_of_type::<gtk::FlowBoxChild>(&list)
            .into_iter()
            .map(gtk::FlowBoxChild::upcast)
            .collect(),
        columns: descendants_with_class(&header, "home-column"),
        header,
        pills: tab_button(page, Tab::Recent).expect("the Recent pill").upcast(),
        tiles,
        first_tile_name,
        heading: heading.upcast(),
        chevron: chevron.upcast(),
    }
}

#[cfg(test)]
mod layout_tests {
    use super::file_location;

    /// A file's location is its folder, from the home folder down, with
    /// "/" between folders; a file right in the home folder is in "Home";
    /// elsewhere the folder's whole path.
    #[test]
    fn the_file_location_is_the_folder_from_home_down() {
        let home = std::path::Path::new("/home/demo");
        assert_eq!(
            file_location("file:///home/demo/Downloads/Setup%20guide.pdf", home),
            "Downloads"
        );
        assert_eq!(
            file_location("file:///home/demo/Downloads/sub/a.txt", home),
            "Downloads/sub"
        );
        assert_eq!(file_location("file:///home/demo/a.txt", home), "Home");
        assert_eq!(file_location("file:///srv/shared/a.txt", home), "/srv/shared");
    }

    /// Recent keeps no file while the desktop remembers none, and only
    /// those used within its maximum age.
    #[test]
    fn recent_follows_the_desktops_privacy_policy() {
        use super::kept_by_policy;
        use crate::app_context::RecentPolicy;
        const DAY: u64 = 86_400;
        let now = 100 * DAY;
        let off = RecentPolicy {
            remember: false,
            max_age_days: None,
        };
        let week = RecentPolicy {
            remember: true,
            max_age_days: Some(7),
        };
        let always = RecentPolicy {
            remember: true,
            max_age_days: None,
        };
        assert!(!kept_by_policy(Some(now), now, off));
        assert!(kept_by_policy(Some(now - 7 * DAY), now, week));
        assert!(!kept_by_policy(Some(now - 8 * DAY), now, week));
        assert!(
            !kept_by_policy(None, now, week),
            "an undated file is not known to be recent"
        );
        assert!(kept_by_policy(Some(1), now, always));
    }

    /// The columns keep Windows' widths while they fit, then Name
    /// narrows, then the other two, never below their narrowest.
    #[test]
    fn the_columns_narrow_name_first() {
        use super::column_widths;
        assert_eq!(column_widths(1200), (484, 298, 300));
        assert_eq!(column_widths(800), (202, 298, 300));
        let (name, date, location) = column_widths(400);
        assert_eq!(name, 140);
        assert!(
            date >= 90 && location >= 90 && date + location <= 260,
            "{date} {location}"
        );
        assert_eq!(column_widths(100), (140, 90, 90));
    }
}
