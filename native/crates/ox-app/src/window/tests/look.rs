// SPDX-License-Identifier: AGPL-3.0-only
//! The Windows 11 look as the window draws it: the bars in Explorer's
//! order and heights, the palette of each appearance from the first frame,
//! the frame and its identity, the fields, the command bar, menus,
//! dialogs and the toast, against `v2.0.0:desktop/ui/style.css` and the
//! reference captures (see [`super::geometry`] for where the numbers come
//! from).

use gtk::graphene;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::settings::ContextMenu;

use super::context_menus::{choose_menu_style, position_of};
use super::file_ops_support::open_dialog;
use super::geometry::{bounds, laid_out, laid_out_with_details_pane, Bounds};
use super::icons::{assert_same_colour, css_colour, painted, painted_colour, pixel_rows, TRANSITION_TIME};
use crate::icons::Icon;
use crate::test_support::harness::{
    descendants, wait_for, wait_for_frames, wait_until, Fixture, TestWindow, ThemeGuard,
};
use crate::test_support::window_font;
use crate::window::input::KEYBOARD_IN_CLASS;
use crate::window::BrowserWindow;

/// Switches `test`'s window to `theme` and waits out the colour
/// transitions.
fn show_theme(test: &TestWindow, theme: &str) {
    test.activate("theme", Some(theme));
    wait_for(TRANSITION_TIME);
    wait_for_frames(&test.window, 2);
}

/// Where `widget` is inside `ancestor`, border included, in whole pixels.
fn bounds_in(widget: &impl IsA<gtk::Widget>, ancestor: &impl IsA<gtk::Widget>) -> Bounds {
    let rect = widget
        .compute_bounds(ancestor)
        .unwrap_or_else(graphene::Rect::zero);
    Bounds::from_rect(&rect)
}

/// The surfaces of one appearance: title bar, bars, sidebar and content
/// (C01, C04, C06 and C05 of light.css and dark.css).
struct Surfaces {
    theme: &'static str,
    title: &'static str,
    chrome: &'static str,
    sidebar: &'static str,
    content: &'static str,
}

const SURFACES: [Surfaces; 2] = [
    Surfaces {
        theme: "light",
        title: "#f3f3f3",
        chrome: "#f9f9f9",
        sidebar: "#fafafa",
        content: "#ffffff",
    },
    Surfaces {
        theme: "dark",
        title: "#202020",
        chrome: "#282828",
        sidebar: "#191919",
        content: "#191919",
    },
];

/// Asserts that `window` paints the surfaces of `expected`.
fn assert_surfaces(window: &BrowserWindow, expected: &Surfaces) {
    let theme = expected.theme;
    let title_bar = window.titlebar().expect("the tab strip is the title bar");
    let title_colour = painted_colour(&title_bar, title_bar.width() - 300, 4);
    assert_same_colour(
        title_colour,
        css_colour(expected.title),
        &format!("{theme} title bar"),
    );
    let navigation = &*window.imp().navigation_row;
    let chrome_colour = painted_colour(navigation, 3, 3);
    assert_same_colour(
        chrome_colour,
        css_colour(expected.chrome),
        &format!("{theme} bars"),
    );
    let sidebar = window.sidebar();
    let sidebar_colour = painted_colour(sidebar, sidebar.width() - 3, sidebar.height() - 3);
    assert_same_colour(
        sidebar_colour,
        css_colour(expected.sidebar),
        &format!("{theme} sidebar"),
    );
    let files = window.folder_pane();
    let content_colour = painted_colour(files, files.width() / 2, files.height() - 3);
    assert_same_colour(
        content_colour,
        css_colour(expected.content),
        &format!("{theme} file list"),
    );
}

/// From top to bottom: the 42-pixel tab strip, the 48-pixel navigation
/// row and command bar, as Windows 11's (owner decision 2026-11-06), the
/// sidebar, file list and details pane side by side, and the 30-pixel
/// status bar, all in the app's font stack at 13 pixels.
///
/// parity: LOOK-001
#[gtk::test]
fn the_bars_and_panes_stack_as_in_explorer_in_the_apps_font() {
    let fixture = Fixture::standard();
    let test = laid_out_with_details_pane(&fixture.uri());
    let window = &test.window;
    let title = bounds(&test, &window.titlebar().expect("the tab strip is the title bar"));
    let navigation = bounds(&test, &*window.imp().navigation_row);
    let commands = bounds(&test, window.command_bar());
    let sidebar = bounds(&test, window.sidebar());
    let files = bounds(&test, window.folder_pane());
    let details = bounds(&test, window.details_pane());
    let status = bounds(&test, window.status_bar());
    assert_eq!((title.y, title.height), (0, 42), "the title bar");
    assert_eq!((navigation.y, navigation.height), (42, 48), "the navigation row");
    assert_eq!((commands.y, commands.height), (90, 48), "the command bar");
    for pane in [sidebar, files, details] {
        assert_eq!((pane.y, pane.y + pane.height), (138, status.y), "{pane:?}");
    }
    assert_eq!((sidebar.x, sidebar.width), (0, 210), "the sidebar");
    assert!(sidebar.right() < files.x, "the resizer sits between");
    assert_eq!(files.right(), details.x, "the details pane follows the files");
    assert_eq!(details.right(), window.width(), "and ends at the edge");
    assert_eq!((status.height, status.y + status.height), (30, window.height()));
    let font = window
        .pango_context()
        .font_description()
        .expect("the window names a font");
    assert_eq!(
        font.to_string(),
        "Segoe UI Variable,Segoe UI,Noto Sans,Arial,sans-serif 13px"
    );
}

