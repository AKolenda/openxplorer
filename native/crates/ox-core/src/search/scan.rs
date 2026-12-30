// SPDX-License-Identifier: AGPL-3.0-only
//! How scans and live updates write to the cache.
//!
//! Ports `begin`, `put_batch`, `finish`, `replace_directory` and
//! `directories` from `v2.0.0:desktop/search_index.py`.
//!
//! Safety rule "only a complete scan prunes" (SRCH-024): each scan has a
//! [`ScanGeneration`]; entries it did not see are deleted only when it
//! finishes with [`ScanOutcome::Complete`]. A cancelled, offline or partly
//! failed scan keeps the earlier results.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::types::{ToSql, ValueRef};
use rusqlite::{OptionalExtension, Statement, Transaction};

use super::error::{check_cancelled, SearchError};
use super::index::{begin_immediate, SearchIndex, MAX_ERROR_CHARS};
use super::root::{HiddenItems, IndexRoot, RootStatus, ScanGeneration};
use super::text::{
    display_path, fold, folder_prefix, is_at_or_below, is_same_folder, parent_uri, truncate_chars, unix_now,
};
use crate::entry::{Entry, EntryKind};
use crate::location::normalise;

/// Longest stored name, in characters.
const MAX_NAME_CHARS: usize = 4096;

/// Rows one statement stores, at most. The full-text index writes a segment
/// of its own for each statement that changes `entries`, since the triggers
/// make `SQLite` guard every one with a savepoint: storing rows one by one
/// took about five times as long. At 13 values a row this stays below the 32,766
/// that one statement may bind.
const ROWS_PER_STATEMENT: usize = 2048;

/// Ids one statement deletes, at most, so its text stays short of the
/// million bytes `SQLite` accepts.
const DELETIONS_PER_STATEMENT: usize = 10_000;

/// Inserts `rows` entries, or updates those the root already has for their
/// URIs.
fn upsert_statement(rows: usize) -> String {
    const COLUMNS: &str =
        "root, uri, parent, name, search_text, is_dir, hidden, size, modified, kind, type, \
        generation, seen";
    const VALUES: &str = "(?,?,?,?,?,?,?,?,?,?,?,?,?)";
    let values = vec![VALUES; rows].join(",");
    format!(
        "INSERT INTO entries({COLUMNS}) VALUES {values}
         ON CONFLICT(root, uri) DO UPDATE SET
            parent=excluded.parent, name=excluded.name, search_text=excluded.search_text,
            is_dir=excluded.is_dir, hidden=excluded.hidden, size=excluded.size, modified=excluded.modified,
            kind=excluded.kind, type=excluded.type, generation=excluded.generation, seen=excluded.seen"
    )
}

/// What the cache holds for an item, to tell whether a scan changes it.
const CACHED_ENTRY: &str = "
    SELECT id, parent, name, search_text, is_dir, hidden, size, modified, kind, type
    FROM entries WHERE root=?1 AND uri=?2";

/// One item of a folder listing, as the index needs it.
///
/// Virtual items (shares and shortcuts, the only ones with a target URI)
/// are never indexed, so no target is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is a separate GIO attribute that the index rules read on its own"
)]
pub struct ListedItem {
    /// The item's URI.
    pub uri: String,
    /// Display name.
    pub name: String,
    /// What GIO says the item is.
    pub kind: EntryKind,
    /// Opens as a folder.
    pub is_dir: bool,
    /// Hidden by name or by the backend.
    pub is_hidden: bool,
    /// A symbolic link; never indexed or followed.
    pub is_symlink: bool,
    /// A share or shortcut rather than a real item; never indexed.
    pub is_virtual: bool,
    /// Size in bytes; `None` for folders.
    pub size: Option<u64>,
    /// Modification time in seconds since the epoch.
    pub modified: Option<u64>,
    /// The Type column text, for example "PDF Document".
    pub type_label: String,
}

impl ListedItem {
    /// Whether the index may store the item at all.
    ///
    /// Safety rule "symlinks and virtual items never enter the index"
    /// (`put_batch` in `search_index.py`, `index_directory` in
    /// `gio_backend.py`): a link or a virtual target could point outside
    /// the folder the user opted in.
    pub(crate) fn is_indexable(&self) -> bool {
        let is_link = self.is_symlink || self.kind == EntryKind::Symlink;
        !is_link && !self.is_virtual
    }
}

