// SPDX-License-Identifier: AGPL-3.0-only
//! Listing folders: order, filters, reloads that keep the view, the folder
//! watch and failures.

use std::cell::Cell;
use std::fs;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::panes_layout::save_expandable_folders;
use crate::folder_view::item::FileItem;
use crate::locations::Page;
use crate::test_support::file_entry;
use crate::test_support::harness::{
    descendants, settle, wait_for, wait_for_frames, wait_until, Fixture, TestWindow, STANDARD_NAMES,
    WAIT_LIMIT,
};
use crate::window::folder_pane::{FolderView, PanePage};
use crate::window::listing_state::ListingState;
use crate::window::session::{Direction, TabPlacement};
use crate::window::slow_delay::APPEARANCE_DELAY;

/// A folder long enough to scroll in a 810-pixel window.
const LONG_FOLDER: usize = 300;

/// Runs the main loop while `window` animates and every frame takes longer
/// than the screen shows it, until `ended` or for `most` frames. The next
/// frame is then always due, so the main loop has no quiet moment.
fn with_slow_frames(window: &impl IsA<gtk::Widget>, most: u32, ended: impl Fn() -> bool) -> bool {
    const SLOW_FRAME: Duration = Duration::from_millis(30);
    let frames = Rc::new(Cell::new(0));
    let drawn = Rc::clone(&frames);
    let slow = window.add_tick_callback(move |_, _| {
        std::thread::sleep(SLOW_FRAME);
        drawn.set(drawn.get() + 1);
        gtk::glib::ControlFlow::Continue
    });
    while !ended() && frames.get() < most {
        gtk::glib::MainContext::default().iteration(true);
    }
    slow.remove();
    ended()
}

/// True when a scroll position moved less than one row, as GTK keeps the
/// view anchored to an item rather than to a pixel offset.
fn keeps_position(position: f64, before: f64) -> bool {
    const ROW_HEIGHT: f64 = 40.0;
    (position - before).abs() < ROW_HEIGHT
}

/// Selects and focuses the last item, scrolls it into view and returns the
/// scroll position once it settles.
fn scroll_to_the_end(test: &TestWindow) -> f64 {
    let pane = test.window.folder_pane();
    let last = pane.model().n_items() - 1;
    pane.model().select_only(last);
    pane.focus_view();
    pane.reveal(last);
    wait_until("the view to scroll", || pane.scroll_position() > 0.0);
    wait_for(Duration::from_millis(100));
    pane.scroll_position()
}

/// What the folder pane showed while a reload ran.
#[derive(Debug)]
struct ReloadObservation {
    /// The empty (or loading) page replaced the rows at some point.
    showed_empty_page: bool,
    /// The fewest items the view held.
    fewest_items: u32,
}

/// Runs the main loop until the active tab is listed, watching the pane.
fn observe_reload(test: &TestWindow) -> ReloadObservation {
    let pane = test.window.folder_pane();
    let fewest_items = Rc::new(Cell::new(pane.model().n_items()));
    let fewest = Rc::clone(&fewest_items);
    let handler = pane
        .model()
        .sorted()
        .connect_items_changed(move |model, _, _, _| {
            fewest.set(fewest.get().min(model.n_items()));
        });
    let mut showed_empty_page = false;
    let deadline = Instant::now() + Duration::from_secs(8);
    while test.window.is_loading() {
        assert!(Instant::now() < deadline, "the reload did not finish");
        settle();
        showed_empty_page |= pane.page() == Some(PanePage::Empty);
    }
    pane.model().sorted().disconnect(handler);
    ReloadObservation {
        showed_empty_page,
        fewest_items: fewest_items.get(),
    }
}

/// parity: VIEW-015
#[gtk::test]
fn folders_come_first_then_names_in_natural_order() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    assert_eq!(test.window.load_error(), None);
    assert_eq!(
        test.names(),
        STANDARD_NAMES,
        "the hidden .private file stays hidden"
    );
}

/// Rows show while the folder is still being listed, and a selection made
/// among them is kept when the listing ends.
///
/// parity: PERF-002
#[gtk::test]
fn a_selection_made_while_listing_survives_the_end_of_the_listing() {
    let fixture = Fixture::standard();
    let test = TestWindow::without_tabs();
    let selected_while_listing = Rc::new(Cell::new(false));
    let selected = Rc::clone(&selected_while_listing);
    let window = test.window.downgrade();
    let model = test.window.folder_model().sorted().clone();
    model.connect_items_changed(move |_, _, _, _| {
        let Some(window) = window.upgrade() else { return };
        let listing = window.is_loading() && window.folder_model().n_items() > 1;
        if listing && !selected.get() {
            selected.set(true);
            window.folder_model().select_only(1);
        }
    });
    test.show(&fixture.uri());
    assert!(
        selected_while_listing.get(),
        "the selection was made before the listing ended"
    );
    assert_eq!(test.selected_names(), ["Notes 2.txt"]);
}

