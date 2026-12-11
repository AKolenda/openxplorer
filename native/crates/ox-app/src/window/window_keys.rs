// SPDX-License-Identifier: AGPL-3.0-only
//! The tab, window and history keys, and where they work (CMD-017,
//! TAB-005).
//!
//! Ports the keys `onKey` in `v2.0.0:desktop/ui/app.js` handles after its
//! `if(input)return`: Ctrl+H, Ctrl+N, Ctrl+T, Ctrl+W, Ctrl+Tab and
//! Ctrl+Shift+Tab, and Alt+Left, Alt+Right and Alt+Up. Windows 11 File
//! Explorer's Ctrl+1 to Ctrl+9 show the tab of that number, beside the
//! Alt+digit of Dolphin, and its Ctrl+Shift+E opens the navigation pane
//! down to the folder shown (CMD-039). A text field keeps
//! them, and while a dialog is open they do nothing, with one difference
//! from app.js: Ctrl+T and Ctrl+W also work from the address bar while it
//! is edited and from the search box, as Windows 11 File Explorer takes
//! them there (a new tab, and closing the tab, or the window with its last
//! tab), while Ctrl+N does nothing in those fields, as in Windows. The one
//! exception is `state.modalOwner`: while the active tab's Properties
//! dialog is open, Ctrl+Tab and Ctrl+Shift+Tab switch tabs from any focus,
//! the dialog's own fields included, and the dialog is suspended with its
//! tab.
//!
//! Alt with a digit, Ctrl+Page Down and Ctrl+Page Up, Ctrl+[ and Ctrl+],
//! Ctrl+Shift+T, Ctrl+H, F7 and F9 are the app's own, which Settings can
//! turn off ([`super::extra_keys`]).
//!
//! These are not application accelerators, which GTK runs before the
//! focused widget sees the key. The window handles them in the capture
//! phase, before the focused widget, and lets the key through to the
//! field when they do not apply.

use gtk::glib;
use gtk::prelude::*;

use crate::application::AppAction;

use super::window_action::WindowAction;
use super::BrowserWindow;

/// A command one of these keys runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyCommand {
    /// A window action.
    Window(WindowAction),
    /// Ctrl+N: the application's New window.
    NewWindow,
    /// Alt+digit or Ctrl+digit: the tab of that number, 0 for the last.
    TabNumber(u32),
    /// Ctrl+Shift+E: the navigation pane opened down to the folder shown,
    /// with keyboard focus on it.
    RevealInNavigationPane,
}

impl KeyCommand {
    /// The action the command runs, as widgets name it.
    fn detailed_name(self) -> String {
        match self {
            KeyCommand::Window(action) => action.detailed_name(),
            KeyCommand::NewWindow => AppAction::NewWindow.detailed_name(),
            KeyCommand::TabNumber(_) => WindowAction::ShowTabNumber.detailed_name(),
            KeyCommand::RevealInNavigationPane => REVEAL_KEY_NAME.to_owned(),
        }
    }

    /// The action's parameter, if it takes one.
    fn target(self) -> Option<glib::Variant> {
        match self {
            KeyCommand::TabNumber(number) => Some(number.to_variant()),
            KeyCommand::Window(_) | KeyCommand::NewWindow | KeyCommand::RevealInNavigationPane => None,
        }
    }
}

/// The name the keyboard shortcuts window knows Ctrl+Shift+E by; it runs
/// no action of its own.
pub(super) const REVEAL_KEY_NAME: &str = "reveal-in-navigation-pane";

