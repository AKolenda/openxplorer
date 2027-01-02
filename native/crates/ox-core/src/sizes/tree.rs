// SPDX-License-Identifier: AGPL-3.0-only
//! The disk-usage tree: what each folder and file below a folder takes,
//! kept as a tree the Analyze disk usage window lists biggest first and
//! draws as a treemap.
//!
//! The walk reads through the same [`SizeProvider`]s as a folder-size
//! scan and keeps its rules (PROP-028): links are never followed, special
//! files never opened, nested mounts, other filesystems and snapshot
//! collections never entered, and a hard-linked file counts once. Unlike
//! [`FolderSizeScan`](super::FolderSizeScan) it remembers every folder's
//! own total, so a folder can be opened in the window without a second
//! scan.
//!
//! The tree is bounded, so a scan of a whole drive cannot exhaust memory:
//! each folder keeps its [`MAX_FILES_PER_FOLDER`] biggest files and folds
//! the rest into one "other files" node, folders deeper than
//! [`MAX_DEPTH`] are counted without their contents being listed, which
//! marks the result partial, and once the tree holds
//! [`TreeLimits::max_nodes`] nodes, later folders keep only their totals
//! ([`DiskUsageNode::pruned`]).

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashSet};
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use super::run::{until_cancelled, Reports};
use super::scan::SNAPSHOT_COLLECTION_NAMES;
use super::{FileIdentity, PartialReason, ScanStatus, SizeEntry, SizeEntryKind, SizeError, SizeProvider};
use super::{GioSizeProvider, LocalSizeProvider};
use crate::entry::EntryError;
use crate::location::{file_uri, is_smb_server, normalise_item, split_location, LocationKind};
use crate::transfer::Cancellation;

/// The most items one disk-usage scan looks at.
pub const MAX_TREE_ENTRIES: u64 = 5_000_000;

/// The longest one disk-usage scan runs.
pub const MAX_TREE_DURATION: Duration = Duration::from_mins(30);

/// The most nodes one disk-usage tree holds.
pub const MAX_TREE_NODES: usize = 400_000;

/// The deepest folder whose contents are listed, counted from the
/// scanned folder.
pub const MAX_DEPTH: usize = 128;

/// The most files a folder keeps as nodes of their own; the smaller rest
/// is one "other files" node.
pub const MAX_FILES_PER_FOLDER: usize = 200;

/// The shortest time between two progress reports while scanning.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

/// What a [`DiskUsageNode`] stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskUsageKind {
    /// A folder, with its contents below it.
    Folder,
    /// A regular file.
    File,
    /// The smaller files of a folder, folded into one node.
    OtherFiles,
}

/// A folder or file in a disk-usage tree, with what it takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskUsageNode {
    /// The item's file name; empty for [`DiskUsageKind::OtherFiles`].
    pub name: String,
    /// The item's URI; empty for [`DiskUsageKind::OtherFiles`].
    pub uri: String,
    /// What the node stands for.
    pub kind: DiskUsageKind,
    /// The logical bytes of the files at and below it.
    pub bytes: u64,
    /// The files and folders below it; 1 for a file, the files folded in
    /// for [`DiskUsageKind::OtherFiles`].
    pub items: u64,
    /// Its children, biggest first.
    pub children: Vec<DiskUsageNode>,
    /// True when something below it was left out or could not be read, so
    /// its total is a lower bound.
    pub partial: bool,
    /// True when its total is complete but its contents were not kept,
    /// because the tree reached [`TreeLimits::max_nodes`].
    pub pruned: bool,
}

impl DiskUsageNode {
    fn folder(entry: &SizeEntry) -> Self {
        Self {
            name: entry.name.clone(),
            uri: entry.uri.clone(),
            kind: DiskUsageKind::Folder,
            bytes: 0,
            items: 0,
            children: Vec::new(),
            partial: false,
            pruned: false,
        }
    }

    /// True for a folder, which can be opened.
    pub fn is_folder(&self) -> bool {
        self.kind == DiskUsageKind::Folder
    }

    /// The node found by following `path`, a child index per level, from
    /// this node.
    pub fn descendant(&self, path: &[usize]) -> Option<&Self> {
        path.iter()
            .try_fold(self, |node, &index| node.children.get(index))
    }

    /// The number of nodes in this subtree, itself included.
    pub fn node_count(&self) -> usize {
        1 + self.children.iter().map(Self::node_count).sum::<usize>()
    }

