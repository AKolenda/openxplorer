// SPDX-License-Identifier: AGPL-3.0-only
//! The search box's search of the current folder: filtering the listing,
//! or asking the search cache, and showing what it found.
//!
//! Ports `queueSearch`, `runSearch`, `resetSearch` and the search parts of
//! `renderRows`, `updateStatus` and `onKey` in `v2.0.0:desktop/ui/app.js`
//! (SRCH-001 to SRCH-003, SRCH-007, SRCH-012 to SRCH-015, SRCH-018,
//! NAV-013). Each keystroke stops the running search, clears the
//! selection, scrolls to the top and filters the listing at once; after
//! the 120 ms pause the search runs. A folder the cache covers, or a
//! search of every cached folder, shows the cache's results in place of
//! the listing, with Folder path in place of Date modified. A folder no
//! indexed folder is related to is walked live with its subfolders
//! ([`super::live_search`], SRCH-035); a result's folder opens from
//! [`super::result_location`]. The window's part of the work is here; the
//! search itself is in [`crate::search`].

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};

use ox_core::location::{same_location, TRASH_URI};
use ox_core::search::{
    HiddenItems, SearchFacets, SearchHit, SearchIn, SearchQuery, SearchResults, UNLIMITED_RESULTS,
};

use crate::folder_view::cells::RowTooltip;
use crate::folder_view::details::DetailsListing;
use crate::folder_view::item::FileItem;
use crate::locations::Page;
use crate::search::{
    merge_results, related_roots, CacheError, Listing, Rerun, SearchCount, SearchInfoStrip, SearchRun,
    SearchScope, ShownOptions, RESULT_LIMIT,
};

use super::empty_page::EmptyState;
use super::search_box::ViewKey;
use super::search_steps::StepChange;
use super::window_action::WindowAction;
use super::BrowserWindow;

/// A search the window showed, kept while another tab stands in front so
/// it shows again when its tab comes back: tabs share the search box, and
/// showing a tab empties it.
#[derive(Debug, Clone)]
pub(super) struct KeptSearch {
    /// The search box's text.
    query: String,
    /// The scope the strip showed.
    scope: SearchScope,
    /// The search options that narrowed what was shown.
    facets: SearchFacets,
}

impl BrowserWindow {
    /// The strip above the columns while searching.
    pub(super) fn search_strip(&self) -> &SearchInfoStrip {
        &self.imp().search_strip
    }

