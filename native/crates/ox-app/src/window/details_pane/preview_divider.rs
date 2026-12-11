// SPDX-License-Identifier: AGPL-3.0-only
//! The divider under the details pane's preview, which makes the preview
//! taller or shorter.
//!
//! Until the user moves it the preview is as tall as its content needs,
//! as in Windows' pane ([`super::media`]). Dragging the divider, or Up and
//! Down on it (10 pixels, 40 with Shift), gives the preview a height of
//! its own, at least [`LEAST_HEIGHT`], and at most what leaves the name
//! and Details under it [`DETAILS_ROOM`] of the pane, which every window
//! then shows and the settings keep as `detailsPreviewHeight`. A picture
//! keeps its shape inside that height. A double-click on the divider, or
//! Home, returns the preview to the height its content needs, as does
//! Settings' "Sidebar and column widths" reset; End makes it as tall as
//! the pane allows. Windows' pane has no divider; the owner keeps it in
//! Pure Windows mode as a plain gain (`ui-spec.md` §1.2, rule 2).
//!
//! The divider is a [`ResizerControl`] laid over the preview's bottom
//! edge, so it takes no room and the pane looks as before until the
//! pointer is over it: a separator named "Resize preview" with the height
//! and its limits as its value, a Tab stop of the pane, and the
//! `ns-resize` pointer. Only the Details pane shows it; the Preview pane
//! keeps the height its content needs.

use std::time::Duration;

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use ox_core::settings::DETAILS_PREVIEW_HEIGHTS;

use super::media::{PREVIEW_HEIGHT, PREVIEW_WIDTH};
use super::{DetailsPane, PaneMode};

/// The least height the divider gives the preview: the large icon's.
pub(super) const LEAST_HEIGHT: i32 = 96;

/// The most height the divider gives the preview, in the tallest pane.
const MOST_HEIGHT: i32 = 640;

/// The room the name and Details under the preview keep of the pane's
/// height, whatever height the preview was given.
const DETAILS_ROOM: i32 = 180;

/// Windows' bands above and below a picture of the content, which the
/// stylesheet draws as the preview's padding until the user chooses a
/// height (`.detail-preview.has-picture` in `details-pane.css`).
pub(super) const PICTURE_BAND_ABOVE: i32 = 17;
pub(super) const PICTURE_BAND_BELOW: i32 = 16;

/// The room above and below a video's player: a 180 pixel player sits in
/// the 220 pixel box until the user chooses a height.
const VIDEO_BAND: i32 = 20;

/// How far an arrow key moves the divider, and with Shift held, as the
/// column resizers' keys do.
const KEY_STEP: i32 = 10;
const SHIFT_KEY_STEP: i32 = 40;

/// How long after the last key the height is saved, so holding a key
/// saves once.
const SAVE_DELAY: Duration = Duration::from_millis(300);

/// What a key asks of the divider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyMove {
    /// The preview this tall, before the limits.
    To(i32),
    /// The preview as tall as its content needs.
    Automatic,
}

/// What `key` asks of the divider when the preview is `height` pixels
/// tall and may be at most `tallest`; `None` for a key it does not take.
fn move_for_key(key: gdk::Key, shift: bool, height: i32, tallest: i32) -> Option<KeyMove> {
    let step = if shift { SHIFT_KEY_STEP } else { KEY_STEP };
    match key {
        gdk::Key::Up | gdk::Key::KP_Up => Some(KeyMove::To(height - step)),
        gdk::Key::Down | gdk::Key::KP_Down => Some(KeyMove::To(height + step)),
        gdk::Key::Home | gdk::Key::KP_Home => Some(KeyMove::Automatic),
        gdk::Key::End | gdk::Key::KP_End => Some(KeyMove::To(tallest)),
        _ => None,
    }
}

/// The most height a picture takes in a preview as tall as its content
/// needs, `width` pixels wide: [`PREVIEW_HEIGHT`] at the usual pane's
/// width, as much taller as it is wider, but no taller than `tallest`.
fn automatic_picture_room(width: i32, tallest: i32) -> i32 {
    let scaled = i64::from(PREVIEW_HEIGHT) * i64::from(width) / i64::from(PREVIEW_WIDTH);
    let scaled = i32::try_from(scaled).unwrap_or(i32::MAX);
    scaled.min(tallest).max(PREVIEW_HEIGHT)
}