    /// Orders the children biggest first, and by name between equals.
    fn sort_children(&mut self) {
        self.children.sort_by(|a, b| {
            b.bytes
                .cmp(&a.bytes)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
    }
}

/// The result of a disk-usage scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskUsageTree {
    /// The scanned folder.
    pub root: DiskUsageNode,
    /// How far the scan got.
    pub status: ScanStatus,
    /// Items looked at.
    pub entries: u64,
    /// Items left out: links, special files, mounts, other filesystems,
    /// snapshot collections, files of unknown size and folders past the
    /// depth limit.
    pub skipped: u64,
    /// Items and folders that could not be read.
    pub errors: u64,
    /// How long the scan ran.
    pub elapsed: Duration,
}

/// The running totals a disk-usage scan reports while it scans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiskUsageProgress {
    /// Items looked at so far.
    pub entries: u64,
    /// Logical bytes of the files counted so far.
    pub bytes: u64,
}

/// When a disk-usage scan stops early, and how big its tree may grow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeLimits {
    /// The most items looked at.
    pub max_entries: u64,
    /// The longest the scan runs.
    pub max_duration: Duration,
    /// The most nodes the tree holds.
    pub max_nodes: usize,
    /// The deepest folder whose contents are listed.
    pub max_depth: usize,
    /// The most files a folder keeps as nodes of their own.
    pub max_files_per_folder: usize,
}

impl Default for TreeLimits {
    fn default() -> Self {
        Self {
            max_entries: MAX_TREE_ENTRIES,
            max_duration: MAX_TREE_DURATION,
            max_nodes: MAX_TREE_NODES,
            max_depth: MAX_DEPTH,
            max_files_per_folder: MAX_FILES_PER_FOLDER,
        }
    }
}

/// A disk-usage scan through `provider`. It blocks while it runs; see
/// [`scan_disk_usage_in_background`].
#[derive(Debug)]
pub struct DiskUsageScan<'a> {
    provider: &'a dyn SizeProvider,
    limits: TreeLimits,
}

impl<'a> DiskUsageScan<'a> {
    /// A scan through `provider` with the default [`TreeLimits`].
    pub fn new(provider: &'a dyn SizeProvider) -> Self {
        Self {
            provider,
            limits: TreeLimits::default(),
        }
    }

    /// This scan with other limits.
    #[must_use]
    pub fn with_limits(self, limits: TreeLimits) -> Self {
        Self { limits, ..self }
    }

    /// Builds the tree of the folder at `uri`. `progress` receives the
    /// running totals at most every 200 ms. A scan cancelled after the
    /// folder itself was read returns what it counted, with
    /// [`ScanStatus::Cancelled`].
    ///
    /// # Errors
    ///
    /// As [`FolderSizeScan::run`](super::FolderSizeScan::run):
    /// [`SizeError::Location`], [`SizeError::ServerRoot`],
    /// [`SizeError::NotAFolder`], [`SizeError::InvalidLimits`] for a zero
    /// limit, and [`SizeError::Read`] when the folder itself cannot be read.
    pub fn run(
        &self,
        uri: &str,
        cancel: &Cancellation,
        mut progress: impl FnMut(DiskUsageProgress),
    ) -> Result<DiskUsageTree, SizeError> {
        let limits = self.limits;
        if limits.max_entries == 0 || limits.max_duration.is_zero() || limits.max_nodes == 0 {
            return Err(SizeError::InvalidLimits);
        }
        let uri = normalise_item(uri)?;
        if is_smb_server(&uri) {
            return Err(SizeError::ServerRoot);
        }
        let mut root_entry = self.provider.inspect(&uri, cancel)?;
        if root_entry.kind != SizeEntryKind::Folder {
            return Err(SizeError::NotAFolder);
        }
        if root_entry.name.is_empty() {
            root_entry.name.clone_from(&uri);
        }
        root_entry.uri.clone_from(&uri);
        let started = Instant::now();
        let mut walk = TreeWalk {
            provider: self.provider,
            limits,
            cancel,
            progress: &mut progress,
            root_filesystem: root_entry.filesystem.clone(),
            counted_files: HashSet::new(),
            status: ScanStatus::Scanning,
            entries: 0,
            skipped: 0,
            errors: 0,
            bytes: 0,
            nodes: 1,
            started,
            last_published: started,
        };
        let mut root = DiskUsageNode::folder(&root_entry);
        let listed = walk.measure(&mut root, 0, true);
        if let Err(error) = listed {
            if !cancel.is_cancelled() {
                return Err(SizeError::Read(error));
            }
            walk.status = ScanStatus::Cancelled;
        }
        let status = match walk.status {
            ScanStatus::Scanning if walk.errors > 0 || walk.skipped > 0 || root.partial => {
                ScanStatus::Partial(PartialReason::EntriesExcluded)
            }
            ScanStatus::Scanning => ScanStatus::Complete,
            other => other,
        };
        if status != ScanStatus::Complete {
            root.partial = true;
        }
        let elapsed = started.elapsed();
        (walk.progress)(DiskUsageProgress {
            entries: walk.entries,
            bytes: root.bytes,
        });
        Ok(DiskUsageTree {
            root,
            status,
            entries: walk.entries,
            skipped: walk.skipped,
            errors: walk.errors,
            elapsed,
        })
    }
}

