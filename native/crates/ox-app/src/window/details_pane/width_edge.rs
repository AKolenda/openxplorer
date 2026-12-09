// SPDX-License-Identifier: AGPL-3.0-only
//! The details and Preview panes' left edge, which makes the pane wider
//! or narrower, as Windows 11 Explorer's panes are resized.
//!
//! Until the user moves it the pane is as wide as the window's size gives
//! it ([`super::super::breakpoints`]). Dragging the edge, or Left and
//! Right on it (10 pixels, 40 with Shift), gives the pane a width of its
//! own, at least [`LEAST_WIDTH`], and at most what leaves the files their
//! room beside the navigation pane, which every window then shows and the
//! settings keep as `detailsPaneWidth`; a narrower window shows less of
//! it. A double-click on the edge, or Home, returns the pane to the width
//! the window gives it, as does Settings' "Sidebar and column widths"
//! reset; End makes it as wide as the window allows.
//!
//! The edge is a [`ResizerControl`] laid over the pane's left side, so it
//! takes no room and the pane looks as before until the pointer is over
//! it: a separator named "Resize pane" with the width and its limits as
//! its value, a Tab stop of the pane, and the `ew-resize` pointer.

use std::time::Duration;

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use ox_core::settings::DETAILS_PANE_WIDTHS;

use super::DetailsPane;

/// The least width the edge gives the pane: the narrowest a narrow window
/// gives it.
pub(in crate::window) const LEAST_WIDTH: i32 = 180;

/// The most width the edge gives the pane, in the widest window.
pub(in crate::window) const MOST_WIDTH: i32 = 1600;

/// How far an arrow key moves the edge, and with Shift held, as the
/// sidebar resizer's keys do.
const KEY_STEP: i32 = 10;
const SHIFT_KEY_STEP: i32 = 40;

/// How long after the last key the width is saved, so holding a key
/// saves once.
const SAVE_DELAY: Duration = Duration::from_millis(300);

/// What a key asks of the edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyMove {
    /// The pane this wide, before the limits.
    To(i32),
    /// The pane as wide as the window gives it.
    Automatic,
}

/// What `key` asks of the edge when the pane is `width` pixels wide and
/// may be at most `widest`; `None` for a key it does not take. The edge
/// is on the pane's left, so Left widens the pane.
fn move_for_key(key: gdk::Key, shift: bool, width: i32, widest: i32) -> Option<KeyMove> {
    let step = if shift { SHIFT_KEY_STEP } else { KEY_STEP };
    match key {
        gdk::Key::Left | gdk::Key::KP_Left => Some(KeyMove::To(width + step)),
        gdk::Key::Right | gdk::Key::KP_Right => Some(KeyMove::To(width - step)),
        gdk::Key::Home | gdk::Key::KP_Home => Some(KeyMove::Automatic),
        gdk::Key::End | gdk::Key::KP_End => Some(KeyMove::To(widest)),
        _ => None,
    }
}

