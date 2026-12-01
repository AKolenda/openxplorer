// SPDX-License-Identifier: AGPL-3.0-only
//! Holds an icon tile's name (Extra large, Large and Medium icons): cut
//! short in its tile, or whole on the item with the keyboard while it is
//! selected, as Windows 11 File Explorer shows it.
//!
//! Windows 11's rows make room for two lines of name (Large icons' rows
//! are 129 pixels apart, the icon, two lines and 2 pixels above and
//! below; Extra large's 289), and an unselected name is cut with "..."
//! after its second line, so it never runs into the row under it. The
//! item with the keyboard shows its whole name while it is selected, and
//! its selection grows down around the lines past the second, over the
//! items under it ([`WHOLE_NAME_LINES`]). This frame asks the tile for at
//! most two lines, so the rows keep Windows' pitch, and gives the name
//! its whole height to draw in.

use gtk::glib;
use gtk::pango;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use crate::folder_view::icon_size::TILE_BOX_PADDING;
use crate::window::widget_tree::toggle_class;

/// Lines of name the tile makes room for, and shows of an unselected
/// item's name; the rest of a whole name draws below it.
const ROOM_LINES: i32 = 2;

/// Lines a whole name may take: every line of the longest name a folder
/// holds, 255 bytes, wrapped a character to a line.
const WHOLE_NAME_LINES: i32 = 255;

/// Pixels the selection under a whole name rises into the item's own, so
/// the two join without the item's rounded corners between them.
const JOIN: i32 = 4;

/// The CSS class of the box that draws an item's selection while its
/// name shows whole: its focus ring stays open at the bottom, where the
/// selection goes on under the name (folder-views.css).
const WHOLE_NAME_CLASS: &str = "whole-name";

/// The CSS class of the selection drawn under the lines of a whole name
/// past the item's box (folder-views.css).
const BACKDROP_CLASS: &str = "name-backdrop";

