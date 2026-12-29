// SPDX-License-Identifier: AGPL-3.0-only
//! Cell widgets shared by the details and icon views.
//!
//! Both views show an item as its icon art beside or above its name
//! ([`FileCell`]), as the name cell of `renderRows` in `v2.0.0:desktop/ui/app.js`
//! does. The item shows Explorer's infotip ([`row_tooltip`]) where
//! `row.title` showed its name. While the item is renamed in place, a text field
//! takes the name's place. [`CellOwners`] follows the cells the views
//! bind and turns a click position back into a row. The art is an [`ArtImage`] of
//! bundled icons, which GTK renders again by itself when the theme or the
//! screen scale changes.

mod cell_owners;
mod content_columns;
mod overflow_name;
mod tile_lines;
use content_columns::ContentColumns;
use overflow_name::OverflowName;
use tile_lines::TileLines;
mod custom_icon;
pub(crate) mod directory_icon;
mod expander;
mod folder_contents;
mod folder_picture;
mod heading_span;
mod item_check;
mod marks;
pub(crate) use item_check::own_clicks;
mod folder_summary;
mod row_tooltip;
mod type_badge;

use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, pango};

pub(crate) use cell_owners::{CellOwners, ShownRow, TileSlot, ViewRows};
pub(crate) use custom_icon::{icon_texture, CUSTOM_ICON};
pub(crate) use expander::connect_expanders;
pub(crate) use folder_contents::FolderContents;
pub(crate) use folder_picture::{folder_picture_of, FolderPicture, FOLDER_PICTURE};
pub(crate) use row_tooltip::{show_row_tooltip, CellTooltip, RowTooltip, TooltipCell};

use crate::folder_view::grid::{GroupSlot, SlotKind};
use crate::folder_view::item::FileItem;
use crate::folder_view::row_reuse::file_of;
use crate::icons::{self, Art, Icon};
use crate::window::widget_tree::toggle_class;
use heading_span::HeadingSpan;
use marks::marked_words;

/// Gap between a row's icon and its name (`.name-cell{gap:11px}`).
const ROW_ICON_GAP: i32 = 11;

/// Width of a row's check box: 14 pixels and its border
/// (`.files checkbutton.item-check > check`).
const ROW_CHECK_WIDTH: i32 = 16;

/// How far a row's check box moves right after a folder arrow
/// (`.has-folder-expander checkbutton.item-check`).
const ROW_CHECK_ARROW_SHIFT: i32 = 16;

/// The room a row's check box and its gap take before the icon, with
/// folder arrows before it or not.
pub(crate) fn row_check_room(after_arrows: bool) -> f64 {
    let shift = if after_arrows { ROW_CHECK_ARROW_SHIFT } else { 0 };
    f64::from(ROW_CHECK_WIDTH + ROW_ICON_GAP + shift)
}

/// Gap between a tile's icon and its name: none, as Windows 11 sets the
/// name's first line right under the icon (measured on its captures).
const TILE_ICON_GAP: i32 = 0;

/// Gap between a compact item's icon and its name.
const COMPACT_ICON_GAP: i32 = 6;

/// How wide a compact item's name is, in characters: the columns are all
/// this wide, and a longer name is cut off with an ellipsis (Dolphin's
/// Compact view caps its columns the same way).
const COMPACT_NAME_CHARS: i32 = 28;

/// The narrowest a Small icons item's name asks to be, in characters: its
/// column's width comes from the stylesheet (`small_icons_rule` in
/// `theme/fonts.rs`), and the name fills it, ending in an ellipsis only
/// when it is wider.
const SMALL_ICONS_NAME_CHARS: i32 = 1;

/// A tile's name while it runs onto a second line (folder-views.css).
const WRAPPED_NAME_CLASS: &str = "wrapped-name";

/// Lines of name a tile of the Tiles view shows, as Windows 11's.
const TILE_NAME_LINES: i32 = 2;

/// Gap between a tile's icon and its text: Windows 11's text starts 58
/// pixels into the tile, 6 after its 48-pixel icon (VIEW-071).
const LINES_ICON_GAP: i32 = 6;

/// Gap between Content's icon and its name: Windows 11 starts the name
/// 11 pixels right of a folder icon's ink.
const CONTENT_ICON_GAP: i32 = 7;

/// How wide Content's date modified is, in characters, so its column of
/// date modified and size is as wide on every row.
const CONTENT_DATE_CHARS: i32 = 20;

/// The list item behind a factory object (column cells are list items too).
///
/// # Panics
///
/// If `object` is not a [`gtk::ListItem`]; GTK hands list factories
/// nothing else.
pub(crate) fn as_list_item(object: &glib::Object) -> &gtk::ListItem {
    object
        .downcast_ref::<gtk::ListItem>()
        .expect("list factories receive list items")
}

/// The file item a list item shows, if bound.
pub(crate) fn bound_item(list_item: &gtk::ListItem) -> Option<FileItem> {
    file_of(list_item.item())
}

/// A Details text column's cell: an ellipsized, left-aligned text in the
/// muted colour of the date, type and size columns, on an inscription, which GTK measures without laying its text out and builds
/// without a label's key bindings. A folder's Details rows each carry
/// several, two hundred rows at a time.
pub(crate) fn dim_cell_text() -> gtk::Inscription {
    let text = gtk::Inscription::new(None);
    text.set_xalign(0.0);
    // One line's height, centred in the row as a label's text is: an
    // inscription that ellipsizes lays its text out in all the height it
    // is given, so a taller one wraps a long value onto a second line, or
    // draws it cut short at the top.
    text.set_valign(gtk::Align::Center);
    text.set_text_overflow(gtk::InscriptionOverflow::EllipsizeEnd);
    text.add_css_class("cell-dim");
    text
}

/// An ellipsized, left-aligned label saying `text`, in the muted colour
/// of [`dim_cell_text`]: Content's captions.
fn dim_cell_label_with(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text).filter(|text| !text.is_empty()));
    label.set_xalign(0.0);
    label.set_ellipsize(pango::EllipsizeMode::End);
    label.set_single_line_mode(true);
    label.add_css_class("cell-dim");
    label
}

/// The most of a picture's first bytes read for its header in Content's
/// "Dimensions:", as the picture guard holds back at most.
const PICTURE_HEADER_BYTES: u64 = 256 * 1024;

/// How many pictures' dimensions Content keeps known, so a row bound
/// again as the view scrolls shows them at once.
const MOST_DIMENSIONS_KEPT: usize = 4096;

/// The dimensions found for each picture, by its URI and time: none for
/// one whose header said nothing.
type KnownDimensions = std::collections::HashMap<(String, Option<i64>), Option<(i32, i32)>>;

/// A picture whose dimensions are to be read: the cells waiting for them,
/// each with the item it showed when it asked, when it was asked for, and
/// the read itself.
#[derive(Default)]
struct PendingRead {
    waiting: Vec<(glib::WeakRef<FileCell>, glib::WeakRef<FileItem>)>,
    asked: u64,
    read: Option<glib::JoinHandle<()>>,
}

/// The pictures whose dimensions are to be read, by URI and time.
type PendingDimensions = std::collections::HashMap<(String, Option<i64>), PendingRead>;

/// How many pictures' headers Content reads at once.
const DIMENSIONS_READ_AT_ONCE: usize = 2;

/// How many pictures may wait for their dimensions to be read: scrolling
/// a large folder while slow reads hold the slots drops the ones asked
/// for longest ago, which are off screen by then, rather than piling up
/// reads; a row bound again asks again.
const MOST_DIMENSIONS_PENDING: usize = 64;

thread_local! {
    /// The dimensions found for each picture.
    static DIMENSIONS: std::cell::RefCell<KnownDimensions> = std::cell::RefCell::default();
    /// The pictures whose dimensions are to be read: each is read once,
    /// however many cells ask while it is.
    static PENDING_DIMENSIONS: std::cell::RefCell<PendingDimensions> = std::cell::RefCell::default();
    /// How many pictures' dimensions were asked for, which orders them.
    static DIMENSIONS_ASKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The slots the reads wait for, so a large folder scrolled through
    /// reads a few headers at a time, those on screen first.
    static DIMENSION_SLOTS: std::rc::Rc<crate::thumbnails::Slots> =
        std::rc::Rc::new(crate::thumbnails::Slots::new(DIMENSIONS_READ_AT_ONCE));
}

