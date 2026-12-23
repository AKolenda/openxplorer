// SPDX-License-Identifier: AGPL-3.0-only
//! Keeps GTK's tooltips from catching the pointer, and its tooltip timer
//! off popovers that have closed.
//!
//! A tooltip is a window of its own over the rows below the one it is
//! about, and GTK lets it take the pointer's events. A press that comes
//! together with the movement onto it, as a touch, a pen, a remote desktop
//! or a quick jump of the pointer makes one, hides the tooltip first and is
//! still delivered to it. GTK (4.14 up to its current code) then keeps the
//! hidden tooltip as the widget the button is held on, by a bare pointer
//! that only unmapping it would clear. The press never reaches the file
//! under the tooltip, and once the tooltip is freed while the button is
//! down, as it is when the press turns into a drag, GTK reads freed memory
//! in `handle_pointing_event` and the app crashes. A few lines of plain GTK
//! do the same. So no tooltip here takes the pointer at all
//! ([`let_the_pointer_through_tooltips`]): what is under it gets the press,
//! as in Windows.
//!
//! The timer: GTK 4.14 keeps one tooltip per display and points it at the surface
//! the pointer last moved over or entered, a popover's included, starting
//! its 500 ms timer each time. It lets go of that surface only when its
//! widget is freed, or, for a window, when the window is destroyed. A
//! popover that GTK keeps alive after its window, unrealized, so stays the
//! tooltip's target, and the timer then asks for the pointer's position on
//! no surface at all: `Gdk-CRITICAL gdk_surface_get_device_position:
//! assertion 'GDK_IS_SURFACE (surface)' failed`, which ended the test
//! process (deb 61 and 62, in
//! `the_navigation_pane_hides_and_a_places_button_lists_its_places`).
//!
//! GTK kept the Places menu alive that way: closing a menu leaves the
//! window's keyboard focus on the menu's row, and once the menu's button
//! was hidden (turning the navigation pane back on hides the Places
//! button) the menu outlived its window. So as a popover closes:
//!
//! - a keyboard focus still inside it, once its own handlers have run,
//!   goes back to the nearest widget around it that takes it (a menu
//!   button's button, usually), or nowhere, and the popover is freed with
//!   its window (a submenu leaves the keyboard to its menu);
//! - GTK is asked to look again at where the pointer is
//!   ([`gtk::Widget::trigger_tooltip_query`]), which points its tooltip at
//!   the window under the pointer, if the pointer is over it.
//!
//! A popover that closes because its window is being hidden or destroyed
//! is left alone, as asking then would point the tooltip back at the
//! window GTK has just let go of.

use std::cell::Cell;

use gtk::prelude::*;
use gtk::{cairo, gio};

/// GTK's type for the window a tooltip is drawn in, which has no public
/// binding.
const TOOLTIP_WINDOW_TYPE: &str = "GtkTooltipWindow";

thread_local! {
    /// Whether the windows' tooltips are followed already.
    static FOLLOWS_WINDOWS: Cell<bool> = const { Cell::new(false) };
}

/// Lets the pointer through the tooltips of every window of the app, now
/// and later. Popovers have windows of their own, whose tooltips
/// [`release_tooltip_on_close`] covers.
pub(crate) fn let_the_pointer_through_tooltips() {
    if FOLLOWS_WINDOWS.replace(true) {
        return;
    }
    // GTK keeps this list for as long as it runs.
    let windows = gtk::Window::toplevels();
    follow_items::<gtk::Window>(&windows, let_the_pointer_through_tooltips_of);
}

/// Lets the pointer through each tooltip shown for a widget in `native`, a
/// window or a popover: GTK makes the tooltip's window a child of it while
/// the tooltip shows.
fn let_the_pointer_through_tooltips_of(native: &impl IsA<gtk::Widget>) {
    let children = native.as_ref().observe_children();
    follow_items::<gtk::Widget>(&children, |child| {
        if child.type_().name() != TOOLTIP_WINDOW_TYPE {
            return;
        }
        // Its surface exists while it is realized; one that is shown again
        // may have a new one.
        if child.is_realized() {
            take_no_pointer(child);
        }
        child.connect_realize(take_no_pointer);
    });
    // GTK only follows the children for as long as the list lives.
    native.as_ref().connect_destroy(move |_| {
        let _ = &children;
    });
}

