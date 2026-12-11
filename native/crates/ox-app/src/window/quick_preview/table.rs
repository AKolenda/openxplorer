// SPDX-License-Identifier: AGPL-3.0-only
//! A CSV or TSV file in the quick preview: its first [`ROW_LIMIT`] rows
//! and [`COLUMN_LIMIT`] columns in a table whose columns are lettered A,
//! B, C… as a spreadsheet letters them, read off the main thread by the
//! `csv` crate within [`BYTE_LIMIT`].

use std::io::Read;
use std::path::Path;

use gtk::prelude::*;
use gtk::{gio, glib};

/// The most rows shown.
pub(super) const ROW_LIMIT: usize = 500;
/// The most columns shown.
pub(super) const COLUMN_LIMIT: usize = 50;
/// The most bytes read: the first rows of a large table.
const BYTE_LIMIT: u64 = 4 * 1024 * 1024;
/// The most characters of a field shown.
const FIELD_LIMIT: usize = 256;

/// The rows read of a table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Table {
    /// Each row's fields, at most [`COLUMN_LIMIT`].
    pub rows: Vec<Vec<String>>,
    /// The most fields of a row shown.
    pub columns: usize,
    /// More rows or columns than shown, or a file cut by the limit.
    pub truncated: bool,
}

/// The table at `path` whose fields `delimiter` separates; `None` when it
/// is no plain file or the read was cancelled. Blocks.
pub(super) fn read_table(path: &Path, delimiter: u8, cancellable: &gio::Cancellable) -> Option<Table> {
    let file = super::open_plain_file(path)?;
    let mut bytes = Vec::new();
    file.take(BYTE_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if cancellable.is_cancelled() || bytes.contains(&0) {
        return None;
    }
    let cut = u64::try_from(bytes.len()).unwrap_or(u64::MAX) > BYTE_LIMIT;
    let mut table = parse_table(&bytes, delimiter);
    table.truncated |= cut;
    Some(table)
}

/// The rows of `bytes`, fields separated by `delimiter`, quotes as RFC
/// 4180 has them; rows may have different numbers of fields. A row that
/// is no valid text shows its bytes as replacement characters.
pub(super) fn parse_table(bytes: &[u8], delimiter: u8) -> Table {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(bytes);
    let mut table = Table::default();
    let mut record = csv::ByteRecord::new();
    while let Ok(true) = reader.read_byte_record(&mut record) {
        if table.rows.len() == ROW_LIMIT {
            table.truncated = true;
            break;
        }
        if record.len() > COLUMN_LIMIT {
            table.truncated = true;
        }
        let row: Vec<String> = record
            .iter()
            .take(COLUMN_LIMIT)
            .map(|field| {
                let text = String::from_utf8_lossy(field);
                text.chars().take(FIELD_LIMIT).collect()
            })
            .collect();
        table.columns = table.columns.max(row.len());
        table.rows.push(row);
    }
    table
}

/// The title of the column at `index`: A … Z, AA, AB …, as a spreadsheet
/// letters them.
pub(super) fn column_title(index: usize) -> String {
    let mut number = index + 1;
    let mut title = Vec::new();
    while number > 0 {
        let rest = (number - 1) % 26;
        title.push(b'A' + u8::try_from(rest).unwrap_or(0));
        number = (number - 1) / 26;
    }
    title.reverse();
    String::from_utf8(title).unwrap_or_default()
}

/// A scrolling table of `table`'s rows.
pub(super) fn table_view(table: Table) -> gtk::Widget {
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    for row in table.rows {
        store.append(&glib::BoxedAnyObject::new(row));
    }
    let view = gtk::ColumnView::builder()
        .model(&gtk::NoSelection::new(Some(store)))
        .show_column_separators(true)
        .show_row_separators(true)
        .reorderable(false)
        .css_classes(["quick-preview-table"])
        .build();
    for index in 0..table.columns {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let label = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(40)
                .build();
            item.downcast_ref::<gtk::ListItem>()
                .expect("a column view's items are list items")
                .set_child(Some(&label));
        });
        factory.connect_bind(move |_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            let Some(label) = item.child().and_downcast::<gtk::Label>() else {
                return;
            };
            let text = item
                .item()
                .and_downcast::<glib::BoxedAnyObject>()
                .and_then(|row| row.borrow::<Vec<String>>().get(index).cloned())
                .unwrap_or_default();
            label.set_text(&text);
        });
        let column = gtk::ColumnViewColumn::builder()
            .title(column_title(index))
            .factory(&factory)
            .resizable(true)
            // The last column takes the room left, so the table fills the card.
            .expand(index + 1 == table.columns)
            .build();
        view.append_column(&column);
    }
    gtk::ScrolledWindow::builder()
        .child(&view)
        .hexpand(true)
        .vexpand(true)
        .build()
        .upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Quoted fields keep their separators and line breaks; rows may be
    /// ragged; a table longer or wider than shown says so.
    #[test]
    fn tables_are_read_as_their_rows_and_columns() {
        let table = parse_table(b"Name,Amount\n\"Rent, May\",900\n\"Two\nlines\",5,extra\n", b',');
        assert_eq!(
            table.rows,
            vec![
                vec!["Name".to_owned(), "Amount".to_owned()],
                vec!["Rent, May".to_owned(), "900".to_owned()],
                vec!["Two\nlines".to_owned(), "5".to_owned(), "extra".to_owned()],
            ]
        );
        assert_eq!(table.columns, 3);
        assert!(!table.truncated);

        let tabs = parse_table(b"a\tb\n1\t2\n", b'\t');
        assert_eq!(tabs.rows[1], vec!["1".to_owned(), "2".to_owned()]);

        let long = "x\n".repeat(ROW_LIMIT + 1);
        let table = parse_table(long.as_bytes(), b',');
        assert_eq!(table.rows.len(), ROW_LIMIT);
        assert!(table.truncated);
        let wide = vec!["v"; COLUMN_LIMIT + 5].join(",");
        let table = parse_table(wide.as_bytes(), b',');
        assert_eq!(table.columns, COLUMN_LIMIT);
        assert!(table.truncated);
    }

    #[test]
    fn columns_are_lettered_as_a_spreadsheet_letters_them() {
        assert_eq!(column_title(0), "A");
        assert_eq!(column_title(25), "Z");
        assert_eq!(column_title(26), "AA");
        assert_eq!(column_title(49), "AX");
    }
}
