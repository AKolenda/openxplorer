// SPDX-License-Identifier: AGPL-3.0-only
//! The type badge on a document's thumbnail (VIEW-075): the icon of the
//! app that opens the document, small, in the thumbnail's bottom-right
//! corner, so a PDF's page and a letter's page can be told apart without
//! reading their names.
//!
//! Windows File Explorer draws a type overlay over a thumbnail's
//! lower-right corner: the `TypeOverlay` of the type's `ProgID`, or, when
//! the `ProgID` sets none, the icon of the app that opens the type
//! ("Thumbnail Handlers", Microsoft Learn). Picture types set an empty
//! overlay, so photos carry none, and Windows 11 draws none on a video's
//! frame either. Microsoft's patent for the overlay (WO2007011578) draws
//! it about a quarter of the thumbnail's edge (32 pixels on 128, 60 on
//! 256). The badge goes wherever the icon views, Tiles or Content show a
//! document's thumbnail; the 16-pixel rows of Details, List and Small
//! icons, where Windows shows the type's icon, carry none. Folder
//! Options' "Display file icon on thumbnails" turns it off, as in Windows.
//!
//! The app's icon is looked up once per content type, edge and scale and
//! kept, so binding a cell costs one map lookup. Without an app icon the
//! theme can draw, the badge shows the type's icon from the theme, and
//! without that the item's own art. When the desktop's apps, their
//! defaults or the icon theme change, every badge shown looks its icon up
//! again, as does a badge whose window moves to a screen of another
//! scale; the thumbnails stay as they are. A cell builds its badge only
//! when it first shows a thumbnail that carries one.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use ox_core::entry::Entry;

use crate::icons::{Art, ArtImage};

/// The badge's edge from Medium icons up: an app icon's smallest design.
const SMALLEST_BADGE: i32 = 16;
/// The name GTK gives the picture of an icon it could not load.
const MISSING_ICON: &str = "image-missing";

thread_local! {
    /// The icon of each content type at each edge and scale: its app's, or
    /// the theme's for the type; `None` without one the theme can draw.
    /// Holding them keeps GTK 4.14's icon cache from dropping one a
    /// loading thread still uses ([`crate::icons`]).
    static TYPE_ICONS: RefCell<HashMap<(String, i32, i32), Option<gdk::Paintable>>> =
        RefCell::new(HashMap::new());
    /// The monitor of the desktop's apps the badges follow, once they do;
    /// held, as GIO stops one whose last reference goes.
    static APP_MONITOR: OnceCell<gio::AppInfoMonitor> = const { OnceCell::new() };
    /// Every badge built, to look its icon up again after a change.
    static BADGES: RefCell<Vec<Weak<Pieces>>> = const { RefCell::new(Vec::new()) };
}

/// The badge's edge on the thumbnail of an icon `size` logical pixels
/// square: a quarter of it, at least [`SMALLEST_BADGE`], but never more
/// than three eighths of a smaller icon, so the page still shows (12
/// pixels on Content's 32-pixel thumbnails, 8 on the smallest tiles).
const fn badge_edge(size: i32) -> i32 {
    let quarter = (size + 2) / 4;
    let three_eighths = (size * 3 + 4) / 8;
    let smallest = if three_eighths < SMALLEST_BADGE {
        three_eighths
    } else {
        SMALLEST_BADGE
    };
    if quarter < smallest {
        smallest
    } else {
        quarter
    }
}

/// Whether the thumbnail of `entry` carries a badge: every type but
/// pictures and videos.
fn is_badged(entry: &Entry) -> bool {
    entry.content_type.as_deref().is_some_and(|content_type| {
        !content_type.starts_with("image/") && !content_type.starts_with("video/")
    })
}

/// The margins at the start and top that put a badge `edge` pixels
/// square, centred over an icon `size` pixels square, on the bottom-right
/// corner of a picture `width` by `height` fitted inside that icon.
fn corner_margins(size: i32, width: i32, height: i32, edge: i32) -> (i32, i32) {
    let (width, height) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let scale = f64::from(size) / width.max(height);
    #[expect(clippy::cast_possible_truncation, reason = "edges of an icon")]
    let margin = |side: f64| ((side * scale).round() as i32 - edge).max(0);
    (margin(width), margin(height))
}

/// What the badge of one item's thumbnail shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Badged {
    /// The item's content type, whose app's icon it shows.
    content_type: String,
    /// The item's art, shown without an icon from the theme.
    art: Art,
    /// Its edge in logical pixels.
    edge: i32,
}

