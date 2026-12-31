// SPDX-License-Identifier: AGPL-3.0-only
//! Naming items in a real window, beyond `rename` of `v2.0.0:desktop/ui/app.js`:
//! Tab moving an in-place rename on (OPS-012), the question before a name
//! hides an item (OPS-013) and the warnings under a name field while the
//! user types (OPS-007), as Dolphin has them.

use std::cell::Cell;
use std::fs;
use std::io::Write;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib::translate::IntoGlib;
use gtk::prelude::*;
use gtk::{gdk, glib};

use super::file_ops_support::{
    dialog_over, is_renaming_in_place, name_editor, open_dialog, press_shortcut, select_names, text_field,
    wait_for_no_dialog,
};
use crate::test_support::harness::{descendants, wait_for, wait_until, Fixture, TestWindow};
use crate::test_support::pointer::{screen_point, Pointer};
use crate::window::session::PaneSide;
use crate::window::slow_click_rename::NamePress;

/// The name the in-place field of `test`'s view shows, if one is open.
fn edited_name(test: &TestWindow) -> Option<String> {
    descendants::<gtk::Entry>(&test.window.folder_pane().view_widget())
        .into_iter()
        .find(|field| field.has_css_class("rename-field"))
        .map(|field| field.text().to_string())
}

/// Presses `key` with `modifiers` in `editor` as far as its own key
/// handler goes; GTK has no public way to synthesise key events.
fn press_in(editor: &gtk::Entry, key: gdk::Key, modifiers: gdk::ModifierType) {
    let keys = editor
        .observe_controllers()
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .filter_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
        .last()
        .expect("the field has its own keys");
    let handled: bool = keys.emit_by_name("key-pressed", &[&key.into_glib(), &0_u32, &modifiers]);
    assert!(handled, "the field handled {key:?}");
}

/// A slow second click on the name of the only selected item renames it
/// in place once a double-click interval has passed; the second press of
/// a double-click cancels it.
///
/// parity: OPS-011
#[gtk::test]
fn a_slow_second_click_on_the_selected_name_renames_it_in_place() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    select_names(&test, &["Notes 2.txt"]);
    let position = test.window.folder_model().first_selected();
    let press = |clicks| NamePress {
        on_name_of: position,
        clicks,
        modifiers: gdk::ModifierType::empty(),
    };

    test.window.name_pressed(press(1));
    test.window.name_pressed(press(2));
    wait_for(Duration::from_millis(600));
    let after_double_click = edited_name(&test);
    test.window.name_pressed(press(1));
    wait_until("the rename in place", || edited_name(&test).is_some());

    assert_eq!(after_double_click, None, "a double-click does not rename");
    assert_eq!(edited_name(&test).as_deref(), Some("Notes 2.txt"));
}

/// A name is edited to its end although programs write to the item and
/// beside it all the time, which has the folder listed about once a second:
/// it is listed again once the name is given.
///
/// parity: OPS-010, VIEW-055
#[gtk::test]
fn a_name_is_edited_to_its_end_while_the_item_is_written_to() {
    let fixture = Fixture::standard();
    fixture.write("Download.bin");
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    select_names(&test, &["Download.bin"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    field.set_text("Holi");
    let (folder, written) = (fixture.path(""), Rc::new(Cell::new(0)));
    let writes = Rc::clone(&written);
    let writer = glib::timeout_add_local(Duration::from_millis(20), move || {
        writes.set(writes.get() + 1);
        for name in ["Download.bin", "Holiday.bin"] {
            // Only the one there now.
            if let Ok(mut file) = fs::File::options().append(true).open(folder.join(name)) {
                file.write_all(b"more").expect("the download goes on");
            }
        }
        fs::write(folder.join(format!("part {:04}", writes.get())), b"").expect("fixture file");
        glib::ControlFlow::Continue
    });

    wait_until("a hundred writes", || written.get() > 100);
    assert_eq!(edited_name(&test).as_deref(), Some("Holi"));
    assert!(field.is_mapped() && fixture.path("Download.bin").exists());
    field.set_text("Holiday.bin");
    field.emit_activate();
    wait_until("the rename", || fixture.path("Holiday.bin").exists());
    let given = written.get();
    wait_until("the folder to be listed while it changes", || {
        let names = test.names();
        names.contains(&"Holiday.bin".to_owned()) && names.contains(&format!("part {given:04}"))
    });
    writer.remove();
    assert!(!is_renaming_in_place(&test));
}

/// How long to watch for a slow click's rename that must not start: twice
/// the double-click interval the product waits before it starts one
/// (400 ms when the settings do not say).
fn past_the_slow_click_delay() -> Duration {
    let millis = gtk::Settings::default().map_or(400, |settings| settings.gtk_double_click_time());
    Duration::from_millis(u64::try_from(millis).expect("a positive interval") * 2)
}

/// The names the in-place field showed while `test`'s window ran for
/// `duration`.
fn names_edited_during(test: &TestWindow, duration: Duration) -> Vec<String> {
    let mut edited = Vec::new();
    let deadline = std::time::Instant::now() + duration;
    while std::time::Instant::now() < deadline {
        wait_for(Duration::from_millis(20));
        if let Some(name) = edited_name(test) {
            edited.push(name);
        }
    }
    edited
}

/// A slow second click schedules a rename of the item clicked, never of
/// whatever item comes to stand at its position before the rename
/// starts, as when the clicked item is deleted and the next one is
/// selected in its place.
///
/// parity: OPS-011
#[gtk::test]
fn a_slow_click_rename_never_starts_on_another_item() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("view", Some("details"));
    select_names(&test, &["Notes 2.txt"]);
    let model = test.window.folder_model();
    let position = model.first_selected().expect("Notes 2.txt is selected");

    test.window.name_pressed(NamePress {
        on_name_of: Some(position),
        clicks: 1,
        modifiers: gdk::ModifierType::empty(),
    });
    test.activate("direction", Some("descending"));
    model.select_only(position);
    let now_there = model.name_at(position).expect("an item at the position");

    assert_ne!(now_there, "Notes 2.txt", "another item stands there now");
    assert_eq!(
        names_edited_during(&test, Duration::from_millis(1200)),
        Vec::<String>::new()
    );
}

/// A command run before the rename starts cancels it, as Delete, Ctrl+D
/// or a refresh does in Windows File Explorer: nothing is renamed in
/// place, also when the item stays the only one selected.
///
/// parity: OPS-011
#[gtk::test]
fn a_command_cancels_a_pending_slow_click_rename() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("view", Some("details"));
    for command in ["refresh", "delete-permanently"] {
        select_names(&test, &["Notes 2.txt"]);
        test.window.name_pressed(NamePress {
            on_name_of: test.window.folder_model().first_selected(),
            clicks: 1,
            modifiers: gdk::ModifierType::empty(),
        });
        test.activate(command, None);
        let edited = names_edited_during(&test, past_the_slow_click_delay());
        if let Some(question) = dialog_over(&test) {
            question.press("No");
            wait_for_no_dialog(&test);
        }

        assert_eq!(edited, Vec::<String>::new(), "{command} cancels the rename");
    }
    assert!(fixture.path("Notes 2.txt").is_file());
}

