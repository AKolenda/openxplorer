// SPDX-License-Identifier: AGPL-3.0-only
//! Searching the cache.
//!
//! Ports `search` in `v2.0.0:desktop/search_index.py` (SRCH-007 to SRCH-011 and
//! SRCH-017).

use std::cell::RefCell;
use std::time::{Duration, Instant};

use gio::prelude::*;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::Value;
use rusqlite::{Connection, Row};

use super::error::{check_cancelled, SearchError};
use super::expression::Clauses;
use super::index::SearchIndex;
use super::pattern::NamePattern;
use super::root::{HiddenItems, RootStatus, SearchEngine};
use super::scope::{Scope, ScopeRows};
use super::text::{display_path, fold, folder_prefix, is_at_or_below, whole_seconds};
use crate::entry::EntryKind;
use crate::integration::ChooserListing;
use crate::location::normalise_item;
use crate::tags::ColourTags;

/// Longest search text, in characters.
pub const MAX_QUERY_CHARS: usize = 512;

/// Results returned when the caller does not choose a limit.
pub const DEFAULT_RESULT_LIMIT: usize = 500;

/// Most results one search can return, unless it asks for every one.
pub const MAX_RESULT_LIMIT: usize = 2000;

/// The limit of a search that returns every match, as Windows' search has
/// no cap (Settings' "Show all search matches (like Windows)"). The query
/// still runs off the main thread; the caller shows the hits a batch at a
/// time.
pub const UNLIMITED_RESULTS: usize = usize::MAX;

/// Most distinct words of a query that are matched: the terms of its
/// clauses, counted as typed.
const MAX_QUERY_WORDS: usize = 20;

/// Words this long use the trigram index; shorter ones are too short for
/// trigrams and only get the substring check.
const MIN_TRIGRAM_WORD_CHARS: usize = 3;

/// SQLite virtual machine steps between two cancellation checks (SRCH-017).
const STEPS_PER_CANCEL_CHECK: i32 = 4000;

/// What to search for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    /// Words that must all occur in an item's name or parent path, with
    /// the quoted phrases, `AND`, `OR`, `NOT` and the name and extension
    /// properties of Advanced Query Syntax ([`NamePattern`]).
    pub text: String,
    /// Only this folder and its subfolders; `None` for every cached folder
    /// ("All cached folders").
    pub scope: Option<String>,
    /// Most results to return, 1 to [`MAX_RESULT_LIMIT`], or
    /// [`UNLIMITED_RESULTS`] for every one.
    pub limit: usize,
    /// Whether hidden items are returned (the "Hidden items" setting).
    pub hidden_items: HiddenItems,
    /// Apply a file dialog's type filter before limiting the results.
    pub chooser: ChooserListing,
}

impl SearchQuery {
    /// A search of every cached folder for `text`, with the default limit,
    /// leaving out hidden items.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            scope: None,
            limit: DEFAULT_RESULT_LIMIT,
            hidden_items: HiddenItems::Skip,
            chooser: ChooserListing::default(),
        }
    }
}

/// One cached item that matched.
///
/// Results are never virtual and can always be operated on: the index
/// holds no shares, shortcuts or links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    /// The item's URI.
    pub uri: String,
    /// The folder that holds it (the "Folder" column).
    pub parent_uri: String,
    /// Display name.
    pub name: String,
    /// Opens as a folder. A cached regular file never does.
    pub is_dir: bool,
    /// Size in bytes; `None` for folders.
    pub size: Option<u64>,
    /// Modification time in seconds since the epoch.
    pub modified: Option<u64>,
    /// The Type column text.
    pub type_label: String,
    /// What GIO said the item was.
    pub kind: EntryKind,
    /// Hidden by name or by the backend.
    pub is_hidden: bool,
    /// The item's display path, a UNC path for SMB.
    pub path: String,
    /// When the item was cached as it is, in seconds since the epoch: a
    /// scan that finds it unchanged leaves this alone.
    pub cached_at: Option<u64>,
    /// When its root's last complete scan finished.
    pub root_updated: Option<u64>,
    /// Its root's status.
    pub root_status: RootStatus,
    /// The colours it is tagged with ([`crate::tags`]), read on the
    /// search's thread while colour tags are on and the item is on this
    /// computer; `None` otherwise. The cache keeps no tags: setting one
    /// changes no time it watches, so a stored copy would go stale.
    pub colour_tags: Option<ColourTags>,
}

/// The matches of one search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResults {
    /// Folders first, then by name ignoring case.
    pub hits: Vec<SearchHit>,
    /// More items matched than [`SearchResults::limit`].
    pub is_truncated: bool,
    /// The limit that applied.
    pub limit: usize,
    /// How long the search took.
    pub elapsed: Duration,
}

