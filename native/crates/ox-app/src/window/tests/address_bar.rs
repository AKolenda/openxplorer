// SPDX-License-Identifier: AGPL-3.0-only
//! The address bar: breadcrumbs, editing, and a width that never follows
//! the path.

use std::fs;
use std::path::PathBuf;

use gtk::glib::translate::IntoGlib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use ox_core::settings::{PreferencesUpdate, Settings};

use crate::locations::location_context;
use crate::test_support::harness::{descendants, wait_for, wait_for_frames, wait_until, Fixture, TestWindow};
use crate::test_support::pointer::{screen_point, Button, Pointer};
use crate::volumes::{MountControls, VolumeKind, VolumeRow, VolumeState};
use crate::window::address_bar::AddressMode;
use crate::window::menu_popover::MenuPopover;

use super::address_input::press_key;
use super::narrow_windows::resize;

/// The window's minimum width.
fn minimum_width(test: &TestWindow) -> i32 {
    let (minimum, _, _, _) = test.window.measure(gtk::Orientation::Horizontal, -1);
    minimum
}

/// A folder fourteen long names deep inside `fixture`.
fn deep_folder(fixture: &Fixture) -> PathBuf {
    let mut path = fixture.root().to_path_buf();
    for level in 0..14 {
        path.push(format!("A long folder name at level {level}"));
    }
    fs::create_dir_all(&path).expect("deep fixture folders");
    path
}

/// parity: NAV-017
#[gtk::test]
fn crumbs_name_their_folder_and_show_its_full_address() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri_of("Documents"));
    let crumbs = test.window.address_bar().crumb_buttons();
    let last = crumbs.last().expect("a crumb per ancestor");
    assert_eq!(last.label().as_deref(), Some("Documents"));
    let address = fixture.path("Documents").display().to_string();
    assert_eq!(last.tooltip_text().as_deref(), Some(address.as_str()));
    assert!(crumbs.len() > 2, "every ancestor has a crumb");
    for crumb in &crumbs {
        assert!(gtk::test_accessible_has_property(
            crumb,
            gtk::AccessibleProperty::Label
        ));
        assert_eq!(crumb.action_name().as_deref(), Some("win.go-to"));
    }
    assert!(
        gtk::test_accessible_has_property(last, gtk::AccessibleProperty::Description),
        "the last crumb is announced as the current location"
    );
}

#[gtk::test]
fn a_deep_path_and_many_tabs_do_not_widen_the_window() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let narrowest = minimum_width(&test);
    let deep = deep_folder(&fixture);
    test.window
        .navigate(deep.to_str().expect("fixture paths are UTF-8"))
        .expect("valid folder");
    test.wait_for_listing("the deep folder");
    assert!(
        minimum_width(&test) <= narrowest + 1,
        "a deep path scrolls instead"
    );
    for _ in 0..16 {
        test.window.add_tab(&fixture.uri()).expect("valid folder");
    }
    test.wait_for_listing("the last tab");
    assert!(minimum_width(&test) <= narrowest + 1, "many tabs scroll instead");
}

/// The address bar's menu, once it shows.
fn open_menu(test: &TestWindow) -> MenuPopover {
    let address = test.window.address_bar();
    let menu = || {
        descendants::<MenuPopover>(address)
            .into_iter()
            .find(WidgetExt::is_visible)
    };
    wait_until("the menu", || menu().is_some());
    menu().expect("the menu")
}

