// SPDX-License-Identifier: AGPL-3.0-only
//! Colour tags in the window ([`ox_core::tags`]): the item menu's Tags,
//! which tags the selected items or takes a colour off, the navigation
//! pane's Tags, which searches the home folder for one colour, and
//! following Settings' "Colour tags".
//!
//! Windows 11 File Explorer has no colour tags, so all of this is the
//! setting `colourTags`, which Pure Windows mode turns off: then no menu,
//! row, dot, column or search option shows a tag, and no attribute is
//! read.

use std::collections::BTreeSet;
use std::path::PathBuf;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::entry::Entry;
use ox_core::ops::FinalChange;
use ox_core::tags::{self, ColourTags, TagColour, TagError};

use super::actions::text_action;
use super::window_action::WindowAction;
use super::BrowserWindow;
use crate::folder_view::item::FileItem;

/// The local file an item stands for, when it can carry colour tags: a
/// real item on this computer, not a Recent row or a previous version.
fn taggable_path(entry: &Entry) -> Option<PathBuf> {
    if entry.is_virtual || !entry.can_operate {
        return None;
    }
    tags::local_path(&entry.uri)
}

/// The colours every one of `items` carries, as the item menu's Tags
/// checks them; `None` when one of them cannot carry tags.
pub(super) fn shared_colours<'a>(items: impl IntoIterator<Item = &'a Entry>) -> Option<ColourTags> {
    let mut shared: Option<ColourTags> = None;
    for entry in items {
        taggable_path(entry)?;
        let colours = entry.meta.colour_tags.unwrap_or_default();
        shared = Some(TagColour::ALL.into_iter().fold(ColourTags::NONE, |all, colour| {
            let in_both = colours.contains(colour) && shared.is_none_or(|before| before.contains(colour));
            all.with(colour, in_both)
        }));
    }
    shared
}

impl BrowserWindow {
    /// Adds the actions of the item menu's and the navigation pane's Tags.
    pub(super) fn install_colour_tag_actions(&self) {
        self.add_action_entries([
            text_action(WindowAction::ToggleColourTag, BrowserWindow::toggle_colour_tag),
            text_action(WindowAction::SearchColourTag, BrowserWindow::search_colour_tag),
        ]);
    }

    /// Follows Settings' "Colour tags": turned on or off, every tab lists
    /// its folder again, so its items gain or lose their tags, and the
    /// views draw their names again.
    pub(super) fn follow_colour_tags(&self, on: bool) {
        tags::set_enabled(on);
        let before = self.imp().colour_tags_shown.replace(Some(on));
        if before.is_none_or(|before| before == on) {
            return;
        }
        crate::icons::file_icons::count_new_generation();
        // The Tags column comes or goes.
        for pane in self.folder_panes() {
            pane.details().show_listed_columns();
        }
        // Search options' Tag comes or goes.
        self.rebuild_search_options_menu(self.context().settings_data().preferences.search_options_in_box);
        let tabs: Vec<_> = self.imp().session.borrow().panes().map(|tab| tab.id).collect();
        for id in tabs {
            self.load_tab(id, super::loading::LoadMode::Reload);
        }
        // `tag:` is read again: a colour while colour tags are on, a word
        // otherwise; a Tag chosen in Search options goes with them.
        if self.is_searching() {
            self.imp().search.borrow_mut().read_query_again();
            self.run_search();
        }
    }

    /// Whether the item menu offers Tags for `entry`: colour tags are on,
    /// and it and every other selected item are on this computer. Returns
    /// the colours they all carry.
    pub(super) fn colour_tags_for_menu(&self, entry: &Entry) -> Option<ColourTags> {
        if !self.context().settings_data().preferences.colour_tags {
            return None;
        }
        let selected = self.folder_pane().model().selected_items();
        let in_selection = selected.iter().any(|item| item.entry().uri == entry.uri);
        if in_selection {
            shared_colours(selected.iter().map(FileItem::entry))
        } else {
            shared_colours([entry])
        }
    }

    /// Tags ▸ `key`: adds the colour to every selected item, or takes it
    /// off when each one has it, off the main thread; a drive that keeps
    /// no tags says so in a toast, and the folder is listed again.
    pub(super) fn toggle_colour_tag(&self, key: &str) {
        let Some(colour) = TagColour::from_name(key) else {
            return;
        };
        let selected = self.folder_pane().model().selected_items();
        let entries: Vec<&Entry> = selected.iter().map(FileItem::entry).collect();
        let Some(shared) = shared_colours(entries.iter().copied()) else {
            self.show_message(&ox_core::i18n::gettext(
                "This drive does not support colour tags.",
            ));
            return;
        };
        let on = !shared.contains(colour);
        let paths: Vec<PathBuf> = entries.iter().filter_map(|entry| taggable_path(entry)).collect();
        let folders: BTreeSet<String> = entries
            .iter()
            .filter_map(|entry| gtk::gio::File::for_uri(&entry.uri).parent())
            .map(|parent| parent.uri().to_string())
            .collect();
        drop(selected);
        let window = self.downgrade();
        let context = self.context().clone();
        glib::spawn_future_local(async move {
            // Every item is tried, whatever an earlier one answered; a
            // drive without tags is what the toast says first.
            let written = gtk::gio::spawn_blocking(move || {
                let (mut errors, mut has_changed) = (Vec::new(), false);
                for path in &paths {
                    match tags::change_colour(path, colour, on) {
                        Ok(has_written) => has_changed |= has_written,
                        Err(error) => errors.push(error),
                    }
                }
                let first = errors
                    .iter()
                    .find(|error| **error == TagError::Unsupported)
                    .or(errors.first())
                    .cloned();
                (first, has_changed)
            })
            .await;
            let (written, has_changed) =
                written.unwrap_or_else(|_| (Some(TagError::Failed(String::new())), false));
            if has_changed {
                context.record_final(FinalChange::Properties);
            }
            let Some(window) = window.upgrade() else {
                return;
            };
            match written {
                None => {}
                Some(TagError::Unsupported) => {
                    window.show_message(&ox_core::i18n::gettext(
                        "This drive does not support colour tags.",
                    ));
                }
                Some(TagError::Failed(reason)) => {
                    let message = ox_core::i18n::format_message(
                        "The colour tag could not be changed. {reason}",
                        &[("reason", reason.as_str())],
                    );
                    window.show_message(message.trim_end());
                }
            }
            if window.is_searching() {
                window.refresh();
            } else {
                for folder in &folders {
                    window.reload_tabs_showing(folder);
                }
            }
        });
    }

    /// The navigation pane's Tags ▸ `key`: searches the home folder and
    /// its subfolders for the items tagged with the colour, as typing
    /// `tag:<colour>` there does.
    fn search_colour_tag(&self, key: &str) {
        let Some(colour) = TagColour::from_name(key) else {
            return;
        };
        let home = self.imp().locations.borrow().home_uri();
        if let Err(error) = self.navigate(&home) {
            self.show_message(&error.to_string());
            return;
        }
        let query = format!("tag:{}", colour.key());
        // After the navigation has ended the search of the folder left.
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || window.search_box().set_query(&query)
        ));
    }
}