impl SearchIndex {
    /// Searches the enabled roots (`search` in Python). Every word of the
    /// query must occur, ignoring case, in the item's name followed by its
    /// parent path; an empty query matches nothing.
    ///
    /// A running query checks `cancellable` every 4,000 SQLite steps, so a
    /// newer keystroke stops it instead of waiting behind it.
    ///
    /// # Errors
    ///
    /// [`SearchError::QueryTooLong`] for more than [`MAX_QUERY_CHARS`]
    /// characters, [`SearchError::Cancelled`], [`SearchError::Location`]
    /// for an invalid scope, and database errors.
    pub fn search(
        &self,
        query: &SearchQuery,
        cancellable: Option<&gio::Cancellable>,
    ) -> Result<SearchResults, SearchError> {
        if let Some(cancellable) = cancellable {
            check_cancelled(cancellable)?;
        }
        if query.text.chars().count() > MAX_QUERY_CHARS {
            return Err(SearchError::QueryTooLong);
        }
        let scope = query.scope.as_deref().map(normalise_item).transpose()?;
        let limit = if query.limit == UNLIMITED_RESULTS {
            UNLIMITED_RESULTS
        } else {
            query.limit.clamp(1, MAX_RESULT_LIMIT)
        };
        let started = Instant::now();
        let pattern = query_pattern(&query.text);
        if pattern.is_empty() {
            return Ok(SearchResults {
                hits: Vec::new(),
                is_truncated: false,
                limit,
                elapsed: Duration::ZERO,
            });
        }
        let mut connection = self.connect()?;
        let words = pattern.clone();
        let trigrams = match self.engine() {
            SearchEngine::Trigram => trigram_expression(&required_words(words.clauses())),
            SearchEngine::SubstringFallback => None,
        };
        add_match_function(&connection, pattern, query.chooser.clone())?;
        let mut hits = run_cancellable(&mut connection, cancellable, |connection| {
            // One snapshot, so no indexed folder comes between the reads.
            let snapshot = connection.transaction()?;
            let scope = match scope.as_deref() {
                Some(folder) => Some(Scope::choose(&snapshot, folder, trigrams.as_deref())?),
                None => None,
            };
            let plan = QueryPlan::new(
                &words,
                scope.as_ref(),
                query.hidden_items,
                self.engine(),
                limit,
                root_nesting(&snapshot)?,
            );
            read_hits(&snapshot, &plan)
        })?;
        let is_truncated = hits.len() > limit;
        hits.truncate(limit);
        read_colour_tags(&mut hits, cancellable)?;
        Ok(SearchResults {
            hits,
            is_truncated,
            limit,
            elapsed: started.elapsed(),
        })
    }
}

/// How many hits' colour tags are read between checks of the search's
/// cancellable.
const TAGS_BETWEEN_CHECKS: usize = 256;

/// Reads the colour tags of `hits` here, on the search's thread, while
/// colour tags are on, so the window never reads an attribute for them; a
/// newer search, through `cancellable`, stops it.
fn read_colour_tags(
    hits: &mut [SearchHit],
    cancellable: Option<&gio::Cancellable>,
) -> Result<(), SearchError> {
    if !crate::tags::enabled() {
        return Ok(());
    }
    for chunk in hits.chunks_mut(TAGS_BETWEEN_CHECKS) {
        if let Some(cancellable) = cancellable {
            check_cancelled(cancellable)?;
        }
        for hit in chunk {
            hit.colour_tags = crate::tags::load(&hit.uri);
        }
    }
    Ok(())
}

/// The folded pattern of `text`, keeping at most [`MAX_QUERY_WORDS`]
/// terms (`list(dict.fromkeys(fold(text).split()))[:20]` in Python, for
/// plain words). Operators keep their case, since only upper-case `AND`,
/// `OR` and `NOT` are operators.
fn query_pattern(text: &str) -> NamePattern {
    let mut pattern = NamePattern::normalised(text, &fold);
    pattern.keep_terms(MAX_QUERY_WORDS);
    pattern
}

/// Whether an item can be cached twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RootNesting {
    /// No indexed folder is inside another: each item has one row.
    Apart,
    /// An indexed folder is inside another, and both hold its items.
    Nested,
}

/// How the indexed folders that are searched lie to each other.
fn root_nesting(connection: &Connection) -> rusqlite::Result<RootNesting> {
    // A few direct scans avoid sorting small sets and keep early matches
    // cheap. Cap the scans so disjoint roots never cost quadratic time.
    const DIRECT_SCANS: usize = 8;

    let mut statement = connection.prepare("SELECT uri FROM roots WHERE enabled=1")?;
    let roots = statement.query_map((), |row| row.get(0))?;
    let mut roots: Vec<String> = roots.collect::<rusqlite::Result<_>>()?;
    let is_nested = |root: &String| {
        let mut others = roots.iter().filter(|other| *other != root);
        others.any(|other| is_at_or_below(root, other))
    };
    if roots.iter().take(DIRECT_SCANS).any(is_nested) {
        return Ok(RootNesting::Nested);
    }
    if roots.len() <= DIRECT_SCANS {
        return Ok(RootNesting::Apart);
    }

    // Sort with the slash included so "a-" cannot come between "a/"
    // and "a/b/". All children then follow their parent in one block.
    // Distinct URI keys can also differ only by trailing slashes.
    for root in &mut roots {
        *root = folder_prefix(root);
    }
    roots.sort_unstable();
    Ok(if roots.windows(2).any(|pair| pair[1].starts_with(&pair[0])) {
        RootNesting::Nested
    } else {
        RootNesting::Apart
    })
}

