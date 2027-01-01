// SPDX-License-Identifier: AGPL-3.0-only
//! The real mouse wheel over the lists (VIEW-077): a notch moves whole
//! rows, or a column of List, and one then starts at the view's edge.

use std::time::Duration;

use gtk::prelude::*;
use ox_core::settings::PreferencesUpdate;

use super::properties_width::TextSizeGuard;
use super::right_drag::PROBE;
use crate::folder_view::grid::IconSize;
use crate::test_support::harness::{descendants, wait_for, wait_for_frames, wait_until, Fixture, TestWindow};
use crate::test_support::pointer::{screen_point, Button, Pointer};
use crate::text_size::TextSize;
use crate::window::folder_pane::FolderView;
use crate::window::session::Direction;

/// A folder's list under the pointer.
struct Wheel {
    test: TestWindow,
    pointer: Pointer,
}

/// What stands at the edge a list starts at.
#[derive(Debug, Clone, PartialEq)]
struct Edge {
    /// Pixels between the edge and the start of the row across it.
    off: f64,
    /// The item that row starts with, unless it is a heading.
    item: Option<u32>,
    /// How many items the row holds.
    items: u32,
    /// How long the row is along the scroll.
    length: f64,
}

impl Wheel {
    /// `fixture`'s folder shown as `view`, the pointer over its list.
    fn over(fixture: &Fixture, view: FolderView) -> Self {
        let test = TestWindow::open(&fixture.uri());
        let mut wheel = Self {
            test,
            pointer: Pointer::connect(),
        };
        wheel.show(view);
        wheel
    }

    fn show(&mut self, view: FolderView) {
        self.test.window.show_view(view);
        // The list is as long as all the items make it only a few frames
        // after its first rows are drawn.
        let mut lengths = vec![-1.0];
        while lengths.len() < 4 || !lengths.ends_with(&[self.adjustment().upper(); 3]) {
            wait_for(Duration::from_millis(30));
            wait_for_frames(&self.test.window, 4);
            lengths.push(self.adjustment().upper());
            assert!(lengths.len() < 200, "{view:?} settles");
        }
        let area = self.area();
        let middle = (f64::from(area.width()) / 2.0, f64::from(area.height()) / 2.0);
        let (x, y) = screen_point(&mut self.pointer, &area, middle, PROBE);
        self.pointer.move_to(x, y);
        wait_for_frames(&self.test.window, 2);
    }

    /// The widget whose children are the rows.
    fn area(&self) -> gtk::Widget {
        let pane = self.test.window.folder_pane();
        if pane.view() == FolderView::Details {
            let lists = descendants::<gtk::ListView>(pane.details().column_view());
            lists.into_iter().next().expect("Details has rows").upcast()
        } else {
            pane.icon_view().grid().clone().upcast()
        }
    }

    fn adjustment(&self) -> gtk::Adjustment {
        let pane = self.test.window.folder_pane();
        if pane.view() == FolderView::Details {
            pane.details().vadjustment()
        } else {
            pane.icon_view().scroll_adjustment()
        }
    }

    /// Turns the wheel by `notches`, up when negative, all at once.
    fn turn(&mut self, notches: i32) {
        let button = if notches < 0 {
            Button::WheelUp
        } else {
            Button::WheelDown
        };
        for _ in 0..notches.abs() {
            self.pointer.press(button);
            self.pointer.release(button);
        }
        wait_for(Duration::from_millis(60));
        wait_for_frames(&self.test.window, 4);
    }

    /// The row across the list's edge, once the list has laid out its rows.
    fn edge(&self) -> Edge {
        wait_until("a row on screen", || self.row_at_the_edge().is_some());
        self.row_at_the_edge().expect("a row is on screen")
    }

