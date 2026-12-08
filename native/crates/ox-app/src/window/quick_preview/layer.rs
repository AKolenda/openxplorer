// SPDX-License-Identifier: AGPL-3.0-only
//! The quick preview's host: a dimmed layer over the window's content,
//! under its title bar, as the in-window dialogs' layer
//! ([`crate::dialog::DialogLayer`]), with the preview's card centred on
//! it. The card is [`CARD_WIDTH`] × [`CARD_HEIGHT`] in a small window,
//! and grows with the window to 80% of the room under the title bar.
//!
//! While the card is shown, the content under the layer takes neither
//! clicks nor keyboard focus.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

/// The card's size in a small window, in logical pixels.
pub(super) const CARD_WIDTH: i32 = 820;
pub(super) const CARD_HEIGHT: i32 = 620;

/// The share of the room under the title bar the card takes in a large
/// window.
const ROOM_SHARE: f64 = 0.8;

/// The space the layer keeps around the card on each side, as the
/// in-window dialogs' layer keeps.
const LAYER_MARGIN: i32 = 15;

/// The card's size on a layer `width` × `height`: 80% of it, at least
/// [`CARD_WIDTH`] × [`CARD_HEIGHT`], and never past the layer's margins.
pub(super) fn card_size(width: i32, height: i32) -> (i32, i32) {
    let fit = |side: i32, least: i32| {
        let room = (side - 2 * LAYER_MARGIN).max(1);
        #[expect(clippy::cast_possible_truncation, reason = "a window's side")]
        let share = (f64::from(side) * ROOM_SHARE).round() as i32;
        share.max(least).min(room)
    };
    (fit(width, CARD_WIDTH), fit(height, CARD_HEIGHT))
}

mod imp {
    use std::cell::RefCell;

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    /// Private state of [`super::QuickPreviewLayer`].
    #[derive(Debug, Default)]
    pub(crate) struct QuickPreviewLayer {
        /// The content under the layer, which must not take focus while
        /// the card is shown.
        pub(super) content: glib::WeakRef<gtk::Widget>,
        /// The card.
        pub(super) card: RefCell<Option<gtk::Widget>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for QuickPreviewLayer {
        const NAME: &'static str = "OxQuickPreviewLayer";
        type Type = super::QuickPreviewLayer;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("ox-quick-preview");
            klass.set_accessible_role(gtk::AccessibleRole::Dialog);
        }
    }

    impl ObjectImpl for QuickPreviewLayer {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().set_visible(false);
        }

        fn dispose(&self) {
            if let Some(card) = self.card.take() {
                card.unparent();
            }
        }
    }

    impl WidgetImpl for QuickPreviewLayer {
        /// The layer never asks for room: it lies over the window's
        /// content and takes the size of it.
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        /// Centres the card at [`super::card_size`].
        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let Some(card) = self.card.borrow().clone() else {
                return;
            };
            let (wanted_width, wanted_height) = super::card_size(width, height);
            let minimum_width = card.measure(gtk::Orientation::Horizontal, -1).0;
            let card_width = wanted_width.max(minimum_width.min(width));
            let minimum_height = card.measure(gtk::Orientation::Vertical, card_width).0;
            let card_height = wanted_height.max(minimum_height.min(height));
            let area = gtk::Allocation::new(
                (width - card_width) / 2,
                (height - card_height) / 2,
                card_width,
                card_height,
            );
            card.size_allocate(&area, -1);
        }
    }
}

glib::wrapper! {
    /// The dimmed layer the quick preview's card is shown on.
    pub(crate) struct QuickPreviewLayer(ObjectSubclass<imp::QuickPreviewLayer>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl QuickPreviewLayer {
    /// A layer over `overlay`'s content, above its other layers, showing
    /// `card` while it is shown.
    pub(super) fn install_over(overlay: &gtk::Overlay, card: &impl IsA<gtk::Widget>) -> Self {
        let layer: Self = glib::Object::new();
        if let Some(content) = overlay.child() {
            layer.imp().content.set(Some(&content));
        }
        card.set_parent(&layer);
        layer.imp().card.replace(Some(card.clone().upcast()));
        overlay.add_overlay(&layer);
        layer
    }

    /// The card.
    pub(super) fn card(&self) -> Option<gtk::Widget> {
        self.imp().card.borrow().clone()
    }

    /// Shows the layer and keeps the content under it from taking focus
    /// or clicks, or hides it and lets the content have them again.
    pub(super) fn set_shown(&self, shown: bool) {
        if let Some(content) = self.imp().content.upgrade() {
            content.set_can_focus(!shown);
            content.set_can_target(!shown);
        }
        self.set_visible(shown);
    }

    /// Whether (`x`, `y`) on the layer is outside the card: on the dimmed
    /// part, a click on which closes the preview.
    pub(super) fn is_outside_card(&self, x: f64, y: f64) -> bool {
        let Some(card) = self.card() else {
            return true;
        };
        let Some(bounds) = card.compute_bounds(self) else {
            return true;
        };
        #[expect(clippy::cast_possible_truncation, reason = "a point on the window")]
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        !bounds.contains_point(&point)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The card is 820 × 620 in a small window, 80% of a large one, and
    /// never past the layer's margins in a window smaller than the card.
    #[test]
    fn the_card_is_its_own_size_or_most_of_a_large_window() {
        assert_eq!(card_size(1000, 760), (CARD_WIDTH, CARD_HEIGHT));
        assert_eq!(card_size(1600, 1000), (1280, 800));
        assert_eq!(card_size(700, 500), (670, 470));
    }
}
