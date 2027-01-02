// SPDX-License-Identifier: AGPL-3.0-only
//! The Preview pane (VIEW-070): Windows 11's View > Preview pane, which
//! shows the selection's preview alone in the details pane's place, and
//! which the Details pane replaces, as in Windows.

use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::geometry::laid_out_with_details_pane;
use crate::test_support::harness::{wait_for_frames, wait_until, Fixture, TestWindow};
use crate::window::menu_popover::MenuPopover;
use crate::window::window_action::WindowAction;

/// Whether `action`, a pane toggle, is on.
fn is_on(test: &TestWindow, action: WindowAction) -> bool {
    test.window
        .window_action_state(action)
        .and_then(|state| state.get::<bool>())
        .unwrap_or_default()
}

/// The labels the View menu marks now.
fn view_marks(test: &TestWindow) -> Vec<String> {
    let button = super::support::menu_button_with_class(test, "view-command");
    let menu = button
        .popover()
        .and_downcast::<MenuPopover>()
        .expect("View's menu");
    menu.popup();
    wait_until("the View menu", || menu.is_visible());
    let marked = menu.checked_labels();
    menu.popdown();
    wait_until("the View menu to close", || !menu.is_visible());
    marked
}

/// View > Preview pane shows the preview alone, in the pane the Details
/// pane uses, and closes the Details pane; View > Details pane closes it
/// again. Each has the dot while it is open, and the choice is saved.
///
/// parity: VIEW-070
#[gtk::test]
fn the_preview_pane_and_the_details_pane_take_turns_in_one_pane() {
    let fixture = Fixture::standard();
    let test = laid_out_with_details_pane(&fixture.uri());
    test.select_named("Notes 2.txt");
    let pane = test.window.imp().details_pane.get();
    assert!(pane.is_visible());
    assert!(pane.shows_properties(), "the Details pane lists properties");
    assert!(view_marks(&test).contains(&"Details pane".to_owned()));

    test.activate("preview-pane", None);

    wait_for_frames(&test.window, 2);
    assert!(is_on(&test, WindowAction::PreviewPane));
    assert!(!is_on(&test, WindowAction::DetailsPane));
    assert!(pane.is_visible(), "the same pane");
    assert!(pane.shows_preview(), "with the preview");
    assert!(!pane.shows_properties(), "and nothing else");
    assert_eq!(pane.title_text(), "Preview pane", "its accessible name");
    let marks = view_marks(&test);
    assert!(marks.contains(&"Preview pane".to_owned()), "{marks:?}");
    assert!(!marks.contains(&"Details pane".to_owned()), "{marks:?}");
    wait_until("the choice to be saved", || {
        let saved = test.context.settings_data().preferences;
        saved.preview_pane && !saved.show_details_pane
    });

    test.activate("details-pane", None);

    assert!(is_on(&test, WindowAction::DetailsPane));
    assert!(!is_on(&test, WindowAction::PreviewPane));
    assert!(pane.shows_properties());
    assert_eq!(pane.title_text(), "Details pane");

    test.activate("details-pane", None);
    assert!(!pane.is_visible(), "closing the open pane closes it");
    test.activate("preview-pane", None);
    test.activate("preview-pane", None);
    assert!(!pane.is_visible());
    assert!(!is_on(&test, WindowAction::DetailsPane) && !is_on(&test, WindowAction::PreviewPane));
}

/// A window opens with the pane the user chose last: the Preview pane
/// when it was saved open.
///
/// parity: VIEW-070
#[gtk::test]
fn a_new_window_opens_the_preview_pane_when_it_was_open() {
    let fixture = Fixture::standard();
    let first = TestWindow::open(&fixture.uri());
    first.activate("preview-pane", None);
    wait_until("the choice to be saved", || {
        first.context.settings_data().preferences.preview_pane
    });
    let second = first.open_beside(&fixture.uri());
    assert!(is_on(&second, WindowAction::PreviewPane));
    assert!(!is_on(&second, WindowAction::DetailsPane));
    assert!(!second.window.imp().details_pane.shows_properties());
}

/// A window on `fixture` with the Preview pane open.
fn preview_window(fixture: &Fixture) -> TestWindow {
    let test = laid_out_with_details_pane(&fixture.uri());
    test.activate("preview-pane", None);
    wait_for_frames(&test.window, 2);
    test
}

