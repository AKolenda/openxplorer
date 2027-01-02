// SPDX-License-Identifier: AGPL-3.0-only
//! GTK tests of the Settings page: the categories, the settings search,
//! the sub-pages, and rows that read and write the settings file the Python
//! app shares.
//!
//! Each test opens a window on the standard fixture with Settings in front
//! and drives the page as the user would: choosing categories, typing a
//! search, and clicking, switching and choosing options. The window-level
//! behaviour (the tab, its locations, Back, Ctrl+,) is tested in
//! `window::tests::settings`.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::settings::{ContextMenu, Settings, Theme};

use super::choice_list::ChoiceList;
use super::pages::{Category, SettingsView, Subpage};
use super::row::SettingRow;
use super::section::SettingsSection;
use super::status_card::StatusCard;
use super::SettingsPage;
use crate::test_support::harness::{descendants, skin, wait_until, Fixture, TestWindow, ThemeGuard};
use crate::test_support::python::{python_preference, python_saves_preferences};
use crate::text_size::TextSize;
use crate::window::WindowAction;

mod column_header;
mod indexing;
mod moved_from_more;
mod passwordless;
mod redesign;
mod window_decorations;
mod windows_mode;

/// A window on the standard fixture with Settings open in front.
struct SettingsTest {
    /// The window and its settings directory.
    test: TestWindow,
    /// The window's Settings page.
    page: SettingsPage,
    /// The folder the window showed before Settings.
    fixture: Fixture,
}

/// The Settings page of `test`'s window.
fn settings_page_of(test: &TestWindow) -> SettingsPage {
    descendants::<SettingsPage>(&test.window)
        .into_iter()
        .next()
        .expect("the window has a Settings page")
}

impl SettingsTest {
    fn open() -> Self {
        let settings = Self::open_unbuilt();
        settings.page.build_every_page();
        settings
    }

    /// Like [`Self::open`], with each page built only when it is shown,
    /// for tests that look only at the pages they show.
    fn open_unbuilt() -> Self {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.activate("settings", None);
        let page = settings_page_of(&test);
        Self { test, page, fixture }
    }

    /// The row titled `title`, in whichever category it is.
    fn row(&self, title: &str) -> SettingRow {
        let rows = Category::ALL
            .into_iter()
            .flat_map(|category| self.page.category_section(category).rows());
        rows.into_iter()
            .find(|row| row.text().title == title)
            .unwrap_or_else(|| panic!("Settings has a row titled {title:?}"))
    }

    /// The preferences in the settings file, as another process reads them.
    fn saved_preferences(&self) -> ox_core::settings::Preferences {
        Settings::open(self.test.settings_directory())
            .data()
            .preferences
            .clone()
    }

    /// The titles of the rows the category page shown now shows, or
    /// would show with its folded groups open: the rows the search keeps.
    fn shown_rows(&self) -> Vec<&'static str> {
        let sections = self.shown_sections().into_iter();
        let rows = sections.flat_map(|section| section.rows());
        let shown = rows.filter(WidgetExt::get_visible);
        shown.map(|row| row.text().title).collect()
    }

    /// The category pages shown now: every one with matches among the
    /// search results, else the chosen one.
    fn shown_sections(&self) -> Vec<SettingsSection> {
        if self.page.imp().search_entry().text().is_empty() {
            let category = self.page.view().category();
            return vec![self.page.category_section(category)];
        }
        let results = self.result_categories().into_iter();
        results
            .map(|category| self.page.category_section(category))
            .collect()
    }

    /// The radio button of the theme card `name`, such as "Dark".
    fn theme_radio(&self, name: &str) -> gtk::CheckButton {
        let radios = descendants::<gtk::CheckButton>(&self.page).into_iter();
        let mut theme_radios = radios.filter(|radio| radio.has_css_class("theme-radio"));
        theme_radios
            .find(|radio| radio.label().as_deref() == Some(name))
            .unwrap_or_else(|| panic!("Appearance has a {name} card"))
    }

    /// Whether the category page shown now shows its status card.
    fn shows_status_card(&self) -> bool {
        let sections = self.shown_sections().into_iter();
        let cards = sections.flat_map(|section| descendants::<StatusCard>(&section));
        cards.into_iter().any(|card| card.is_visible())
    }

    /// The categories whose matches the search results show, in order.
    fn result_categories(&self) -> Vec<Category> {
        let shown = Category::ALL.into_iter();
        shown
            .filter(|category| self.page.category_section(*category).get_visible())
            .collect()
    }
}

/// The drop-down a row shows.
fn choices_of(row: &SettingRow) -> ChoiceList {
    let button = row
        .controls()
        .into_iter()
        .next()
        .and_downcast::<gtk::MenuButton>();
    button
        .and_then(|button| button.popover())
        .and_downcast::<ChoiceList>()
        .expect("the row shows a drop-down")
}

/// The switch a row shows.
fn switch_of(row: &SettingRow) -> gtk::Switch {
    row.controls()
        .into_iter()
        .find_map(|control| control.downcast::<gtk::Switch>().ok())
        .expect("the row shows a switch")
}

/// Keeps the shared skin's text size for the length of a test that
/// changes it.
struct TextSizeGuard(TextSize);

impl TextSizeGuard {
    fn keep() -> Self {
        Self(skin().text_size())
    }
}

impl Drop for TextSizeGuard {
    fn drop(&mut self) {
        skin().set_text_size(self.0);
    }
}

/// Most windows never show Settings, so a window builds the page's rows
/// the first time Settings is shown, not when the window is created.
#[gtk::test]
fn a_window_builds_its_settings_rows_when_settings_is_first_shown() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let page = settings_page_of(&test);
    assert!(
        descendants::<SettingRow>(&page).is_empty(),
        "no rows before Settings opens"
    );

    test.activate("settings", None);

    assert_eq!(
        page.view(),
        SettingsView::Category(Category::General),
        "Settings opens at General"
    );
    assert!(!descendants::<SettingRow>(&page).is_empty());
}

/// A window whose first tab is Settings, as `OPENXPLORER_START=ox:settings`
/// opens one, shows the page without Settings being opened by a command.
#[gtk::test]
fn a_window_started_at_settings_shows_its_rows() {
    let test = TestWindow::open(crate::locations::Page::Settings.uri());

    let page = settings_page_of(&test);
    wait_until("the Settings page to be built", || {
        !descendants::<SettingRow>(&page).is_empty()
    });
    assert!(page.is_mapped());
}

/// Settings opens at General, with the settings search in the window's
/// search box. The nine categories of `settingsDialog`'s navigation
/// column are listed beside the page by the window
/// (`window::tests::settings`); the page itself has no list of them.
///
/// parity: SET-003
#[gtk::test]
fn settings_opens_at_general_and_names_its_nine_categories() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("settings", None);
    let page = settings_page_of(&test);
    assert_eq!(page.view(), SettingsView::Category(Category::General));
    assert_eq!(page.imp().pages.visible_child_name().as_deref(), Some("general"));
    assert_eq!(
        page.imp().search_entry().placeholder_text().as_deref(),
        Some("Search Settings")
    );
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
    let column: Vec<String> = test
        .window
        .settings_column_rows()
        .iter()
        .flat_map(descendants::<gtk::Label>)
        .map(|label| label.text().to_string())
        .collect();
    assert_eq!(column, titles, "the window lists them beside the page");
}

/// parity: SET-019
#[gtk::test]
fn choosing_a_category_shows_only_that_category() {
    let settings = SettingsTest::open_unbuilt();
    let pages = &settings.page.imp().pages;
    assert_eq!(pages.visible_child_name().as_deref(), Some("general"));

    settings
        .page
        .show_view(SettingsView::Category(Category::DefaultApps));

    assert_eq!(pages.visible_child_name().as_deref(), Some("default-apps"));
    let shown_pages = descendants::<gtk::ScrolledWindow>(&pages.get())
        .into_iter()
        .filter(|page| page.is_child_visible() && page.is_visible() && page.is_mapped());
    assert_eq!(shown_pages.count(), 1, "one category at a time");
    assert!(
        descendants::<gtk::ListBox>(&settings.page)
            .iter()
            .all(|list| !list.is_mapped()),
        "no list of categories beside the page"
    );
}

/// The arrow keys in the column of categories only move: a category
/// opens with Enter or a click, so each visit is one step of Back.
///
/// parity: SET-019
#[gtk::test]
fn arrow_keys_in_the_column_move_without_opening_a_category() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("settings", None);
    let page = settings_page_of(&test);
    let rows = test.window.settings_column_rows();
    let list = rows[0].parent().and_downcast::<gtk::ListBox>().expect("a list");
    assert!(rows[0].grab_focus());

    list.emit_move_cursor(gtk::MovementStep::DisplayLines, 1, false, false);
    list.emit_move_cursor(gtk::MovementStep::DisplayLines, 1, false, false);

    assert!(rows[2].has_focus(), "Down moves to the next category");
    assert_eq!(
        page.view(),
        SettingsView::Category(Category::General),
        "and opens none"
    );
    assert_eq!(test.window.current_uri().as_deref(), Some("ox:settings/general"));

    rows[2].emit_by_name::<()>("activate", &[]);
    assert_eq!(page.view(), SettingsView::Category(Category::MenusAndShortcuts));
}

/// A search and the category and rows it shows.
struct SearchCase {
    typed: &'static str,
    categories: &'static [Category],
    shown: &'static [&'static str],
}

