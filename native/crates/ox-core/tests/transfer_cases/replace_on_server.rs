// SPDX-License-Identifier: AGPL-3.0-only
//! Replace on a server whose own replace deletes the old file before it
//! renames the new one, as `GVfs` does on SMB and SFTP: a connection lost at
//! any moment of it leaves the old file or the new one under the name.

use std::fs;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use ox_core::transfer::{Cancellation, ConflictPolicy, Node, NodeInfo, TransferError};

use crate::transfer_support::{
    local::{local_path_of, LocalNode, Provider},
    *,
};

/// When the connection breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Breaks {
    /// Never.
    Never,
    /// Before the server renames the new file into place.
    BeforeInstall,
    /// After it did, but before it says so.
    AfterInstall,
    /// After it renamed the old file aside, but before it says so.
    AfterAside,
}

/// The server; once the connection broke, it answers again after a few
/// questions.
struct Server {
    breaks: Breaks,
    has_broken: AtomicBool,
    unanswered: AtomicUsize,
}

impl Server {
    fn that_breaks(breaks: Breaks) -> Arc<Self> {
        Arc::new(Self {
            breaks,
            has_broken: AtomicBool::new(false),
            unanswered: AtomicUsize::new(0),
        })
    }

    fn lose_connection(&self) -> TransferError {
        self.has_broken.store(true, Ordering::SeqCst);
        self.unanswered.store(3, Ordering::SeqCst);
        TransferError::failed("The connection was lost.")
    }

    fn check_connection(&self) -> Result<(), TransferError> {
        let count = |left: usize| left.checked_sub(1);
        match self
            .unanswered
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, count)
        {
            Ok(_) => Err(TransferError::failed("The connection was lost.")),
            Err(_) => Ok(()),
        }
    }
}

impl Provider for Server {
    fn replaces_by_deleting(&self, _node: &LocalNode) -> bool {
        true
    }

    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        self.check_connection()?;
        node.local_info(cancel)
    }

    fn move_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        self.check_connection()?;
        let is_aside = is_backup(target);
        let is_install = !is_aside && !is_backup(node);
        let breaks_now = !self.has_broken.load(Ordering::SeqCst);
        if breaks_now && is_install && self.breaks == Breaks::BeforeInstall {
            return Err(self.lose_connection());
        }
        node.local_move_native(target, cancel)?;
        let is_moment = is_install && self.breaks == Breaks::AfterInstall
            || is_aside && self.breaks == Breaks::AfterAside;
        if breaks_now && is_moment {
            return Err(self.lose_connection());
        }
        Ok(())
    }

    fn replace_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        fs::remove_file(local_path_of(target))?;
        if self.breaks != Breaks::Never {
            return Err(self.lose_connection());
        }
        node.local_move_native(target, cancel)
    }
}

/// parity: XFER-010
#[test]
fn a_connection_lost_during_replace_leaves_the_old_or_the_new_file() {
    for (breaks, is_replaced) in [
        (Breaks::Never, true),
        (Breaks::BeforeInstall, false),
        (Breaks::AfterInstall, true),
        (Breaks::AfterAside, false),
    ] {
        for is_move in [false, true] {
            let fixture = Fixture::new();
            let source = fixture.replacement_source("plan", "new", "old");
            let mut engine = fixture.engine(Server::that_breaks(breaks));
            let request = if is_move {
                Request::Move(ConflictPolicy::Replace)
            } else {
                Request::Copy(ConflictPolicy::Replace)
            };

            let result = fixture.run(&mut engine, &[&source], request);

            let case = format!("{breaks:?}, move {is_move}: {result:?}");
            let there = read(&fixture.destination_folder.join("plan"));
            assert_eq!(there, if is_replaced { "new" } else { "old" }, "{case}");
            assert_eq!(result.errors.is_empty(), is_replaced, "{case}");
            assert_eq!(source.exists(), !is_move || !is_replaced, "{case}");
            assert!(fixture.leftovers().is_empty(), "{case}");
        }
    }
}