mod imp {
    use std::cell::{Cell, RefCell};

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub(crate) struct OverflowName {
        pub(super) label: RefCell<Option<gtk::Label>>,
        /// The selection under the lines past the item's box.
        pub(super) backdrop: RefCell<Option<gtk::Box>>,
        /// The grid's item widget around the tile and the handler that
        /// follows whether it is selected and has the keyboard.
        pub(super) item: RefCell<Option<(glib::WeakRef<gtk::Widget>, glib::SignalHandlerId)>>,
        /// Whether the name shows whole.
        pub(super) whole: Cell<bool>,
        /// The item widget's place among the grid's before it was raised
        /// to draw over the others.
        pub(super) raised_from: RefCell<Option<super::Place>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for OverflowName {
        const NAME: &'static str = "OxOverflowName";
        type Type = super::OverflowName;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for OverflowName {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_overflow(gtk::Overflow::Visible);
            let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
            backdrop.add_css_class(super::BACKDROP_CLASS);
            backdrop.set_parent(&*obj);
            backdrop.set_child_visible(false);
            self.backdrop.replace(Some(backdrop));
        }

        fn dispose(&self) {
            // Only let go of the item: the grid may be going too.
            if let Some((item, handler)) = self.item.take() {
                if let Some(item) = item.upgrade() {
                    item.disconnect(handler);
                }
            }
            if let Some(backdrop) = self.backdrop.take() {
                backdrop.unparent();
            }
            if let Some(label) = self.label.take() {
                label.unparent();
            }
        }
    }

    impl WidgetImpl for OverflowName {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(label) = self.label.borrow().clone() else {
                return (0, 0, -1, -1);
            };
            let (minimum, natural, _, _) = label.measure(orientation, for_size);
            if orientation == gtk::Orientation::Horizontal {
                return (minimum, natural, -1, -1);
            }
            let room = super::room_for(&label, for_size, natural);
            (minimum.min(room), natural.min(room), -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let Some(label) = self.label.borrow().clone() else {
                return;
            };
            // The name keeps its whole height, below the frame if need be.
            let (_, natural, _, _) = label.measure(gtk::Orientation::Vertical, width);
            label.allocate(width, natural.max(height), -1, None);
            self.obj().allocate_backdrop(natural);
        }

        fn map(&self) {
            self.parent_map();
            self.obj().follow_item();
        }

        fn unmap(&self) {
            // Renamed in place, scrolled away or recycled: cut short again.
            self.obj().stop_following_item();
            self.parent_unmap();
        }
    }
}

/// The height of [`ROOM_LINES`] lines of `label` at `width` pixels,
/// whose name is `natural` pixels tall there: as tall as the name when it
/// takes no more lines.
fn room_for(label: &gtk::Label, width: i32, natural: i32) -> i32 {
    if width <= 0 {
        return natural;
    }
    let layout = label.layout().copy();
    layout.set_width(width.saturating_mul(pango::SCALE));
    let lines = layout.line_count().max(1);
    if lines < ROOM_LINES {
        return natural;
    }
    // Windows' box around two lines runs 2 pixels past its row; the
    // name's second line does here instead, so the rows keep their pitch.
    natural * ROOM_LINES / lines - SPILL
}

/// Pixels of a two-line name's box past the row Windows spaces it in.
const SPILL: i32 = 2;

/// Whether an item widget in `state` shows its whole name: selected, and
/// with the keyboard on it, as Windows shows only the focused item's.
fn shows_whole_name(state: gtk::StateFlags) -> bool {
    state.contains(gtk::StateFlags::SELECTED)
        && state.intersects(gtk::StateFlags::FOCUSED | gtk::StateFlags::FOCUS_WITHIN)
}

/// Where an item widget stood among the grid's before it was raised.
enum Place {
    /// First of them.
    First,
    /// Right after this one.
    After(glib::WeakRef<gtk::Widget>),
}

glib::wrapper! {
    /// An icon tile's name, which may run below the tile.
    pub(crate) struct OverflowName(ObjectSubclass<imp::OverflowName>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl OverflowName {
    /// Holds `label`, cut with "..." after [`ROOM_LINES`] lines.
    pub(crate) fn new(label: &gtk::Label) -> Self {
        let frame: Self = glib::Object::new();
        label.set_lines(ROOM_LINES);
        label.set_parent(&frame);
        frame.imp().label.replace(Some(label.clone()));
        frame
    }

    /// The grid's item widget around the frame: the one GTK marks
    /// selected and gives the keyboard.
    fn item_widget(&self) -> Option<gtk::Widget> {
        std::iter::successors(self.parent(), WidgetExt::parent)
            .find(|widget| widget.parent().is_some_and(|parent| parent.is::<gtk::GridView>()))
    }

    /// Shows the whole name while the item is selected and has the
    /// keyboard, from now on.
    fn follow_item(&self) {
        self.stop_following_item();
        let Some(item) = self.item_widget() else {
            return;
        };
        let handler = item.connect_state_flags_changed(glib::clone!(
            #[weak(rename_to = frame)]
            self,
            move |item, _| frame.show_whole_name(shows_whole_name(item.state_flags()))
        ));
        self.show_whole_name(shows_whole_name(item.state_flags()));
        self.imp().item.replace(Some((item.downgrade(), handler)));
    }

    /// Stops following the item, and cuts the name short again.
    fn stop_following_item(&self) {
        if let Some((item, handler)) = self.imp().item.take() {
            if let Some(item) = item.upgrade() {
                item.disconnect(handler);
            }
        }
        self.show_whole_name(false);
    }

    /// Shows the whole name, or cuts it with "..." after [`ROOM_LINES`].
    fn show_whole_name(&self, whole: bool) {
        let imp = self.imp();
        if imp.whole.replace(whole) == whole {
            return;
        }
        if let Some(label) = imp.label.borrow().as_ref() {
            label.set_lines(if whole { WHOLE_NAME_LINES } else { ROOM_LINES });
        }
        if let Some(item_box) = self.item_box() {
            toggle_class(&item_box, WHOLE_NAME_CLASS, whole);
        }
        self.queue_allocate();
        self.restack_later();
    }

    /// Moves the item widget to draw over the others, or back, once GTK
    /// is done with what changed: moving a widget among its siblings maps
    /// it again, which must not happen while GTK maps or unmaps it.
    fn restack_later(&self) {
        let frame = self.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(frame) = frame.upgrade() {
                frame.restack();
            }
        });
    }

    /// A whole name draws over the items under it, so its item widget
    /// moves last among the grid's, which GTK draws last; GTK places the
    /// items by their positions, whatever the order of the widgets.
    fn restack(&self) {
        let Some(item) = self.item_widget().filter(WidgetExt::is_mapped) else {
            return;
        };
        if self.imp().whole.get() && self.is_mapped() {
            self.raise(&item);
        } else {
            self.lower(&item);
        }
    }

    /// Moves `item` last among the grid's widgets, remembering its place.
    fn raise(&self, item: &gtk::Widget) {
        let Some(grid) = item.parent() else {
            return;
        };
        if item.next_sibling().is_none() {
            return;
        }
        let place = item
            .prev_sibling()
            .map_or(Place::First, |widget| Place::After(widget.downgrade()));
        self.imp().raised_from.replace(Some(place));
        item.insert_before(&grid, None::<&gtk::Widget>);
    }

    /// Puts `item` back where [`Self::raise`] took it from, so a screen
    /// reader meets the items in their order again.
    fn lower(&self, item: &gtk::Widget) {
        let Some(place) = self.imp().raised_from.take() else {
            return;
        };
        let Some(grid) = item.parent() else {
            return;
        };
        match place {
            Place::First => item.insert_after(&grid, None::<&gtk::Widget>),
            Place::After(widget) => {
                // Not when the widget it followed has gone since.
                if let Some(widget) = widget
                    .upgrade()
                    .filter(|widget| widget.parent().as_ref() == Some(&grid))
                {
                    item.insert_after(&grid, Some(&widget));
                }
            }
        }
    }

    /// Lays the selection out under the lines of a whole name, `natural`
    /// pixels tall, that run past the box that draws the item's
    /// selection: as wide as that box, down to [`TILE_BOX_PADDING`] under
    /// the name's last line, as Windows' box ends.
    fn allocate_backdrop(&self, natural: i32) {
        let Some(backdrop) = self.imp().backdrop.borrow().clone() else {
            return;
        };
        let item_box = self.imp().whole.get().then(|| self.item_box()).flatten();
        let bounds = item_box.and_then(|item_box| item_box.compute_bounds(self));
        let Some(bounds) = bounds else {
            backdrop.set_child_visible(false);
            return;
        };
        #[expect(clippy::cast_possible_truncation, reason = "widget bounds are small")]
        let (left, width, bottom) = (
            bounds.x().round() as i32,
            bounds.width().round() as i32,
            (bounds.y() + bounds.height()).round() as i32,
        );
        let end = natural + TILE_BOX_PADDING;
        if end <= bottom {
            backdrop.set_child_visible(false);
            return;
        }
        backdrop.set_child_visible(true);
        let top = bottom - JOIN;
        #[expect(clippy::cast_precision_loss, reason = "widget positions are small")]
        let place = gtk::gsk::Transform::new().translate(&gtk::graphene::Point::new(left as f32, top as f32));
        backdrop.allocate(width, end - top, -1, Some(place));
    }

    /// The box that draws the item's selection: the item widget, or in
    /// grouped icon views, where the grid's slots draw none, the tile.
    fn item_box(&self) -> Option<gtk::Widget> {
        let item = self.item_widget()?;
        let grouped = item
            .parent()
            .is_some_and(|grid| grid.has_css_class("icon-groups"));
        if grouped {
            self.parent()
        } else {
            Some(item)
        }
    }
}