/// On a computer that draws a frame slower than the screen shows it, a tab
/// that animates while it is listed still settles, and goes back to where
/// it was scrolled.
///
/// parity: VIEW-068, NAV-008
#[gtk::test]
fn a_folder_settles_although_every_frame_is_late() {
    /// Many times the frames a listing takes to settle.
    const MOST_FRAMES: u32 = 150;
    let fixture = Fixture::with_files(LONG_FOLDER);
    let elsewhere = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let scrolled = scroll_to_the_end(&test);
    let window = &test.window;
    window.navigate(&elsewhere.uri()).expect("valid folder");
    test.wait_for_listing("the other folder");

    window.go_history(Direction::Backward);
    let settled = with_slow_frames(window, MOST_FRAMES, || !window.is_loading());
    assert!(settled, "still loading after {MOST_FRAMES} frames");
    assert!(!window.address_bar().has_css_class("loading"));
    assert_eq!(test.names().len(), LONG_FOLDER);
    let returned = with_slow_frames(window, MOST_FRAMES, || {
        keeps_position(window.folder_pane().scroll_position(), scrolled)
    });
    assert!(returned, "the view did not return to where it was");
    assert_eq!(test.selected_names(), ["file 0299.txt"]);
}

/// parity: NAV-013, NAV-014, SEL-015
#[gtk::test]
fn refresh_keeps_the_rows_scroll_position_focus_and_selection() {
    let fixture = Fixture::with_files(LONG_FOLDER);
    let test = TestWindow::open(&fixture.uri());
    let scrolled = scroll_to_the_end(&test);
    let selected = test.selected_names();
    let focused_item = test.window.folder_model().selected_items()[0].clone();
    test.window.refresh();
    let reload = observe_reload(&test);
    let pane = test.window.folder_pane();
    assert!(
        !reload.showed_empty_page,
        "the rows stay on screen while reloading"
    );
    assert_eq!(
        reload.fewest_items,
        u32::try_from(LONG_FOLDER).expect("small count")
    );
    assert!(
        keeps_position(pane.scroll_position(), scrolled),
        "the view keeps its scroll position"
    );
    assert_eq!(test.selected_names(), selected);
    let item_after = test.window.folder_model().selected_items()[0].clone();
    assert_eq!(item_after, focused_item, "unchanged rows keep their item objects");
    assert!(pane.view_has_focus(), "keyboard focus stays in the folder view");
}

/// parity: NAV-014
#[gtk::test]
fn a_reload_keeps_the_selected_items_that_still_exist() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let selected = [fixture.uri_of("Notes 2.txt"), fixture.uri_of("Résumé.txt")];
    test.window.folder_model().select_uris(&selected);
    fs::remove_file(fixture.path("Notes 2.txt")).expect("fixture file");

    test.window.refresh();
    test.wait_for_listing("the reload");

    assert_eq!(test.selected_names(), ["Résumé.txt"]);
}

/// parity: VIEW-055
#[gtk::test]
fn a_change_on_disk_is_listed_and_keeps_the_scroll_position() {
    let fixture = Fixture::with_files(LONG_FOLDER);
    let test = TestWindow::open(&fixture.uri());
    let scrolled = scroll_to_the_end(&test);
    fixture.write("new download.txt");
    wait_until("the folder watch to list the new file", || {
        test.names().contains(&"new download.txt".to_owned())
    });
    let pane = test.window.folder_pane();
    assert!(
        keeps_position(pane.scroll_position(), scrolled),
        "the view keeps its scroll position"
    );
    assert_eq!(test.selected_names(), ["file 0299.txt"]);
}