/// The width and height of the picture at `uri`, read from its header, for
/// a plain file on this computer's own disks; `None` elsewhere, where
/// reading could wait on a network (a share mounted by the kernel or
/// through `GVfs`), or when the header says nothing. Blocks: run it off
/// the main thread.
///
/// The header is read by [`crate::picture_guard::declared_dimensions`],
/// which decodes nothing, from the file opened once, without waiting on a
/// pipe or a device, and checked to be a plain file through that very
/// handle. A format it does not read (TIFF, HEIF and the like, or a vector
/// picture) shows no dimensions: no decoder is started for them, as one
/// started in this process, where no child decoder can run, could stop or
/// end the app. `gdk_pixbuf_get_file_info`, which Content asked on the main
/// thread, decodes a whole picture through glycin to find its size, and
/// aborts the process on a huge one.
fn picture_dimensions(uri: &str) -> Option<(i32, i32)> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let path = gtk::gio::File::for_uri(uri).path()?;
    if crate::thumbnails::is_on_network_filesystem(&path) {
        return None;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
        .open(&path)
        .ok()
        .filter(|file| file.metadata().is_ok_and(|metadata| metadata.is_file()))?;
    let mut start = Vec::new();
    file.take(PICTURE_HEADER_BYTES).read_to_end(&mut start).ok()?;
    let (width, height) = crate::picture_guard::declared_dimensions(&start)?;
    Some((i32::try_from(width).ok()?, i32::try_from(height).ok()?))
}

/// Reads the dimensions of the picture `key` names, once, a few pictures at
/// a time, and shows them in each cell that asked while it still shows the
/// item it asked for. A read is dropped when none of those cells shows that
/// item any more, as when the view scrolled on, before it waits for a
/// slot and again once it has one.
fn read_dimensions(key: (String, Option<i64>)) -> glib::JoinHandle<()> {
    glib::spawn_future_local(async move {
        let wanted = crate::thumbnails::OnScreen::new({
            let key = key.clone();
            move || {
                PENDING_DIMENSIONS.with_borrow(|pending| {
                    pending.get(&key).is_some_and(|pending| {
                        pending.waiting.iter().any(|(cell, item)| {
                            let (Some(cell), Some(item)) = (cell.upgrade(), item.upgrade()) else {
                                return false;
                            };
                            cell.imp().bound.upgrade() == Some(item)
                        })
                    })
                })
            }
        });
        if !wanted.get() {
            PENDING_DIMENSIONS.with_borrow_mut(|pending| pending.remove(&key));
            return;
        }
        let slots = DIMENSION_SLOTS.with(std::rc::Rc::clone);
        let uri = key.0.clone();
        // The slot is held until the read ends, those on screen first.
        let _slot = slots.take_in_turn(&wanted).await;
        let read = if wanted.get() {
            gtk::gio::spawn_blocking(move || picture_dimensions(&uri))
                .await
                .ok()
        } else {
            None
        };
        let waiting = PENDING_DIMENSIONS
            .with_borrow_mut(|pending| pending.remove(&key))
            .map(|pending| pending.waiting)
            .unwrap_or_default();
        // Not read: no cell wanted it by its turn; asked again when shown.
        let Some(found) = read else {
            return;
        };
        DIMENSIONS.with_borrow_mut(|known| {
            if known.len() >= MOST_DIMENSIONS_KEPT {
                known.clear();
            }
            known.insert(key, found);
        });
        for (cell, item) in waiting {
            let (Some(cell), Some(item)) = (cell.upgrade(), item.upgrade()) else {
                continue;
            };
            if cell.imp().bound.upgrade() == Some(item) {
                cell.show_picture_dimensions(found);
            }
        }
    })
}

/// Where a [`FileCell`] is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CellLayout {
    /// A details row: the icon left of a one-line name.
    DetailsRow,
    /// An icon-view tile: the icon above up to two centred lines of name.
    IconTile,
    /// A compact-view item: a small icon left of a name
    /// [`COMPACT_NAME_CHARS`] wide (VIEW-008).
    CompactItem,
    /// A Small icons item: a 16-pixel icon left of a name that fills its
    /// column, as Windows 11 draws Small icons.
    SmallIconItem,
    /// One of Explorer's Tiles: the icon left of three lines, the name,
    /// the type and, for a file, the size (VIEW-071).
    Tile,
    /// One of Explorer's Content rows: the icon left of the name with the
    /// type under it, and the date modified and, for a file, the size at
    /// the right, each after its caption (VIEW-071).
    ContentRow,
}

/// The CSS class of an item's icon, custom icon or folder picture: what
/// fades while a cut has the item on the clipboard, as Windows 11 fades a
/// cut item's icon and keeps its name and details (CLIP-002).
const ITEM_ART_CLASS: &str = "item-art";

/// The CSS class of an item's name, which Folder Options' single-click
/// mode underlines (SEL-018).
const ITEM_NAME_CLASS: &str = "item-name";

/// The CSS class of a cell that shows a grid slot with no item: a group's
/// heading, its line or a blank (VIEW-071).
const GROUP_SLOT_CLASS: &str = "group-slot";

/// The CSS class of a slot row that heads a group, which the keyboard
/// can rest on.
const HEADING_CLASS: &str = "group-heading";

/// The CSS class of a cell in a heading's row: the heading or a slot
/// carrying its line.
const HEADING_ROW_CLASS: &str = "heading-row";

/// The CSS class of a heading row's cells while the pointer is over the
/// row.
const ROW_HOVER_CLASS: &str = "row-hover";

/// The CSS class of a heading row's cells while its heading has the
/// keyboard.
const ROW_FOCUS_CLASS: &str = "row-focus";

/// The CSS class of a heading row's cells, and of a Details heading's
/// row, while the heading's group is collapsed with every item selected.
const ROW_FILLED_CLASS: &str = "row-filled";

/// The CSS class of the cell starting a heading's row: the heading.
const ROW_START_CLASS: &str = "row-start";

/// The CSS class of the cell ending a heading's row at the right.
const ROW_END_CLASS: &str = "row-end";

/// The edge of a heading's chevron, as Windows 11 draws it.
const HEADING_CHEVRON: i32 = 16;

/// A heading's chevron: down while its group is expanded, right while
/// it is collapsed, as Windows 11 draws them.
fn chevron_icon(collapsed: bool) -> Icon {
    if collapsed {
        Icon::ChevronRight16
    } else {
        Icon::ChevronDown16
    }
}

/// What a Tile or Content row says about its item beside the name: the
/// type, the size of a file (empty for a folder) and the date modified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ItemLines {
    pub kind: String,
    pub size: String,
    pub modified: String,
}

/// Whether Windows 11 shows `item` as a folder in Tiles and Content: a
/// folder, or a ZIP archive, which it opens as a compressed folder.
fn opens_as_folder(item: &FileItem) -> bool {
    let entry = item.entry();
    (entry.is_dir && !entry.is_shortcut())
        || entry
            .content_type
            .as_deref()
            .is_some_and(|kind| kind == "application/zip")
}

impl ItemLines {
    /// The lines for `item`, written as Windows 11's Tiles and Content
    /// write them: the type's name, the size with three significant digits
    /// as the status bar writes it ("1.23 MB", "11.4 KB"), and the date and
    /// time.
    pub(crate) fn of(item: &FileItem) -> Self {
        let entry = item.entry();
        let size = if entry.is_dir && !entry.is_shortcut() {
            String::new()
        } else {
            item.file_size()
                .map(ox_core::format::short_size)
                .unwrap_or_default()
        };
        let modified = if entry.modified.is_some() {
            ox_core::format::column_date_text(entry.modified, ox_core::format::DateStyle::Absolute)
        } else {
            String::new()
        };
        Self {
            kind: entry.type_label.clone(),
            size,
            modified,
        }
    }
}

mod imp {
    use std::cell::{Cell, RefCell};

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use crate::icons::ArtImage;