/// A folder's contents as they are listed: its subfolders, still to
/// measure, its biggest files so far, and the smaller files folded into a
/// running total, so a folder of millions of files holds no more than
/// `cap` of them at a time, also while its subfolders are walked.
struct Listing {
    subfolders: Vec<DiskUsageNode>,
    /// The biggest files so far, the smallest on top, at most `cap`.
    biggest: BinaryHeap<Reverse<BySize>>,
    cap: usize,
    /// The files not among the biggest.
    folded: Folded,
    /// Every counted file's bytes, and how many there are.
    file_bytes: u64,
    file_count: u64,
    /// Items taken from the listing.
    taken: u64,
    /// Something listed was left out or could not be read.
    partial: bool,
}

impl Listing {
    fn new(cap: usize) -> Self {
        Self {
            subfolders: Vec::new(),
            biggest: BinaryHeap::with_capacity(cap.saturating_add(1).min(1024)),
            cap,
            folded: Folded::default(),
            file_bytes: 0,
            file_count: 0,
            taken: 0,
            partial: false,
        }
    }

    /// Counts a file, keeping it while it is among the `cap` biggest.
    fn add_file(&mut self, file: DiskUsageNode) {
        self.file_bytes = self.file_bytes.saturating_add(file.bytes);
        self.file_count += 1;
        self.biggest.push(Reverse(BySize(file)));
        if self.biggest.len() > self.cap {
            if let Some(Reverse(BySize(smallest))) = self.biggest.pop() {
                self.folded.add(smallest.bytes);
            }
        }
    }
}

/// Files folded into one "other files" node.
#[derive(Debug, Clone, Copy, Default)]
struct Folded {
    bytes: u64,
    count: u64,
}

impl Folded {
    fn add(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_add(bytes);
        self.count += 1;
    }
}

/// A file node ordered by its size, then its name.
struct BySize(DiskUsageNode);

impl PartialEq for BySize {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for BySize {}

impl PartialOrd for BySize {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for BySize {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0
            .bytes
            .cmp(&other.0.bytes)
            .then_with(|| other.0.name.cmp(&self.0.name))
    }
}

/// How a regular file counts in a disk-usage scan.
enum FileCount {
    /// Its node, with its bytes.
    Counted(DiskUsageNode),
    /// A hard link to a file counted already.
    AlreadyCounted,
    /// Its size is unknown, so it is left out.
    UnknownSize,
}

/// The state of one running disk-usage scan.
struct TreeWalk<'w> {
    provider: &'w dyn SizeProvider,
    limits: TreeLimits,
    cancel: &'w Cancellation,
    progress: &'w mut dyn FnMut(DiskUsageProgress),
    root_filesystem: Option<String>,
    /// Files already counted, so a hard-linked file counts once.
    counted_files: HashSet<FileIdentity>,
    /// `Scanning` until a limit or Cancel stops the walk.
    status: ScanStatus,
    entries: u64,
    skipped: u64,
    errors: u64,
    /// Bytes counted so far, for progress.
    bytes: u64,
    /// Nodes in the tree so far.
    nodes: usize,
    started: Instant,
    last_published: Instant,
}

