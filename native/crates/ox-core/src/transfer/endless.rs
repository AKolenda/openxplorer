// SPDX-License-Identifier: AGPL-3.0-only
//! Files on an SMB share that never end.
//!
//! A shared system drive holds devices such as `dev/zero` and `dev/random`.
//! The server shows them as files of 0 bytes and sends data for as long as
//! it is asked. It says 0 bytes of `proc/version` too, which does end, so
//! only what arrives tells the two apart.

use std::cell::Cell;

use gio::prelude::*;

use super::cancellation::Cancellation;
use super::error::TransferError;
use super::node::Node;

/// The most a file of "0 bytes" may turn out to hold. The largest a system
/// makes up while it is read, its table of symbols, is a quarter of it.
const MOST_BYTES: u64 = 64 * 1024 * 1024;

/// Runs `copy` of the file `source`, whose size is said to be `size`, and
/// stops it once such a file turns out not to end. `copy` gets the token to
/// copy with, and what to tell the bytes written so far.
///
/// # Errors
///
/// [`TransferError::Failed`] for a file that does not end, else what `copy`
/// returns. What was written stays, for the caller's cleanup.
pub(crate) fn unless_endless<T>(
    source: &dyn Node,
    size: u64,
    cancel: &Cancellation,
    copy: impl FnOnce(&Cancellation, &dyn Fn(u64)) -> Result<T, TransferError>,
) -> Result<T, TransferError> {
    if size != 0 || !source.is_on_share() {
        return copy(cancel, &|_| {});
    }
    // A backend's own copy cannot be stopped from its progress reports, but
    // it stops once its token is cancelled: this file gets one of its own,
    // which the user's cancels too.
    let own = Cancellation::new();
    let stops = own.clone();
    let connected = cancel.cancellable().connect_cancelled(move |_| stops.cancel());
    let is_endless = Cell::new(false);
    let copied = copy(&own, &|written| {
        if written > MOST_BYTES && !is_endless.replace(true) {
            own.cancel();
        }
    });
    if let Some(connected) = connected {
        cancel.cancellable().disconnect_cancelled(connected);
    }
    cancel.check()?;
    if is_endless.get() {
        return Err(TransferError::failed(crate::i18n::format_message(
            "“{name}” has no end: the server keeps sending data. It was not copied.",
            &[("name", &source.display_name())],
        )));
    }
    copied
}