/// The SQL of one search and the values bound to it.
struct QueryPlan {
    sql: String,
    values: Vec<Value>,
}

impl QueryPlan {
    /// Builds the statement. Every word and path is bound as a value, never
    /// written into the SQL. The words every match must hold narrow the
    /// rows through the trigram index and `search_text`; then
    /// [`MATCH_FUNCTION`] applies the whole pattern, by the rules the
    /// folder's filter uses.
    fn new(
        pattern: &NamePattern,
        scope: Option<&Scope>,
        hidden_items: HiddenItems,
        engine: SearchEngine,
        limit: usize,
        nesting: RootNesting,
    ) -> Self {
        let mut plan = Self {
            sql: String::new(),
            values: Vec::new(),
        };
        let required = required_words(pattern.clauses());
        let mut conditions = vec!["r.enabled=1".to_owned()];
        match scope.map(|scope| &scope.rows) {
            Some(ScopeRows::Inside(ids) | ScopeRows::Matching(ids)) => {
                plan.values.push(Value::Text(ids.clone()));
                conditions.push("e.id IN (SELECT value FROM json_each(?))".to_owned());
            }
            Some(ScopeRows::All) | None if engine == SearchEngine::Trigram => {
                conditions.extend(plan.trigram_condition(&required));
            }
            Some(ScopeRows::All) | None => {}
        }
        for word in &required {
            conditions.push("instr(e.search_text, ?)>0".to_owned());
            plan.values.push(Value::Text(word.clone()));
        }
        if let Some(scope) = scope.filter(|scope| !matches!(scope.rows, ScopeRows::Inside(_))) {
            conditions.push(plan.scope_condition(scope));
        }
        if hidden_items == HiddenItems::Skip {
            conditions.push("e.hidden=0".to_owned());
        }
        // Last, as it costs the most of each row.
        conditions.push(format!("{MATCH_FUNCTION}(e.name, e.parent, e.is_dir)"));
        // One row more than the limit tells whether results were cut off. A
        // search for every match has no `LIMIT` at all: with one, however
        // high, SQLite sorts in a temporary table rather than with its
        // sorter, which takes several times as long for many matches.
        let limited = if limit == UNLIMITED_RESULTS {
            ""
        } else {
            plan.values
                .push(Value::Integer(sql_integer(limit.saturating_add(1))));
            "LIMIT ?"
        };
        // Grouping gathers and sorts every match in full before the limit
        // applies. Without it only the first matches are ever kept.
        let once_each = match nesting {
            RootNesting::Apart => "",
            RootNesting::Nested => "GROUP BY e.uri",
        };
        plan.sql = format!(
            "SELECT e.uri, e.parent, e.name, e.is_dir, e.size, e.modified, e.type, e.kind, e.hidden, e.seen,
                    r.updated, r.status
             FROM entries e JOIN roots r ON r.uri=e.root
             WHERE {}
             {once_each}
             ORDER BY e.is_dir DESC, e.name COLLATE NOCASE, e.uri
             {limited}",
            conditions.join(" AND "),
        );
        plan
    }

    /// The trigram prefilter for the words long enough to have trigrams;
    /// `None` when there are none.
    fn trigram_condition(&mut self, words: &[String]) -> Option<String> {
        self.values.push(Value::Text(trigram_expression(words)?));
        Some("e.id IN (SELECT rowid FROM names_fts WHERE names_fts MATCH ?)".to_owned())
    }

    /// Limits results to `scope` and everything below it.
    fn scope_condition(&mut self, scope: &Scope) -> String {
        for text in [&scope.folder, &scope.start, &scope.end] {
            self.values.push(Value::Text(text.clone()));
        }
        // The `+` keeps this a test of each row: the rows to read are
        // chosen already ([`ScopeRows`]).
        "(+e.uri=? OR (+e.uri>=? AND +e.uri<?))".to_owned()
    }
}

/// What the trigram index is asked for `words`: those long enough to have
/// trigrams, all of which must occur; `None` when there are none.
///
/// Safety rule "a filename is never query syntax" (SRCH-010): each word
/// is quoted as an FTS5 string, doubling its quotes, and the whole
/// expression is bound as a value.
fn trigram_expression(words: &[String]) -> Option<String> {
    let quoted: Vec<String> = words
        .iter()
        .filter(|word| word.chars().count() >= MIN_TRIGRAM_WORD_CHARS)
        .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
        .collect();
    (!quoted.is_empty()).then(|| quoted.join(" AND "))
}

/// The text every match holds in its name or folder: the one term of
/// each clause that has a single positive word, phrase or name value.
fn required_words(clauses: &Clauses) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for clause in clauses {
        if let [term] = clause.as_slice() {
            if let Some(word) = term.required_text() {
                if !words.iter().any(|known| known == word) {
                    words.push(word.to_owned());
                }
            }
        }
    }
    words
}

/// The SQL function that tells whether a cached item matches the search.
const MATCH_FUNCTION: &str = "ox_matches";

