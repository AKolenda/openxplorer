// SPDX-License-Identifier: AGPL-3.0-only
//! Which mounted share a path is on, told from the kernel's mount table
//! alone: whoever wants to ask a share something can find out first that
//! it is one, and a share that stopped answering is not looked at for it.

use std::path::{Path, PathBuf};
use std::slice;

use crate::search::{read_numbered_mounts, Mount};
use crate::share_watch::is_local;

/// A mounted share.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Share {
    /// Where it is mounted.
    pub path: PathBuf,
    /// The mount's number, which another share mounted there later does not
    /// have while anything still waits for this one.
    pub mount: u64,
}

/// The shares mounted when this was read.
#[derive(Debug, Default)]
pub struct Shares(pub Vec<Share>);

impl Shares {
    /// The shares mounted now; none when the mount table cannot be read.
    #[must_use]
    pub fn mounted() -> Self {
        Self::among(read_numbered_mounts().unwrap_or_default())
    }

    fn among(mounts: Vec<(u64, Mount)>) -> Self {
        let shares = mounts
            .into_iter()
            .filter(|(_, mount)| !is_local(&mount.path, slice::from_ref(mount)));
        Self(
            shares
                .map(|(number, mount)| Share {
                    path: mount.path,
                    mount: number,
                })
                .collect(),
        )
    }

    /// The share `path` is on, or that has to be passed on the way to it.
    /// Links in `path` are not followed.
    #[must_use]
    pub fn holding(&self, path: &Path) -> Option<&Share> {
        // Of two mounted at one place the later one is seen.
        self.0
            .iter()
            .filter(|share| path.starts_with(&share.path))
            .max_by_key(|share| share.path.as_os_str().len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_on_the_last_share_on_the_way_to_it() {
        let mounts = [
            (1, "/", "ext4"),
            (2, "/mnt/nas", "nfs4"),
            (3, "/mnt/nas/plans", "fuse.sshfs"),
            (4, "/mnt/nas/local", "tmpfs"),
            (5, "/media/stick", "fuseblk"),
            (6, "/mnt/auto", "autofs"),
            (7, "/mnt/auto", "cifs"),
        ];
        let mounts = mounts.map(|(number, path, kind)| (number, Mount::new(path, kind)));
        let shares = Shares::among(mounts.to_vec());
        let number = |path: &str| shares.holding(Path::new(path)).map(|share| share.mount);

        assert_eq!(number("/home/example/Plans"), None);
        assert_eq!(number("/media/stick"), None);
        assert_eq!(number("/mnt/nas"), Some(2));
        assert_eq!(number("/mnt/nasty"), None);
        assert_eq!(number("/mnt/nas/plans/Letter.txt"), Some(3));
        assert_eq!(number("/mnt/nas/local/Letter.txt"), Some(2));
        assert_eq!(number("/mnt/auto"), Some(7));
    }
}
