// SPDX-License-Identifier: AGPL-3.0-only
//! The command bar's menus: New, Sort, View, More options and the
//! appearance choices.
//!
//! Ports the Sort and View menus of `setup()`, the More options menu and
//! `appearanceMenu` in `v2.0.0:desktop/ui/app.js`, in their order; the New
//! menu, once `openNewMenu`, is Windows 11's. Each item runs a window or
//! application action; the choices and toggles show a check mark while
//! their action's state matches.

use ox_core::grouping::GroupBy;
use ox_core::i18n::gettext;
use ox_core::settings::{Preferences, Theme};

use crate::folder_view::grid::IconSize;
use crate::folder_view::sort_roles::SortRole;
use crate::folder_view::sorting::{SortColumn, SortDirection};
use crate::icons::Icon;
use crate::text_size::Step;
use crate::window::folder_pane::FolderView;
use crate::window::menu_popover::{MenuEntry, MenuItem};
use crate::window::this_pc_views::{ThisPcGroup, ThisPcSort};
use crate::window::window_action::WindowAction;

/// Which of the app's own items, beyond Windows 11 File Explorer's, the
/// View and Sort menus list, as Settings chooses. Every one is listed by
/// default; Pure Windows mode leaves them all out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub(in crate::window) struct MenuExtras {
    /// View > Split view ("Offer split view", VIEW-059).
    pub(in crate::window) split_view: bool,
    /// View > Folder tree and Terminal (SIDE-028, OPEN-022).
    pub(in crate::window) folder_tree_and_terminal: bool,
    /// View > Larger text, Smaller text and Reset text size.
    pub(in crate::window) text_size: bool,
    /// Sort > Folders first, and Sort > More's Permissions and User
    /// group (VIEW-017, VIEW-019).
    pub(in crate::window) sort_items: bool,
}

impl MenuExtras {
    /// What `preferences` choose.
    pub(in crate::window) fn of(preferences: &Preferences) -> Self {
        Self {
            split_view: preferences.offer_split_view,
            folder_tree_and_terminal: preferences.folder_tree_and_terminal_in_view_menu,
            text_size: preferences.text_size_in_view_menu,
            sort_items: preferences.more_sort_and_column_items,
        }
    }
}

impl Default for MenuExtras {
    fn default() -> Self {
        Self::of(&Preferences::default())
    }
}

/// Whether Windows 11 File Explorer can sort by `role` too: it has no
/// property for the Linux permission bits or the owning group, which its
/// Properties show on the Security tab instead.
const fn windows_sorts_by(role: SortRole) -> bool {
    !matches!(role, SortRole::Permissions | SortRole::Group)
}

/// A menu line that runs `action`.
fn item(label: &str, glyph: Icon, action: WindowAction) -> MenuEntry {
    MenuItem::new(label, glyph, action).into()
}

/// The New menu, which the folder background's "New…" opens too, laid
/// out as Windows 11's, with no separators and no shortcut text (VM check
/// 2026-11-22): Folder and Shortcut, then Bitmap image, Text Document and
/// Compressed (zipped) Folder, which every Windows 11 lists, with the
/// types an installed application opens among them by extension as
/// Windows sorts them (the OpenDocument types, and Rich Text Document,
/// which Windows lists only with WordPad), then the user's `templates`,
/// Linux's counterpart of further registered types (OPS-003). Every file
/// is made at once and renamed in place; Shortcut opens the link dialog
/// (OPS-004).
pub(in crate::window) fn new_menu(templates: Vec<MenuEntry>) -> Vec<MenuEntry> {
    let mut entries = vec![
        item(&gettext("Folder"), Icon::FolderAdd, WindowAction::NewFolder),
        item(&gettext("Shortcut"), Icon::Link, WindowAction::NewLink),
        item(
            &gettext("Bitmap image"),
            Icon::Image,
            WindowAction::NewBitmapImage,
        ),
    ];
    // .odp, .ods, .odt and .rtf come between .bmp and .txt.
    entries.extend(crate::window::file_ops::document_entries());
    entries.extend([
        item(
            &gettext("Text Document"),
            Icon::DocumentText,
            WindowAction::NewTextDocument,
        ),
        item(
            &gettext("Compressed (zipped) Folder"),
            Icon::FolderZip,
            WindowAction::NewCompressedFolder,
        ),
    ]);
    entries.extend(templates);
    entries
}

/// The Sort menu's item for `column`: no glyph, as Windows 11's Sort menu
/// draws none, and a dot while it is the sort.
fn column_item(column: SortColumn) -> MenuEntry {
    MenuItem::choice(
        column.label(),
        Icon::ArrowSort,
        WindowAction::Sort,
        column.as_str(),
    )
    .without_glyph()
    .into()
}

/// The Sort menu's item for `direction`.
fn direction_item(label: &str, direction: SortDirection) -> MenuEntry {
    MenuItem::choice(
        label,
        Icon::ArrowSort,
        WindowAction::Direction,
        direction.as_str(),
    )
    .without_glyph()
    .into()
}

/// The Sort menu's item for a further key (VIEW-019).
fn role_item(role: SortRole) -> MenuEntry {
    MenuItem::choice(role.label(), Icon::ArrowSort, WindowAction::Sort, role.as_str())
        .without_glyph()
        .into()
}

