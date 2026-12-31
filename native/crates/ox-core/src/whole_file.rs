// SPDX-License-Identifier: AGPL-3.0-only
//! Changing a small file without losing any of it: the changed form is
//! written beside it and takes its place in one step, with everything that
//! belongs to the file kept ([`WholeFile`]).

use std::fs::{File, Metadata};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use rustix::fs::{Access, Gid, Mode, Uid};
use xattr::FileExt as _;

/// The access list of a file, kept beside the user's own attributes.
const ACCESS_LIST: &str = "system.posix_acl_access";

/// A file read to be changed: its bytes, and the file they came from.
#[derive(Debug)]
pub struct WholeFile {
    /// The file itself, a link followed.
    path: PathBuf,
    file: File,
    metadata: Metadata,
    /// What it holds.
    pub bytes: Vec<u8>,
}

impl WholeFile {
    /// Reads the file at `path`, a link's target for a link, to be changed
    /// and put back with [`Self::replace`].
    ///
    /// # Errors
    ///
    /// [`ErrorKind::PermissionDenied`] for a file this user may not write,
    /// and any error of reading it.
    pub fn read(path: &Path) -> std::io::Result<Self> {
        let path = path.canonicalize()?;
        let mut file = File::open(&path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(ErrorKind::InvalidInput.into());
        }
        // Replacing a file asks only the folder for permission, so the
        // file's own is asked here.
        rustix::fs::access(&path, Access::WRITE_OK)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Self {
            path,
            file,
            metadata,
            bytes,
        })
    }

    /// Puts `bytes` in the place of the file: written beside it, then
    /// renamed over it in one step, with its permissions, owner and extended
    /// attributes. On any error the file stays as it was and nothing is left
    /// beside it.
    ///
    /// # Errors
    ///
    /// Any error of writing, one of keeping the owner, and
    /// [`ErrorKind::ResourceBusy`] when the file changed since it was read.
    pub fn replace(&self, bytes: &[u8]) -> std::io::Result<()> {
        let folder = self.path.parent().ok_or(ErrorKind::InvalidInput)?;
        let mut temporary = tempfile::Builder::new()
            .prefix(".openxplorer-change-")
            .tempfile_in(folder)
            // Without its path: nobody asked about a file of this name.
            .map_err(|error| std::io::Error::from(error.kind()))?;
        temporary.as_file_mut().write_all(bytes)?;
        let output = temporary.as_file();
        let made = output.metadata()?;
        if (made.uid(), made.gid()) != (self.metadata.uid(), self.metadata.gid()) {
            rustix::fs::fchown(
                output,
                Some(Uid::from_raw(self.metadata.uid())),
                Some(Gid::from_raw(self.metadata.gid())),
            )?;
        }
        if let Ok(names) = self.file.list_xattr() {
            for name in names.filter(|name| name.as_bytes().starts_with(b"user.") || name == ACCESS_LIST) {
                if let Some(value) = self.file.get_xattr(&name)? {
                    output.set_xattr(&name, &value)?;
                }
            }
        }
        // A drive without permissions gives every file the same ones.
        if made.mode() != self.metadata.mode() {
            rustix::fs::fchmod(output, Mode::from_raw_mode(self.metadata.mode() & 0o7777))?;
        }
        output.sync_all()?;
        if state(&std::fs::symlink_metadata(&self.path)?) != state(&self.metadata) {
            return Err(ErrorKind::ResourceBusy.into());
        }
        temporary.persist(&self.path).map_err(|error| error.error)?;
        Ok(())
    }
}

/// What changes with every change of a file.
fn state(file: &Metadata) -> [i128; 7] {
    [
        file.dev().into(),
        file.ino().into(),
        file.len().into(),
        file.mtime().into(),
        file.mtime_nsec().into(),
        file.ctime().into(),
        file.ctime_nsec().into(),
    ]
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    /// The changed file keeps its permissions and attributes, a link stays a
    /// link to it, and one changed meanwhile or not writable is left alone.
    ///
    /// parity: PROP-004
    #[test]
    fn a_replaced_file_keeps_what_belongs_to_it() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("Example.desktop");
        let link = folder.path().join("link.desktop");
        std::fs::write(&path, b"old").expect("a file");
        std::os::unix::fs::symlink("Example.desktop", &link).expect("a link");
        let set_mode = |mode| {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("the mode");
        };
        set_mode(0o750);
        let is_tagged = xattr::set(&path, "user.xdg.tags", b"Red").is_ok();

        let file = WholeFile::read(&link).expect("read");
        file.replace(b"new").expect("replaced");
        assert_eq!(std::fs::read(&path).expect("read"), b"new");
        assert!(link.is_symlink());
        assert_eq!(std::fs::metadata(&path).expect("there").mode() & 0o777, 0o750);
        if is_tagged {
            let tags = xattr::get(&path, "user.xdg.tags").expect("read");
            assert_eq!(tags.as_deref(), Some(&b"Red"[..]));
        }

        let file = WholeFile::read(&path).expect("read");
        std::fs::write(&path, b"changed by another program").expect("written");
        let error = file.replace(b"lost").expect_err("refused");
        assert_eq!(error.kind(), ErrorKind::ResourceBusy);
        assert_eq!(std::fs::read(&path).expect("read"), b"changed by another program");

        // Root may write everywhere, so it is not refused.
        if !rustix::process::geteuid().is_root() {
            set_mode(0o444);
            let error = WholeFile::read(&path).expect_err("read-only");
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        }
        let left = std::fs::read_dir(folder.path()).expect("lists").count();
        assert_eq!(left, 2, "nothing is left beside them");
    }
}
