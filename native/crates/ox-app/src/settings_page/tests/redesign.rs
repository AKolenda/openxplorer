// SPDX-License-Identifier: AGPL-3.0-only
//! The settings layout of the 2026-10 mockup: nine pages, one line per
//! setting with its details in an ⓘ bubble, folded groups for what is
//! rarely changed, and a search that shows the matches of every page.
//! The layout moves the settings; it adds and removes none.

use gtk::glib;
use gtk::glib::translate::IntoGlib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::super::group::SettingsGroup;
use super::super::pages::{Category, SettingsView};
use super::super::row::SettingRow;
use super::super::section::SettingsSection;
use super::SettingsTest;
use crate::test_support::harness::{descendants, wait_until};

/// Every setting row before the settings were rearranged, by its title
/// then, and the row that offers it now, then the rows added since and the
/// rows of the commands that came from the command bar's "…" menu
/// (CMD-007), by their menu labels.
const MOVED_ROWS: [(&str, &str); 77] = [
    ("Theme", "Theme"),
    ("Text size", "Text size"),
    ("Use the desktop font", "Use the desktop font"),
    ("Right-click menu", "Right-click menu"),
    (
        "Buttons in the right-click menu",
        "Buttons in the right-click menu",
    ),
    ("Show previews", "Show previews"),
    (
        "Show previews in network folders",
        "Show thumbnails in network folders",
    ),
    ("Skip previews of large files", "Skip very large files"),
    ("Preview pictures", "Pictures"),
    ("Preview videos", "Videos"),
    ("Preview documents and other files", "Documents and other files"),
    (
        "Show the number of items in folders",
        "Show the number of items in folders",
    ),
    ("Compact view", "Compact view"),
    ("Relative dates", "Relative dates (Today, Yesterday)"),
    (
        "Remember each folder's view",
        "Remember each folder's view settings",
    ),
    ("Selection marker", "Item check boxes"),
    (
        "Show check boxes only while Ctrl is held",
        "Show check boxes only while Ctrl is held",
    ),
    ("Expandable folders", "Expandable folders in Details"),
    ("Sidebar and column widths", "Sidebar and column widths"),
    ("Hide expand arrows", "Hide expand arrows in the sidebar"),
    ("Folders to index", "Indexed folders"),
    (
        "Index pinned folders automatically",
        "Index pinned folders automatically",
    ),
    (
        "Index frequently opened folders (experimental)",
        "Index frequently opened folders (experimental)",
    ),
    ("Watch folders for live changes", "Watch folders for changes"),
    (
        "Network / fallback checks",
        "Check network and unwatched folders every",
    ),
    ("Calculate folder sizes", "How sizes are counted"),
    (
        "When replacing a file, move the old one to the Recycle Bin",
        "When replacing a file, move the old one to the Recycle Bin",
    ),
    ("How sizes are counted", "How sizes are counted"),
    ("Include Show in folder", "Also handle “Show in folder”"),
    (
        "Also handle Open and Save dialogs",
        "Also handle Open and Save dialogs",
    ),
    ("Also open ZIP files", "Also open ZIP files"),
    ("Folders", "Folders"),
    ("SMB links", "Network (SMB) links"),
    ("ZIP files", "Open ZIP files from other apps with OpenXplorer"),
    ("Brave and other apps", "“Show in folder” from browsers and apps"),
    ("Apps' Open and Save dialogs", "Other apps' Open and Save dialogs"),
    ("Troubleshooting", "Setup help for Zorin and Brave"),
    ("Restore previous", "Restore the previous file handlers"),
    ("Restore ZIP handler", "Give ZIP files back to the previous app"),
    ("Disable Show in folder", "Turn off Show in folder"),
    ("Super+E opens OpenXplorer", "Super+E opens OpenXplorer"),
    (
        "Restore Open and Save dialogs",
        "Turn off OpenXplorer's Open and Save dialogs",
    ),
    ("Open windows", "Open windows"),
    ("New window", "New window"),
    (
        "Open folders from other apps in a new window",
        "Folders from other apps open in a new window",
    ),
    (
        "Show full path in the title bar",
        "Display the full path in the title bar",
    ),
    ("Open new tabs", "New tabs open"),
    ("Open new windows at", "Open OpenXplorer to"),
    (
        "Restore previous tabs at startup",
        "Reopen my tabs when OpenXplorer starts",
    ),
    ("Open new windows in split view", "Open new windows in split view"),
    (
        "Switch between split panes with Tab",
        "Tab key switches between split panes",
    ),
    ("Show full path in the address bar", "Show the full path"),
    (
        "Make the address bar editable in new windows",
        "Type addresses instead of breadcrumbs in new windows",
    ),
    ("Open archives as folders", "Open archives as folders"),
    ("Open ZIP files", "Double-clicking a ZIP"),
    (
        "Ask before moving items to the Recycle Bin",
        "Moving items to the Recycle Bin",
    ),
    ("Ask before deleting permanently", "Deleting permanently"),
    ("Ask before emptying the Recycle Bin", "Emptying the Recycle Bin"),
    (
        "Ask whether to run programs and scripts",
        "Running programs and scripts",
    ),
    (
        "Ask before closing a window with several tabs",
        "Closing a window with several tabs",
    ),
    ("Move tabs between windows", "Move tabs between windows"),
    ("Drag files into other apps", "Drag files into other apps"),
    ("Drop files on folders", "Drop files on folders"),
    (
        "Use Linux Downloads in Brave",
        "Brave saves to my Linux Downloads folder",
    ),
    ("Check for updates", "Check for updates"),
    ("Paste pictures as new files", "Paste pictures as new files"),
    ("Also copy paths as text", "Also copy paths as text"),
    (
        "Check for updates automatically",
        "Check for updates automatically",
    ),
    (
        "Show the Update button in the command bar",
        "Show update notices in the window",
    ),
    ("OpenXplorer · License & source", "OpenXplorer · License & source"),
    ("Cache this folder for search", "Cache this folder for search"),
    ("Show the search filter bar", "Show the search filter bar"),
    (
        "Show more items in the navigation pane",
        "Show more items in the navigation pane",
    ),
    (
        "Show more items in the tab menu",
        "Show more items in the tab menu",
    ),
    ("Keyboard shortcuts", "Keyboard shortcuts"),
    ("Help", "Help"),
    (
        "Shift+F10 opens the classic menu",
        "Shift+F10 opens the classic menu",
    ),
];

