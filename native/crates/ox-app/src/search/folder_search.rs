// SPDX-License-Identifier: AGPL-3.0-only
//! The search one window runs from its search box: what was typed, where
//! it looks, and which run's results may still be shown.
//!
//! Ports the search state of `v2.0.0:desktop/ui/app.js` (`state.query`,
//! `searchScope`, `searchGeneration`, `searchToken`, `searchResults`,
//! `searchBusy`, `searchError`) and the bookkeeping of `queueSearch`,
//! `resetSearch` and `runSearch` (SRCH-002, SRCH-017, SAFE-013). Each edit
//! cancels the running search and starts a new generation; a result that
//! comes back for an older generation is dropped, so a slow search never
//! replaces a newer one.

use std::time::{Duration, Instant};

use gtk::gio;
use gtk::prelude::*;
use ox_core::search::{
    is_local_search_folder, walks_subfolders, IndexRoot, SearchFacets, SearchIn, TypedQuery,
};

use super::removed::RemovedItems;
use super::report::{SearchProgress, SearchReport};
use super::source::{SearchScope, SearchSource};

/// One run of a search that asks the cache.
#[derive(Debug, Clone)]
pub(crate) struct SearchRun {
    /// Only the latest run may show its results.
    generation: u64,
    /// The folder searched.
    pub folder: String,
    /// The words searched for, without surrounding blanks or the options
    /// typed with them.
    pub text: String,
    /// The options typed into the box (SRCH-044).
    pub typed: SearchFacets,
    /// The folder's scope, or every cached folder.
    pub scope: SearchScope,
    /// Where it looks.
    pub source: SearchSource,
    /// Where the cache covers the folder, which a search of contents
    /// does not use but the strip's offer to cache it follows.
    pub coverage: SearchSource,
    /// Whether the text of files is searched too (SRCH-036).
    pub search_in: SearchIn,
    /// Whether a walk of the folder enters its subfolders; not for
    /// Search options > Current folder (SRCH-046).
    pub subfolders: bool,
    /// When the run began.
    pub started: Instant,
    /// Whether the run only brings the shown rows up to date after the
    /// cache or the listing changed, so it keeps them, their selection and
    /// the strip as they are rather than starting over.
    pub refreshes: bool,
    /// Cancelled when a newer edit replaces the run.
    pub cancellable: gio::Cancellable,
}

/// What a change in the cache or the listing asks of the shown search.
#[derive(Debug)]
pub(crate) enum Rerun {
    /// Nothing now: the search does not read the cache, as a walk of the
    /// folder does not, or it is still being asked and is brought up to
    /// date later ([`FolderSearch::rested`]).
    Keep,
    /// Ask the cache again quietly and update the shown rows in place.
    Refresh(SearchRun),
    /// The search would now look elsewhere; run it again from the start.
    Restart,
}

/// A window's search.
#[derive(Debug, Default)]
pub(crate) struct FolderSearch {
    /// The search box's text.
    query: String,
    /// `query` read as words and typed options (SRCH-044).
    typed: TypedQuery,
    /// The scope the strip shows.
    scope: SearchScope,
    /// Only the folder itself is searched, not its subfolders (Search
    /// options > Current folder, SRCH-046).
    current_folder_only: bool,
    /// Whether names or names and contents are searched (SRCH-036); kept
    /// when the search ends, as Dolphin remembers it.
    search_in: SearchIn,
    /// The search options that narrow what is shown (SRCH-037).
    facets: SearchFacets,
    /// Counts edits and runs; see [`SearchRun`].
    generation: u64,
    /// The run asking the cache now.
    running: Option<gio::Cancellable>,
    /// Whether the last run ended so shortly ago that the next one waits.
    rests: bool,
    /// Whether the cache or the listing changed since the last run began,
    /// which the next one shows.
    is_outdated: bool,
    /// What the window reports; `None` while nothing is searched.
    report: Option<SearchReport>,
    /// The rows of the last cached search, shown in place of the listing.
    results: Option<gio::ListStore>,
    /// The items the window deleted while searching here, which the
    /// cache may still hold for a moment.
    removed: RemovedItems,
}