/// Ported from the keywords of `appendV07Settings` in `v2.0.0:desktop/ui/app.js`,
/// which make "zoom", "watch live" and "dolphin" find their settings.
///
/// parity: SET-019, SET-004
#[gtk::test]
fn the_search_filters_rows_across_every_category() {
    let settings = SettingsTest::open();
    let cases = [
        SearchCase {
            typed: "zoom",
            categories: &[Category::Appearance],
            shown: &["Text size"],
        },
        SearchCase {
            typed: "watch live",
            categories: &[Category::Search],
            shown: &["Watch folders for changes"],
        },
        SearchCase {
            typed: "dolphin",
            // Folder icons kept in the folder as Dolphin keeps them, and
            // the default file manager.
            categories: &[Category::Appearance, Category::DefaultApps],
            shown: &["Keep custom folder icons in the folder", "Folders"],
        },
        SearchCase {
            typed: "brave",
            categories: &[Category::DefaultApps],
            shown: &[
                "Also handle “Show in folder”",
                "Also handle Open and Save dialogs",
                "“Show in folder” from browsers and apps",
                "Brave saves to my Linux Downloads folder",
                "Turn off Show in folder",
                "Setup help for Zorin and Brave",
            ],
        },
    ];
    for case in cases {
        settings.page.search(case.typed);
        assert_eq!(settings.result_categories(), case.categories, "{}", case.typed);
        assert_eq!(settings.shown_rows(), case.shown, "{}", case.typed);
    }
    let count = settings.page.imp().match_count();
    assert!(count.is_visible());
    assert_eq!(count.text(), "6 matching settings");
}

/// A search for what a setting shows, and the category, status card and
/// rows it finds.
struct ShownTextCase {
    typed: &'static str,
    categories: &'static [Category],
    shows_status_card: bool,
    shown: &'static [&'static str],
}

/// Ported from `settingsSearch` in `v2.0.0:desktop/ui/app.js`, which matched an
/// element's visible text too: buttons, drop-down options and headings
/// find their settings.
///
/// parity: SET-019
#[gtk::test]
fn the_search_finds_what_buttons_options_and_headings_show() {
    let settings = SettingsTest::open();
    let cases = [
        ShownTextCase {
            typed: "refresh all",
            categories: &[Category::Search],
            shows_status_card: true,
            // The card's Refresh all button names both words, so a row
            // with "all" only in its ⓘ note ("locally"), Indexed folders,
            // is left out; the network row's keywords name both
            // ("refresh", "fallback").
            shown: &["Check network and unwatched folders every"],
        },
        ShownTextCase {
            typed: "make openxplorer default",
            // General ▸ Start up's "Ask to make OpenXplorer the default
            // file explorer" too.
            categories: &[Category::General, Category::DefaultApps],
            shows_status_card: true,
            shown: &[
                "Ask to make OpenXplorer the default file explorer",
                "Also handle “Show in folder”",
                "Also handle Open and Save dialogs",
                "Also open ZIP files",
            ],
        },
        ShownTextCase {
            typed: "refresh status",
            categories: &[Category::DefaultApps],
            shows_status_card: false,
            shown: &[
                "Folders",
                "Network (SMB) links",
                "“Show in folder” from browsers and apps",
                "Other apps' Open and Save dialogs",
            ],
        },
        ShownTextCase {
            typed: "compact actions",
            categories: &[Category::MenusAndShortcuts],
            shows_status_card: false,
            shown: &["Right-click menu"],
        },
    ];
    for case in cases {
        settings.page.search(case.typed);
        let results = settings.result_categories();
        assert_eq!(results, case.categories, "{}", case.typed);
        assert_eq!(
            settings.shows_status_card(),
            case.shows_status_card,
            "{}",
            case.typed
        );
        assert_eq!(settings.shown_rows(), case.shown, "{}", case.typed);
    }
}

/// Enter on a search that finds a status card jumps to the card.
///
/// parity: SET-019
#[gtk::test]
fn enter_on_a_status_card_match_jumps_to_the_card() {
    let settings = SettingsTest::open();
    settings.page.search("refresh all");

    settings.page.imp().search_entry().emit_activate();

    let section = settings.page.category_section(Category::Search);
    let card = descendants::<StatusCard>(&section)
        .into_iter()
        .next()
        .expect("Search has a status card");
    assert!(card.has_css_class("jump-target"));
    assert_eq!(settings.page.imp().match_count().text(), "2 matching settings");
}

/// parity: SET-019
#[gtk::test]
fn a_search_that_matches_nothing_says_so() {
    let settings = SettingsTest::open();
    settings.page.search("no such setting");
    let imp = settings.page.imp();
    assert_eq!(imp.match_count().text(), "No matching settings");
    assert_eq!(imp.pages.visible_child_name().as_deref(), Some("no-matches"));
}

/// `win.default-file-explorer` names its category, so it shows all of
/// it rather than the rows an earlier search left, which may be none.
///
/// parity: SET-019
#[gtk::test]
fn default_file_explorer_during_a_search_shows_all_of_default_apps() {
    let settings = SettingsTest::open();
    settings.page.search("zoom");

    settings.test.activate("default-file-explorer", None);

    assert_eq!(
        settings.page.view(),
        SettingsView::Category(Category::DefaultApps)
    );
    let imp = settings.page.imp();
    assert_eq!(imp.search_entry().text(), "", "the search is emptied");
    assert_eq!(imp.pages.visible_child_name().as_deref(), Some("default-apps"));
    let every_row = settings.page.category_section(Category::DefaultApps).rows();
    assert_eq!(settings.shown_rows().len(), every_row.len());
}

/// Typing on the page outside a text field goes to the settings search.
///
/// parity: SET-019
#[gtk::test]
fn typing_on_the_page_starts_a_settings_search() {
    let settings = SettingsTest::open();
    let capture = settings.page.imp().search_entry().key_capture_widget();
    assert_eq!(capture, Some(settings.page.clone().upcast()));
}

/// Typing on the page while the category list has the keyboard starts a
/// search and moves the keyboard into the search box, with nothing
/// selected and the cursor after the typed text, so the rest of a phrase
/// such as "hidden files", its space too, goes on into the search instead
/// of choosing a category, which would end the search.
///
/// parity: SET-019, SET-004, ACC-006
#[gtk::test]
fn typing_on_the_page_moves_the_keyboard_into_the_search() {
    let settings = SettingsTest::open();
    let entry = settings.page.imp().search_entry().clone();
    settings.page.focus_chosen_category();
    wait_until("the page to have the keyboard", || {
        settings
            .page
            .state_flags()
            .contains(gtk::StateFlags::FOCUS_WITHIN)
    });
    // What the search box's key capture does with the first key typed.
    entry.set_text("hidden");
    wait_until("the search box to have the keyboard", || {
        entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN)
    });
    assert_eq!(entry.selection_bounds(), None, "nothing typed is selected");
    assert_eq!(entry.position(), 6, "the cursor is after the typed text");
    assert!(
        !settings.result_categories().is_empty(),
        "the search shows its results"
    );
}

/// parity: SET-019, SET-004
#[gtk::test]
fn enter_in_the_search_jumps_to_the_first_match() {
    let settings = SettingsTest::open();
    settings.page.show_view(SettingsView::Category(Category::About));
    settings.page.search("network interval");

    settings.page.imp().search_entry().emit_activate();

    assert_eq!(settings.page.view(), SettingsView::Category(Category::Search));
    let row = settings.row("Check network and unwatched folders every");
    assert!(row.has_css_class("jump-target"));
    let focus = GtkWindowExt::focus(&settings.test.window).expect("a control has focus");
    assert!(focus.is_ancestor(&row), "the row's drop-down has keyboard focus");
}

/// parity: SET-019, SET-004
#[gtk::test]
fn escape_leaves_the_search_and_shows_every_row_again() {
    let settings = SettingsTest::open();
    settings
        .page
        .show_view(SettingsView::Category(Category::Appearance));
    settings.page.search("zoom");

    settings.page.imp().search_entry().emit_stop_search();

    assert_eq!(settings.page.imp().search_entry().text(), "");
    assert!(!settings.page.imp().match_count().is_visible());
    assert_eq!(
        settings.shown_rows(),
        [
            "Theme",
            "Neutral selection colors (like Windows)",
            "Text size",
            "Ctrl+plus and Ctrl+minus change text size",
            "Show text size in the View menu",
            "Use the desktop font",
            "Sharper text",
            "Language",
            "Use system window decorations",
            "Compact view",
            "Icon grid spacing",
            "Animate menus when they open",
            "Show the Settings button in the command bar",
            "Show more in the status bar",
            "Mark tabs that show a previous version",
            "Confirm finished actions with a short message",
            "Sidebar and column widths",
            "Hide expand arrows in the sidebar",
            "Show more items in the navigation pane",
            "Show Recent files in the navigation pane",
            "Show more items in the navigation pane menus",
            "Show a Places button while the navigation pane is hidden",
            "Show letters on mapped network folders",
            "Column header style",
            "Show a line under column titles",
            "Name column starts at Windows' width (256 px)",
            "Use system icons",
            "Keep original icons in the sidebar",
            "Folder icon",
            "Keep custom folder icons in the folder",
            "ZIP archive icon",
            "Document icon",
            "Text file icon",
            "Spreadsheet icon",
            "Picture icon",
            "Video icon",
            "Music icon",
            "Code icon",
            "File name endings",
            "Icons from Windows icon files",
            "Windows icon files",
            "Windows Explorer icons folder",
            "Windows symbol font"
        ]
    );
}

/// A setting of the Python page, by the words that named it there, and
/// the native row that offers it.
struct PythonSetting {
    python: &'static str,
    row: &'static str,
}

const fn offered_by(python: &'static str, row: &'static str) -> PythonSetting {
    PythonSetting { python, row }
}