/// Every row of every page.
fn every_row(settings: &SettingsTest) -> Vec<SettingRow> {
    let sections = Category::ALL.map(|category| settings.page.category_section(category));
    sections.iter().flat_map(SettingsSection::rows).collect()
}

/// The folded group titled `title`.
fn folded_group(settings: &SettingsTest, title: &str) -> SettingsGroup {
    let groups = descendants::<SettingsGroup>(&settings.page);
    groups
        .into_iter()
        .filter(SettingsGroup::is_folded)
        .find(|group| {
            descendants::<gtk::Label>(group)
                .iter()
                .any(|label| label.text() == title)
        })
        .unwrap_or_else(|| panic!("Settings folds {title:?}"))
}

/// The title of a folded group, which opens and closes it.
fn fold_button(group: &SettingsGroup) -> gtk::Button {
    descendants::<gtk::Button>(group)
        .into_iter()
        .find(|button| button.has_css_class("group-fold"))
        .expect("a folded group has a title to click")
}

/// The pages are the mockup's, and every setting row of the earlier
/// layout is on one of them, found by its earlier name too: none was
/// left out, and the only rows added are those of the commands that left
/// the "…" menu, Search's "Show the search filter bar" (SRCH-046),
/// "Shift+F10 opens the classic menu" (CMD-013), About's "Show the Update
/// button in the command bar" (UPD-001), Home's "Open Quick access on
/// Home" (HOME-012), and the two switches that keep the app's own
/// items in the navigation pane and tab menu (SIDE-034, TAB-060), and the
/// Folder views rows of the folder options Windows users look for in
/// settings: hidden files, file name extensions and Folder Options itself.
///
/// parity: SET-019
#[gtk::test]
fn every_setting_of_the_earlier_layout_is_on_one_of_the_new_pages() {
    let settings = SettingsTest::open();
    let titles: Vec<&str> = Category::ALL.iter().map(|category| category.title()).collect();
    assert_eq!(
        titles,
        [
            "General",
            "Appearance",
            "Menus & shortcuts",
            "Files & folders",
            "ZIP & archives",
            "Confirmations",
            "Search",
            "Default apps",
            "About"
        ]
    );
    let rows = every_row(&settings);
    // "Open Quick access on Home" came later, and so did the rows of the
    // folder options Windows users look for in settings, and icons from
    // Windows icon files (LOOK-030).
    let added_since = [
        "Use system icons",
        "Keep original icons in the sidebar",
        "Icons from Windows icon files",
        "Windows icon files",
        "Windows symbol font",
        "Windows Explorer icons folder",
        "Use system window decorations",
        "Open Quick access on Home",
        "Show hidden files, folders, and drives",
        "Hide extensions for known file types",
        "Folder Options",
        "Preload folders on hover",
        // File icons (LOOK-029).
        "Folder icon",
        "ZIP archive icon",
        "Document icon",
        "Text file icon",
        "Spreadsheet icon",
        "Picture icon",
        "Video icon",
        "Music icon",
        "Code icon",
        "File name endings",
        // Previous Versions' Restore as Windows', off by default.
        "Restore over the original (Windows)",
        // Search words from an extension's start, as Windows', off by default.
        "Match words at the start of file extensions (like Windows)",
        // Owner choices with a Windows value, and the Linux name
        // characters (#116, #227, #273, #191, #382, #212).
        "Show all search matches (like Windows)",
        "Neutral selection colors (like Windows)",
        "Show Recent files in the navigation pane",
        "Connect to shares opened by other apps right away (like Windows)",
        "Keep Open/Save dialogs modal on GNOME (like Windows)",
        "Allow Linux file name characters when renaming",
        "Add “ - Shortcut” to new shortcuts",
        // The Details view's sort arrow (VIEW-014).
        "Column header style",
        // The line under the column titles, which Windows 11 has not.
        "Show a line under column titles",
        // Name at Windows' 256 pixels instead of filling the room.
        "Name column starts at Windows' width (256 px)",
        // The owner's opt-in for Windows' permanent delete on removable
        // drives (OPS-018).
        "Delete files on removable drives permanently (like Windows)",
        // Opening installed apps' launchers (OPEN-029).
        "Run installed apps' launchers on double-click",
        // The choice of Windows 11's F6 order (ACC-015).
        "F6 moves like Windows",
        // The app's own keys, which Windows lacks (CMD-032, SET-020).
        "Keep OpenXplorer's extra keyboard shortcuts",
        // One switch for every setting with a Windows value (SET-020).
        "Pure Windows mode",
        // Whether the main keyboard's Ctrl+plus and Ctrl+minus change the
        // text size, a line of the switch above (SET-020).
        "Ctrl+plus and Ctrl+minus change text size",
        // Whether the GitHub star prompt may pop up (UPD-023, SET-020).
        "Ask for a GitHub star",
        // Properties windows at one size, as Windows' (PROP-001, SET-020).
        "Keep Properties windows a fixed size (like Windows)",
        // The letters of mapped network folders, which can be turned off.
        "Show letters on mapped network folders",
        // The owner's Select items matching… in "…", which can be turned
        // off for Windows' menu (CMD-007).
        "Show Select items matching… in the … menu",
        // The owner's address bar history button, which Windows lacks
        // (NAV-043, SET-020).
        "Show the address bar's history button",
        // Carrying the settings to another computer.
        "Export settings",
        "Import settings",
        // Text hinted to whole pixels (LOOK-032).
        "Sharper text",
        // The app's own commands in the menus, off for Windows' (CMD-041).
        "Show OpenXplorer's own commands in menus",
        // Service actions, also offered while the menus list Windows'
        // commands only (CMD-041).
        "Service actions",
        // Differences from Windows that Pure Windows mode turns off.
        "Show more items in the navigation pane menus",
        "Confirm finished actions with a short message",
        "Details pane options menu",
        "Search options write into the search box",
        "Show a search field in Open with",
        // The app's own extras, each off in Pure Windows mode (SET-020).
        "Middle-click the new tab button to duplicate the current tab",
        "Double-click a tab to duplicate it",
        "Show a Places button while the navigation pane is hidden",
        "Mark tabs that show a previous version",
        "Show the Settings button in the command bar",
        "Show more in the status bar",
        "Mark items you can't change with a lock",
        "Sort folder shortcuts with folders",
        // The app's own View, Sort and column titles' items, which Pure
        // Windows mode leaves out, and split view itself (SET-020).
        "Offer split view",
        "Show text size in the View menu",
        "Show Folder tree and Terminal in the View menu",
        "Show more items in the Sort and column menus",
        // New folder with selection and Add action… (OPS-052, CMD-024).
        "Commands from other Linux file managers",
        // Menus that slide and fade in, off as in Windows 11 (LOOK-019).
        "Animate menus when they open",
        // Checked copies and the copy speed limit, which Windows lacks.
        "Verify copied files",
        "Copy speed limit",
        // The prompt to make the app the default file explorer, off in
        // Pure Windows mode.
        "Ask to make OpenXplorer the default file explorer",
        // The command palette, which Windows 11 lacks (CMD-042).
        "Command palette",
        // Git status and the branch in repositories, off in Pure Windows
        // mode, as Windows has neither.
        "Show Git status and branch in repositories",
        // Tabs saved under a name, off in Pure Windows mode (TAB-061).
        "Named tab sessions",
        // Bulk rename, a power tool Windows lacks (OPS-053).
        "Offer Bulk Rename for multiple selected items",
        // The file organizer, a power tool Windows lacks (SET-020).
        "File organizer rules",
        // The app's own Analyze disk usage… (PROP-039).
        "Show Analyze disk usage in menus",
        // Colour tags (`ox_core::tags`).
        "Colour tags",
        // Space's quick preview, kept in Pure Windows mode (ui-spec §1.2).
        "Press Space to quick-preview files",
        // The custom keyboard shortcuts' page, and whether they work, off
        // in Pure Windows mode.
        "Customize keyboard shortcuts",
        "Use custom keyboard shortcuts",
        "Return to the previous folder when disconnecting a mount",
        // Icon views' spacing, Windows 11's in Pure Windows mode.
        "Icon grid spacing",
        // Folder icons kept in the folder's .directory, off in Pure
        // Windows mode.
        "Keep custom folder icons in the folder",
        // Dolphin's double-click on empty space, nothing in Pure Windows
        // mode, as in Windows.
        "Double-click on empty space",
        // Passwords for new ZIP and 7z archives, and Compress to opening
        // the Create archive dialog, both off in Pure Windows mode.
        "Ask for a password when compressing to ZIP or 7z",
        "Compress to opens the Create archive dialog",
        // The app stays loaded after its last window, as Windows
        // Explorer always runs (PERF-009).
        "Keep OpenXplorer ready",
    ];
    for title in added_since {
        settings.row(title);
    }
    assert_eq!(
        rows.len(),
        MOVED_ROWS.len() + added_since.len(),
        "as many rows as before, and the ones added since"
    );
    for (earlier, now) in MOVED_ROWS {
        let row = settings.row(now);
        settings.page.search(earlier);
        assert!(row.get_visible(), "{earlier:?} still finds {now:?}");
    }
}

