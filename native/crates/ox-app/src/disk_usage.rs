// SPDX-License-Identifier: AGPL-3.0-only
//! Analyze disk usage…: a window of its own that lists what a folder or
//! drive holds, biggest first, beside a treemap of it.
//!
//! The app's own tool, which Windows 11 File Explorer lacks: the menus
//! offer it while Settings' "Show Analyze disk usage in menus" is on, and
//! Pure Windows mode turns that off. The scan is
//! `ox_core::sizes::scan_disk_usage`, which keeps the folder-size rules
//! (PROP-028): links are not followed, other filesystems and snapshot
//! collections are not entered, and hard links count once.
//!
//! | Module | Responsibility |
//! |---|---|
//! | `window` | [`DiskUsageWindow`]: the title bar, the breadcrumb, Rescan and Cancel, and the list |
//! | `treemap_view` | [`TreemapView`]: the treemap drawn into a texture, with hover and clicks |

use std::cell::RefCell;
use std::rc::Rc;

use ox_core::sizes::{DiskUsageKind, DiskUsageNode, DiskUsageTree};

mod treemap_view;
mod window;

pub(crate) use treemap_view::TreemapView;
pub(crate) use window::DiskUsageWindow;

/// The scanned tree, shared by the window's list and treemap; `None` while
/// a scan runs.
pub(crate) type SharedTree = Rc<RefCell<Option<DiskUsageTree>>>;

/// The name the list and the treemap show for `node`.
pub(crate) fn display_name(node: &DiskUsageNode) -> String {
    match node.kind {
        DiskUsageKind::OtherFiles => {
            let count = ox_core::format::grouped(node.items);
            let message =
                ox_core::i18n::ngettext("{count} smaller file", "{count} smaller files", node.items);
            ox_core::i18n::format_message(&message, &[("count", &count)])
        }
        DiskUsageKind::Folder | DiskUsageKind::File => node.name.clone(),
    }
}

/// The share `bytes` is of `total`, from 0 to 1.
#[expect(clippy::cast_precision_loss, reason = "a share needs no exact bytes")]
pub(crate) fn share(bytes: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        (bytes as f64 / total as f64).clamp(0.0, 1.0)
    }
}

/// The share `bytes` is of `total` as a whole percent, such as "42%", or
/// "<1%" for a small item that is not empty.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a percent between 0 and 100"
)]
pub(crate) fn percent_text(bytes: u64, total: u64) -> String {
    let percent = (share(bytes, total) * 100.0).round() as u32;
    if percent == 0 && bytes > 0 {
        return ox_core::i18n::gettext("<1%");
    }
    ox_core::i18n::format_message("{percent}%", &[("percent", &percent.to_string())])
}

/// `bytes` and their share of `total`, as the treemap's tooltip says:
/// "1.25 GB (42%)".
pub(crate) fn size_and_share(bytes: u64, total: u64) -> String {
    ox_core::i18n::format_message(
        "{size} ({percent})",
        &[
            ("size", &ox_core::format::short_size(bytes)),
            ("percent", &percent_text(bytes, total)),
        ],
    )
}