impl FolderSearch {
    /// The search box's text changed to `text` in `folder`, whose indexed
    /// folders are `roots`: the running search stops, its results go, and
    /// the listing is filtered by `text` until the search runs after the
    /// typing pause (`queueSearch`).
    pub(crate) fn edit(&mut self, text: &str, folder: &str, roots: &[IndexRoot]) {
        self.cancel();
        self.results = None;
        text.clone_into(&mut self.query);
        self.typed = TypedQuery::parse(text);
        if !self.is_active() {
            // Clearing the box ends the search: its kind and date go.
            self.facets = SearchFacets::default();
        }
        self.report = self.is_active().then(|| self.searching_report(roots, folder));
    }

    /// Reads the search box's text again, after what it means changed:
    /// Settings' "Colour tags" makes `tag:red` a colour tag or a word, and
    /// takes the Tag option off while colour tags are off.
    pub(crate) fn read_query_again(&mut self) {
        let typed = TypedQuery::parse(&self.query);
        if typed != self.typed {
            // Another search now: the rows found for the old one go.
            self.results = None;
            self.typed = typed;
        }
        if !ox_core::tags::enabled() {
            self.facets.tag = None;
        }
    }

    /// The report of a search of `folder` that has not answered yet.
    fn searching_report(&self, roots: &[IndexRoot], folder: &str) -> SearchReport {
        SearchReport {
            source: self.source(roots, folder),
            coverage: SearchSource::choose(roots, folder, self.scope),
            progress: SearchProgress::Searching,
        }
    }

    /// Stops the search and forgets it, as leaving the folder does
    /// (`resetSearch`, and `searchScope='folder'` in `navigate`).
    pub(crate) fn end(&mut self) {
        self.cancel();
        self.results = None;
        self.query.clear();
        self.typed = TypedQuery::default();
        self.scope = SearchScope::default();
        self.current_folder_only = false;
        self.facets = SearchFacets::default();
        self.report = None;
        self.removed.clear();
    }

    /// The File contents choice stays set when visiting a share, but only
    /// local searches read the files, including after a listing refresh.
    pub(crate) fn search_in_folder(&self, folder: &str) -> SearchIn {
        if self.search_in == SearchIn::NamesAndContents && is_local_search_folder(folder) {
            SearchIn::NamesAndContents
        } else {
            SearchIn::Names
        }
    }

    /// A search of contents walks the folder because the cache holds
    /// names only. Local and SMB trees with only some subfolders cached
    /// are walked whole.
    fn source(&self, roots: &[IndexRoot], folder: &str) -> SearchSource {
        let reads_contents = self.search_in_folder(folder) == SearchIn::NamesAndContents;
        // The cache finds names by their words: options typed alone, as
        // `kind:folder`, are looked for by walking the folder.
        let options_only = self.typed.words.is_empty();
        let walks = reads_contents || options_only;
        let source = if walks && self.scope == SearchScope::ThisFolder {
            SearchSource::CurrentFolder
        } else {
            SearchSource::choose(roots, folder, self.scope)
        };
        if self.current_folder_only && self.scope == SearchScope::ThisFolder {
            // Names are found in the listing; the files' text only by
            // reading them, which a walk of the folder alone does.
            return if reads_contents {
                SearchSource::CurrentFolder
            } else {
                SearchSource::CurrentFolderOnly
            };
        }
        match source {
            SearchSource::CurrentFolder if !walks_subfolders(folder) => SearchSource::CurrentFolderOnly,
            // A cached child does not cover its siblings. Walk the tree
            // so those siblings are searched too (SRCH-007, HOME-035).
            SearchSource::CurrentFolderAndCachedSubfolders if walks_subfolders(folder) => {
                SearchSource::CurrentFolder
            }
            source => source,
        }
    }