/// Each row is one line; what it used to say under its name is in the
/// bubble of the ⓘ after the name, which screen readers read as the ⓘ's
/// description.
///
/// parity: SET-019
#[gtk::test]
fn each_setting_is_one_line_with_its_details_in_the_info_bubble() {
    let settings = SettingsTest::open();
    for row in every_row(&settings) {
        let text = row.text();
        // A help row, with nothing to change, shows its text under its
        // title instead (SettingRow::new_help).
        if row.shown_description() == ox_core::i18n::gettext(text.description) {
            continue;
        }
        let info = row.info();
        assert_eq!(info.is_some(), !text.description.is_empty(), "{}", text.title);
        if let Some(info) = info {
            assert!(
                info.details().starts_with(text.description),
                "{}: {}",
                text.title,
                info.details()
            );
        }
        let lines = descendants::<gtk::Label>(&row);
        let description = lines
            .iter()
            .find(|label| label.has_css_class("setting-description"));
        assert!(
            description.is_none_or(|label| !label.get_visible() || label.text() != text.description),
            "{} does not repeat its details under its name",
            text.title
        );
    }
}

/// The ⓘ opens its bubble when the keyboard reaches it or it is clicked,
/// and Escape closes it. The bubble is a surface of its own, so the
/// page's scrolled area and the window's edge never cut it off.
///
/// parity: SET-019
#[gtk::test]
fn the_info_bubble_opens_on_hover_and_from_the_keyboard_on_its_own_surface() {
    let settings = SettingsTest::open();
    let row = settings.row("Tab key switches between split panes");
    let info = row.info().expect("the row has details");
    let popover = info.popover();
    assert!(
        popover
            .native()
            .is_some_and(|native| native.upcast::<gtk::Widget>() == *popover.upcast_ref::<gtk::Widget>()),
        "the bubble is a surface of its own"
    );
    assert!(!info.is_open());
    // The page scrolls to what the keyboard reaches once it is laid out.
    crate::test_support::harness::wait_for_frames(&settings.test.window, 3);

    // Focus moved by the app, not the keyboard, opens nothing.
    settings.test.window.set_focus_visible(false);
    assert!(info.widget().grab_focus());
    assert!(!info.is_open(), "only the keyboard opens it");
    settings.page.focus_search();
    // Tab: the keyboard brings the focus here.
    settings.test.window.set_focus_visible(true);
    assert!(info.widget().grab_focus());
    wait_until("the bubble to open on focus", || info.is_open());
    let escape = gtk::gdk::Key::Escape;
    let controllers = info.widget().observe_controllers();
    let keys = controllers
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .filter_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok());
    for keys in keys {
        keys.emit_by_name::<bool>(
            "key-pressed",
            &[&escape.into_glib(), &0_u32, &gtk::gdk::ModifierType::empty()],
        );
    }
    wait_until("Escape to close the bubble", || !info.is_open());

    // The pointer, with the keyboard elsewhere.
    settings.page.focus_search();
    info.widget().emit_clicked();
    assert!(!info.is_open(), "a click does not open the bubble");
    assert!(
        !info.widget().gets_focus_on_click(),
        "a click leaves the keyboard alone"
    );
    let motion = controllers
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .find_map(|controller| controller.downcast::<gtk::EventControllerMotion>().ok())
        .expect("the ⓘ follows the pointer");
    motion.emit_by_name::<()>("enter", &[&5.0_f64, &5.0_f64]);
    wait_until("the bubble to open on hover", || info.is_open());
    motion.emit_by_name::<()>("leave", &[]);
    wait_until("the bubble to close when the pointer leaves", || !info.is_open());
    let text = descendants::<gtk::Label>(popover);
    assert!(text
        .iter()
        .any(|label| label.text().contains("Tab moves keyboard focus")));
}