/// "Every setting the current app offers stays available" (SET-019): each
/// setting, action and piece of advice of `renderSettingsPage` and
/// `appendV07Settings` has a row, which a search for its Python wording
/// finds. Some Python controls share a row now, such as "Use `OpenXplorer`
/// for ZIPs", which is the ZIP files row's button.
///
/// parity: SET-019
#[gtk::test]
fn every_setting_of_the_python_page_has_a_row() {
    let settings = SettingsTest::open();
    let python_settings = [
        offered_by("Theme", "Theme"),
        offered_by("Text size", "Text size"),
        offered_by("Right-click menu", "Right-click menu"),
        offered_by("Reset sidebar and column widths", "Sidebar and column widths"),
        offered_by("Folders to index", "Indexed folders"),
        offered_by("Watch folders for live changes", "Watch folders for changes"),
        offered_by(
            "Network / fallback checks",
            "Check network and unwatched folders every",
        ),
        offered_by("Calculate folder sizes", "How sizes are counted"),
        offered_by("Folders", "Folders"),
        offered_by("SMB links", "Network (SMB) links"),
        offered_by("ZIP files", "Open ZIP files from other apps with OpenXplorer"),
        offered_by("Include Show in folder", "Also handle “Show in folder”"),
        offered_by("Also open ZIP files in OpenXplorer", "Also open ZIP files"),
        offered_by(
            "Use OpenXplorer for ZIPs",
            "Open ZIP files from other apps with OpenXplorer",
        ),
        offered_by("Test Show in folder", "“Show in folder” from browsers and apps"),
        offered_by("Enable Show in folder", "“Show in folder” from browsers and apps"),
        offered_by(
            "Zorin + Brave setup and troubleshooting",
            "Setup help for Zorin and Brave",
        ),
        offered_by("Restore previous", "Restore the previous file handlers"),
        offered_by("Restore ZIP handler", "Give ZIP files back to the previous app"),
        offered_by("Disable Show in folder", "Turn off Show in folder"),
        offered_by("Open windows", "Open windows"),
        offered_by("New window", "New window"),
        offered_by("Move tabs between windows", "Move tabs between windows"),
        offered_by(
            "Use Linux Downloads in Brave",
            "Brave saves to my Linux Downloads folder",
        ),
        offered_by("OpenXplorer · License & source", "OpenXplorer · License & source"),
    ];
    for setting in python_settings {
        let row = settings.row(setting.row);
        settings.page.search(setting.python);
        assert!(row.is_visible(), "{:?} finds {:?}", setting.python, setting.row);
    }
}

/// Rows that work but disable their button while there is nothing for it
/// to do, as Restore previous with no handler recorded (INT-030), or the
/// Super+E switch outside KDE Plasma (INT-033), or Clear while no Windows
/// icon file is chosen (LOOK-030).
const ROWS_FOLLOWING_THEIR_STATE: [&str; 7] = [
    "Windows icon files",
    "Windows symbol font",
    "Windows Explorer icons folder",
    "Restore the previous file handlers",
    "Give ZIP files back to the previous app",
    "Open ZIP files from other apps with OpenXplorer",
    "Super+E opens OpenXplorer",
];

/// Every row of every category works: its controls take input, except
/// those that wait for something to do.
///
/// parity: SET-019
#[gtk::test]
fn every_row_can_be_used() {
    let settings = SettingsTest::open();
    let rows = Category::ALL
        .into_iter()
        .flat_map(|category| settings.page.category_section(category).groups())
        .flat_map(|group| group.rows());
    for row in rows {
        let title = row.text().title;
        let enabled = row.controls().iter().all(WidgetExt::is_sensitive);
        assert!(
            enabled || ROWS_FOLLOWING_THEIR_STATE.contains(&title),
            "{title} works"
        );
    }
}

/// Choosing a theme card runs `win.theme`, which the Appearance menu runs
/// too: the skin changes at once and the choice is saved where the Python
/// app reads it.
///
/// parity: SET-019, SET-015
#[gtk::test]
fn a_theme_card_applies_the_theme_and_saves_it_for_both_apps() {
    let _theme = ThemeGuard::keep();
    let settings = SettingsTest::open();
    let dark = settings.theme_radio("Dark");

    dark.activate();

    assert_eq!(skin().theme(), Theme::Dark);
    assert!(dark.is_active());
    let dark_card = dark.parent().expect("the radio is in its card");
    assert!(dark_card.has_css_class("chosen"), "the chosen card is outlined");
    wait_until("the theme to be saved", || {
        settings.saved_preferences().theme == Theme::Dark
    });
    assert_eq!(
        python_preference(settings.test.settings_directory(), "theme"),
        "dark"
    );
}

/// The theme cards are one choice of three: screen readers hear radio
/// buttons, and an arrow key moves to the next card and chooses it.
///
/// parity: SET-019
#[gtk::test]
fn the_arrow_keys_move_between_the_theme_cards_and_choose_them() {
    let _theme = ThemeGuard::keep();
    let settings = SettingsTest::open_unbuilt();
    settings
        .page
        .show_view(SettingsView::Category(Category::Appearance));
    let light = settings.theme_radio("Light");
    let dark = settings.theme_radio("Dark");
    for radio in [&settings.theme_radio("System"), &light, &dark] {
        assert!(gtk::test_accessible_has_role(radio, gtk::AccessibleRole::Radio));
    }
    light.activate();
    wait_until("the cards to be laid out", || dark.width() > 0);
    assert!(light.grab_focus());

    // What the window does with the Right arrow key.
    settings.test.window.child_focus(gtk::DirectionType::Right);

    assert!(dark.has_focus(), "the next card has keyboard focus");
    assert!(dark.is_active());
    assert_eq!(skin().theme(), Theme::Dark);
}

/// The choices of the Python "Appearance & layout" section: the theme,
/// the text sizes with "100% (default)", the two menus, and the reset of
/// the pane widths.
///
/// parity: SET-005
#[gtk::test]
fn appearance_offers_the_python_choices() {
    let settings = SettingsTest::open();
    for theme in ["System", "Light", "Dark"] {
        settings.theme_radio(theme);
    }
    assert_eq!(
        choices_of(&settings.row("Text size")).options(),
        [
            "80%",
            "90%",
            "100% (default)",
            "110%",
            "125%",
            "150%",
            "175%",
            "200%"
        ]
    );
    assert_eq!(
        choices_of(&settings.row("Right-click menu")).options(),
        ["Windows 10 · Classic", "Windows 11 · Compact actions (default)"]
    );
    let controls = settings.row("Sidebar and column widths").controls();
    let reset = controls
        .first()
        .and_then(|control| control.downcast_ref::<gtk::Button>());
    let reset = reset.expect("a Reset button");
    assert_eq!(
        reset.action_name().as_deref(),
        Some(WindowAction::ResetLayout.detailed_name().as_str())
    );
}

/// parity: SET-019, VIEW-045
#[gtk::test]
fn the_text_size_row_draws_and_saves_the_chosen_size() {
    let _text_size = TextSizeGuard::keep();
    let settings = SettingsTest::open();
    let choices = choices_of(&settings.row("Text size"));
    assert_eq!(choices.chosen_label(), "100% (default)");

    choices.choose_labelled("125%");

    assert_eq!(skin().text_size().percent(), 125);
    wait_until("the text size to be saved", || {
        settings.saved_preferences().text_size == 125
    });
    assert_eq!(
        python_preference(settings.test.settings_directory(), "textSize"),
        "125"
    );
}

/// "Hide expand arrows" is off by default and saves the choice, which
/// the open window then takes up (SIDE-032).
///
/// parity: SIDE-032
#[gtk::test]
fn the_expand_arrows_switch_saves_the_choice() {
    let settings = SettingsTest::open();
    let switch = switch_of(&settings.row("Hide expand arrows in the sidebar"));
    assert!(!switch.is_active(), "the arrows are shown by default");

    switch.set_active(true);
    wait_until("the choice to be saved", || {
        settings.saved_preferences().hide_expand_arrows
    });
    wait_until("the window to follow", || {
        settings.test.window.hides_expand_arrows()
    });
}

/// "Shift+F10 opens the classic menu" sits with the right-click menu's
/// rows, is off by default, as Windows 11 opens its new menu on
/// Shift+F10, and saves the choice, which the open window then takes up.
///
/// parity: CMD-013
#[gtk::test]
fn the_shift_f10_switch_is_off_and_saves_the_choice() {
    let settings = SettingsTest::open();
    let row = settings.row("Shift+F10 opens the classic menu");
    let switch = switch_of(&row);
    assert!(!switch.is_active(), "off by default");

    switch.set_active(true);
    wait_until("the choice to be saved", || {
        settings.saved_preferences().shift_f10_classic
    });
    wait_until("the window to follow", || {
        settings
            .test
            .context
            .settings_data()
            .preferences
            .shift_f10_classic
    });
    switch.set_active(false);
    wait_until("the choice to be saved off", || {
        !settings.saved_preferences().shift_f10_classic
    });
}

/// "F6 moves like Windows" sits with the keyboard's Shift+F10 row, is off
/// by default, as F6's own cycle (ACC-015) was designed, and saves the
/// choice, which the open window then takes up.
///
/// parity: ACC-015
#[gtk::test]
fn the_f6_like_windows_switch_is_off_and_saves_the_choice() {
    let settings = SettingsTest::open();
    let row = settings.row("F6 moves like Windows");
    let switch = switch_of(&row);
    assert!(!switch.is_active(), "off by default");

    switch.set_active(true);
    wait_until("the choice to be saved", || {
        settings.saved_preferences().f6_like_windows
    });
    wait_until("the window to follow", || {
        settings.test.context.settings_data().preferences.f6_like_windows
    });
    switch.set_active(false);
    wait_until("the choice to be saved off", || {
        !settings.saved_preferences().f6_like_windows
    });
}

