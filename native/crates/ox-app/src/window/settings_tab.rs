// SPDX-License-Identifier: AGPL-3.0-only
//! Settings as a location of the window: opening it, showing its page
//! where a folder's files are, and following the views it shows.
//!
//! Ports `settingsDialog` in `v2.0.0:desktop/ui/app.js` (SET-001), laid out as
//! Windows 11 shows Control Panel in File Explorer rather than as the
//! Python app's `.settings-open` page, which took the whole window.
//! Settings is a location like a folder: each category is a location
//! below Settings (`ox:settings/appearance`), and a page one of a
//! category's rows opens one step below that. Settings has no page of
//! its own above the categories: it opens at General, and `ox:settings`,
//! the Settings crumb and every location stored while it had a front
//! page lead to General. The window keeps its navigation row. The
//! navigation pane's slot holds the column of categories instead
//! (`settings_column.rs`), from the moment Settings opens and on every
//! page of it, so choosing a category changes only the page beside the
//! column. The address bar shows "Settings › Appearance" and can be
//! edited; Back, Forward and Up move through the views visited and back
//! to the folder shown before; the search box searches the settings, and
//! a Settings tab left for another tab keeps its search. The chevron
//! after the Settings crumb lists the categories, as a folder crumb's
//! chevron lists its subfolders (`crumb_menus.rs`). The page takes the
//! place of the folder's files and the details pane. The command bar and
//! the status bar hide: they are about files, and Control Panel has none.
//!
//! Ctrl+,, the gear and `win.default-file-explorer` open Settings as a tab
//! of its own; an open Settings tab is shown again rather than a second
//! one opened. Back in that tab, past the Settings views visited, goes to
//! the folder shown before, which "Back to files" used to open. Typing
//! its name or `settings:` in the address bar opens it in the tab in
//! front, as any other location. The folder shown before is remembered
//! (`state.settingsOrigin`), so the search index offers it first.

use std::collections::HashMap;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::location::VirtualPlace;
use ox_core::places::Place;

use crate::locations::Page;
use crate::settings_page::{index_candidates, CandidateSources, Category, SettingsView};

use super::actions::plain_action;
use super::session::TabId;
use super::window_action::WindowAction;
use super::BrowserWindow;

/// What Settings keeps from the browsing tabs, for the folders it offers
/// the search index.
#[derive(Debug, Default)]
pub(super) struct SettingsTabState {
    /// The folder shown before Settings, which the search index offers
    /// first (`state.settingsOrigin` in app.js).
    origin: Option<String>,
    /// Quick access as the sidebar last drew it; Settings offers these
    /// folders to the search index.
    quick_access: Vec<Place>,
    /// The settings search each Settings tab had when the user left it
    /// for another tab, put back when the tab is shown again.
    searches: HashMap<TabId, String>,
}

/// The page one step below `above` (below Settings itself for `None`)
/// that `name` names: by its title in the language shown or in English,
/// or by its key, in any letter case.
fn settings_page_named(above: Option<SettingsView>, name: &str) -> Option<SettingsView> {
    let wanted = name.to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    SettingsView::all()
        .filter(|page| page.parent() == above)
        .find(|page| {
            let shown = ox_core::i18n::gettext(page.title()).to_lowercase();
            shown == wanted || page.title().to_lowercase() == wanted || page.as_str() == wanted
        })
}

