// SPDX-License-Identifier: AGPL-3.0-only
//! Fixtures shared by the unit tests of several modules.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

/// The permission bits of `path` itself, not of a link's target, for
/// example `0o600`, including the set-id and sticky bits.
pub(crate) fn permission_bits(path: &Path) -> u32 {
    fs::symlink_metadata(path).expect("the path exists").mode() & 0o7777
}

/// Held by every test that replaces the step which elevates an
/// `admin://` deletion ([`crate::admin_delete::set_elevation`]). That
/// replacement is process-wide, so two tests must not hold it at once.
pub(crate) fn elevation_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A new temporary folder for one test, removed when dropped.
pub(crate) fn temporary_folder() -> TempDir {
    tempfile::tempdir().expect("the test home has room for a temporary folder")
}

/// Creates a named pipe (FIFO) at `path` with the system `mkfifo`, for the
/// safety tests that check that a FIFO in place of a file never blocks.
pub(crate) fn make_fifo(path: &Path) {
    let status = Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("mkfifo (GNU coreutils) is required for the FIFO safety tests");
    assert!(
        status.success(),
        "mkfifo failed to create the FIFO fixture: {status}"
    );
}

/// Where a test that needs its own mount namespace runs. The test calls
/// this first: in the test process it runs the test again in a new user
/// and mount namespace (`unshare`), checks that it passed there and returns
/// `false`; in that namespace it returns `true`, and the test can bind-mount
/// folders without root and without changing the machine's mounts. Where
/// unprivileged user namespaces are blocked (the `AppArmor` setting
/// `kernel.apparmor_restrict_unprivileged_userns`), it says so and returns
/// `false` without running the test.
///
/// `test` is the test's `module_path!()` and name, joined by `::`.
pub(crate) fn in_private_mount_namespace(test: &str) -> bool {
    const RUNNING: &str = "OX_TEST_IN_MOUNT_NAMESPACE";
    let test = test.strip_prefix("ox_core::").unwrap_or(test);
    if std::env::var(RUNNING).is_ok_and(|running| running == test) {
        return true;
    }
    let namespace = ["--user", "--map-root-user", "--mount", "--"];
    let available = Command::new("unshare")
        .args(namespace)
        .arg("true")
        .output()
        .is_ok_and(|probe| probe.status.success());
    if !available {
        eprintln!("skipped {test}: unprivileged user and mount namespaces are not available here");
        return false;
    }
    let test_binary = std::env::current_exe().expect("the test binary has a path");
    let run = Command::new("unshare")
        .args(namespace)
        .arg(test_binary)
        .args(["--exact", test, "--test-threads=1", "--nocapture"])
        .env(RUNNING, test)
        .output()
        .expect("unshare runs the test binary");
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(
        run.status.success(),
        "{test} failed in its mount namespace:\n{output}"
    );
    assert!(
        output.contains("1 passed"),
        "{test} did not run in its mount namespace:\n{output}"
    );
    false
}

/// A bind mount of `source` on `target` in the test's own mount namespace,
/// undone when dropped so the temporary folder can be removed.
pub(crate) struct BindMount(std::path::PathBuf);

impl BindMount {
    /// Binds `source` on `target`; call only where
    /// [`in_private_mount_namespace`] returned `true`.
    pub(crate) fn new(source: &Path, target: &Path) -> Self {
        let status = Command::new("mount")
            .arg("--bind")
            .arg(source)
            .arg(target)
            .status()
            .expect("mount (util-linux) is required for the mount tests");
        assert!(status.success(), "the bind mount failed: {status}");
        Self(target.to_path_buf())
    }

    /// Mounts an empty memory file system on `target`, as a drive of its
    /// own; call only as [`Self::new`].
    pub(crate) fn memory(target: &Path) -> Self {
        let status = Command::new("mount")
            .args(["-t", "tmpfs", "-o", "size=1M", "tmpfs"])
            .arg(target)
            .status()
            .expect("mount (util-linux) is required for the mount tests");
        assert!(
            status.success(),
            "the memory file system is not mounted: {status}"
        );
        Self(target.to_path_buf())
    }
}

/// A share mounted on a folder in the test's own mount namespace that does
/// not answer: a FUSE mount whose program, this test, never reads what it
/// is asked. Every look at it waits, as at a share whose server sleeps.
pub(crate) struct SilentShare {
    program: Option<std::fs::File>,
    at: std::path::PathBuf,
}

