// SPDX-License-Identifier: AGPL-3.0-only
//! Folder-size metadata of local folders, read with `lstat`.
//!
//! Ports `LocalSizeProvider` in `v2.0.0:desktop/folder_sizes.py`. Local scans
//! read the file system directly rather than through GIO, because only
//! `lstat` gives the device and inode that let hard links count once, and
//! the mount table shows mount points that share their parent's device.
//!
//! What is mounted inside the folder is no part of it (PROP-028), and the
//! mount table says where: a mount point is left out by its name in its
//! folder's listing, without looking at it. The look would go to the share
//! or drive mounted there, and a share that stopped answering would hold
//! the whole scan, also where it cannot be cancelled.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, FileType, Metadata};
use std::io;
use std::ops::ControlFlow;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use percent_encoding::percent_decode_str;

use super::mounts::{read_mount_points, MOUNT_TABLE};
use super::{FileIdentity, SizeEntry, SizeEntryKind, SizeProvider};
use crate::entry::EntryError;
use crate::location::{file_uri, split_location, LocationKind};
use crate::transfer::Cancellation;

/// The [`SizeProvider`] for `file://` locations. Never follows a link: every
/// item is read with `lstat`.
///
/// There is no `Default`: a provider that knew no mount points would enter
/// every filesystem mounted inside the scanned folder.
#[derive(Debug, Clone)]
pub struct LocalSizeProvider {
    /// Folders with another filesystem mounted on them.
    mount_points: HashSet<PathBuf>,
}

impl LocalSizeProvider {
    /// A provider that knows the mount points of this process, read from
    /// its mount table now.
    ///
    /// # Errors
    ///
    /// Why the mount table (`/proc/self/mountinfo`) could not be read.
    pub fn new() -> Result<Self, EntryError> {
        let mount_points = read_mount_points().map_err(|error| read_error(Path::new(MOUNT_TABLE), &error))?;
        Ok(Self { mount_points })
    }

    /// A provider that treats exactly `mount_points` as mount points, for a
    /// caller that has read the mount table already.
    pub fn with_mount_points(mount_points: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            mount_points: mount_points.into_iter().collect(),
        }
    }

    /// The provider for a scan of the folder at `uri`. The mount table names
    /// mount points by their real paths, and the folder may be reached
    /// through a link (`~/Work` leading to another drive): the mount points
    /// inside it are known by the paths the scan sees, too.
    #[must_use]
    pub fn for_folder(mut self, uri: &str) -> Self {
        let folder = local_path(uri).ok();
        let real = folder.as_ref().and_then(|folder| fs::canonicalize(folder).ok());
        if let Some((folder, real)) = folder.zip(real).filter(|(folder, real)| folder != real) {
            let inside: Vec<PathBuf> = self
                .mount_points
                .iter()
                .filter_map(|mount_point| mount_point.strip_prefix(&real).ok())
                .map(|inside| folder.join(inside))
                .collect();
            self.mount_points.extend(inside);
        }
        self
    }

    /// The scan's view of the item at `path` with the `lstat` result
    /// `metadata`.
    fn size_entry(&self, path: &Path, metadata: &Metadata) -> SizeEntry {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        SizeEntry {
            uri: file_uri(path),
            name: name.into_owned(),
            kind: kind_of(metadata.file_type()),
            size: Some(metadata.len()),
            allocated: Some(metadata.blocks().saturating_mul(512)),
            filesystem: Some(metadata.dev().to_string()),
            identity: Some(FileIdentity {
                device: metadata.dev(),
                inode: metadata.ino(),
            }),
            is_mount_point: self.mount_points.contains(path),
        }
    }
}

impl SizeProvider for LocalSizeProvider {
    fn inspect(&self, uri: &str, cancel: &Cancellation) -> Result<SizeEntry, EntryError> {
        if cancel.is_cancelled() {
            return Err(EntryError::Cancelled);
        }
        let path = local_path(uri)?;
        let metadata = fs::symlink_metadata(&path).map_err(|error| read_error(&path, &error))?;
        Ok(self.size_entry(&path, &metadata))
    }

    fn visit_children(
        &self,
        folder_uri: &str,
        cancel: &Cancellation,
        visit: &mut dyn FnMut(SizeEntry) -> ControlFlow<()>,
    ) -> Result<(), EntryError> {
        let folder = local_path(folder_uri)?;
        let children = fs::read_dir(&folder).map_err(|error| read_error(&folder, &error))?;
        for child in children {
            if cancel.is_cancelled() {
                return Err(EntryError::Cancelled);
            }
            let child = child.map_err(|error| read_error(&folder, &error))?;
            let path = child.path();
            if self.mount_points.contains(&path) {
                if visit(SizeEntry::mount_point(
                    file_uri(&path),
                    child.file_name().to_string_lossy(),
                ))
                .is_break()
                {
                    break;
                }
                continue;
            }
            // Safety rule PROP-028: `DirEntry::metadata` is `lstat`, so a
            // link is never followed.
            let entry = match child.metadata() {
                Ok(metadata) => self.size_entry(&path, &metadata),
                Err(_) => SizeEntry::unreadable(child.file_name().to_string_lossy()),
            };
            if visit(entry).is_break() {
                break;
            }
        }
        Ok(())
    }
}