/// Every file key pressed before the rename starts cancels it, as in
/// Windows File Explorer, also Ctrl+C, Ctrl+X and Ctrl+V, which run their
/// commands directly rather than as window actions.
///
/// parity: OPS-011
#[gtk::test]
fn a_file_key_cancels_a_pending_slow_click_rename() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("view", Some("details"));
    let control = gdk::ModifierType::CONTROL_MASK;
    for key in [gdk::Key::c, gdk::Key::x, gdk::Key::v] {
        select_names(&test, &["Notes 2.txt"]);
        test.window.name_pressed(NamePress {
            on_name_of: test.window.folder_model().first_selected(),
            clicks: 1,
            modifiers: gdk::ModifierType::empty(),
        });
        press_shortcut(&test, key, control);
        let edited = names_edited_during(&test, past_the_slow_click_delay());
        if let Some(question) = dialog_over(&test) {
            question.press("Cancel");
            wait_for_no_dialog(&test);
        }

        assert_eq!(edited, Vec::<String>::new(), "Ctrl+{key:?} cancels the rename");
    }
}

/// A rename a slow click scheduled is for the pane clicked: making the
/// other pane of a split tab active cancels it, also when that pane
/// shows the same folder with the same item selected.
///
/// parity: OPS-011
#[gtk::test]
fn activating_the_other_pane_cancels_a_pending_slow_click_rename() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("split-view", None);
    test.wait_for_listing("the folder in the new pane");
    select_names(&test, &["Notes 2.txt"]);
    test.window.activate_pane(PaneSide::Start);
    select_names(&test, &["Notes 2.txt"]);

    test.window.name_pressed(NamePress {
        on_name_of: test.window.folder_model().first_selected(),
        clicks: 1,
        modifiers: gdk::ModifierType::empty(),
    });
    test.window.activate_pane(PaneSide::End);
    let selected_beside = test.selected_names();

    assert_eq!(
        selected_beside,
        ["Notes 2.txt"],
        "the same item is selected there"
    );
    assert_eq!(
        names_edited_during(&test, Duration::from_millis(1200)),
        Vec::<String>::new()
    );
    assert!(
        descendants::<gtk::Entry>(&test.window.pane_on(PaneSide::Start).view_widget())
            .iter()
            .all(|field| !field.has_css_class("rename-field"))
    );
}

/// The field's own right-click menu takes the keyboard and gives it back,
/// and GTK then says focus left the field: editing goes on with the typed
/// name, and the name is saved only when focus really moves away.
///
/// parity: OPS-010
#[gtk::test]
fn the_name_fields_own_menu_keeps_the_rename_going() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    field.set_text("Plans.txt");
    let text = descendants::<gtk::Text>(&field)
        .into_iter()
        .next()
        .expect("the field edits in a text");
    let has_keyboard = || gtk::prelude::RootExt::focus(&test.window).is_some_and(|focus| focus == text);
    wait_until("the field to take the keyboard", has_keyboard);

    text.activate_action("menu.popup", None)
        .expect("the text has its menu");
    let menu = || {
        descendants::<gtk::PopoverMenu>(&text)
            .into_iter()
            .find(WidgetExt::is_visible)
    };
    wait_until("the field's menu to open", || menu().is_some());
    menu().expect("the menu is open").popdown();
    text.activate_action("selection.select-all", None)
        .expect("the text selects all");
    wait_until("the keyboard to come back", has_keyboard);
    wait_for(Duration::from_millis(300));

    assert!(is_renaming_in_place(&test), "editing goes on");
    assert_eq!(field.text(), "Plans.txt");
    assert!(fixture.path("Notes 2.txt").is_file());
    test.window.folder_pane().focus_view();
    wait_until("the typed name to be saved", || {
        fixture.path("Plans.txt").is_file()
    });
    wait_until("the field to close", || !is_renaming_in_place(&test));
}

