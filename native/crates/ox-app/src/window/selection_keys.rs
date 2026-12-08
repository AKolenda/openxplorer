// SPDX-License-Identifier: AGPL-3.0-only
//! The window-wide selection keys: Ctrl+A selects every shown item and
//! Escape clears the selection, wherever keyboard focus is outside a text
//! field. Ctrl+H is one of the window keys (see [`super::window_keys`]).
//!
//! Ports the document-level part of `onKey` in `v2.0.0:desktop/ui/app.js`
//! (SEL-004, SEL-005). The folder views handle Ctrl+A (GTK's own
//! list binding) and Escape (the typed prefix first, see [`super::input`])
//! before these keys reach the window; this controller runs in the bubble
//! phase, after the focused widget had its turn, so it only sees them when
//! focus is elsewhere, such as the sidebar or the command bar. The keys
//! are not application accelerators: GTK runs those in the capture phase,
//! so Ctrl+A would stop selecting the search box's text.
//!
//! GTK's lists have select keys of their own: Ctrl+A and Ctrl+/ select
//! every item, Ctrl+Shift+A and Ctrl+\ none. While the user gave Select all
//! keys of their own, or a command one of those keys, the list the
//! keyboard is in has them off ([`list_select_keys_work`]), so a Ctrl+A
//! taken from Select all does nothing there and a command's key reaches
//! the window; text fields keep their Ctrl+A.

use gtk::glib;
use gtk::prelude::*;

use super::folder_pane::PanePage;
use super::gestures;
use super::landing;
use super::shortcut_registry::list_select_keys_work;
use super::window_action::WindowAction;
use super::BrowserWindow;

/// Select all, Select none or Invert selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SelectionChange {
    /// Select all: every shown item.
    All,
    /// Select none.
    Clear,
    /// Invert selection: every shown item that was not selected.
    Invert,
}

/// A window-wide key and what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WindowKey {
    /// Ctrl+A: selects every shown item (`filtered()` in app.js).
    SelectAll,
    /// Escape: clears the selection (`clearSelection`).
    ClearSelection,
}

impl WindowKey {
    /// Every key, with its triggers as GTK parses them.
    const ALL: [(WindowKey, &'static str); 2] = [
        (WindowKey::SelectAll, "<Primary>a"),
        (WindowKey::ClearSelection, "Escape"),
    ];
}

/// The actions of a GTK list's own select keys.
const LIST_SELECT_ACTIONS: [&str; 2] = ["list.select-all", "list.unselect-all"];

/// The window-wide selection keys and the actions they match, by
/// detailed name (the keyboard shortcuts window, CMD-032).
pub(super) fn selection_key_bindings() -> impl Iterator<Item = (String, &'static str)> {
    WindowKey::ALL.into_iter().map(|(key, keys)| {
        let action = match key {
            WindowKey::SelectAll => WindowAction::SelectAll,
            WindowKey::ClearSelection => WindowAction::SelectNone,
        };
        (action.detailed_name(), keys)
    })
}

impl BrowserWindow {
    /// Adds the window-wide selection keys, and ends a typed
    /// prefix on every pointer press in the window (SEL-031).
    pub(super) fn install_selection_keys(&self) {
        let shortcuts = gtk::ShortcutController::new();
        shortcuts.set_propagation_phase(gtk::PropagationPhase::Bubble);
        self.add_shortcut_table(&shortcuts, |shortcuts| {
            let entries = WindowKey::ALL
                .into_iter()
                .zip(selection_key_bindings())
                .map(|((key, _), (name, keys))| (key, name, keys.to_owned()));
            for bound in super::shortcut_registry::table_keys(entries) {
                let key = bound.entry;
                let trigger = gtk::ShortcutTrigger::parse_string(&bound.keys);
                let run = gtk::CallbackAction::new(move |widget, _| {
                    let Some(window) = widget.downcast_ref::<BrowserWindow>() else {
                        return glib::Propagation::Proceed;
                    };
                    window.run_selection_key(key)
                });
                shortcuts.add_shortcut(gtk::Shortcut::new(trigger, Some(run)));
            }
        });
        self.add_controller(self.prefix_reset_on_any_press());
        self.add_controller(self.list_select_keys_follow_custom_keys());
    }

    /// Before a key reaches the list the keyboard is in, turns the list's
    /// own select keys on or off, as [`list_select_keys_work`] says now;
    /// the key itself goes on to the list. Every list of the window, in
    /// every tab and pane, is one the keyboard reaches this way.
    fn list_select_keys_follow_custom_keys(&self) -> gtk::EventControllerKey {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _, _, _| {
                let work = list_select_keys_work();
                let focus = GtkWindowExt::focus(&window);
                for list in
                    std::iter::successors(focus, WidgetExt::parent).filter(ObjectExt::is::<gtk::ListBase>)
                {
                    for action in LIST_SELECT_ACTIONS {
                        list.action_set_enabled(action, work);
                    }
                }
                glib::Propagation::Proceed
            }
        ));
        keys
    }

    /// Runs `key` unless focus is where it means something else: Ctrl+A
    /// and Escape leave text fields, the address bar and the Settings page
    /// alone.
    pub(super) fn run_selection_key(&self, key: WindowKey) -> glib::Propagation {
        if !self.file_keys_apply() {
            return glib::Propagation::Proceed;
        }
        match key {
            WindowKey::SelectAll => self.change_selection(SelectionChange::All),
            WindowKey::ClearSelection => self.clear_selection(),
        }
        glib::Propagation::Stop
    }

    /// Clears the selection and the typed prefix (`clearSelection`).
    pub(super) fn clear_selection(&self) {
        self.reset_typeahead();
        self.change_selection(SelectionChange::Clear);
    }

    /// Changes the selection of what the active pane shows: This PC's
    /// tiles, in both its groups, nothing on another page, else the
    /// folder's items.
    pub(super) fn change_selection(&self, change: SelectionChange) {
        let pane = self.folder_pane();
        if pane.page() == Some(PanePage::Landing) {
            // Only This PC's tiles can be selected together; Home's tiles
            // and rows one at a time. The list behind a page is never
            // touched (SEL-004).
            landing::change_tile_selection(pane.landing(), change);
            return;
        }
        let model = pane.model();
        match change {
            SelectionChange::All => model.select_all(),
            SelectionChange::Clear => model.select_none(),
            SelectionChange::Invert => model.invert_selection(),
        }
    }

    /// A pointer press anywhere in the window starts a new typed prefix,
    /// as the capture-phase `pointerdown` listener of app.js does; the
    /// press itself goes on to its widget.
    fn prefix_reset_on_any_press(&self) -> gtk::GestureClick {
        let press = gtk::GestureClick::new();
        press.set_button(gestures::EVERY_BUTTON);
        press.set_propagation_phase(gtk::PropagationPhase::Capture);
        press.connect_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, _, _, _| window.reset_typeahead()
        ));
        press
    }
}