/// As in Windows 11 File Explorer: the crumbs that do not fit collapse,
/// from the first on, into a « button in place of the first chevron,
/// recomputed as the window's width changes, and the current folder's
/// crumb always shows in full. The « lists them, the nearest last, then
/// the top-level places.
///
/// parity: NAV-017, NAV-023
#[gtk::test]
fn a_long_path_collapses_its_first_crumbs_into_a_button_as_the_width_allows() {
    let fixture = Fixture::standard();
    let deep = deep_folder(&fixture);
    let test = TestWindow::open(&ox_core::location::file_uri(&deep));
    let address = test.window.address_bar();
    let (chevron, overflow) = address.strip_buttons();
    resize(&test, 1320);
    wait_until("the first crumbs to collapse", || {
        !address.hidden_crumbs().is_empty() && overflow.is_child_visible() && !chevron.is_child_visible()
    });
    let crumbs = address.crumb_buttons();
    let hidden = address.hidden_crumbs();
    assert_eq!(hidden, crumbs[..hidden.len()], "the leading crumbs");
    let last = crumbs.last().expect("the current folder's crumb");
    assert!(last.is_child_visible());
    let bounds = last.compute_bounds(address).expect("a shown crumb");
    let overflow_end = overflow.compute_bounds(address).expect("a shown «");
    assert!(
        bounds.x() >= overflow_end.x() + overflow_end.width(),
        "after the «"
    );
    let end = f64::from(bounds.x() + bounds.width());
    assert!(end <= f64::from(address.width()), "in full");
    // The suggestion list's flyout scrolls; the crumbs never do.
    assert!(
        descendants::<gtk::ScrolledWindow>(address)
            .iter()
            .all(|scroller| scroller.ancestor(gtk::Popover::static_type()).is_some()),
        "nothing scrolls"
    );

    resize(&test, 800);
    wait_until("more crumbs to collapse", || {
        address.hidden_crumbs().len() > hidden.len()
    });
    resize(&test, 1320);
    wait_until("them to come back", || address.hidden_crumbs() == hidden);

    overflow.emit_clicked();
    let menu = open_menu(&test);
    let mut expected: Vec<String> = hidden
        .iter()
        .map(|crumb| crumb.label().expect("a named crumb").to_string())
        .collect();
    let nearest = expected.last().expect("a hidden crumb").clone();
    expected.extend(["-", "Home", "This PC", "Network", "Recycle Bin"].map(String::from));
    assert_eq!(menu.row_labels(), expected);
    let nearest_uri = hidden
        .last()
        .and_then(ActionableExt::action_target_value)
        .and_then(|target| target.get::<String>());
    menu.row(&nearest).activate();
    wait_until("the nearest hidden folder", || {
        test.window.current_uri() == nearest_uri
    });
}

/// The « takes the keyboard as a crumb does: Shift+Tab and Left reach
/// it from the first crumb shown, and Down opens its menu, so the
/// collapsed crumbs stay a few keys away. Hidden, the chevron is no stop.
///
/// parity: NAV-018, NAV-023
#[gtk::test]
fn the_keyboard_reaches_the_collapsed_crumbs_through_the_overflow_button() {
    let fixture = Fixture::standard();
    let deep = deep_folder(&fixture);
    let test = TestWindow::open(&ox_core::location::file_uri(&deep));
    let address = test.window.address_bar();
    let (chevron, overflow) = address.strip_buttons();
    resize(&test, 1320);
    wait_until("the first crumbs to collapse", || {
        overflow.is_child_visible() && overflow.is_mapped() && !address.hidden_crumbs().is_empty()
    });
    assert!(!chevron.can_focus(), "the hidden chevron is no stop");
    let hidden = address.hidden_crumbs();
    let first_shown = address.crumb_buttons()[hidden.len()].clone();
    let strip = first_shown.parent().expect("crumbs sit in their strip");

    first_shown.grab_focus();
    test.window.emit_move_focus(gtk::DirectionType::TabBackward);
    assert!(overflow.has_focus(), "Shift+Tab reaches the «");

    first_shown.grab_focus();
    assert!(press_key(&strip, gdk::Key::Left));
    assert!(overflow.has_focus(), "Left reaches the «");
    assert!(press_key(&strip, gdk::Key::Left));
    assert!(overflow.has_focus(), "and stops there");
    press_key(&strip, gdk::Key::Right);
    assert!(first_shown.has_focus());

    overflow.grab_focus();
    assert!(press_key(&overflow, gdk::Key::Down), "Down opens the « menu");
    let menu = open_menu(&test);
    let first_hidden = hidden[0].label().expect("a named crumb").to_string();
    assert_eq!(menu.row_labels().first(), Some(&first_hidden));
    menu.popdown();
}