/// Adds [`MATCH_FUNCTION`] to `connection`: whether the folded name, with
/// the folded path of the folder that holds it as `search_text` holds it
/// (SRCH-008), matches `pattern`, as the folder's filter decides.
/// `SQLite`'s own `lower()` and `GLOB` fold ASCII only and read an unclosed
/// `[` differently, so `über*` would miss `Überblick.pdf`.
fn add_match_function(
    connection: &Connection,
    pattern: NamePattern,
    chooser: ChooserListing,
) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    // The items of a folder mostly come one after another, so its path is
    // folded once for all of them.
    let last_parent = RefCell::new((String::new(), String::new()));
    connection.create_scalar_function(MATCH_FUNCTION, 3, flags, move |context| {
        let name = context.get_raw(0).as_str().unwrap_or_default();
        let parent = context.get_raw(1).as_str().unwrap_or_default();
        let mut last_parent = last_parent.borrow_mut();
        if last_parent.0 != parent {
            *last_parent = (parent.to_owned(), fold(&display_path(parent)));
        }
        Ok(pattern.matches_lowercase(&fold(name), &last_parent.1)
            && (context.get::<bool>(2)? || chooser.passes_file(name, None)))
    })
}

/// Runs the search `read`, stopping when `cancellable` is cancelled.
fn run_cancellable(
    connection: &mut Connection,
    cancellable: Option<&gio::Cancellable>,
    read: impl FnOnce(&mut Connection) -> rusqlite::Result<Vec<SearchHit>>,
) -> Result<Vec<SearchHit>, SearchError> {
    if let Some(cancellable) = cancellable {
        let cancellable = cancellable.clone();
        connection.progress_handler(STEPS_PER_CANCEL_CHECK, Some(move || cancellable.is_cancelled()))?;
    }
    let hits = read(connection);
    if cancellable.is_some() {
        // The cache pools its connections, so the handler must not outlive
        // the query: it holds this search's `Cancellable`, and the next
        // operation that borrows the connection would be interrupted once
        // that search was cancelled.
        connection.progress_handler(0, None::<fn() -> bool>)?;
    }
    match (hits, cancellable) {
        // SQLite reports the interruption as its own error; the caller
        // needs to know it was a cancellation.
        (Err(_), Some(cancellable)) if cancellable.is_cancelled() => Err(SearchError::Cancelled),
        (hits, _) => Ok(hits?),
    }
}

/// Runs `plan` and reads every row.
fn read_hits(connection: &Connection, plan: &QueryPlan) -> rusqlite::Result<Vec<SearchHit>> {
    let mut statement = connection.prepare(&plan.sql)?;
    let parameters = rusqlite::params_from_iter(plan.values.iter());
    let hits = statement.query_map(parameters, hit_from_row)?;
    hits.collect()
}

/// Reads one result row.
fn hit_from_row(row: &Row<'_>) -> rusqlite::Result<SearchHit> {
    let uri: String = row.get("uri")?;
    let kind = entry_kind_from_stored(&row.get::<_, String>("kind")?);
    let size: Option<i64> = row.get("size")?;
    Ok(SearchHit {
        path: display_path(&uri),
        is_dir: opens_as_folder(kind, row.get("is_dir")?),
        uri,
        parent_uri: row.get("parent")?,
        name: row.get("name")?,
        size: size.and_then(|size| u64::try_from(size).ok()),
        modified: whole_seconds(row.get("modified")?),
        type_label: row.get("type")?,
        kind,
        is_hidden: row.get("hidden")?,
        cached_at: whole_seconds(row.get("seen")?),
        root_updated: whole_seconds(row.get("updated")?),
        root_status: RootStatus::from_stored(&row.get::<_, String>("status")?),
        colour_tags: None,
    })
}

/// Whether a cached item opens as a folder. The stored kind decides: a
/// regular file, device node or link never does, even if an older row
/// says it is a folder (SRCH-009).
fn opens_as_folder(kind: EntryKind, stored_is_dir: bool) -> bool {
    match kind {
        EntryKind::Directory => true,
        EntryKind::File | EntryKind::Special | EntryKind::Symlink => false,
        EntryKind::Mountable | EntryKind::Shortcut | EntryKind::Unknown => stored_is_dir,
    }
}

/// The kind a stored word names; unknown words are [`EntryKind::Unknown`].
fn entry_kind_from_stored(word: &str) -> EntryKind {
    EntryKind::ALL
        .into_iter()
        .find(|kind| kind.as_str() == word)
        .unwrap_or(EntryKind::Unknown)
}