/// A folder that never stops changing is listed while it changes. Its new
/// files come above the row in view, which stays there, selected and with
/// the keyboard.
///
/// parity: VIEW-055
#[gtk::test]
fn a_folder_that_keeps_changing_is_listed_and_keeps_the_view() {
    let fixture = Fixture::with_files(LONG_FOLDER);
    let test = TestWindow::open(&fixture.uri());
    scroll_to_the_end(&test);
    let folder = fixture.path("");
    let written = Rc::new(Cell::new(0_u32));
    let writes = Rc::clone(&written);
    let writer = gtk::glib::timeout_add_local(Duration::from_millis(20), move || {
        writes.set(writes.get() + 1);
        fs::write(folder.join(format!("build {:05}.o", writes.get())), b"").expect("fixture file");
        gtk::glib::ControlFlow::Continue
    });
    let listed = || {
        test.names()
            .iter()
            .filter(|name| name.starts_with("build "))
            .count()
    };
    wait_until("the first new files", || listed() > 0);
    let first = listed();
    wait_until("more of them", || listed() > first);
    writer.remove();

    let pane = test.window.folder_pane();
    assert_eq!(test.selected_names(), ["file 0299.txt"]);
    let selected = pane.model().first_selected().expect("the selected row");
    assert!(pane.shows_whole_item(selected), "the row stays in view");
    assert!(pane.view_has_focus(), "keyboard focus stays in the folder view");
    let all = usize::try_from(written.get()).expect("a small count");
    wait_until("the last of them once it settles", || listed() == all);
}

/// A folder expanded in place has other dates once something in it
/// changes, so its row gives way to a new one as the folder around it is
/// listed again. It stays open all the same, with the folder expanded
/// inside it, and the item in view, selected and with the keyboard, stays.
///
/// parity: VIEW-035, VIEW-055
#[gtk::test]
fn folders_expanded_in_place_stay_so_when_they_change() {
    let fixture = Fixture::with_files(LONG_FOLDER);
    let outer = fixture.path("Documents");
    let inner = outer.join("Reports");
    fs::create_dir_all(&inner).expect("fixture folders");
    for number in 0..LONG_FOLDER {
        fs::write(inner.join(format!("page {number:04}.txt")), b"x").expect("fixture file");
    }
    let test = TestWindow::open(&fixture.uri());
    save_expandable_folders(&test, true);
    let pane = test.window.folder_pane();
    let model = pane.model();
    let tree = model.tree();
    wait_until("folders to expand in place", || tree.is_expandable());
    tree.set_expanded(&tree.row(0).expect("Documents"), true);
    wait_until("Reports to be listed", || test.names()[1] == "Reports");
    tree.set_expanded(&tree.row(1).expect("Reports"), true);
    let all = u32::try_from(2 * LONG_FOLDER + 2).expect("a small count");
    wait_until("its pages", || model.n_items() == all);
    let page = test.position_of("page 0200.txt");
    model.select_only(page);
    pane.focus_view();
    pane.reveal(page);
    wait_for_frames(&test.window, 5);
    let before = pane.scroll_position();
    assert!(before > 0.0, "the page is far down");

    let folder = tree.row(0).expect("Documents");
    let long_ago = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    for folder in [&inner, &outer] {
        let folder = fs::File::open(folder).expect("a folder");
        folder.set_modified(long_ago).expect("another date");
    }
    fs::remove_file(inner.join("page 0299.txt")).expect("a page goes");
    fixture.write("zebra.txt");
    wait_until("the new file and the page's end", || {
        let names = test.names();
        names.last().is_some_and(|name| name == "zebra.txt") && !names.contains(&"page 0299.txt".to_owned())
    });
    wait_for_frames(&test.window, 5);

    assert_ne!(tree.row(0).as_ref(), Some(&folder), "Documents has a new row");
    assert_eq!(model.n_items(), all, "both folders are open");
    assert_eq!(test.selected_names(), ["page 0200.txt"]);
    assert!(pane.view_has_focus(), "keyboard focus stays in the folder view");
    let after = pane.scroll_position();
    assert!(keeps_position(after, before), "from {before} to {after}");
}

/// parity: VIEW-055, SEL-031
#[gtk::test]
fn a_name_being_typed_goes_on_when_the_folder_is_listed_again() {
    let fixture = Fixture::with_files(LONG_FOLDER);
    let test = TestWindow::open(&fixture.uri());
    let id = test.active_tab().expect("one tab");
    test.window.type_text("file 00");
    fixture.write("new download.txt");
    test.window.folder_changed(id);
    assert!(test.window.is_loading(), "the folder is listed again");
    test.window.type_text("42");
    assert_eq!(test.selected_names(), ["file 0042.txt"]);
}