/// Each appearance paints the title bar, the bars, the sidebar and the
/// file list in its own tokens, and a later switch repaints them all.
///
/// parity: LOOK-002, LOOK-003
#[gtk::test]
fn each_appearance_paints_the_surfaces_in_its_tokens() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = laid_out(&fixture.uri());
    for expected in &SURFACES {
        show_theme(&test, expected.theme);
        assert_surfaces(&test.window, expected);
    }
    let light = include_str!("../../../resources/light.css");
    let dark = include_str!("../../../resources/dark.css");
    assert!(
        light.contains("@define-color ox_accent #0067c0;"),
        "the light accent"
    );
    assert!(
        dark.contains("@define-color ox_accent #74beff;"),
        "the dark accent"
    );
}

/// A new window draws its first frame complete and in the chosen
/// appearance: the whole Explorer layout, never a white page or a
/// placeholder waiting for the interface.
///
/// parity: LOOK-007, LOOK-008
#[gtk::test]
fn a_new_window_draws_its_first_frame_complete_in_the_chosen_appearance() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let first = laid_out(&fixture.uri());
    show_theme(&first, "dark");
    // With the details pane, closed in a new window as in Windows 11,
    // switched on, so it is part of the layout.
    first.open_details_pane();
    wait_until("the open pane to be saved", || {
        first.context.settings_data().preferences.show_details_pane
    });
    let test = first.open_beside(&fixture.uri());
    wait_for_frames(&test.window, 1);
    let window = &test.window;
    let parts: [&gtk::Widget; 6] = [
        window.imp().navigation_row.upcast_ref(),
        window.command_bar().upcast_ref(),
        window.sidebar().upcast_ref(),
        window.folder_pane().upcast_ref(),
        window.details_pane().upcast_ref(),
        window.status_bar().upcast_ref(),
    ];
    for part in parts {
        let name = part.type_().name();
        assert!(part.is_mapped() && part.height() > 0, "{name} is drawn");
    }
    let spinners = descendants::<gtk::Spinner>(window);
    assert!(
        !spinners.iter().any(WidgetExt::is_mapped),
        "no spinner stands in for the layout"
    );
    assert_surfaces(window, &SURFACES[1]);
}

/// The window keeps its client-side frame, with the tab strip as its
/// title bar and no menu bar, also in a second window.
///
/// parity: LOOK-010
#[gtk::test]
fn the_tab_strip_is_the_title_bar_of_a_decorated_window_without_a_menu_bar() {
    let fixture = Fixture::standard();
    let first = laid_out(&fixture.uri());
    let second = first.open_beside(&fixture.uri_of("Documents"));
    for test in [&first, &second] {
        let window = &test.window;
        assert!(window.is_decorated(), "decorations stay on");
        let is_client_side = window.has_css_class("csd") || window.has_css_class("solid-csd");
        assert!(is_client_side, "{:?}", window.css_classes());
        let title_bar = window.titlebar().expect("a title bar");
        assert!(
            title_bar.is::<gtk::WindowHandle>(),
            "dragging it moves the window"
        );
        assert!(window.tab_strip().is_ancestor(&title_bar), "the tabs are in it");
        assert!(!window.shows_menubar(), "no fallback menu bar");
    }
}

/// New windows open at 1320 by 810 and never shrink below 670 by 470
/// (`set_default_size` and `set_size_request` in winspace.py).
///
/// parity: LOOK-011
#[gtk::test]
fn new_windows_open_at_1320_by_810_and_keep_at_least_670_by_470() {
    let fixture = Fixture::standard();
    let test = laid_out(&fixture.uri());
    assert_eq!(test.window.default_size(), (1320, 810));
    assert_eq!(test.window.size_request(), (670, 470));
    let (minimum_width, ..) = test.window.measure(gtk::Orientation::Horizontal, -1);
    let (minimum_height, ..) = test.window.measure(gtk::Orientation::Vertical, -1);
    assert!(minimum_width >= 670 && minimum_height >= 470);
}