impl From<Entry> for ListedItem {
    fn from(entry: Entry) -> Self {
        Self {
            uri: entry.uri,
            name: entry.name,
            kind: entry.kind,
            is_dir: entry.is_dir,
            is_hidden: entry.is_hidden,
            is_symlink: entry.is_symlink,
            is_virtual: entry.is_virtual,
            size: entry.size,
            // The cache keeps unsigned times, 0 for none, as the Python
            // app does, so a date before 1970 is cached as unknown.
            modified: entry.modified.and_then(|seconds| u64::try_from(seconds).ok()),
            type_label: entry.type_label,
        }
    }
}

/// The complete listing of a changed folder.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FolderListing<'a> {
    pub(crate) folder: &'a str,
    /// When the folder itself was last modified, in seconds since the epoch;
    /// `None` when it is not known.
    pub(crate) modified: Option<u64>,
    pub(crate) items: &'a [ListedItem],
    /// The subfolders deleted or moved since the folder was last listed: one
    /// of its name among `items` is a new folder.
    pub(crate) replaced: &'a HashSet<String>,
    /// Whether to store the listing only when the cache holds the folder
    /// itself. Once a root is scanned, one it does not hold is left out, as
    /// a hidden folder is.
    pub(crate) must_be_cached: bool,
}

/// What became of the listing of a changed folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FolderWrite {
    /// It is cached; these folders are new and have to be read next.
    Stored { new_folders: Vec<String> },
    /// The root was cleared, reconfigured or rescanned meanwhile, so the
    /// listing does not belong to what is cached now.
    Discarded,
    /// The cache does not hold the folder itself: reading its parent tells
    /// whether it should.
    NotCached,
}

/// How a scan ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScanOutcome {
    /// Every folder was read: entries the scan did not see are pruned.
    Complete,
    /// Cancelled, offline or partly unreadable: earlier results are kept.
    Incomplete {
        /// Why, shown in the Search settings.
        error: String,
    },
}

/// A scan of one root that has begun.
///
/// An item the scan finds as it is cached already is not written again, so
/// scanning an unchanged folder, as every start of the app does, writes
/// next to nothing. Its row keeps the generation of the scan that stored
/// it; the scan remembers it here, so that finishing does not prune it.
#[derive(Debug)]
pub(crate) struct RunningScan {
    generation: ScanGeneration,
    /// Whether the root had cached entries when the scan began. Without
    /// any, no item is looked up before it is stored.
    had_entries: bool,
    /// The ids of the rows found unchanged.
    unchanged: RefCell<Vec<i64>>,
}

/// One `entries` row, ready to store.
struct StoredEntry<'a> {
    uri: String,
    parent: String,
    item: &'a ListedItem,
}

/// The text a scan or update matches words against, folded once per
/// folder: the items of one folder come one after another.
#[derive(Default)]
struct FolderText {
    parent: String,
    /// The folded display path of `parent`, after a space.
    folded: String,
}

impl FolderText {
    /// `search_text` of the item `name` in `parent`: words can match folder
    /// names in the path (SRCH-008). The path starts with a slash or a
    /// backslash, which no character before it combines with, so folding
    /// the two parts apart gives what folding them together does.
    fn search_text(&mut self, name: &str, parent: &str) -> String {
        if self.folded.is_empty() || self.parent != parent {
            parent.clone_into(&mut self.parent);
            self.folded = fold(&format!(" {}", display_path(parent)));
        }
        let mut text = fold(name);
        text.push_str(&self.folded);
        text
    }
}

/// The values one row stores, apart from its root, generation and time.
struct EntryColumns<'a> {
    entry: &'a StoredEntry<'a>,
    name: &'a str,
    search_text: String,
    size: Option<i64>,
    modified: f64,
}

impl<'a> StoredEntry<'a> {
    /// The row for `item` in `parent`.
    fn new(uri: String, parent: String, item: &'a ListedItem) -> Self {
        Self { uri, parent, item }
    }