    /// Private state of [`super::FileCell`].
    #[derive(Debug, Default)]
    pub(crate) struct FileCell {
        /// The item's icon art.
        pub(super) image: ArtImage,
        /// The item's name.
        pub(super) label: gtk::Label,
        /// The dots of the item's colour tags (`ox_core::tags`), by the
        /// name in a row, in the icon's corner on a tile.
        /// Made for the first item with a tag, as every part of the icon
        /// below is for the first item that needs it: few do.
        pub(super) tag_dots_slot: std::cell::OnceCell<gtk::Box>,
        /// Icon edge in logical pixels.
        pub(super) icon_size: Cell<i32>,
        /// The text field in the name's place while the item is renamed.
        pub(super) name_editor: RefCell<Option<gtk::Entry>>,
        /// The item the cell shows, so binding it again keeps a rename in
        /// place going.
        pub(super) bound: glib::WeakRef<crate::folder_view::item::FileItem>,
        /// The row or tile marked `.renaming` while the name is edited.
        pub(super) renaming_item: glib::WeakRef<gtk::Widget>,
        /// The list item that holds the cell, whose position an icon tile's
        /// name looks up ([`super::OverflowName`]).
        pub(super) list_item: glib::WeakRef<gtk::ListItem>,
        /// The item's custom icon (PROP-016) or preview (VIEW-057), shown
        /// in place of the art.
        pub(super) custom_icon: std::cell::OnceCell<gtk::Picture>,
        /// The badge of a document's app over its preview's corner
        /// (VIEW-075).
        pub(super) type_badge: super::type_badge::TypeBadge,
        /// Whether a document's preview carries its badge: in the icon
        /// views, Tiles and Content, not the rows of Details, List and
        /// Small icons, where Windows shows the type's icon.
        pub(super) badges_previews: Cell<bool>,
        /// The folder's picture on its icon (PROP-037), on a tile of
        /// Medium icons or larger.
        pub(super) folder_picture: std::cell::OnceCell<super::FolderPicture>,
        /// The folder's contents peeking out of its icon (VIEW-058), at
        /// Medium icons and larger and in Tiles.
        pub(super) folder_contents: std::cell::OnceCell<super::FolderContents>,
        /// Whether the cell is an icon-view tile.
        pub(super) is_tile: Cell<bool>,
        /// Whether a heading the cell shows has no chevron: List's
        /// headings, whose groups never collapse (VIEW-022).
        pub(super) heading_without_chevron: Cell<bool>,
        /// Whether the cell is a Details row's Name cell, whose group
        /// heading spans the whole row.
        pub(super) is_details_row: Cell<bool>,
        /// The running lookup of the custom icon or preview.
        pub(super) picture_lookup: RefCell<Option<glib::JoinHandle<()>>>,
        /// Counts the waits for a cached thumbnail, so a wait's end does
        /// not show the type icon of an item bound since.
        pub(super) icon_wait: Cell<u32>,
        /// Counts the items the cell was bound to and unbound from, so a
        /// preview read for one item is never shown for another.
        pub(super) binding: Cell<u32>,
        /// Holds the icon, and on a tile spans it, with the check box in
        /// its top left corner.
        pub(super) icon_frame: gtk::Overlay,
        /// Checked while the item is selected; a click selects or
        /// deselects it alone (SEL-014).
        pub(super) check: gtk::CheckButton,
        /// Whether the check box takes clicks though unchecked; else only a
        /// checked one does, while the boxes wait for Ctrl (SEL-014).
        pub(super) check_takes_clicks: Cell<bool>,
        /// Expands a folder of a details row in place (VIEW-035).
        pub(super) expander: std::cell::OnceCell<gtk::Button>,
        /// The tree row the cell follows, and its handler.
        pub(super) tree_row: RefCell<Option<(gtk::TreeListRow, glib::SignalHandlerId)>>,
        /// The widgets of Tiles' and Content's lines, made the first time
        /// a cell lays them out: every other layout, a Details row's among
        /// them, would build eight widgets per item it never shows.
        pub(super) line_widgets: std::cell::OnceCell<LineWidgets>,
        /// Content's "Date modified:" and "Size:" lines, each hidden while
        /// it has nothing to say.
        pub(super) properties: RefCell<Vec<gtk::Box>>,
        /// Whether the cell shows [`super::ItemLines`].
        pub(super) shows_item_lines: Cell<bool>,
        /// Whether the cell is a Content row, which shows no type under a
        /// folder's name, as Windows 11.
        pub(super) is_content_row: Cell<bool>,
        /// A group's heading or its line, shown in place of the item's
        /// widgets while the cell shows a [`super::GroupSlot`].
        pub(super) slot_row: RefCell<Option<gtk::Box>>,
        /// The heading's text, bound to its slot's.
        pub(super) slot_binding: RefCell<Vec<glib::Binding>>,
        /// Follows whether the heading's group is collapsed.
        pub(super) slot_watch: RefCell<Option<glib::SignalHandlerId>>,
        /// The expanded state the cell last told assistive technology:
        /// `None` while it shows no heading.
        pub(super) announced_expanded: Cell<Option<bool>>,
        /// The slot the cell shows, while it shows one.
        pub(super) slot: RefCell<Option<super::GroupSlot>>,
        /// Which of the item's widgets were shown when a slot took the
        /// cell, to show them again after.
        pub(super) hidden_for_slot: RefCell<Vec<(gtk::Widget, bool)>>,
    }

    /// The widgets of Tiles' and Content's lines ([`FileCell::line_widgets`]).
    #[derive(Debug, Default)]
    pub(crate) struct LineWidgets {
        /// The lines beside the icon of Tiles and Content: the name, and
        /// under it the type (and on a tile the size). Unused elsewhere.
        pub(super) lines: gtk::Box,
        /// The type, under the name.
        pub(super) kind: gtk::Label,
        /// A tile's size, under the type; Content's at its right.
        pub(super) size: gtk::Label,
        /// Content's date modified, at its right.
        pub(super) modified: gtk::Label,
        /// Content's column of those lines.
        pub(super) properties_column: gtk::Box,
        /// Content's column of a picture's "Type:" and "Dimensions:",
        /// hidden for other items.
        pub(super) picture_column: gtk::Box,
        /// A picture's type, in [`Self::picture_column`].
        pub(super) picture_kind: gtk::Label,
        /// A picture's width and height, in [`Self::picture_column`].
        pub(super) picture_dimensions: gtk::Label,
    }