/// parity: OPS-012
#[gtk::test]
fn tab_commits_the_name_and_goes_on_to_rename_the_next_item() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    test.activate("view", Some("details"));
    let none = gdk::ModifierType::empty();
    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);

    let first = name_editor(&test);
    first.set_text("Notes 3.txt");
    press_in(&first, gdk::Key::Tab, none);
    wait_until("the next item to be renamed in place", || {
        edited_name(&test).as_deref() == Some("Notes 10.txt")
    });
    assert!(fixture.path("Notes 3.txt").is_file(), "the typed name was saved");
    assert!(!fixture.path("Notes 2.txt").exists());

    // An unchanged name moves on too, back with Shift+Tab.
    press_in(
        &name_editor(&test),
        gdk::Key::ISO_Left_Tab,
        gdk::ModifierType::SHIFT_MASK,
    );
    wait_until("the previous item to be renamed in place", || {
        edited_name(&test).as_deref() == Some("Notes 3.txt")
    });
    // Down stays in the name, as in Windows 11
    // (renaming_by_pointer::down_and_up_while_renaming_move_the_text_cursor).
    press_in(&name_editor(&test), gdk::Key::Down, none);
    assert_eq!(edited_name(&test).as_deref(), Some("Notes 3.txt"));
    press_in(&name_editor(&test), gdk::Key::Escape, none);
    wait_until("the rename to end", || !is_renaming_in_place(&test));
    assert!(fixture.path("Notes 3.txt").is_file());
}

/// parity: OPS-013
#[gtk::test]
fn cancelling_the_hide_question_keeps_the_name_and_the_field() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);

    field.set_text(".Notes 2.txt");
    field.emit_activate();
    let question = open_dialog(&test);
    assert_eq!(question.title_text(), "Rename and hide?");
    assert_eq!(
        question.message_text(),
        "Adding a dot to the beginning of this file's name will hide it from view."
    );
    assert_eq!(question.button_labels(), ["Cancel", "Rename and Hide"]);
    question.press("Cancel");
    wait_for_no_dialog(&test);

    wait_until("the field to come back", || field.is_sensitive());
    assert!(is_renaming_in_place(&test), "editing goes on");
    assert_eq!(field.text(), ".Notes 2.txt", "the typed name is kept");
    assert!(fixture.path("Notes 2.txt").is_file());
    assert!(!fixture.path(".Notes 2.txt").exists());
}

/// Windows 11 asks in a small message box titled "Rename", with the
/// warning icon, "If you change a file name extension, the file might
/// become unusable." and, on the next line, "Are you sure you want to
/// change it?", and Yes (focused, so Enter renames) and No. No keeps the
/// old name and closes the name box, as Windows 11 does; F2 starts again.
///
/// parity: OPS-049
#[gtk::test]
fn changing_the_extension_in_place_asks_first_as_windows_explorer_does() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);

    field.set_text("Notes 2.md");
    field.emit_activate();
    let question = open_dialog(&test);
    super::file_ops_support::assert_windows_extension_question(&question);
    crate::test_support::harness::capture_in_both_themes(&question, "rename-question");
    question.press("No");
    wait_for_no_dialog(&test);
    wait_until("the name box to close", || !is_renaming_in_place(&test));
    assert!(fixture.path("Notes 2.txt").is_file(), "No keeps the old name");
    assert!(!fixture.path("Notes 2.md").exists());

    test.activate("rename", None);
    let field = name_editor(&test);
    assert_eq!(field.text(), "Notes 2.txt", "F2 starts again from the old name");
    field.set_text("Notes 2.md");
    field.emit_activate();
    open_dialog(&test).press("Yes");

    wait_until("the rename", || fixture.path("Notes 2.md").is_file());
    assert!(!fixture.path("Notes 2.txt").exists());
}

/// The Rename question, a dialog window of its own, and Confirm Save As,
/// shown on a window's dialog layer, share one message-box style: the
/// same buttons, caption, footer and places for the icon and the words.
///
/// parity: OPS-049, INT-032
#[gtk::test]
fn the_rename_question_and_confirm_save_as_share_one_message_box_style() {
    use crate::dialog::{DialogFrame, DialogWidth};
    use crate::test_support::harness::{skin, wait_for_frames, ThemeGuard};
    use crate::window::ButtonStyle;
    use ox_core::settings::Theme;
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    for theme in [Theme::Light, Theme::Dark] {
        skin().set_theme(theme);
        select_names(&test, &["Notes 2.txt"]);
        test.activate("rename", None);
        let field = name_editor(&test);
        field.set_text("Notes 2.md");
        field.emit_activate();
        let question = open_dialog(&test);
        wait_for_frames(&question, 3);
        let rename = super::file_ops_support::message_box_metrics(question.upcast_ref());
        // Closing the question ends the rename with the old name.
        question.close();
        wait_for_no_dialog(&test);
        wait_until("the field to close", || !is_renaming_in_place(&test));

        let frame = DialogFrame::new("Confirm Save As", DialogWidth::MessageBox);
        frame.make_message_box(crate::icons::Icon::WarningColor32);
        frame.set_message("Notes 2.txt already exists.\nDo you want to replace it?");
        frame.add_closing_button("Yes", ButtonStyle::Bordered, || {});
        frame.add_closing_button("No", ButtonStyle::Accent, || {});
        test.window.present_window_dialog(&frame);
        wait_for_frames(&test.window, 3);
        let save_as = super::file_ops_support::message_box_metrics(frame.upcast_ref());
        frame.close();

        assert_eq!(rename, save_as, "one style in both hosts ({theme:?})");
        let value = |name: &str| rename.iter().find(|(key, _)| key == name).map(|entry| entry.1);
        assert_eq!(
            value("Yes height"),
            Some(32),
            "the app's dialog button height: {rename:?}"
        );
        assert_eq!(
            value("caption height"),
            Some(32),
            "a message box's caption: {rename:?}"
        );
    }
}