/// What an `lstat` file type is to the scan.
fn kind_of(file_type: FileType) -> SizeEntryKind {
    if file_type.is_symlink() {
        SizeEntryKind::Symlink
    } else if file_type.is_dir() {
        SizeEntryKind::Folder
    } else if file_type.is_file() {
        SizeEntryKind::File
    } else {
        SizeEntryKind::Other
    }
}

/// The local path of a `file://` URI, decoded to bytes so that names that
/// are not UTF-8 are found too.
///
/// Another scheme is refused rather than read as a local path: the path
/// of `smb://nas/share` is not `/share` on this computer.
fn local_path(uri: &str) -> Result<PathBuf, EntryError> {
    let parts = split_location(uri)?;
    if parts.kind() != LocationKind::Local {
        return Err(EntryError::NotSupported(crate::i18n::format_message(
            "{uri} is not on this computer.",
            &[("uri", uri)],
        )));
    }
    let bytes: Vec<u8> = percent_decode_str(&parts.path).collect();
    Ok(PathBuf::from(OsString::from_vec(bytes)))
}

/// An I/O error on `path`, sorted like the GIO errors of other locations
/// and naming the path, as Python's `OSError` does.
fn read_error(path: &Path, error: &io::Error) -> EntryError {
    let message = format!("{error}: {}", path.display());
    match error.kind() {
        io::ErrorKind::NotFound => EntryError::NotFound(message),
        io::ErrorKind::PermissionDenied => EntryError::PermissionDenied(message),
        io::ErrorKind::NotADirectory => EntryError::NotDirectory(message),
        _ => EntryError::Failed(message),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStrExt;

    use super::*;

    /// Unlike the Python provider, which decoded the path as UTF-8, a
    /// folder whose name is not UTF-8 is found.
    #[test]
    fn a_path_that_is_not_utf8_is_decoded_to_its_bytes() {
        let path = local_path("file:///srv/caf%E9/a%20b").expect("a local URI");

        assert_eq!(path.as_os_str().as_bytes(), b"/srv/caf\xe9/a b");
    }

    /// What is mounted in the folder is left out by the mount table alone.
    /// Asking about the mount point would ask the share, and one that
    /// stopped answering would hold the scan: here the item listed is a
    /// file, which a look would have found out.
    ///
    /// parity: PROP-028
    #[test]
    fn a_mount_point_is_left_out_without_a_look_at_it() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Drive/Projects");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("Plan.txt"), "plan").unwrap();
        fs::write(folder.join("Harbour NAS"), "not looked at").unwrap();
        std::os::unix::fs::symlink(root.path().join("Drive"), root.path().join("Work")).unwrap();
        let through_a_link = root.path().join("Work/Projects");
        let real = fs::canonicalize(&folder).unwrap();

        // Also where the folder is reached through a link, whose path the
        // mount table does not know.
        for seen in [&folder, &through_a_link] {
            let uri = file_uri(seen);
            let provider = LocalSizeProvider::with_mount_points([real.join("Harbour NAS")]).for_folder(&uri);
            let mut listed = Vec::new();
            provider
                .visit_children(&uri, &Cancellation::new(), &mut |entry| {
                    listed.push((entry.name, entry.kind, entry.is_mount_point, entry.size));
                    ControlFlow::Continue(())
                })
                .unwrap();
            listed.sort_by(|one, other| one.0.cmp(&other.0));

            assert_eq!(
                listed,
                [
                    ("Harbour NAS".to_owned(), SizeEntryKind::Folder, true, None),
                    ("Plan.txt".to_owned(), SizeEntryKind::File, false, Some(4)),
                ]
            );
            let size = crate::sizes::FolderSizeScan::new(&provider)
                .run(&uri, &Cancellation::new(), |_| {})
                .unwrap();
            assert_eq!((size.bytes, size.files, size.folders, size.skipped), (4, 1, 0, 1));
        }
    }

    #[test]
    fn a_location_that_is_not_local_is_not_read_as_a_path() {
        let refusal = local_path("smb://nas/share").unwrap_err();

        assert_eq!(refusal.code(), "not-supported");
    }

    #[test]
    fn io_errors_name_the_path_and_keep_their_kind() {
        let path = Path::new("/srv/missing");
        let error = io::Error::from(io::ErrorKind::NotFound);

        let read = read_error(path, &error);

        assert_eq!(read.code(), "not-found");
        assert!(read.to_string().ends_with(": /srv/missing"), "{read}");
    }
}
