// SPDX-License-Identifier: AGPL-3.0-only
//! Dates that a change may not move (XFER-013).
//!
//! A move by copying keeps an original that changed since it was read, which
//! its size and date tell. FAT keeps dates in steps of two seconds, exFAT
//! drivers and many servers in whole seconds: a file saved a moment ago and
//! saved again while it is moved can keep both, and its new content went with
//! the original. Such a file is read only once its date's step is over, so
//! that every later change gives it another date.

use std::thread;
use std::time::{Duration, SystemTime};

use super::cancellation::Cancellation;
use super::error::TransferError;
use super::node::{NodeInfo, NodeKind};

/// The longest step: FAT's.
const LONGEST_STEP: Duration = Duration::from_secs(2);
/// How much later still a file can get a date of the step before: the system
/// dates changes by its clock's last tick, which is up to 10 milliseconds old.
const CLOCK_LAG: Duration = Duration::from_millis(20);
/// How often a wait looks for the user's cancellation.
const POLL: Duration = Duration::from_millis(50);

/// How long after `now` a change of the item `info` describes surely gives
/// it another date; `None` when it does already. A date with a fraction of a
/// second has fine steps. One further ahead than a step is another clock's.
fn step_left(info: &NodeInfo, now: SystemTime) -> Option<Duration> {
    let modified = info.modified.filter(|_| info.kind == NodeKind::File)?;
    let since_epoch = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    if since_epoch.subsec_nanos() != 0 {
        return None;
    }
    let left = (modified + LONGEST_STEP + CLOCK_LAG).duration_since(now).ok()?;
    (!left.is_zero() && left <= 2 * LONGEST_STEP).then_some(left)
}

/// Waits until a change of the item `info` describes would show; whether it
/// had to, so that `info` may be out of date.
///
/// The original is compared with this very `info` before it goes. One asked
/// for after the wait may have a date whose step is not over again, when the
/// item was changed meanwhile, and would hide the next change.
///
/// # Errors
///
/// [`TransferError::Cancelled`] once the user cancelled.
pub(super) fn wait_until_changes_show(info: &NodeInfo, cancel: &Cancellation) -> Result<bool, TransferError> {
    let mut has_waited = false;
    while let Some(left) = step_left(info, SystemTime::now()) {
        cancel.check()?;
        has_waited = true;
        thread::sleep(left.min(POLL));
    }
    Ok(has_waited)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: XFER-013
    #[test]
    fn only_a_whole_second_date_of_a_moment_ago_is_waited_for() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_millis(1_700_000_001_500);
        let left = |kind, milliseconds| {
            let modified = Some(SystemTime::UNIX_EPOCH + Duration::from_millis(milliseconds));
            let info = NodeInfo {
                kind,
                modified,
                ..NodeInfo::listed_file(1)
            };
            step_left(&info, now)
        };

        let half = Some(Duration::from_millis(520));
        assert_eq!(left(NodeKind::File, 1_700_000_000_000), half);
        assert_eq!(left(NodeKind::File, 1_700_000_001_250), None, "a fine date");
        assert_eq!(left(NodeKind::File, 1_699_999_998_000), None, "an old date");
        assert_eq!(left(NodeKind::File, 1_700_000_100_000), None, "another clock");
        assert_eq!(left(NodeKind::Directory, 1_700_000_000_000), None);
        assert_eq!(step_left(&NodeInfo::listed_file(1), now), None);
    }
}