    /// The values the row stores.
    fn columns(&'a self, folder: &mut FolderText) -> EntryColumns<'a> {
        let name = truncate_chars(&self.item.name, MAX_NAME_CHARS);
        #[expect(clippy::cast_precision_loss, reason = "seconds since 1970 fit an f64 exactly")]
        let modified = self.item.modified.unwrap_or_default() as f64;
        EntryColumns {
            entry: self,
            name,
            search_text: folder.search_text(name, &self.parent),
            size: self.item.size.and_then(|size| i64::try_from(size).ok()),
            modified,
        }
    }
}

impl EntryColumns<'_> {
    /// The id of the row `root` has for the item when it holds exactly
    /// these values already.
    fn unchanged_row(&self, cached: &mut Statement<'_>, root: &str) -> rusqlite::Result<Option<i64>> {
        let mut rows = cached.query((root, &self.entry.uri))?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let item = self.entry.item;
        let holds = |column: usize, text: &str| -> rusqlite::Result<bool> {
            Ok(row.get_ref(column)? == ValueRef::Text(text.as_bytes()))
        };
        let is_unchanged = holds(1, &self.entry.parent)?
            && holds(2, self.name)?
            && holds(3, &self.search_text)?
            && row.get::<_, bool>(4)? == item.is_dir
            && row.get::<_, bool>(5)? == item.is_hidden
            && row.get::<_, Option<i64>>(6)? == self.size
            && row.get::<_, f64>(7)?.to_bits() == self.modified.to_bits()
            && holds(8, item.kind.as_str())?
            && holds(9, &item.type_label)?;
        is_unchanged.then(|| row.get(0)).transpose()
    }

    /// Binds the row's values for `root` to `upsert`, which takes them from
    /// parameter `first` on, and returns the parameter after them.
    fn bind(
        &self,
        upsert: &mut Statement<'_>,
        first: usize,
        root: &str,
        generation: &str,
        seen: f64,
    ) -> rusqlite::Result<usize> {
        let item = self.entry.item;
        let values: [&dyn ToSql; 13] = [
            &root,
            &self.entry.uri,
            &self.entry.parent,
            &self.name,
            &self.search_text,
            &item.is_dir,
            &item.is_hidden,
            &self.size,
            &self.modified,
            &item.kind.as_str(),
            &item.type_label,
            &generation,
            &seen,
        ];
        for (offset, value) in values.into_iter().enumerate() {
            upsert.raw_bind_parameter(first + offset, value)?;
        }
        Ok(first + values.len())
    }
}

