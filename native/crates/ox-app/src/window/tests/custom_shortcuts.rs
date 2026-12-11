// SPDX-License-Identifier: AGPL-3.0-only
//! Custom keyboard shortcuts (`customShortcuts`): a key the user gives a
//! command runs it at once and its old key stops, a key another command
//! has is refused, and turning "Use custom keyboard shortcuts" off, as
//! Pure Windows mode does, gives every command its own keys back without
//! forgetting the custom ones. The tests that press real keys, with the
//! X server's XTEST extension, run only in check.py's isolated session.

use gtk::gdk;
use gtk::prelude::*;
use ox_core::settings::CustomShortcuts;

use super::file_ops_support::{is_triggered_by, shortcuts_of};
use crate::test_support::harness::{wait_for, wait_for_frames, wait_until, Fixture, TestWindow};
use crate::test_support::pointer::{screen_point, Pointer};
use crate::window::folder_pane::FolderView;
use crate::window::shortcut_registry::{
    add_live_shortcuts, check_key, command_keys, commands, custom_keys, live_entries, pressed_key,
    reset_conflict, set_custom_shortcuts, CustomShortcutsOn, Refusal,
};
use crate::window::window_action::WindowAction;

/// Runs the window's capture-phase shortcut for `keyval` with
/// `modifiers`, as GTK would before the focused widget; whether one ran.
fn press(test: &TestWindow, keyval: gdk::Key, modifiers: gdk::ModifierType) -> bool {
    shortcuts_of(test.window.upcast_ref(), gtk::PropagationPhase::Capture)
        .into_iter()
        .filter(|shortcut| {
            shortcut
                .trigger()
                .is_some_and(|trigger| is_triggered_by(&trigger, keyval, modifiers))
        })
        .any(|shortcut| {
            shortcut.action().is_some_and(|action| {
                action.activate(
                    gtk::ShortcutActionFlags::empty(),
                    &test.window,
                    shortcut.arguments().as_ref(),
                )
            })
        })
}

/// A new key for New tab opens a tab at once and Ctrl+T no longer does;
/// a new key for Refresh is the application's accelerator in place of
/// F5. With the custom keys off, as Pure Windows mode turns them, the own
/// keys work again, and on again the custom ones are back.
///
/// parity: CMD-043
#[gtk::test]
fn a_custom_key_runs_its_command_at_once_and_the_old_key_stops() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let app = test.window.application().expect("the window's application");
    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let ctrl_alt = ctrl | gdk::ModifierType::ALT_MASK;
    let refresh_keys = || app.accels_for_action("win.refresh");

    let custom = CustomShortcutsOn::new(
        &app,
        &[
            ("win.new-tab", &["<Control><Alt>t"]),
            ("win.refresh", &["<Control>F12"]),
        ],
    );
    assert!(!press(&test, gdk::Key::t, ctrl), "Ctrl+T no longer opens a tab");
    assert!(press(&test, gdk::Key::t, ctrl_alt), "Ctrl+Alt+T opens one");
    wait_until("the new tab", || test.window.tab_count() == 2);
    assert_eq!(refresh_keys(), ["<Control>F12"]);

    let shortcuts: CustomShortcuts = [
        ("win.new-tab".to_owned(), vec!["<Control><Alt>t".to_owned()]),
        ("win.refresh".to_owned(), vec!["<Control>F12".to_owned()]),
    ]
    .into();
    set_custom_shortcuts(&app, false, &shortcuts);
    assert!(
        !press(&test, gdk::Key::t, ctrl_alt),
        "off, the custom key does nothing"
    );
    assert!(
        refresh_keys().iter().any(|key| key == "F5"),
        "{:?}",
        refresh_keys()
    );
    assert!(press(&test, gdk::Key::t, ctrl), "off, Ctrl+T opens a tab again");
    wait_until("the third tab", || test.window.tab_count() == 3);

    set_custom_shortcuts(&app, true, &shortcuts);
    assert!(!press(&test, gdk::Key::t, ctrl), "on again, Ctrl+T does nothing");
    assert_eq!(refresh_keys(), ["<Control>F12"]);

    drop(custom);
    assert!(refresh_keys().iter().any(|key| key == "F5"));
    assert!(press(&test, gdk::Key::t, ctrl), "the own keys are back");
}

