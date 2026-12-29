// SPDX-License-Identifier: AGPL-3.0-only
//! The navigation pane keeps the rows a change leaves as they are: after
//! any change it looks and acts as a pane made anew, and a large folder
//! expanded in it does not make every change slow.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::location::file_uri;
use ox_core::settings::PreferencesUpdate;

use crate::icons::ArtImage;
use crate::test_support::atspi::{AtSpi, Heard};
use crate::test_support::harness::{descendants, wait_for_frames, wait_until, Fixture, TestWindow};
use crate::volumes::{MountControls, VolumeKind, VolumeRow, VolumeState};
use crate::window::sidebar::Sidebar;
use crate::window::widget_tree::children;

/// The drive `label` mounted at `uri`, or still to be mounted without one.
fn drive(label: &str, uri: Option<&str>) -> VolumeRow {
    VolumeRow {
        label: label.to_owned(),
        kind: VolumeKind::Drive,
        state: match uri {
            Some(uri) => VolumeState::Mounted {
                uri: uri.to_owned(),
                controls: MountControls {
                    can_eject: true,
                    ..MountControls::UNMOUNTABLE
                },
            },
            None => VolumeState::Mountable { id: label.to_owned() },
        },
    }
}

fn show_drives(test: &TestWindow, drives: Vec<VolumeRow>) {
    test.window.imp().volumes.replace(drives);
    test.window.render_places();
}

/// What `widget` and all in it show and do, one line each.
fn describe(widget: &gtk::Widget, depth: usize, lines: &mut Vec<String>) {
    // An overlay marks the edges its child is at once it is laid out.
    let is_edge = |class: &String| ["left", "right", "top", "bottom"].contains(&class.as_str());
    let mut classes: Vec<String> = widget.css_classes().iter().map(ToString::to_string).collect();
    classes.retain(|class| !is_edge(class));
    classes.sort();
    let mut line = vec![format!(
        "{:depth$}{} {classes:?} visible={} selected={} margin={} tooltip={:?}",
        "",
        widget.type_(),
        widget.get_visible(),
        widget.state_flags().contains(gtk::StateFlags::SELECTED),
        widget.margin_start(),
        widget.tooltip_text(),
    )];
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        line.push(format!("text={:?}", label.text()));
    }
    if let Some(image) = widget.downcast_ref::<gtk::Image>() {
        line.push(format!("icon={:?} {}", image.icon_name(), image.pixel_size()));
    }
    if let Some(art) = widget.downcast_ref::<ArtImage>() {
        line.push(format!("art={:?}", art.art()));
    }
    if let Some(actionable) = widget.dynamic_cast_ref::<gtk::Actionable>() {
        let target = actionable.action_target_value().map(|target| target.print(true));
        line.push(format!("action={:?} {target:?}", actionable.action_name()));
    }
    if let Some(row) = widget.downcast_ref::<gtk::ListBoxRow>() {
        line.push(format!(
            "divider={} selectable={}",
            row.header().is_some(),
            row.is_selectable()
        ));
    }
    lines.push(line.join(" "));
    for child in children(widget) {
        describe(&child, depth + 1, lines);
    }
}

fn described(sidebar: &Sidebar) -> Vec<String> {
    let mut lines = Vec::new();
    for row in children(sidebar.list()).filter(ObjectExt::is::<gtk::ListBoxRow>) {
        describe(&row, 0, &mut lines);
    }
    lines
}

