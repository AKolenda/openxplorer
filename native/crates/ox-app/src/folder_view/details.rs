// SPDX-License-Identifier: AGPL-3.0-only
//! The details view: Name, Date modified, Type and Size columns, with
//! Folder path in place of Date modified while searching, and the columns
//! the user adds from the header's menu ([`column_choice`]).
//!
//! Matches the `.column-head` / `.file-row` grid in `v2.0.0:desktop/ui/style.css`
//! and `renderRows` / `applyColumnLayout` in `v2.0.0:desktop/ui/app.js`. Columns
//! start at the widths [`column_widths`] works out and sort by clicking
//! their headers; sizes are right-aligned under a left-aligned Size title.
//! [`DetailsView`] is the widget; it keeps its titles' sort arrows in step
//! with the sort order and reports the column widths once a resize
//! settles. [`column_fit`] fits and nudges columns from their titles;
//! [`column_text`] says what each column shows.

mod column_choice;
mod column_fit;
pub(crate) mod column_text;
mod group_headers;
mod select_all;

pub(crate) use group_headers::{GroupTitle, GROUPED_CLASS};

/// The rows' grouped model, if any, shared with the cells' position map.
type SharedGrouping = Rc<std::cell::RefCell<Option<GroupedSelection>>>;

/// The heading rows of the details view whose accessible name is bound to
/// their heading's title.
type HeadingTitles = Rc<std::cell::RefCell<Vec<(glib::WeakRef<gtk::ColumnViewRow>, glib::Binding)>>>;

/// Unbinds `row`'s name from a heading's title, and drops the bindings of
/// rows that are gone.
fn forget_heading_title(titles: &HeadingTitles, row: &gtk::ColumnViewRow) {
    titles.borrow_mut().retain(|(weak, binding)| {
        let keep = weak.upgrade().is_some_and(|bound| bound != *row);
        if !keep {
            binding.unbind();
        }
        keep
    });
}

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::format::DateStyle;
use ox_core::git::GitStatus;
use ox_core::settings::{ColumnWidth, ColumnWidths};

pub(crate) use column_choice::{chosen_from_keys, without_leading_name, FOLLOWING_NAME};
pub(crate) use column_text::shown_cell_text;

use crate::folder_view::cells::{self, CellLayout, CellOwners, ViewRows};
use crate::folder_view::column_keys;
use crate::folder_view::column_titles;
use crate::folder_view::column_widths;
use crate::folder_view::grid::{CollapsedGroups, GroupSlot, GroupedSelection};
use crate::folder_view::item::FileItem;
use crate::folder_view::model::{self, FolderModel};
use crate::folder_view::row_reuse::{file_of, RowModel};
use crate::folder_view::sorting::{SortColumn, SortDirection, SortOrder};
use crate::folder_view::tree::FolderTree;
use crate::window::widget_tree::toggle_class;

/// Icon edge in details rows: 16 pixels, as Windows 11 File Explorer's
/// (owner decision 2026-11-06; the web's `.name-cell svg` was 21).
const ROW_ICON_SIZE: i32 = 16;

/// How long column widths must stay unchanged before they are saved, so a
/// drag saves once instead of on every pixel.
const RESIZE_SETTLE: Duration = Duration::from_millis(500);

/// The signal a [`DetailsView`] emits once the column widths have stayed
/// unchanged for [`RESIZE_SETTLE`].
const COLUMNS_RESIZED: &str = "columns-resized";

/// The signal a [`DetailsView`] emits once the user dragged a column to
/// another place.
const COLUMNS_CHOSEN: &str = "columns-chosen";

/// The Name column's cells: the item's icon beside its name, after the
/// arrow of a folder that expands in `tree`, or a group's heading.
fn name_factory(owners: &Rc<CellOwners>, tree: &FolderTree, rows: &ViewRows) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    cells::connect_mapped_file_cells(&factory, CellLayout::DetailsRow, ROW_ICON_SIZE, owners, rows);
    cells::connect_expanders(&factory, tree);
    factory
}

/// The CSS class of a column's cell in a group's heading row, which
/// carries the heading's line on across the column.
const HEADING_RULE_CLASS: &str = "group-rule";

/// The cells of the Date modified, Folder path, Type or Size column: one
/// dim label, registered in `owners`, which dims the cells of cut items.
/// Dates are written in the style `dates` holds when a cell is bound.
fn text_factory(
    column: SortColumn,
    owners: &Rc<CellOwners>,
    dates: &Rc<Cell<DateStyle>>,
    rows: &ViewRows,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let setup_owners = Rc::clone(owners);
    let rows = rows.clone();
    factory.connect_setup(move |factory, object| {
        let label = cells::dim_cell_text();
        if column == SortColumn::Size {
            // `.file-row .size-cell{text-align:right}`
            label.set_xalign(1.0);
        }
        let list_item = cells::as_list_item(object);
        list_item.set_child(Some(&label));
        setup_owners.register_mapped(&label, list_item, factory, &rows);
        cells::show_row_tooltip(
            &label,
            &setup_owners,
            column_text::cell_tooltip(column),
            cells::TooltipCell::Column,
        );
    });
    let bind_owners = Rc::clone(owners);
    let dates = Rc::clone(dates);
    factory.connect_bind(move |_, object| {
        let list_item = cells::as_list_item(object);
        let label = list_item.child().and_downcast::<gtk::Inscription>();
        let is_heading = list_item.item().is_some_and(|item| item.is::<GroupSlot>());
        if let Some(label) = label.as_ref() {
            label.set_visible(true);
            if is_heading {
                // A heading's row: the line goes on across the column.
                label.set_text(None);
                CellOwners::unstyle_cell(label);
                list_item.set_selectable(false);
                list_item.set_activatable(false);
            } else {
                list_item.set_selectable(true);
                list_item.set_activatable(true);
            }
            toggle_class(label, HEADING_RULE_CLASS, is_heading);
            if column == SortColumn::GitStatus {
                show_git_status_class(label, None);
            }
        }
        if let (Some(item), Some(label)) = (cells::bound_item(list_item), label) {
            label.set_text(Some(&shown_cell_text(
                column,
                &item,
                dates.get(),
                bind_owners.counts_items(),
            )));
            bind_owners.style_cell(&label, &item);
            if column == SortColumn::GitStatus {
                show_git_status_class(&label, item.git_status());
            }
            if column == SortColumn::Size {
                column_text::request_item_count(&label, &item, &bind_owners);
            }
        }
    });
    factory
}

/// Marks a Git status cell with the class of `status` (`git-modified`
/// and the like, coloured by folder-views.css), and no other.
fn show_git_status_class(label: &impl IsA<gtk::Widget>, status: Option<GitStatus>) {
    for other in GitStatus::ALL {
        toggle_class(label, &format!("git-{}", other.key()), Some(other) == status);
    }
}

/// What the columns' cells share: the registry they are kept in, how dates
/// are written, the folders that expand, and the map from the rows to the
/// listing, which lists group headings among the items while grouped.
struct CellContext {
    owners: Rc<CellOwners>,
    dates: Rc<Cell<DateStyle>>,
    /// The day relative dates were last written from (year, month, day).
    dates_day: Cell<Option<(i32, i32, i32)>>,
    tree: FolderTree,
    rows: ViewRows,
}