/// Previews are folded away: the group shows its title until it is
/// clicked. A search that finds one of its rows opens it while the search
/// lasts, and ending the search folds it again; a group the user opened
/// stays open.
///
/// parity: SET-019
#[gtk::test]
fn rarely_changed_settings_are_folded_until_opened_or_found() {
    let settings = SettingsTest::open();
    let previews = folded_group(&settings, "Previews and thumbnails");
    let pictures = settings.row("Pictures");
    assert!(!previews.shows_rows(), "folded at first");

    settings.page.search("pictures");
    assert!(previews.shows_rows(), "the search opens it");
    assert!(pictures.is_visible());
    settings.page.search("");
    assert!(!previews.shows_rows(), "folded again after the search");

    fold_button(&previews).emit_clicked();
    assert!(previews.shows_rows(), "a click opens it");
    settings.page.search("zoom");
    settings.page.search("");
    assert!(previews.shows_rows(), "opened by the user, it stays open");
    let toggle = fold_button(&previews);
    assert_eq!(toggle.label(), None);
    for title in ["Dragging tabs and files", "Undo and troubleshooting"] {
        assert!(!folded_group(&settings, title).shows_rows(), "{title} is folded");
    }
}

/// A search shows the matches of every page on one page of results, each
/// under its page's name, so nobody has to go through the pages to find
/// them. The list of pages stays, with no page chosen; ending the search
/// chooses the page shown before and puts every page back.
///
/// parity: SET-019, SET-004
#[gtk::test]
fn the_search_shows_results_from_every_page() {
    let settings = SettingsTest::open();
    let imp = settings.page.imp();
    let pages = &imp.pages;
    settings
        .page
        .show_view(SettingsView::Category(Category::Appearance));

    settings.page.search("breadcrumbs");

    assert_eq!(pages.visible_child_name().as_deref(), Some("search-results"));
    assert!(imp.category_list.is_visible(), "the pages stay listed");
    assert_eq!(settings.listed_categories(), Category::ALL);
    assert_eq!(settings.chosen_category(), None, "no page is chosen");
    assert_eq!(settings.result_categories(), [Category::General]);
    settings.page.search("show");
    let found = settings.result_categories();
    assert!(found.len() > 1, "matches on several pages: {found:?}");
    let results = imp.results.get().expect("a results page").clone();
    for category in &found {
        let section = settings.page.category_section(*category);
        assert!(
            section.is_ancestor(&results),
            "{} is among the results",
            category.title()
        );
        let titles = descendants::<gtk::Label>(&section);
        assert!(titles.iter().any(|label| label.text() == category.title()));
    }
    assert!(imp.match_count().is_visible());
    assert!(
        imp.match_count().is_ancestor(&*imp.pages),
        "the count heads the results, not the left side"
    );
    for row in settings.page.category_rows() {
        let shown: Vec<String> = descendants::<gtk::Label>(&row)
            .into_iter()
            .filter(WidgetExt::is_visible)
            .map(|label| label.text().to_string())
            .collect();
        assert_eq!(shown, [row.category().title()], "no count beside a page's name");
    }

    settings.page.search("");

    assert_eq!(settings.chosen_category(), Some(Category::Appearance));
    assert_eq!(pages.visible_child_name().as_deref(), Some("appearance"));
    for category in Category::ALL {
        let section = settings.page.category_section(category);
        assert!(
            !section.is_ancestor(&results),
            "{} is on its own page",
            category.title()
        );
    }
}

