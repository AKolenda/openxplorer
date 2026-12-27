// SPDX-License-Identifier: AGPL-3.0-only
//! The Properties window keeps Windows 11's width for every item: a long
//! name, location or value wraps or ends in "…" instead of widening it.

use std::fs;

use gtk::glib;
use gtk::glib::subclass::types::ObjectSubclassIsExt;
use gtk::prelude::*;

use super::item_dialogs::general;
use crate::properties::PropertiesWindow;
use crate::test_support::harness::{
    capture_dialog, descendants, wait_for_frames, wait_until, Fixture, TestWindow, ThemeGuard,
};

/// A fictional name far longer than the window is wide.
const LONG_NAME: &str =
    "Discover Effective Calming Techniques_ Deep Breathing and Quiet Evenings – Example.com_files";

/// Every tab a Properties window may have, by page name.
const TABS: [&str; 9] = [
    "general",
    "shortcut",
    "hardware",
    "sharing",
    "security",
    "location",
    "details",
    "versions",
    "customize",
];

/// The window's width once its General tab is filled and drawn.
fn shown_width(window: &PropertiesWindow) -> i32 {
    general(window);
    wait_for_frames(window, 4);
    window.width()
}

/// The shown widgets of `window` wider than it, for the failure message.
/// A tooltip, which opens where the pointer rests, is a window of its own.
fn spilling_widgets(window: &PropertiesWindow) -> Vec<String> {
    let width = window.width();
    descendants::<gtk::Widget>(window)
        .into_iter()
        .filter(|widget| widget.native().as_ref() == Some(window.upcast_ref()))
        .filter(|widget| widget.is_mapped() && widget.width() > width)
        .map(|widget| {
            format!(
                "{} {:?} {}",
                widget.type_().name(),
                widget.css_classes(),
                widget.width()
            )
        })
        .collect()
}

/// Shows every tab `window` has and checks that each keeps `width` and
/// that nothing on it is wider than the window.
fn assert_every_tab_keeps(window: &PropertiesWindow, width: i32, what: &str) {
    for name in TABS {
        if window.tab_page(name).is_none() {
            continue;
        }
        window.select_tab(name);
        wait_for_frames(window, 4);
        assert_eq!(
            window.width(),
            width,
            "{what}: the {name} tab keeps the window's width"
        );
        let spilling = spilling_widgets(window);
        assert!(
            spilling.is_empty(),
            "{what}: on the {name} tab, wider than the window: {spilling:?}"
        );
    }
}

/// Opens Properties of the selection in `test`, titled `title`.
fn properties_of_selection(test: &TestWindow, title: &str) -> PropertiesWindow {
    test.activate("properties", None);
    test.wait_for_properties(title)
}

/// A long name, a long location and several items with long names give a
/// window as wide and as tall as short names do with the same tabs, on
/// every tab: Windows' fixed size. The name box keeps the width and
/// scrolls its text; the title
/// ends in "…".
///
/// parity: PROP-001
#[gtk::test]
fn a_long_name_or_location_never_widens_properties() {
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Short")).expect("a folder");
    fs::write(fixture.path("Short.txt"), "fictional").expect("a file");
    fs::create_dir(fixture.path(LONG_NAME)).expect("a folder");
    fs::write(fixture.path(&format!("{LONG_NAME}.txt")), "fictional").expect("a file");
    let deep = [LONG_NAME, LONG_NAME, LONG_NAME].join("/");
    fs::create_dir_all(fixture.path(&format!("Deep/{deep}"))).expect("a deep folder");
    let test = TestWindow::open(&fixture.uri());

    test.select_named("Short");
    let short = properties_of_selection(&test, "Short Properties");
    let width = shown_width(&short);
    let height = short.height();
    assert!(width > 0);
    let short_name = descendants::<gtk::Entry>(&short)
        .into_iter()
        .next()
        .expect("the name box");
    let name_width = short_name.width();
    assert_every_tab_keeps(&short, width, "a short name");
    short.close();

    test.select_named(LONG_NAME);
    let folder = properties_of_selection(&test, &format!("{LONG_NAME} Properties"));
    assert_eq!(shown_width(&folder), width, "a long folder name");
    assert_eq!(folder.height(), height, "nor makes it taller");
    let long_name = descendants::<gtk::Entry>(&folder)
        .into_iter()
        .next()
        .expect("the name box");
    assert_eq!(long_name.width(), name_width, "the name box keeps its width");
    assert_eq!(long_name.text(), LONG_NAME, "and holds the whole name");
    assert_every_tab_keeps(&folder, width, "a long folder name");
    folder.close();

    // A file has tabs of its own, and a tab row wider than the window
    // (a folder's five tabs in a wide font) widens it whatever the name,
    // so a file is compared with a file of a short name.
    test.select_named("Short.txt");
    let short_file = properties_of_selection(&test, "Short Properties");
    let file_width = shown_width(&short_file);
    short_file.close();
    let file_name = format!("{LONG_NAME}.txt");
    test.select_named(&file_name);
    // Titled without the hidden extension, as Windows 11 titles it.
    let file = properties_of_selection(&test, &format!("{LONG_NAME} Properties"));
    assert_eq!(shown_width(&file), file_width, "a long file name");
    assert_every_tab_keeps(&file, file_width, "a long file name");
    file.close();

    test.show(&fixture.uri_of(&format!("Deep/{}", [LONG_NAME, LONG_NAME].join("/"))));
    test.wait_for_listing("the deep folder");
    test.select_named(LONG_NAME);
    let nested = properties_of_selection(&test, &format!("{LONG_NAME} Properties"));
    assert_eq!(shown_width(&nested), width, "a long location");
    assert_eq!(nested.height(), height, "a long location keeps the height too");
    assert_every_tab_keeps(&nested, width, "a long location");
    nested.close();

    // Several items have tabs of their own too.
    test.show(&fixture.uri());
    test.wait_for_listing("the fixture");
    let short_pair = properties_of_two(&test, "Short", "Short.txt");
    let several_width = shown_width(&short_pair);
    let several_height = short_pair.height();
    short_pair.close();
    let long_pair = properties_of_two(&test, LONG_NAME, &file_name);
    assert_eq!(
        shown_width(&long_pair),
        several_width,
        "several items with long names"
    );
    assert_eq!(long_pair.height(), several_height, "nor makes them taller");
    assert_every_tab_keeps(&long_pair, several_width, "several items");
    long_pair.close();
}