impl std::fmt::Debug for CellContext {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CellContext")
            .field("dates", &self.dates)
            .finish_non_exhaustive()
    }
}

impl CellContext {
    /// The factory of `column`'s cells.
    fn factory(&self, column: SortColumn) -> gtk::SignalListItemFactory {
        match column {
            SortColumn::Name => name_factory(&self.owners, &self.tree, &self.rows),
            _ => text_factory(column, &self.owners, &self.dates, &self.rows),
        }
    }
}

/// The least a Details row is tall, in pixels, but in Compact view.
const LEAST_ROW: i32 = 26;

/// The least a Details row is tall in Compact view.
const LEAST_COMPACT_ROW: i32 = 18;

/// How many rows fill `list` at least, or the window while `list` has no
/// size; `None` before the window has one.
fn rows_that_fit(list: &gtk::ColumnView) -> Option<u32> {
    let root = list.root();
    let height = match list.height() {
        0 => root.as_ref().map_or(0, WidgetExt::height),
        height => height,
    };
    let compact = root.is_some_and(|root| root.has_css_class(crate::window::COMPACT_DENSITY_CLASS));
    let row = if compact { LEAST_COMPACT_ROW } else { LEAST_ROW };
    (height > 0)
        .then(|| u32::try_from(height / row + 2).ok())
        .flatten()
}

/// Today's date on the clock the date cells and groups count from.
fn today() -> Option<(i32, i32, i32)> {
    crate::folder_view::groups::local_now().map(|now| now.ymd())
}

/// A resizable column showing `column`, sorted by its header.
fn new_view_column(column: SortColumn, cells: &CellContext) -> gtk::ColumnViewColumn {
    let factory = cells.factory(column);
    let view_column = gtk::ColumnViewColumn::new(Some(column.label()), Some(factory));
    view_column.set_id(Some(column.as_str()));
    view_column.set_resizable(true);
    view_column.set_sorter(Some(&model::column_sorter(column)));
    view_column
}

/// The details columns a window has room for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DetailsColumns {
    /// Name, Date modified (or Folder path), Type and Size.
    #[default]
    All,
    /// Name and Size only, in a compact window (the 680-pixel rules in
    /// `style.css` hide Date modified and Type); a search keeps Name and
    /// Folder path.
    NameAndSize,
}

/// What the view lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DetailsListing {
    /// A folder's items.
    #[default]
    Folder,
    /// The results of a search, which show Folder path in place of Date
    /// modified (`columnFields` in app.js, VIEW-042).
    SearchResults,
    /// The Recycle Bin's items, which show Original location and Date
    /// deleted in place of Date modified (VIEW-062).
    RecycleBin,
}

/// Whether `listing` has `column` at all, whatever the room.
pub(crate) fn lists_column(listing: DetailsListing, column: SortColumn) -> bool {
    match column {
        // Colour tags, only while they are on.
        SortColumn::Tags => ox_core::tags::enabled(),
        // The Recycle Bin shows Date modified too, after its own columns,
        // as Windows 11 does.
        SortColumn::Modified => matches!(listing, DetailsListing::Folder | DetailsListing::RecycleBin),
        SortColumn::FolderPath => matches!(listing, DetailsListing::SearchResults),
        SortColumn::OriginalLocation | SortColumn::Deleted => matches!(listing, DetailsListing::RecycleBin),
        SortColumn::GitStatus => matches!(listing, DetailsListing::Folder),
        _ => true,
    }
}

/// Whether settings save `column`'s width while the view lists
/// `listing`: of the columns sharing a saved width, the listing's own
/// (Date deleted in the Recycle Bin, which lists Date modified too), else
/// the one the listing has, else the first.
fn saves_width(column: SortColumn, listing: DetailsListing) -> bool {
    let shared = column_widths::settings_column(column);
    let sharing = || {
        SortColumn::ALL
            .into_iter()
            .filter(move |other| column_widths::settings_column(*other) == shared)
    };
    let owner = sharing()
        .find(|other| *other != SortColumn::Modified && lists_column(listing, *other))
        .or_else(|| sharing().find(|other| lists_column(listing, *other)))
        .or_else(|| sharing().next());
    owner == Some(column)
}