/// A row is one line high however long its title, with room to spare:
/// a title too long for the row ends in "…" rather than taking a line a
/// word.
///
/// parity: SET-019
#[gtk::test]
fn a_row_is_one_line_high_whatever_its_title() {
    let settings = SettingsTest::open();
    let short = settings.row("New window");
    let long = settings.row("Folders from other apps open in a new window");
    let (short_height, ..) = short.measure(gtk::Orientation::Vertical, 760);
    let (long_height, ..) = long.measure(gtk::Orientation::Vertical, 760);
    assert!(
        long_height <= short_height,
        "a long title takes no more room: {long_height} > {short_height}"
    );
    for row in every_row(&settings) {
        let titles = descendants::<gtk::Label>(&row);
        let title = titles
            .iter()
            .find(|label| label.has_css_class("setting-title"))
            .expect("a row has a title");
        assert!(!title.wraps(), "{} stays on one line", row.text().title);
    }
}

/// Choosing a page in the list during a search ends the search and opens
/// that page, so nobody has to empty the search box first.
///
/// parity: SET-019
#[gtk::test]
fn choosing_a_page_during_a_search_ends_it_and_opens_the_page() {
    let settings = SettingsTest::open();
    let imp = settings.page.imp();
    settings
        .page
        .show_view(SettingsView::Category(Category::Appearance));
    settings.page.search("zoom");
    assert_eq!(settings.chosen_category(), None);

    let row = settings
        .page
        .category_list_row(Category::Confirmations)
        .expect("Confirmations is listed");
    imp.category_list.select_row(Some(&row));

    assert_eq!(imp.search_entry.text(), "", "the search is emptied");
    assert!(!imp.match_count().is_visible());
    assert_eq!(
        settings.page.view(),
        SettingsView::Category(Category::Confirmations)
    );
    assert_eq!(settings.chosen_category(), Some(Category::Confirmations));
    assert_eq!(
        imp.pages.visible_child_name().as_deref(),
        Some(Category::Confirmations.as_str())
    );
    let results = imp.results.get().expect("a results page");
    assert!(results.first_child().is_none(), "every page is back on its own");
}