/// Opens Properties of the items named `first` and `second` in `test`.
fn properties_of_two(test: &TestWindow, first: &str, second: &str) -> PropertiesWindow {
    super::file_ops_support::select_names(test, &[first, second]);
    // Windows titles them by their two names, in the listing's order.
    let is_both = |title: &str| {
        title == format!("{first}, {second} Properties") || title == format!("{second}, {first} Properties")
    };
    test.activate("properties", None);
    crate::test_support::harness::wait_until("Properties of the two items", || {
        test.window
            .properties_windows()
            .iter()
            .any(|window| is_both(&window.title_text()))
    });
    test.window
        .properties_windows()
        .into_iter()
        .find(|window| is_both(&window.title_text()))
        .expect("Properties of the two items")
}

/// General with a short and a very long fictional name, light and dark,
/// for review with `OX_NATIVE_CAPTURE_DIR` (and `GDK_SCALE=2`):
/// `properties-width-{short,long}-{light,dark}.png`.
///
/// parity: PROP-001
#[gtk::test]
fn properties_with_a_long_name_are_captured() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Holiday 2025")).expect("a folder");
    fs::create_dir(fixture.path(LONG_NAME)).expect("a folder");
    let test = TestWindow::open(&fixture.uri());
    for theme in ["light", "dark"] {
        test.activate("theme", Some(theme));
        for (name, label) in [("Holiday 2025", "short"), (LONG_NAME, "long")] {
            test.select_named(name);
            let window = properties_of_selection(&test, &format!("{name} Properties"));
            shown_width(&window);
            capture_dialog(&window, &format!("properties-width-{label}-{theme}.png"));
            window.close();
        }
    }
}

/// Properties of a folder, a file, several items and a drive (the root,
/// Local Disk) all keep one width, on every tab. The system drive has
/// no Customize tab, as in Windows 11, and its five tabs fit one row.
///
/// parity: PROP-001
#[gtk::test]
fn every_kind_of_properties_keeps_the_width() {
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Short")).expect("a folder");
    fs::write(fixture.path("Short.txt"), "fictional").expect("a file");
    let test = TestWindow::open(&fixture.uri());

    test.select_named("Short");
    let folder = properties_of_selection(&test, "Short Properties");
    let width = shown_width(&folder);
    assert_every_tab_keeps(&folder, width, "a folder");
    folder.close();

    test.select_named("Short.txt");
    let file = properties_of_selection(&test, "Short Properties");
    assert_eq!(shown_width(&file), width, "a file");
    assert_every_tab_keeps(&file, width, "a file");
    file.close();

    let several = properties_of_two(&test, "Short", "Short.txt");
    assert_eq!(shown_width(&several), width, "several items");
    assert_every_tab_keeps(&several, width, "several items");
    several.close();

    test.activate("properties-of", Some("file:///"));
    let drive = test.wait_for_properties("Local Disk Properties");
    wait_for_frames(&drive, 6);
    assert_eq!(drive.width(), width, "a drive");
    assert_eq!(
        drive.tab_labels(),
        ["General", "Hardware", "Sharing", "Security", "Previous Versions"],
        "a drive has no Customize tab"
    );
    // In Noto Sans its five tabs fit one row, as Windows' five do; a
    // wider font, such as the DejaVu Sans of the distribution checks,
    // wraps them onto a second.
    let tabs = drive.tab_buttons();
    let natural: i32 = tabs
        .iter()
        .map(|tab| tab.measure(gtk::Orientation::Horizontal, -1).1 - 1)
        .sum::<i32>()
        + 1;
    let strip = tabs[0].parent().expect("the row of tabs").width();
    let rows = tab_rows(&drive);
    if natural <= strip {
        assert_eq!(
            rows,
            [5],
            "a drive's five tabs fit one row ({natural} of {strip})"
        );
    } else {
        assert_eq!(
            rows.len(),
            2,
            "a drive's five tabs take two rows ({natural} of {strip})"
        );
    }
    assert_every_tab_keeps(&drive, width, "a drive");
    drive.close();
}

/// File systems that are no disk: the kernel's own and memory drives.
const NOT_A_DISK: [&str; 9] = [
    "proc",
    "sysfs",
    "devtmpfs",
    "devpts",
    "cgroup",
    "cgroup2",
    "securityfs",
    "debugfs",
    "tracefs",
];

