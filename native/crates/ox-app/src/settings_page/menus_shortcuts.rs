// SPDX-License-Identifier: AGPL-3.0-only
//! Menus & shortcuts: the command palette, the keyboard shortcuts, the
//! right-click menu and the app's own items in the tab, View, Sort, column
//! and "…" menus.
//!
//! These rows were the second half of the Appearance page's Layout group
//! (`menuPreferenceControls` in `v2.0.0:desktop/ui/app.js`, SET-005); they
//! have a page of their own so that what the app looks like and what its
//! menus and keys do are found in different places. Every row keeps its
//! title, so the settings search and Pure Windows mode
//! (`ox_core::settings::windows_mode`) still find it.
//!
//! The groups are built in the page's order; a new row is one more
//! `group.add_row(...)` line in its group's function.

use gtk::glib;
use gtk::prelude::*;
use ox_core::settings::{ContextMenu, PreferencesUpdate, StripPosition};

use super::bindings::{Choice, PreferenceBinding};
use super::group::SettingsGroup;
use super::pages::{Category, SettingsView, Subpage};
use super::parts;
use super::row::{ControlName, SettingRow};
use super::search::RowText;
use super::section::{PageKind, SettingsSection};
use super::SettingsPage;
use crate::icons::Icon;
use crate::window::WindowAction;

const CUSTOMIZE_KEYBOARD_SHORTCUTS: RowText = RowText {
    title: "Customize keyboard shortcuts",
    description: "Choose the keys that run each command, or clear a command's keys. The Menu key, \
                  Shift+F10 and the navigation pane's number pad keys stay as in Windows.",
    keywords: "keyboard shortcuts keys rebind remap change assign hotkeys accelerators custom reset",
};

const USE_CUSTOM_KEYBOARD_SHORTCUTS: RowText = RowText {
    title: "Use custom keyboard shortcuts",
    description: "Off, every command has its own keys again, as in Windows. The keys you chose stay \
                  saved for when you turn this on.",
    keywords: "keyboard shortcuts keys rebind remap custom pure windows mode suspend",
};

const RIGHT_CLICK_MENU: RowText = RowText {
    title: "Right-click menu",
    description: "Windows 10 opens the full menu on right-click. Windows 11 puts extra commands under Show more options.",
    keywords: "context menu style windows 10 11 classic compact show more options full",
};

const MENU_BUTTONS: RowText = RowText {
    title: "Buttons in the right-click menu",
    description: "Where the Cut, Copy, Rename and Delete buttons appear in the right-click menu. \
                  Near the pointer puts them at the top of a menu that opens downward and at the \
                  bottom of one that opens upward, as Windows does.",
    keywords: "context menu right-click strip buttons icons cut copy rename share delete paste top \
               bottom pointer position windows 11 compact",
};

const SHIFT_F10_CLASSIC: RowText = RowText {
    title: "Shift+F10 opens the classic menu",
    description: "When on, Shift+F10 opens the Windows 10 menu. When off, it opens the same menu \
                  as a right-click and the Menu key, as in Windows 11.",
    keywords: "shift f10 keyboard key context menu right-click classic windows 10 11 compact \
               show more options",
};

const OWN_MENU_COMMANDS: RowText = RowText {
    title: "Show OpenXplorer's own commands in menus",
    description: "Adds commands Windows doesn't have to the right-click menus and See more (…), such as \
                  Duplicate, Extract here, Calculate folder size, Cache this folder for search, Safely \
                  remove and Select items matching…. Off, the menus list only Windows 11's commands. \
                  Their keyboard shortcuts still work.",
    keywords: "context menu right-click see more extra own commands duplicate extract here compare \
               show target calculate folder size cache search sign out safely remove disks select \
               items matching rename items windows",
};