    fn row_at_the_edge(&self) -> Option<Edge> {
        let (area, pane) = (self.area(), self.test.window.folder_pane());
        let sideways = pane.view() == FolderView::Compact;
        // GTK measures from inside the list's padding, where the end of the
        // row before still shows.
        #[expect(deprecated, reason = "GTK 4.14 offers no other way to read a CSS padding")]
        let padding = area.style_context().padding();
        let padding = f64::from(if sideways { padding.left() } else { padding.top() });
        let view = pane.view_widget();
        let mut rows: Vec<(f64, f64, gtk::Widget)> = Vec::new();
        let mut child = area.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            // GTK lays out only the rows on screen; a menu is no row.
            if !widget.is_child_visible() || widget.is::<gtk::Popover>() {
                continue;
            }
            let bounds = widget.compute_bounds(&area).expect("the row is laid out");
            // GTK's place for a row includes its margin.
            #[expect(deprecated, reason = "GTK 4.14 offers no other way to read a CSS margin")]
            let margin = widget.style_context().margin();
            let (at, length, before, after) = if sideways {
                (bounds.x(), bounds.width(), margin.left(), margin.right())
            } else {
                (bounds.y(), bounds.height(), margin.top(), margin.bottom())
            };
            let start = f64::from(at) - f64::from(before) + padding;
            let length = f64::from(length) + f64::from(before) + f64::from(after);
            rows.push((start, length, widget));
        }
        let start = rows
            .iter()
            .filter(|(start, length, _)| start + length > 0.5)
            .map(|(start, _, _)| *start)
            .min_by(f64::total_cmp)?;
        let mut row = rows.iter().filter(|(at, _, _)| (at - start).abs() < 0.5);
        let items = u32::try_from(row.clone().count()).expect("few items");
        let (_, length, first) = row.next()?;
        Some(Edge {
            off: start,
            item: pane.owners().position_holding(&view, first.clone()),
            items,
            length: *length,
        })
    }
}

/// Asserts that a row starts right at the edge and that its first item is
/// `item`.
fn assert_at(edge: &Edge, item: u32, what: &str) {
    // At the very top the list's padding comes first.
    let starts = item == 0 || edge.off.abs() < 0.5;
    assert!(starts, "{what}: a row starts at the edge: {edge:?}");
    assert_eq!(edge.item, Some(item), "{what}: {edge:?}");
}

const VIEWS: [(FolderView, u32); 8] = [
    (FolderView::Details, 3),
    (FolderView::Icons(IconSize::EXTRA_LARGE), 2),
    (FolderView::Icons(IconSize::LARGE), 3),
    (FolderView::Icons(IconSize::MEDIUM), 3),
    (FolderView::Icons(IconSize::SMALL), 3),
    (FolderView::Tiles, 3),
    (FolderView::Content, 3),
    (FolderView::Compact, 1),
];

/// A notch moves three rows in Details, Large, Medium and Small icons,
/// Tiles and Content, two in Extra large icons and one column sideways in
/// List, in both directions, and quick notches add up. Compact view and
/// larger text do not change that.
///
/// parity: VIEW-077
#[gtk::test]
fn a_notch_moves_whole_rows_in_every_view() {
    let fixture = Fixture::with_files(1500);
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    let skin = crate::test_support::harness::skin();
    let _usual_size = TextSizeGuard(skin.text_size());
    for (compact, text_size) in [(false, 100), (true, 100), (false, 150)] {
        wheel.test.change_preferences(&PreferencesUpdate {
            compact_density: Some(compact),
            ..PreferencesUpdate::default()
        });
        skin.set_text_size(TextSize::from_percent(text_size));
        for (view, rows) in VIEWS {
            wheel.show(view);
            wheel.adjustment().set_value(0.0);
            wait_for_frames(&wheel.test.window, 4);
            let what = format!("{view:?}, Compact view {compact}, text {text_size}%");
            let Edge {
                items, length, off, ..
            } = wheel.edge();
            // Never past what a low window shows.
            let page = wheel.adjustment().page_size();
            let rows = if f64::from(rows) * length > page { 1 } else { rows };
            wheel.turn(1);
            assert_at(&wheel.edge(), rows * items, &what);
            let moved = wheel.adjustment().value();
            assert!(
                (moved - f64::from(rows) * length - off).abs() < 0.5,
                "{what}: {moved} pixels"
            );
            wheel.turn(3);
            assert_at(&wheel.edge(), 4 * rows * items, &format!("{what}, three at once"));
            wheel.turn(-1);
            assert_at(&wheel.edge(), 3 * rows * items, &format!("{what}, back up"));
            wheel.turn(-9);
            assert_at(&wheel.edge(), 0, &format!("{what}, back to the top"));
            assert!(wheel.adjustment().value() < 0.5);
        }
    }
}

