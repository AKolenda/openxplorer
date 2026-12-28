// SPDX-License-Identifier: AGPL-3.0-only
//! The analyzer's treemap: the shown folder's contents as nested
//! rectangles, each as large as what it takes, coloured by kind.
//!
//! Drawn as the drive ring of Properties is drawn
//! (`properties/space_ring.rs`): [`render`] computes the pixels at the
//! device's scale and the widget shows them as a texture in a
//! `gtk::Picture`; nothing is drawn with Cairo. The layout is
//! `ox_core::sizes::nested_layout`'s squarified treemap. The colours come
//! from the skin (`disk-usage.css`) through hidden helper widgets. Folder
//! names sit in a strip at the top of their tiles, as labels laid over the
//! picture. Moving the pointer outlines the tile under it and names it in
//! a tooltip; a click selects a tile, a double-click opens a folder's and a
//! right-click asks for its menu, each through the handler the window set.
//! The list beside the treemap is the keyboard's way to the same items.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};
use ox_core::sizes::{has_header, nested_layout, DiskUsageKind, DiskUsageNode, NestedOptions, Rect};

use super::SharedTree;
use crate::icons::FileType;

/// An RGBA colour, not premultiplied.
type Rgba = [u8; 4];

/// The room a folder's tile keeps around its contents.
const PADDING: f64 = 3.0;
/// The strip a tall enough folder keeps for its name.
const HEADER: f64 = 18.0;
/// The most names laid over the picture.
const MAX_LABELS: usize = 80;
/// The narrowest tile that shows its name.
const LABEL_MIN_WIDTH: f64 = 56.0;

/// What colour a tile takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Category {
    Folder,
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Code,
    Other,
}

impl Category {
    /// Every category, in the order of the swatches.
    const ALL: [Category; 8] = [
        Category::Folder,
        Category::Image,
        Category::Video,
        Category::Audio,
        Category::Document,
        Category::Archive,
        Category::Code,
        Category::Other,
    ];

    /// The category of `node`.
    pub(super) fn of(node: &DiskUsageNode) -> Self {
        match node.kind {
            DiskUsageKind::Folder => Category::Folder,
            DiskUsageKind::OtherFiles => Category::Other,
            DiskUsageKind::File if is_archive_like(&node.name) => Category::Archive,
            DiskUsageKind::File => match FileType::of(&node.name, None) {
                FileType::Image => Category::Image,
                FileType::Video => Category::Video,
                FileType::Audio => Category::Audio,
                FileType::Archive | FileType::Package | FileType::Disc => Category::Archive,
                FileType::Code | FileType::Script | FileType::Executable => Category::Code,
                FileType::Document
                | FileType::Text
                | FileType::Spreadsheet
                | FileType::Pdf
                | FileType::Shortcut => Category::Document,
            },
        }
    }

    /// The CSS class of its swatch.
    fn css_class(self) -> &'static str {
        match self {
            Category::Folder => "folder",
            Category::Image => "image",
            Category::Video => "video",
            Category::Audio => "audio",
            Category::Document => "document",
            Category::Archive => "archive",
            Category::Code => "code",
            Category::Other => "other",
        }
    }
}

/// True for a ZIP archive or a disk image, which the file types leave
/// to their own icons but the treemap colours as archives.
fn is_archive_like(name: &str) -> bool {
    let name = name.to_lowercase();
    [".zip", ".iso", ".img"]
        .iter()
        .any(|extension| name.ends_with(extension))
}

/// The treemap's colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Palette {
    /// Each [`Category`], in [`Category::ALL`]'s order.
    pub(super) fills: [Rgba; 8],
    /// The lines between tiles.
    pub(super) edge: Rgba,
    /// The outline of the tile under the pointer.
    pub(super) hover: Rgba,
    /// The outline of the selected tile.
    pub(super) selected: Rgba,
}

impl Palette {
    fn fill(&self, category: Category) -> Rgba {
        let index = Category::ALL
            .iter()
            .position(|&each| each == category)
            .unwrap_or(0);
        self.fills[index]
    }
}