impl SilentShare {
    /// Mounts one on `target`; call only where
    /// [`in_private_mount_namespace`] returned `true`. `None`, and said so,
    /// where FUSE is not available.
    pub(crate) fn new(target: &Path) -> Option<Self> {
        use std::os::fd::AsRawFd;

        let program = std::fs::File::options().read(true).write(true).open("/dev/fuse");
        let Ok(program) = program else {
            eprintln!("skipped: /dev/fuse is not available here");
            return None;
        };
        // For `mount` to inherit it.
        rustix::io::fcntl_setfd(&program, rustix::io::FdFlags::empty()).expect("the descriptor is kept");
        let status = Command::new("mount")
            .args(["-i", "-t", "fuse.sshfs", "-o"])
            .arg(format!(
                "fd={},rootmode=40000,user_id=0,group_id=0",
                program.as_raw_fd()
            ))
            .arg("harbour@nas:/share")
            .arg(target)
            // The newer system calls wait for the program's first answer.
            .env("LIBMOUNT_FORCE_MOUNT2", "always")
            .status()
            .expect("mount (util-linux) is required for the mount tests");
        if !status.success() {
            eprintln!("skipped: a user may not mount FUSE file systems here: {status}");
            return None;
        }
        Some(Self {
            program: Some(program),
            at: target.to_path_buf(),
        })
    }

    /// Ends its program, as a crash does: every look at it fails now, and
    /// those that waited end.
    pub(crate) fn crash(&mut self) {
        self.program = None;
    }
}

impl Drop for SilentShare {
    fn drop(&mut self) {
        self.crash();
        let _ = Command::new("umount").arg("-l").arg(&self.at).status();
    }
}

impl Drop for BindMount {
    fn drop(&mut self) {
        let _ = Command::new("umount").arg(&self.0).status();
    }
}

/// A FUSE file system on a folder in the test's own mount namespace that
/// answers nothing, as a mounted share whose server is gone: every look at
/// it waits.
pub(crate) struct SilentMount {
    device: std::fs::File,
    mount: CrashedMount,
}

impl SilentMount {
    /// Mounts one on `target`; call only where
    /// [`in_private_mount_namespace`] returned `true`. `None`, saying so,
    /// where FUSE is not available.
    pub(crate) fn new(target: &Path) -> Option<Self> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;

        let nonblocking = i32::try_from(rustix::fs::OFlags::NONBLOCK.bits()).expect("a small flag");
        let device = std::fs::File::options()
            .read(true)
            .write(true)
            .custom_flags(nonblocking)
            .open("/dev/fuse");
        let mounted = device.ok().filter(|device| {
            let options = format!("fd={},rootmode=40000,user_id=0,group_id=0", device.as_raw_fd());
            let options = std::ffi::CString::new(options).expect("no zero byte");
            let flags = rustix::mount::MountFlags::empty();
            // A subtype, as a network client has: "fuse" alone may be a drive.
            rustix::mount::mount("harbour", target, "fuse.sshfs", flags, options.as_c_str()).is_ok()
        });
        let Some(device) = mounted else {
            eprintln!("FUSE is not available here");
            return None;
        };
        Some(Self {
            device,
            mount: CrashedMount(target.to_path_buf()),
        })
    }

    /// The driver quits: what waited fails.
    pub(crate) fn crash(self) -> CrashedMount {
        drop(self.device);
        self.mount
    }
}

/// A [`SilentMount`] whose driver quit, as sshfs leaves its mount point when
/// it crashes: every look at it fails with "Transport endpoint is not
/// connected".
pub(crate) struct CrashedMount(std::path::PathBuf);

impl CrashedMount {
    /// Mounts one on `target`, as [`SilentMount::new`] does.
    pub(crate) fn new(target: &Path) -> Option<Self> {
        SilentMount::new(target).map(SilentMount::crash)
    }
}

impl Drop for CrashedMount {
    fn drop(&mut self) {
        let _ = Command::new("umount").arg("-l").arg(&self.0).status();
    }
}

/// A staging item on a simulated phone (`GVfs` MTP) or share (SMB), or the
/// folder holding it. Only what staging cleanup asks is answered.
///
/// On a phone, asking about or deleting the item answers "not found",
/// which may be false, so only the folder's listing tells whether the item
/// is really gone: it lists the item while `listed` is true.
///
/// On a share, the item is a staging folder whose removal fails because
/// another client removed an item inside it first: "not found" for that
/// item, while the staging folder itself stays while `listed` is true.
#[derive(Clone, Copy)]
pub(crate) struct RemoteStage {
    /// The staging item's name.
    name: &'static str,
    /// True for the folder holding the item, false for the item.
    folder: bool,
    /// Whether the item is still there.
    listed: bool,
    /// True on a share, false on a phone.
    share: bool,
}

impl RemoteStage {
    /// The staging item `name` on a phone, still listed by its folder when
    /// `listed`.
    pub(crate) fn on_phone(name: &'static str, listed: bool) -> Self {
        Self {
            name,
            folder: false,
            listed,
            share: false,
        }
    }