impl TreeWalk<'_> {
    /// Lists `folder`, measures its subfolders and totals it. Errors on
    /// the scanned folder itself (depth 0) are returned; below it they
    /// mark the folder partial. When `keep` is false the folder is
    /// totalled without keeping its contents as nodes.
    fn measure(&mut self, folder: &mut DiskUsageNode, depth: usize, keep: bool) -> Result<(), EntryError> {
        // A folder past the node bound keeps no files of its own.
        let mut listing = Listing::new(if keep { self.limits.max_files_per_folder } else { 0 });
        let provider = self.provider;
        let cancel = self.cancel;
        let outcome =
            provider.visit_children(&folder.uri, cancel, &mut |entry| self.take(&entry, &mut listing));
        if let Err(error) = outcome {
            if cancel.is_cancelled() {
                self.status = ScanStatus::Cancelled;
            } else if depth == 0 && listing.taken == 0 {
                return Err(error);
            } else {
                self.errors += 1;
            }
            folder.partial = true;
        }
        folder.partial |= listing.partial;
        folder.bytes = folder.bytes.saturating_add(listing.file_bytes);
        folder.items = folder.items.saturating_add(listing.file_count);
        // Only the bounded heap of candidates is held while the walk goes
        // deeper; the files are settled after the subfolders, which take
        // their nodes first, as the folder's contents are kept.
        let subfolders = std::mem::take(&mut listing.subfolders);
        let keeps_subfolders = keep && self.nodes + subfolders.len() <= self.limits.max_nodes;
        if keeps_subfolders {
            self.nodes += subfolders.len();
        }
        for mut subfolder in subfolders {
            if self.status == ScanStatus::Scanning {
                self.stop_if_due();
            }
            // A folder left unmeasured, after Cancel or a limit, or too deep
            // to list, is left out rather than shown as empty.
            if self.status != ScanStatus::Scanning || depth + 1 >= self.limits.max_depth {
                if self.status == ScanStatus::Scanning {
                    self.skipped += 1;
                }
                folder.partial = true;
                continue;
            }
            let keeps_contents = keeps_subfolders && self.nodes < self.limits.max_nodes;
            // A subfolder that could not be read counted itself as an error
            // and is partial.
            let _ = self.measure(&mut subfolder, depth + 1, keeps_contents);
            folder.partial |= subfolder.partial;
            folder.bytes = folder.bytes.saturating_add(subfolder.bytes);
            folder.items = folder.items.saturating_add(subfolder.items).saturating_add(1);
            if keeps_subfolders {
                folder.children.push(subfolder);
            } else {
                folder.pruned = true;
            }
        }
        if keep {
            self.keep_files(folder, listing.biggest, listing.folded);
        } else if listing.file_count > 0 {
            folder.pruned = true;
        }
        folder.sort_children();
        self.publish();
        Ok(())
    }

    /// Takes one listed item into `listing`, unless the scan must stop
    /// first.
    fn take(&mut self, entry: &SizeEntry, listing: &mut Listing) -> ControlFlow<()> {
        if self.cancel.is_cancelled() {
            self.status = ScanStatus::Cancelled;
            return ControlFlow::Break(());
        }
        if self.entries >= self.limits.max_entries || self.started.elapsed() >= self.limits.max_duration {
            self.status = ScanStatus::Partial(PartialReason::ScanLimitReached);
            return ControlFlow::Break(());
        }
        self.entries += 1;
        listing.taken += 1;
        match entry.kind {
            SizeEntryKind::Unreadable => {
                self.errors += 1;
                listing.partial = true;
            }
            SizeEntryKind::Folder if self.is_excluded_folder(entry) => {
                self.skipped += 1;
                listing.partial = true;
            }
            SizeEntryKind::Folder => listing.subfolders.push(DiskUsageNode::folder(entry)),
            SizeEntryKind::File => match self.file_node(entry) {
                FileCount::Counted(node) => listing.add_file(node),
                FileCount::AlreadyCounted => {}
                FileCount::UnknownSize => listing.partial = true,
            },
            // Safety rule PROP-028: links are never followed and special
            // files never opened.
            SizeEntryKind::Symlink | SizeEntryKind::Other => {
                self.skipped += 1;
                listing.partial = true;
            }
        }
        ControlFlow::Continue(())
    }

    /// Stops the walk when the user cancelled or time ran out.
    fn stop_if_due(&mut self) {
        if self.cancel.is_cancelled() {
            self.status = ScanStatus::Cancelled;
        } else if self.started.elapsed() >= self.limits.max_duration {
            self.status = ScanStatus::Partial(PartialReason::TimeLimitReached);
        }
    }

    /// How a regular file counts.
    fn file_node(&mut self, entry: &SizeEntry) -> FileCount {
        // Safety rule PROP-028: an unknown size is never counted as 0.
        let Some(bytes) = entry.size else {
            self.skipped += 1;
            return FileCount::UnknownSize;
        };
        // A hard-linked file is counted once, however many names it has.
        if let Some(identity) = entry.identity {
            if !self.counted_files.insert(identity) {
                return FileCount::AlreadyCounted;
            }
        }
        self.bytes = self.bytes.saturating_add(bytes);
        FileCount::Counted(DiskUsageNode {
            name: entry.name.clone(),
            uri: entry.uri.clone(),
            kind: DiskUsageKind::File,
            bytes,
            items: 1,
            children: Vec::new(),
            partial: false,
            pruned: false,
        })
    }

    /// Adds `biggest` to `folder`'s children, biggest first, while the tree
    /// has room, and the rest with the `folded` smaller files as one "other
    /// files" node.
    fn keep_files(
        &mut self,
        folder: &mut DiskUsageNode,
        biggest: BinaryHeap<Reverse<BySize>>,
        folded: Folded,
    ) {
        // Ascending order of `Reverse` is descending order of size.
        let mut files: Vec<DiskUsageNode> = biggest
            .into_sorted_vec()
            .into_iter()
            .map(|file| file.0 .0)
            .collect();
        // One node stays free for the folded rest.
        let room = self.limits.max_nodes.saturating_sub(self.nodes + 1);
        let rest = files.split_off(files.len().min(room));
        let mut folded = folded;
        for file in &rest {
            folded.add(file.bytes);
        }
        self.nodes += files.len();
        folder.children.extend(files);
        if folded.count > 0 {
            self.nodes += 1;
            folder.children.push(DiskUsageNode {
                name: String::new(),
                uri: String::new(),
                kind: DiskUsageKind::OtherFiles,
                bytes: folded.bytes,
                items: folded.count,
                children: Vec::new(),
                partial: false,
                pruned: false,
            });
        }
    }

    /// True for a subfolder the scan must not enter (PROP-028).
    fn is_excluded_folder(&self, entry: &SizeEntry) -> bool {
        let is_snapshot_collection = SNAPSHOT_COLLECTION_NAMES.contains(&entry.name.as_str());
        let is_on_other_filesystem = match (&self.root_filesystem, &entry.filesystem) {
            (Some(root), Some(filesystem)) => root != filesystem,
            _ => false,
        };
        is_snapshot_collection || entry.is_mount_point || is_on_other_filesystem
    }

    /// Reports the running totals, at most once per [`PROGRESS_INTERVAL`].
    fn publish(&mut self) {
        let now = Instant::now();
        if now.saturating_duration_since(self.last_published) < PROGRESS_INTERVAL {
            return;
        }
        self.last_published = now;
        (self.progress)(DiskUsageProgress {
            entries: self.entries,
            bytes: self.bytes,
        });
    }
}