/// Each command and its keys, as GTK parses them. Ctrl+Page Down and
/// Ctrl+Page Up are the tab keys of GNOME apps and browsers, and Ctrl+]
/// and Ctrl+[ Dolphin's, added to app.js's Ctrl+Tab; Alt+digit and
/// Ctrl+Shift+T are Dolphin's too. Ctrl+1 to Ctrl+9 are Windows 11 File
/// Explorer's tab keys; Ctrl+0 stays the text size's reset.
const WINDOW_KEYS: [(KeyCommand, &str); 23] = [
    (KeyCommand::Window(WindowAction::Hidden), "<Primary>h"),
    (KeyCommand::Window(WindowAction::Sidebar), "F9"),
    (KeyCommand::Window(WindowAction::FolderTree), "F7"),
    (KeyCommand::NewWindow, "<Primary>n"),
    (KeyCommand::Window(WindowAction::NewTab), "<Primary>t"),
    (KeyCommand::Window(WindowAction::CloseTab), "<Primary>w"),
    (
        KeyCommand::Window(WindowAction::ReopenClosedTab),
        "<Primary><Shift>t",
    ),
    (
        KeyCommand::Window(WindowAction::NextTab),
        "<Primary>Tab|<Primary>KP_Tab|<Primary>Page_Down|<Primary>bracketright",
    ),
    (
        KeyCommand::Window(WindowAction::PreviousTab),
        "<Primary><Shift>ISO_Left_Tab|<Primary><Shift>Tab|<Primary>Page_Up|<Primary>bracketleft",
    ),
    (KeyCommand::TabNumber(1), "<Alt>1|<Alt>KP_1|<Primary>1"),
    (KeyCommand::TabNumber(2), "<Alt>2|<Alt>KP_2|<Primary>2"),
    (KeyCommand::TabNumber(3), "<Alt>3|<Alt>KP_3|<Primary>3"),
    (KeyCommand::TabNumber(4), "<Alt>4|<Alt>KP_4|<Primary>4"),
    (KeyCommand::TabNumber(5), "<Alt>5|<Alt>KP_5|<Primary>5"),
    (KeyCommand::TabNumber(6), "<Alt>6|<Alt>KP_6|<Primary>6"),
    (KeyCommand::TabNumber(7), "<Alt>7|<Alt>KP_7|<Primary>7"),
    (KeyCommand::TabNumber(8), "<Alt>8|<Alt>KP_8|<Primary>8"),
    (KeyCommand::TabNumber(9), "<Alt>9|<Alt>KP_9|<Primary>9"),
    (KeyCommand::TabNumber(0), "<Alt>0|<Alt>KP_0"),
    (KeyCommand::Window(WindowAction::Back), "<Alt>Left"),
    (KeyCommand::Window(WindowAction::Forward), "<Alt>Right"),
    (KeyCommand::Window(WindowAction::Up), "<Alt>Up"),
    (KeyCommand::RevealInNavigationPane, "<Primary><Shift>e"),
];

/// Each of these keys and the action it runs, by its detailed name; a
/// tab number's as `win.show-tab-number::<n>` (the keyboard shortcuts
/// window, CMD-032, and the registry, [`super::shortcut_registry`]).
pub(super) fn window_key_bindings() -> impl Iterator<Item = (String, &'static str)> {
    WINDOW_KEYS.into_iter().map(|(command, keys)| {
        let name = match command {
            KeyCommand::TabNumber(number) => format!("{}::{number}", command.detailed_name()),
            KeyCommand::Window(_) | KeyCommand::NewWindow | KeyCommand::RevealInNavigationPane => {
                command.detailed_name()
            }
        };
        (name, keys)
    })
}

impl BrowserWindow {
    /// Adds the tab, window and history keys to the window.
    /// The keys are those the registry gives each command now, the
    /// user's where they gave it some ([`super::shortcut_registry`]).
    pub(super) fn install_window_keys(&self) {
        let shortcuts = gtk::ShortcutController::new();
        shortcuts.set_propagation_phase(gtk::PropagationPhase::Capture);
        self.add_shortcut_table(&shortcuts, |shortcuts| {
            let entries = WINDOW_KEYS
                .into_iter()
                .zip(window_key_bindings())
                .map(|((command, _), (name, keys))| (command, name, keys.to_owned()));
            for bound in super::shortcut_registry::table_keys(entries) {
                let command = bound.entry;
                super::extra_keys::add_shortcuts(shortcuts, &bound.keys, bound.custom, move |widget| {
                    let Some(window) = widget.downcast_ref::<BrowserWindow>() else {
                        return glib::Propagation::Proceed;
                    };
                    window.run_window_key(command)
                });
            }
        });
    }

    /// Runs `command` for its key, unless focus is where the key belongs
    /// to someone else.
    fn run_window_key(&self, command: KeyCommand) -> glib::Propagation {
        if !self.window_key_applies(command) {
            return glib::Propagation::Proceed;
        }
        if command == KeyCommand::RevealInNavigationPane {
            self.reveal_in_navigation_pane();
            return glib::Propagation::Stop;
        }
        // GTK fails only for an action no ancestor has; the window and
        // the application register all of these.
        let _ = WidgetExt::activate_action(self, &command.detailed_name(), command.target().as_ref());
        glib::Propagation::Stop
    }

