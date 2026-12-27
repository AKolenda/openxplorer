// SPDX-License-Identifier: AGPL-3.0-only
//! The column of categories beside Settings, where the navigation pane is
//! for a folder, and the one-time hint that the settings search moved.
//!
//! While a tab is at Settings, the navigation pane's slot (`window.ui`)
//! holds a column of the nine categories instead, the one shown marked.
//! It is there from the moment Settings opens and on every page of it,
//! search results included, always at the navigation pane's place and
//! width and with its resizer: choosing a category changes only the page
//! beside it, and the page starts where a folder's files start. It shows
//! also while the navigation pane itself is hidden, so Settings looks the
//! same in every window. A click or Enter opens a category; the arrow
//! keys only move, so one visit is one step of Back. The navigation pane
//! is untouched meanwhile, and shows as it was the moment the tab shows a
//! folder again.
//!
//! The hint, "Search has moved here.", is a teaching tip as Windows 11
//! shows them: a bubble right under the search box, flush with its right
//! end, with a pointer on its top edge at the box's magnifier, and the
//! box drawn as it is with the keyboard in it. It shows the
//! first time Settings opens in a profile that had the earlier Settings,
//! whose search field was on the page. It goes for good when it is
//! closed (its button, or Escape), when the search box is used and when
//! Settings is left. It is an ordinary widget over the page, not a
//! pop-up: the keyboard stays where it was, and nothing animates.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use crate::icons::{self, Icon};
use crate::settings_page::SettingsView;

use super::BrowserWindow;

/// The glyph before an entry, as big as the navigation pane's.
const ENTRY_GLYPH: i32 = 16;
/// The class of the entry of the category shown.
const CURRENT_CLASS: &str = "current";
/// The class of the search box while the hint points at it.
const HINTED_CLASS: &str = "hinted";
/// The close button's glyph.
const CLOSE_GLYPH: i32 = 12;

/// Whether `key` starts a search typed in the column: what types text
/// anywhere in the window ([`super::input::is_text_key`]), a letter, a
/// digit or a sign, and a dead key or Compose, which the input method of
/// the search box combines with the keys after it. Not Space, which
/// presses the category the keyboard is on; Enter, Escape and the keys
/// that move type nothing.
fn starts_a_search(key: gdk::Key) -> bool {
    let is_space = key.to_unicode().is_some_and(char::is_whitespace);
    super::input::is_text_key(key) && !is_space
}

/// The views the column lists, top to bottom: the categories.
fn listed_views() -> Vec<SettingsView> {
    SettingsView::all()
        .filter(|view| matches!(view, SettingsView::Category(_)))
        .collect()
}

/// The column's entry for `view`, laid out as a row of the navigation
/// pane is.
fn entry_row(view: SettingsView) -> gtk::ListBoxRow {
    let title = ox_core::i18n::gettext(view.title());
    let glyph = icons::image(view.icon(), ENTRY_GLYPH);
    glyph.add_css_class("side-glyph");
    glyph.add_css_class(view.category().css_class());
    let name = gtk::Label::builder()
        .label(&title)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["name"])
        .build();
    let content = gtk::Box::builder().css_classes(["side-entry"]).build();
    content.append(&glyph);
    content.append(&name);
    let row = gtk::ListBoxRow::builder().child(&content).build();
    row.update_property(&[gtk::accessible::Property::Label(&title)]);
    row
}

