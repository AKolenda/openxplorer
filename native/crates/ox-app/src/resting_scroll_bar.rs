// SPDX-License-Identifier: AGPL-3.0-only
//! Keeps a scroll bar from fading in when only the window moved.
//!
//! GTK shows an overlay scroll bar once the pointer moves over its list:
//! it fades in for a second and, two seconds later, out for another, drawn
//! again in every frame. GTK also makes up a movement after each layout, to
//! find what came under a resting pointer (`window/resting_pointer.rs`),
//! and took that for the pointer moving too. A tab shown, a folder opened or
//! one file changed under a resting pointer then kept the window drawing
//! for two seconds, for more than the change itself had cost.
//!
//! Everything in the list still gets the made-up movement; scrolling and
//! the pointer's own movement still show the bar.

use gtk::prelude::*;
use gtk::{gdk, glib};

/// Has `scroller` show its scroll bars only for the pointer's own movement
/// and for scrolling.
pub(crate) fn ignore_made_up_movement(scroller: &gtk::ScrolledWindow) {
    let Some(shows_bars) = bar_controller(scroller) else {
        return;
    };
    // The newest controller of a widget gets an event first, so this one
    // decides before GTK's own sees the movement.
    let before = gtk::EventControllerLegacy::new();
    before.set_propagation_phase(gtk::PropagationPhase::Capture);
    let shows_bars = shows_bars.downgrade();
    before.connect_event(move |_, event| {
        if event.event_type() == gdk::EventType::MotionNotify {
            if let Some(shows_bars) = shows_bars.upgrade() {
                shows_bars.set_propagation_phase(if is_made_up(event) {
                    gtk::PropagationPhase::None
                } else {
                    gtk::PropagationPhase::Capture
                });
            }
        }
        glib::Propagation::Proceed
    });
    scroller.add_controller(before);
}

/// Whether GTK made up the movement `event`, which then has no time.
fn is_made_up(event: &gdk::Event) -> bool {
    event.time() == gdk::CURRENT_TIME
}

/// GTK's own controller that shows the bars of `scroller`: the one that
/// sees the pointer move before the list does.
fn bar_controller(scroller: &gtk::ScrolledWindow) -> Option<gtk::EventControllerMotion> {
    let controllers = scroller.observe_controllers();
    let found = controllers
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .filter_map(|controller| controller.downcast::<gtk::EventControllerMotion>().ok())
        .find(|controller| controller.propagation_phase() == gtk::PropagationPhase::Capture);
    found
}