/// Inserts or updates `rows` for `root`, as many to a statement as fit.
fn upsert_rows(
    transaction: &Transaction<'_>,
    root: &str,
    generation: &ScanGeneration,
    rows: &[EntryColumns<'_>],
) -> rusqlite::Result<()> {
    let seen = unix_now();
    for rows in rows.chunks(ROWS_PER_STATEMENT) {
        let mut upsert = transaction.prepare(&upsert_statement(rows.len()))?;
        let mut parameter = 1;
        for row in rows {
            parameter = row.bind(&mut upsert, parameter, root, generation.as_str(), seen)?;
        }
        upsert.raw_execute()?;
    }
    Ok(())
}

impl SearchIndex {
    /// Starts a scan of `root`: a new generation, status "Indexing".
    ///
    /// # Errors
    ///
    /// [`SearchError::NotEnabled`] when `root` is not an enabled root, and
    /// database errors.
    pub(crate) fn begin_scan(&self, root: &str) -> Result<RunningScan, SearchError> {
        let generation = ScanGeneration::new();
        let connection = self.connect()?;
        let had_entries: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM entries WHERE root=?1)",
            [root],
            |row| row.get(0),
        )?;
        let changed = connection.execute(
            "UPDATE roots SET generation=?1, status=?2, scanned=0, error='' WHERE uri=?3 AND enabled=1",
            (generation.as_str(), RootStatus::Indexing.as_str(), root),
        )?;
        if changed != 1 {
            return Err(SearchError::NotEnabled);
        }
        Ok(RunningScan {
            generation,
            had_entries,
            unchanged: RefCell::default(),
        })
    }

    /// Stores a batch `scan` read below `root`, and returns how many
    /// entries the cache now holds of it: none once a newer scan started or
    /// the root was disabled (`put_batch` in Python). An entry cached as it
    /// was read is left as it is.
    ///
    /// # Errors
    ///
    /// [`SearchError::Location`] for an item URI that does not normalise,
    /// and database errors.
    pub(crate) fn store_scanned(
        &self,
        root: &str,
        scan: &RunningScan,
        items: &[ListedItem],
    ) -> Result<usize, SearchError> {
        let generation = &scan.generation;
        let entries = entries_below(root, items)?;
        if scan.had_entries {
            // Before the write lock is taken: the disk may take a moment.
            self.read_ahead();
        }
        let mut connection = self.connect()?;
        let transaction = begin_immediate(&mut connection)?;
        // Safety rule "only the current scan writes": a scan that a newer
        // one replaced, or whose root was disabled, stores nothing.
        if current_generation(&transaction, root)?.as_deref() != Some(generation.as_str()) {
            return Ok(0);
        }
        let mut folder = FolderText::default();
        let mut unchanged = Vec::new();
        let mut changed = Vec::new();
        let mut cached = transaction.prepare(CACHED_ENTRY)?;
        for entry in &entries {
            let columns = entry.columns(&mut folder);
            if scan.had_entries {
                if let Some(id) = columns.unchanged_row(&mut cached, root)? {
                    unchanged.push(id);
                    continue;
                }
            }
            changed.push(columns);
        }
        drop(cached);
        upsert_rows(&transaction, root, generation, &changed)?;
        let stored = i64::try_from(entries.len()).unwrap_or(i64::MAX);
        transaction.execute("UPDATE roots SET scanned=scanned+?1 WHERE uri=?2", (stored, root))?;
        transaction.commit()?;
        scan.unchanged.borrow_mut().append(&mut unchanged);
        Ok(entries.len())
    }

    /// Ends `scan` of `root`. A superseded scan changes nothing.
    ///
    /// # Errors
    ///
    /// Database errors.
    pub(crate) fn finish_scan(
        &self,
        root: &str,
        scan: &RunningScan,
        outcome: &ScanOutcome,
    ) -> Result<(), SearchError> {
        let generation = &scan.generation;
        let mut connection = self.connect()?;
        let transaction = begin_immediate(&mut connection)?;
        if current_generation(&transaction, root)?.as_deref() != Some(generation.as_str()) {
            return Ok(());
        }
        match outcome {
            // Safety rule "only a complete scan prunes" (SRCH-024): what
            // this scan did not see is gone only when it read everything.
            ScanOutcome::Complete => {
                prune_unseen(&transaction, root, scan)?;
                transaction.execute(
                    "UPDATE roots SET updated=?1, status=?2, error='' WHERE uri=?3",
                    (unix_now(), RootStatus::Ready.as_str(), root),
                )?;
            }
            ScanOutcome::Incomplete { error } => {
                transaction.execute(
                    "UPDATE roots SET status=?1, error=?2 WHERE uri=?3",
                    (
                        RootStatus::Incomplete.as_str(),
                        truncate_chars(error, MAX_ERROR_CHARS),
                        root,
                    ),
                )?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// Makes the cached children of a folder exactly those of `listing` and
    /// returns the folders among them that were not cached as folders before,
    /// for the caller to read next (`replace_directory` in Python).
    ///
    /// Safety rule "never prune after a failed read": the caller passes
    /// only a complete listing. A deleted or renamed folder, or one that
    /// became a file, loses its cached descendants; the files themselves
    /// are never touched. Items outside `root` or not directly in the folder
    /// are ignored. A listing whose root was cleared, reconfigured or
    /// rescanned while it was read is discarded inside the transaction.
    ///
    /// # Errors
    ///
    /// [`SearchError::Location`] for an item URI that does not normalise,
    /// and database errors.
    pub(crate) fn replace_folder_contents(
        &self,
        root: &IndexRoot,
        listing: &FolderListing<'_>,
        cancellable: &gio::Cancellable,
    ) -> Result<FolderWrite, SearchError> {
        let FolderListing { folder, items, .. } = *listing;
        let children = children_of(&root.uri, folder, items)?;
        let mut connection = self.connect()?;
        let transaction = begin_immediate(&mut connection)?;
        check_cancelled(cancellable)?;
        if let Some(refused) = refused_write(&transaction, root, folder, listing.must_be_cached)? {
            return Ok(refused);
        }
        let mut cached = cached_children(&transaction, &root.uri, folder)?;
        let replaced = listing.replaced.iter();
        let replaced = replaced.filter(|uri| cached.remove(*uri).is_some());
        delete_subtrees(&transaction, &root.uri, replaced.map(String::as_str))?;
        store_children(&transaction, root, folder, &children, &cached)?;
        store_modified(&transaction, &root.uri, folder, listing.modified)?;
        check_cancelled(cancellable)?;
        transaction.commit()?;
        let new_folders = children
            .into_iter()
            .filter(|(uri, item)| item.is_dir && cached.get(uri) != Some(&true))
            .map(|(uri, _)| uri)
            .collect();
        Ok(FolderWrite::Stored { new_folders })
    }

    /// [`SearchIndex::replace_folder_contents`] for the files at `changed`
    /// only: `items` are those of them that are there now. The rest of
    /// `folder` stays as it is cached, except that it was last `modified`
    /// then, as in [`FolderListing::modified`].
    ///
    /// # Errors
    ///
    /// As [`SearchIndex::replace_folder_contents`].
    pub(crate) fn replace_files(
        &self,
        root: &IndexRoot,
        folder: &str,
        modified: Option<u64>,
        changed: &[String],
        items: &[ListedItem],
        cancellable: &gio::Cancellable,
    ) -> Result<FolderWrite, SearchError> {
        let children = children_of(&root.uri, folder, items)?;
        let mut connection = self.connect()?;
        let transaction = begin_immediate(&mut connection)?;
        check_cancelled(cancellable)?;
        if let Some(refused) = refused_write(&transaction, root, folder, true)? {
            return Ok(refused);
        }
        let mut cached = HashMap::new();
        let mut find = transaction.prepare("SELECT is_dir FROM entries WHERE root=?1 AND uri=?2")?;
        for uri in changed {
            let found = find.query_row((&root.uri, uri), |row| row.get(0));
            if let Some(is_dir) = found.optional()? {
                cached.insert(uri.clone(), is_dir);
            }
        }
        drop(find);
        store_children(&transaction, root, folder, &children, &cached)?;
        store_modified(&transaction, &root.uri, folder, modified)?;
        check_cancelled(cancellable)?;
        transaction.commit()?;
        Ok(FolderWrite::Stored {
            new_folders: Vec::new(),
        })
    }

    /// Up to `limit` cached folders of `root` whose URIs sort after `after`,
    /// for the next batch of network checks (`directories` in Python).
    ///
    /// # Errors
    ///
    /// Database errors.
    pub(crate) fn cached_folders_after(
        &self,
        root: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<String>, SearchError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let connection = self.connect()?;
        let mut statement = connection
            .prepare("SELECT uri FROM entries WHERE root=?1 AND is_dir=1 AND uri>?2 ORDER BY uri LIMIT ?3")?;
        let folders = statement.query_map((root, after, limit), |row| row.get(0))?;
        Ok(folders.collect::<rusqlite::Result<_>>()?)
    }
}

/// Why nothing may be stored of `folder`, or `None` when it may. See
/// [`FolderListing::must_be_cached`].
///
/// A clear, reconfiguration or new scan may have happened during the
/// listing, or while this writer waited for `SQLite`, so this checks the state
/// the listing belongs to under the same lock as its replacement.
fn refused_write(
    transaction: &Transaction<'_>,
    root: &IndexRoot,
    folder: &str,
    must_be_cached: bool,
) -> rusqlite::Result<Option<FolderWrite>> {
    let is_current: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM roots
         WHERE uri=?1 AND enabled=1 AND generation=?2 AND include_hidden=?3)",
        (
            &root.uri,
            root.generation.as_ref().map(ScanGeneration::as_str),
            root.hidden_items == HiddenItems::Include,
        ),
        |row| row.get(0),
    )?;
    if !is_current {
        return Ok(Some(FolderWrite::Discarded));
    }
    if !must_be_cached {
        return Ok(None);
    }
    let is_cached: bool = transaction.query_row(
        "SELECT ?1=?2 OR EXISTS(SELECT 1 FROM entries WHERE root=?1 AND uri=?2 AND is_dir=1)",
        (&root.uri, folder),
        |row| row.get(0),
    )?;
    Ok((!is_cached).then_some(FolderWrite::NotCached))
}