    impl FileCell {
        /// The widgets of Tiles' and Content's lines, made now if this is
        /// the first time they are needed.
        pub(super) fn line_widgets(&self) -> &LineWidgets {
            self.line_widgets.get_or_init(LineWidgets::default)
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FileCell {
        const NAME: &'static str = "OxFileCell";
        type Type = super::FileCell;
        type ParentType = gtk::Box;
    }

    impl ObjectImpl for FileCell {
        fn constructed(&self) {
            self.parent_constructed();
            let cell = self.obj();
            self.icon_frame.set_child(Some(&self.image));
            // The art a cut fades, and nothing else of the item (CLIP-002).
            self.image.add_css_class(super::ITEM_ART_CLASS);
            cell.append(&self.icon_frame);
            // Underlined in Folder Options' single-click mode (SEL-018).
            self.label.add_css_class(super::ITEM_NAME_CLASS);
            cell.append(&self.label);
        }
    }

    impl WidgetImpl for FileCell {}
    impl BoxImpl for FileCell {}
}

glib::wrapper! {
    /// An item's icon and name, as one row of the details view or one tile
    /// of the icon view.
    pub(crate) struct FileCell(ObjectSubclass<imp::FileCell>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl FileCell {
    /// An empty cell laid out for `layout`, with icons of `icon_size`
    /// logical pixels.
    pub(crate) fn new(layout: CellLayout, icon_size: i32) -> Self {
        let cell: Self = glib::Object::new();
        let imp = cell.imp();
        imp.icon_size.set(icon_size);
        // A folder until bound, so the cell has its full size from the start.
        imp.image.set_art(Art::Folder, icon_size);
        imp.badges_previews.set(matches!(
            layout,
            CellLayout::IconTile | CellLayout::Tile | CellLayout::ContentRow
        ));
        match layout {
            CellLayout::DetailsRow => cell.lay_out_as_row(),
            CellLayout::IconTile => cell.lay_out_as_tile(),
            CellLayout::CompactItem => {
                cell.lay_out_as_compact_item(COMPACT_NAME_CHARS);
                // Grouped, List heads each group's column with its title
                // alone, as Windows 11 does.
                cell.add_css_class("item-cell");
                cell.imp().heading_without_chevron.set(true);
            }
            CellLayout::SmallIconItem => {
                cell.lay_out_as_compact_item(SMALL_ICONS_NAME_CHARS);
                cell.imp().label.set_hexpand(true);
                // Grouped, a heading's row draws on its slots' cells
                // (VIEW-022), as in the other icon sizes.
                cell.add_css_class("item-cell");
            }
            CellLayout::Tile => cell.lay_out_with_lines(false),
            CellLayout::ContentRow => cell.lay_out_with_lines(true),
        }
        cell
    }

    /// Lays `part`, just made, over the icon: above the parts made for the
    /// icon before it in [`Self::parts_over_icon`], under the others.
    fn lay_over_icon(&self, part: &impl IsA<gtk::Widget>, order: usize) {
        let imp = self.imp();
        imp.icon_frame.add_overlay(part);
        let below = self
            .parts_over_icon()
            .into_iter()
            .take(order)
            .flatten()
            .next_back()
            .unwrap_or_else(|| imp.image.clone().upcast());
        part.insert_after(&imp.icon_frame, Some(&below));
    }

    /// The parts laid over the icon that were made, from the lowest up: the
    /// custom icon, the folder's picture, its contents, and a tile's check
    /// box. The tags' dots go above them, under a type's badge.
    fn parts_over_icon(&self) -> [Option<gtk::Widget>; 4] {
        let imp = self.imp();
        let check = Some(&imp.check).filter(|check| check.is_ancestor(&imp.icon_frame));
        [
            imp.custom_icon.get().map(|part| part.clone().upcast()),
            imp.folder_picture.get().map(|part| part.clone().upcast()),
            imp.folder_contents.get().map(|part| part.clone().upcast()),
            check.map(|part| part.clone().upcast()),
        ]
    }

    /// The picture shown in place of the art, made the first time.
    fn custom_icon(&self) -> &gtk::Picture {
        let imp = self.imp();
        imp.custom_icon.get_or_init(|| {
            let picture = gtk::Picture::new();
            picture.add_css_class(ITEM_ART_CLASS);
            picture.set_content_fit(gtk::ContentFit::Contain);
            picture.set_visible(false);
            let edge = imp.icon_size.get();
            picture.set_size_request(edge, edge);
            if imp.is_tile.get() {
                picture.set_halign(gtk::Align::Center);
            }
            self.lay_over_icon(&picture, 0);
            picture
        })
    }

    /// The folder's picture on its icon, made the first time.
    fn folder_picture(&self) -> &FolderPicture {
        let imp = self.imp();
        imp.folder_picture.get_or_init(|| {
            let picture = FolderPicture::default();
            picture.add_css_class(ITEM_ART_CLASS);
            picture.set_visible(false);
            picture.place_on_icon(imp.icon_size.get());
            self.lay_over_icon(&picture, 1);
            picture
        })
    }

    /// The folder's contents peeking out of its icon, made the first time.
    fn folder_contents(&self) -> &FolderContents {
        let imp = self.imp();
        imp.folder_contents.get_or_init(|| {
            let contents = FolderContents::default();
            contents.add_css_class(ITEM_ART_CLASS);
            contents.set_visible(false);
            contents.set_halign(gtk::Align::Center);
            contents.set_valign(gtk::Align::Center);
            contents.set_edge(imp.icon_size.get());
            self.lay_over_icon(&contents, 2);
            contents
        })
    }

    /// Shows the dots of the item's colour tags after the name of a row, or
    /// in the bottom right corner of a tile's icon.
    fn show_tag_dots(&self, colours: Option<ox_core::tags::ColourTags>) {
        let imp = self.imp();
        if imp.tag_dots_slot.get().is_none() && colours.is_none_or(ox_core::tags::ColourTags::is_empty) {
            return;
        }
        let dots = imp.tag_dots_slot.get_or_init(|| {
            let dots = crate::folder_view::tag_dots_box();
            if imp.is_tile.get() || imp.shows_item_lines.get() {
                dots.set_halign(gtk::Align::End);
                dots.set_valign(gtk::Align::End);
                self.lay_over_icon(&dots, 4);
            } else {
                self.append(&dots);
            }
            dots
        });
        crate::folder_view::show_tag_dots(dots, colours);
    }

    /// Shows `slot` of a grouped grid in place of an item: a group's
    /// heading (its chevron, "Today" and the start of its line), the
    /// rest of its line, or nothing. `None` brings the item's widgets back.
    pub(crate) fn show_group_slot(&self, slot: Option<&GroupSlot>) {
        let imp = self.imp();
        for binding in imp.slot_binding.take() {
            binding.unbind();
        }
        let watched = imp.slot.replace(slot.cloned());
        if let (Some(watched), Some(handler)) = (watched, imp.slot_watch.take()) {
            watched.disconnect(handler);
            // The cell goes on to show something else: the row it showed
            // loses the pointer it had through it.
            if slot != Some(&watched) && watched.hovered() {
                // Later: the row's other cells restyle, which GTK must not
                // see while it binds this one. The window follows the
                // keyboard itself (`window/group_headings.rs`).
                glib::idle_add_local_once(move || watched.set_row_hovered(false));
            }
        }
        let Some(slot) = slot else {
            self.clear_row_classes();
            if !self.has_css_class(GROUP_SLOT_CLASS) {
                return;
            }
            self.remove_css_class(GROUP_SLOT_CLASS);
            if let Some(span) = imp.slot_row.borrow().as_ref().and_then(WidgetExt::parent) {
                span.set_visible(false);
            }
            for (widget, shown) in imp.hidden_for_slot.take() {
                widget.set_visible(shown);
            }
            return;
        };
        if !self.has_css_class(GROUP_SLOT_CLASS) {
            self.hide_name_editor();
            imp.bound.set(None);
            let row = self.slot_row();
            let hidden: Vec<(gtk::Widget, bool)> =
                std::iter::successors(self.first_child(), WidgetExt::next_sibling)
                    .filter(|widget| Some(widget) != row.parent().as_ref())
                    .map(|widget| {
                        let shown = widget.is_visible();
                        widget.set_visible(false);
                        (widget, shown)
                    })
                    .collect();
            imp.hidden_for_slot.replace(hidden);
            self.add_css_class(GROUP_SLOT_CLASS);
        }
        let row = self.slot_row();
        let hit = row.first_child().expect("a slot row starts with its heading");
        let chevron = hit
            .first_child()
            .and_downcast::<gtk::Image>()
            .expect("a heading starts with its chevron");
        let title = chevron
            .next_sibling()
            .and_downcast::<gtk::Label>()
            .expect("the title follows the chevron");
        let line = hit.next_sibling().expect("a slot row ends with its line");
        let kind = slot.kind();
        let is_heading = kind == SlotKind::Heading;
        hit.set_visible(is_heading);
        chevron.set_visible(!imp.heading_without_chevron.get());
        line.set_visible(kind != SlotKind::Blank);
        row.set_visible(true);
        if let Some(span) = row.parent() {
            span.set_visible(true);
        }
        toggle_class(&row, HEADING_CLASS, is_heading);
        if is_heading {
            let text = slot.bind_property("text", &title, "label").sync_create().build();
            imp.slot_binding.borrow_mut().push(text);
        }
        let show_state = glib::clone!(
            #[weak(rename_to = cell)]
            self,
            #[weak]
            chevron,
            move |slot: &GroupSlot| {
                let in_row = slot.kind() != SlotKind::Blank;
                if slot.kind() == SlotKind::Heading {
                    let collapsed = slot.collapsed();
                    icons::set_icon(&chevron, chevron_icon(collapsed), HEADING_CHEVRON);
                    cell.announce_expanded(Some(!collapsed));
                } else {
                    cell.announce_expanded(None);
                }
                toggle_class(&cell, HEADING_ROW_CLASS, in_row);
                toggle_class(&cell, ROW_HOVER_CLASS, in_row && slot.hovered());
                toggle_class(&cell, ROW_FOCUS_CLASS, in_row && slot.focused());
                toggle_class(&cell, ROW_START_CLASS, slot.kind() == SlotKind::Heading);
                toggle_class(&cell, ROW_END_CLASS, in_row && slot.ends_row());
                toggle_class(&cell, ROW_FILLED_CLASS, in_row && slot.filled());
                cell.mark_item_widget(in_row, in_row && slot.filled());
            }
        );
        show_state(slot);
        let handler = slot.connect_notify_local(None, move |slot, _| show_state(slot));
        imp.slot_watch.replace(Some(handler));
    }

    /// Tells assistive technology whether the heading the cell shows is
    /// expanded, or, with `None`, that the cell shows no heading: GTK
    /// reuses a heading's cell for files, lines and blanks.
    fn announce_expanded(&self, expanded: Option<bool>) {
        if self.imp().announced_expanded.replace(expanded) == expanded {
            return;
        }
        match expanded {
            Some(expanded) => self.update_state(&[gtk::accessible::State::Expanded(Some(expanded))]),
            None => self.reset_state(gtk::AccessibleState::Expanded),
        }
    }

    /// Whether the cell tells assistive technology it is expanded, for
    /// tests.
    #[cfg(test)]
    pub(crate) fn announced_expanded(&self) -> Option<bool> {
        self.imp().announced_expanded.get()
    }

    /// Takes the heading row's looks off the cell, which shows an item.
    fn clear_row_classes(&self) {
        self.announce_expanded(None);
        for class in [
            HEADING_ROW_CLASS,
            ROW_HOVER_CLASS,
            ROW_FOCUS_CLASS,
            ROW_START_CLASS,
            ROW_END_CLASS,
        ] {
            toggle_class(self, class, false);
        }
        self.mark_item_widget(false, false);
    }

    /// Marks the row or tile GTK wraps the cell in as a heading's, or not,
    /// and as filled while its folded group is all selected: Details draws
    /// a heading's row by these classes. Never on the pointer's account, as restyling GTK's rows under the
    /// pointer can make it send the pointer's crossings again. Done once
    /// GTK has bound the cell, as changing a row's classes while GTK binds
    /// its cells upsets the list (see `cells/cell_owners.rs`).
    fn mark_item_widget(&self, heading: bool, filled: bool) {
        glib::idle_add_local_once(glib::clone!(
            #[weak(rename_to = cell)]
            self,
            move || {
                let item = std::iter::successors(cell.parent(), WidgetExt::parent)
                    .find(|widget| ["row", "child"].contains(&widget.css_name().as_str()));
                // Details fills a folded, selected heading's row by this
                // class, as its line cells cannot see the heading.
                if let Some(item) = item
                    .as_ref()
                    .filter(|item| item.has_css_class(ROW_FILLED_CLASS) != filled)
                {
                    toggle_class(item, ROW_FILLED_CLASS, filled);
                }
                if let Some(item) = item.filter(|item| item.has_css_class(HEADING_ROW_CLASS) != heading) {
                    toggle_class(&item, HEADING_ROW_CLASS, heading);
                    // A Details heading's box is drawn across the columns
                    // by each column's cell, which GTK clips to the column:
                    // its pieces overlap only while the cells let them.
                    let overflow = if heading {
                        gtk::Overflow::Visible
                    } else {
                        gtk::Overflow::Hidden
                    };
                    for cell in std::iter::successors(item.first_child(), WidgetExt::next_sibling) {
                        cell.set_overflow(overflow);
                    }
                }
            }
        ));
    }

    /// The group slot the cell shows, while it shows one.
    pub(crate) fn slot(&self) -> Option<GroupSlot> {
        self.imp().slot.borrow().clone()
    }

    /// Lays a Details heading out across its row again, once a column's
    /// width changed where the Name cell's own did not.
    pub(crate) fn respan_heading(&self) {
        if !self.has_css_class(GROUP_SLOT_CLASS) {
            return;
        }
        let span = self.imp().slot_row.borrow().as_ref().and_then(WidgetExt::parent);
        if let Some(span) = span.and_downcast::<HeadingSpan>() {
            span.respan();
        }
    }

    /// The heading row of a slot, made the first time a slot shows: the
    /// chevron, the title and the rest of the row. The window handles
    /// clicks on it (`window/group_headings.rs`).
    fn slot_row(&self) -> gtk::Box {
        let imp = self.imp();
        if let Some(row) = imp.slot_row.borrow().as_ref() {
            return row.clone();
        }
        let chevron = icons::image(chevron_icon(false), HEADING_CHEVRON);
        chevron.add_css_class("group-chevron");
        let title = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .single_line_mode(true)
            .css_classes(["group-title"])
            .build();
        // The rest of the row after the title: Windows 11 draws no line
        // there, so it is an empty filler that only takes the room, and
        // the slots after it in a grid's row carry it on.
        let rest = gtk::Box::builder()
            .hexpand(true)
            .css_classes(["group-rest"])
            .build();
        let row = gtk::Box::builder()
            .spacing(10)
            .hexpand(true)
            .css_classes(["group-header"])
            .build();
        // The chevron and the title, which the rest of the row follows.
        let hit = gtk::Box::builder()
            .spacing(8)
            .css_classes(["group-heading-hit"])
            .build();
        hit.append(&chevron);
        hit.append(&title);
        row.append(&hit);
        row.append(&rest);
        // The pointer anywhere over a heading's row, its heading or a slot
        // carrying the row on, lights the whole row, as in Windows 11. Only
        // a change of state restyles anything.
        let motion = gtk::EventControllerMotion::new();
        let hover = glib::clone!(
            #[weak(rename_to = cell)]
            self,
            move |hovered: bool| {
                if let Some(slot) = cell.slot() {
                    if slot.hovered() != hovered {
                        slot.set_row_hovered(hovered);
                    }
                }
            }
        );
        let enter = hover.clone();
        motion.connect_enter(move |_, _, _| enter(true));
        let moved = hover.clone();
        motion.connect_motion(move |_, _, _| moved(true));
        motion.connect_leave(move |_| hover(false));
        self.add_controller(motion);
        // The keyboard on a heading rings its whole row; the grid gives it
        // to the item widget around the cell.
        let span = HeadingSpan::new(&row, imp.is_details_row.get());
        if imp.is_tile.get() {
            // An icon tile is too narrow for a month's name (HOME-019).
            span.span_grid();
        }
        self.append(&span);
        imp.slot_row.replace(Some(row.clone()));
        row
    }

    /// The heading text the cell shows while it is a heading, for tests.
    #[cfg(test)]
    pub(crate) fn group_heading(&self) -> Option<String> {
        let row = self.imp().slot_row.borrow().clone()?;
        let title = row
            .first_child()?
            .first_child()?
            .next_sibling()
            .and_downcast::<gtk::Label>()?;
        (row.is_visible() && title.is_visible()).then(|| title.text().to_string())
    }

    /// The check box and the icon left of the name with the type under
    /// it: a tile with the size under them, or a Content row with the date
    /// modified and the size at its right (VIEW-071).
    fn lay_out_with_lines(&self, content: bool) {
        let imp = self.imp();
        let widgets = imp.line_widgets();
        imp.shows_item_lines.set(true);
        imp.is_content_row.set(content);
        // Tiles and Content draw an item's hover and selection on its cell,
        // not on the grid's slot, so a heading's slots show none.
        self.add_css_class("item-cell");
        // The cell spans its tile or row, so the lines can use its width
        // and Content's date and size line up at its right on every row.
        self.set_hexpand(true);
        self.set_orientation(gtk::Orientation::Horizontal);
        self.set_spacing(if content { CONTENT_ICON_GAP } else { LINES_ICON_GAP });
        self.put_check_before_icon();
        imp.icon_frame.set_valign(gtk::Align::Center);
        // The name moves into the lines beside the icon.
        self.remove(&imp.label);
        let lines = &widgets.lines;
        lines.set_orientation(gtk::Orientation::Vertical);
        // Content keeps the name on the row's first line, level with its
        // date, whether a line follows it or not, as Windows 11 does.
        lines.set_valign(if content {
            gtk::Align::Start
        } else {
            gtk::Align::Center
        });
        lines.set_hexpand(true);
        lines.add_css_class("item-lines");
        let label = &imp.label;
        label.set_xalign(0.0);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.set_single_line_mode(true);
        lines.append(label);
        for line in [&widgets.kind, &widgets.size, &widgets.modified] {
            line.set_xalign(0.0);
            line.set_ellipsize(pango::EllipsizeMode::End);
            line.set_single_line_mode(true);
            line.add_css_class("cell-dim");
        }
        lines.append(&widgets.kind);
        if !content {
            // A tile's name runs onto a second line and is cut with "..."
            // after it, as Windows 11's Tiles; the size then gives way, so
            // a tile keeps three lines (measured on its capture).
            label.set_single_line_mode(false);
            label.set_wrap(true);
            label.set_wrap_mode(pango::WrapMode::WordChar);
            label.set_lines(TILE_NAME_LINES);
            lines.append(&widgets.size);
            let cell = self.downgrade();
            let frame = TileLines::new(lines, move || {
                if let Some(cell) = cell.upgrade() {
                    cell.make_room_for_a_long_tile_name();
                }
            });
            frame.set_hexpand(true);
            frame.set_valign(gtk::Align::Center);
            self.append(&frame);
            return;
        }
        let pictures = &widgets.picture_column;
        pictures.set_orientation(gtk::Orientation::Vertical);
        pictures.set_valign(gtk::Align::Start);
        pictures.add_css_class("item-properties");
        pictures.set_visible(false);
        for (caption, value) in [
            (ox_core::i18n::gettext("Type:"), &widgets.picture_kind),
            (ox_core::i18n::gettext("Dimensions:"), &widgets.picture_dimensions),
        ] {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            line.append(&dim_cell_label_with(&caption));
            value.set_xalign(0.0);
            value.set_ellipsize(pango::EllipsizeMode::End);
            value.set_single_line_mode(true);
            line.append(value);
            pictures.append(&line);
        }
        let properties = &widgets.properties_column;
        properties.set_orientation(gtk::Orientation::Vertical);
        properties.set_valign(gtk::Align::Start);
        // ContentColumns places the column; only the name takes the room
        // to spare.
        properties.set_hexpand(false);
        properties.add_css_class("item-properties");
        let mut captioned = Vec::new();
        for (caption, value) in [
            (ox_core::i18n::gettext("Date modified:"), &widgets.modified),
            (ox_core::i18n::gettext("Size:"), &widgets.size),
        ] {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 4);
            let caption = dim_cell_label_with(&caption);
            line.append(&caption);
            value.remove_css_class("cell-dim");
            line.append(value);
            properties.append(&line);
            captioned.push(line);
        }
        // The date is as wide on every row, so the column starts at the
        // same place on each.
        widgets.modified.set_width_chars(CONTENT_DATE_CHARS);
        imp.line_widgets()
            .modified
            .set_max_width_chars(CONTENT_DATE_CHARS);
        // Content's columns start where Windows 11 starts them.
        let columns = ContentColumns::new(lines, pictures, properties);
        columns.set_hexpand(true);
        self.append(&columns);
        imp.properties.replace(captioned);
    }

    /// The check box and the icon left of a one-line name that is cut off
    /// with an ellipsis.
    fn lay_out_as_row(&self) {
        self.imp().is_details_row.set(true);
        self.set_orientation(gtk::Orientation::Horizontal);
        self.set_spacing(ROW_ICON_GAP);
        self.put_check_before_icon();
        self.imp().image.add_css_class("row-icon");
        let label = &self.imp().label;
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.set_single_line_mode(true);
    }

    /// The check box and the icon left of a one-line name `name_chars`
    /// wide: [`COMPACT_NAME_CHARS`] in List, at least
    /// [`SMALL_ICONS_NAME_CHARS`] in Small icons, whose column sets it.
    fn lay_out_as_compact_item(&self, name_chars: i32) {
        self.set_orientation(gtk::Orientation::Horizontal);
        self.set_spacing(COMPACT_ICON_GAP);
        self.put_check_before_icon();
        let label = &self.imp().label;
        label.set_xalign(0.0);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.set_single_line_mode(true);
        label.set_width_chars(name_chars);
        label.set_max_width_chars(name_chars);
    }

    /// The icon above a centred name wrapped to two lines, or whole while
    /// the item is selected and has the keyboard ([`OverflowName`]).
    fn lay_out_as_tile(&self) {
        self.set_orientation(gtk::Orientation::Vertical);
        self.set_spacing(TILE_ICON_GAP);
        self.set_valign(gtk::Align::Start);
        // The check box sits in the tile's top left corner, as Explorer's:
        // the frame spans the tile, and the icon stays centred in it at its
        // own size, so nothing moves.
        let imp = self.imp();
        imp.is_tile.set(true);
        // Grouped, a heading's row draws its height, hover, selection and
        // focus on the cells of its slots, as in Tiles (VIEW-022).
        self.add_css_class("item-cell");
        imp.icon_frame.set_halign(gtk::Align::Fill);
        imp.image.set_halign(gtk::Align::Center);
        imp.check.set_halign(gtk::Align::Start);
        imp.check.set_valign(gtk::Align::Start);
        imp.check.add_css_class("on-icon");
        imp.icon_frame.add_overlay(&imp.check);
        let label = &self.imp().label;
        label.set_wrap(true);
        label.set_wrap_mode(pango::WrapMode::WordChar);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.set_justify(gtk::Justification::Center);
        // A long name is cut short in its tile, or shows whole over the
        // items under it while it has the keyboard, as in Windows 11.
        self.remove(label);
        let frame = OverflowName::new(label);
        frame.add_css_class("icon-name");
        self.append(&frame);
    }

    /// Puts the check box first in a row, centred on the line.
    fn put_check_before_icon(&self) {
        let check = &self.imp().check;
        check.set_valign(gtk::Align::Center);
        self.prepend(check);
    }

    /// Shows `item`: its art and its name, and in Tiles and Content its
    /// type, size and date modified. A rename in place ends when the cell
    /// now shows another item, or the same one listed again; it goes on
    /// when GTK binds the same item again because only whether it is
    /// selected changed, as a click away from the name field does before
    /// the field hears that it lost the keyboard (OPS-010).
    pub(crate) fn bind(&self, item: &FileItem) {
        let imp = self.imp();
        let is_same_item = imp.bound.upgrade().is_some_and(|bound| bound == *item);
        imp.bound.set(Some(item));
        if !is_same_item {
            self.hide_name_editor();
        }
        self.show_art(item);
        imp.label.set_text(&item.entry().name);
        self.show_tag_dots(item.entry().meta.colour_tags);
        if imp.shows_item_lines.get() {
            let mut lines = ItemLines::of(item);
            let folder_like = opens_as_folder(item);
            if imp.is_content_row.get() {
                self.show_picture_column(item, &lines.kind);
                // Windows 11's Content rows put nothing under a name that
                // has no author or tags to show, and give a folder or a
                // ZIP archive its date alone (measured on its capture).
                lines.kind.clear();
                if folder_like {
                    lines.size.clear();
                }
            } else if folder_like {
                // Its Tiles give a folder or a ZIP archive its name alone.
                lines.kind.clear();
                lines.size.clear();
            }
            self.show_item_lines(&lines);
        }
    }

    /// Shows a picture's type, `kind`, and its dimensions in Content's
    /// middle column, as Windows 11 does; hides the column for other items.
    fn show_picture_column(&self, item: &FileItem, kind: &str) {
        let imp = self.imp();
        let entry = item.entry();
        let is_picture = !entry.is_dir
            && entry
                .content_type
                .as_deref()
                .is_some_and(|kind| kind.starts_with("image/"));
        imp.line_widgets().picture_column.set_visible(is_picture);
        if !is_picture {
            return;
        }
        imp.line_widgets().picture_kind.set_text(kind);
        // Read off the main thread, as a slow drive or a damaged picture
        // would hold the window up, and shown if the cell still shows the
        // item then; known dimensions show at once.
        let key = (entry.uri.clone(), entry.modified);
        if let Some(known) = DIMENSIONS.with_borrow(|known| known.get(&key).copied()) {
            self.show_picture_dimensions(known);
            return;
        }
        self.show_picture_dimensions(None);
        // One read for each picture, whichever cells ask while it runs.
        let waiter = (self.downgrade(), item.downgrade());
        let is_new = PENDING_DIMENSIONS.with_borrow_mut(|pending| {
            if let Some(read) = pending.get_mut(&key) {
                read.waiting.push(waiter);
                return false;
            }
            if pending.len() >= MOST_DIMENSIONS_PENDING {
                let oldest = pending
                    .iter()
                    .min_by_key(|(_, read)| read.asked)
                    .map(|(key, _)| key.clone());
                if let Some(read) = oldest.and_then(|oldest| pending.remove(&oldest)) {
                    if let Some(handle) = read.read {
                        handle.abort();
                    }
                }
            }
            let asked = DIMENSIONS_ASKED.get().wrapping_add(1);
            DIMENSIONS_ASKED.set(asked);
            pending.insert(
                key.clone(),
                PendingRead {
                    waiting: vec![waiter],
                    asked,
                    read: None,
                },
            );
            true
        });
        if is_new {
            let handle = read_dimensions(key.clone());
            PENDING_DIMENSIONS.with_borrow_mut(|pending| {
                if let Some(read) = pending.get_mut(&key) {
                    read.read = Some(handle);
                }
            });
        }
    }

    /// Shows a picture's `dimensions` in Content's "Dimensions:", or hides
    /// that line without them.
    fn show_picture_dimensions(&self, dimensions: Option<(i32, i32)>) {
        let imp = self.imp();
        let text = dimensions
            .map(|(width, height)| format!("{width} x {height}"))
            .unwrap_or_default();
        imp.line_widgets().picture_dimensions.set_text(&text);
        if let Some(line) = imp.line_widgets().picture_dimensions.parent() {
            line.set_visible(!text.is_empty());
        }
    }

    /// The dimensions Content's row shows, for tests.
    #[cfg(test)]
    pub(crate) fn shown_picture_dimensions(&self) -> String {
        self.imp().line_widgets().picture_dimensions.text().to_string()
    }

    /// Shows `item`'s art and emblems, as File icons now has them
    /// (LOOK-029).
    pub(crate) fn show_art(&self, item: &FileItem) {
        let imp = self.imp();
        let icon_size = imp.icon_size.get();
        imp.image.set_art(item.art(), icon_size);
        imp.image.set_emblems(item.emblems(), icon_size);
    }

    /// Shows `lines` beside the name, each line hidden while empty.
    fn show_item_lines(&self, lines: &ItemLines) {
        let imp = self.imp();
        for (label, text) in [
            (&imp.line_widgets().kind, &lines.kind),
            (&imp.line_widgets().size, &lines.size),
            (&imp.line_widgets().modified, &lines.modified),
        ] {
            label.set_text(text);
            label.set_visible(!text.is_empty());
        }
        // Content's lines go with their captions.
        for line in imp.properties.borrow().iter() {
            let shows = std::iter::successors(line.first_child(), WidgetExt::next_sibling)
                .last()
                .is_some_and(|value| value.is_visible());
            line.set_visible(shows);
        }
    }

    /// Hides a tile's size while its name takes two lines, so the tile
    /// keeps the three lines Windows 11's has: name, name, type. GTK has
    /// just laid the name out ([`TileLines`]); the size changes after this
    /// allocation.
    fn make_room_for_a_long_tile_name(&self) {
        let imp = self.imp();
        let wraps = imp.label.layout().line_count() > 1;
        let shows_size = !wraps && !imp.line_widgets().size.text().is_empty();
        if imp.line_widgets().size.is_visible() == shows_size
            && imp.label.has_css_class(WRAPPED_NAME_CLASS) == wraps
        {
            return;
        }
        let label = imp.label.downgrade();
        let size = imp.line_widgets().size.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(size) = size.upgrade() {
                size.set_visible(shows_size);
            }
            if let Some(label) = label.upgrade() {
                toggle_class(&label, WRAPPED_NAME_CLASS, wraps);
            }
        });
    }

