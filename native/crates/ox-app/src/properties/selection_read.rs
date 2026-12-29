// SPDX-License-Identifier: AGPL-3.0-only
//! Reads several items for their Properties (PROP-002): each one's
//! permissions and the space its file takes on disk, on a worker thread.
//!
//! Every item is asked about once. On an SMB share a question is three
//! requests, one after another, so 1,000 files took over a minute at 10 ms
//! a round trip, while one listing of their folder answers for all of them
//! in four requests. The items of a share's folder are therefore read from
//! one listing once that is quicker than asking about the rest
//! ([`listing_is_quicker`]): a few files in a very large folder are still
//! asked about. An item the listing does not have, such as one deleted
//! meanwhile, is asked about like any other, so it fails as it did.
//!
//! Only SMB folders are listed: `GVfs` gives an item the same attributes
//! in a listing there as in an answer about it alone. Elsewhere that is
//! not known, and on this computer a listing saves nothing.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gio::prelude::*;
use gtk::gio;
use ox_core::entry::{Entry, EntryError};
use ox_core::location::{same_location, smb_share_of};
use ox_core::transfer::Cancellation;

use super::metadata::{item_file, properties_from_info, property_attributes, ItemProperties};
use super::selection_view::counts_as_folder;

/// How long a listing takes for each item in the folder, by measuring
/// 20,000 files on a Samba share.
const LISTED_ITEM: Duration = Duration::from_micros(80);

/// How many items a folder is taken to hold when nothing says, as for
/// search results: so many that it is listed only when asking would take
/// longer than all but the largest folders.
const UNKNOWN_FOLDER_ITEMS: usize = 100_000;

/// What several items' Properties show of them.
#[derive(Debug, PartialEq)]
pub(super) struct SelectionFacts {
    /// Every item, in order; empty when one of them could not be read.
    pub items: Vec<ItemProperties>,
    /// The size of the files, a link to a folder being one.
    pub file_bytes: u64,
    /// The space the files take on disk; `None` when that of one is not
    /// known.
    pub files_on_disk: Option<u64>,
}