/// Whether `column` is shown in a window with room for `columns` while it
/// lists `listing` (the `.searching` rules of `style.css` included), when
/// the user chose to show the columns in `chosen`; Git status shows only
/// while `in_git` says the folder is in a Git repository.
fn is_column_shown(
    column: SortColumn,
    columns: DetailsColumns,
    listing: DetailsListing,
    chosen: &[SortColumn],
    in_git: bool,
) -> bool {
    let is_roomy = matches!(columns, DetailsColumns::All);
    let is_search = matches!(listing, DetailsListing::SearchResults);
    lists_column(listing, column)
        && match column {
            SortColumn::Name | SortColumn::FolderPath | SortColumn::OriginalLocation => true,
            SortColumn::Deleted => is_roomy,
            SortColumn::GitStatus => is_roomy && in_git,
            _ if !chosen.contains(&column) => false,
            SortColumn::Size => is_roomy || !is_search,
            _ => is_roomy,
        }
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};
    use std::sync::OnceLock;

    use gtk::glib;
    use gtk::glib::subclass::Signal;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::{DetailsColumns, DetailsListing, COLUMNS_CHOSEN, COLUMNS_RESIZED};
    use crate::folder_view::first_layout::place_after_first_layout;
    use crate::folder_view::sorting::SortColumn;

    /// Private state of [`super::DetailsView`].
    #[derive(Default)]
    pub(crate) struct DetailsView {
        /// Scrolls the column view; the view's only child. The column view
        /// must be the scroller's direct child: GTK then builds rows only
        /// for the part of the list on screen.
        pub(super) scroller: gtk::ScrolledWindow,
        /// The scroll bar under the list while its columns are wider than
        /// the view, always shown then, not only under the pointer
        /// as the scroller's own overlay bar would.
        pub(super) columns_scrollbar: gtk::Scrollbar,
        /// The rows and their column titles.
        pub(super) column_view: gtk::ColumnView,
        /// The pending report of settled column widths, restarted by every
        /// width change. A `RefCell`, as a `Cell` of a type that is not
        /// `Copy` cannot be debug-printed.
        pub(super) resize_timer: RefCell<Option<glib::SourceId>>,
        /// Each column's title; set by [`super::DetailsView::new`].
        pub(super) titles: OnceCell<super::column_titles::ColumnTitles>,
        /// The check box before the Name title that selects every item
        /// or none (SEL-014).
        pub(super) select_all: OnceCell<gtk::CheckButton>,
        /// The columns the window has room for.
        pub(super) columns: Cell<DetailsColumns>,
        /// Whether the view lists a folder or search results.
        pub(super) listing: Cell<DetailsListing>,
        /// The columns the user chose to show after Name, in their order.
        pub(super) chosen: RefCell<Vec<SortColumn>>,
        /// Whether the folder shown is in a Git repository whose status
        /// is known, which shows the Git status column.
        pub(super) in_git: Cell<bool>,
        /// Set while the view puts its own columns in order, which is not
        /// the user reordering them.
        pub(super) arranging: Cell<bool>,
        /// Size's narrowest width when the view was last laid out, so a
        /// new font or text size is noticed ([`super::DetailsView::fit_size_to_its_font`]).
        pub(super) size_minimum: Cell<u32>,
        /// How many times its 100% size the list's text is drawn, which
        /// widens the default column widths; 0 until a text size is set,
        /// which counts as 1 ([`super::DetailsView::text_scale`]).
        pub(super) text_scale: Cell<f64>,
        /// Whether Name starts at Windows' width rather than filling the
        /// room ([`super::DetailsView::set_name_starts_at_windows_width`]).
        pub(super) name_windows_width: Cell<bool>,
        /// What the cells share, set by [`super::DetailsView::new`].
        pub(super) cells: OnceCell<super::CellContext>,
        /// The folder's selection model, while the view shows it.
        pub(super) items: RefCell<Option<gtk::MultiSelection>>,
        /// The model the rows show, over the folder's own.
        pub(super) row_model: OnceCell<crate::folder_view::row_reuse::RowModel>,
        /// Names each item's group while the folder is grouped.
        pub(super) group_title: RefCell<Option<super::GroupTitle>>,
        /// The rows' model while the folder is grouped, shared with the
        /// cells' position map.
        pub(super) grouping: super::SharedGrouping,
        /// The groups collapsed under their headings, which the folder
        /// model shares.
        pub(super) collapsed: RefCell<super::CollapsedGroups>,
        /// The rows bound now, whose descriptions a screen reader hears
        /// ([`super::DetailsView::describe_bound_rows`]).
        /// Keyed by the row's address: a bind looks its row up rather
        /// than walking every bound row, which made binding a folder's
        /// rows quadratic.
        pub(super) bound_rows: RefCell<std::collections::HashMap<usize, glib::WeakRef<gtk::ColumnViewRow>>>,
    }

    impl std::fmt::Debug for DetailsView {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter
                .debug_struct("DetailsView")
                .field("columns", &self.columns)
                .field("listing", &self.listing)
                .field("grouped", &self.group_title.borrow().is_some())
                .finish_non_exhaustive()
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DetailsView {
        const NAME: &'static str = "OxDetailsView";
        type Type = super::DetailsView;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for DetailsView {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    Signal::builder(COLUMNS_RESIZED).build(),
                    Signal::builder(COLUMNS_CHOSEN).build(),
                ]
            })
        }

        fn constructed(&self) {
            self.parent_constructed();
            let column_view = &self.column_view;
            column_view.add_css_class("files");
            column_view.set_show_row_separators(false);
            column_view.set_show_column_separators(false);
            // Titles are dragged to reorder the columns (VIEW-034).
            column_view.set_reorderable(true);
            column_view.set_tab_behavior(gtk::ListTabBehavior::Item);
            self.scroller.set_child(Some(column_view));
            crate::resting_scroll_bar::ignore_made_up_movement(&self.scroller);
            self.scroller.set_parent(&*self.obj());
            let adjustment = self.scroller.vadjustment();
            place_after_first_layout(column_view, move || Some(adjustment.clone()));
            self.add_columns_scrollbar();
        }

        fn dispose(&self) {
            self.obj().cancel_resize_report();
            // The rows go first, while every column and header is still
            // there to take its cells back: the column view lets go of
            // its columns only when it is finalized, which may come later
            // than its window (a task holding the window ends after it
            // closed), and GTK 4.22 was seen to crash there removing a
            // column's cells.
            self.column_view.set_header_factory(None::<&gtk::ListItemFactory>);
            self.column_view.set_model(None::<&gtk::SelectionModel>);
            self.scroller.unparent();
            self.columns_scrollbar.unparent();
            // A column titles' menu still open goes with the view.
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl DetailsView {
        /// Puts the columns' scroll bar under the list, on the scroller's
        /// horizontal adjustment, in place of the scroller's own bar, and
        /// shows it only while the columns are wider than the view.
        fn add_columns_scrollbar(&self) {
            let bar = &self.columns_scrollbar;
            let adjustment = self.scroller.hadjustment();
            bar.set_orientation(gtk::Orientation::Horizontal);
            bar.set_adjustment(Some(&adjustment));
            bar.add_css_class("columns-scrollbar");
            bar.set_visible(false);
            bar.set_parent(&*self.obj());
            self.scroller.set_hscrollbar_policy(gtk::PolicyType::External);
            // Shown or hidden after the layout that changed the room, as a
            // widget may not change what it shows while it is laid out.
            let bar = bar.downgrade();
            // A view that is not on screen, such as the pane of a tab in
            // the background, has no room to measure and keeps its bar as
            // it was.
            let follow = move |adjustment: &gtk::Adjustment| {
                if adjustment.page_size() <= 0.0 {
                    return;
                }
                let overflows = adjustment.upper() > adjustment.page_size() + 0.5;
                let bar = bar.clone();
                glib::idle_add_local_once(move || {
                    let Some(bar) = bar.upgrade() else { return };
                    let on_screen = bar.parent().is_some_and(|view| view.is_mapped());
                    if on_screen && bar.is_visible() != overflows {
                        bar.set_visible(overflows);
                    }
                });
            };
            adjustment.connect_changed(follow.clone());
            adjustment.connect_notify_local(Some("page-size"), move |adjustment, _| follow(adjustment));
        }
    }

    // `GtkColumnView` cannot be subclassed, so the view wraps its scroller
    // and gives it all of its own size, as a `GtkBinLayout` would; the
    // view lays it out itself to see each new layout.
    impl WidgetImpl for DetailsView {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            // The columns' scroll bar lies over the list, so the view asks
            // for no more room than the list.
            self.scroller.measure(orientation, for_size)
        }

        /// A new font or text size lays the view out again, with its
        /// styles applied: once Size's text has a new width, Size is fitted
        /// to it after this layout.
        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            // The list keeps the view's whole height whether the bar shows
            // or not: a list whose height changed would be scrolled again
            // to keep its rows in place, moving a pane that was scrolled
            // while it was hidden. The bar lies over its bottom edge, as
            // the scroller's own bar did, but stays shown.
            self.scroller.allocate(width, height, baseline, None);
            let bar = &self.columns_scrollbar;
            if bar.is_visible() {
                let bar_height = bar.measure(gtk::Orientation::Vertical, width).1.min(height);
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "a widget is far narrower than 2^24 pixels"
                )]
                let top = (height - bar_height) as f32;
                let below = gtk::gsk::Transform::new().translate(&gtk::graphene::Point::new(0.0, top));
                bar.allocate(width, bar_height, -1, Some(below));
            }
            // The column titles' menu is a popover of this view.
            let children = std::iter::successors(self.obj().first_child(), WidgetExt::next_sibling);
            for popover in children.filter_map(|child| child.downcast::<gtk::Popover>().ok()) {
                popover.present();
            }
            let minimum = self.obj().size_minimum();
            let old = self.size_minimum.replace(minimum);
            if old != minimum {
                let view = self.obj().downgrade();
                glib::idle_add_local_once(move || {
                    if let Some(view) = view.upgrade() {
                        view.follow_size_font(old);
                    }
                });
            }
        }
    }
}