/// Checks that the pane shows what one made anew shows, once both know how
/// full the drives are. GTK moves the keyboard to another row when its own
/// went, and with `highlight_moved` the highlight with it, as an arrow key
/// does; then the location's is highlighted again first.
fn check_against_a_new_pane(test: &TestWindow, after: &str, highlight_moved: bool) {
    let sidebar = test.window.sidebar();
    let bars = |sidebar: &Sidebar| descendants::<gtk::ProgressBar>(sidebar.list()).len();
    let new = RefCell::new(sidebar.made_anew());
    wait_until(&format!("the drives' capacities after {after}"), || {
        // What was changed before can arrive while this waits.
        if !new.borrow().is_to_show_as(sidebar) {
            new.replace(sidebar.made_anew());
        }
        let shows_bars = test
            .context
            .settings_data()
            .preferences
            .more_navigation_pane_items;
        bars(sidebar) == bars(&new.borrow()) && (bars(sidebar) > 0 || !shows_bars)
    });
    if let Some(uri) = test.window.current_uri().filter(|_| highlight_moved) {
        sidebar.select(&uri);
    }
    let (shown, wanted) = (described(sidebar), described(&new.borrow()));
    let differs = shown
        .iter()
        .zip(&wanted)
        .position(|(shown, wanted)| shown != wanted);
    if let Some(at) = differs {
        panic!("after {after}, line {at}: {}\nis not: {}", shown[at], wanted[at]);
    }
    assert_eq!(shown.len(), wanted.len(), "after {after}");
}

/// A small deterministic generator (xorshift).
struct Seeds(u64);

impl Seeds {
    fn below(&mut self, count: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % count as u64).expect("below a small count")
    }

    fn pick<'a>(&mut self, names: &[&'a str]) -> &'a str {
        names[self.below(names.len())]
    }
}

/// Renames the folder `name` in `root` to its other name and back.
fn rename(root: &Path, name: &str) {
    let (plain, renamed) = (root.join(name), root.join(format!("{name} (old)")));
    let (from, to) = if plain.exists() {
        (plain, renamed)
    } else {
        (renamed, plain)
    };
    fs::rename(from, to).expect("the folder is renamed");
}

/// Any sequence of folders expanded and collapsed, pins, renamed folders,
/// drives that come and go, sections collapsed and hidden and settings
/// leaves the pane as one made anew from what it shows, row for row: names,
/// icons, chevrons, eject buttons, capacity bars, dividers, what is
/// highlighted, dimmed or hidden, and what each row does. The keyboard
/// stays where it was.
/// `OX_PANE_STEPS` and `OX_PANE_SEED` run other and longer sequences.
///
/// parity: SIDE-033, SIDE-001
#[gtk::test]
fn after_any_changes_the_kept_rows_are_as_new_ones() {
    let number = |name: &str| std::env::var(name).ok().and_then(|value| value.parse().ok());
    let steps = number("OX_PANE_STEPS").unwrap_or(60);
    let mut seeds = Seeds(number("OX_PANE_SEED").unwrap_or(0x5EED_2026));
    let drives = [Fixture::empty(), Fixture::empty()];
    let folders = ["Alpha", "Beta", "Delta", "Gamma"];
    for root in &drives {
        for name in folders {
            fs::create_dir(root.path(name)).expect("fixture folder");
        }
        for name in ["Alpha/Inner/Deep", "Gamma/Inner"] {
            fs::create_dir_all(root.path(name)).expect("fixture folders");
        }
    }
    let shown = Fixture::standard();
    let test = TestWindow::open(&shown.uri());
    let mut mounted = [true, true];
    for step in 0..usize::try_from(steps).expect("a small count") {
        let root = &drives[seeds.below(2)];
        let name = seeds.pick(&folders);
        let uri = file_uri(&root.path(name));
        let toggle = |uri: &str| test.activate("toggle-folder", Some(uri));
        let change = seeds.below(14);
        // The keyboard is on some row in view while it changes. A folder
        // read again (6) takes its rows away first, and the keyboard.
        let rows: Vec<gtk::ListBoxRow> = rows(&test).into_iter().filter(WidgetExt::is_mapped).collect();
        let row = &rows[seeds.below(rows.len())];
        let focused = (change != 6 && row.grab_focus()).then(|| {
            let index = usize::try_from(row.index()).expect("a row of the pane");
            test.window.sidebar().entries_for_tests().swap_remove(index)
        });
        let lost_the_keyboard = || {
            let row = focused
                .as_ref()
                .map(|entry| test.window.sidebar().row_in_place_of(entry));
            !row.flatten().is_some_and(|row| row.is_mapped())
        };
        let keeps_the_keyboard = |after: &str| {
            let row = focused
                .as_ref()
                .and_then(|entry| test.window.sidebar().row_in_place_of(entry));
            if let Some(row) = row.filter(gtk::ListBoxRow::is_mapped) {
                assert!(row.has_focus(), "after {after}: {:?}", row.index());
            }
        };
        match change {
            0 | 1 => toggle(&root.uri()),
            2 => toggle(&uri),
            3 => toggle(&file_uri(&root.path("Alpha/Inner"))),
            4 => test.activate("pin-location", Some(&uri)),
            5 => test.activate("unpin", Some(&uri)),
            6 => {
                rename(root.root(), name);
                toggle(&root.uri());
                toggle(&root.uri());
            }
            7 | 8 => {
                let which = seeds.below(2);
                mounted[which] = !mounted[which];
                let rows = drives.iter().zip(["STICK", "DISC"]).zip(mounted);
                let mut rows: Vec<VolumeRow> = rows
                    .filter(|(_, mounted)| *mounted || step % 2 == 0)
                    .map(|((root, label), mounted)| drive(label, mounted.then(|| root.uri()).as_deref()))
                    .collect();
                if step % 3 == 0 {
                    rows.reverse();
                }
                show_drives(&test, rows);
            }
            9 => test.activate(
                "toggle-sidebar-section",
                Some(seeds.pick(&["thisPc", "network", "tags"])),
            ),
            10 => {
                let hide = ["hide-section", "show-section"][step % 2];
                test.activate(hide, Some(seeds.pick(&["network", "quickAccess", "recent"])));
            }
            11 => test.activate("sidebar-show-all", None),
            12 => test.change_preferences(&PreferencesUpdate {
                more_navigation_pane_items: Some(seeds.below(3) > 0),
                colour_tags: Some(seeds.below(2) == 0),
                ..PreferencesUpdate::default()
            }),
            _ => test.activate("sidebar-icon-size", Some(seeds.pick(&["0", "0", "32"]))),
        }
        // At once, and after what the change started has arrived.
        let after = format!("step {step}, change {change}");
        keeps_the_keyboard(&after);
        check_against_a_new_pane(&test, &after, lost_the_keyboard());
        if step % 2 == 0 {
            test.wait_for_saves();
            wait_until("the listings", || !test.window.lists_pane_folders());
            keeps_the_keyboard(&format!("{after}, settled"));
            check_against_a_new_pane(&test, &format!("{after}, settled"), lost_the_keyboard());
        }
    }
}