/// The navigation row's search box shows its magnifier at the right, and
/// a focused field gets the 2-pixel accent line along its bottom.
///
/// parity: LOOK-012
#[gtk::test]
fn the_search_icon_sits_at_the_right_and_focus_draws_the_accent_line() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = laid_out(&fixture.uri());
    show_theme(&test, "light");
    let search = test.window.search_box();
    let place = bounds(&test, search);
    let icon = descendants::<gtk::Image>(search)
        .into_iter()
        .find(|image| image.has_css_class("search-icon"))
        .expect("the search box shows a magnifier");
    let icon_place = bounds(&test, &icon);
    assert_eq!(
        icon_place.right(),
        place.right() - 12,
        "11 pixels inside the border"
    );
    search.entry().grab_focus();
    wait_for(TRANSITION_TIME);
    wait_for_frames(&test.window, 2);
    let accent = css_colour("#0067c0");
    for y in [place.height - 1, place.height - 2] {
        let colour = painted_colour(search, place.width / 2, y);
        assert_same_colour(colour, accent, "the focus line");
    }
}

/// The command bar is 48 pixels with its bottom line; Appearance,
/// Settings and Details sit at its right end, the file commands scroll
/// sideways instead of clipping, and the switched-on Details toggle shows
/// the selected colour.
///
/// parity: LOOK-013
#[gtk::test]
fn the_command_bar_keeps_its_right_group_and_shows_details_as_selected() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = laid_out_with_details_pane(&fixture.uri());
    show_theme(&test, "light");
    let bar = test.window.command_bar();
    let place = bounds(&test, bar);
    assert_eq!(place.height, 48);
    let details = descendants::<gtk::ToggleButton>(bar)
        .into_iter()
        .find(|button| button.has_css_class("details-toggle"))
        .expect("the Details toggle");
    assert_eq!(
        bounds(&test, &details).right(),
        place.right() - 15,
        "at the right end"
    );
    // The commands never scroll out of sight: those that do not fit move
    // into "…" (command_bar/overflow.rs).
    let group = descendants::<gtk::Box>(bar)
        .into_iter()
        .find(|group| group.has_css_class("command-group"))
        .expect("the commands");
    assert!(
        group.ancestor(gtk::ScrolledWindow::static_type()).is_none(),
        "the commands are not in a scroller"
    );
    assert!(details.is_active(), "the details pane is open");
    // As Windows 11 draws it with the pane open (reference ref-18, dark,
    // measured: no fill, the bar's own color behind the button, and the
    // pane glyph in the accent blue), not filled with the selection color.
    show_theme(&test, "dark");
    // GTK crops a drawn widget to what it paints: with no fill, the
    // button paints only its glyph and label, less tall than itself.
    let drawn = painted(&details);
    assert!(
        drawn.height() < details.height(),
        "no fill behind the open pane's button: {}x{} of {}x{}",
        drawn.width(),
        drawn.height(),
        details.width(),
        details.height()
    );
    // Two-tone, as Windows draws it: the
    // outline in the text color, the divider and the filled pane in the
    // accent, which shows only while the pane is open.
    let images = descendants::<gtk::Image>(&details);
    let glyph = images
        .iter()
        .find(|image| image.icon_name().as_deref() == Some(Icon::PanelRight.name()))
        .expect("the Details glyph");
    let pane = images
        .iter()
        .find(|image| image.icon_name().as_deref() == Some(Icon::PanelRightFilled.name()))
        .expect("the open pane's accent part");
    assert!(!glyph.has_css_class("glyph-accent"));
    assert!(pane.has_css_class("glyph-accent"));
    assert!(pane.is_drawable(), "the pane is shown while open");
    assert_same_colour(
        super::icons::painted_ink(pane),
        css_colour("#4cc2ff"),
        "the pane in the accent",
    );
    let outline = super::icons::painted_ink(glyph);
    assert!(
        (outline.red() - outline.blue()).abs() < 0.05,
        "the outline in the text color, not the accent: {outline}"
    );
    test.activate("details-pane", None);
    wait_until("the pane to close", || !details.is_active());
    assert!(!pane.is_drawable(), "one color while closed");
}

