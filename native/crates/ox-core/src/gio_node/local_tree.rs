// SPDX-License-Identifier: AGPL-3.0-only
//! Walking a whole local tree before it is copied, moved or deleted: the
//! check of every location against the write guard (XFER-020) and the
//! measure for the free-space check (XFER-028).
//!
//! They ask and count exactly as the engine's own walks over any
//! [`Node`] do. A local folder's listing already
//! says what each item is, and an item's address is its folder's with its
//! name added, so no object is made for an item that is only looked at.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use percent_encoding::{percent_encode, AsciiSet, NON_ALPHANUMERIC};

use super::local::{self, Facts};
use super::GioNode;
use crate::mounted_shares::{answers, Answer, MountPoints, MountedPlace, SHARE_ANSWERS_WITHIN};
use crate::transfer::{
    nesting_error, Cancellation, Node, NodeKind, SourceChange, TransferError, TreeTotals, WritePreflight,
    MAX_DEPTH,
};

/// The characters GIO leaves as they are in the URI of a local path.
const GIO_PATH_SAFE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')')
    .remove(b'/')
    .remove(b'&')
    .remove(b'=')
    .remove(b':')
    .remove(b'@')
    .remove(b'+')
    .remove(b'$')
    .remove(b',');

/// The URI GIO gives the absolute, canonical `path`.
pub(super) fn uri_of(path: &Path) -> String {
    let mut uri = String::from("file://");
    uri.extend(percent_encode(path.as_os_str().as_bytes(), GIO_PATH_SAFE));
    uri
}

/// Adds `name` to the address of its folder, and returns the length to
/// cut it back to.
fn push_name(uri: &mut String, name: &OsStr) -> usize {
    let folder = uri.len();
    if !uri.ends_with('/') {
        uri.push('/');
    }
    uri.extend(percent_encode(name.as_bytes(), GIO_PATH_SAFE));
    folder
}

/// One item of a walk: its path, its address, and the address of the item
/// it becomes when it is copied or moved.
struct Place {
    path: PathBuf,
    source: String,
    destination: Option<String>,
    /// What is mounted below the item the walk began with.
    mounts: Vec<MountedPlace>,
}

/// Asks the guard of `check` about the local item at `path` (`kind` when
/// already known), about `destination`, the address it is copied or moved
/// to, and about everything below both, as [`WritePreflight`] does for any
/// node.
///
/// A share mounted below the item that does not answer, or whose program is
/// gone, is asked about by its own address and not entered: nothing it
/// holds is changed from here. What renames the item takes the share along
/// as it is, what would remove the item is refused because of it
/// ([`crate::transfer::refuse_mounts_in_move`]), and a copy asks about each
/// place it writes again.
///
/// # Errors
///
/// The guard's refusal for the first protected address, the nesting limit,
/// [`TransferError::Cancelled`], or a failure to read the tree.
pub(crate) fn check_tree(
    check: &WritePreflight<'_>,
    path: PathBuf,
    kind: Option<NodeKind>,
    destination: Option<String>,
) -> Result<(), TransferError> {
    let mut place = Place {
        source: uri_of(&path),
        path,
        destination,
        mounts: Vec::new(),
    };
    check_item(check, &mut place, kind, 0)
}

/// [`check_tree`] for the item at `place`, at nesting `depth`.
fn check_item(
    check: &WritePreflight<'_>,
    place: &mut Place,
    kind: Option<NodeKind>,
    depth: usize,
) -> Result<(), TransferError> {
    check.cancel.check()?;
    if depth > MAX_DEPTH {
        return Err(nesting_error());
    }
    if check.source_change == SourceChange::Changed {
        (check.guard)(&place.source)?;
    }
    if let Some(destination) = &place.destination {
        (check.guard)(destination)?;
    }
    // Asked without following links: a link to a protected folder is
    // checked as the link itself, and its target is never walked.
    let kind = match kind {
        Some(kind) => kind,
        None => match check.readable(GioNode::new(&place.source).info(Some(check.cancel)))? {
            Some(info) => info.kind,
            None => return Ok(()),
        },
    };
    if kind != NodeKind::Directory {
        return Ok(());
    }
    if depth == 0 {
        place.mounts = MountPoints::read().within(&place.path);
        place.mounts.retain(|mounted| mounted.path != place.path);
    } else if let Some(mounted) = place.mounts.iter().find(|mounted| mounted.path == place.path) {
        if answers(mounted, SHARE_ANSWERS_WITHIN) != Answer::Ready {
            return Ok(());
        }
    }
    let items = if let Some(items) = local::list(&place.path, Facts::Kind, Some(check.cancel))? {
        items
    } else {
        // GIO lists it after all, or says why it cannot be listed.
        let listed = GioNode::new(&place.source).list_by_gio(Some(check.cancel));
        match check.readable(listed)? {
            Some(items) => items,
            None => return Ok(()),
        }
    };
    for item in items {
        let source = push_name(&mut place.source, &item.name);
        let destination = place
            .destination
            .as_mut()
            .map(|destination| push_name(destination, &item.name));
        let kind = item.facts.map(|(kind, _)| kind);
        // Only a folder is looked at by its path.
        let entered = kind == Some(NodeKind::Directory);
        if entered {
            place.path.push(&item.name);
        }
        check_item(check, place, kind, depth + 1)?;
        if entered {
            place.path.pop();
        }
        place.source.truncate(source);
        if let (Some(uri), Some(length)) = (&mut place.destination, destination) {
            uri.truncate(length);
        }
    }
    Ok(())
}

