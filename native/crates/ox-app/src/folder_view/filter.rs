// SPDX-License-Identifier: AGPL-3.0-only
//! Which items of a folder are shown: hidden files and the search box.
//!
//! Matches the filter in `filtered()` in `v2.0.0:desktop/ui/app.js`: hidden items
//! only with "Show hidden files", and every whitespace-separated search term
//! must occur somewhere in the name, ignoring case. A term with the
//! wildcards `*`, `?` or `[ ]` is a pattern, as in Dolphin's filter bar,
//! found within the name as a plain term is, as in Windows 11 File
//! Explorer (SRCH-004, [`NamePattern`]). While searching,
//! the search options narrow the items by kind and date too (SRCH-037,
//! [`SearchFacets`]). In a window that is choosing files for another
//! application, the dialog's type list narrows the files as well, and a
//! folder dialog lists only folders ([`ChooserListing`], INT-032).

use gtk::glib;
use ox_core::entry::Entry;
pub(crate) use ox_core::integration::ChooserListing;
use ox_core::search::{FacetMatcher, NamePattern, SearchFacets};

/// Whether GIO marks an item hidden (a dot file, or one named in its
/// folder's `.hidden` file).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Visibility {
    /// Listed whether or not hidden files are shown.
    Visible,
    /// Listed only with "Show hidden files".
    Hidden,
}

/// The current search text, search options and hidden-file preference.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FilterState {
    /// The search terms; empty while nothing is searched.
    pattern: NamePattern,
    show_hidden: bool,
    /// The search options as chosen.
    facets: SearchFacets,
    /// The search options typed into the box (SRCH-044).
    typed: SearchFacets,
    /// `facets` with their date range worked out when they were chosen.
    facet_matcher: FacetMatcher,
    /// The file dialog's narrowing, in a window choosing files.
    chooser: ChooserListing,
}

impl FilterState {
    /// Sets the search text; returns true when the terms changed.
    pub(crate) fn set_query(&mut self, query: &str) -> bool {
        let pattern = NamePattern::new(query);
        let changed = pattern != self.pattern;
        self.pattern = pattern;
        changed
    }

    /// Whether hidden items are shown.
    pub(crate) fn shows_hidden(&self) -> bool {
        self.show_hidden
    }

    /// Sets whether hidden items are listed; returns true when it changed.
    pub(crate) fn set_show_hidden(&mut self, show_hidden: bool) -> bool {
        let changed = show_hidden != self.show_hidden;
        self.show_hidden = show_hidden;
        changed
    }

    /// Sets the search options chosen and typed, which narrow together;
    /// returns true when they changed. Date ranges are counted from the
    /// local time now.
    pub(crate) fn set_facets(&mut self, facets: SearchFacets, typed: SearchFacets) -> bool {
        let changed = (facets, typed) != (self.facets, self.typed);
        self.facets = facets;
        self.typed = typed;
        self.facet_matcher = facets.matcher_with(&typed, &now());
        changed
    }

    /// Whether `entry` passes the search options.
    pub(crate) fn passes_facets(&self, entry: &Entry) -> bool {
        self.facet_matcher.matches(entry)
    }

    /// Sets the file dialog's narrowing; returns true when it changed.
    pub(crate) fn set_chooser(&mut self, chooser: ChooserListing) -> bool {
        let changed = chooser != self.chooser;
        self.chooser = chooser;
        changed
    }

    /// Whether `entry` passes the file dialog's narrowing.
    pub(crate) fn passes_chooser(&self, entry: &Entry) -> bool {
        self.chooser.passes(entry)
    }

    /// Whether the file dialog, if any, narrows nothing.
    pub(crate) fn passes_every_entry(&self) -> bool {
        self.chooser == ChooserListing::default()
    }

    /// True when a search is active.
    #[cfg(test)]
    pub(crate) fn is_searching(&self) -> bool {
        !self.pattern.is_empty()
    }

    /// Whether anything but hidden files leaves items out: a search, the
    /// search options or a file dialog's narrowing.
    pub(crate) fn narrows(&self) -> bool {
        !self.pattern.is_empty()
            || self.facets != SearchFacets::default()
            || self.typed != SearchFacets::default()
            || self.chooser != ChooserListing::default()
    }

    /// True when an item of `visibility` is listed at all, searched or
    /// not: hidden items only while "Show hidden files" is on.
    pub(crate) fn lists(&self, visibility: Visibility) -> bool {
        self.show_hidden || visibility == Visibility::Visible
    }

    /// Whether an item is shown: it is listed, and `lowercase_name`, its
    /// lower-cased display name, matches every search term.
    pub(crate) fn accepts(&self, lowercase_name: &str, visibility: Visibility) -> bool {
        self.lists(visibility) && self.pattern.matches_lowercase(lowercase_name, "")
    }
}

/// The local time now; the epoch should the clock be unreadable.
fn now() -> glib::DateTime {
    glib::DateTime::now_local()
        .or_else(|_| glib::DateTime::from_unix_utc(0))
        .expect("the Unix epoch is a valid time")
}

#[cfg(test)]
mod tests {
    use ox_core::integration::{FileFilter, FilterPattern};

    use super::*;