/// The classic menu is a Win32 menu as wide as its longest row, with no
/// least width, Windows 10's 22-pixel rows at 100% text under the Windows
/// 10 choice; the compact menu is at least 276 pixels, with the 50-pixel
/// labeled strip.
///
/// parity: LOOK-019
#[gtk::test]
fn classic_and_compact_menus_have_the_current_apps_widths_and_rows() {
    let fixture = Fixture::standard();
    let test = laid_out(&fixture.uri());
    // The classic menu, which this test reads; Windows 11's compact
    // menu is the default.
    choose_menu_style(&test, ContextMenu::Win10);
    test.window.right_click(Some(position_of(&test, "Notes 2.txt")));
    let menu = test.window.context_menu();
    wait_for_frames(&test.window, 2);
    assert!(
        menu.has_css_class("legacy"),
        "the classic menu has the Win32 look"
    );
    let contents = menu.child().expect("the menu has contents");
    let (_, natural, _, _) = contents.measure(gtk::Orientation::Horizontal, -1);
    assert_eq!(
        contents.width(),
        natural,
        "the classic width is its longest row's"
    );
    let row = menu.rows().into_iter().next().expect("a row");
    assert_eq!(row.height(), 22, "Windows 10's row");
    menu.popdown();

    choose_menu_style(&test, ContextMenu::Win11);
    test.window.right_click(Some(position_of(&test, "Notes 2.txt")));
    let menu = test.window.context_menu();
    wait_for_frames(&test.window, 2);
    assert!(menu.has_css_class("compact"));
    let contents = menu.child().expect("the menu has contents");
    // 276 is the least width: the strip's five buttons are as wide as its
    // widest label, Rename, and with the wider DejaVu Sans of the
    // distribution jobs at GTK 4.24 they need 299 pixels, which the menu
    // widens to rather than cut a label.
    let (_, natural, _, _) = contents.measure(gtk::Orientation::Horizontal, -1);
    assert_eq!(
        contents.width() + 2,
        natural.max(274) + 2,
        "the compact width, inside its border"
    );
    let buttons = descendants::<gtk::Button>(&menu);
    let cut = buttons
        .iter()
        .find(|button| button.tooltip_text().as_deref() == Some("Cut"))
        .expect("the strip has Cut");
    // Windows 11's labeled strip: a 44-high button, its icon over its
    // label, inside 3 pixels of padding above and below.
    assert_eq!(bounds_in(cut, cut).height, 50, "the strip");
    menu.popdown();
}

/// The pixels `menu` paints along row `y`, as un-premultiplied colours
/// with their coverage, from the left.
fn painted_line(painted_rows: &[Vec<super::icons::Pixel>], y: i32) -> Vec<(gtk::gdk::RGBA, u8)> {
    let row = &painted_rows[usize::try_from(y).expect("a point inside the menu")];
    row.iter()
        .map(|pixel| {
            let [red, green, blue] = if pixel[3] == 0 {
                [0.0; 3]
            } else {
                super::icons::unpremultiplied_rgb(*pixel)
            };
            (gtk::gdk::RGBA::new(red, green, blue, 1.0), pixel[3])
        })
        .collect()
}