/// A key another command has is refused, naming that command, until that
/// command lets it go; a key that types needs Ctrl, Alt or Super, while F1
/// to F12 work alone.
///
/// parity: CMD-043
#[gtk::test]
fn a_key_another_command_has_is_refused() {
    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let none = gdk::ModifierType::empty();
    let taken = check_key("win.refresh", gdk::Key::t, ctrl, None);
    assert_eq!(taken, Err(Refusal::Taken("New tab".to_owned())));
    assert_eq!(
        taken.unwrap_err().message(),
        "Already assigned to New tab. Clear that shortcut first."
    );
    assert_eq!(
        check_key("win.refresh", gdk::Key::space, ctrl, None),
        Err(Refusal::Taken(
            "Select or clear the item the keyboard is on".to_owned()
        ))
    );
    assert_eq!(
        check_key("win.refresh", gdk::Key::t, none, None),
        Err(Refusal::NeedsModifier)
    );
    assert_eq!(
        check_key("win.refresh", gdk::Key::Home, none, None),
        Err(Refusal::NeedsModifier)
    );
    assert_eq!(
        check_key("win.refresh", gdk::Key::F12, none, None).as_deref(),
        Ok("F12")
    );
    assert!(
        check_key("win.new-tab", gdk::Key::t, ctrl, None).is_ok(),
        "its own key"
    );

    let moved: CustomShortcuts = [("win.new-tab".to_owned(), vec!["<Control><Alt>t".to_owned()])].into();
    assert!(
        check_key("win.refresh", gdk::Key::t, ctrl, Some(&moved)).is_ok(),
        "Ctrl+T is free once New tab has another key"
    );
    assert_eq!(
        check_key(
            "win.refresh",
            gdk::Key::T,
            ctrl | gdk::ModifierType::ALT_MASK,
            Some(&moved)
        ),
        Err(Refusal::Taken("New tab".to_owned()))
    );
}

/// A key the window menu, or text fields, use is no command's, unless it
/// is the command's own; a key typed with the Shift that makes its symbol
/// reads as its symbol, so Ctrl+? is Keyboard shortcuts' own; and resetting
/// a command whose own key another command took is refused, naming it.
///
/// parity: CMD-043
#[gtk::test]
fn keys_of_the_window_menu_and_text_fields_and_resets_that_clash_are_refused() {
    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let shift = gdk::ModifierType::SHIFT_MASK;
    assert_eq!(
        check_key("win.refresh", gdk::Key::space, gdk::ModifierType::ALT_MASK, None),
        Err(Refusal::Taken("Window menu".to_owned()))
    );
    assert_eq!(
        check_key("win.refresh", gdk::Key::Delete, gdk::ModifierType::empty(), None),
        Err(Refusal::EditsText)
    );
    let cleared: CustomShortcuts = [("win.copy".to_owned(), Vec::new())].into();
    assert_eq!(
        check_key("win.refresh", gdk::Key::c, ctrl, Some(&cleared)),
        Err(Refusal::EditsText),
        "Ctrl+C stays the text fields' Copy"
    );
    assert!(
        check_key("win.copy", gdk::Key::c, ctrl, Some(&cleared)).is_ok(),
        "Copy's own"
    );

    let (key, modifiers) = pressed_key(gdk::Key::question, ctrl | shift, shift);
    assert_eq!((key, modifiers), (gdk::Key::question, ctrl));
    assert_eq!(
        check_key("win.refresh", key, modifiers, None),
        Err(Refusal::Taken("Keyboard shortcuts".to_owned()))
    );
    assert_eq!(
        pressed_key(gdk::Key::N, ctrl | shift, shift),
        (gdk::Key::n, ctrl | shift)
    );
    assert_eq!(
        pressed_key(gdk::Key::ISO_Left_Tab, ctrl | shift, shift),
        (gdk::Key::Tab, ctrl | shift)
    );

    let taken: CustomShortcuts = [
        ("win.new-tab".to_owned(), Vec::new()),
        ("win.refresh".to_owned(), vec!["<Control>t".to_owned()]),
    ]
    .into();
    let new_tab = commands()
        .into_iter()
        .find(|command| command.name == "win.new-tab")
        .expect("New tab is listed");
    assert_eq!(
        reset_conflict(&new_tab, &taken),
        Some(Refusal::Taken("Refresh".to_owned()))
    );
    let free: CustomShortcuts = [("win.new-tab".to_owned(), Vec::new())].into();
    assert_eq!(reset_conflict(&new_tab, &free), None);
}