/// One tile as it is drawn.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Tile {
    /// The child indexes from the shown folder.
    pub(crate) path: Vec<usize>,
    /// Where it is, in logical pixels.
    pub(crate) rect: Rect,
    /// Its colour.
    pub(super) category: Category,
}

/// What the picture shows besides its tiles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Marks<'a> {
    /// The tile under the pointer.
    pub(super) hovered: Option<&'a [usize]>,
    /// The selected tile.
    pub(super) selected: Option<&'a [usize]>,
}

/// The pixels of `tiles` in a picture `width` × `height` device pixels,
/// `scale` device pixels per logical pixel, as premultiplied RGBA rows.
/// Tiles are filled in order, so a folder's contents cover it but for its
/// padding; each tile has an edge line at its right and bottom, and the
/// hovered and selected tiles an outline.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "pixel coordinates far inside every type's range"
)]
pub(super) fn render(
    tiles: &[Tile],
    width: usize,
    height: usize,
    scale: f64,
    palette: &Palette,
    marks: Marks<'_>,
) -> Vec<u8> {
    let mut image = vec![0_u8; width * height * 4];
    let to_pixels = |rect: &Rect| -> (usize, usize, usize, usize) {
        let x0 = (rect.x * scale).round().max(0.0) as usize;
        let y0 = (rect.y * scale).round().max(0.0) as usize;
        let x1 = ((rect.x + rect.width) * scale).round().max(0.0) as usize;
        let y1 = ((rect.y + rect.height) * scale).round().max(0.0) as usize;
        (x0.min(width), y0.min(height), x1.min(width), y1.min(height))
    };
    let edge = (scale.round() as usize).max(1);
    for tile in tiles {
        let (x0, y0, x1, y1) = to_pixels(&tile.rect);
        // A tile too small for a whole pixel draws nothing.
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        let fill = shade(palette.fill(tile.category), tile.path.len());
        fill_rect(&mut image, width, (x0, y0, x1, y1), fill);
        // A line at the right and the bottom keeps neighbours apart.
        fill_rect(
            &mut image,
            width,
            (x1.saturating_sub(edge).max(x0), y0, x1, y1),
            palette.edge,
        );
        fill_rect(
            &mut image,
            width,
            (x0, y1.saturating_sub(edge).max(y0), x1, y1),
            palette.edge,
        );
    }
    let outline = (2.0 * scale).round() as usize;
    for (path, colour) in [(marks.selected, palette.selected), (marks.hovered, palette.hover)] {
        let Some(tile) = path.and_then(|path| tiles.iter().find(|tile| tile.path == path)) else {
            continue;
        };
        let (x0, y0, x1, y1) = to_pixels(&tile.rect);
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        // The outline stays inside the tile, however thin it is.
        let band = outline.min((x1 - x0) / 2).min((y1 - y0) / 2).max(1);
        let (right, bottom) = ((x0 + band).min(x1), (y0 + band).min(y1));
        let (left, top) = (x1.saturating_sub(band).max(x0), y1.saturating_sub(band).max(y0));
        fill_rect(&mut image, width, (x0, y0, x1, bottom), colour);
        fill_rect(&mut image, width, (x0, top, x1, y1), colour);
        fill_rect(&mut image, width, (x0, y0, right, y1), colour);
        fill_rect(&mut image, width, (left, y0, x1, y1), colour);
    }
    image
}

/// `colour` made lighter for each level below the first, so nested
/// folders stand apart.
fn shade(colour: Rgba, depth: usize) -> Rgba {
    let steps = u32::try_from(depth.saturating_sub(1).min(4)).unwrap_or(4);
    let mix = |channel: u8| -> u8 {
        let channel = u32::from(channel);
        let lighter = channel + (255 - channel) * steps * 8 / 100;
        u8::try_from(lighter.min(255)).unwrap_or(u8::MAX)
    };
    [mix(colour[0]), mix(colour[1]), mix(colour[2]), colour[3]]
}