/// The rows, in order.
fn rows(test: &TestWindow) -> Vec<gtk::ListBoxRow> {
    children(test.window.sidebar().list())
        .filter_map(|child| child.downcast().ok())
        .collect()
}

/// A drive with `count` folders expanded in the pane, every other one with
/// a folder inside.
fn large_drive(test: &TestWindow, count: usize) -> Fixture {
    let stick = Fixture::empty();
    for number in 0..count {
        let folder = stick.path(&format!("Folder {number:03}"));
        fs::create_dir(&folder).expect("fixture folder");
        if number % 2 == 0 {
            fs::create_dir(folder.join("Inner")).expect("fixture folder");
        }
    }
    show_drives(test, vec![drive("STICK", Some(&stick.uri()))]);
    test.activate("toggle-folder", Some(&stick.uri()));
    wait_until("the folders", || !test.window.lists_pane_folders());
    wait_for_frames(&test.window, 3);
    stick
}

/// With many folders listed, each change makes only the rows that changed:
/// a folder expanded or collapsed, a pin, a drive that appears.
///
/// parity: SIDE-033, PERF-001
#[gtk::test]
fn a_change_makes_only_the_rows_that_changed() {
    let shown = Fixture::standard();
    let test = TestWindow::open(&shown.uri());
    let stick = large_drive(&test, 60);
    let other = Fixture::empty();
    let made_by = |change: &dyn Fn(), done: &dyn Fn(&[String]) -> bool| {
        let before = rows(&test);
        change();
        wait_until("the change", || {
            !test.window.lists_pane_folders() && done(&test.window.sidebar().labels())
        });
        rows(&test).iter().filter(|row| !before.contains(row)).count()
    };
    let has = |label: &'static str| move |labels: &[String]| labels.iter().any(|shown| shown == label);
    let lacks = |label: &'static str| move |labels: &[String]| !labels.iter().any(|shown| shown == label);
    let folder = file_uri(&stick.path("Folder 030"));
    let toggle = || test.activate("toggle-folder", Some(&folder));
    let documents = file_uri(&shown.path("Documents"));

    // The one inside the folder; the folder's own turns its chevron.
    assert_eq!(made_by(&toggle, &has("Inner")), 1);
    assert_eq!(made_by(&toggle, &lacks("Inner")), 0);
    let pin = || test.activate("pin-location", Some(&file_uri(&stick.path("Folder 001"))));
    let pinned = |labels: &[String]| labels.iter().filter(|label| *label == "Folder 001").count() == 2;
    assert_eq!(made_by(&pin, &pinned), 1);
    let both = || {
        show_drives(
            &test,
            vec![
                drive("DISC", Some(&other.uri())),
                drive("STICK", Some(&stick.uri())),
            ],
        );
    };
    assert_eq!(made_by(&both, &has("DISC")), 1);
    let go = || test.show(&documents);
    assert_eq!(made_by(&go, &has("DISC")), 0, "another folder shown");
}