    /// The type, size and date modified the cell shows beside the name,
    /// for tests; `None` outside Tiles and Content.
    #[cfg(test)]
    pub(crate) fn shown_item_lines(&self) -> Option<ItemLines> {
        let imp = self.imp();
        imp.shows_item_lines.get().then(|| ItemLines {
            kind: imp.line_widgets().kind.text().to_string(),
            size: imp.line_widgets().size.text().to_string(),
            modified: imp.line_widgets().modified.text().to_string(),
        })
    }

    /// Shows `name` as the item's name: its own, or without a known type's
    /// extension (VIEW-069), with `words`, which a search looks for, marked
    /// in it as Windows 11 marks them in its results (SRCH-046).
    pub(crate) fn show_name(&self, name: &str, words: &[String]) {
        let label = &self.imp().label;
        label.set_text(name);
        let attributes = marked_words(name, words).unwrap_or_default();
        // A name that wraps breaks where Windows breaks it, with no hyphen
        // added at the break ("2026.xl-sx").
        attributes.insert(pango::AttrInt::new_insert_hyphens(false));
        label.set_attributes(Some(&attributes));
    }

    /// The byte ranges of the name marked as found, for tests.
    #[cfg(test)]
    pub(crate) fn marked_ranges(&self) -> Vec<(u32, u32)> {
        let Some(attributes) = self.imp().label.attributes() else {
            return Vec::new();
        };
        attributes
            .attributes()
            .iter()
            .filter(|attribute| attribute.type_() == gtk::pango::AttrType::Background)
            .map(|attribute| (attribute.start_index(), attribute.end_index()))
            .collect()
    }