/// The tallest preview a pane `pane_height` pixels tall allows: what
/// leaves the name and Details [`DETAILS_ROOM`], within the heights the
/// settings keep; before the pane's first layout, the most they keep.
fn tallest_in(pane_height: i32) -> i32 {
    if pane_height <= 0 {
        return MOST_HEIGHT;
    }
    (pane_height - DETAILS_ROOM).clamp(LEAST_HEIGHT, MOST_HEIGHT)
}

impl DetailsPane {
    /// Names the divider and has the pointer, the keys and screen readers
    /// move it.
    pub(super) fn install_preview_divider(&self) {
        let handle = &*self.imp().preview_handle;
        handle.set_label(&ox_core::i18n::gettext("Resize preview"));
        // The divider runs across the pane and moves up and down.
        handle.set_horizontal();
        handle.set_cursor_from_name(Some("ns-resize"));
        handle.connect_value_requested(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |height| {
                #[expect(clippy::cast_possible_truncation, reason = "preview heights are small")]
                pane.choose_preview_height(height.round() as i32);
                pane.save_preview_height();
            }
        ));
        let drag = self.follow_drags_of_the_divider();
        let reset = gtk::GestureClick::new();
        reset.connect_pressed(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |gesture, presses, _, _| {
                if presses == 2 {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    // The second press begins a drag too, before or after
                    // this: a few pixels' shake must not give the preview
                    // a height again.
                    let imp = pane.imp();
                    imp.resetting_preview.set(true);
                    imp.divider_drag.set(None);
                    imp.preview_handle.remove_css_class("dragging");
                    pane.reset_preview_height();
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
                if pane.move_divider_by_key(key, shift) {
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
                pane.imp().preview_handle.add_css_class("keyboard-focus");
                pane.announce_preview_height();
            }
        ));
        focus.connect_leave(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |_| pane.imp().preview_handle.remove_css_class("keyboard-focus")
        ));
        handle.add_controller(focus);
        // A taller or shorter pane (the window resized) changes how tall
        // the preview may be.
        self.imp()
            .scroller
            .vadjustment()
            .connect_page_size_notify(glib::clone!(
                #[weak(rename_to = pane)]
                self,
                move |_| pane.fit_preview_later()
            ));
    }

    /// Follows a drag of the divider: the preview's bottom edge follows
    /// the pointer, and the height it is let go at is saved.
    fn follow_drags_of_the_divider(&self) -> gtk::GestureDrag {
        let handle = &*self.imp().preview_handle;
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |gesture, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                let imp = pane.imp();
                if imp.resetting_preview.get() {
                    return;
                }
                // Where the drag started in the pane, which does not move
                // as the divider does.
                let start = pane.pane_y(x, y).unwrap_or_default();
                imp.divider_drag.set(Some((start, pane.shown_preview_height())));
                imp.preview_handle.add_css_class("dragging");
            }
        ));
        drag.connect_drag_update(glib::clone!(
            #[weak(rename_to = pane)]
            self,
            move |gesture, dx, dy| {
                let imp = pane.imp();
                let Some((start, height)) = imp.divider_drag.get() else {
                    return;
                };
                let Some((x, y)) = gesture.start_point() else {
                    return;
                };
                // The handle has moved with the preview's edge since the
                // drag began: the pointer is read in the pane instead.
                let Some(now) = pane.pane_y(x + dx, y + dy) else {
                    return;
                };
                #[expect(clippy::cast_possible_truncation, reason = "pane heights are small")]
                let moved = (now - start).round() as i32;
                if moved != 0 || imp.chosen_preview_height.get().is_some() {
                    pane.choose_preview_height(height + moved);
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
                        imp.resetting_preview.set(false);
                        imp.preview_handle.remove_css_class("dragging");
                        // A click that moved nothing keeps the height the
                        // content needs, and saves nothing.
                        if imp.divider_drag.take().is_some()
                            && imp.chosen_preview_height.get() != pane.saved_preview_height()
                        {
                            pane.save_preview_height();
                        }
                        None
                    }
                ),
            );
        }
        handle.add_controller(drag.clone());
        drag
    }

    /// The height in the pane of the point `x`, `y` of the divider.
    #[expect(clippy::cast_possible_truncation, reason = "points in a pane are small")]
    fn pane_y(&self, x: f64, y: f64) -> Option<f64> {
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        let point = self.imp().preview_handle.compute_point(self, &point)?;
        Some(f64::from(point.y()))
    }

    /// Moves the divider for `key` and saves the height shortly after;
    /// false for a key the divider does not take, which goes on to the
    /// window (a letter selects in the folder, as on the pane's buttons).
    fn move_divider_by_key(&self, key: gdk::Key, shift: bool) -> bool {
        let Some(wanted) = move_for_key(key, shift, self.shown_preview_height(), self.tallest_preview())
        else {
            return false;
        };
        match wanted {
            KeyMove::To(height) => {
                self.choose_preview_height(height);
                self.save_preview_height_soon();
            }
            KeyMove::Automatic => self.reset_preview_height(),
        }
        true
    }

    /// Gives the preview `height` pixels, within its limits, in this pane
    /// for now; [`Self::save_preview_height`] keeps it.
    fn choose_preview_height(&self, height: i32) {
        let height = height.clamp(LEAST_HEIGHT, self.tallest_preview());
        if self.imp().chosen_preview_height.replace(Some(height)) != Some(height) {
            self.fit_preview();
        }
    }

    /// Returns the preview to the height its content needs, and saves
    /// that.
    fn reset_preview_height(&self) {
        let imp = self.imp();
        if let Some(pending) = imp.preview_height_save.take() {
            pending.remove();
        }
        let had_one = imp.chosen_preview_height.replace(None).is_some();
        self.fit_preview();
        if had_one || self.saved_preview_height().is_some() {
            self.send_preview_height(None);
        }
        self.read_picture_again();
    }

    /// Saves the height the user gave the preview, and reads its picture
    /// again at that height.
    fn save_preview_height(&self) {
        let imp = self.imp();
        if let Some(pending) = imp.preview_height_save.take() {
            pending.remove();
        }
        self.send_preview_height(imp.chosen_preview_height.get());
        self.read_picture_again();
    }

    /// Saves the preview's height once the keys have rested.
    fn save_preview_height_soon(&self) {
        let imp = self.imp();
        if let Some(pending) = imp.preview_height_save.take() {
            pending.remove();
        }
        let pane = self.downgrade();
        let source = glib::timeout_add_local_once(SAVE_DELAY, move || {
            if let Some(pane) = pane.upgrade() {
                pane.imp().preview_height_save.replace(None);
                pane.save_preview_height();
            }
        });
        imp.preview_height_save.replace(Some(source));
    }

    /// Has the window save `height` for every window.
    fn send_preview_height(&self, height: Option<i32>) {
        let Some(window) = self.root().and_downcast::<super::super::BrowserWindow>() else {
            return;
        };
        let imp = self.imp();
        imp.sent_preview_height.set(height);
        imp.awaits_preview_height.set(true);
        window.preview_height_changed(height);
    }

    /// The height this pane sent could not be saved: no answer will come,
    /// so the settings' next heights are taken again. The pane keeps the
    /// height it shows, as the window keeps a change it could not save.
    pub(in crate::window) fn preview_height_not_saved(&self) {
        self.imp().awaits_preview_height.set(false);
    }

    /// The height the settings keep, as this pane last saw them.
    fn saved_preview_height(&self) -> Option<i32> {
        self.imp().saved_preview_height.get()
    }

    /// Takes the preview height the settings keep (none, for the height
    /// the content needs), unless the user is moving the divider here or
    /// this pane's own change is still on its way to the settings.
    pub(in crate::window) fn follow_preview_height(&self, saved: Option<u32>) {
        let imp = self.imp();
        let saved = saved.and_then(|height| i32::try_from(height).ok());
        imp.saved_preview_height.set(saved);
        // The settings answer with each change saved; one this pane made
        // and has since changed again is not put back.
        if imp.awaits_preview_height.get() && imp.sent_preview_height.get() == saved {
            imp.awaits_preview_height.set(false);
        }
        if imp.awaits_preview_height.get()
            || imp.divider_drag.get().is_some()
            || imp.preview_height_save.borrow().is_some()
        {
            return;
        }
        if imp.chosen_preview_height.replace(saved) != saved {
            self.fit_preview();
            self.read_picture_again();
        }
    }

    /// The preview's height now: the one the user gave it, within what
    /// the pane allows, in the Details pane; `None` while it is as tall as
    /// its content needs.
    pub(in crate::window) fn preview_height(&self) -> Option<i32> {
        let imp = self.imp();
        let chosen = imp.chosen_preview_height.get()?;
        (imp.mode.get() == PaneMode::Details).then(|| chosen.clamp(LEAST_HEIGHT, self.tallest_preview()))
    }

    /// The tallest the preview may be in the pane as tall as it is now.
    fn tallest_preview(&self) -> i32 {
        tallest_in(self.height())
    }

    /// How tall the preview is drawn now, whether the user chose it or
    /// its content did.
    fn shown_preview_height(&self) -> i32 {
        match self.preview_height() {
            Some(height) => height,
            None => self.imp().preview_room.height().max(LEAST_HEIGHT),
        }
    }

    /// The most height a picture of the content takes: while the preview
    /// is as tall as its content needs, 180 pixels in a pane of the usual
    /// width and as much taller as a wider pane is wider, within what
    /// leaves the Details their room; else what the chosen height leaves
    /// inside Windows' bands.
    pub(super) fn picture_room(&self) -> i32 {
        let bands = PICTURE_BAND_ABOVE + PICTURE_BAND_BELOW;
        match self.preview_height() {
            Some(height) => (height - bands).max(1),
            None => automatic_picture_room(self.picture_width(), self.tallest_preview() - bands),
        }
    }

    /// The height of a video's player: 180 pixels while the preview is as
    /// tall as its content needs, else the chosen height less a band
    /// above and below.
    pub(super) fn video_height(&self) -> i32 {
        self.preview_height()
            .map_or(PREVIEW_HEIGHT, |height| (height - 2 * VIDEO_BAND).max(1))
    }

    /// Sizes the preview for its height now: the chosen height, or the
    /// stylesheet's and its content's as before.
    pub(super) fn fit_preview(&self) {
        let imp = self.imp();
        let height = self.preview_height();
        let area = &*imp.preview_area;
        crate::window::widget_tree::toggle_class(area, "chosen-height", height.is_some());
        let wanted = height.unwrap_or(-1);
        if area.height_request() != wanted {
            area.set_size_request(-1, wanted);
        }
        if let Some(shown) = area.center_widget() {
            if let Some(picture) = shown.downcast_ref::<gtk::Picture>() {
                self.fit_picture(picture);
            } else if shown.is::<gtk::Video>() && shown.height_request() != self.video_height() {
                shown.set_size_request(-1, self.video_height());
            }
        }
        self.announce_preview_height();
    }

    /// Fits the preview to the pane once the window has been laid out,
    /// after its height changed.
    pub(super) fn fit_preview_later(&self) {
        let imp = self.imp();
        if imp.preview_fit.borrow().is_some() {
            return;
        }
        let pane = self.downgrade();
        let source = glib::idle_add_local_once(move || {
            if let Some(pane) = pane.upgrade() {
                pane.imp().preview_fit.replace(None);
                pane.fit_preview();
                // A taller pane may leave the picture more room.
                pane.read_picture_again();
            }
        });
        imp.preview_fit.replace(Some(source));
    }

    /// Tells screen readers the preview's height and its limits.
    fn announce_preview_height(&self) {
        let tallest = self.tallest_preview();
        let shown = self.shown_preview_height().clamp(LEAST_HEIGHT, tallest);
        self.imp().preview_handle.set_values(LEAST_HEIGHT, tallest, shown);
    }

    /// Stops the waits of the divider, as the pane goes.
    pub(super) fn stop_divider(&self) {
        let imp = self.imp();
        for source in [imp.preview_height_save.take(), imp.preview_fit.take()]
            .into_iter()
            .flatten()
        {
            source.remove();
        }
    }
}

