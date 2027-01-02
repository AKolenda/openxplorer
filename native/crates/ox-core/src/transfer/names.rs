// SPDX-License-Identifier: AGPL-3.0-only
//! Names the engine generates or accepts: private staging names, replacement
//! backups and validated child names. "Keep both" names come from
//! [`crate::location::new_copy_name`], shared with the rest of the app.
//!
//! Ports the `.winspace-transfer-` and `.winspace-replaced-` names and
//! `is_own_staging_name` of `v2.0.0:desktop/operations.py`.
//!
//! Staging and backup names carry 128 random bits from the kernel, so another
//! program cannot predict (and pre-create or swap) them. A name the engine
//! did not create successfully is never deleted by it.

use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;

use super::error::TransferError;
use super::node::Node;
use crate::random::{random_hex, NAME_BYTES};

/// Staging names are `.winspace-transfer-<32 hex>.part` (XFER-001).
const STAGING_PREFIX: &str = ".winspace-transfer-";
const STAGING_SUFFIX: &str = ".part";
/// Backups of replaced files are `.winspace-replaced-<32 hex>.backup`
/// (XFER-010).
const BACKUP_PREFIX: &str = ".winspace-replaced-";
const BACKUP_SUFFIX: &str = ".backup";
/// An item whose rename passes through a hidden name is
/// `.winspace-renamed-<32 hex>.part` meanwhile. It is the user's own item,
/// also when it is an empty folder, so its name is not one of staging, which
/// is cleared away when it is empty (OPS-038).
const RENAME_PREFIX: &str = ".winspace-renamed-";
/// The hexadecimal digits of a generated name, two per random byte.
const NAME_DIGITS: usize = 2 * NAME_BYTES;
/// The payload item inside a local or network staging folder.
pub(crate) const PAYLOAD_NAME: &str = "payload";

/// A new `.winspace-transfer-<32 hex>.part` name for a private staging item.
///
/// # Errors
///
/// When the kernel's random source cannot be read. A copy asks for its
/// staging name before it creates anything, so nothing was changed.
pub(crate) fn staging_name() -> Result<String, TransferError> {
    let digits = random_hex(NAME_BYTES).map_err(|error| staging_name_failure(&error))?;
    Ok(format!("{STAGING_PREFIX}{digits}{STAGING_SUFFIX}"))
}

/// A new `.winspace-renamed-<32 hex>.part` name for an item on its way to
/// another name.
///
/// # Errors
///
/// When the kernel's random source cannot be read; nothing was renamed yet.
pub(crate) fn rename_name() -> Result<String, TransferError> {
    let digits = random_hex(NAME_BYTES).map_err(|error| staging_name_failure(&error))?;
    Ok(format!("{RENAME_PREFIX}{digits}{STAGING_SUFFIX}"))
}

/// A new `.winspace-replaced-<32 hex>.backup` name that keeps the original
/// file during a reversible replacement.
///
/// # Errors
///
/// When the kernel's random source cannot be read.
pub(crate) fn backup_name() -> Result<String, TransferError> {
    let digits = random_hex(NAME_BYTES).map_err(|error| backup_name_failure(&error))?;
    Ok(format!("{BACKUP_PREFIX}{digits}{BACKUP_SUFFIX}"))
}

/// The error when no staging name could be generated. The copy has not
/// created anything yet, so the message can say that nothing changed.
fn staging_name_failure(error: &io::Error) -> TransferError {
    TransferError::failed(crate::i18n::format_message(
        "Could not reserve a private staging name. Nothing was changed. {error}",
        &[("error", &(error).to_string())],
    ))
}

/// The error when no backup name could be generated, worded like
/// `_replace_via_backup` in `v2.0.0:desktop/operations.py`. It says nothing about
/// earlier changes: during a folder merge, other items may already have
/// been replaced.
fn backup_name_failure(error: &io::Error) -> TransferError {
    TransferError::failed(crate::i18n::format_message(
        "Could not reserve a temporary replacement name. {error}",
        &[("error", &(error).to_string())],
    ))
}

/// True only for names exactly of the form this engine generates for
/// staging: `.winspace-transfer-` followed by 32 lowercase hex digits and
/// `.part`.
pub fn is_own_staging_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(STAGING_PREFIX) else {
        return false;
    };
    let Some(digits) = rest.strip_suffix(STAGING_SUFFIX) else {
        return false;
    };
    is_generated_digits(digits)
}

/// True only for names exactly of the form an item has in the middle of a
/// rename ([`rename_name`]).
pub(crate) fn is_own_rename_name(name: &str) -> bool {
    let digits = name
        .strip_prefix(RENAME_PREFIX)
        .and_then(|rest| rest.strip_suffix(STAGING_SUFFIX));
    digits.is_some_and(is_generated_digits)
}