    /// Whether something is searched: the box holds more than blanks.
    pub(crate) fn is_active(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// Whether the search waits for the typing pause or for the cache.
    pub(crate) fn is_running(&self) -> bool {
        let progress = self.report.as_ref().map(|report| &report.progress);
        progress == Some(&SearchProgress::Searching)
    }

    /// Whether the shown search asked the cache, so asking it again is
    /// quick.
    pub(crate) fn uses_cache(&self) -> bool {
        self.report
            .as_ref()
            .is_some_and(|report| report.source.uses_cache())
    }

    /// Whether the shown rows are those of a finished walk of the folder.
    pub(crate) fn is_walk_shown(&self) -> bool {
        self.report.as_ref().is_some_and(|report| {
            report.source == SearchSource::CurrentFolder
                && matches!(report.progress, SearchProgress::Shown { .. })
        })
    }

    /// The search box's text.
    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    /// The words searched for, without the options typed with them.
    pub(crate) fn words(&self) -> &str {
        &self.typed.words
    }

    /// The options typed into the box (SRCH-044).
    pub(crate) fn typed_facets(&self) -> SearchFacets {
        self.typed.facets
    }

    /// The scope the strip shows.
    pub(crate) fn scope(&self) -> SearchScope {
        self.scope
    }

    /// Chooses the scope; the caller runs the search again.
    pub(crate) fn set_scope(&mut self, scope: SearchScope) {
        self.scope = scope;
    }

    /// Whether only the folder itself is searched, not its subfolders.
    pub(crate) fn is_current_folder_only(&self) -> bool {
        self.current_folder_only
    }

    /// Searches the folder alone, or with its subfolders; the caller runs
    /// the search again.
    pub(crate) fn set_current_folder_only(&mut self, only: bool) {
        self.current_folder_only = only;
    }

    /// Whether names or names and contents are searched.
    pub(crate) fn search_in(&self) -> SearchIn {
        self.search_in
    }

    /// Chooses what is searched; the caller runs the search again.
    pub(crate) fn set_search_in(&mut self, search_in: SearchIn) {
        self.search_in = search_in;
    }

    /// The search options that narrow what is shown.
    pub(crate) fn facets(&self) -> SearchFacets {
        self.facets
    }

    /// Chooses the search options; the caller filters the rows again.
    pub(crate) fn set_facets(&mut self, facets: SearchFacets) {
        self.facets = facets;
    }

    /// Starts the search of `folder`, with the indexed folders `roots`.
    /// Returns the run that asks the cache, or walks the folder's tree
    /// when no indexed folder is related ([`SearchSource::CurrentFolder`]);
    /// `None` while nothing is searched. Earlier cached results stay until
    /// the run replaces them, so a search that runs again after the cache
    /// changed does not flicker.
    pub(crate) fn begin(&mut self, folder: &str, roots: &[IndexRoot]) -> Option<SearchRun> {
        self.cancel();
        if !self.is_active() {
            self.results = None;
            self.report = None;
            return None;
        }
        let mut report = self.searching_report(roots, folder);
        let (source, coverage) = (report.source, report.coverage);
        if !source.uses_cache() {
            self.results = None;
        }
        if source == SearchSource::CurrentFolderOnly {
            // The filtered listing is the whole search.
            report.progress = SearchProgress::Shown { is_truncated: false };
            self.report = Some(report);
            return None;
        }
        self.report = Some(report);
        Some(self.start_run(folder, source, coverage, false))
    }

    /// Follows a change in the cache, or in the listing a cached search
    /// merges in, with the indexed folders now `roots`. A search that still
    /// looks where it did is not started over: a walk of the folder does
    /// not read the cache, so it goes on, and a cached search asks the
    /// cache again without saying "Searching…" or replacing its rows.
    /// Starting over every few seconds while a folder is indexed reset the
    /// rows under the pointer and dropped the selection.
    ///
    /// A run that is still asking the cache goes on: a folder being indexed
    /// changes the cache about once a second, and a search that takes longer
    /// would never show anything. [`Self::rested`] says when to follow.
    pub(crate) fn rerun(&mut self, folder: &str, roots: &[IndexRoot]) -> Rerun {
        let Some(shown) = self.report.as_ref() else {
            return Rerun::Restart;
        };
        let next = self.searching_report(roots, folder);
        if (shown.source, shown.coverage) != (next.source, next.coverage) {
            return Rerun::Restart;
        }
        if !next.source.uses_cache() {
            return Rerun::Keep;
        }
        if self.running.is_some() || self.rests {
            self.is_outdated = true;
            return Rerun::Keep;
        }
        self.cancel();
        Rerun::Refresh(self.start_run(folder, next.source, next.coverage, true))
    }

    /// Makes the run that may show its results next.
    fn start_run(
        &mut self,
        folder: &str,
        source: SearchSource,
        coverage: SearchSource,
        refreshes: bool,
    ) -> SearchRun {
        let cancellable = gio::Cancellable::new();
        self.running = Some(cancellable.clone());
        SearchRun {
            generation: self.generation,
            folder: folder.to_owned(),
            text: self.typed.words.clone(),
            typed: self.typed.facets,
            scope: self.scope,
            source,
            coverage,
            search_in: self.search_in_folder(folder),
            subfolders: !self.current_folder_only,
            started: Instant::now(),
            refreshes,
            cancellable,
        }
    }

    /// Whether `run` is still the latest run, whose results may be shown.
    pub(crate) fn is_current(&self, run: &SearchRun) -> bool {
        run.generation == self.generation && self.running.is_some()
    }

    /// `run` of a cached search ended: the next one waits for as long as it
    /// took, so following a cache that keeps changing takes half the time at
    /// most. Returns that pause, after which the caller asks
    /// [`Self::rested`].
    pub(crate) fn rest(&mut self, run: &SearchRun) -> Duration {
        self.running = None;
        self.rests = true;
        run.started.elapsed()
    }

    /// The pause after `run` is over. Returns whether the cache or the
    /// listing changed since the run began, so the search has to run again;
    /// never once another run has started.
    pub(crate) fn rested(&mut self, run: &SearchRun) -> bool {
        if run.generation != self.generation {
            return false;
        }
        self.rests = false;
        self.is_outdated
    }

    /// Shows the rows `run` has found so far, which it keeps adding to,
    /// while it goes on.
    pub(crate) fn show_found(&mut self, run: &SearchRun, rows: gio::ListStore) {
        if self.is_current(run) {
            self.results = Some(rows);
        }
    }

    /// Shows `results` of `run`.
    pub(crate) fn finish(&mut self, run: &SearchRun, results: gio::ListStore, is_truncated: bool) {
        self.running = None;
        self.results = Some(results);
        self.report = Some(SearchReport {
            source: run.source,
            coverage: run.coverage,
            progress: SearchProgress::Shown { is_truncated },
        });
    }

    /// Ends `run`, which found nothing past the folder's own matches: the
    /// listing, filtered by the words, stays shown in place of results.
    pub(crate) fn finish_on_listing(&mut self, run: &SearchRun) {
        self.running = None;
        self.results = None;
        self.report = Some(SearchReport {
            source: run.source,
            coverage: run.coverage,
            progress: SearchProgress::Shown { is_truncated: false },
        });
    }

    /// Reports that `run` failed with `message`, showing no rows.
    pub(crate) fn fail(&mut self, run: &SearchRun, message: String) {
        self.running = None;
        self.results = Some(gio::ListStore::new::<crate::folder_view::item::FileItem>());
        self.report = Some(SearchReport {
            source: run.source,
            coverage: run.coverage,
            progress: SearchProgress::Failed(message),
        });
    }

    /// What the window reports, while something is searched.
    pub(crate) fn report(&self) -> Option<&SearchReport> {
        self.report.as_ref()
    }

    /// The rows of the last cached search; `None` while the listing is
    /// shown, filtered.
    pub(crate) fn results(&self) -> Option<&gio::ListStore> {
        self.results.as_ref()
    }

    /// The items at `uris` were deleted or moved to the Recycle Bin while
    /// something is searched: they are remembered, so the cache's later
    /// answers leave them out while they are gone. Returns the rows to
    /// take them out of now, as Windows 11 does (#572), with these items
    /// alone: one removed before may be back, as after Undo.
    pub(crate) fn remove_items(&mut self, uris: &[String]) -> Option<(gio::ListStore, RemovedItems)> {
        if !self.is_active() || uris.is_empty() {
            return None;
        }
        self.removed.add(uris);
        let mut now = RemovedItems::default();
        now.add(uris);
        Some((self.results.clone()?, now))
    }

    /// The items the window removed while searching here.
    pub(crate) fn removed(&self) -> &RemovedItems {
        &self.removed
    }

    /// Cancels the running search and starts a new generation, so its
    /// results are dropped when they arrive.
    fn cancel(&mut self) {
        if let Some(running) = self.running.take() {
            running.cancel();
        }
        self.rests = false;
        self.is_outdated = false;
        self.generation = self.generation.wrapping_add(1);
    }
}

impl Drop for FolderSearch {
    /// Stops the running search when its window goes, so a walk does not
    /// go on reading files for no one.
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder_view::item::FileItem;
    use crate::search::test_roots::enabled_root;

