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
//! 256); smaller icons than Medium show the type's icon, not a thumbnail,
//! so they carry no badge. Folder Options' "Display file icon on
//! thumbnails" turns it off, as in Windows.
//!
//! The default app's icon is looked up once per content type and size and
//! kept, until the desktop's apps or icon theme change, so binding a cell
//! costs one map lookup; an app whose icon the theme cannot draw, or a
//! type without a default app, shows the item's own art instead.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;

use gtk::prelude::*;
use gtk::{gdk, gio};
use ox_core::entry::Entry;

use crate::icons::{Art, ArtImage};

/// The smallest icon, in logical pixels, whose thumbnail carries the
/// badge: Medium icons. Below it Windows shows the type's icon.
const SMALLEST_BADGED_ICON: i32 = 48;
/// The smallest badge's edge: an app icon's smallest design.
const SMALLEST_BADGE: i32 = 16;

thread_local! {
    /// The default app's icon of each content type at each edge and scale,
    /// `None` for a type without an app or an icon the theme cannot draw.
    /// Holding them keeps GTK 4.14's icon cache from dropping one a
    /// loading thread still uses ([`crate::icons`]).
    static APP_ICONS: RefCell<HashMap<(String, i32, i32), Option<gdk::Paintable>>> =
        RefCell::new(HashMap::new());
    /// The monitor of the desktop's apps the cache follows, once it does;
    /// held, as GIO stops one whose last reference goes.
    static APP_MONITOR: OnceCell<gio::AppInfoMonitor> = const { OnceCell::new() };
}

/// The badge's edge on the thumbnail of an icon `size` logical pixels
/// square: a quarter of it, at least [`SMALLEST_BADGE`]; `None` below
/// Medium icons.
const fn badge_edge(size: i32) -> Option<i32> {
    if size < SMALLEST_BADGED_ICON {
        return None;
    }
    let quarter = (size + 2) / 4;
    Some(if quarter < SMALLEST_BADGE {
        SMALLEST_BADGE
    } else {
        quarter
    })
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
    /// The item's content type, whose default app's icon it shows.
    content_type: String,
    /// The item's art, shown without an app icon.
    art: Art,
    /// Its edge in logical pixels.
    edge: i32,
}

impl Badged {
    /// The badge of `entry`'s thumbnail, whose icon is `art`, in an icon
    /// `size` pixels square; `None` where it carries none.
    pub(super) fn of(entry: &Entry, art: Art, size: i32) -> Option<Self> {
        let edge = badge_edge(size).filter(|_| is_badged(entry))?;
        Some(Self {
            content_type: entry.content_type.clone()?,
            art,
            edge,
        })
    }
}

/// The badge over a thumbnail's corner: the default app's icon, or the
/// item's art.
#[derive(Debug)]
pub(crate) struct TypeBadge {
    /// The default app's icon.
    app: gtk::Image,
    /// The item's art, for a type without an app icon.
    art: ArtImage,
    /// Holds the one shown.
    frame: gtk::Box,
}

impl Default for TypeBadge {
    fn default() -> Self {
        let frame = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let (app, art) = (gtk::Image::new(), ArtImage::default());
        app.set_accessible_role(gtk::AccessibleRole::Presentation);
        frame.append(&app);
        frame.append(&art);
        frame.set_halign(gtk::Align::Center);
        frame.set_valign(gtk::Align::Center);
        frame.set_can_target(false);
        frame.set_visible(false);
        Self { app, art, frame }
    }
}

impl TypeBadge {
    /// The widget to lay over the icon.
    pub(super) fn widget(&self) -> &gtk::Widget {
        self.frame.upcast_ref()
    }

