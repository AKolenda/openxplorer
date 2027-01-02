// SPDX-License-Identifier: AGPL-3.0-only
//! The private, metadata-only filename search cache and the service that
//! keeps it up to date.
//!
//! Ports `v2.0.0:desktop/search_index.py` (the SQLite cache),
//! `v2.0.0:desktop/index_service.py` (scans, live updates and the one index owner
//! across processes), `v2.0.0:desktop/local_watch.py` (inotify), the mount-table
//! reading of `v2.0.0:desktop/mount_support.py`, `index_directory` of
//! `v2.0.0:desktop/gio_backend.py` and the cache operations of
//! `v2.0.0:desktop/winspace.py`. The database, `~/.cache/winspace/search.sqlite3`,
//! is shared with the Python app, so both read each other's cache.
//!
//! Privacy and safety rules that hold throughout:
//!
//! - Each indexed folder (a root) is an explicit choice of the user, or a
//!   Quick access pin while "Index pinned folders automatically" is on.
//! - Only names and metadata are stored. No file is opened, no share or
//!   device is mounted, and symlinks and virtual items are never followed.
//! - The cache is a 0600 file in a 0700 directory, checked again on every
//!   open, because paths can reveal private information.
//! - Only a complete scan prunes; a cancelled or offline scan keeps the
//!   earlier results.
//!
//! Every operation blocks on SQLite or the file system, so the app calls
//! them off the main thread (for example with `gio::spawn_blocking`) and
//! passes a `gio::Cancellable` where one is taken. Scans and live updates
//! run on the [`IndexService`]'s own worker thread.
//!
//! | Module | Responsibility | Ports |
//! |---|---|---|
//! | `index` | Opening the database, roots and the cache status | `search_index.py` |
//! | `schema` | The shared tables and their upgrades | `search_index.py` |
//! | `root` | Roots, their status words and the cache status | `search_index.py`, `index_service.py` |
//! | `query` | Searching | `search_index.py` |
//! | `scope` | Which rows a search of one folder reads | |
//! | `hit` | A search hit as a listed item | `app.js` |
//! | `scan` | How scans and live updates write | `search_index.py` |
//! | `requests` | Requests other processes leave for the owner | `search_index.py`, `index_service.py` |
//! | `service` | The coordinator, its worker and ownership | `index_service.py` |
//! | `commands` | What the settings, file operations and sign-in ask | `winspace.py`, `index_service.py` |
//! | `tick` | The coordinator's periodic work | `index_service.py` |
//! | `state` | What the coordinator shares with its worker | `index_service.py` |
//! | `ownership` | Electing one owner across processes | `index_service.py` |
//! | `crawl` | A full scan | `index_service.py` |
//! | `update` | A live update of changed folders | `index_service.py` |
//! | `live` | Searching a folder's tree without the cache (SRCH-035) | Dolphin |
//! | `facets` | Narrowing a search by kind, date and size (SRCH-037, SRCH-043) | Dolphin, Windows |
//! | `syntax` | Options typed into the search box (SRCH-044) | Windows |
//! | `saved` | Searches saved to the sidebar (SRCH-038) | Dolphin |
//! | `contents` | Reading file text for a search of contents, never cached (SRCH-036) | Dolphin |
//! | `limits` | The entry, folder and watch limits | `index_service.py`, `local_watch.py` |
//! | `policy` | What may be indexed, and network roots | `index_service.py` |
//! | `mounts` | The kernel's mount table | `mount_support.py` |
//! | `watch` | inotify watches | `local_watch.py` |
//! | `changes` | What changed in a watched folder since it was read | new |
//! | `tree_watch` | Watching a whole folder tree, for Gallery (HOME-021) | new |
//! | `reader` | Reading one folder through GIO | `gio_backend.py` |
//! | `pins` | Indexing pinned folders (SRCH-040) | new |
//! | `pattern` | The words and wildcards a name must match | `app.js`, Dolphin |
//! | `expression` | Phrases, `AND`, `OR`, `NOT` and the name and extension properties | Windows |
//! | `text` | Folding, display paths and URI containment | `search_index.py` |
//! | `error` | The error of every operation | both |

mod changes;
mod commands;
mod contents;
mod crawl;
mod error;
mod expression;
mod facets;
mod frequent;
mod hit;
mod index;
mod jobs;
mod limits;
mod live;
mod mounts;
#[cfg(test)]
pub(crate) use mounts::parse_mounts;
pub(crate) use mounts::{mount_for_path as mount_holding, read_mounts, read_numbered_mounts, Mount};

/// Reads `text` as a search box's words, and matches it as a wildcard
/// against `name`, for the fuzz targets.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_query(text: &str, name: &str) {
    let _ = expression::parse(text, &|word| word.to_lowercase());
    let _ = pattern::wildcard_matches(text, name);
    for mode in [
        pattern::ExtensionWords::WholeOnly,
        pattern::ExtensionWords::FromStart,
    ] {
        let _ = pattern::wildcard_in_name(text, name, mode);
        let _ = pattern::word_in_name(text, name, mode);
    }
}

/// Reads `table` as `/proc/self/mountinfo`, for the fuzz targets.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_mounts(table: &[u8]) {
    let _ = mounts::parse_mounts(table);
}
mod ownership;
mod pattern;
mod pins;
mod policy;
mod query;
mod reader;
mod requests;
mod root;
mod saved;
mod scan;
mod schema;
mod scope;
mod service;
mod state;
mod syntax;
mod text;
mod tick;
mod tree_watch;
mod update;
mod watch;

#[cfg(test)]
mod cache_tests;
#[cfg(test)]
mod fixtures;
#[cfg(test)]
mod service_tests;

pub use contents::SearchIn;
pub use crawl::UNREADABLE_PREFIX;
pub use error::SearchError;
pub use facets::{
    is_document_type, CalendarDay, DateFacet, FacetMatcher, KindFacet, SearchFacets, SizeFacet,
};
pub use frequent::FrequentIndexing;
pub use index::SearchIndex;
pub use live::{
    is_local_search_folder, matches_by_contents, walk_search, walks_subfolders, LiveSearch, LiveSearchEnd,
};
pub use pattern::{extension_words, is_wildcard, set_extension_words, ExtensionWords, NamePattern};
pub use pins::PinIndexing;
pub use query::{
    SearchHit, SearchQuery, SearchResults, DEFAULT_RESULT_LIMIT, MAX_QUERY_CHARS, MAX_RESULT_LIMIT,
    UNLIMITED_RESULTS,
};
pub use reader::{FolderReader, GioFolderReader};
pub use root::{
    CacheStatus, Caching, HiddenItems, IndexRoot, RootOrigin, RootStatus, ScanGeneration, SearchEngine,
    UpdateMode,
};
pub use saved::{SavedSearch, SavedSearches, MAX_SAVED_SEARCHES};
pub use scan::ListedItem;
pub use service::{AutoIndex, IndexService, IndexSettings};
pub use syntax::{TypedOption, TypedQuery};
pub use text::display_path;
pub use tree_watch::TreeWatch;
