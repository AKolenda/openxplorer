// SPDX-License-Identifier: AGPL-3.0-only
//! The icon column of the right-click menus: what a place's Open draws,
//! and that every row's text starts at the same x, with an icon or not.

use std::collections::BTreeMap;

use gtk::prelude::*;
use gtk::{gdk, glib};
use ox_core::places::{NetworkKind, NetworkLocation};
use ox_core::settings::{ContextMenu, Preferences};

use super::context_menus::{choose_menu_style, position_of};
use crate::icons::{explorer_icons, Art, ArtImage, Icon, EXPLORER_CLASS};
use crate::test_support::harness::{descendants, settle, skin, wait_until, Fixture, TestWindow};
use crate::volumes::{MountControls, VolumeKind};
use crate::window::menu_popover::{
    capitals_margin, row_label, ItemCheck, MenuEntry, MenuItem, MenuPopover, MenuStyle,
};
use crate::window::place_menus::{finish_menu, PlaceFacts, PlaceMenu};
use crate::window::window_action::WindowAction;

const SHARE: &str = "smb://nas.example/projects";

/// The menus of a drive, a share in the navigation pane, a share's card on
/// This PC and a Quick access tile.
fn places() -> [(&'static str, PlaceMenu); 4] {
    [
        (
            "drive",
            PlaceMenu::Drive {
                uri: "file:///media/demo/Backup".to_owned(),
                kind: VolumeKind::Drive,
                controls: MountControls::default(),
            },
        ),
        (
            "network share",
            PlaceMenu::Network(NetworkLocation {
                uri: SHARE.to_owned(),
                label: "projects".to_owned(),
                is_saved: true,
                is_connected: false,
                kind: NetworkKind::Share,
            }),
        ),
        (
            "saved share",
            PlaceMenu::SavedShare {
                uri: SHARE.to_owned(),
                mount: None,
            },
        ),
        (
            "Quick access tile",
            PlaceMenu::QuickAccessPin {
                uri: "file:///home/demo/Projects".to_owned(),
                editable: true,
            },
        ),
    ]
}

/// `entries` open in a window of their own, in the compact style or the
/// classic menu's look, Windows 10's with `windows_10`.
fn open(entries: Vec<MenuEntry>, style: MenuStyle, windows_10: bool) -> (gtk::Window, MenuPopover) {
    let _ = skin();
    let button = gtk::Button::with_label("Open");
    let window = gtk::Window::builder().child(&button).build();
    window.present();
    let menu = MenuPopover::new(Vec::new());
    menu.set_parent(&button);
    menu.set_legacy_look(style == MenuStyle::Classic, false);
    menu.set_windows_10_look(windows_10);
    menu.set_style_and_strip(style, Vec::new());
    menu.set_entries(entries);
    menu.popup();
    wait_until("the menu to open", || {
        menu.is_mapped() && menu.rows().iter().all(|row| row.width() > 0)
    });
    settle();
    (window, menu)
}

fn close((window, menu): (gtk::Window, MenuPopover)) {
    menu.popdown();
    menu.unparent();
    window.destroy();
    settle();
}

/// Where the text of each row of `menu` starts, in from the menu's edge,
/// with the rows that start there.
fn text_starts(menu: &MenuPopover) -> BTreeMap<i32, Vec<String>> {
    let mut starts: BTreeMap<i32, Vec<String>> = BTreeMap::new();
    for row in menu.rows() {
        let name = row_label(&row).expect("a label");
        let label = descendants::<gtk::Label>(&row)
            .into_iter()
            .find(|label| label.text() == name)
            .expect("the label");
        let at = label
            .compute_point(menu, &gtk::graphene::Point::zero())
            .expect("the row is laid out");
        #[expect(clippy::cast_possible_truncation, reason = "a menu is small")]
        starts.entry(at.x().round() as i32).or_default().push(name);
    }
    starts
}

/// A folder, a drive and a share open in the app, so their Open shows the
/// app's colored folder, also with a folder of Windows Explorer's pictures
/// chosen, whose open folder is an outline Windows does not draw there;
/// the classic menu's Open is text alone.
///
/// parity: CMD-010, LOOK-034
#[gtk::test]
fn a_places_open_shows_the_apps_folder_with_and_without_an_icons_folder() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            explorer_icons::follow_preferences(&Preferences::default());
        }
    }
    let shown = |place: &PlaceMenu, style| {
        let entries = finish_menu(
            place.styled(PlaceFacts::default(), style).0,
            style,
            WindowAction::PlaceMoreOptions,
        );
        let opened = open(entries, style, false);
        let row = opened.1.row("Open");
        let arts: Vec<Option<Art>> = descendants::<ArtImage>(&row).iter().map(ArtImage::art).collect();
        let pictures = descendants::<gtk::Image>(&row)
            .iter()
            .filter(|image| image.has_css_class(EXPLORER_CLASS))
            .count();
        close(opened);
        (arts, pictures)
    };
    for (name, place) in &places() {
        assert_eq!(
            shown(place, MenuStyle::Compact),
            (vec![Some(Art::Folder)], 0),
            "{name}"
        );
        assert_eq!(shown(place, MenuStyle::Classic), (Vec::new(), 0), "{name}");
    }

    let _reset = Reset;
    let chosen = tempfile::tempdir().expect("a temporary folder");
    for look in [
        "contrast-standard/theme-light",
        "contrast-standard/theme-dark",
        "contrast-white",
        "contrast-black",
    ] {
        let dir = chosen.path().join(look);
        std::fs::create_dir_all(&dir).expect("a look folder");
        std::fs::write(
            dir.join("windows.openfolder.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\" viewBox=\"0 0 16 16\">\
             <rect fill=\"#204060\" width=\"16\" height=\"16\"/></svg>",
        )
        .expect("a made-up picture");
    }
    explorer_icons::follow_preferences(&Preferences {
        use_icon_files: true,
        explorer_icons: Some(chosen.path().display().to_string()),
        ..Preferences::default()
    });
    let spot = explorer_icons::Spot::Action(WindowAction::GoTo.name());
    wait_until("the folder to be read", || {
        explorer_icons::draws(Icon::Folder, spot)
    });
    for (name, place) in &places() {
        assert_eq!(
            shown(place, MenuStyle::Compact),
            (vec![Some(Art::Folder)], 0),
            "{name} with an icons folder"
        );
        assert_eq!(shown(place, MenuStyle::Classic), (Vec::new(), 0), "{name}");
    }
}