/// The Compact view switch is off by default and saves the choice
/// (VIEW-067), which the open window then takes up.
///
/// parity: VIEW-067
#[gtk::test]
fn the_compact_view_switch_saves_the_choice() {
    let settings = SettingsTest::open();
    let switch = switch_of(&settings.row("Compact view"));
    assert!(!switch.is_active(), "off by default");

    switch.set_active(true);
    wait_until("Compact view to be saved", || {
        settings.saved_preferences().compact_density
    });
    wait_until("the window to follow", || {
        settings.test.window.shows_compact_density()
    });
}

/// "Use the desktop font" stays on when turned on, saves the choice and
/// draws text in the desktop's font; turned off, it saves that too. It
/// used to spring back off at once: the switch told the shared skin
/// before the choice was saved, and the skin's change showed the page the
/// unsaved preference again.
///
/// parity: LOOK-025
#[gtk::test]
fn the_desktop_font_switch_stays_on_and_saves_the_choice() {
    let settings = SettingsTest::open();
    let switch = switch_of(&settings.row("Use the desktop font"));
    assert!(!switch.is_active(), "off by default");

    switch.set_active(true);
    wait_until("the desktop font to be saved", || {
        settings.saved_preferences().desktop_font
    });
    assert!(switch.is_active(), "the switch stays on");
    wait_until("text to use the desktop font", || skin().uses_desktop_font());

    switch.set_active(false);
    wait_until("the Windows font to be saved", || {
        !settings.saved_preferences().desktop_font
    });
    assert!(!switch.is_active(), "the switch stays off");
    wait_until("text to use the Windows font", || !skin().uses_desktop_font());
}

/// "Sharper text" is off by default; turned on it is saved and GTK hints
/// font metrics (and renders fonts manually where GTK can); turned off,
/// GTK's own value comes back.
///
/// parity: LOOK-032
#[gtk::test]
fn the_sharper_text_switch_hints_text_and_gives_it_back() {
    let settings = SettingsTest::open();
    let gtk_settings = gtk::Settings::default().expect("a display");
    let switch = switch_of(&settings.row("Sharper text"));
    assert!(!switch.is_active(), "off by default");
    let own_metrics = gtk_settings.is_gtk_hint_font_metrics();

    switch.set_active(true);
    wait_until("sharper text to be saved", || {
        settings.saved_preferences().sharp_text
    });
    assert!(switch.is_active(), "the switch stays on");
    wait_until("text to be hinted", || skin().sharp_text());
    assert!(gtk_settings.is_gtk_hint_font_metrics(), "metrics are hinted");

    switch.set_active(false);
    wait_until("the choice to be saved", || {
        !settings.saved_preferences().sharp_text
    });
    wait_until("GTK's own rendering to return", || !skin().sharp_text());
    assert_eq!(
        gtk_settings.is_gtk_hint_font_metrics(),
        own_metrics,
        "GTK's own metrics again"
    );
}

/// Settings > Search > "Show the search filter bar" is off by default, so
/// searches show Windows 11's Search options; turning it on saves the
/// choice and the window's next search shows the filter bar.
///
/// parity: SRCH-046
#[gtk::test]
fn the_search_filter_bar_switch_is_off_by_default_and_saves_the_choice() {
    let settings = SettingsTest::open();
    let switch = switch_of(&settings.row_in(Category::Search, "Show the search filter bar"));
    assert!(!switch.is_active(), "off by default");

    switch.set_active(true);

    wait_until("the choice to be saved", || {
        settings.saved_preferences().show_search_filter_bar
    });
}

/// "When replacing a file, move the old one to the Recycle Bin" is in
/// Files & folders, on by default (the owner's choice), and saves only
/// its turning off, which the window's next Replace follows.
///
/// parity: OPS-028
#[gtk::test]
fn the_replaced_files_switch_is_on_by_default_and_saves_only_its_turning_off() {
    let settings = SettingsTest::open();
    let title = "When replacing a file, move the old one to the Recycle Bin";
    let switch = switch_of(&settings.row(title));
    assert!(switch.is_active(), "on by default");
    assert_eq!(
        settings.test.window.replaced_files(),
        ox_core::ops::ReplacedFiles::RecycleBin
    );

    switch.set_active(false);
    wait_until("the choice to be saved", || {
        !settings.saved_preferences().recycle_replaced_files
    });
    let stored = std::fs::read_to_string(settings.test.settings_directory().join("settings.json")).unwrap();
    assert!(
        stored.contains("recycleReplacedFiles"),
        "stored when off: {stored}"
    );
    wait_until("the window to follow", || {
        settings.test.window.replaced_files() == ox_core::ops::ReplacedFiles::Overwrite
    });

    switch.set_active(true);
    wait_until("the choice to be saved", || {
        settings.saved_preferences().recycle_replaced_files
    });
    let stored = std::fs::read_to_string(settings.test.settings_directory().join("settings.json")).unwrap();
    assert!(
        !stored.contains("recycleReplacedFiles"),
        "stored only when off: {stored}"
    );
}

/// "Restore over the original (Windows)" is in Files & folders, off by
/// default (the owner's choice), and saves only its turning on, which
/// Previous Versions' Restore follows.
///
/// parity: PROP-025
#[gtk::test]
fn the_restore_over_the_original_switch_is_off_by_default_and_saves_only_its_turning_on() {
    let settings = SettingsTest::open();
    let switch = switch_of(&settings.row("Restore over the original (Windows)"));
    assert!(!switch.is_active(), "off by default");
    assert!(!settings.test.window.restores_over_original());

    switch.set_active(true);
    wait_until("the choice to be saved", || {
        settings.saved_preferences().restore_over_original
    });
    let stored = std::fs::read_to_string(settings.test.settings_directory().join("settings.json")).unwrap();
    assert!(stored.contains("restoreOverOriginal"), "stored when on: {stored}");
    wait_until("the window to follow", || {
        settings.test.window.restores_over_original()
    });

    switch.set_active(false);
    wait_until("the choice to be saved", || {
        !settings.saved_preferences().restore_over_original
    });
    let stored = std::fs::read_to_string(settings.test.settings_directory().join("settings.json")).unwrap();
    assert!(
        !stored.contains("restoreOverOriginal"),
        "stored only when on: {stored}"
    );
}

/// Settings > Search > "Match words at the start of file extensions (like
/// Windows)" is off by default, the owner's rule, and the searches started
/// after it is turned on match words from an extension's start.
///
/// parity: SRCH-004
#[gtk::test]
fn the_extension_word_switch_is_off_by_default_and_reaches_the_searches() {
    let settings = SettingsTest::open();
    let title = "Match words at the start of file extensions (like Windows)";
    let switch = switch_of(&settings.row_in(Category::Search, title));
    assert!(!switch.is_active(), "off by default");
    let finds_docx = || ox_core::search::NamePattern::new("doc").matches("report.docx");
    assert!(!finds_docx());

    switch.set_active(true);
    wait_until("the choice to be saved", || {
        settings.saved_preferences().extension_word_starts
    });
    wait_until("the searches to follow", finds_docx);
    let stored = std::fs::read_to_string(settings.test.settings_directory().join("settings.json")).unwrap();
    assert!(stored.contains("extensionWordStarts"), "stored when on: {stored}");

    switch.set_active(false);
    wait_until("the searches to follow", || !finds_docx());
}

/// "Show thumbnails in network folders" is on by default, as Windows
/// File Explorer shows thumbnails on shares, says so in its ⓘ, and is
/// stored only once turned off: turning it on again leaves the settings
/// file as a new installation's.
///
/// parity: VIEW-058
#[gtk::test]
fn the_network_thumbnails_switch_is_on_by_default_and_saved_only_when_changed() {
    let settings = SettingsTest::open();
    let row = settings.row("Show thumbnails in network folders");
    let details = row.info().expect("the row explains itself").details();
    assert!(details.contains("as in Windows"), "{details}");
    assert!(details.contains("type icons"), "{details}");
    let switch = switch_of(&row);
    assert!(switch.is_active(), "on by default");
    let settings_file = settings.test.settings_directory().join("settings.json");
    let stored = || std::fs::read_to_string(&settings_file).unwrap_or_default();
    assert!(
        !stored().contains("remotePreviews"),
        "nothing stored: {}",
        stored()
    );

    switch.set_active(false);
    wait_until("the choice to be saved", || {
        !settings.saved_preferences().view_options.remote_previews
    });
    assert!(
        stored().contains("\"remotePreviews\": false"),
        "stored when off: {}",
        stored()
    );
    assert!(
        stored().contains("\"remotePreviewsOffChosen\": true"),
        "marked as chosen: {}",
        stored()
    );

    switch.set_active(true);
    wait_until("the choice to be saved", || {
        settings.saved_preferences().view_options.remote_previews
    });
    assert!(
        !stored().contains("remotePreviews"),
        "the default is not stored: {}",
        stored()
    );
}

/// The clipboard's extras beyond Windows are on by default, as they were
/// before they could be turned off; each switch saves the choice to turn
/// it off, as Windows 11 File Explorer behaves, which the open window then
/// follows.
///
/// parity: CLIP-004, CLIP-015
#[gtk::test]
fn the_clipboard_switches_are_on_by_default_and_save_the_choice() {
    let settings = SettingsTest::open();
    let pictures = switch_of(&settings.row("Paste pictures as new files"));
    let paths = switch_of(&settings.row("Also copy paths as text"));
    assert!(pictures.is_active(), "pictures paste as files by default");
    assert!(paths.is_active(), "paths are copied as text by default");

    pictures.set_active(false);
    wait_until("picture paste off to be saved", || {
        !settings.saved_preferences().paste_pictures_as_files
    });
    paths.set_active(false);
    wait_until("paths as text off to be saved", || {
        !settings.saved_preferences().copy_paths_as_text
    });
    wait_until("the window to follow", || {
        let preferences = settings.test.context.settings_data().preferences;
        !preferences.paste_pictures_as_files && !preferences.copy_paths_as_text
    });
}