    /// Shows `badge` over its thumbnail `texture`, fitted into an icon
    /// `size` pixels square.
    pub(super) fn show(&self, badge: &Badged, texture: &gdk::Texture, size: i32) {
        let Badged {
            content_type,
            art,
            edge,
        } = badge;
        let (art, edge) = (*art, *edge);
        let scale = self.frame.scale_factor().max(1);
        let icon = app_icon(content_type, edge, scale);
        if let Some(icon) = &icon {
            self.app.set_paintable(Some(icon));
            self.app.set_pixel_size(edge);
        } else {
            self.art.set_art(art, edge);
        }
        self.app.set_visible(icon.is_some());
        self.art.set_visible(icon.is_none());
        let (start, top) = corner_margins(size, texture.width(), texture.height(), edge);
        self.frame.set_margin_start(start);
        self.frame.set_margin_top(top);
        self.frame.set_visible(true);
    }

    /// Hides the badge.
    pub(super) fn hide(&self) {
        self.frame.set_visible(false);
    }

    /// Whether the badge shows, and the app's icon rather than the
    /// item's art, for tests.
    #[cfg(test)]
    pub(super) fn shown(&self) -> Option<bool> {
        self.frame.is_visible().then(|| self.app.is_visible())
    }
}

/// The icon of the app that opens `content_type`, `edge` logical pixels
/// at `scale`, kept once looked up; `None` without one the icon theme
/// can draw.
fn app_icon(content_type: &str, edge: i32, scale: i32) -> Option<gdk::Paintable> {
    follow_changes();
    let key = (content_type.to_owned(), edge, scale);
    if let Some(known) = APP_ICONS.with_borrow(|icons| icons.get(&key).cloned()) {
        return known;
    }
    let icon = look_up_app_icon(content_type, edge, scale);
    APP_ICONS.with_borrow_mut(|icons| icons.insert(key, icon.clone()));
    icon
}

/// Looks up the icon of the app that opens `content_type`.
fn look_up_app_icon(content_type: &str, edge: i32, scale: i32) -> Option<gdk::Paintable> {
    let icon = gio::AppInfo::default_for_type(content_type, false)?.icon()?;
    let theme = gtk::IconTheme::for_display(&gdk::Display::default()?);
    let drawable = match icon.downcast_ref::<gio::FileIcon>() {
        Some(file) => file.file().query_exists(gio::Cancellable::NONE),
        None => theme.has_gicon(&icon),
    };
    drawable.then(|| {
        theme
            .lookup_by_gicon(
                &icon,
                edge,
                scale,
                gtk::TextDirection::None,
                gtk::IconLookupFlags::empty(),
            )
            .upcast()
    })
}

/// Forgets the kept icons whenever the desktop's apps, their defaults or
/// the icon theme change.
fn follow_changes() {
    let forget = || APP_ICONS.with_borrow_mut(HashMap::clear);
    APP_MONITOR.with(|monitor| {
        monitor.get_or_init(|| {
            if let Some(display) = gdk::Display::default() {
                gtk::IconTheme::for_display(&display).connect_changed(move |_| forget());
            }
            let monitor = gio::AppInfoMonitor::get();
            monitor.connect_changed(move |_| forget());
            monitor
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The badge is a quarter of the thumbnail's icon, never under 16
    /// pixels, from Medium icons up, and sits on the bottom-right corner
    /// of the picture as it is drawn: a portrait page's right edge, a
    /// landscape slide's bottom edge.
    ///
    /// parity: VIEW-075
    #[test]
    fn the_badge_is_a_quarter_of_the_thumbnail_on_its_corner() {
        assert_eq!(badge_edge(16), None, "Small icons show the type's icon");
        assert_eq!(badge_edge(40), None);
        assert_eq!(badge_edge(48), Some(16));
        assert_eq!(badge_edge(96), Some(24));
        assert_eq!(badge_edge(128), Some(32));
        assert_eq!(badge_edge(256), Some(64));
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
        assert!(is_badged(&entry("application/pdf")));
        assert!(is_badged(&entry(
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        )));
        assert!(is_badged(&entry("text/plain")));
        assert!(!is_badged(&entry("image/jpeg")));
        assert!(!is_badged(&entry("video/mp4")));
    }
}
