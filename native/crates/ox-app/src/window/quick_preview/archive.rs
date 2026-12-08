// SPDX-License-Identifier: AGPL-3.0-only
//! An archive in the quick preview: what its top folder holds, listed by
//! the app's archive browser ([`crate::archive_view::archive_browser`]) on
//! a worker thread, with the same limits and the same hiding of unsafe
//! names as opening it like a folder (ARC-004). Nothing is extracted.

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::archive::{ArchiveEntry, ArchiveEntryKind, ArchiveListing};
use ox_core::i18n::{gettext, ngettext};

use crate::icons::{Art, ArtImage};

/// The size of each member's icon.
const MEMBER_ICON: i32 = 16;

/// What the top of the archive at `uri` holds, or `None` when it cannot
/// be read (damaged, encrypted names, or cancelled).
pub(super) async fn list_archive(
    uri: String,
    cancellation: ox_core::transfer::Cancellation,
) -> Option<ArchiveListing> {
    crate::archive_view::archive_browser()
        .list_in_background(uri, String::new(), cancellation)
        .await
        .ok()
}

/// The line over the list: how many items the archive's top holds.
pub(super) fn summary(listing: &ArchiveListing) -> String {
    let count = u64::try_from(listing.entries.len()).unwrap_or(u64::MAX);
    let mut text = ngettext("{count} item", "{count} items", count)
        .replace("{count}", &ox_core::format::group_digits(count));
    if listing.is_truncated {
        text.push_str(" · ");
        text.push_str(&gettext("Only the first items are shown."));
    }
    text
}

/// The list of `listing`'s members: each one's icon, name and size.
pub(super) fn archive_view(listing: &ArchiveListing) -> gtk::Widget {
    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    let heading = gtk::Label::builder()
        .label(summary(listing))
        .xalign(0.0)
        .css_classes(["quick-preview-note"])
        .build();
    column.append(&heading);
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    for entry in &listing.entries {
        store.append(&glib::BoxedAnyObject::new(entry.clone()));
    }
    let view = gtk::ColumnView::builder()
        .model(&gtk::NoSelection::new(Some(store)))
        .show_row_separators(false)
        .reorderable(false)
        .vexpand(true)
        .css_classes(["quick-preview-table"])
        .build();
    view.append_column(&member_column(&gettext("Name"), true, |entry| {
        (Some(member_art(entry)), entry.name.clone())
    }));
    view.append_column(&member_column(&gettext("Size"), false, |entry| {
        match entry.kind {
            ArchiveEntryKind::Folder => (None, String::new()),
            ArchiveEntryKind::File { size, .. } => (None, ox_core::format::column_size_text(Some(size))),
        }
    }));
    let scroller = gtk::ScrolledWindow::builder()
        .child(&view)
        .hexpand(true)
        .vexpand(true)
        .build();
    column.append(&scroller);
    column.upcast()
}

/// A member's icon: a folder, or its file type's.
fn member_art(entry: &ArchiveEntry) -> Art {
    match entry.kind {
        ArchiveEntryKind::Folder => Art::Folder,
        ArchiveEntryKind::File { .. } => Art::for_file_name(&entry.name),
    }
}

/// A column titled `title` showing what `cell` gives for each member: an
/// icon, if any, and a text; `expands` for the name.
fn member_column(
    title: &str,
    expands: bool,
    cell: impl Fn(&ArchiveEntry) -> (Option<Art>, String) + 'static,
) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&ArtImage::new(Art::Folder, MEMBER_ICON));
        row.append(
            &gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .build(),
        );
        item.downcast_ref::<gtk::ListItem>()
            .expect("a column view's items are list items")
            .set_child(Some(&row));
    });
    factory.connect_bind(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
        let Some(row) = item.child().and_downcast::<gtk::Box>() else {
            return;
        };
        let Some(entry) = item.item().and_downcast::<glib::BoxedAnyObject>() else {
            return;
        };
        let (art, text) = cell(&entry.borrow::<ArchiveEntry>());
        let Some(icon) = row.first_child().and_downcast::<ArtImage>() else {
            return;
        };
        icon.set_visible(art.is_some());
        if let Some(art) = art {
            icon.set_art(art, MEMBER_ICON);
        }
        if let Some(label) = icon.next_sibling().and_downcast::<gtk::Label>() {
            label.set_text(&text);
        }
    });
    gtk::ColumnViewColumn::builder()
        .title(title)
        .factory(&factory)
        .expand(expands)
        .resizable(true)
        .build()
}
