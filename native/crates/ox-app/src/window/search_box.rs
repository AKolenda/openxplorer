// SPDX-License-Identifier: AGPL-3.0-only
//! The search box at the right of the navigation row.
//!
//! Ports `.search-wrap` in `v2.0.0:desktop/ui/index.html` and `style.css`: a
//! bordered field reading `Search <folder>` with a thin magnifier at its
//! right end, as in Windows 11. A `GtkSearchEntry` does the typing, so its
//! delayed `search-changed`, Escape handling and clear button stay; only
//! its own magnifier, which GTK always draws first, is hidden in favour of
//! the trailing one, and its clear button shows the bundled close glyph
//! instead of the desktop theme's `edit-clear-symbolic`. While Settings
//! is shown the box searches the settings ([`SearchBox::search_settings`]).
//!
//! [`SearchBox`] is a `GtkBox` subclass laid out by the template
//! `resources/ui/search-box.ui`. The window hears every edit through
//! [`SearchBox::connect_query_edited`], the text once typing pauses
//! through [`SearchBox::connect_query_changed`], and the keys that leave
//! the box for the results through [`SearchBox::connect_view_requested`],
//! never through the entry itself.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use crate::icons::{self, Icon};

/// The trailing magnifier's glyph.
const MAGNIFIER_GLYPH: i32 = 15;
/// The glyphs GTK puts inside an entry, the clear button and the leading
/// magnifier: 16 pixels, GTK's own size for an entry's icons (the initial
/// `-gtk-icon-size`), so the field keeps its layout.
const ENTRY_GLYPH: i32 = 16;

mod imp {
    use gtk::glib;
    use gtk::subclass::prelude::*;

    /// Private state of [`super::SearchBox`]: the template's widgets.
    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(file = "../../resources/ui/search-box.ui")]
    pub(crate) struct SearchBox {
        /// The field the user types in.
        #[template_child]
        pub(super) entry: TemplateChild<gtk::SearchEntry>,
        /// The magnifier at the right end.
        #[template_child]
        pub(super) magnifier: TemplateChild<gtk::Image>,
        /// What a screen reader calls the field: what it shows.
        pub(super) accessible_name: std::cell::RefCell<String>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SearchBox {
        const NAME: &'static str = "OxSearchBox";
        type Type = super::SearchBox;
        type ParentType = gtk::Box;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(search_box: &glib::subclass::InitializingObject<Self>) {
            search_box.init_template();
        }
    }

    impl ObjectImpl for SearchBox {
        fn constructed(&self) {
            self.parent_constructed();
            crate::i18n::translate_template(&*self.obj(), "search-box.ui");
            self.obj().finish_template();
        }
    }

    impl WidgetImpl for SearchBox {}
    impl BoxImpl for SearchBox {}
}

