// SPDX-License-Identifier: AGPL-3.0-only
//! Draws a popover again after its size changed, for graphics drivers
//! that show the first frame in the old size.
//!
//! A popover is a surface of its own, which GTK keeps when it closes and
//! opens again. With GTK's GL renderer on Wayland, NVIDIA's driver draws
//! the first frame after such a surface changed its size into a buffer of
//! the size before, and the compositor stretches or squashes that to the
//! new one: the address bar's suggestions came out flattened, with a blank
//! strip above them, whenever typing changed how many there were. A few
//! lines of plain GTK do the same (seen with GTK 4.22.5 and driver
//! 580.196.07). The next frame has the right size, but nothing in a list
//! that rests asks for one, and GTK leaves out a frame that would look the
//! same, so [`gtk::Widget::queue_draw`] alone does not bring it.
//!
//! So for a few frames the popover is drawn in turn at an opacity nobody can
//! tell from full and at full opacity. One more frame is not always enough:
//! the frame clock ticks on while the compositor still holds the first, and
//! that tick draws nothing. Four were in a test of eight sizes. Vulkan, GTK's
//! usual renderer from 4.16 on, and Cairo draw every frame at its size and
//! are left alone.

use std::cell::Cell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

/// The types of GTK's GL renderers: `gl`, and `ngl` before GTK 4.18.
const GL_RENDERERS: [&str; 2] = ["GskGLRenderer", "GskNglRenderer"];

/// How many frames are drawn after a change of size, about an eighth of a
/// second; even, so the last is at full opacity.
const FRAMES: u32 = 8;

/// The opacity of every other of those frames: less than full in the 8 bits
/// GTK draws it with, and not to be seen.
const NEARLY_OPAQUE: f64 = 0.99;

/// Draws `popover` again each time its size changed, where GTK draws with
/// GL. For a popover whose contents change while it is open or between two
/// openings, and that shows them without an animation.
pub(crate) fn redraw_after_resize(popover: &gtk::Popover) {
    let drawn_size = Rc::new(Cell::new((0, 0)));
    let frames_left = Rc::new(Cell::new(0));
    popover.connect_realize(move |popover| {
        let draws_with_gl = popover
            .renderer()
            .is_some_and(|renderer| GL_RENDERERS.contains(&renderer.type_().name()));
        let Some(surface) = popover.surface().filter(|_| draws_with_gl) else {
            return;
        };
        let drawn_size = Rc::clone(&drawn_size);
        let frames_left = Rc::clone(&frames_left);
        surface.connect_layout(glib::clone!(
            #[weak]
            popover,
            move |_, width, height| {
                if drawn_size.replace((width, height)) != (width, height) {
                    draw_again(&popover, &frames_left);
                }
            }
        ));
    });
}

/// Has GTK draw the next [`FRAMES`] frames of `popover`, each unlike the one
/// before and the last as the popover is. `frames_left` counts them, and
/// starts again when the size changes meanwhile.
fn draw_again(popover: &gtk::Popover, frames_left: &Rc<Cell<u32>>) {
    if frames_left.replace(FRAMES) > 0 {
        return;
    }
    let frames_left = Rc::clone(frames_left);
    popover.add_tick_callback(move |popover, _| {
        let left = frames_left.get().saturating_sub(1);
        frames_left.set(left);
        let is_even = left.is_multiple_of(2);
        popover.set_opacity(if is_even { 1.0 } else { NEARLY_OPAQUE });
        if left == 0 {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::test_support::harness::{put_away, wait_until};

    /// Every frame drawn again differs from the one before, so GTK leaves
    /// none out, and the popover ends at full opacity, also when its size
    /// changes again meanwhile.
    #[gtk::test]
    fn a_popover_is_drawn_again_and_ends_opaque() {
        let button = gtk::Button::new();
        let window = gtk::Window::builder().child(&button).build();
        let popover = gtk::Popover::builder()
            .autohide(false)
            .child(&gtk::Label::new(Some("Rows")))
            .build();
        popover.set_parent(&button);
        window.present();
        wait_until("the window", || window.is_mapped());
        popover.popup();
        wait_until("the popover", || popover.is_mapped());
        let opacities: Rc<RefCell<Vec<f64>>> = Rc::default();
        let seen = Rc::clone(&opacities);
        popover.connect_opacity_notify(move |popover| seen.borrow_mut().push(popover.opacity()));

        let frames_left = Rc::new(Cell::new(0));
        draw_again(&popover, &frames_left);
        wait_until("some frames", || opacities.borrow().len() >= 2);
        draw_again(&popover, &frames_left);

        wait_until("the last frame", || frames_left.get() == 0);
        let is_opaque = |opacity: f64| (opacity - 1.0).abs() < f64::EPSILON;
        assert!(opacities.borrow().len() >= FRAMES as usize);
        assert!(!is_opaque(opacities.borrow()[0]));
        assert!(is_opaque(popover.opacity()));
        popover.unparent();
        put_away(&window);
    }
}