impl BrowserWindow {
    /// Binds the Settings page to the window's shared state and wires its
    /// window-wide parts: the search box it searches with, the views it
    /// shows, which become the tab's location, and its messages.
    pub(super) fn connect_settings_page(&self) {
        let page = self.settings_page();
        page.bind(self.context());
        page.search_with(&self.search_box().entry());
        self.install_settings_column();
        page.connect_view_changed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |view| window.follow_settings_view(view)
        ));
        page.connect_message(
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |message| window.show_message(message)
            ),
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |message| window.show_info(message)
            ),
        );
    }

    /// Settings (Ctrl+,), the Default file explorer… shortcut to it, and
    /// the layout reset it offers.
    pub(super) fn install_settings_actions(&self) {
        self.add_action_entries([
            plain_action(WindowAction::Settings, |window| window.open_settings(None)),
            plain_action(WindowAction::DefaultFileExplorer, |window| {
                window.open_settings(Some(SettingsView::Category(Category::DefaultApps)));
            }),
            plain_action(WindowAction::ResetLayout, BrowserWindow::reset_layout),
        ]);
    }

    /// Opens Settings in a tab of its own, or shows the Settings tab that
    /// is open: at `view` when one is given, with the whole of it shown
    /// rather than what an earlier search left, else where that tab was
    /// left, or at General in a new one. The column of categories takes
    /// the keyboard, on the category shown.
    pub(crate) fn open_settings(&self, view: Option<SettingsView>) {
        let target = view.map(SettingsView::uri);
        if let Some(id) = self.settings_tab() {
            self.switch_tab(id);
            if let Some(uri) = target {
                self.search_box().clear();
                if self.current_uri().as_deref() != Some(uri.as_str()) {
                    self.navigate_or_report(&uri);
                }
            }
        } else {
            let uri = target.unwrap_or_else(|| SettingsView::default().uri());
            // Back in the new tab leaves Settings for the folder shown
            // before, as "Back to files" did.
            match self.settings_origin() {
                Some(origin) => self.add_tab_from(&origin, &uri),
                None => {
                    if let Err(error) = self.add_tab(&uri) {
                        self.show_message(&error.to_string());
                    }
                }
            }
        }
        if self.shows_settings() {
            self.focus_settings_column();
        }
    }

    /// Makes a Settings location stored in another spelling the one its
    /// page has now, before it is drawn: Settings itself (`ox:settings`),
    /// which had a front page for a while, and a page that is gone are
    /// General, in a tab's history as in the address bar.
    pub(super) fn settle_settings_location(&self) {
        let mut session = self.imp().session.borrow_mut();
        let Some(tab) = session.active_mut() else {
            return;
        };
        let now = SettingsView::from_uri(tab.uri()).map(SettingsView::uri);
        if let Some(uri) = now.filter(|uri| uri != tab.uri()) {
            tab.history.replace_current(&uri);
        }
    }

    /// The location shown before Settings: the one the tab in front is
    /// at, or the one remembered while that tab is at Settings itself.
    /// `None` in a window without a tab.
    fn settings_origin(&self) -> Option<String> {
        let current = self.current_uri()?;
        if Page::from_uri(&current) == Some(Page::Settings) {
            return self.imp().settings_tab.borrow().origin.clone();
        }
        Some(current)
    }

    /// Types `query` into the settings search, as the snapshot hook asks.
    pub(crate) fn search_settings(&self, query: &str) {
        self.settings_page().search(query);
    }

    /// The location of Settings or of the page of it that `typed` names,
    /// as the address bar shows them and reads like a folder's path:
    /// "Settings", "Settings/Appearance", "Settings/Search/Indexed
    /// folders". Each name is the page's in English or in the language
    /// shown, or its key, in any letter case; spaces around a slash
    /// ("Settings / Appearance", as the address read for a while) and a
    /// slash at the end do not matter. `None` when a name is no page
    /// there. A folder of that name in the current folder still comes
    /// first, as for the other places (`open_address`).
    pub(super) fn settings_location_titled(typed: &str) -> Option<String> {
        let mut names: Vec<&str> = typed.split('/').map(str::trim).collect();
        if names.len() > 1 && names.last().is_some_and(|name| name.is_empty()) {
            names.pop();
        }
        let (settings, pages) = names.split_first()?;
        if VirtualPlace::from_title(settings) != Some(VirtualPlace::Settings) {
            return None;
        }
        let mut view: Option<SettingsView> = None;
        for name in pages {
            view = Some(settings_page_named(view, name)?);
        }
        Some(view.unwrap_or_default().uri())
    }

    /// The names of the pages one step below the Settings location
    /// `folder`, as the address bar's completions offer them after
    /// "Settings/": each with whether pages are below it in turn, as a
    /// folder's names come with whether each is a folder.
    pub(super) fn settings_pages_below(folder: &str) -> Vec<(String, bool)> {
        let is_settings_itself =
            ox_core::location::settings_page_keys(folder).is_some_and(|keys| keys.is_empty());
        let above = SettingsView::from_uri(folder).filter(|_| !is_settings_itself);
        SettingsView::all()
            .filter(|page| page.parent() == above)
            .map(|page| {
                let has_pages = SettingsView::all().any(|below| below.parent() == Some(page));
                (ox_core::i18n::gettext(page.title()), has_pages)
            })
            .collect()
    }

    /// A tab at Settings: the one in front when it is, else the first.
    fn settings_tab(&self) -> Option<TabId> {
        let session = self.imp().session.borrow();
        let at_settings = |uri: &str| Page::from_uri(uri) == Some(Page::Settings);
        if let Some(active) = session.active().filter(|tab| at_settings(tab.uri())) {
            return Some(active.id);
        }
        let settings = session.tabs().iter().find(|tab| at_settings(tab.uri()));
        settings.map(|tab| tab.id)
    }

    /// The page shows `view` now, which the user chose on it: a category
    /// a page one of a category's rows opens, or
    /// the way back from one. That view becomes the tab's location, a step
    /// of its history like a folder opened from the file list. A settings
    /// search typed in the search box stays: the page ends it itself when
    /// a category is chosen.
    fn follow_settings_view(&self, view: SettingsView) {
        let uri = view.uri();
        if !self.shows_settings() || self.current_uri().as_deref() == Some(uri.as_str()) {
            return;
        }
        if self.push_location(&uri).is_some() {
            self.render_navigation();
        }
    }

    /// Keeps the settings search typed in the Settings tab in front, as
    /// another tab is about to be shown: the search box is the window's,
    /// and every tab shown takes it empty.
    pub(super) fn keep_settings_search(&self) {
        let imp = self.imp();
        let Some(id) = imp.session.borrow().active_id() else {
            return;
        };
        let open: Vec<TabId> = imp.session.borrow().tabs().iter().map(|tab| tab.id).collect();
        let typed = self.search_box().entry().text().to_string();
        let mut state = imp.settings_tab.borrow_mut();
        state.searches.retain(|tab, _| open.contains(tab) && *tab != id);
        if self.shows_settings() && !typed.trim().is_empty() {
            state.searches.insert(id, typed);
        }
    }

    /// Puts back the settings search tab `id` had when the user left it
    /// for another tab, with its results, as the tab is shown again at
    /// Settings. A folder's tab never shows it.
    pub(super) fn restore_settings_search(&self, id: TabId) {
        let kept = self.imp().settings_tab.borrow_mut().searches.remove(&id);
        if let Some(text) = kept.filter(|_| self.shows_settings()) {
            self.settings_page().restore_search(&text);
        }
    }

    /// Shows the Settings page while the tab in front is at a Settings
    /// location `uri`, at the view of that location, and the folder's
    /// files otherwise. The navigation row stays either way; the column
    /// of categories takes the navigation pane's slot at Settings.
    pub(super) fn show_page_for(&self, uri: &str) {
        let view = SettingsView::from_uri(uri);
        let settings = view.is_some();
        let was_shown = self.shows_settings();
        let page = self.settings_page();
        let page_widget: &gtk::Widget = page.upcast_ref();
        let had_keyboard = was_shown
            && gtk::prelude::GtkWindowExt::focus(self)
                .is_some_and(|focus| focus == *page_widget || focus.is_ancestor(page));
        let imp = self.imp();
        imp.folder_area.set_visible(!settings);
        page.set_visible(settings);
        page.set_in_front(settings);
        // The command bar's commands are for files (Control Panel has
        // none); the status bar counts files and switches their view.
        self.command_bar().set_visible(!settings);
        self.fit_status_bar();
        self.fit_search_box();
        self.search_box().search_settings(settings);
        self.fit_side_slot();
        let Some(view) = view else {
            imp.settings_tab.borrow_mut().origin = Some(uri.to_owned());
            // Leaving Settings is having seen where its search is.
            self.dismiss_search_hint();
            if was_shown {
                self.focus_file_list_when_listed();
            }
            return;
        };
        page.show_location(view);
        if !was_shown {
            self.show_index_candidates();
            self.offer_search_hint();
        }
        // The keyboard comes to Settings as it opens, on the category
        // shown in the column, and stays in the page when the view it was
        // in gives way to another.
        if !was_shown {
            self.focus_settings_column();
        } else if had_keyboard {
            page.take_focus();
        }
    }

    /// Settings had keyboard focus, which GTK hands to the first sidebar
    /// row as the page hides; the file list takes it back once it is
    /// listed, as in a new window. A tab draws its location before its
    /// content, so the list is looked for once the tab is shown.
    fn focus_file_list_when_listed(&self) {
        self.imp().file_list_awaits_focus.set(true);
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || window.focus_new_file_list()
        ));
    }

    /// Whether the Settings page is shown in the window: the page's own
    /// flag, which `show_page_for` sets for the tab in front. Not whether
    /// it is drawn: a window that is not on screen yet, as one made for a
    /// moved tab, shows Settings all the same, and lays out its bars and
    /// the column of categories for it.
    pub(super) fn shows_settings(&self) -> bool {
        self.settings_page().get_visible()
    }

    /// Keeps `quick_access`, as the sidebar now shows it, for the folders
    /// Settings offers the search index, and offers them again.
    pub(super) fn update_index_candidates(&self, quick_access: &[Place]) {
        self.imp().settings_tab.borrow_mut().quick_access = quick_access.to_vec();
        self.show_index_candidates();
    }

    /// Offers the search index the folder shown before Settings, the
    /// folders it knows, Quick access as the sidebar last drew it, the
    /// saved shares and the drives, and shows the folders it keeps.
    pub(super) fn show_index_candidates(&self) {
        let imp = self.imp();
        let state = imp.settings_tab.borrow();
        let shares = self.context().settings_data().shares;
        let volumes = imp.volumes.borrow();
        let locations = imp.locations.borrow();
        let roots = self.context().search_cache().roots();
        let sources = CandidateSources {
            origin: state.origin.as_deref(),
            roots: &roots,
            quick_access: &state.quick_access,
            shares: &shares,
            volumes: &volumes,
            locations: &locations,
        };
        let candidates = index_candidates(&sources);
        self.settings_page()
            .show_indexed_folders(&candidates, &roots, state.origin.as_deref());
    }
}