    const FOLDER: &str = "file:///home/demo/Work";

    fn searching(text: &str) -> FolderSearch {
        let mut search = FolderSearch::default();
        search.edit(text, FOLDER, &[]);
        search
    }

    fn empty_results() -> gio::ListStore {
        gio::ListStore::new::<FileItem>()
    }

    /// parity: SRCH-002, SRCH-017, SAFE-013
    #[test]
    fn an_edit_cancels_the_running_search_and_drops_its_results() {
        let mut search = searching("report");
        let run = search
            .begin(FOLDER, &[enabled_root(FOLDER)])
            .expect("an indexed folder asks the cache");

        search.edit("reports", FOLDER, &[enabled_root(FOLDER)]);

        assert!(run.cancellable.is_cancelled());
        assert!(!search.is_current(&run), "a late answer is dropped");
        assert_eq!(search.report().map(SearchReport::caption), Some("Searching…"));
    }

    /// parity: SRCH-003, SRCH-035
    #[test]
    fn a_folder_nobody_indexed_is_filtered_then_walked() {
        let mut search = searching("report");

        let run = search.begin(FOLDER, &[]).expect("the folder's tree is walked");

        assert_eq!(run.source, SearchSource::CurrentFolder);
        assert!(search.results().is_none(), "the listing is shown, filtered");
        search.show_found(&run, empty_results());
        assert!(search.results().is_some(), "the walk's rows replace it");
        search.finish(&run, empty_results(), false);
        let report = search.report().expect("a search is reported");
        assert_eq!(report.caption(), "Current folder + subfolders");
    }

