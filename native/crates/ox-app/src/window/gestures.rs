// SPDX-License-Identifier: AGPL-3.0-only
//! Mouse gestures: middle-click to open in a tab or close a tab, and the
//! mouse's Back and Forward buttons.
//!
//! Ports `bindMiddleClick` and `bindMiddleOpen` in `v2.0.0:desktop/ui/app.js` and
//! the mouse-button history keys in `v2.0.0:desktop/winspace.py`. A middle-click
//! acts on release, only when the press started on the same widget (GTK
//! cancels the gesture when the pointer drags away), never changes the
//! selection and never launches a file. It opens a folder in a background
//! tab; with Shift held, the new tab comes to the front.

use std::cell::Cell;
use std::rc::Rc;

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use super::session::Direction;
use super::window_action::WindowAction;

/// The mouse's Back side button (X11 button 8).
const BACK_BUTTON: u32 = 8;
/// The mouse's Forward side button (X11 button 9).
const FORWARD_BUTTON: u32 = 9;
/// What `GtkGestureSingle` takes as "listen to every button".
pub(super) const EVERY_BUTTON: u32 = 0;

/// The smallest distance a wheel notch scrolls the tabs.
const MIN_WHEEL_STEP: f64 = 40.0;

/// The way through history a mouse button goes, if it is a side button.
pub(super) fn history_direction(button: u32) -> Option<Direction> {
    match button {
        BACK_BUTTON => Some(Direction::Backward),
        FORWARD_BUTTON => Some(Direction::Forward),
        _ => None,
    }
}

/// The modifiers held during `controller`'s current event. GTK has no
/// public way to synthesise pointer events, so tests hold modifiers with
/// [`hold_modifiers_for_tests`] instead.
pub(super) fn held_modifiers(controller: &impl IsA<gtk::EventController>) -> gdk::ModifierType {
    #[cfg(test)]
    if let Some(held) = TEST_MODIFIERS.with(Cell::get) {
        return held;
    }
    controller.current_event_state()
}

#[cfg(test)]
thread_local! {
    /// The modifiers a test holds for the gestures, if any.
    static TEST_MODIFIERS: Cell<Option<gdk::ModifierType>> = const { Cell::new(None) };
}

/// Has the gestures see `held` as the modifiers held, until `None`.
#[cfg(test)]
pub(super) fn hold_modifiers_for_tests(held: Option<gdk::ModifierType>) {
    TEST_MODIFIERS.with(|modifiers| modifiers.set(held));
}

/// The action that opens a folder from a middle-click, and whether the tab
/// comes to the front: only with Shift.
pub(super) fn open_action(modifiers: gdk::ModifierType) -> WindowAction {
    if modifiers.contains(gdk::ModifierType::SHIFT_MASK) {
        WindowAction::OpenTab
    } else {
        WindowAction::OpenTabBackground
    }
}

/// A middle-button gesture that claims its press, so neither primary-paste
/// nor the title bar's middle-click action sees it, and calls `on_click`
/// with the gesture and the release position. The modifiers held are
/// `gesture.current_event_state()`. Only a release that follows its press
/// counts: one after the gesture stopped (the pointer moved away) or was
/// cancelled, or with no press, does nothing, and a press acts once.
pub(super) fn middle_click(on_click: impl Fn(&gtk::GestureClick, f64, f64) + 'static) -> gtk::GestureClick {
    let gesture = gtk::GestureClick::new();
    gesture.set_button(gdk::BUTTON_MIDDLE);
    let pressed = Rc::new(Cell::new(false));
    gesture.connect_pressed(glib::clone!(
        #[strong]
        pressed,
        move |gesture, _, _, _| {
            gesture.set_state(gtk::EventSequenceState::Claimed);
            pressed.set(true);
        }
    ));
    gesture.connect_stopped(glib::clone!(
        #[strong]
        pressed,
        move |_| pressed.set(false)
    ));
    gesture.connect_cancel(glib::clone!(
        #[strong]
        pressed,
        move |_, _| pressed.set(false)
    ));
    gesture.connect_released(move |gesture, _, x, y| {
        if pressed.replace(false) {
            on_click(gesture, x, y);
        }
    });
    gesture
}

/// Opens `uri` in a new tab when `widget` is middle-clicked.
pub(super) fn open_folder_on_middle_click(widget: &impl IsA<gtk::Widget>, uri: &str) {
    let uri = uri.to_owned();
    let gesture = middle_click(move |gesture, _, _| {
        let Some(widget) = gesture.widget() else {
            return;
        };
        let action = open_action(gesture.current_event_state());
        action.activate_from(&widget, Some(&uri.to_variant()));
    });
    widget.add_controller(gesture);
}

