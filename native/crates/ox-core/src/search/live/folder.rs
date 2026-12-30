// SPDX-License-Identifier: AGPL-3.0-only
//! Reading one folder of a live search.
//!
//! A search of names needs only the names of most items, so a local folder
//! is listed without the rest of what a row shows, and GIO is asked for
//! that of the items whose names match. Every item was once read in full: a
//! `stat`, five `access` checks, an icon and a type guessed from the name,
//! for files the search then passed over. What is found, and its order, is
//! what reading the whole folder finds.

use std::path::{Path, PathBuf};

use gio::prelude::*;

use super::super::contents::{lowercase_text_at, SearchIn};
use super::super::error::SearchError;
use super::super::facets::FacetMatcher;
use super::super::root::HiddenItems;
use super::tree::SearchTree;
use super::{matches_by_contents, LiveSearch};
use crate::archive::{is_supported_archive, ArchiveEntryKind};
use crate::entry::{Entry, EntryError, EntryKind, FolderSpelling};
use crate::location::ArchiveLocation;
use crate::transfer::Cancellation;

/// What GIO reads from the directory itself, without looking at the items.
const NAME_ATTRIBUTES: &str = "standard::name,standard::type";

/// Items looked at between two reports of what was found among them.
const ITEMS_PER_REPORT: usize = 128;

/// A folder is read in full when more than one in this many of its names
/// match: asking for each match on its own then costs more.
const FEWEST_NAMES_PER_MATCH: usize = 3;

/// What one part of a folder holds for the search.
#[derive(Debug, Default)]
pub(super) struct Found {
    /// The items that match, in the folder's order.
    pub matches: Vec<Entry>,
    /// The real folders in it, which the walk may enter.
    pub folders: Vec<Subfolder>,
}

/// A folder in the one that was read.
#[derive(Debug)]
pub(super) struct Subfolder {
    pub uri: String,
    /// When it was modified; only known, and only needed, while the walk
    /// enters the newest folders first.
    pub modified: Option<i64>,
}

/// Whether the walk wants the rest of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reading {
    GoOn,
    Stop,
}

/// Reads folders for one search. Every thread of a walk shares it.
#[derive(Clone, Copy)]
pub(super) struct FolderSearch<'a> {
    pub search: &'a LiveSearch,
    /// Whether the walk may enter folders and read files.
    pub tree: SearchTree,
    pub cancellable: &'a gio::Cancellable,
}

/// An item listed by its name alone.
struct Named {
    name: PathBuf,
    file_type: gio::FileType,
    needs_entry: bool,
}

