// SPDX-License-Identifier: AGPL-3.0-only
//! The file organizer's suggestion bar: "3 files match your organizer
//! rules", with Review & Run… and Dismiss, under the command bar.
//!
//! Windows 11 has no organizer; the bar is the owner's, and the plan's
//! replacement for moving files in the background, which the app never
//! does. It shows only when the user asked for it: a rule for the folder
//! shown has "Suggest when opening folder" on (off by default), Settings'
//! "File organizer rules" is on (Pure Windows mode turns it off) and the
//! folder is local. The files are counted on a worker thread as the folder
//! opens, leaving out unfinished downloads and files changed in the last
//! ten seconds, as the organizer's preview does. Review & Run… opens the
//! preview, where nothing moves until Run organizer; Dismiss hides the bar
//! for that folder until the window closes.

use std::cell::RefCell;
use std::collections::HashSet;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::ops::organizer::{count_suggested, suggests_in};
use ox_core::transfer::Cancellation;

use super::window_action::WindowAction;
use super::BrowserWindow;
use crate::icons::Icon;

/// The parts of the bar.
#[derive(Debug)]
pub(super) struct OrganizerBar {
    /// The whole bar.
    pub(super) bar: gtk::Box,
    /// What it says.
    pub(super) text: gtk::Label,
    /// The folders Dismiss hid it for, by URI.
    dismissed: RefCell<HashSet<String>>,
    /// The count running for the folder shown, which a newer one cancels.
    counting: RefCell<Option<Cancellation>>,
}

/// The bar, hidden: its glyph and text, then Review & Run… and Dismiss.
fn organizer_bar() -> OrganizerBar {
    let glyph = crate::icons::image(Icon::ArrowSwap, 16);
    glyph.set_valign(gtk::Align::Center);
    let text = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .hexpand(true)
        .css_classes(["organizer-bar-text"])
        .build();
    let review = gtk::Button::builder()
        .label(ox_core::i18n::gettext("Review & Run…"))
        .action_name(WindowAction::ReviewOrganizerSuggestion.detailed_name())
        .valign(gtk::Align::Center)
        .css_classes(["organizer-bar-review"])
        .build();
    let dismiss = gtk::Button::builder()
        .label(ox_core::i18n::gettext("Dismiss"))
        .action_name(WindowAction::DismissOrganizerSuggestion.detailed_name())
        .valign(gtk::Align::Center)
        .css_classes(["organizer-bar-dismiss"])
        .build();
    let bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .visible(false)
        .css_classes(["organizer-bar"])
        .build();
    bar.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
        "Organizer suggestion",
    ))]);
    bar.append(&glyph);
    bar.append(&text);
    bar.append(&review);
    bar.append(&dismiss);
    OrganizerBar {
        bar,
        text,
        dismissed: RefCell::default(),
        counting: RefCell::default(),
    }
}

impl BrowserWindow {
    /// The organizer's suggestion bar.
    pub(super) fn organizer_bar(&self) -> &OrganizerBar {
        self.imp()
            .organizer_bar
            .get()
            .expect("BrowserWindow::new installs the organizer bar")
    }

    /// Puts the bar above the folder panes, and the search strip.
    pub(super) fn install_organizer_bar(&self) {
        let parts = organizer_bar();
        if let Some(column) = self.search_strip().parent().and_downcast::<gtk::Box>() {
            column.prepend(&parts.bar);
        }
        self.imp().organizer_bar.set(parts).expect("installed once");
    }

    /// Whether the file organizer works in the folder shown: Settings
    /// offers it and the app's own commands, and a local folder is shown,
    /// not a page, the inside of an archive or a search.
    pub(super) fn organizes_shown_folder(&self) -> bool {
        let preferences = &self.context().settings_data().preferences;
        if !preferences.file_organizer || !preferences.own_menu_commands {
            return false;
        }
        if self.picker_title().is_some() || self.is_searching() {
            return false;
        }
        self.current_uri().is_some_and(|uri| {
            uri.starts_with("file:///")
                && crate::locations::Page::from_uri(&uri).is_none()
                && !ox_core::location::is_archive_location(&uri)
        })
    }

    /// Hides the bar, then counts again for the folder shown whether the
    /// rules that ask to be suggested there match any file, and shows the
    /// bar with the count when they do.
    pub(super) fn show_organizer_suggestion(&self) {
        let parts = self.organizer_bar();
        parts.bar.set_visible(false);
        if let Some(earlier) = parts.counting.take() {
            earlier.cancel();
        }
        if !self.organizes_shown_folder() {
            return;
        }
        let Some(folder) = self.current_uri() else {
            return;
        };
        if parts.dismissed.borrow().contains(&folder) {
            return;
        }
        let rules = self.context().organizer_rules();
        if !suggests_in(&rules, &folder) {
            return;
        }
        let cancel = Cancellation::new();
        parts.counting.replace(Some(cancel.clone()));
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            let count = count_suggested(&folder, rules, &cancel).await;
            let Some(window) = window.upgrade() else {
                return;
            };
            if cancel.is_cancelled() || window.current_uri().as_deref() != Some(folder.as_str()) {
                return;
            }
            window.organizer_bar().counting.take();
            if let Ok(count @ 1..) = count {
                window.show_organizer_count(count);
            }
        });
    }

    /// Follows a change of the settings: the bar goes when the organizer
    /// no longer works here, as Pure Windows mode turns it off, and is
    /// counted again when it may show and is not shown yet.
    pub(super) fn follow_organizer_preference(&self) {
        let parts = self.organizer_bar();
        if !self.organizes_shown_folder() {
            parts.bar.set_visible(false);
            if let Some(earlier) = parts.counting.take() {
                earlier.cancel();
            }
            return;
        }
        let counting = parts.counting.borrow().is_some();
        if !parts.bar.is_visible() && !counting {
            self.show_organizer_suggestion();
        }
    }

    /// Shows the bar saying `count` files match.
    fn show_organizer_count(&self, count: usize) {
        let parts = self.organizer_bar();
        let text = ox_core::i18n::ngettext(
            "{count} file matches your organizer rules",
            "{count} files match your organizer rules",
            u64::try_from(count).unwrap_or(u64::MAX),
        )
        .replace("{count}", &count.to_string());
        parts.text.set_text(&text);
        parts.bar.set_visible(true);
    }

    /// Hides the bar for the folder shown until the window closes.
    pub(super) fn dismiss_organizer_suggestion(&self) {
        let parts = self.organizer_bar();
        if let Some(folder) = self.current_uri() {
            parts.dismissed.borrow_mut().insert(folder);
        }
        if let Some(earlier) = parts.counting.take() {
            earlier.cancel();
        }
        parts.bar.set_visible(false);
    }
}