/// In the classic menus every row's text starts 36 pixels in, beside an
/// icon, a check mark or neither, and an application's icon is 16 pixels
/// even when its file is only larger, or not square.
///
/// parity: LOOK-019
#[gtk::test]
fn the_classic_menus_text_starts_at_one_x_with_or_without_an_icon() {
    let _ = skin();
    let pictures = tempfile::tempdir().expect("a temporary folder");
    let draw = |path: &std::path::Path, width: i32, height: i32| {
        let stride = usize::try_from(width).expect("a width") * 4;
        let pixels = vec![200_u8; stride * usize::try_from(height).expect("a height")];
        gdk::MemoryTexture::new(
            width,
            height,
            gdk::MemoryFormat::R8g8b8a8,
            &glib::Bytes::from_owned(pixels),
            stride,
        )
        .save_to_png(path)
        .expect("a made-up icon");
    };
    let themed = pictures.path().join("hicolor/48x48/apps");
    std::fs::create_dir_all(&themed).expect("a theme folder");
    draw(&themed.join("demo-only-large.png"), 48, 48);
    let wide = pictures.path().join("demo-wide.png");
    draw(&wide, 256, 128);
    let tall = pictures.path().join("demo-tall.png");
    draw(&tall, 96, 256);
    let display = gdk::Display::default().expect("a display");
    gtk::IconTheme::for_display(&display).add_search_path(pictures.path());

    let plain = |label: &str, action| MenuItem::new(label, Icon::Copy, action);
    let icons = [
        ("Large", "demo-only-large".to_owned()),
        ("Wide", wide.display().to_string()),
        ("Tall", tall.display().to_string()),
    ];
    let mut entries: Vec<MenuEntry> = vec![
        plain("Copy", WindowAction::Copy).into(),
        plain("Open in Terminal", WindowAction::OpenInTerminal).into(),
        plain("Share", WindowAction::Share).into(),
        MenuItem {
            check: ItemCheck::Fixed(true),
            ..plain("Checked", WindowAction::Copy)
        }
        .into(),
        MenuItem::submenu(
            "New",
            Icon::Add,
            WindowAction::ShowNewMenu,
            vec![plain("Folder", WindowAction::Copy).into()],
        )
        .into(),
    ];
    entries.extend(icons.iter().map(|(label, icon)| {
        plain(label, WindowAction::Copy)
            .with_application_icon(Some(icon))
            .into()
    }));
    for windows_10 in [false, true] {
        let opened = open(entries.clone(), MenuStyle::Classic, windows_10);
        let starts = text_starts(&opened.1);
        assert_eq!(
            starts.keys().copied().collect::<Vec<_>>(),
            [36],
            "Windows 10 look {windows_10}: {starts:?}"
        );
        for (label, _) in &icons {
            let image = descendants::<gtk::Image>(&opened.1.row(label)).remove(0);
            assert_eq!((image.width(), image.height()), (16, 16), "{label}");
            let at = image.compute_point(&opened.1, &gtk::graphene::Point::zero());
            let inset = if windows_10 { 11.0 } else { 10.0 };
            assert_eq!(at.map(|at| at.x()), Some(inset), "{label}");
        }
        close(opened);
        for (name, place) in &places() {
            let entries = place.styled(PlaceFacts::default(), MenuStyle::Classic).0;
            let entries = finish_menu(entries, MenuStyle::Classic, WindowAction::PlaceMoreOptions);
            let opened = open(entries, MenuStyle::Classic, windows_10);
            let starts = text_starts(&opened.1);
            assert_eq!(starts.len(), 1, "{name}, Windows 10 {windows_10}: {starts:?}");
            close(opened);
        }
    }
}