/// The Sort menu, laid out as Windows Explorer's: Name, Date modified and
/// Type, then More with Size and Dolphin's further keys; the direction,
/// with an item each where app.js had one that flips it; then Group by,
/// whose choices group apart from the sort (VIEW-022), and the app's own
/// Folders first. As in Windows 11, no row has a glyph: a dot marks the
/// chosen column, direction and grouping, and a check mark Folders first.
/// Without `extras.sort_items`, Folders first and the keys Windows cannot
/// sort by are left out, as Windows 11's Sort menu has neither.
pub(in crate::window) fn sort_menu(extras: MenuExtras) -> Vec<MenuEntry> {
    let mut entries: Vec<MenuEntry> = [SortColumn::Name, SortColumn::Modified, SortColumn::Type]
        .into_iter()
        .map(column_item)
        .collect();
    let mut more = vec![column_item(SortColumn::Size)];
    let roles = SortRole::ALL.into_iter();
    more.extend(
        roles
            .filter(|role| extras.sort_items || windows_sorts_by(*role))
            .map(role_item),
    );
    entries.extend([
        MenuItem::submenu(&gettext("More"), Icon::ArrowSort, WindowAction::Sort, more)
            .without_glyph()
            .into(),
        MenuEntry::Divider,
        direction_item(&gettext("Ascending"), SortDirection::Ascending),
        direction_item(&gettext("Descending"), SortDirection::Descending),
        MenuEntry::Divider,
        MenuItem::submenu(
            &gettext("Group by"),
            Icon::TextBulletList,
            WindowAction::GroupBy,
            group_by_menu(),
        )
        .without_glyph()
        .into(),
    ]);
    if extras.sort_items {
        entries.extend([
            MenuEntry::Divider,
            MenuItem::toggle(
                &ox_core::i18n::gettext("Folders first"),
                Icon::Folder,
                WindowAction::FoldersFirst,
            )
            .without_glyph()
            .into(),
        ]);
    }
    entries
}

/// This PC's Sort menu, as Windows 11's there: Name, Type and Total Size,
/// then More with Free Space, File System, Percent Full and Network
/// Location; the direction; then Group by ([`this_pc_group_by_menu`]).
/// As in the folders' Sort menu, no row has a glyph and a dot marks each
/// choice.
pub(in crate::window) fn this_pc_sort_menu() -> Vec<MenuEntry> {
    let sort_item = |column: ThisPcSort| -> MenuEntry {
        MenuItem::choice(column.title(), Icon::ArrowSort, WindowAction::Sort, column.key())
            .without_glyph()
            .into()
    };
    let mut entries: Vec<MenuEntry> = ThisPcSort::MENU.into_iter().map(sort_item).collect();
    let more = ThisPcSort::MORE.into_iter().map(sort_item).collect();
    entries.push(
        MenuItem::submenu(&gettext("More"), Icon::ArrowSort, WindowAction::Sort, more)
            .without_glyph()
            .into(),
    );
    entries.extend([
        MenuEntry::Divider,
        direction_item(&gettext("Ascending"), SortDirection::Ascending),
        direction_item(&gettext("Descending"), SortDirection::Descending),
        MenuEntry::Divider,
        MenuItem::submenu(
            &gettext("Group by"),
            Icon::TextBulletList,
            WindowAction::GroupBy,
            this_pc_group_by_menu(),
        )
        .without_glyph()
        .into(),
    ]);
    entries
}

/// This PC's Group by choices, as Windows 11's This PC lists those the
/// app has the data for: Name, Type ("Devices and drives", "Network
/// locations"), Total Size, Free Space, File System, Percent Full and
/// (None).
pub(in crate::window) fn this_pc_group_by_menu() -> Vec<MenuEntry> {
    ThisPcGroup::MENU
        .into_iter()
        .map(|group_by| {
            MenuItem::choice(
                ThisPcGroup::label(group_by),
                Icon::TextBulletList,
                WindowAction::GroupBy,
                group_by.as_str(),
            )
            .without_glyph()
            .into()
        })
        .collect()
}

/// Search options, as Windows 11 File Explorer lists them while it
/// searches (SRCH-046): All subfolders or Current folder; Date modified,
/// Kind and Size, each a submenu of its choices, and Tag while colour tags
/// are on (the app's own); then File contents. As in
/// Sort, no row has a glyph and a dot marks each choice. Windows' System
/// files, Zipped (compressed) folders and Change indexed locations are
/// left out: the app has nothing they would do. Any date, Any kind and
/// Any size, the app's own, clear a choice; they are left out while
/// choices are written into the search box, as in Windows (`in_box`,
/// SRCH-044), where a choice is cleared by editing the box.
pub(in crate::window) fn search_options_menu(in_box: bool) -> Vec<MenuEntry> {
    use crate::window::search_layout::{option_key, ALL_SUBFOLDERS, CURRENT_FOLDER};
    use ox_core::search::{DateFacet, KindFacet, SizeFacet};
    let depth = |label: &str, value: &str| -> MenuEntry {
        MenuItem::choice(label, Icon::Search, WindowAction::SearchDepth, value)
            .without_glyph()
            .into()
    };
    let choices = |labels: Vec<&'static str>, action: WindowAction| -> Vec<MenuEntry> {
        labels
            .into_iter()
            .enumerate()
            .skip(usize::from(in_box))
            .map(|(position, label)| {
                MenuItem::choice(label, Icon::Search, action, &option_key(position))
                    .without_glyph()
                    .into()
            })
            .collect()
    };
    let submenu = |label: &str, action: WindowAction, entries: Vec<MenuEntry>| -> MenuEntry {
        MenuItem::submenu(label, Icon::Search, action, entries)
            .without_glyph()
            .into()
    };
    let mut entries = vec![
        depth(&gettext("All subfolders"), ALL_SUBFOLDERS),
        depth(&gettext("Current folder"), CURRENT_FOLDER),
        MenuEntry::Divider,
        submenu(
            &gettext("Date modified"),
            WindowAction::SearchDate,
            choices(
                DateFacet::ALL.map(DateFacet::label).to_vec(),
                WindowAction::SearchDate,
            ),
        ),
        submenu(
            &gettext("Kind"),
            WindowAction::SearchKind,
            choices(
                KindFacet::ALL.map(KindFacet::label).to_vec(),
                WindowAction::SearchKind,
            ),
        ),
        submenu(
            &gettext("Size"),
            WindowAction::SearchSize,
            choices(
                SizeFacet::ALL.map(SizeFacet::label).to_vec(),
                WindowAction::SearchSize,
            ),
        ),
    ];
    // Colour tags, which Windows has not, while they are on.
    if ox_core::tags::enabled() {
        entries.push(submenu(
            &gettext("Tag"),
            WindowAction::SearchTag,
            choices(crate::folder_view::tag_option_labels(), WindowAction::SearchTag),
        ));
    }
    entries.extend([
        MenuEntry::Divider,
        MenuItem::toggle(
            &gettext("File contents"),
            Icon::Search,
            WindowAction::SearchContents,
        )
        .without_glyph()
        .into(),
    ]);
    entries
}