/// From the end of the list, where it stops inside a row, the first notch
/// up ends at a row's edge; a notch down at the end stays there.
///
/// parity: VIEW-077
#[gtk::test]
fn the_wheel_leaves_the_end_of_the_list_by_whole_rows() {
    let fixture = Fixture::with_files(501);
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    for (view, rows) in VIEWS {
        wheel.show(view);
        let adjustment = wheel.adjustment();
        // GTK before 4.24 may lose its place at the first scroll of a view
        // that had the keyboard before its first layout, and a jump then
        // shows nothing; a notch is no jump.
        wheel.turn(1);
        for _ in 0..3 {
            adjustment.set_value(adjustment.upper());
            wait_for_frames(&wheel.test.window, 4);
        }
        let end = adjustment.value();
        wheel.turn(2);
        assert!((adjustment.value() - end).abs() < 0.5, "{view:?}: the end stays");
        let last = wheel.edge();
        wheel.turn(-1);
        let edge = wheel.edge();
        assert!(edge.off.abs() < 0.5, "{view:?}: {edge:?}");
        let moved = end - adjustment.value();
        let notch = f64::from(rows) * last.length;
        assert!(
            (moved - notch).abs() <= last.length / 2.0 + 0.5,
            "{view:?}: {moved} of {notch}"
        );
        wheel.turn(1);
        let edge = wheel.edge();
        let at_the_end = adjustment.upper() - adjustment.page_size() - adjustment.value() < 1.0;
        assert!(edge.off.abs() < 0.5 || at_the_end, "{view:?}: {edge:?}");
    }
}

/// A folder's group headings count as rows, though they are taller and, in
/// Compact view, stand further from the row above.
///
/// parity: VIEW-077
#[gtk::test]
fn group_headings_are_rows_to_the_wheel() {
    let fixture = Fixture::empty();
    for letter in ["b", "k", "r"] {
        for number in 0..99 {
            fixture.write(&format!("{letter} {number:02}.txt"));
        }
    }
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    wheel.test.activate("group-by", Some("name"));
    let views = [
        (FolderView::Details, false),
        (FolderView::Icons(IconSize::LARGE), false),
        (FolderView::Icons(IconSize::SMALL), false),
        (FolderView::Compact, false),
        (FolderView::Details, true),
        (FolderView::Tiles, true),
    ];
    for (view, compact) in views {
        wheel.test.change_preferences(&PreferencesUpdate {
            compact_density: Some(compact),
            ..PreferencesUpdate::default()
        });
        wheel.show(view);
        let adjustment = wheel.adjustment();
        adjustment.set_value(0.0);
        wait_for_frames(&wheel.test.window, 4);
        let ends = |adjustment: &gtk::Adjustment| {
            adjustment.value() + adjustment.page_size() >= adjustment.upper() - 1.0
        };
        let mut places = vec![0.0];
        while !ends(&adjustment) {
            wheel.turn(1);
            let edge = wheel.edge();
            assert!(edge.off.abs() < 0.5 || ends(&adjustment), "{view:?}: {edge:?}");
            let before = places.last().copied().expect("a first place");
            assert!(adjustment.value() > before, "{view:?}: the wheel goes on");
            places.push(adjustment.value());
        }
        assert!(places.len() > 2, "{view:?}: the list is long enough");
        while adjustment.value() > 0.5 {
            let before = adjustment.value();
            wheel.turn(-1);
            let edge = wheel.edge();
            let at_the_top = adjustment.value() < 0.5;
            assert!(edge.off.abs() < 0.5 || at_the_top, "{view:?}: {edge:?}");
            assert!(adjustment.value() < before, "{view:?}: the wheel goes back");
        }
    }
}

