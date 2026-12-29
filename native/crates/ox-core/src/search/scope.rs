// SPDX-License-Identifier: AGPL-3.0-only
//! Which rows a search limited to a folder reads.
//!
//! The database can list a folder's rows, or the rows that hold the
//! search's words, or read every row. Which is least depends on the folder
//! and the words: a small folder in a large index holds far fewer rows than
//! the index, and a rare word fewer than a large folder.

use rusqlite::{Connection, Rows};

use super::text::folder_prefix;

/// The folder a search is limited to, and the rows read to search it.
pub(super) struct Scope {
    /// The folder itself.
    pub(super) folder: String,
    /// What the URI of everything inside it starts with.
    pub(super) start: String,
    /// The first text after everything that starts so: '/' is followed by
    /// '0' in SQLite's binary text order.
    pub(super) end: String,
    /// The rows to read.
    pub(super) rows: ScopeRows,
}

/// The rows a search limited to a folder reads. A list is the IDs as a JSON
/// array, which SQLite reads in the order of the table, as it does for
/// every other search: of an item cached twice, the same copy is shown.
pub(super) enum ScopeRows {
    /// The folder's own rows, listed from the index over `(root, uri)`.
    Inside(String),
    /// The rows the trigram index finds, which must be tested for the
    /// folder: they are few beside the folder's.
    Matching(String),
    /// Every row, or every one the trigram index finds, tested for the
    /// folder: it holds much of the index, and looking each of its rows up
    /// takes longer.
    All,
}

/// The IDs of the rows in a folder: ?1 is the folder, ?2 and ?3 the range
/// of what is inside it.
const ROWS_INSIDE: &str = "
    SELECT e.id FROM roots r CROSS JOIN entries e
    WHERE r.enabled=1 AND e.root=r.uri AND e.uri=?1
    UNION ALL
    SELECT e.id FROM roots r CROSS JOIN entries e
    WHERE r.enabled=1 AND e.root=r.uri AND e.uri>=?2 AND e.uri<?3";

/// The IDs of the rows the trigram index finds for the expression ?1.
const ROWS_MATCHING: &str = "SELECT rowid FROM names_fts WHERE names_fts MATCH ?1";

/// Whether the first row from the ID ?1 on is inside the folder of the range
/// from ?2 to ?3.
const IS_INSIDE_FROM: &str = "SELECT uri>=?2 AND uri<?3 FROM entries WHERE id>=?1 ORDER BY id LIMIT 1";

/// A folder with at most this many rows is read at once: weighing it
/// against the rest takes about as long.
const FEW_ROWS: usize = 500;

/// Rows looked at, spread over the index, to tell whether a folder holds
/// much of it.
const SAMPLES: i64 = 16;

/// A folder with one in this many rows of the index, or more, holds much of
/// it: reading a row the index lists takes about twice as long as reading
/// the next one of the table.
const LARGE_SHARE: i64 = 4;

/// How many rows inside the folder are listed at a time beside the matches.
const ROWS_PER_TURN: usize = 100;

/// Trigram matches listed for each row inside the folder: listing the
/// folder is given up when it cannot be half as long as the matches.
const MATCHES_PER_ROW: usize = 2;

impl Scope {
    /// The range of `folder`, to be read as `rows`.
    pub(super) fn new(folder: &str, rows: ScopeRows) -> Self {
        Self {
            folder: folder.to_owned(),
            start: folder_prefix(folder),
            end: format!("{}0", folder.trim_end_matches('/')),
            rows,
        }
    }

    /// Chooses how to read `folder`, for a search with the trigram
    /// expression `trigrams` if it has one.
    pub(super) fn choose(
        connection: &Connection,
        folder: &str,
        trigrams: Option<&str>,
    ) -> rusqlite::Result<Self> {
        let mut scope = Self::new(folder, ScopeRows::All);
        scope.rows = scope.shortest_rows(connection, trigrams)?;
        Ok(scope)
    }

    /// The shorter list of the folder's rows and the trigram matches. Both
    /// are listed in turns until one ends, so neither a small folder nor a
    /// rare word waits for the length of the other list.
    fn shortest_rows(&self, connection: &Connection, trigrams: Option<&str>) -> rusqlite::Result<ScopeRows> {
        let mut inside = connection.prepare(ROWS_INSIDE)?;
        let mut inside = RowIds::new(inside.query(self.range())?);
        if inside.list(FEW_ROWS)? {
            return Ok(ScopeRows::Inside(inside.json()));
        }
        if self.looks_large(connection)? {
            return Ok(ScopeRows::All);
        }
        let Some(trigrams) = trigrams else {
            let is_listed = inside.list(large_row_count(connection)?)?;
            return Ok(if is_listed {
                ScopeRows::Inside(inside.json())
            } else {
                ScopeRows::All
            });
        };
        let mut matching = connection.prepare(ROWS_MATCHING)?;
        let mut matching = RowIds::new(matching.query([trigrams])?);
        loop {
            if matching.list(ROWS_PER_TURN * MATCHES_PER_ROW)? {
                return Ok(ScopeRows::Matching(matching.json()));
            }
            if inside.list(ROWS_PER_TURN)? {
                return Ok(ScopeRows::Inside(inside.json()));
            }
        }
    }