/// The Group by submenu: every way of grouping, the current one checked.
pub(in crate::window) fn group_by_menu() -> Vec<MenuEntry> {
    GroupBy::ALL.into_iter().map(group_item).collect()
}

/// The Group by submenu's item for `group_by`.
fn group_item(group_by: GroupBy) -> MenuEntry {
    MenuItem::choice(
        ox_core::i18n::gettext_static(group_by.label()),
        Icon::TextBulletList,
        WindowAction::GroupBy,
        group_by.as_str(),
    )
    .without_glyph()
    .into()
}

/// The View menu's item for `view`. Windows 11's View menu shows no
/// shortcut text, so neither does this one; Explorer's Ctrl+Shift+1 to 8
/// still choose the views (VIEW-009).
fn view_item(label: &str, glyph: Icon, view: FolderView) -> MenuEntry {
    MenuItem::choice(label, glyph, WindowAction::View, view.as_str()).into()
}

/// The View menu's item for a text-size `step`, whose keys (Ctrl++, Ctrl+−
/// and Ctrl+0) work without being shown, as in the rest of the menu.
fn text_size_item(label: &str, glyph: Icon, step: Step) -> MenuEntry {
    MenuItem::new(label, glyph, WindowAction::TextSize(step)).into()
}

/// The glyph of `view`'s item in the View menu, which Windows 11's View
/// button shows for the view on screen: lines in Details, the grid in
/// Small icons, and so on. A zoom step between the named icon sizes takes
/// the nearest one's.
pub(in crate::window) fn view_glyph(view: FolderView) -> Icon {
    match view {
        FolderView::Icons(size) => icon_size_glyph(crate::folder_view::gallery_view::nearest_named(size)),
        FolderView::Compact => Icon::TextColumnTwo,
        FolderView::Details => Icon::TextDescription,
        FolderView::Tiles => Icon::AppsListDetail,
        FolderView::Content => Icon::ContentView,
    }
}

/// The square the View button draws `view`'s glyph in, at which its
/// Fluent file inks what Windows' does (matched against its captures): 20
/// for Details' lines, 16 for Large icons' smaller monitor, else the
/// command's usual 18.
pub(in crate::window) fn view_glyph_size(view: FolderView) -> i32 {
    match view {
        FolderView::Details => 20,
        FolderView::Icons(size)
            if crate::folder_view::gallery_view::nearest_named(size) == IconSize::LARGE =>
        {
            16
        }
        _ => 18,
    }
}

/// The glyph Windows 11's View menu draws for `size`.
fn icon_size_glyph(size: IconSize) -> Icon {
    if size == IconSize::MEDIUM {
        Icon::ViewMedium
    } else if size == IconSize::SMALL {
        Icon::ViewSmall
    } else if size == IconSize::LARGE {
        // Windows' smaller monitor (desktop_16_regular).
        Icon::ViewLarge
    } else if size == IconSize::EXTRA_LARGE {
        // Windows' monitor (desktop_20_regular).
        Icon::ViewExtraLarge
    } else {
        Icon::RectangleLandscape
    }
}