glib::wrapper! {
    /// The details view: a column view of the folder's items in a
    /// scroller, sorted by its column titles.
    pub(crate) struct DetailsView(ObjectSubclass<imp::DetailsView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl DetailsView {
    /// A details view over `model` whose cells are registered in
    /// `owners`. It completes the model's sorter and sorts by Name
    /// ascending, but shows no model until the window makes it the visible
    /// view.
    pub(crate) fn new(model: &FolderModel, owners: &Rc<CellOwners>) -> Self {
        let view: Self = glib::Object::new();
        view.imp().collapsed.replace(Rc::clone(model.collapsed_groups()));
        let column_view = view.column_view();
        let grouping = Rc::clone(&view.imp().grouping);
        let cells = CellContext {
            owners: Rc::clone(owners),
            dates: Rc::default(),
            dates_day: Cell::new(today()),
            tree: model.tree().clone(),
            rows: ViewRows::new(Rc::new(move |row| match grouping.borrow().as_ref() {
                Some(grouped) => grouped.item_at(row),
                None => Some(row),
            })),
        };
        for column in SortColumn::ALL {
            column_view.append_column(&new_view_column(column, &cells));
        }
        view.imp()
            .row_model
            .set(RowModel::new(
                column_view,
                owners,
                &cells.rows,
                glib::clone!(
                    #[weak]
                    column_view,
                    #[upgrade_or_default]
                    move || rows_that_fit(&column_view)
                ),
            ))
            .expect("DetailsView::new makes the rows' model once");
        view.imp()
            .titles
            .set(column_titles::ColumnTitles::new(column_view))
            .expect("DetailsView::new reads the titles once");
        view.imp().chosen.replace(column_choice::default_chosen());
        // The listings' own columns follow Name from the start, before the
        // first change of the chosen columns arranges them.
        view.arrange_columns();
        view.imp()
            .cells
            .set(cells)
            .expect("DetailsView::new sets the cells' context once");
        view.apply_column_widths(None);
        view.show_fitting_columns();
        view.watch_column_widths();
        if let Some(sorter) = column_view.sorter() {
            model.attach_column_sorter(&sorter);
        }
        model.tree().mark_arrows_on(column_view);
        view.add_sort_carets();
        view.add_select_all(model.selection());
        view.install_column_fit();
        view.follow_column_drags();
        column_keys::make_titles_keyboard_operable(&view);
        view.describe_rows(model);
        view.sort_by(SortOrder::DEFAULT);
        view
    }

    /// Names each row after its item and tells screen readers how many
    /// rows the folder has, drawn or not (`aria-label` and
    /// `aria-rowcount` in `renderRows`).
    fn describe_rows(&self, model: &FolderModel) {
        let column_view = self.column_view();
        cells::label_view(column_view.upcast_ref());
        // Its list of rows takes the keyboard while there is no row, and a
        // screen reader reads it on its own: it is named the same.
        let rows = std::iter::successors(column_view.first_child(), WidgetExt::next_sibling)
            .find(ObjectExt::is::<gtk::ListView>);
        if let Some(rows) = rows {
            rows.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
                cells::ITEMS_VIEW_NAME,
            ))]);
        }
        let rows = gtk::SignalListItemFactory::new();
        // A heading row's name follows its heading's title: the grouped
        // model retitles a heading in place when the groups change, and GTK
        // does not bind the row again for the same object.
        let titles: HeadingTitles = Rc::default();
        let unbind_titles = Rc::clone(&titles);
        let owners = Rc::clone(&self.cells().owners);
        let view = self.downgrade();
        rows.connect_bind(move |_, object| {
            if let Some(row) = object.downcast_ref::<gtk::ColumnViewRow>() {
                forget_heading_title(&titles, row);
                let item = row.item();
                if let Some(view) = view.upgrade() {
                    view.note_bound_row(row);
                    // A heading's row, or one bound again to a heading
                    // after a file, has no description: GTK reuses rows,
                    // and a heading was heard with the file's details.
                    view.describe_row(row);
                }
                if let Some(item) = file_of(item.clone()).as_ref() {
                    // Named as the Name column shows it, without a hidden
                    // extension.
                    owners.name_detail_row(row, item);
                    row.set_selectable(true);
                    row.set_activatable(true);
                } else if let Some(heading) = item.and_downcast_ref::<GroupSlot>() {
                    // A heading takes the keyboard, but is neither
                    // selected nor opened.
                    let title = heading
                        .bind_property("text", row, "accessible-label")
                        .sync_create()
                        .build();
                    titles.borrow_mut().push((row.downgrade(), title));
                    row.set_selectable(false);
                    row.set_activatable(false);
                }
            }
        });
        let view = self.downgrade();
        rows.connect_unbind(move |_, object| {
            if let Some(row) = object.downcast_ref::<gtk::ColumnViewRow>() {
                forget_heading_title(&unbind_titles, row);
                row.set_accessible_description("");
                if let Some(view) = view.upgrade() {
                    view.forget_bound_row(row);
                }
            }
        });
        column_view.set_row_factory(Some(&rows));
        self.cells().owners.set_detail_row_factory(&rows);
        // What a row says follows the columns shown, their order, the date
        // style and the item counts, as its cells do, not only when GTK
        // binds it again.
        let view = self.downgrade();
        column_view.columns().connect_items_changed(move |_, _, _, _| {
            if let Some(view) = view.upgrade() {
                view.describe_bound_rows();
            }
        });
        for (_, view_column) in self.view_columns() {
            let view = self.downgrade();
            view_column.connect_visible_notify(move |_| {
                if let Some(view) = view.upgrade() {
                    view.describe_bound_rows();
                }
            });
        }
        model.selection().connect_items_changed(glib::clone!(
            #[weak]
            column_view,
            move |selection, _, _, _| {
                let count = i32::try_from(selection.n_items()).unwrap_or(i32::MAX);
                let columns = column_view
                    .columns()
                    .iter::<gtk::ColumnViewColumn>()
                    .filter_map(Result::ok)
                    .filter(gtk::ColumnViewColumn::is_visible)
                    .count();
                column_view.update_relation(&[
                    gtk::accessible::Relation::RowCount(count),
                    gtk::accessible::Relation::ColCount(i32::try_from(columns).unwrap_or(i32::MAX)),
                ]);
            }
        ));
    }

    /// The column view, which holds the selection model, the sorter and
    /// the keyboard focus.
    pub(crate) fn column_view(&self) -> &gtk::ColumnView {
        &self.imp().column_view
    }

    /// What scrolls the column view.
    pub(crate) fn scroller(&self) -> gtk::ScrolledWindow {
        self.imp().scroller.clone()
    }

    /// The adjustment of the vertical scroll position.
    pub(crate) fn vadjustment(&self) -> gtk::Adjustment {
        self.imp().scroller.vadjustment()
    }

    /// What a screen reader hears after an item's name: the other columns
    /// shown, in the order shown, each after its title ("Date modified:
    /// 9/14/2026 09:30, Type: Text Document, Size: 1 KB"), leaving out
    /// empty cells. Orca heard only the name, while the list shows its
    /// type, size and date beside it.
    pub(crate) fn row_description(&self, item: &FileItem) -> String {
        let dates = self.date_style();
        let counts = self.counts_items();
        self.column_order()
            .into_iter()
            .filter(|column| *column != SortColumn::Name)
            .filter_map(|column| {
                let view_column = self.column(column).filter(gtk::ColumnViewColumn::is_visible)?;
                let text = shown_cell_text(column, item, dates, counts);
                let text = text.trim();
                if text.is_empty() {
                    return None;
                }
                let title = view_column.title().unwrap_or_default();
                Some(ox_core::i18n::format_message(
                    "{column}: {value}",
                    &[("column", title.as_str()), ("value", text)],
                ))
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Gives `row` what a screen reader hears after its name: its item's
    /// other columns ([`Self::row_description`]), or nothing for a group's
    /// heading.
    fn describe_row(&self, row: &gtk::ColumnViewRow) {
        let description = file_of(row.item())
            .map(|item| self.row_description(&item))
            .unwrap_or_default();
        row.set_accessible_description(&description);
    }

    /// Describes every row bound now again ([`Self::describe_row`]): the
    /// columns shown, their order, the date style or the item counts
    /// changed, which redraws the cells without binding the rows again, so
    /// a screen reader heard the old columns and dates ("Today at …" after
    /// midnight) until a row was reused.
    fn describe_bound_rows(&self) {
        let rows: Vec<gtk::ColumnViewRow> = {
            let mut kept = self.imp().bound_rows.borrow_mut();
            // Rows GTK freed without unbinding them go, so the map stays
            // as small as the rows on screen.
            kept.retain(|_, row| row.upgrade().is_some());
            kept.values().filter_map(glib::WeakRef::upgrade).collect()
        };
        for row in &rows {
            self.describe_row(row);
        }
    }

    /// Keeps `row`, just bound, among the rows [`Self::describe_bound_rows`]
    /// describes again.
    fn note_bound_row(&self, row: &gtk::ColumnViewRow) {
        let mut rows = self.imp().bound_rows.borrow_mut();
        // A row that went away without being unbound leaves an entry that
        // no longer upgrades; its address may come back for a new row.
        rows.insert(bound_row_key(row), row.downgrade());
    }

    /// Forgets `row`, unbound.
    fn forget_bound_row(&self, row: &gtk::ColumnViewRow) {
        self.imp().bound_rows.borrow_mut().remove(&bound_row_key(row));
    }

    /// The descriptions of the rows bound now, a file's with its name, a
    /// heading's with `None`, for tests.
    #[cfg(test)]
    pub(crate) fn bound_row_descriptions(&self) -> Vec<(Option<String>, String)> {
        let rows: Vec<gtk::ColumnViewRow> = self
            .imp()
            .bound_rows
            .borrow()
            .values()
            .filter_map(glib::WeakRef::upgrade)
            .collect();
        rows.iter()
            .map(|row| {
                let name = file_of(row.item()).map(|item| item.entry().name.clone());
                (name, row.accessible_description().to_string())
            })
            .collect()
    }

    /// What `column` shows for the first `limit` items the view lists.
    pub(crate) fn cell_texts(&self, column: SortColumn, limit: u32) -> Vec<String> {
        let Some(items) = self.row_model().items() else {
            return Vec::new();
        };
        (0..items.n_items().min(limit))
            .filter_map(|position| items.item(position).and_downcast::<FileItem>())
            .map(|item| shown_cell_text(column, &item, self.date_style(), self.counts_items()))
            .collect()
    }

    /// The room a fitted Name keeps for the item check boxes before the
    /// icons, besides the icon's own: none while items have no boxes.
    pub(crate) fn name_check_room(&self) -> f64 {
        let context = self.cells();
        if context.owners.shows_item_checks() {
            cells::row_check_room(context.tree.is_expandable())
        } else {
            0.0
        }
    }

    /// The cells' shared context, which `new` sets.
    fn cells(&self) -> &CellContext {
        self.imp()
            .cells
            .get()
            .expect("DetailsView::new sets the cells' context")
    }

    /// How dates are written.
    pub(crate) fn date_style(&self) -> DateStyle {
        self.cells().dates.get()
    }

    /// Writes dates in `style` (VIEW-004), redrawing the date cells
    /// shown.
    pub(crate) fn set_date_style(&self, style: DateStyle) {
        if self.cells().dates.replace(style) != style {
            self.redraw_dates();
        }
    }

    /// Writes relative dates from the new day once the day has changed
    /// since they were written: "Today at …" becomes "Yesterday at …" at
    /// midnight without the folder being opened again (VIEW-022). On the
    /// same day, or with dates written in full, nothing is drawn again.
    pub(crate) fn follow_the_day(&self) {
        let today = today();
        let changed = self.cells().dates_day.replace(today) != today;
        if changed && self.date_style() == DateStyle::Relative {
            self.redraw_dates();
        }
    }

    /// Binds the date cells shown again.
    fn redraw_dates(&self) {
        for column in [SortColumn::Modified, SortColumn::Created, SortColumn::Deleted] {
            self.redraw_column(column);
        }
    }

    /// Whether folders in the Size column say how many items they hold.
    pub(crate) fn counts_items(&self) -> bool {
        self.cells().owners.counts_items()
    }

    /// Makes folders in the Size column count their items, or not,
    /// redrawing the Size cells shown: a count already made hides at once,
    /// and shows again once counting is back on (VIEW-037).
    pub(crate) fn set_counts_items(&self, counts: bool) {
        if self.counts_items() != counts {
            self.cells().owners.set_counts_items(counts);
            self.redraw_column(SortColumn::Size);
        }
    }

    /// Binds every shown cell of `column` again, through a new factory,
    /// and describes the rows again with what the cells now say.
    pub(crate) fn redraw_column(&self, column: SortColumn) {
        if let Some(view_column) = self.column(column) {
            view_column.set_factory(Some(&self.cells().factory(column)));
            self.describe_bound_rows();
        }
    }

    /// Fills the shown cells of `column` in again whose items are among
    /// `items`, and describes their rows again: what [`Self::redraw_column`]
    /// does, without making every cell of the column anew.
    pub(crate) fn redraw_cells_of(&self, column: SortColumn, items: &HashSet<FileItem>) {
        let Some(factory) = self.column(column).and_then(|column| column.factory()) else {
            return;
        };
        for cell in self.cells().owners.cells_of(&factory, items) {
            cell.bind();
        }
        let rows: Vec<gtk::ColumnViewRow> = {
            let kept = self.imp().bound_rows.borrow();
            kept.values().filter_map(glib::WeakRef::upgrade).collect()
        };
        for row in &rows {
            if file_of(row.item()).is_some_and(|item| items.contains(&item)) {
                self.describe_row(row);
            }
        }
    }

    /// The column view's column for `column`.
    pub(crate) fn column(&self, column: SortColumn) -> Option<gtk::ColumnViewColumn> {
        let columns = self.column_view().columns();
        (0..columns.n_items())
            .filter_map(|position| columns.item(position).and_downcast::<gtk::ColumnViewColumn>())
            .find(|candidate| candidate.id().as_deref() == Some(column.as_str()))
    }

    /// Each details column with the column view's column that shows it.
    fn view_columns(&self) -> impl Iterator<Item = (SortColumn, gtk::ColumnViewColumn)> + '_ {
        SortColumn::ALL
            .into_iter()
            .filter_map(|column| Some((column, self.column(column)?)))
    }

    /// Shows the columns a window with room for `columns` has.
    pub(crate) fn show_columns(&self, columns: DetailsColumns) {
        self.imp().columns.set(columns);
        self.show_fitting_columns();
    }

    /// Shows the columns of `listing`: Folder path in place of Date
    /// modified for search results, Original location and Date deleted in
    /// the Recycle Bin. A view sorted by a column only another listing
    /// has, such as Folder path in a folder, goes back to sorting by name;
    /// the Sort menu's columns sort every listing.
    pub(crate) fn show_listing(&self, listing: DetailsListing) {
        let earlier = self.imp().listing.replace(listing);
        if earlier != listing {
            self.carry_shared_widths(earlier, listing);
        }
        self.show_fitting_columns();
        let column = self.sort_order().column;
        if !lists_column(listing, column) && !SortColumn::IN_SORT_MENU.contains(&column) {
            self.sort_by(SortOrder::DEFAULT);
        }
    }

    /// Shows the Git status column while `in_git`, for a folder in a Git
    /// repository whose status is known, and hides it otherwise. A view
    /// sorted by Git status goes back to sorting by name when it hides.
    pub(crate) fn show_git_status_column(&self, in_git: bool) {
        if self.imp().in_git.replace(in_git) == in_git {
            return;
        }
        self.show_fitting_columns();
        if !in_git && self.sort_order().column == SortColumn::GitStatus {
            self.sort_by(SortOrder::DEFAULT);
        }
    }

    /// Whether the Git status column may show, for tests.
    #[cfg(test)]
    pub(crate) fn shows_git_status_column(&self) -> bool {
        self.column(SortColumn::GitStatus)
            .is_some_and(|column| column.is_visible())
    }

    /// What the view lists now: a folder, search results or the Recycle
    /// Bin.
    pub(crate) fn listing(&self) -> DetailsListing {
        self.imp().listing.get()
    }

    /// Gives each column `listing` brings in the width of the column it
    /// shares a saved width with in `earlier`, so a width the user set in
    /// one listing holds in the other (Date deleted and Date modified).
    fn carry_shared_widths(&self, earlier: DetailsListing, listing: DetailsListing) {
        for (column, view_column) in self.view_columns() {
            if !lists_column(listing, column) || lists_column(earlier, column) {
                continue;
            }
            let shared = column_widths::settings_column(column);
            let partner = SortColumn::ALL.into_iter().find(|other| {
                *other != column
                    && lists_column(earlier, *other)
                    && column_widths::settings_column(*other) == shared
            });
            if let Some(partner) = partner.and_then(|partner| self.column(partner)) {
                view_column.set_fixed_width(partner.fixed_width());
            }
        }
    }

    /// Shows the columns the room and the listing call for, and hides the
    /// others.
    fn show_fitting_columns(&self) {
        let columns = self.imp().columns.get();
        let listing = self.imp().listing.get();
        let chosen = self.imp().chosen.borrow().clone();
        let in_git = self.imp().in_git.get();
        let changes: Vec<(gtk::ColumnViewColumn, bool)> = self
            .view_columns()
            .map(|(column, view_column)| {
                let shown = is_column_shown(column, columns, listing, &chosen, in_git);
                (view_column, shown)
            })
            .filter(|(view_column, shown)| view_column.is_visible() != *shown)
            .collect();
        for (view_column, shown) in changes {
            view_column.set_visible(shown);
        }
    }

    /// Applies saved column widths. Name keeps expanding until the user
    /// saved a width for it, as in `applyColumnLayout`.
    pub(crate) fn apply_column_widths(&self, saved: Option<&ColumnWidths>) {
        let size_minimum = self.size_minimum();
        let scale = self.text_scale();
        for (column, view_column) in self.view_columns() {
            let mut width = column_widths::start_width_at(column, saved, scale);
            if column == SortColumn::Name && width.is_none() {
                width = self.windows_name_width(scale);
            }
            // Size starts wide enough for its text in the list's font, also
            // from a saved width narrower than that.
            if column == SortColumn::Size {
                width = width.map(|width| width.max(size_minimum));
            }
            view_column.set_expand(width.is_none());
            view_column.set_fixed_width(column_widths::fixed_width(column, width));
        }
        // Applying widths is not a resize by the user: reporting it would
        // save widths the user never set.
        self.cancel_resize_report();
    }

    /// Name's width at `scale` while it starts at Windows' width, else
    /// `None`: it fills the room.
    fn windows_name_width(&self, scale: f64) -> Option<u32> {
        self.imp()
            .name_windows_width
            .get()
            .then(|| column_widths::scaled_width(column_widths::WINDOWS_NAME_WIDTH, scale))
    }

    /// Starts Name at Windows' 256 pixels (times the text size) when `on`,
    /// so the rows, their selection and their hover end after the last
    /// column as in Windows 11; else Name fills the room again. A width
    /// the user gave Name stays either way.
    pub(crate) fn set_name_starts_at_windows_width(&self, on: bool) {
        let imp = self.imp();
        if imp.name_windows_width.replace(on) == on {
            return;
        }
        let Some(name) = self.column(SortColumn::Name) else {
            return;
        };
        let scale = self.text_scale();
        let windows = column_widths::fixed_width(
            SortColumn::Name,
            Some(column_widths::scaled_width(
                column_widths::WINDOWS_NAME_WIDTH,
                scale,
            )),
        );
        if on && name.expands() {
            name.set_expand(false);
            name.set_fixed_width(windows);
        } else if !on && name.fixed_width() == windows {
            name.set_fixed_width(column_widths::fixed_width(SortColumn::Name, None));
            name.set_expand(true);
        }
        self.cancel_resize_report();
    }

    /// How many times its 100% size the list's text is drawn.
    fn text_scale(&self) -> f64 {
        let scale = self.imp().text_scale.get();
        if scale > 0.0 {
            scale
        } else {
            1.0
        }
    }

    /// Draws the list's text `scale` times its 100% size: each column
    /// still at its default width for the old size takes its default for
    /// the new one, so larger text is not cut short (ACC-012); a width the
    /// user chose grows by as much as the text, as Windows' scaling grows
    /// it. Size at its default, measured in the list's font, follows the
    /// font once it is laid out again ([`Self::follow_size_font`]); a Size
    /// the user widened grows with the text as the others do, and as it
    /// does when the window opens at that text size
    /// ([`Self::apply_column_widths`]), keeping room for its text. Not a
    /// resize by the user, so nothing is saved.
    pub(crate) fn set_text_scale(&self, scale: f64) {
        let old = self.text_scale();
        self.imp().text_scale.set(scale);
        self.keep_room_for_names(scale);
        if (old - scale).abs() < f64::EPSILON {
            return;
        }
        // Size's default for the font laid out last, before this change.
        let size_at_default = column_widths::fixed_width(
            SortColumn::Size,
            column_widths::start_width_at(SortColumn::Size, None, 1.0)
                .map(|width| width.max(self.imp().size_minimum.get())),
        );
        for (column, view_column) in self.view_columns() {
            let at_default = if column == SortColumn::Size {
                size_at_default
            } else {
                column_widths::fixed_width(column, column_widths::scaled_default_width(column, old))
            };
            let fixed = view_column.fixed_width();
            if column == SortColumn::Size && fixed == at_default {
                continue;
            }
            if fixed >= 0 && fixed == at_default {
                let width = column_widths::scaled_default_width(column, scale);
                view_column.set_fixed_width(column_widths::fixed_width(column, width));
            } else if let Some(shown) = column_widths::saved_width(column, fixed) {
                // A width the user chose grows and shrinks with the text.
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "widths are small and positive"
                )]
                let at_100 = (shown / old).round() as u32;
                let width = column_widths::scaled_width(at_100, scale);
                view_column.set_fixed_width(column_widths::fixed_width(column, Some(width)));
            }
        }
        self.cancel_resize_report();
    }

    /// Keeps Name, which fills the room the other columns leave, at least
    /// its narrowest width times `scale` while text is larger than at 100%,
    /// so larger text scrolls the list sideways rather than squeezing the
    /// names to their first letters.
    fn keep_room_for_names(&self, scale: f64) {
        let Some(header) = self.header() else { return };
        let Some((_, title)) = self
            .titles(&header)
            .into_iter()
            .find(|(column, _)| *column == SortColumn::Name)
        else {
            return;
        };
        let narrowest = f64::from(*column_widths::width_limits(SortColumn::Name).start());
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a column is a few hundred pixels wide"
        )]
        let room = if scale > 1.0 {
            (narrowest * scale).round() as i32
        } else {
            -1
        };
        title.set_width_request(room);
    }

    /// The narrowest width Size may have, in the pixels settings save:
    /// room for [`column_widths::SIZE_THAT_FITS`] as the Size column writes
    /// it, measured in the list's own font, which follows the desktop's
    /// font and the text size ([`column_widths::size_minimum`]).
    pub(crate) fn size_minimum(&self) -> u32 {
        let text = ox_core::format::column_size_text(Some(column_widths::SIZE_THAT_FITS));
        let width = self.column_view().create_pango_layout(Some(&text)).pixel_size().0;
        column_widths::size_minimum(width)
    }

    /// Widens Size to [`Self::size_minimum`] when the list's font has grown
    /// past it; a wider width stays as it is.
    pub(crate) fn fit_size_to_its_font(&self) {
        let Some(size) = self.column(SortColumn::Size) else {
            return;
        };
        let narrowest = column_widths::fixed_width(SortColumn::Size, Some(self.size_minimum()));
        if size.fixed_width() >= 0 && size.fixed_width() < narrowest {
            size.set_fixed_width(narrowest);
        }
    }

    /// The list's font changed while Size needed `old_minimum` pixels: a
    /// Size still at its default for that font, which nobody resized,
    /// takes its default for the new one, so it also narrows again when
    /// the text gets smaller (ACC-012); any other width only widens to
    /// fit ([`Self::fit_size_to_its_font`]). Not a resize by the user.
    fn follow_size_font(&self, old_minimum: u32) {
        let Some(size) = self.column(SortColumn::Size) else {
            return;
        };
        let default_for = |minimum: u32| {
            let width =
                column_widths::start_width_at(SortColumn::Size, None, 1.0).map(|width| width.max(minimum));
            column_widths::fixed_width(SortColumn::Size, width)
        };
        let at_old_default = size.fixed_width() >= 0 && size.fixed_width() == default_for(old_minimum);
        if at_old_default {
            size.set_fixed_width(default_for(self.size_minimum()));
            self.cancel_resize_report();
        } else {
            self.fit_size_to_its_font();
        }
    }

    /// The widths the user set, in the form settings save them: as wide as
    /// at 100% text, whatever the text size now. Name counts only once it
    /// has a width of its own.
    pub(crate) fn widths_to_save(&self) -> Vec<ColumnWidth> {
        let listing = self.imp().listing.get();
        let scale = self.text_scale();
        let saved = self
            .view_columns()
            .filter(|(column, _)| saves_width(*column, listing));
        let widths = saved.filter_map(|(column, view_column)| {
            let pixels = (column_widths::saved_width(column, view_column.fixed_width())? / scale).round();
            let column = column_widths::settings_column(column);
            Some(ColumnWidth { column, pixels })
        });
        widths.collect()
    }

    /// Calls `on_resized` with every column width, in the form settings
    /// save them, once a resize has settled for [`RESIZE_SETTLE`].
    pub(crate) fn connect_columns_resized(
        &self,
        on_resized: impl Fn(Vec<ColumnWidth>) + 'static,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            COLUMNS_RESIZED,
            false,
            glib::closure_local!(move |view: DetailsView| on_resized(view.widths_to_save())),
        )
    }

    /// Restarts the wait for settled widths whenever a column's width
    /// changes, as it does while the user drags a title's edge.
    fn watch_column_widths(&self) {
        for (_, view_column) in self.view_columns() {
            view_column.connect_fixed_width_notify(glib::clone!(
                #[weak(rename_to = view)]
                self,
                move |_| {
                    view.restart_resize_timer();
                    view.respan_headings();
                }
            ));
            view_column.connect_visible_notify(glib::clone!(
                #[weak(rename_to = view)]
                self,
                move |_| view.respan_headings()
            ));
        }
    }

    /// Lays each group heading out across its row again: another column's
    /// width can change the row's while Name's stays.
    fn respan_headings(&self) {
        let column_view = self.column_view();
        let mut pending = vec![column_view.clone().upcast::<gtk::Widget>()];
        while let Some(widget) = pending.pop() {
            if let Some(cell) = widget.downcast_ref::<cells::FileCell>() {
                cell.respan_heading();
                continue;
            }
            pending.extend(std::iter::successors(
                widget.first_child(),
                WidgetExt::next_sibling,
            ));
        }
    }

    /// A column's width changed: reports the widths once they have stayed
    /// unchanged for [`RESIZE_SETTLE`].
    fn restart_resize_timer(&self) {
        self.cancel_resize_report();
        let report = glib::clone!(
            #[weak(rename_to = view)]
            self,
            move || view.report_settled_widths()
        );
        let timer = glib::timeout_add_local_once(RESIZE_SETTLE, report);
        self.imp().resize_timer.replace(Some(timer));
    }

    /// The widths have settled: tells the [`COLUMNS_RESIZED`] handlers.
    fn report_settled_widths(&self) {
        // The timer has fired; removing it again would be a GLib error.
        self.imp().resize_timer.take();
        self.emit_by_name::<()>(COLUMNS_RESIZED, &[]);
    }

    /// Drops the pending report of settled widths, if there is one.
    fn cancel_resize_report(&self) {
        if let Some(pending) = self.imp().resize_timer.take() {
            pending.remove();
        }
    }

    /// Sorts by `order`.
    pub(crate) fn sort_by(&self, order: SortOrder) {
        let column_view = self.column_view();
        let sort_type = order.direction.to_sort_type();
        if self.sort_order().column != order.column {
            // GTK updates the sort indicator only on the column it sorts by
            // now, so the previously sorted title would keep a stale
            // `ascending` or `descending` class. Clearing the sorter first
            // resets it.
            column_view.sort_by_column(None, sort_type);
        }
        column_view.sort_by_column(self.column(order.column).as_ref(), sort_type);
    }

    /// The column and direction the view sorts by (Name ascending while
    /// unsorted).
    pub(crate) fn sort_order(&self) -> SortOrder {
        self.primary_sort().unwrap_or(SortOrder::DEFAULT)
    }

    /// The column and direction the view sorts by, or `None` while
    /// unsorted.
    pub(crate) fn primary_sort(&self) -> Option<SortOrder> {
        let sorter = self.column_view().sorter();
        let sorter = sorter.and_downcast::<gtk::ColumnViewSorter>()?;
        let id = sorter.primary_sort_column()?.id()?;
        let column = SortColumn::from_key(&id)?;
        let direction = SortDirection::from_sort_type(sorter.primary_sort_order());
        Some(SortOrder { column, direction })
    }

    /// Gives the titles their sort chevrons, which follow the view's
    /// sorter from now on.
    fn add_sort_carets(&self) {
        self.show_sort_caret();
        let Some(sorter) = self.column_view().sorter() else {
            return;
        };
        sorter.connect_changed(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_, _| view.show_sort_caret()
        ));
    }

    /// Shows the sorted column's chevron, pointing its way, and clears
    /// the others.
    fn show_sort_caret(&self) {
        self.titles_by_column().show_sort(self.primary_sort());
    }

    /// Each column's title.
    pub(crate) fn titles_by_column(&self) -> &column_titles::ColumnTitles {
        self.imp()
            .titles
            .get()
            .expect("DetailsView::new reads the titles")
    }
}