const SERVICE_ACTIONS: RowText = RowText {
    title: "Service actions",
    description: "Choose which installed programs and scripts the right-click menu offers under \
                  Service actions, or add your own. The classic menu's Configure service actions… \
                  opens the same list.",
    keywords: "service actions service menus scripts nautilus kde programs commands \
               configure enable trust add action right-click context menu",
};

const F6_LIKE_WINDOWS: RowText = RowText {
    title: "F6 moves like Windows",
    description: "When on, F6 moves only between the tabs, the navigation pane, the file list, the \
                  Details pane and the status bar, as in Windows 11, and Tab reaches the address bar, \
                  search box and command bar. When off, F6 visits those three too.",
    keywords: "f6 shift+f6 keyboard focus panes regions cycle windows 11 address bar search box \
               command bar tab",
};

const EXTRA_KEYBOARD_SHORTCUTS: RowText = RowText {
    title: "Keep OpenXplorer's extra keyboard shortcuts",
    description: "Keys Windows doesn't have, like Ctrl+Q to quit, F9 for the navigation pane, Alt+1 to \
                  Alt+9 for tabs and Ctrl+Shift+T for the last closed tab, and a middle-click on the \
                  address bar to go to the selected text. Off: they do nothing, as in Windows. Ctrl+, \
                  always opens Settings.",
    keywords: "extra keyboard shortcuts keys hotkeys ctrl+q quit f7 f9 folder tree navigation pane \
               shift+f4 terminal ctrl+shift+f search tool ctrl+shift+t closed tab alt+1 alt+0 ctrl+[ \
               ctrl+] next previous tab ctrl+alt+c copy path ctrl+alt+n new folder ctrl+? ctrl+h \
               hidden middle-click address bar windows",
};

const COMMAND_PALETTE: RowText = RowText {
    title: "Command palette",
    description: "Ctrl+Shift+P, or Command palette… in See more (…), opens a search over commands, \
                  recent folders, Quick access and typed paths, which Windows doesn't have. Off: no key \
                  and no menu item, as in Windows.",
    keywords: "command palette ctrl+shift+p run command quick open go to folder fuzzy search recent \
               locations quick access path keyboard windows",
};

const MORE_TAB_MENU_ITEMS: RowText = RowText {
    title: "Show more items in the tab menu",
    description: "Adds Move tab to new window, Move tab to window… and Open windows… to the menu you \
                  get when you right-click a tab. Off, the tab menu looks like Windows 11's.",
    keywords: "tab menu right-click move tab new window open windows extra more items windows",
};

const FOLDER_TREE_AND_TERMINAL_IN_VIEW_MENU: RowText = RowText {
    title: "Show Folder tree and Terminal in the View menu",
    description: "The View menu lists Folder tree, a tree of folders under the navigation pane, \
                  and Terminal, which opens a terminal in the folder shown. Off: it lists neither, \
                  as in Windows.",
    keywords: "view menu folder tree terminal console panel items extra more windows",
};

const MORE_SORT_AND_COLUMN_ITEMS: RowText = RowText {
    title: "Show more items in the Sort and column menus",
    description: "Sort lists Folders first, and Permissions and User group under More; the menu \
                  you get when you right-click the column titles lists File extension, Owner and \
                  Permissions. Off: these menus look like Windows 11's, folders always come first, \
                  and those columns are under More... while hidden.",
    keywords: "sort menu folders first more permissions user group owner column titles header \
               details columns extra items windows",
};

const LINUX_FILE_MANAGER_COMMANDS: RowText = RowText {
    title: "Commands from other Linux file managers",
    description: "Adds Open with to a folder's Windows 11 right-click menu and New folder with \
                  selection (Ctrl+Alt+N) to the classic one, as in GNOME Files, and Add action…, as \
                  in Thunar, to the Service actions dialog. Off, they are left out, as in Windows 11.",
    keywords: "new folder with selection ctrl alt n nautilus gnome files thunar custom actions add \
               action service actions extra more commands linux open with folder application app",
};

