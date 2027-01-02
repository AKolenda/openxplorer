// SPDX-License-Identifier: AGPL-3.0-only
//! The icon view: tiles with an icon and up to two lines of name, the
//! compact list of small icons with their names beside them, or Windows
//! 11's Tiles and Content.
//!
//! Matches `.file-tile` in `v2.0.0:desktop/ui/style.css` ("Large icons": a 56
//! pixel icon in a 135 pixel cell) and the grid layout of `renderRows` in
//! `v2.0.0:desktop/ui/app.js`. The tiles zoom through the [`IconSize`] levels;
//! the window binds Explorer's four named sizes to Ctrl+Shift+1..4. The
//! compact layout is Dolphin's Compact view and Explorer's List layout
//! (VIEW-008): the same grid turned on its side, so the items fill columns
//! top to bottom and the view scrolls sideways. Small icons fill rows left
//! to right and scroll down, as Windows 11 lays them out: one line per
//! item, its 16-pixel icon left of its name, in columns 310 pixels apart
//! at 100%, leaving the rest of the width free. Tiles and Content
//! (VIEW-071) are the same grid with other cells: Tiles in as many columns
//! of 256-pixel tiles as fit, Content in one column of rows that span the
//! width, both scrolling down. A grouped folder's Tiles, Content and icon
//! sizes keep its groups, each under a heading as in Details
//! ([`GroupedSelection`]); Small icons and List keep their order alone.
//! [`IconView`] is the widget; it keeps its layout and the text size, and
//! fits its lines to its size.

mod grouped;
mod scroll_guard;

use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

pub(crate) use grouped::{CollapsedGroups, GroupSlot, GroupedSelection, SlotKind};

use crate::folder_view::cells::{self, CellLayout, CellOwners, ViewRows};
use crate::folder_view::details::GroupTitle;
use crate::folder_view::group_slots::{GroupTarget, RowHeights};
use ox_core::settings::IconSpacing;

pub(crate) use crate::folder_view::icon_size::{cell_size, cell_size_with_spacing, IconSize};
use crate::folder_view::icon_size::{
    compact_density_details_row, compact_density_heading_row, compact_density_tiles_row, compact_row,
    content_row, group_heading_row, spreads_across_pane, tiles_cell, CONTENT_ICON, TILES_ICON,
};
use crate::folder_view::row_reuse::RowModel;
use crate::text_size::TextSize;

/// The icon edge of the compact layout (Explorer's List uses small icons).
const COMPACT_ICON_SIZE: i32 = 16;

/// Pixels of the icon grid beside its items: its padding at the left and
/// right (`skin/folder-views.css`), 20 in every layout with columns.
const GRID_SIDE_PADDING: i32 = 12 + 8;

/// The icon grid's padding at the right in Small icons, and in the other
/// layouts with columns (`skin/folder-views.css`).
const SMALL_ICONS_RIGHT_PADDING: i32 = 8;
const GRID_RIGHT_PADDING: i32 = 12;

/// About a line of a tile's name, in pixels: a tile is as much shorter when
/// its name takes one line less.
const LEAST_NAME_LINE: i32 = 20;

/// The least a column of List is wide, in pixels.
const LEAST_LIST_COLUMN: i32 = 150;

/// The CSS class of the compact layout.
const COMPACT_CLASS: &str = "compact";

/// The CSS class of the Tiles layout.
pub(crate) const TILES_CLASS: &str = "tiles";

/// The CSS class of the Content layout.
pub(crate) const CONTENT_CLASS: &str = "content";

/// The CSS class of grouped icon sizes: a tile draws its padding, hover,
/// selection and focus on its own box, as Tiles does, so a heading row's
/// slots draw none of a tile's and are a line of title tall
/// (`skin/folder-views.css`, `theme/fonts.rs`).
pub(crate) const ICON_GROUPS_CLASS: &str = "icon-groups";

/// How the icon view lays its items out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GridLayout {
    /// Tiles of one icon size, in rows that scroll down.
    Icons(IconSize),
    /// Small icons with names beside them, in columns that scroll sideways.
    Compact,
    /// Explorer's Tiles: a 48-pixel icon with its name, type and size
    /// beside it, in rows that scroll down.
    Tiles,
    /// Explorer's Content: one row per item across the width, its name and
    /// type beside its icon and its date modified and size at the right.
    Content,
}

