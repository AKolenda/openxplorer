// SPDX-License-Identifier: AGPL-3.0-only
//! The command palette (Ctrl+Shift+P, "…" > "Command palette…"): what it
//! finds, how its keys move and run, typed paths completed and opened,
//! and Settings' "Command palette" (`commandPalette`), which Pure Windows
//! mode turns off, leaving neither the key nor the menu item while F1
//! stays Help.

use gtk::glib;
use gtk::glib::translate::IntoGlib;
use gtk::prelude::*;
use ox_core::settings::PreferencesUpdate;

use super::support::{app_menu, menu_button_with_class};
use crate::test_support::harness::{application, capture, wait_until, Fixture, TestWindow, ThemeGuard};
use crate::window::command_palette::{Kind, Target};

/// Presses `key` in the palette's field, through its key controller, as
/// the keyboard does: whether the palette took it.
fn press(test: &TestWindow, key: gtk::gdk::Key) -> bool {
    let entry = test.window.command_palette().entry().clone();
    let keys = entry
        .observe_controllers()
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .find_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
        .expect("the palette's field takes keys");
    let no_keycode = 0_u32;
    let none = gtk::gdk::ModifierType::empty();
    keys.emit_by_name::<bool>("key-pressed", &[&key.into_glib(), &no_keycode, &none])
}

/// Whether the keyboard is in the palette's field.
fn field_has_keyboard(test: &TestWindow) -> bool {
    let entry = test.window.command_palette().entry().clone();
    gtk::prelude::GtkWindowExt::focus(&test.window)
        .is_some_and(|focus| focus.is_ancestor(&entry) || focus == entry)
}

/// The titles of the palette's rows, in order.
fn titles(test: &TestWindow) -> Vec<String> {
    test.window
        .command_palette()
        .shown()
        .into_iter()
        .map(|row| row.candidate.title)
        .collect()
}

/// The keys of the command palette's action, as GTK parses them.
fn palette_keys(app: &gtk::Application) -> Vec<(gtk::gdk::Key, gtk::gdk::ModifierType)> {
    app.accels_for_action("win.command-palette")
        .iter()
        .filter_map(gtk::accelerator_parse)
        .collect()
}

/// Ctrl+Shift+P, as GTK parses it.
fn ctrl_shift_p() -> (gtk::gdk::Key, gtk::gdk::ModifierType) {
    gtk::accelerator_parse("<Primary><Shift>p").expect("a valid accelerator")
}

/// Turns the command palette off as Settings does, the application's
/// key included, until dropped.
struct PaletteOff {
    app: gtk::Application,
}

impl PaletteOff {
    fn new(test: &TestWindow) -> Self {
        let app = application();
        test.change_preferences(&PreferencesUpdate {
            command_palette: Some(false),
            ..PreferencesUpdate::default()
        });
        crate::window::set_command_palette(&app, false);
        Self { app }
    }
}

impl Drop for PaletteOff {
    fn drop(&mut self) {
        crate::window::set_command_palette(&self.app, true);
    }
}

/// Typed words find a command, best first, with its key; Enter runs it,
/// closes the palette and gives the keyboard back to the file list.
///
/// parity: CMD-042
#[gtk::test]
fn a_command_found_by_typing_runs_and_the_keyboard_comes_back() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window.folder_pane().focus_view();
    let tabs = test.window.tab_count();

    test.activate("command-palette", None);
    let palette = test.window.command_palette();
    assert!(palette.is_open());
    assert!(field_has_keyboard(&test));
    // Nothing typed: the commands, each named as the keyboard shortcuts
    // window names it, with its key.
    let shown = palette.shown();
    let new_tab = shown
        .iter()
        .find(|row| row.candidate.title == "New tab")
        .expect("New tab is offered");
    assert_eq!(new_tab.candidate.shortcut.as_deref(), Some("Ctrl+T"));
    assert!(
        !shown.iter().any(|row| row.candidate.title == "Command palette"),
        "it does not offer itself"
    );

    palette.entry().set_text("new tab");
    let first = palette.shown().into_iter().next().expect("a match");
    assert_eq!(first.candidate.target, Target::Command("win.new-tab".to_owned()));
    assert_eq!(palette.selected(), Some(0));
    palette.entry().emit_activate();

    wait_until("the new tab", || test.window.tab_count() == tabs + 1);
    assert!(!palette.is_open());
    assert!(!field_has_keyboard(&test));
}