/// A text preview stands off the pane's edges as the other previews do
/// (a document's pages are 12 pixels in): its text never starts at the
/// pane's top-left corner.
///
/// parity: VIEW-070
#[gtk::test]
fn a_text_preview_has_the_margin_of_the_other_previews() {
    let fixture = Fixture::standard();
    let test = preview_window(&fixture);
    let pane = test.window.imp().details_pane.get();
    test.select_named("Notes 2.txt");
    wait_until("the text", || pane.preview_text().is_some());
    wait_for_frames(&test.window, 3);

    let contents = crate::test_support::harness::descendants::<gtk::Stack>(&pane)
        .into_iter()
        .find(|stack| stack.has_css_class("preview-contents"))
        .expect("the preview's contents");
    let text = crate::test_support::harness::descendants::<gtk::TextView>(&pane)
        .into_iter()
        .find(|view| view.has_css_class("preview-text"))
        .expect("the text preview");
    let bounds = text.compute_bounds(&contents).expect("laid out");
    let (left, top) = (f64::from(bounds.x()), f64::from(bounds.y()));
    let right = f64::from(bounds.x() + bounds.width());
    let room = f64::from(contents.width());
    assert!(
        left >= 12.0 && top >= 12.0,
        "the text box is at ({left}, {top}) in the pane"
    );
    assert!(
        room - right >= 12.0,
        "the text box ends {} px before the pane's edge",
        room - right
    );
}

/// A text file that changes while it is read in the Preview pane, as a log
/// does, stays where the user scrolled to, and shows what changed.
///
/// parity: VIEW-070
#[gtk::test]
fn a_text_preview_stays_where_it_is_when_the_file_changes() {
    let fixture = Fixture::standard();
    let log = fixture.path("server.log");
    let served = "09:30:00 INFO request servéd\n".repeat(2000);
    std::fs::write(&log, format!("started\n{served}")).expect("log");
    let test = preview_window(&fixture);
    let pane = test.window.imp().details_pane.get();
    test.select_named("server.log");
    wait_until("the text", || pane.preview_text().is_some());
    let text = crate::test_support::harness::descendants::<gtk::TextView>(&pane)
        .into_iter()
        .find(|view| view.has_css_class("preview-text"))
        .expect("the text preview");
    let place = text.vadjustment().expect("it scrolls");
    wait_until("the text to be laid out", || place.upper() > 4000.0);
    place.set_value(2000.0);
    wait_for_frames(&test.window, 3);
    let before = place.value();

    let changes = [
        format!("started\n{served}09:31:00 INFO one more\n"),
        format!("started\n{served}"),
        format!("begun\n{served}"),
    ];
    for (seconds, changed) in (1_000_000_000..).zip(changes) {
        std::fs::write(&log, &changed).expect("the log changes");
        let date = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        let file = std::fs::File::options().append(true).open(&log).expect("the log");
        file.set_modified(date).expect("another date");
        wait_until("the changed text", || {
            assert!(
                pane.preview_text().is_some(),
                "the text stays while it is read again"
            );
            pane.preview_text().as_ref() == Some(&changed)
        });
        wait_for_frames(&test.window, 3);
        assert!(
            (place.value() - before).abs() < 2.0,
            "from {before} to {}",
            place.value()
        );
    }

    test.select_named("Notes 2.txt");
    wait_until("the other file", || {
        pane.preview_text()
            .is_some_and(|text| text.starts_with("Synthetic"))
    });
    assert!(place.value() < 1.0, "another file shows from its top");
}

