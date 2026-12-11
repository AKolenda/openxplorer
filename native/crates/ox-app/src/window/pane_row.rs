// SPDX-License-Identifier: AGPL-3.0-only
//! The row of the files and the details pane beside the navigation pane.
//!
//! A `GtkBox` shares the room it has past its children's least widths
//! between them, so the details pane would get only part of a width the
//! user gave it ([`super::details_pane`]'s edge), and its least width
//! would keep the window from narrowing. [`PaneRowLayout`] lays the row
//! out instead: each child at its least width, then the details pane up
//! to its natural width, the one the user gave it, and the files the rest.
//! A narrower window so takes the room from the pane before the files
//! lose theirs, and the window fits the pane to it afterwards
//! ([`super::breakpoints`]).

use gtk::glib;
use gtk::prelude::*;

use super::details_pane::DetailsPane;

mod imp {
    use super::{glib, DetailsPane};
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    /// Private state of [`super::PaneRowLayout`]: none.
    #[derive(Debug, Default)]
    pub(crate) struct PaneRowLayout;

    #[glib::object_subclass]
    impl ObjectSubclass for PaneRowLayout {
        const NAME: &'static str = "OxPaneRowLayout";
        type Type = super::PaneRowLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for PaneRowLayout {}

    impl LayoutManagerImpl for PaneRowLayout {
        fn measure(
            &self,
            row: &gtk::Widget,
            orientation: gtk::Orientation,
            _for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let (mut least, mut natural) = (0, 0);
            for child in children(row) {
                let (child_least, child_natural, _, _) = child.measure(orientation, -1);
                if orientation == gtk::Orientation::Horizontal {
                    least += child_least;
                    natural += child_natural;
                } else {
                    least = least.max(child_least);
                    natural = natural.max(child_natural);
                }
            }
            (least, natural, -1, -1)
        }

        fn allocate(&self, row: &gtk::Widget, width: i32, height: i32, _baseline: i32) {
            let shown: Vec<(gtk::Widget, i32, i32)> = children(row)
                .map(|child| {
                    let (least, natural, _, _) = child.measure(gtk::Orientation::Horizontal, height);
                    (child, least, natural)
                })
                .collect();
            let mut room = width - shown.iter().map(|(_, least, _)| least).sum::<i32>();
            let mut widths: Vec<i32> = shown.iter().map(|(_, least, _)| *least).collect();
            // The details pane first, up to its natural width.
            for (index, (child, least, natural)) in shown.iter().enumerate() {
                if child.is::<DetailsPane>() && room > 0 {
                    let more = (natural - least).clamp(0, room);
                    widths[index] += more;
                    room -= more;
                }
            }
            // Then the files, the children that expand.
            let expanding: Vec<usize> = shown
                .iter()
                .enumerate()
                .filter(|(_, (child, _, _))| child.compute_expand(gtk::Orientation::Horizontal))
                .map(|(index, _)| index)
                .collect();
            if room > 0 && !expanding.is_empty() {
                let count = i32::try_from(expanding.len()).unwrap_or(1);
                for (order, index) in expanding.iter().enumerate() {
                    let last = order + 1 == expanding.len();
                    let share = if last { room } else { room / count };
                    widths[*index] += share;
                    room -= share;
                }
            }
            let rtl = row.direction() == gtk::TextDirection::Rtl;
            let mut left = 0;
            for ((child, _, _), child_width) in shown.iter().zip(&widths) {
                let x = if rtl { width - left - child_width } else { left };
                #[expect(clippy::cast_precision_loss, reason = "a row is a few thousand pixels wide")]
                let place = gtk::gsk::Transform::new().translate(&gtk::graphene::Point::new(x as f32, 0.0));
                child.allocate(*child_width, height, -1, Some(place));
                left += child_width;
            }
        }
    }

    /// The children of `row` that take part in its layout.
    fn children(row: &gtk::Widget) -> impl Iterator<Item = gtk::Widget> {
        std::iter::successors(row.first_child(), WidgetExt::next_sibling).filter(WidgetExt::should_layout)
    }
}

glib::wrapper! {
    /// Lays out the row of the files and the details pane.
    pub(crate) struct PaneRowLayout(ObjectSubclass<imp::PaneRowLayout>)
        @extends gtk::LayoutManager;
}

impl super::BrowserWindow {
    /// Lays the row of the files and the details pane out with
    /// [`PaneRowLayout`], and shows the pane's edge that resizes it.
    pub(super) fn install_pane_row(&self) {
        self.details_pane().offer_width_edge();
        if let Some(row) = self.details_pane().parent() {
            row.set_layout_manager(Some(glib::Object::new::<PaneRowLayout>()));
        }
    }
}