/// The rows of preferences the Python app follows save its keys and
/// values, so a change made here reaches it.
///
/// parity: SET-019, SET-016
#[gtk::test]
fn the_menu_watch_and_interval_rows_save_the_python_keys() {
    let settings = SettingsTest::open();
    choices_of(&settings.row("Right-click menu")).choose_labelled("Windows 11 · Compact actions (default)");
    switch_of(&settings.row("Watch folders for changes")).set_active(false);
    choices_of(&settings.row("Check network and unwatched folders every")).choose_labelled("5 minutes");

    wait_until("the three preferences to be saved", || {
        let saved = settings.saved_preferences();
        saved.context_menu == ContextMenu::Win11 && !saved.auto_index && saved.network_interval == 300
    });
    let directory = settings.test.settings_directory();
    assert_eq!(python_preference(directory, "contextMenu"), "win11");
    assert_eq!(python_preference(directory, "autoIndex"), "False");
    assert_eq!(python_preference(directory, "networkInterval"), "300");
}

/// "Open ZIP files" says how a browsed ZIP opens, so it is off while
/// "Open archives as folders" is off.
///
/// parity: ARC-026
#[gtk::test]
fn open_zip_files_waits_for_open_archives_as_folders() {
    let settings = SettingsTest::open();
    let opening = settings.row("Double-clicking a ZIP");
    let is_usable = || opening.controls().iter().all(WidgetExt::is_sensitive);
    assert!(is_usable());

    switch_of(&settings.row("Open archives as folders")).set_active(false);
    wait_until("the row to be off", || !is_usable());
    switch_of(&settings.row("Open archives as folders")).set_active(true);
    wait_until("the row to be on again", is_usable);
}

/// parity: SET-019, SET-015
#[gtk::test]
fn the_rows_show_what_the_python_app_saved() {
    let settings = SettingsTest::open();
    let directory = settings.test.settings_directory();
    python_saves_preferences(
        directory,
        "{'contextMenu': 'win11', 'autoIndex': False, 'networkInterval': 30}",
    );

    // F5 reads the settings file again, as the window does when a volume
    // changes.
    settings.test.activate("refresh", None);

    let watch = switch_of(&settings.row("Watch folders for changes"));
    wait_until("the rows to show the Python app's values", || !watch.is_active());
    assert_eq!(
        choices_of(&settings.row("Right-click menu")).chosen_label(),
        "Windows 11 · Compact actions (default)"
    );
    assert_eq!(
        choices_of(&settings.row("Check network and unwatched folders every")).chosen_label(),
        "30 seconds"
    );
    assert!(
        !settings.saved_preferences().auto_index,
        "showing a value saves nothing over it"
    );
}

/// parity: SET-019
#[gtk::test]
fn manage_opens_the_indexed_folders_page_and_back_returns() {
    let settings = SettingsTest::open();
    let manage = settings.row("Indexed folders").controls()[0]
        .clone()
        .downcast::<gtk::Button>()
        .expect("Manage… is a button");

    manage.emit_clicked();

    assert_eq!(
        settings.page.view(),
        SettingsView::Subpage(Subpage::IndexedFolders)
    );
    let folders = settings
        .page
        .imp()
        .indexed_folders
        .get()
        .expect("the page is built");
    let labels = folders.shown_labels();
    let origin = settings
        .fixture
        .root()
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    assert_eq!(
        labels.first(),
        origin.as_ref(),
        "the folder shown before comes first"
    );
    assert!(labels.iter().any(|label| label == "Home"));
    assert!(labels.iter().any(|label| label == "Local Disk"));

    let subpage = settings.page.subpage_section(Subpage::IndexedFolders);
    subpage
        .back_button()
        .expect("a sub-page has a back arrow")
        .emit_clicked();
    assert_eq!(settings.page.view(), SettingsView::Category(Category::Search));
}

/// The Python "Folder sizes" help moves off the Files & folders page to
/// a page of its own, whole.
///
/// parity: SET-019
#[gtk::test]
fn how_sizes_are_counted_opens_the_folder_sizes_help() {
    let settings = SettingsTest::open();
    let open = settings.row("How sizes are counted").controls()[0]
        .clone()
        .downcast::<gtk::Button>()
        .expect("the row opens its page with a button");

    open.emit_clicked();

    assert_eq!(settings.page.view(), SettingsView::Subpage(Subpage::FolderSizes));
    let subpage = settings.page.subpage_section(Subpage::FolderSizes);
    let text = crate::settings_page::search::shown_text(&subpage);
    assert!(text.contains("Size is the logical file bytes"), "{text}");
    assert!(text.contains("which on ZFS is the compressed space"), "{text}");
    assert!(text.contains("Cancel stops the active scan"), "{text}");
}

/// parity: SET-019
#[gtk::test]
fn escape_on_a_subpage_returns_to_its_category() {
    let settings = SettingsTest::open();
    settings
        .page
        .show_view(SettingsView::Subpage(Subpage::Troubleshooting));
    assert_eq!(
        settings.page.view().category(),
        Category::DefaultApps,
        "the page belongs to Default apps"
    );

    let stepped = settings.page.step_back();

    assert_eq!(stepped, gtk::glib::Propagation::Stop);
    assert_eq!(
        settings.page.view(),
        SettingsView::Category(Category::DefaultApps)
    );
}

#[gtk::test]
fn default_apps_reads_which_app_opens_each_route() {
    if std::env::var_os("OX_DISTRO_CI").is_some() {
        eprintln!("skipped under OX_DISTRO_CI: GIO's application lookup needs a desktop session bus");
        return;
    }
    let settings = SettingsTest::open();
    let values: Vec<gtk::Label> = ["Folders", "Network (SMB) links"]
        .into_iter()
        .map(|title| {
            let control = settings.row(title).controls().into_iter().next();
            control
                .and_downcast::<gtk::Label>()
                .expect("the route shows its app")
        })
        .collect();
    let zip_files = settings.row("Open ZIP files from other apps with OpenXplorer");
    let section = settings.page.category_section(Category::DefaultApps);
    let card = descendants::<StatusCard>(&section)
        .into_iter()
        .next()
        .expect("Default apps has a status card");
    wait_until("GIO to answer", || {
        let routes_read = values
            .iter()
            .all(|value| value.text() != "Checking the current default…");
        let zip_read = zip_files.shown_description() != "Checking the current default…";
        routes_read && zip_read
    });
    assert!(
        card.title().starts_with("OpenXplorer is"),
        "the card states the result: {}",
        card.title()
    );
}

/// The words a Windows user types for a folder option find the setting
/// or Folder Options: Windows' own labels ("Show hidden files, folders,
/// and drives", "Hide extensions for known file types", "Display the
/// full path in the title bar"), shorter words such as "file extensions",
/// and Folder Options' other choices, which its row lists.
///
/// parity: SET-019, SET-004
#[gtk::test]
fn windows_folder_option_words_find_their_settings() {
    let settings = SettingsTest::open();
    let cases: [(&str, &str); 16] = [
        ("hidden files", "Show hidden files, folders, and drives"),
        (
            "show hidden files, folders, and drives",
            "Show hidden files, folders, and drives",
        ),
        ("file extensions", "Hide extensions for known file types"),
        (
            "hide extensions for known file types",
            "Hide extensions for known file types",
        ),
        (
            "display the full path in the title bar",
            "Display the full path in the title bar",
        ),
        (
            "remember each folder's view settings",
            "Remember each folder's view settings",
        ),
        ("open file explorer to", "Open OpenXplorer to"),
        ("this pc", "Open OpenXplorer to"),
        (
            "restore previous folder windows",
            "Reopen my tabs when OpenXplorer starts",
        ),
        ("folder options", "Folder Options"),
        ("status bar", "Folder Options"),
        ("open each folder in its own window", "Folder Options"),
        ("single-click", "Folder Options"),
        ("clear file explorer history", "Folder Options"),
        ("preview pane", "Folder Options"),
        ("always search file names and contents", "Folder Options"),
    ];
    for (typed, row) in cases {
        settings.page.search(typed);
        let shown = settings.shown_rows();
        assert!(shown.contains(&row), "{typed:?} finds {row:?}: {shown:?}");
    }
}

/// A search of several words shows the settings that every word names,
/// in their titles, keywords or controls: "hidden files" no longer also
/// shows Indexed folders, whose note says "hidden" and whose description
/// says "files", and "status bar" no longer shows the Update button row,
/// whose description mentions the status bar. Words that only a
/// description has still find its setting.
///
/// parity: SET-019
#[gtk::test]
fn several_words_find_the_settings_they_all_name() {
    let settings = SettingsTest::open();
    let cases: [(&str, &str, &str); 2] = [
        (
            "hidden files",
            "Show hidden files, folders, and drives",
            "Indexed folders",
        ),
        (
            "status bar",
            "Folder Options",
            "Show update notices in the window",
        ),
    ];
    for (typed, found, left_out) in cases {
        settings.page.search(typed);
        let shown = settings.shown_rows();
        assert!(shown.contains(&found), "{typed:?} finds {found:?}: {shown:?}");
        assert!(
            !shown.contains(&left_out),
            "{typed:?} leaves out {left_out:?}: {shown:?}"
        );
    }
    settings.page.search("unpinning removes");
    let shown = settings.shown_rows();
    assert!(
        shown.contains(&"Index pinned folders automatically"),
        "a description's words: {shown:?}"
    );
}