/// As in Windows 11 File Explorer, a chevron follows the location icon,
/// before the first crumb, and lists the top-level places.
///
/// parity: NAV-017
#[gtk::test]
fn the_chevron_after_the_icon_lists_the_top_level_places() {
    let _fixture = Fixture::standard();
    // A folder on the Desktop, which Windows lists last.
    fs::create_dir_all(glib::home_dir().join("Desktop/Zeta")).expect("a Desktop folder");
    let test = TestWindow::open(ox_core::location::PC_URI);
    let address = test.window.address_bar();
    let (chevron, overflow) = address.strip_buttons();
    wait_until("the chevron before This PC", || {
        chevron.is_child_visible() && !overflow.is_child_visible() && chevron.width() > 0
    });
    let first = &address.crumb_buttons()[0];
    let chevron_bounds = chevron.compute_bounds(address).expect("a shown chevron");
    let first_bounds = first.compute_bounds(address).expect("a shown crumb");
    assert!(chevron_bounds.x() + chevron_bounds.width() <= first_bounds.x());
    assert!(gtk::test_accessible_has_property(
        &chevron,
        gtk::AccessibleProperty::Label
    ));

    chevron.emit_clicked();
    let list = root_list(&test);
    let user = glib::home_dir()
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .expect("the home folder has a name");
    let labels: Vec<String> = root_rows(&list).iter().map(|(label, _)| label.clone()).collect();
    assert_eq!(
        labels,
        [
            "Home",
            "Gallery",
            "Desktop",
            "Documents",
            "Downloads",
            "Music",
            "Pictures",
            "Videos",
            user.as_str(),
            "This PC",
            "Network",
            "Recycle Bin",
            "Zeta"
        ],
        "Windows 11's list; Libraries and Control Panel left out"
    );
    // The rows, not the popover: GTK 4.24's popover and scroller hold
    // images of their own.
    let rows = descendants::<gtk::ListBoxRow>(&list);
    assert!(
        rows.iter().all(|row| descendants::<gtk::Image>(row).is_empty()),
        "text only, no icons"
    );
    wait_until("the rows laid out", || rows[0].height() > 0);
    assert_eq!(
        list.child().expect("a list").width(),
        ROOT_LIST_WIDTH,
        "214 px wide"
    );
    assert!(
        rows.iter().all(|row| row.height() == ROOT_ROW_HEIGHT),
        "32 px rows"
    );
    let scroller = descendants::<gtk::ScrolledWindow>(&list).remove(0);
    assert_eq!(
        scroller.height(),
        ROOT_ROW_HEIGHT * 10,
        "ten rows, then it scrolls"
    );
    assert!(scroller.vadjustment().upper() > scroller.vadjustment().page_size());

    rows[0].activate();
    let home = test.window.imp().locations.borrow().home_uri();
    wait_until("the home folder", || {
        test.window.current_uri() == Some(home.clone())
    });
    assert!(!list.is_visible(), "choosing a row closes the list");
}

/// The width of the root chevron's list, as measured on Windows 11.
const ROOT_LIST_WIDTH: i32 = 214;

/// The height of its rows.
const ROOT_ROW_HEIGHT: i32 = 32;

/// The shown list of the chevron after the address bar's first icon.
fn root_list(test: &TestWindow) -> gtk::Popover {
    let address = test.window.address_bar();
    let list = || {
        descendants::<gtk::Popover>(address)
            .into_iter()
            .find(|popover| popover.is_visible() && popover.has_css_class("root-places"))
    };
    wait_until("the root list", || list().is_some());
    list().expect("the root list")
}

/// Its rows' labels, top to bottom.
fn root_rows(list: &gtk::Popover) -> Vec<(String, gtk::ListBoxRow)> {
    descendants::<gtk::ListBoxRow>(list)
        .into_iter()
        .filter_map(|row| {
            let label = descendants::<gtk::Label>(&row).into_iter().next()?;
            Some((label.label().to_string(), row))
        })
        .collect()
}

#[gtk::test]
fn editing_ends_when_focus_leaves_the_address() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    test.activate("location", None);
    assert_eq!(address.mode(), AddressMode::Entry);
    assert_eq!(
        address.entry().text().as_str(),
        fixture.root().display().to_string()
    );
    test.window.folder_pane().focus_view();
    assert_eq!(address.mode(), AddressMode::Crumbs);
}

#[gtk::test]
fn navigating_while_editing_returns_to_the_crumbs() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("location", None);
    test.activate("go-to", Some(&fixture.uri_of("Documents")));
    test.wait_for_listing("the subfolder");
    assert_eq!(test.window.address_bar().mode(), AddressMode::Crumbs);
}

#[gtk::test]
fn left_and_right_move_focus_between_crumbs() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri_of("Documents"));
    let crumbs = test.window.address_bar().crumb_buttons();
    let [.., parent, current] = crumbs.as_slice() else {
        panic!("a folder has several crumbs");
    };
    parent.grab_focus();
    test.window.emit_move_focus(gtk::DirectionType::Right);
    assert_eq!(GtkWindowExt::focus(&test.window), Some(current.clone().upcast()));
    test.window.emit_move_focus(gtk::DirectionType::Left);
    assert_eq!(GtkWindowExt::focus(&test.window), Some(parent.clone().upcast()));
}