    /// The box that holds the name: the cell itself, or the lines beside
    /// the icon of Tiles and Content.
    fn name_box(&self) -> gtk::Box {
        self.name_widget()
            .parent()
            .and_downcast::<gtk::Box>()
            .unwrap_or_else(|| self.clone().upcast())
    }

    /// The name's widget in its box: its label, or on an icon tile the
    /// frame that lets a long name run below the tile ([`OverflowName`]).
    fn name_widget(&self) -> gtk::Widget {
        let label = &self.imp().label;
        label
            .parent()
            .filter(ObjectExt::is::<OverflowName>)
            .unwrap_or_else(|| label.clone().upcast())
    }

    /// Puts `editor` in the name's place, to rename the item in place: on
    /// the name's own line in Tiles and Content.
    pub(crate) fn show_name_editor(&self, editor: &gtk::Entry) {
        self.hide_name_editor();
        self.mark_item_being_renamed(true);
        let imp = self.imp();
        let name = self.name_widget();
        self.name_box().insert_child_after(editor, Some(&name));
        name.set_visible(false);
        imp.name_editor.replace(Some(editor.clone()));
    }

    /// Whether `point`, in the cell's coordinates, is on the name's text
    /// rather than beside it. A tile's name is centered in its label, so
    /// the text is where Pango lays its lines out, not at the label's
    /// left edge (OPS-011).
    pub(crate) fn name_text_contains(&self, point: gtk::graphene::Point) -> bool {
        let label = &self.imp().label;
        let Some(point) = self.compute_point(label, &point).filter(|_| label.is_visible()) else {
            return false;
        };
        let (left, top) = label.layout_offsets();
        let (_, lines) = label.layout().pixel_extents();
        #[expect(clippy::cast_precision_loss, reason = "label sizes are small")]
        let text = gtk::graphene::Rect::new(
            (left + lines.x()) as f32,
            (top + lines.y()) as f32,
            lines.width() as f32,
            lines.height() as f32,
        );
        text.contains_point(&point)
    }

