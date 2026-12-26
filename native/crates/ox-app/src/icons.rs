// SPDX-License-Identifier: AGPL-3.0-only
//! Icons: the approved Fluent icons, bundled with the app and shown by name.
//!
//! Replaces the icon helpers of `v2.0.0:desktop/ui/app.js` (`icon()`, `folderIcon`,
//! `zipFolderIcon`, `fileIcon` and `networkIcon`), which drew their own SVG.
//! The native app draws no icon: every picture is one of the upstream files
//! in `resources/icons/` (`SOURCES.md` says where each comes from), which
//! `build.rs` compiles into the binary as a `GResource` and [`register`] adds
//! to the display's icon theme. [`Icon`] names every file.
//!
//! A single icon is a `gtk::Image` showing it by name ([`image`],
//! [`set_icon`]), so GTK renders it sharp at any scale and paints a glyph
//! in the CSS `color` of its image. Pictures made of several icons (the zip
//! badge, the green network bar, the red cross of a disconnected share) are
//! an [`ArtImage`], which lays real icons and CSS-styled boxes over each
//! other.
//!
//! Every bundled icon a [`gtk::Image`] shows stays loaded for the life of
//! the process ([`keep_loaded`]). GTK 4.14's icon cache holds icons
//! without a reference and forgets one only when it is finalized, while
//! the thread that loads an icon's picture holds a reference of its own:
//! when that thread drops the last one, the main thread can find the
//! dying icon in the cache and take it again, which `GLib` reports as
//! `object_ref` on a finalized object. Keeping one reference to each icon
//! the app shows means its last reference is never dropped, on any
//! thread. The bundle is about a hundred small files, at the few sizes
//! the skin uses. The icons are kept at every scale the display's
//! monitors use, and looked up again when the icon theme changes or a
//! monitor is added or rescaled, since images then look their icons up
//! afresh without the app setting them again.
//!
//! Icons are hidden from assistive technology, as app.js marks every icon
//! `aria-hidden`: the button, row, tab or card around an icon names it.

mod accent_clip;
mod art;
mod art_image;
mod composition;
mod emblem;
pub(crate) mod explorer_icons;
pub(crate) mod file_icons;
mod file_type;
mod icon;
pub(crate) mod system_icons;
mod tint;
pub(crate) mod user_glyphs;
pub(crate) mod user_icons;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Once;

use gtk::prelude::*;
use gtk::{gdk, glib};

pub(crate) use art::{Art, Connection, Medium, Storage};
pub(crate) use art_image::ArtImage;
pub(crate) use emblem::{follow_lock_emblems, Emblems};
pub(crate) use file_type::FileType;
pub(crate) use icon::Icon;
pub(crate) use tint::{stylesheet as tint_stylesheet, Tint};

/// Where the bundled icons live in the application's resources: the
/// prefix of `resources/icons/icons.gresource.xml`. Under it, the files
/// follow the `scalable/<context>/` layout that GTK's icon theme reads
/// from a resource path.
const RESOURCE_PATH: &str = "/io/winspace/Development/Native/icons";

/// The CSS class of every single-icon image, which tests use to find the
/// frame's glyphs.
const GLYPH_CLASS: &str = "glyph";

/// Has places drawn as glyphs in the text colour while `high_contrast` is
/// on, as Windows 11 draws its icons in high contrast, and in their colour
/// pictures otherwise, redrawing every art image when that changed.
pub(crate) fn set_high_contrast(high_contrast: bool) {
    if composition::draw_places_as_glyphs(high_contrast) {
        user_icons::redraw_art_images();
    }
}

/// Registers the bundled icons once per process and adds them to the icon
/// theme of `display`, so every [`Icon`] resolves there. The desktop's icon
/// theme cannot replace one: every name starts with `ox-`, which no theme
/// uses.
///
/// # Panics
///
/// If the bundle compiled into the binary cannot be registered, which only
/// a corrupt build causes.
pub(crate) fn register(display: &gdk::Display) {
    static REGISTER_BUNDLE: Once = Once::new();
    REGISTER_BUNDLE.call_once(|| {
        gio::resources_register_include!("icons.gresource")
            .expect("build.rs compiles a valid icon bundle into the binary");
    });
    let theme = gtk::IconTheme::for_display(display);
    let is_added = theme.resource_path().iter().any(|path| path == RESOURCE_PATH);
    if !is_added {
        theme.add_resource_path(RESOURCE_PATH);
    }
}

/// A new image of `icon` at `size` logical pixels, centred in its
/// allocation so a larger one never stretches it.
pub(crate) fn image(icon: Icon, size: i32) -> gtk::Image {
    let image = decorative_image();
    image.add_css_class(GLYPH_CLASS);
    set_icon(&image, icon, size);
    image
}

/// A new image of the desktop icon-theme picture `name` at `size` logical
/// pixels, centred in its allocation.
pub(crate) fn themed_image(name: &'static str, size: i32) -> gtk::Image {
    let image = decorative_image();
    set_themed_icon(&image, name, size);
    image
}