/// The keyboard, the scroll position and what a screen reader hears stay
/// with a folder's row while a drive appears above it and another folder
/// opens, and the row still opens its own folder.
///
/// parity: SIDE-033, ACC-001
#[gtk::test]
fn a_kept_row_keeps_the_keyboard_and_its_place_and_opens_its_folder() {
    let shown = Fixture::standard();
    let test = TestWindow::open(&shown.uri());
    let stick = large_drive(&test, 60);
    let other = Fixture::empty();
    let sidebar = test.window.sidebar();
    sidebar.focus_row_for_tests("Folder 041");
    wait_for_frames(&test.window, 3);
    let focused = sidebar.list().focus_child().expect("a focused row");
    let scroller = sidebar
        .list()
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
        .expect("the pane scrolls");
    // The pane glides to the row.
    let glide = Cell::new(-1.0);
    let since = Cell::new(Instant::now());
    wait_until("the pane to stand still", || {
        let value = scroller.vadjustment().value();
        if (glide.replace(value) - value).abs() > 0.0 {
            since.set(Instant::now());
        }
        value > 0.0 && since.get().elapsed() > Duration::from_millis(300)
    });
    let scrolled = scroller.vadjustment().value();

    show_drives(
        &test,
        vec![
            drive("DISC", Some(&other.uri())),
            drive("STICK", Some(&stick.uri())),
        ],
    );
    test.activate("toggle-folder", Some(&file_uri(&stick.path("Folder 050"))));
    wait_until("the folder inside", || {
        !test.window.lists_pane_folders() && sidebar.labels().contains(&"Inner".to_owned())
    });
    wait_for_frames(&test.window, 3);

    assert!(
        (scroller.vadjustment().value() - scrolled).abs() < 1.0,
        "{scrolled} to {}",
        scroller.vadjustment().value()
    );
    assert_eq!(sidebar.list().focus_child().as_ref(), Some(&focused));
    assert!(focused.has_focus());
    if let Some(bus) = AtSpi::connect(&test.window) {
        // Each row's name, description, states and level, in order.
        let heard = || -> Vec<Heard> {
            let everything = bus.everything().into_iter();
            everything.filter(|heard| heard.role == "tree item").collect()
        };
        let kept = heard();
        let names: Vec<&str> = kept.iter().map(|heard| heard.name.as_str()).collect();
        let shown = sidebar.labels_shown();
        assert!(
            names.windows(shown.len()).any(|names| names == shown),
            "{names:?}"
        );
        for size in ["32", "0"] {
            test.activate("sidebar-icon-size", Some(size));
            wait_for_frames(&test.window, 3);
        }
        assert_eq!(kept, heard(), "as every row made anew");
    }
    let focused = sidebar.list().focus_child().expect("a focused row");
    let row = focused.downcast::<gtk::ListBoxRow>().expect("a row");
    row.emit_activate();
    let folder = file_uri(&stick.path("Folder 041"));
    wait_until("the row's folder", || {
        test.window.current_uri().as_deref() == Some(folder.as_str())
    });
}