impl GridLayout {
    /// Whether the items fill columns top to bottom and the view scrolls
    /// sideways: List alone. Small icons fill rows, as in Windows 11.
    pub(crate) const fn flows_sideways(self) -> bool {
        matches!(self, GridLayout::Compact)
    }
}

/// The grouped model the grid shows, if any, shared with the cells'
/// [`ViewRows`].
type SharedGrouping = Rc<RefCell<Option<GroupedSelection>>>;

/// The registry the views' cells share, which every factory the icon view
/// builds registers its cells in.
struct TileRegistries {
    owners: Rc<CellOwners>,
    rows: ViewRows,
}

impl std::fmt::Debug for TileRegistries {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("TileRegistries").finish_non_exhaustive()
    }
}

impl TileRegistries {
    /// Cells for `layout`.
    fn factory(&self, layout: GridLayout) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        let (cell_layout, icon_pixels) = match layout {
            GridLayout::Icons(IconSize::SMALL) => (CellLayout::SmallIconItem, IconSize::SMALL.pixels()),
            GridLayout::Icons(size) => (CellLayout::IconTile, size.pixels()),
            GridLayout::Compact => (CellLayout::CompactItem, COMPACT_ICON_SIZE),
            GridLayout::Tiles => (CellLayout::Tile, TILES_ICON),
            GridLayout::Content => (CellLayout::ContentRow, CONTENT_ICON),
        };
        cells::connect_mapped_file_cells(&factory, cell_layout, icon_pixels, &self.owners, &self.rows);
        factory
    }
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::{GridLayout, IconSize, IconSpacing, SharedGrouping, TileRegistries};
    use crate::folder_view::details::GroupTitle;
    use crate::folder_view::first_layout::place_after_first_layout;
    use crate::text_size::TextSize;

    /// Private state of [`super::IconView`].
    pub(crate) struct IconView {
        /// Scrolls the grid; the view's only child. The grid must be the
        /// scroller's direct child: GTK then builds tiles only for the rows
        /// on screen.
        pub(super) scroller: gtk::ScrolledWindow,
        /// The tiles.
        pub(super) grid: gtk::GridView,
        /// The grid's own style: the width left free at the right of its
        /// columns ([`super::IconView::fit_lines`]).
        pub(super) spare_style: gtk::CssProvider,
        /// The padding at the right [`Self::spare_style`] gives the grid,
        /// or 0 while it gives none.
        pub(super) spare: Cell<i32>,
        /// Set by [`super::IconView::new`].
        pub(super) registries: OnceCell<TileRegistries>,
        /// How the items are laid out.
        pub(super) layout: Cell<GridLayout>,
        /// The last icon size, retained while the compact layout is shown.
        pub(super) icon_size: Cell<IconSize>,
        /// The text size, which sizes the cells too.
        pub(super) text_size: Cell<TextSize>,
        /// The icon grid spacing.
        pub(super) icon_spacing: Cell<IconSpacing>,
        /// The folder's selection model, while the view shows it.
        pub(super) items: RefCell<Option<gtk::MultiSelection>>,
        /// The model the grid shows, over the folder's own.
        pub(super) row_model: OnceCell<crate::folder_view::row_reuse::RowModel>,
        /// Names each item's group while the folder is grouped.
        pub(super) group_title: RefCell<Option<GroupTitle>>,
        /// The grid's model while it shows a grouped layout with headings.
        pub(super) grouping: SharedGrouping,
        /// The groups collapsed under their headings, which the folder
        /// model shares.
        pub(super) collapsed: RefCell<super::CollapsedGroups>,
        /// Keeps scrolls off tiles the grid has not laid out (#582).
        pub(super) scroll_guard: std::rc::Rc<super::scroll_guard::ScrollGuard>,
    }

    impl std::fmt::Debug for IconView {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter
                .debug_struct("IconView")
                .field("layout", &self.layout)
                .field("icon_size", &self.icon_size)
                .field("text_size", &self.text_size)
                .field("grouped", &self.group_title.borrow().is_some())
                .finish_non_exhaustive()
        }
    }

    impl Default for IconView {
        /// Large icons at the default text size, as a new window starts.
        fn default() -> Self {
            Self {
                scroller: gtk::ScrolledWindow::default(),
                grid: gtk::GridView::default(),
                spare_style: gtk::CssProvider::new(),
                spare: Cell::new(0),
                registries: OnceCell::new(),
                layout: Cell::new(GridLayout::Icons(IconSize::LARGE)),
                icon_size: Cell::new(IconSize::LARGE),
                text_size: Cell::new(TextSize::DEFAULT),
                icon_spacing: Cell::new(IconSpacing::Windows),
                items: RefCell::default(),
                row_model: OnceCell::new(),
                group_title: RefCell::default(),
                grouping: SharedGrouping::default(),
                collapsed: RefCell::default(),
                scroll_guard: std::rc::Rc::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for IconView {
        const NAME: &'static str = "OxIconView";
        type Type = super::IconView;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            // `GtkGridView` cannot be subclassed, so the view wraps its
            // scroller and gives it all of its own size.
            klass.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for IconView {
        fn constructed(&self) {
            self.parent_constructed();
            self.grid.add_css_class("files");
            #[expect(deprecated, reason = "GTK 4.14 offers no other way to style one widget")]
            self.grid
                .style_context()
                .add_provider(&self.spare_style, gtk::STYLE_PROVIDER_PRIORITY_USER + 10);
            self.grid.set_tab_behavior(gtk::ListTabBehavior::Item);
            super::cells::label_view(self.grid.upcast_ref());
            self.scroller.set_child(Some(&self.grid));
            crate::resting_scroll_bar::ignore_made_up_movement(&self.scroller);
            self.scroller.set_parent(&*self.obj());
            // Before the scroll guard, whose waiting scrolls come after.
            let view = self.obj().downgrade();
            place_after_first_layout(&self.grid, move || Some(view.upgrade()?.scroll_adjustment()));
            self.scroll_guard.watch(&self.grid);
            self.obj().fit_lines_to_size();
        }

        fn dispose(&self) {
            self.scroller.unparent();
        }
    }

    impl WidgetImpl for IconView {}
}

glib::wrapper! {
    /// The icon view: tiles of one [`IconSize`], or the compact list, in a
    /// scroller, in as many lines as its size holds.
    pub(crate) struct IconView(ObjectSubclass<imp::IconView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl IconView {
    /// An icon view of Large icons whose tiles are registered in
    /// `owners`. It shows no model until the window makes it the visible
    /// view.
    pub(crate) fn new(owners: &Rc<CellOwners>) -> Self {
        let view: Self = glib::Object::new();
        let grouping = Rc::clone(&view.imp().grouping);
        let registries = TileRegistries {
            owners: Rc::clone(owners),
            rows: ViewRows::new(Rc::new(move |slot| match grouping.borrow().as_ref() {
                Some(grouped) => grouped.item_at(slot),
                None => Some(slot),
            })),
        };
        let rows = registries.rows.clone();
        view.imp()
            .registries
            .set(registries)
            .expect("a new IconView has no registries yet");
        view.imp()
            .row_model
            .set(RowModel::new(
                view.grid(),
                owners,
                &rows,
                glib::clone!(
                    #[weak]
                    view,
                    #[upgrade_or_default]
                    move || view.tiles_that_fit()
                ),
            ))
            .expect("a new IconView has no rows' model yet");
        view.apply_layout(GridLayout::Icons(IconSize::LARGE));
        view.make_tiles();
        view
    }

    /// Collapses the groups `collapsed` names, which the folder model
    /// keeps for every view.
    pub(crate) fn share_collapsed_groups(&self, collapsed: &CollapsedGroups) {
        self.imp().collapsed.replace(Rc::clone(collapsed));
    }

    /// The grid of tiles, which holds the selection model and the keyboard
    /// focus.
    pub(crate) fn grid(&self) -> &gtk::GridView {
        &self.imp().grid
    }

    /// Shows the folder's `items`, or nothing.
    pub(crate) fn set_model(&self, items: Option<&gtk::MultiSelection>) {
        let imp = self.imp();
        if imp.items.borrow().as_ref() == items && self.row_model().shows_items() == items.is_some() {
            return;
        }
        imp.items.replace(items.cloned());
        self.show_model();
    }

    /// Keeps a grouped folder's groups in Tiles, Content and the icon
    /// sizes that fill rows, each under a
    /// heading `title` names, or shows no groups with `None` (VIEW-022).
    pub(crate) fn set_group_titles(&self, title: Option<GroupTitle>) {
        let grouped_now = title.is_some();
        let was_grouped = self.imp().group_title.replace(title).is_some();
        match self.grouped() {
            // Grouped anew: the groups may have moved.
            Some(grouped) if grouped_now => grouped.regroup(),
            _ if was_grouped || grouped_now => self.show_model(),
            _ => {}
        }
    }

    /// The grouped model the grid shows, while it shows a grouped layout
    /// with headings.
    pub(crate) fn grouped(&self) -> Option<GroupedSelection> {
        self.imp().grouping.borrow().clone()
    }

    /// The listing position of the item the grid's `slot` shows.
    pub(crate) fn item_at(&self, slot: u32) -> Option<u32> {
        match self.grouped() {
            Some(grouped) => grouped.item_at(slot),
            None => Some(slot),
        }
    }

    /// Moves to the item at the listing's `position` with `flags`,
    /// scrolling as `scroll` allows.
    pub(crate) fn scroll_to(
        &self,
        position: u32,
        flags: gtk::ListScrollFlags,
        scroll: Option<gtk::ScrollInfo>,
    ) {
        let slot = match self.grouped() {
            Some(grouped) => grouped.slot_of(position),
            None => Some(position),
        };
        if let Some(slot) = slot {
            self.scroll_to_slot(slot, flags, scroll);
        }
    }

    /// Whether the grid has laid out its tiles since they last changed:
    /// until then it has no rows for them and scrolls wait (#582).
    pub(crate) fn is_laid_out(&self) -> bool {
        self.imp().scroll_guard.is_laid_out()
    }

    /// Whether a scroll waits for the grid to lay out its tiles.
    #[cfg(test)]
    pub(crate) fn waits_to_scroll(&self) -> bool {
        self.imp().scroll_guard.waits()
    }

    /// Moves to the grid's `slot` with `flags`, scrolling as `scroll`
    /// allows: at once once the grid has laid out its tiles, else once it
    /// has, as GTK 4.18 must not scroll to a tile without a size (#582).
    pub(crate) fn scroll_to_slot(
        &self,
        slot: u32,
        flags: gtk::ListScrollFlags,
        scroll: Option<gtk::ScrollInfo>,
    ) {
        let imp = self.imp();
        self.row_model().reach(slot);
        imp.scroll_guard.scroll_to(&imp.grid, slot, flags, scroll);
    }

    /// Scrolls up to the heading of the group of the item at the
    /// listing's `position` when the item is in its group's first row and
    /// the heading is above the view, as Windows 11 keeps a group's
    /// heading in sight over its first row; Home so goes back to the top
    /// of the list (VIEW-022). Nothing while the view is not grouped, nor
    /// in grouped List, whose headings top columns that run sideways: there
    /// a group's lines of slots are columns on screen and the heading
    /// shares its first one with the first items, so the rows' heights say
    /// nothing of where it is, and List's scroll is the sideways one.
    pub(crate) fn show_heading_above(&self, position: u32) {
        let Some(grouped) = self.grouped().filter(|grouped| !grouped.is_list()) else {
            return;
        };
        let Some(layout) = grouped.layout() else {
            return;
        };
        let Some(group) = layout.group_of(position) else {
            return;
        };
        let (Some(heading), Some(row)) = (
            layout.row_of(GroupTarget::Heading(group)),
            layout.row_of(GroupTarget::Item(position)),
        ) else {
            return;
        };
        if row != heading + 1 {
            return;
        }
        let top = self.row_heights().top_of(&layout, heading);
        let adjustment = self.scroll_adjustment();
        if top < adjustment.value() {
            adjustment.set_value(top.max(adjustment.lower()));
        }
    }

    /// How tall a page of the view and its rows are, for Page Up and Page
    /// Down in grouped Tiles, Content and icon sizes.
    /// In Compact view (VIEW-067) the rows are as close as its stylesheet
    /// draws them (`theme/fonts.rs`).
    pub(crate) fn row_heights(&self) -> RowHeights {
        let text_size = self.imp().text_size.get();
        let page = self.scroll_adjustment().page_size();
        if let GridLayout::Icons(size) = self.layout() {
            // Compact view leaves the icon sizes' rows as they are.
            let spacing = self.imp().icon_spacing.get();
            return RowHeights {
                page,
                item: cell_size_with_spacing(size, text_size, spacing).height,
                heading: group_heading_row(text_size),
            };
        }
        let content = self.layout() == GridLayout::Content;
        let (item, heading) = match (self.in_compact_density(), content) {
            (false, true) => (content_row(text_size), group_heading_row(text_size)),
            (false, false) => (tiles_cell(text_size).height, group_heading_row(text_size)),
            (true, true) => (
                content_row(text_size),
                compact_density_heading_row(text_size, true),
            ),
            (true, false) => (
                compact_density_tiles_row(text_size),
                compact_density_heading_row(text_size, false),
            ),
        };
        RowHeights { page, item, heading }
    }

    /// Whether the window showing the view is in Compact view: it carries
    /// the class `window/compact_density.rs` sets.
    fn in_compact_density(&self) -> bool {
        self.root()
            .is_some_and(|root| root.has_css_class(crate::window::COMPACT_DENSITY_CLASS))
    }

    /// Whether the view shows the folder's items, for tests.
    #[cfg(test)]
    pub(crate) fn shows_items(&self) -> bool {
        self.row_model().shows_items()
    }

    /// The model the grid shows.
    fn row_model(&self) -> &RowModel {
        self.imp()
            .row_model
            .get()
            .expect("IconView::new makes the rows' model")
    }

    /// Has every item's tile in the grid, not only those on screen: a
    /// scroll position further down is about to be set.
    pub(crate) fn show_all_rows(&self) {
        self.row_model().show_rest();
    }

    /// How wide or tall the view is, or, before it is first shown, the
    /// stack it will be shown in.
    fn room(&self, orientation: gtk::Orientation) -> i32 {
        let own = self.imp().scroller.size(orientation);
        let stack = self.parent().map_or(0, |stack| stack.size(orientation));
        if own > 0 {
            own
        } else {
            stack
        }
    }

    /// How many tiles fill the view at least; `None` before it has a size.
    fn tiles_that_fit(&self) -> Option<u32> {
        let imp = self.imp();
        let text_size = imp.text_size.get();
        let width = self.room(gtk::Orientation::Horizontal);
        let height = self.room(gtk::Orientation::Vertical);
        if width <= 0 || height <= 0 {
            return None;
        }
        let line = LEAST_NAME_LINE;
        // How far apart the tiles are at least along the scroll, and how
        // much of the view they fill that way.
        let (tile, along) = match self.layout() {
            // A tile whose name takes one line of two is shorter.
            GridLayout::Icons(icon) => {
                let cell = cell_size_with_spacing(icon, text_size, imp.icon_spacing.get());
                (
                    if icon == IconSize::SMALL {
                        cell.height
                    } else {
                        cell.height - line
                    },
                    height,
                )
            }
            GridLayout::Tiles => (tiles_cell(text_size).height - line, height),
            GridLayout::Content => (content_row(text_size) - line, height),
            GridLayout::Compact => (LEAST_LIST_COLUMN, width),
        };
        let across = i32::try_from(imp.grid.max_columns()).ok()?;
        let down = along / tile.max(1) + 2;
        u32::try_from(across * down).ok()
    }

    /// Gives the grid the folder's items, grouped under headings while the
    /// folder is grouped and the layout shows groups.
    fn show_model(&self) {
        let imp = self.imp();
        let items = imp.items.borrow().clone();
        let title = imp.group_title.borrow().clone();
        let grouped = match (items.as_ref(), title) {
            // Every layout heads a grouped folder's groups, as Windows 11
            // does (VIEW-022, VIEW-071), List with each heading at the top
            // of its group's column.
            (Some(items), Some(title)) => {
                let collapsed = imp.collapsed.borrow().clone();
                let lines = imp.grid.max_columns();
                Some(if self.layout().flows_sideways() {
                    GroupedSelection::new_list(items, title, &collapsed, lines)
                } else {
                    GroupedSelection::new(items, title, &collapsed, lines)
                })
            }
            _ => None,
        };
        imp.grouping.replace(grouped.clone());
        crate::window::widget_tree::toggle_class(
            &imp.grid,
            crate::folder_view::details::GROUPED_CLASS,
            grouped.is_some(),
        );
        self.mark_icon_groups();
        // The grid makes as many tiles as its lines need.
        self.fit_lines();
        let shown = grouped.map(Cast::upcast::<gtk::SelectionModel>);
        let shown = shown.or_else(|| items.map(Cast::upcast));
        let rows = self.row_model();
        rows.show(shown.as_ref());
        if shown.is_some() && imp.grid.model().is_none() {
            imp.grid.set_model(Some(rows));
        }
        self.fit_lines();
    }

    /// Marks grouped icon sizes with [`ICON_GROUPS_CLASS`], whose tiles
    /// draw on their own boxes.
    fn mark_icon_groups(&self) {
        let imp = self.imp();
        // Every icon size above Small icons draws on its items' boxes, as
        // Windows 11's boxes hug the icon and its name in a taller row;
        // Small icons does so while grouped.
        let boxes = match self.layout() {
            GridLayout::Icons(IconSize::SMALL) => imp.grouping.borrow().is_some(),
            GridLayout::Icons(_) => true,
            GridLayout::Compact | GridLayout::Tiles | GridLayout::Content => false,
        };
        crate::window::widget_tree::toggle_class(&imp.grid, ICON_GROUPS_CLASS, boxes);
    }

    /// The adjustment of the scroll position: the horizontal one in List
    /// and Small icons, which scroll sideways, else the vertical one.
    pub(crate) fn scroll_adjustment(&self) -> gtk::Adjustment {
        let scroller = &self.imp().scroller;
        if self.layout().flows_sideways() {
            scroller.hadjustment()
        } else {
            scroller.vadjustment()
        }
    }

    /// What scrolls the grid.
    pub(crate) fn scroller(&self) -> gtk::ScrolledWindow {
        self.imp().scroller.clone()
    }

    /// Both adjustments of the scroller, down and sideways: the compact
    /// layout scrolls along the one, the icons along the other.
    pub(crate) fn both_scroll_adjustments(&self) -> [gtk::Adjustment; 2] {
        let scroller = &self.imp().scroller;
        [scroller.vadjustment(), scroller.hadjustment()]
    }

    /// How the items are laid out.
    pub(crate) fn layout(&self) -> GridLayout {
        self.imp().layout.get()
    }

    /// The icon size of the tiles, or of the last tiles shown while the
    /// view is compact, Tiles or Content.
    pub(crate) fn icon_size(&self) -> IconSize {
        self.imp().icon_size.get()
    }

    /// Restores a saved icon size without leaving the compact, Tiles or
    /// Content layout.
    pub(crate) fn set_icon_size(&self, size: IconSize) {
        self.imp().icon_size.set(size);
        if matches!(self.layout(), GridLayout::Icons(_)) {
            self.set_layout(GridLayout::Icons(size));
        }
    }

    /// Lays the items out as `layout`.
    pub(crate) fn set_layout(&self, layout: GridLayout) {
        if self.layout() == layout {
            return;
        }
        // The tiles of the old layout go first, so the grid makes the new
        // one's only once it knows how many fit: GTK otherwise fills every
        // tile the old layout had with the new cells and then throws most
        // of them away. The grid keeps its place, its selection and the
        // keyboard, which belong to the items and not to their cells.
        self.row_model().drop_kept_rows();
        self.imp().grid.set_factory(None::<&gtk::ListItemFactory>);
        self.apply_layout(layout);
        self.fit_lines();
        self.make_tiles();
    }

    /// Fills the grid's items with the cells of the layout.
    fn make_tiles(&self) {
        let imp = self.imp();
        let registries = imp
            .registries
            .get()
            .expect("IconView::new sets the registries first");
        imp.grid.set_factory(Some(&registries.factory(imp.layout.get())));
    }

    /// Sizes the cells for text of `size`.
    pub(crate) fn set_text_size(&self, size: TextSize) {
        self.imp().text_size.set(size);
        self.fit_lines();
    }

    /// Spaces icon cells according to `spacing`.
    pub(crate) fn set_icon_spacing(&self, spacing: IconSpacing) {
        if self.imp().icon_spacing.replace(spacing) != spacing {
            self.fit_lines();
        }
    }

    /// Gives the grid the lines its size holds at the current layout and
    /// text size: columns of tiles across its width (see
    /// [`super::icon_size::CellSize::columns_in`]), compact rows down its
    /// height, columns of Tiles across its width, or Content's one column.
    pub(crate) fn fit_lines(&self) {
        let imp = self.imp();
        let text_size = imp.text_size.get();
        let icon_spacing = imp.icon_spacing.get();
        let width = self.room(gtk::Orientation::Horizontal);
        let layout = imp.layout.get();
        let lines = match layout {
            _ if layout.flows_sideways() => {
                // Compact view packs List's items 21 pixels apart at 100%,
                // as Windows 11's (theme/fonts.rs); GTK stretches them to
                // share the column's height between the rows set here.
                let row = if self.in_compact_density() {
                    compact_density_details_row(text_size)
                } else {
                    compact_row(text_size)
                };
                let rows = self.room(gtk::Orientation::Vertical) / row.max(1);
                u32::try_from(rows.max(1)).unwrap_or(1)
            }
            GridLayout::Icons(size) => {
                cell_size_with_spacing(size, text_size, icon_spacing).columns_in(width - GRID_SIDE_PADDING)
            }
            GridLayout::Tiles => tiles_cell(text_size).columns_in(width - GRID_SIDE_PADDING),
            // List flows sideways above; Content is one column.
            GridLayout::Compact | GridLayout::Content => 1,
        };
        // The icon sizes and Tiles keep Windows 11's distance between
        // columns: the grid lays its columns out in only the width they
        // need, as GTK would spread them over all of it, and the rest stays
        // free at the right, as in Windows. The free width is padding of
        // the grid's own, not a margin or border (GTK picks a grid only
        // inside its padding box), so it is still the folder's blank
        // space: a right-click there opens the folder's menu, a click
        // clears the selection, a band starts and a drop lands, as in
        // Windows.
        let pitch = match layout {
            GridLayout::Icons(size) if size == IconSize::SMALL || !spreads_across_pane(icon_spacing) => {
                cell_size_with_spacing(size, text_size, icon_spacing).width
            }
            GridLayout::Tiles => tiles_cell(text_size).width,
            GridLayout::Icons(_) | GridLayout::Compact | GridLayout::Content => 0,
        };
        let spare = if pitch > 0 {
            let inner = width - GRID_SIDE_PADDING;
            let columns = (inner / pitch).max(1);
            (inner - columns * pitch).max(0)
        } else {
            0
        };
        let right = match layout {
            _ if spare == 0 => 0,
            GridLayout::Icons(IconSize::SMALL) => SMALL_ICONS_RIGHT_PADDING + spare,
            _ => GRID_RIGHT_PADDING + spare,
        };
        if imp.spare.replace(right) != right {
            let style = if right > 0 {
                format!("gridview {{ padding-right: {right}px; }}")
            } else {
                String::new()
            };
            imp.spare_style.load_from_string(&style);
        }
        if imp.grid.max_columns() != lines {
            imp.grid.set_max_columns(lines);
        }
        // Grouped, every row holds exactly as many slots as the groups are
        // laid out for.
        let grouped = self.grouped();
        let min_columns = if grouped.is_some() { lines } else { 1 };
        if imp.grid.min_columns() != min_columns {
            imp.grid.set_min_columns(min_columns);
        }
        if let Some(grouped) = grouped {
            grouped.set_columns(lines);
        }
    }

    /// Gives the grid `layout`'s CSS classes, orientation and cells.
    fn apply_layout(&self, layout: GridLayout) {
        let imp = self.imp();
        // List lays its groups out in columns, the others in rows.
        let regroups = imp.layout.replace(layout).flows_sideways() != layout.flows_sideways();
        for class in IconSize::css_classes().chain([COMPACT_CLASS, TILES_CLASS, CONTENT_CLASS]) {
            imp.grid.remove_css_class(class);
        }
        let (class, orientation) = match layout {
            GridLayout::Icons(size) => {
                imp.icon_size.set(size);
                let orientation = if layout.flows_sideways() {
                    gtk::Orientation::Horizontal
                } else {
                    gtk::Orientation::Vertical
                };
                (size.css_class(), orientation)
            }
            GridLayout::Compact => (COMPACT_CLASS, gtk::Orientation::Horizontal),
            GridLayout::Tiles => (TILES_CLASS, gtk::Orientation::Vertical),
            GridLayout::Content => (CONTENT_CLASS, gtk::Orientation::Vertical),
        };
        imp.grid.add_css_class(class);
        imp.grid.set_orientation(orientation);
        if regroups && imp.group_title.borrow().is_some() && imp.items.borrow().is_some() {
            self.show_model();
        }
        self.mark_icon_groups();
    }

    /// Keeps the lines at what the view's size holds.
    fn fit_lines_to_size(&self) {
        let scroller = &self.imp().scroller;
        for adjustment in [scroller.hadjustment(), scroller.vadjustment()] {
            adjustment.connect_page_size_notify(glib::clone!(
                #[weak(rename_to = view)]
                self,
                move |_| view.fit_lines_when_allocated()
            ));
        }
    }

    /// Fits the lines once GTK has finished allocating the view. The page
    /// size changes while GTK allocates the grid, and GTK ignores a resize
    /// the grid queues then, so a window that opened in the icon view kept
    /// one column.
    fn fit_lines_when_allocated(&self) {
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move || view.fit_lines()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    fn switching_the_icon_size_restyles_the_tiles() {
        let view = IconView::new(&CellOwners::new());
        let grid = view.grid();
        assert_eq!(view.icon_size(), IconSize::LARGE, "a new view shows Large icons");
        assert!(grid.has_css_class(IconSize::LARGE.css_class()));
        view.set_layout(GridLayout::Icons(IconSize::SMALL));
        assert_eq!(view.icon_size(), IconSize::SMALL);
        assert!(grid.has_css_class(IconSize::SMALL.css_class()));
        assert!(!grid.has_css_class(IconSize::LARGE.css_class()));
        view.set_layout(GridLayout::Compact);
        assert_eq!(
            view.icon_size(),
            IconSize::SMALL,
            "List keeps the previous icon size"
        );
        view.set_icon_size(IconSize::EXTRA_LARGE);
        assert_eq!(view.layout(), GridLayout::Compact);
        assert_eq!(view.icon_size(), IconSize::EXTRA_LARGE);
    }

    /// The compact layout fills columns top to bottom and scrolls sideways.
    ///
    /// parity: VIEW-008
    #[gtk::test]
    fn the_compact_layout_fills_columns_and_scrolls_sideways() {
        let view = IconView::new(&CellOwners::new());
        view.set_layout(GridLayout::Compact);
        let grid = view.grid();
        assert_eq!(grid.orientation(), gtk::Orientation::Horizontal);
        assert!(grid.has_css_class(COMPACT_CLASS));
        assert!(!grid.has_css_class(IconSize::LARGE.css_class()));
        assert_eq!(view.scroll_adjustment(), view.imp().scroller.hadjustment());
        view.set_layout(GridLayout::Icons(IconSize::LARGE));
        assert_eq!(grid.orientation(), gtk::Orientation::Vertical);
    }

    /// Tiles and Content scroll down, each with its own class, and keep the
    /// icon size the icons had; Content is one column.
    ///
    /// parity: VIEW-071
    #[gtk::test]
    fn tiles_and_content_scroll_down_and_keep_the_icon_size() {
        let view = IconView::new(&CellOwners::new());
        view.set_layout(GridLayout::Icons(IconSize::MEDIUM));
        let grid = view.grid();
        for (layout, class) in [
            (GridLayout::Tiles, TILES_CLASS),
            (GridLayout::Content, CONTENT_CLASS),
        ] {
            view.set_layout(layout);
            assert_eq!(grid.orientation(), gtk::Orientation::Vertical);
            assert!(grid.has_css_class(class));
            assert!(!grid.has_css_class(IconSize::MEDIUM.css_class()));
            assert_eq!(view.scroll_adjustment(), view.imp().scroller.vadjustment());
            assert_eq!(view.icon_size(), IconSize::MEDIUM);
        }
        assert_eq!(grid.max_columns(), 1, "Content is one column");
    }
}