/// The smallest edge a desktop-theme picture is looked up at: Yaru draws
/// its small places folders at 16 pixels as plain folders without their
/// emblem, and puts the emblem in the larger sizes, so a small icon still
/// looks up a detailed variant and shrinks it to its logical size.
const THEMED_MIN_EDGE: i32 = 24;

/// The edge `image` looks a themed picture of `size` logical pixels up at.
const fn themed_lookup_size(size: i32) -> i32 {
    if size < THEMED_MIN_EDGE {
        THEMED_MIN_EDGE
    } else {
        size
    }
}

/// The desktop-theme picture `name` looked up at the edge `size` is drawn
/// at, for `image`'s display, direction and scale.
fn themed_paintable(image: &gtk::Image, name: &'static str, size: i32) -> gtk::IconPaintable {
    let display = image.display();
    let theme = gtk::IconTheme::for_display(&display);
    let themed = gio::ThemedIcon::new(name);
    theme.lookup_by_gicon(
        &themed,
        themed_lookup_size(size),
        image.scale_factor(),
        image.direction(),
        gtk::IconLookupFlags::PRELOAD,
    )
}

/// Shows `paintable` in `image` at `size` logical pixels, keeping the
/// cached theme picture loaded and remembering the image to look its
/// picture up again when the icon theme changes.
fn show_themed_paintable(
    image: &gtk::Image,
    name: &'static str,
    size: i32,
    paintable: &gtk::IconPaintable,
) {
    image.set_paintable(Some(paintable));
    image.set_pixel_size(size);
    keep_loaded(image, name, themed_lookup_size(size));
    THEMED_IMAGES.with_borrow_mut(|images| {
        images.retain(|_, (kept, _, _)| kept.upgrade().is_some());
        images.insert(
            image.as_ptr() as usize,
            (image.downgrade(), name, size),
        );
    });
}

thread_local! {
    /// The images showing a desktop icon-theme picture, with its name and
    /// the logical size it is drawn at, by the image's address.
    static THEMED_IMAGES: RefCell<HashMap<usize, ThemedImage>> = RefCell::new(HashMap::new());
}

/// What a themed image shows: the image, its picture's name and its
/// logical edge.
type ThemedImage = (glib::WeakRef<gtk::Image>, &'static str, i32);

/// Forgets `image` as a themed picture, when it was one.
fn forget_themed_image(image: &gtk::Image) {
    THEMED_IMAGES.with_borrow_mut(|images| {
        let key = image.as_ptr() as usize;
        if images
            .get(&key)
            .is_some_and(|(kept, _, _)| kept.upgrade().as_ref() == Some(image))
        {
            images.remove(&key);
        }
    });
}

/// Looks the picture of every image showing a desktop-theme picture up
/// again, for a change of icon theme or of the display's scale.
fn redraw_themed_images() {
    let images: Vec<(gtk::Image, &'static str, i32)> = THEMED_IMAGES.with_borrow_mut(|images| {
        images.retain(|_, (kept, _, _)| kept.upgrade().is_some());
        images
            .values()
            .filter_map(|(kept, name, size)| Some((kept.upgrade()?, *name, *size)))
            .collect()
    });
    for (image, name, size) in images {
        let paintable = themed_paintable(&image, name, size);
        show_themed_paintable(&image, name, size, &paintable);
    }
}

/// Shows the desktop icon-theme picture `name` in `image` at `size`
/// logical pixels.
pub(crate) fn set_themed_icon(image: &gtk::Image, name: &'static str, size: i32) {
    // An image showing a desktop-theme picture is no longer one of the
    // bundled icons `redraw_scaled_images` brings back: leaving its older
    // Fluent entry behind would paint that glyph over this picture on the
    // next change of "Use system icons".
    SCALED_IMAGES.with_borrow_mut(|images| images.forget(image));
    image.remove_css_class(EXPLORER_CLASS);
    let paintable = themed_paintable(image, name, size);
    show_themed_paintable(image, name, size, &paintable);
}

/// A new image of `icon` at `size` logical pixels, as [`image`] makes,
/// for a command of the command bar, a menu row, the View button or a
/// pane button: Windows Explorer's own picture of the command from the
/// folder the user chose, when there is one ([`explorer_icons`],
/// LOOK-034).
pub(crate) fn command_image(icon: Icon, size: i32) -> gtk::Image {
    command_image_at(icon, size, explorer_icons::Spot::Command)
}

/// [`command_image`] in `spot`, a menu row naming its action.
pub(crate) fn command_image_at(icon: Icon, size: i32, spot: explorer_icons::Spot) -> gtk::Image {
    let image = decorative_image();
    image.add_css_class(GLYPH_CLASS);
    set_icon_at(&image, icon, size, spot);
    image
}