/// The regular mouse button modifier masks (buttons 1 through 5).
const HELD_REGULAR_BUTTONS: gdk::ModifierType = gdk::ModifierType::BUTTON1_MASK
    .union(gdk::ModifierType::BUTTON2_MASK)
    .union(gdk::ModifierType::BUTTON3_MASK)
    .union(gdk::ModifierType::BUTTON4_MASK)
    .union(gdk::ModifierType::BUTTON5_MASK);

/// Calls `step_history` with the button's direction when a mouse side
/// button is clicked anywhere in `window` while `can_step` allows
/// navigation. Other buttons pass through untouched.
///
/// Uses [`gtk::EventControllerLegacy`] rather than [`gtk::GestureClick`]
/// and releases GTK's implicit grab on button release:
/// - In GTK 4, buttons above 5 (X11 buttons 8 and 9) have no modifier mask
///   bit in `GdkModifierType`, so GTK's implicit pointer grab started on
///   `ButtonPress` is not cleared on `ButtonRelease`; pointer crossing and
///   `:hover` (`PRELIGHT`) then stop working across the window until the
///   next click. When no regular button (1–5) is held, toggling sensitivity
///   off and back on inside `freeze_notify` (before any frame paints) drops
///   that stuck grab without triggering `notify::focus-widget` with `None`
///   or closing focus-sensitive overlays such as the command palette.
/// - [`gtk::GestureClick`] also cancels side-button presses on any motion
///   event while held for the same reason, so listening to `ButtonPress`
///   and `ButtonRelease` directly ensures a slight mouse movement during
///   the click still navigates.
pub(super) fn connect_history_buttons(
    window: &impl IsA<gtk::Widget>,
    can_step: impl Fn() -> bool + 'static,
    step_history: impl Fn(Direction) + 'static,
) {
    let controller = gtk::EventControllerLegacy::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let pressed: Rc<Cell<Option<Direction>>> = Rc::new(Cell::new(None));
    controller.connect_event(move |controller, event| {
        let Some(button) = event.downcast_ref::<gdk::ButtonEvent>() else {
            return glib::Propagation::Proceed;
        };
        let Some(direction) = history_direction(button.button()) else {
            return glib::Propagation::Proceed;
        };
        match event.event_type() {
            gdk::EventType::ButtonPress => {
                pressed.set(can_step().then_some(direction));
                glib::Propagation::Stop
            }
            gdk::EventType::ButtonRelease => {
                if !event.modifier_state().intersects(HELD_REGULAR_BUTTONS) {
                    if let Some(window) = controller.widget().and_downcast::<gtk::Window>() {
                        clear_stuck_side_button_grab(&window);
                    }
                }
                if pressed.take() == Some(direction) {
                    step_history(direction);
                }
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    window.add_controller(controller);
}

/// Drops the implicit pointer grab GTK 4 leaves behind after a mouse side
/// button (button 8 or 9) is released, preserving keyboard focus without
/// emitting a transient focus-loss notification.
fn clear_stuck_side_button_grab(window: &gtk::Window) {
    if !window.is_sensitive() {
        return;
    }
    let focus = GtkWindowExt::focus(window);
    let _freeze = window.freeze_notify();
    window.set_sensitive(false);
    window.set_sensitive(true);
    if let Some(focus) = focus {
        if focus.is_sensitive() && focus.is_mapped() {
            focus.grab_focus();
        }
    }
}

/// Scrolls `scroller` sideways with a plain mouse wheel, as the
/// breadcrumbs do in app.js; GTK scrolls sideways only with Shift.
pub(super) fn scroll_sideways_with_wheel(scroller: &gtk::ScrolledWindow) {
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.connect_scroll(glib::clone!(
        #[weak]
        scroller,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, _, delta_y| {
            let adjustment = scroller.hadjustment();
            if adjustment.upper() <= adjustment.page_size() {
                return glib::Propagation::Proceed;
            }
            let step = adjustment.step_increment().max(MIN_WHEEL_STEP);
            adjustment.set_value(adjustment.value() + delta_y * step);
            glib::Propagation::Stop
        }
    ));
    scroller.add_controller(wheel);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_buttons_step_through_history() {
        assert_eq!(history_direction(BACK_BUTTON), Some(Direction::Backward));
        assert_eq!(history_direction(FORWARD_BUTTON), Some(Direction::Forward));
        assert_eq!(history_direction(gdk::BUTTON_PRIMARY), None);
        assert_eq!(history_direction(gdk::BUTTON_SECONDARY), None);
    }

    #[test]
    fn shift_brings_a_middle_clicked_tab_to_the_front() {
        assert_eq!(
            open_action(gdk::ModifierType::empty()),
            WindowAction::OpenTabBackground
        );
        assert_eq!(open_action(gdk::ModifierType::SHIFT_MASK), WindowAction::OpenTab);
    }
}