/// The View menu, as Windows 11 File Explorer's: the icon sizes from the
/// largest, List, Details, Tiles and Content (VIEW-071); the Details pane, with a dot while it is
/// open, and the Preview pane, which takes its place; Show, with the
/// navigation pane, Compact view, item check boxes, File name extensions
/// and Hidden items; then Dolphin's Split view, Folder tree and Terminal,
/// at the top level where they were before Show existed; then the text
/// size. Settings leaves out each of the last three parts that `extras`
/// does not ask for, as Windows 11's View menu has none of them.
pub(in crate::window) fn view_menu(extras: MenuExtras) -> Vec<MenuEntry> {
    let mut entries: Vec<MenuEntry> = IconSize::NAMED
        .into_iter()
        .filter_map(|size| {
            let label = size.label()?;
            Some(view_item(label, icon_size_glyph(size), FolderView::Icons(size)))
        })
        .collect();
    entries.extend([
        view_item(
            &gettext("List"),
            view_glyph(FolderView::Compact),
            FolderView::Compact,
        ),
        view_item(
            &ox_core::i18n::pgettext("view", "Details"),
            view_glyph(FolderView::Details),
            FolderView::Details,
        ),
        view_item(
            &gettext("Tiles"),
            view_glyph(FolderView::Tiles),
            FolderView::Tiles,
        ),
        view_item(
            &gettext("Content"),
            view_glyph(FolderView::Content),
            FolderView::Content,
        ),
        MenuEntry::Divider,
        // Windows 11 marks the open pane with a dot, as Details and its
        // Preview pane are one choice there.
        MenuItem::toggle(
            &gettext("Details pane"),
            Icon::PanelRight,
            WindowAction::DetailsPane,
        )
        .with_dot_mark()
        .into(),
        // The same pane showing only the preview; choosing one closes the
        // other, as in Windows (VIEW-070).
        MenuItem::toggle(
            &gettext("Preview pane"),
            Icon::PanelRightGallery,
            WindowAction::PreviewPane,
        )
        .with_dot_mark()
        .into(),
        MenuItem::submenu(&gettext("Show"), Icon::Eye, WindowAction::Hidden, show_menu()).into(),
    ]);
    let mut panels: Vec<MenuEntry> = Vec::new();
    if extras.split_view {
        panels.push(
            MenuItem::toggle(
                &ox_core::i18n::gettext("Split view"),
                Icon::PanelRight,
                WindowAction::SplitView,
            )
            .into(),
        );
    }
    if extras.folder_tree_and_terminal {
        panels.extend([
            MenuItem::toggle(
                &gettext("Folder tree"),
                Icon::Organization,
                WindowAction::FolderTree,
            )
            .into(),
            // Dolphin's Terminal panel embeds Konsole; VTE for GTK 4 is
            // not available everywhere the app ships, so this opens the
            // desktop's terminal in the folder shown instead (OPEN-022).
            MenuItem::new(
                &gettext("Terminal"),
                Icon::WindowConsole,
                WindowAction::OpenTerminal,
            )
            .into(),
        ]);
    }
    if !panels.is_empty() {
        entries.push(MenuEntry::Divider);
        entries.extend(panels);
    }
    if extras.text_size {
        entries.extend([
            MenuEntry::Divider,
            text_size_item(&gettext("Larger text"), Icon::Add, Step::Increase),
            text_size_item(&gettext("Smaller text"), Icon::Subtract, Step::Decrease),
            text_size_item(&gettext("Reset text size"), Icon::ArrowReset, Step::Reset),
        ]);
    }
    entries
}

/// Gallery's View menu, as Windows 11 File Explorer's Gallery has it: the
/// four icon sizes, Medium icons first chosen; the Details and Preview
/// panes; and Show (HOME-031). Gallery has no other layout.
pub(in crate::window) fn gallery_view_menu() -> Vec<MenuEntry> {
    let mut entries: Vec<MenuEntry> = IconSize::NAMED
        .into_iter()
        .filter_map(|size| {
            let label = size.label()?;
            Some(view_item(label, icon_size_glyph(size), FolderView::Icons(size)))
        })
        .collect();
    entries.extend([
        MenuEntry::Divider,
        MenuItem::toggle(
            &gettext("Details pane"),
            Icon::PanelRight,
            WindowAction::DetailsPane,
        )
        .with_dot_mark()
        .into(),
        MenuItem::toggle(
            &gettext("Preview pane"),
            Icon::PanelRightGallery,
            WindowAction::PreviewPane,
        )
        .with_dot_mark()
        .into(),
        MenuItem::submenu(&gettext("Show"), Icon::Eye, WindowAction::Hidden, show_menu()).into(),
    ]);
    entries
}

/// View > Show, as Windows 11 File Explorer's: the navigation pane,
/// Compact view, item check boxes, File name extensions and Hidden items,
/// the hidden-files toggle that Ctrl+H and Folder Options change too
/// (VIEW-023), each with a check mark while on.
fn show_menu() -> Vec<MenuEntry> {
    vec![
        MenuItem::toggle(
            &gettext("Navigation pane"),
            Icon::PanelLeft,
            WindowAction::Sidebar,
        )
        .into(),
        MenuEntry::Divider,
        MenuItem::toggle(
            &gettext("Compact view"),
            Icon::ArrowAutofitHeight,
            WindowAction::CompactDensity,
        )
        .into(),
        MenuEntry::Divider,
        MenuItem::toggle(
            &gettext("Item check boxes"),
            Icon::CheckboxChecked,
            WindowAction::ItemCheckBoxes,
        )
        .into(),
        // Hidden for known file types by default, as in Windows (VIEW-069).
        MenuItem::toggle(
            &gettext("File name extensions"),
            Icon::Document,
            WindowAction::FileNameExtensions,
        )
        .into(),
        MenuItem::toggle(&gettext("Hidden items"), Icon::Eye, WindowAction::Hidden).into(),
    ]
}

/// The appearance menu's item for `theme`.
fn theme_item(label: &str, glyph: Icon, theme: Theme) -> MenuEntry {
    MenuItem::choice(label, glyph, WindowAction::Theme, theme.as_str()).into()
}

/// The three appearance choices (`appearanceMenu`).
pub(super) fn appearance_items() -> [MenuEntry; 3] {
    [
        theme_item(&gettext("Light appearance"), Icon::WeatherSunny, Theme::Light),
        theme_item(&gettext("Dark appearance"), Icon::WeatherMoon, Theme::Dark),
        theme_item(&gettext("Use system appearance"), Icon::Desktop, Theme::System),
    ]
}

/// Where the window is, for what "…" lists there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::window) enum MorePlace {
    /// A folder, or any location that is not a page: Undo and Redo, Pin
    /// or Unpin, then the selection commands.
    Folder,
    /// This PC: the network drive commands in place of Pin, as Windows
    /// 11's "…" lists them, and Properties opening the system information
    /// app.
    ThisPc,
    /// Network: the same network drive commands; its Properties, as a
    /// page's, has nothing to describe.
    Network,
}

/// Whether "…" offers Pin to Quick access for the place shown. Windows 11
/// offers it in a pinned folder too, never Unpin, which is in the
/// navigation pane's menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::window) enum FolderPin {
    /// A folder, pinned or not: "Pin to Quick access", which leaves a
    /// folder pinned already as it is.
    Unpinned,
    /// A place that cannot be pinned, such as Home or the inside of a
    /// ZIP: Pin is left out, as Windows 11 leaves it out.
    Unpinnable,
}