const SELECT_MATCHING_IN_MORE_MENU: RowText = RowText {
    title: "Show Select items matching… in the … menu",
    description: "Adds Select items matching…, which selects the items whose names match a pattern, \
                  to the command bar's … menu. Off, the … menu looks like Windows 11's.",
    keywords: "select items matching pattern wildcard more options menu command bar windows",
};

/// The right-click menu styles, as `menuPreferenceControls` offers them.
const MENU_STYLES: [Choice<ContextMenu>; 2] = [
    Choice {
        value: ContextMenu::Win10,
        label: crate::i18n::message_id("Windows 10 · Classic (default)"),
    },
    Choice {
        value: ContextMenu::Win11,
        label: crate::i18n::message_id("Windows 11 · Compact actions"),
    },
];

/// Where the compact menu's buttons go, the pointer's side first, as
/// Windows 11 draws them.
const STRIP_POSITIONS: [Choice<StripPosition>; 3] = [
    Choice {
        value: StripPosition::Pointer,
        label: crate::i18n::message_id("Near the pointer (default)"),
    },
    Choice {
        value: StripPosition::Top,
        label: crate::i18n::message_id("Always at the top"),
    },
    Choice {
        value: StripPosition::Bottom,
        label: crate::i18n::message_id("Always at the bottom"),
    },
];