/// A drive other than the system drive that keeps a Customize choice,
/// when this computer has one: the root of a local mount, writable and
/// not the root, a disk's file system (such as /boot/efi or /home) before
/// a memory drive (such as /dev/shm).
fn other_drive() -> Option<String> {
    let mounts = ox_core::network::read_mount_table().unwrap_or_default();
    let candidates: Vec<String> = mounts
        .iter()
        .filter(|mount| {
            let filesystem = mount.filesystem.as_str();
            mount.root == "/"
                && mount.path != "/"
                && !NOT_A_DISK.contains(&filesystem)
                && !ox_core::location::is_network_filesystem(filesystem)
                && !filesystem.starts_with("fuse")
                && !mount.options.split(',').any(|option| option == "ro")
        })
        .filter(|mount| std::path::Path::new(&mount.path).is_dir())
        .map(|mount| {
            let uri = gtk::gio::File::for_path(&mount.path).uri().to_string();
            (mount.filesystem == "tmpfs", uri)
        })
        .fold(Vec::new(), |mut found, (is_memory, uri)| {
            if is_memory {
                found.push(uri);
            } else {
                found.insert(0, uri);
            }
            found
        });
    candidates.into_iter().next()
}

/// Opens Properties of the drive `uri` from `test`, listed on This PC as
/// the volume monitor would list it, so it shows as a drive however a
/// folder that is a mount point shows.
fn drive_properties(test: &TestWindow, uri: &str) -> PropertiesWindow {
    test.window
        .imp()
        .volumes
        .replace(vec![crate::test_support::mounted_volume(
            "Data",
            uri,
            crate::volumes::VolumeKind::Drive,
        )]);
    test.activate("properties-of", Some(uri));
    crate::test_support::harness::wait_until("the drive's Properties", || {
        !test.window.properties_windows().is_empty()
    });
    let window = test.window.properties_windows().remove(0);
    crate::test_support::harness::wait_until("the drive's details", || {
        super::item_dialogs::value_after(&window, "Type:").is_some()
    });
    wait_for_frames(&window, 6);
    window
}

/// A drive other than the system drive has Customize, as in Windows 11,
/// after Previous Versions; its six tabs share two rows evenly, and the
/// window keeps Windows' width.
///
/// parity: PROP-001
#[gtk::test]
fn another_drive_has_customize_and_its_tabs_share_the_rows() {
    let Some(uri) = other_drive() else {
        eprintln!("skipped: no writable local drive other than the root here");
        return;
    };
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Short")).expect("a folder");
    let test = TestWindow::open(&fixture.uri());
    test.select_named("Short");
    let folder = properties_of_selection(&test, "Short Properties");
    let width = shown_width(&folder);
    folder.close();

    let drive = drive_properties(&test, &uri);
    let labels = drive.tab_labels();
    assert_eq!(labels.first().map(String::as_str), Some("General"));
    assert_eq!(labels.last().map(String::as_str), Some("Customize"), "{labels:?}");
    assert!(
        labels.iter().any(|label| label == "Hardware"),
        "a drive: {labels:?}"
    );
    assert_eq!(drive.width(), width, "the width stays");
    let rows = tab_rows(&drive);
    let most = rows.iter().copied().max().unwrap_or(0);
    let fewest = rows.iter().copied().min().unwrap_or(0);
    assert!(most - fewest <= 1, "the rows share the tabs evenly: {rows:?}");
    assert_every_tab_keeps(&drive, width, "another drive");
    drive.close();
}

/// Properties of every kind of item, open one after another and shown
/// by kind, in `theme` when given: a file, a shortcut, two files, a
/// folder, the system drive, a mount point opened by its path, another
/// drive (when the computer has one) and seven tabs in two rows.
fn every_kind(theme: Option<&str>, each: &mut dyn FnMut(&str, &PropertiesWindow)) {
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Holiday 2025")).expect("a folder");
    fs::write(fixture.path("Packing list.txt"), "fictional").expect("a file");
    fs::write(fixture.path("Tickets.txt"), "fictional").expect("a file");
    std::os::unix::fs::symlink(
        fixture.path("Tickets.txt"),
        fixture.path("Tickets.txt - Shortcut"),
    )
    .expect("a shortcut");
    fs::write(
        fixture.path("Planner.desktop"),
        "[Desktop Entry]\nType=Application\nName=Planner\nComment=A fictional planner\nExec=true\nPath=/tmp\n",
    )
    .expect("a launcher");
    let test = &TestWindow::open(&fixture.uri());
    if let Some(theme) = theme {
        test.activate("theme", Some(theme));
    }
    let mut show = |kind: &str, window: PropertiesWindow| {
        wait_for_frames(&window, 6);
        each(kind, &window);
        window.close();
    };
    test.select_named("Packing list.txt");
    show("file", properties_of_selection(test, "Packing list Properties"));
    test.select_named("Tickets.txt - Shortcut");
    show(
        "shortcut",
        properties_of_selection(test, "Tickets.txt - Shortcut Properties"),
    );
    show(
        "several",
        properties_of_two(test, "Packing list.txt", "Tickets.txt"),
    );
    test.select_named("Holiday 2025");
    show("folder", properties_of_selection(test, "Holiday 2025 Properties"));
    show("drive", drive_properties(test, "file:///"));
    if let Some(uri) = other_drive() {
        // By its path, as a folder's mount point opens from elsewhere.
        test.window.imp().volumes.replace(Vec::new());
        test.activate("properties-of", Some(&uri));
        crate::test_support::harness::wait_until("the mount point's Properties", || {
            !test.window.properties_windows().is_empty()
        });
        show("mount-point", test.window.properties_windows().remove(0));
        show("other-drive", drive_properties(test, &uri));
    }
    show("wrapped", seven_tab_properties(test));
    // A launcher has a Shortcut tab with its fields.
    test.select_named("Planner.desktop");
    show("launcher", properties_of_selection(test, "Planner Properties"));
    // An item in the Recycle Bin, where the tests' Trash is their own.
    {
        super::file_ops_support::require_private_trash();
        fs::write(fixture.path("Old draft.txt"), "fictional").expect("a file");
        gtk::gio::File::for_path(fixture.path("Old draft.txt"))
            .trash(None::<&gtk::gio::Cancellable>)
            .expect("the private Trash takes the file");
        let bin = TestWindow::open(ox_core::location::TRASH_URI);
        crate::test_support::harness::wait_until("the trashed file", || {
            bin.names().contains(&"Old draft.txt".to_owned())
        });
        bin.select_named("Old draft.txt");
        show("recycled", properties_of_selection(&bin, "Old draft Properties"));
    }
}