/// A connected network share that Disconnect network drive can end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::window) struct NetworkDrive {
    /// Its name, as the sidebar shows it.
    pub label: String,
    /// The location `win.disconnect` unmounts.
    pub uri: String,
}

/// What the "…" menu depends on: where the window is, whether the folder
/// shown is pinned or can be, what Undo and Redo would do, the connected
/// shares, whether Settings is listed and whether Settings keeps Select
/// items matching….
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag adds or leaves out one independent item of the menu"
)]
pub(in crate::window) struct MoreMenuState {
    /// Where the window is.
    pub place: MorePlace,
    /// Whether the folder shown is pinned.
    pub pin: FolderPin,
    /// Whether there is something to undo.
    pub can_undo: bool,
    /// Whether there is something to redo.
    pub can_redo: bool,
    /// The connected network shares.
    pub network_drives: Vec<NetworkDrive>,
    /// Whether the desktop has a system information app for This PC's
    /// Properties to open.
    pub system_information: bool,
    /// Whether the app's own Select items matching… is listed (the
    /// Settings switch `ownMenuCommands`, CMD-041).
    pub own_commands: bool,
    /// Whether Settings is listed after Options, while Settings hides the
    /// command bar's gear, so Settings stays a click away.
    pub settings_item: bool,
    /// Whether "…" has the app's own Select items matching… (Settings'
    /// "Show Select items matching… in the … menu").
    pub select_matching: bool,
    /// Whether "…" has the app's own "Command palette…" (Settings'
    /// "Command palette", `commandPalette`).
    pub command_palette: bool,
    /// Whether "…" offers Bulk rename…: several items are selected in a
    /// folder and Settings offers it (OPS-053).
    pub bulk_rename: bool,
    /// Whether "…" has the file organizer's Organize folder…: a local
    /// folder is shown and Settings' "File organizer rules" is on.
    pub organize: bool,
    /// Whether "…" has the app's own Analyze disk usage… for the folder
    /// shown (Settings' "Show Analyze disk usage in menus"); set only for
    /// a folder the analyzer can read.
    pub disk_usage: bool,
}

impl Default for MoreMenuState {
    /// A folder that is not pinned, with nothing to undo or redo.
    fn default() -> Self {
        Self {
            place: MorePlace::Folder,
            pin: FolderPin::Unpinned,
            can_undo: false,
            can_redo: false,
            network_drives: Vec::new(),
            system_information: false,
            own_commands: true,
            settings_item: false,
            select_matching: true,
            command_palette: true,
            bulk_rename: false,
            organize: false,
            disk_usage: false,
        }
    }
}

/// Why Disconnect network drive cannot run.
const NO_NETWORK_DRIVE: &str = crate::i18n::message_id("No network drive is connected.");

/// The More options ("…") menu, laid out as Windows 11 File Explorer's.
///
/// In a folder: Undo and Redo while each can run, named plainly as
/// Windows names them (the folder's own menu names the step); Pin to Quick access, even in a
/// pinned folder, as Windows' never offers Unpin there; Select all, Select none, Invert selection and the app's
/// Select items matching… and Analyze disk usage… (unless the menus list
/// Windows' commands only) and, with several items selected, the app's
/// Bulk rename… (OPS-053);
/// then Properties, of the selection or the folder, and Options. In This PC and Network, in Windows' order: Add a
/// network location (the connect dialog with a Type list, at a web
/// address, as Windows' wizard adds websites and FTP sites), Map network
/// drive (Windows' dialog) and Disconnect network drive, in place of Pin. Windows' Connect to a media
/// server has no `GVfs` backend to run on Linux, so it is not offered.
///
/// The rest of what "…" used to list moved where Windows has it (the
/// user's request of 2026-11-03, CMD-007): New window to the title bar's
/// window menu, Ctrl+N and a folder's "Open in new window"; Settings to
/// the bar's gear and Ctrl+,; Default
/// file explorer to Settings > Default apps; Cache this folder for search
/// to Settings > Search, the search strip and the folder's menu; the
/// appearances to Settings > Appearance; Show hidden files to View >
/// Show > Hidden items; Keyboard shortcuts, Help, License & source and
/// About this build to Settings > About, with F1 and Ctrl+? as before.
/// Map network drive is also in the navigation pane's This PC and Network
/// menus; the pane no longer has a button for it, as Windows' has none.
pub(super) fn more_menu(state: &MoreMenuState) -> Vec<MenuEntry> {
    let mut entries = match state.place {
        MorePlace::Folder => folder_commands(state),
        MorePlace::ThisPc | MorePlace::Network => network_drive_commands(&state.network_drives),
    };
    if !entries.is_empty() {
        entries.push(MenuEntry::Divider);
    }
    entries.extend([
        // No shortcut text, as Windows 11's "…" shows none; Ctrl+A still
        // selects all. The three glyphs are original icons made to match
        // Windows', blue squares included (no Fluent glyph has them).
        item(&gettext("Select all"), Icon::SelectAll24, WindowAction::SelectAll),
        item(
            &gettext("Select none"),
            Icon::SelectNone24,
            WindowAction::SelectNone,
        ),
        item(
            &gettext("Invert selection"),
            Icon::InvertSelection24,
            WindowAction::InvertSelection,
        ),
    ]);
    // The app's own, which Windows 11 does not have: left out while
    // Settings says so, as Pure Windows mode does.
    if state.own_commands && state.select_matching {
        entries.push(item(
            &gettext("Select items matching…"),
            Icon::Search,
            WindowAction::SelectMatching,
        ));
    }
    // Bulk rename, another power tool Windows lacks, for the selection,
    // with the app's own commands (CMD-041).
    if state.own_commands && state.bulk_rename && state.place == MorePlace::Folder {
        entries.push(item(
            &gettext("Bulk rename…"),
            Icon::Rename,
            WindowAction::BulkRename,
        ));
    }
    // The file organizer, which Windows 11 lacks: a local folder only,
    // and never while the menus list Windows' commands alone.
    if state.own_commands && state.organize && state.place == MorePlace::Folder {
        entries.push(item(
            &gettext("Organize folder…"),
            Icon::ArrowSwap,
            WindowAction::OrganizeFolder,
        ));
    }
    if state.own_commands && state.disk_usage && state.place == MorePlace::Folder {
        entries.push(item(
            &gettext("Analyze disk usage…"),
            Icon::HardDrive,
            WindowAction::AnalyzeDiskUsage,
        ));
    }
    entries.push(MenuEntry::Divider);
    // The app's own command palette, right above Properties; Windows 11
    // has none, so it goes with the app's own commands and its setting.
    if state.own_commands && state.command_palette {
        entries.push(item(
            &gettext("Command palette…"),
            Icon::Search,
            WindowAction::CommandPalette,
        ));
    }
    // This PC's Properties opens the system information app, as Windows'
    // opens the system's properties; without one it is left out, not
    // greyed (the user's decision, 2026-11-04).
    match (state.place, state.system_information) {
        (MorePlace::ThisPc, true) => entries.push(item(
            &gettext("Properties"),
            Icon::Wrench,
            WindowAction::SystemProperties,
        )),
        (MorePlace::ThisPc, false) => {}
        (MorePlace::Folder | MorePlace::Network, _) => {
            entries.push(item(
                &gettext("Properties"),
                Icon::Wrench,
                WindowAction::Properties,
            ));
        }
    }
    // Last, as in Windows 11's "…" menu.
    entries.push(item(
        &gettext("Options"),
        Icon::Options24,
        WindowAction::FolderOptions,
    ));
    // Windows 11's command bar has no gear; without it, Settings (and
    // Pure Windows mode in it) stays a click away here.
    if state.settings_item {
        entries.push(item(
            &gettext("OpenXplorer settings"),
            Icon::Settings,
            WindowAction::Settings,
        ));
    }
    entries
}