/// True only for names exactly of the form this engine generates for the
/// backup of a replaced file: `.winspace-replaced-` followed by 32
/// lowercase hex digits and `.backup`.
pub fn is_own_backup_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(BACKUP_PREFIX) else {
        return false;
    };
    let Some(digits) = rest.strip_suffix(BACKUP_SUFFIX) else {
        return false;
    };
    is_generated_digits(digits)
}

/// True for the 32 lowercase hex digits of a generated name.
fn is_generated_digits(digits: &str) -> bool {
    let is_lower_hex = |digit: u8| matches!(digit, b'0'..=b'9' | b'a'..=b'f');
    digits.len() == NAME_DIGITS && digits.bytes().all(is_lower_hex)
}

/// `folder.child(name)` after checking that `name` is exactly one path
/// component. GIO resolves `..` and `a/b` relative to the folder, so an
/// unchecked name could address an item outside the folder.
///
/// The check works on bytes, so names that are not valid UTF-8 pass through
/// unchanged. Backslashes are allowed: they are ordinary characters in POSIX
/// names.
///
/// # Errors
///
/// A name that is empty, `.`, `..`, or contains `/` or a NUL byte.
pub(crate) fn child_node(folder: &dyn Node, name: impl AsRef<OsStr>) -> Result<Box<dyn Node>, TransferError> {
    let name = name.as_ref();
    if !is_single_component(name) {
        return Err(TransferError::failed(crate::i18n::gettext("Invalid child name.")));
    }
    Ok(folder.child(name))
}

/// True for a non-empty name that is not `.` or `..` and contains no `/` or
/// NUL byte.
fn is_single_component(name: &OsStr) -> bool {
    let bytes = name.as_bytes();
    let is_special = bytes.is_empty() || bytes == b"." || bytes == b"..";
    !is_special && !bytes.contains(&b'/') && !bytes.contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: XFER-001
    #[test]
    fn generated_staging_names_are_unpredictable_and_recognised() {
        let first = staging_name().expect("urandom is readable");
        let second = staging_name().expect("urandom is readable");

        assert!(is_own_staging_name(&first), "{first}");
        assert_ne!(first, second);
    }

    /// parity: XFER-002, XFER-010
    #[test]
    fn backup_names_are_never_taken_for_staging() {
        let backup = backup_name().expect("urandom is readable");

        assert!(backup.starts_with(".winspace-replaced-") && backup.ends_with(".backup"));
        assert_eq!(backup.len(), ".winspace-replaced-".len() + 32 + ".backup".len());
        assert!(!is_own_staging_name(&backup));
        assert!(is_own_backup_name(&backup));
        assert!(!is_own_backup_name(".winspace-replaced-x.backup"));
    }

    /// Ported from `v2.0.0:desktop/tests/test_device_staging.py::StagingNameTests::test_only_exact_generated_names_match`
    ///
    /// parity: XFER-002
    #[test]
    fn only_exact_generated_names_match() {
        let good = format!(".winspace-transfer-{}.part", "a".repeat(32));
        assert!(is_own_staging_name(&good));
        let bad = [
            format!(".winspace-transfer-{}.part", "A".repeat(32)),
            format!(".winspace-transfer-{}.part", "a".repeat(31)),
            format!("x.winspace-transfer-{}.part", "a".repeat(32)),
            format!(".winspace-transfer-{}.part/x", "a".repeat(32)),
            format!(".winspace-replaced-{}.backup", "a".repeat(32)),
            "payload".to_string(),
            String::new(),
        ];
        for name in bad {
            assert!(!is_own_staging_name(&name), "{name}");
        }
    }

    /// parity: XFER-010
    #[test]
    fn a_backup_name_failure_names_the_replacement_not_the_staging() {
        let unreadable = io::Error::other("no random source");

        let backup = backup_name_failure(&unreadable).to_string();
        let staging = staging_name_failure(&unreadable).to_string();

        assert_eq!(
            backup,
            "Could not reserve a temporary replacement name. no random source"
        );
        assert_eq!(
            staging,
            "Could not reserve a private staging name. Nothing was changed. no random source"
        );
    }

    #[test]
    fn child_names_are_single_components_checked_on_bytes() {
        let latin1 = OsStr::from_bytes(b"caf\xe9.mp3");
        assert!(is_single_component(latin1));
        assert!(is_single_component(OsStr::new("back\\slash")));
        for bad in ["", ".", "..", "a/b", "/", "nul\0byte"] {
            assert!(!is_single_component(OsStr::new(bad)), "{bad:?}");
        }
    }
}
