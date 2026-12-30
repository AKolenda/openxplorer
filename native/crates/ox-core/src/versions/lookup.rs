// SPDX-License-Identifier: AGPL-3.0-only
//! Finding the previous versions of one item (PROP-032).
//!
//! Ports `PreviousVersions.candidates` and `PreviousVersions.list` from
//! `v2.0.0:desktop/previous_versions.py`. The lookup reads the metadata of
//! snapshot folders the server already exposes and, for an SMB share's
//! item, of the shadow copies the server lists
//! ([`ShadowCopyLister`]). It never creates snapshots, so finding nothing
//! does not prove that there is no history.

use std::cmp::Reverse;
use std::sync::Arc;

use super::paths::{child_uri, relative_uri, SNAPPER_FILES_FOLDER};
use super::provider::{CollectionListing, GioSnapshotProvider, SnapshotProvider};
use super::shadow_copies::{is_shadow_copy_token, ShadowCopyError, ShadowCopyLister};
use super::{PreviousVersions, SnapshotDate, SnapshotLayout, SnapshotSource, VersionsError};
use crate::entry::{Entry, EntryError};
use crate::location::{normalise_item, split_location, ItemKind, LocationError, LocationKind};
use crate::transfer::Cancellation;

/// The most versions one lookup returns.
pub const MAX_VERSIONS: usize = 100;

/// The most entries read from one snapshot collection folder.
const MAX_SNAPSHOTS_PER_COLLECTION: usize = 100;

/// The most warnings one lookup returns.
const MAX_WARNINGS: usize = 8;

/// The name under which the app presents where versions come from.
pub const PROVIDER_NAME: &str = crate::i18n::message_id("Exposed snapshot folders");

/// The explanation shown when a lookup finds no version.
pub const NO_VERSIONS_FOUND: &str = crate::i18n::message_id(
    "No matching previous versions were found in readable snapshot \
     folders. This does not prove that your server has no snapshots \
     or backups.",
);

/// The collection folders looked for at the root of an SMB share. `#` is
/// escaped because it is part of a URI.
const SHARE_COLLECTIONS: [(&str, SnapshotLayout); 4] = [
    (".snapshot", SnapshotLayout::Direct),
    ("%23snapshot", SnapshotLayout::Direct),
    (".zfs/snapshot", SnapshotLayout::Direct),
    (".snapshots", SnapshotLayout::Snapper),
];

/// The collection folders looked for next to other items. `#snapshot` is
/// a Synology SMB convention, so it is only looked for on shares.
const NEARBY_COLLECTIONS: [(&str, SnapshotLayout); 3] = [
    (".snapshot", SnapshotLayout::Direct),
    (".zfs/snapshot", SnapshotLayout::Direct),
    (".snapshots", SnapshotLayout::Snapper),
];

/// One previous version of an item: the item as it is inside one
/// snapshot. A previous version is always read-only (PROP-024).
#[derive(Debug, Clone, PartialEq)]
pub struct PreviousVersion {
    /// The item inside the snapshot, queried without following links. Its
    /// `uri` is where the version is: Browse opens it, and Restore a copy
    /// copies from it.
    pub entry: Entry,
    /// The snapshot's folder name, which is the version's name. Dates are
    /// read from it, never from `snapshot_modified` (PROP-020).
    pub label: String,
    /// The snapshot's own folder, where a tab browsing the version starts
    /// its "Previous version" badge.
    pub snapshot_root: String,
    /// The snapshot collection folder the version was found in (Python's
    /// `source`).
    pub collection: String,
    /// When the snapshot folder was last modified, in seconds since the
    /// Unix epoch. This is not when the snapshot was taken.
    pub snapshot_modified: Option<u64>,
}

impl PreviousVersion {
    /// The date in the snapshot's name, if it has one (PROP-020). Never
    /// [`snapshot_modified`](Self::snapshot_modified): that is when the
    /// snapshot folder last changed, which can describe the live folder
    /// rather than when the snapshot was taken.
    pub fn date(&self) -> Option<SnapshotDate> {
        SnapshotDate::from_snapshot_name(&self.label)
    }
}

