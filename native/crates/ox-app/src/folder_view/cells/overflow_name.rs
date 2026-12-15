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
//! its whole height to draw in. In the last row, where no items are under
//! it and the view would end before the name, the row grows to hold it.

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
        /// Whether the item widget was moved last among the grid's to
        /// draw over the others.
        pub(super) raised: Cell<bool>,
        /// Whether the tile asks for the whole name's height: a whole name
        /// in the last row, which the view must make room for.
        pub(super) grows: Cell<bool>,
        /// Whether the grid scrolls the whole name into view once it has
        /// laid the grown row out.
        pub(super) scroll_pending: Cell<bool>,
        /// What tells the tile its row may have changed (the grid's width,
        /// its items, the item's position), and the handlers on each.
        pub(super) row_signals: RefCell<Vec<(glib::WeakRef<glib::Object>, glib::SignalHandlerId)>>,
        /// Whether the tile looks again at which row it is in, soon.
        pub(super) row_check_pending: Cell<bool>,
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
            if self.whole.get() && self.grows.get() {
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
            let obj = self.obj();
            obj.allocate_backdrop(natural);
            if self.scroll_pending.replace(false) {
                obj.scroll_into_view_later();
            }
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

/// The position in the grid's model of the item `widget` shows, one of
/// the grid's item widgets, if it shows one.
fn position_of(widget: &gtk::Widget) -> Option<u32> {
    let cell = widget.first_child().and_downcast::<super::FileCell>()?;
    let position = cell.imp().list_item.upgrade()?.position();
    (position != gtk::INVALID_LIST_POSITION).then_some(position)
}

/// Puts `grid`'s item widgets back in the order of their items, so a
/// screen reader meets them in that order again after one was raised:
/// GTK puts a widget it adds after the one showing the item before it,
/// wherever that one is, so more than the raised one can be out of place.
fn put_in_model_order(grid: &gtk::Widget) {
    let mut items: Vec<(u32, gtk::Widget)> =
        std::iter::successors(grid.first_child(), WidgetExt::next_sibling)
            .filter_map(|widget| position_of(&widget).map(|position| (position, widget)))
            .collect();
    if items.windows(2).all(|pair| pair[0].0 < pair[1].0) {
        return;
    }
    items.sort_by_key(|(position, _)| *position);
    let mut previous: Option<gtk::Widget> = None;
    for (_, widget) in items {
        widget.insert_after(grid, previous.as_ref());
        previous = Some(widget);
    }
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
        self.follow_row(&item);
    }

    /// Looks again at whether the item is in the last row whenever that
    /// may change: the grid reflows into other columns when its width
    /// does, items come or go, or the item moves.
    fn follow_row(&self, item: &gtk::Widget) {
        let Some(grid) = item.parent().and_downcast::<gtk::GridView>() else {
            return;
        };
        let mut signals = Vec::new();
        let frame = self.downgrade();
        let check = move || {
            if let Some(frame) = frame.upgrade() {
                frame.check_row_later();
            }
        };
        // The width reflows the columns; the height changes once GTK has
        // laid out items it added, whose widgets may come after the item's.
        for adjustment in [grid.hadjustment(), grid.vadjustment()].into_iter().flatten() {
            let check = check.clone();
            let handler = adjustment.connect_changed(move |_| check());
            signals.push((adjustment.upcast::<glib::Object>().downgrade(), handler));
        }
        if let Some(model) = grid.model() {
            let check = check.clone();
            let handler = model.connect_items_changed(move |_, _, _, _| check());
            signals.push((model.upcast::<glib::Object>().downgrade(), handler));
        }
        let list_item = item
            .first_child()
            .and_downcast::<super::FileCell>()
            .and_then(|cell| cell.imp().list_item.upgrade());
        if let Some(list_item) = list_item {
            let handler = list_item.connect_position_notify(move |_| check());
            signals.push((list_item.upcast::<glib::Object>().downgrade(), handler));
        }
        self.imp().row_signals.replace(signals);
    }

    /// Looks again at which row the item is in once GTK has laid the
    /// grid out, while its whole name shows, and raises it again over
    /// widgets GTK has added after it since.
    fn check_row_later(&self) {
        if !self.imp().whole.get() || self.imp().row_check_pending.replace(true) {
            return;
        }
        let frame = self.downgrade();
        glib::idle_add_local_once(move || {
            let Some(frame) = frame.upgrade() else {
                return;
            };
            frame.imp().row_check_pending.set(false);
            let item = frame.item_widget().filter(WidgetExt::is_mapped);
            if let Some(item) = item.filter(|_| frame.imp().whole.get() && frame.is_mapped()) {
                frame.raise(&item);
                frame.grow_in_the_last_row(&item, false);
            }
        });
    }

    /// Stops following the item, and cuts the name short again.
    fn stop_following_item(&self) {
        if let Some((item, handler)) = self.imp().item.take() {
            if let Some(item) = item.upgrade() {
                item.disconnect(handler);
            }
        }
        for (object, handler) in self.imp().row_signals.take() {
            if let Some(object) = object.upgrade() {
                object.disconnect(handler);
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
        if !whole {
            // A hidden name, renamed in place, is not laid out again.
            if let Some(backdrop) = imp.backdrop.borrow().as_ref() {
                self.show_backdrop(backdrop, false);
            }
        }
        if imp.grows.replace(false) {
            self.queue_resize();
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
        let Some(item) = self.item_widget() else {
            return;
        };
        if self.imp().whole.get() && self.is_mapped() && item.is_mapped() {
            self.raise(&item);
            self.grow_in_the_last_row(&item, true);
        } else if self.imp().raised.replace(false) {
            if let Some(grid) = item.parent() {
                put_in_model_order(&grid);
            }
        }
    }

    /// Makes the last row as tall as `item`'s whole name, as no items are
    /// under it and the view would otherwise end before the name does, or
    /// any other row as tall as the others again. When the name has just
    /// opened from the keyboard (`opened`), scrolls it into view.
    fn grow_in_the_last_row(&self, item: &gtk::Widget, opened: bool) {
        let Some(grid) = item.parent().and_downcast::<gtk::GridView>() else {
            return;
        };
        let (Some(position), Some(items)) = (position_of(item), grid.model().map(|model| model.n_items()))
        else {
            return;
        };
        if items == 0 || !self.imp().whole.get() {
            return;
        }
        // The columns: the item widgets level with the topmost, a whole row.
        let tops: Vec<f32> = std::iter::successors(grid.first_child(), WidgetExt::next_sibling)
            .filter(|widget| position_of(widget).is_some())
            .filter_map(|widget| widget.compute_bounds(&grid).map(|bounds| bounds.y()))
            .collect();
        let top = tops.iter().copied().fold(f32::INFINITY, f32::min);
        let columns = tops.iter().filter(|y| (**y - top).abs() < 1.0).count().max(1);
        let columns = u32::try_from(columns).unwrap_or(u32::MAX);
        if position / columns != (items - 1) / columns {
            if self.imp().grows.replace(false) {
                self.queue_resize();
            }
            return;
        }
        if opened && item.state_flags().contains(gtk::StateFlags::FOCUS_VISIBLE) {
            // Once the grid has laid the grown row out.
            self.imp().scroll_pending.set(true);
            self.queue_allocate();
        }
        if !self.imp().grows.replace(true) {
            self.queue_resize();
        }
    }

    /// Scrolls the grid so the item's whole name shows, once GTK is done
    /// laying the grid out.
    fn scroll_into_view_later(&self) {
        let frame = self.downgrade();
        glib::idle_add_local_once(move || {
            let Some(frame) = frame.upgrade() else {
                return;
            };
            let Some(item) = frame.item_widget().filter(|_| frame.imp().grows.get()) else {
                return;
            };
            let view = item
                .ancestor(crate::folder_view::grid::IconView::static_type())
                .and_downcast::<crate::folder_view::grid::IconView>();
            if let (Some(view), Some(position)) = (view, position_of(&item)) {
                view.scroll_to_slot(position, gtk::ListScrollFlags::NONE, None);
            }
        });
    }

    /// Moves `item` last among the grid's widgets, which GTK draws last.
    fn raise(&self, item: &gtk::Widget) {
        let Some(grid) = item.parent() else {
            return;
        };
        if item.next_sibling().is_none() {
            return;
        }
        self.imp().raised.set(true);
        item.insert_before(&grid, None::<&gtk::Widget>);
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
            self.show_backdrop(&backdrop, false);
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
            self.show_backdrop(&backdrop, false);
            return;
        }
        self.show_backdrop(&backdrop, true);
        let top = bottom - JOIN;
        #[expect(clippy::cast_precision_loss, reason = "widget positions are small")]
        let place = gtk::gsk::Transform::new().translate(&gtk::graphene::Point::new(left as f32, top as f32));
        backdrop.allocate(width, end - top, -1, Some(place));
    }

    /// Shows the selection under the name's lines past the item's box or
    /// hides it, and opens the bottom of the item's focus ring only while
    /// it shows.
    fn show_backdrop(&self, backdrop: &gtk::Box, shows: bool) {
        backdrop.set_child_visible(shows);
        if let Some(item_box) = self.item_box() {
            toggle_class(&item_box, WHOLE_NAME_CLASS, shows);
        }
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