glib::wrapper! {
    /// The bordered search box in the navigation row.
    pub(crate) struct SearchBox(ObjectSubclass<imp::SearchBox>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl SearchBox {
    /// Swaps the entry's leading magnifier for the trailing one, and its
    /// clear icon for the bundled one.
    fn finish_template(&self) {
        let imp = self.imp();
        hide_leading_magnifier(&imp.entry);
        show_bundled_clear_icon(&imp.entry);
        icons::set_icon(&imp.magnifier, Icon::Search, MAGNIFIER_GLYPH);
    }

    /// Calls `on_view_requested` with the key that leaves the box for the
    /// results, as Dolphin's filter bar does (SRCH-006): Enter, Escape in
    /// an empty box, or Down, Up, Page Down or Page Up, which the window
    /// then applies in the view ([`ViewKey`]). Escape in a box with text
    /// empties it first, as a web search field does (SRCH-001); GTK's
    /// search entry only reports the key.
    pub(super) fn connect_view_requested(&self, on_view_requested: impl Fn(ViewKey) + 'static) {
        let on_view_requested = Rc::new(on_view_requested);
        let entry = &self.imp().entry;
        entry.connect_stop_search(glib::clone!(
            #[strong]
            on_view_requested,
            move |entry| {
                if entry.text().is_empty() {
                    on_view_requested(ViewKey::Leave);
                } else {
                    entry.set_text("");
                }
            }
        ));
        entry.connect_activate(glib::clone!(
            #[strong]
            on_view_requested,
            move |_| on_view_requested(ViewKey::Leave)
        ));
        // While an input method composes text, its arrow keys choose among
        // the candidates, so they stay in the box.
        let is_composing = Rc::new(Cell::new(false));
        if let Some(text) = entry.delegate().and_downcast::<gtk::Text>() {
            text.connect_preedit_changed(glib::clone!(
                #[strong]
                is_composing,
                move |_, preedit| is_composing.set(!preedit.is_empty())
            ));
        }
        let keys = gtk::EventControllerKey::new();
        // Before the text field, which would keep Up and Down.
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let view_key = ViewKey::of(key, modifiers).filter(|_| !is_composing.get());
            match view_key {
                Some(view_key) => {
                    on_view_requested(view_key);
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        });
        entry.add_controller(keys);
    }

    /// Calls `on_query_changed` with the text once typing pauses, and at
    /// once when the text is cleared.
    pub(super) fn connect_query_changed(&self, on_query_changed: impl Fn(&str) + 'static) {
        self.imp()
            .entry
            .connect_search_changed(move |entry| on_query_changed(entry.text().as_str()));
    }

    /// Calls `on_query_edited` with the text at every change, before the
    /// typing pause (the `input` event of `queueSearch`).
    pub(super) fn connect_query_edited(&self, on_query_edited: impl Fn(&str) + 'static) {
        self.imp()
            .entry
            .connect_changed(move |entry| on_query_edited(entry.text().as_str()));
    }

    /// Moves keyboard focus into the box and selects its text (Ctrl+F,
    /// `focus()` and `select()` in app.js).
    pub(super) fn focus(&self) {
        let entry = &self.imp().entry;
        entry.grab_focus();
        entry.select_region(0, -1);
    }

    /// Moves keyboard focus into the box and adds `text` at the end of
    /// what it holds, as text typed in the file list goes there with
    /// Folder Options' "Automatically type into the Search Box".
    pub(super) fn type_text(&self, text: &str) {
        let entry = &self.imp().entry;
        entry.grab_focus();
        entry.set_position(-1);
        let mut end = entry.position();
        entry.insert_text(text, &mut end);
        entry.set_position(end);
    }

    /// Names the folder the box searches: "Search Documents", which a
    /// screen reader reads as the field's name too.
    pub(super) fn set_folder_title(&self, title: &str) {
        let placeholder = ox_core::i18n::format_message("Search {title}", &[("title", title)]);
        let imp = self.imp();
        imp.entry.set_placeholder_text(Some(&placeholder));
        imp.entry
            .update_property(&[gtk::accessible::Property::Label(&placeholder)]);
        imp.accessible_name.replace(placeholder);
    }

    /// What a screen reader calls the field, for tests.
    #[cfg(test)]
    pub(super) fn accessible_name(&self) -> String {
        self.imp().accessible_name.borrow().clone()
    }

    /// Enables the box in folders and disables it on landing pages.
    pub(super) fn set_enabled(&self, enabled: bool) {
        self.set_sensitive(enabled);
    }

    /// Empties the box, which ends the filter.
    pub(super) fn clear(&self) {
        self.imp().entry.set_text("");
    }

    /// Types `text` into the box, as the snapshot hook asks.
    pub(super) fn set_query(&self, text: &str) {
        self.imp().entry.set_text(text);
    }

    /// The clear button's image and the magnifier, for tests.
    #[cfg(test)]
    pub(super) fn clear_and_magnifier(&self) -> (gtk::Widget, gtk::Widget) {
        let imp = self.imp();
        let clear = imp.entry.last_child().expect("the entry's clear icon");
        (clear, imp.magnifier.get().upcast())
    }

    /// Names the box for screen readers by what it searches: on Settings
    /// its placeholder, "Search Settings", which names Settings as it
    /// names a folder ([`Self::set_folder_title`]); in a folder, file
    /// names and paths.
    pub(super) fn search_settings(&self, settings: bool) {
        let entry = &self.imp().entry;
        let placeholder = entry.placeholder_text().filter(|_| settings);
        let label = placeholder.map_or_else(
            || ox_core::i18n::gettext("Search filenames and paths"),
            |placeholder| placeholder.to_string(),
        );
        entry.update_property(&[gtk::accessible::Property::Label(&label)]);
    }

    /// The field the user types in: the settings search is typed here
    /// too, while Settings is shown.
    pub(super) fn entry(&self) -> gtk::SearchEntry {
        self.imp().entry.get()
    }
}

/// A key that leaves the search box for the results (SRCH-006).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ViewKey {
    /// Enter, or Escape in an empty box: focus moves to the results.
    Leave,
    /// Down, Up, Page Down or Page Up: focus moves to the results and the
    /// key moves in them, from their first item.
    Move,
}

impl ViewKey {
    /// The view key `key` pressed with `modifiers` is, if any.
    fn of(key: gdk::Key, modifiers: gdk::ModifierType) -> Option<Self> {
        let held = gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::SHIFT_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK
            | gdk::ModifierType::META_MASK;
        let is_plain = (modifiers & held).is_empty();
        let moves = [
            gdk::Key::Down,
            gdk::Key::KP_Down,
            gdk::Key::Up,
            gdk::Key::KP_Up,
            gdk::Key::Page_Down,
            gdk::Key::KP_Page_Down,
            gdk::Key::Page_Up,
            gdk::Key::KP_Page_Up,
        ];
        (is_plain && moves.contains(&key)).then_some(ViewKey::Move)
    }
}

/// Hides the magnifier `GtkSearchEntry` puts before the text; it is the
/// entry's first child image in GTK 4.
fn hide_leading_magnifier(entry: &gtk::SearchEntry) {
    let leading = entry.first_child().and_downcast::<gtk::Image>();
    if let Some(image) = leading {
        image.set_visible(false);
    }
}

/// Shows the bundled close glyph in the button that empties the entry: its
/// last child image in GTK 4, which GTK names once and then only shows
/// while there is text.
fn show_bundled_clear_icon(entry: &gtk::SearchEntry) {
    let clear = entry.last_child().and_downcast::<gtk::Image>();
    if let Some(image) = clear {
        icons::set_icon(&image, Icon::Dismiss16, ENTRY_GLYPH);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: SRCH-006
    #[test]
    fn the_arrow_and_page_keys_move_into_the_results() {
        let plain = gdk::ModifierType::empty();
        for key in [
            gdk::Key::Down,
            gdk::Key::Up,
            gdk::Key::Page_Down,
            gdk::Key::KP_Page_Up,
        ] {
            assert_eq!(ViewKey::of(key, plain), Some(ViewKey::Move), "{key:?}");
        }
        assert_eq!(ViewKey::of(gdk::Key::Left, plain), None);
        assert_eq!(ViewKey::of(gdk::Key::Down, gdk::ModifierType::SHIFT_MASK), None);
    }
}