impl DetailsPane {
    /// Names the edge and has the pointer, the keys and screen readers
    /// move it.
    pub(super) fn install_width_edge(&self) {
        let handle = &*self.imp().width_handle;
        // Only the window's own pane shows it ([`Self::offer_width_edge`]);
        // Quick Preview's card has a pane of its own, which it sizes.
        handle.set_visible(false);
        handle.set_label(&ox_core::i18n::gettext("Resize pane"));
        handle.set_cursor_from_name(Some("ew-resize"));
        handle.connect_value_requested(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |width| {
                #[expect(clippy::cast_possible_truncation, reason = "pane widths are small")]
                pane.choose_width(width.round() as i32);
                pane.save_width();
            }
        ));
        let drag = self.follow_drags_of_the_edge();
        let reset = gtk::GestureClick::new();
        reset.connect_pressed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |gesture, presses, _, _| {
                if presses == 2 {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    // The second press begins a drag too: a few pixels'
                    // shake must not give the pane a width again.
                    let imp = pane.imp();
                    imp.resetting_width.set(true);
                    imp.width_drag.set(None);
                    imp.width_handle.remove_css_class("dragging");
                    pane.reset_width();
                }
            }
        ));
        handle.add_controller(reset.clone());
        // With the drag, which claims the press, so the double-click is
        // still seen.
        reset.group_with(&drag);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
                if pane.move_edge_by_key(key, shift) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
        ));
        handle.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_| {
                pane.imp().width_handle.add_css_class("keyboard-focus");
                pane.announce_width();
            }
        ));
        focus.connect_leave(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_| pane.imp().width_handle.remove_css_class("keyboard-focus")
        ));
        handle.add_controller(focus);
        // A wider or narrower pane (the edge moved, the window resized)
        // gives a picture of the content more or less room.
        self.imp()
            .scroller
            .hadjustment()
            .connect_page_size_notify(glib::clone!(
                #[weak(rename_to = pane)]
                self,
                move |_| pane.fit_preview_later()
            ));
    }

    /// Shows the edge, on the window's own details and Preview pane.
    pub(in crate::window) fn offer_width_edge(&self) {
        self.imp().width_handle.set_visible(true);
    }

    /// Follows a drag of the edge: the pane's left edge follows the
    /// pointer, and the width it is let go at is saved.
    fn follow_drags_of_the_edge(&self) -> gtk::GestureDrag {
        let handle = &*self.imp().width_handle;
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |gesture, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let imp = pane.imp();
                if imp.resetting_width.get() {
                    return;
                }
                // Where the drag started in the window, which does not
                // move as the edge does.
                let Some(start) = pane.window_x(x, y) else {
                    return;
                };
                imp.width_drag.set(Some((start, pane.shown_width())));
                imp.width_handle.add_css_class("dragging");
            }
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |gesture, dx, dy| {
                let imp = pane.imp();
                let Some((start, width)) = imp.width_drag.get() else {
                    return;
                };
                let Some((x, y)) = gesture.start_point() else {
                    return;
                };
                // The handle has moved with the pane's edge since the drag
                // began: the pointer is read in the window instead.
                let Some(now) = pane.window_x(x + dx, y + dy) else {
                    return;
                };
                #[expect(clippy::cast_possible_truncation, reason = "window widths are small")]
                let moved = (start - now).round() as i32;
                if moved != 0 || imp.chosen_width.get().is_some() {
                    pane.choose_width(width + moved);
                }
            }
        ));
        for ended in ["drag-end", "cancel"] {
            drag.connect_local(
                ended,
                false,
                glib::clone!(
                    #[weak(rename_to = pane)]
                    self,
                    #[upgrade_or]
                    None,
                    move |_| {
                        let imp = pane.imp();
                        imp.resetting_width.set(false);
                        imp.width_handle.remove_css_class("dragging");
                        // A click that moved nothing keeps the width the
                        // window gives the pane, and saves nothing.
                        if imp.width_drag.take().is_some() {
                            if imp.chosen_width.get() != imp.saved_width.get() {
                                pane.save_width();
                            }
                            // A picture of the content, or the Preview
                            // pane's page, was not read again while the
                            // edge moved.
                            pane.read_picture_again();
                            pane.read_page_again_if_wider();
                        }
                        None
                    }
                ),
            );
        }
        handle.add_controller(drag.clone());
        drag
    }

    /// Where across the window the point `x`, `y` of the edge is.
    #[expect(clippy::cast_possible_truncation, reason = "points in a window are small")]
    fn window_x(&self, x: f64, y: f64) -> Option<f64> {
        let root = self.root()?;
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        let point = self.imp().width_handle.compute_point(&root, &point)?;
        Some(f64::from(point.x()))
    }

    /// Moves the edge for `key` and saves the width shortly after; false
    /// for a key the edge does not take, which goes on to the window.
    fn move_edge_by_key(&self, key: gdk::Key, shift: bool) -> bool {
        let Some(wanted) = move_for_key(key, shift, self.shown_width(), self.widest()) else {
            return false;
        };
        match wanted {
            KeyMove::To(width) => {
                self.choose_width(width);
                self.save_width_soon();
            }
            KeyMove::Automatic => self.reset_width(),
        }
        true
    }

    /// Gives the pane `width` pixels, within its limits, in this window
    /// for now; [`Self::save_width`] keeps it.
    fn choose_width(&self, width: i32) {
        let width = width.clamp(LEAST_WIDTH, self.widest());
        if self.imp().chosen_width.replace(Some(width)) != Some(width) {
            self.fit_width();
        }
    }

    /// Returns the pane to the width the window gives it, and saves that.
    fn reset_width(&self) {
        let imp = self.imp();
        if let Some(pending) = imp.width_save.take() {
            pending.remove();
        }
        let had_one = imp.chosen_width.replace(None).is_some();
        self.fit_width();
        if had_one || imp.saved_width.get().is_some() {
            self.send_width(None);
        }
    }

    /// Saves the width the user gave the pane.
    fn save_width(&self) {
        let imp = self.imp();
        if let Some(pending) = imp.width_save.take() {
            pending.remove();
        }
        self.send_width(imp.chosen_width.get());
        self.read_picture_again();
        self.read_page_again_if_wider();
    }

    /// Saves the pane's width once the keys have rested.
    fn save_width_soon(&self) {
        let imp = self.imp();
        if let Some(pending) = imp.width_save.take() {
            pending.remove();
        }
        let pane = self.downgrade();
        let source = glib::timeout_add_local_once(SAVE_DELAY, move || {
            if let Some(pane) = pane.upgrade() {
                pane.imp().width_save.replace(None);
                pane.save_width();
            }
        });
        imp.width_save.replace(Some(source));
    }

    /// Has the window save `width` for every window.
    fn send_width(&self, width: Option<i32>) {
        let Some(window) = self.window() else {
            return;
        };
        let imp = self.imp();
        imp.sent_width.set(width);
        imp.awaits_width.set(true);
        window.details_pane_width_changed(width);
    }

    /// The width this pane sent could not be saved: no answer will come,
    /// so the settings' next widths are taken again. The pane keeps the
    /// width it shows, as the window keeps a change it could not save.
    pub(in crate::window) fn width_not_saved(&self) {
        self.imp().awaits_width.set(false);
    }

    /// Takes the pane width the settings keep (none, for the width the
    /// window gives it), unless the user is moving the edge here or this
    /// pane's own change is still on its way to the settings.
    pub(in crate::window) fn follow_saved_width(&self, saved: Option<u32>) {
        let imp = self.imp();
        let saved = saved.and_then(|width| i32::try_from(width).ok());
        imp.saved_width.set(saved);
        // The settings answer with each change saved; one this pane made
        // and has since changed again is not put back.
        if imp.awaits_width.get() && imp.sent_width.get() == saved {
            imp.awaits_width.set(false);
        }
        if imp.awaits_width.get() || imp.width_drag.get().is_some() || imp.width_save.borrow().is_some() {
            return;
        }
        if imp.chosen_width.replace(saved) != saved {
            self.fit_width();
            self.read_picture_again();
            self.read_page_again_if_wider();
        }
    }

    /// Returns the pane to the width the window gives it, without saving:
    /// the window that reset the layout saves it once.
    pub(in crate::window) fn forget_width(&self) {
        let imp = self.imp();
        if let Some(pending) = imp.width_save.take() {
            pending.remove();
        }
        imp.awaits_width.set(false);
        imp.saved_width.set(None);
        if imp.chosen_width.replace(None).is_some() {
            self.fit_width();
        }
    }

    /// The width the user gave the pane, in this window; `None` while it
    /// is as wide as the window gives it.
    pub(in crate::window) fn chosen_width(&self) -> Option<i32> {
        self.imp().chosen_width.get()
    }

    /// The window the pane is in.
    fn window(&self) -> Option<super::super::BrowserWindow> {
        self.root().and_downcast::<super::super::BrowserWindow>()
    }

    /// The widest the pane may be in its window now.
    fn widest(&self) -> i32 {
        self.window()
            .map_or(MOST_WIDTH, |window| window.widest_details_pane())
    }

    /// How wide the pane is drawn now, whether the user chose it or the
    /// window did.
    fn shown_width(&self) -> i32 {
        match self.target_width() {
            asked if asked > 0 => asked,
            _ => self.width().max(LEAST_WIDTH),
        }
    }

    /// Has the window give the pane its width now: the chosen one within
    /// the room there is, or its own.
    fn fit_width(&self) {
        if let Some(window) = self.window() {
            window.fit_details_pane_width_now();
        }
        self.announce_width();
    }

    /// Tells screen readers the pane's width and its limits.
    pub(super) fn announce_width(&self) {
        let widest = self.widest().max(LEAST_WIDTH);
        let shown = self.shown_width().clamp(LEAST_WIDTH, widest);
        self.imp().width_handle.set_values(LEAST_WIDTH, widest, shown);
    }

    /// Stops the wait of the edge, as the pane goes.
    pub(super) fn stop_width_edge(&self) {
        if let Some(source) = self.imp().width_save.take() {
            source.remove();
        }
    }
}