/// The heights the settings keep and the divider allows are the same.
const _: () = assert!(
    *DETAILS_PREVIEW_HEIGHTS.start() == LEAST_HEIGHT.unsigned_abs()
        && *DETAILS_PREVIEW_HEIGHTS.end() == MOST_HEIGHT.unsigned_abs()
);

#[cfg(test)]
impl DetailsPane {
    /// The divider under the preview, for tests.
    pub(in crate::window) fn preview_divider(&self) -> crate::resizer_control::ResizerControl {
        self.imp().preview_handle.get()
    }

    /// Presses `key` on the divider, with Shift held when `shift`, for
    /// tests; false for a key it does not take.
    pub(in crate::window) fn press_on_divider(&self, key: gdk::Key, shift: bool) -> bool {
        self.move_divider_by_key(key, shift)
    }

    /// Double-clicks the divider, as its click gesture sees a second
    /// press, for tests.
    pub(in crate::window) fn double_click_divider(&self) {
        let click = self
            .imp()
            .preview_handle
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(Result::ok)
            .find_map(|controller| controller.downcast::<gtk::GestureClick>().ok())
            .expect("the divider takes clicks");
        click.emit_by_name::<()>("pressed", &[&2i32, &0f64, &0f64]);
    }

    /// How tall the preview is drawn, for tests.
    pub(in crate::window) fn shown_preview_height_for_tests(&self) -> i32 {
        self.shown_preview_height()
    }