/// In a folder of 10,000 files, near whose top GTK keeps hardly any row
/// above the view, notches up still end at a row, in one frame.
///
/// parity: VIEW-077
#[gtk::test]
fn the_wheel_goes_up_by_rows_in_a_very_long_list() {
    let fixture = Fixture::with_files(10_000);
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    let small = FolderView::Icons(IconSize::SMALL);
    for (view, rows) in [(FolderView::Details, 3), (small, 3), (FolderView::Compact, 1)] {
        wheel.show(view);
        wheel.adjustment().set_value(0.0);
        wait_for_frames(&wheel.test.window, 4);
        let items = wheel.edge().items;
        wheel.turn(4);
        assert_at(&wheel.edge(), 4 * rows * items, &format!("{view:?} down"));
        for left in (0..4).rev() {
            wheel.pointer.press(Button::WheelUp);
            wheel.pointer.release(Button::WheelUp);
            wait_until("the notch", || {
                let edge = wheel.edge();
                edge.item == Some(left * rows * items) && (left == 0 || edge.off.abs() < 0.5)
            });
        }
    }
}

/// Shift with the wheel still scrolls sideways only, and Home's page
/// scrolls by its rows too.
///
/// parity: VIEW-077
#[gtk::test]
fn home_scrolls_by_rows_and_shift_stays_sideways() {
    let fixture = Fixture::with_files(300);
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    wheel.pointer.hold_key(gtk::gdk::Key::Shift_L);
    wheel.turn(2);
    wheel.pointer.let_go_key(gtk::gdk::Key::Shift_L);
    assert!(wheel.adjustment().value() < 0.5, "Shift with the wheel");

    super::home_page::open_quick_access_on_home(&wheel.test, true);
    for number in 0..40 {
        let name = format!("Folder {number:02}");
        std::fs::create_dir(fixture.path(&name)).expect("fixture folder");
        let uri = fixture.uri_of(&name);
        wheel.test.activate("pin-location", Some(&uri));
        wheel.test.wait_for_saves();
    }
    wheel.test.activate("home", None);
    let page = wheel.test.window.folder_pane().landing().clone();
    let tiles = || descendants::<gtk::FlowBoxChild>(&page);
    wait_until("the Home page with its tiles", || {
        tiles().iter().filter(|tile| tile.is_mapped()).count() >= 40
    });
    wait_for_frames(&wheel.test.window, 4);
    let scroller = page
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
        .expect("the page scrolls");
    let starts_at_the_edge = || {
        tiles().iter().any(|tile| {
            tile.compute_bounds(&scroller)
                .is_some_and(|bounds| (-0.5..8.0).contains(&f64::from(bounds.y())))
        })
    };
    let adjustment = scroller.vadjustment();
    wheel.turn(1);
    let first = adjustment.value();
    assert!(
        first > 0.0 && starts_at_the_edge(),
        "a row of tiles: {first}, {:?}",
        tiles()
            .iter()
            .filter_map(|tile| tile.compute_bounds(&scroller).map(|bounds| bounds.y()))
            .collect::<Vec<_>>()
    );
    wheel.turn(-1);
    assert!(adjustment.value() < 0.5, "back at the top");
}

/// Back returns to the scroll position the folder was left at, and a notch
/// right then, while the list still settles there, counts.
///
/// parity: VIEW-077
#[gtk::test]
fn a_notch_right_after_back_goes_on_from_the_restored_position() {
    let fixture = Fixture::with_files(300);
    let other = Fixture::with_files(100);
    let mut wheel = Wheel::over(&fixture, FolderView::Details);
    wheel.turn(4);
    let left = wheel.adjustment().value();
    let row = wheel.edge().length;
    wheel.test.window.navigate(&other.uri()).expect("valid folder");
    wheel.test.wait_for_listing("another folder");
    assert!(wheel.adjustment().value() < 0.5, "it starts at its top");
    wheel.test.window.go_history(Direction::Backward);
    // As exactly as Back restores it: GTK keeps an item in place, not a
    // pixel.
    wait_until("the position to be restored", || {
        (wheel.adjustment().value() - left).abs() < row
    });
    let restored = wheel.adjustment().value();
    wheel.turn(1);
    // Not taken back while the position is still being restored. Where the
    // list lays its rows out again just then, this notch ends inside a row;
    // the next one meets the edge again.
    wait_for(Duration::from_millis(300));
    let moved = wheel.adjustment().value() - restored;
    assert!(
        moved > row / 2.0 && moved <= 4.0 * row,
        "{moved} pixels on from {restored}"
    );
    wheel.turn(1);
    let edge = wheel.edge();
    assert!(edge.off.abs() < 0.5, "{edge:?}");
}
