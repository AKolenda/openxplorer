// SPDX-License-Identifier: AGPL-3.0-only
//! The question of the very first start: how the app should look and
//! work, as Windows with the app's extras or as Windows alone.
//!
//! Pure Windows mode is off by default, and a new user would otherwise
//! never learn that its switch exists. So the first browsing window of a
//! profile without a settings file asks once (when it is due is decided
//! in `app_context/first_start.rs`). The question is a [`Dialog`] over
//! the window, shown once the window's first frame is on screen, so the
//! folder loads behind it, and an alert for screen readers.
//!
//! It has two choices side by side, each a button with a name and a
//! description, and neither is recommended. "Pure Windows" turns Pure
//! Windows mode on through the code its switch in Settings runs.
//! "Windows with extras" changes nothing, and so do Escape, closing the
//! dialog and closing the window. Either way it is never asked again.
//! The prompt to make the app the default file explorer follows the
//! answer, never beside the question, and Pure Windows mode turns that
//! prompt off as it always does.
//!
//! Another app's Open or Save dialog never asks; the question waits for
//! a browsing window.

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::BrowserWindow;
use crate::app_context::AppContext;
use crate::dialog::{Dialog, DialogButton};

/// The question.
const TITLE: &str = crate::i18n::message_id("How should OpenXplorer look and work?");

/// The choice that keeps the app as it is installed.
const WITH_EXTRAS: &str = crate::i18n::message_id("Windows with extras");

/// What the first choice gives, with the settings as they are installed.
const WITH_EXTRAS_DESCRIPTION: &str = crate::i18n::message_id(
    "Like Windows 11 File Explorer, with additions such as split view and more places in the navigation \
     pane.",
);

/// The choice that turns Pure Windows mode on.
const PURE_WINDOWS: &str = crate::i18n::message_id("Pure Windows");

/// What Pure Windows mode gives.
const PURE_WINDOWS_DESCRIPTION: &str =
    crate::i18n::message_id("Like Windows 11 File Explorer, without the additions.");

/// Where the choice can be changed, by the names Settings uses.
const CHANGE_LATER: &str =
    crate::i18n::message_id("You can change this at any time in Settings → General → Pure Windows mode.");

/// The width the question opens at, which has room for both choices.
const WIDTH: i32 = 600;
/// The narrowest browsing window over which the choices are side by
/// side; over a narrower one they are one above the other.
const NARROWEST_SIDE_BY_SIDE: i32 = 560;
/// The class of the box with the two choices.
const CHOICES_CLASS: &str = "first-start-choices";

/// How the two choices lie over a browsing window `width` wide: side by
/// side, or one above the other where that would squeeze them. A window
/// not yet laid out has no width and counts as wide.
fn orientation_over(width: i32) -> gtk::Orientation {
    if (1..NARROWEST_SIDE_BY_SIDE).contains(&width) {
        gtk::Orientation::Vertical
    } else {
        gtk::Orientation::Horizontal
    }
}

/// One of the two choices: a button with `name` in bold over
/// `description`, both of which screen readers read.
fn choice(name: &str, description: &str) -> gtk::Button {
    let title = gtk::Label::builder()
        .label(name)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["first-start-name"])
        .build();
    let text = gtk::Label::builder()
        .label(description)
        .xalign(0.0)
        .yalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .vexpand(true)
        .css_classes(["first-start-description"])
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    content.append(&title);
    content.append(&text);
    let button = gtk::Button::builder()
        .child(&content)
        .hexpand(true)
        .css_classes(["first-start-choice"])
        .build();
    button.update_property(&[
        gtk::accessible::Property::Label(name),
        gtk::accessible::Property::Description(description),
    ]);
    button
}

/// The choice an arrow key moves the keyboard to from the choice at
/// `focused`: Left and Up to the first, Right and Down to the second, in
/// a right-to-left layout Left and Right the other way round.
fn choice_for_key(key: gdk::Key, focused: usize, right_to_left: bool) -> Option<usize> {
    let (backward, forward) = if right_to_left {
        (gdk::Key::Right, gdk::Key::Left)
    } else {
        (gdk::Key::Left, gdk::Key::Right)
    };
    let target = match key {
        gdk::Key::Up | gdk::Key::KP_Up => 0,
        gdk::Key::Down | gdk::Key::KP_Down => 1,
        key if key == backward => 0,
        key if key == forward => 1,
        _ => return None,
    };
    (target != focused).then_some(target)
}

