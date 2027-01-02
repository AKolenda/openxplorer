// SPDX-License-Identifier: AGPL-3.0-only
//! Drag sources that outlive the timers GTK starts for them.
//!
//! GTK starts a timer of a tenth of a second at each press on a
//! [`gtk::DragSource`], and forgets the one that still runs when the next
//! press comes sooner (GTK issue 8191, fixed in 4.23.1 and the last releases
//! of 4.22). It stops only the last one when the source is freed. The other
//! then writes into memory that may be something else's by now, and the app
//! crashes later, somewhere else. All it took was a fast double click on a
//! file in an Open dialog, which closes the dialog and frees its drag sources
//! at once.
//!
//! So every drag source of the app is made here ([`drag_source`]) and keeps
//! itself until the timer of its last press has run.

use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;

/// Longer than GTK's timer (`MIN_TIME_TO_DND`, 100 ms).
const TIMERS_HAVE_RUN: Duration = Duration::from_millis(150);

/// A [`gtk::DragSource`] that is not freed while a timer of GTK's may still
/// write to it.
pub(crate) fn drag_source() -> gtk::DragSource {
    let source = gtk::DragSource::new();
    source.connect_begin(|source, _| {
        let kept = source.clone();
        // At a lower priority than GTK's timer, which so runs first also
        // when a busy main loop comes to both late.
        glib::timeout_add_local_full(TIMERS_HAVE_RUN, glib::Priority::DEFAULT_IDLE, move || {
            let _ = &kept;
            glib::ControlFlow::Break
        });
    });
    source
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::*;
    use crate::test_support::harness::wait_until;
    use crate::test_support::pointer::{screen_point, Button, Pointer};

    /// A window that a fast double click closes, as it does an Open dialog,
    /// leaves no timer behind that writes to a freed drag source.
    #[gtk::test]
    fn a_drag_source_outlives_its_timers_when_a_double_click_closes_its_window() {
        let mut pointer = Pointer::connect();
        let area = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let source = drag_source();
        let kept = source.downgrade();
        let window = gtk::Window::builder()
            .default_width(400)
            .default_height(300)
            .child(&area)
            .build();
        let shown = Rc::new(RefCell::new(Some((window.clone(), area.clone()))));
        let (clicks, outlives) = (Cell::new(0), Rc::new(Cell::new(None)));
        source.connect_end(glib::clone!(
            #[strong]
            shown,
            #[strong]
            outlives,
            #[strong]
            kept,
            move |_, _| {
                clicks.set(clicks.get() + 1);
                if clicks.get() < 2 {
                    return;
                }
                let (shown, outlives, kept) = (shown.clone(), outlives.clone(), kept.clone());
                // Before the guard's own timer, however slow the machine.
                glib::idle_add_local_full(glib::Priority::HIGH, move || {
                    if let Some((window, area)) = shown.take() {
                        window.destroy();
                        drop((window, area));
                        outlives.set(Some(kept.upgrade().is_some()));
                    }
                    glib::ControlFlow::Break
                });
            }
        ));
        area.add_controller(source);
        window.present();
        wait_until("the window", || window.is_mapped() && area.height() > 0);
        let (x, y) = screen_point(&mut pointer, &area, (200.0, 150.0), (100, 60));
        drop((window, area));
        pointer.move_to(x, y);

        pointer.double_tap(Button::Primary);

        wait_until("the second click", || outlives.get().is_some());
        assert_eq!(outlives.get(), Some(true), "it was freed while GTK's timers run");
        wait_until("it to be freed", || kept.upgrade().is_none());
        pointer.move_to(720, 500);
    }
}
