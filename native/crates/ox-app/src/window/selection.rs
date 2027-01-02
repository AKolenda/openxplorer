// SPDX-License-Identifier: AGPL-3.0-only
//! Following the selection: each tab remembers its own, and the status
//! bar, the details pane and the commands that act on one item follow it.
//!
//! Ports `updateStatus`, `renderDetails` and the selection bookkeeping of
//! `v2.0.0:desktop/ui/app.js` (each tab's `selected` set). When the window swaps,
//! reloads or clears the folder model, GTK reports selection changes the
//! user did not make; [`BrowserWindow::change_model`] keeps those from
//! overwriting the tab's saved selection.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::location::is_smb_location;

use crate::folder_view::item::FileItem;
use crate::folder_view::shown_name::{shown_name, shows_whole};
use crate::locations::Page;

use super::details_pane::{self, PaneFacts, PreviewRules};
use super::folder_pane::FolderPane;
use super::landing;
use super::status_bar::StatusSubject;
use super::window_action::WindowAction;
use super::BrowserWindow;
use crate::folder_view::model::SelectionSummary;

/// The position to select once the items at `selected` (ascending) are
/// removed from `count` shown items: the first one after the last removed
/// item, or the one before when nothing follows (SEL-017).
fn position_after_removal(count: u32, selected: &[u32]) -> Option<u32> {
    let last = *selected.last()?;
    let kept = |position: &u32| selected.binary_search(position).is_err();
    (last + 1..count)
        .find(kept)
        .or_else(|| (0..last).rev().find(kept))
}

impl BrowserWindow {
    /// Selects only the item called `name` in the active tab, as the
    /// snapshot hook's scene asks; `false` when no such item is listed.
    pub(crate) fn select_named(&self, name: &str) -> bool {
        let landing = self.folder_pane().landing();
        if super::home_page::select_named(landing, name) || landing::select_named(landing, name) {
            return true;
        }
        let model = self.folder_pane().model();
        let position =
            (0..model.n_items()).find(|position| model.name_at(*position).as_deref() == Some(name));
        position
            .inspect(|position| model.select_only(*position))
            .is_some()
    }

    /// The item to select after the selection is moved to the Trash or
    /// deleted, so that Delete can be pressed again; `None` when nothing
    /// would be left.
    pub(super) fn uri_after_selection(&self) -> Option<String> {
        let model = self.folder_pane().model();
        let position = position_after_removal(model.n_items(), &model.selected_positions())?;
        model.item(position).map(|item| item.entry().uri.clone())
    }

    /// Updates the status bar and the details pane whenever the selection
    /// or the shown items of the active pane change.
    pub(super) fn follow_selection(&self) {
        for pane in self.folder_panes() {
            self.follow_selection_of(pane);
        }
    }