#[gtk::test]
fn escape_discards_the_typed_address() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    test.activate("location", None);
    address.entry().set_text("/somewhere else");
    test.window.finish_address();
    assert_eq!(address.mode(), AddressMode::Crumbs);
    test.activate("location", None);
    assert_eq!(
        address.entry().text().as_str(),
        fixture.root().display().to_string()
    );
}

/// Emptying the address offers the protocols, as Dolphin's location bar
/// does; picking one types its `scheme://`.
///
/// parity: NET-029
#[gtk::test]
fn an_empty_address_offers_the_network_protocols() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let address = test.window.address_bar();
    let chooser = address.protocol_chooser();
    test.activate("location", None);
    assert!(!chooser.is_visible(), "a typed address hides the chooser");

    address.entry().set_text("");
    wait_until("the chooser opens", || chooser.is_visible());
    let buttons = crate::test_support::harness::descendants::<gtk::Button>(&chooser);
    assert_eq!(
        buttons.len(),
        7,
        "SMB, SFTP, FTP, FTPS, WebDAV, secure WebDAV and NFS"
    );
    let keys = address.entry().observe_controllers();
    let down = gtk::gdk::Key::Down.into_glib();
    for key in keys.iter::<glib::Object>().flatten() {
        if let Ok(key) = key.downcast::<gtk::EventControllerKey>() {
            key.emit_by_name::<bool>("key-pressed", &[&down, &0u32, &gtk::gdk::ModifierType::empty()]);
        }
    }
    assert!(buttons[0].is_focus(), "Down moves into the list");
    assert!(chooser.is_visible(), "and the list stays open");
    assert_eq!(address.mode(), AddressMode::Entry);
    buttons[1].emit_clicked();

    assert_eq!(address.entry().text().as_str(), "sftp://");
    assert!(!chooser.is_visible());
    assert_eq!(address.mode(), AddressMode::Entry, "the user goes on typing");
}

/// parity: TAB-010, NAV-017
#[gtk::test]
fn the_title_crumbs_and_address_call_a_phone_by_its_mount_name() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let phone = VolumeRow {
        label: "Pixel 7".into(),
        kind: VolumeKind::Device,
        state: VolumeState::Mounted {
            uri: "mtp://[usb:001,010]/".into(),
            controls: MountControls::UNMOUNTABLE,
        },
    };
    let context = location_context(gtk::glib::home_dir(), &[phone]);
    test.window.imp().locations.replace(context);
    {
        let mut session = test.window.imp().session.borrow_mut();
        let tab = session.active_mut().expect("one tab");
        tab.history.push("mtp://[usb:001,010]/Internal%20storage/DCIM");
    }
    test.window.render_navigation();
    assert_eq!(test.window.title().as_deref(), Some("DCIM - OpenXplorer"));
    let crumbs = test.window.address_bar().crumb_buttons();
    let labels: Vec<String> = crumbs
        .iter()
        .filter_map(|crumb| crumb.label().map(|label| label.to_string()))
        .collect();
    assert_eq!(labels, ["Pixel 7", "Internal storage", "DCIM"]);
    let entry = test.window.address_bar().entry();
    assert_eq!(entry.text().as_str(), "Pixel 7 / Internal storage/DCIM");
}

/// "Show full path in the title bar" titles the window with the folder's
/// path instead of its name.
///
/// parity: SET-011, TAB-046
#[gtk::test]
fn the_title_shows_the_full_path_when_the_settings_ask() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri_of("Documents"));
    assert_eq!(test.window.title().as_deref(), Some("Documents - OpenXplorer"));
    let update = PreferencesUpdate {
        full_path_in_title: Some(true),
        ..PreferencesUpdate::default()
    };
    Settings::open(test.settings_directory())
        .update_preferences(&update)
        .expect("the settings file takes the choice");

    test.context.reload_settings();

    let path = fixture.path("Documents").display().to_string();
    wait_until("the title to show the path", || {
        test.window.title().as_deref() == Some(&format!("{path} - OpenXplorer"))
    });
}