/// The outcome of one lookup.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionList {
    /// The versions found, by snapshot name in descending order, so names
    /// that start with a date list the newest first.
    pub versions: Vec<PreviousVersion>,
    /// The snapshot collection folders that could be read (Python's
    /// `sources`).
    pub collections: Vec<String>,
    /// Why some collections or snapshots could not be checked, at most
    /// eight. An item missing from a snapshot is not a warning.
    pub warnings: Vec<String>,
    /// True when a collection held more than 100 entries or the lookup
    /// stopped at [`MAX_VERSIONS`].
    pub is_truncated: bool,
    /// The configured sources whose live folder holds the item.
    pub configured: Vec<SnapshotSource>,
}

impl VersionList {
    /// [`NO_VERSIONS_FOUND`] when no version was found.
    pub fn message(&self) -> Option<&'static str> {
        self.versions
            .is_empty()
            .then(|| crate::i18n::gettext_static(NO_VERSIONS_FOUND))
    }
}

impl PreviousVersions {
    /// Finds the previous versions of the item at `uri`, a file or folder
    /// as `kind` says, by reading snapshot collections through `provider`.
    /// Every collection that can be read becomes a known snapshot root.
    /// This blocks; see
    /// [`find_versions_in_background`](Self::find_versions_in_background).
    ///
    /// Where it looks: the configured source whose live folder holds the
    /// item most specifically; without one, for an SMB share's item, the
    /// shadow copies its server lists or, when it lists none, the
    /// collection folders at the root of the share; or else next to the
    /// item (in its folder for a file). A filesystem root
    /// cannot be inferred from a path, so local items are only looked up
    /// nearby unless a source is configured.
    ///
    /// # Errors
    ///
    /// [`VersionsError::Location`] for an address the location rules
    /// refuse, and [`VersionsError::Cancelled`] once `cancel` is cancelled.
    /// Everything else becomes a warning in the list.
    pub fn find_versions(
        &self,
        provider: &dyn SnapshotProvider,
        uri: &str,
        kind: ItemKind,
        cancel: &Cancellation,
    ) -> Result<VersionList, VersionsError> {
        self.find_versions_as_found(provider, uri, kind, cancel, &mut |_| {})
    }

    /// [`find_versions`](Self::find_versions), telling `found` of each
    /// version as soon as it is known. A share answers one question at a
    /// time, so the whole list can take many seconds. The snapshots of a
    /// collection are checked newest first; the list returned at the end
    /// holds the same versions, in its own order.
    ///
    /// # Errors
    ///
    /// As [`find_versions`](Self::find_versions).
    pub fn find_versions_as_found(
        &self,
        provider: &dyn SnapshotProvider,
        uri: &str,
        kind: ItemKind,
        cancel: &Cancellation,
        found: &mut dyn FnMut(&PreviousVersion),
    ) -> Result<VersionList, VersionsError> {
        let uri = normalise_item(uri)?;
        let configured = self.sources();
        let covering: Vec<SnapshotSource> = configured
            .iter()
            .filter(|source| source.covers(&uri))
            .cloned()
            .collect();
        let mut search = VersionSearch::new(provider, &uri, cancel, found);
        // A share's server, asked as Windows asks it, names every shadow
        // copy, newest first; its snapshot folders are only read when it
        // names none. The share root is not remembered as a snapshot
        // root, which would make the live share read-only: each `@GMT-`
        // folder is read-only by its name (PROP-024).
        // An item already inside a snapshot has no shadow copies of its own.
        let asks_server = covering.is_empty() && !self.protected_locations().is_protected(&uri);
        if let (Some(lister), Some(share_root), true) =
            (self.shadow_copy_lister(), smb_share_root(&uri), asks_server)
        {
            if search.check_shadow_copies(lister, &share_root)? {
                return Ok(search.finish(covering));
            }
        }
        for source in candidate_sources(&configured, &uri, kind) {
            check_cancelled(cancel)?;
            let Some(listing) = search.read_collection(&source)? else {
                continue;
            };
            self.remember_collection(source.collection());
            search.check_snapshots(&source, &listing.snapshots)?;
            if search.is_full() {
                break;
            }
        }
        Ok(search.finish(covering))
    }