/// Runs `on_item` for the items of `list`, now and as they are added.
fn follow_items<T: IsA<gtk::glib::Object>>(list: &impl IsA<gio::ListModel>, on_item: impl Fn(&T) + 'static) {
    let added = move |list: &gio::ListModel, position: u32, count: u32| {
        for item in (position..position + count).filter_map(|at| list.item(at)) {
            if let Some(item) = item.downcast_ref::<T>() {
                on_item(item);
            }
        }
    };
    let list = list.as_ref();
    added(list, 0, list.n_items());
    list.connect_items_changed(move |list, position, _, count| added(list, position, count));
}

/// Gives the surface of the tooltip window `tooltip` no part that takes
/// the pointer.
fn take_no_pointer(tooltip: &gtk::Widget) {
    let surface = tooltip
        .dynamic_cast_ref::<gtk::Native>()
        .and_then(NativeExt::surface);
    if let Some(surface) = surface {
        surface.set_input_region(Some(&cairo::Region::create()));
    }
}

/// Moves the keyboard out of `popover` and points GTK's tooltip back at
/// its window whenever `popover` closes while the window stays shown.
/// Runs after the popover's other "closed" handlers, which may send the
/// keyboard back to whatever opened the popover; a submenu, a popover
/// inside another, leaves the keyboard to the menu it belongs to.
/// The pointer also goes through the tooltips shown in it.
pub(crate) fn release_tooltip_on_close(popover: &impl IsA<gtk::Popover>) {
    let_the_pointer_through_tooltips_of(popover.as_ref());
    popover.as_ref().connect_local("closed", true, |values| {
        let popover = values.first()?.get::<gtk::Popover>().ok()?;
        let window = popover.root().and_downcast::<gtk::Window>()?;
        if !window.is_visible() {
            return None;
        }
        let nested = popover
            .parent()
            .is_some_and(|parent| parent.ancestor(gtk::Popover::static_type()).is_some());
        let focus_inside = GtkWindowExt::focus(&window).is_some_and(|focus| focus.is_ancestor(&popover));
        if focus_inside && !nested {
            let around = std::iter::successors(popover.parent(), WidgetExt::parent)
                .find(|widget| widget.is_drawable() && widget.grab_focus());
            if around.is_none() {
                GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
            }
        }
        window.trigger_tooltip_query();
        None
    });
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::test_support::harness::{put_away, wait_until};
    use crate::test_support::pointer::{screen_point, Button, Pointer};

    /// Whether a tooltip is shown over `window`.
    fn shows_a_tooltip(window: &gtk::Window) -> bool {
        std::iter::successors(window.first_child(), WidgetExt::next_sibling)
            .any(|child| child.type_().name() == TOOLTIP_WINDOW_TYPE && child.is_mapped())
    }

    /// A press that comes with the pointer's jump onto a tooltip goes to
    /// the row the tooltip covers, not to the tooltip: GTK would lose the
    /// press, and crash once the press becomes a drag.
    #[gtk::test]
    fn a_press_on_a_tooltip_reaches_the_row_under_it() {
        let_the_pointer_through_tooltips();
        let mut pointer = Pointer::connect();
        let pressed: Rc<RefCell<Vec<usize>>> = Rc::default();
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 0);
        for number in 0..8 {
            let row = gtk::Label::builder()
                .label(format!("Row {number}"))
                .tooltip_text("Type: Text Document\nSize: 10 bytes\nDate modified: today")
                .height_request(32)
                .build();
            let click = gtk::GestureClick::new();
            let pressed = Rc::clone(&pressed);
            click.connect_pressed(move |_, _, _, _| pressed.borrow_mut().push(number));
            row.add_controller(click);
            rows.append(&row);
        }
        let window = gtk::Window::builder()
            .child(&rows)
            .default_width(400)
            .default_height(300)
            .build();
        window.present();
        wait_until("the window", || window.is_mapped() && rows.height() > 0);

        let (x, y) = screen_point(&mut pointer, &rows, (60.0, 16.0), (100, 60));
        pointer.move_to(x - 4, y);
        pointer.move_to(x, y);
        wait_until("the first row's tooltip", || shows_a_tooltip(&window));
        // Below the pointer, where GTK puts the tooltip: over the third row.
        pointer.jump_and_press(Button::Primary, (x, y + 64));
        pointer.release(Button::Primary);

        wait_until("the press", || !pressed.borrow().is_empty());
        assert_eq!(*pressed.borrow(), [2]);
        put_away(&window);
    }
}