/// In a right-to-left language a message box mirrors: the warning icon
/// moves to the right, and the words keep clear of it there, as far from
/// it and from the edges as they are left to right, so the icon never
/// covers their first characters.
///
/// parity: OPS-049, INT-032
#[gtk::test]
fn a_right_to_left_message_box_keeps_its_words_clear_of_the_icon() {
    use crate::dialog::{DialogFrame, DialogWidth};
    use crate::test_support::harness::wait_for_frames;
    use crate::window::ButtonStyle;
    /// Gives back the left-to-right default however the test ends.
    struct LeftToRight;
    impl Drop for LeftToRight {
        fn drop(&mut self) {
            gtk::Widget::set_default_direction(gtk::TextDirection::Ltr);
        }
    }
    // Kept to the end: the window leaves a folder that is deleted.
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let _left_to_right = LeftToRight;
    // Each edge's distance from the icon and the words, start edge first:
    // left to right the left, right to left the right.
    let mut places = Vec::new();
    for direction in [gtk::TextDirection::Ltr, gtk::TextDirection::Rtl] {
        gtk::Widget::set_default_direction(direction);
        let frame = DialogFrame::new("Confirm Save As", DialogWidth::MessageBox);
        frame.make_message_box(crate::icons::Icon::WarningColor32);
        frame.set_message("Notes 2.txt already exists.\nDo you want to replace it?");
        frame.add_closing_button("Yes", ButtonStyle::Bordered, || {});
        frame.add_closing_button("No", ButtonStyle::Accent, || {});
        test.window.present_window_dialog(&frame);
        wait_for_frames(&test.window, 3);
        let bounds = |class: &str| {
            descendants::<gtk::Widget>(frame.upcast_ref::<gtk::Widget>())
                .into_iter()
                .find(|child| child.has_css_class(class) && child.is_visible())
                .and_then(|child| child.compute_bounds(&frame))
                .unwrap_or_else(|| panic!("the box draws its {class}"))
        };
        let (content, icon, words) = (
            bounds("dialog-content"),
            bounds("message-box-icon"),
            bounds("dialog-message"),
        );
        // Measured from the edges of the content, whose padding mirrors
        // too; graphene's bounds are whole pixels here, so rounding only
        // drops the float.
        let edge = |value: f32| value.round();
        let (left, right) = (edge(content.x()), edge(content.x() + content.width()));
        let (icon_left, icon_right) = (edge(icon.x()), edge(icon.x() + icon.width()));
        let (words_left, words_right) = (edge(words.x()), edge(words.x() + words.width()));
        let place = if direction == gtk::TextDirection::Rtl {
            assert!(
                words_right <= icon_left,
                "the words end left of the icon: {words:?} {icon:?}"
            );
            (right - icon_right, icon_left - words_right, right - words_right)
        } else {
            assert!(words_left >= icon_right, "the words start right of the icon");
            (icon_left - left, words_left - icon_right, words_left - left)
        };
        places.push(place);
        frame.close();
        wait_until("the box to close", || {
            test.window.dialog_layer().shown().is_none()
        });
    }
    assert_eq!(
        places[1], places[0],
        "right to left, the icon's place, the room after it and the words' place mirror (from the edge, \
         gap, words)"
    );
}

/// A message box keeps its Alt keys where Yes and No are translated to
/// words that do not start with a Latin letter, as `zh_CN`'s 是 and 否:
/// Alt with the translated label's first character, and Alt+Y and Alt+N,
/// as Windows writes them there ("是(Y)").
///
/// parity: OPS-049
#[gtk::test]
fn a_translated_message_box_keeps_its_alt_keys() {
    use crate::dialog::{DialogFrame, DialogWidth};
    use crate::window::ButtonStyle;
    let frame = DialogFrame::new("重命名", DialogWidth::MessageBox);
    frame.make_message_box(crate::icons::Icon::WarningColor32);
    let yes = frame.add_button("是", ButtonStyle::Accent);
    frame.also_press_with(&yes, 'y');
    let no = frame.add_button("否", ButtonStyle::Bordered);
    frame.also_press_with(&no, 'n');

    let triggers = super::file_ops_support::mnemonic_triggers(&frame);
    let alt = |character: char| {
        let key = crate::dialog::alt_key(character).expect("a key for the character");
        gtk::KeyvalTrigger::new(key, gtk::gdk::ModifierType::ALT_MASK)
            .to_str()
            .to_string()
    };
    for key in [alt('是'), alt('否'), "<Alt>y".to_owned(), "<Alt>n".to_owned()] {
        assert!(triggers.contains(&key), "{key} presses a button: {triggers:?}");
    }
}

/// Escape answers the extension question No, as closing it does: the old
/// name stays and the name box closes. Enter presses Yes, the focused
/// default button.
///
/// parity: OPS-049
#[gtk::test]
fn escape_answers_the_extension_question_no_and_enter_yes() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);

    field.set_text("Notes 2.md");
    field.emit_activate();
    let question = open_dialog(&test);
    assert!(super::file_ops_support::is_extension_question(&question));
    question.close();
    wait_for_no_dialog(&test);
    wait_until("the name box to close", || !is_renaming_in_place(&test));
    assert!(fixture.path("Notes 2.txt").is_file(), "No: the old name stays");
    assert!(!fixture.path("Notes 2.md").exists());

    test.activate("rename", None);
    let field = name_editor(&test);
    field.set_text("Notes 2.md");
    field.emit_activate();
    let question = open_dialog(&test);
    let enter = question.default_widget().and_downcast::<gtk::Button>();
    enter.expect("Enter presses a button").emit_clicked();
    wait_until("the rename", || fixture.path("Notes 2.md").is_file());
}

/// With extensions hidden, as by default, the name box holds the name
/// without its extension, so a new name keeps it and nothing is asked.
///
/// parity: OPS-049, VIEW-069
#[gtk::test]
fn renaming_with_extensions_hidden_keeps_the_extension_without_asking() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    assert_eq!(field.text(), "Notes 2");

    field.set_text("Plan");
    field.emit_activate();

    wait_until("the rename", || fixture.path("Plan.txt").is_file());
    assert!(dialog_over(&test).is_none(), "nothing is asked");
}

