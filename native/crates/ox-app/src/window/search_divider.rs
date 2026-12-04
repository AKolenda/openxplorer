// SPDX-License-Identifier: AGPL-3.0-only
//! The divider between the address bar and the search box (LOOK-012).
//!
//! As in Windows 11 File Explorer, the search box grows with the window,
//! about a quarter of its width (`default_search_width`: about 259 pixels
//! in a 1125 pixel window, 490 in a maximized 1920 one), 8 pixels after
//! the address bar, which takes the rest of the row. Dragging the divider between them
//! changes the search box's width, which every window then starts with,
//! as Windows remembers it. In a narrow window the address bar comes
//! first, as in Windows: the search box keeps its width while the address
//! bar has `ADDRESS_ROOM`, then shrinks first, down to
//! `SEARCH_LEAST_WIDTH`, and only then does the address bar shrink. A
//! saved width is so the most the search box takes. How much Windows
//! gives each in narrow windows is not measured yet, so both numbers are
//! placeholders.
//!
//! The paned tells of each new layout through its position, which GTK
//! moves as the row's width changes (the address bar takes the
//! difference, as its resize flags in `window.ui` ask); the divider is
//! then put back where the search box gets its wanted width, as far as
//! the address bar's least width allows. Only a move the user makes, a
//! drag of the handle or a key on it, is saved: GTK also moves the divider
//! as the window narrows, at a width it has already told of, and a width
//! squeezed so is no choice of the user's.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::preferences::Preference;
use super::BrowserWindow;

/// Windows 11's search box, until the user drags the divider, grows with
/// the window: measured at about 259 pixels in a 1125 pixel window (x 914
/// to 1174) and about 490 in a maximized 1920 pixel one, so a quarter of
/// the window, a little more as it widens. Each pair is a window's width
/// and the search box's; between and beyond them the width follows the
/// line through both.
pub(super) const NARROW_WINDOW_SEARCH: (i32, i32) = (1125, 259);
/// See [`NARROW_WINDOW_SEARCH`].
pub(super) const WIDE_WINDOW_SEARCH: (i32, i32) = (1920, 490);

/// The search box's default width in a window `window` pixels wide, never
/// under `SEARCH_LEAST_WIDTH`.
pub(super) fn default_search_width(window: i32) -> i32 {
    let ((narrow, narrow_search), (wide, wide_search)) = (NARROW_WINDOW_SEARCH, WIDE_WINDOW_SEARCH);
    let width = narrow_search + (window - narrow) * (wide_search - narrow_search) / (wide - narrow);
    width.max(SEARCH_LEAST_WIDTH)
}

/// The address bar's width the search box gives way to as the window
/// narrows: the search box shrinks first, down to `SEARCH_LEAST_WIDTH`,
/// and only then does the address bar. A placeholder until Windows'
/// narrow windows are measured.
pub(super) const ADDRESS_ROOM: i32 = 400;

/// The least width a narrow window shrinks the search box to before the
/// address bar gives way. A placeholder until Windows is measured.
pub(super) const SEARCH_LEAST_WIDTH: i32 = 180;

/// How long after the divider last moved its width is saved, so a drag
/// saves once.
const SAVE_DELAY: Duration = Duration::from_millis(300);

/// The divider's state: the width the user gave the search box, if any,
/// the width it was last given, the row width it
/// last saw, so a move that comes with a new width is the window's,
/// whether the user is moving the divider, and a pending save.
#[derive(Default)]
struct DividerState {
    wanted: Cell<Option<i32>>,
    placed: Cell<i32>,
    row_width: Cell<i32>,
    user_moving: Cell<bool>,
    save: Cell<Option<glib::SourceId>>,
}

/// The width the divider's handle takes, 8 pixels as Windows' gap
/// (`paned.address-search > separator` in navigation.css); before its
/// first layout the handle has no width yet to read.
fn handle_width(paned: &gtk::Paned) -> i32 {
    super::sidebar_resizer::paned_handle(paned)
        .map_or(HANDLE_WIDTH, |handle| handle.width().max(HANDLE_WIDTH))
}

/// The handle's width in the stylesheet.
const HANDLE_WIDTH: i32 = 8;

/// Marks the moves the user makes: a drag that starts on the handle, which
/// the paned's own gesture follows, and the paned's keys for its handle.
fn follow_the_users_moves(paned: &gtk::Paned, state: &Rc<DividerState>) {
    let drag = gtk::GestureDrag::new();
    drag.set_propagation_phase(gtk::PropagationPhase::Capture);
    drag.connect_drag_begin(glib::clone!(
        #[strong]
        state,
        move |gesture, x, y| {
            let Some(paned) = gesture.widget().and_downcast::<gtk::Paned>() else {
                return;
            };
            let picked = paned.pick(x, y, gtk::PickFlags::DEFAULT);
            let in_child = |child: Option<gtk::Widget>| {
                child.is_some_and(|child| {
                    picked
                        .as_ref()
                        .is_some_and(|picked| picked.is_ancestor(&child) || *picked == child)
                })
            };
            state
                .user_moving
                .set(!in_child(paned.start_child()) && !in_child(paned.end_child()));
        }
    ));
    for ended in ["drag-end", "cancel"] {
        drag.connect_local(
            ended,
            false,
            glib::clone!(
                #[strong]
                state,
                move |_| {
                    state.user_moving.set(false);
                    None
                }
            ),
        );
    }
    // Grouped with the paned's own drag gesture, which claims the press,
    // so this one is not cancelled by it and sees the drag to its end.
    let own = paned
        .observe_controllers()
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .find_map(|controller| controller.downcast::<gtk::GestureDrag>().ok());
    paned.add_controller(drag.clone());
    if let Some(own) = own {
        drag.group_with(&own);
    }
    // The keys move the handle within the signal's own handler.
    paned.connect_move_handle(glib::clone!(
        #[strong]
        state,
        move |_, _| {
            state.user_moving.set(true);
            let state = state.clone();
            glib::idle_add_local_once(move || state.user_moving.set(false));
            false
        }
    ));
}

