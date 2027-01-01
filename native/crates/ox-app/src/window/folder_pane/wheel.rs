// SPDX-License-Identifier: AGPL-3.0-only
//! What the wheel scrolls by rows in a folder pane (VIEW-077,
//! `folder_view/row_wheel.rs`): Details, the icon view's layouts and the
//! landing pages (Home, This PC and Network). Every folder, search results,
//! the Recycle Bin, archives and the Open and Save dialogs show their items
//! in one of the first two.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{glib, ListScrollFlags};

use crate::folder_view::cells::CellOwners;
use crate::folder_view::details::DetailsView;
use crate::folder_view::grid::{GridLayout, IconSize, IconView};
use crate::folder_view::row_wheel::{
    scroll_by_rows, Line, WheelView, EXTRA_LARGE_ROWS_PER_NOTCH, ROWS_PER_NOTCH,
};
use crate::window::widget_tree::{children, descendants};

use super::rows_of;

/// The classes of a landing page's lines that are no items: the sections'
/// headings and Home's column titles.
const PAGE_LINE_CLASSES: [&str; 2] = ["group-header", "home-list-header"];

/// Moves the views and the landing page by rows with the wheel. `let_go`
/// ends what still puts a view back at a scroll position.
pub(super) fn scroll_views_by_rows(
    details: &DetailsView,
    icon_view: &IconView,
    owners: &Rc<CellOwners>,
    landing_scroll: &gtk::ScrolledWindow,
    let_go: &Rc<dyn Fn()>,
) {
    let rows = DetailsRows {
        view: details.downgrade(),
        owners: Rc::clone(owners),
        let_go: Rc::clone(let_go),
    };
    scroll_by_rows(&details.scroller(), rows);
    let tiles = Tiles {
        view: icon_view.downgrade(),
        owners: Rc::clone(owners),
        let_go: Rc::clone(let_go),
    };
    scroll_by_rows(&icon_view.scroller(), tiles);
    scroll_by_rows(landing_scroll, PageLines(landing_scroll.downgrade()));
}

/// The place in its list of the first of `lines` of `items` each, worked
/// out from the first line that starts with an item, not a heading: `slot`
/// tells an item's place.
fn first_line(lines: &[Line], slot: impl Fn(&gtk::Widget) -> Option<u32>) -> Option<u32> {
    let items = items_in_a_line(lines);
    let (index, slot) = lines
        .iter()
        .enumerate()
        .find_map(|(index, line)| Some((index, slot(&line.first)?)))?;
    (slot / items).checked_sub(u32::try_from(index).ok()?)
}

/// How many items a full line of `lines` holds.
fn items_in_a_line(lines: &[Line]) -> u32 {
    lines.iter().map(|line| line.items).max().unwrap_or(1).max(1)
}

/// The rows of Details.
struct DetailsRows {
    view: glib::WeakRef<DetailsView>,
    owners: Rc<CellOwners>,
    let_go: Rc<dyn Fn()>,
}

impl WheelView for DetailsRows {
    fn area(&self) -> Option<gtk::Widget> {
        Some(rows_of(self.view.upgrade()?.column_view().upcast_ref()))
    }

    fn items(&self) -> Vec<gtk::Widget> {
        self.area()
            .map_or_else(Vec::new, |rows| children(&rows).collect())
    }

    fn adjustment(&self) -> Option<gtk::Adjustment> {
        Some(self.view.upgrade()?.vadjustment())
    }

    fn lines_per_notch(&self) -> u32 {
        ROWS_PER_NOTCH
    }

    fn lines_before(&self, lines: &[Line]) -> Option<u32> {
        let view = self.view.upgrade()?;
        first_line(lines, |row| {
            let position = self.owners.position_holding(&view, row.clone())?;
            match view.grouped() {
                Some(grouped) => grouped.slot_of(position),
                None => Some(position),
            }
        })
    }

    fn let_go(&self) {
        (self.let_go)();
    }

    fn scroll_up_to(&self, line: u32, _lines: &[Line]) {
        if let Some(view) = self.view.upgrade() {
            // Details keeps how far its columns are scrolled sideways.
            let down = gtk::ScrollInfo::new();
            down.set_enable_horizontal(false);
            view.scroll_to_row(line, ListScrollFlags::NONE, Some(down));
        }
    }
}

/// The rows, or columns, of the icon view.
struct Tiles {
    view: glib::WeakRef<IconView>,
    owners: Rc<CellOwners>,
    let_go: Rc<dyn Fn()>,
}

impl WheelView for Tiles {
    fn area(&self) -> Option<gtk::Widget> {
        Some(self.view.upgrade()?.grid().clone().upcast())
    }

    fn items(&self) -> Vec<gtk::Widget> {
        self.area()
            .map_or_else(Vec::new, |grid| children(&grid).collect())
    }

    fn adjustment(&self) -> Option<gtk::Adjustment> {
        Some(self.view.upgrade()?.scroll_adjustment())
    }

    fn lines_per_notch(&self) -> u32 {
        match self.view.upgrade().map(|view| view.layout()) {
            Some(GridLayout::Compact) => 1,
            Some(GridLayout::Icons(size)) if size.pixels() >= IconSize::EXTRA_LARGE.pixels() => {
                EXTRA_LARGE_ROWS_PER_NOTCH
            }
            _ => ROWS_PER_NOTCH,
        }
    }

    fn is_sideways(&self) -> bool {
        let view = self.view.upgrade();
        view.is_some_and(|view| view.layout().flows_sideways())
    }

    fn lines_before(&self, lines: &[Line]) -> Option<u32> {
        let view = self.view.upgrade()?;
        first_line(lines, |tile| {
            let position = self.owners.position_holding(&view, tile.clone())?;
            match view.grouped() {
                Some(grouped) => grouped.slot_of(position),
                None => Some(position),
            }
        })
    }

    fn let_go(&self) {
        (self.let_go)();
    }

    fn scroll_up_to(&self, line: u32, lines: &[Line]) {
        if let Some(view) = self.view.upgrade() {
            view.scroll_to_slot(line * items_in_a_line(lines), ListScrollFlags::NONE, None);
        }
    }
}

/// The lines of the landing page: its headings and its items, tiles or
/// rows.
struct PageLines(glib::WeakRef<gtk::ScrolledWindow>);

impl WheelView for PageLines {
    fn area(&self) -> Option<gtk::Widget> {
        self.0.upgrade().map(Cast::upcast)
    }

    fn items(&self) -> Vec<gtk::Widget> {
        let page = self.area();
        let widgets = page.map_or_else(Vec::new, |page| descendants::<gtk::Widget>(&page));
        let is_line = |widget: &gtk::Widget| {
            widget.is::<gtk::FlowBoxChild>()
                || PAGE_LINE_CLASSES.iter().any(|class| widget.has_css_class(class))
        };
        widgets
            .into_iter()
            .filter(|widget| widget.is_mapped() && is_line(widget))
            .collect()
    }

    fn adjustment(&self) -> Option<gtk::Adjustment> {
        Some(self.0.upgrade()?.vadjustment())
    }

    fn lines_per_notch(&self) -> u32 {
        ROWS_PER_NOTCH
    }

    fn lines_before(&self, _lines: &[Line]) -> Option<u32> {
        // The page makes all of its lines.
        Some(0)
    }
}