/// The Windows 10 choice draws Windows 10 File Explorer's context menu
/// (ui-spec.md §4.9): square corners in a 1-pixel #a0a0a0 border with
/// Windows' drop shadow to the right and below only, 22-pixel rows 4
/// pixels below the border and 2 in from its sides, the text 36 pixels in
/// from the menu's edge, #919191 separators 3 pixels below a row and 10
/// pixels in from the left edge; its submenus take the look too. Under
/// Windows 11, "Show more options" keeps Windows 11's classic menu, with
/// its 24-pixel rows and no shadow.
///
/// parity: LOOK-019, CMD-008
#[gtk::test]
fn the_windows_10_choice_draws_windows_10s_menu_and_show_more_options_keeps_windows_11s() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = laid_out(&fixture.uri());
    show_theme(&test, "light");
    choose_menu_style(&test, ContextMenu::Win10);
    test.window.right_click(Some(position_of(&test, "Notes 2.txt")));
    let menu = test.window.context_menu();
    wait_until("the menu to be drawn", || menu.is_mapped() && menu.width() > 0);
    wait_for_frames(&test.window, 2);
    assert!(
        menu.has_css_class("legacy") && menu.has_css_class("win10"),
        "Windows 10's look"
    );
    let rows = menu.rows();
    let first = rows.first().expect("a row");
    assert!(
        rows.iter().all(|row| row.height() == 22),
        "Windows 10's 22-pixel rows"
    );
    let place = bounds_in(first, &menu);
    let pixels = pixel_rows(&painted(&menu));
    let border = css_colour("#a0a0a0");
    let line = painted_line(&pixels, place.y + place.height / 2);
    let is_border = |(colour, coverage): &(gtk::gdk::RGBA, u8)| {
        *coverage == u8::MAX && super::icons::is_same_colour(*colour, border)
    };
    let left_edge = line.iter().position(is_border).expect("the left border");
    let right_edge = line.iter().rposition(is_border).expect("the right border");
    let left_edge = i32::try_from(left_edge).expect("a small menu");
    let right_edge = i32::try_from(right_edge).expect("a small menu");
    assert_eq!(
        place.x - left_edge,
        3,
        "the row 2 pixels inside the 1-pixel border"
    );
    assert_eq!(
        right_edge - (place.x + place.width),
        2,
        "and 2 pixels short of the right border"
    );
    // Windows' drop shadow: to the right of the menu, none to the left.
    let (_, shadow) = line[usize::try_from(right_edge + 1).expect("inside")];
    assert!(shadow > 0, "a shadow beside the right border");
    if left_edge > 0 {
        let (_, outside) = line[usize::try_from(left_edge - 1).expect("inside")];
        assert_eq!(outside, 0, "no shadow beside the left border");
    }
    let column: Vec<(gtk::gdk::RGBA, u8)> = pixels
        .iter()
        .map(|row| {
            let pixel = row[usize::try_from(place.x + 4).expect("inside")];
            let [red, green, blue] = if pixel[3] == 0 {
                [0.0; 3]
            } else {
                super::icons::unpremultiplied_rgb(pixel)
            };
            (gtk::gdk::RGBA::new(red, green, blue, 1.0), pixel[3])
        })
        .collect();
    let top_edge = column.iter().position(is_border).expect("the top border");
    let top_edge = i32::try_from(top_edge).expect("a small menu");
    assert_eq!(
        place.y - top_edge,
        5,
        "the first row 4 pixels inside the 1-pixel border"
    );
    // The text 36 pixels in from the menu's edge, past the icon column.
    let text = descendants::<gtk::Label>(first)
        .into_iter()
        .next()
        .expect("a label");
    let text_x = bounds_in(&text, &menu).x;
    assert_eq!(text_x - left_edge, 36, "the text 36 pixels in");
    // Every row's text lines up there, a row with an icon (Share) too.
    for label in ["Share", "Cut", "Properties"] {
        let row = menu.row(label);
        let text = descendants::<gtk::Label>(&row)
            .into_iter()
            .next()
            .expect("a label");
        assert_eq!(bounds_in(&text, &menu).x, text_x, "{label}'s text lines up");
    }
    // A separator 3 pixels below the row above it, from 10 pixels in.
    let separator = descendants::<gtk::Separator>(&menu)
        .into_iter()
        .find(WidgetExt::is_drawable)
        .expect("a separator");
    let separator_place = bounds_in(&separator, &menu);
    assert_eq!(separator_place.height, 1, "a 1-pixel separator");
    assert_eq!(separator_place.x - left_edge, 10, "the separator 10 pixels in");
    let above = rows
        .iter()
        .map(|row| bounds_in(row, &menu))
        .filter(|row| row.y + row.height <= separator_place.y)
        .map(|row| row.y + row.height)
        .max()
        .expect("a row above the separator");
    assert_eq!(separator_place.y - above, 3, "3 pixels below the row above");
    let separator_colour = painted_colour(&menu, separator_place.x + 4, separator_place.y);
    assert_same_colour(separator_colour, css_colour("#919191"), "Windows 10's separator");
    let send_to = menu.open_submenu_of("Send to");
    assert!(
        send_to.has_css_class("win10"),
        "a submenu has Windows 10's look too"
    );
    send_to.popdown();
    menu.popdown();

    // Windows 11's own classic menu, behind "Show more options".
    choose_menu_style(&test, ContextMenu::Win11);
    test.window.right_click(Some(position_of(&test, "Notes 2.txt")));
    let menu = test.window.context_menu();
    menu.row("Show more options").emit_activate();
    wait_until("the classic menu", || {
        menu.is_visible() && menu.style() == crate::window::menu_popover::MenuStyle::Classic
    });
    wait_until("the menu to be drawn", || menu.is_mapped() && menu.width() > 0);
    wait_for_frames(&test.window, 2);
    assert!(menu.has_css_class("legacy"), "Windows 11's Win32 menu");
    assert!(!menu.has_css_class("win10"), "not Windows 10's look");
    let row = menu.rows().into_iter().next().expect("a row");
    assert_eq!(row.height(), 24, "Windows 11's 24-pixel classic row");
    menu.popdown();
}

