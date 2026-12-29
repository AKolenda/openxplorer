// SPDX-License-Identifier: AGPL-3.0-only
//! Keeps the keyboard from freezing the app in a grid that is not laid
//! out yet.
//!
//! `GtkFlowBox` moves its cursor down or up by a row by stepping over as
//! many children as a row has, which it learns when it is laid out for the
//! first time. Before that a row has none, so it takes no step, and tries
//! again without end (seen in GTK 4.14.5). A page that opens with the
//! keyboard on one of its tiles, as This PC does, can hear a key before its
//! first layout: Back and then End, pressed quickly, froze the app for
//! good. Every `GtkFlowBox` the app makes ignores such a key instead.

use gtk::prelude::*;

/// Ignores the keys that move `flow`'s cursor by rows until it is laid out.
/// To the next tile and back needs no rows, and works before too.
pub(crate) fn ignore_keys_before_layout(flow: &gtk::FlowBox) {
    flow.connect_move_cursor(|flow, step, _, _, _| {
        let by_rows = matches!(
            step,
            gtk::MovementStep::DisplayLines | gtk::MovementStep::Pages | gtk::MovementStep::BufferEnds
        );
        let waits = by_rows && !is_laid_out(flow);
        if waits {
            // GTK's own handler, which would freeze, runs after this one
            // whatever this one answers.
            flow.stop_signal_emission_by_name("move-cursor");
        }
        waits
    });
}

/// Whether `flow` was given its place, and so knows how long its rows are.
fn is_laid_out(flow: &gtk::FlowBox) -> bool {
    flow.width() > 0 && flow.height() > 0
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;
    use crate::test_support::harness::wait_until;

    /// Ends the test process when `work` freezes, as no assertion could.
    fn unless_frozen<T>(work: impl FnOnce() -> T) -> T {
        let (finished, waits) = mpsc::channel();
        let watch = std::thread::spawn(move || {
            if waits.recv_timeout(Duration::from_secs(20)).is_err() {
                eprintln!("the key froze the app");
                std::process::abort();
            }
        });
        let result = work();
        finished.send(()).expect("the watch waits for it");
        watch.join().expect("the watch ends");
        result
    }

    /// Page Down and End right after a page opened are let go; once it is
    /// laid out they move the cursor again.
    #[gtk::test]
    fn a_key_before_the_first_layout_does_not_freeze_the_grid() {
        let flow = gtk::FlowBox::new();
        ignore_keys_before_layout(&flow);
        for name in ["Local Disk", "Backup", "USB"] {
            flow.append(&gtk::Label::new(Some(name)));
        }
        let window = gtk::Window::builder().child(&flow).build();
        let first = flow.child_at_index(0).expect("a first tile");
        first.grab_focus();
        assert!(first.is_focus(), "the first tile has the keyboard");
        for step in [
            gtk::MovementStep::BufferEnds,
            gtk::MovementStep::DisplayLines,
            gtk::MovementStep::Pages,
        ] {
            for count in [1, -1] {
                assert!(unless_frozen(|| flow.emit_move_cursor(step, count, false, false)));
            }
        }
        assert!(first.is_focus(), "nothing moved");

        window.present();
        wait_until("the grid is laid out", || is_laid_out(&flow));
        unless_frozen(|| flow.emit_move_cursor(gtk::MovementStep::BufferEnds, 1, false, false));
        let last = flow.child_at_index(2).expect("a last tile");
        assert!(last.is_focus(), "End goes to the last tile");
        window.destroy();
    }
}