/// Replaces the rows `cached`, by URI and with whether each was a folder, by
/// `children` of `folder`. A child stored as it is already is left alone.
fn store_children(
    transaction: &Transaction<'_>,
    root: &IndexRoot,
    folder: &str,
    children: &BTreeMap<String, &ListedItem>,
    cached: &HashMap<String, bool>,
) -> rusqlite::Result<()> {
    let Some(generation) = &root.generation else {
        return Ok(());
    };
    let root = root.uri.as_str();
    let gone = cached.iter().filter(|(uri, was_folder)| {
        let still_a_folder = children.get(*uri).is_some_and(|item| item.is_dir);
        !children.contains_key(*uri) || (**was_folder && !still_a_folder)
    });
    delete_subtrees(transaction, root, gone.map(|(uri, _)| uri.as_str()))?;
    let entries: Vec<StoredEntry<'_>> = children
        .iter()
        .map(|(uri, item)| StoredEntry::new(uri.clone(), folder.to_owned(), item))
        .collect();
    let mut folder_text = FolderText::default();
    let mut changed = Vec::new();
    let mut statement = transaction.prepare(CACHED_ENTRY)?;
    for entry in &entries {
        let columns = entry.columns(&mut folder_text);
        // An unchanged item is not written again, as in a scan.
        let may_be_unchanged = cached.contains_key(&entry.uri);
        if !may_be_unchanged || columns.unchanged_row(&mut statement, root)?.is_none() {
            changed.push(columns);
        }
    }
    drop(statement);
    upsert_rows(transaction, root, generation, &changed)?;
    transaction.execute("UPDATE roots SET last_event=?1 WHERE uri=?2", (unix_now(), root))?;
    Ok(())
}