/// The Preview pane shows a text file's text, read-only and in a
/// fixed-width font, and a source file's too; a file larger than the
/// limit shows its beginning only, and a binary file, a ZIP, a folder
/// and several items say "No preview available.", as Windows 11's
/// Preview pane does. Nothing selected says "Select a file to preview.".
///
/// parity: VIEW-070
#[gtk::test]
fn the_preview_pane_shows_text_and_says_when_it_cannot() {
    let fixture = Fixture::standard();
    std::fs::write(fixture.path("main.rs"), "fn main() {\n    println!(\"hi\");\n}\n").expect("source");
    let line = "2026-09-14 09:30:00 INFO request served\n";
    let log = line.repeat(900 * 1024 / line.len());
    std::fs::write(fixture.path("server.log"), &log).expect("log");
    let mut binary = b"MZ\x90\0\x03\0\0\0".to_vec();
    binary.extend((0..4096_u32).map(|n| (n * 7 % 251) as u8));
    std::fs::write(fixture.path("setup.exe"), &binary).expect("binary");
    std::fs::write(fixture.path("Bundle.zip"), b"PK\x03\x04\x14\0\0\0\0\0").expect("zip");
    let wide = "x".repeat(199) + "\n";
    std::fs::write(fixture.path("wide.log"), wide.repeat(1100 * 1024 / wide.len())).expect("log");
    std::os::unix::fs::symlink(fixture.path("Notes 2.txt"), fixture.path("Link.txt")).expect("link");
    let test = preview_window(&fixture);
    let pane = test.window.imp().details_pane.get();

    wait_until("the hint with nothing selected", || {
        pane.preview_message().as_deref() == Some("Select a file to preview.")
    });

    test.select_named("Notes 2.txt");
    wait_until("the text", || {
        pane.preview_text().as_deref() == Some("Synthetic test data\n")
    });

    // A link to a text file shows the file's text.
    test.select_named("Link.txt");
    wait_until("the linked text", || {
        pane.preview_text().as_deref() == Some("Synthetic test data\n")
    });

    test.select_named("main.rs");
    wait_until("the source", || {
        pane.preview_text()
            .is_some_and(|text| text.starts_with("fn main() {"))
    });

    test.select_named("server.log");
    wait_until("the log's beginning", || pane.preview_text().is_some());
    let shown = pane.preview_text().expect("text");
    assert!(log.starts_with(&shown), "the beginning, unchanged");
    assert_eq!(shown.lines().count(), 20_000, "its first 20,000 lines");
    // A log of long lines stops at the first mebibyte instead.
    test.select_named("wide.log");
    wait_until("the wide log", || {
        pane.preview_text().is_some_and(|text| text.starts_with("xxx"))
    });
    let shown = pane.preview_text().expect("text").len();
    assert!(shown <= 1024 * 1024 && shown > 1000 * 1024, "{shown}");

    for name in ["setup.exe", "Bundle.zip", "Documents"] {
        test.select_named(name);
        wait_until(name, || {
            pane.preview_message().as_deref() == Some("No preview available.")
        });
    }

    test.window.folder_model().select_all();
    wait_until("several items", || {
        pane.preview_message().as_deref() == Some("No preview available.")
    });
}

/// A Rich Text Document shows its text, not its RTF markup: paragraphs on
/// their own lines, escaped and Unicode characters as characters, and
/// the font table, colors and other hidden groups left out. A new, empty
/// one made by New shows no text at all.
///
/// parity: VIEW-070
#[gtk::test]
fn the_preview_pane_shows_a_rich_text_documents_text_not_its_markup() {
    let fixture = Fixture::standard();
    std::fs::write(
        fixture.path("Letter.rtf"),
        "{\\rtf1\\ansi\\deff0{\\fonttbl{\\f0 Calibri;}}{\\colortbl;\\red255\\green0\\blue0;}\
         {\\*\\generator Example 1.0;}\\f0\\fs22 Dear \\b Sam\\b0 ,\\par \
         Caf\\'e9 prices rose 5\\u8364?.\\par\\pard Thanks\\{!\\}\\par}\n",
    )
    .expect("rtf");
    std::fs::write(
        fixture.path("New Rich Text Document.rtf"),
        ox_core::ops::NewDocument::RichTextDocument.contents(),
    )
    .expect("rtf");
    let test = preview_window(&fixture);
    let pane = test.window.imp().details_pane.get();

    test.select_named("Letter.rtf");
    wait_until("the letter's text", || {
        pane.preview_text().as_deref() == Some("Dear Sam,\nCafé prices rose 5€.\nThanks{!}\n")
    });

    test.select_named("New Rich Text Document.rtf");
    wait_until("no text", || {
        pane.preview_text().is_some_and(|text| !text.contains('\\'))
    });
    assert_eq!(pane.preview_text().as_deref(), Some("\n"));
}