    /// All subfolders searches names from a share root or a folder
    /// inside it, even if only one branch has been indexed.
    ///
    /// parity: SRCH-003, SRCH-007, SRCH-035, SRCH-046
    #[test]
    fn a_step_search_walks_an_uncached_share_and_its_subfolders() {
        for folder in ["smb://server/Projects", "smb://server/Projects/Work"] {
            let branch = enabled_root(&format!("{folder}/Plans"));
            for roots in [&[][..], std::slice::from_ref(&branch)] {
                let mut search = FolderSearch::default();
                search.edit(".step", folder, roots);
                let run = search.begin(folder, roots).expect("the share's tree is walked");
                assert_eq!(run.source, SearchSource::CurrentFolder);
                assert!(run.subfolders);
                assert_eq!(run.text, ".step");
                assert!(search.report().unwrap().offers_to_cache_folder());

                search.set_current_folder_only(true);
                assert!(search.begin(folder, roots).is_none());
                assert!(run.cancellable.is_cancelled());
                let report = search.report().expect("a search is reported");
                assert_eq!(report.caption(), "Current folder only");
                assert_eq!(report.empty_message(), "No items found in this folder.");
            }
        }
    }

    /// A server's list of shares is never walked.
    #[test]
    fn a_server_listing_is_only_filtered() {
        let server = "smb://server/";
        let mut search = FolderSearch::default();
        search.edit("report", server, &[]);
        assert!(search.begin(server, &[]).is_none());
        let report = search.report().expect("a search is reported");
        assert_eq!(report.caption(), "Current folder only");
    }