/// A key written by hand in the settings file that the dialog would
/// refuse binds nothing, and the command keeps its own; an empty list
/// clears them. A sub-view's or a dialog's shortcut follows the custom
/// keys while it is open.
///
/// parity: CMD-043
#[gtk::test]
fn hand_written_keys_are_checked_and_live_shortcuts_follow_the_custom_keys() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let app = test.window.application().expect("the window's application");
    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let action = gtk::CallbackAction::new(|_, _| gtk::glib::Propagation::Stop);
    let controller = gtk::ShortcutController::new();
    add_live_shortcuts(
        &controller,
        || command_keys("win.close-tab", &["<Primary>w"]),
        &action,
    );
    let fires = |keyval, modifiers| {
        controller
            .iter::<gtk::glib::Object>()
            .filter_map(Result::ok)
            .filter_map(|shortcut| shortcut.downcast::<gtk::Shortcut>().ok())
            .any(|shortcut| {
                shortcut
                    .trigger()
                    .is_some_and(|trigger| is_triggered_by(&trigger, keyval, modifiers))
            })
    };
    assert!(fires(gdk::Key::w, ctrl));

    let custom = CustomShortcutsOn::new(
        &app,
        &[
            ("win.refresh", &["a"]),
            ("win.help", &[]),
            ("win.close-tab", &["<Control><Shift>Tab"]),
        ],
    );
    assert_eq!(custom_keys("win.refresh"), None, "a bare letter binds nothing");
    assert!(app.accels_for_action("win.refresh").iter().any(|key| key == "F5"));
    assert_eq!(custom_keys("win.help"), Some(Vec::new()));
    assert!(app.accels_for_action("win.help").is_empty());
    assert!(!fires(gdk::Key::w, ctrl), "the open tab menu's Ctrl+W follows");
    let ctrl_shift = ctrl | gdk::ModifierType::SHIFT_MASK;
    assert!(fires(gdk::Key::Tab, ctrl_shift));

    drop(custom);
    assert!(fires(gdk::Key::w, ctrl));
}

/// A key with Hyper or Meta reads with it; a command given Ctrl+Shift+5
/// is listed with that key alone, not the shifted symbol it is also given
/// so it works as typed; and the live keys of a view that is gone are
/// let go of when the next view adds its own.
///
/// parity: CMD-043
#[gtk::test]
fn keys_read_as_given_and_gone_views_are_let_go_of() {
    let hyper = crate::window::shortcuts_window::key_labels(["<Hyper>a"]);
    assert_ne!(hyper, ["A".to_owned()], "{hyper:?}");
    assert!(!crate::window::same_shortcut_key("<Hyper>F1", "F1"));

    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let app = test.window.application().expect("the window's application");
    let custom = CustomShortcutsOn::new(&app, &[("win.refresh", &["<Control><Shift>5"])]);
    let (rows, _) = test.window.shortcut_rows();
    let refresh = rows
        .iter()
        .find(|row| row.label == "Refresh")
        .expect("Refresh is listed");
    assert_eq!(refresh.keys, ["Ctrl+Shift+5"]);
    drop(custom);

    let action = gtk::CallbackAction::new(|_, _| gtk::glib::Propagation::Stop);
    let add_gone_view = || {
        let controller = gtk::ShortcutController::new();
        add_live_shortcuts(&controller, || vec!["F12".to_owned()], &action);
    };
    add_gone_view();
    let before = live_entries();
    for _ in 0..10 {
        add_gone_view();
    }
    assert!(
        live_entries() <= before,
        "{} entries after {before}",
        live_entries()
    );
}

/// How long GTK gets to handle a key from the X server.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(300);

/// Presses `key` on the private display's keyboard with `modifiers` held,
/// then lets the window handle it.
fn press_real(test: &TestWindow, pointer: &mut Pointer, modifiers: &[gdk::Key], key: gdk::Key) {
    for modifier in modifiers {
        pointer.hold_key(*modifier);
    }
    pointer.tap_key(key);
    for modifier in modifiers.iter().rev() {
        pointer.let_go_key(*modifier);
    }
    wait_for(SETTLE);
    wait_for_frames(&test.window, 2);
}

/// Opens a window on the standard fixture with the keyboard on its file
/// list and the pointer over it, which the private display's keyboard
/// follows.
fn window_for_real_keys(fixture: &Fixture) -> (TestWindow, Pointer) {
    // Before the window opens, which a new pointer would put away.
    let mut pointer = Pointer::connect();
    let test = TestWindow::open(&fixture.uri());
    test.window.set_default_size(1280, 800);
    test.window.present();
    test.wait_for_listing("the fixture");
    let (x, y) = screen_point(&mut pointer, &test.window, (640.0, 400.0), (640, 400));
    pointer.move_to(x, y);
    test.window.folder_pane().focus_view();
    wait_for(SETTLE);
    (test, pointer)
}