/// A bubble open when its page is left, the pointer still on its ⓘ, is
/// closed then, so it does not come back on its own when the page shows
/// again, with no pointer on it to close it.
///
/// parity: SET-019
#[gtk::test]
fn a_bubble_closes_when_its_page_is_left() {
    let settings = SettingsTest::open();
    settings.page.show_view(SettingsView::Category(Category::General));
    let row = settings.row("Tab key switches between split panes");
    assert!(row.is_ancestor(&settings.page.category_section(Category::General)));
    let info = row.info().expect("the row has details");
    let controllers = info.widget().observe_controllers();
    let motion = controllers
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .find_map(|controller| controller.downcast::<gtk::EventControllerMotion>().ok())
        .expect("the ⓘ follows the pointer");
    // The pointer only reaches what is on screen.
    settings.page.scroll_to(info.widget().upcast_ref());
    crate::test_support::harness::wait_for_frames(&settings.test.window, 3);
    motion.emit_by_name::<()>("enter", &[&5.0_f64, &5.0_f64]);
    wait_until("the bubble to open on hover", || info.is_open());

    settings
        .page
        .show_view(SettingsView::Category(Category::Appearance));
    settings.page.show_view(SettingsView::Category(Category::General));
    crate::test_support::harness::wait_for_frames(&settings.test.window, 4);

    assert!(
        !info.is_open(),
        "the bubble stays closed when General shows again"
    );
}