/// Navigating starts a folder at the top without a selection; Back and
/// Forward return to where the view was, as in Dolphin.
///
/// parity: NAV-015, NAV-008, SEL-015
#[gtk::test]
fn navigating_starts_at_the_top_and_back_returns_to_where_the_view_was() {
    let fixture = Fixture::with_files(LONG_FOLDER);
    // Long enough to scroll too, so a carried-over position would show.
    let other = Fixture::with_files(100);
    let test = TestWindow::open(&fixture.uri());
    let scrolled = scroll_to_the_end(&test);
    let pane = test.window.folder_pane();
    test.window.navigate(&other.uri()).expect("valid folder");
    test.wait_for_listing("another long folder");
    assert!(pane.scroll_position() < 1.0);
    assert!(test.selected_names().is_empty());

    test.window.go_history(Direction::Backward);
    test.wait_for_listing("the first folder again");

    wait_until("the scroll position of the first visit", || {
        keeps_position(pane.scroll_position(), scrolled)
    });
    assert_eq!(test.selected_names(), ["file 0299.txt"]);
}

#[gtk::test]
fn the_folder_watch_survives_a_reload() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let watch_id = |test: &TestWindow| {
        let session = test.window.imp().session.borrow();
        let tab = session.active().expect("one tab");
        tab.watch.as_ref().map(crate::folder_view::watch::Watch::id)
    };
    let before = watch_id(&test);
    assert!(before.is_some(), "the folder is watched");
    test.window.refresh();
    assert!(test.window.is_loading(), "the reload is still running");
    assert_eq!(watch_id(&test), before, "a reload keeps the same watch");
    test.wait_for_listing("the reload");
    assert_eq!(watch_id(&test), before);
}

/// parity: VIEW-055
#[gtk::test]
fn a_change_seen_while_listing_lists_the_folder_once_more() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let id = test.active_tab().expect("one tab");
    test.window.refresh();
    fixture.write("late change.txt");
    test.window.folder_changed(id);
    let pending = test
        .window
        .imp()
        .session
        .borrow()
        .tab(id)
        .is_some_and(|tab| tab.listing_state.has_pending_reload());
    assert!(pending, "a change during a listing waits for it to finish");
    wait_until("the second listing", || {
        test.names().contains(&"late change.txt".to_owned()) && !test.window.is_loading()
    });
}

/// parity: NAV-016
#[gtk::test]
fn a_superseded_listing_cannot_fill_the_tab() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("valid folder");
    test.window.navigate(&fixture.uri()).expect("valid folder");
    test.wait_for_listing("the latest navigation");
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    assert_eq!(test.names(), STANDARD_NAMES);
}

/// parity: NAV-039
#[gtk::test]
fn a_folder_removed_while_shown_gives_way_to_the_nearest_existing_folder() {
    let fixture = Fixture::standard();
    fs::create_dir_all(fixture.path("Documents/Letters/2026")).expect("fixture subfolders");
    let test = TestWindow::open(&fixture.uri_of("Documents/Letters/2026"));

    fs::remove_dir_all(fixture.path("Documents/Letters")).expect("the fixture folder is removable");
    test.activate("refresh", None);

    wait_until("the nearest existing folder", || {
        test.window.current_uri() == Some(fixture.uri_of("Documents")) && !test.window.is_loading()
    });
    let removed = fixture.path("Documents/Letters/2026").display().to_string();
    let warning = format!("Current location changed, {removed} is no longer accessible.");
    assert_eq!(test.window.shown_message().as_str(), warning);
    assert_eq!(test.window.load_error(), None);
}

/// parity: NAV-035, VIEW-047
#[gtk::test]
fn a_missing_folder_says_it_is_unavailable_and_offers_try_again() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    assert!(test.window.navigate("https://example.invalid").is_err());
    assert_eq!(
        test.window.current_uri(),
        Some(fixture.uri()),
        "a refused address changes nothing"
    );
    let missing = fixture.path("Missing folder");
    test.window
        .navigate(missing.to_str().expect("fixture paths are UTF-8"))
        .expect("a missing folder is still a valid address");
    test.wait_for_listing("the failed listing");
    assert!(test.window.load_error().is_some());
    let pane = test.window.folder_pane();
    assert_eq!(pane.page(), Some(PanePage::Empty));
    assert_eq!(pane.empty_page().title(), "This location is unavailable");
    assert!(
        pane.empty_page().offers_try_again(),
        "a visible Try again button runs win.refresh"
    );
    fs::create_dir(&missing).expect("the folder appears");
    test.activate("refresh", None);
    test.wait_for_listing("the retried listing");
    assert_eq!(test.window.load_error(), None);
    assert_eq!(
        pane.page(),
        Some(PanePage::Listing),
        "an empty folder keeps its list"
    );
    assert!(pane.shows_empty_note());
}