/// Real keys in the file list: with Select all moved to Ctrl+Alt+A, or
/// cleared, Ctrl+A selects nothing there, where GTK's own list key would
/// otherwise still select every item, and a search box keeps its Ctrl+A;
/// Ctrl+Shift+A, which the list takes for itself, reaches Rename once the
/// user gives it to Rename. With the custom keys off, as Pure Windows mode
/// turns them, or Select all back on its own key, Ctrl+A selects every
/// item again and the list's Ctrl+Shift+A selects none again.
///
/// parity: CMD-043, SEL-004
#[gtk::test]
fn a_ctrl_a_taken_from_select_all_selects_nothing_in_the_file_list() {
    let fixture = Fixture::standard();
    let (test, mut pointer) = window_for_real_keys(&fixture);
    let app = test.window.application().expect("the window's application");
    let count = test.names().len();
    assert!(count > 1, "the fixture lists several items");
    let ctrl = [gdk::Key::Control_L];
    let ctrl_alt = [gdk::Key::Control_L, gdk::Key::Alt_L];
    let ctrl_shift = [gdk::Key::Control_L, gdk::Key::Shift_L];
    let selected = || test.selected_names().len();
    let first = test.names()[0].clone();

    let moved = CustomShortcutsOn::new(&app, &[("win.select-all", &["<Control><Alt>a"])]);
    test.select_named(&first);
    press_real(&test, &mut pointer, &ctrl, gdk::Key::a);
    assert_eq!(selected(), 1, "Ctrl+A no longer selects every item");
    press_real(&test, &mut pointer, &ctrl_alt, gdk::Key::a);
    assert_eq!(selected(), count, "Ctrl+Alt+A does");
    drop(moved);

    let cleared = CustomShortcutsOn::new(&app, &[("win.select-all", &[])]);
    test.select_named(&first);
    test.window.folder_pane().focus_view();
    press_real(&test, &mut pointer, &ctrl, gdk::Key::a);
    assert_eq!(selected(), 1, "a cleared Select all leaves Ctrl+A doing nothing");
    press_real(&test, &mut pointer, &ctrl_shift, gdk::Key::a);
    assert_eq!(selected(), 1, "the list's own Ctrl+Shift+A is off too");
    drop(cleared);

    let rename = CustomShortcutsOn::new(&app, &[("win.rename", &["<Control><Shift>a"])]);
    test.window.folder_pane().focus_view();
    test.select_named(&first);
    press_real(&test, &mut pointer, &ctrl_shift, gdk::Key::a);
    assert!(
        test.window.focus_is_in_text_field(),
        "Ctrl+Shift+A renames, rather than the list selecting none"
    );
    press_real(&test, &mut pointer, &[], gdk::Key::Escape);
    drop(rename);

    let unrelated = CustomShortcutsOn::new(&app, &[("win.refresh", &["<Control>F12"])]);
    test.window.folder_pane().focus_view();
    test.select_named(&first);
    press_real(&test, &mut pointer, &ctrl, gdk::Key::a);
    assert_eq!(selected(), count, "Select all on its own key selects every item");
    press_real(&test, &mut pointer, &ctrl_shift, gdk::Key::a);
    assert_eq!(selected(), 0, "and the list's Ctrl+Shift+A selects none");
    drop(unrelated);

    let shortcuts: CustomShortcuts = [("win.select-all".to_owned(), Vec::new())].into();
    set_custom_shortcuts(&app, false, &shortcuts);
    test.window.folder_pane().focus_view();
    test.select_named(&first);
    press_real(&test, &mut pointer, &ctrl, gdk::Key::a);
    assert_eq!(selected(), count, "off, Ctrl+A selects every item again");
    press_real(&test, &mut pointer, &ctrl_shift, gdk::Key::a);
    assert_eq!(selected(), 0, "and the list's Ctrl+Shift+A selects none again");

    set_custom_shortcuts(&app, true, &shortcuts);
    let search = test.window.search_box().entry();
    search.grab_focus();
    search.set_text("report");
    search.select_region(0, 0);
    press_real(&test, &mut pointer, &ctrl, gdk::Key::a);
    assert_eq!(
        search.selection_bounds(),
        Some((0, 6)),
        "the search box keeps its Ctrl+A"
    );
    search.set_text("");
    set_custom_shortcuts(&app, false, &shortcuts);
}

