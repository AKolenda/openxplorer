// SPDX-License-Identifier: AGPL-3.0-only
//! Lets a click reach what came under a resting pointer.
//!
//! GTK sends a press to the widget the pointer was last found over. When
//! it lays a window out again it asks for a made-up movement, which finds
//! what is under the pointer now, but hands it out only in the next frame
//! (`gdk_surface_request_motion`), and starts that frame itself only where
//! a compositor had held the frames up (`gdk_surface_thaw_updates`).
//! Elsewhere, as in an X11 session without one, the movement waited until
//! something else was drawn. Enter on a folder, an address, Alt+Left or
//! Page Down put other rows under a pointer that did not move, and the
//! click that followed went to the page or the row that was there before:
//! nothing was selected or opened until the mouse moved.
//!
//! So each layout of the window asks for that frame, once the frame it is
//! part of has ended: asked for any earlier, it would follow at once
//! rather than in its turn, and an animation would keep the processor busy.
//! It draws nothing.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::BrowserWindow;

impl BrowserWindow {
    /// Has GTK look under the resting pointer after each layout.
    pub(super) fn follow_resting_pointer(&self) {
        // Realized again, the window has another surface and frame clock.
        self.connect_realize(|window| {
            let Some(clock) = window.frame_clock() else {
                return;
            };
            let asked = Rc::new(Cell::new(false));
            clock.connect_layout(move |clock| {
                if asked.replace(true) {
                    return;
                }
                let asked = Rc::clone(&asked);
                let clock = clock.downgrade();
                glib::idle_add_local_once(move || {
                    asked.set(false);
                    if let Some(clock) = clock.upgrade() {
                        clock.request_phase(gdk::FrameClockPhase::FLUSH_EVENTS);
                    }
                });
            });
        });
    }
}

/// Whether the movement `motion` reports is the pointer's own, not the one
/// GTK makes up, without a time, to look under a resting pointer.
pub(super) fn is_real_movement(motion: &gtk::EventControllerMotion) -> bool {
    motion.current_event_time() != gdk::CURRENT_TIME
}
