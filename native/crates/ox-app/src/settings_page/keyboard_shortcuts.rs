// SPDX-License-Identifier: AGPL-3.0-only
//! The Keyboard shortcuts page: every command with keys, grouped as the
//! keyboard shortcuts window groups them, and the keys the user gives
//! them (`customShortcuts`).
//!
//! Settings > Menus & shortcuts > "Customize keyboard shortcuts" opens it.
//! A search field narrows the list as the keyboard shortcuts window's
//! does; each command shows the keys it has now, Change… asks for a new
//! key ([`capture_key`]) and Reset gives the command its own keys back, as
//! Reset all does for every command. A key that types or moves needs
//! Ctrl, Alt or Super, and a key another command has is refused, naming
//! that command. The Menu key, Shift+F10 and the navigation pane's keypad
//! keys are Windows' own keys where the keyboard is, and are listed
//! without Change….
//!
//! While "Use custom keyboard shortcuts" (`useCustomShortcuts`) is off, as
//! Pure Windows mode turns it, the page says so, lists each command's own
//! keys and changes nothing; the keys chosen before stay saved.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use ox_core::settings::{windows_mode, CustomShortcuts, Preferences, PreferencesUpdate, WindowsMode};

use super::group::SettingsGroup;
use super::parts;
use super::section::{PageKind, SettingsSection};
use super::SettingsPage;
use crate::icons::Icon;
use crate::window::{ButtonStyle, Dialog, ShortcutCommand, ShortcutGroup};

/// The page's line under its title.
const LEAD: &str = crate::i18n::message_id(
    "Choose the keys that run each command. A key you choose replaces the command's own keys, \
     and Reset gives them back.",
);

/// What the capture dialog asks.
const CAPTURE_MESSAGE: &str =
    crate::i18n::message_id("Press the new shortcut, or Backspace to clear, Esc to cancel");

/// What the page says while Pure Windows mode turned the custom keys off.
const OFF_IN_WINDOWS_MODE: &str =
    crate::i18n::message_id("Custom shortcuts are turned off in Pure Windows mode");

/// What the page says while the user turned the custom keys off.
const OFF: &str = crate::i18n::message_id(
    "Custom shortcuts are turned off. Turn on \u{201c}Use custom keyboard shortcuts\u{201d} to use and change them.",
);

/// What a fixed command's Change… button says in its tooltip.
const FIXED: &str = crate::i18n::message_id("Windows' own key where the keyboard is. It can't be changed.");

/// One command's line and the parts of it that change.
struct CommandLine {
    command: ShortcutCommand,
    row: gtk::Box,
    keys: gtk::Label,
    change: gtk::Button,
    reset: gtk::Button,
    /// The labels of the keys shown now, for the search.
    shown_keys: RefCell<Vec<String>>,
}

/// The page's parts that follow the preferences.
struct ShortcutsPage {
    notice: gtk::Box,
    notice_text: gtk::Label,
    reset_all: gtk::Button,
    search: gtk::SearchEntry,
    groups: Vec<(ShortcutGroup, SettingsGroup, Vec<Rc<CommandLine>>)>,
}

/// The Keyboard shortcuts page.
pub(super) fn build(page: &SettingsPage) -> SettingsSection {
    let section = SettingsSection::new(
        &ox_core::i18n::gettext("Keyboard shortcuts"),
        ox_core::i18n::gettext_static(LEAD),
        PageKind::Subpage,
    );
    let notice = parts::note(Icon::Info, "");
    let notice_text = crate::window::children(&notice)
        .find_map(|child| child.downcast::<gtk::Label>().ok())
        .expect("a note has its text");
    notice.set_visible(false);
    section.append_text(&notice);

    let toolbar = gtk::Box::builder()
        .spacing(8)
        .margin_bottom(12)
        .css_classes(["shortcuts-toolbar"])
        .build();
    let search = gtk::SearchEntry::builder()
        .placeholder_text(ox_core::i18n::gettext("Search shortcuts"))
        .hexpand(true)
        .build();
    search.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
        "Search shortcuts",
    ))]);
    let reset_all = parts::button_with_glyph(&ox_core::i18n::gettext("Reset all"), Icon::ArrowClockwise);
    toolbar.append(&search);
    toolbar.append(&reset_all);
    section.append_text(&toolbar);

    let mut groups = Vec::new();
    let commands = crate::window::shortcut_commands();
    for group in ShortcutGroup::ALL {
        let in_group: Vec<&ShortcutCommand> =
            commands.iter().filter(|command| command.group == group).collect();
        if in_group.is_empty() {
            continue;
        }
        let settings_group = SettingsGroup::new(group.label());
        let mut lines = Vec::new();
        for command in in_group {
            let line = Rc::new(command_line(page, command));
            settings_group.add_plain_row(&line.row);
            lines.push(line);
        }
        section.append_group(&settings_group);
        groups.push((group, settings_group, lines));
    }
    let shown = Rc::new(ShortcutsPage {
        notice,
        notice_text,
        reset_all: reset_all.clone(),
        search: search.clone(),
        groups,
    });

    reset_all.connect_clicked(glib::clone!(
        #[weak]
        page,
        move |_| {
            page.save_preferences(PreferencesUpdate {
                custom_shortcuts: Some(CustomShortcuts::new()),
                ..PreferencesUpdate::default()
            });
        }
    ));
    search.connect_search_changed(glib::clone!(
        #[strong]
        shown,
        move |_| filter(&shown)
    ));
    page.follow_preferences(glib::clone!(
        #[strong]
        shown,
        move |preferences| show_preferences(&shown, preferences)
    ));
    section
}

