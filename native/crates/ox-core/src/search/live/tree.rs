// SPDX-License-Identifier: AGPL-3.0-only
//! Which folders a live search walks and which metadata it can read.

use gio::prelude::*;

use crate::entry::{entry_from_info, Entry, FolderSpelling, ATTRIBUTES};
use crate::location::{is_smb_location, require_share};
use crate::search::mounts::{mount_for_path, read_mounts, Mount};
use crate::search::policy::RootStorage;
use crate::search::text::local_path;

/// Asking for the full content type or the icon can make GIO open a
/// file on a CIFS mount to identify it. The fast type uses its name.
const SMB_ATTRIBUTES: &str = concat!(
    "standard::name,standard::display-name,standard::type,standard::is-hidden,",
    "standard::is-symlink,standard::is-virtual,standard::size,standard::target-uri,",
    "standard::fast-content-type,time::modified,time::created,time::access",
);

/// Only local searches may read file contents or enter archives.
pub fn is_local_search_folder(folder: &str) -> bool {
    RootStorage::current(folder) == RootStorage::Local
}

/// What the walk may read. Only a search started inside an SMB share
/// may descend into it, never one started above its mount or on a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchTree {
    Local,
    Smb,
    ListingOnly,
}

impl SearchTree {
    pub(super) fn of(folder: &str, mounts: Option<&[Mount]>) -> Self {
        if RootStorage::of(folder, mounts) == RootStorage::Local {
            return Self::Local;
        }
        if is_smb_location(folder) && require_share(folder).is_ok() {
            return Self::Smb;
        }
        let Some(path) = local_path(folder) else {
            return Self::ListingOnly;
        };
        let Some(mount) = mounts.and_then(|mounts| mount_for_path(&path, mounts)) else {
            return Self::ListingOnly;
        };
        match mount.filesystem_type.as_str() {
            "cifs" | "smb3" => Self::Smb,
            "fuse.gvfsd-fuse" if crate::network::in_smb_export(&path, &mount.path) => Self::Smb,
            _ => Self::ListingOnly,
        }
    }

    /// The listing attributes and link policy for this walk.
    pub(super) fn attributes(self) -> (&'static str, gio::FileQueryInfoFlags) {
        match self {
            Self::Smb => (SMB_ATTRIBUTES, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS),
            Self::Local | Self::ListingOnly => (ATTRIBUTES, gio::FileQueryInfoFlags::NONE),
        }
    }

    /// A search result built from the directory listing. SMB rows need
    /// no extra reads, even when the share has a local mount point.
    pub(super) fn entry(
        self,
        spelling: &FolderSpelling<'_>,
        child: &gio::File,
        info: &gio::FileInfo,
    ) -> Entry {
        if self == Self::Smb && child.is_native() {
            // A file: URI does not get entry_from_info's network fallback.
            if let Some(guess) = info.attribute_string("standard::fast-content-type") {
                info.set_content_type(&guess);
            }
        }
        let mut entry = entry_from_info(child, info);
        if self == Self::Smb {
            spelling.apply(&mut entry, info);
        } else if self == Self::Local {
            crate::entry::read_colour_tags(&mut entry, child);
        }
        entry
    }
}