/// Menus and the SMB sign-in dialog switch with the appearance: the
/// context menu paints the flyout colour, and the sign-in dialog its
/// caption bar and body, in the tokens of each appearance.
///
/// parity: LOOK-003
#[gtk::test]
fn menus_and_the_sign_in_dialog_paint_each_appearance() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = laid_out(&fixture.uri());
    // The classic menu, which this test reads; Windows 11's compact
    // menu is the default.
    choose_menu_style(&test, ContextMenu::Win10);
    let cases = [
        // Windows 10's menu, light and dark.
        ("light", "#eeeeee", "#f9f9f9", "#ffffff"),
        ("dark", "#2b2b2b", "#282828", "#191919"),
    ];
    for (theme, flyout, caption, body) in cases {
        show_theme(&test, theme);
        test.window.right_click(Some(position_of(&test, "Notes 2.txt")));
        let menu = test.window.context_menu();
        wait_until("the menu to be drawn", || menu.is_mapped() && menu.width() > 0);
        // Once it has faded in.
        wait_for(crate::window::MENU_OPENING_MOTION);
        wait_for_frames(&test.window, 2);
        let contents = menu.child().expect("the menu has contents");
        let place = bounds_in(&contents, &menu);
        // Inside the menu's 2 pixels of padding, left of its rows.
        let menu_colour = painted_colour(&menu, place.x - 2, place.y + place.height / 2);
        assert_same_colour(menu_colour, css_colour(flyout), &format!("{theme} menu"));
        menu.popdown();

        let prompts = test.window.network().prompts().clone();
        let operation = prompts.create("smb://studio-nas/projects").expect("an SMB share");
        let flags = gtk::gio::AskPasswordFlags::NEED_USERNAME | gtk::gio::AskPasswordFlags::NEED_PASSWORD;
        operation.emit_by_name::<()>("ask-password", &[&"", &"sam", &"WORKGROUP", &flags]);
        let sign_in = test.window.network().sign_in().clone();
        wait_until("the sign-in dialog", || sign_in.shown_dialog().is_some());
        let dialog = sign_in.shown_dialog().expect("the sign-in dialog");
        wait_until("the sign-in dialog to be drawn", || {
            dialog.is_mapped() && dialog.width() > 0
        });
        wait_for_frames(&dialog, 3);
        let caption_colour = painted_colour(&dialog, 10, 20);
        assert_same_colour(caption_colour, css_colour(caption), &format!("{theme} caption"));
        // The body's top padding, below the caption bar's 43 pixels and line.
        let body_colour = painted_colour(&dialog, 10, 56);
        assert_same_colour(body_colour, css_colour(body), &format!("{theme} sign-in body"));
        prompts.finish(&operation, ox_core::network::MountOutcome::Failed);
        wait_until("the sign-in dialog to close", || sign_in.shown_dialog().is_none());
    }
}

/// A question is 510 pixels wide with the accent button that Enter
/// presses, and paints the content colour of each appearance.
///
/// parity: LOOK-020
#[gtk::test]
fn a_dialog_is_510_pixels_with_an_accent_button_in_each_appearance() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = laid_out(&fixture.uri());
    for (theme, content) in [("light", "#ffffff"), ("dark", "#191919")] {
        show_theme(&test, theme);
        // Rename items… asks in a dialog; New folder asks nothing.
        super::file_ops_support::select_names(&test, &["Notes 2.txt", "Notes 10.txt"]);
        test.activate("rename-items", None);
        let dialog = open_dialog(&test);
        wait_for_frames(&dialog, 3);
        assert_eq!(painted(&dialog).width(), 510, "the dialog's width");
        assert_same_colour(painted_colour(&dialog, 255, 12), css_colour(content), theme);
        let buttons = descendants::<gtk::Button>(&dialog);
        let save = buttons
            .iter()
            .find(|button| button.has_css_class("accent"))
            .expect("the dialog has its accent button");
        let save_place = bounds_in(save, &dialog);
        assert!(
            save_place.height >= 32 && save_place.width >= 92,
            "{save_place:?}"
        );
        dialog.close();
    }
}

/// The toast sits 78 pixels above the window's bottom, centred, at most
/// 650 pixels wide, in inverted colours, and is announced as a status.
///
/// parity: LOOK-021
#[gtk::test]
fn the_toast_is_an_inverted_status_78_pixels_above_the_bottom() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = laid_out(&fixture.uri());
    // The toast's background is the text colour of each appearance.
    for (theme, inverted) in [("light", "#1b1b1b"), ("dark", "#f1f1f1")] {
        show_theme(&test, theme);
        let message = "Path copied. Sharing permissions are unchanged. ".repeat(6);
        test.window.show_message(&message);
        wait_for_frames(&test.window, 2);
        let label = descendants::<gtk::Label>(&*test.window.imp().toast)
            .into_iter()
            .next()
            .expect("the toast shows its message");
        assert_eq!(label.accessible_role(), gtk::AccessibleRole::Status);
        // The rounded surface holds the message and the Undo button.
        let surface = label.parent().expect("the toast's surface");
        let place = bounds(&test, &surface);
        assert_eq!(test.window.height() - place.y - place.height, 78);
        // The 80-character limit is 650 pixels in the window's own fonts.
        if window_font(&surface).is_ok() {
            assert!(place.width <= 650, "{place:?}");
        }
        let centre = place.x + place.width / 2;
        assert!((centre - test.window.width() / 2).abs() <= 1, "{place:?}");
        let background = painted_colour(&surface, 4, place.height / 2);
        assert_same_colour(background, css_colour(inverted), &format!("{theme} toast"));
    }
}