/// A count as an SQLite integer.
fn sql_integer(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::search::fixtures::{found_names, listed_file, listed_folder, search, ScannedShare, SHARE};
    use crate::search::root::Caching;
    use crate::search::scan::{ListedItem, RunningScan};

    /// A search of every cached folder for `text`, returning at most
    /// `limit` hits.
    fn limited(text: &str, limit: usize) -> SearchQuery {
        SearchQuery {
            limit,
            ..SearchQuery::new(text)
        }
    }

    /// A search for `text` below `scope`.
    fn scoped(text: &str, scope: &str) -> SearchQuery {
        SearchQuery {
            scope: Some(scope.to_owned()),
            ..SearchQuery::new(text)
        }
    }

    /// The kind words of both apps read back as the kind that wrote them;
    /// a word neither app writes reads as [`EntryKind::Unknown`].
    #[test]
    fn stored_kind_words_read_back_as_the_same_kind() {
        for kind in EntryKind::ALL {
            assert_eq!(entry_kind_from_stored(kind.as_str()), kind);
        }
        assert_eq!(entry_kind_from_stored("fifo"), EntryKind::Unknown);
    }

    /// parity: SRCH-008
    #[test]
    fn query_words_are_folded_distinct_and_limited() {
        let words = |text: &str| required_words(query_pattern(text).clauses());
        assert_eq!(words("Bank  bank BANK Report"), ["bank", "report"]);
        assert_eq!(words("a\u{1f}b"), ["a", "b"]);
        let many: Vec<String> = (0..30).map(|number| format!("w{number}")).collect();
        assert_eq!(words(&many.join(" ")).len(), MAX_QUERY_WORDS);
    }

    /// parity: SRCH-008
    #[test]
    fn every_word_must_occur_in_the_name_or_parent_path() {
        let share = ScannedShare::new();
        let reports = format!("{SHARE}/Reports");
        share.store(&[
            listed_file(&reports, "q3-bank.pdf"),
            listed_file(SHARE, "bank.pdf"),
        ]);

        let in_reports = share.found_names("REPORTS bank");
        let everywhere = share.found_names("Bank");

        assert_eq!(in_reports, ["q3-bank.pdf"]);
        assert_eq!(everywhere, ["bank.pdf", "q3-bank.pdf"]);
    }

    /// The cache reads a search as the folder's filter does: quoted
    /// phrases, `AND`, `OR`, `NOT` and the name and extension properties
    /// of Advanced Query Syntax.
    ///
    /// parity: SRCH-047
    #[test]
    fn the_cache_follows_advanced_query_syntax() {
        let share = ScannedShare::new();
        let reports = format!("{SHARE}/Reports");
        share.store(&[
            listed_file(&reports, "Annual report 2026.docx"),
            listed_file(&reports, "Report draft.txt"),
            listed_file(SHARE, "report final.pdf"),
            listed_file(SHARE, "Invoice 1042.pdf"),
            listed_file(SHARE, "annual budget.xlsx"),
        ]);

        assert_eq!(
            share.found_names("\"annual report\""),
            ["Annual report 2026.docx"]
        );
        assert_eq!(
            share.found_names("report NOT draft"),
            ["Annual report 2026.docx", "report final.pdf"]
        );
        assert_eq!(
            share.found_names("budget OR invoice"),
            ["annual budget.xlsx", "Invoice 1042.pdf"]
        );
        assert_eq!(
            share.found_names("ext:pdf"),
            ["Invoice 1042.pdf", "report final.pdf"]
        );
        assert_eq!(share.found_names("name:reports"), Vec::<String>::new());
        assert_eq!(share.found_names("reports NOT ext:docx"), ["Report draft.txt"]);
        assert_eq!(share.found_names("\"\" OR *; DROP TABLE"), Vec::<String>::new());
        assert_eq!(share.found_names("NOT"), Vec::<String>::new());

        let invoices = format!("{SHARE}/Invoices");
        share.store(&[
            listed_folder(SHARE, "Invoices"),
            listed_file(&invoices, "Invoice 2026-014.pdf"),
            listed_file(&invoices, "Invoice 2026-015.pdf"),
        ]);
        assert_eq!(
            share.found_names("invoice OR budget NOT 015"),
            [
                "Invoices",
                "annual budget.xlsx",
                "Invoice 1042.pdf",
                "Invoice 2026-014.pdf"
            ]
        );
    }

    /// parity: SRCH-004
    #[test]
    fn wildcard_words_follow_the_folders_rules_in_the_cache() {
        let share = ScannedShare::new();
        let reports = format!("{SHARE}/Reports");
        share.store(&[
            listed_file(&reports, "Q3-bank.PDF"),
            listed_file(SHARE, "bank.pdf.txt"),
            listed_file(SHARE, "draft.pdf"),
            listed_file(SHARE, "Überblick.pdf"),
            listed_file(SHARE, "straße.txt"),
            listed_file(SHARE, "[draft.txt"),
        ]);

        assert_eq!(
            share.found_names("*.pdf"),
            ["bank.pdf.txt", "draft.pdf", "Q3-bank.PDF", "Überblick.pdf"]
        );
        assert_eq!(share.found_names("reports [!d]*.pdf"), ["Q3-bank.PDF"]);
        assert_eq!(share.found_names("über*"), ["Überblick.pdf"]);
        assert_eq!(share.found_names("straße*"), ["straße.txt"]);
        assert_eq!(share.found_names("[draft*"), ["[draft.txt"]);
    }

    /// parity: SRCH-008
    #[test]
    fn a_query_longer_than_512_characters_is_refused() {
        let share = ScannedShare::new();
        let longest = "é".repeat(MAX_QUERY_CHARS);
        let too_long = "é".repeat(MAX_QUERY_CHARS + 1);

        let accepted = share.index.search(&SearchQuery::new(longest), None);
        let refused = share.index.search(&SearchQuery::new(too_long), None);

        assert!(accepted.is_ok());
        let error = refused.expect_err("513 characters are too many");
        assert_eq!(error.to_string(), "Search must be at most 512 characters.");
    }

    /// parity: SRCH-008
    #[test]
    fn an_empty_query_finds_nothing() {
        let share = ScannedShare::new();
        share.store(&[listed_file(SHARE, "bank.pdf")]);

        let results = share.index.search(&SearchQuery::new(" \t "), None).unwrap();

        assert!(results.hits.is_empty());
        assert!(!results.is_truncated);
        assert_eq!(results.elapsed, Duration::ZERO);
    }

    /// parity: SRCH-009
    #[test]
    fn folders_come_first_then_names_ignoring_case() {
        let share = ScannedShare::new();
        share.store(&[
            listed_file(SHARE, "item b.txt"),
            listed_file(SHARE, "Item a.txt"),
            listed_folder(SHARE, "item z"),
        ]);

        assert_eq!(share.found_names("item"), ["item z", "Item a.txt", "item b.txt"]);
    }

    /// parity: SRCH-009
    #[test]
    fn results_beyond_the_limit_are_cut_off_and_flagged() {
        let share = ScannedShare::new();
        let items: Vec<ListedItem> = ["a", "b", "c"]
            .into_iter()
            .map(|name| listed_file(SHARE, &format!("{name}-report.txt")))
            .collect();
        share.store(&items);

        let cut_off = share.index.search(&limited("report", 2), None).unwrap();
        let complete = share.index.search(&limited("report", 3), None).unwrap();

        assert_eq!(cut_off.hits.len(), 2);
        assert!(cut_off.is_truncated);
        assert_eq!(complete.hits.len(), 3);
        assert!(!complete.is_truncated);
    }

    /// parity: SRCH-009
    #[test]
    fn the_limit_stays_between_1_and_2000() {
        let share = ScannedShare::new();

        let smallest = share.index.search(&limited("report", 0), None).unwrap();
        let largest = share.index.search(&limited("report", 5000), None).unwrap();

        assert_eq!(smallest.limit, 1);
        assert_eq!(largest.limit, MAX_RESULT_LIMIT);
        assert_eq!(SearchQuery::new("report").limit, DEFAULT_RESULT_LIMIT);
    }

    /// A search for every match ("Show all search matches (like
    /// Windows)") returns them all, past the usual most, and says none
    /// were left out.
    #[test]
    fn an_unlimited_search_returns_every_match() {
        let share = ScannedShare::new();
        let items: Vec<ListedItem> = (0..MAX_RESULT_LIMIT + 5)
            .map(|number| listed_file(SHARE, &format!("{number}-report.txt")))
            .collect();
        share.store(&items);

        let all = share
            .index
            .search(&limited("report", UNLIMITED_RESULTS), None)
            .unwrap();

        assert_eq!(all.hits.len(), MAX_RESULT_LIMIT + 5);
        assert!(!all.is_truncated);
        assert_eq!(all.limit, UNLIMITED_RESULTS);
    }

    /// SQLite uses its sorter only without a `LIMIT`, however high; a search
    /// that has a limit still stops there.
    #[test]
    fn only_a_limited_search_has_a_limit() {
        let plan = |limit| {
            QueryPlan::new(
                &query_pattern("report"),
                None,
                HiddenItems::Skip,
                SearchEngine::Trigram,
                limit,
                RootNesting::Apart,
            )
        };

        assert!(!plan(UNLIMITED_RESULTS).sql.contains("LIMIT"));
        assert!(plan(MAX_RESULT_LIMIT).sql.contains("LIMIT ?"));
    }

    /// A hit carries what the search results show: size, time, type and
    /// kind, when it was cached, and its root's state.
    ///
    /// parity: SRCH-009
    #[test]
    fn a_hit_carries_its_metadata_and_root_state() {
        let share = ScannedShare::new();
        share.store(&[listed_file(SHARE, "bank.pdf")]);

        let hit = &search(&share.index, "bank")[0];

        assert_eq!(hit.uri, "smb://nas/share/bank.pdf");
        assert_eq!(hit.size, Some(12));
        assert_eq!(hit.modified, Some(1));
        assert_eq!(hit.type_label, "File");
        assert_eq!(hit.kind, EntryKind::File);
        assert!(!hit.is_hidden);
        assert!(hit.cached_at.is_some());
        assert!(hit.root_updated.is_some());
        assert_eq!(hit.root_status, RootStatus::Ready);
    }

    /// The scope is the folder and its subfolders; a sibling whose name
    /// starts the same is outside it. Without a scope every cached folder
    /// is searched ("All cached folders").
    ///
    /// parity: SRCH-007, SRCH-011
    #[test]
    fn a_scope_limits_results_to_its_folder_and_subfolders() {
        let share = ScannedShare::new();
        let folder = format!("{SHARE}/a");
        let sibling = format!("{SHARE}/ab");
        share.store(&[
            listed_file(&folder, "one.txt"),
            listed_file(&format!("{folder}/deep"), "two.txt"),
            listed_file(&sibling, "three.txt"),
        ]);

        let in_scope = share.index.search(&scoped("txt", &folder), None).unwrap();
        let names: Vec<&str> = in_scope.hits.iter().map(|hit| hit.name.as_str()).collect();

        assert_eq!(names, ["one.txt", "two.txt"]);
        assert_eq!(share.found_names("txt").len(), 3);
    }

    /// The hits of a search of `scope` that reads `rows`, whichever
    /// [`Scope::choose`] would.
    fn read_rows(index: &SearchIndex, query: &SearchQuery, rows: ScopeRows) -> Vec<SearchHit> {
        let folder = query.scope.as_deref().unwrap();
        let scope = Scope::new(folder, rows);
        let connection = index.connect().unwrap();
        let pattern = query_pattern(&query.text);
        let plan = QueryPlan::new(
            &pattern,
            Some(&scope),
            query.hidden_items,
            index.engine(),
            query.limit,
            root_nesting(&connection).unwrap(),
        );
        add_match_function(&connection, pattern, query.chooser.clone()).unwrap();
        read_hits(&connection, &plan).unwrap()
    }

    /// Folders and files with names that sort or read as something else in
    /// a URI, below `root`.
    fn varied_tree(root: &str) -> Vec<ListedItem> {
        let mut items = Vec::new();
        for folder in ["a", "ab", "a b", "a0", "50% [in]", "Über"] {
            let encoded = folder
                .replace('%', "%25")
                .replace(' ', "%20")
                .replace('Ü', "%C3%9C");
            let folder_uri = format!("{root}/{encoded}");
            items.push(ListedItem {
                uri: folder_uri.clone(),
                ..listed_folder(root, folder)
            });
            items.push(listed_folder(&folder_uri, "deep"));
            for name in ["Invoice.pdf", "invoice.txt", "IN", "über.pdf", ".in"] {
                for parent in [folder_uri.clone(), format!("{folder_uri}/deep")] {
                    let mut item = listed_file(&parent, name);
                    item.uri = item.uri.replace('ü', "%C3%BC");
                    item.is_hidden = name.starts_with('.');
                    items.push(item);
                }
            }
        }
        items
    }

    /// Reading a folder's own rows, or the rows its words are found in,
    /// finds the same as testing every row: the folder itself, what is
    /// below it and nothing beside it, once each and with the same copy of
    /// an item cached twice, in the same order and cut off at the same
    /// place.
    ///
    /// parity: SRCH-007, SRCH-009
    #[test]
    fn every_way_to_read_a_folder_finds_the_same() {
        let share = ScannedShare::new();
        let tree = varied_tree(SHARE);
        let inner = format!("{SHARE}/a");
        let store = |root: &str, scan: &RunningScan, items: &[ListedItem]| {
            share.index.store_scanned(root, scan, items).unwrap();
        };
        // Items of the inner root have two copies of different sizes: the
        // outer root's is the older of one half and the newer of the other.
        let (early, late): (Vec<_>, Vec<_>) =
            tree.iter().cloned().enumerate().partition(|(at, _)| at % 2 == 0);
        let items =
            |part: Vec<(usize, ListedItem)>| part.into_iter().map(|(_, item)| item).collect::<Vec<_>>();
        let copies: Vec<ListedItem> = tree
            .iter()
            .filter(|item| item.uri.starts_with(&format!("{inner}/")))
            .map(|item| ListedItem {
                size: item.size.map(|_| 99),
                ..item.clone()
            })
            .collect();
        store(SHARE, &share.generation, &items(early));
        share
            .index
            .configure(&inner, Caching::Enabled, "", HiddenItems::Include)
            .unwrap();
        let scan = share.index.begin_scan(&inner).unwrap();
        store(&inner, &scan, &copies);
        store(SHARE, &share.generation, &items(late));

        let mut scopes: Vec<String> = tree.iter().map(|item| item.uri.clone()).collect();
        scopes.extend([SHARE, "smb://nas", "smb://nas/shar", "file:///"].map(str::to_owned));
        let mut sizes = HashSet::new();
        for text in [
            "i",
            "in",
            "invoice",
            "über",
            "in*",
            "*.pdf",
            "deep",
            "invoice NOT txt",
            "a OR in",
        ] {
            let trigrams = trigram_expression(&required_words(query_pattern(text).clauses()));
            for scope in &scopes {
                for (hidden_items, limit) in [
                    (HiddenItems::Skip, UNLIMITED_RESULTS),
                    (HiddenItems::Include, UNLIMITED_RESULTS),
                    (HiddenItems::Include, 3),
                ] {
                    let query = SearchQuery {
                        limit,
                        hidden_items,
                        ..scoped(text, scope)
                    };
                    let tested = read_rows(&share.index, &query, ScopeRows::All);
                    let connection = share.index.connect().unwrap();
                    let inside = ScopeRows::all_inside(&connection, scope).unwrap();
                    assert_eq!(read_rows(&share.index, &query, inside), tested, "{query:?}");
                    if let Some(trigrams) = &trigrams {
                        let matching = ScopeRows::all_matching(&connection, trigrams).unwrap();
                        assert_eq!(read_rows(&share.index, &query, matching), tested, "{query:?}");
                    }
                    sizes.extend(tested.iter().filter_map(|hit| hit.size));
                }
            }
        }
        assert_eq!(sizes, HashSet::from([12, 99]), "both roots' copies are shown");
    }

    /// parity: SRCH-007
    #[test]
    fn hidden_items_are_found_only_when_shown() {
        let share = ScannedShare::new();
        let mut hidden = listed_file(SHARE, ".bank.pdf");
        hidden.is_hidden = true;
        share.store(&[hidden]);
        let shown = SearchQuery {
            hidden_items: HiddenItems::Include,
            ..SearchQuery::new("bank")
        };

        let with_hidden = share.index.search(&shown, None).unwrap();

        assert!(share.found_names("bank").is_empty());
        assert_eq!(with_hidden.hits[0].name, ".bank.pdf");
        assert!(with_hidden.hits[0].is_hidden);
    }

    /// Words of one or two characters have no trigrams and are matched as
    /// substrings; longer words go through the trigram index first.
    ///
    /// parity: SRCH-010
    #[test]
    fn short_and_long_words_both_match_inside_names() {
        let share = ScannedShare::new();
        share.store(&[listed_file(SHARE, "xy-report.pdf")]);

        assert_eq!(share.found_names("y"), ["xy-report.pdf"]);
        assert_eq!(share.found_names("y-r"), ["xy-report.pdf"]);
        assert_eq!(share.found_names("port.p"), ["xy-report.pdf"]);
    }

    /// A word found only in a name's extension does not find it, as in the
    /// folder's filter; the folder that holds it still may.
    ///
    /// parity: SRCH-004, SRCH-008
    #[test]
    fn a_word_inside_the_extension_alone_finds_nothing() {
        let share = ScannedShare::new();
        share.store(&[
            listed_file(SHARE, "PD - M5753RA - 66873.pdf"),
            listed_file(SHARE, "WO - TM - M5753 - 66873.pdf"),
        ]);

        assert_eq!(share.found_names("pd - m5753"), ["PD - M5753RA - 66873.pdf"]);
        assert_eq!(share.found_names("pdf m5753").len(), 2);
        assert_eq!(share.found_names("df"), Vec::<String>::new());
    }

    /// parity: SRCH-017
    #[test]
    fn a_cancelled_search_does_not_run() {
        let share = ScannedShare::new();
        let cancellable = gio::Cancellable::new();
        cancellable.cancel();

        let result = share.index.search(&SearchQuery::new("bank"), Some(&cancellable));

        assert!(matches!(result, Err(SearchError::Cancelled)));
    }

    /// A query that is already running stops at its next check, every
    /// 4,000 SQLite steps, instead of reading every row first.
    ///
    /// parity: SRCH-017
    #[test]
    fn a_running_search_stops_when_cancelled() {
        let share = ScannedShare::new();
        let items: Vec<ListedItem> = (0..3000)
            .map(|number| listed_file(SHARE, &format!("{number}.pdf")))
            .collect();
        share.store(&items);
        let plan = QueryPlan::new(
            &query_pattern("pd"),
            None,
            HiddenItems::Skip,
            SearchEngine::Trigram,
            2000,
            RootNesting::Apart,
        );
        let mut connection = share.index.connect().unwrap();
        let cancellable = gio::Cancellable::new();

        cancellable.cancel();
        let result = run_cancellable(&mut connection, Some(&cancellable), |connection| {
            read_hits(connection, &plan)
        });

        assert!(matches!(result, Err(SearchError::Cancelled)));
        assert_eq!(found_names(&share.index, "2999.pdf"), ["2999.pdf"]);
    }

    /// parity: SRCH-010
    #[test]
    fn short_words_skip_the_trigram_prefilter() {
        let plan = QueryPlan::new(
            &query_pattern("ab a\"\"\"b\"\"\"c"),
            None,
            HiddenItems::Skip,
            SearchEngine::Trigram,
            10,
            RootNesting::Apart,
        );

        assert_eq!(plan.values[0], Value::Text("\"a\"\"b\"\"c\"".to_owned()));
        assert_eq!(plan.sql.matches("MATCH ?").count(), 1);
    }

    /// parity: SRCH-010
    #[test]
    fn the_substring_fallback_never_uses_the_full_text_table() {
        let plan = QueryPlan::new(
            &query_pattern("report"),
            None,
            HiddenItems::Include,
            SearchEngine::SubstringFallback,
            10,
            RootNesting::Apart,
        );

        assert!(!plan.sql.contains("names_fts"));
        assert!(!plan.sql.contains("e.hidden=0"));
    }

    /// parity: SRCH-009
    #[test]
    fn only_real_folders_open_as_folders() {
        assert!(opens_as_folder(EntryKind::Directory, false));
        assert!(!opens_as_folder(EntryKind::File, true));
        assert!(!opens_as_folder(EntryKind::Special, true));
        assert!(opens_as_folder(EntryKind::Mountable, true));
    }
}