    /// [`Self::follow_selection`] for one pane.
    pub(super) fn follow_selection_of(&self, pane: &FolderPane) {
        let model = pane.model();
        model.tree().run_changes_with(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            pane,
            move |change| window.change_expanded_contents(&pane, change)
        ));
        model.selection().connect_selection_changed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            pane,
            move |_, _, _| {
                if window.is_active_pane(&pane) {
                    window.selection_changed();
                }
            }
        ));
        model.selection().connect_items_changed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[weak]
            pane,
            move |_, _, _, _| {
                if window.is_active_pane(&pane) && !window.imp().changing_model.get() {
                    window.update_status();
                    window.update_pane_count();
                }
            }
        ));
    }

    fn selection_changed(&self) {
        if self.imp().changing_model.get() {
            return;
        }
        let choices = &self.imp().selection_choices;
        choices.set(choices.get().wrapping_add(1));
        // The user chose: a tab's results found again keep that choice.
        self.forget_results_view();
        if let Some(tab) = self.imp().session.borrow_mut().active_mut() {
            if std::mem::take(&mut tab.yields_to_new_selection) {
                tab.reveals_selection = false;
                tab.renames_selection = false;
            }
        }
        self.save_selection();
        self.update_selection_state();
        self.preload_selected_folder();
    }

    /// Refreshes derived UI once the complete model change is visible.
    fn update_selection_state(&self) {
        self.update_status();
        self.update_details_pane();
        let selected = self.folder_pane().model().summary().count;
        self.set_action_enabled(WindowAction::Open, selected >= 1);
        self.set_action_enabled(WindowAction::PinSelected, selected == 1);
        self.update_file_commands();
        self.update_open_location_action(selected);
        self.update_show_target_action();
        self.update_properties_actions();
        self.update_size_actions();
        self.update_archive_actions();
        self.update_share_command();
        self.update_send_to_actions();
        self.picker_selection_changed();
    }

    /// Runs `change`, which swaps, reloads or clears the folder model,
    /// without saving the selection changes it causes as the tab's own.
    pub(super) fn change_model(&self, change: impl FnOnce()) {
        // A change may run inside another, as ending a search does while
        // the window leaves a folder.
        let was_changing = self.imp().changing_model.replace(true);
        change();
        if !was_changing {
            // Reconciliation can emit thousands of intermediate item and
            // selection changes. Recompute totals and commands once. Keep
            // the guard set so a picker does not replace a typed filename
            // with the programmatically restored selection.
            self.update_selection_state();
        }
        self.imp().changing_model.set(was_changing);
    }

    /// Runs `change`, which brings what the folders expanded in `pane` show
    /// up to date, and selects what was selected again: an item that
    /// changed gives way to another one. The view stays where it is.
    fn change_expanded_contents(&self, pane: &FolderPane, change: &dyn Fn() -> bool) {
        let position = pane.scroll_position();
        let selected = {
            let session = self.imp().session.borrow();
            let tab = session.active().filter(|_| self.is_active_pane(pane));
            tab.map(|tab| tab.selected.clone()).unwrap_or_default()
        };
        self.change_model(|| {
            let has_expanded = change();
            if !selected.is_empty() {
                pane.model().select_uris(&selected);
            }
            if has_expanded && pane.is_mapped() {
                pane.restore_scroll_position(position);
            }
        });
    }

    /// Remembers the active tab's selection, for a reload or tab switch.
    /// A selection a Show in folder request asked for is kept until its
    /// listing shows it.
    pub(super) fn save_selection(&self) {
        let selected = self.folder_pane().model().selected_uris();
        if let Some(tab) = self.imp().session.borrow_mut().active_mut() {
            if !tab.reveals_selection {
                tab.selected = selected;
            }
        }
    }

    /// Shows the item count and the selection in the status bar.
    pub(super) fn update_status(&self) {
        // Search results from Home are counted as results (HOME-035).
        let page = self
            .current_uri()
            .as_deref()
            .and_then(Page::drawn_at)
            .filter(|_| !self.shows_search_step());
        let on_page = page.is_some();
        let shown = self.folder_pane().model().n_items();
        let home_items =
            super::home_page::item_count(self.folder_pane().landing()).filter(|_| page == Some(Page::Home));
        // This PC counts its tiles and the selected ones, as Windows 11's
        // status bar counts This PC's drives.
        let this_pc = self.this_pc_tiles().filter(|_| page == Some(Page::ThisPc));
        let home_items = home_items.or(this_pc.as_ref().map(|tiles| tiles.count));
        let subject = if let Some(shown) = home_items {
            // Home counts its tiles and rows, as Windows 11's does.
            StatusSubject::Folder {
                shown,
                loading: false,
            }
        } else if on_page {
            StatusSubject::Page
        } else if let Some(count) = self.search_count(shown) {
            StatusSubject::Search(count)
        } else {
            StatusSubject::Folder {
                shown,
                // Gallery's walk has no end it can know: its count says
                // it is loading from the start (HOME-034).
                loading: self.is_busy() && (self.is_slow() || self.lists_gallery()),
            }
        };
        let selected = match &this_pc {
            Some(tiles) => SelectionSummary {
                count: u32::try_from(tiles.selected.len()).unwrap_or(u32::MAX),
                bytes: 0,
                all_files: false,
            },
            None => self.folder_pane().model().summary(),
        };
        self.status_bar().set_counts(subject, selected);
        self.show_watch_state();
        self.show_git_state();
    }

    /// The items the list shows, as the pane counts them with nothing
    /// selected: a search's results while searching, as the status bar
    /// counts them and Windows' pane does; else the folder's listed items.
    fn shown_item_count(&self) -> u32 {
        if let Some(tiles) = self.this_pc_tiles() {
            return tiles.count;
        }
        // Home counts its tiles and rows, as its status bar does.
        let shows_home = self
            .current_uri()
            .is_some_and(|uri| Page::from_uri(&uri) == Some(Page::Home));
        if let Some(count) = super::home_page::item_count(self.folder_pane().landing())
            .filter(|_| shows_home && !self.shows_search_step())
        {
            return count;
        }
        let model = self.folder_pane().model();
        if let Some(count) = self.search_count(model.n_items()) {
            return count.shown;
        }
        let active = self.imp().session.borrow().active_id();
        let store = active.and_then(|id| self.tab_store(id));
        store.map_or(0, |store| model.listed_count(&store))
    }

    /// Redraws the pane when what it counts changed: only while it is
    /// open and shows the count, with nothing selected or under the
    /// pointer, so a list that changes under a selection costs nothing.
    fn update_pane_count(&self) {
        let pane = self.details_pane();
        let counting =
            pane.is_visible() && pane.hovered().is_none() && self.folder_pane().model().summary().count == 0;
        if counting {
            self.update_details_pane();
        }
    }

    /// Shows the selection's properties, or the folder's, in the details
    /// pane.
    pub(super) fn update_details_pane(&self) {
        // The selection's details come from files: a panic while they are
        // shown is logged and skipped, never an abort (crash_guard).
        crate::crash_guard::guarded("the details pane", || self.update_details_pane_now());
    }

    /// [`Self::update_details_pane`], unguarded.
    fn update_details_pane_now(&self) {
        let pane = self.details_pane();
        let hovered = pane.hovered();
        let selected;
        let selection: &[FileItem] = if let Some(hovered) = &hovered {
            std::slice::from_ref(hovered)
        } else {
            selected = self.folder_pane().model().selected_items();
            &selected
        };
        let Some(folder_uri) = self.current_uri() else {
            return;
        };
        let folder_item_count = self.shown_item_count();
        // Only an SMB folder's picture needs the Network list, and the pane
        // follows every change of the selection.
        let network = if is_smb_location(&folder_uri) {
            self.network_locations()
        } else {
            Vec::new()
        };
        // Only the folder's own picture, with nothing selected, needs the
        // standard folders.
        let known_folders = if selection.is_empty() {
            self.context().known_folders()
        } else {
            Vec::new()
        };
        let locations = self.imp().locations.borrow();
        let mut content = details_pane::pane_content(&PaneFacts {
            selection,
            folder_uri: &folder_uri,
            folder_item_count,
            locations: &locations,
            network: &network,
            known_folders: &known_folders,
            condensed_dates: pane.options().condensed_dates,
            preview_rules: self.preview_rules(&folder_uri, selection),
        });
        // One item is named as the file list names it (VIEW-069).
        if let [item] = selection {
            let entry = item.entry();
            if content.name == entry.name {
                let extensions = self.file_name_extensions();
                shown_name(&entry.name, shows_whole(entry), extensions).clone_into(&mut content.name);
            }
        }
        if let Some(tiles) = self.this_pc_tiles().filter(|_| hovered.is_none()) {
            details_pane::describe_tiles(&mut content, &tiles.selected);
        }
        pane.set_content(&content);
    }

    /// What the Preview pane and the quick preview read besides
    /// `selection` in the folder at `folder_uri`: whether it is on a
    /// network share, a phone or a camera, and whether Settings lets such
    /// items show previews.
    pub(super) fn preview_rules(&self, folder_uri: &str, selection: &[FileItem]) -> PreviewRules {
        PreviewRules {
            // A recent item or a search result is judged by its own
            // location too, as its thumbnail is.
            // Read for one item alone, which is the only one the
            // pane previews: not worked out for 100,000 selected.
            remote: self.is_remote_folder(folder_uri)
                || (selection.len() == 1
                    && selection.iter().any(|item| {
                        let entry = item.entry();
                        self.is_remote_folder(&entry.uri)
                            || entry
                                .meta
                                .recent_target
                                .as_deref()
                                .is_some_and(|target| self.is_remote_folder(target))
                    })),
            remote_previews: self
                .context()
                .settings_data()
                .preferences
                .view_options
                .remote_previews,
        }
    }

    /// This PC's tiles, while the active tab shows This PC.
    fn this_pc_tiles(&self) -> Option<landing::ThisPcTiles> {
        let page = self.current_uri().as_deref().and_then(Page::from_uri);
        if page != Some(Page::ThisPc) || self.shows_search_step() {
            return None;
        }
        landing::this_pc_tiles(self.folder_pane().landing())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reload changes every file's metadata in place, keeping the
    /// selection, and an explicit selection afterwards still saves at once.
    #[gtk::test]
    fn a_large_metadata_reload_keeps_the_selection() {
        use crate::folder_view::{item::FileItem, reconcile};
        use crate::test_support::harness::{Fixture, TestWindow};

        // More files than the 200 rows a GTK list view keeps widgets for.
        let fixture = Fixture::with_files(256);
        let test = TestWindow::open(&fixture.uri());
        let model = test.window.folder_model();
        model.select_only(0);
        let selected = model.selected_uris();
        let active = test.window.imp().session.borrow().active_id().unwrap();
        let store = test.window.tab_store(active).unwrap();
        let entries: Vec<_> = store
            .iter::<FileItem>()
            .map(|item| {
                let mut entry = item.unwrap().entry().clone();
                entry.size = Some(entry.size.unwrap_or_default() + 1);
                entry
            })
            .collect();

        test.window.change_model(|| {
            reconcile::update_in_place(&store, entries);
            test.window.change_model(|| model.select_uris(&selected));
        });

        assert_eq!(model.selected_uris(), selected);
        model.select_only(1);
        assert_eq!(
            test.window.imp().session.borrow().active().unwrap().selected,
            model.selected_uris(),
            "an explicit selection still saves immediately"
        );
    }

    /// parity: SEL-017
    #[test]
    fn removal_selects_the_next_item_or_the_one_before() {
        assert_eq!(position_after_removal(6, &[1, 2]), Some(3));
        assert_eq!(position_after_removal(6, &[0, 5]), Some(4));
        assert_eq!(position_after_removal(6, &[4, 5]), Some(3));
        assert_eq!(position_after_removal(2, &[0, 1]), None);
        assert_eq!(position_after_removal(3, &[]), None);
    }
}