/// Whether the app's settings hold `shown` for hidden files, which every
/// window takes up after each save.
fn holds_hidden(test: &TestWindow, shown: bool) -> bool {
    test.context.settings_data().preferences.show_hidden == shown
}

/// parity: SRCH-003, VIEW-023
#[gtk::test]
fn the_filter_and_hidden_files_change_what_is_listed_until_the_folder_changes() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.activate("hidden", None);
    assert!(test.names().contains(&".private".to_owned()));
    // Every finished save has the windows take up the saved preferences,
    // so the first toggle's save, finishing after the second toggle, would
    // show hidden files again for a moment. Once each choice is held, no
    // earlier save is left to finish.
    wait_until("hidden files to be held", || holds_hidden(&test, true));
    test.activate("hidden", None);
    wait_until("hidden files to be held off", || holds_hidden(&test, false));
    let search = test.window.search_box().entry();
    search.set_text("notes 10");
    wait_until("the name filter", || test.names() == ["Notes 10.txt"]);
    test.window
        .navigate(&fixture.uri_of("Documents"))
        .expect("valid folder");
    test.wait_for_listing("the empty subfolder");
    assert!(test.names().is_empty());
    test.window.go_history(Direction::Backward);
    test.wait_for_listing("history back");
    assert_eq!(test.names(), STANDARD_NAMES);
    assert_eq!(
        search.text().as_str(),
        "",
        "moving to another folder clears the filter"
    );
}

/// The rows the details view has built for its items.
fn built_rows(test: &TestWindow) -> usize {
    let view = test.window.folder_pane().details().column_view().clone();
    let widgets = descendants::<gtk::Widget>(&view);
    widgets.iter().filter(|widget| widget.css_name() == "row").count()
}

/// Most rows the details view may build for any folder: GTK keeps about
/// 200 recycled rows around the visible part of a list.
const MOST_BUILT_ROWS: usize = 300;

/// A folder of 10,001 files builds rows only around what is on screen, at
/// the top and after scrolling to the end, as the web list kept a bounded
/// number of DOM rows.
///
/// parity: PERF-001
#[gtk::test]
fn a_huge_folder_builds_rows_only_for_the_visible_part() {
    let fixture = Fixture::with_files(10_001);
    let test = TestWindow::open(&fixture.uri());
    assert_eq!(test.window.folder_model().n_items(), 10_001);
    wait_for_frames(&test.window, 2);
    let at_top = built_rows(&test);
    scroll_to_the_end(&test);
    wait_for_frames(&test.window, 2);
    let at_end = built_rows(&test);
    assert!(
        at_top > 0 && at_top < MOST_BUILT_ROWS,
        "{at_top} rows built at the top"
    );
    assert!(at_end < MOST_BUILT_ROWS, "{at_end} rows built at the end");
}

#[gtk::test]
fn only_the_visible_view_holds_the_model() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let pane = test.window.folder_pane();
    assert!(pane.details().shows_items());
    assert!(
        !pane.icon_view().shows_items(),
        "the hidden icon view builds no tiles"
    );
    test.activate("view", Some("large"));
    assert_eq!(
        pane.view(),
        FolderView::Icons(crate::folder_view::grid::IconSize::LARGE)
    );
    assert!(
        !pane.details().shows_items(),
        "the hidden details view builds no rows"
    );
    assert!(pane.icon_view().shows_items());
    assert!(
        pane.icon_view().grid().max_columns() < 64,
        "the tile budget follows the width"
    );
    test.activate("view", Some("details"));
    assert!(pane.details().shows_items());
    assert!(
        !pane.icon_view().shows_items(),
        "switching back detaches the icon view"
    );
}