/// Reads `entries` on a GIO worker thread; `None` once `cancel` stopped
/// it, as closing the window does. `listed` is a folder and how many items
/// are in it, when that is known.
pub(super) async fn read_selection(
    entries: Vec<Entry>,
    listed: Option<(String, usize)>,
    cancel: &Cancellation,
) -> Option<SelectionFacts> {
    let cancel = cancel.clone();
    let worker = gio::spawn_blocking(move || {
        let rule = ListingRule {
            may_list: |uri| smb_share_of(uri).is_some(),
            is_quicker: listing_is_quicker,
        };
        Reader::new(&entries, listed.as_ref(), rule, &cancel).read(&entries)
    });
    match worker.await {
        Ok(facts) => facts,
        // A panicking read is a bug; it surfaces where it is awaited.
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// The attributes Properties of several items reads: one item's, except
/// whether it can be recycled, which nothing here shows. For that GIO reads
/// the whole mount table for each file on another drive than the home
/// folder's.
fn selection_attributes() -> String {
    let attributes = property_attributes();
    let kept: Vec<&str> = attributes
        .split(',')
        .filter(|name| *name != "access::can-trash")
        .collect();
    kept.join(",")
}

/// When a folder is listed instead of asking about its items.
struct ListingRule {
    /// Whether the folder at this address may be listed at all.
    may_list: fn(&str) -> bool,
    /// See [`listing_is_quicker`].
    is_quicker: fn(Duration, usize, usize) -> bool,
}

/// Whether listing a folder of `items` items takes less time than asking
/// about `left` more of them, when the last question took `question`. The
/// listing's own few requests take about as long as two questions.
fn listing_is_quicker(question: Duration, left: usize, items: usize) -> bool {
    let times = |time: Duration, count: usize| time.saturating_mul(u32::try_from(count).unwrap_or(u32::MAX));
    times(question, left.saturating_sub(2)) > times(LISTED_ITEM, items)
}

/// The selected items of one folder that are still to be read.
struct Folder {
    file: gio::File,
    items: usize,
    left: HashSet<String>,
}

/// Reads items one by one, or many from one listing.
struct Reader<'a> {
    rule: ListingRule,
    cancel: &'a Cancellation,
    /// What is asked for ([`selection_attributes`]).
    attributes: String,
    /// The folders that may be listed, by address, until they are.
    folders: HashMap<String, Folder>,
    /// What listings gave, by the item's address.
    found: HashMap<String, ItemProperties>,
    /// How many items were asked about, and how many folders were listed.
    #[cfg(test)]
    asked: (usize, usize),
}

impl<'a> Reader<'a> {
    fn new(
        entries: &[Entry],
        listed: Option<&(String, usize)>,
        rule: ListingRule,
        cancel: &'a Cancellation,
    ) -> Self {
        let mut folders: HashMap<String, Folder> = HashMap::new();
        for entry in entries.iter().filter(|entry| (rule.may_list)(entry.opened_uri())) {
            let Ok(file) = item_file(entry.opened_uri()) else {
                continue;
            };
            let Some(parent) = file.parent() else {
                continue;
            };
            let address = parent.uri().to_string();
            if !(rule.may_list)(&address) {
                continue;
            }
            let folder = folders.entry(address).or_insert_with_key(|address| Folder {
                file: parent,
                items: listed
                    .filter(|(uri, _)| same_location(uri, address))
                    .map_or(UNKNOWN_FOLDER_ITEMS, |(_, items)| *items),
                left: HashSet::new(),
            });
            folder.left.insert(file.uri().to_string());
        }
        Self {
            rule,
            cancel,
            attributes: selection_attributes(),
            folders,
            found: HashMap::new(),
            #[cfg(test)]
            asked: (0, 0),
        }
    }

    /// Reads `entries`; `None` once cancelled.
    fn read(&mut self, entries: &[Entry]) -> Option<SelectionFacts> {
        let mut items = Some(Vec::with_capacity(entries.len()));
        let mut file_bytes = 0_u64;
        let mut files_on_disk = Some(0_u64);
        for entry in entries {
            if self.cancel.is_cancelled() {
                return None;
            }
            let is_file = !counts_as_folder(entry);
            // Once an item could not be read, only the sizes are still
            // wanted, and once one is not known, only the bytes.
            let properties = if items.is_some() {
                self.properties(entry.opened_uri()).ok()
            } else {
                None
            };
            if is_file {
                let (bytes, allocated) = if entry.is_dir {
                    self.link_sizes(&entry.uri)
                } else {
                    let allocated = match &properties {
                        _ if files_on_disk.is_none() => None,
                        // A link's own space is not its file's, which Size
                        // on disk counts, as Size does.
                        Some(read) if !read.entry.is_symlink && entry.opened_uri() == entry.uri => {
                            read.size_on_disk
                        }
                        _ => self.size_on_disk(&entry.uri),
                    };
                    (entry.size.unwrap_or_default(), allocated)
                };
                file_bytes = file_bytes.saturating_add(bytes);
                files_on_disk = files_on_disk
                    .zip(allocated)
                    .map(|(total, allocated)| total.saturating_add(allocated));
            }
            items = items.zip(properties).map(|(mut items, properties)| {
                items.push(properties);
                items
            });
        }
        (!self.cancel.is_cancelled()).then(|| SelectionFacts {
            items: items.unwrap_or_default(),
            file_bytes,
            files_on_disk,
        })
    }

    /// The properties of the item at `uri`, without following a link:
    /// from its folder's listing when that was read, else by asking.
    fn properties(&mut self, uri: &str) -> Result<ItemProperties, EntryError> {
        let file = item_file(uri)?;
        let address = file.uri();
        if let Some(found) = self.found.remove(address.as_str()) {
            return Ok(found);
        }
        #[cfg(test)]
        {
            self.asked.0 += 1;
        }
        let asked = Instant::now();
        let info = file.query_info(
            &self.attributes,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(self.cancel.cancellable()),
        )?;
        self.list_when_quicker(&file, asked.elapsed());
        Ok(properties_from_info(
            uri,
            &file,
            &info,
            Some(self.cancel.cancellable()),
        ))
    }

    /// Lists the folder of `file`, which was just asked about in
    /// `question`, when that is quicker than asking about the rest.
    fn list_when_quicker(&mut self, file: &gio::File, question: Duration) {
        if self.folders.is_empty() {
            return;
        }
        let Some(address) = file.parent().map(|parent| parent.uri()) else {
            return;
        };
        let Some(folder) = self.folders.get_mut(address.as_str()) else {
            return;
        };
        folder.left.remove(file.uri().as_str());
        if !(self.rule.is_quicker)(question, folder.left.len(), folder.items) {
            return;
        }
        #[cfg(test)]
        {
            self.asked.1 += 1;
        }
        if let Some(folder) = self.folders.remove(address.as_str()) {
            // What a listing that failed did not give is asked about.
            let _ = self.list(&folder);
        }
    }

    /// Keeps the properties of the items still wanted of `folder`, by
    /// listing it once.
    fn list(&mut self, folder: &Folder) -> Result<(), gtk::glib::Error> {
        let cancel = Some(self.cancel.cancellable());
        let listing = folder.file.enumerate_children(
            &self.attributes,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            cancel,
        )?;
        while let Some(info) = listing.next_file(cancel)? {
            let file = listing.child(&info);
            let uri = file.uri().to_string();
            if folder.left.contains(&uri) {
                let properties = properties_from_info(&uri, &file, &info, cancel);
                self.found.insert(uri, properties);
            }
        }
        Ok(())
    }

    /// The bytes the file at `uri` takes on disk; for a link, the file it
    /// points to, as the Size row counts it (a listed link has its
    /// target's size). `None` when it cannot be read, its backend does not
    /// say, or the reading was cancelled.
    fn size_on_disk(&self, uri: &str) -> Option<u64> {
        allocated(&self.sizes(uri, gio::FileQueryInfoFlags::NONE)?)
    }

    /// The size of the link at `uri` itself and the bytes it takes on
    /// disk, for a link to a folder, which is not measured as the folder.
    fn link_sizes(&self, uri: &str) -> (u64, Option<u64>) {
        match self.sizes(uri, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS) {
            Some(info) => (u64::try_from(info.size()).unwrap_or_default(), allocated(&info)),
            None => (0, None),
        }
    }

    fn sizes(&self, uri: &str, flags: gio::FileQueryInfoFlags) -> Option<gio::FileInfo> {
        gio::File::for_uri(uri)
            .query_info(
                "standard::size,standard::allocated-size",
                flags,
                Some(self.cancel.cancellable()),
            )
            .ok()
    }
}

/// The space on disk in `info`, where the backend says.
fn allocated(info: &gio::FileInfo) -> Option<u64> {
    info.has_attribute("standard::allocated-size")
        .then(|| info.attribute_uint64("standard::allocated-size"))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::Path;

    use ox_core::entry::{entry_from_info, ATTRIBUTES};

    use super::*;

    const ASK_EACH: ListingRule = ListingRule {
        may_list: |_| false,
        is_quicker: |_, _, _| true,
    };
    const LIST_AFTER_ONE: ListingRule = ListingRule {
        may_list: |_| true,
        is_quicker: |_, _, _| true,
    };

    /// The item at `path` as the window lists it, following a link.
    fn listed_entry(path: &Path) -> Entry {
        let file = gio::File::for_path(path);
        let info = file
            .query_info(ATTRIBUTES, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
            .expect("the item is there");
        entry_from_info(&file, &info)
    }

    /// What was read, without when each item was last read: reading a link
    /// changes that.
    fn read(entries: &[Entry], rule: ListingRule) -> (SelectionFacts, (usize, usize)) {
        let cancel = Cancellation::new();
        let mut reader = Reader::new(entries, None, rule, &cancel);
        let mut facts = reader.read(entries).expect("nothing stops it");
        for item in &mut facts.items {
            item.accessed = None;
            item.entry.meta.accessed = None;
        }
        (facts, reader.asked)
    }

    /// Two folders of files of several sizes and permissions, a hidden
    /// one, one whose name is escaped in its address, a folder, and links
    /// to a file and to a folder.
    fn selection(root: &Path) -> Vec<Entry> {
        let mut paths = Vec::new();
        for folder in ["Plans", "Drawings"] {
            let folder = root.join(folder);
            fs::create_dir_all(folder.join("Older")).expect("the folders");
            for (name, size, mode) in [
                ("a.txt", 10_000, 0o644),
                ("50% of #1.txt", 1, 0o600),
                (".hidden.txt", 70_000, 0o444),
                ("run.sh", 0, 0o755),
            ] {
                let path = folder.join(name);
                fs::write(&path, vec![1_u8; size]).expect("a file");
                fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("its permissions");
                paths.push(path);
            }
            symlink(folder.join("a.txt"), folder.join("link.txt")).expect("a link");
            symlink(folder.join("Older"), folder.join("folder link")).expect("a link");
            paths.extend(["link.txt", "folder link", "Older"].map(|name| folder.join(name)));
        }
        paths.iter().map(|path| listed_entry(path)).collect()
    }

    /// A listing per folder gives what asking about every item gives, in
    /// the same order: names, sizes, owners, permissions and links.
    ///
    /// parity: PROP-002, PROP-033
    #[gtk::test]
    fn listing_the_folders_reads_what_asking_about_each_item_reads() {
        let root = tempfile::tempdir().expect("a folder");
        let entries = selection(root.path());

        let (asked, by_item) = read(&entries, ASK_EACH);
        let (listed, by_folder) = read(&entries, LIST_AFTER_ONE);

        assert_eq!(asked.items.len(), entries.len());
        assert!(asked.files_on_disk.is_some_and(|bytes| bytes > 0));
        assert_eq!(listed, asked);
        assert_eq!(by_item, (14, 0));
        assert_eq!(by_folder, (2, 2), "one question and one listing for each folder");
    }

    /// An item deleted since it was listed leaves no permissions to show
    /// and the space on disk unknown, and the rest are not asked about.
    ///
    /// parity: PROP-002
    #[gtk::test]
    fn an_item_deleted_meanwhile_is_not_made_up() {
        let root = tempfile::tempdir().expect("a folder");
        let entries = selection(root.path());
        fs::remove_file(root.path().join("Plans/.hidden.txt")).expect("the file is deleted");

        let (asked, by_item) = read(&entries, ASK_EACH);
        let (listed, _) = read(&entries, LIST_AFTER_ONE);

        assert!(asked.items.is_empty());
        assert_eq!(asked.files_on_disk, None);
        assert_eq!(by_item, (3, 0), "nothing is asked once the answer is known");
        assert_eq!(listed, asked);
    }

    /// Closing Properties stops the reading, so a slow server is not left
    /// answering a closed window.
    ///
    /// parity: PROP-033
    #[gtk::test]
    fn a_closed_window_stops_the_reading() {
        let root = tempfile::tempdir().expect("a folder");
        let entries = selection(root.path());
        let closed = Cancellation::new();
        closed.cancel();
        let mut reader = Reader::new(&entries, None, ASK_EACH, &closed);

        assert_eq!(reader.read(&entries), None);
        assert_eq!(reader.asked, (0, 0), "nothing is asked");
        assert_eq!(reader.size_on_disk(&entries[0].uri), None);
    }

    /// Asking whether each file can be recycled made GIO read the mount
    /// table for every one: 10,000 files on a second drive took 14 seconds.
    ///
    /// parity: PROP-002
    #[test]
    fn the_reading_does_not_ask_what_reads_the_mount_table() {
        let attributes = selection_attributes();
        assert!(!attributes.contains("access::can-trash"), "{attributes}");
        for needed in [
            "access::can-rename",
            "owner::user",
            "unix::mode",
            "standard::allocated-size",
        ] {
            assert!(attributes.split(',').any(|name| name == needed), "{needed}");
        }
    }

    /// parity: PROP-002
    #[test]
    fn a_folder_is_listed_only_when_that_is_quicker() {
        let slow = Duration::from_millis(30);
        let quick = Duration::from_millis(1);
        assert!(listing_is_quicker(slow, 9, 10), "a few files of a small folder");
        assert!(listing_is_quicker(quick, 999, 1_000));
        assert!(!listing_is_quicker(slow, 2, 100_000), "three files of a huge one");
        assert!(!listing_is_quicker(quick, 99, 100_000));
        assert!(listing_is_quicker(slow, 1_000, UNKNOWN_FOLDER_ITEMS));
        assert!(!listing_is_quicker(slow, 0, 0), "nothing is left to read");
        assert!(!listing_is_quicker(Duration::MAX, 0, usize::MAX));
    }
}