    /// [`find_versions_as_found`](Self::find_versions_as_found) with GIO, on
    /// a GIO worker thread, where `found` runs too, so the window can await
    /// it without blocking. Cancelling `cancel` also aborts the GIO call in
    /// progress. `found` is dropped before the result is ready.
    ///
    /// # Errors
    ///
    /// As [`find_versions`](Self::find_versions).
    ///
    /// # Panics
    ///
    /// Re-raises a panic of the lookup on the worker thread, which is a bug.
    pub async fn find_versions_in_background(
        self: Arc<Self>,
        uri: String,
        kind: ItemKind,
        cancel: Cancellation,
        mut found: impl FnMut(&PreviousVersion) + Send + 'static,
    ) -> Result<VersionList, VersionsError> {
        let worker = gio::spawn_blocking(move || {
            self.find_versions_as_found(&GioSnapshotProvider, &uri, kind, &cancel, &mut found)
        });
        match worker.await {
            Ok(outcome) => outcome,
            // A panicking lookup is a bug; it surfaces where it is awaited.
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }
}

/// The sources to read for the item at the canonical `uri`, in order.
fn candidate_sources(configured: &[SnapshotSource], uri: &str, kind: ItemKind) -> Vec<SnapshotSource> {
    // `min_by_key` keeps the first of equally long live folders, as the
    // stable sort of the Python app does.
    let most_specific = configured
        .iter()
        .filter(|source| source.covers(uri))
        .min_by_key(|source| Reverse(source.live().len()));
    if let Some(source) = most_specific {
        return vec![source.clone()];
    }
    if let Some(share_root) = smb_share_root(uri) {
        return nearby_sources(&share_root, &SHARE_COLLECTIONS);
    }
    let folder = match kind {
        ItemKind::Folder => uri,
        ItemKind::File => uri.rsplit_once('/').map_or(uri, |(parent, _)| parent),
    };
    nearby_sources(folder, &NEARBY_COLLECTIONS)
}

/// `smb://server/share` for a location inside an SMB share; `None` for
/// other locations and for a whole server.
fn smb_share_root(uri: &str) -> Option<String> {
    let parts = split_location(uri).ok()?;
    if parts.kind() != LocationKind::Smb {
        return None;
    }
    let share = parts.path.trim_matches('/').split('/').next()?;
    if share.is_empty() {
        return None;
    }
    Some(format!("smb://{}/{share}", parts.authority))
}

/// One source per collection folder name, all for the live folder `live`.
fn nearby_sources(live: &str, collections: &[(&str, SnapshotLayout)]) -> Vec<SnapshotSource> {
    collections
        .iter()
        .map(|&(name, layout)| SnapshotSource::nearby(live, name, layout))
        .collect()
}

/// The folder of the snapshot named `name` in the collection of `source`.
fn snapshot_root(source: &SnapshotSource, name: &str) -> Result<String, LocationError> {
    let root = child_uri(source.collection(), name)?;
    Ok(match source.layout() {
        SnapshotLayout::Direct => root,
        SnapshotLayout::Snapper => format!("{root}/{SNAPPER_FILES_FOLDER}"),
    })
}

/// Stops the lookup once the user cancelled.
fn check_cancelled(cancel: &Cancellation) -> Result<(), VersionsError> {
    if cancel.is_cancelled() {
        Err(VersionsError::Cancelled)
    } else {
        Ok(())
    }
}

/// Why one snapshot could not be checked for the item.
#[derive(Debug, thiserror::Error)]
enum SnapshotProblem {
    /// The snapshot's name cannot be part of a location.
    #[error(transparent)]
    Name(#[from] LocationError),
    /// The item is not below the source's live folder.
    #[error("{}", crate::i18n::gettext("This item is outside the live folder."))]
    OutsideLiveFolder,
    /// The item could not be queried in the snapshot.
    #[error(transparent)]
    Read(#[from] EntryError),
}

/// What one snapshot of a collection adds to the list.
enum Outcome {
    /// The item as it was in the snapshot.
    Version(Box<PreviousVersion>),
    /// Why the snapshot could not be checked.
    Warning(String),
}

/// The state of one lookup.
struct VersionSearch<'a> {
    provider: &'a dyn SnapshotProvider,
    /// The canonical URI of the item whose versions are wanted.
    uri: &'a str,
    cancel: &'a Cancellation,
    /// Told of each version as soon as it is known.
    found: &'a mut dyn FnMut(&PreviousVersion),
    versions: Vec<PreviousVersion>,
    collections: Vec<String>,
    warnings: Vec<String>,
    is_truncated: bool,
}

impl<'a> VersionSearch<'a> {
    fn new(
        provider: &'a dyn SnapshotProvider,
        uri: &'a str,
        cancel: &'a Cancellation,
        found: &'a mut dyn FnMut(&PreviousVersion),
    ) -> Self {
        Self {
            provider,
            uri,
            cancel,
            found,
            versions: Vec::new(),
            collections: Vec::new(),
            warnings: Vec::new(),
            is_truncated: false,
        }
    }