    /// Whether `point`, in the cell's coordinates, is right of the end of
    /// the name's text: on the empty part of a details row, whose icon and
    /// name are the item (SEL-012). Never while the name is being renamed,
    /// as the text field takes the whole cell, nor before the name is laid
    /// out, when where it ends is not known yet.
    pub(crate) fn is_past_name(&self, point: gtk::graphene::Point) -> bool {
        let label = &self.imp().label;
        if !label.is_mapped() || label.width() == 0 {
            return false;
        }
        let Some(in_label) = self.compute_point(label, &point) else {
            return false;
        };
        let (left, _) = label.layout_offsets();
        let (width, _) = label.layout().pixel_size();
        f64::from(in_label.x()) > f64::from(left + width)
    }

    /// Shows the name again in place of the text field, if one shows.
    pub(crate) fn hide_name_editor(&self) {
        let imp = self.imp();
        let Some(editor) = imp.name_editor.take() else {
            return;
        };
        self.name_box().remove(&editor);
        self.name_widget().set_visible(true);
        self.mark_item_being_renamed(false);
    }

    /// Marks the row or tile that holds the cell while its name is edited
    /// in place (`.renaming`), which then draws no focus outline, as
    /// Windows 11 draws none around an item being renamed (OPS-010).
    fn mark_item_being_renamed(&self, renaming: bool) {
        let marked = &self.imp().renaming_item;
        // The one marked, even when the cell has left it since.
        if let Some(item) = marked.upgrade() {
            item.remove_css_class(RENAMING_CLASS);
        }
        marked.set(None);
        if !renaming {
            return;
        }
        let item = std::iter::successors(self.parent(), WidgetExt::parent)
            .find(|widget| matches!(widget.css_name().as_str(), "row" | "child"));
        if let Some(item) = item {
            item.add_css_class(RENAMING_CLASS);
            marked.set(Some(&item));
        }
    }

