// SPDX-License-Identifier: AGPL-3.0-only
//! Reading one folder of a live search.
//!
//! A search of names needs only the names of most items, so a local folder
//! is listed without the rest of what a row shows, and GIO is asked for
//! that of the items whose names match. Every item was once read in full: a
//! `stat`, five `access` checks, an icon and a type guessed from the name,
//! for files the search then passed over. What is found, and its order, is
//! what reading the whole folder finds.
//!
//! An item that leads to a share, the mount point of one or a link to one,
//! is not looked at here, as the share may never answer: it is passed on
//! for the walk to ask about ([`Found::away`]). One whose look fails is
//! found by its name, and the folder is read on.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use gio::prelude::*;

use super::super::contents::{lowercase_text_at, SearchIn};
use super::super::error::SearchError;
use super::super::facets::FacetMatcher;
use super::super::root::HiddenItems;
use super::tree::SearchTree;
use super::{matches_by_contents, LiveSearch};
use crate::archive::{is_supported_archive, ArchiveEntryKind};
use crate::entry::{Away, Entry, EntryError, EntryKind, Failures, FolderSpelling, Mounted};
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
    /// The items that lead to a share and may match, going by their names.
    pub away: Vec<Away>,
    /// The mount points of shares whose names do not match, which the walk
    /// may enter.
    pub shares: Vec<Away>,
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

/// Where the searched folder is, and what is mounted.
#[derive(Debug, Default)]
pub(super) struct Place {
    root: PathBuf,
    real_root: PathBuf,
    mounted: Mounted,
}

impl Place {
    /// Of the local folder `uri`.
    pub(super) fn of(uri: &str) -> Self {
        let root = gio::File::for_uri(uri).path().unwrap_or_default();
        Self {
            real_root: std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone()),
            root,
            mounted: Mounted::now(),
        }
    }

    /// The path without links of the folder at `path`, which the walk came
    /// to: it follows none below the searched folder.
    fn real(&self, path: &Path) -> PathBuf {
        match path.strip_prefix(&self.root) {
            Ok(below) => self.real_root.join(below),
            Err(_) => path.to_path_buf(),
        }
    }
}

/// The names of `away`.
fn names_of(away: &[Away]) -> HashSet<OsString> {
    away.iter().map(|item| item.name.clone()).collect()
}