/// Up and Down move through the rows and stop at either end; Escape
/// closes the palette and gives the keyboard back where it was; a view
/// chosen in it is the view the window shows.
///
/// parity: CMD-042
#[gtk::test]
fn the_arrows_move_escape_closes_and_a_view_command_runs_with_its_target() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window.folder_pane().focus_view();
    let focus = gtk::prelude::GtkWindowExt::focus(&test.window).expect("the file list has the keyboard");

    test.activate("command-palette", None);
    let palette = test.window.command_palette();
    palette.entry().set_text("tab");
    assert!(palette.shown().len() > 2, "{:?}", titles(&test));
    assert!(press(&test, gtk::gdk::Key::Down));
    assert!(press(&test, gtk::gdk::Key::Down));
    assert_eq!(palette.selected(), Some(2));
    assert!(press(&test, gtk::gdk::Key::Up));
    assert!(press(&test, gtk::gdk::Key::Up));
    assert!(press(&test, gtk::gdk::Key::Up));
    assert_eq!(palette.selected(), Some(0));
    assert!(press(&test, gtk::gdk::Key::Escape));
    assert!(!palette.is_open());
    assert_eq!(gtk::prelude::GtkWindowExt::focus(&test.window), Some(focus));

    // From another view, so the Details view is the palette's doing.
    test.activate("view", Some("compact"));
    wait_until("the List view", || {
        test.action_state("view").as_deref() == Some("compact")
    });
    test.activate("command-palette", None);
    assert!(palette.entry().text().is_empty(), "it opens with nothing typed");
    palette.entry().set_text("details");
    let found = palette.shown();
    let details = found
        .iter()
        .position(|row| row.candidate.target == Target::Command("win.view::details".to_owned()))
        .expect("the Details view is offered");
    for _ in 0..details {
        press(&test, gtk::gdk::Key::Down);
    }
    palette.entry().emit_activate();
    wait_until("the Details view", || {
        test.action_state("view").as_deref() == Some("details")
    });

    // The tab numbers, whose target is a number, run too.
    test.window
        .add_tab(&fixture.uri_of("Documents"))
        .expect("a second tab");
    test.wait_for_listing("the second tab");
    test.activate("command-palette", None);
    palette.entry().set_text("go to tab 1");
    let first = palette.shown().into_iter().next().expect("a match");
    assert_eq!(first.candidate.title, "Go to tab 1");
    palette.entry().emit_activate();
    wait_until("the first tab", || {
        test.window.current_uri() == Some(fixture.uri())
    });
}

/// A typed path lists itself and, once its folder is listed, the names
/// that complete it; Tab completes the selected one and Enter opens it.
///
/// parity: CMD-042
#[gtk::test]
fn a_typed_path_is_completed_and_opened() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("command-palette", None);
    let palette = test.window.command_palette();
    let root = fixture.root().display().to_string();
    let typed = format!("{root}/Doc");
    let documents = format!("{root}/Documents/");

    palette.entry().set_text(&typed);
    wait_until("the folder's names", || titles(&test).contains(&documents));
    let shown = palette.shown();
    assert_eq!(shown[0].candidate.target, Target::TypedPath(typed.clone()));
    assert_eq!(shown[1].candidate.kind, Kind::Path);
    assert_eq!(shown[1].candidate.title, documents);
    // The typed letters of the name are the ones in bold.
    let start = root.chars().count() + 1;
    assert_eq!(shown[1].positions, [start, start + 1, start + 2]);
    test.activate("theme", Some("light"));
    capture(&test.window, "command-palette-path-light.png");

    assert!(press(&test, gtk::gdk::Key::Down));
    assert!(press(&test, gtk::gdk::Key::Tab));
    assert_eq!(palette.entry().text(), documents);
    assert!(palette.is_open(), "Tab completes without running");
    palette.entry().emit_activate();

    wait_until("the typed folder", || {
        test.window.current_uri() == Some(fixture.uri_of("Documents")) && !test.window.is_loading()
    });
    assert!(!palette.is_open());
}

/// The palette in both themes, with nothing typed and with a query, for
/// review: it lies at the top of the content, on the menus' surface.
#[gtk::test]
fn the_command_palette_is_captured_light_and_dark() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    for theme in ["light", "dark"] {
        test.activate("theme", Some(theme));
        test.activate("command-palette", None);
        let palette = test.window.command_palette();
        capture(&test.window, &format!("command-palette-empty-{theme}.png"));
        palette.entry().set_text("sh");
        capture(&test.window, &format!("command-palette-query-{theme}.png"));
        press(&test, gtk::gdk::Key::Escape);
    }
}

/// Settings' "Command palette" off, as Pure Windows mode sets it:
/// Ctrl+Shift+P is no key of the app's, "…" has no "Command palette…",
/// and the action opens nothing. F1 stays Windows' Help key either way.
///
/// parity: CMD-042
#[gtk::test]
fn turned_off_neither_the_key_nor_the_menu_opens_it_and_f1_stays_help() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let app = application();
    assert_eq!(palette_keys(&app), [ctrl_shift_p()]);
    assert_eq!(app.accels_for_action("win.help"), ["F1"]);
    let more_button = menu_button_with_class(&test, "more-command");
    let more = app_menu(&more_button);
    let labels = || {
        more.items()
            .into_iter()
            .map(|item| item.label)
            .collect::<Vec<_>>()
    };
    let listed = labels();
    let at = listed
        .iter()
        .position(|label| label == "Command palette…")
        .expect("\"…\" lists it while on");
    assert_eq!(listed.get(at + 1).map(String::as_str), Some("Properties"));

    let off = PaletteOff::new(&test);
    assert!(app.accels_for_action("win.command-palette").is_empty());
    assert_eq!(app.accels_for_action("win.help"), ["F1"]);
    test.window.update_more_menu();
    assert!(
        !labels().contains(&"Command palette…".to_owned()),
        "{:?}",
        labels()
    );
    test.activate("command-palette", None);
    assert!(test
        .window
        .made_command_palette()
        .is_none_or(|palette| !palette.is_open()));

    drop(off);
    assert_eq!(palette_keys(&app), [ctrl_shift_p()]);
}