/// A name longer than 255 bytes is refused before the extension question,
/// with the message that says why, and the field stays open to fix it.
///
/// parity: OPS-049
#[gtk::test]
fn a_name_too_long_is_refused_in_place_before_the_extension_question() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    let too_long = format!("{}.md", "N".repeat(260));

    field.set_text(&too_long);
    field.emit_activate();

    wait_until("the refusal", || {
        test.window.shown_message_text() == "This name is longer than 255 bytes."
    });
    assert!(dialog_over(&test).is_none(), "no extension question");
    wait_until("the field to come back", || field.is_sensitive());
    assert!(is_renaming_in_place(&test), "editing goes on");
    assert_eq!(field.text(), too_long, "the typed name is kept");
    assert!(fixture.path("Notes 2.txt").is_file());
}

/// parity: OPS-049
#[gtk::test]
fn renaming_a_folder_with_a_dot_or_keeping_the_extension_never_asks() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    select_names(&test, &["Documents"]);
    test.activate("rename", None);
    let field = name_editor(&test);

    field.set_text("Documents.old");
    field.emit_activate();

    wait_until("the rename", || fixture.path("Documents.old").is_dir());
    assert!(dialog_over(&test).is_none(), "nothing is asked");
}

/// parity: OPS-007
#[gtk::test]
fn the_rename_dialog_warns_about_a_taken_or_hiding_name_while_typing() {
    // An item not on screen is renamed with the dialog (OPS-009).
    let fixture = Fixture::with_files(400);
    let test = TestWindow::open(&fixture.uri());
    select_names(&test, &["file 0399.txt"]);
    test.activate("rename", None);
    let dialog = open_dialog(&test);
    let field = text_field(&dialog);
    let warning = || {
        descendants::<gtk::Label>(&dialog)
            .into_iter()
            .find(|label| label.has_css_class("dialog-hint") && label.is_visible())
            .map(|label| label.text().to_string())
    };

    field.set_text("file 0001.txt");
    wait_until("the taken-name warning", || warning().is_some());
    let taken = warning();
    field.set_text(".cache");
    wait_until("the hidden-name warning", || {
        warning().is_some_and(|text| text.contains("dot"))
    });
    let hidden = warning();
    field.set_text("Plans");
    wait_until("no warning for a plain free name", || warning().is_none());
    dialog.press("Cancel");
    wait_for_no_dialog(&test);

    assert_eq!(
        taken.as_deref(),
        Some("An item named “file 0001.txt” already exists here.")
    );
    assert_eq!(
        hidden.as_deref(),
        Some("A name starting with a dot hides the item.")
    );
}