/// Stores when the cached `folder` itself was last modified. That changes
/// with what is in it, and no event says so where the folder is listed.
fn store_modified(
    transaction: &Transaction<'_>,
    root: &str,
    folder: &str,
    modified: Option<u64>,
) -> rusqlite::Result<()> {
    let Some(modified) = modified else {
        return Ok(());
    };
    #[expect(clippy::cast_precision_loss, reason = "seconds since 1970 fit an f64 exactly")]
    let modified = modified as f64;
    transaction.execute(
        "UPDATE entries SET modified=?1 WHERE root=?2 AND uri=?3 AND is_dir=1 AND modified<>?1",
        (modified, root, folder),
    )?;
    Ok(())
}

/// The rows for the indexable items strictly below `root`.
fn entries_below<'a>(root: &str, items: &'a [ListedItem]) -> Result<Vec<StoredEntry<'a>>, SearchError> {
    let mut entries = Vec::new();
    for item in items.iter().filter(|item| item.is_indexable()) {
        let uri = normalise(&item.uri)?;
        if uri == root || !is_at_or_below(&uri, root) {
            continue;
        }
        let parent = parent_uri(&uri);
        entries.push(StoredEntry::new(uri, parent, item));
    }
    Ok(entries)
}

/// The indexable items directly in `folder` below `root`, by canonical
/// URI. A later item with the same URI replaces an earlier one.
fn children_of<'a>(
    root: &str,
    folder: &str,
    items: &'a [ListedItem],
) -> Result<BTreeMap<String, &'a ListedItem>, SearchError> {
    let mut children = BTreeMap::new();
    for item in items.iter().filter(|item| item.is_indexable()) {
        let uri = normalise(&item.uri)?;
        let is_in_root = uri != root && is_at_or_below(&uri, root);
        if is_in_root && is_same_folder(&parent_uri(&uri), folder) {
            children.insert(uri, item);
        }
    }
    Ok(children)
}

/// The generation of `root` while it is enabled; `None` when it is
/// missing or disabled. An enabled root that was never scanned has the
/// empty generation.
fn current_generation(transaction: &Transaction<'_>, root: &str) -> rusqlite::Result<Option<String>> {
    transaction
        .query_row(
            "SELECT generation FROM roots WHERE uri=?1 AND enabled=1",
            [root],
            |row| row.get(0),
        )
        .optional()
}