/// Files & folders > Folder views shows and changes the hidden files and
/// the file name extensions that Ctrl+H, View > Show and Folder Options
/// change, in step with them, and its Open Folder Options button opens
/// Folder Options.
///
/// parity: VIEW-023, VIEW-069, VIEW-020
#[gtk::test]
fn folder_views_rows_follow_hidden_files_and_extensions_and_open_folder_options() {
    let settings = SettingsTest::open();
    let hidden = switch_of(&settings.row("Show hidden files, folders, and drives"));
    let extensions = switch_of(&settings.row("Hide extensions for known file types"));
    assert!(!hidden.is_active(), "hidden files are not shown by default");
    assert!(extensions.is_active(), "known extensions are hidden by default");

    hidden.set_active(true);
    extensions.set_active(false);
    wait_until("both choices to be saved", || {
        let saved = settings.saved_preferences();
        saved.show_hidden && saved.show_extensions
    });
    let window = &settings.test.window;
    // Both actions must have followed before they are toggled below, or a
    // toggle could start from the old state and go the wrong way.
    let state = |name: &str| window.lookup_action(name).and_then(|action| action.state());
    wait_until("the window to follow", || {
        state("hidden") == Some(true.to_variant()) && state("file-name-extensions") == Some(true.to_variant())
    });

    // Ctrl+H and View > Show > File name extensions, elsewhere.
    settings.test.activate("hidden", None);
    settings.test.activate("file-name-extensions", None);
    wait_until("the rows to follow the window", || {
        !hidden.is_active() && extensions.is_active()
    });

    let open = settings
        .row("Folder Options")
        .controls()
        .into_iter()
        .find_map(|control| control.downcast::<gtk::Button>().ok())
        .expect("the row has a button");
    open.emit_clicked();
    wait_until("Folder Options to open", || {
        gtk::Window::list_toplevels()
            .into_iter()
            .any(|toplevel| toplevel.is_visible() && toplevel.has_css_class("ox-folder-options"))
    });
}

/// Every switch of the pages that only choose how the app looks and
/// behaves (not Default apps or About, whose switches change the desktop,
/// browser profiles or updates) saves its change to the settings file at
/// once, still shows it after the file is read again, as after a restart,
/// and turned back leaves the file exactly as it was.
///
/// parity: SET-019
#[gtk::test]
fn every_preference_switch_saves_persists_and_turns_back_exactly() {
    const IN_THE_SEARCH_CACHE: [&str; 3] = [
        "Cache this folder for search",
        "Index pinned folders automatically",
        "Index frequently opened folders (experimental)",
    ];
    let settings = SettingsTest::open();
    let file = settings
        .test
        .settings_directory()
        .join(ox_core::settings::Settings::FILE_NAME);
    let saved = || std::fs::read_to_string(&file).unwrap_or_default();
    let categories = [
        Category::General,
        Category::Appearance,
        Category::MenusAndShortcuts,
        Category::FilesAndFolders,
        Category::Archives,
        Category::Confirmations,
        Category::Search,
    ];
    // The file is written by the first change; from then on each switch
    // must leave it exactly as it was.
    let compact = switch_of(&settings.row("Compact view"));
    compact.set_active(!compact.is_active());
    wait_until("the settings file to be written", || !saved().is_empty());
    let first = saved();
    compact.set_active(!compact.is_active());
    wait_until("Compact view to be saved again", || saved() != first);
    let mut checked = Vec::new();
    for category in categories {
        for row in settings.page.category_section(category).rows() {
            let Some(switch) = row
                .controls()
                .into_iter()
                .find_map(|control| control.downcast::<gtk::Switch>().ok())
            else {
                continue;
            };
            let title = row.text().title;
            // The search cache keeps these, not the settings file, and
            // tests/indexing.rs tests them.
            if !switch.is_sensitive() || IN_THE_SEARCH_CACHE.contains(&title) {
                continue;
            }
            let before = saved();
            let was = switch.is_active();
            switch.set_active(!was);
            wait_until(&format!("{title} to be saved"), || saved() != before);
            // Read again from the file, as after a restart.
            settings.test.context.reload_settings();
            wait_until(&format!("{title} to show what was saved"), || {
                settings.page.show_current_preferences();
                switch.is_active() != was
            });
            switch.set_active(was);
            wait_until(&format!("{title} to be turned back"), || saved() == before);
            settings.test.wait_for_saves();
            checked.push(title);
        }
    }
    assert!(checked.len() >= 30, "{checked:?}");
}

/// Every category's page at a narrow window's width shows its rows; while
/// pictures are collected in `$OX_NATIVE_CAPTURE_DIR`, each is saved light
/// and dark.
///
/// parity: SET-019
#[gtk::test]
fn every_settings_page_is_captured_light_and_dark() {
    use crate::test_support::harness::{capture, captured_themes};

    let _theme = ThemeGuard::keep();
    let settings = SettingsTest::open();
    settings.test.window.set_default_size(760, 540);
    for &theme in captured_themes() {
        settings.test.activate("theme", Some(theme));
        for category in Category::ALL {
            settings.page.show_view(SettingsView::Category(category));
            assert!(
                !settings.page.category_section(category).rows().is_empty(),
                "{category:?} has rows"
            );
            capture(
                &settings.test.window,
                &format!("settings-{}-{theme}.png", category.as_str()),
            );
        }
    }
}

/// Common words find the settings they mean: "extensions" the file name
/// extensions, "hidden files" the hidden items before anything that only
/// mentions them, and "language" where the app's language comes from.
///
/// parity: SET-004
#[gtk::test]
fn the_search_finds_settings_by_common_words() {
    let settings = SettingsTest::open();
    for (typed, first) in [
        ("extensions", "Hide extensions for known file types"),
        ("file extensions", "Hide extensions for known file types"),
        ("hidden files", "Show hidden files, folders, and drives"),
        ("language", "Language"),
    ] {
        settings.page.search(typed);
        let shown = settings.shown_rows();
        assert_eq!(shown.first().copied(), Some(first), "{typed}: {shown:?}");
        if typed == "hidden files" {
            assert!(!shown.contains(&"How sizes are counted"), "{typed}: {shown:?}");
        }
    }
}

/// Every row has something to change or open, or says something of its
/// own under its name: none is a title and an ⓘ alone, as "Calculate
/// folder sizes" was.
///
/// parity: SET-004
#[gtk::test]
fn every_settings_row_has_a_control_or_a_status() {
    let settings = SettingsTest::open();
    let mut bare = Vec::new();
    for category in Category::ALL {
        for row in settings.page.category_section(category).rows() {
            if row.controls().is_empty() && row.shown_description().is_empty() {
                bare.push(row.text().title);
            }
        }
    }
    assert!(bare.is_empty(), "rows with nothing to change: {bare:?}");
}

/// The dragging help says what the keys do at a drop of the app's own
/// items, as `DropAction::with_keys` runs it and Windows' list has it
/// ("Alt+mouse drag a file: create a shortcut", support.microsoft.com,
/// Keyboard shortcuts in Windows): Shift moves, Ctrl copies and Alt creates
/// shortcuts; Alt does not choose.
///
/// parity: SET-004
#[gtk::test]
fn the_dragging_help_says_alt_creates_shortcuts() {
    let settings = SettingsTest::open();
    let text = settings.row("Drop files on folders").shown_description();
    assert!(text.contains("Alt to create shortcuts"), "{text}");
    assert!(text.contains("Shift to move"), "{text}");
    assert!(text.contains("Ctrl to copy"), "{text}");
    assert!(!text.contains("Alt to choose"), "{text}");
}

/// Typing right after Settings opens searches the settings: the
/// keyboard is on a category in the column then, outside the page, and a
/// character typed there goes to the search box. The arrow keys still
/// move through the categories and open none.
///
/// parity: SET-004, SET-019
#[gtk::test]
fn typing_in_the_column_of_categories_searches_the_settings() {
    use gtk::gdk::Key;

    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let mut pointer = crate::test_support::pointer::Pointer::connect();
    test.activate("settings", None);
    let page = settings_page_of(&test);
    let rows = test.window.settings_column_rows();
    wait_until("the column shows", || rows[0].is_mapped());
    let (x, y) = crate::test_support::pointer::screen_point(&mut pointer, &test.window, (4.0, 4.0), (8, 8));
    pointer.move_to(x, y);
    wait_until("General has the keyboard", || rows[0].has_focus());

    pointer.tap_key(Key::Down);
    wait_until("Down moves to Appearance", || rows[1].has_focus());
    assert_eq!(page.view(), SettingsView::Category(Category::General));

    for key in [Key::z, Key::o, Key::o, Key::m] {
        pointer.tap_key(key);
    }
    wait_until("the settings are searched for what was typed", || {
        page.search_text() == "zoom"
    });
    let entry = page.imp().search_entry();
    assert!(
        entry.has_focus() || entry.focus_child().is_some(),
        "typing goes on in the search box"
    );
}

/// Real Enter on a category of the column opens it, and the keyboard
/// stays on that category.
///
/// parity: SET-019, ACC-016
#[gtk::test]
fn enter_on_a_category_of_the_column_opens_it() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let mut pointer = crate::test_support::pointer::Pointer::connect();
    test.activate("settings", None);
    let page = settings_page_of(&test);
    let rows = test.window.settings_column_rows();
    let appearance = rows[1].clone();
    wait_until("the column shows", || appearance.is_mapped());
    appearance.grab_focus();
    let (x, y) = crate::test_support::pointer::screen_point(&mut pointer, &test.window, (4.0, 4.0), (8, 8));
    pointer.move_to(x, y);
    wait_until("the category has the keyboard", || appearance.has_focus());

    pointer.tap_key(gtk::gdk::Key::Return);

    wait_until("Enter opens Appearance", || {
        page.view() == SettingsView::Category(Category::Appearance)
    });
    assert_eq!(
        test.window.current_uri().as_deref(),
        Some("ox:settings/appearance"),
        "the category is the tab's location"
    );
    assert!(appearance.has_focus(), "the keyboard stays in the column");
}