/// Fills the pixels from `x0`, `y0` to before `x1`, `y1` with `colour`,
/// premultiplied.
fn fill_rect(image: &mut [u8], width: usize, (x0, y0, x1, y1): (usize, usize, usize, usize), colour: Rgba) {
    let alpha = u32::from(colour[3]);
    let premultiplied = |channel: u8| u8::try_from(u32::from(channel) * alpha / 255).unwrap_or(u8::MAX);
    let pixel = [
        premultiplied(colour[0]),
        premultiplied(colour[1]),
        premultiplied(colour[2]),
        colour[3],
    ];
    for y in y0..y1 {
        let row = y * width * 4;
        for x in x0..x1 {
            let at = row + x * 4;
            image[at..at + 4].copy_from_slice(&pixel);
        }
    }
}

/// `color` as RGBA bytes.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "channels between 0 and 1"
)]
fn bytes_of(color: &gdk::RGBA) -> Rgba {
    let byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    [
        byte(color.red()),
        byte(color.green()),
        byte(color.blue()),
        byte(color.alpha()),
    ]
}

/// What a texture was drawn for: its size in pixels, the colours, and
/// the hovered and selected tiles.
type DrawnKey = (i32, i32, Palette, Option<Vec<usize>>, Option<Vec<usize>>);

/// What the window does when the user picks a tile, by its path from the
/// shown folder.
pub(super) type PathHandler = Rc<dyn Fn(&[usize])>;

/// What the window does on a right-click on a tile, at `x`, `y` in the
/// treemap.
pub(super) type MenuHandler = Rc<dyn Fn(&[usize], f64, f64)>;

mod imp {
    use std::cell::{Cell, RefCell};

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::{MenuHandler, PathHandler, Tile};
    use crate::disk_usage::SharedTree;

    /// Private state of [`super::TreemapView`].
    #[derive(Default)]
    pub(crate) struct TreemapView {
        pub(super) picture: RefCell<Option<gtk::Picture>>,
        /// The folder names laid over the picture.
        pub(super) names: RefCell<Option<gtk::Fixed>>,
        /// Hidden widgets that carry the skin's colours.
        pub(super) swatches: RefCell<Vec<gtk::Widget>>,
        /// The scanned tree, shared with the window.
        pub(super) tree: RefCell<Option<SharedTree>>,
        /// The shown folder's path from the scanned folder.
        pub(super) folder: RefCell<Vec<usize>>,
        /// The tiles, laid out for the last size.
        pub(super) tiles: RefCell<Vec<Tile>>,
        pub(super) hovered: RefCell<Option<Vec<usize>>>,
        pub(super) selected: RefCell<Option<Vec<usize>>>,
        /// The size the tiles were laid out for.
        pub(super) laid_out: Cell<Option<(i32, i32)>>,
        /// What the texture was drawn for.
        pub(super) drawn: RefCell<Option<super::DrawnKey>>,
        pub(super) on_select: RefCell<Option<PathHandler>>,
        pub(super) on_activate: RefCell<Option<PathHandler>>,
        pub(super) on_menu: RefCell<Option<MenuHandler>>,
    }