    /// Follows the search box, the strip and the shared search cache.
    pub(super) fn connect_search(&self) {
        let search_box = self.search_box();
        search_box.connect_query_edited(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |text| window.search_edited(text)
        ));
        search_box.connect_query_changed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.run_search()
        ));
        search_box.connect_view_requested(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |key| window.focus_results(key)
        ));
        let strip = self.search_strip();
        strip.connect_scope_changed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |scope| window.change_search_scope(scope)
        ));
        strip.connect_options_changed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |search_in, facets| window.change_search_options(search_in, facets)
        ));
        strip.connect_clear_requested(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || window.search_box().clear()
        ));
        self.connect_is_active_notify(|window| {
            if window.is_active() {
                window.context().search_cache().refresh_status();
            }
        });
    }

    /// Follows the search cache every window shares: a new status may
    /// change what the strip offers, and changed names run a shown search
    /// again (`cacheChanged`, SRCH-018). Returns the handlers, which the
    /// window disconnects when it goes away.
    pub(super) fn follow_search_cache(&self) -> Vec<glib::SignalHandlerId> {
        let cache = self.context().search_cache();
        let status = cache.connect_status_changed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || {
                window.update_cache_folder_action();
                window.show_index_candidates();
            }
        ));
        let contents = cache.connect_contents_changed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || window.run_search_again()
        ));
        vec![status, contents]
    }

    /// Each keystroke: stops the running search, drops its results,
    /// filters the listing by the text, clears the selection and scrolls
    /// to the top (`queueSearch`).
    /// Emptying the box on search results goes back to the folder
    /// ([`Self::leave_search_step`]). A tab's search put back when the
    /// tab comes back to the front keeps what the tab had selected
    /// ([`Self::restore_results_view`]).
    fn search_edited(&self, text: &str) {
        // On Settings the box searches the settings, which the page
        // hears itself (`SettingsPage::search_with`).
        if self.shows_settings() {
            return;
        }
        let was_searching = self.is_searching();
        if !was_searching && !text.trim().is_empty() {
            self.remember_view_before_search();
        }
        let folder = self.searched_folder().unwrap_or_default();
        let roots = self.context().search_cache().roots();
        self.imp().search.borrow_mut().edit(text, &folder, &roots);
        self.show_searched_items();
        if !self.is_restoring_results() {
            self.forget_results_view();
            self.folder_pane().model().select_none();
            if self.is_searching() {
                self.folder_pane().scroll_to_start();
            }
        }
        self.show_search_state();
        if was_searching && !self.is_searching() && !self.is_clearing_search_box() {
            self.leave_search_step();
        }
    }

    /// Moves keyboard focus from the search box to the items shown, as
    /// Dolphin's filter bar does (SRCH-006): to the selected item, or the
    /// first one, which a moving key also selects.
    fn focus_results(&self, key: ViewKey) {
        // On Settings, Enter and Escape are the page's; the arrow keys
        // move into the page shown.
        if self.shows_settings() {
            if key == ViewKey::Move {
                self.settings_page().child_focus(gtk::DirectionType::TabForward);
            }
            return;
        }
        let pane = self.folder_pane();
        let model = pane.model();
        pane.focus_view();
        if model.n_items() == 0 {
            return;
        }
        let position = model.first_selected().unwrap_or_else(|| {
            if key == ViewKey::Move {
                model.select_only(0);
            }
            0
        });
        pane.reveal(position);
    }

    /// Runs the search once typing paused (`runSearch`), as a step of
    /// the tab's history of its own ("Search Results in Documents").
    pub(super) fn run_search(&self) {
        self.run_search_as(StepChange::New);
    }

    /// Runs the search, recording it in the tab's history as `change`
    /// says.
    fn run_search_as(&self, change: StepChange) {
        // Clearing the query already restores the listing synchronously.
        // A delayed search-changed signal must not reset its expanded rows.
        if !self.is_searching() {
            return;
        }
        let Some(folder) = self.searched_folder() else {
            return;
        };
        let roots = self.context().search_cache().roots();
        let run = self.imp().search.borrow_mut().begin(&folder, &roots);
        self.record_search_step(change);
        self.show_searched_items();
        self.show_search_state();
        match run {
            Some(run) if run.source.uses_cache() => self.ask_search_cache(run),
            Some(run) => self.walk_folder(run),
            None => {}
        }
    }

    /// Brings a shown search up to date after the cache or its source
    /// listing changed, without starting it over while it still looks
    /// where it did ([`crate::search::FolderSearch::rerun`]).
    pub(super) fn run_search_again(&self) {
        if !self.is_searching() {
            return;
        }
        let Some(folder) = self.searched_folder() else {
            return;
        };
        let roots = self.context().search_cache().roots();
        let rerun = self.imp().search.borrow_mut().rerun(&folder, &roots);
        match rerun {
            Rerun::Keep => {}
            Rerun::Refresh(run) => self.ask_search_cache(run),
            Rerun::Restart => self.run_search(),
        }
    }

    /// Brings a shown search up to date with the active tab's new
    /// listing. The cache is asked again, which is quick; a finished walk
    /// updates the folder's own matches in place rather than walking the
    /// tree again and dropping the selection; a running walk is left to
    /// finish.
    pub(super) fn refresh_search_after_listing(&self) {
        let search = self.imp().search.borrow();
        let (uses_cache, is_walk_shown) = (search.uses_cache(), search.is_walk_shown());
        drop(search);
        if uses_cache {
            self.run_search_again();
        } else if is_walk_shown {
            self.update_walked_listing();
            self.show_search_state();
        }
    }

    /// The folder the search box searches: the active tab's folder, or
    /// from Windows 11's Home the home folder, with its subfolders, as
    /// Windows 11 searches from Home ("To find relevant files from your PC
    /// and the cloud, search from File Explorer Home", HOME-035); no
    /// other landing page.
    pub(super) fn searched_folder(&self) -> Option<String> {
        let uri = self.current_uri()?;
        match Page::from_uri(&uri) {
            None => Some(uri),
            Some(Page::Home) => Some(self.imp().locations.borrow().home_uri()),
            Some(_) => None,
        }
    }

    /// Whether the search box holds a search.
    pub(super) fn is_searching(&self) -> bool {
        self.imp().search.borrow().is_active()
    }

    /// Whether a search is waiting for the typing pause or for the cache,
    /// including for the cache's first status, after which it runs again.
    pub(crate) fn is_search_running(&self) -> bool {
        let awaits_status = self.context().search_cache().status().is_none();
        let is_running = self.imp().search.borrow().is_running();
        self.is_searching() && (is_running || awaits_status)
    }

    /// The search the window shows, to show again later; `None` while
    /// nothing is searched.
    pub(super) fn kept_search(&self) -> Option<KeptSearch> {
        let search = self.imp().search.borrow();
        search.is_active().then(|| KeptSearch {
            query: search.query().to_owned(),
            scope: search.scope(),
            facets: search.facets(),
        })
    }

    /// Shows `kept` again, in the tab in front, as if typed there: it runs
    /// again once the typing pause is over.
    pub(super) fn restore_search(&self, kept: Option<KeptSearch>) {
        let Some(kept) = kept else {
            return;
        };
        let mut search = self.imp().search.borrow_mut();
        search.set_scope(kept.scope);
        search.set_facets(kept.facets);
        drop(search);
        self.search_box().set_query(&kept.query);
    }

    /// Types `text` into the search box, as the snapshot hook asks.
    pub(crate) fn search_folder(&self, text: &str) {
        self.search_box().set_query(text);
    }

    /// Opens the search strip's option list named `name`, as the snapshot
    /// hook's scenes ask; false when the strip has none.
    pub(crate) fn open_search_option(&self, name: &str) -> bool {
        if name == ox_core::i18n::gettext_static("Search options") || name == "Search options" {
            return self.open_search_options();
        }
        if name == ox_core::i18n::gettext_static("Collection") || name == "Collection" {
            return self.open_gallery_collection();
        }
        self.search_strip().is_visible() && self.search_strip().open_option(name)
    }

    /// Chooses `label` in the search strip's option list named `name`, as
    /// the snapshot hook's scenes ask; false when there is no such option.
    pub(crate) fn choose_search_option(&self, name: &str, label: &str) -> bool {
        self.search_strip().choose_option(name, label)
    }

    /// Searches the cache for `run` off the main thread and shows what it
    /// found, unless a newer edit replaced the run.
    fn ask_search_cache(&self, run: SearchRun) {
        let query = SearchQuery {
            text: run.text.clone(),
            scope: (run.scope == SearchScope::ThisFolder).then(|| run.folder.clone()),
            // Settings' "Show all search matches (like Windows)": every hit.
            limit: if self.shows_all_search_matches() {
                UNLIMITED_RESULTS
            } else {
                RESULT_LIMIT
            },
            hidden_items: self.hidden_items(),
            chooser: self.chooser_listing(),
        };
        let cache = self.context().search_cache().clone();
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            let outcome = cache.search(query, run.cancellable.clone()).await;
            // The cache reads a folder the window deleted from only after
            // a pause; until then it may still find the deleted items. Read
            // once it answered, so a deletion that ended meanwhile counts.
            let Some(removed) = window
                .upgrade()
                .map(|window| window.imp().search.borrow().removed().clone())
            else {
                return;
            };
            let outcome = match outcome {
                Ok(found) if !removed.is_empty() => Ok(removed.drop_gone_hits(found).await),
                outcome => outcome,
            };
            if let Some(window) = window.upgrade() {
                window.finish_search(&run, outcome);
            }
        });
    }

    /// The items at `uris` were deleted or moved to the Recycle Bin: their
    /// rows, and those of the items inside them, leave the search's
    /// results at once, as in Windows 11, rather than when the cache has
    /// read their folders again (#572).
    pub(super) fn remove_from_search(&self, uris: &[String]) {
        let removal = self.imp().search.borrow_mut().remove_items(uris);
        let Some((rows, removed)) = removal else {
            return;
        };
        self.change_model(|| removed.drop_rows(&rows));
        self.show_search_state();
    }

    /// Whether "Show hidden files" is on.
    pub(super) fn hidden_files_shown(&self) -> bool {
        let state = self.window_action_state(WindowAction::Hidden);
        state.and_then(|state| state.get::<bool>()).unwrap_or(false)
    }

    /// Whether hidden items are searched too: while they are shown.
    pub(super) fn hidden_items(&self) -> HiddenItems {
        if self.hidden_files_shown() {
            HiddenItems::Include
        } else {
            HiddenItems::Skip
        }
    }

    /// Shows what `run` found, or why it failed. Safety rule "a late
    /// answer never replaces a newer one" (SAFE-013): an answer for an
    /// older run or another folder is dropped.
    fn finish_search(&self, run: &SearchRun, outcome: Result<SearchResults, CacheError>) {
        if !self.imp().search.borrow().is_current(run) {
            return;
        }
        self.follow_cache_after(run);
        if self.searched_folder().as_deref() != Some(run.folder.as_str()) {
            return;
        }
        let updated_in_place = match outcome {
            Ok(found) => self.keep_search_results(run, found),
            Err(error) if error.is_cancelled() => return,
            Err(error) => {
                self.imp().search.borrow_mut().fail(run, error.to_string());
                false
            }
        };
        if !updated_in_place {
            self.show_searched_items();
        }
        self.show_search_state();
        self.restore_results_view();
    }

    /// `run` ended: once it has rested, the search runs again if the cache or
    /// the listing changed while it ran or rested, so the rows never stay
    /// behind.
    fn follow_cache_after(&self, run: &SearchRun) {
        let pause = self.imp().search.borrow_mut().rest(run);
        glib::timeout_add_local_once(
            pause,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[strong]
                run,
                move || {
                    let is_outdated = window.imp().search.borrow_mut().rested(&run);
                    if is_outdated {
                        window.run_search_again();
                    }
                }
            ),
        );
    }

    /// Merges the listing's matches with `found` and keeps them as the
    /// search's rows. A refresh updates the rows on screen in place, so
    /// unchanged results stay the same items, selected and scrolled to as
    /// they were (as [`BrowserWindow::update_shown_rows`] does for a reloaded
    /// folder); returns whether it did.
    fn keep_search_results(&self, run: &SearchRun, mut found: SearchResults) -> bool {
        let active = self.imp().session.borrow().active_id();
        let store = active.and_then(|id| self.tab_store(id));
        let shows_hidden = self.hidden_files_shown();
        let listing = store.as_ref().filter(|_| run.scope == SearchScope::ThisFolder);
        let chooser = self.chooser_listing();
        let listing = listing.map(|items| Listing {
            items,
            folder: &run.folder,
            shows_hidden,
            chooser: &chooser,
        });
        // Showing every match, the first [`RESULT_LIMIT`] hits show at once
        // and the rest follow a batch at a time (`add_results_in_batches`).
        let shows_all = self.shows_all_search_matches();
        let later = if shows_all && found.hits.len() > RESULT_LIMIT {
            found.hits.split_off(RESULT_LIMIT)
        } else {
            Vec::new()
        };
        let limit = if shows_all { usize::MAX } else { RESULT_LIMIT };
        let merged = merge_results(listing, &run.text, found, limit);
        let shown = run
            .refreshes
            .then(|| self.imp().search.borrow().results().cloned())
            .flatten();
        let updated_in_place = shown.is_some();
        let rows = if let Some(rows) = shown {
            let entries = merged.items.iter().map(|item| item.entry().clone()).collect();
            self.update_shown_rows(&rows, entries);
            rows
        } else {
            let rows = gio::ListStore::new::<FileItem>();
            rows.extend_from_slice(&merged.items);
            rows
        };
        let kept = rows.clone();
        self.imp()
            .search
            .borrow_mut()
            .finish(run, rows, merged.is_truncated);
        if !later.is_empty() {
            self.add_results_in_batches(kept, later);
        }
        updated_in_place
    }

    /// Whether Settings' "Show all search matches (like Windows)" is on.
    fn shows_all_search_matches(&self) -> bool {
        self.live_search_limit() == usize::MAX
    }

    /// Adds `hits` to the search's `rows` [`RESULT_LIMIT`] at a time, one
    /// main-loop turn apart, so a search with many thousands of matches
    /// never holds the window while its rows are made; stops once the
    /// search shows other rows.
    fn add_results_in_batches(&self, rows: gio::ListStore, mut hits: Vec<SearchHit>) {
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            let mut shown: std::collections::HashSet<String> = rows
                .iter::<FileItem>()
                .filter_map(Result::ok)
                .map(|item| item.canonical_uri().to_owned())
                .collect();
            while !hits.is_empty() {
                glib::timeout_future(std::time::Duration::ZERO).await;
                let Some(window) = window.upgrade() else { return };
                if window.imp().search.borrow().results() != Some(&rows) {
                    return;
                }
                let rest = hits.split_off(hits.len().min(RESULT_LIMIT));
                let items: Vec<FileItem> = std::mem::replace(&mut hits, rest)
                    .into_iter()
                    .map(|hit| FileItem::new(hit.into_entry()))
                    .filter(|item| shown.insert(item.canonical_uri().to_owned()))
                    .collect();
                rows.extend_from_slice(&items);
                window.show_search_state();
            }
        });
    }

    /// Shows the search's rows: the cache's results, or else the listing
    /// filtered by the search box's words.
    pub(super) fn show_searched_items(&self) {
        let search = self.imp().search.borrow();
        let results = search.results().cloned();
        let words = if results.is_some() {
            String::new()
        } else {
            search.words().to_owned()
        };
        let (facets, typed) = if search.is_active() {
            let facets = if self.applies_search_facets() {
                search.facets()
            } else {
                SearchFacets::default()
            };
            (facets, search.typed_facets())
        } else {
            (SearchFacets::default(), SearchFacets::default())
        };
        drop(search);
        let active = self.imp().session.borrow().active_id();
        let rows = results.or_else(|| active.and_then(|id| self.tab_store(id)));
        let model = self.folder_pane().model();
        self.change_model(|| {
            model.set_query(&words);
            model.set_facets(facets, typed);
            model.set_store(rows.as_ref());
        });
    }

    /// Shows where the search stands: the strip, the columns, the status
    /// bar and the empty page.
    pub(super) fn show_search_state(&self) {
        let search = self.imp().search.borrow();
        let options = ShownOptions {
            scope: search.scope(),
            search_in: search.search_in(),
            facets: search.facets(),
        };
        let report = search.report().cloned();
        let row_tooltip = if search.is_active() {
            RowTooltip::FullPath
        } else {
            RowTooltip::Name
        };
        // Released first: the strip's lists change as it shows them.
        drop(search);
        self.search_strip().show_report(report.as_ref(), options);
        self.show_search_layout();
        self.folder_pane().owners().set_row_tooltip(row_tooltip);
        self.update_expandability();
        self.update_content();
        self.update_details_pane();
    }

    /// The user chose another scope: the search runs again in it.
    fn change_search_scope(&self, scope: SearchScope) {
        let changed = self.imp().search.borrow().scope() != scope;
        if changed {
            self.imp().search.borrow_mut().set_scope(scope);
            self.run_search();
        }
    }

    /// The user chose other search options: a change between names and
    /// contents runs the search again, and the kind and date options
    /// filter the rows shown (SRCH-036, SRCH-037).
    pub(super) fn change_search_options(&self, search_in: SearchIn, facets: SearchFacets) {
        let search = self.imp().search.borrow();
        let search_in_changed = search.search_in() != search_in;
        let facets_changed = search.facets() != facets;
        drop(search);
        if !search_in_changed && !facets_changed {
            return;
        }
        let mut search = self.imp().search.borrow_mut();
        search.set_search_in(search_in);
        search.set_facets(facets);
        drop(search);
        if search_in_changed {
            self.run_search();
        } else if facets_changed {
            self.record_search_step(StepChange::New);
            self.show_searched_items();
            self.show_search_state();
        }
    }

    /// Leaving the folder ends the search, unless the strip's "Keep
    /// search when changing folders" is pressed (SRCH-005): the search
    /// then runs again in the folder the tab opens, once it has started
    /// listing it, and that folder's step shows it.
    pub(super) fn leave_search(&self) {
        if !(self.is_searching() && self.search_strip().keeps_search()) {
            self.end_search();
            return;
        }
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || window.search_here_again()
        ));
    }

    /// Runs the kept search in the folder shown now, or ends it on a page,
    /// where nothing is searched.
    fn search_here_again(&self) {
        let text = self.imp().search.borrow().query().to_owned();
        if self.searched_folder().is_none() {
            self.end_search();
            return;
        }
        self.search_edited(&text);
        self.run_search_as(StepChange::InPlace);
    }

    /// Ends the search as leaving the folder does: empties the box and
    /// forgets the scope.
    pub(super) fn end_search(&self) {
        self.imp().search.borrow_mut().end();
        self.clear_search_box_quietly();
        self.show_searched_items();
        self.show_search_state();
    }

    /// What the details view lists, for its columns: search results, the
    /// Recycle Bin or a folder.
    pub(super) fn details_listing(&self, uri: &str) -> DetailsListing {
        if self.is_searching() {
            DetailsListing::SearchResults
        } else if same_location(uri, TRASH_URI) {
            DetailsListing::RecycleBin
        } else {
            DetailsListing::Folder
        }
    }

    /// What the empty page says while a search shows nothing.
    pub(super) fn search_empty_state(&self) -> Option<EmptyState> {
        let search = self.imp().search.borrow();
        let report = search.report()?;
        Some(EmptyState::NoMatches(report.empty_message().to_owned()))
    }

    /// What the status bar counts while searching.
    pub(super) fn search_count(&self, shown: u32) -> Option<SearchCount> {
        let search = self.imp().search.borrow();
        search.report().map(|report| report.count(shown))
    }

    /// F5 or Ctrl+R while searching: rescans the first indexed folder
    /// around this one and runs the search again, instead of listing the
    /// folder again (NAV-013). Returns false while nothing is searched.
    pub(super) fn refresh_search(&self) -> bool {
        if !self.is_searching() {
            return false;
        }
        let folder = self.searched_folder().unwrap_or_default();
        let roots = self.context().search_cache().roots();
        let root = related_roots(&roots, &folder).next().map(|root| root.uri.clone());
        if let Some(root) = root {
            let cache = self.context().search_cache().clone();
            glib::spawn_future_local(async move {
                // A refused refresh changes nothing the search shows.
                let _ = cache.refresh(Some(&root)).await;
            });
        }
        self.run_search();
        true
    }
}