/// Real Tab leaves the theme cards from the chosen one, as a radio group
/// is one Tab stop, and the real Right arrow moves to the next card and
/// chooses it. GTK's flow box kept Tab on the cards (it claimed the key
/// though the next card's radio declined it) and took the arrow keys for
/// a cursor no card could hold, so the theme could not be changed from the
/// keyboard.
///
/// parity: SET-019, ACC-016
#[gtk::test]
fn tab_leaves_the_theme_cards_and_the_arrows_still_choose() {
    let _theme = ThemeGuard::keep();
    let settings = SettingsTest::open();
    // Before the page shows, which a new pointer would put away.
    let mut pointer = crate::test_support::pointer::Pointer::connect();
    settings
        .page
        .show_view(SettingsView::Category(Category::Appearance));
    let system = settings.theme_radio("System");
    let light = settings.theme_radio("Light");
    let dark = settings.theme_radio("Dark");
    system.activate();
    wait_until("the cards to be laid out", || dark.width() > 0);
    assert!(system.grab_focus());
    let (x, y) =
        crate::test_support::pointer::screen_point(&mut pointer, &settings.test.window, (4.0, 4.0), (8, 8));
    // The keyboard follows the pointer on the private display. It rests on
    // the window's edge, where no widget has a tooltip.
    pointer.move_to(x, y);
    let radios = [&system, &light, &dark];
    let in_cards = || radios.iter().any(|radio| radio.has_focus());

    pointer.tap_key(gtk::gdk::Key::Tab);
    wait_until("Tab leaves the theme cards", || !in_cards());
    assert!(system.is_active(), "the choice is kept");

    pointer.hold_key(gtk::gdk::Key::Shift_L);
    pointer.tap_key(gtk::gdk::Key::Tab);
    pointer.let_go_key(gtk::gdk::Key::Shift_L);
    wait_until("Shift+Tab comes back to the chosen card", || system.has_focus());

    pointer.tap_key(gtk::gdk::Key::Right);
    wait_until("Right moves to the next card", || light.has_focus());
    assert!(light.is_active(), "and chooses it");
    pointer.tap_key(gtk::gdk::Key::Tab);
    wait_until("Tab leaves the theme cards from the new choice", || !in_cards());
}