    /// True once [`MAX_VERSIONS`] versions were found.
    fn is_full(&self) -> bool {
        self.versions.len() >= MAX_VERSIONS
    }

    /// Lists the collection of `source`, or records why it could not be
    /// read and returns `None`.
    fn read_collection(
        &mut self,
        source: &SnapshotSource,
    ) -> Result<Option<CollectionListing>, VersionsError> {
        let collection = source.collection();
        match self
            .provider
            .list_collection(collection, MAX_SNAPSHOTS_PER_COLLECTION, self.cancel)
        {
            Ok(listing) => {
                self.collections.push(collection.to_owned());
                self.is_truncated |= listing.has_more;
                Ok(Some(listing))
            }
            Err(error) => {
                check_cancelled(self.cancel)?;
                self.warnings.push(format!("{collection}: {error}"));
                Ok(None)
            }
        }
    }

    /// Looks for the item in each snapshot folder of the collection of
    /// `source`. Links and files in the collection are not snapshots.
    ///
    /// The newest-named snapshots are checked first when all of them will
    /// be. When [`MAX_VERSIONS`] can cut the collection short, they are
    /// checked as the server lists them, as that decides which versions the
    /// list holds.
    fn check_snapshots(&mut self, source: &SnapshotSource, snapshots: &[Entry]) -> Result<(), VersionsError> {
        // Safety rule PROP-032: only real folders in a collection are
        // snapshots; a link is never followed out of the collection.
        let mut folders: Vec<(usize, &Entry)> = snapshots
            .iter()
            .filter(|snapshot| snapshot.is_dir && !snapshot.is_symlink)
            .enumerate()
            .collect();
        if folders.len() <= MAX_VERSIONS.saturating_sub(self.versions.len()) {
            folders.sort_by(|(_, first), (_, second)| second.name.cmp(&first.name));
        }
        // What each snapshot gave, put back in the server's order below, in
        // which the warnings are told and equal names are kept.
        let mut outcomes: Vec<(usize, Outcome)> = Vec::new();
        let mut count = self.versions.len();
        for (index, snapshot) in folders {
            check_cancelled(self.cancel)?;
            match self.version_in(source, snapshot) {
                Ok(Some(version)) => {
                    (self.found)(&version);
                    count += 1;
                    outcomes.push((index, Outcome::Version(Box::new(version))));
                }
                Ok(None) => {}
                Err(problem) => {
                    if let Some(warning) = self.warning_of(&snapshot.name, &problem)? {
                        outcomes.push((index, Outcome::Warning(warning)));
                    }
                }
            }
            if count >= MAX_VERSIONS {
                self.is_truncated = true;
                break;
            }
        }
        outcomes.sort_by_key(|(index, _)| *index);
        for (_, outcome) in outcomes {
            match outcome {
                Outcome::Version(version) => self.versions.push(*version),
                Outcome::Warning(warning) => self.warnings.push(warning),
            }
        }
        Ok(())
    }

    /// The item in `snapshot`, or `None` when it is a link there.
    fn version_in(
        &self,
        source: &SnapshotSource,
        snapshot: &Entry,
    ) -> Result<Option<PreviousVersion>, SnapshotProblem> {
        let snapshot_root = snapshot_root(source, &snapshot.name)?;
        let relative = relative_uri(self.uri, source.live()).ok_or(SnapshotProblem::OutsideLiveFolder)?;
        let item_uri = child_uri(source.collection(), &snapshot.name)?;
        let layout = (source.layout() == SnapshotLayout::Snapper).then_some(SNAPPER_FILES_FOLDER);
        let components: Vec<&str> = layout
            .into_iter()
            .chain(relative.split('/').filter(|part| !part.is_empty()))
            .collect();
        let Some(entry) = self.walk(item_uri, snapshot.clone(), &components)? else {
            return Ok(None);
        };
        Ok(Some(PreviousVersion {
            entry,
            label: snapshot.name.clone(),
            snapshot_root,
            collection: source.collection().to_owned(),
            snapshot_modified: snapshot.modified.and_then(|seconds| u64::try_from(seconds).ok()),
        }))
    }