/// As in Windows 11, every tab of every kind of Properties fits the
/// window's one size: the page itself never needs a vertical scroll bar.
/// Only the lists inside a tab (Security's names, the Details list,
/// Previous Versions' list) scroll in their own boxes.
///
/// parity: PROP-001
#[gtk::test]
fn no_tab_needs_an_outer_scroll_bar() {
    let mut scrolling = Vec::new();
    every_kind(None, &mut |kind, window| {
        let page = window.scroller().vadjustment();
        for name in TABS {
            if window.tab_page(name).is_none() {
                continue;
            }
            window.select_tab(name);
            wait_for_frames(window, 4);
            // What the tabs need at the window's width, against the room
            // the window has for them.
            let tabs = window.scroller().child().expect("the tabs");
            let (needed, _, _, _) = tabs.measure(gtk::Orientation::Vertical, tabs.width());
            if f64::from(needed) > page.page_size() + 1.0 {
                let pages: Vec<String> = TABS
                    .iter()
                    .filter_map(|tab| window.tab_page(tab).map(|page| (tab, page)))
                    .map(|(tab, page)| {
                        let (height, _, _, _) = page.measure(gtk::Orientation::Vertical, page.width());
                        format!("{tab}={height}")
                    })
                    .collect();
                scrolling.push(format!(
                    "{kind} {name}: {needed} of {} {pages:?}",
                    page.page_size()
                ));
            }
        }
    });
    assert!(scrolling.is_empty(), "tabs that scroll: {scrolling:#?}");
}

/// Every Properties window has one fixed size, about 380 by 520 logical
/// pixels with its title bar and border, whatever it shows: a file, a
/// shortcut, several items, a folder, a drive or a mount point, with one
/// row of tabs or two, on every tab. Windows sizes a property sheet once
/// and never changes it. A page taller than the window scrolls inside it,
/// never sideways.
///
/// parity: PROP-001
#[gtk::test]
fn every_kind_of_properties_has_one_size() {
    let mut sizes = Vec::new();
    every_kind(None, &mut |kind, window| {
        let sideways = window.scroller().hadjustment();
        let mut look = |what: String| {
            sizes.push((what.clone(), (window.width(), window.height())));
            assert!(
                sideways.upper() <= sideways.page_size() + 1.0,
                "{what}: never scrolls sideways ({} of {})",
                sideways.upper(),
                sideways.page_size()
            );
        };
        look(kind.to_owned());
        for name in TABS {
            if window.tab_page(name).is_none() {
                continue;
            }
            window.select_tab(name);
            wait_for_frames(window, 4);
            wait_until("the tab to be laid out", || {
                shown_labels(window).iter().all(|label| label.height() > 0)
            });
            look(format!("{kind} {name}"));
        }
    });
    let expected = (PropertiesWindow::WIDTH, PropertiesWindow::HEIGHT);
    let others: Vec<_> = sizes.iter().filter(|(_, size)| *size != expected).collect();
    assert!(others.is_empty(), "every window is {expected:?}: {others:?}");
}

/// With Settings' "Keep Properties windows a fixed size (like Windows)"
/// on, a file's, a folder's and several items' Properties all open at
/// Windows' one size and none can be resized.
///
/// parity: PROP-001, SET-020
#[gtk::test]
fn the_setting_keeps_every_properties_window_at_one_fixed_size() {
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Short")).expect("a folder");
    fixture.write("Short.txt");
    let test = TestWindow::open(&fixture.uri());
    test.context.update_preferences(
        ox_core::settings::PreferencesUpdate {
            fixed_properties_size: Some(true),
            ..Default::default()
        },
        |_| {},
    );
    wait_until("the setting to be saved", || {
        test.context.settings_data().preferences.fixed_properties_size
    });
    let mut sizes = Vec::new();
    let mut keep = |window: PropertiesWindow, what: &str| {
        assert!(!window.is_resizable(), "{what}: cannot be resized");
        wait_until("the window to be laid out", || window.height() > 0);
        sizes.push((window.width(), window.height()));
        window.close();
    };
    test.select_named("Short");
    keep(properties_of_selection(&test, "Short Properties"), "a folder");
    test.select_named("Short.txt");
    keep(properties_of_selection(&test, "Short Properties"), "a file");
    keep(properties_of_two(&test, "Short", "Short.txt"), "several items");
    assert!(
        sizes.windows(2).all(|pair| pair[0] == pair[1]),
        "one size: {sizes:?}"
    );
    assert_eq!(sizes[0], (PropertiesWindow::WIDTH, PropertiesWindow::HEIGHT));
}

/// An item's Properties opens at Windows' size, and the user can make it
/// larger: Previous Versions' list grows with the window, so more versions
/// show at once (owner request, 2026-11-22).
///
/// parity: PROP-001
#[gtk::test]
fn properties_can_be_made_larger_and_the_versions_list_grows_with_it() {
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Short")).expect("a folder");
    let test = TestWindow::open(&fixture.uri());
    test.select_named("Short");
    let window = properties_of_selection(&test, "Short Properties");
    assert!(window.is_resizable(), "an item's Properties can be resized");
    window.select_tab("versions");
    let page = window.tab_page("versions").expect("a Previous Versions tab");
    let list = || {
        descendants::<gtk::ScrolledWindow>(&page)
            .into_iter()
            .next()
            .expect("the versions list scrolls")
    };
    wait_until("the versions list is shown", || list().height() > 0);
    let (width, height, list_height) = (window.width(), window.height(), list().height());
    window.set_default_size(width + 160, height + 240);
    wait_until("the window is larger", || {
        window.width() > width && window.height() > height
    });
    wait_until("the list grows with the window", || {
        list().height() > list_height + 200
    });
    window.close();
}