/// Lets the arrow keys move the keyboard between the two `choices`, as
/// between the options of one question.
fn move_with_arrows(choices: &gtk::Box, buttons: [gtk::Button; 2]) {
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        choices,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, modifiers| {
            if !(modifiers & gtk::accelerator_get_default_mod_mask()).is_empty() {
                return glib::Propagation::Proceed;
            }
            let focused = usize::from(buttons[1].has_focus());
            let right_to_left = choices.direction() == gtk::TextDirection::Rtl;
            match choice_for_key(key, focused, right_to_left) {
                Some(target) => {
                    buttons[target].grab_focus();
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        }
    ));
    choices.add_controller(keys);
}

/// A browsing window of `context` that is open, the active one first.
fn window_of(context: &AppContext) -> Option<BrowserWindow> {
    let windows = gtk::Window::list_toplevels().into_iter();
    let mut windows: Vec<BrowserWindow> = windows
        .filter_map(|window| window.downcast().ok())
        .filter(|window: &BrowserWindow| window.is_mapped() && window.context() == context)
        .collect();
    windows.sort_by_key(|window| !window.is_active());
    windows.into_iter().next()
}

impl BrowserWindow {
    /// Asks the question of the first start in this window, when it is
    /// due and no window of this session has taken it. Another app's Open
    /// or Save dialog never asks, and a window with a question already
    /// open leaves it for the next window. Returns whether it asked; the
    /// prompt to make the app the default then follows the answer.
    pub(crate) fn offer_first_start_choice(&self) -> bool {
        let context = self.context();
        if self.is_file_dialog() || self.has_open_question() || !context.take_first_start_choice() {
            return false;
        }
        self.ask_first_start_choice();
        true
    }

    /// The question, not yet shown, and the answer its second choice
    /// gives.
    fn first_start_dialog(&self) -> (Dialog, DialogButton) {
        let gettext = ox_core::i18n::gettext_static;
        let dialog = Dialog::new(self, gettext(TITLE), "");
        dialog.set_default_size(WIDTH, -1);
        let with_extras = choice(gettext(WITH_EXTRAS), gettext(WITH_EXTRAS_DESCRIPTION));
        let pure_windows = choice(gettext(PURE_WINDOWS), gettext(PURE_WINDOWS_DESCRIPTION));
        let choices = gtk::Box::builder()
            .orientation(orientation_over(self.width()))
            .homogeneous(true)
            .css_classes([CHOICES_CLASS])
            .build();
        choices.append(&with_extras);
        choices.append(&pure_windows);
        move_with_arrows(&choices, [with_extras.clone(), pure_windows.clone()]);
        dialog.add_field(&choices);
        let later = gtk::Label::builder()
            .label(gettext(CHANGE_LATER))
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .hexpand(true)
            .css_classes(["first-start-later"])
            .build();
        dialog.add_footer_start(&later);
        // An alert that reads its heading and where the choice can be
        // changed later.
        dialog.set_accessible_role(gtk::AccessibleRole::AlertDialog);
        dialog.update_relation(&[gtk::accessible::Relation::DescribedBy(&[later.upcast_ref()])]);
        dialog.add_answer(&with_extras);
        let pure = dialog.add_answer(&pure_windows);
        (dialog, pure)
    }