/// Down on a crumb opens its folder's subfolders; Escape closes the menu
/// and gives the keyboard back to that crumb, so Left, Right and Down go
/// on from there. It went on to the search box.
///
/// parity: NAV-017, ACC-005
#[gtk::test]
fn closing_a_crumbs_menu_gives_the_keyboard_back_to_the_crumb() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri_of("Documents"));
    let crumbs = test.window.address_bar().crumb_buttons();
    // The folder above Documents, which has subfolders to list.
    let current = crumbs[crumbs.len() - 2].clone();
    current.grab_focus();
    assert!(press_key(&current, gdk::Key::Down), "Down opens the crumb's menu");
    let menu = open_menu(&test);
    crate::test_support::harness::wait_for_frames(&menu, 2);
    // Escape closes a menu as GTK's popovers do.
    menu.popdown();
    wait_until("the menu to close", || !menu.is_visible());
    crate::test_support::harness::wait_for_frames(&test.window, 3);
    assert_eq!(
        GtkWindowExt::focus(&test.window),
        Some(current.clone().upcast()),
        "the keyboard is back on the crumb"
    );
}

/// Opening and laying out a window saves no search box width: the
/// divider placing the search box at its width is not a drag. A saved
/// width changes the settings, which draws every window's Home page again
/// (a Quick access tile's menu then closed onto a tile drawn anew).
///
/// parity: LOOK-012
#[gtk::test]
fn laying_out_a_window_saves_no_search_box_width() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    resize(&test, 1400);
    let paned = test.window.search_divider();
    wait_until("the divider placed", || {
        paned.is_position_set() && paned.width() > 0
    });
    resize(&test, 1200);
    crate::test_support::harness::wait_for(std::time::Duration::from_millis(800));
    assert_eq!(
        test.context.settings_data().preferences.search_box_width,
        None,
        "no width saved without a drag"
    );
}

/// The search box, at Windows 11's default width for the window, 8 pixels after the address bar, which takes the rest of
/// the row (ref-01, ref-24, ref-29: 1920 pixels wide). A drag of the
/// divider between them changes it, and every window remembers it; a
/// narrow window shrinks the search box first, down to 173 pixels.
///
/// parity: LOOK-012
#[gtk::test]
#[expect(clippy::cast_possible_truncation, reason = "widget widths are small")]
fn the_search_box_takes_windows_width_and_its_divider_is_remembered() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    resize(&test, 1400);
    let search = test.window.search_box().clone();
    let address = test.window.address_bar();
    let paned = test.window.search_divider();
    // The drawn boxes, borders included, as the reference shots measure.
    let drawn = |widget: &gtk::Widget| widget.compute_bounds(&paned).expect("shown");
    let search_width = || drawn(search.upcast_ref()).width().round() as i32;
    wait_until("Windows' default width", || {
        search_width() == default_width(&test)
    });
    let gap = drawn(search.upcast_ref()).x()
        - (drawn(address.upcast_ref()).x() + drawn(address.upcast_ref()).width());
    assert!((gap - 8.0).abs() < 0.5, "8 pixels apart: {gap}");

    let mut pointer = Pointer::connect();
    drag_the_divider(&mut pointer, &paned, 320);
    // GTK's drag threshold may leave the handle a few pixels short.
    let dragged = search_width();
    assert!((dragged - 320).abs() <= 12, "dragged to about 320: {dragged}");
    wait_until("the width saved", || {
        test.context.settings_data().preferences.search_box_width == u32::try_from(dragged).ok()
    });
    resize(&test, 1200);
    assert_eq!(search_width(), dragged, "a wider or narrower window keeps it");
    let second = test.open_beside(&fixture.uri());
    resize(&second, 1400);
    let second_paned = second.window.search_divider();
    let second_search = second.window.search_box().clone();
    wait_until("the other window's width", || {
        second_search
            .compute_bounds(&second_paned)
            .is_some_and(|bounds| bounds.width().round() as i32 == dragged)
    });

    // The second window opened over the first.
    second.window.set_visible(false);
    wait_for_frames(&test.window, 3);
    drag_the_divider(&mut pointer, &paned, 700);
    let wide = search_width();
    assert!((wide - 700).abs() <= 12, "dragged to about 700: {wide}");
    resize(&test, 1000);
    assert!(search_width() < wide, "a narrow window shrinks it");
    assert!(search_width() >= 173, "down to 173 pixels");
    // The pointer goes back to where Xvfb starts it.
    pointer.move_to(720, 500);
}