    /// Follows `components` down from `start`, the folder at `start_uri`,
    /// to the item; `None` when the item is a link or lies below one.
    ///
    /// The item itself is asked for first: many snapshots do not have it,
    /// and then the folders above it need not be asked about, which on a
    /// share costs a round trip or more each.
    fn walk(
        &self,
        start_uri: String,
        start: Entry,
        components: &[&str],
    ) -> Result<Option<Entry>, SnapshotProblem> {
        let mut item = None;
        if components.len() > 1 && start.is_dir && !start.is_symlink {
            let queried = self
                .provider
                .inspect(&format!("{start_uri}/{}", components.join("/")), self.cancel);
            match queried {
                Err(EntryError::NotFound(message)) => return Err(EntryError::NotFound(message).into()),
                // Any other answer counts only once every folder above the
                // item was checked, which also names what went wrong there.
                other => item = other.ok(),
            }
        }
        let mut item_uri = start_uri;
        let mut entry = start;
        // NOFOLLOW_SYMLINKS checks only the final component of a query.
        // Inspect each descendant before proceeding through it, including
        // Snapper's layout directory, so a static link cannot make a live
        // file appear to be a previous version. These metadata checks do
        // not make traversal atomic against concurrent replacements.
        for (index, component) in components.iter().enumerate() {
            if !entry.is_dir || entry.is_symlink {
                return Ok(None);
            }
            item_uri.push('/');
            item_uri.push_str(component);
            let is_item = index + 1 == components.len();
            entry = match item.take_if(|_| is_item) {
                Some(item) => item,
                None => self.provider.inspect(&item_uri, self.cancel)?,
            };
            if entry.is_symlink {
                return Ok(None);
            }
        }
        entry.uri = item_uri;
        Ok(Some(entry))
    }

    /// Looks for the item in each shadow copy the server of the share at
    /// `share_root` lists, newest first, or records why it could not ask.
    /// Returns whether the server listed any.
    fn check_shadow_copies(
        &mut self,
        lister: &dyn ShadowCopyLister,
        share_root: &str,
    ) -> Result<bool, VersionsError> {
        let copies = match lister.list(self.uri, self.cancel) {
            Ok(copies) => copies,
            Err(ShadowCopyError::Cancelled) => return Err(VersionsError::Cancelled),
            Err(error) => {
                check_cancelled(self.cancel)?;
                self.warnings.push(format!("{share_root}: {error}"));
                return Ok(false);
            }
        };
        // At most as many shadow copies are checked as snapshot folders are
        // read from a collection, so an item missing from most of them
        // costs a bounded number of queries.
        self.is_truncated |= copies.is_truncated || copies.tokens.len() > MAX_SNAPSHOTS_PER_COLLECTION;
        let tokens = copies.tokens.iter().take(MAX_SNAPSHOTS_PER_COLLECTION);
        for token in tokens.filter(|token| is_shadow_copy_token(token)) {
            check_cancelled(self.cancel)?;
            match self.version_in_shadow_copy(share_root, token) {
                Ok(Some(version)) => {
                    (self.found)(&version);
                    self.versions.push(version);
                }
                Ok(None) => {}
                Err(problem) => {
                    let warning = self.warning_of(token, &problem)?;
                    self.warnings.extend(warning);
                }
            }
            if self.is_full() {
                self.is_truncated = true;
                break;
            }
        }
        Ok(!copies.tokens.is_empty())
    }

    /// The item in the shadow copy `token` of the share at `share_root`,
    /// or `None` when it is a link there.
    fn version_in_shadow_copy(
        &self,
        share_root: &str,
        token: &str,
    ) -> Result<Option<PreviousVersion>, SnapshotProblem> {
        let relative = relative_uri(self.uri, share_root).ok_or(SnapshotProblem::OutsideLiveFolder)?;
        let snapshot_root = child_uri(share_root, token)?;
        // The shadow copy's own folder is checked too, as a snapshot folder
        // in a collection is: NOFOLLOW_SYMLINKS checks only the last
        // component of a query.
        let root = self.provider.inspect(&snapshot_root, self.cancel)?;
        if !root.is_dir || root.is_symlink {
            return Ok(None);
        }
        let components: Vec<&str> = relative.split('/').filter(|part| !part.is_empty()).collect();
        let Some(entry) = self.walk(snapshot_root.clone(), root, &components)? else {
            return Ok(None);
        };
        Ok(Some(PreviousVersion {
            entry,
            label: token.to_owned(),
            snapshot_root,
            collection: share_root.to_owned(),
            snapshot_modified: None,
        }))
    }