/// What F2 shows and selects of each name, as Windows 11 does: a file's
/// name before its last extension, and the whole name of a shortcut (a
/// symbolic link named as Explorer names one, whose `.lnk` Windows
/// hides), a folder, a name with no extension and a name that starts
/// with its only dot. With extensions hidden, the field shows the name
/// without its extension and all of it is selected.
///
/// parity: OPS-010, VIEW-069
#[gtk::test]
fn rename_selects_the_name_windows_selects_with_extensions_shown_and_hidden() {
    let fixture = Fixture::empty();
    for name in ["Report.txt", "archive.tar.gz", "my.notes.txt", ".hidden"] {
        fixture.write(name);
    }
    std::os::unix::fs::symlink(fixture.path("Report.txt"), fixture.path("Report.txt - Shortcut"))
        .expect("the shortcut is made");
    std::fs::create_dir(fixture.path("v1.2 release")).expect("the folder is made");
    let test = TestWindow::open(&fixture.uri());
    test.activate("hidden", None);
    wait_until("the hidden file to be listed", || {
        test.names().contains(&".hidden".to_owned())
    });
    let shown_and_selected = |name: &str| {
        select_names(&test, &[name]);
        test.activate("rename", None);
        let field = name_editor(&test);
        let selected = field.selection_bounds();
        let shown = field.text().to_string();
        press_in(&field, gdk::Key::Escape, gdk::ModifierType::empty());
        wait_until("the rename to end", || !is_renaming_in_place(&test));
        (shown, selected)
    };
    let cases_hidden = [
        ("Report.txt - Shortcut", "Report.txt - Shortcut", 21),
        ("archive.tar.gz", "archive.tar", 11),
        ("my.notes.txt", "my.notes", 8),
        ("v1.2 release", "v1.2 release", 12),
        (".hidden", ".hidden", 7),
    ];
    for (name, shown, selected) in cases_hidden {
        assert_eq!(
            shown_and_selected(name),
            (shown.to_owned(), Some((0, selected))),
            "{name}, extensions hidden"
        );
    }

    super::support::show_file_name_extensions(&test);
    let cases_shown = [
        ("Report.txt - Shortcut", 21),
        ("archive.tar.gz", 11),
        ("my.notes.txt", 8),
        ("v1.2 release", 12),
        (".hidden", 7),
    ];
    for (name, selected) in cases_shown {
        assert_eq!(
            shown_and_selected(name),
            (name.to_owned(), Some((0, selected))),
            "{name}, extensions shown"
        );
    }

    // A shortcut's name has no extension to change: typing over all of
    // it renames it without asking, as Explorer does.
    select_names(&test, &["Report.txt - Shortcut"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    field.set_text("Q3 figures");
    field.emit_activate();
    wait_until("the shortcut to be renamed", || {
        test.selected_names() == ["Q3 figures"]
    });
    assert!(dialog_over(&test).is_none(), "no question about the extension");
    assert!(fixture.path("Q3 figures").is_symlink());
}

/// The lines of the balloon under `editor`, while it shows.
fn balloon_lines(editor: &gtk::Entry) -> Option<Vec<String>> {
    descendants::<gtk::Popover>(editor)
        .into_iter()
        .find(|balloon| balloon.has_css_class("name-balloon") && balloon.is_visible())
        .map(|balloon| {
            let lines = descendants::<gtk::Label>(&balloon);
            lines.iter().map(|line| line.text().to_string()).collect()
        })
}

/// The balloon's lines, in Windows' words.
fn windows_balloon() -> Vec<String> {
    vec![
        "A file name can't contain any of the following characters:".to_owned(),
        "\\ / : * ? \" < > |".to_owned(),
    ]
}

/// A character Windows forbids in names is refused as it is typed, with
/// Windows' balloon under the field; the name and its selection stay,
/// the rename goes on, and the next key hides the balloon. The key is a
/// real one on the private display, so it goes through the field's input
/// method as a typed key does, and Compose sequences keep working.
///
/// parity: OPS-010
#[gtk::test]
fn a_character_windows_forbids_is_refused_with_its_balloon() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    let mut pointer = Pointer::connect();
    let middle = (f64::from(field.width()) / 2.0, f64::from(field.height()) / 2.0);
    let (x, y) = screen_point(&mut pointer, &field, middle, (200, 200));
    pointer.move_to(x, y);
    let name_back = || field.text() == "Notes 2.txt" && field.selection_bounds() == Some((0, 7));

    pointer.tap_key(gdk::Key::slash);
    wait_until("the balloon and the name back", || {
        balloon_lines(&field).is_some() && name_back()
    });
    let shown = balloon_lines(&field);
    let mut position = 5;
    field.insert_text("10:30", &mut position);
    wait_for(Duration::from_millis(300));
    let unchanged = name_back();
    let still_renaming = is_renaming_in_place(&test);
    pointer.tap_key(gdk::Key::End);
    wait_until("the balloon to go", || balloon_lines(&field).is_none());

    assert_eq!(shown, Some(windows_balloon()));
    assert!(unchanged, "nothing was inserted and the stem stays selected");
    assert!(still_renaming, "the balloon leaves the keyboard in the field");
    press_in(&field, gdk::Key::Escape, gdk::ModifierType::empty());
    wait_until("the rename to end", || !is_renaming_in_place(&test));
}

/// Ctrl+A in the name field selects the whole name being edited, its
/// extension included, and leaves the items' selection alone, in Details
/// (a column view) and in Tiles (the grid view the other layouts use too).
/// The keys are real ones on the private display, so they pass
/// every key handler the window and the view have on the way.
///
/// parity: OPS-010
#[gtk::test]
fn ctrl_a_selects_the_whole_name_being_edited() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    let mut pointer = Pointer::connect();
    for view in ["details", "tiles"] {
        test.activate("view", Some(view));
        select_names(&test, &["Notes 2.txt"]);
        test.activate("rename", None);
        let field = name_editor(&test);
        wait_until("the stem to be selected", || {
            field.selection_bounds() == Some((0, 7))
        });
        let middle = (f64::from(field.width()) / 2.0, f64::from(field.height()) / 2.0);
        let (x, y) = screen_point(&mut pointer, &field, middle, (200, 200));
        pointer.move_to(x, y);

        pointer.hold_key(gdk::Key::Control_L);
        pointer.tap_key(gdk::Key::a);
        pointer.let_go_key(gdk::Key::Control_L);
        wait_for(Duration::from_millis(300));

        assert_eq!(
            field.selection_bounds(),
            Some((0, 11)),
            "the whole name in {view}"
        );
        assert_eq!(test.selected_names(), ["Notes 2.txt"], "only the item in {view}");
        assert!(is_renaming_in_place(&test), "editing goes on in {view}");
        press_in(&field, gdk::Key::Escape, gdk::ModifierType::empty());
        wait_until("the rename to end", || !is_renaming_in_place(&test));
    }
}

/// Pasting text with a character Windows forbids pastes nothing and
/// shows the balloon, so the selected name is not lost; other text is
/// pasted over the selection as usual.
///
/// parity: OPS-010
#[gtk::test]
fn pasting_a_forbidden_character_leaves_the_name_as_it_was() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    let text = field
        .delegate()
        .and_downcast::<gtk::Text>()
        .expect("the field edits through a text");

    field.clipboard().set_text("Plan: 2027");
    text.emit_paste_clipboard();
    wait_until("the balloon and the name back", || {
        balloon_lines(&field).is_some() && field.text() == "Notes 2.txt"
    });
    let after_refusal = (field.text(), field.selection_bounds());
    field.clipboard().set_text("Plan 2027");
    text.emit_paste_clipboard();
    wait_until("the paste", || field.text() == "Plan 2027.txt");

    assert_eq!(after_refusal, ("Notes 2.txt".into(), Some((0, 7))));
    press_in(&field, gdk::Key::Escape, gdk::ModifierType::empty());
    wait_until("the rename to end", || !is_renaming_in_place(&test));
    assert!(fixture.path("Notes 2.txt").is_file(), "Escape renamed nothing");
}