/// Builds the disk-usage tree of the folder at `uri` with the default
/// limits, through `lstat` for local folders and GIO metadata elsewhere.
/// This blocks; see [`scan_disk_usage_in_background`].
///
/// # Errors
///
/// As [`DiskUsageScan::run`], and [`SizeError::Read`] when the mount
/// table of this process cannot be read for a local folder.
pub fn scan_disk_usage(
    uri: &str,
    cancel: &Cancellation,
    progress: impl FnMut(DiskUsageProgress),
) -> Result<DiskUsageTree, SizeError> {
    let uri = normalise_item(uri)?;
    if split_location(&uri)?.kind() == LocationKind::Local {
        let provider = LocalSizeProvider::new()?;
        // A link to a folder, opened as the folder, is analyzed at its
        // target; links below it are still never followed.
        let uri = resolve_folder_link(&uri).unwrap_or(uri);
        let provider = provider.for_folder(&uri);
        DiskUsageScan::new(&provider).run(&uri, cancel, progress)
    } else {
        DiskUsageScan::new(&GioSizeProvider).run(&uri, cancel, progress)
    }
}

/// The URI of the folder a local link at `uri` points to, when it is a
/// link to a folder.
fn resolve_folder_link(uri: &str) -> Option<String> {
    let path = gio::prelude::FileExt::path(&gio::File::for_uri(uri))?;
    let is_link = std::fs::symlink_metadata(&path).ok()?.file_type().is_symlink();
    let is_folder = std::fs::metadata(&path).ok()?.is_dir();
    (is_link && is_folder)
        .then(|| std::fs::canonicalize(&path).ok())
        .flatten()
        .map(|target| file_uri(&target))
}

