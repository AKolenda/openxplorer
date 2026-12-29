// SPDX-License-Identifier: AGPL-3.0-only
//! Has GTK find the place a list shows again once the list has a height.
//!
//! GTK before 4.24 divides by the list's height when the keyboard focus
//! reaches a row, to remember where in the view that row is
//! (`gtk_list_base_compute_scroll_align`). A view that takes the focus
//! before it was ever laid out has no height, and 0 / 0 is not a number:
//! GTK then looked up the next scroll position at the top of the list, kept
//! the rows there and made none where the list was scrolled to. The list
//! was blank from then on, also in the other layouts of the icon view, for
//! example after its scroll bar was dragged to the end.
//!
//! So whenever a list that had no height has been laid out with one, its
//! scroll position is announced again, which keeps it and has GTK compute
//! that place anew: from the bad one first, then, twice, from a good one.
//! GTK 4.24 avoids the division, and there this changes nothing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

/// The frame clock that tells of a list's layouts, and its handler.
type Watch = Rc<RefCell<Option<(gdk::FrameClock, glib::SignalHandlerId)>>>;

/// Watches the layouts of `list`, which scrolls along the adjustment
/// `current` names. Call it before anything else that scrolls the list
/// after its layout: the position it announces is the one laid out.
pub(crate) fn place_after_first_layout(
    list: &impl IsA<gtk::Widget>,
    current: impl Fn() -> Option<gtk::Adjustment> + 'static,
) {
    let had_room = Rc::new(Cell::new(false));
    let current: Rc<dyn Fn() -> Option<gtk::Adjustment>> = Rc::new(current);
    let watch = Watch::default();
    let watched = Rc::clone(&watch);
    list.connect_realize(move |list| {
        let Some(clock) = list.frame_clock() else {
            return;
        };
        let (had_room, current) = (Rc::clone(&had_room), Rc::clone(&current));
        let list = list.upcast_ref::<gtk::Widget>().downgrade();
        // After the window's own handler, which lays the widgets out.
        let handler = clock.connect_closure(
            "layout",
            true,
            glib::closure_local!(move |_: gdk::FrameClock| {
                let Some(adjustment) = current() else {
                    return;
                };
                if !list.upgrade().is_some_and(|list| list.is_mapped()) {
                    return;
                }
                let has_room = adjustment.page_size() > 0.0;
                if has_room && !had_room.replace(has_room) {
                    adjustment.emit_by_name::<()>("value-changed", &[]);
                    adjustment.emit_by_name::<()>("value-changed", &[]);
                }
                had_room.set(has_room);
            }),
        );
        if let Some((old, handler)) = watched.replace(Some((clock, handler))) {
            old.disconnect(handler);
        }
    });
    list.connect_unrealize(move |_| {
        if let Some((clock, handler)) = watch.take() {
            clock.disconnect(handler);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::harness::{put_away, wait_for_frames};

    /// Whether a row of `list` is drawn in the view.
    fn shows_a_row(list: &gtk::ListView) -> bool {
        std::iter::successors(list.first_child(), WidgetExt::next_sibling)
            .any(|row| row.is_child_visible() && row.height() > 0)
    }

    /// A list that took the keyboard before it was laid out still makes
    /// the rows its scroll bar is dragged to.
    #[gtk::test]
    fn a_list_focused_before_its_first_layout_shows_rows_after_a_jump() {
        let names: Vec<String> = (0..2000).map(|number| format!("Row {number}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            item.set_child(Some(&gtk::Label::new(Some("Row"))));
        });
        let model = gtk::SingleSelection::new(Some(gtk::StringList::new(&names)));
        let list = gtk::ListView::new(Some(model), Some(factory));
        let scroller = gtk::ScrolledWindow::builder().child(&list).build();
        let adjustment = scroller.vadjustment();
        let along = adjustment.clone();
        place_after_first_layout(&list, move || Some(along.clone()));
        let window = gtk::Window::builder()
            .default_width(300)
            .default_height(400)
            .child(&scroller)
            .build();

        // GTK 4.14 to 4.22 remember 0 / 0 here.
        list.scroll_to(0, gtk::ListScrollFlags::FOCUS, None);
        window.present();
        wait_for_frames(&window, 6);
        assert!(shows_a_row(&list) && adjustment.value() < 0.5, "at its top first");

        adjustment.set_value(adjustment.upper() / 2.0);
        wait_for_frames(&window, 6);
        assert!(adjustment.value() > 1000.0, "it stays where it was dragged to");
        assert!(shows_a_row(&list), "and draws the rows there");
        put_away(&window);
    }
}