/// The search box's default width in the test's window as it now is.
fn default_width(test: &TestWindow) -> i32 {
    crate::window::search_divider::default_search_width(test.window.width())
}

/// The search box's default width in a window `window` pixels wide.
fn default_width_at(window: i32) -> i32 {
    crate::window::search_divider::default_search_width(window)
}

/// The search box grows with the window, as Windows 11's: about 259
/// pixels in a 1125 pixel window (a side-by-side shot: x 914 to 1174), a
/// quarter of the window, not a fixed 499.
///
/// parity: LOOK-012
#[gtk::test]
#[expect(clippy::cast_possible_truncation, reason = "widget widths are small")]
fn the_search_box_is_about_a_quarter_of_the_window() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    resize(&test, 1125);
    let search = test.window.search_box().clone();
    let paned = test.window.search_divider();
    let width = || search.compute_bounds(&paned).expect("shown").width().round() as i32;
    wait_until("the window's default width", || width() == default_width(&test));
    assert!((width() - 259).abs() <= 4, "about 259 pixels: {}", width());
}

/// Windows 11 ends the crumbs with a chevron after the last one
/// ("Downloads >"), which lists the folder's subfolders.
///
/// parity: NAV-020
#[gtk::test]
fn a_chevron_follows_the_last_crumb() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    resize(&test, 1400);
    let address = test.window.address_bar().clone();
    let last = address.crumb_buttons().last().cloned().expect("a crumb");
    let after = last.next_sibling().expect("a chevron after the last crumb");
    assert!(
        after.has_css_class("crumb-divider"),
        "a divider: {:?}",
        after.css_classes()
    );
    wait_for_frames(&test.window, 2);
    assert!(
        after.is_child_visible() && after.width() > 0,
        "the chevron is shown"
    );
}

/// Drags the divider's handle with the real pointer until the search box
/// is `width` pixels wide.
fn drag_the_divider(pointer: &mut Pointer, paned: &gtk::Paned, width: i32) {
    let middle = f64::from(paned.height()) / 2.0;
    let handle = f64::from(paned.position()) + 4.0;
    let (x, y) = screen_point(pointer, paned, (handle, middle), (720, 60));
    // Where the handle's middle goes, from where it is.
    let by = paned.width() - 8 - width - paned.position();
    pointer.move_to(x, y);
    pointer.press(Button::Primary);
    let steps = 8;
    for step in 1..=steps {
        pointer.move_to(x + by * step / steps, y);
        wait_for_frames(paned, 1);
    }
    pointer.release(Button::Primary);
    wait_for_frames(paned, 2);
}

/// A narrow window squeezes the search box but is no drag of the divider:
/// the squeezed width is not saved, and the box takes its width back
/// when the window grows again. The divider used to take its own move,
/// made as the window narrowed, for the user's drag and saved it.
///
/// parity: LOOK-012
#[gtk::test]
#[expect(clippy::cast_possible_truncation, reason = "widget widths are small")]
fn a_narrow_window_squeezes_the_search_box_without_saving_it() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    resize(&test, 1400);
    let search = test.window.search_box().clone();
    let paned = test.window.search_divider();
    let search_width = || search.compute_bounds(&paned).expect("shown").width().round() as i32;
    wait_until("Windows' default width", || {
        search_width() == default_width(&test)
    });

    resize(&test, 760);
    assert!(
        search_width() < default_width_at(1400),
        "a narrow window squeezes it"
    );
    // Longer than the divider waits before it saves a drag.
    wait_for(std::time::Duration::from_millis(600));
    assert_eq!(
        test.context.settings_data().preferences.search_box_width,
        None,
        "the squeezed width is no choice of the user's"
    );
    resize(&test, 1400);
    wait_until("the default width back", || {
        search_width() == default_width(&test)
    });
}