    /// Shows the question and carries out its answer.
    fn ask_first_start_choice(&self) {
        let (dialog, pure) = self.first_start_dialog();
        dialog.open_on_first_button();
        // Closing the window answers as closing the dialog does.
        let closes = self.connect_close_request(glib::clone!(
            #[weak]
            dialog,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                dialog.close();
                glib::Propagation::Proceed
            }
        ));
        // Closing the last window is an answer too. The app ends without a
        // window, so it is held until the answer is in the settings file, or
        // the next start would ask again.
        let held = self.application().map(|app| app.hold());
        let window = self.downgrade();
        let context = self.context().clone();
        glib::spawn_future_local(async move {
            let answer = dialog.next_response().await;
            if answer.is_some() {
                dialog.finish();
            }
            if let Some(window) = window.upgrade() {
                window.disconnect(closes);
            }
            // Escape, closing the dialog and closing the window are the
            // first choice: nothing changes.
            let pure_windows = answer == Some(pure);
            if let Some(window) = window.upgrade() {
                window.folder_pane().focus_view();
            }
            let answered = context.clone();
            context.answer_first_start_choice(pure_windows, move |result| {
                let _held = held;
                // Another window goes on where the one that asked is gone.
                let Some(window) = window
                    .upgrade()
                    .filter(WidgetExt::is_mapped)
                    .or_else(|| window_of(&answered))
                else {
                    return;
                };
                if let Err(error) = result {
                    window.show_message(&error.to_string());
                }
                // Only now, and never under Pure Windows mode, which
                // turned its asking off.
                if window.context().default_prompt_due() {
                    let _ = window.offer_default_prompt();
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use gtk::prelude::*;
    use ox_core::integration::{MimeType, Sandbox};
    use ox_core::settings::{windows_mode, Preferences, Settings, WindowsMode};

    use super::*;
    use crate::integration::{DesktopIntegration, IntegrationFolders, MimeBackend};
    use crate::test_support::harness::{descendants, settle, wait_until, Fixture, TestWindow};
    use crate::window::tests::file_ops_support::{dialog_over, open_dialog, wait_for_no_dialog};

    /// A window of a new profile: no settings file, and the start of the
    /// app marked it as one.
    fn new_profile() -> (Fixture, TestWindow) {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.wait_for_listing("the folder");
        test.context.mark_first_start();
        (fixture, test)
    }

    /// The two choices of the question, in order.
    fn choices(dialog: &Dialog) -> Vec<gtk::Button> {
        descendants::<gtk::Button>(dialog)
            .into_iter()
            .filter(|button| button.has_css_class("first-start-choice"))
            .collect()
    }

    /// The texts of `widget`'s labels.
    fn texts(widget: &impl IsA<gtk::Widget>) -> Vec<String> {
        let labels = descendants::<gtk::Label>(widget);
        labels.iter().map(|label| label.text().to_string()).collect()
    }

    /// The settings as the file holds them once every change is saved.
    fn stored(test: &TestWindow) -> Preferences {
        test.wait_for_saves();
        Settings::open(test.settings_directory())
            .data()
            .preferences
            .clone()
    }

    /// What the file holds before the question is answered, without the
    /// mark that it is due.
    fn before_the_answer(test: &TestWindow) -> Preferences {
        let mut preferences = stored(test);
        assert!(preferences.first_start_choice_due, "the mark is saved");
        preferences.first_start_choice_due = false;
        preferences
    }

    /// A new profile is asked once, over its first window, with two
    /// choices side by side that each have a name and a description, and
    /// where the choice can be changed later. Nothing changes before the
    /// answer, the first choice has the keyboard, and no second window
    /// asks.
    ///
    /// parity: SET-023
    #[gtk::test]
    fn a_new_profile_is_asked_once_with_two_choices() {
        let (fixture, test) = new_profile();
        assert!(test.context.first_start_choice_due());
        assert!(test.window.offer_first_start_choice());
        let dialog = open_dialog(&test);
        assert_eq!(dialog.title().as_deref(), Some(TITLE));
        let both = choices(&dialog);
        assert_eq!(both.len(), 2);
        assert_eq!(texts(&both[0]), [WITH_EXTRAS, WITH_EXTRAS_DESCRIPTION]);
        assert_eq!(texts(&both[1]), [PURE_WINDOWS, PURE_WINDOWS_DESCRIPTION]);
        let row = both[0].parent().and_downcast::<gtk::Box>().expect("the choices");
        assert_eq!(row.orientation(), gtk::Orientation::Horizontal, "side by side");
        assert!(row.is_homogeneous(), "neither is the larger one");
        for choice in &both {
            assert!(!choice.has_css_class("accent"), "neither is recommended");
        }
        assert!(
            dialog.default_widget().is_none(),
            "Enter takes the focused one only"
        );
        assert!(texts(&dialog).contains(&CHANGE_LATER.to_owned()));
        wait_until("the first choice to have the keyboard", || both[0].has_focus());
        assert_eq!(
            windows_mode(&stored(&test)),
            WindowsMode::Off,
            "nothing changed yet"
        );

        let beside = test.open_beside(&fixture.uri());
        assert!(!beside.window.offer_first_start_choice(), "asked once");
        assert!(dialog_over(&beside).is_none());
        dialog.close();
        wait_for_no_dialog(&test);
    }

    /// "Pure Windows" turns Pure Windows mode on as the switch in
    /// Settings does, and the question is never due again.
    ///
    /// parity: SET-023
    #[gtk::test]
    fn pure_windows_turns_the_mode_on_as_its_switch_does() {
        let (_fixture, test) = new_profile();
        let before = before_the_answer(&test);
        assert!(test.window.offer_first_start_choice());
        let dialog = open_dialog(&test);
        choices(&dialog)[1].emit_clicked();
        wait_for_no_dialog(&test);

        let switched = tempfile::tempdir().expect("a temporary folder");
        let mut by_switch = Settings::open(switched.path());
        by_switch.update_preferences(&changes_to(&before)).expect("saved");
        let by_switch = by_switch.set_windows_mode(true).expect("saved");
        let after = stored(&test);
        assert_eq!(windows_mode(&after), WindowsMode::On);
        assert_eq!(after, by_switch, "exactly what the switch does");
        assert!(
            !after.ask_to_make_default,
            "and so no prompt to make the app the default"
        );
        assert!(!test.context.first_start_choice_due());
        assert!(!test.window.offer_first_start_choice(), "never again");
    }

    /// The update that brings default preferences to `preferences`, as
    /// far as a new profile differs from the defaults.
    fn changes_to(preferences: &Preferences) -> ox_core::settings::PreferencesUpdate {
        ox_core::settings::PreferencesUpdate {
            settings_search_hint_seen: Some(preferences.settings_search_hint_seen),
            star_prompt_launches: Some(preferences.star_prompt_launches),
            ..ox_core::settings::PreferencesUpdate::default()
        }
    }

    /// "Windows with extras", Escape or closing the dialog, and closing
    /// the window all change no setting, and the question is never due
    /// again, in this start or the next.
    ///
    /// parity: SET-023
    #[gtk::test]
    fn every_other_answer_changes_nothing_and_is_final() {
        type Answer = fn(&TestWindow, &Dialog);
        let answers: [(&str, Answer); 3] = [
            ("Windows with extras", |_, dialog| {
                choices(dialog)[0].emit_clicked();
            }),
            ("Escape or closing the dialog", |_, dialog| dialog.close()),
            ("closing the window", |test, _| test.window.close()),
        ];
        for (name, answer) in answers {
            let (_fixture, test) = new_profile();
            let before = before_the_answer(&test);
            assert!(test.window.offer_first_start_choice(), "{name}");
            let dialog = open_dialog(&test);
            answer(&test, &dialog);
            wait_until(name, || !dialog.is_visible());
            assert_eq!(stored(&test), before, "{name}: no setting changed");
            assert!(!test.context.first_start_choice_due(), "{name}");
            let next_start = crate::app_context::AppContext::new(
                crate::test_support::harness::skin(),
                Settings::open(test.settings_directory()),
            );
            next_start.mark_first_start();
            assert!(!next_start.first_start_choice_due(), "{name}: never again");
        }
    }

    /// A window whose default applications live in memory, all Dolphin's,
    /// in a new profile whose start armed the prompt to make the app the
    /// default too.
    fn new_profile_with_both_questions() -> (Fixture, TestWindow, tempfile::TempDir) {
        let fixture = Fixture::standard();
        let (backend, _handlers): (_, Arc<Mutex<BTreeMap<MimeType, String>>>) =
            MimeBackend::in_memory("org.kde.dolphin.desktop");
        let root = tempfile::tempdir().expect("a temporary folder");
        let folders = IntegrationFolders::inside(root.path());
        let test = TestWindow::open_prepared(&fixture.uri(), |context| {
            let integration = DesktopIntegration::with_mime_backend(&folders, Sandbox::Host, backend);
            context.use_desktop_integration(integration);
        });
        test.wait_for_listing("the folder");
        test.context.mark_first_start();
        test.context.arm_default_prompt();
        (fixture, test, root)
    }

    /// The prompt to make the app the default file explorer waits for the
    /// answer: it is not beside the question, comes after "Windows with
    /// extras", and never after "Pure Windows", which turns it off.
    ///
    /// parity: SET-023, INT-008
    #[gtk::test]
    fn the_default_prompt_follows_the_answer_and_never_pure_windows() {
        let (_fixture, test, _root) = new_profile_with_both_questions();
        test.window.offer_start_questions();
        let question = open_dialog(&test);
        assert_eq!(question.title().as_deref(), Some(TITLE));
        settle();
        assert!(test.context.default_prompt_due(), "the prompt waits");
        choices(&question)[0].emit_clicked();
        wait_until("the prompt to make the app the default", || {
            dialog_over(&test).is_some_and(|dialog| dialog != question)
        });
        let prompt = open_dialog(&test);
        assert_ne!(prompt.title().as_deref(), Some(TITLE));
        prompt.close();
        wait_for_no_dialog(&test);

        let (_fixture, test, _root) = new_profile_with_both_questions();
        test.window.offer_start_questions();
        let question = open_dialog(&test);
        choices(&question)[1].emit_clicked();
        wait_for_no_dialog(&test);
        assert_eq!(windows_mode(&stored(&test)), WindowsMode::On);
        wait_until("the prompt to be given up", || !test.context.default_prompt_due());
        settle();
        assert!(dialog_over(&test).is_none(), "Pure Windows mode never asks");
    }

    /// A second window does not ask about the default file manager while the
    /// question is open in the first one: the answer may turn that off. When
    /// the first window is closed, the second asks.
    ///
    /// parity: SET-023, INT-008
    #[gtk::test]
    fn no_window_asks_beside_the_open_question() {
        let (fixture, test, _root) = new_profile_with_both_questions();
        test.window.offer_start_questions();
        let question = open_dialog(&test);
        let beside = test.open_beside(&fixture.uri());
        beside.window.offer_start_questions();
        settle();
        assert!(dialog_over(&beside).is_none(), "nothing beside the question");
        assert!(test.context.default_prompt_due(), "the prompt waits");
        choices(&question)[1].emit_clicked();
        wait_until("the prompt to be given up", || !test.context.default_prompt_due());
        settle();
        assert!(dialog_over(&beside).is_none() && dialog_over(&test).is_none());

        let (fixture, test, _root) = new_profile_with_both_questions();
        test.window.offer_start_questions();
        open_dialog(&test);
        let beside = test.open_beside(&fixture.uri());
        beside.window.offer_start_questions();
        test.window.close();
        wait_until("the prompt in the other window", || {
            dialog_over(&beside).is_some()
        });
        open_dialog(&beside).close();
        wait_for_no_dialog(&beside);
    }

    /// Whoever has settings is not asked: the questions of a start skip
    /// straight to the prompt to make the app the default.
    ///
    /// parity: SET-023
    #[gtk::test]
    fn a_profile_with_settings_is_not_asked() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.change_preferences(&ox_core::settings::PreferencesUpdate {
            show_hidden: Some(true),
            ..ox_core::settings::PreferencesUpdate::default()
        });
        test.wait_for_saves();
        test.context.mark_first_start();
        assert!(!test.context.first_start_choice_due());
        assert!(!test.window.offer_first_start_choice());
        settle();
        assert!(dialog_over(&test).is_none());
    }

    /// The arrow keys move between the two choices, and over a narrow
    /// window the choices are one above the other.
    ///
    /// parity: SET-023
    #[test]
    fn arrows_move_between_the_choices_and_a_narrow_window_stacks_them() {
        for (key, from, to) in [
            (gdk::Key::Right, 0, Some(1)),
            (gdk::Key::Down, 0, Some(1)),
            (gdk::Key::Left, 1, Some(0)),
            (gdk::Key::Up, 1, Some(0)),
            (gdk::Key::Left, 0, None),
            (gdk::Key::Right, 1, None),
            (gdk::Key::Return, 0, None),
            (gdk::Key::Tab, 0, None),
        ] {
            assert_eq!(choice_for_key(key, from, false), to, "{key:?} from {from}");
        }
        assert_eq!(choice_for_key(gdk::Key::Left, 0, true), Some(1), "right to left");
        assert_eq!(choice_for_key(gdk::Key::Right, 1, true), Some(0), "right to left");

        assert_eq!(orientation_over(0), gtk::Orientation::Horizontal);
        assert_eq!(orientation_over(1320), gtk::Orientation::Horizontal);
        assert_eq!(
            orientation_over(NARROWEST_SIDE_BY_SIDE),
            gtk::Orientation::Horizontal
        );
        assert_eq!(
            orientation_over(NARROWEST_SIDE_BY_SIDE - 1),
            gtk::Orientation::Vertical
        );
    }
}