    /// A File contents choice remembered from a local folder never makes
    /// a share read files or bypass an index that covers the whole folder.
    ///
    /// parity: SRCH-007, SRCH-035, SRCH-036
    #[test]
    fn a_share_searches_names_and_uses_a_covering_cache() {
        let folder = "smb://server/Projects/Work";
        let mut search = FolderSearch::default();
        search.set_search_in(SearchIn::NamesAndContents);
        search.edit(".step", folder, &[]);
        let walk = search.begin(folder, &[]).expect("a live search");
        assert_eq!(walk.source, SearchSource::CurrentFolder);
        assert_eq!(walk.search_in, SearchIn::Names);

        let cached = search
            .begin(folder, &[enabled_root("smb://server/Projects")])
            .expect("a cached search");
        assert_eq!(cached.source, SearchSource::Cache);
        assert_eq!(
            search.search_in(),
            SearchIn::NamesAndContents,
            "kept for local folders"
        );

        search.set_scope(SearchScope::AllCachedFolders);
        let all = search.begin(folder, &[]).expect("a cached search");
        assert_eq!(all.source, SearchSource::Cache);
    }

    /// A change in the cache while a folder nobody indexed is walked, as
    /// indexing another folder makes every few seconds, leaves the walk and
    /// its rows alone.
    ///
    /// parity: SRCH-018, SRCH-035
    #[test]
    fn a_cache_change_leaves_a_walk_of_the_folder_alone() {
        let mut search = searching("report");
        let walk = search.begin(FOLDER, &[]).expect("the folder's tree is walked");
        search.show_found(&walk, empty_results());

        let elsewhere = enabled_root("file:///home/demo/Elsewhere");
        let rerun = search.rerun(FOLDER, std::slice::from_ref(&elsewhere));

        assert!(matches!(rerun, Rerun::Keep), "{rerun:?}");
        assert!(!walk.cancellable.is_cancelled(), "the walk goes on");
        assert!(search.is_current(&walk), "its rows may still be shown");
        search.finish(&walk, empty_results(), false);
        assert!(matches!(search.rerun(FOLDER, &[elsewhere]), Rerun::Keep));
    }

    /// A shown cached search asks the cache again without saying
    /// "Searching…" or dropping the rows on screen.
    ///
    /// parity: SRCH-018
    #[test]
    fn a_cache_change_refreshes_a_cached_search_in_place() {
        let roots = [enabled_root(FOLDER)];
        let mut search = searching("report");
        let first = search.begin(FOLDER, &roots).expect("a cached search");
        let rows = empty_results();
        search.finish(&first, rows.clone(), false);
        let shown = search.report().cloned();

        let Rerun::Refresh(refresh) = search.rerun(FOLDER, &roots) else {
            panic!("a cached search asks the cache again");
        };

        assert!(refresh.refreshes);
        assert!(search.is_current(&refresh));
        assert_eq!(search.report(), shown.as_ref(), "the strip and status stay");
        assert_eq!(search.results(), Some(&rows), "the shown rows stay");
    }

    /// Changes that come while the cache is being asked let the search
    /// answer first, and one refresh follows them all once it has rested.
    ///
    /// parity: SRCH-018
    #[test]
    fn a_running_cached_search_answers_before_it_follows_a_change() {
        let roots = [enabled_root(FOLDER)];
        let mut search = searching("report");
        let first = search.begin(FOLDER, &roots).expect("a cached search");

        assert!(matches!(search.rerun(FOLDER, &roots), Rerun::Keep));
        assert!(!first.cancellable.is_cancelled());
        assert!(search.is_current(&first), "its answer is shown");
        search.rest(&first);
        search.finish(&first, empty_results(), false);
        assert!(matches!(search.rerun(FOLDER, &roots), Rerun::Keep), "it rests");

        assert!(search.rested(&first), "the cache changed since it began");
        let Rerun::Refresh(refresh) = search.rerun(FOLDER, &roots) else {
            panic!("the cache is asked again");
        };
        search.rest(&refresh);
        search.finish(&refresh, empty_results(), false);
        assert!(!search.rested(&refresh), "nothing changed since");
    }

