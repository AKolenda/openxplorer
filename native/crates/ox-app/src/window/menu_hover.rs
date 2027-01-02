// SPDX-License-Identifier: AGPL-3.0-only
//! The row of the navigation pane a right-click opened a menu on stays dark
//! until the pointer has left it (SIDE-037).
//!
//! In Windows the row loses its highlight as its menu opens, and moving the
//! pointer inside the row does not bring it back. Every other row lights up
//! as usual meanwhile, and so does this one once the pointer has been
//! elsewhere (measured on Windows 11 26200.9974 with the compact menu). GTK
//! takes the highlight away as the menu opens too, but gives it back at the
//! next movement in the row.
//!
//! So the row carries [`MENU_ROW_CLASS`], under which the skin draws it as
//! if the pointer were elsewhere (`resources/skin/sidebar.css`), until the
//! pointer is outside its area or the menu closes. The area counts, not
//! what lies over it: the menu opens with its corner at the pointer, so the
//! pointer may be on the menu without having left the row.

use gtk::prelude::*;
use gtk::{gdk, glib, graphene};

use super::menu_popover::MenuPopover;

/// The class of the row whose menu is open, until the pointer leaves it.
const MENU_ROW_CLASS: &str = "menu-row";

/// The row a rows' menu keeps dark.
#[derive(Debug, Default, Clone)]
pub(super) struct MenuRow(std::rc::Rc<glib::WeakRef<gtk::Widget>>);

impl MenuRow {
    /// Follows `menu`, the menu of a list's rows.
    pub(super) fn of(menu: &MenuPopover) -> Self {
        let dark = Self::default();
        // An open menu holds the pointer, so it hears of every movement,
        // those over the window too.
        let movement = gtk::EventControllerLegacy::new();
        movement.set_propagation_phase(gtk::PropagationPhase::Capture);
        let moved = dark.clone();
        movement.connect_event(move |_, event| {
            if event.event_type() == gdk::EventType::MotionNotify {
                moved.pointer_moved(event);
            }
            glib::Propagation::Proceed
        });
        menu.add_controller(movement);
        let closed = dark.clone();
        menu.connect_closed(move |menu| {
            closed.end();
            if let Some(window) = menu.root().filter(WidgetExt::is_mapped) {
                // GTK looks under a resting pointer after it lays the
                // window out (`resting_pointer.rs`): the menu may have
                // covered it.
                window.queue_allocate();
            }
        });
        dark
    }

    /// Keeps `row` dark, whose menu a right-click has just opened.
    pub(super) fn keep_dark(&self, row: &impl IsA<gtk::Widget>) {
        self.end();
        row.add_css_class(MENU_ROW_CLASS);
        self.0.set(Some(row.upcast_ref()));
    }

    fn end(&self) {
        if let Some(row) = self.0.upgrade() {
            row.remove_css_class(MENU_ROW_CLASS);
        }
        self.0.set(None);
    }

    fn pointer_moved(&self, event: &gdk::Event) {
        let Some(row) = self.0.upgrade() else {
            return;
        };
        let inside = row.root().and_then(|window| {
            let point = place_in_window(event, &window)?;
            Some(row.compute_bounds(&window)?.contains_point(&point))
        });
        if inside != Some(true) {
            self.end();
        }
    }
}

/// Where the pointer of `event` is in `window`, also while it is over a
/// menu: a popup's place is relative to the surface it opened from.
fn place_in_window(event: &gdk::Event, window: &gtk::Root) -> Option<graphene::Point> {
    let (mut x, mut y) = event.position()?;
    let mut surface = event.surface()?;
    while let Some(popup) = surface.downcast_ref::<gdk::Popup>() {
        x += f64::from(popup.position_x());
        y += f64::from(popup.position_y());
        let parent = popup.parent()?;
        surface = parent;
    }
    if window.surface()? != surface {
        return None;
    }
    let (left, top) = window.surface_transform();
    #[expect(clippy::cast_possible_truncation, reason = "a place in a window")]
    let point = graphene::Point::new((x - left) as f32, (y - top) as f32);
    Some(point)
}