/// The text moves by what its font needs: up in a font whose capitals stand
/// low in the line, as Segoe UI's do, where a fixed margin left them two
/// pixels below the icon.
///
/// parity: LOOK-019
#[test]
fn a_fonts_line_decides_how_far_the_text_moves() {
    // Capitals 9 high in a line of 14, 3 below its top, and of 16, 5 below.
    assert_eq!(capitals_margin(3, 9, 14, false), 0);
    assert_eq!(capitals_margin(5, 9, 16, false), -2);
    assert_eq!(capitals_margin(3, 9, 16, false), 2);
    assert_eq!(capitals_margin(3, 9, 16, true), 0, "a pixel higher in Windows 10");
}

/// How far below the middle of `row`'s icon the middle of its capitals is.
fn capitals_below_icon(row: &gtk::ListBoxRow) -> f32 {
    let origin = gtk::graphene::Point::zero();
    let label = descendants::<gtk::Label>(row).remove(0);
    let (_, text_y) = label.layout_offsets();
    let (ink, _) = label.create_pango_layout(Some("H")).pixel_extents();
    let text = label.compute_point(row, &origin).expect("the text").y();
    let image = descendants::<gtk::Image>(row).remove(0);
    let icon = image.compute_point(row, &origin).expect("the icon").y();
    #[expect(clippy::cast_precision_loss, reason = "a row is small")]
    let below = |edge: i32, height: i32| edge as f32 + height as f32 / 2.0;
    text + below(text_y + ink.y(), ink.height()) - icon - below(0, image.height())
}

/// The icon of a classic menu's row is level with its text's capitals, as
/// in Windows, in any font and at a larger text size.
///
/// parity: LOOK-019
#[gtk::test]
fn the_classic_menus_icons_are_level_with_the_capitals() {
    let display = gdk::Display::default().expect("a display");
    for windows_10 in [false, true] {
        for font in ["Noto Sans", "Liberation Sans", "DejaVu Serif", "Inter"] {
            for size in [12, 15, 24] {
                let fonts = gtk::CssProvider::new();
                fonts.load_from_string(&format!(
                    "popover.ox-menu.legacy list > row label {{ font: {size}px \"{font}\"; }}"
                ));
                gtk::style_context_add_provider_for_display(&display, &fonts, u32::MAX);
                let entries = vec![
                    MenuItem::new("Open in Terminal", Icon::Copy, WindowAction::OpenInTerminal).into(),
                    MenuItem::new("Share", Icon::Share, WindowAction::Share).into(),
                ];
                let opened = open(entries, MenuStyle::Classic, windows_10);
                for row in opened.1.rows() {
                    let below = capitals_below_icon(&row);
                    assert!(
                        below.abs() <= 1.0,
                        "{font}, {size}px, Windows 10 {windows_10}: {below} below the icon"
                    );
                }
                close(opened);
                gtk::style_context_remove_provider_for_display(&display, &fonts);
            }
        }
    }
}

/// Every text starts at the same x in the menus the window opens too: a file's, a folder's, the
/// blank space's and a navigation pane row's.
///
/// parity: LOOK-019
#[gtk::test]
fn the_windows_classic_menus_line_up_too() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    for style in [ContextMenu::Win11, ContextMenu::Win10] {
        choose_menu_style(&test, style);
        for item in [Some("Notes 2.txt"), Some("Documents"), None] {
            let at = item.map(|name| position_of(&test, name));
            test.window.right_click(at);
            let menu = test.window.context_menu();
            wait_until("the menu", || menu.is_visible());
            if style == ContextMenu::Win11 {
                menu.click_row("Show more options");
                wait_until("the classic menu", || {
                    menu.is_mapped() && menu.style() == MenuStyle::Classic
                });
            }
            wait_until("the rows", || menu.rows().iter().all(|row| row.width() > 0));
            settle();
            let starts = text_starts(&menu);
            assert_eq!(starts.len(), 1, "{style:?}, {item:?}: {starts:?}");
            menu.popdown();
            settle();
        }
    }
    let menu = test.window.sidebar().right_click_row("Local Disk");
    wait_until("the pane's menu", || {
        menu.is_mapped() && menu.rows().iter().all(|row| row.width() > 0)
    });
    settle();
    let starts = text_starts(&menu);
    assert_eq!(starts.len(), 1, "navigation pane: {starts:?}");
}