    impl std::fmt::Debug for TreemapView {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter
                .debug_struct("TreemapView")
                .field("tiles", &self.tiles.borrow().len())
                .finish_non_exhaustive()
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TreemapView {
        const NAME: &'static str = "OxTreemapView";
        type Type = super::TreemapView;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("treemap");
            klass.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for TreemapView {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().build();
        }

        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for TreemapView {
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (120, 400, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            self.obj().lay_out(width, height);
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().follow_theme();
            self.parent_snapshot(snapshot);
        }
    }
}

glib::wrapper! {
    /// The treemap of the folder the analyzer shows.
    pub(crate) struct TreemapView(ObjectSubclass<imp::TreemapView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for TreemapView {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl TreemapView {
    fn build(&self) {
        let imp = self.imp();
        self.set_hexpand(true);
        self.set_vexpand(true);
        self.set_overflow(gtk::Overflow::Hidden);
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Fill)
            .can_shrink(true)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        picture.set_parent(self);
        let names = gtk::Fixed::new();
        names.set_can_target(false);
        names.set_parent(self);
        let mut swatches: Vec<gtk::Widget> = Category::ALL
            .iter()
            .map(|category| swatch(&["treemap-swatch", category.css_class()]))
            .collect();
        swatches.extend(["edge", "hover", "selected"].map(|class| swatch(&["treemap-swatch", class])));
        for swatch in &swatches {
            swatch.set_parent(self);
        }
        imp.picture.replace(Some(picture));
        imp.names.replace(Some(names));
        imp.swatches.replace(swatches);
        self.set_has_tooltip(true);
        self.connect_query_tooltip(|view, x, y, _keyboard, tooltip| {
            let Some(text) = view.describe_at(f64::from(x), f64::from(y)) else {
                return false;
            };
            tooltip.set_text(Some(&text));
            true
        });
        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_, x, y| view.hover(view.path_at(x, y))
        ));
        motion.connect_leave(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |_| view.hover(None)
        ));
        self.add_controller(motion);
        let click = gtk::GestureClick::new();
        click.set_button(0);
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = view)]
            self,
            move |gesture, presses, x, y| {
                let button = gesture.current_button();
                view.press(button, presses, x, y);
            }
        ));
        self.add_controller(click);
    }

    /// Shows the folder at `folder` (child indexes from the scanned
    /// folder) of `tree`, with nothing selected.
    pub(crate) fn show(&self, tree: &SharedTree, folder: &[usize]) {
        let imp = self.imp();
        imp.tree.replace(Some(Rc::clone(tree)));
        imp.folder.replace(folder.to_vec());
        imp.selected.replace(None);
        imp.hovered.replace(None);
        imp.laid_out.set(None);
        let name = tree
            .borrow()
            .as_ref()
            .and_then(|tree| tree.root.descendant(folder).map(|node| node.name.clone()))
            .unwrap_or_default();
        let label = ox_core::i18n::format_message("Treemap of {name}", &[("name", &name)]);
        self.update_property(&[gtk::accessible::Property::Label(&label)]);
        self.queue_allocate();
    }

    /// Shows nothing, as while a scan runs.
    pub(crate) fn clear(&self) {
        let imp = self.imp();
        imp.tree.replace(None);
        imp.tiles.borrow_mut().clear();
        imp.laid_out.set(None);
        imp.drawn.replace(None);
        if let Some(picture) = imp.picture.borrow().as_ref() {
            picture.set_paintable(None::<&gdk::Paintable>);
        }
        self.set_names(&[]);
    }

    /// Outlines the tile at `path`, or none.
    pub(crate) fn set_selected(&self, path: Option<&[usize]>) {
        self.imp().selected.replace(path.map(<[usize]>::to_vec));
        self.redraw();
    }

    /// The selected tile's path.
    pub(crate) fn selected(&self) -> Option<Vec<usize>> {
        self.imp().selected.borrow().clone()
    }

    /// Runs `select` when a tile is clicked.
    pub(crate) fn connect_select(&self, select: impl Fn(&[usize]) + 'static) {
        self.imp().on_select.replace(Some(Rc::new(select)));
    }

    /// Runs `activate` when a tile is double-clicked.
    pub(crate) fn connect_activate(&self, activate: impl Fn(&[usize]) + 'static) {
        self.imp().on_activate.replace(Some(Rc::new(activate)));
    }

    /// Runs `menu` on a right-click on a tile.
    pub(crate) fn connect_menu(&self, menu: impl Fn(&[usize], f64, f64) + 'static) {
        self.imp().on_menu.replace(Some(Rc::new(menu)));
    }

    /// The path of the innermost tile at `x`, `y`.
    pub(crate) fn path_at(&self, x: f64, y: f64) -> Option<Vec<usize>> {
        let tiles = self.imp().tiles.borrow();
        let index = tiles.iter().rposition(|tile| tile.rect.contains(x, y))?;
        Some(tiles[index].path.clone())
    }

    /// The tiles as laid out for the widget's size.
    #[cfg(test)]
    pub(crate) fn tiles(&self) -> Vec<Tile> {
        self.imp().tiles.borrow().clone()
    }

    /// What a press of `button` at `x`, `y` does.
    pub(crate) fn press(&self, button: u32, presses: i32, x: f64, y: f64) {
        let Some(path) = self.path_at(x, y) else {
            return;
        };
        let imp = self.imp();
        if button == gdk::BUTTON_SECONDARY {
            self.set_selected(Some(&path));
            let handler = imp.on_menu.borrow().clone();
            if let Some(menu) = handler {
                menu(&path, x, y);
            }
            return;
        }
        if button != gdk::BUTTON_PRIMARY {
            return;
        }
        let handler = if presses >= 2 {
            imp.on_activate.borrow().clone()
        } else {
            self.set_selected(Some(&path));
            imp.on_select.borrow().clone()
        };
        if let Some(handler) = handler {
            handler(&path);
        }
    }

    /// The tooltip of the tile at `x`, `y`: its name, size and share of the
    /// shown folder.
    fn describe_at(&self, x: f64, y: f64) -> Option<String> {
        let path = self.path_at(x, y)?;
        let imp = self.imp();
        let tree = imp.tree.borrow().clone()?;
        let tree = tree.borrow();
        let folder = tree.as_ref()?.root.descendant(&imp.folder.borrow())?;
        let node = folder.descendant(&path)?;
        Some(format!(
            "{}\n{}",
            super::display_name(node),
            super::size_and_share(node.bytes, folder.bytes)
        ))
    }

    /// Outlines the tile at `path` as the pointer's.
    fn hover(&self, path: Option<Vec<usize>>) {
        let imp = self.imp();
        if *imp.hovered.borrow() == path {
            return;
        }
        imp.hovered.replace(path);
        self.redraw();
    }

    /// Lays the tiles out for `width` × `height`, places the picture and
    /// the names, and draws again.
    fn lay_out(&self, width: i32, height: i32) {
        let imp = self.imp();
        if let Some(picture) = imp.picture.borrow().as_ref() {
            picture.allocate(width, height, -1, None);
        }
        if let Some(names) = imp.names.borrow().as_ref() {
            names.allocate(width, height, -1, None);
        }
        if imp.laid_out.get() != Some((width, height)) {
            imp.laid_out.set(Some((width, height)));
            let tiles = self.compute_tiles(width, height);
            let labels = labels_for(&tiles, &imp.tree, &imp.folder.borrow());
            imp.tiles.replace(tiles);
            imp.drawn.replace(None);
            self.set_names(&labels);
        }
        self.redraw();
    }

    /// The tiles of the shown folder in `width` × `height`.
    fn compute_tiles(&self, width: i32, height: i32) -> Vec<Tile> {
        let imp = self.imp();
        let Some(tree) = imp.tree.borrow().clone() else {
            return Vec::new();
        };
        let tree = tree.borrow();
        let Some(folder) = tree
            .as_ref()
            .and_then(|tree| tree.root.descendant(&imp.folder.borrow()))
        else {
            return Vec::new();
        };
        let bounds = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        let options = NestedOptions {
            max_depth: 6,
            min_side: 10.0,
            padding: PADDING,
            header: HEADER,
        };
        nested_layout(folder, bounds, options)
            .into_iter()
            .filter_map(|tile| {
                let node = folder.descendant(&tile.path)?;
                Some(Tile {
                    category: Category::of(node),
                    path: tile.path,
                    rect: tile.rect,
                })
            })
            .collect()
    }

    /// Lays `labels` over the picture, in place of the earlier ones.
    fn set_names(&self, labels: &[(String, Rect)]) {
        let Some(names) = self.imp().names.borrow().clone() else {
            return;
        };
        while let Some(child) = names.first_child() {
            names.remove(&child);
        }
        for (text, rect) in labels {
            let label = gtk::Label::builder()
                .label(text)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .single_line_mode(true)
                .max_width_chars(1)
                .css_classes(["treemap-name"])
                .accessible_role(gtk::AccessibleRole::Presentation)
                .build();
            #[expect(clippy::cast_possible_truncation, reason = "widths of a window")]
            label.set_size_request((rect.width - 8.0).max(1.0) as i32, -1);
            names.put(&label, rect.x + 4.0, rect.y + 1.0);
        }
    }

    /// Draws the picture again when its size, scale, colours or marks
    /// changed.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "pixel sizes far inside every type's range"
    )]
    fn redraw(&self) {
        let imp = self.imp();
        let Some((width, height)) = imp.laid_out.get() else {
            return;
        };
        let scale = self.device_scale();
        let pixels_wide = (f64::from(width) * scale).ceil() as i32;
        let pixels_high = (f64::from(height) * scale).ceil() as i32;
        if pixels_wide <= 0 || pixels_high <= 0 {
            return;
        }
        let palette = self.palette();
        let hovered = imp.hovered.borrow().clone();
        let selected = imp.selected.borrow().clone();
        let key = (
            pixels_wide,
            pixels_high,
            palette,
            hovered.clone(),
            selected.clone(),
        );
        if imp.drawn.borrow().as_ref() == Some(&key) {
            return;
        }
        let (columns, rows) = (pixels_wide as usize, pixels_high as usize);
        let marks = Marks {
            hovered: hovered.as_deref(),
            selected: selected.as_deref(),
        };
        let pixels = render(&imp.tiles.borrow(), columns, rows, scale, &palette, marks);
        imp.drawn.replace(Some(key));
        let texture = gdk::MemoryTexture::new(
            pixels_wide,
            pixels_high,
            gdk::MemoryFormat::R8g8b8a8Premultiplied,
            &glib::Bytes::from_owned(pixels),
            columns * 4,
        );
        if let Some(picture) = imp.picture.borrow().as_ref() {
            picture.set_paintable(Some(&texture));
        }
    }

    /// The colours of the skin, as last styled.
    fn palette(&self) -> Palette {
        let swatches = self.imp().swatches.borrow();
        let colour = |index: usize| {
            swatches
                .get(index)
                .map_or([0; 4], |swatch| bytes_of(&swatch.color()))
        };
        let count = Category::ALL.len();
        let mut fills = [[0; 4]; 8];
        for (index, fill) in fills.iter_mut().enumerate() {
            *fill = colour(index);
        }
        Palette {
            fills,
            edge: colour(count),
            hover: colour(count + 1),
            selected: colour(count + 2),
        }
    }

    /// Draws again after the theme changed its colours.
    fn follow_theme(&self) {
        let changed = self
            .imp()
            .drawn
            .borrow()
            .as_ref()
            .is_some_and(|(_, _, palette, _, _)| *palette != self.palette());
        if changed {
            let view = self.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(view) = view.upgrade() {
                    view.redraw();
                }
            });
        }
    }

    /// The pixels per logical pixel of the surface the treemap shows on.
    fn device_scale(&self) -> f64 {
        self.native()
            .and_then(|native| native.surface())
            .map_or_else(|| f64::from(self.scale_factor()), |surface| surface.scale())
    }
}