    /// An entry called `name`, a folder when `is_dir`.
    fn entry(name: &str, is_dir: bool, content_type: Option<&str>) -> Entry {
        let mut entry = if is_dir {
            crate::test_support::folder_entry(name)
        } else {
            crate::test_support::file_entry(name)
        };
        entry.content_type = content_type.map(str::to_owned);
        entry
    }

    /// parity: INT-032
    #[test]
    fn a_file_dialog_narrows_files_but_never_folders() {
        let images = FileFilter {
            name: "Images".to_owned(),
            patterns: vec![
                FilterPattern::Glob("*.png".to_owned()),
                FilterPattern::MimeType("image/jpeg".to_owned()),
            ],
        };
        let mut filter = FilterState::default();
        assert!(filter.passes_chooser(&entry("notes.txt", false, None)));
        assert!(filter.set_chooser(ChooserListing {
            folders_only: false,
            filter: Some(images)
        }));
        assert!(filter.passes_chooser(&entry("Shot.PNG", false, None)));
        assert!(filter.passes_chooser(&entry("photo", false, Some("image/jpeg"))));
        assert!(!filter.passes_chooser(&entry("notes.txt", false, Some("text/plain"))));
        assert!(filter.passes_chooser(&entry("Pictures", true, None)));
        filter.set_chooser(ChooserListing {
            folders_only: true,
            filter: None,
        });
        assert!(!filter.passes_chooser(&entry("Shot.png", false, None)));
        assert!(filter.passes_chooser(&entry("Pictures", true, None)));
    }

    /// Under Chromium's All Files (`*.*`) a file without a dot in its
    /// name is listed, in the folder as among search results, which ask
    /// the same question.
    ///
    /// parity: INT-032
    #[test]
    fn all_files_lists_a_file_without_a_dot() {
        let all_files = ChooserListing {
            folders_only: false,
            filter: Some(FileFilter {
                name: "All Files".to_owned(),
                patterns: vec![FilterPattern::Glob("*.*".to_owned())],
            }),
        };
        for name in ["start-server", "notes", "report.txt"] {
            assert!(all_files.passes(&entry(name, false, None)), "{name}");
            let typed = entry(name, false, Some("application/x-shellscript"));
            assert!(all_files.passes(&typed), "{name}");
        }
        assert!(all_files.passes(&entry("Plans", true, None)));
    }

    /// A mounted share can report STEP data as plain text, while a
    /// metadata-only walk or an index has just the name.
    ///
    /// parity: INT-032
    #[test]
    fn step_files_match_the_model_filter_even_when_listed_as_text() {
        let listing = |mime: &str| ChooserListing {
            folders_only: false,
            filter: Some(FileFilter {
                name: mime.to_owned(),
                patterns: vec![FilterPattern::MimeType(mime.to_owned())],
            }),
        };
        let models = listing("model/step");
        let part = entry("Part.STEP", false, Some("text/plain"));
        assert!(models.passes(&part));
        assert!(listing("text/plain").passes(&part));
        assert!(models.passes(&entry("Part.stp", false, Some("application/octet-stream"))));
        assert!(!models.passes(&entry("Part.step.bak", false, Some("text/plain"))));
        assert!(!models.passes(&entry("Part.step", false, Some("image/png"))));
    }

    /// A filter searching for `query` with hidden files not shown.
    fn searching(query: &str) -> FilterState {
        let mut filter = FilterState::default();
        filter.set_query(query);
        filter
    }

    /// parity: SRCH-003
    #[test]
    fn every_term_must_match_somewhere() {
        let filter = searching("  Report  2026 ");
        assert!(filter.accepts("quarterly report 2026.docx", Visibility::Visible));
        assert!(!filter.accepts("quarterly report 2025.docx", Visibility::Visible));
    }

    /// parity: SRCH-004
    #[test]
    fn a_wildcard_term_is_found_within_the_name() {
        let filter = searching("*.TXT notes");
        assert!(filter.accepts("notes 10.txt", Visibility::Visible));
        assert!(filter.accepts("notes 10.txt.bak", Visibility::Visible));
        assert!(!filter.accepts("notes 10.md", Visibility::Visible));
        assert!(!filter.accepts("résumé.txt", Visibility::Visible));
        assert!(searching("a?b").accepts("a1b.txt", Visibility::Visible));
    }

    /// parity: SRCH-003, VIEW-023
    #[test]
    fn empty_search_shows_everything_visible() {
        let filter = searching("");
        assert!(filter.accepts("anything", Visibility::Visible));
        assert!(!filter.accepts(".cache", Visibility::Hidden));
        let mut showing_hidden = searching("");
        showing_hidden.set_show_hidden(true);
        assert!(showing_hidden.accepts(".cache", Visibility::Hidden));
    }

    /// parity: VIEW-023
    #[test]
    fn hidden_items_are_listed_only_while_hidden_files_are_shown() {
        let mut filter = searching("report");
        assert!(
            filter.lists(Visibility::Visible),
            "a search does not unlist items"
        );
        assert!(!filter.lists(Visibility::Hidden));
        filter.set_show_hidden(true);
        assert!(filter.lists(Visibility::Hidden));
    }

    #[test]
    fn changes_are_reported_only_when_terms_differ() {
        let mut filter = FilterState::default();
        assert!(filter.set_query("brand"));
        assert!(!filter.set_query(" Brand "));
        assert!(filter.is_searching());
        assert!(filter.set_query(""));
        assert!(!filter.is_searching());
    }
}