/// In a narrow window the address bar comes first, as in Windows 11: the
/// search box gives way, down to its least width, before the address bar
/// shrinks, so the folder's name stays readable. A window about 830
/// pixels wide gave the search box 470 pixels and cut "Downloads" to
/// "Downloa" in a 150 pixel address bar.
///
/// parity: LOOK-012
#[gtk::test]
#[expect(clippy::cast_possible_truncation, reason = "widget widths are small")]
fn a_narrow_window_shrinks_the_search_box_before_the_address() {
    use crate::window::search_divider::{ADDRESS_ROOM, SEARCH_LEAST_WIDTH};

    let fixture = Fixture::standard();
    std::fs::create_dir(fixture.path("Downloads")).expect("fixture subfolder");
    let test = TestWindow::open(&fixture.uri_of("Downloads"));
    resize(&test, 1400);
    let search = test.window.search_box().clone();
    let address = test.window.address_bar().clone();
    let paned = test.window.search_divider();
    let width = |widget: &gtk::Widget| widget.compute_bounds(&paned).expect("shown").width().round() as i32;
    wait_until("Windows' default width", || {
        width(search.upcast_ref()) == default_width(&test)
    });

    resize(&test, 830);
    let (address_width, search_width) = (width(address.upcast_ref()), width(search.upcast_ref()));
    assert!(
        address_width >= ADDRESS_ROOM,
        "the address bar keeps {ADDRESS_ROOM} pixels: {address_width} (search {search_width})"
    );
    assert!(
        (SEARCH_LEAST_WIDTH..default_width_at(1400)).contains(&search_width),
        "the search box gives way, down to {SEARCH_LEAST_WIDTH}: {search_width}"
    );
    let last: gtk::Button = address.crumb_buttons().last().cloned().expect("a crumb");
    let label = descendants(last.upcast_ref::<gtk::Widget>())
        .into_iter()
        .find_map(|widget: gtk::Widget| widget.downcast::<gtk::Label>().ok())
        .expect("the crumb's name");
    assert_eq!(label.text(), "Downloads");
    let (_, natural, _, _) = label.measure(gtk::Orientation::Horizontal, -1);
    assert!(
        label.width() >= natural,
        "Downloads shown whole: {} of {natural}",
        label.width()
    );

    resize(&test, 1400);
    wait_until("the default width back", || {
        width(search.upcast_ref()) == default_width(&test)
    });
}

/// While the address is edited, Windows 11 shows no icon at its left: the
/// text starts about 11 pixels inside the box (ref-28-address-edit: box
/// at x 202, text at 213). The root's icon comes back with the crumbs.
///
/// parity: NAV-026
#[gtk::test]
#[expect(clippy::cast_possible_truncation, reason = "widget positions are small")]
fn editing_the_address_hides_the_root_icon_and_starts_the_text_11_pixels_in() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    resize(&test, 1400);
    let address = test.window.address_bar().clone();
    let icon = address.location_icon();
    wait_until("the root icon", || icon.is_visible() && icon.is_mapped());

    address.edit(&fixture.root().to_string_lossy());
    wait_for_frames(&test.window, 2);
    assert!(!icon.is_visible(), "no icon while the address is edited");
    let text = descendants(address.entry().upcast_ref::<gtk::Widget>())
        .into_iter()
        .find(|widget: &gtk::Widget| widget.is::<gtk::Text>())
        .expect("the entry's text");
    // The drawn box, border included, as the reference shot measures.
    let paned = test.window.search_divider();
    let inset = (text.compute_bounds(&paned).expect("shown").x()
        - address.compute_bounds(&paned).expect("shown").x())
    .round() as i32;
    assert!((inset - 11).abs() <= 1, "the text starts 11 pixels in: {inset}");

    assert!(super::address_input::press_key(
        &address.entry(),
        gdk::Key::Escape
    ));
    wait_until("the crumbs back", || address.mode() == AddressMode::Crumbs);
    assert!(icon.is_visible(), "the icon comes back with the crumbs");
}