/// A picture is shown whole, as large as the pane allows and with its
/// shape, without widening the pane; a quick run through several files
/// ends on the last one's contents.
///
/// parity: VIEW-070
#[gtk::test]
fn the_preview_pane_fits_a_picture_and_follows_the_last_selection() {
    let fixture = Fixture::with_files(12);
    let picture = gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 2000, 1000)
        .expect("a picture");
    picture.fill(0x3366_99ff);
    picture.savev(fixture.path("Wide.png"), "png", &[]).expect("png");
    let test = preview_window(&fixture);
    let pane = test.window.imp().details_pane.get();
    let width = pane.width();

    test.select_named("Wide.png");
    wait_until("the picture", || pane.preview_picture_size().is_some());
    let (shown_width, shown_height) = pane.preview_picture_size().expect("a picture");
    assert_eq!(shown_width, shown_height * 2, "its shape");
    assert!(shown_width < 2000, "decoded to the pane's size, not its own");
    wait_for_frames(&test.window, 2);
    assert_eq!(pane.width(), width, "the pane keeps its width");

    for number in 0..12 {
        test.select_named(&format!("file {number:04}.txt"));
    }
    std::fs::write(fixture.path("file 0011.txt"), b"last\n").expect("last");
    test.select_named("Wide.png");
    test.select_named("file 0011.txt");
    wait_until("the last file's text", || {
        pane.preview_text().as_deref() == Some("last\n")
    });
}

/// Audio keeps the player the pane showed before, in the Details
/// column.
///
/// parity: VIEW-070
#[gtk::test]
fn the_preview_pane_keeps_the_player_for_audio() {
    let fixture = Fixture::empty();
    fixture.write("Song.mp3");
    let test = preview_window(&fixture);
    let pane = test.window.imp().details_pane.get();
    test.select_named("Song.mp3");
    wait_until("the column", || pane.shows_details_column());
    assert_eq!(pane.preview_message(), None);
}

/// Opening the Preview pane while no pane is open shows the selected
/// file's contents at once, in every view, not the Details column's
/// picture of it.
///
/// parity: VIEW-070
#[gtk::test]
fn opening_the_preview_pane_shows_the_selected_files_contents_at_once() {
    for view in ["details", "compact", "tiles"] {
        let fixture = Fixture::standard();
        let test = super::geometry::laid_out(&fixture.uri());
        test.activate("view", Some(view));
        let pane = test.window.imp().details_pane.get();
        assert!(!pane.is_visible(), "no pane open in a new window");
        test.select_named("Notes 2.txt");
        wait_for_frames(&test.window, 2);

        test.activate("preview-pane", None);

        wait_until(&format!("the text in {view}"), || {
            pane.preview_text().as_deref() == Some("Synthetic test data\n")
        });
        assert!(
            !pane.shows_details_column(),
            "{view}: the contents, not the column"
        );
    }
}

/// A Preview pane hidden by a narrow window shows the selection made
/// meanwhile once the window is wide again.
///
/// parity: VIEW-070, LOOK-022
#[gtk::test]
fn a_preview_pane_back_from_a_narrow_window_shows_the_new_selection() {
    let fixture = Fixture::standard();
    std::fs::write(fixture.path("main.rs"), "fn main() {}\n").expect("source");
    let test = preview_window(&fixture);
    let pane = test.window.imp().details_pane.get();
    test.select_named("Notes 2.txt");
    wait_until("the first text", || {
        pane.preview_text().as_deref() == Some("Synthetic test data\n")
    });
    super::narrow_windows::resize(&test, 940);
    assert!(!pane.is_visible(), "no room for the pane");

    test.select_named("main.rs");
    wait_for_frames(&test.window, 2);
    super::narrow_windows::resize(&test, 1320);

    assert!(pane.is_visible(), "the pane comes back");
    wait_until("the new selection's text", || {
        pane.preview_text().as_deref() == Some("fn main() {}\n")
    });
}

/// A text selected after a pause is read at once; of several selected right
/// after one another, only the last is read, after a moment.
///
/// parity: VIEW-070
#[gtk::test]
fn a_text_selected_after_a_pause_does_not_wait() {
    let fixture = Fixture::standard();
    for number in 1..=5 {
        fixture.write(&format!("Draft {number}.txt"));
    }
    let test = preview_window(&fixture);
    let pane = test.window.imp().details_pane.get();
    test.select_named("Notes 2.txt");
    wait_until("the text", || pane.preview_text().is_some());
    crate::test_support::harness::wait_for(std::time::Duration::from_millis(800));
    let (before, _) = pane.page_reads();

    test.select_named("Draft 1.txt");
    assert!(pane.page_reads().1.is_zero(), "read at once");
    for number in 2..=5 {
        test.select_named(&format!("Draft {number}.txt"));
        assert!(!pane.page_reads().1.is_zero(), "one of those passed waits");
    }

    wait_until("the last text", || pane.preview_text().is_some());
    assert_eq!(pane.page_reads().0 - before, 1);
}