impl Badged {
    /// The badge of `entry`'s thumbnail, whose icon is `art`, in an icon
    /// `size` pixels square; `None` where it carries none.
    pub(super) fn of(entry: &Entry, art: Art, size: i32) -> Option<Self> {
        Some(Self {
            content_type: entry.content_type.clone().filter(|_| is_badged(entry))?,
            art,
            edge: badge_edge(size),
        })
    }
}

/// The badge over a thumbnail's corner, built when first shown.
#[derive(Debug, Default)]
pub(crate) struct TypeBadge(OnceCell<Rc<Pieces>>);

/// The widgets of a built badge, and what it shows.
#[derive(Debug)]
struct Pieces {
    /// The app's or the type's icon from the theme.
    icon: gtk::Image,
    /// The item's art, for a type the theme has no icon of.
    art: ArtImage,
    /// Holds the one shown, over the icon.
    frame: gtk::Box,
    /// What it shows, while it shows.
    shown: RefCell<Option<Badged>>,
}

impl TypeBadge {
    /// Shows `badge` over its thumbnail `texture`, fitted into an icon
    /// `size` pixels square in `icon_frame`.
    pub(super) fn show(&self, icon_frame: &gtk::Overlay, badge: &Badged, texture: &gdk::Texture, size: i32) {
        let pieces = self.0.get_or_init(|| Pieces::build(icon_frame));
        let (start, top) = corner_margins(size, texture.width(), texture.height(), badge.edge);
        pieces.frame.set_margin_start(start);
        pieces.frame.set_margin_top(top);
        pieces.shown.replace(Some(badge.clone()));
        pieces.draw();
        pieces.frame.set_visible(true);
    }

    /// Hides the badge.
    pub(super) fn hide(&self) {
        if let Some(pieces) = self.0.get() {
            pieces.shown.take();
            pieces.frame.set_visible(false);
        }
    }

    /// Whether the badge shows, and an icon from the theme rather than
    /// the item's art, for tests.
    #[cfg(test)]
    pub(super) fn shown(&self) -> Option<bool> {
        let pieces = self.0.get()?;
        pieces.frame.is_visible().then(|| pieces.icon.is_visible())
    }

    /// The badge's widget once built, for tests.
    #[cfg(test)]
    pub(super) fn widget(&self) -> Option<&gtk::Widget> {
        self.0.get().map(|pieces| pieces.frame.upcast_ref())
    }
}

impl Pieces {
    /// A hidden badge laid over `icon_frame`, followed for changes.
    fn build(icon_frame: &gtk::Overlay) -> Rc<Self> {
        follow_changes();
        let frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let (icon, art) = (gtk::Image::new(), ArtImage::default());
        icon.set_accessible_role(gtk::AccessibleRole::Presentation);
        frame.append(&icon);
        frame.append(&art);
        frame.set_halign(gtk::Align::Center);
        frame.set_valign(gtk::Align::Center);
        frame.set_can_target(false);
        frame.set_visible(false);
        // A cut fades it with the rest of the art (CLIP-002).
        frame.add_css_class(super::ITEM_ART_CLASS);
        icon_frame.add_overlay(&frame);
        let pieces = Rc::new(Self {
            icon,
            art,
            frame,
            shown: RefCell::new(None),
        });
        let weak = Rc::downgrade(&pieces);
        pieces.frame.connect_scale_factor_notify(move |_| {
            if let Some(pieces) = weak.upgrade() {
                pieces.draw();
            }
        });
        BADGES.with_borrow_mut(|badges| {
            badges.retain(|badge| badge.strong_count() > 0);
            badges.push(Rc::downgrade(&pieces));
        });
        pieces
    }

    /// Draws the icon of what the badge shows, at the frame's scale.
    fn draw(&self) {
        let shown = self.shown.borrow();
        let Some(Badged {
            content_type,
            art,
            edge,
        }) = shown.as_ref()
        else {
            return;
        };
        let icon = type_icon(content_type, *edge, self.frame.scale_factor().max(1));
        if let Some(icon) = &icon {
            self.icon.set_paintable(Some(icon));
            self.icon.set_pixel_size(*edge);
        } else {
            self.art.set_art(*art, *edge);
        }
        self.icon.set_visible(icon.is_some());
        self.art.set_visible(icon.is_none());
    }
}