/// A file renamed to the name of another file asks Windows 11's "Rename
/// File" question in its small message box: "Do you want to rename
/// "Notes 2.txt" to "Notes 10 (3).txt"?", naming the file being renamed
/// and the name it is offered, and on the next line "There is already a
/// file with the same name in this location.", with Yes and No. No goes
/// back to editing the typed name, Yes gives the file the first free
/// numbered name, and nothing is overwritten.
///
/// parity: OPS-008, OPS-010
#[gtk::test]
fn a_file_renamed_to_a_taken_name_is_offered_the_next_free_number() {
    let fixture = Fixture::standard();
    fixture.write("Notes 10 (2).txt");
    fs::write(fixture.path("Notes 2.txt"), b"renamed").expect("the renamed file");
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);

    field.set_text("Notes 10.txt");
    field.emit_activate();
    let question = open_dialog(&test);
    let (title, message) = (question.title_text(), question.message_text());
    let (texts, buttons) = (question.texts(), question.button_labels());
    super::file_ops_support::assert_windows_message_box(question.upcast_ref(), "Yes");
    question.press("No");
    wait_for_no_dialog(&test);
    wait_until("the field to come back", || field.is_sensitive());
    let typed = field.text();
    field.emit_activate();
    open_dialog(&test).press("Yes");
    wait_until("the numbered rename", || {
        fixture.path("Notes 10 (3).txt").is_file() && !is_renaming_in_place(&test)
    });

    assert_eq!(title, "Rename File");
    assert_eq!(
        message,
        "Do you want to rename \"Notes 2.txt\" to \"Notes 10 (3).txt\"?\nThere is already a file \
         with the same name in this location."
    );
    let described = texts
        .iter()
        .filter(|text| text.starts_with("Size: ") || text.starts_with("Date modified: "))
        .count();
    assert_eq!(described, 0, "only the question, as Windows 11 asks: {texts:?}");
    assert_eq!(buttons, ["Yes", "No"]);
    assert_eq!(typed, "Notes 10.txt", "No keeps the typed name for editing");
    assert!(!fixture.path("Notes 2.txt").exists());
    assert_eq!(
        fs::read(fixture.path("Notes 10 (3).txt")).ok(),
        Some(b"renamed".to_vec())
    );
    for kept in ["Notes 10.txt", "Notes 10 (2).txt"] {
        let content = fs::read(fixture.path(kept)).ok();
        assert_eq!(content, Some(b"Synthetic test data\n".to_vec()), "{kept} stays");
    }
}

/// With extensions hidden, a shortcut still shows and edits its whole
/// name, as Windows hides only a shortcut's `.lnk`, and the typed name is
/// its whole new name. A symbolic link named for a type ("notes.txt") is
/// a file, as Windows treats one: it shows "notes" and keeps ".txt".
///
/// parity: OPS-010, VIEW-069
#[gtk::test]
fn a_shortcut_keeps_its_whole_name_while_extensions_are_hidden() {
    let fixture = Fixture::empty();
    fixture.write("Report.txt");
    for link in ["Report.txt - Shortcut", "notes.txt"] {
        std::os::unix::fs::symlink(fixture.path("Report.txt"), fixture.path(link)).expect("the link is made");
    }
    let test = super::geometry::laid_out(&fixture.uri());
    wait_until("the listing", || test.names().contains(&"notes.txt".to_owned()));
    let shown = super::file_name_extensions::shown_names(&test);
    let mut renamed = Vec::new();
    for (link, typed, result) in [
        ("Report.txt - Shortcut", "Q3.final", "Q3.final"),
        ("notes.txt", "Plan", "Plan.txt"),
    ] {
        select_names(&test, &[link]);
        test.activate("rename", None);
        let field = name_editor(&test);
        renamed.push((field.text().to_string(), field.selection_bounds()));
        field.set_text(typed);
        field.emit_activate();
        wait_until("the renamed link to be selected", || {
            test.selected_names() == [result]
        });
    }

    assert_eq!(shown, ["Report", "Report.txt - Shortcut", "notes"]);
    assert_eq!(
        renamed,
        [
            ("Report.txt - Shortcut".to_owned(), Some((0, 21))),
            ("notes".to_owned(), Some((0, 5)))
        ]
    );
    assert!(
        fixture.path("Q3.final").is_symlink(),
        "the shortcut gets the typed name"
    );
    assert!(fixture.path("Plan.txt").is_symlink(), "the link keeps its type");
}