/// The size of `label`'s font and the height of one line of its text,
/// in pixels.
fn text_size_and_line(label: &gtk::Label) -> (f64, i32) {
    let font = label.pango_context().font_description().expect("a font");
    let size = f64::from(font.size()) / f64::from(gtk::pango::SCALE);
    let layout = label.layout();
    let lines = layout.line_count().max(1);
    (size, layout.pixel_size().1 / lines)
}

/// The shown labels of `window` with text.
fn shown_labels(window: &PropertiesWindow) -> Vec<gtk::Label> {
    descendants::<gtk::Label>(window)
        .into_iter()
        .filter(|label| label.is_mapped() && !label.text().is_empty())
        .collect()
}

/// Every Properties window, of every kind and on every tab, draws its
/// text at Windows 11's 9-point dialog size, 12 pixels at 100 %, not the
/// browser window's 13; no text but a long value's field ends in "…" and
/// none is cut by its box, and
/// one line of text stands as high on every window. Folder Options is
/// not an item's Properties and keeps its own size.
///
/// parity: PROP-001
#[gtk::test]
fn every_kind_of_properties_draws_windows_dialog_text() {
    let mut lines: Vec<(String, i32)> = Vec::new();
    every_kind(None, &mut |kind, window| {
        let mut look = |what: String| {
            let labels = shown_labels(window);
            assert!(!labels.is_empty(), "{what}: text");
            for label in &labels {
                let text = label.text();
                let (size, _) = text_size_and_line(label);
                assert!((size - 12.0).abs() < 0.01, "{what}: {text:?} is {size} pixels");
                // Only a value as long as a path may end in "…": a
                // one-line field (Location, Object name) with the whole
                // value as its tooltip, as Windows clips its read-only
                // fields, or a path in Details, whose length here
                // follows the fixture's temporary folder.
                let field = label.tooltip_text().as_deref() == Some(text.as_str()) || text.starts_with('/');
                assert!(
                    field || !label.layout().is_ellipsized(),
                    "{what}: {text:?} ends in \"…\""
                );
                let (_, height) = label.layout().pixel_size();
                assert!(
                    label.height() >= height,
                    "{what}: {text:?} is cut ({} of {height})",
                    label.height()
                );
                if label.layout().line_count() > 1 {
                    eprintln!(
                        "{what}: wraps onto {} lines: {text:?}",
                        label.layout().line_count()
                    );
                }
            }
            let line = labels
                .iter()
                .find(|label| label.has_css_class("property-name"))
                .unwrap_or(&labels[0]);
            lines.push((what, text_size_and_line(line).1));
        };
        look(format!("{kind} general"));
        for name in TABS.into_iter().skip(1) {
            if window.tab_page(name).is_none() {
                continue;
            }
            window.select_tab(name);
            wait_for_frames(window, 4);
            wait_until("the tab to be laid out", || {
                shown_labels(window).iter().all(|label| label.height() > 0)
            });
            look(format!("{kind} {name}"));
        }
    });
    eprintln!("one line of text: {lines:?}");
    let first = lines[0].1;
    let others: Vec<_> = lines.iter().filter(|(_, line)| *line != first).collect();
    assert!(
        others.is_empty(),
        "a line is {first} pixels high on every window: {others:?}"
    );

    // Folder Options keeps its own size: the browser window's text here,
    // or its own where the skin gives it one.
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let options = PropertiesWindow::new("Folder Options", None, Some(&test.window));
    options.add_css_class("ox-folder-options");
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.append(&gtk::Label::new(Some("Open File Explorer to:")));
    options.add_tab("general", "General", &page);
    options.present();
    wait_for_frames(&options, 6);
    let (size, _) = text_size_and_line(&shown_labels(&options)[0]);
    let browser = test.window.pango_context().font_description().expect("a font");
    let browser = f64::from(browser.size()) / f64::from(gtk::pango::SCALE);
    let own = (size - browser).abs() < 0.01 || (size - 11.0).abs() < 0.01;
    assert!(own, "Folder Options keeps its own size: {size} pixels");
    options.close();
}

/// Gives the shared skin its text size back however a test ends.
struct TextSizeGuard(crate::text_size::TextSize);

impl Drop for TextSizeGuard {
    fn drop(&mut self) {
        crate::test_support::harness::skin().set_text_size(self.0);
    }
}

