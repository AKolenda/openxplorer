// SPDX-License-Identifier: AGPL-3.0-only
//! Custom keyboard shortcuts (`customShortcuts`): a key the user gives a
//! command runs it at once and its old key stops, a key another command
//! has is refused, and turning "Use custom keyboard shortcuts" off, as
//! Pure Windows mode does, gives every command its own keys back without
//! forgetting the custom ones.

use gtk::gdk;
use gtk::prelude::*;
use ox_core::settings::CustomShortcuts;

use super::file_ops_support::{is_triggered_by, shortcuts_of};
use crate::test_support::harness::{wait_until, Fixture, TestWindow};
use crate::window::shortcut_registry::{
    add_live_shortcuts, check_key, command_keys, commands, custom_keys, live_entries, pressed_key,
    reset_conflict, set_custom_shortcuts, CustomShortcutsOn, Refusal,
};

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