/// The icon a badge shows for `content_type`, `edge` logical pixels at
/// `scale`, kept once looked up: its app's, else the theme's for the
/// type; `None` without one the theme can draw.
fn type_icon(content_type: &str, edge: i32, scale: i32) -> Option<gdk::Paintable> {
    let key = (content_type.to_owned(), edge, scale);
    if let Some(known) = TYPE_ICONS.with_borrow(|icons| icons.get(&key).cloned()) {
        return known;
    }
    let theme = gtk::IconTheme::for_display(&gdk::Display::default()?);
    let app_icon = gio::AppInfo::default_for_type(content_type, false).and_then(|app| app.icon());
    let icon = app_icon
        .into_iter()
        .chain(std::iter::once(gio::content_type_get_icon(content_type)))
        .find_map(|icon| drawn_icon(&theme, &icon, edge, scale));
    TYPE_ICONS.with_borrow_mut(|icons| icons.insert(key, icon.clone()));
    icon
}

/// `icon` from `theme`, `edge` pixels at `scale`; `None` when the theme
/// has no such icon or GTK cannot load it.
fn drawn_icon(theme: &gtk::IconTheme, icon: &gio::Icon, edge: i32, scale: i32) -> Option<gdk::Paintable> {
    let is_there = match icon.downcast_ref::<gio::FileIcon>() {
        Some(file) => file.file().query_exists(gio::Cancellable::NONE),
        None => theme.has_gicon(icon),
    };
    if !is_there {
        return None;
    }
    let drawn = theme.lookup_by_gicon(
        icon,
        edge,
        scale,
        gtk::TextDirection::None,
        gtk::IconLookupFlags::empty(),
    );
    let is_missing = drawn
        .icon_name()
        .is_some_and(|name| name.as_os_str() == MISSING_ICON);
    (!is_missing).then(|| drawn.upcast())
}

/// Looks every badge's icon up again whenever the desktop's apps, their
/// defaults or the icon theme change, once the main loop is free: GIO
/// asks that its app list not be read from its own signal.
fn follow_changes() {
    APP_MONITOR.with(|monitor| {
        monitor.get_or_init(|| {
            if let Some(display) = gdk::Display::default() {
                gtk::IconTheme::for_display(&display).connect_changed(|_| redraw_later());
            }
            let monitor = gio::AppInfoMonitor::get();
            monitor.connect_changed(|_| redraw_later());
            monitor
        });
    });
}

/// Forgets the kept icons and draws every badge shown again, soon.
fn redraw_later() {
    TYPE_ICONS.with_borrow_mut(HashMap::clear);
    glib::idle_add_local_once(|| {
        let badges: Vec<Rc<Pieces>> =
            BADGES.with_borrow(|badges| badges.iter().filter_map(Weak::upgrade).collect());
        for badge in badges {
            badge.draw();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The badge is a quarter of the thumbnail's icon, at least 16 pixels
    /// from Medium icons up and three eighths of a smaller one, and sits
    /// on the bottom-right corner of the picture as it is drawn: a
    /// portrait page's right edge, a landscape slide's bottom edge.
    ///
    /// parity: VIEW-075
    #[test]
    fn the_badge_is_a_quarter_of_the_thumbnail_on_its_corner() {
        assert_eq!(badge_edge(22), 8, "the smallest tiles");
        assert_eq!(badge_edge(32), 12, "Content");
        assert_eq!(badge_edge(40), 15);
        assert_eq!(badge_edge(48), 16, "Medium icons and Tiles");
        assert_eq!(badge_edge(96), 24);
        assert_eq!(badge_edge(128), 32);
        assert_eq!(badge_edge(256), 64);
        // A page 3 by 4, fitted into 96 pixels: 72 by 96.
        assert_eq!(corner_margins(96, 96, 128, 24), (48, 72));
        // A slide 16 by 9 into 256 pixels: 256 by 144.
        assert_eq!(corner_margins(256, 256, 144, 64), (192, 80));
        // A square picture: the icon's own corner.
        assert_eq!(corner_margins(48, 128, 128, 16), (32, 32));
    }

    /// Documents carry the badge; pictures and videos do not, as their
    /// types set none in Windows.
    ///
    /// parity: VIEW-075
    #[test]
    fn documents_carry_the_badge_and_pictures_and_videos_do_not() {
        let entry = |content_type: &str| {
            let mut entry = crate::test_support::file_entry("item");
            entry.content_type = Some(content_type.to_owned());
            entry
        };
        let art = Art::Folder;
        assert!(Badged::of(&entry("application/pdf"), art, 48).is_some());
        assert!(Badged::of(
            &entry("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
            art,
            32
        )
        .is_some());
        assert!(Badged::of(&entry("text/plain"), art, 96).is_some());
        assert!(Badged::of(&entry("image/jpeg"), art, 96).is_none());
        assert!(Badged::of(&entry("video/mp4"), art, 96).is_none());
    }
}