/// A group box's title sits centred on the box's top line, as Windows
/// draws it, at every text size: the lift follows the title's height, so
/// the title neither hangs below the line at 200 % nor floats above it at
/// 80 %.
///
/// parity: PROP-001
#[gtk::test]
fn group_titles_sit_on_the_box_line_at_every_text_size() {
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Holiday 2025")).expect("a folder");
    let test = TestWindow::open(&fixture.uri());
    let skin = crate::test_support::harness::skin();
    let before = TextSizeGuard(skin.text_size());
    test.select_named("Holiday 2025");
    let window = properties_of_selection(&test, "Holiday 2025 Properties");
    window.select_tab("customize");
    // The Customize page fills its groups after it is shown.
    let groups = || -> Vec<gtk::Frame> {
        descendants::<gtk::Frame>(&window)
            .into_iter()
            .filter(|frame| frame.is_mapped() && frame.has_css_class("properties-group"))
            .collect()
    };
    crate::test_support::harness::wait_until("Customize's three group boxes", || groups().len() == 3);
    let mut misplaced = Vec::new();
    for percent in ox_core::settings::TEXT_SIZES {
        skin.set_text_size(crate::text_size::TextSize::from_percent(percent));
        wait_for_frames(&window, 4);
        let groups = groups();
        assert_eq!(groups.len(), 3, "{percent}%: Customize's three group boxes");
        for frame in groups {
            let title = frame.label_widget().expect("a title");
            let line = frame.compute_bounds(&window).expect("the box").y();
            let bounds = title.compute_bounds(&window).expect("the title");
            let centre = bounds.y() + bounds.height() / 2.0;
            // The lift is in em, and a font's line is a different share
            // of its em: centred to a pixel in Noto Sans, it sits up to
            // 3 pixels high at 200 % in DejaVu Sans (the distribution
            // CI's font). A sixth of the title's height still lets the
            // line through its middle, and still catches a fixed lift,
            // which is 8 pixels off at 200 %.
            if (centre - line).abs() > bounds.height() / 6.0 {
                misplaced.push(format!(
                    "{percent}%: {:?} centred at {centre}, line at {line}",
                    frame.label()
                ));
            }
        }
    }
    drop(before);
    window.close();
    assert!(misplaced.is_empty(), "titles off the line: {misplaced:?}");
}

/// Every kind of Properties, light and dark, for review side by side with
/// `OX_NATIVE_CAPTURE_DIR` (and `GDK_SCALE=2`):
/// `properties-size-{kind}-{light,dark}.png`.
///
/// parity: PROP-001
#[gtk::test]
fn every_kind_of_properties_size_is_captured() {
    let _theme = ThemeGuard::keep();
    for theme in ["light", "dark"] {
        every_kind(Some(theme), &mut |kind, window| {
            capture_dialog(window, &format!("properties-size-{kind}-{theme}.png"));
        });
    }
}

/// A window built on the Properties window that is not an item's
/// Properties, as Folder Options and the Security tab's dialogs are,
/// keeps its own size: it takes its content's height, not every item's
/// Properties' fixed one, and a stylesheet that gives its notebook a
/// margin of its own, as Folder Options' does, does not add a second
/// margin to the tab area's and widen it.
///
/// parity: PROP-001
#[gtk::test]
fn other_windows_on_the_properties_window_keep_their_own_size() {
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Short")).expect("a folder");
    let test = TestWindow::open(&fixture.uri());
    test.select_named("Short");
    let folder = properties_of_selection(&test, "Short Properties");
    let width = shown_width(&folder);
    let sheet_height = folder.height();
    folder.close();

    // Folder Options' rule at the end of the Properties stylesheet, where
    // it gives the notebook its own margin, as the skin would load it.
    let style = gtk::CssProvider::new();
    style.load_from_string(&format!(
        "{}\n.ox-folder-options notebook.properties-notebook {{ margin: 6px 8px 0 8px; }}",
        include_str!("../../../resources/skin/properties.css")
    ));
    let display = gtk::gdk::Display::default().expect("a display");
    gtk::style_context_add_provider_for_display(&display, &style, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    let options = PropertiesWindow::new("Folder Options", None, Some(&test.window));
    options.add_css_class("ox-folder-options");
    for label in ["General", "View", "Search"] {
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&gtk::Label::new(Some(label)));
        options.add_tab(&label.to_lowercase(), label, &page);
    }
    options.present();
    wait_for_frames(&options, 6);
    let (shown_width, shown_height) = (options.width(), options.height());
    options.close();
    gtk::style_context_remove_provider_for_display(&display, &style);

    // Folder Options' own margin is narrower than Properties': one
    // margin around the tabs, never the notebook's and the tab area's.
    assert!(
        shown_width <= width,
        "one margin around the tabs, not two: {shown_width} wide, Properties {width}"
    );
    assert!(
        shown_height < sheet_height,
        "it takes its content's height ({shown_height}), not Properties' ({sheet_height})"
    );
}

/// A lone tab shown, as Security's Edit... shows its Security tab, stays
/// selected when it is clicked: it is in no group of tabs to keep it on.
///
/// parity: PROP-001
#[gtk::test]
fn a_lone_tab_stays_selected_when_clicked() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let dialog = PropertiesWindow::new("Permissions for Short", None, Some(&test.window));
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    dialog.add_tab("security", "Security", &page);
    dialog.show_single_tab();
    dialog.present();
    wait_for_frames(&dialog, 4);
    let tab = dialog.tab_buttons().remove(0);
    assert!(tab.is_active(), "the tab is selected");
    tab.emit_clicked();
    assert!(tab.is_active(), "a click leaves it selected");
    dialog.close();
}

/// How many tabs each row of `window`'s tabs holds, top to bottom. The
/// tab shown stands a little taller than its row, so tabs whose tops are
/// within a few pixels share a row.
fn tab_rows(window: &PropertiesWindow) -> Vec<usize> {
    let mut tops: Vec<f32> = window
        .tab_buttons()
        .iter()
        .filter(|tab| tab.is_visible())
        .filter_map(|tab| tab.compute_bounds(window))
        .map(|bounds| bounds.y())
        .collect();
    tops.sort_by(f32::total_cmp);
    let mut rows: Vec<(f32, usize)> = Vec::new();
    for top in tops {
        match rows.last_mut() {
            Some((first, count)) if top - *first < 8.0 => *count += 1,
            _ => rows.push((top, 1)),
        }
    }
    rows.into_iter().map(|(_, count)| count).collect()
}

