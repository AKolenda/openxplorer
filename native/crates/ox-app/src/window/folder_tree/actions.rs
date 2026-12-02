// SPDX-License-Identifier: AGPL-3.0-only
//! The window's side of the folder tree: View > Folder tree and F7
//! (`win.folder-tree`), the options of its menu
//! (`win.folder-tree-option`), both saved for every window, and the tree
//! following the active tab.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::settings::FolderTreeOptions;

use super::menu::toggled;
use super::FolderTree;
use crate::locations::Page;
use crate::window::actions::{text_action, toggle_action};
use crate::window::file_ops::FileCommand;
use crate::window::preferences::Preference;
use crate::window::window_action::WindowAction;
use crate::window::BrowserWindow;

impl BrowserWindow {
    /// The folder tree in the navigation pane.
    pub(in crate::window) fn folder_tree(&self) -> &FolderTree {
        self.sidebar().folder_tree()
    }

    /// Adds `win.folder-tree` and `win.folder-tree-option`, and shows the
    /// tree as the preferences say.
    pub(in crate::window) fn install_folder_tree(&self) {
        let options = self.context().settings_data().preferences.folder_tree;
        self.add_action_entries([
            toggle_action(WindowAction::FolderTree, options.shown, |window, shown| {
                window.change_folder_tree(FolderTreeOptions {
                    shown,
                    ..window.folder_tree().options()
                });
            }),
            text_action(WindowAction::FolderTreeOption, |window, name| {
                if let Some(options) = toggled(window.folder_tree().options(), name) {
                    window.change_folder_tree(options);
                }
            }),
        ]);
        self.apply_folder_tree(options);
    }

    /// Ctrl+Shift+E (CMD-039): opens the navigation pane down to the
    /// folder shown and puts keyboard focus on it there: in the folder
    /// tree when it is shown, else on the place's row, its collapsed
    /// section expanded. The pane stays as it is when it is hidden.
    pub(in crate::window) fn reveal_in_navigation_pane(&self) {
        let sidebar = self.sidebar();
        if !sidebar.is_mapped() {
            return;
        }
        let in_folder = self
            .current_uri()
            .is_some_and(|uri| Page::from_uri(&uri).is_none());
        if in_folder && self.folder_tree().reveal_shown() {
            return;
        }
        sidebar.reveal_location();
    }

    /// Shows the tree with `options` saved elsewhere, such as by Pure
    /// Windows mode or another window, unless it has them already. Before
    /// [`Self::install_folder_tree`] there is nothing to follow yet.
    pub(in crate::window) fn follow_folder_tree_preference(&self, options: FolderTreeOptions) {
        let action = self.lookup_action(WindowAction::FolderTree.name());
        let Some(action) = action.and_downcast::<gtk::gio::SimpleAction>() else {
            return;
        };
        if self.folder_tree().options() == options {
            return;
        }
        action.set_state(&options.shown.to_variant());
        self.apply_folder_tree(options);
    }

    /// Applies and saves the tree's `options`.
    fn change_folder_tree(&self, options: FolderTreeOptions) {
        self.apply_folder_tree(options);
        self.save_preference(Preference::FolderTree(options));
    }

    /// Shows the tree with `options` at the folder shown.
    fn apply_folder_tree(&self, options: FolderTreeOptions) {
        self.folder_tree().set_options(options);
        self.follow_with_folder_tree();
    }

    /// Has the tree follow the active tab's folder; on a page it selects
    /// nothing.
    pub(in crate::window) fn follow_with_folder_tree(&self) {
        let uri = self.current_uri().filter(|uri| Page::from_uri(uri).is_none());
        let home = self.imp().locations.borrow().home_uri();
        self.folder_tree().follow(uri.as_deref(), &home, |uri| {
            self.imp().locations.borrow().title_for(uri)
        });
    }

    /// Whether what the clipboard holds can be pasted into the folder `uri`
    /// now: its files, or the picture a paste writes as a new file
    /// (CLIP-015).
    pub(in crate::window) fn can_paste_into(&self, uri: &str) -> bool {
        // The running copy and move jobs count as for Paste into folder:
        // a picture's write waits for them, a file list queues behind them.
        let facts = self.facts_for_command(FileCommand::PasteInto);
        facts.clipboard.is_pasteable()
            && !facts.is_busy
            && self.imp().locations.borrow().is_writable_location(uri)
    }
}