/// The capture-phase key controller of `widget`.
fn capture_keys(widget: &impl IsA<gtk::Widget>) -> gtk::EventControllerKey {
    widget
        .observe_controllers()
        .iter::<gtk::glib::Object>()
        .filter_map(Result::ok)
        .filter_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
        .find(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
        .expect("a capture-phase key controller")
}

/// Caps Lock and Num Lock make no other key: the theme cards' arrows
/// still choose, and Tab still leaves the category list, while either is
/// on. Both took the lock as a held modifier and let GTK's own keys run.
///
/// parity: SET-019, ACC-016
#[gtk::test]
fn the_settings_keys_work_with_caps_lock_or_num_lock_on() {
    use gtk::glib::translate::IntoGlib;
    let _theme = ThemeGuard::keep();
    let settings = SettingsTest::open();
    // Before the page shows, which a new pointer would put away.
    let mut pointer = crate::test_support::pointer::Pointer::connect();
    settings
        .page
        .show_view(SettingsView::Category(Category::Appearance));
    let system = settings.theme_radio("System");
    let light = settings.theme_radio("Light");
    system.activate();
    wait_until("the cards to be laid out", || light.width() > 0);
    assert!(system.grab_focus());
    let (x, y) =
        crate::test_support::pointer::screen_point(&mut pointer, &settings.test.window, (4.0, 4.0), (8, 8));
    // The keyboard follows the pointer on the private display. It rests on
    // the window's edge, where no widget has a tooltip.
    pointer.move_to(x, y);
    wait_until("the chosen card to have the keyboard", || system.has_focus());
    // Caps Lock, and the bit X11 gives Num Lock.
    let locks = gtk::gdk::ModifierType::LOCK_MASK | gtk::gdk::ModifierType::from_bits_truncate(1 << 4);
    let press = |keys: &gtk::EventControllerKey, key: gtk::gdk::Key| {
        keys.emit_by_name::<bool>("key-pressed", &[&key.into_glib(), &0_u32, &locks])
    };
    let cards = system
        .ancestor(super::radio_cards::RadioCards::static_type())
        .expect("the theme cards");

    assert!(
        press(&capture_keys(&cards), gtk::gdk::Key::Right),
        "Right is taken"
    );
    assert!(light.is_active(), "and chooses the next card");
}

/// "Icons from Windows icon files" is off by default with no file chosen;
/// turned on with chosen files, it saves both, says how many icons the
/// files gave, and the navigation pane draws them. The files are
/// synthetic, built in the test; the file dialog itself is GTK's and is
/// not driven, so the chosen paths are saved as its answer would be.
///
/// parity: LOOK-030
#[gtk::test]
fn icons_from_windows_icon_files_are_off_until_chosen() {
    use ox_core::windows_icons::synthetic::SyntheticIconFile;
    use ox_core::windows_icons::IconRole;

    use crate::icons::{user_icons, Art, ArtImage};

    let settings = SettingsTest::open();
    let row = settings.row("Icons from Windows icon files");
    let switch = switch_of(&row);
    assert!(!switch.is_active(), "off by default");
    assert_eq!(row.shown_description(), "Off: OpenXplorer's own icons");
    let files_row = settings.row("Windows icon files");
    assert_eq!(files_row.shown_description(), "No files chosen");
    // Both close the Icons group (LOOK-029), one more source of the same
    // icons.
    let file_icons = settings
        .page
        .category_section(Category::Appearance)
        .groups()
        .into_iter()
        .find(|group| group.heading_text().trim() == "Icons")
        .expect("Appearance has Icons");
    let titles: Vec<&str> = file_icons.rows().iter().map(|row| row.text().title).collect();
    assert_eq!(
        titles[titles.len() - 4..],
        [
            "Icons from Windows icon files",
            "Windows icon files",
            "Windows Explorer icons folder",
            "Windows symbol font"
        ]
    );
    let font_row = settings.row("Windows symbol font");
    assert_eq!(font_row.shown_description(), "No font chosen");
    let clear = files_row
        .controls()
        .into_iter()
        .filter_map(|control| control.downcast::<gtk::Button>().ok())
        .find(|button| button.label().as_deref() == Some("Clear"))
        .expect("a Clear button");
    assert!(!clear.is_sensitive(), "nothing to clear");
    assert!(!settings.saved_preferences().use_icon_files);

    let folder = tempfile::tempdir().expect("a temporary folder");
    let imageres = folder.path().join("imageres.dll.mun");
    std::fs::write(&imageres, SyntheticIconFile::with_groups(&[3, 32]).build()).expect("written");
    switch.set_active(true);
    wait_until("the switch to be saved", || {
        settings.saved_preferences().use_icon_files
    });
    // The row says so once the page hears of the save.
    wait_until("the row to say no file is chosen", || {
        row.shown_description() == "On, but no file is chosen yet"
    });
    settings
        .page
        .save_preferences(ox_core::settings::PreferencesUpdate {
            icon_files: Some(vec![imageres.display().to_string()]),
            ..ox_core::settings::PreferencesUpdate::default()
        });
    wait_until("the files to be saved", || {
        !settings.saved_preferences().icon_files.is_empty()
    });
    wait_until("the files to be read", || {
        user_icons::status() == user_icons::Status::Ready { found: 2 }
    });
    wait_until("the row to say so", || {
        row.shown_description() == format!("2 of {} icons come from the chosen files", IconRole::ALL.len())
    });
    assert_eq!(files_row.shown_description(), "imageres.dll.mun");
    assert!(clear.is_sensitive());
    let sidebar_drive = descendants::<ArtImage>(&settings.test.window)
        .into_iter()
        .find(|image| image.art() == Some(Art::Glyph(crate::icons::Icon::HardDrive)))
        .expect("the navigation pane shows Local Disk");
    wait_until("Local Disk to show the file's icon", || {
        sidebar_drive.shows_user_icon()
    });

    clear.emit_clicked();
    wait_until("the files to be forgotten", || {
        settings.saved_preferences().icon_files.is_empty()
    });
    wait_until("the app's own icons to return", || {
        !sidebar_drive.shows_user_icon()
    });
    switch.set_active(false);
    wait_until("the switch to be saved off", || {
        !settings.saved_preferences().use_icon_files
    });
}

/// "Use system icons" is off by default, draws desktop-theme names when
/// turned on, ignores File icons choices while on, and puts the bundled
/// Fluent icons and the chosen File icons back when turned off.
#[gtk::test]
fn system_icons_are_off_until_chosen_and_restore_fluent_icons() {
    use ox_core::settings::FileIcons;

    use crate::icons::{file_icons, system_icons, Art, ArtImage, Icon};

    let _off = system_icons::OffAtEnd;
    let settings = SettingsTest::open();
    let row = settings.row("Use system icons");
    let switch = switch_of(&row);
    assert!(!switch.is_active(), "off by default");
    assert!(!system_icons::enabled());
    assert!(!settings.saved_preferences().use_system_icons);
    let drive_picture = || {
        descendants::<ArtImage>(&settings.test.window)
            .into_iter()
            .find(|image| image.art() == Some(Art::Glyph(Icon::HardDrive)))
            .map(|image| image.picture())
            .expect("the navigation pane shows Local Disk")
    };
    assert_eq!(
        crate::icons::shown_icon_name(&drive_picture()).as_deref(),
        Some(Icon::HardDrive.name()),
        "Fluent by default"
    );

    let mut chosen = FileIcons::new();
    chosen.insert("folder".to_owned(), "zip-folder".to_owned());
    settings
        .page
        .save_preferences(ox_core::settings::PreferencesUpdate {
            file_icons: Some(chosen.clone()),
            ..ox_core::settings::PreferencesUpdate::default()
        });
    wait_until("the chosen folder icon to be saved", || {
        settings.saved_preferences().file_icons == chosen
    });
    wait_until("the chosen folder icon to be read", || {
        file_icons::art_for("folder", Art::Folder) == Art::ZipFolder
    });

    switch.set_active(true);
    wait_until("the switch to be saved on", || {
        settings.saved_preferences().use_system_icons
    });
    wait_until("the desktop-theme icon to be shown", || {
        system_icons::enabled()
            && crate::icons::shown_icon_name(&drive_picture()).as_deref() == Some("drive-harddisk")
    });
    assert_eq!(
        file_icons::art_for("folder", Art::Folder),
        Art::Folder,
        "File icons choices are ignored while system icons are on"
    );

    let sidebar_row = settings.row("Keep original icons in the sidebar");
    let sidebar_switch = switch_of(&sidebar_row);
    assert!(!sidebar_switch.is_active(), "off by default");
    sidebar_switch.set_active(true);
    wait_until("the sidebar choice to be saved on", || {
        settings.saved_preferences().keep_sidebar_icons
    });
    wait_until("the sidebar to keep the Fluent icon", || {
        crate::icons::shown_icon_name(&drive_picture()).as_deref() == Some(Icon::HardDrive.name())
    });
    sidebar_switch.set_active(false);
    wait_until("the sidebar choice to be saved off", || {
        !settings.saved_preferences().keep_sidebar_icons
    });
    wait_until("the sidebar to use the desktop theme again", || {
        crate::icons::shown_icon_name(&drive_picture()).as_deref() == Some("drive-harddisk")
    });

    switch.set_active(false);
    wait_until("the switch to be saved off", || {
        !settings.saved_preferences().use_system_icons
    });
    wait_until("the Fluent icon to return", || {
        !system_icons::enabled()
            && crate::icons::shown_icon_name(&drive_picture()).as_deref() == Some(Icon::HardDrive.name())
    });
    wait_until("the chosen folder icon to apply again", || {
        file_icons::art_for("folder", Art::Folder) == Art::ZipFolder
    });
}

/// "Windows Explorer icons folder" says no folder is chosen until one is,
/// then the folder's name and how many of the commands it draws once
/// Windows icon files are on; Clear forgets it. The folder and its
/// pictures are made up in the test, never Windows'.
///
/// parity: LOOK-034
#[gtk::test]
fn the_explorer_icons_folder_row_says_what_the_folder_draws() {
    use crate::icons::explorer_icons;

    let settings = SettingsTest::open();
    let row = settings.row("Windows Explorer icons folder");
    assert_eq!(row.shown_description(), "No folder chosen");
    let clear = row
        .controls()
        .into_iter()
        .filter_map(|control| control.downcast::<gtk::Button>().ok())
        .find(|button| button.label().as_deref() == Some("Clear"))
        .expect("a Clear button");
    assert!(!clear.is_sensitive(), "nothing to clear");
    let folder = tempfile::tempdir().expect("a temporary folder");
    let images = folder.path().join("images");
    let dark = images.join("contrast-standard/theme-light");
    std::fs::create_dir_all(&dark).expect("a look folder");
    std::fs::write(
        dark.join("windows.cut.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"><rect width=\"16\" height=\"16\"/></svg>",
    )
    .expect("written");
    settings
        .page
        .save_preferences(ox_core::settings::PreferencesUpdate {
            explorer_icons: Some(images.display().to_string()),
            ..ox_core::settings::PreferencesUpdate::default()
        });
    wait_until("the folder to be saved", || {
        settings.saved_preferences().explorer_icons.is_some()
    });
    // The row describes the folder once the page hears of the save.
    wait_until("the row to name the folder", || {
        row.shown_description() == "images · used while Icons from Windows icon files is on"
    });
    assert!(clear.is_sensitive());
    settings
        .page
        .save_preferences(ox_core::settings::PreferencesUpdate {
            use_icon_files: Some(true),
            ..ox_core::settings::PreferencesUpdate::default()
        });
    let wanted = explorer_icons::mapped_files().len();
    wait_until("the row to count the pictures", || {
        row.shown_description() == format!("images · 1 of {wanted} pictures")
    });
    clear.emit_clicked();
    wait_until("the folder to be forgotten", || {
        settings.saved_preferences().explorer_icons.is_none()
    });
    // The icons follow the settings once the window hears of the save.
    wait_until("the icons to forget the folder", || {
        explorer_icons::status() == explorer_icons::Status::Off
    });
    settings
        .page
        .save_preferences(ox_core::settings::PreferencesUpdate {
            use_icon_files: Some(false),
            ..ox_core::settings::PreferencesUpdate::default()
        });
}

/// "Run installed apps' launchers on double-click" is off, as opening never
/// runs anything by default (OPEN-007), and saves the choice.
///
/// parity: OPEN-029
#[gtk::test]
fn the_run_installed_launchers_switch_is_off_and_saves_the_choice() {
    let settings = SettingsTest::open();
    let switch = switch_of(&settings.row("Run installed apps' launchers on double-click"));
    assert!(!switch.is_active(), "off by default");

    switch.set_active(true);
    wait_until("the choice to be saved", || {
        settings.saved_preferences().run_installed_launchers
    });
}

/// One new switch on its page, its key in `settings.json`, and its
/// default.
struct NewSwitch {
    category: Category,
    title: &'static str,
    key: &'static str,
    default: bool,
}

/// The switches for owner choices that differ from Windows, and the
/// Linux name characters: each starts at the owner's default, saves its
/// own key once changed, and keeps the settings file a new installation's
/// once changed back (#106, #116, #191, #212, #227, #273, #382).
#[gtk::test]
fn the_new_switches_start_at_the_owners_defaults_and_save_their_keys() {
    let switches = [
        NewSwitch {
            category: Category::Search,
            title: "Show all search matches (like Windows)",
            key: "showAllSearchMatches",
            default: false,
        },
        NewSwitch {
            category: Category::Appearance,
            title: "Neutral selection colors (like Windows)",
            key: "neutralSelectionColors",
            default: false,
        },
        NewSwitch {
            category: Category::Appearance,
            title: "Show Recent files in the navigation pane",
            key: "recentFilesInNavigationPane",
            default: true,
        },
        NewSwitch {
            category: Category::DefaultApps,
            title: "Connect to shares opened by other apps right away (like Windows)",
            key: "connectExternalShares",
            default: false,
        },
        NewSwitch {
            category: Category::DefaultApps,
            title: "Block the app while its Open/Save dialog is open (like Windows)",
            key: "modalDialogsOnGnome",
            default: false,
        },
        NewSwitch {
            category: Category::FilesAndFolders,
            title: "Allow Linux file name characters when renaming",
            key: "allowLinuxNameCharacters",
            default: false,
        },
        NewSwitch {
            category: Category::FilesAndFolders,
            title: "Add “ - Shortcut” to new shortcuts",
            key: "shortcutSuffix",
            default: true,
        },
        NewSwitch {
            category: Category::FilesAndFolders,
            title: "Sort folder shortcuts with folders",
            key: "sortFolderShortcutsWithFolders",
            default: false,
        },
        NewSwitch {
            category: Category::FilesAndFolders,
            title: "Show check boxes only while Ctrl is held",
            key: "itemChecksOnCtrl",
            default: true,
        },
        NewSwitch {
            category: Category::FilesAndFolders,
            title: "File organizer rules",
            key: "fileOrganizer",
            default: true,
        },
    ];
    let settings = SettingsTest::open();
    let stored = || {
        std::fs::read_to_string(settings.test.settings_directory().join("settings.json")).unwrap_or_default()
    };
    for new in &switches {
        let switch = switch_of(&settings.row_in(new.category, new.title));
        assert_eq!(switch.is_active(), new.default, "{}", new.title);
        switch.set_active(!new.default);
        wait_until("the choice to be saved", || stored().contains(new.key));
        settings.test.wait_for_saves();
        switch.set_active(new.default);
        wait_until("the default to be saved", || !stored().contains(new.key));
        settings.test.wait_for_saves();
    }
}

/// While the settings file cannot be read, the defaults shown in its place
/// are not exported over an earlier export that has the user's settings.
///
/// parity: SET-005
#[gtk::test]
fn defaults_shown_for_a_damaged_file_are_not_exported() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("settings", None);
    let page = settings_page_of(&test);
    let file = test.settings_directory().join("settings.json");
    std::fs::write(&file, "{\"preferences\": {").expect("a damaged file");
    test.context.reload_settings();
    wait_until("the damaged file to be noticed", || {
        test.context.unreadable_settings().is_some()
    });
    let export = fixture.path("My settings.json");
    std::fs::write(&export, "the good export").expect("an earlier export");

    super::backup::export_to(&page, gtk::gio::File::for_path(&export));
    crate::test_support::harness::wait_for(std::time::Duration::from_millis(300));

    let kept = std::fs::read_to_string(&export).expect("the export");
    assert_eq!(kept, "the good export");
}