/// A Properties window with Windows' seven drive tabs (General, Tools,
/// Hardware, Sharing, Security, Previous Versions, Quota), too many for
/// one row at Windows' width.
fn seven_tab_properties(test: &TestWindow) -> PropertiesWindow {
    let window = PropertiesWindow::new("Data (D:) Properties", None, Some(&test.window));
    window.hold_sheet_size();
    for label in [
        "General",
        "Tools",
        "Hardware",
        "Sharing",
        "Security",
        "Previous Versions",
        "Quota",
    ] {
        let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page.append(&gtk::Label::new(Some(label)));
        window.add_tab(&label.to_lowercase(), label, &page);
    }
    window.present();
    wait_for_frames(&window, 6);
    window
}

/// Tabs too many for one row wrap as Windows' multi-row tabs do: the
/// rows share the tabs evenly, each row is stretched to the full width,
/// never one tab alone on a row, and the row of the tab shown sits next
/// to the page; the window keeps Windows' width.
///
/// parity: PROP-001
#[gtk::test]
fn wrapped_tabs_share_the_rows_evenly() {
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Short")).expect("a folder");
    let test = TestWindow::open(&fixture.uri());
    test.select_named("Short");
    let folder = properties_of_selection(&test, "Short Properties");
    let width = shown_width(&folder);
    folder.close();

    let window = seven_tab_properties(&test);
    assert_eq!(window.width(), width, "the width stays");
    // As Windows' C: drive: Security, Previous Versions and Quota behind,
    // General, Tools, Hardware and Sharing in front, next to the page.
    assert_eq!(tab_rows(&window), [3, 4], "the rows share the tabs evenly");
    // Every row reaches both edges of the row of tabs.
    let tabs = window.tab_buttons();
    let row_area = tabs[0].parent().expect("the row of tabs");
    let row_width = f32::from(i16::try_from(row_area.width()).expect("a row's width"));
    let mut lefts = 0;
    let mut rights = 0;
    for bounds in tabs.iter().filter_map(|tab| tab.compute_bounds(&row_area)) {
        lefts += usize::from(bounds.x() <= 0.0);
        rights += usize::from(bounds.x() + bounds.width() >= row_width - 1.0);
    }
    assert_eq!((lefts, rights), (2, 2), "each row is stretched to the full width");

    // Showing Quota, on the other row, brings its row next to the page.
    let general_top = |window: &PropertiesWindow| {
        window.tab_buttons()[0]
            .compute_bounds(window)
            .expect("bounds")
            .y()
    };
    let before = general_top(&window);
    tabs[6].set_active(true);
    wait_for_frames(&window, 4);
    assert!(general_top(&window) < before - 8.0, "General's row moves up");
    window.close();
}

/// The row of tabs is one stop of the Tab key, on the tab shown, which
/// screen readers hear as the selected tab of a tab list; Left, Right,
/// Home and End move between tabs, and Ctrl+Page Down and Ctrl+Tab show
/// the next one from anywhere in the window.
///
/// parity: PROP-001
#[gtk::test]
fn the_tab_row_is_one_stop_and_moves_with_the_keyboard() {
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Short")).expect("a folder");
    let test = TestWindow::open(&fixture.uri());
    test.select_named("Short");
    let window = properties_of_selection(&test, "Short Properties");
    general(&window);
    let tabs = window.tab_buttons();
    assert_eq!(window.tab_labels()[0], "General");
    assert!(tabs[0].has_focus(), "the tab shown has the keyboard on opening");
    assert_eq!(tabs[0].accessible_role(), gtk::AccessibleRole::Tab);
    let focusable: Vec<bool> = tabs.iter().map(WidgetExt::is_focusable).collect();
    assert_eq!(
        focusable.iter().filter(|stop| **stop).count(),
        1,
        "one stop: {focusable:?}"
    );

    let strip = tabs[0].parent().expect("the row of tabs");
    assert_eq!(strip.accessible_role(), gtk::AccessibleRole::TabList);
    let press_with = |key: gtk::gdk::Key, modifiers: gtk::gdk::ModifierType| {
        let keys = strip
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(Result::ok)
            .find_map(|controller| controller.downcast::<gtk::EventControllerKey>().ok())
            .expect("the row's keys");
        keys.emit_by_name::<bool>("key-pressed", &[&key, &0_u32, &modifiers])
    };
    let press = |key: gtk::gdk::Key| press_with(key, gtk::gdk::ModifierType::empty());
    // Caps Lock on still moves between tabs.
    press_with(gtk::gdk::Key::Right, gtk::gdk::ModifierType::LOCK_MASK);
    assert_eq!(window.selected_tab().as_deref(), Some("sharing"));
    assert!(tabs[1].has_focus() && tabs[1].is_active());
    press(gtk::gdk::Key::End);
    assert_eq!(window.selected_tab().as_deref(), Some("customize"));
    press(gtk::gdk::Key::Home);
    assert_eq!(window.selected_tab().as_deref(), Some("general"));
    press(gtk::gdk::Key::Left);
    assert_eq!(
        window.selected_tab().as_deref(),
        Some("customize"),
        "round from the first"
    );

    let shortcut = |keyval: gtk::gdk::Key| {
        let shortcuts: Vec<gtk::Shortcut> = window
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(Result::ok)
            .filter_map(|controller| controller.downcast::<gtk::ShortcutController>().ok())
            .flat_map(|controller| {
                controller
                    .iter::<glib::Object>()
                    .filter_map(Result::ok)
                    .filter_map(|item| item.downcast::<gtk::Shortcut>().ok())
                    .collect::<Vec<_>>()
            })
            .collect();
        let found = shortcuts
            .into_iter()
            .find(|shortcut| {
                shortcut
                    .trigger()
                    .and_downcast::<gtk::KeyvalTrigger>()
                    .is_some_and(|trigger| {
                        trigger.keyval() == keyval
                            && trigger.modifiers() == gtk::gdk::ModifierType::CONTROL_MASK
                    })
            })
            .expect("a Ctrl shortcut");
        found
            .action()
            .expect("an action")
            .activate(gtk::ShortcutActionFlags::empty(), &window, None);
    };
    shortcut(gtk::gdk::Key::Page_Down);
    assert_eq!(
        window.selected_tab().as_deref(),
        Some("general"),
        "round from the last"
    );
    shortcut(gtk::gdk::Key::Tab);
    assert_eq!(window.selected_tab().as_deref(), Some("sharing"));

    // A tab clicked is shown and takes the keyboard, the only stop.
    let last = tabs.last().expect("a last tab");
    last.emit_clicked();
    assert_eq!(window.selected_tab().as_deref(), Some("customize"));
    assert!(last.has_focus(), "the tab clicked has the keyboard");
    assert!(!tabs[1].is_focusable(), "the tab left is no stop");
    window.close();
}