    /// Another query never waits for the running search, nor for its rest,
    /// and a change the old one had to follow is forgotten with it.
    ///
    /// parity: SRCH-002, SRCH-017
    #[test]
    fn a_new_query_stops_a_search_that_had_a_change_to_follow() {
        let roots = [enabled_root(FOLDER)];
        let mut search = searching("report");
        let old = search.begin(FOLDER, &roots).expect("a cached search");
        assert!(matches!(search.rerun(FOLDER, &roots), Rerun::Keep));

        search.edit("reports", FOLDER, &roots);

        assert!(old.cancellable.is_cancelled());
        let new = search.begin(FOLDER, &roots).expect("a cached search");
        assert!(!search.rested(&old));
        search.rest(&new);
        search.finish(&new, empty_results(), false);
        assert!(!search.rested(&new));
    }

    /// A folder that became indexed is searched in the cache from the
    /// start.
    ///
    /// parity: SRCH-018, SRCH-020
    #[test]
    fn a_folder_that_became_indexed_is_searched_again() {
        let mut search = searching("report");
        let walk = search.begin(FOLDER, &[]).expect("the folder's tree is walked");

        let rerun = search.rerun(FOLDER, &[enabled_root(FOLDER)]);

        assert!(matches!(rerun, Rerun::Restart), "{rerun:?}");
        let run = search.begin(FOLDER, &[enabled_root(FOLDER)]).expect("a search");
        assert!(walk.cancellable.is_cancelled());
        assert!(run.source.uses_cache());
        assert!(!run.refreshes);
    }

    /// parity: SRCH-007
    #[test]
    fn the_latest_run_shows_its_results() {
        let mut search = searching("report");
        let run = search
            .begin(FOLDER, &[enabled_root(FOLDER)])
            .expect("a cached search");

        search.finish(&run, empty_results(), true);

        assert!(search.results().is_some());
        let report = search.report().expect("a search is reported");
        assert_eq!(
            report.freshness_note(),
            Some("First 500 results · narrow your search")
        );
        assert!(!search.is_current(&run), "a run finishes once");
    }

    /// parity: SRCH-002
    #[test]
    fn blanks_search_nothing() {
        let mut search = searching("   ");

        assert!(!search.is_active());
        assert!(search.report().is_none());
        assert!(search.begin(FOLDER, &[enabled_root(FOLDER)]).is_none());
    }

    /// parity: SRCH-036
    #[test]
    fn a_search_of_contents_walks_the_folder_even_where_it_is_cached() {
        let mut search = searching("budget");
        search.set_search_in(SearchIn::NamesAndContents);

        let run = search.begin(FOLDER, &[enabled_root(FOLDER)]).expect("a search");

        assert_eq!(run.source, SearchSource::CurrentFolder);
        assert_eq!(run.search_in, SearchIn::NamesAndContents);
        let report = search.report().expect("a search is reported");
        assert!(
            !report.offers_to_cache_folder(),
            "the folder is cached already; the button would switch it off"
        );
        search.end();
        assert_eq!(
            search.search_in(),
            SearchIn::NamesAndContents,
            "the choice is kept"
        );
    }

    #[test]
    fn ending_the_search_forgets_the_scope_and_the_text() {
        let mut search = searching("report");
        search.set_scope(SearchScope::AllCachedFolders);

        search.end();

        assert_eq!(search.query(), "");
        assert_eq!(search.scope(), SearchScope::ThisFolder);
        assert!(search.report().is_none());
    }

    #[test]
    fn a_failed_search_shows_no_rows_and_says_why() {
        let mut search = searching("report");
        let run = search
            .begin(FOLDER, &[enabled_root(FOLDER)])
            .expect("a cached search");

        search.fail(&run, "The search cache is not running.".to_owned());

        let rows = search.results().map(ListModelExt::n_items);
        assert_eq!(rows, Some(0));
        let report = search.report().expect("a search is reported");
        assert_eq!(report.caption(), "The search cache is not running.");
    }
}