    /// The tallest the preview may be now, for tests.
    pub(in crate::window) fn tallest_preview_for_tests(&self) -> i32 {
        self.tallest_preview()
    }

    /// Whether the pane waits for the settings to answer with a height it
    /// sent, for tests.
    pub(in crate::window) fn awaits_saved_preview_height(&self) -> bool {
        self.imp().awaits_preview_height.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: PROP-040
    #[test]
    fn the_keys_move_the_divider_10_pixels_40_with_shift() {
        let tallest = 400;
        assert_eq!(
            move_for_key(gdk::Key::Down, false, 220, tallest),
            Some(KeyMove::To(230))
        );
        assert_eq!(
            move_for_key(gdk::Key::Up, false, 220, tallest),
            Some(KeyMove::To(210))
        );
        assert_eq!(
            move_for_key(gdk::Key::Down, true, 220, tallest),
            Some(KeyMove::To(260))
        );
        assert_eq!(
            move_for_key(gdk::Key::Up, true, 220, tallest),
            Some(KeyMove::To(180))
        );
        assert_eq!(
            move_for_key(gdk::Key::Home, false, 220, tallest),
            Some(KeyMove::Automatic)
        );
        assert_eq!(
            move_for_key(gdk::Key::End, false, 220, tallest),
            Some(KeyMove::To(400))
        );
        assert_eq!(move_for_key(gdk::Key::Left, false, 220, tallest), None);
        assert_eq!(move_for_key(gdk::Key::a, false, 220, tallest), None);
    }

    /// The name and Details keep 180 pixels of the pane, within 96 to 640.
    ///
    /// parity: PROP-040
    #[test]
    fn the_preview_leaves_the_details_180_pixels() {
        assert_eq!(tallest_in(700), 520);
        assert_eq!(tallest_in(1200), MOST_HEIGHT, "never over 640");
        assert_eq!(tallest_in(250), LEAST_HEIGHT, "never under 96");
        assert_eq!(tallest_in(0), MOST_HEIGHT, "before the first layout");
    }

    /// A picture's room grows with the pane's width from 180 pixels in
    /// the usual pane, within what leaves the Details their room.
    ///
    /// parity: PROP-041
    #[test]
    fn a_wider_pane_gives_a_picture_more_room() {
        assert_eq!(automatic_picture_room(PREVIEW_WIDTH, 500), PREVIEW_HEIGHT);
        assert_eq!(automatic_picture_room(2 * PREVIEW_WIDTH, 500), 2 * PREVIEW_HEIGHT);
        assert_eq!(automatic_picture_room(4 * PREVIEW_WIDTH, 500), 500);
        assert_eq!(
            automatic_picture_room(179, 500),
            PREVIEW_HEIGHT,
            "never under 180"
        );
        assert_eq!(
            automatic_picture_room(600, 100),
            PREVIEW_HEIGHT,
            "never under 180"
        );
    }
}
