// SPDX-License-Identifier: AGPL-3.0-only
//! A ZIP opened like a folder, as Windows Explorer opens a "Compressed
//! (zipped) Folder" (ARC-026).
//!
//! With Settings › ZIP & archives › "Double-clicking a ZIP" set to "Like a
//! folder", opening a ZIP shows it in the tab at an `ox-zip:` location
//! (see [`ox_core::location::ArchiveLocation`]): the address bar, Back,
//! Forward and Up, tabs and views work as in any folder; the folder model
//! lists the members the archive reader lists, read-only. A folder inside
//! opens in the tab; a file opens as the read-only private copy the ZIP
//! window already makes. Extract all in the command bar extracts the ZIP
//! whose contents are shown, and Copy and dragging hand out real copies of
//! the selected items (see `zip_copies.rs`). The other choice, "In a
//! pop-up window", keeps the "Compressed folder" window.
//!
//! TAR archives (.tar, .tar.gz/.tgz, .tar.bz2, .tar.xz, .tar.zst) and 7z
//! archives, which Windows 11 also reads itself, open the same way: the
//! archive reader lists them into the same member records as a ZIP, under
//! the same rules.

use ox_core::entry::Entry;
use ox_core::location::ArchiveLocation;
use ox_core::settings::ZipOpening;
use ox_core::transfer::Cancellation;

use gtk::glib;
use gtk::subclass::prelude::*;

use crate::archive_view::{archive_browser, ArchiveTarget};

use super::BrowserWindow;

/// Shown for a file inside a ZIP that is not opened from it.
const NOT_OPENABLE: &str =
    crate::i18n::message_id("This file cannot be opened from the archive. Copy it out or use Extract all.");

/// Shown when a file dialog meets an item inside a ZIP.
const NOT_IN_DIALOGS: &str =
    crate::i18n::message_id("Files inside an archive cannot be chosen here. Extract the archive first.");

/// Whether `entry` is an archive the app browses itself, a ZIP, a TAR
/// plain or compressed, or a 7z, by name or type.
fn is_zip(entry: &Entry) -> bool {
    ox_core::archive::is_supported_archive(&entry.name, entry.content_type.as_deref())
}

impl BrowserWindow {
    /// Whether opening a ZIP shows it in the tab like a folder: "Open
    /// archives as folders" is on and "Open ZIP files" is "Like a folder".
    pub(super) fn opens_zips_as_folders(&self) -> bool {
        self.context().settings_data().preferences.browse_archives && self.browses_zips_as_folders()
    }

    /// Whether opening `entry` shows it in the tab like a folder: a ZIP or
    /// a TAR (by name or type), with [`Self::opens_zips_as_folders`].
    pub(super) fn opens_zip_as_folder(&self, entry: &Entry) -> bool {
        self.opens_zips_as_folders() && is_zip(entry)
    }

    /// Whether the ZIP `entry`, browsed whatever "Open archives as
    /// folders" says because another app handed it to this one, shows in
    /// the tab like a folder: "Open ZIP files" is "Like a folder".
    pub(super) fn browses_zip_as_folder(&self, entry: &Entry) -> bool {
        self.browses_zips_as_folders() && is_zip(entry)
    }

    /// Whether a browsed ZIP shows like a folder: "Double-clicking a ZIP"
    /// is "Like a folder" or "In split view".
    fn browses_zips_as_folders(&self) -> bool {
        self.context().settings_data().preferences.zip_opening != ZipOpening::Window
    }

    /// Whether a ZIP opened from the file list shows in the other pane of
    /// split view: "Double-clicking a ZIP" is "In split view", and split
    /// view is offered.
    pub(super) fn opens_zips_beside(&self) -> bool {
        self.context().settings_data().preferences.zip_opening == ZipOpening::Split
            && self.offers_split_view()
    }

    /// The location of the root of the ZIP `entry`, to navigate to.
    pub(super) fn zip_root_of(entry: &Entry) -> String {
        ArchiveLocation::root(entry.navigation_uri()).uri()
    }

    /// The ZIP whose contents the active tab shows, if it shows one.
    pub(super) fn shown_zip(&self) -> Option<ArchiveTarget> {
        let inside = ArchiveLocation::from_uri(&self.current_uri()?)?;
        let name = self.imp().locations.borrow().base_name(&inside.archive_uri);
        Some(ArchiveTarget {
            uri: inside.archive_uri,
            name,
        })
    }

    /// Opens `entry`, an item listed inside a ZIP: a folder in the tab, a
    /// file as a read-only private copy in its application. True when
    /// `entry` is such an item and was handled here.
    pub(super) fn activate_zip_member(&self, entry: &Entry) -> bool {
        let Some(inside) = ArchiveLocation::from_uri(&entry.uri) else {
            return false;
        };
        if inside.is_folder() {
            self.navigate_or_report(&entry.uri);
            return true;
        }
        if self.is_picking() {
            self.show_message(ox_core::i18n::gettext_static(NOT_IN_DIALOGS));
            return true;
        }
        self.open_archive_member(inside.archive_uri, inside.member);
        true
    }

    /// Opens `member` of the archive at `archive_uri` as a read-only
    /// private copy in its application, asking for the password of a
    /// password-protected ZIP (`archive_password`).
    pub(super) fn open_archive_member(&self, archive_uri: String, member: String) {
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                let copy = window
                    .with_archive_password(&archive_uri, |password| {
                        let browser = match password {
                            Some(password) => archive_browser().with_password(password),
                            None => archive_browser(),
                        };
                        let (uri, member) = (archive_uri.clone(), member.clone());
                        async move {
                            browser
                                .preview_member_in_background(uri, member, Cancellation::new())
                                .await
                        }
                    })
                    .await;
                match copy {
                    Ok(copy) => {
                        window.open_externally(&copy.uri());
                        remove_copy_later(copy.path);
                    }
                    // Windows Explorer says nothing after Cancel.
                    Err(ox_core::archive::ArchiveError::Cancelled) => {}
                    Err(ox_core::archive::ArchiveError::UnsafePreviewType) => {
                        window.show_message(ox_core::i18n::gettext_static(NOT_OPENABLE));
                    }
                    Err(error) => window.show_message(&error.to_string()),
                }
            }
        ));
    }
}

/// Removes the copy at `path`, opened from an archive in another
/// application, once that application has had time to read it
/// ([`ox_core::archive::PREVIEW_LIFETIME`]). The copies are in the runtime
/// folder, which lives in memory until logout; on Linux removing a file
/// an application has open does not disturb it (ARC-026).
pub(super) fn remove_copy_later(path: std::path::PathBuf) {
    glib::timeout_add_local_once(copy_lifetime(), move || {
        ox_core::archive::remove_preview_copy(&path);
    });
}

#[cfg(test)]
thread_local! {
    /// How long tests keep copies, `None` for the real lifetime.
    static TEST_LIFETIME: std::cell::Cell<Option<std::time::Duration>> = const { std::cell::Cell::new(None) };
}

/// Keeps copies opened from archives for `lifetime` instead of the real
/// lifetime, or the real one again with `None`, for tests.
#[cfg(test)]
pub(crate) fn keep_copies_for_tests(lifetime: Option<std::time::Duration>) {
    TEST_LIFETIME.with(|shown| shown.set(lifetime));
}

/// How long a copy opened from an archive is kept.
fn copy_lifetime() -> std::time::Duration {
    #[cfg(test)]
    if let Some(lifetime) = TEST_LIFETIME.with(std::cell::Cell::get) {
        return lifetime;
    }
    ox_core::archive::PREVIEW_LIFETIME
}