/// The row of the file list that shows the item at `position` in
/// `test`'s window.
fn row_at(test: &TestWindow, position: u32) -> gtk::Widget {
    let content = test
        .window
        .folder_pane()
        .owners()
        .widget_at(position)
        .expect("the row is shown");
    std::iter::successors(Some(content), WidgetExt::parent)
        .find(|widget| widget.css_name() == "row")
        .expect("the item is in a row")
}

/// How opaque `widget` paints the pixel at (`x`, `y`), 0 to 255.
fn painted_alpha(widget: &impl IsA<gtk::Widget>, x: i32, y: i32) -> u8 {
    let rows = pixel_rows(&painted(widget));
    let row = usize::try_from(y).expect("a point inside the widget");
    let column = usize::try_from(x).expect("a point inside the widget");
    rows[row][column][3]
}

/// Puts the keyboard in the address bar, out of the file list.
fn focus_out_of_the_list(test: &TestWindow) {
    test.activate("location", None);
    wait_until("the keyboard to leave the list", || {
        !test.window.folder_pane().view_has_focus()
    });
}

/// Gives `row` the keyboard as a click or Ctrl+click does, without
/// keyboard navigation's ring, or with it while `ring`.
fn focus_row(test: &TestWindow, row: &gtk::Widget, ring: bool) {
    row.grab_focus();
    test.window.set_focus_visible(ring);
    wait_until("the row to have the keyboard", || row.has_focus());
    wait_for(TRANSITION_TIME);
    wait_for_frames(&test.window, 2);
}

/// Shows `row` under the pointer, or not.
fn hover(test: &TestWindow, row: &gtk::Widget, hovered: bool) {
    if hovered {
        row.set_state_flags(gtk::StateFlags::PRELIGHT, false);
    } else {
        row.unset_state_flags(gtk::StateFlags::PRELIGHT);
    }
    wait_for(TRANSITION_TIME);
    wait_for_frames(&test.window, 2);
}

/// Asserts that `row` paints `expected` at each x, half way down.
fn assert_row_paints(row: &gtk::Widget, expected: &[(i32, &str)], what: &str) {
    let middle = row.height() / 2;
    for (x, colour) in expected {
        assert_same_colour(
            painted_colour(row, *x, middle),
            css_colour(colour),
            &format!("{what} at {x}"),
        );
    }
}