    /// Whether the folder seems to hold much of the index, judged by a few
    /// rows: counting a large folder's takes a while. A wrong guess costs
    /// time, never a result.
    fn looks_large(&self, connection: &Connection) -> rusqlite::Result<bool> {
        let last: i64 = connection.query_row("SELECT max(id) FROM entries", (), |row| row.get(0))?;
        let mut is_inside = connection.prepare(IS_INSIDE_FROM)?;
        let mut inside = 0;
        for sample in 1..=SAMPLES {
            let from = last / SAMPLES * sample;
            let found: bool = is_inside.query_row((from, &self.start, &self.end), |row| row.get(0))?;
            inside += i64::from(found);
        }
        Ok(inside * LARGE_SHARE >= SAMPLES)
    }

    /// The parameters of [`ROWS_INSIDE`].
    fn range(&self) -> (&str, &str, &str) {
        (&self.folder, &self.start, &self.end)
    }
}

/// How many of the index's rows are as many as a large folder's.
fn large_row_count(connection: &Connection) -> rusqlite::Result<usize> {
    let indexed: i64 =
        connection.query_row("SELECT coalesce(sum(entries), 0) FROM root_counts", (), |row| {
            row.get(0)
        })?;
    Ok(usize::try_from(indexed / LARGE_SHARE).unwrap_or(0))
}

/// Row IDs listed a part at a time.
struct RowIds<'statement> {
    rows: Rows<'statement>,
    listed: Vec<i64>,
}

impl<'statement> RowIds<'statement> {
    fn new(rows: Rows<'statement>) -> Self {
        Self {
            rows,
            listed: Vec::new(),
        }
    }

    /// Lists up to `count` more; true once there are no more, after which
    /// it must not be called again.
    fn list(&mut self, count: usize) -> rusqlite::Result<bool> {
        for _ in 0..count {
            let Some(row) = self.rows.next()? else {
                return Ok(true);
            };
            self.listed.push(row.get(0)?);
        }
        Ok(false)
    }

    /// The listed IDs as a JSON array.
    fn json(&self) -> String {
        let mut array = String::from("[");
        for (at, id) in self.listed.iter().enumerate() {
            if at > 0 {
                array.push(',');
            }
            array.push_str(&id.to_string());
        }
        array.push(']');
        array
    }
}

#[cfg(test)]
impl ScopeRows {
    /// Every row in `folder`, however many.
    pub(super) fn all_inside(connection: &Connection, folder: &str) -> rusqlite::Result<Self> {
        let scope = Scope::new(folder, ScopeRows::All);
        let mut inside = connection.prepare(ROWS_INSIDE)?;
        let mut inside = RowIds::new(inside.query(scope.range())?);
        assert!(inside.list(usize::MAX)?);
        Ok(Self::Inside(inside.json()))
    }

    /// Every row the trigram index finds, however many.
    pub(super) fn all_matching(connection: &Connection, trigrams: &str) -> rusqlite::Result<Self> {
        let mut matching = connection.prepare(ROWS_MATCHING)?;
        let mut matching = RowIds::new(matching.query([trigrams])?);
        assert!(matching.list(usize::MAX)?);
        Ok(Self::Matching(matching.json()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::fixtures::{listed_file, ScannedShare, SHARE};

    /// How a search of `folder` lists the rows it reads, and how many.
    fn rows_read(share: &ScannedShare, folder: &str, trigrams: Option<&str>) -> (&'static str, usize) {
        let connection = share.index.connect().unwrap();
        let count = |ids: &str| ids.split(',').count();
        match &Scope::choose(&connection, folder, trigrams).unwrap().rows {
            ScopeRows::Inside(ids) => ("inside", count(ids)),
            ScopeRows::Matching(ids) => ("matching", count(ids)),
            ScopeRows::All => ("all", 0),
        }
    }

    /// A search reads few rows where it can: a small folder's own,
    /// whatever the size of the index and the word, or a rare word's. Only
    /// a folder that holds much of the index is searched as a whole.
    #[test]
    fn a_folder_is_searched_without_reading_the_whole_index() {
        let share = ScannedShare::new();
        let folder = |name: &str| format!("{SHARE}/{name}");
        let mut items = Vec::new();
        for (name, count) in [("small", 3), ("medium", 700), ("large", 8000)] {
            items.extend((0..count).map(|number| listed_file(&folder(name), &format!("common {number}"))));
        }
        items.push(listed_file(&folder("large"), "rare"));
        share.store(&items);
        let (common, rare) = (Some("\"common\""), Some("\"rare\""));

        assert_eq!(rows_read(&share, &folder("small"), None), ("inside", 3));
        assert_eq!(rows_read(&share, &folder("small"), common), ("inside", 3));
        assert_eq!(rows_read(&share, &folder("medium"), None), ("inside", 700));
        assert_eq!(rows_read(&share, &folder("medium"), common), ("inside", 700));
        assert_eq!(rows_read(&share, &folder("medium"), rare), ("matching", 1));
        assert_eq!(rows_read(&share, &folder("large/common 7"), rare), ("inside", 1));
        for large in [&folder("large"), SHARE] {
            assert_eq!(rows_read(&share, large, None), ("all", 0));
            assert_eq!(rows_read(&share, large, common), ("all", 0));
        }
    }
}