    /// The staging folder `name` on a share, still there when `listed`.
    pub(crate) fn on_share(name: &'static str, listed: bool) -> Self {
        Self {
            share: true,
            ..Self::on_phone(name, listed)
        }
    }

    fn not_found(uri: &str) -> crate::transfer::TransferError {
        crate::transfer::TransferError::NotFound(format!("Error removing file {uri}: No such file"))
    }
}

impl crate::transfer::Node for RemoteStage {
    fn uri(&self) -> String {
        let folder = if self.share {
            "smb://server.example/Share"
        } else {
            "mtp://phone.example/Folder"
        };
        if self.folder {
            folder.to_owned()
        } else {
            format!("{folder}/{}", self.name)
        }
    }

    fn name(&self) -> std::ffi::OsString {
        if self.folder { "Folder" } else { self.name }.into()
    }

    fn path(&self) -> Option<std::path::PathBuf> {
        None
    }

    fn child(&self, _name: &std::ffi::OsStr) -> Box<dyn crate::transfer::Node> {
        unreachable!("staging cleanup does not ask for a child")
    }

    fn parent(&self) -> Option<Box<dyn crate::transfer::Node>> {
        (!self.folder).then(|| {
            Box::new(RemoteStage {
                folder: true,
                ..*self
            }) as Box<dyn crate::transfer::Node>
        })
    }

    fn exists(&self, _cancel: Option<&crate::transfer::Cancellation>) -> bool {
        self.folder || self.listed
    }

    fn info(
        &self,
        _cancel: Option<&crate::transfer::Cancellation>,
    ) -> Result<crate::transfer::NodeInfo, crate::transfer::TransferError> {
        if self.share && (self.folder || self.listed) {
            return Ok(crate::transfer::NodeInfo {
                kind: crate::transfer::NodeKind::Directory,
                size: 0,
                mode: None,
                modified: None,
                identity: None,
            });
        }
        Err(Self::not_found(&crate::transfer::Node::uri(self)))
    }

    fn is_directory(
        &self,
        _cancel: Option<&crate::transfer::Cancellation>,
    ) -> Result<bool, crate::transfer::TransferError> {
        Ok(self.folder)
    }

    fn children(
        &self,
        _cancel: Option<&crate::transfer::Cancellation>,
    ) -> Result<Vec<Box<dyn crate::transfer::Node>>, crate::transfer::TransferError> {
        let item = RemoteStage {
            folder: false,
            ..*self
        };
        Ok(if self.folder && self.listed {
            vec![Box::new(item)]
        } else {
            Vec::new()
        })
    }
    fn create_directory(
        &self,
        _cancel: Option<&crate::transfer::Cancellation>,
    ) -> Result<(), crate::transfer::TransferError> {
        unreachable!("staging cleanup creates nothing")
    }

    fn copy_file(
        &self,
        _target: &dyn crate::transfer::Node,
        _cancel: &crate::transfer::Cancellation,
        _progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), crate::transfer::TransferError> {
        unreachable!("staging cleanup copies nothing")
    }

    fn move_native(
        &self,
        _target: &dyn crate::transfer::Node,
        _cancel: Option<&crate::transfer::Cancellation>,
    ) -> Result<(), crate::transfer::TransferError> {
        unreachable!("staging cleanup moves nothing")
    }

    fn replace_native(
        &self,
        _target: &dyn crate::transfer::Node,
        _cancel: Option<&crate::transfer::Cancellation>,
    ) -> Result<(), crate::transfer::TransferError> {
        unreachable!("staging cleanup replaces nothing")
    }

    fn delete(&self) -> Result<(), crate::transfer::TransferError> {
        Err(Self::not_found(&crate::transfer::Node::uri(self)))
    }

    fn delete_staging(
        &self,
        _created: Option<crate::transfer::ItemIdentity>,
    ) -> Result<(), crate::transfer::TransferError> {
        let uri = crate::transfer::Node::uri(self);
        if self.share {
            return Err(Self::not_found(&format!("{uri}/payload")));
        }
        Err(Self::not_found(&uri))
    }

    fn trash(&self, _cancel: &crate::transfer::Cancellation) -> Result<(), crate::transfer::TransferError> {
        unreachable!("staging cleanup never uses the Trash")
    }

    fn can_trash(
        &self,
        _cancel: Option<&crate::transfer::Cancellation>,
    ) -> Result<bool, crate::transfer::TransferError> {
        unreachable!("staging cleanup never uses the Trash")
    }

    fn delete_tree(
        &self,
        _cancel: &crate::transfer::Cancellation,
        _guard: Option<&crate::transfer::WriteGuard>,
    ) -> Result<(), crate::transfer::TransferError> {
        unreachable!("staging cleanup deletes by delete or delete_staging")
    }

    fn has_sibling_staging(&self) -> bool {
        !self.share
    }
}