/// Real keys: a digit with Shift and Ctrl, Ctrl and Alt, Alt or Super,
/// which the keyboard sends as the digit's shifted symbol (Shift+5 is `%`
/// on the private display's US layout), runs the command it was given in
/// every table: an application accelerator (Details pane), a window key
/// before the focused widget (New tab), F6's table (Next region), and the
/// file keys before (Select all) and after the focused widget (Rename).
///
/// parity: CMD-043
#[gtk::test]
fn a_digit_with_shift_runs_its_command_in_every_table() {
    let fixture = Fixture::standard();
    let (test, mut pointer) = window_for_real_keys(&fixture);
    let app = test.window.application().expect("the window's application");
    let first = test.names()[0].clone();
    let views: Vec<String> = FolderView::NAMED
        .iter()
        .map(|view| format!("{}::{}", WindowAction::View.detailed_name(), view.as_str()))
        .collect();
    let combinations: [(&str, &[gdk::Key]); 4] = [
        ("<Control><Shift>", &[gdk::Key::Control_L, gdk::Key::Shift_L]),
        (
            "<Control><Alt><Shift>",
            &[gdk::Key::Control_L, gdk::Key::Alt_L, gdk::Key::Shift_L],
        ),
        ("<Alt><Shift>", &[gdk::Key::Alt_L, gdk::Key::Shift_L]),
        ("<Super><Shift>", &[gdk::Key::Super_L, gdk::Key::Shift_L]),
    ];
    for (modifiers, held) in combinations {
        let keys: Vec<String> = ["5", "6", "7", "8", "9"]
            .iter()
            .map(|digit| format!("{modifiers}{digit}"))
            .collect();
        // Ctrl+Shift+1 to Ctrl+Shift+8 are the views' own keys, cleared
        // first, as the dialog asks.
        let mut given: Vec<(&str, &[&str])> = views.iter().map(|view| (view.as_str(), &[][..])).collect();
        let commands = [
            "win.new-tab",
            "win.select-all",
            "win.rename",
            "region-next",
            "win.details-pane",
        ];
        let cleared: CustomShortcuts = given
            .iter()
            .map(|(view, _)| ((*view).to_owned(), Vec::new()))
            .collect();
        for (command, key) in commands.iter().zip(&keys) {
            let (keyval, held) = gtk::accelerator_parse(key).expect("GTK reads the key");
            assert_eq!(
                check_key(command, keyval, held, Some(&cleared)).as_deref(),
                Ok(gtk::accelerator_name(keyval, held).as_str()),
                "the dialog gives {command} {key}"
            );
        }
        let singles: Vec<[&str; 1]> = keys.iter().map(|key| [key.as_str()]).collect();
        given.extend(
            commands
                .iter()
                .zip(&singles)
                .map(|(command, key)| (*command, &key[..])),
        );
        let custom = CustomShortcutsOn::new(&app, &given);
        test.window.folder_pane().focus_view();
        test.select_named(&first);
        wait_for(SETTLE);

        press_real(&test, &mut pointer, held, gdk::Key::_6);
        assert_eq!(
            test.selected_names().len(),
            test.names().len(),
            "{modifiers}6 selects all"
        );

        test.select_named(&first);
        press_real(&test, &mut pointer, held, gdk::Key::_7);
        assert!(test.window.focus_is_in_text_field(), "{modifiers}7 renames");
        press_real(&test, &mut pointer, &[], gdk::Key::Escape);
        test.window.folder_pane().focus_view();
        wait_for(SETTLE);

        let before = GtkWindowExt::focus(&test.window);
        press_real(&test, &mut pointer, held, gdk::Key::_8);
        assert_ne!(
            GtkWindowExt::focus(&test.window),
            before,
            "{modifiers}8 moves to the next region"
        );

        let shown = || {
            test.window
                .lookup_action("details-pane")
                .and_then(|action| action.state())
                .and_then(|state| state.get::<bool>())
        };
        let before = shown();
        press_real(&test, &mut pointer, held, gdk::Key::_9);
        assert_ne!(shown(), before, "{modifiers}9 toggles the Details pane");

        let tabs = test.window.tab_count();
        press_real(&test, &mut pointer, held, gdk::Key::_5);
        assert_eq!(test.window.tab_count(), tabs + 1, "{modifiers}5 opens a tab");
        test.activate("close-tab", None);
        wait_until("the fixture's tab again", || test.window.tab_count() == tabs);
        test.wait_for_listing("the fixture");
        drop(custom);
    }
}