/// An empty image, centred in its allocation and hidden from assistive
/// technology (see the module documentation).
fn decorative_image() -> gtk::Image {
    gtk::Image::builder()
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

/// Shows `icon` in `image` at `size` logical pixels: the glyph of the
/// Windows symbol font the user chose in its place, when there is one
/// ([`user_glyphs`], LOOK-031), else the bundled icon.
pub(crate) fn set_icon(image: &gtk::Image, icon: Icon, size: i32) {
    let spot = SCALED_IMAGES.with_borrow(|images| images.spot_of(image));
    set_icon_at(image, icon, size, spot);
}

/// Shows `icon` in `image` at `size` logical pixels from the app's bundled
/// Fluent icons alone, even while system icons are on: a sidebar keeping
/// its own icons uses this instead of [`set_icon`].
pub(crate) fn set_bundled_icon(image: &gtk::Image, icon: Icon, size: i32) {
    forget_themed_image(image);
    SCALED_IMAGES.with_borrow_mut(|images| images.forget(image));
    image.remove_css_class(EXPLORER_CLASS);
    let name = icon.name();
    image.set_icon_name(Some(name));
    image.set_pixel_size(size);
    keep_loaded(image, name, size);
}

/// Shows `icon` in `image` as [`set_icon`] does, as an image in `spot`,
/// which it keeps: in a command or address bar spot, Windows Explorer's
/// own picture from the folder the user chose, when there is one.
pub(crate) fn set_icon_at(image: &gtk::Image, icon: Icon, size: i32, spot: explorer_icons::Spot) {
    draw_icon(image, icon, size, size, spot);
    SCALED_IMAGES.with_borrow_mut(|images| images.remember(image, icon, size, spot));
}

/// The CSS class of an image showing a picture of Windows Explorer's
/// icons folder, which is drawn again when the look or the screen's scale
/// changes.
pub(crate) const EXPLORER_CLASS: &str = "explorer-icon";

/// Shows `icon` in `image`, `pixels` logical pixels square, as the icon of
/// a `size`-pixel square: the font's glyph keeps the em it has in that
/// square. In `spot`, Windows
/// Explorer's own picture is shown instead when the chosen folder has it,
/// its 16-pixel square at 16 pixels of the square (all of a smaller one).
fn draw_icon(image: &gtk::Image, icon: Icon, size: i32, pixels: i32, spot: explorer_icons::Spot) {
    forget_themed_image(image);
    if system_icons::enabled() {
        image.remove_css_class(EXPLORER_CLASS);
        let name = icon.system_name();
        image.set_icon_name(Some(name));
        image.set_pixel_size(pixels);
        keep_loaded(image, name, pixels);
        return;
    }
    let em = size.min(16);
    if let Some(texture) = explorer_icons::texture_of(icon, spot, size, em, pixels, image.scale_factor()) {
        if !image.has_css_class(EXPLORER_CLASS) {
            image.add_css_class(EXPLORER_CLASS);
            image.connect_scale_factor_notify(|image| {
                if !image.has_css_class(EXPLORER_CLASS) {
                    return;
                }
                let shown = SCALED_IMAGES.with_borrow(|images| images.shown_in(image));
                if let Some((icon, size, spot)) = shown {
                    draw_icon(image, icon, size, size, spot);
                }
            });
        }
        image.set_paintable(Some(&texture));
        image.set_pixel_size(pixels);
        return;
    }
    image.remove_css_class(EXPLORER_CLASS);
    let name = user_glyphs::drawn_name(icon, size);
    image.set_icon_name(Some(name));
    image.set_pixel_size(pixels);
    keep_loaded(image, name, pixels);
}

/// An image of `icon` at `size` logical pixels, as [`image`] makes, which
/// while the symbol font draws it shows the part Windows 11 File Explorer
/// draws in its accent colour ([`user_glyphs::accent_of`]) over it: the
/// same glyph, in the accent colour, clipped to that part.
pub(crate) fn accented_image(icon: Icon, size: i32) -> gtk::Widget {
    accented_image_at(icon, size, explorer_icons::Spot::Command)
}

/// [`accented_image`] in `spot`, a menu row naming its action.
pub(crate) fn accented_image_at(icon: Icon, size: i32, spot: explorer_icons::Spot) -> gtk::Widget {
    let base = command_image_at(icon, size, spot);
    let Some((left, top, right, bottom)) = user_glyphs::accent_of(icon) else {
        return base.upcast();
    };
    let overlay = gtk::Overlay::builder()
        .child(&base)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    // The em sits in the square on whole pixels ([`user_glyphs::em_of`]).
    let em = user_glyphs::em_of(icon, size);
    let inset = (size - em) / 2;
    let pixels = size;
    let at = |sixteenths: i32| {
        let units = f64::from(inset) + f64::from(sixteenths) * f64::from(em) / 16.0;
        to_pixels(units * f64::from(pixels) / f64::from(size))
    };
    let (x, y) = (at(left), at(top));
    let accent = image(icon, size);
    accent.add_css_class("glyph-accent");
    let clip = accent_clip::AccentClip::new(&accent, (x, y), (at(right) - x, at(bottom) - y));
    clip.set_halign(gtk::Align::Start);
    clip.set_valign(gtk::Align::Start);
    clip.set_margin_start(x);
    clip.set_margin_top(y);
    overlay.add_overlay(&clip);
    follow_accent(&clip, icon, size, spot);
    overlay.upcast()
}

/// An accent part [`accented_image`] made: the clip, its icon, its size
/// and its spot.
type AccentPart = (
    glib::WeakRef<accent_clip::AccentClip>,
    Icon,
    i32,
    explorer_icons::Spot,
);

thread_local! {
    /// The accent parts [`accented_image`] made that are still around,
    /// with the icon and size each shows.
    static ACCENT_CLIPS: RefCell<Vec<AccentPart>> =
        const { RefCell::new(Vec::new()) };
    /// Whether [`show_accents`] follows the symbol font and the Explorer
    /// icons folder yet.
    static ACCENTS_FOLLOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Shows `clip`, the accent part of `icon` at `size`, while the symbol
/// font draws it and the Explorer icons folder does not (Windows
/// Explorer's own picture has its accent part already), now and after
/// either changes. One follower of each serves every clip, so menus built
/// again and again add none.
fn follow_accent(clip: &accent_clip::AccentClip, icon: Icon, size: i32, spot: explorer_icons::Spot) {
    show_accent(clip, icon, size, spot);
    ACCENT_CLIPS.with_borrow_mut(|clips| {
        clips.retain(|(clip, _, _, _)| clip.upgrade().is_some());
        clips.push((clip.downgrade(), icon, size, spot));
    });
    if !ACCENTS_FOLLOW.replace(true) {
        user_glyphs::follow_status(|_| {
            show_accents();
            true
        });
        explorer_icons::follow_status(|_| {
            show_accents();
            true
        });
    }
}

/// Shows or hides every accent part as [`follow_accent`] says, forgetting
/// those that are gone.
pub(crate) fn show_accents() {
    let clips: Vec<_> = ACCENT_CLIPS.with_borrow_mut(|clips| {
        clips.retain(|(clip, _, _, _)| clip.upgrade().is_some());
        clips
            .iter()
            .filter_map(|(clip, icon, size, spot)| Some((clip.upgrade()?, *icon, *size, *spot)))
            .collect()
    });
    for (clip, icon, size, spot) in clips {
        show_accent(&clip, icon, size, spot);
    }
}

/// Shows `clip`, the accent part of `icon` at `size`, or hides it.
fn show_accent(clip: &accent_clip::AccentClip, icon: Icon, size: i32, spot: explorer_icons::Spot) {
    clip.set_visible(
        !system_icons::enabled()
            && user_glyphs::draws_from_font(icon, size)
            && !explorer_icons::draws(icon, spot),
    );
}

/// `base`, an image of a 20-unit Fluent icon `size` pixels square, under
/// `accent` drawn in the accent colour and clipped to `part`, a rectangle
/// of the 20-unit square (left, top, right, bottom): the open Details
/// pane's two-tone glyph, whose pane alone Windows 11 tints. `base` must
/// have no parent. Returns the overlay and the clipped part, which the
/// caller shows and hides.
pub(crate) fn with_accent_part(
    base: &gtk::Image,
    accent: Icon,
    size: i32,
    (left, top, right, bottom): (f64, f64, f64, f64),
) -> (gtk::Overlay, gtk::Widget) {
    let overlay = gtk::Overlay::builder()
        .child(base)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    let pixels = f64::from(size);
    let at = |units: f64| to_pixels(units * pixels / 20.0);
    let (x, y) = (at(left), at(top));
    let image = image(accent, size);
    image.add_css_class("glyph-accent");
    let clip = accent_clip::AccentClip::new(&image, (x, y), (at(right) - x, at(bottom) - y));
    clip.set_halign(gtk::Align::Start);
    clip.set_valign(gtk::Align::Start);
    clip.set_margin_start(x);
    clip.set_margin_top(y);
    overlay.add_overlay(&clip);
    (overlay, clip.upcast())
}

/// `units` logical pixels, rounded to whole pixels.
#[expect(clippy::cast_possible_truncation, reason = "icon sizes are small")]
fn to_pixels(units: f64) -> i32 {
    units.round() as i32
}

thread_local! {
    /// The images [`set_icon`] showed, to draw again when the symbol font
    /// or Windows Explorer's icons folder changes.
    static SCALED_IMAGES: RefCell<ScaledImages> = RefCell::new(ScaledImages::default());
}

/// What an image shows: the image, its icon, its size and its spot.
type ScaledImage = (glib::WeakRef<gtk::Image>, Icon, i32, explorer_icons::Spot);

/// The images shown by [`set_icon`], each with its icon, its size and its
/// spot, by the image's address.
#[derive(Default)]
struct ScaledImages {
    images: HashMap<usize, ScaledImage>,
    /// How many there were after the last pruning.
    pruned_at: usize,
}

impl ScaledImages {
    fn remember(&mut self, image: &gtk::Image, icon: Icon, size: i32, spot: explorer_icons::Spot) {
        let key = image.as_ptr() as usize;
        self.images.insert(key, (image.downgrade(), icon, size, spot));
        if self.images.len() > (2 * self.pruned_at).max(256) {
            self.images
                .retain(|_, (image, _, _, _)| image.upgrade().is_some());
            self.pruned_at = self.images.len();
        }
    }

    /// What `image` shows, while it is the image remembered there.
    fn shown_in(&self, image: &gtk::Image) -> Option<(Icon, i32, explorer_icons::Spot)> {
        let (kept, icon, size, spot) = self.images.get(&(image.as_ptr() as usize))?;
        (kept.upgrade().as_ref() == Some(image)).then_some((*icon, *size, *spot))
    }

    /// The spot `image` was last shown in, plain for a new image.
    fn spot_of(&self, image: &gtk::Image) -> explorer_icons::Spot {
        self.shown_in(image).map(|(_, _, spot)| spot).unwrap_or_default()
    }

    /// Forgets `image`, which now shows a picture that is not a bundled
    /// icon drawn from its entry.
    fn forget(&mut self, image: &gtk::Image) {
        if self.shown_in(image).is_some() {
            self.images.remove(&(image.as_ptr() as usize));
        }
    }
}

/// Draws every image [`set_icon`] showed again, with the glyph and size
/// it takes now.
pub(crate) fn redraw_scaled_images() {
    let images: Vec<(gtk::Image, Icon, i32, explorer_icons::Spot)> = SCALED_IMAGES.with_borrow(|images| {
        images
            .images
            .values()
            .filter_map(|(image, icon, size, spot)| Some((image.upgrade()?, *icon, *size, *spot)))
            .collect()
    });
    for (image, icon, size, spot) in images {
        // An image now showing something else is left as it is.
        if image.icon_name().is_some() || image.has_css_class(EXPLORER_CLASS) {
            draw_icon(&image, icon, size, size, spot);
        }
    }
}

/// The scale a window can draw at before it knows its monitor's, on X11
/// and on Wayland compositors without buffer scales, so icons are kept at
/// it too. Every other scale is a monitor's: GTK rounds a fractional
/// scale up, as the monitor reports it. Keeping 2 and 3 everywhere would
/// load four and nine times the pixels of each icon on screens that never
/// use them.
const FIRST_SCALE: i32 = 1;

/// An icon as an image shows it, apart from the scale: its name, edge and
/// whether the text runs right to left.
type Shown = (&'static str, i32, bool);

/// What the icon theme caches an icon under: [`Shown`] and the scale.
type CacheKey = (&'static str, i32, bool, i32);

/// One reference to every icon shown on one display, at every scale its
/// monitors use and the [`FIRST_SCALE`].
#[derive(Default)]
struct KeptIcons {
    /// What the display's images show.
    shown: HashSet<Shown>,
    /// The scales the icons are kept at.
    scales: Vec<i32>,
    /// The icon theme's cached icon for each key.
    icons: HashMap<CacheKey, gtk::IconPaintable>,
}

impl KeptIcons {
    /// Looks `shown` up at `scale` as a `gtk::Image` does: a themed icon
    /// of its name, with [`gtk::IconLookupFlags::PRELOAD`]. A hit in the
    /// theme's cache, which a change of icon theme empties: the icon kept
    /// before is then replaced by the new theme's.
    fn keep(&mut self, theme: &gtk::IconTheme, shown: Shown, scale: i32) {
        let (name, size, is_rtl) = shown;
        let direction = if is_rtl {
            gtk::TextDirection::Rtl
        } else {
            gtk::TextDirection::Ltr
        };
        let themed = gio::ThemedIcon::new(name);
        let icon = theme.lookup_by_gicon(&themed, size, scale, direction, gtk::IconLookupFlags::PRELOAD);
        self.icons.insert((name, size, is_rtl, scale), icon);
    }

    /// Looks every shown icon up again at the display's current scales.
    fn refresh(&mut self, display: &gdk::Display) {
        let theme = gtk::IconTheme::for_display(display);
        self.scales = scales_of(display);
        let shown: Vec<Shown> = self.shown.iter().copied().collect();
        for shown in shown {
            for scale in self.scales.clone() {
                self.keep(&theme, shown, scale);
            }
        }
    }

    /// Keeps the icons of `display` up to date: after a change of icon
    /// theme, which empties GTK's cache before the images look their
    /// icons up again (the theme's `changed` signal comes first), and
    /// when a monitor is added or changes its scale.
    fn follow(display: &gdk::Display) {
        let theme = gtk::IconTheme::for_display(display);
        theme.connect_changed(glib::clone!(
            #[weak]
            display,
            move |_| refresh_kept(&display)
        ));
        let monitors = display.monitors();
        for monitor in monitors.iter::<gdk::Monitor>().filter_map(Result::ok) {
            follow_scale(display, &monitor);
        }
        monitors.connect_items_changed(glib::clone!(
            #[weak]
            display,
            move |monitors, position, _removed, added| {
                for index in position..position + added {
                    if let Some(monitor) = monitors.item(index).and_downcast::<gdk::Monitor>() {
                        follow_scale(&display, &monitor);
                    }
                }
                refresh_kept(&display);
            }
        ));
    }
}

/// Keeps the icons of `display` at `monitor`'s scale when it changes.
fn follow_scale(display: &gdk::Display, monitor: &gdk::Monitor) {
    monitor.connect_scale_factor_notify(glib::clone!(
        #[weak]
        display,
        move |_| refresh_kept(&display)
    ));
}

/// The scales to keep icons at on `display`: the [`FIRST_SCALE`] and
/// every monitor's.
fn scales_of(display: &gdk::Display) -> Vec<i32> {
    let mut scales: Vec<i32> = display
        .monitors()
        .iter::<gdk::Monitor>()
        .filter_map(Result::ok)
        .map(|monitor| monitor.scale_factor())
        .chain([FIRST_SCALE])
        .collect();
    scales.sort_unstable();
    scales.dedup();
    scales
}

thread_local! {
    /// The kept icons of each display, by its name.
    static KEPT: RefCell<HashMap<String, KeptIcons>> = RefCell::new(HashMap::new());
}

/// Looks the kept icons of `display` up again.
fn refresh_kept(display: &gdk::Display) {
    KEPT.with_borrow_mut(|kept| {
        if let Some(icons) = kept.get_mut(display.name().as_str()) {
            icons.refresh(display);
        }
    });
    redraw_themed_images();
}

/// The icon name `image` shows, whether it holds an icon name or a
/// desktop-theme picture looked up from one, for tests.
#[cfg(test)]
pub(crate) fn shown_icon_name(image: &gtk::Image) -> Option<String> {
    let themed = THEMED_IMAGES.with_borrow(|images| {
        images
            .get(&(image.as_ptr() as usize))
            .filter(|(kept, _, _)| kept.upgrade().as_ref() == Some(image))
            .map(|(_, name, _)| (*name).to_owned())
    });
    if themed.is_some() {
        return themed;
    }
    image.icon_name().map(String::from).or_else(|| {
        image
            .paintable()?
            .downcast::<gtk::IconPaintable>()
            .ok()?
            .icon_name()
            .map(|name| name.to_string_lossy().into_owned())
    })
}

/// Keeps `icon` at `size` loaded for good, at every scale `image`'s
/// display may use, as `image` will look it up, so the icon theme's
/// cached icon is never finalized (see the module documentation). The
/// icon stays kept after a change of icon theme and when a monitor is
/// added or rescaled. Only the main thread calls it, as GTK does.
pub(crate) fn keep_loaded(image: &impl IsA<gtk::Widget>, name: &'static str, size: i32) {
    let display = image.as_ref().display();
    let is_rtl = image.as_ref().direction() == gtk::TextDirection::Rtl;
    let shown: Shown = (name, size, is_rtl);
    let theme = gtk::IconTheme::for_display(&display);
    let is_new_display = KEPT.with_borrow_mut(|kept| {
        let name = display.name().to_string();
        let is_new = !kept.contains_key(&name);
        let icons = kept.entry(name).or_insert_with(|| KeptIcons {
            scales: scales_of(&display),
            ..KeptIcons::default()
        });
        icons.shown.insert(shown);
        // Looked up again on every call, cheap hits in the theme's cache:
        // a lookup can empty the cache itself, when it finds the theme's
        // folders changed, before the theme's `changed` signal comes.
        for scale in icons.scales.clone() {
            icons.keep(&theme, shown, scale);
        }
        is_new
    });
    if is_new_display {
        KeptIcons::follow(&display);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gtk::gsk;

    use super::*;
    use crate::icons::icon::ALL_ICONS;

    /// The edge every icon is painted at to check that it loads.
    const PAINTED_SIZE: i32 = 32;

    /// The tests' private display.
    fn display() -> gdk::Display {
        gdk::Display::default().expect("GTK tests run on a private display")
    }

    /// The icon theme of the tests' private display, with the bundle added.
    fn registered_theme() -> gtk::IconTheme {
        let display = display();
        register(&display);
        gtk::IconTheme::for_display(&display)
    }

    /// `icon` as the icon theme finds it for `size` pixels.
    fn look_up(theme: &gtk::IconTheme, icon: Icon, size: i32) -> gtk::IconPaintable {
        theme.lookup_icon(
            icon.name(),
            &[],
            size,
            1,
            gtk::TextDirection::Ltr,
            gtk::IconLookupFlags::empty(),
        )
    }

    /// The resource an icon name resolves to at 16 pixels, as a URI.
    fn resolved_uri(theme: &gtk::IconTheme, icon: Icon) -> Option<String> {
        let file = look_up(theme, icon, 16).file()?;
        Some(file.uri().to_string())
    }

    /// A renderer that paints off screen. GSK requires a renderer to be
    /// unrealized before it is dropped, so the guard does that, also when
    /// an assertion fails.
    struct OffscreenRenderer(gsk::CairoRenderer);

    impl OffscreenRenderer {
        fn new() -> Self {
            let renderer = gsk::CairoRenderer::new();
            renderer
                .realize_for_display(&display())
                .expect("the Cairo renderer needs no GPU");
            Self(renderer)
        }

        /// What `paintable` looks like `size` pixels square.
        fn paint(&self, paintable: &impl IsA<gdk::Paintable>, size: i32) -> Option<gdk::Texture> {
            let snapshot = gtk::Snapshot::new();
            let edge = f64::from(size);
            paintable.snapshot(&snapshot, edge, edge);
            let node = snapshot.to_node()?;
            Some(self.0.render_texture(node, None))
        }
    }

    impl Drop for OffscreenRenderer {
        fn drop(&mut self) {
            self.0.unrealize();
        }
    }

    /// How many pixels of `texture` any ink covers.
    fn inked_pixels(texture: &gdk::Texture) -> usize {
        let downloader = gdk::TextureDownloader::new(texture);
        let (bytes, _stride) = downloader.download_bytes();
        let (pixels, _) = bytes.as_chunks::<4>();
        // GDK's default memory format keeps alpha in the fourth byte.
        pixels.iter().filter(|pixel| pixel[3] > 0).count()
    }

    /// An icon an image shows is never finalized, however many other
    /// icons pass through the icon theme's cache of recent ones (100 in
    /// GTK 4.14): its cached icon stays the one the theme hands out, so
    /// GTK's loading thread can never drop its last reference.
    #[gtk::test]
    fn a_shown_icon_stays_loaded_after_many_others_pass_through_the_cache() {
        let theme = registered_theme();
        let image = image(Icon::FileFolder, 16);
        let direction = image.direction();
        let looked_up = || {
            theme.lookup_by_gicon(
                &gio::ThemedIcon::new(Icon::FileFolder.name()),
                16,
                1,
                direction,
                gtk::IconLookupFlags::PRELOAD,
            )
        };
        let first = looked_up();
        let cached = first.downgrade();
        drop(first);
        drop(image);

        // Far more distinct lookups than the cache of recent icons holds,
        // and time for GTK's loading threads to finish and let go.
        for icon in ALL_ICONS {
            for size in [10, 11, 12, 13] {
                drop(look_up(&theme, icon, size));
            }
        }
        for _ in 0..20 {
            crate::test_support::harness::wait_for(std::time::Duration::from_millis(10));
        }

        let kept = cached.upgrade().expect("the icon is still loaded");
        assert_eq!(looked_up(), kept, "the theme hands out the kept icon");
    }

    /// Pushes far more distinct icons through the theme's cache of
    /// recent ones than it holds, and gives GTK's loading threads time to
    /// finish and let go.
    fn flood_the_cache(theme: &gtk::IconTheme) {
        for icon in ALL_ICONS {
            for size in [10, 11, 12, 13] {
                drop(look_up(theme, icon, size));
            }
        }
        for _ in 0..20 {
            crate::test_support::harness::wait_for(std::time::Duration::from_millis(10));
        }
    }

    /// The folder icon at 16 pixels and `scale`, as a `gtk::Image` showing
    /// it looks it up.
    fn shown_folder(theme: &gtk::IconTheme, scale: i32) -> gtk::IconPaintable {
        theme.lookup_by_gicon(
            &gio::ThemedIcon::new(Icon::FileFolder.name()),
            16,
            scale,
            gtk::Widget::default_direction(),
            gtk::IconLookupFlags::PRELOAD,
        )
    }

    /// A change of icon theme empties GTK's cache, and the images on
    /// screen then look their icons up afresh, without the app setting
    /// them again: the fresh icons are kept too.
    #[gtk::test]
    fn a_shown_icon_stays_loaded_after_the_icon_theme_changes() {
        let theme = registered_theme();
        let image = image(Icon::FileFolder, 16);
        // The same folders again: GTK treats it as a change of theme and
        // empties its cache, and nothing else changes for later tests.
        let search_path = theme.search_path();
        theme.set_search_path(&search_path.iter().map(PathBuf::as_path).collect::<Vec<_>>());
        crate::test_support::harness::settle();

        let fresh = shown_folder(&theme, 1);
        let cached = fresh.downgrade();
        drop(fresh);
        flood_the_cache(&theme);

        let kept = cached.upgrade().expect("the fresh icon is still loaded");
        assert_eq!(shown_folder(&theme, 1), kept, "the theme hands out the kept icon");
        drop(image);
    }

    /// Changing "Use system icons" redraws every glyph and command image
    /// already on screen as a desktop-theme name, and puts the bundled
    /// Fluent names back when turned off.
    /// A desktop-theme picture keeps its logical size, while it is looked
    /// up at least [`THEMED_MIN_EDGE`] pixels so a theme with plain small
    /// folders still shows the folder's emblem.
    #[gtk::test]
    fn small_themed_icons_keep_their_size_and_look_up_a_detailed_variant() {
        assert_eq!(themed_lookup_size(16), 24);
        assert_eq!(themed_lookup_size(24), 24);
        assert_eq!(themed_lookup_size(48), 48);
        let image = themed_image("folder", 16);
        assert_eq!(image.pixel_size(), 16);
        assert_eq!(shown_icon_name(&image).as_deref(), Some("folder"));
        assert!(image.icon_name().is_none(), "drawn from the looked-up picture");
        let paintable = image
            .paintable()
            .and_then(|paintable| paintable.downcast::<gtk::IconPaintable>().ok())
            .expect("a theme picture");
        assert_eq!(paintable.icon_name().as_deref(), Some(std::path::Path::new("folder")));
    }

    #[gtk::test]
    fn system_icons_redraw_glyphs_and_commands_as_theme_names() {
        let _off = system_icons::OffAtEnd;
        let mut preferences = ox_core::settings::Preferences::default();
        preferences.use_system_icons = false;
        system_icons::follow_preferences(&preferences);
        let glyph = image(Icon::ArrowRight, 12);
        let command = command_image(Icon::Delete, 16);
        assert_eq!(glyph.icon_name().as_deref(), Some(Icon::ArrowRight.name()));
        assert_eq!(command.icon_name().as_deref(), Some(Icon::Delete.name()));

        preferences.use_system_icons = true;
        system_icons::follow_preferences(&preferences);
        assert_eq!(glyph.icon_name().as_deref(), Some("go-next-symbolic"));
        assert_eq!(command.icon_name().as_deref(), Some("user-trash-symbolic"));
        let fresh = image(Icon::Home, 20);
        assert_eq!(fresh.icon_name().as_deref(), Some("user-home"));

        preferences.use_system_icons = false;
        system_icons::follow_preferences(&preferences);
        assert_eq!(glyph.icon_name().as_deref(), Some(Icon::ArrowRight.name()));
        assert_eq!(command.icon_name().as_deref(), Some(Icon::Delete.name()));
        assert_eq!(fresh.icon_name().as_deref(), Some(Icon::Home.name()));
    }

    #[gtk::test]
    fn every_icon_resolves_to_its_bundled_file() {
        let theme = registered_theme();
        for icon in ALL_ICONS {
            assert!(theme.has_icon(icon.name()), "{icon:?}");
            let uri = resolved_uri(&theme, icon).unwrap_or_default();
            let expected_prefix = format!("resource://{RESOURCE_PATH}/scalable/");
            assert!(uri.starts_with(&expected_prefix), "{icon:?} resolves to {uri:?}");
            assert!(uri.ends_with(&format!("/{}.svg", icon.name())), "{icon:?}: {uri}");
        }
    }

    /// Every file loads and paints: GTK would show its own image-missing
    /// picture instead of a file it cannot read (a broken gradient, say),
    /// and names the paintable after that picture.
    ///
    /// parity: LOOK-015
    #[gtk::test]
    fn every_icon_loads_and_paints_something() {
        let theme = registered_theme();
        let renderer = OffscreenRenderer::new();
        for icon in ALL_ICONS {
            let paintable = look_up(&theme, icon, PAINTED_SIZE);
            let texture = renderer.paint(&paintable, PAINTED_SIZE);
            let inked = texture.as_ref().map_or(0, inked_pixels);
            assert!(inked > 0, "{icon:?} paints nothing");
            let loaded_name = paintable.icon_name();
            assert_eq!(
                loaded_name,
                Some(PathBuf::from(icon.name())),
                "{icon:?} did not load"
            );
            let is_symbolic = icon.name().ends_with("-symbolic");
            assert_eq!(paintable.is_symbolic(), is_symbolic, "{icon:?}");
        }
    }

    #[gtk::test]
    fn registering_twice_adds_the_icons_once() {
        let theme = registered_theme();
        register(&display());
        let bundles = theme
            .resource_path()
            .iter()
            .filter(|path| *path == RESOURCE_PATH)
            .count();
        assert_eq!(bundles, 1);
    }

    #[gtk::test]
    fn an_image_shows_its_icon_by_name_at_its_size() {
        let image = image(Icon::ArrowLeft, 16);
        assert_eq!(image.icon_name().as_deref(), Some("ox-arrow-left-20-symbolic"));
        assert_eq!(image.pixel_size(), 16);
        assert!(image.has_css_class(GLYPH_CLASS));
        assert_eq!(image.accessible_role(), gtk::AccessibleRole::Presentation);
        set_icon(&image, Icon::ArrowRight, 12);
        assert_eq!(image.icon_name().as_deref(), Some("ox-arrow-right-20-symbolic"));
        assert_eq!(image.pixel_size(), 12);
    }
}