/// The search box's width in a row `room` pixels wide, its handle left
/// out, when it wants `wanted`: the wanted width while the address bar
/// keeps `ADDRESS_ROOM`, less as the window narrows, down to
/// `SEARCH_LEAST_WIDTH` (or a narrower wanted width). A saved width is
/// so the most the search box takes, not a fixed width.
fn search_width(room: i32, wanted: i32) -> i32 {
    wanted.min((room - ADDRESS_ROOM).max(SEARCH_LEAST_WIDTH))
}

impl BrowserWindow {
    /// Gives the search box the saved or default width and saves a width
    /// the user drags the divider to.
    pub(super) fn install_search_divider(&self) {
        let saved = self.context().settings_data().preferences.search_box_width;
        let wanted = saved.and_then(|width| i32::try_from(width).ok());
        let paned = self.imp().address_search.get();
        let state = Rc::new(DividerState::default());
        state.wanted.set(wanted);
        follow_the_users_moves(&paned, &state);
        paned.connect_notify_local(
            Some("position"),
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[strong]
                state,
                move |paned, _| window.follow_search_divider(paned, &state)
            ),
        );
    }

    /// Puts the divider back where the search box gets its wanted width
    /// when the row's width changes, and saves the width the user moves
    /// it to.
    fn follow_search_divider(&self, paned: &gtk::Paned, state: &Rc<DividerState>) {
        let total = paned.width();
        if total <= 0 {
            return;
        }
        // A new row width, the first one too: the divider goes where the
        // search box gets its wanted width, as far as the address bar's
        // least width allows, so the box comes back to it when the window
        // grows again.
        let resized = state.row_width.replace(total) != total;
        if resized || !paned.is_position_set() {
            let window = paned
                .root()
                .map_or(total, |root| root.upcast_ref::<gtk::Widget>().width());
            let target = state.wanted.get().unwrap_or_else(|| default_search_width(window));
            let width = search_width(total - handle_width(paned), target);
            state.placed.set(width);
            let wanted = total - handle_width(paned) - width;
            let position = wanted.clamp(
                paned.min_position(),
                paned.max_position().max(paned.min_position()),
            );
            if position != paned.position() || !paned.is_position_set() {
                paned.set_position(position);
            }
            return;
        }
        if !state.user_moving.get() {
            return;
        }
        let width = total - handle_width(paned) - paned.position();
        if let Some(pending) = state.save.take() {
            pending.remove();
        }
        // GTK settles the divider where it was put once it lays the row
        // out: the search box keeps its width, which is no drag, and
        // saving it would change the settings, which draws every window's
        // Home page again.
        if width == state.placed.get() {
            return;
        }
        let source = glib::timeout_add_local_once(
            SAVE_DELAY,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[strong]
                state,
                move || {
                    state.save.set(None);
                    state.wanted.set(Some(width));
                    state.placed.set(width);
                    window.save_preference(Preference::SearchBoxWidth(width));
                }
            ),
        );
        state.save.set(Some(source));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: LOOK-012
    #[test]
    fn the_search_box_gives_way_to_the_address_down_to_its_least() {
        let wanted = 499;
        let wide = ADDRESS_ROOM + wanted + 100;
        assert_eq!(search_width(wide, wanted), wanted);
        assert_eq!(search_width(ADDRESS_ROOM + 250, wanted), 250);
        assert_eq!(search_width(ADDRESS_ROOM, wanted), SEARCH_LEAST_WIDTH);
        // A saved width is the most it takes, a narrow one included.
        assert_eq!(search_width(wide, 300), 300);
        assert_eq!(search_width(ADDRESS_ROOM + 250, 300), 250);
        assert_eq!(search_width(100, 175), 175);
    }

    /// parity: LOOK-012
    #[test]
    fn the_default_search_box_grows_with_the_window_as_windows() {
        assert_eq!(default_search_width(1125), 259, "Windows at 1125 pixels");
        assert_eq!(default_search_width(1920), 490, "Windows maximized at 1920");
        assert!((330..=345).contains(&default_search_width(1400)));
        assert_eq!(
            default_search_width(600),
            SEARCH_LEAST_WIDTH,
            "never under the least"
        );
    }
}