/// The widths the settings keep and the edge allows are the same.
const _: () = assert!(
    *DETAILS_PANE_WIDTHS.start() == LEAST_WIDTH.unsigned_abs()
        && *DETAILS_PANE_WIDTHS.end() == MOST_WIDTH.unsigned_abs()
);

#[cfg(test)]
impl DetailsPane {
    /// The pane's left edge, for tests.
    pub(in crate::window) fn width_edge(&self) -> crate::resizer_control::ResizerControl {
        self.imp().width_handle.get()
    }

    /// Presses `key` on the edge, with Shift held when `shift`, for
    /// tests; false for a key it does not take.
    pub(in crate::window) fn press_on_width_edge(&self, key: gdk::Key, shift: bool) -> bool {
        self.move_edge_by_key(key, shift)
    }

    /// Double-clicks the edge, as its click gesture sees a second press,
    /// for tests.
    pub(in crate::window) fn double_click_width_edge(&self) {
        let click = self
            .imp()
            .width_handle
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(Result::ok)
            .find_map(|controller| controller.downcast::<gtk::GestureClick>().ok())
            .expect("the edge takes clicks");
        click.emit_by_name::<()>("pressed", &[&2i32, &0f64, &0f64]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: PROP-041
    #[test]
    fn the_keys_move_the_edge_10_pixels_40_with_shift() {
        let widest = 900;
        assert_eq!(
            move_for_key(gdk::Key::Left, false, 262, widest),
            Some(KeyMove::To(272))
        );
        assert_eq!(
            move_for_key(gdk::Key::Right, false, 262, widest),
            Some(KeyMove::To(252))
        );
        assert_eq!(
            move_for_key(gdk::Key::Left, true, 262, widest),
            Some(KeyMove::To(302))
        );
        assert_eq!(
            move_for_key(gdk::Key::Right, true, 262, widest),
            Some(KeyMove::To(222))
        );
        assert_eq!(
            move_for_key(gdk::Key::Home, false, 400, widest),
            Some(KeyMove::Automatic)
        );
        assert_eq!(
            move_for_key(gdk::Key::End, false, 400, widest),
            Some(KeyMove::To(900))
        );
        assert_eq!(move_for_key(gdk::Key::Up, false, 262, widest), None);
        assert_eq!(move_for_key(gdk::Key::a, false, 262, widest), None);
    }
}