impl BrowserWindow {
    /// Fills the Settings column and the hint, and connects them.
    pub(super) fn install_settings_column(&self) {
        let imp = self.imp();
        let list = &imp.settings_list;
        list.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
            "Settings categories",
        ))]);
        for view in listed_views() {
            list.append(&entry_row(view));
        }
        list.connect_row_activated(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, row| {
                let at = usize::try_from(row.index()).ok();
                if let Some(view) = at.and_then(|at| listed_views().get(at).copied()) {
                    window.navigate_or_report(&view.uri());
                }
            }
        ));
        self.take_the_columns_keys();
        // The navigation pane shown or hidden is a folder's matter; the
        // slot is fitted again for the tab in front.
        self.sidebar().connect_visible_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.fit_side_slot()
        ));
        self.build_search_hint();
    }

    /// The keys the column takes before its list does. Tab: the column
    /// is one Tab stop (GTK's list box takes Tab as Down, so every
    /// category would be a stop of its own); Tab goes on to the first
    /// control of the page shown and Shift+Tab back to the search box. A
    /// character typed starts a settings search, as typing on the page
    /// does: the keyboard is in the column when Settings opens, which is
    /// outside the page, so the search box's own key capture does not see
    /// it. The arrow keys, Enter and Space stay the list's.
    fn take_the_columns_keys(&self) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |keys, key, _, modifiers| {
                // Caps Lock and Num Lock make no other key: only the
                // shortcut modifiers but Shift do.
                let shift = gdk::ModifierType::SHIFT_MASK;
                let others = (modifiers & gtk::accelerator_get_default_mod_mask()) - shift;
                if !others.is_empty() {
                    return glib::Propagation::Proceed;
                }
                let backward = match key {
                    gdk::Key::ISO_Left_Tab => true,
                    gdk::Key::Tab | gdk::Key::KP_Tab => modifiers.contains(shift),
                    _ if starts_a_search(key) => return window.type_into_settings_search(keys),
                    _ => return glib::Propagation::Proceed,
                };
                if backward {
                    window.search_box().focus();
                } else {
                    window.settings_page().child_focus(gtk::DirectionType::TabForward);
                }
                glib::Propagation::Stop
            }
        ));
        self.imp().settings_list.add_controller(keys);
    }

    /// Hands the key `keys` is taking to the search box, which searches
    /// the settings for it. The search box takes the keyboard first, with
    /// the cursor after what it holds, and gets the key then: moving the
    /// keyboard or the cursor afterwards would end what a dead key or
    /// Compose has begun, and the keys after this one go there anyway.
    fn type_into_settings_search(&self, keys: &gtk::EventControllerKey) -> glib::Propagation {
        let entry = self.search_box().entry();
        let Some(text) = entry.delegate().and_downcast::<gtk::Text>() else {
            return glib::Propagation::Proceed;
        };
        if !entry.is_sensitive() || !text.grab_focus_without_selecting() {
            return glib::Propagation::Proceed;
        }
        entry.set_position(-1);
        keys.forward(&text);
        glib::Propagation::Stop
    }

    /// Shows, in the navigation pane's slot, what the tab in front calls
    /// for: the column of categories at Settings, always, and for a
    /// folder the navigation pane unless it is hidden.
    pub(super) fn fit_side_slot(&self) {
        let imp = self.imp();
        let view = self.current_uri().and_then(|uri| SettingsView::from_uri(&uri));
        let shown = view.is_some() || self.sidebar().get_visible();
        if view.is_some() {
            imp.side_slot.set_visible_child(&*imp.settings_column);
        } else {
            imp.side_slot.set_visible_child(self.sidebar());
        }
        imp.side_slot.set_visible(shown);
        self.sidebar_resizer().set_visible(shown);
        let current = view.map(SettingsView::category);
        for (row, listed) in crate::window::children(&*imp.settings_list).zip(listed_views()) {
            let is_current = current == Some(listed.category());
            if is_current {
                row.add_css_class(CURRENT_CLASS);
            } else {
                row.remove_css_class(CURRENT_CLASS);
            }
            // The mark is a color only: a screen reader hears the
            // category shown as the selected one of the list.
            row.update_state(&[gtk::accessible::State::Selected(Some(is_current))]);
        }
    }

    /// Whether the Settings column shows.
    pub(super) fn shows_settings_column(&self) -> bool {
        let imp = self.imp();
        // The slot's own flag: the window may not be on screen yet.
        imp.side_slot.get_visible()
            && imp.side_slot.visible_child().as_ref() == Some(imp.settings_column.upcast_ref())
    }

    /// The column, as a region F6 visits.
    pub(super) fn settings_column_widget(&self) -> gtk::Widget {
        self.imp().settings_column.clone().upcast()
    }

    /// Gives the column the keyboard: the entry of the category shown.
    pub(super) fn focus_settings_column(&self) -> bool {
        let list = &self.imp().settings_list;
        let current = crate::window::children(&**list).find(|row| row.has_css_class(CURRENT_CLASS));
        match current {
            Some(row) => row.grab_focus(),
            None => list.child_focus(gtk::DirectionType::TabForward),
        }
    }

    /// The column's entries, for tests.
    #[cfg(test)]
    pub(crate) fn settings_column_rows(&self) -> Vec<gtk::ListBoxRow> {
        crate::window::children(&*self.imp().settings_list)
            .filter_map(|row| row.downcast::<gtk::ListBoxRow>().ok())
            .collect()
    }

    /// Builds the hint: its text and a close button, hidden until due.
    fn build_search_hint(&self) {
        let hint = &self.imp().search_hint;
        let text = ox_core::i18n::gettext("Search has moved here.");
        let label = gtk::Label::builder().label(&text).xalign(0.0).build();
        let close = gtk::Button::builder()
            .child(&icons::image(Icon::Dismiss16, CLOSE_GLYPH))
            .valign(gtk::Align::Center)
            .css_classes(["search-hint-close"])
            .build();
        close.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext("Close"))]);
        // A teaching tip, as Windows 11 shows them: the bubble, and on its
        // top edge a pointer at the search box's magnifier.
        let bubble = gtk::Box::builder()
            .spacing(10)
            .css_classes(["search-hint"])
            .build();
        bubble.append(&label);
        bubble.append(&close);
        let beak = gtk::Box::builder()
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .css_classes(["search-tip-beak"])
            .build();
        let tip = gtk::Overlay::builder().child(&bubble).build();
        tip.add_overlay(&beak);
        hint.append(&tip);
        hint.update_property(&[gtk::accessible::Property::Label(&text)]);
        close.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.dismiss_search_hint()
        ));
        // Escape closes it wherever the keyboard is, before anything else
        // takes the key.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                let shortcut = gtk::accelerator_get_default_mod_mask();
                if key != gdk::Key::Escape || modifiers.intersects(shortcut) || !window.shows_search_hint() {
                    return glib::Propagation::Proceed;
                }
                window.dismiss_search_hint();
                glib::Propagation::Stop
            }
        ));
        self.add_controller(keys);
        // Using the search box, by a click, Ctrl+F or typing, is seeing it.
        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.dismiss_search_hint()
        ));
        self.search_box().add_controller(focus);
    }

    /// Shows the hint as Settings opens, while this profile has yet to
    /// see it.
    pub(super) fn offer_search_hint(&self) {
        if self.context().search_hint_due() && !self.is_picking() {
            self.imp().search_hint.set_visible(true);
            // The search box looks as it does with the keyboard in it,
            // so the eye lands on it; the keyboard stays where it is.
            self.search_box().add_css_class(HINTED_CLASS);
        }
    }

    /// Whether the hint shows.
    pub(super) fn shows_search_hint(&self) -> bool {
        self.imp().search_hint.is_visible()
    }

    /// Puts the hint away for good, when it shows.
    pub(super) fn dismiss_search_hint(&self) {
        if !self.shows_search_hint() {
            return;
        }
        self.imp().search_hint.set_visible(false);
        self.search_box().remove_css_class(HINTED_CLASS);
        self.context().dismiss_search_hint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is typed in the column starts a settings search: a letter, a
    /// digit, a sign, and also a dead key and Compose, which the input
    /// method combines with the keys after them (Compose, ', e is é).
    /// Space presses a category, and the keys that move or confirm type
    /// nothing.
    ///
    /// parity: SET-004, SET-019
    #[test]
    fn a_dead_key_or_compose_in_the_column_starts_a_search_too() {
        use gdk::Key;

        for typed in [
            Key::a,
            Key::Z,
            Key::_7,
            Key::plus,
            Key::eacute,
            Key::dead_acute,
            Key::dead_diaeresis,
            Key::Multi_key,
        ] {
            assert!(starts_a_search(typed), "{:?}", typed.name());
        }
        for other in [
            Key::space,
            Key::Return,
            Key::Escape,
            Key::Down,
            Key::Tab,
            Key::BackSpace,
            Key::Shift_L,
        ] {
            assert!(!starts_a_search(other), "{:?}", other.name());
        }
    }
}