/// A page chosen with a click in the list opens no ⓘ bubble. A click used
/// to activate the row too, which moved the keyboard onto the page's
/// first ⓘ (Appearance's Text size) and opened a bubble that stayed until
/// the window lost focus. Now a click only chooses the page, and even
/// Enter, which does move the keyboard into the page, opens a bubble only
/// when the keyboard is in use.
///
/// parity: SET-019
#[gtk::test]
fn choosing_a_page_with_a_click_opens_no_bubble() {
    let settings = SettingsTest::open();
    settings.page.show_view(SettingsView::Category(Category::General));
    let imp = settings.page.imp();
    assert!(
        !imp.category_list.activates_on_single_click(),
        "a click only chooses a page"
    );
    let open_bubbles = |category: Category| -> Vec<String> {
        settings
            .page
            .category_section(category)
            .rows()
            .iter()
            .filter(|row| {
                row.info()
                    .is_some_and(super::super::info_bubble::InfoBubble::is_open)
            })
            .map(|row| row.text().title.to_owned())
            .collect()
    };
    for category in [Category::Appearance, Category::FilesAndFolders, Category::General] {
        let row = settings.page.category_list_row(category).expect("listed");
        settings.test.window.set_focus_visible(false);
        // What a click does now: choose the row.
        row.grab_focus();
        imp.category_list.select_row(Some(&row));
        crate::test_support::harness::wait_for_frames(&settings.test.window, 4);
        assert_eq!(settings.page.view(), SettingsView::Category(category));
        let focus = GtkWindowExt::focus(&settings.test.window).expect("something has focus");
        assert!(
            focus.is_ancestor(&*imp.category_list) || focus == row.clone().upcast::<gtk::Widget>(),
            "{}: the keyboard stays in the list",
            category.title()
        );
        assert!(open_bubbles(category).is_empty(), "{}", category.title());

        // A double click, or focus moved in without the keyboard.
        row.emit_activate();
        crate::test_support::harness::wait_for_frames(&settings.test.window, 4);
        assert!(
            open_bubbles(category).is_empty(),
            "{}: {:?}",
            category.title(),
            open_bubbles(category)
        );
    }
}

/// The search finds settings by the words people use for them, not only
/// by the words the settings use, and those words find only what they
/// mean: "dark mode" finds Theme alone, the arrow words only the three
/// settings with arrows.
///
/// parity: SET-004
#[gtk::test]
fn the_search_finds_settings_by_the_words_people_use() {
    let settings = SettingsTest::open();
    let arrows = [
        "Hide expand arrows in the sidebar",
        "Column header style",
        "Expandable folders in Details",
    ];
    let cases: [(&str, &[&str]); 14] = [
        ("arrows", &arrows),
        ("chevron", &arrows),
        ("chevrons", &arrows),
        ("triangle", &arrows),
        ("sidebar chevron", &["Hide expand arrows in the sidebar"]),
        ("hiding arrows", &["Hide expand arrows in the sidebar"]),
        ("dark mode", &["Theme"]),
        ("night mode", &["Theme"]),
        ("light mode", &["Theme"]),
        ("magnify", &["Text size"]),
        (
            "wastebasket",
            &[
                // It brings the Recycle Bin back to the navigation pane.
                "Show more items in the navigation pane",
                // It can draw the Recycle Bin with a Windows file's icon.
                "Icons from Windows icon files",
                "When replacing a file, move the old one to the Recycle Bin",
                "Delete files on removable drives permanently (like Windows)",
                "Moving items to the Recycle Bin",
                "Emptying the Recycle Bin",
            ],
        ),
        ("monitor", &["Watch folders for changes"]),
        (
            "dual pane",
            &[
                "Offer split view",
                "Open new windows in split view",
                "Tab key switches between split panes",
            ],
        ),
        ("reopen", &["Reopen my tabs when OpenXplorer starts"]),
    ];
    for (typed, expected) in cases {
        settings.page.search(typed);
        assert_eq!(settings.shown_rows(), expected, "{typed:?}");
    }
    // "tree" finds the tree's arrow settings among others that say it.
    settings.page.search("tree");
    let found = settings.shown_rows();
    assert!(
        [arrows[0], arrows[2]].iter().all(|row| found.contains(row)),
        "tree: {found:?}"
    );
}
