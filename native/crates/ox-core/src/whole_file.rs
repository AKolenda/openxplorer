// SPDX-License-Identifier: AGPL-3.0-only
//! Changing a small file without losing any of it: the changed form is
//! written beside it and takes its place in one step, with everything that
//! belongs to the file kept ([`WholeFile`]).

use std::fs::{File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use rustix::fs::{Access, Gid, Mode, OFlags, Uid};
use rustix::io::Errno;
use xattr::FileExt as _;

use crate::private_storage::KernelOpenFlags as _;

/// The mode of the new file until it is finished.
const PRIVATE_MODE: u32 = 0o600;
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
    /// and put back with [`Self::replace`]. Never waits for a pipe, and
    /// never reads more than `limit` bytes, however the file grows.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::PermissionDenied`] for a file this user may not write,
    /// [`ErrorKind::InvalidInput`] for what is no file,
    /// [`ErrorKind::FileTooLarge`] for one over `limit`, and any error of
    /// reading it.
    pub fn read(path: &Path, limit: u64) -> std::io::Result<Self> {
        let path = path.canonicalize()?;
        // Opening some devices does something, so none is opened; what takes
        // the name after this look is refused below.
        if !path.metadata()?.is_file() {
            return Err(ErrorKind::InvalidInput.into());
        }
        let file = OpenOptions::new()
            .read(true)
            .kernel_flags(OFlags::NONBLOCK)
            .open(&path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(ErrorKind::InvalidInput.into());
        }
        // Replacing a file asks only the folder for permission, so the
        // file's own is asked here.
        rustix::fs::access(&path, Access::WRITE_OK)?;
        let mut bytes = Vec::new();
        (&file).take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limit {
            return Err(ErrorKind::FileTooLarge.into());
        }
        Ok(Self {
            path,
            file,
            metadata,
            bytes,
        })
    }

    /// Puts `bytes` in the place of the file: written beside it, then
    /// renamed over it in one step, with its permissions, owner, access list
    /// and extended attributes. On any error the file stays as it was and nothing is left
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
        // The folder can make a new file one its owner may not write, which
        // then takes no attributes.
        if made.mode() & PRIVATE_MODE != PRIVATE_MODE {
            rustix::fs::fchmod(output, Mode::from_raw_mode(PRIVATE_MODE))?;
        }
        if let Ok(names) = self.file.list_xattr() {
            for name in names.filter(|name| name.as_bytes().starts_with(b"user.")) {
                if let Some(value) = self.file.get_xattr(&name)? {
                    output.set_xattr(&name, &value)?;
                }
            }
        }
        // A folder can give every new file in it an access list, which would
        // let in whom the old file did not.
        match access_list(&self.file)? {
            Some(list) => output.set_xattr(ACCESS_LIST, &list)?,
            None if access_list(output)?.is_some() => output.remove_xattr(ACCESS_LIST)?,
            None => {}
        }
        // A drive without permissions gives every file the same ones.
        if output.metadata()?.mode() != self.metadata.mode() {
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

/// The access list of `file`; `None` when it has only a mode, as everywhere on
/// a drive without access lists.
fn access_list(file: &File) -> std::io::Result<Option<Vec<u8>>> {
    match file.get_xattr(ACCESS_LIST) {
        Err(error)
            if [Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS]
                .iter()
                .any(|errno| error.raw_os_error() == Some(errno.raw_os_error())) =>
        {
            Ok(None)
        }
        list => list,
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

    const LIMIT: u64 = 1024;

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

        let file = WholeFile::read(&link, LIMIT).expect("read");
        file.replace(b"new").expect("replaced");
        assert_eq!(std::fs::read(&path).expect("read"), b"new");
        assert!(link.is_symlink());
        assert_eq!(std::fs::metadata(&path).expect("there").mode() & 0o777, 0o750);
        if is_tagged {
            let tags = xattr::get(&path, "user.xdg.tags").expect("read");
            assert_eq!(tags.as_deref(), Some(&b"Red"[..]));
        }

        let file = WholeFile::read(&path, LIMIT).expect("read");
        std::fs::write(&path, b"changed by another program").expect("written");
        let error = file.replace(b"lost").expect_err("refused");
        assert_eq!(error.kind(), ErrorKind::ResourceBusy);
        assert_eq!(std::fs::read(&path).expect("read"), b"changed by another program");

        // Root may write everywhere, so it is not refused.
        if !rustix::process::geteuid().is_root() {
            set_mode(0o444);
            let error = WholeFile::read(&path, LIMIT).expect_err("read-only");
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        }
        let left = std::fs::read_dir(folder.path()).expect("lists").count();
        assert_eq!(left, 2, "nothing is left beside them");
    }

    /// An access list with what the `owner` and a made-up `user` may do.
    fn list(owner: u16, user: u16) -> Vec<u8> {
        let mut list = 2_u32.to_le_bytes().to_vec();
        // Whom each entry is for: the owner, the user, the group, the most
        // both may do, and all others.
        for (whom, rights, id) in [
            (0x01_u16, owner, u32::MAX),
            (0x02, user, 54_321),
            (0x04, 7, u32::MAX),
            (0x10, 7, u32::MAX),
            (0x20, 0, u32::MAX),
        ] {
            list.extend(whom.to_le_bytes());
            list.extend(rights.to_le_bytes());
            list.extend(id.to_le_bytes());
        }
        list
    }

    /// In a folder that makes new files ones their owner may only read, the
    /// changed file still gets the attributes and the mode of the old one.
    ///
    /// parity: PROP-004
    #[test]
    fn a_folder_that_makes_files_read_only_keeps_the_attributes() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("Example.desktop");
        std::fs::write(&path, b"old").expect("a file");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).expect("the mode");
        let is_kept = xattr::set(&path, "user.xdg.tags", b"Red").is_ok()
            && xattr::set(folder.path(), "system.posix_acl_default", &list(4, 0)).is_ok();
        if !is_kept {
            eprintln!("skipped: {} keeps no attributes", folder.path().display());
            return;
        }

        WholeFile::read(&path, LIMIT)
            .expect("read")
            .replace(b"new")
            .expect("replaced");

        let tags = xattr::get(&path, "user.xdg.tags").expect("read");
        assert_eq!(tags.as_deref(), Some(&b"Red"[..]));
        assert_eq!(std::fs::metadata(&path).expect("there").mode() & 0o777, 0o640);
        assert_eq!(xattr::get(&path, ACCESS_LIST).expect("read"), None);
    }

    /// In a folder that gives every new file an access list, a file without
    /// one gets none, so nobody else may change it, and a file with one keeps
    /// its own.
    ///
    /// parity: PROP-004
    #[test]
    fn a_replaced_file_lets_in_nobody_new() {
        let folder = tempfile::tempdir().expect("a folder");
        for own in [None, Some(list(7, 4))] {
            let path = folder.path().join("Example.desktop");
            std::fs::write(&path, b"old").expect("a file");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o770)).expect("the mode");
            if let Some(own) = &own {
                xattr::set(&path, ACCESS_LIST, own).expect("its own access list");
            }
            if xattr::set(folder.path(), "system.posix_acl_default", &list(7, 7)).is_err() {
                eprintln!("skipped: {} keeps no access lists", folder.path().display());
                return;
            }

            WholeFile::read(&path, LIMIT)
                .expect("read")
                .replace(b"new")
                .expect("replaced");

            assert_eq!(xattr::get(&path, ACCESS_LIST).expect("read"), own);
            assert_eq!(std::fs::metadata(&path).expect("there").mode() & 0o777, 0o770);
            assert_eq!(std::fs::read(&path).expect("read"), b"new");
            std::fs::remove_file(&path).expect("removed");
            xattr::remove(folder.path(), "system.posix_acl_default").expect("removed");
        }
    }

    /// What is read is bounded by itself, not by what the file was when
    /// somebody looked at it before: one that grew, one that says nothing of
    /// its size, and a pipe, which would be waited for.
    ///
    /// parity: PROP-004
    #[test]
    fn a_file_is_never_read_beyond_the_limit() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("Example.desktop");
        std::fs::write(&path, b"12345").expect("a file");
        let read = |path: &Path, limit| WholeFile::read(path, limit).map(|file| file.bytes.len());

        assert_eq!(read(&path, 5).expect("read"), 5);
        assert_eq!(
            read(&path, 4).expect_err("refused").kind(),
            ErrorKind::FileTooLarge
        );
        // The name of this process: 0 bytes, it says.
        let name = Path::new("/proc/self/comm");
        assert_eq!(name.metadata().expect("procfs").len(), 0);
        assert_eq!(
            read(name, 1).expect_err("refused").kind(),
            ErrorKind::FileTooLarge
        );

        let pipe = folder.path().join("Pipe.desktop");
        rustix::fs::mkfifoat(rustix::fs::CWD, &pipe, Mode::RUSR | Mode::WUSR).expect("a pipe");
        assert_eq!(
            read(&pipe, 5).expect_err("refused").kind(),
            ErrorKind::InvalidInput
        );
    }
}