/// While the address is edited, Windows 11 shows a thin X at the box's
/// right end, its center about 19 pixels from the right edge and halfway
/// down (ref-28-address-edit: box ends at x 1400, X at about 1381). A click
/// on it empties the address and leaves the keyboard in it.
///
/// parity: NAV-026
#[gtk::test]
fn editing_the_address_shows_an_x_that_clears_it() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    resize(&test, 1400);
    let address = test.window.address_bar().clone();
    // Windows has no history button; the X ends the bar, as there.
    address.show_history_button(false);
    let clear = || {
        descendants(address.upcast_ref::<gtk::Widget>())
            .into_iter()
            .find(|widget: &gtk::Widget| widget.has_css_class("address-clear"))
            .and_downcast::<gtk::Button>()
    };
    assert!(
        clear().is_none_or(|button| !button.is_visible()),
        "no X while the crumbs show"
    );

    address.edit(&fixture.root().to_string_lossy());
    wait_for_frames(&test.window, 2);
    let button = clear().expect("an X while the address is edited");
    assert!(button.is_visible() && button.is_mapped(), "the X is shown");
    let glyph = button.child().expect("the X's glyph");
    assert!(
        glyph.has_css_class("glyph") && !glyph.has_css_class(crate::icons::EXPLORER_CLASS),
        "a plain glyph in the text color, never Explorer's blue Close picture"
    );
    // The drawn box, border included, as the reference shot measures.
    let paned = test.window.search_divider();
    let bar = address.compute_bounds(&paned).expect("shown");
    let bounds = button.compute_bounds(&paned).expect("shown");
    let from_right = bar.x() + bar.width() - (bounds.x() + bounds.width() / 2.0);
    assert!(
        (from_right - 19.0).abs() <= 1.5,
        "19 pixels from the right edge: {from_right}"
    );
    let middle = bounds.y() + bounds.height() / 2.0;
    let bar_middle = bar.y() + bar.height() / 2.0;
    assert!(
        (middle - bar_middle).abs() <= 1.0,
        "halfway down: {middle}, not {bar_middle}"
    );

    let mut pointer = Pointer::connect();
    let (x, y) = screen_point(
        &mut pointer,
        &button,
        (f64::from(button.width()) / 2.0, f64::from(button.height()) / 2.0),
        (720, 60),
    );
    pointer.move_to(x, y);
    pointer.press(Button::Primary);
    pointer.release(Button::Primary);
    wait_for_frames(&test.window, 2);
    let entry = address.entry();
    assert_eq!(entry.text().as_str(), "", "the X empties the address");
    assert_eq!(address.mode(), AddressMode::Entry, "still editing");
    assert!(
        entry.has_focus() || entry.focus_child().is_some(),
        "the keyboard stays in the address"
    );
    pointer.move_to(720, 500);
}

/// While the search box holds text, its X sits to the left of the
/// magnifier, which stays, as Windows 11 draws a search (ref-29: the X's
/// center 35.5 pixels left of the magnifier's).
///
/// parity: SRCH-001
#[gtk::test]
fn the_search_boxs_x_sits_left_of_the_magnifier_as_in_windows() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    resize(&test, 1400);
    let search = test.window.search_box().clone();
    search.set_query("notes");
    let (clear, magnifier) = search.clear_and_magnifier();
    let center = |widget: &gtk::Widget| {
        let bounds = widget.compute_bounds(&search).expect("shown");
        bounds.x() + bounds.width() / 2.0
    };
    wait_until("the X", || clear.is_visible() && clear.width() > 0);
    let apart = center(&magnifier) - center(&clear);
    assert!(
        (apart - 35.5).abs() <= 1.0,
        "the X 35.5 pixels left of the magnifier: {apart}"
    );
    assert!(magnifier.is_visible(), "the magnifier stays");
}

/// However long the path, the address bar keeps 40 pixels of blank space
/// after its last crumb, collapsing more crumbs into the « to make room,
/// so a click there still edits the address, as in Windows 11 (a click on
/// a crumb opens its folder instead); only the folder's own crumb, shown
/// alone, may take the whole bar.
///
/// parity: NAV-023, NAV-026
#[gtk::test]
fn a_long_path_keeps_blank_space_after_the_last_crumb_to_click() {
    let fixture = Fixture::standard();
    let deep = deep_folder(&fixture);
    let test = TestWindow::open(&ox_core::location::file_uri(&deep));
    let address = test.window.address_bar();
    for width in (800..=1320).rev().step_by(20) {
        resize(&test, width);
        wait_until("the crumbs to collapse", || !address.hidden_crumbs().is_empty());
        let crumbs = address.crumb_buttons();
        let strip = crumbs[0].parent().expect("the crumbs' strip");
        let last = crumbs.last().expect("the folder's crumb");
        let end = last.compute_bounds(&strip).expect("a shown crumb");
        let room = f64::from(strip.width()) - f64::from(end.x() + end.width());
        let shown = crumbs.len() - address.hidden_crumbs().len();
        if width == 1320 {
            assert!(shown > 1, "more than the folder's crumb fits at 1320 pixels");
        }
        // The folder's crumb alone may take the whole bar.
        if shown > 1 {
            assert!(
                room >= 40.0,
                "{width}: {room} pixels of blank space after the last crumb"
            );
        }
    }
}