/// Reads folders for one search. Every thread of a walk shares it.
#[derive(Clone, Copy)]
pub(super) struct FolderSearch<'a> {
    pub search: &'a LiveSearch,
    /// Whether the walk may enter folders and read files.
    pub tree: SearchTree,
    pub place: &'a Place,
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
            let mut named = self.names(&file, &HashSet::new())?;
            let may_be_link = |item: &Named| {
                let is_link = matches!(
                    item.file_type,
                    gio::FileType::SymbolicLink | gio::FileType::Unknown
                );
                item.needs_entry && is_link
            };
            let place = self.place;
            let leads_away =
                named.iter().any(may_be_link) || place.mounted.shares_in(&place.real(&path)).next().is_some();
            let away = if leads_away {
                let real = place.real(&path);
                let is_share = |name: &OsStr| place.mounted.shares_in(&real).any(|share| share == name);
                place
                    .mounted
                    .leading_away(&file, |name| self.may_match(name) || is_share(name))
            } else {
                Vec::new()
            };
            let apart = names_of(&away);
            named.retain(|item| !apart.contains(item.name.as_os_str()));
            let entries = named.iter().filter(|item| item.needs_entry).count();
            if !apart.is_empty() || entries <= named.len() / FEWEST_NAMES_PER_MATCH {
                if self.pass_on(away, report) == Reading::Stop {
                    return Ok(());
                }
                // Its names were read, so what fails is an item.
                return self.read_named(&file, &path, named, true, report);
            }
        }
        let away = self.all_away(&file);
        if away.is_empty() {
            return self.read_whole(uri, &file, report);
        }
        let apart = names_of(&away);
        if self.pass_on(away, report) == Reading::Stop {
            return Ok(());
        }
        self.read_one_by_one(&file, &apart, false, report)
    }

    /// The items of `folder` that lead to a share, whatever their names.
    fn all_away(self, folder: &gio::File) -> Vec<Away> {
        let Place { mounted, .. } = self.place;
        let path = folder.path().filter(|_| self.tree == SearchTree::Local);
        let may_lead_away =
            path.is_some_and(|path| mounted.may_be_asked_from(&path, &self.place.real(&path)));
        if may_lead_away {
            mounted.leading_away(folder, |_| true)
        } else {
            Vec::new()
        }
    }

    /// Passes on those of `away` that the walk may ask the shares about.
    fn pass_on(self, away: Vec<Away>, report: &mut dyn FnMut(Found) -> Reading) -> Reading {
        let (away, mut shares): (Vec<Away>, Vec<Away>) =
            away.into_iter().partition(|item| self.may_match(&item.name));
        shares.retain(|item| item.is_mount_point() && self.enters_folders() && !self.skips(&item.name));
        if away.is_empty() && shares.is_empty() {
            return Reading::GoOn;
        }
        report(Found {
            away,
            shares,
            ..Found::default()
        })
    }

    /// Whether the search leaves the item `name` out as hidden.
    fn skips(self, name: &OsStr) -> bool {
        self.search.hidden_items == HiddenItems::Skip && name.as_encoded_bytes().starts_with(b".")
    }

    /// Whether an item that leads to a share may match, going by its name.
    fn may_match(self, name: &OsStr) -> bool {
        if self.skips(name) {
            return false;
        }
        let name = glib::filename_display_name(name);
        self.search.pattern.matches_lowercase(&name.to_lowercase(), "")
    }

    /// Whether `entry`, which a share described, matches. Its text is not
    /// searched, as no share's is.
    pub(super) fn matches_by_name(self, entry: &Entry) -> bool {
        let is_shown = self.search.hidden_items != HiddenItems::Skip || !entry.is_hidden;
        let name = entry.name.to_lowercase();
        is_shown && self.search.filter.matches(entry) && self.search.pattern.matches_lowercase(&name, "")
    }

    /// Reads all of each item of `folder` but those named in `apart`, each
    /// on its own. `any_read` says whether an item of it was read before.
    fn read_one_by_one(
        self,
        folder: &gio::File,
        apart: &HashSet<OsString>,
        any_read: bool,
        report: &mut dyn FnMut(Found) -> Reading,
    ) -> Result<(), SearchError> {
        let mut named = self.names(folder, apart)?;
        for item in &mut named {
            item.needs_entry = true;
        }
        let path = folder.path().unwrap_or_default();
        self.read_named(folder, &path, named, any_read, report)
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

    /// The items of `folder` that the search looks at, by name, but those in
    /// `apart`.
    fn names(self, folder: &gio::File, apart: &HashSet<OsString>) -> Result<Vec<Named>, SearchError> {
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
            if apart.contains(name.as_os_str()) {
                continue;
            }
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

    /// Reads what `named`, the names in `folder` at `path`, leave open. An
    /// item that cannot be looked at is found by its name. `any_read` says
    /// whether an item of the folder was read before.
    fn read_named(
        self,
        folder: &gio::File,
        path: &Path,
        named: Vec<Named>,
        any_read: bool,
        report: &mut dyn FnMut(Found) -> Reading,
    ) -> Result<(), SearchError> {
        let reads_text = self.search.search_in == SearchIn::NamesAndContents;
        let mut found = Found::default();
        let failures = Failures::new(folder, any_read);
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
                let failed = match self.look_at(&folder.child(&item.name), &mut found) {
                    Ok(()) => {
                        failures.note_read();
                        Ok(())
                    }
                    Err(error) => failures.add(item.name.as_os_str(), error),
                };
                if let Err(error) = failed {
                    report(found);
                    return Err(EntryError::from(error).into());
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
        let unreadable = failures.into_rows().map_err(EntryError::from);
        if let Ok(rows) = &unreadable {
            let matching = rows.iter().filter(|row| self.matches_by_name(row));
            found.matches.extend(matching.cloned());
        }
        report(found);
        unreadable.map(drop).map_err(SearchError::from)
    }

    /// Reads all of `child`, as listing its folder in full would.
    fn look_at(self, child: &gio::File, found: &mut Found) -> Result<(), glib::Error> {
        let (attributes, flags) = self.tree.attributes();
        let info = match child.query_info(attributes, flags, Some(self.cancellable)) {
            Ok(info) => info,
            // Gone since its folder was listed.
            Err(error) if error.matches(gio::IOErrorEnum::NotFound) => return Ok(()),
            Err(error) => return Err(error),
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
        // The names read, where an error is about a single item.
        let mut read = (self.tree == SearchTree::Local).then(HashSet::new);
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
                    let is_wanted = report(found) == Reading::GoOn;
                    let is_cancelled = error.matches(gio::IOErrorEnum::Cancelled);
                    break match read.filter(|_| is_wanted && !is_cancelled) {
                        // It does not say which item it is about.
                        Some(read) => self.read_one_by_one(folder, &read, !read.is_empty(), report),
                        None => Err(SearchError::from(EntryError::from(error))),
                    };
                }
            };
            if let Some(read) = &mut read {
                read.insert(info.name().into_os_string());
            }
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
        if self.is_folder_to_enter(&entry) {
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

    /// Whether the walk may enter `entry`: a real folder.
    pub(super) fn is_folder_to_enter(self, entry: &Entry) -> bool {
        let is_real_folder = entry.kind == EntryKind::Directory && !entry.is_symlink && !entry.is_virtual;
        is_real_folder && self.enters_folders()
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
