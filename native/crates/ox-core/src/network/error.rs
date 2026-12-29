// SPDX-License-Identifier: AGPL-3.0-only
//! Why a network operation failed: mounting, connecting, unmounting,
//! ejecting, signing out or discovering servers.
//!
//! The messages are the Python app's (`v2.0.0:desktop/winspace.py` and
//! `v2.0.0:desktop/gio_backend.py`); GIO's own errors are said in Windows'
//! words ([`SystemError`](crate::system_error::SystemError)).

use super::keyring::KeyringError;
use crate::location::LocationError;

/// Why a network operation failed. The message is shown to the user.
#[derive(Debug, thiserror::Error)]
pub enum NetworkError {
    /// An address that is not a supported location, or not a share.
    #[error(transparent)]
    Location(#[from] LocationError),
    /// GIO or `GVfs` refused, for example a wrong password or an offline
    /// server; the message is Windows' for the same failure.
    #[error("{}", crate::system_error::SystemError::from_network(.0).message())]
    Gio(#[from] glib::Error),
    /// The operation was cancelled or timed out; not an error to show.
    #[error("{}", crate::i18n::gettext("Operation cancelled."))]
    Cancelled,
    /// A connected share turned out not to be a folder.
    #[error("{}", crate::i18n::gettext("This location is not a folder."))]
    NotAFolder,
    /// The volume to mount was removed meanwhile.
    #[error("{}", crate::i18n::gettext("This volume is no longer available."))]
    VolumeUnavailable,
    /// The volume mounted, but GIO reports no mount for it.
    #[error(
        "{}",
        crate::i18n::gettext("The system did not return a mount for this volume.")
    )]
    NoMountReturned,
    /// `GVfs` could not open a phone: it is locked, only charges, or another
    /// program has it.
    #[error("{}", crate::i18n::gettext("The phone could not be opened. Unlock it, choose file transfer in its USB settings, close other programs that \
         use it, and then try again."))]
    PhoneNotOpened,
    /// KDE copies files to or from the phone, which only one program can use.
    #[error("{}", crate::i18n::gettext("Another program is copying files to or from this phone. Wait until it has finished, and then try again."))]
    PhoneCopying,
    /// The phone another program opens here is not among the volumes.
    #[error("{}", crate::i18n::gettext("The phone was not found. Check that it is connected and unlocked, and that phone support for GVfs is \
         installed (the package gvfs-mtp or gvfs-backends)."))]
    PhoneNotFound,
    /// Disconnect was chosen while this window writes files.
    #[error("{}", crate::i18n::gettext("Finish the active file operation first."))]
    WriteInProgress,
    /// Disconnect was chosen for a location outside any user mount.
    #[error("{}", crate::i18n::gettext("This location has no active user-session mount."))]
    NoUserMount,
    /// The mount cannot be unmounted by the user.
    #[error(
        "{}",
        crate::i18n::gettext("The system does not permit unmounting this location.")
    )]
    UnmountNotPermitted,
    /// Eject was chosen for a drive whose medium cannot be ejected.
    #[error("{}", crate::i18n::gettext("This device cannot be ejected."))]
    CannotEject,
    /// Safely remove was chosen for a drive that cannot be powered off.
    #[error("{}", crate::i18n::gettext("This drive cannot be safely removed."))]
    CannotSafelyRemove,
    /// Sign out was chosen while a window writes files.
    #[error(
        "{}",
        crate::i18n::gettext(
            "Finish active file operations in every OpenXplorer window before signing out."
        )
    )]
    SignOutDuringWrites,
    /// Sign out was chosen for a location that is not on an SMB server.
    #[error("{}", crate::i18n::gettext("Select an SMB location to sign out."))]
    NotAnSmbLocation,
    /// Sign out was chosen twice for one server.
    #[error(
        "{}",
        crate::i18n::gettext("Sign-out is already in progress for this server.")
    )]
    SignOutAlreadyRunning,
    /// A server being signed out was opened.
    #[error(
        "{}",
        crate::i18n::gettext("This server is being signed out. Reopen it after sign-out finishes.")
    )]
    ServerSigningOut,
    /// A share on a server being signed out was connected.
    #[error(
        "{}",
        crate::i18n::gettext("Sign-out is in progress. Reconnect after it finishes.")
    )]
    ReconnectAfterSignOut,
    /// Map network drive asked for a different account, but the share is
    /// already connected with one.
    #[error(
        "{}",
        crate::i18n::gettext("Multiple connections to a server or shared resource by the same user, using more than one \
             user name, are not allowed. Disconnect all previous connections to the server or shared resource and \
             try again.")
    )]
    ConnectedWithAnotherAccount,
    /// One of the server's mounts cannot be unmounted.
    #[error("{}", crate::i18n::gettext("The system cannot disconnect one of this server’s mounts. Close other applications using it and \
         try again."))]
    MountCannotBeDisconnected,
    /// The server was disconnected, but its saved credentials remain.
    #[error("{}", crate::i18n::format_message("Disconnected, but saved credentials could not be removed. {advice}", &[("advice", &removal_advice(.0))]))]
    CredentialsNotRemoved(#[source] KeyringError),
}

/// What to tell the user when the keyring could not delete a server's
/// credentials. The Python app asked to install its libsecret binding; the
/// native app needs a running Secret Service instead.
fn removal_advice(error: &KeyringError) -> String {
    match error {
        KeyringError::Unavailable => {
            crate::i18n::gettext("Make sure the system keyring is running and try Sign out again.")
        }
        KeyringError::TimedOut | KeyringError::UnlockDismissed | KeyringError::Failed { .. } => {
            error.to_string()
        }
    }
}

impl NetworkError {
    /// True when the user or a deadline cancelled the operation, so no
    /// error needs to be shown.
    pub fn is_cancelled(&self) -> bool {
        match self {
            Self::Cancelled => true,
            Self::Gio(error) => error.matches(gio::IOErrorEnum::Cancelled),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_gio_calls_count_as_cancelled() {
        let cancelled = NetworkError::from(glib::Error::new(
            gio::IOErrorEnum::Cancelled,
            "Operation was cancelled",
        ));
        let refused = NetworkError::from(glib::Error::new(
            gio::IOErrorEnum::PermissionDenied,
            "Access denied",
        ));

        assert!(cancelled.is_cancelled());
        assert!(NetworkError::Cancelled.is_cancelled());
        assert!(!refused.is_cancelled());
        assert_eq!(refused.to_string(), "Access is denied.");
    }

    /// parity: NET-021
    #[test]
    fn a_failed_credential_removal_says_the_server_was_disconnected() {
        let refused = NetworkError::CredentialsNotRemoved(KeyringError::UnlockDismissed);
        let missing = NetworkError::CredentialsNotRemoved(KeyringError::Unavailable);

        assert_eq!(
            refused.to_string(),
            "Disconnected, but saved credentials could not be removed. The keyring unlock was cancelled."
        );
        assert_eq!(
            missing.to_string(),
            "Disconnected, but saved credentials could not be removed. Make sure the system keyring is running \
             and try Sign out again."
        );
    }
}