    /// Whether `command`'s key acts now: not while a dialog is open, and
    /// not from a text field, except Ctrl+T and Ctrl+W from the address
    /// bar and the search box, as in Windows 11 File Explorer.
    fn window_key_applies(&self, command: KeyCommand) -> bool {
        if self.dialog_layer().shown().is_some() || self.shows_quick_preview() {
            return false;
        }
        // A file dialog opens no other window.
        if command == KeyCommand::NewWindow && self.is_picking() {
            return false;
        }
        if !self.focus_is_in_text_field() {
            return true;
        }
        let tab_key = matches!(
            command,
            KeyCommand::Window(WindowAction::NewTab | WindowAction::CloseTab)
        );
        tab_key && self.focus_is_in_address_or_search()
    }

    /// Whether the keyboard is in the address bar, whose field shows only
    /// while the address is edited, or in the search box.
    fn focus_is_in_address_or_search(&self) -> bool {
        let Some(focus) = GtkWindowExt::focus(self) else {
            return false;
        };
        [
            self.address_bar().upcast_ref::<gtk::Widget>(),
            self.search_box().upcast_ref(),
        ]
        .into_iter()
        .any(|field| focus.is_ancestor(field))
    }

    /// Whether Ctrl+Tab switches tabs now, for tests.
    #[cfg(test)]
    pub(super) fn tab_keys_apply(&self) -> bool {
        self.window_key_applies(KeyCommand::Window(WindowAction::NextTab))
    }

    /// Whether Ctrl+T opens a tab now, for tests.
    #[cfg(test)]
    pub(super) fn new_tab_key_applies(&self) -> bool {
        self.window_key_applies(KeyCommand::Window(WindowAction::NewTab))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys of `command` in [`WINDOW_KEYS`].
    fn keys_of(command: KeyCommand) -> &'static str {
        WINDOW_KEYS
            .iter()
            .find(|(listed, _)| *listed == command)
            .map_or_else(|| panic!("{command:?} has keys"), |(_, keys)| *keys)
    }

    /// parity: TAB-001, TAB-002, TAB-005, TAB-006, TAB-007, TAB-016, TAB-043, CMD-039
    #[gtk::test]
    fn the_tab_and_window_keys_are_those_of_on_key() {
        assert_eq!(keys_of(KeyCommand::Window(WindowAction::NewTab)), "<Primary>t");
        assert_eq!(keys_of(KeyCommand::Window(WindowAction::CloseTab)), "<Primary>w");
        assert_eq!(keys_of(KeyCommand::NewWindow), "<Primary>n");
        assert!(keys_of(KeyCommand::Window(WindowAction::NextTab)).starts_with("<Primary>Tab"));
        assert!(keys_of(KeyCommand::Window(WindowAction::PreviousTab)).contains("<Primary><Shift>Tab"));
        assert!(keys_of(KeyCommand::Window(WindowAction::NextTab)).ends_with("|<Primary>bracketright"));
        assert!(keys_of(KeyCommand::Window(WindowAction::PreviousTab)).ends_with("|<Primary>bracketleft"));
        assert_eq!(
            keys_of(KeyCommand::Window(WindowAction::ReopenClosedTab)),
            "<Primary><Shift>t"
        );
        assert!(keys_of(KeyCommand::TabNumber(1)).starts_with("<Alt>1"));
        assert!(keys_of(KeyCommand::TabNumber(0)).starts_with("<Alt>0"));
        assert!(keys_of(KeyCommand::TabNumber(1)).ends_with("|<Primary>1"));
        assert!(keys_of(KeyCommand::TabNumber(9)).ends_with("|<Primary>9"));
        assert!(
            !keys_of(KeyCommand::TabNumber(0)).contains("<Primary>"),
            "Ctrl+0 resets the text size"
        );
        assert_eq!(keys_of(KeyCommand::RevealInNavigationPane), "<Primary><Shift>e");
        for (_, keys) in WINDOW_KEYS {
            let trigger = gtk::ShortcutTrigger::parse_string(keys);
            assert!(trigger.is_some(), "GTK parses {keys}");
        }
    }
}
