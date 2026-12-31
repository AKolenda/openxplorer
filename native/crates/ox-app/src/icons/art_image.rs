// SPDX-License-Identifier: AGPL-3.0-only
//! [`ArtImage`]: a widget that shows an [`Art`] from real icons.
//!
//! Replaces the SVG compositions of `zipFolderIcon`, `fileIcon` and
//! `networkIcon` in `v2.0.0:desktop/ui/app.js`. Nothing is drawn: the pictures are
//! bundled icons in `gtk::Image`s, layered with a `gtk::Overlay`, and the
//! green network bar and the disc behind the red cross are small boxes the
//! skin colours (`resources/skin/icons.css`). [`compose`] decides where
//! each piece goes.
//!
//! Most icons are a single picture, so the bar and the badge are only made
//! the first time an image shows a network location or a badge: a list
//! cell that only ever shows files holds three widgets, not seven. Like
//! every icon, an `ArtImage` is hidden from assistive technology (see
//! [`crate::icons`]).
//!
//! When the user chose Windows icon files (LOOK-030), an art they draw is
//! one picture of theirs instead, and the image is drawn again when the
//! files are read or turned off, or its scale changes
//! ([`super::user_icons`]).
//!
//! [`compose`]: super::composition::compose

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::art::Art;
use super::composition::{compose, Badge, Corner, NetworkBar, Picture};
use super::emblem::{EmblemPieces, Emblems};

/// The CSS name of the widget, for the skin's rules about icons.
const CSS_NAME: &str = "art";

/// The CSS class of a picture from a Windows icon file the user chose.
const USER_ICON_CLASS: &str = "user-icon";

/// What an image shows, so showing the same again is free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShownArt {
    art: Art,
    /// The icon's edge in logical pixels.
    size: i32,
}

/// A function [`ArtImage::connect_drawn`] calls after each drawing.
struct DrawnHook(Box<dyn Fn(&ArtImage)>);

impl std::fmt::Debug for DrawnHook {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("DrawnHook")
    }
}

/// A composed icon is always a fallback when the desktop theme is on.
/// Keep all its pieces together, including ZIP and disconnected badges.
fn set_piece(image: &gtk::Image, icon: super::Icon, size: i32) {
    if super::system_icons::enabled() {
        super::set_bundled_icon(image, icon, size);
    } else {
        super::set_icon(image, icon, size);
    }
}

/// The two boxes of the Windows-style network bar: a short stem under the
/// picture and a bar as wide as the icon.
#[derive(Debug)]
struct NetworkBarPieces {
    stem: gtk::Box,
    bar: gtk::Box,
}

impl NetworkBarPieces {
    fn new() -> Self {
        Self {
            stem: decorative_box("network-stem"),
            bar: decorative_box("network-bar"),
        }
    }

    /// Sizes the stem and the bar as `network_bar` says, the bar `width`
    /// pixels wide, and shows them.
    fn show_bar(&self, network_bar: NetworkBar, width: i32) {
        self.stem
            .set_size_request(network_bar.stem_width, network_bar.stem_height);
        self.bar.set_size_request(width, network_bar.bar_height);
        self.stem.set_visible(true);
        self.bar.set_visible(true);
    }

    fn hide(&self) {
        self.stem.set_visible(false);
        self.bar.set_visible(false);
    }
}

/// The small icon over a bottom corner, and the white disc behind a red
/// cross, which shows through the cross's cut-out lines.
#[derive(Debug)]
struct BadgePieces {
    plate: gtk::Box,
    badge: gtk::Image,
}

impl BadgePieces {
    fn new() -> Self {
        let plate = decorative_box("badge-plate");
        plate.set_valign(gtk::Align::End);
        let badge = super::decorative_image();
        badge.set_valign(gtk::Align::End);
        Self { plate, badge }
    }

    /// Shows `badge` in its corner, over its disc when it has one.
    fn show_badge(&self, badge: Badge) {
        set_piece(&self.badge, badge.icon, badge.size);
        self.badge.set_css_classes(&[badge.class]);
        self.badge.set_halign(corner_alignment(badge.corner));
        self.badge.set_margin_bottom(badge.raised_by);
        self.badge.set_visible(true);
        self.show_plate(badge);
    }