/// The line of `command`: what it does, its keys, Change… and Reset.
fn command_line(page: &SettingsPage, command: &ShortcutCommand) -> CommandLine {
    let row = gtk::Box::builder()
        .spacing(12)
        .css_classes(["setting-row", "shortcut-row"])
        .build();
    let name = parts::wrapped_label(&command.label, "setting-title");
    name.set_valign(gtk::Align::Center);
    row.append(&name);
    let keys = parts::value_label("");
    keys.set_ellipsize(gtk::pango::EllipsizeMode::None);
    keys.set_wrap(true);
    // Room for a few keys on one line, and more lines for a longer list.
    keys.set_width_chars(12);
    keys.set_max_width_chars(32);
    keys.add_css_class("shortcut-keys");
    row.append(&keys);
    let change = parts::button(&ox_core::i18n::gettext("Change…"), ButtonStyle::Bordered);
    change.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::format_message(
        "Change the shortcut for {command}",
        &[("command", &command.label)],
    ))]);
    let reset = parts::button(&ox_core::i18n::gettext("Reset"), ButtonStyle::Bordered);
    reset.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::format_message(
        "Reset the shortcut for {command}",
        &[("command", &command.label)],
    ))]);
    if command.fixed {
        change.set_sensitive(false);
        change.set_tooltip_text(Some(ox_core::i18n::gettext_static(FIXED)));
    }
    row.append(&reset);
    row.append(&change);
    let name_for_change = command.clone();
    change.connect_clicked(glib::clone!(
        #[weak]
        page,
        move |_| capture_key(&page, &name_for_change)
    ));
    let to_reset = command.clone();
    reset.connect_clicked(glib::clone!(
        #[weak]
        page,
        move |_| reset_command(&page, &to_reset)
    ));
    CommandLine {
        command: command.clone(),
        row,
        keys,
        change,
        reset,
        shown_keys: RefCell::default(),
    }
}

/// Gives `command` its own keys back, unless another command has one of
/// them now: then says which, as the capture dialog does, and changes
/// nothing.
fn reset_command(page: &SettingsPage, command: &ShortcutCommand) {
    let mut custom = page.context().settings_data().preferences.custom_shortcuts;
    if !custom.contains_key(&command.name) {
        return;
    }
    if let Some(refusal) = crate::window::shortcut_reset_conflict(command, &custom) {
        let Some(window) = page.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let title = command.label.clone();
        glib::spawn_future_local(async move {
            crate::dialog::show_message(&window, &title, &refusal.message()).await;
        });
        return;
    }
    custom.remove(&command.name);
    save_custom(page, custom);
}

/// Shows `preferences` on the page: each command's keys now, whether it
/// can be changed or reset, and the notice while custom keys are off.
fn show_preferences(page: &ShortcutsPage, preferences: &Preferences) {
    let on = preferences.use_custom_shortcuts;
    let custom = on.then_some(&preferences.custom_shortcuts);
    page.notice.set_visible(!on);
    let notice = if windows_mode(preferences) == WindowsMode::Off {
        OFF
    } else {
        OFF_IN_WINDOWS_MODE
    };
    page.notice_text.set_text(ox_core::i18n::gettext_static(notice));
    page.reset_all
        .set_sensitive(on && !preferences.custom_shortcuts.is_empty());
    for (_, _, lines) in &page.groups {
        for line in lines {
            let keys = crate::window::shortcut_keys_with(&line.command, custom);
            let labels = crate::window::shortcut_labels(&keys);
            let text = if labels.is_empty() {
                ox_core::i18n::gettext("None")
            } else {
                labels.join(", ")
            };
            line.keys.set_text(&text);
            line.shown_keys.replace(labels);
            line.change.set_sensitive(on && !line.command.fixed);
            let customized = custom.is_some_and(|custom| custom.contains_key(&line.command.name));
            line.reset.set_visible(customized);
        }
    }
    filter(page);
}