/// A shortcut renamed in place to a taken name is offered the next free
/// number after its whole name, as Windows numbers a shortcut, whose
/// `.lnk` is hidden: "Q3.v1 (2)", not "Q3 (2).v1".
///
/// parity: OPS-008, OPS-010
#[gtk::test]
fn a_shortcut_renamed_to_a_taken_name_is_numbered_after_its_whole_name() {
    let fixture = Fixture::empty();
    fixture.write("Report.txt");
    fixture.write("Q3.v1");
    std::os::unix::fs::symlink(fixture.path("Report.txt"), fixture.path("Report.txt - Shortcut"))
        .expect("the shortcut is made");
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    select_names(&test, &["Report.txt - Shortcut"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    field.set_text("Q3.v1");
    field.emit_activate();
    let question = open_dialog(&test);
    let texts = question.texts();
    question.press("Yes");
    wait_until("the numbered rename", || {
        fixture.path("Q3.v1 (2)").is_symlink() && !is_renaming_in_place(&test)
    });

    let asks = "Do you want to rename \"Report.txt - Shortcut\" to \"Q3.v1 (2)\"?\nThere is already a \
                file with the same name in this location.";
    assert!(texts.iter().any(|text| text == asks), "{texts:?}");
    assert!(!fixture.path("Q3 (2).v1").exists());
    assert!(fixture.path("Q3.v1").is_file(), "the other file stays");
}

/// Erasing the whole name in place, extension included, and pressing
/// Enter keeps the old name, as Windows 11 does: the field closes, nothing
/// is renamed, no message shows and Undo has nothing new to undo. In
/// Details, Tiles and Content alike.
///
/// parity: OPS-010
#[gtk::test]
fn an_erased_name_keeps_the_old_name() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("file-name-extensions", None);
    for view in ["details", "tiles", "content"] {
        test.activate("view", Some(view));
        select_names(&test, &["Notes 2.txt"]);
        let undo_before = test
            .window
            .lookup_action("undo")
            .is_some_and(|undo| undo.is_enabled());
        test.activate("rename", None);
        let editor = name_editor(&test);
        editor.set_text("");
        editor.emit_activate();

        wait_until("the rename to end", || !is_renaming_in_place(&test));
        assert!(fixture.path("Notes 2.txt").is_file(), "{view}");
        assert_eq!(test.window.shown_message(), "", "no message in {view}");
        assert_eq!(test.selected_names(), ["Notes 2.txt"], "{view}");
        assert_eq!(
            test.window
                .lookup_action("undo")
                .is_some_and(|undo| undo.is_enabled()),
            undo_before,
            "no undo entry in {view}"
        );
    }
}

/// A rename the system refuses asks in Windows' words, as Windows'
/// "File Access Denied" does, with Try Again and Cancel, never in a toast
/// with the system's text: Try Again renames once the folder may be
/// written, Cancel ends the rename with the old name, and a click after it
/// brings no message back. Tests run as a normal user: root writes
/// anywhere.
///
/// parity: OPS-047, OPS-010
#[gtk::test]
fn a_refused_rename_in_place_asks_to_try_again_in_windows_words() {
    use std::os::unix::fs::PermissionsExt;

    /// Gives the folder its permissions back, also when the test fails.
    struct Unlock(std::path::PathBuf);
    impl Drop for Unlock {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
    }

    let fixture = Fixture::standard();
    let _unlock = Unlock(fixture.path(""));
    fs::set_permissions(fixture.path(""), fs::Permissions::from_mode(0o555)).expect("mode");
    if fs::write(fixture.path("probe"), "").is_ok() {
        return; // Running as root, which writes anywhere.
    }
    let test = TestWindow::open(&fixture.uri());
    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);

    field.set_text("Plan");
    field.emit_activate();

    let dialog = open_dialog(&test);
    assert_eq!(dialog.title_text(), "File Access Denied");
    assert!(
        dialog
            .message_text()
            .starts_with("You need permission to perform this action"),
        "{}",
        dialog.message_text()
    );
    assert_eq!(dialog.button_labels(), ["Try Again", "Cancel"]);
    assert_eq!(test.window.shown_message(), "", "no toast");
    dialog.press("Cancel");
    wait_until("the rename to end", || !is_renaming_in_place(&test));
    assert!(fixture.path("Notes 2.txt").is_file(), "nothing renamed");
    select_names(&test, &["Notes 10.txt"]);
    crate::test_support::harness::wait_for(std::time::Duration::from_millis(300));
    assert!(dialog_over(&test).is_none(), "nothing is asked again");

    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    field.set_text("Plan");
    field.emit_activate();
    let dialog = open_dialog(&test);
    fs::set_permissions(fixture.path(""), fs::Permissions::from_mode(0o755)).expect("mode");
    dialog.press("Try Again");
    wait_until("the rename", || fixture.path("Plan.txt").is_file());
}

/// Whatever refused a name, leaving the field with that very name ends the
/// rename: the old name is back and the message or question does not come
/// again. Enter tries it once more, and leaving with another name renames.
///
/// parity: OPS-010, OPS-008, OPS-049
#[gtk::test]
fn leaving_the_field_with_a_refused_name_ends_the_rename() {
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Folder.txt")).expect("a folder of the name typed");
    let test = TestWindow::open(&fixture.uri());
    super::support::show_file_name_extensions(&test);
    let too_long = "N".repeat(260);
    // The name typed and the answer to the question it asks, if any.
    let refused = [
        ("Notes 10.txt", Some("No")),
        (".Notes 2.txt", Some("Cancel")),
        ("Folder.txt", None),
        ("..", None),
        (too_long.as_str(), None),
    ];
    for (typed, answer) in refused {
        // Refused by Enter, then again by Enter; or first by leaving.
        for by_leaving in [false, true] {
            select_names(&test, &["Notes 2.txt"]);
            test.activate("rename", None);
            let field = name_editor(&test);
            field.set_text(typed);
            for _ in 0..if by_leaving { 1 } else { 2 } {
                test.window.show_message("");
                if by_leaving {
                    test.window.folder_pane().focus_view();
                } else {
                    field.emit_activate();
                }
                if let Some(answer) = answer {
                    open_dialog(&test).press(answer);
                    wait_for_no_dialog(&test);
                } else {
                    wait_until(&format!("the refusal of {typed}"), || {
                        !test.window.shown_message().is_empty()
                    });
                }
                wait_until("the field to come back", || field.is_sensitive());
                assert!(is_renaming_in_place(&test), "{typed}: another try");
                assert_eq!(field.text(), typed);
                assert!(field.has_css_class("rename-field"));
                wait_until("the keyboard in the field", || {
                    let focus = gtk::prelude::GtkWindowExt::focus(&test.window);
                    focus.is_some_and(|focus| focus.is_ancestor(&field))
                });
            }
            test.window.show_message("");

            test.window.folder_pane().focus_view();
            wait_until("the rename to end", || !is_renaming_in_place(&test));
            crate::test_support::harness::wait_for(std::time::Duration::from_millis(200));
            assert!(dialog_over(&test).is_none(), "{typed}: no question again");
            assert_eq!(test.window.shown_message(), "", "{typed}: no message again");
            assert!(test.names().contains(&"Notes 2.txt".to_owned()));
            assert!(fixture.path("Notes 2.txt").is_file(), "{typed}");
        }
    }

    // Another name typed after a refusal is renamed to by leaving.
    select_names(&test, &["Notes 2.txt"]);
    test.activate("rename", None);
    let field = name_editor(&test);
    field.set_text("..");
    field.emit_activate();
    field.set_text("Plan.txt");
    test.window.folder_pane().focus_view();
    wait_until("the rename", || fixture.path("Plan.txt").is_file());
}