/// A hidden widget whose CSS colour the treemap reads.
fn swatch(classes: &[&str]) -> gtk::Widget {
    let swatch = gtk::Box::builder().visible(false).build();
    for class in classes {
        swatch.add_css_class(class);
    }
    swatch.upcast()
}

/// The names to lay over `tiles`: a folder's in the strip it keeps, a
/// large file's at its top, biggest tiles first, at most [`MAX_LABELS`].
fn labels_for(tiles: &[Tile], tree: &RefCell<Option<SharedTree>>, folder: &[usize]) -> Vec<(String, Rect)> {
    let Some(tree) = tree.borrow().clone() else {
        return Vec::new();
    };
    let tree = tree.borrow();
    let Some(shown) = tree.as_ref().and_then(|tree| tree.root.descendant(folder)) else {
        return Vec::new();
    };
    let named = tiles.iter().filter(|tile| {
        let is_wide = tile.rect.width >= LABEL_MIN_WIDTH;
        let has_room = if tile.category == Category::Folder {
            has_header(&tile.rect, PADDING, HEADER)
        } else {
            tile.rect.height >= HEADER + 4.0
        };
        is_wide && has_room
    });
    let mut labels: Vec<(String, Rect, f64)> = named
        .filter_map(|tile| {
            let node = shown.descendant(&tile.path)?;
            Some((super::display_name(node), tile.rect, tile.rect.area()))
        })
        .collect();
    labels.sort_by(|a, b| b.2.total_cmp(&a.2));
    labels.truncate(MAX_LABELS);
    labels.into_iter().map(|(text, rect, _)| (text, rect)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PALETTE: Palette = Palette {
        fills: [
            [200, 160, 60, 255],
            [60, 140, 210, 255],
            [150, 110, 200, 255],
            [40, 150, 120, 255],
            [110, 140, 170, 255],
            [200, 140, 70, 255],
            [210, 100, 100, 255],
            [150, 150, 150, 255],
        ],
        edge: [255, 255, 255, 255],
        hover: [0, 103, 192, 255],
        selected: [0, 0, 0, 255],
    };

    fn pixel(image: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        let at = (y * width + x) * 4;
        image[at..at + 4].try_into().expect("four channels")
    }

    fn tile(path: &[usize], rect: Rect, category: Category) -> Tile {
        Tile {
            path: path.to_vec(),
            rect,
            category,
        }
    }

    #[test]
    fn tiles_are_filled_with_their_colour_and_kept_apart_by_an_edge() {
        let tiles = [
            tile(&[0], Rect::new(0.0, 0.0, 60.0, 40.0), Category::Video),
            tile(&[1], Rect::new(60.0, 0.0, 40.0, 40.0), Category::Image),
        ];

        let image = render(&tiles, 100, 40, 1.0, &PALETTE, Marks::default());

        assert_eq!(pixel(&image, 100, 10, 10), PALETTE.fills[2]);
        assert_eq!(pixel(&image, 100, 80, 10), PALETTE.fills[1]);
        assert_eq!(pixel(&image, 100, 59, 10), PALETTE.edge, "the edge between them");
        assert_eq!(pixel(&image, 100, 10, 39), PALETTE.edge, "the bottom edge");
    }

    #[test]
    fn the_hovered_and_selected_tiles_are_outlined() {
        let tiles = [
            tile(&[0], Rect::new(0.0, 0.0, 50.0, 50.0), Category::Folder),
            tile(&[1], Rect::new(50.0, 0.0, 50.0, 50.0), Category::Other),
        ];
        let marks = Marks {
            hovered: Some(&[1]),
            selected: Some(&[0]),
        };

        let image = render(&tiles, 100, 50, 1.0, &PALETTE, marks);

        assert_eq!(pixel(&image, 100, 0, 20), PALETTE.selected);
        assert_eq!(pixel(&image, 100, 51, 20), PALETTE.hover);
        assert_eq!(pixel(&image, 100, 75, 25), PALETTE.fills[7], "inside is filled");
    }

    /// An item a billion times smaller than its neighbour rounds to no
    /// pixels at the picture's right or bottom edge; selected and hovered,
    /// it draws nothing rather than writing past the picture.
    #[test]
    fn a_tile_too_thin_for_a_pixel_is_drawn_safely_when_selected() {
        let sizes = [1_000_000_000, 1];
        for (width, height) in [(600, 400), (400, 600)] {
            #[expect(clippy::cast_precision_loss, reason = "small picture sizes")]
            let bounds = Rect::new(0.0, 0.0, width as f64, height as f64);
            let tiles: Vec<Tile> = ox_core::sizes::squarify(&sizes, bounds)
                .into_iter()
                .map(|placed| tile(&[placed.index], placed.rect, Category::Other))
                .collect();
            let marks = Marks {
                hovered: Some(&[1]),
                selected: Some(&[1]),
            };

            let image = render(&tiles, width, height, 1.0, &PALETTE, marks);

            assert_eq!(image.len(), width * height * 4);
            assert_eq!(
                pixel(&image, width, 10, 10),
                PALETTE.fills[7],
                "the big tile is drawn"
            );
        }
    }

    #[test]
    fn deeper_tiles_are_lighter() {
        let folder = PALETTE.fills[0];

        assert_eq!(shade(folder, 1), folder);
        assert!(shade(folder, 3)[0] > folder[0]);
        assert_eq!(shade(folder, 3)[3], 255);
    }
}