/// Shows the lines the search finds, and each group that has one.
fn filter(page: &ShortcutsPage) {
    let query = page.search.text();
    for (group, settings_group, lines) in &page.groups {
        let mut any = false;
        for line in lines {
            let matches = crate::window::shortcut_query_matches(
                &query,
                &line.command.label,
                group.label(),
                &line.shown_keys.borrow(),
            );
            line.row.set_visible(matches);
            any |= matches;
        }
        settings_group.set_visible(any);
    }
}

/// Saves `custom` as the custom keys.
fn save_custom(page: &SettingsPage, custom: CustomShortcuts) {
    page.save_preferences(PreferencesUpdate {
        custom_shortcuts: Some(custom),
        ..PreferencesUpdate::default()
    });
}

/// The capture dialog: asks for `command`'s new key and saves it, clears
/// its keys on Backspace, and leaves them on Escape or Cancel. A key it
/// cannot take is refused in the dialog, which stays open for another.
fn capture_key(page: &SettingsPage, command: &ShortcutCommand) {
    let Some(window) = page.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let dialog = Dialog::new(
        &window,
        &command.label,
        ox_core::i18n::gettext_static(CAPTURE_MESSAGE),
    );
    dialog.add_cancel_button();
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let command = command.clone();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        page,
        #[weak]
        dialog,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |keys, key, keycode, modifiers| {
            let modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
            // Escape cancels, as in every dialog.
            if key == gdk::Key::Escape && modifiers.is_empty() {
                return glib::Propagation::Proceed;
            }
            let event = keys
                .current_event()
                .and_then(|event| event.downcast::<gdk::KeyEvent>().ok());
            if event.as_ref().is_some_and(gdk::KeyEvent::is_modifier) {
                return glib::Propagation::Stop;
            }
            let mut custom = page.context().settings_data().preferences.custom_shortcuts;
            if key == gdk::Key::BackSpace && modifiers.is_empty() {
                custom.insert(command.name.clone(), Vec::new());
                save_custom(&page, custom);
                dialog.finish();
                return glib::Propagation::Stop;
            }
            // The modifiers the layout used to make the key, such as the
            // Shift of Ctrl+? on a US keyboard, are part of the key.
            let consumed = event
                .as_ref()
                .map_or(gdk::ModifierType::empty(), gdk::KeyEvent::consumed_modifiers);
            let (key, modifiers) = digit_with_shift(keys, keycode, key, modifiers);
            let (key, modifiers) = crate::window::pressed_shortcut_key(key, modifiers, consumed);
            match crate::window::check_shortcut_key(&command.name, key, modifiers, Some(&custom)) {
                Ok(accelerator) => {
                    let own = command.defaults.len() == 1
                        && crate::window::shortcut_labels(&command.defaults)
                            == crate::window::shortcut_labels(std::slice::from_ref(&accelerator));
                    if own {
                        custom.remove(&command.name);
                    } else {
                        custom.insert(command.name.clone(), vec![accelerator]);
                    }
                    save_custom(&page, custom);
                    dialog.finish();
                }
                Err(refusal) => dialog.show_error(&refusal.message()),
            }
            glib::Propagation::Stop
        }
    ));
    dialog.add_controller(keys);
    dialog.open();
    glib::spawn_future_local(async move {
        // Cancel, Escape and closing end it; a key ends it with finish.
        while dialog.next_response().await.is_some() {}
    });
}

/// A digit typed with Shift, which the layout sends as its shifted
/// symbol (`%` for Shift+5 on a US keyboard), as the digit with Shift, so
/// Ctrl+Shift+5 reads as the views' keys do; any other key as it is.
fn digit_with_shift(
    keys: &gtk::EventControllerKey,
    keycode: u32,
    key: gdk::Key,
    modifiers: gdk::ModifierType,
) -> (gdk::Key, gdk::ModifierType) {
    if !modifiers.contains(gdk::ModifierType::SHIFT_MASK) {
        return (key, modifiers);
    }
    let Some(display) = keys.widget().map(|widget| widget.display()) else {
        return (key, modifiers);
    };
    let group = keys
        .current_event()
        .and_then(|event| event.downcast::<gdk::KeyEvent>().ok())
        .map_or(0, |event| event.layout());
    let unshifted = display
        .translate_key(
            keycode,
            gdk::ModifierType::empty(),
            i32::try_from(group).unwrap_or(0),
        )
        .map(|(unshifted, ..)| unshifted);
    match unshifted {
        Some(digit)
            if digit
                .to_unicode()
                .is_some_and(|character| character.is_ascii_digit()) =>
        {
            (digit, modifiers)
        }
        _ => (key, modifiers),
    }
}