/// Ctrl+1 to Ctrl+9 show the tab of that number from anywhere in the
/// window, as in Windows' dialogs (Microsoft's "Move to that tab
/// number"); a number with no tab does nothing.
///
/// parity: PROP-001, CMD-039
#[gtk::test]
fn ctrl_and_a_number_show_that_tab_of_properties() {
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Short")).expect("a folder");
    let test = TestWindow::open(&fixture.uri());
    test.select_named("Short");
    let window = properties_of_selection(&test, "Short Properties");
    general(&window);
    let count = window.tab_labels().len();
    let press = |keyval: gtk::gdk::Key| {
        let shortcuts: Vec<gtk::Shortcut> = window
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(Result::ok)
            .filter_map(|controller| controller.downcast::<gtk::ShortcutController>().ok())
            .flat_map(|controller| {
                controller
                    .iter::<glib::Object>()
                    .filter_map(Result::ok)
                    .filter_map(|item| item.downcast::<gtk::Shortcut>().ok())
                    .collect::<Vec<_>>()
            })
            .collect();
        let found = shortcuts
            .into_iter()
            .find(|shortcut| {
                shortcut
                    .trigger()
                    .and_downcast::<gtk::KeyvalTrigger>()
                    .is_some_and(|trigger| {
                        trigger.keyval() == keyval
                            && trigger.modifiers() == gtk::gdk::ModifierType::CONTROL_MASK
                    })
            })
            .expect("a Ctrl shortcut for the number");
        found
            .action()
            .expect("an action")
            .activate(gtk::ShortcutActionFlags::empty(), &window, None);
    };

    press(gtk::gdk::Key::_2);
    assert_eq!(window.selected_tab().as_deref(), Some("sharing"), "Ctrl+2");
    press(gtk::gdk::Key::_1);
    assert_eq!(window.selected_tab().as_deref(), Some("general"), "Ctrl+1");
    assert!(count < 9, "fewer than nine tabs: {count}");
    press(gtk::gdk::Key::_9);
    assert_eq!(
        window.selected_tab().as_deref(),
        Some("general"),
        "no ninth tab, nothing changes"
    );
    window.close();
}

/// General of a folder, a file, several items, the system drive, another
/// drive (when the computer has one) and seven tabs in two rows, light and
/// dark, for review with `OX_NATIVE_CAPTURE_DIR` (and `GDK_SCALE=2`):
/// `properties-kind-{folder,file,several,drive,other-drive,wrapped}-{light,dark}.png`.
///
/// parity: PROP-001
#[gtk::test]
fn every_kind_of_properties_is_captured() {
    let _theme = ThemeGuard::keep();
    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Holiday 2025")).expect("a folder");
    fs::write(fixture.path("Packing list.txt"), "fictional").expect("a file");
    let test = TestWindow::open(&fixture.uri());
    for theme in ["light", "dark"] {
        test.activate("theme", Some(theme));
        test.select_named("Holiday 2025");
        let folder = properties_of_selection(&test, "Holiday 2025 Properties");
        shown_width(&folder);
        capture_dialog(&folder, &format!("properties-kind-folder-{theme}.png"));
        folder.close();
        test.select_named("Packing list.txt");
        let file = properties_of_selection(&test, "Packing list Properties");
        shown_width(&file);
        capture_dialog(&file, &format!("properties-kind-file-{theme}.png"));
        file.close();
        let several = properties_of_two(&test, "Holiday 2025", "Packing list.txt");
        wait_for_frames(&several, 6);
        capture_dialog(&several, &format!("properties-kind-several-{theme}.png"));
        several.close();
        test.activate("properties-of", Some("file:///"));
        let drive = test.wait_for_properties("Local Disk Properties");
        crate::test_support::harness::wait_until("the drive's details", || {
            super::item_dialogs::value_after(&drive, "Type:").is_some()
        });
        wait_for_frames(&drive, 6);
        capture_dialog(&drive, &format!("properties-kind-drive-{theme}.png"));
        drive.close();
        if let Some(uri) = other_drive() {
            let other = drive_properties(&test, &uri);
            capture_dialog(&other, &format!("properties-kind-other-drive-{theme}.png"));
            other.close();
        }
        let wrapped = seven_tab_properties(&test);
        capture_dialog(&wrapped, &format!("properties-kind-wrapped-{theme}.png"));
        wrapped.close();
    }
}
