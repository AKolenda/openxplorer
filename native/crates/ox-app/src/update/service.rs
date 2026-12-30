// SPDX-License-Identifier: AGPL-3.0-only
//! The update service of the running executable: GitHub, the system's
//! package tools and the fixed restart launcher.
//!
//! Ports the module-level `Updater(root=ROOT)` and `RUNTIME` of
//! `v2.0.0:desktop/winspace.py`: the service compares the build installed after
//! an update with the one running, which the Python app identified by
//! hashing its files at startup.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gtk::gio;
use ox_core::update::{
    ExecutableFile, InstalledBuild, ReleaseVersion, RuntimeIdentity, SessionLauncher, UpdateService,
    UpdateServiceParts, Updater, RUNTIME_PROTOCOL,
};

/// The file the kernel keeps for the running executable. Reading it gives
/// the program this process started from, even after a package upgrade
/// replaced the file on disk, so the running build's identity is right
/// whenever it is read.
const RUNNING_EXECUTABLE: &str = "/proc/self/exe";

/// What Linux appends to the path of an executable that was replaced
/// while it ran.
const REPLACED_SUFFIX: &str = " (deleted)";

/// The version of the running build, from the workspace's
/// `Cargo.toml`.
///
/// # Panics
///
/// Never for a valid build: the workspace version is a plain
/// `MAJOR.MINOR.PATCH`, which a test checks.
pub(super) fn running_version() -> ReleaseVersion {
    env!("CARGO_PKG_VERSION")
        .parse()
        .expect("the workspace version is MAJOR.MINOR.PATCH")
}

/// The path of this build's executable, as installed: `std::env::current_exe`
/// without the suffix Linux adds once an upgrade replaced it, or the
/// running file itself when the path cannot be read.
pub(crate) fn this_executable() -> PathBuf {
    let Ok(path) = std::env::current_exe() else {
        return PathBuf::from(RUNNING_EXECUTABLE);
    };
    let text = path.to_string_lossy();
    match text.strip_suffix(REPLACED_SUFFIX) {
        Some(installed) => PathBuf::from(installed),
        None => path,
    }
}

/// The update service of the build installed at `executable`. Reading the
/// running build's identity reads the whole executable, so it runs on a
/// worker thread.
pub(super) async fn for_executable(executable: PathBuf) -> UpdateService {
    let version = running_version();
    let identity = gio::spawn_blocking(move || running_identity(version)).await;
    // Data safety: an identity that cannot be read matches no installed
    // build, so after any installation the app waits for a restart.
    let running = identity
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| unknown_identity(version));
    UpdateService::new(UpdateServiceParts {
        updater: Updater::for_executable(version, &executable),
        running,
        installed_build: InstalledBuild::Executable {
            path: executable,
            version: version.to_string(),
        },
        launcher: Box::new(SessionLauncher),
    })
}

/// The identity of the running build.
///
/// # Errors
///
/// Any error reading the running executable.
pub(crate) fn running_identity(version: ReleaseVersion) -> io::Result<RuntimeIdentity> {
    // The running file never changes while it runs, so it is read once:
    // the `runtime-info` action and the update service both ask, and each
    // read cost the whole executable, tens of megabytes, at every start.
    static DIGEST: OnceLock<Result<String, io::ErrorKind>> = OnceLock::new();
    let digest = DIGEST.get_or_init(|| {
        #[cfg(test)]
        EXECUTABLE_READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        crate::startup_trace::mark("executable-digest");
        RuntimeIdentity::of_executable(Path::new(RUNNING_EXECUTABLE), &version.to_string())
            .map(|identity| identity.build)
            .map_err(|error| error.kind())
    });
    match digest {
        Ok(build) => Ok(RuntimeIdentity {
            version: version.to_string(),
            protocol: RUNTIME_PROTOCOL,
            build: build.clone(),
        }),
        Err(kind) => Err(io::Error::from(*kind)),
    }
}

/// Has the disk read the running program in order. Most of it is used until
/// the first window shows, here and there, and [`running_identity`] reads all
/// of it soon after.
pub(super) fn read_program_ahead() {
    // Without it the program is read as it runs.
    if let Ok(program) = File::open(RUNNING_EXECUTABLE) {
        ox_core::read_ahead::read_ahead(&program, 0..u64::MAX);
    }
}

/// How often the running executable was read, for tests.
#[cfg(test)]
pub(crate) static EXECUTABLE_READS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The executable file this process runs ([`ExecutableFile`]), or `None`
/// when it cannot be looked at.
pub(crate) fn running_file() -> Option<ExecutableFile> {
    ExecutableFile::of_path(Path::new(RUNNING_EXECUTABLE)).ok()
}

/// An identity that matches no build: this version, without a digest.
pub(crate) fn unknown_identity(version: ReleaseVersion) -> RuntimeIdentity {
    RuntimeIdentity {
        version: version.to_string(),
        protocol: RUNTIME_PROTOCOL,
        build: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_running_executable_has_a_digest() {
        let identity = running_identity(running_version()).expect("the test binary is readable");
        assert_eq!(identity.build.len(), 64, "{identity:?}");
        assert_ne!(identity, unknown_identity(running_version()));
    }
}