/// Deletes the entries of `root` that `scan` did not see: those of an
/// earlier generation it did not find unchanged.
fn prune_unseen(transaction: &Transaction<'_>, root: &str, scan: &RunningScan) -> rusqlite::Result<()> {
    let mut unchanged = scan.unchanged.borrow_mut();
    unchanged.sort_unstable();
    let mut statement = transaction.prepare("SELECT id FROM entries WHERE root=?1 AND generation<>?2")?;
    let earlier = statement.query_map((root, scan.generation.as_str()), |row| row.get::<_, i64>(0))?;
    let mut unseen = Vec::new();
    for id in earlier {
        let id = id?;
        if unchanged.binary_search(&id).is_err() {
            unseen.push(id);
        }
    }
    delete_rows(transaction, &unseen)
}

/// Deletes the entries with these `ids`, as few statements as fit: each
/// one costs a savepoint, as [`ROWS_PER_STATEMENT`] says.
fn delete_rows(transaction: &Transaction<'_>, ids: &[i64]) -> rusqlite::Result<()> {
    for ids in ids.chunks(DELETIONS_PER_STATEMENT) {
        let ids: Vec<String> = ids.iter().map(i64::to_string).collect();
        transaction.execute(
            &format!("DELETE FROM entries WHERE id IN ({})", ids.join(",")),
            (),
        )?;
    }
    Ok(())
}

/// The cached children of `folder`, with whether each was a folder.
fn cached_children(
    transaction: &Transaction<'_>,
    root: &str,
    folder: &str,
) -> rusqlite::Result<HashMap<String, bool>> {
    let mut statement = transaction.prepare("SELECT uri, is_dir FROM entries WHERE root=?1 AND parent=?2")?;
    let children = statement.query_map((root, folder), |row| Ok((row.get(0)?, row.get(1)?)))?;
    children.collect()
}

/// Deletes the cached entries `uris` and everything cached below them.
fn delete_subtrees<'a>(
    transaction: &Transaction<'_>,
    root: &str,
    uris: impl Iterator<Item = &'a str>,
) -> rusqlite::Result<()> {
    // '/' is followed by '0' in SQLite's binary text order. This half-open
    // range therefore contains exactly the descendants, including encoded
    // and Unicode names, while using the existing (root, uri) index. A
    // substr predicate scanned the whole root for every removed child.
    let mut find = transaction.prepare(
        "SELECT id FROM entries WHERE root=?1 AND uri=?2
         UNION ALL SELECT id FROM entries WHERE root=?1 AND uri>=?3 AND uri<?4",
    )?;
    let mut ids = Vec::new();
    for uri in uris {
        let end = format!("{}0", uri.trim_end_matches('/'));
        let found = find.query_map((root, uri, folder_prefix(uri), end), |row| row.get(0))?;
        for id in found {
            ids.push(id?);
        }
    }
    delete_rows(transaction, &ids)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::*;
    use crate::search::fixtures::{listed_file, ScannedShare, SHARE};

    /// Removing one child must not visit every other cached item. Count
    /// SQLite work instead of elapsed time so slow CI machines can verify
    /// that the URI index bounds the deletion.
    #[test]
    fn pruning_a_small_subtree_does_not_scan_unrelated_entries() {
        let share = ScannedShare::new();
        let items: Vec<_> = (0..4096)
            .map(|number| listed_file(SHARE, &format!("report-{number}.txt")))
            .collect();
        share.store(&items);
        let mut connection = share.index.connect().unwrap();
        let steps = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&steps);
        connection
            .progress_handler(
                1000,
                Some(move || {
                    observed.fetch_add(1000, Ordering::Relaxed);
                    false
                }),
            )
            .unwrap();
        let transaction = begin_immediate(&mut connection).unwrap();

        delete_subtrees(&transaction, SHARE, std::iter::once(items[0].uri.as_str())).unwrap();

        let used = steps.load(Ordering::Relaxed);
        assert!(used < 10_000, "deleting one cached file took {used} SQLite steps");
        transaction.commit().unwrap();
        assert!(share.found_names("report-0.txt").is_empty());
    }
}