/// Settings' "Show Select items matching… in the … menu" switch.
fn select_matching_row(page: &SettingsPage) -> SettingRow {
    let binding = PreferenceBinding {
        read: |preferences| preferences.select_matching_in_more_menu,
        write: |on| PreferencesUpdate {
            select_matching_in_more_menu: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    page.switch_row(SELECT_MATCHING_IN_MORE_MENU, binding)
}

/// "Commands from other Linux file managers": off by default, as Windows
/// 11 has none of its commands; each window reads it when a menu or the
/// Service actions dialog opens.
fn linux_commands_row(page: &SettingsPage) -> SettingRow {
    let row = SettingRow::new(LINUX_FILE_MANAGER_COMMANDS);
    let binding = PreferenceBinding {
        read: |preferences| preferences.linux_file_manager_commands,
        write: |on| PreferencesUpdate {
            linux_file_manager_commands: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    row
}

/// "Show Folder tree and Terminal in the View menu" and "Show more items
/// in the Sort and column menus": the app's own items beyond Windows 11's
/// View, Sort and column titles' menus.
fn menu_items_rows(page: &SettingsPage) -> [SettingRow; 2] {
    let rows = [
        (
            FOLDER_TREE_AND_TERMINAL_IN_VIEW_MENU,
            PreferenceBinding {
                read: |preferences| preferences.folder_tree_and_terminal_in_view_menu,
                write: |on| PreferencesUpdate {
                    folder_tree_and_terminal_in_view_menu: Some(on),
                    ..PreferencesUpdate::default()
                },
            },
        ),
        (
            MORE_SORT_AND_COLUMN_ITEMS,
            PreferenceBinding {
                read: |preferences| preferences.more_sort_and_column_items,
                write: |on| PreferencesUpdate {
                    more_sort_and_column_items: Some(on),
                    ..PreferencesUpdate::default()
                },
            },
        ),
    ];
    rows.map(|(text, binding)| {
        let row = SettingRow::new(text);
        row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
        row
    })
}

/// "Right-click menu": the menu's style.
fn right_click_menu_row(page: &SettingsPage) -> SettingRow {
    let menu = SettingRow::new(RIGHT_CLICK_MENU);
    let binding = PreferenceBinding {
        read: |preferences| preferences.context_menu,
        write: |style| PreferencesUpdate {
            context_menu: Some(style),
            ..PreferencesUpdate::default()
        },
    };
    menu.add_control(
        &page.preference_choice(&MENU_STYLES, binding),
        ControlName::RowTitle,
    );
    // The folder views' context menus follow the choice when they open
    // (CMD-008, src/window/context_menu.rs).
    menu
}

/// "Buttons in the right-click menu": where the compact menu's strip sits.
/// Every compact menu reads it when it opens (`src/window/menu_popover`).
fn menu_buttons_row(page: &SettingsPage) -> SettingRow {
    let row = SettingRow::new(MENU_BUTTONS);
    let binding = PreferenceBinding {
        read: |preferences| preferences.strip_position,
        write: |position| PreferencesUpdate {
            strip_position: Some(position),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(
        &page.preference_choice(&STRIP_POSITIONS, binding),
        ControlName::RowTitle,
    );
    row
}

/// "Shift+F10 opens the classic menu": the switch saves the choice, which
/// the keyboard menus read when Shift+F10 opens one
/// (`src/window/context_menu.rs`).
fn shift_f10_row(page: &SettingsPage) -> SettingRow {
    let row = SettingRow::new(SHIFT_F10_CLASSIC);
    let switch = page.preference_switch(PreferenceBinding {
        read: |preferences| preferences.shift_f10_classic,
        write: |on| PreferencesUpdate {
            shift_f10_classic: Some(on),
            ..PreferencesUpdate::default()
        },
    });
    row.add_control(&switch, ControlName::RowTitle);
    row
}

/// The own-commands switch (`ownMenuCommands`): it saves the
/// choice, which every right-click menu reads when it opens and "…" reads
/// when it is drawn again (`src/window/context_menu.rs`,
/// `src/window/place_menus.rs`).
fn own_menu_commands_row(page: &SettingsPage) -> SettingRow {
    let row = SettingRow::new(OWN_MENU_COMMANDS);
    let switch = page.preference_switch(PreferenceBinding {
        read: |preferences| preferences.own_menu_commands,
        write: |on| PreferencesUpdate {
            own_menu_commands: Some(on),
            ..PreferencesUpdate::default()
        },
    });
    row.add_control(&switch, ControlName::RowTitle);
    row
}

/// "Keep … extra keyboard shortcuts" (`extraKeyboardShortcuts`): the
/// switch saves the choice, which the application gives to its keys
/// (`src/window/extra_keys.rs`).
fn extra_keyboard_shortcuts_row(page: &SettingsPage) -> SettingRow {
    let row = SettingRow::new(EXTRA_KEYBOARD_SHORTCUTS);
    let switch = page.preference_switch(PreferenceBinding {
        read: |preferences| preferences.extra_keyboard_shortcuts,
        write: |on| PreferencesUpdate {
            extra_keyboard_shortcuts: Some(on),
            ..PreferencesUpdate::default()
        },
    });
    row.add_control(&switch, ControlName::RowTitle);
    row
}

/// "Service actions": Configure… opens the window's Service actions
/// dialog (`src/window/service_actions.rs`), which the classic menu also
/// opens while it lists the app's own commands.
fn service_actions_row() -> SettingRow {
    let row = SettingRow::new(SERVICE_ACTIONS);
    let configure = parts::button_with_glyph(&ox_core::i18n::gettext("Configure…"), Icon::Settings);
    WindowAction::ManageServiceActions.assign_to(&configure);
    row.add_control(&configure, ControlName::OwnLabel);
    row
}

/// "F6 moves like Windows": the switch saves the choice, which F6 reads
/// each time it moves the keyboard (`src/window/focus_regions.rs`).
fn f6_like_windows_row(page: &SettingsPage) -> SettingRow {
    let row = SettingRow::new(F6_LIKE_WINDOWS);
    let switch = page.preference_switch(PreferenceBinding {
        read: |preferences| preferences.f6_like_windows,
        write: |on| PreferencesUpdate {
            f6_like_windows: Some(on),
            ..PreferencesUpdate::default()
        },
    });
    row.add_control(&switch, ControlName::RowTitle);
    row
}

/// The Menus & shortcuts page.
pub(super) fn build(page: &SettingsPage) -> SettingsSection {
    let category = Category::MenusAndShortcuts;
    let menus = SettingsSection::new(category.title(), category.lead(), PageKind::Category);
    menus.append_group(&command_palette_group(page));
    menus.append_group(&keyboard_shortcuts_group(page));
    menus.append_group(&right_click_menu_group(page));
    menus.append_group(&other_menus_group(page));
    menus
}

/// The command palette's switch (`commandPalette`), which the application
/// gives to Ctrl+Shift+P and "…" reads when it is drawn again
/// (`src/window/command_palette.rs`).
fn command_palette_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new(&ox_core::i18n::gettext("Command palette"));
    let binding = PreferenceBinding {
        read: |preferences| preferences.command_palette,
        write: |on| PreferencesUpdate {
            command_palette: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    group.add_row(&page.switch_row(COMMAND_PALETTE, binding));
    group
}

/// "Customize keyboard shortcuts", which opens the Keyboard shortcuts
/// page (`keyboard_shortcuts.rs`).
fn customize_keyboard_shortcuts_row(page: &SettingsPage) -> SettingRow {
    let row = SettingRow::new(CUSTOMIZE_KEYBOARD_SHORTCUTS);
    let open = parts::chevron_button(CUSTOMIZE_KEYBOARD_SHORTCUTS.title);
    open.connect_clicked(glib::clone!(
        #[weak]
        page,
        move |_| page.show_view(SettingsView::Subpage(Subpage::KeyboardShortcuts))
    ));
    row.add_control(&open, ControlName::OwnLabel);
    row
}

/// The custom keys, whether they work, the app's extra keys and how F6
/// moves.
fn keyboard_shortcuts_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new(&ox_core::i18n::gettext("Keyboard shortcuts"));
    group.add_row(&customize_keyboard_shortcuts_row(page));
    let binding = PreferenceBinding {
        read: |preferences| preferences.use_custom_shortcuts,
        write: |on| PreferencesUpdate {
            use_custom_shortcuts: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    group.add_row(&page.switch_row(USE_CUSTOM_KEYBOARD_SHORTCUTS, binding));
    group.add_row(&extra_keyboard_shortcuts_row(page));
    group.add_row(&f6_like_windows_row(page));
    group
}

/// The right-click menu's style, its buttons, Shift+F10's menu, the app's
/// own commands, the commands of other Linux file managers and the
/// service actions.
fn right_click_menu_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new(&ox_core::i18n::gettext("Right-click menu"));
    group.add_row(&right_click_menu_row(page));
    group.add_row(&menu_buttons_row(page));
    group.add_row(&shift_f10_row(page));
    group.add_row(&own_menu_commands_row(page));
    group.add_row(&linux_commands_row(page));
    group.add_row(&service_actions_row());
    group
}

/// The app's own items in the tab, View, Sort, column and "…" menus.
fn other_menus_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new(&ox_core::i18n::gettext("Toolbar and other menus"));
    let binding = PreferenceBinding {
        read: |preferences| preferences.more_tab_menu_items,
        write: |on| PreferencesUpdate {
            more_tab_menu_items: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    group.add_row(&page.switch_row(MORE_TAB_MENU_ITEMS, binding));
    for row in menu_items_rows(page) {
        group.add_row(&row);
    }
    group.add_row(&select_matching_row(page));
    group
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_styles_are_the_python_choices_classic_first() {
        let values = MENU_STYLES.map(|choice| choice.value);
        assert_eq!(values, ContextMenu::ALL);
        assert_eq!(MENU_STYLES[0].label, "Windows 10 · Classic (default)");
    }

    /// parity: CMD-008
    #[test]
    fn the_strip_positions_offer_the_pointers_side_first_as_the_default() {
        let values = STRIP_POSITIONS.map(|choice| choice.value);
        assert_eq!(values, StripPosition::ALL);
        assert_eq!(StripPosition::default(), StripPosition::Pointer);
        assert_eq!(STRIP_POSITIONS[0].label, "Near the pointer (default)");
    }
}