/// The key [`imp::DetailsView::bound_rows`] keeps `row` under: its
/// address, which stays the same while the row lives.
fn bound_row_key(row: &gtk::ColumnViewRow) -> usize {
    row.as_ptr() as usize
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use ox_core::settings::Column;

    use super::*;
    use crate::test_support::harness::{wait_for, wait_until};

    /// A details view over an empty model, as a new window builds it.
    fn new_details_view() -> DetailsView {
        let model = FolderModel::new();
        DetailsView::new(&model, &CellOwners::new())
    }

    /// The last widths a view reported, `None` until it reports any.
    type ReportedWidths = Rc<RefCell<Option<Vec<ColumnWidth>>>>;

    /// The widths `view` reports once its next resize settles, filled in
    /// by its `columns-resized` handler.
    fn reported_widths(view: &DetailsView) -> ReportedWidths {
        let reported = ReportedWidths::default();
        let sink = Rc::clone(&reported);
        view.connect_columns_resized(move |widths| {
            sink.replace(Some(widths));
        });
        reported
    }

    /// The columns shown with room for `columns` while listing `listing`.
    fn shown_columns(columns: DetailsColumns, listing: DetailsListing) -> Vec<SortColumn> {
        let chosen = column_choice::default_chosen();
        let shown = SortColumn::ALL
            .into_iter()
            .filter(|column| is_column_shown(*column, columns, listing, &chosen, false));
        shown.collect()
    }

    #[test]
    fn a_compact_window_keeps_only_name_and_size() {
        let compact = shown_columns(DetailsColumns::NameAndSize, DetailsListing::Folder);
        let roomy = shown_columns(DetailsColumns::All, DetailsListing::Folder);

        assert_eq!(compact, [SortColumn::Name, SortColumn::Size]);
        assert_eq!(
            roomy,
            [
                SortColumn::Name,
                SortColumn::Modified,
                SortColumn::Type,
                SortColumn::Size
            ]
        );
    }

    /// parity: VIEW-042
    #[test]
    fn search_results_show_folder_path_in_place_of_date_modified() {
        let roomy = shown_columns(DetailsColumns::All, DetailsListing::SearchResults);
        let compact = shown_columns(DetailsColumns::NameAndSize, DetailsListing::SearchResults);

        assert_eq!(
            roomy,
            [
                SortColumn::Name,
                SortColumn::FolderPath,
                SortColumn::Type,
                SortColumn::Size
            ]
        );
        assert_eq!(compact, [SortColumn::Name, SortColumn::FolderPath]);
    }

    /// parity: VIEW-014
    #[gtk::test]
    fn the_sort_order_reads_back_and_one_arrow_shows_it() {
        let view = new_details_view();
        assert_eq!(view.sort_order(), SortOrder::DEFAULT);
        let size_descending = SortOrder {
            column: SortColumn::Size,
            direction: SortDirection::Descending,
        };
        view.sort_by(size_descending);
        assert_eq!(view.sort_order(), size_descending);
        assert_eq!(
            column_titles::shown_carets(view.column_view()),
            [None, None, None, Some(SortDirection::Descending)]
        );
    }

    /// Folder path has a saved width of its own (`parentUri`).
    ///
    /// parity: VIEW-028, VIEW-042
    #[gtk::test]
    fn a_settled_resize_reports_the_widths_settings_save() {
        // Colour tags on, as by default: the Tags column is listed too.
        ox_core::tags::set_enabled(true);
        let view = new_details_view();
        let reported = reported_widths(&view);
        let type_column = view.column(SortColumn::Type).expect("a Type column");
        type_column.set_fixed_width(200);
        wait_until("the resize to settle", || reported.borrow().is_some());
        let expected = [
            ColumnWidth {
                column: Column::Modified,
                pixels: 176.0,
            },
            ColumnWidth {
                column: Column::ParentUri,
                pixels: 330.0,
            },
            ColumnWidth {
                column: Column::Type,
                pixels: 200.0,
            },
            ColumnWidth {
                column: Column::Size,
                pixels: f64::from(view.size_minimum()),
            },
            ColumnWidth {
                column: Column::Created,
                pixels: 176.0,
            },
            ColumnWidth {
                column: Column::Extension,
                pixels: 90.0,
            },
            ColumnWidth {
                column: Column::Owner,
                pixels: 110.0,
            },
            ColumnWidth {
                column: Column::Permissions,
                pixels: 110.0,
            },
            ColumnWidth {
                column: Column::GitStatus,
                pixels: 100.0,
            },
            ColumnWidth {
                column: Column::Tags,
                pixels: 110.0,
            },
        ];
        assert_eq!(
            reported.take().as_deref(),
            Some(&expected[..]),
            "Name fills the space, so it has no width to save"
        );
    }

    /// parity: VIEW-028
    #[gtk::test]
    fn applying_saved_widths_is_not_reported_as_a_resize() {
        let view = new_details_view();
        let reported = reported_widths(&view);
        let saved = ColumnWidths {
            name: Some(300),
            ..ColumnWidths::default()
        };
        view.apply_column_widths(Some(&saved));
        wait_for(RESIZE_SETTLE * 3 / 2);
        assert_eq!(*reported.borrow(), None, "nothing was resized");
    }
}