/// A folder's first commands: Undo and Redo while each can run, then Pin
/// or Unpin.
fn folder_commands(state: &MoreMenuState) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    // Plainly "Undo" and "Redo", as Windows 11's "…" names them; the
    // folder's own menu names the step.
    // Windows 11 draws Undo, Redo and Pin in blue.
    if state.can_undo {
        entries.push(
            MenuItem::new(&gettext("Undo"), Icon::ArrowUndo, WindowAction::Undo)
                .with_accent_glyph()
                .into(),
        );
    }
    if state.can_redo {
        // Windows 11 draws Redo as Undo's arrow turned the other way.
        entries.push(
            MenuItem::new(&gettext("Redo"), Icon::ArrowUndo, WindowAction::Redo)
                .mirrored()
                .with_accent_glyph()
                .into(),
        );
    }
    // Pin only where the place can be pinned: Windows 11 leaves it out,
    // not grayed, on Home and the other pages (reference/ref-10).
    let pin = match &state.pin {
        FolderPin::Unpinnable => return entries,
        FolderPin::Unpinned => MenuItem::new(
            &gettext("Pin to Quick access"),
            Icon::Pin,
            WindowAction::PinFolder,
        ),
    };
    if !entries.is_empty() {
        entries.push(MenuEntry::Divider);
    }
    entries.push(pin.with_accent_glyph().into());
    entries
}

/// This PC's and Network's first commands: Add a network location, Map
/// network drive and Disconnect network drive, in Windows 11's order.
fn network_drive_commands(drives: &[NetworkDrive]) -> Vec<MenuEntry> {
    // In Windows 11's order, with icons drawn to match its glyphs.
    vec![
        item(
            &gettext("Add a network location"),
            Icon::AddNetworkLocation24,
            WindowAction::AddNetworkLocation,
        ),
        item(
            &gettext("Map network drive"),
            Icon::MapNetworkDrive24,
            WindowAction::MapNetworkLocation,
        ),
        disconnect_network_drive(drives).into(),
    ]
}

/// "Disconnect network drive", which lists `drives` to disconnect, or
/// says why it cannot run while none is connected; "…" and the
/// navigation pane's This PC and Network menus share it.
pub(in crate::window) fn disconnect_network_drive(drives: &[NetworkDrive]) -> MenuItem {
    if drives.is_empty() {
        return MenuItem::new(
            &gettext("Disconnect network drive"),
            Icon::DisconnectNetworkDrive24,
            WindowAction::Disconnect,
        )
        .disabled_because(true, ox_core::i18n::gettext_static(NO_NETWORK_DRIVE));
    }
    let choices = drives
        .iter()
        .map(|drive| {
            MenuItem::with_text_target(&drive.label, Icon::Server, WindowAction::Disconnect, &drive.uri)
                .into()
        })
        .collect();
    MenuItem::submenu(
        &gettext("Disconnect network drive"),
        Icon::DisconnectNetworkDrive24,
        WindowAction::Disconnect,
        choices,
    )
}

#[cfg(test)]
mod tests {
    use gtk::glib;

    use super::*;
    use crate::window::menu_popover::MenuAction;