/// The bytes and the number of the files in the local tree at `path`,
/// links not followed. What cannot be read counts as empty: its copy
/// reports the problem. So does a share or drive among `mounts`, which are
/// mounted in the tree, that does not answer. `on_folder` is called before
/// each folder is listed.
///
/// # Errors
///
/// Only [`TransferError::Cancelled`].
pub(crate) fn measure_tree(
    path: &Path,
    mounts: &[MountedPlace],
    cancel: &Cancellation,
    on_folder: &mut dyn FnMut(),
) -> Result<TreeTotals, TransferError> {
    cancel.check()?;
    if is_silent(path, mounts) {
        return Ok(TreeTotals::default());
    }
    let facts = local::info(path).ok().map(|info| (info.kind, info.size));
    let mut totals = TreeTotals::default();
    let mut path = path.to_path_buf();
    measure_item(&mut path, facts, 0, mounts, cancel, on_folder, &mut totals)?;
    Ok(totals)
}

/// Whether one of `mounts` is mounted at `path` and does not answer.
fn is_silent(path: &Path, mounts: &[MountedPlace]) -> bool {
    let mounted = mounts.iter().find(|mounted| mounted.path == path);
    mounted.is_some_and(|mounted| answers(mounted, SHARE_ANSWERS_WITHIN) == Answer::Silent)
}

/// Adds the item at `path`, which `facts` describe, to `totals`.
fn measure_item(
    path: &mut PathBuf,
    facts: Option<(NodeKind, u64)>,
    depth: usize,
    mounts: &[MountedPlace],
    cancel: &Cancellation,
    on_folder: &mut dyn FnMut(),
    totals: &mut TreeTotals,
) -> Result<(), TransferError> {
    match facts {
        Some((NodeKind::File, bytes)) => *totals = totals.plus(TreeTotals { bytes, files: 1 }),
        Some((NodeKind::Directory, _)) if depth < MAX_DEPTH && !is_silent(path, mounts) => {
            on_folder();
            for item in local::list(path, Facts::KindAndSize, Some(cancel))?.unwrap_or_default() {
                let entered = matches!(item.facts, Some((NodeKind::Directory, _)));
                if entered {
                    path.push(&item.name);
                }
                measure_item(path, item.facts, depth + 1, mounts, cancel, on_folder, totals)?;
                if entered {
                    path.pop();
                }
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use gio::prelude::*;

    use super::*;

    /// Every byte a name may hold is escaped as GIO escapes it, so the
    /// write guard is asked about the same address either way.
    ///
    /// parity: XFER-020
    #[test]
    fn a_path_has_the_uri_gio_gives_it() {
        for byte in (1..=u8::MAX).filter(|byte| *byte != b'/') {
            let mut path = PathBuf::from("/Folder");
            path.push(OsStr::from_bytes(&[b'a', byte, b'z']));
            let expected = gio::File::for_path(&path).uri();
            assert_eq!(uri_of(&path), expected, "byte {byte:#x}");
        }
        let mut uri = uri_of(Path::new("/"));
        assert_eq!(push_name(&mut uri, OsStr::new("a b")), "file:///".len());
        assert_eq!(uri, gio::File::for_path("/a b").uri());
        push_name(&mut uri, OsStr::new("(c)#"));
        assert_eq!(uri, gio::File::for_path("/a b/(c)#").uri());
    }
}