/// The file list's items take Windows 11 File Explorer's colours in each
/// state (ui-spec.md §3.1 C17, C19, C29, C30; §4.13): a light blue fill
/// in light and a neutral grey one in dark for the selection, with no
/// edge while the list does not have the keyboard; a 1 pixel outline,
/// dark in light and white in dark, around the item that has it after a
/// click, selected or not, and hovered too; a fainter fill without an
/// outline under the pointer alone; the drop outline, not the focus
/// outline, on a folder a drag would drop into; and keyboard navigation's
/// two-tone ring, 2 pixels dark outside 1 pixel light.
///
/// parity: ACC-009
#[gtk::test]
fn items_take_windows_11s_fill_outline_and_ring_in_each_state() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    let test = laid_out(&fixture.uri());
    // alpha(black, .89) over #cce8ff in light, white in dark; the ring's
    // inner alpha(white, .7) over #cce8ff in light, alpha(black, .7) over
    // #3d3d3d in dark.
    for (theme, fill, hovered, outline, outline_alone, outline_alpha, inner, accent) in [
        (
            "light", "#cce8ff", "#e5f3ff", "#1a1b1c", "#000000", 227, "#f0f8ff", "#0067c0",
        ),
        (
            "dark", "#3d3d3d", "#2d2d2d", "#ffffff", "#ffffff", 255, "#121212", "#74beff",
        ),
    ] {
        show_theme(&test, theme);
        test.window.folder_model().select_only(1);
        let selected = row_at(&test, 1);
        let pointed = row_at(&test, 3);

        focus_out_of_the_list(&test);
        wait_for_frames(&test.window, 2);
        assert_row_paints(
            &selected,
            &[(0, fill), (2, fill), (6, fill)],
            &format!("{theme} selection in a list without the keyboard, without an edge"),
        );

        focus_row(&test, &selected, false);
        assert_row_paints(
            &selected,
            &[(0, outline), (1, fill), (6, fill)],
            &format!("{theme} selection with the keyboard: fill and outline"),
        );

        hover(&test, &selected, true);
        assert_row_paints(
            &selected,
            &[(0, outline), (1, fill), (6, fill)],
            &format!("{theme} hovered selection with the keyboard: fill and outline"),
        );
        hover(&test, &selected, false);

        // A drag over the item that has the keyboard: the drop outline wins.
        selected.add_css_class("file-drop-active");
        wait_for_frames(&test.window, 2);
        assert_row_paints(
            &selected,
            &[(0, accent), (1, accent)],
            &format!("{theme} focused drop target: the 2 pixel drop outline"),
        );
        selected.remove_css_class("file-drop-active");
        wait_for_frames(&test.window, 2);

        // Ctrl+click on the selected item: it keeps the keyboard, unselected.
        test.window.folder_model().select_none();
        focus_row(&test, &selected, false);
        let middle = selected.height() / 2;
        assert_row_paints(
            &selected,
            &[(0, outline_alone)],
            &format!("{theme} unselected item with the keyboard: outline"),
        );
        assert!(
            painted_alpha(&selected, 0, middle) >= outline_alpha - 2,
            "{theme} outline is opaque enough"
        );
        assert_eq!(
            painted_alpha(&selected, 6, middle),
            0,
            "{theme} unselected item with the keyboard: no fill"
        );

        hover(&test, &pointed, true);
        assert_row_paints(
            &pointed,
            &[(0, hovered), (1, hovered), (6, hovered)],
            &format!("{theme} item under the pointer: fainter fill, no outline"),
        );
        hover(&test, &pointed, false);

        test.window.folder_model().select_only(1);
        focus_row(&test, &selected, true);
        assert_row_paints(
            &selected,
            &[(0, outline), (1, outline), (2, inner), (6, fill)],
            &format!("{theme} keyboard navigation's two-tone ring"),
        );
        test.window.set_focus_visible(false);
    }
}

/// After Up opens the parent, the folder left is selected (NAV-011). As in
/// Windows 11 File Explorer, its row always draws the selection's fill,
/// and draws the 1 pixel outline only while the list has the keyboard: not
/// once the keyboard moves to the navigation pane or the address bar,
/// whatever state GTK leaves on the row it last focused.
///
/// parity: ACC-009, NAV-011
#[gtk::test]
fn a_selected_row_keeps_its_fill_and_outlines_only_while_the_list_has_the_keyboard() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Documents/Letters")).expect("fixture subfolder");
    let test = laid_out(&fixture.uri_of("Documents/Letters"));
    for (theme, fill, outline) in [("light", "#cce8ff", "#1a1b1c"), ("dark", "#3d3d3d", "#ffffff")] {
        show_theme(&test, theme);
        test.window
            .navigate(&fixture.uri_of("Documents/Letters"))
            .expect("valid folder");
        test.wait_for_listing("Letters");
        test.activate("up", None);
        test.wait_for_listing("Documents");
        assert_eq!(
            test.selected_names(),
            ["Letters"],
            "{theme}: the folder left is selected"
        );
        let position = test.position_of("Letters");
        let row = row_at(&test, position);
        focus_row(&test, &row, false);
        assert!(
            row.has_css_class(KEYBOARD_IN_CLASS),
            "{theme}: the focused row has the keyboard"
        );
        assert_row_paints(
            &row,
            &[(0, outline), (1, fill), (6, fill)],
            &format!("{theme} selected row in the list with the keyboard"),
        );

        let sidebar_row = descendants::<gtk::ListBoxRow>(test.window.sidebar().list())
            .into_iter()
            .find(|row| row.is_visible() && row.is_focusable())
            .expect("a navigation pane row");
        sidebar_row.grab_focus();
        wait_until("the keyboard to move to the navigation pane", || {
            sidebar_row.has_focus()
        });
        wait_for_frames(&test.window, 2);
        assert!(
            !row_at(&test, position).has_css_class(KEYBOARD_IN_CLASS),
            "{theme}: the list lost the keyboard"
        );
        assert_row_paints(
            &row_at(&test, position),
            &[(0, fill), (1, fill), (6, fill)],
            &format!("{theme} selected row while the navigation pane has the keyboard: fill, no outline"),
        );

        focus_out_of_the_list(&test);
        wait_for_frames(&test.window, 2);
        assert!(
            !row_at(&test, position).has_css_class(KEYBOARD_IN_CLASS),
            "{theme}: the address bar has the keyboard"
        );
        assert_row_paints(
            &row_at(&test, position),
            &[(0, fill), (1, fill), (6, fill)],
            &format!("{theme} selected row while the address bar has the keyboard: fill, no outline"),
        );
    }
}