    /// Whether the name is cut short with an ellipsis where it is shown.
    pub(crate) fn name_is_elided(&self) -> bool {
        self.imp().label.layout().is_ellipsized()
    }

    /// The name label, for tests of what a view shows.
    #[cfg(test)]
    pub(crate) fn name(&self) -> String {
        self.imp().label.text().to_string()
    }

    /// The art the icon shows, for tests.
    #[cfg(test)]
    pub(crate) fn art(&self) -> Option<Art> {
        self.imp().image.art()
    }

    /// The emblems the icon shows, for tests.
    #[cfg(test)]
    pub(crate) fn emblems(&self) -> crate::icons::Emblems {
        self.imp().image.shown_emblems()
    }
}

/// What screen readers call a file list: "Items View", as Windows names
/// Explorer's list.
pub(crate) const ITEMS_VIEW_NAME: &str = crate::i18n::message_id("Items View");

/// How a file list describes itself to screen readers: what typing does
/// there (`#main`'s `aria-label` in the web app).
pub(crate) const ITEMS_VIEW_HINT: &str =
    crate::i18n::message_id("Folder contents — type a filename prefix to select");

/// Names a file view for screen readers as Windows names Explorer's list,
/// [`ITEMS_VIEW_NAME`], with the typing hint, [`ITEMS_VIEW_HINT`], as its
/// description only.
pub(crate) fn label_view(view: &gtk::Widget) {
    view.update_property(&[
        gtk::accessible::Property::Label(ox_core::i18n::gettext_static(ITEMS_VIEW_NAME)),
        gtk::accessible::Property::Description(ox_core::i18n::gettext_static(ITEMS_VIEW_HINT)),
    ]);
}

/// Connects `factory` so every list item shows a [`FileCell`] in
/// `layout`, with icons of `icon_size` logical pixels, its row's tooltip,
/// and each cell registered in `owners`, which dims the cells of cut
/// items. `rows` maps the view's positions to the listing's, as it may
/// list group slots among the items ([`GroupSlot`]): a slot's cell
/// shows its heading or line, and can be neither selected nor activated.
pub(crate) fn connect_mapped_file_cells(
    factory: &gtk::SignalListItemFactory,
    layout: CellLayout,
    icon_size: i32,
    owners: &Rc<CellOwners>,
    rows: &ViewRows,
) {
    let setup_owners = Rc::clone(owners);
    let rows = rows.clone();
    factory.connect_setup(move |factory, object| {
        let cell = FileCell::new(layout, icon_size);
        let list_item = as_list_item(object);
        list_item.set_child(Some(&cell));
        cell.imp().list_item.set(Some(list_item));
        setup_owners.register_mapped(&cell, list_item, factory, &rows);
        show_row_tooltip(&cell, &setup_owners, |_| None, TooltipCell::Item);
        cell.follow_item_check(list_item, &setup_owners);
    });
    let bind_owners = Rc::clone(owners);
    factory.connect_bind(move |_, object| {
        let list_item = as_list_item(object);
        let cell = list_item.child().and_downcast::<FileCell>();
        if let (Some(slot), Some(cell)) = (list_item.item().and_downcast::<GroupSlot>(), cell.as_ref()) {
            show_slot_item(list_item, cell, Some(&slot));
            // GTK reuses list items: a heading bound where a file was is
            // not heard with that file's details.
            list_item.set_accessible_description("");
            CellOwners::unstyle_cell(cell);
            return;
        }
        if let Some(cell) = cell.as_ref().filter(|cell| cell.has_css_class(GROUP_SLOT_CLASS)) {
            show_slot_item(list_item, cell, None);
        }
        if let (Some(item), Some(cell)) = (bound_item(list_item), cell) {
            // A tile is named after its item (`aria-label` in app.js), as
            // it shows the name.
            let name = bind_owners.shown_name(&item);
            list_item.set_accessible_label(&name);
            list_item.set_accessible_description(&row_tooltip::spoken_infotip(&item));
            cell.bind(&item);
            cell.show_name(&name, &bind_owners.marked_words());
            cell.show_item_check(bind_owners.shows_item_checks());
            // A cell bound while it showed a group's heading, or while no
            // item, missed the last change of whether check boxes take
            // clicks (Ctrl held or not).
            cell.item_check_takes_clicks(bind_owners.item_checks_take_clicks());
            cell.look_up_picture(&item, bind_owners.previews());
            bind_owners.style_cell(&cell, &item);
        }
    });
    factory.connect_unbind(|_, object| {
        let list_item = as_list_item(object);
        if crate::thumbnails::trace::enabled() {
            if let Some(item) = bound_item(list_item) {
                crate::thumbnails::trace::event("unbind", &item.entry().uri);
            }
        }
        if let Some(cell) = list_item.child().and_downcast::<FileCell>() {
            cell.cancel_picture_lookup();
        }
    });
}

/// The CSS class of the row or tile whose name is edited in place.
const RENAMING_CLASS: &str = "renaming";

/// Whether `widget` is part of a grid slot that shows no item and is no
/// heading's row (a blank), or the grid's child holding one: blank space
/// for clicks and the rubber band (VIEW-071). A group's heading row takes
/// clicks and the keyboard itself (VIEW-022).
pub(crate) fn is_in_group_slot(widget: &gtk::Widget) -> bool {
    std::iter::successors(Some(widget.clone()), WidgetExt::parent)
        .chain(widget.first_child())
        .filter_map(|widget| widget.downcast::<FileCell>().ok())
        .any(|cell| {
            cell.has_css_class(GROUP_SLOT_CLASS)
                && cell.slot().is_none_or(|slot| slot.kind() == SlotKind::Blank)
        })
}

/// Makes `list_item` show `slot`, which no one selects or opens, or an
/// item again with `None`. A heading takes the keyboard, as Windows 11
/// rests it on a group's heading, where Left and Right collapse and expand
/// the group; a heading's line and a blank do not.
fn show_slot_item(list_item: &gtk::ListItem, cell: &FileCell, slot: Option<&GroupSlot>) {
    let is_item = slot.is_none();
    let is_heading = slot.is_some_and(|slot| slot.kind() == SlotKind::Heading);
    list_item.set_selectable(is_item);
    list_item.set_activatable(is_item);
    list_item.set_focusable(is_item || is_heading);
    cell.show_group_slot(slot);
    if let Some(slot) = slot {
        // A screen reader hears the heading's text as the heading shows
        // it, after a change too: the slot keeps its object while its
        // group stays, so GTK does not bind it again.
        let label = slot
            .bind_property("text", list_item, "accessible-label")
            .sync_create()
            .build();
        cell.imp().slot_binding.borrow_mut().push(label);
    }
}