/// Whether a search can walk the subfolders of `folder` by name. A
/// server's list of shares is never a starting point.
pub fn walks_subfolders(folder: &str) -> bool {
    SearchTree::of(folder, read_mounts().ok().as_deref()) != SearchTree::ListingOnly
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::archive::ArchiveBrowser;
    use crate::location::normalise_item;
    use crate::search::live::{tests::search_of, walk_with_mounts};
    use crate::search::policy::IndexScope;
    use crate::search::SearchIn;

    /// A simulated SMB mount over a disposable tree exercises GIO's real
    /// enumerator without contacting a server. Only names may match,
    /// even with File contents and Include compressed files turned on.
    ///
    /// parity: SRCH-035, SRCH-036, SRCH-046
    #[test]
    fn a_step_search_on_an_smb_mount_finds_nested_names_only() {
        use rustix::fs::inotify::{self, CreateFlags, WatchFlags};

        let base = tempfile::tempdir().unwrap();
        let root = base.path();
        for folder in ["Plans/Revision 2", "Other", ".hidden", "#snapshot"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        for name in [
            "Plans/base.step",
            "Plans/Revision 2/Bracket.STEP",
            "Other/elsewhere.step",
            ".hidden/secret.step",
            "#snapshot/old.step",
        ] {
            fs::write(root.join(name), b"x").unwrap();
        }
        fs::write(root.join("notes.txt"), b"contains .step").unwrap();
        // A file with no extension tempts GIO to read it to guess its type.
        let unknown = root.join("Plans/untitled");
        fs::write(&unknown, b"contains .step").unwrap();
        let opened = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
        inotify::add_watch(&opened, &unknown, WatchFlags::OPEN).unwrap();
        symlink(root.join("Other"), root.join("link")).unwrap();
        let zip = crate::ops::stored_zip(&[("inside.step", b"x".as_slice())]);
        fs::write(root.join("parts.zip"), zip).unwrap();
        let mut search = search_of(root, ".step", 500);
        search.search_in = SearchIn::NamesAndContents;
        search.archives = Some(ArchiveBrowser::new(
            std::sync::Arc::new(crate::archive::GioArchiveOpener),
            root.join("previews"),
        ));
        for filesystem in ["cifs", "smb3"] {
            let mounts = [
                Mount::new(root, filesystem),
                Mount::new(root.join("Other"), "ext4"),
            ];
            let mut names = Vec::new();
            walk_with_mounts(&search, &mounts, &gio::Cancellable::new(), &mut |batch| {
                names.extend(batch.into_iter().map(|entry| entry.name));
            })
            .unwrap();
            assert_eq!(names, ["base.step", "Bracket.STEP"], "{filesystem}");
            assert_eq!(
                rustix::io::read(&opened, &mut [0u8; 512][..]),
                Err(rustix::io::Errno::AGAIN),
                "searching {filesystem} by name must not open files"
            );
        }
    }

    /// GIO and the cache escape punctuation differently. Searching from
    /// a folder with parentheses must still reach the next directory.
    #[test]
    fn a_search_in_a_share_folder_with_parentheses_reaches_its_subfolders() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("Parts (new)");
        fs::create_dir_all(root.join("Plans")).unwrap();
        fs::write(root.join("top.step"), b"x").unwrap();
        fs::write(root.join("Plans/base.step"), b"x").unwrap();
        let search = search_of(&root, ".step", 500);
        let mounts = [Mount::new(base.path(), "cifs")];
        let mut uris = Vec::new();
        walk_with_mounts(&search, &mounts, &gio::Cancellable::new(), &mut |batch| {
            uris.extend(batch.into_iter().map(|entry| entry.uri));
        })
        .unwrap();
        // The window merges a walk's results and the listing by URI.
        // The file at the top must have exactly its listed address.
        let listed = |name: &str| gio::File::for_path(root.join(name)).uri().to_string();
        assert_eq!(uris, [listed("top.step"), listed("Plans/base.step")]);
    }

    /// A `GVfs` row can name the share in the case of an earlier mount
    /// and leave punctuation unescaped. It must stay in the search tree.
    #[test]
    fn a_share_keeps_the_spelling_of_the_folder_being_searched() {
        let folder = "smb://files.example.test:445/%C3%89tudes/Parts%28new%29";
        let tree = SearchTree::of(folder, None);
        assert_eq!(tree, SearchTree::Smb);
        let container = gio::File::for_uri("smb://files.example.test/%C3%A9tudes/Parts(new)");
        let child = container.child("Plans");
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Directory);
        info.set_display_name("Plans");
        let spelling = FolderSpelling::new(folder, &container);
        let entry = tree.entry(&spelling, &child, &info);
        let mut listed = entry_from_info(&child, &info);
        spelling.apply(&mut listed, &info);
        assert_eq!(entry.uri, listed.uri);
        let uri = normalise_item(&entry.uri).unwrap();
        assert_eq!(uri, format!("{folder}/Plans"));
        assert!(IndexScope::for_walk(folder, &[]).admits(&uri));
    }

    /// Opening an SMB export by its literal path still gives GIO's
    /// enumerator an SMB address. The listed child belongs to the
    /// original path, even when its display name differs from its name.
    ///
    /// parity: INT-032, SRCH-035
    #[test]
    fn an_smb_child_of_a_fuse_path_stays_in_the_search() {
        let base = tempfile::tempdir().unwrap();
        let export = base
            .path()
            .join("smb-share:server=files.invalid,share=work,user=sam");
        let folder = crate::location::file_uri(&export);
        let mounts = [Mount::new(base.path(), "fuse.gvfsd-fuse")];
        let tree = SearchTree::of(&folder, Some(&mounts));
        let child = gio::File::for_uri("smb://files.invalid/work/Plans%20(new)");
        let info = gio::FileInfo::new();
        info.set_file_type(gio::FileType::Directory);
        info.set_name("Plans (new)");
        info.set_display_name("Plans");
        let resolved = gio::File::for_uri("smb://files.invalid/work");
        let spelling = FolderSpelling::new(&folder, &resolved);
        let entry = tree.entry(&spelling, &child, &info);
        let uri = normalise_item(&entry.uri).unwrap();
        assert_eq!(uri, crate::location::file_uri(&export.join("Plans (new)")));
        assert!(IndexScope::for_walk(&folder, &mounts).admits(&uri));
    }

    /// The picker can open the literal path of an SMB share mounted
    /// with a user. Its `GVfs` neighbours still have their own policies.
    ///
    /// parity: INT-032, SRCH-035
    #[test]
    fn only_the_open_smb_export_is_walked_on_a_gvfs_mount() {
        let base = tempfile::tempdir().unwrap();
        let mounts = [Mount::new(base.path(), "fuse.gvfsd-fuse")];
        let share = base
            .path()
            .join("smb-share:server=files.invalid,share=work,user=sam");
        fs::create_dir_all(share.join("Plans")).unwrap();
        fs::write(share.join("Plans/base.STEP"), b"x").unwrap();
        let sftp = base.path().join("sftp:host=files.invalid");
        fs::create_dir_all(sftp.join("Plans")).unwrap();
        fs::write(sftp.join("Plans/elsewhere.step"), b"x").unwrap();

        let matches = |folder: &std::path::Path| {
            let search = search_of(folder, ".step", 500);
            let mut names = Vec::new();
            walk_with_mounts(&search, &mounts, &gio::Cancellable::new(), &mut |batch| {
                names.extend(batch.into_iter().map(|entry| entry.name));
            })
            .unwrap();
            names
        };
        assert_eq!(matches(&share), ["base.STEP"]);
        assert!(matches(&sftp).is_empty());
        assert!(matches(base.path()).is_empty());
    }

    #[test]
    fn a_server_other_network_drives_and_devices_keep_their_listing() {
        for folder in ["smb://server/", "sftp://server/Work", "mtp://device/Work"] {
            assert!(!walks_subfolders(folder), "{folder}");
        }
        for filesystem in ["nfs", "nfs4", "fuse.sshfs", "fuse.gvfsd-fuse"] {
            let mounts = [Mount::new("/media/share", filesystem)];
            assert_eq!(
                SearchTree::of("file:///media/share/Work", Some(&mounts)),
                SearchTree::ListingOnly,
                "{filesystem}"
            );
        }
    }
}