    /// Centres the disc of `badge`, if it has one, behind it.
    fn show_plate(&self, badge: Badge) {
        let Some(plate_size) = badge.plate else {
            self.plate.set_visible(false);
            return;
        };
        let inset = (badge.size - plate_size) / 2;
        self.plate.set_size_request(plate_size, plate_size);
        self.plate.set_halign(corner_alignment(badge.corner));
        self.plate.set_margin_start(inset);
        self.plate.set_margin_end(inset);
        self.plate.set_margin_bottom(badge.raised_by + inset);
        self.plate.set_visible(true);
    }

    fn hide(&self) {
        self.badge.set_visible(false);
        self.plate.set_visible(false);
    }
}

/// A box with the CSS class `class`, centred under the picture and hidden
/// from assistive technology like the icon it belongs to.
fn decorative_box(class: &str) -> gtk::Box {
    gtk::Box::builder()
        .halign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .css_classes([class])
        .build()
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::{BadgePieces, DrawnHook, EmblemPieces, NetworkBarPieces, ShownArt};

    /// Private state of [`super::ArtImage`]: the picture in a column that
    /// holds the stem and the bar under it once they are needed, in an
    /// overlay that lays the badge and its disc over them.
    #[derive(Debug)]
    pub(crate) struct ArtImage {
        /// Lays the badge and its disc over the column.
        pub(super) overlay: gtk::Overlay,
        /// The picture above the stem and the bar.
        pub(super) column: gtk::Box,
        /// The main picture.
        pub(super) picture: gtk::Image,
        /// Made the first time a network location is shown.
        pub(super) network_bar: OnceCell<NetworkBarPieces>,
        /// Made the first time a badge is shown.
        pub(super) badge: OnceCell<BadgePieces>,
        /// Made the first time an item with an emblem is shown.
        pub(super) emblems: OnceCell<EmblemPieces>,
        /// What is shown now, if anything.
        pub(super) shown: Cell<Option<ShownArt>>,
        /// Whether this is a sidebar row's icon, which keeps the bundled
        /// Fluent icons while "Keep original icons in the sidebar" is on.
        pub(super) sidebar: Cell<bool>,
        /// Called after every drawing, for what depends on whether a
        /// Windows icon file's picture shows.
        pub(super) drawn_hooks: RefCell<Vec<DrawnHook>>,
    }

    impl Default for ArtImage {
        fn default() -> Self {
            Self {
                overlay: gtk::Overlay::builder()
                    .accessible_role(gtk::AccessibleRole::Presentation)
                    .build(),
                column: gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .accessible_role(gtk::AccessibleRole::Presentation)
                    .build(),
                picture: crate::icons::decorative_image(),
                network_bar: OnceCell::new(),
                badge: OnceCell::new(),
                emblems: OnceCell::new(),
                shown: Cell::new(None),
                sidebar: Cell::new(false),
                drawn_hooks: RefCell::new(Vec::new()),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ArtImage {
        const NAME: &'static str = "OxArtImage";
        type Type = super::ArtImage;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk::BinLayout>();
            klass.set_css_name(super::CSS_NAME);
            klass.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl ObjectImpl for ArtImage {
        fn constructed(&self) {
            self.parent_constructed();
            let art = self.obj();
            art.set_halign(gtk::Align::Center);
            art.set_valign(gtk::Align::Center);
            self.column.append(&self.picture);
            // The overlay keeps its natural size, so a badge sits in the
            // art's corner however much room the widget is given.
            self.overlay.set_halign(gtk::Align::Center);
            self.overlay.set_valign(gtk::Align::Center);
            self.overlay.set_child(Some(&self.column));
            self.overlay.set_parent(&*art);
            super::super::user_icons::register(&art);
            art.connect_scale_factor_notify(super::ArtImage::redraw);
        }

        fn dispose(&self) {
            self.overlay.unparent();
        }
    }

    impl WidgetImpl for ArtImage {}

    impl ArtImage {
        /// The stem and the bar, added under the picture the first time
        /// they are needed.
        pub(super) fn network_bar_pieces(&self) -> &NetworkBarPieces {
            self.network_bar.get_or_init(|| {
                let pieces = NetworkBarPieces::new();
                self.column.append(&pieces.stem);
                self.column.append(&pieces.bar);
                pieces
            })
        }

        /// The badge and its disc, laid over the column the first time
        /// they are needed; the disc first, so the badge covers it.
        pub(super) fn badge_pieces(&self) -> &BadgePieces {
            self.badge.get_or_init(|| {
                let pieces = BadgePieces::new();
                self.overlay.add_overlay(&pieces.plate);
                self.overlay.add_overlay(&pieces.badge);
                pieces
            })
        }

        /// The emblems, laid over everything else the first time they are
        /// needed.
        pub(super) fn emblem_pieces(&self) -> &EmblemPieces {
            self.emblems.get_or_init(|| {
                let pieces = EmblemPieces::new();
                self.overlay.add_overlay(&pieces.link);
                self.overlay.add_overlay(&pieces.lock);
                pieces
            })
        }
    }
}

glib::wrapper! {
    /// An item's or place's icon: one icon, or several layered, as
    /// [`Art`] describes it.
    pub(crate) struct ArtImage(ObjectSubclass<imp::ArtImage>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for ArtImage {
    /// An image that shows nothing until [`ArtImage::set_art`] is called.
    fn default() -> Self {
        glib::Object::new()
    }
}

impl ArtImage {
    /// An image of `art`, `size` logical pixels square.
    pub(crate) fn new(art: Art, size: i32) -> Self {
        let image = Self::default();
        image.set_art(art, size);
        image
    }

    /// A sidebar row's image of `art`, `size` logical pixels square: it
    /// keeps the bundled Fluent icons while "Keep original icons in the
    /// sidebar" is on, even when system icons draw the rest of the window.
    pub(crate) fn new_sidebar(art: Art, size: i32) -> Self {
        let image = Self::default();
        image.imp().sidebar.set(true);
        image.set_art(art, size);
        image
    }

    /// Shows `art` at `size` logical pixels, replacing what was shown.
    pub(crate) fn set_art(&self, art: Art, size: i32) {
        let imp = self.imp();
        let wanted = ShownArt { art, size };
        if imp.shown.get() == Some(wanted) {
            return;
        }
        imp.shown.set(Some(wanted));
        self.draw(art, size);
    }

    /// Draws what the image shows again, for a change of the Windows icon
    /// files or of the image's scale.
    pub(super) fn redraw(&self) {
        if let Some(shown) = self.imp().shown.get() {
            self.draw(shown.art, shown.size);
        }
    }

    /// Draws `art` at `size`: the user's picture for it from a Windows
    /// icon file, alone, else the app's own pieces.
    fn draw(&self, art: Art, size: i32) {
        if let Some(texture) = super::user_icons::texture_for(art, size, self.scale_factor()) {
            let image = &self.imp().picture;
            image.set_paintable(Some(&texture));
            image.set_pixel_size(size);
            image.set_css_classes(&[USER_ICON_CLASS]);
            self.show_network_bar(None, size);
            self.show_badge(None);
        } else if let Some(name) = self.theme_name(art) {
            let image = &self.imp().picture;
            super::set_themed_icon(image, name, size);
            image.set_css_classes(match art {
                Art::TintedGlyph(_, tint @ super::Tint::Tag(_)) => tint.css_classes(),
                _ => &[],
            });
            self.show_network_bar(None, size);
            self.show_badge(None);
        } else {
            let composition = compose(art, size);
            self.show_picture(&composition.picture);
            self.show_network_bar(composition.network_bar, size);
            self.show_badge(composition.badge);
        }
        for hook in self.imp().drawn_hooks.borrow().iter() {
            (hook.0)(self);
        }
    }

    /// Calls `hook` now and after every drawing, such as a Home tile
    /// hiding its standard folder's glyph while a Windows icon file or
    /// the desktop theme draws the whole folder.
    pub(crate) fn connect_drawn(&self, hook: impl Fn(&Self) + 'static) {
        hook(self);
        self.imp()
            .drawn_hooks
            .borrow_mut()
            .push(DrawnHook(Box::new(hook)));
    }

    /// Whether the image shows a picture from a Windows icon file.
    pub(crate) fn shows_user_icon(&self) -> bool {
        self.imp().picture.has_css_class(USER_ICON_CLASS)
    }

    /// A complete folder picture already includes its identifying emblem.
    /// Bundled fallbacks still need the separate glyph on Home.
    pub(crate) fn shows_complete_folder(&self) -> bool {
        self.shows_user_icon() || self.art().is_some_and(|art| self.theme_name(art).is_some())
    }

    /// The main picture, for tests.
    #[cfg(test)]
    pub(crate) fn picture(&self) -> gtk::Image {
        self.imp().picture.clone()
    }

    /// Shows `emblems` over the art, `size` logical pixels square, or
    /// hides them.
    pub(crate) fn set_emblems(&self, emblems: Emblems, size: i32) {
        let imp = self.imp();
        let emblems = Emblems {
            read_only: emblems.read_only && super::emblem::locks_shown(),
            ..emblems
        };
        if emblems.is_empty() && imp.emblems.get().is_none() {
            // Nothing to hide if no emblem was ever shown.
            return;
        }
        imp.emblem_pieces().show(emblems, size);
    }

    /// The emblem images, once an emblem was shown, for tests.
    #[cfg(test)]
    pub(super) fn emblem_pieces(&self) -> Option<&EmblemPieces> {
        self.imp().emblems.get()
    }

    /// The emblems the image shows, for tests.
    #[cfg(test)]
    pub(crate) fn shown_emblems(&self) -> Emblems {
        self.emblem_pieces()
            .map_or_else(Emblems::default, |pieces| Emblems {
                link: pieces.link.is_visible(),
                read_only: pieces.lock.is_visible(),
            })
    }

    /// What the image shows.
    pub(crate) fn art(&self) -> Option<Art> {
        self.imp().shown.get().map(|shown| shown.art)
    }

    /// Only replace the whole composition when the desktop provides its icon.
    fn theme_name(&self, art: Art) -> Option<&'static str> {
        if !super::system_icons::enabled()
            || (self.imp().sidebar.get() && super::system_icons::sidebar_keeps_original())
        {
            return None;
        }
        let name = super::system_icons::art_name(art);
        gtk::IconTheme::for_display(&self.display())
            .has_icon(name)
            .then_some(name)
    }

    fn show_picture(&self, picture: &Picture) {
        let image = &self.imp().picture;
        set_piece(image, picture.icon, picture.size);
        image.set_css_classes(picture.classes);
    }

    /// Shows the stem and bar under the picture, the bar `size` wide, or
    /// hides them.
    fn show_network_bar(&self, network_bar: Option<NetworkBar>, size: i32) {
        let imp = self.imp();
        let Some(network_bar) = network_bar else {
            // Nothing to hide if no network location was ever shown.
            if let Some(pieces) = imp.network_bar.get() {
                pieces.hide();
            }
            return;
        };
        imp.network_bar_pieces().show_bar(network_bar, size);
    }

    /// Shows `badge` in its corner, or hides the badge.
    fn show_badge(&self, badge: Option<Badge>) {
        let imp = self.imp();
        let Some(badge) = badge else {
            // Nothing to hide if no badge was ever shown.
            if let Some(pieces) = imp.badge.get() {
                pieces.hide();
            }
            return;
        };
        imp.badge_pieces().show_badge(badge);
    }
}

/// The horizontal alignment that puts a badge in `corner`.
const fn corner_alignment(corner: Corner) -> gtk::Align {
    match corner {
        Corner::BottomLeft => gtk::Align::Start,
        Corner::BottomRight => gtk::Align::End,
    }
}

#[cfg(test)]
mod tests {
    use ox_core::places::NetworkKind;

    use super::*;
    use crate::icons::art::Connection;
    use crate::icons::{FileType, Icon, Tint};

    /// What an [`ArtImage`] shows now: its picture, and whether the network
    /// bar and a badge show.
    #[derive(Debug, PartialEq, Eq)]
    struct Shown {
        picture: Option<String>,
        size: i32,
        has_network_bar: bool,
        has_badge: bool,
    }

    impl Shown {
        /// `picture` at `size` pixels, with nothing else.
        fn alone(picture: Icon, size: i32) -> Self {
            Self {
                picture: Some(picture.name().to_owned()),
                size,
                has_network_bar: false,
                has_badge: false,
            }
        }

        /// What `image` shows now.
        fn of(image: &ArtImage) -> Self {
            let imp = image.imp();
            let network_bar = imp.network_bar.get();
            let badge = imp.badge.get();
            Self {
                picture: crate::icons::shown_icon_name(&imp.picture),
                size: imp.picture.pixel_size(),
                has_network_bar: network_bar.is_some_and(|pieces| pieces.bar.is_visible()),
                has_badge: badge.is_some_and(|pieces| pieces.badge.is_visible()),
            }
        }
    }

    /// The badge of `image`, which has shown one.
    fn badge_pieces(image: &ArtImage) -> &BadgePieces {
        image.imp().badge.get().expect("the image has shown a badge")
    }

    /// parity: LOOK-015
    #[gtk::test]
    fn a_file_shows_the_colour_icon_of_its_type_alone() {
        let image = ArtImage::new(Art::File(FileType::Spreadsheet), 21);
        assert_eq!(Shown::of(&image), Shown::alone(Icon::TableColor20, 21));
    }

    /// While "Use system icons" is on, every art draws one desktop-theme
    /// picture with no Fluent badge or network bar, and turning it off
    /// draws the Fluent pieces again.
    #[gtk::test]
    fn system_icons_draw_the_theme_alone_and_turn_back_to_fluent() {
        use ox_core::settings::Preferences;

        use crate::icons::system_icons;

        let _off = system_icons::OffAtEnd;
        let mut preferences = Preferences::default();
        system_icons::follow_preferences(&preferences);
        let archive = ArtImage::new(Art::ZipFolder, 21);
        let share = ArtImage::new(Art::SHARE, 16);
        let fluent_archive = Shown::of(&archive);
        let fluent_share = Shown::of(&share);
        assert!(fluent_archive.has_badge, "the Fluent archive has its badge");
        assert!(fluent_share.has_network_bar, "the Fluent share has its bar");

        preferences.use_system_icons = true;
        system_icons::follow_preferences(&preferences);
        let theme = gtk::IconTheme::for_display(&archive.display());
        for (image, name, size, fallback) in [
            (&archive, "application-x-zip", 21, &fluent_archive),
            (&share, "folder-remote", 16, &fluent_share),
        ] {
            if theme.has_icon(name) {
                assert_eq!(
                    Shown::of(image),
                    Shown {
                        picture: Some(name.to_owned()),
                        size,
                        has_network_bar: false,
                        has_badge: false,
                    }
                );
            } else {
                assert_eq!(
                    &Shown::of(image),
                    fallback,
                    "missing {name} keeps its bundled artwork"
                );
            }
        }
        let tint = Tint::Tag(ox_core::tags::TagColour::Blue);
        let tag = ArtImage::new(Art::TintedGlyph(Icon::Tag, tint), 16);
        assert!(tag.imp().picture.has_css_class("tint-tag-blue"));
        let new_image = ArtImage::new(Art::Folder, 32);
        assert_eq!(Shown::of(&new_image).picture.as_deref(), Some("folder"));

        preferences.use_system_icons = false;
        system_icons::follow_preferences(&preferences);
        assert_eq!(Shown::of(&archive), fluent_archive);
        assert_eq!(Shown::of(&share), fluent_share);
        assert_eq!(
            Shown::of(&new_image).picture.as_deref(),
            Some(Icon::FileFolder.name())
        );
    }

    /// While system icons are on, "Keep original icons in the sidebar"
    /// leaves a sidebar row on the Fluent icons and redraws it when the
    /// choice changes, while the rest of the window still follows the
    /// desktop theme.
    #[gtk::test]
    fn a_sidebar_keeps_fluent_icons_while_system_icons_draw_the_rest() {
        use ox_core::settings::Preferences;

        use crate::icons::system_icons;

        let _off = system_icons::OffAtEnd;
        let mut preferences = Preferences {
            use_system_icons: true,
            keep_sidebar_icons: true,
            ..Preferences::default()
        };
        system_icons::follow_preferences(&preferences);
        let sidebar = ArtImage::new_sidebar(Art::Glyph(Icon::HardDrive), 16);
        let rest = ArtImage::new(Art::Glyph(Icon::HardDrive), 16);
        assert_eq!(Shown::of(&sidebar), Shown::alone(Icon::HardDrive, 16));
        assert_eq!(
            Shown::of(&rest).picture.as_deref(),
            Some("drive-harddisk"),
            "the rest of the window uses the desktop theme"
        );

        preferences.keep_sidebar_icons = false;
        system_icons::follow_preferences(&preferences);
        assert_eq!(
            Shown::of(&sidebar).picture.as_deref(),
            Some("drive-harddisk"),
            "the sidebar follows the desktop theme when the choice is off"
        );

        preferences.keep_sidebar_icons = true;
        system_icons::follow_preferences(&preferences);
        assert_eq!(Shown::of(&sidebar), Shown::alone(Icon::HardDrive, 16));
    }

    #[gtk::test]
    fn a_single_picture_makes_no_bar_or_badge() {
        let image = ArtImage::new(Art::Folder, 21);
        assert!(image.imp().network_bar.get().is_none(), "no stem or bar");
        assert!(image.imp().badge.get().is_none(), "no badge or disc");
        image.set_art(Art::File(FileType::Text), 21);
        assert!(image.imp().network_bar.get().is_none(), "still no stem or bar");
        assert!(image.imp().badge.get().is_none(), "still no badge or disc");
    }

    /// parity: LOOK-016
    #[gtk::test]
    fn a_share_stands_on_the_bar_and_a_disconnected_drive_shows_the_cross() {
        let image = ArtImage::new(Art::SHARE, 16);
        let share = Shown {
            has_network_bar: true,
            ..Shown::alone(Icon::FileFolder, 12)
        };
        assert_eq!(Shown::of(&image), share);
        let drive = Art::for_network_location(NetworkKind::Share, "Media (M:)", Connection::Disconnected);
        image.set_art(drive, 16);
        let disconnected = Shown {
            has_network_bar: true,
            has_badge: true,
            ..Shown::alone(Icon::HardDrive, 12)
        };
        assert_eq!(Shown::of(&image), disconnected);
        let cross = badge_pieces(&image);
        assert_eq!(
            cross.badge.icon_name().as_deref(),
            Some(Icon::DismissCircleFilled.name())
        );
        assert!(cross.plate.is_visible(), "the cross is white on its disc");
        assert_eq!(
            cross.badge.halign(),
            gtk::Align::Start,
            "Windows puts it bottom-left"
        );
    }

    /// parity: ARC-001
    #[gtk::test]
    fn showing_other_art_replaces_every_piece() {
        let image = ArtImage::new(Art::ZipFolder, 21);
        assert!(badge_pieces(&image).badge.is_visible(), "the zip badge");
        assert!(
            !badge_pieces(&image).plate.is_visible(),
            "the zip badge has no disc"
        );
        // The full Recycle Bin: a place glyph without a colour picture.
        image.set_art(Art::TintedGlyph(Icon::Delete, Tint::Home), 18);
        assert_eq!(Shown::of(&image), Shown::alone(Icon::Delete, 18));
        assert!(image.imp().picture.has_css_class("tint-home"));
        image.set_art(Art::Glyph(Icon::HardDrive), 18);
        assert!(
            !image.imp().picture.has_css_class("tint-home"),
            "a new art drops the old tint"
        );
        assert_eq!(image.art(), Some(Art::Glyph(Icon::HardDrive)));
    }

    #[gtk::test]
    fn the_art_keeps_its_size_however_much_room_it_is_given() {
        let image = ArtImage::new(Art::SHARE, 19);
        let (_, natural_width, _, _) = image.measure(gtk::Orientation::Horizontal, -1);
        let (_, natural_height, _, _) = image.measure(gtk::Orientation::Vertical, -1);
        assert_eq!((natural_width, natural_height), (19, 19));
    }

    /// app.js marks its icons `aria-hidden`; the row, tab or card around an
    /// icon names it.
    #[gtk::test]
    fn no_piece_of_the_art_is_announced_to_screen_readers() {
        let image = ArtImage::new(
            Art::for_network_location(NetworkKind::Share, "Media (M:)", Connection::Disconnected),
            16,
        );
        let imp = image.imp();
        let bar = imp.network_bar.get().expect("a network location has the bar");
        let badge = badge_pieces(&image);
        let pieces: [&gtk::Widget; 8] = [
            image.upcast_ref(),
            imp.overlay.upcast_ref(),
            imp.column.upcast_ref(),
            imp.picture.upcast_ref(),
            bar.stem.upcast_ref(),
            bar.bar.upcast_ref(),
            badge.plate.upcast_ref(),
            badge.badge.upcast_ref(),
        ];
        for piece in pieces {
            let role = piece.accessible_role();
            assert_eq!(
                role,
                gtk::AccessibleRole::Presentation,
                "{}",
                piece.type_().name()
            );
        }
    }
}