/// Checks, until the active tab's listing ends, that the pane never says
/// "Loading": a listing keeps the page `listing_page`, and "Working on
/// it..." and the status bar's "Loading…" wait for a slow listing.
fn assert_no_loading_state(test: &TestWindow, what: &str, listing_page: PanePage) {
    let pane = test.window.folder_pane();
    let started = Instant::now();
    loop {
        settle();
        let fast = started.elapsed() < APPEARANCE_DELAY;
        let (count, _) = test.window.status_bar().texts();
        if fast {
            assert!(
                !count.contains("Loading"),
                "the status bar said {count:?} for {what}"
            );
            assert_ne!(
                pane.shown_note_text().as_deref(),
                Some("Working on it..."),
                "a fast listing said it was working"
            );
        }
        if !test.window.is_loading() {
            return;
        }
        assert_eq!(pane.page(), Some(listing_page), "{what} swapped the page");
        assert!(started.elapsed() < WAIT_LIMIT, "timed out listing {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Moving between folders and landing pages never says "Loading": a fast
/// listing keeps the blank list with no page swap, no "Working on it..."
/// and no "Loading…" in the status bar, and listing an empty folder again
/// keeps its note (see `slow_delay.rs`), as Windows Explorer and Dolphin
/// do.
///
/// parity: VIEW-047
#[gtk::test]
fn switching_pages_never_flashes_a_loading_state() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let pane = test.window.folder_pane();
    let empty = Fixture::empty();
    let stops = [
        Page::ThisPc.uri().to_owned(),
        fixture.uri(),
        Page::Network.uri().to_owned(),
        empty.uri(),
        Page::Settings.uri().to_owned(),
        fixture.uri(),
    ];
    for stop in stops {
        test.window
            .navigate(&stop)
            .expect("every stop is a valid address");
        assert_no_loading_state(&test, &stop, PanePage::Listing);
    }
    test.window.navigate(&empty.uri()).expect("a folder");
    test.wait_for_listing("the empty folder");
    assert_eq!(
        pane.page(),
        Some(PanePage::Listing),
        "an empty folder keeps its list"
    );
    assert!(pane.shows_empty_note());
    test.window.refresh();
    assert!(test.window.is_loading(), "F5 lists the folder again");
    assert!(pane.shows_empty_note(), "the note stays while it is listed again");
    assert_no_loading_state(&test, "F5 in the empty folder", PanePage::Listing);
    assert_eq!(pane.page(), Some(PanePage::Listing));
    assert!(pane.shows_empty_note());
}

/// A tab whose reload is still running shows its own rows when it comes
/// back to the front, not the empty page of the tab shown meanwhile.
///
/// parity: VIEW-047
#[gtk::test]
fn a_reloading_tab_shows_its_rows_after_an_empty_tab() {
    let fixture = Fixture::standard();
    let empty = Fixture::empty();
    let test = TestWindow::open(&fixture.uri());
    // The pane on screen: each tab keeps its own (pane_pool.rs).
    let pane = || test.window.folder_pane();
    let rows_tab = test.active_tab().expect("one tab");
    test.window
        .open_tab(&empty.uri(), TabPlacement::Background)
        .expect("a tab on the empty folder");
    let empty_tab = {
        let session = test.window.imp().session.borrow();
        session.tabs().last().expect("two tabs").id
    };
    // A reload that never ends, as on a slow share after F5.
    set_active_listing(
        &test,
        ListingState::Listing {
            listed_before: true,
            reload_pending: false,
        },
    );
    test.window
        .imp()
        .session
        .borrow_mut()
        .active_mut()
        .expect("a tab")
        .reloading = true;

    test.activate_tab(empty_tab);
    test.wait_for_listing("the empty folder");
    let empty_note = pane().shows_empty_note();
    test.activate_tab(rows_tab);

    assert!(empty_note, "the empty tab says it is empty");
    assert_eq!(pane().page(), Some(PanePage::Listing));
    assert!(!pane().shows_empty_note(), "the tab with rows does not");
    assert_eq!(test.names(), STANDARD_NAMES);
}

/// A listing that runs past the delay says "Loading…" in the status bar
/// until it ends; the address bar shows its progress all along, and
/// nothing runs over the items (VIEW-068).
///
/// parity: VIEW-047, VIEW-050
#[gtk::test]
fn a_slow_listing_says_loading() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    // A listing that never ends: the tab stays in its listing state.
    set_active_listing(
        &test,
        ListingState::Listing {
            listed_before: true,
            reload_pending: false,
        },
    );
    // The delay counts from inside the update.
    let started = Instant::now();
    test.window.update_content();
    assert!(test.window.address_bar().has_css_class("loading"));
    wait_until("Loading…", || {
        test.window.status_bar().texts().0.ends_with(" · Loading…")
    });
    assert!(
        started.elapsed() >= APPEARANCE_DELAY,
        "Loading… waited for the delay"
    );

    set_active_listing(&test, ListingState::Listed);
    test.window.update_content();
    assert!(!test.window.address_bar().has_css_class("loading"));
    let (count, _) = test.window.status_bar().texts();
    assert!(!count.contains("Loading"), "the status bar said {count:?}");
}

/// Puts the active tab of `test` in `state`.
fn set_active_listing(test: &TestWindow, state: ListingState) {
    let mut session = test.window.imp().session.borrow_mut();
    session.active_mut().expect("an active tab").listing_state = state;
}

/// A folder on this computer that may not be read keeps the tab where it
/// was, as Windows 11 does: "Location is not available" says "<path> is
/// not accessible. Access is denied." in a message box with one OK and
/// nothing under Details, and the folder is not in the history. Tests run as a normal
/// user: root reads the folder anyway.
///
/// parity: VIEW-047
#[gtk::test]
fn a_folder_that_may_not_be_read_keeps_the_tab_where_it_was() {
    use std::os::unix::fs::PermissionsExt;

    /// Gives the folder its permissions back, also when the test fails, so
    /// the fixture can be removed.
    struct Unlock(std::path::PathBuf);
    impl Drop for Unlock {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
    }

    let fixture = Fixture::standard();
    fs::create_dir(fixture.path("Private")).expect("a folder");
    let _unlock = Unlock(fixture.path("Private"));
    fs::set_permissions(fixture.path("Private"), fs::Permissions::from_mode(0o000)).expect("mode");
    if fs::read_dir(fixture.path("Private")).is_ok() {
        return; // Running as root, which reads anything.
    }
    let test = TestWindow::open(&fixture.uri());
    test.wait_for_listing("the fixture");

    test.window
        .navigate(&fixture.uri_of("Private"))
        .expect("a folder");

    let dialog = super::file_ops_support::open_dialog(&test);
    assert_eq!(dialog.title_text(), "Location is not available");
    assert!(
        dialog
            .message_text()
            .ends_with("Private is not accessible.\n\nAccess is denied."),
        "{}",
        dialog.message_text()
    );
    assert!(
        descendants::<gtk::Expander>(&dialog).is_empty(),
        "no Details: the message is the system's error already"
    );
    assert!(
        dialog.has_css_class("message-box"),
        "Windows' message box, with its icon"
    );
    assert_eq!(dialog.button_labels(), ["OK"]);
    dialog.press("OK");
    super::file_ops_support::wait_for_no_dialog(&test);
    assert_eq!(test.window.current_uri(), Some(fixture.uri()));
    wait_until("the folder's items", || {
        test.names().iter().any(|name| name == "Notes 2.txt")
    });
    let session = test.window.imp().session.borrow();
    let tab = session.active().expect("a tab");
    assert!(!tab.history.can_go_forward(), "the folder is not in the history");
    assert!(tab.error.is_none(), "no unavailable page");
}

/// A folder with no hidden items lists without a filter, also after a
/// folder with hidden items was shown in the same tab, so looking its items
/// up costs no search of GTK's filter bitset.
///
/// parity: PERF-004
#[gtk::test]
fn a_folder_without_hidden_items_is_shown_unfiltered() {
    let with_hidden = Fixture::standard();
    let without = Fixture::with_files(3);
    let test = TestWindow::open(&with_hidden.uri());
    let model = test.window.folder_model();
    assert!(model.is_filtering(), "the hidden .private file is left out");
    assert_eq!(test.names(), STANDARD_NAMES);

    test.window.navigate(&without.uri()).expect("a listed folder");
    test.wait_for_listing("the folder of 3 files");
    assert_eq!(model.n_items(), 3);
    assert!(!model.is_filtering());

    test.activate("back", None);
    test.wait_for_listing("the folder with a hidden file");
    assert_eq!(test.names(), STANDARD_NAMES);
}

/// Dragging the scroll bar far down draws the files there, in every view
/// and also right after the view was shown first, when its first file took
/// the keyboard before GTK had laid the view out.
///
/// parity: VIEW-001
#[gtk::test]
fn a_jump_down_a_long_list_draws_the_files_there() {
    use crate::folder_view::grid::IconSize;

    let fixture = Fixture::with_files(501);
    for view in [
        FolderView::Details,
        FolderView::Icons(IconSize::EXTRA_LARGE),
        FolderView::Icons(IconSize::LARGE),
        FolderView::Icons(IconSize::SMALL),
        FolderView::Tiles,
        FolderView::Content,
        FolderView::Compact,
    ] {
        // A new window: only a view's first layout went wrong.
        let test = TestWindow::open(&fixture.uri());
        test.window.show_view(view);
        wait_for(Duration::from_millis(400));
        let pane = test.window.folder_pane();
        let (rows, adjustment) = if view == FolderView::Details {
            let list = descendants::<gtk::ListView>(pane.details().column_view()).remove(0);
            (list.upcast::<gtk::Widget>(), pane.details().vadjustment())
        } else {
            let icons = pane.icon_view();
            (icons.grid().clone().upcast(), icons.scroll_adjustment())
        };
        adjustment.set_value(adjustment.upper() / 2.0);
        wait_for_frames(&test.window, 6);
        let first_drawn = std::iter::successors(rows.first_child(), WidgetExt::next_sibling)
            .filter(|row| row.is_child_visible() && row.height() > 0)
            .find_map(|row| pane.owners().position_holding(&pane.view_widget(), row));
        assert!(
            first_drawn.is_some_and(|position| position > 100),
            "{view:?} draws the files in the middle: {first_drawn:?}"
        );
    }
}

/// Back to a folder left scrolled down with nothing selected gives its
/// first file the keyboard, which GTK follows to the top, and puts the
/// list back where it was: the files there are drawn, not a blank list.
///
/// parity: NAV-008
#[gtk::test]
fn back_draws_the_files_where_the_list_was_left() {
    let fixture = Fixture::with_files(501);
    let other = Fixture::with_files(LONG_FOLDER);
    for view in ["details", "large"] {
        let test = TestWindow::open(&fixture.uri());
        test.activate("view", Some(view));
        wait_for(Duration::from_millis(300));
        let pane = test.window.folder_pane();
        let adjustment = match pane.view() {
            FolderView::Details => pane.details().vadjustment(),
            _ => pane.icon_view().scroll_adjustment(),
        };
        adjustment.set_value(adjustment.upper() / 2.0);
        wait_for_frames(&test.window, 4);
        let left = pane.positions_shown();
        assert!(left.iter().all(|position| *position > 50), "{view}: {left:?}");

        // Whether the keyboard or the position came first varied.
        for time in 1..=4 {
            test.window.navigate(&other.uri()).expect("valid folder");
            test.wait_for_listing("the other folder");
            test.window.go_history(Direction::Backward);
            test.wait_for_listing("the first folder again");
            wait_for(Duration::from_millis(400));
            let shown = pane.positions_shown();
            assert!(
                shown.iter().any(|position| left.contains(position)),
                "{view}, time {time}: left at {left:?}, drawn {shown:?}"
            );
        }
    }
}

/// A folder gone back to is put where it was left while its files still
/// come in: the rest of them, told while the list is at its top, has the
/// top kept too, and the two never undo each other's position without end,
/// which froze the app.
///
/// parity: NAV-008, VIEW-001
#[gtk::test]
fn files_that_come_in_while_a_position_is_put_back_do_not_freeze_the_list() {
    // Kept to the end: the window leaves a folder that is deleted.
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let pane = test.window.folder_pane();
    for view in ["details", "large"] {
        test.activate("view", Some(view));
        wait_for(Duration::from_millis(200));
        let items: Vec<FileItem> = (0..500)
            .map(|number| FileItem::new(file_entry(&format!("file {number:04}.txt"))))
            .collect();
        let store = gtk::gio::ListStore::new::<FileItem>();
        store.append(&items[0]);
        pane.model().set_store(Some(&store));
        wait_for_frames(&test.window, 4);

        pane.restore_scroll_position(3000.0);
        store.splice(1, 0, &items[1..]);

        wait_until("the list to be where it was left", || {
            (pane.scroll_position() - 3000.0).abs() < 1.0
        });
        wait_for_frames(&test.window, 6);
        assert!(
            !pane.positions_shown().is_empty(),
            "{view}: the files there are drawn"
        );
    }
}

/// Two positions put back in quick succession, as when Back is pressed twice:
/// the list ends at the second one, however its files come in, although the
/// first still watches the layouts.
///
/// parity: NAV-008, VIEW-001
#[gtk::test]
fn a_position_put_back_right_after_another_is_kept_while_the_files_come_in() {
    // Kept to the end: the window leaves a folder that is deleted.
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let pane = test.window.folder_pane();
    test.activate("view", Some("details"));
    wait_for(Duration::from_millis(200));
    let items: Vec<FileItem> = (0..700)
        .map(|number| FileItem::new(file_entry(&format!("file {number:04}.txt"))))
        .collect();
    let store = gtk::gio::ListStore::new::<FileItem>();
    store.extend_from_slice(&items[..60]);
    pane.model().set_store(Some(&store));
    wait_for_frames(&test.window, 4);

    pane.restore_scroll_position(500.0);
    wait_for_frames(&test.window, 1);
    pane.restore_scroll_position(12_000.0);
    for end in [200, 350, 700] {
        wait_for_frames(&test.window, 2);
        store.extend_from_slice(&items[store.n_items() as usize..end]);
    }

    wait_until("the list to be where the second one says", || {
        (pane.scroll_position() - 12_000.0).abs() < 1.0
    });
}