    /// The labels of the items of `entries` that run `action`.
    fn labels_running(entries: &[MenuEntry], action: WindowAction) -> Vec<String> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                MenuEntry::Item(item) if item.action == MenuAction::Window(action) => {
                    Some(item.label.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// "…" lists the app's Analyze disk usage… in a folder it can read,
    /// while Settings offers it and the menus list the app's own commands;
    /// never in This PC or Network.
    ///
    /// parity: PROP-039, CMD-041
    #[test]
    fn analyze_disk_usage_is_in_the_more_menu_of_a_folder() {
        let analyze = |place: MorePlace, own_commands: bool, disk_usage: bool| {
            let state = MoreMenuState {
                place,
                own_commands,
                disk_usage,
                ..MoreMenuState::default()
            };
            labels_running(&more_menu(&state), WindowAction::AnalyzeDiskUsage)
        };

        assert_eq!(analyze(MorePlace::Folder, true, true), ["Analyze disk usage…"]);
        assert!(analyze(MorePlace::Folder, true, false).is_empty());
        assert!(analyze(MorePlace::Folder, false, true).is_empty());
        assert!(analyze(MorePlace::ThisPc, true, true).is_empty());
    }

    /// "…" lists the app's Select items matching… after Invert selection
    /// only while the menus list the app's own commands, as Windows 11's
    /// "…" has Select all, Select none and Invert selection alone.
    ///
    /// parity: CMD-041, SEL-037
    #[test]
    fn select_items_matching_goes_with_the_apps_own_commands() {
        let matching = |own_commands: bool| {
            let state = MoreMenuState {
                own_commands,
                ..MoreMenuState::default()
            };
            labels_running(&more_menu(&state), WindowAction::SelectMatching)
        };
        assert_eq!(matching(true), ["Select items matching…"]);
        assert!(matching(false).is_empty());
    }

    /// "…" lists the app's "Command palette…" right above Properties
    /// while Settings keeps the command palette and the menus list the
    /// app's own commands; Pure Windows mode turns both off, which leaves
    /// Windows 11's "…" without it.
    ///
    /// parity: CMD-042
    #[test]
    fn command_palette_goes_above_properties_with_its_setting() {
        let labels = |own_commands: bool, command_palette: bool| {
            let state = MoreMenuState {
                own_commands,
                command_palette,
                ..MoreMenuState::default()
            };
            menu_labels(&more_menu(&state))
        };
        let on = labels(true, true);
        let at = on
            .iter()
            .position(|label| label == "Command palette…")
            .expect("listed while on");
        assert_eq!(on.get(at + 1).map(String::as_str), Some("Properties"));
        for (own_commands, command_palette) in [(true, false), (false, true), (false, false)] {
            assert!(
                !labels(own_commands, command_palette).contains(&"Command palette…".to_owned()),
                "own commands {own_commands}, palette {command_palette}"
            );
        }
    }

    /// This PC's Sort menu is Windows 11's there: Name, Type and Total
    /// Size, then More with Free Space, File System, Percent Full and
    /// Network Location; either way; then Group by with Name, Type, Total
    /// Size, Free Space, File System, Percent Full and (None). It has no
    /// folder keys such as Date modified or Folders first.
    ///
    /// parity: VIEW-019, VIEW-022, DEV-001
    #[test]
    fn this_pcs_sort_menu_sorts_and_groups_as_windows_does_there() {
        let menu = this_pc_sort_menu();
        let submenu = |label: &str| {
            menu.iter()
                .find_map(|entry| match entry {
                    MenuEntry::Item(item) if item.label == label => Some(item.submenu.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("a {label} submenu"))
        };
        assert_eq!(
            labels_running(&menu, WindowAction::Sort),
            ["Name", "Type", "Total Size", "More"]
        );
        assert_eq!(
            labels_running(&submenu("More"), WindowAction::Sort),
            ["Free Space", "File System", "Percent Full", "Network Location"]
        );
        assert_eq!(
            labels_running(&menu, WindowAction::Direction),
            ["Ascending", "Descending"]
        );
        assert!(labels_running(&menu, WindowAction::FoldersFirst).is_empty());
        let windows_groups = [
            "Name",
            "Type",
            "Total Size",
            "Free Space",
            "File System",
            "Percent Full",
            "(None)",
        ];
        assert_eq!(
            labels_running(&submenu("Group by"), WindowAction::GroupBy),
            windows_groups
        );
        assert_eq!(
            labels_running(&this_pc_group_by_menu(), WindowAction::GroupBy),
            windows_groups
        );
    }

    /// Folder Options is "…" > Options, as in Windows 11, and the View
    /// menu no longer opens Dolphin's display style dialog. Settings
    /// follows Options only while the command bar has no gear.
    ///
    /// parity: VIEW-020, CMD-007
    #[test]
    fn options_in_the_more_menu_opens_folder_options() {
        assert_eq!(
            labels_running(&more_menu(&MoreMenuState::default()), WindowAction::FolderOptions),
            ["Options"]
        );
        assert!(labels_running(&more_menu(&MoreMenuState::default()), WindowAction::Settings).is_empty());
        let without_gear = MoreMenuState {
            settings_item: true,
            ..MoreMenuState::default()
        };
        let entries = more_menu(&without_gear);
        assert_eq!(
            labels_running(&entries, WindowAction::Settings),
            ["OpenXplorer settings"]
        );
        assert!(
            matches!(entries.last(), Some(MenuEntry::Item(item)) if item.action == MenuAction::Window(WindowAction::Settings)),
            "after Options"
        );
        assert!(labels_running(&view_menu(MenuExtras::default()), WindowAction::FolderOptions).is_empty());
        let view_labels: Vec<String> = view_menu(MenuExtras::default())
            .iter()
            .filter_map(|entry| match entry {
                MenuEntry::Item(item) => Some(item.label.clone()),
                MenuEntry::Divider => None,
            })
            .collect();
        assert!(!view_labels.iter().any(|label| label.contains("display style")));
    }

    /// Every label of `entries` and their submenus, in order.
    fn all_labels(entries: &[MenuEntry]) -> Vec<String> {
        let mut labels = Vec::new();
        for entry in entries {
            if let MenuEntry::Item(item) = entry {
                labels.push(item.label.clone());
                labels.extend(all_labels(&item.submenu));
            }
        }
        labels
    }

    /// The View and Sort menus list the app's own items by default, and
    /// none at Pure Windows mode's values, as Windows 11 File Explorer's
    /// menus have none: no Split view, Folder tree, Terminal or text size,
    /// no Folders first, and in Sort > More no key Windows cannot sort by.
    ///
    /// parity: VIEW-059, VIEW-017, VIEW-019
    #[test]
    fn windows_values_leave_the_app_s_own_view_and_sort_items_out() {
        let own_view_items = [
            "Split view",
            "Folder tree",
            "Terminal",
            "Larger text",
            "Smaller text",
            "Reset text size",
        ];
        let own_sort_items = ["Folders first", "Permissions", "User group"];
        let windows = MenuExtras {
            split_view: false,
            folder_tree_and_terminal: false,
            text_size: false,
            sort_items: false,
        };
        let view = all_labels(&view_menu(MenuExtras::default()));
        let sort = all_labels(&sort_menu(MenuExtras::default()));
        for label in own_view_items {
            assert!(view.iter().any(|shown| shown == label), "View lists {label}");
        }
        for label in own_sort_items {
            assert!(sort.iter().any(|shown| shown == label), "Sort lists {label}");
        }
        let view = all_labels(&view_menu(windows));
        let sort = all_labels(&sort_menu(windows));
        for label in own_view_items {
            assert!(
                !view.iter().any(|shown| shown == label),
                "View leaves out {label}"
            );
        }
        for label in own_sort_items {
            assert!(
                !sort.iter().any(|shown| shown == label),
                "Sort leaves out {label}"
            );
        }
        assert_eq!(
            view.last().map(String::as_str),
            Some("Hidden items"),
            "View ends with Show, as Windows' does: {view:?}"
        );
        for label in ["Date created", "File extension", "Owner", "Link destination"] {
            assert!(
                sort.iter().any(|shown| shown == label),
                "Sort > More keeps {label}"
            );
        }
        let without_split = MenuExtras {
            split_view: false,
            ..MenuExtras::default()
        };
        let view = all_labels(&view_menu(without_split));
        assert!(!view.iter().any(|label| label == "Split view"));
        assert!(view.iter().any(|label| label == "Folder tree"));
    }

    /// The labels of `entries`, "-" for a divider.
    fn menu_labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => item.label.clone(),
                MenuEntry::Divider => "-".to_owned(),
            })
            .collect()
    }

    /// "…" leaves out what cannot run where Windows 11 leaves it out,
    /// rather than graying it (reference/ref-10 and Windows 11's Home):
    /// Pin to Quick access where the place cannot be pinned, as Home, and
    /// the app's own Select items matching… while Pure Windows mode
    /// turns it off. A folder lists Windows' items in Windows'
    /// groups.
    ///
    /// parity: CMD-007, HOME-012
    #[test]
    fn the_more_menu_leaves_out_what_windows_hides() {
        assert_eq!(
            menu_labels(&more_menu(&MoreMenuState::default())),
            [
                "Pin to Quick access",
                "-",
                "Select all",
                "Select none",
                "Invert selection",
                "Select items matching…",
                "-",
                "Command palette…",
                "Properties",
                "Options"
            ]
        );
        let home = MoreMenuState {
            pin: FolderPin::Unpinnable,
            select_matching: false,
            command_palette: false,
            ..MoreMenuState::default()
        };
        assert_eq!(
            menu_labels(&more_menu(&home)),
            [
                "Select all",
                "Select none",
                "Invert selection",
                "-",
                "Properties",
                "Options"
            ]
        );
        let windows_folder = MoreMenuState {
            select_matching: false,
            ..MoreMenuState::default()
        };
        assert!(!menu_labels(&more_menu(&windows_folder)).contains(&"Select items matching…".to_owned()));
    }

    /// Disconnect network drive lists each connected share, running
    /// `win.disconnect` on it, and is disabled, saying why, while none is.
    ///
    /// parity: CMD-007, DEV-006
    #[test]
    fn disconnect_network_drive_lists_the_connected_shares_or_says_why_not() {
        let find = |entries: Vec<MenuEntry>| {
            entries.into_iter().find_map(|entry| match entry {
                MenuEntry::Item(item) if item.label == "Disconnect network drive" => Some(item),
                _ => None,
            })
        };
        let state = MoreMenuState {
            place: MorePlace::ThisPc,
            ..MoreMenuState::default()
        };
        let none = find(more_menu(&state)).expect("This PC has it");
        assert!(none.submenu.is_empty());
        assert_eq!(none.disabled_reason, Some("No network drive is connected."));

        let state = MoreMenuState {
            network_drives: vec![NetworkDrive {
                label: "Backup (S:)".to_owned(),
                uri: "smb://fileserver/backup".to_owned(),
            }],
            ..state
        };
        let some = find(more_menu(&state)).expect("This PC has it");
        let choices: Vec<(String, MenuAction, Option<String>)> = some
            .submenu
            .iter()
            .filter_map(|entry| match entry {
                MenuEntry::Item(item) => Some((
                    item.label.clone(),
                    item.action,
                    item.target.as_ref().and_then(glib::Variant::get::<String>),
                )),
                MenuEntry::Divider => None,
            })
            .collect();
        assert_eq!(
            choices,
            [(
                "Backup (S:)".to_owned(),
                MenuAction::Window(WindowAction::Disconnect),
                Some("smb://fileserver/backup".to_owned())
            )]
        );
        assert!(
            find(more_menu(&MoreMenuState::default())).is_none(),
            "a folder has Pin instead"
        );
    }
}
