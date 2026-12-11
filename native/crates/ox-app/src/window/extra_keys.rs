// SPDX-License-Identifier: AGPL-3.0-only
//! The app's own keyboard and mouse shortcuts, which Windows 11 File
//! Explorer lacks, and Settings > Menus & shortcuts > "Keep … extra keyboard
//! shortcuts" (`extraKeyboardShortcuts`), which turns them off (SET-020).
//!
//! Every extra key is listed once, here ([`EXTRA_KEYS`]), whichever table
//! binds it: the application's accelerators ([`super::actions`]), the
//! window's keys ([`super::window_keys`]) and the file keys
//! ([`super::file_ops`]). The window's tables add their keys through
//! [`add_shortcuts`], which runs a key only while it [`works`]; the
//! accelerators are given only the keys that work; and the keyboard
//! shortcuts window lists only those ([`working`]), so a key turned off
//! neither runs nor shows. Off, an extra key does nothing, as in Windows:
//! the focused widget gets it as if the app had none. The one extra mouse
//! shortcut, a middle-click on the address bar's blank space, asks
//! [`on`].
//!
//! Windows' own keys stay, also where the same command has an extra one:
//! Ctrl+1 beside Alt+1, Ctrl+Tab beside Ctrl+] and Ctrl+Page Down, Ctrl+Y
//! beside Ctrl+Shift+Z, Ctrl+Shift+C beside Ctrl+Alt+C, and F1, Windows'
//! Help key. Escape and Cancel still close an Open or Save dialog, where
//! Ctrl+Q does too while the extra keys are on. Ctrl+comma always opens
//! Settings, the way back to this setting and to Pure Windows mode.

use std::cell::Cell;

use gtk::{gdk, glib};

/// Each key Windows 11 File Explorer does not have, as GTK parses it.
const EXTRA_KEYS: &[&str] = &[
    // Quit OpenXplorer (TAB-058): Explorer's windows close one by one.
    "<Primary>q",
    // Hidden items, app.js's key; Explorer shows them from View > Show.
    "<Primary>h",
    // Dolphin's Folders and Places panel keys: the folder tree (SIDE-028)
    // and the navigation pane (SIDE-024).
    "F7",
    "F9",
    // Dolphin's terminal keys (OPEN-021, OPEN-022).
    "<Shift>F4",
    "<Primary><Shift>F4",
    "<Shift><Alt>F4",
    // Dolphin's preferred search tool (OPEN-024).
    "<Primary><Shift>f",
    // Reopen closed tab (TAB-016).
    "<Primary><Shift>t",
    // The tab keys of GNOME apps, browsers and Dolphin: Ctrl+Page Down,
    // Ctrl+Page Up, Ctrl+] and Ctrl+[ (TAB-006), in the window and in
    // Properties, and Dolphin's Alt with a digit on either keyboard
    // (TAB-007). Explorer's are Ctrl+Tab, Ctrl+Shift+Tab and Ctrl+1 to
    // Ctrl+9.
    "<Primary>Page_Down",
    "<Primary>Page_Up",
    "<Primary>bracketright",
    "<Primary>bracketleft",
    "<Alt>1",
    "<Alt>2",
    "<Alt>3",
    "<Alt>4",
    "<Alt>5",
    "<Alt>6",
    "<Alt>7",
    "<Alt>8",
    "<Alt>9",
    "<Alt>0",
    "<Alt>KP_1",
    "<Alt>KP_2",
    "<Alt>KP_3",
    "<Alt>KP_4",
    "<Alt>KP_5",
    "<Alt>KP_6",
    "<Alt>KP_7",
    "<Alt>KP_8",
    "<Alt>KP_9",
    "<Alt>KP_0",
    // Dolphin's Copy Location (CLIP-013); Explorer's Ctrl+Shift+C stays.
    "<Primary><Alt>c",
    // GNOME's Redo key (OPS-031); Explorer's Ctrl+Y stays. A text field
    // takes its own Ctrl+Shift+Z first either way.
    "<Primary><Shift>z",
    // New folder with selection (OPS-052), a command Explorer lacks.
    "<Primary><Alt>n",
    // Bulk rename (OPS-053), another; Explorer's F2 stays.
    "<Primary><Shift>F2",
    // The keyboard shortcuts window (CMD-032); Settings > About still
    // opens it.
    "<Primary>question",
    // The command palette, which also needs Settings' "Command palette"
    // (`commandPalette`); "…" > "Command palette…" still opens it. F1
    // stays Windows' Help key.
    "<Primary><Shift>p",
];

thread_local! {
    /// Whether the extra keys work, as Settings last said.
    static ON: Cell<bool> = const { Cell::new(true) };
}

/// Whether the extra keys and the middle-click work.
pub(crate) fn on() -> bool {
    ON.get()
}

/// Turns the extra keys on or off, as Settings says. The application's
/// accelerators follow through [`super::actions::set_extra_keys`].
pub(super) fn set_on(on: bool) {
    ON.set(on);
}

/// The key and modifiers `accelerator` stands for.
fn parsed(accelerator: &str) -> Option<(gdk::Key, gdk::ModifierType)> {
    gtk::accelerator_parse(accelerator)
}

/// Whether `accelerator` is one of [`EXTRA_KEYS`], however it is spelt.
fn is_extra(accelerator: &str) -> bool {
    let Some(key) = parsed(accelerator) else {
        return false;
    };
    EXTRA_KEYS.iter().any(|extra| parsed(extra) == Some(key))
}

/// Whether `accelerator` runs its command now: any key of Windows', and an
/// extra key while they are on.
pub(super) fn works(accelerator: &str) -> bool {
    on() || !is_extra(accelerator)
}

/// The alternatives of `keys` (split at `|`) that work now, joined again,
/// or `None` when none does.
pub(super) fn working(keys: &str) -> Option<String> {
    let kept: Vec<&str> = keys.split('|').filter(|key| works(key)).collect();
    (!kept.is_empty()).then(|| kept.join("|"))
}

/// Adds each alternative of `keys` to `controller`, running `run` on the
/// widget the controller belongs to while the key [`works`], and letting
/// the key go on to the focused widget while it does not. A key the user
/// gave the command (`custom`, [`super::shortcut_registry`]) always works.
pub(crate) fn add_shortcuts(
    controller: &gtk::ShortcutController,
    keys: &str,
    custom: bool,
    run: impl Fn(&gtk::Widget) -> glib::Propagation + Clone + 'static,
) {
    for key in keys.split('|') {
        let trigger = gtk::ShortcutTrigger::parse_string(key);
        let key = key.to_owned();
        let run = run.clone();
        let action = gtk::CallbackAction::new(move |widget, _| {
            if !custom && !works(&key) {
                return glib::Propagation::Proceed;
            }
            run(widget)
        });
        controller.add_shortcut(gtk::Shortcut::new(trigger, Some(action)));
    }
}

/// Turns the extra keys off until dropped, for tests.
#[cfg(test)]
pub(super) struct ExtraKeysOff {
    app: gtk::Application,
}

#[cfg(test)]
impl ExtraKeysOff {
    /// Turns the extra keys off in `app`.
    pub(super) fn new(app: &gtk::Application) -> Self {
        super::actions::set_extra_keys(app, false);
        Self { app: app.clone() }
    }
}

#[cfg(test)]
impl Drop for ExtraKeysOff {
    fn drop(&mut self) {
        super::actions::set_extra_keys(&self.app, true);
    }
}