impl FolderSearch<'_> {
    /// Reads the folder `uri` and passes on what it finds, in parts, until
    /// `report` stops it.
    pub(super) fn read(self, uri: &str, report: &mut dyn FnMut(Found) -> Reading) -> Result<(), SearchError> {
        let file = gio::File::for_uri(uri);
        if let Some(path) = self.path_to_list(&file) {
            let named = self.names(&file)?;
            let entries = named.iter().filter(|item| item.needs_entry).count();
            if entries <= named.len() / FEWEST_NAMES_PER_MATCH {
                return self.read_named(&file, &path, named, report);
            }
        }
        self.read_whole(uri, &file, report)
    }

    /// The path of `folder` when listing its names is enough to search it:
    /// the search looks at names, or at names and text without options that
    /// need an item's kind, date or size.
    ///
    /// A folder with a `.hidden` file is read in full, as GIO reads there
    /// which other items are hidden.
    fn path_to_list(self, folder: &gio::File) -> Option<PathBuf> {
        let search = self.search;
        let is_by_name = !search.pattern.is_empty()
            && search.archives.is_none()
            && !search.newest_folders_first
            && (search.search_in == SearchIn::Names || search.filter == FacetMatcher::default());
        if self.tree != SearchTree::Local || !is_by_name || !folder.is_native() {
            return None;
        }
        // Names are shown as they are only where file names are UTF-8.
        let is_utf8 = glib::filename_charsets().0;
        let path = folder.path().filter(|_| is_utf8)?;
        std::fs::symlink_metadata(path.join(".hidden"))
            .is_err()
            .then_some(path)
    }

    /// The items of `folder` that the search looks at, by name.
    fn names(self, folder: &gio::File) -> Result<Vec<Named>, SearchError> {
        let enumerator = folder
            .enumerate_children(
                NAME_ATTRIBUTES,
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                Some(self.cancellable),
            )
            .map_err(EntryError::from)?;
        let mut named = Vec::new();
        while let Some(info) = enumerator
            .next_file(Some(self.cancellable))
            .map_err(EntryError::from)?
        {
            let name = info.name();
            let file_type = info.file_type();
            // A name that is not UTF-8 is shown differently, and an item
            // the directory gives no type for may be a folder.
            let needs_entry = match name.to_str() {
                Some(text) if self.search.hidden_items == HiddenItems::Skip && text.starts_with('.') => {
                    continue
                }
                Some(text) => {
                    file_type == gio::FileType::Unknown
                        || self.search.pattern.matches_lowercase(&text.to_lowercase(), "")
                }
                None => true,
            };
            named.push(Named {
                name,
                file_type,
                needs_entry,
            });
        }
        let _ = enumerator.close(gio::Cancellable::NONE);
        Ok(named)
    }

    /// Reads what `named`, the names in `folder` at `path`, leave open.
    fn read_named(
        self,
        folder: &gio::File,
        path: &Path,
        named: Vec<Named>,
        report: &mut dyn FnMut(Found) -> Reading,
    ) -> Result<(), SearchError> {
        let reads_text = self.search.search_in == SearchIn::NamesAndContents;
        let mut found = Found::default();
        for (index, item) in named.into_iter().enumerate() {
            if self.cancellable.is_cancelled() {
                return Err(SearchError::Cancelled);
            }
            let matches_text = || {
                let name = item.name.to_string_lossy().to_lowercase();
                lowercase_text_at(&path.join(&item.name))
                    .is_some_and(|text| self.search.pattern.matches_lowercase(&name, &text))
            };
            let is_file = item.file_type == gio::FileType::Regular;
            if item.needs_entry || (reads_text && is_file && matches_text()) {
                if let Err(error) = self.look_at(&folder.child(&item.name), &mut found) {
                    report(found);
                    return Err(error);
                }
            } else if item.file_type == gio::FileType::Directory && self.enters_folders() {
                found.folders.push(Subfolder {
                    uri: folder.child(&item.name).uri().into(),
                    modified: None,
                });
            }
            if index % ITEMS_PER_REPORT == ITEMS_PER_REPORT - 1
                && report(std::mem::take(&mut found)) == Reading::Stop
            {
                return Ok(());
            }
        }
        report(found);
        Ok(())
    }

    /// Reads all of `child`, as listing its folder in full would.
    fn look_at(self, child: &gio::File, found: &mut Found) -> Result<(), SearchError> {
        let (attributes, flags) = self.tree.attributes();
        let info = match child.query_info(attributes, flags, Some(self.cancellable)) {
            Ok(info) => info,
            // Gone since its folder was listed.
            Err(error) if error.matches(gio::IOErrorEnum::NotFound) => return Ok(()),
            Err(error) => return Err(EntryError::from(error).into()),
        };
        self.look_at_info(&FolderSpelling::Unchanged, child, &info, found);
        Ok(())
    }

    /// Lists the folder `uri` with everything a row shows.
    fn read_whole(
        self,
        uri: &str,
        folder: &gio::File,
        report: &mut dyn FnMut(Found) -> Reading,
    ) -> Result<(), SearchError> {
        let (attributes, flags) = self.tree.attributes();
        let enumerator = folder
            .enumerate_children(attributes, flags, Some(self.cancellable))
            .map_err(EntryError::from)?;
        let spelling = FolderSpelling::new(uri, &enumerator.container());
        let mut found = Found::default();
        let mut looked_at = 0;
        let outcome = loop {
            if self.cancellable.is_cancelled() {
                break Err(SearchError::Cancelled);
            }
            let info = match enumerator.next_file(Some(self.cancellable)) {
                Ok(Some(info)) => info,
                Ok(None) => {
                    report(found);
                    break Ok(());
                }
                Err(error) => {
                    report(found);
                    break Err(SearchError::from(EntryError::from(error)));
                }
            };
            self.look_at_info(&spelling, &enumerator.child(&info), &info, &mut found);
            looked_at += 1;
            if looked_at % ITEMS_PER_REPORT == 0 && report(std::mem::take(&mut found)) == Reading::Stop {
                break Ok(());
            }
        };
        // Closing only releases the enumerator.
        let _ = enumerator.close(gio::Cancellable::NONE);
        outcome
    }

    /// Adds the item `child` to what was found, as far as it matches or is
    /// a folder to enter.
    fn look_at_info(
        self,
        spelling: &FolderSpelling<'_>,
        child: &gio::File,
        info: &gio::FileInfo,
        found: &mut Found,
    ) {
        // Read as an attribute, which a share may leave out (see
        // `reader.rs`).
        if self.search.hidden_items == HiddenItems::Skip && info.boolean("standard::is-hidden") {
            return;
        }
        let entry = self.tree.entry(spelling, child, info);
        let is_real_folder = entry.kind == EntryKind::Directory && !entry.is_symlink && !entry.is_virtual;
        if is_real_folder && self.enters_folders() {
            found.folders.push(Subfolder {
                uri: entry.uri.clone(),
                modified: entry.modified,
            });
        }
        let members = self.archive_matches(&entry);
        if self.matches(&entry) {
            found.matches.push(entry);
        }
        found.matches.extend(members);
    }

    /// Whether the walk enters any folder below the searched one.
    fn enters_folders(self) -> bool {
        self.search.subfolders && self.tree != SearchTree::ListingOnly
    }

    /// The members of the archive `entry` whose names match, when the walk
    /// opens archives: only a local file it would enter the folder of.
    /// An archive that cannot be read holds nothing.
    fn archive_matches(self, entry: &Entry) -> Vec<Entry> {
        let Some(browser) = &self.search.archives else {
            return Vec::new();
        };
        let is_archive = entry.kind == EntryKind::File
            && !entry.is_symlink
            && is_supported_archive(&entry.name, entry.content_type.as_deref());
        if self.tree != SearchTree::Local || !is_archive {
            return Vec::new();
        }
        let pattern = &self.search.pattern;
        let matches = |name: &str| pattern.matches_lowercase(name, "");
        let cancel = Cancellation::of(self.cancellable);
        let Ok(members) = browser.matching_members(&entry.uri, &matches, &cancel) else {
            return Vec::new();
        };
        let root = ArchiveLocation::root(&entry.uri);
        members
            .into_iter()
            .map(|member| {
                let (is_dir, size) = match member.kind {
                    ArchiveEntryKind::Folder => (true, None),
                    ArchiveEntryKind::File { size, .. } => (false, Some(size)),
                };
                let uri = root.member(&member.member).uri();
                Entry::archive_member(uri, member.name, is_dir, size, member.modified)
            })
            .filter(|member| self.search.filter.matches(member))
            .collect()
    }

    /// Whether `entry` matches: by name, or, in a search of contents, by
    /// its name and its text together. Only local files are read.
    fn matches(self, entry: &Entry) -> bool {
        let search = self.search;
        if !search.filter.matches(entry) {
            return false;
        }
        let name = entry.name.to_lowercase();
        if search.pattern.matches_lowercase(&name, "") {
            return true;
        }
        let reads_contents = self.tree == SearchTree::Local && search.search_in == SearchIn::NamesAndContents;
        reads_contents && matches_by_contents(&search.pattern, entry)
    }
}