/// [`scan_disk_usage`] on a GIO worker thread. `progress` runs on the
/// worker thread, and no longer once the scan returned.
///
/// # Errors
///
/// As [`scan_disk_usage`], and [`EntryError::Cancelled`] when the user
/// cancelled while the disk or share did not answer.
///
/// # Panics
///
/// Re-raises a panic of the scan on the worker thread, which is a bug.
pub async fn scan_disk_usage_in_background(
    uri: String,
    cancel: Cancellation,
    progress: impl FnMut(DiskUsageProgress) + Send + 'static,
) -> Result<DiskUsageTree, SizeError> {
    let reports = Reports::default();
    let (reporting, cancelling) = (reports.clone(), cancel.clone());
    let mut progress = progress;
    let scan = move || {
        scan_disk_usage(&uri, &cancelling, |so_far| {
            reporting.unless_over(|| progress(so_far));
        })
    };
    let outcome = until_cancelled(&cancel, scan).await;
    reports.end();
    outcome.unwrap_or(Err(SizeError::Read(EntryError::Cancelled)))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::location::file_uri;

    fn scan(provider: &LocalSizeProvider, folder: &Path, limits: TreeLimits) -> DiskUsageTree {
        DiskUsageScan::new(provider)
            .with_limits(limits)
            .run(&file_uri(folder), &Cancellation::new(), |_| {})
            .expect("the folder is scanned")
    }

    fn child<'t>(node: &'t DiskUsageNode, name: &str) -> &'t DiskUsageNode {
        node.children
            .iter()
            .find(|child| child.name == name)
            .unwrap_or_else(|| panic!("{name} is in the tree"))
    }

    #[test]
    fn folders_total_their_contents_biggest_first() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir_all(folder.path().join("Photos/2024")).unwrap();
        fs::write(folder.path().join("Photos/2024/beach.jpg"), vec![0; 3000]).unwrap();
        fs::write(folder.path().join("Photos/cover.jpg"), vec![0; 500]).unwrap();
        fs::write(folder.path().join("notes.txt"), vec![0; 1000]).unwrap();
        let provider = LocalSizeProvider::with_mount_points([]);

        let tree = scan(&provider, folder.path(), TreeLimits::default());

        assert_eq!(tree.status, ScanStatus::Complete);
        assert_eq!(tree.root.bytes, 4500);
        assert_eq!(tree.root.items, 5);
        let names: Vec<_> = tree.root.children.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["Photos", "notes.txt"]);
        let photos = child(&tree.root, "Photos");
        assert_eq!((photos.bytes, photos.items), (3500, 3));
        assert_eq!(child(photos, "2024").bytes, 3000);
    }

    #[test]
    fn a_hard_linked_file_counts_once() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("a")).unwrap();
        fs::create_dir(folder.path().join("b")).unwrap();
        fs::write(folder.path().join("a/video.mkv"), vec![0; 4096]).unwrap();
        fs::hard_link(
            folder.path().join("a/video.mkv"),
            folder.path().join("b/video.mkv"),
        )
        .unwrap();
        let provider = LocalSizeProvider::with_mount_points([]);

        let tree = scan(&provider, folder.path(), TreeLimits::default());

        assert_eq!(tree.root.bytes, 4096);
        let counted = child(&tree.root, "a").bytes + child(&tree.root, "b").bytes;
        assert_eq!(counted, 4096, "one of the two names holds the bytes");
    }

    #[test]
    fn a_mount_point_below_the_folder_is_not_entered() {
        let folder = tempfile::tempdir().unwrap();
        let mounted = folder.path().join("backup-drive");
        fs::create_dir(&mounted).unwrap();
        fs::write(mounted.join("archive.bin"), vec![0; 2048]).unwrap();
        fs::write(folder.path().join("kept.txt"), vec![0; 10]).unwrap();
        let provider = LocalSizeProvider::with_mount_points([mounted]);

        let tree = scan(&provider, folder.path(), TreeLimits::default());

        assert_eq!(tree.root.bytes, 10);
        assert_eq!(tree.skipped, 1);
        assert_eq!(tree.status, ScanStatus::Partial(PartialReason::EntriesExcluded));
        assert!(tree.root.children.iter().all(|node| node.name != "backup-drive"));
    }

    #[test]
    fn a_scan_cancelled_before_it_starts_reads_nothing() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("a"), b"abc").unwrap();
        let provider = LocalSizeProvider::with_mount_points([]);
        let cancel = Cancellation::new();
        cancel.cancel();

        let cancelled = DiskUsageScan::new(&provider).run(&file_uri(folder.path()), &cancel, |_| {});

        assert!(
            matches!(cancelled, Err(SizeError::Read(EntryError::Cancelled))),
            "{cancelled:?}"
        );
    }

    #[test]
    fn cancelling_part_way_marks_the_tree_cancelled() {
        /// Cancels once the scanned folder was listed.
        #[derive(Debug)]
        struct CancelsAfterRoot<'a>(LocalSizeProvider, &'a Cancellation);
        impl SizeProvider for CancelsAfterRoot<'_> {
            fn inspect(&self, uri: &str, cancel: &Cancellation) -> Result<SizeEntry, EntryError> {
                self.0.inspect(uri, cancel)
            }
            fn visit_children(
                &self,
                folder_uri: &str,
                cancel: &Cancellation,
                visit: &mut dyn FnMut(SizeEntry) -> ControlFlow<()>,
            ) -> Result<(), EntryError> {
                let listed = self.0.visit_children(folder_uri, cancel, visit);
                self.1.cancel();
                listed
            }
        }
        let folder = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c"] {
            fs::create_dir(folder.path().join(name)).unwrap();
            fs::write(folder.path().join(name).join("file"), b"x").unwrap();
        }
        let cancel = Cancellation::new();
        let provider = CancelsAfterRoot(LocalSizeProvider::with_mount_points([]), &cancel);

        let tree = DiskUsageScan::new(&provider)
            .run(&file_uri(folder.path()), &cancel, |_| {})
            .unwrap();

        assert_eq!(tree.status, ScanStatus::Cancelled);
        assert!(tree.root.partial);
        assert!(
            tree.root.children.is_empty(),
            "unmeasured folders are not shown as empty"
        );
    }

    #[test]
    fn small_files_past_the_bound_fold_into_one_node() {
        let folder = tempfile::tempdir().unwrap();
        for (index, size) in [50_usize, 40, 30, 20, 10].into_iter().enumerate() {
            fs::write(folder.path().join(format!("file{index}")), vec![0; size]).unwrap();
        }
        let provider = LocalSizeProvider::with_mount_points([]);
        let limits = TreeLimits {
            max_files_per_folder: 2,
            ..TreeLimits::default()
        };

        let tree = scan(&provider, folder.path(), limits);

        assert_eq!(tree.status, ScanStatus::Complete, "folding leaves nothing out");
        assert_eq!(tree.root.bytes, 150);
        let kinds: Vec<_> = tree
            .root
            .children
            .iter()
            .map(|node| (node.kind, node.bytes))
            .collect();
        assert_eq!(
            kinds,
            [
                (DiskUsageKind::OtherFiles, 60),
                (DiskUsageKind::File, 50),
                (DiskUsageKind::File, 40),
            ]
        );
        assert_eq!(tree.root.children[0].items, 3);
    }

    #[test]
    fn a_listing_holds_no_more_than_its_cap_of_files() {
        let mut listing = Listing::new(3);
        for bytes in 1..=1000_u64 {
            listing.add_file(DiskUsageNode {
                name: format!("f{bytes}"),
                uri: String::new(),
                kind: DiskUsageKind::File,
                bytes,
                items: 1,
                children: Vec::new(),
                partial: false,
                pruned: false,
            });
            assert!(listing.biggest.len() <= 3);
        }

        assert_eq!((listing.file_count, listing.file_bytes), (1000, 500_500));
        assert_eq!(
            (listing.folded.count, listing.folded.bytes),
            (997, 500_500 - 999 - 998 - 1000)
        );
        let kept: Vec<u64> = listing
            .biggest
            .into_sorted_vec()
            .into_iter()
            .map(|file| file.0 .0.bytes)
            .collect();
        assert_eq!(kept, [1000, 999, 998]);
    }

    #[test]
    fn folders_past_the_depth_limit_are_left_out() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir_all(folder.path().join("a/b/c")).unwrap();
        fs::write(folder.path().join("a/b/c/deep.bin"), vec![0; 100]).unwrap();
        fs::write(folder.path().join("a/top.bin"), vec![0; 7]).unwrap();
        let provider = LocalSizeProvider::with_mount_points([]);
        let limits = TreeLimits {
            max_depth: 2,
            ..TreeLimits::default()
        };

        let tree = scan(&provider, folder.path(), limits);

        assert_eq!(tree.root.bytes, 7);
        assert_eq!(tree.status, ScanStatus::Partial(PartialReason::EntriesExcluded));
        let a = child(&tree.root, "a");
        assert!(a.partial);
        assert!(
            a.children.iter().all(|node| node.name != "b"),
            "b was not measured"
        );
    }

    #[test]
    fn the_entry_limit_stops_the_scan_as_partial() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c", "d"] {
            fs::write(folder.path().join(name), b"x").unwrap();
        }
        let provider = LocalSizeProvider::with_mount_points([]);
        let limits = TreeLimits {
            max_entries: 2,
            ..TreeLimits::default()
        };

        let tree = scan(&provider, folder.path(), limits);

        assert_eq!(tree.status, ScanStatus::Partial(PartialReason::ScanLimitReached));
        assert_eq!(tree.entries, 2);
        assert_eq!(tree.root.bytes, 2);
    }

    /// Near the node bound a folder's subfolders keep their nodes before
    /// its own files do, so their space stays in the list and treemap.
    #[test]
    fn subfolders_take_their_nodes_before_the_folders_own_files() {
        let folder = tempfile::tempdir().unwrap();
        for file in 0..8 {
            fs::write(folder.path().join(format!("file{file}")), vec![0; 10]).unwrap();
        }
        for name in ["a", "b", "c", "d", "e"] {
            fs::create_dir(folder.path().join(name)).unwrap();
            fs::write(folder.path().join(name).join("inside"), vec![0; 100]).unwrap();
        }
        let provider = LocalSizeProvider::with_mount_points([]);
        let limits = TreeLimits {
            max_nodes: 10,
            ..TreeLimits::default()
        };

        let tree = scan(&provider, folder.path(), limits);

        assert_eq!(tree.root.bytes, 580);
        assert!(!tree.root.pruned, "every subfolder is kept");
        let folders = tree.root.children.iter().filter(|node| node.is_folder()).count();
        assert_eq!(folders, 5);
        assert!(
            tree.root
                .children
                .iter()
                .any(|node| node.kind == DiskUsageKind::OtherFiles),
            "the folder's own files are folded"
        );
    }

    #[test]
    fn the_node_bound_keeps_totals_and_drops_contents() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c"] {
            fs::create_dir(folder.path().join(name)).unwrap();
            for file in 0..4 {
                fs::write(folder.path().join(name).join(format!("f{file}")), vec![0; 10]).unwrap();
            }
        }
        let provider = LocalSizeProvider::with_mount_points([]);
        let limits = TreeLimits {
            max_nodes: 8,
            ..TreeLimits::default()
        };

        let tree = scan(&provider, folder.path(), limits);

        assert_eq!(tree.root.bytes, 120, "every file is still counted");
        assert_eq!(tree.status, ScanStatus::Complete, "the totals are whole");
        assert!(tree.root.node_count() <= 8, "{}", tree.root.node_count());
        let pruned: Vec<_> = tree.root.children.iter().filter(|node| node.pruned).collect();
        assert!(!pruned.is_empty());
        assert!(pruned
            .iter()
            .all(|node| node.bytes == 40 && node.children.is_empty()));
    }

    #[test]
    fn a_link_to_a_folder_is_analyzed_at_its_target() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("target")).unwrap();
        fs::write(folder.path().join("target/data.bin"), vec![0; 64]).unwrap();
        std::os::unix::fs::symlink(folder.path().join("target"), folder.path().join("link")).unwrap();

        let tree = scan_disk_usage(
            &file_uri(&folder.path().join("link")),
            &Cancellation::new(),
            |_| {},
        )
        .expect("the link's folder is scanned");

        assert_eq!(tree.root.bytes, 64);
    }

    #[test]
    fn a_file_is_not_scanned_as_a_folder() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("report.pdf");
        fs::write(&file, b"%PDF").unwrap();
        let provider = LocalSizeProvider::with_mount_points([]);

        let refused = DiskUsageScan::new(&provider).run(&file_uri(&file), &Cancellation::new(), |_| {});

        assert_eq!(refused, Err(SizeError::NotAFolder));
    }

    #[test]
    fn descendant_follows_child_indexes() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir_all(folder.path().join("a/b")).unwrap();
        fs::write(folder.path().join("a/b/f"), b"xy").unwrap();
        let provider = LocalSizeProvider::with_mount_points([]);

        let tree = scan(&provider, folder.path(), TreeLimits::default());

        assert_eq!(
            tree.root.descendant(&[0, 0]).map(|node| node.name.as_str()),
            Some("b")
        );
        assert_eq!(tree.root.descendant(&[0, 0, 0]).map(|node| node.bytes), Some(2));
        assert!(tree.root.descendant(&[3]).is_none());
    }
}