    /// Why the snapshot `name` could not be checked, for the list's
    /// warnings; `None` when the item is simply missing from it.
    fn warning_of(&self, name: &str, problem: &SnapshotProblem) -> Result<Option<String>, VersionsError> {
        check_cancelled(self.cancel)?;
        // An item missing from an older snapshot is normal, while
        // permission and network failures must not look like "no history".
        if matches!(problem, SnapshotProblem::Read(EntryError::NotFound(_))) {
            return Ok(None);
        }
        Ok(Some(format!("{name}: {problem}")))
    }

    /// The list, with the newest-named versions first.
    fn finish(self, configured: Vec<SnapshotSource>) -> VersionList {
        let mut versions = self.versions;
        // A stable sort, so versions with the same name keep the order of
        // their collections, as in the Python app.
        versions.sort_by(|first, second| second.label.cmp(&first.label));
        let mut warnings = self.warnings;
        warnings.truncate(MAX_WARNINGS);
        VersionList {
            versions,
            collections: self.collections,
            warnings,
            is_truncated: self.is_truncated,
            configured,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The collection URIs of `sources`.
    fn collections(sources: &[SnapshotSource]) -> Vec<&str> {
        sources.iter().map(SnapshotSource::collection).collect()
    }

    /// parity: PROP-032
    #[test]
    fn an_smb_item_is_looked_up_at_its_share_root() {
        let sources = candidate_sources(&[], "smb://nas/share/work/report.pdf", ItemKind::File);

        assert_eq!(
            collections(&sources),
            [
                "smb://nas/share/.snapshot",
                "smb://nas/share/%23snapshot",
                "smb://nas/share/.zfs/snapshot",
                "smb://nas/share/.snapshots",
            ]
        );
        assert!(sources.iter().all(|source| source.live() == "smb://nas/share"));
        assert_eq!(sources[3].layout(), SnapshotLayout::Snapper);
    }

    /// parity: PROP-032
    #[test]
    fn a_local_file_is_looked_up_next_to_it_and_a_folder_inside_it() {
        let for_file = candidate_sources(&[], "file:///srv/data/report.pdf", ItemKind::File);
        let for_folder = candidate_sources(&[], "file:///srv/data", ItemKind::Folder);

        let expected = [
            "file:///srv/data/.snapshot",
            "file:///srv/data/.zfs/snapshot",
            "file:///srv/data/.snapshots",
        ];
        assert_eq!(collections(&for_file), expected);
        assert_eq!(collections(&for_folder), expected);
        assert!(for_file.iter().all(|source| source.live() == "file:///srv/data"));
    }

    /// parity: PROP-032
    #[test]
    fn the_most_specific_configured_source_is_the_only_candidate() {
        let configured = [
            SnapshotSource::new(
                "smb://nas/share",
                "smb://nas/backups/share",
                SnapshotLayout::Direct,
            )
            .unwrap(),
            SnapshotSource::new(
                "smb://nas/share/work",
                "smb://nas/backups/work",
                SnapshotLayout::Snapper,
            )
            .unwrap(),
            SnapshotSource::new(
                "smb://nas/other",
                "smb://nas/backups/other",
                SnapshotLayout::Direct,
            )
            .unwrap(),
        ];

        let sources = candidate_sources(&configured, "smb://nas/share/work/a.txt", ItemKind::File);

        assert_eq!(sources, [configured[1].clone()]);
    }

    #[test]
    fn a_whole_server_is_not_a_share() {
        assert_eq!(smb_share_root("smb://nas/"), None);
        assert_eq!(smb_share_root("file:///srv"), None);
        assert_eq!(
            smb_share_root("smb://nas:1445/share/a").as_deref(),
            Some("smb://nas:1445/share")
        );
    }

    #[test]
    fn a_snapper_snapshot_keeps_its_files_in_a_snapshot_folder() {
        let snapper = SnapshotSource::nearby("file:///home", ".snapshots", SnapshotLayout::Snapper);
        let direct = SnapshotSource::nearby("file:///home", ".snapshot", SnapshotLayout::Direct);

        assert_eq!(
            snapshot_root(&snapper, "42").as_deref(),
            Ok("file:///home/.snapshots/42/snapshot")
        );
        assert_eq!(
            snapshot_root(&direct, "daily 1").as_deref(),
            Ok("file:///home/.snapshot/daily%201")
        );
    }
}
