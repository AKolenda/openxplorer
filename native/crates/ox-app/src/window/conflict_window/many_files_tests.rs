// SPDX-License-Identifier: AGPL-3.0-only
//! The File Conflict window with thousands of made-up conflicts: no file
//! exists. What is chosen must stay with its file however the list is
//! scrolled, as the answers decide which files are overwritten.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::DirectionType;
use ox_core::ops::{ConflictScan, ItemFacts, NameConflict, Resolution};
use ox_core::transfer::{Cancellation, TransferMode};

use super::{ConflictRow, FileConflictWindow, FILLED_AT_ONCE};
use crate::test_support::harness::{descendants, skin, wait_for_frames, wait_until, Fixture, TestWindow};
use crate::text_size::TextSize;
use crate::window::progress_window::ProgressWindow;
use crate::window::transfer_panel::{TransferKind, TransferPanel};

const SOURCE: &str = "file:///home/sample/Photos";
const DESTINATION: &str = "file:///home/sample/Backup";

/// The name of file `index`; some take a taller font.
fn name_of(index: usize) -> String {
    match index % 11 {
        3 => format!("{index} 写真 ภาพ"),
        7 => format!("{index} two\nlines"),
        _ => format!("{index} photo"),
    }
}

/// Whether file `index` has the same date and size on both sides.
fn is_same(index: usize) -> bool {
    index % 5 < 2 || (600..1200).contains(&index)
}

fn scan(count: usize) -> ConflictScan {
    let conflict = |index: usize| {
        let facts = |modified| ItemFacts {
            is_folder: false,
            size: Some(2048),
            modified: Some(modified),
            modified_exactly: None,
        };
        let name = gtk::glib::Uri::escape_string(&name_of(index), None, false);
        NameConflict {
            incoming_uri: format!("{SOURCE}/{name}"),
            existing_uri: format!("{DESTINATION}/{name}"),
            incoming: facts(1_790_000_000),
            existing: facts(if is_same(index) {
                1_790_000_000
            } else {
                1_780_000_000
            }),
        }
    };
    ConflictScan {
        mode: TransferMode::Copy,
        destination_folder: DESTINATION.to_owned(),
        selection: Vec::new(),
        items: Vec::new(),
        conflicts: (0..count).map(conflict).collect(),
        merged_folders: Vec::new(),
        renamed_folders: Vec::new(),
    }
}

/// The window of `count` conflicts, laid out, over the progress window of
/// an action of `test`.
fn open(test: &TestWindow, count: usize) -> FileConflictWindow {
    let progress = ProgressWindow::of(&test.context);
    let action = TransferPanel::for_window(&test.window);
    action.start(TransferKind::Files, "Preparing copy…", Cancellation::new());
    progress.show_now();
    let window = FileConflictWindow::new(&progress, &action, &scan(count), SOURCE, DESTINATION);
    wait_until("the window to be laid out", || {
        scroll(&window).page_size() > 100.0
    });
    wait_for_frames(&window, 2);
    window
}

fn list(window: &FileConflictWindow) -> gtk::Widget {
    let first = window.imp().rows.borrow()[0].clone();
    first.parent().expect("the list")
}

fn scroll(window: &FileConflictWindow) -> gtk::Adjustment {
    let scroller = list(window).ancestor(gtk::ScrolledWindow::static_type());
    let scroller = scroller.and_downcast::<gtk::ScrolledWindow>();
    scroller.expect("the rows scroll").vadjustment()
}

fn skip_same(window: &FileConflictWindow) -> gtk::CheckButton {
    let check = window.imp().skip_same.borrow().clone();
    check.expect("some files are the same")
}

fn button(window: &FileConflictWindow, text: &str) -> gtk::Button {
    let mut buttons = descendants::<gtk::Button>(window).into_iter();
    buttons
        .find(|button| button.label().as_deref() == Some(text))
        .expect("the button")
}

/// How many files show anything.
fn filled(window: &FileConflictWindow) -> usize {
    let rows = window.imp().rows.borrow();
    rows.iter().filter(|row| row.contents().is_some()).count()
}

/// The file whose row `widget` is in, by the name it shows, and that row's
/// check boxes, the incoming side's first.
fn shown_file(widget: &gtk::Widget) -> Option<(usize, Vec<gtk::CheckButton>)> {
    let mut row = widget.clone();
    while !row.has_css_class("file-conflict") {
        row = row.parent()?;
    }
    let labels = descendants::<gtk::Label>(&row);
    let name = labels
        .iter()
        .find(|label| label.has_css_class("file-conflict-name"))?;
    let index: usize = name.text().split(' ').next()?.parse().ok()?;
    assert_eq!(name.text(), name_of(index));
    Some((index, descendants(&row)))
}

/// The file whose row shows at `y` of the list, 40 or 400 pixels from the
/// left.
fn file_at(window: &FileConflictWindow, x: f64, y: f64) -> Option<(usize, Vec<gtk::CheckButton>)> {
    shown_file(&list(window).pick(x, y, gtk::PickFlags::INSENSITIVE)?)
}

/// A list of many files shows only those near the part on screen, wherever
/// it is scrolled to, also right after the window grew, and is as high as
/// if it showed them all. One of few files shows them all at once.
///
/// parity: OPS-028
#[gtk::test]
fn only_files_near_the_screen_are_shown() {
    let fixture = Fixture::empty();
    let test = TestWindow::open(&fixture.uri());
    let few = open(&test, FILLED_AT_ONCE);
    assert_eq!(filled(&few), FILLED_AT_ONCE);
    few.cancel();

    let window = open(&test, 3000);
    let bar = scroll(&window);
    let height = bar.upper();
    assert!(filled(&window) < 30, "{}", filled(&window));
    for place in [0.5, 1.0, 0.2] {
        bar.set_value(height * place);
        wait_for_frames(&window, 2);
        for part in [0.0, 0.5, 0.99] {
            let y = bar.value() + bar.page_size() * part;
            assert!(file_at(&window, 200.0, y).is_some(), "a file at {place}, {part}");
        }
    }
    window.set_default_size(560, 950);
    wait_until("the files of the larger window", || {
        bar.page_size() > 700.0 && file_at(&window, 200.0, bar.value() + bar.page_size() - 1.0).is_some()
    });
    assert!(filled(&window) < 100, "{}", filled(&window));

    let rows = window.imp().rows.borrow().clone();
    rows.iter().take(200).for_each(ConflictRow::fill);
    wait_for_frames(&window, 3);
    assert!((bar.upper() - height).abs() < 0.5, "{} was {height}", bar.upper());
    // Also once the text became larger while the window is open.
    let skin = skin();
    let size = skin.text_size();
    skin.set_text_size(TextSize::from_percent(200));
    wait_until("higher rows", || bar.upper() > height + 1000.0);
    wait_for_frames(&window, 3);
    let height = bar.upper();
    rows.iter().take(400).for_each(ConflictRow::fill);
    wait_for_frames(&window, 3);
    assert!((bar.upper() - height).abs() < 0.5, "{} was {height}", bar.upper());
    skin.set_text_size(size);
    let closed = [window.downgrade(), few.downgrade()];
    let row = rows[0].downgrade();
    window.cancel();
    drop((window, few, rows));
    wait_until("the closed windows and their rows to be freed", || {
        row.upgrade().is_none() && closed.iter().all(|window| window.upgrade().is_none())
    });
}

/// Tab, Up and Down reach files that show nothing yet, pass those that are
/// skipped without filling their rows, and come back to the focused file
/// after scrolling away from it.
///
/// parity: OPS-028
#[gtk::test]
fn the_keyboard_reaches_files_that_show_nothing_yet() {
    let fixture = Fixture::empty();
    let test = TestWindow::open(&fixture.uri());
    // Scrolling to the focus takes no time, so each step starts settled.
    let settings = gtk::Settings::default().expect("a display");
    let animations = settings.is_gtk_enable_animations();
    settings.set_gtk_enable_animations(false);
    let window = open(&test, 3000);
    let list = list(&window);
    let bar = scroll(&window);
    let focus = |direction: DirectionType| {
        assert!(list.child_focus(direction), "{direction:?} moves the focus");
        let check = GtkWindowExt::focus(&window).expect("a check box has the focus");
        let in_view = || {
            let bounds = check.compute_bounds(&list).expect("it is laid out");
            let top = f64::from(bounds.y());
            top >= bar.value() && top + f64::from(bounds.height()) <= bar.value() + bar.page_size()
        };
        wait_until(&format!("{direction:?} to scroll to the focus"), in_view);
        wait_for_frames(&window, 3);
        assert!(in_view(), "{direction:?}: the focus stays in view");
        let (index, checks) = shown_file(&check).expect("in a row");
        (
            index,
            if checks[0] == check {
                "incoming"
            } else {
                "existing"
            },
        )
    };

    assert_eq!(focus(DirectionType::TabForward), (0, "incoming"));
    assert_eq!(focus(DirectionType::TabForward), (0, "existing"));
    bar.set_value(bar.upper());
    wait_for_frames(&window, 3);
    assert_eq!(focus(DirectionType::TabForward), (1, "incoming"));
    assert_eq!(focus(DirectionType::Right), (1, "existing"));
    assert_eq!(focus(DirectionType::Down), (2, "existing"));
    skip_same(&window).set_active(true);
    for index in [3, 4, 7, 8] {
        assert_eq!(
            focus(DirectionType::Down),
            (index, "existing"),
            "5 and 6 are skipped"
        );
    }
    GtkWindowExt::set_focus(&window, Some(&button(&window, "Cancel")));
    assert_eq!(focus(DirectionType::TabBackward), (2999, "existing"));

    // Files 600 to 1199 are skipped: 599 is followed by 1202.
    window.row_checks(599).1.grab_focus();
    wait_for_frames(&window, 3);
    let before = filled(&window);
    assert_eq!(focus(DirectionType::TabForward), (1202, "incoming"));
    assert_eq!(focus(DirectionType::TabBackward), (599, "existing"));
    assert!(filled(&window) < before + 40, "the skipped files stay empty");
    window.cancel();
    settings.set_gtk_enable_animations(animations);
}

/// What the window must answer, kept apart from it in the plainest way.
struct Plain {
    sides: Vec<[bool; 2]>,
    skips_same: bool,
}

impl Plain {
    fn free(&self) -> Vec<usize> {
        let all = 0..self.sides.len();
        all.filter(|index| !(self.skips_same && is_same(*index)))
            .collect()
    }

    fn answers(&self) -> Vec<Resolution> {
        let answer = |(index, sides): (usize, &[bool; 2])| match sides {
            _ if self.skips_same && is_same(index) => Resolution::Skip,
            [true, true] => Resolution::KeepBoth,
            [true, false] => Resolution::Replace,
            _ => Resolution::Skip,
        };
        self.sides.iter().enumerate().map(answer).collect()
    }
}

/// Checks everything the window shows, and would answer now, against
/// `plain`.
fn assert_matches(window: &FileConflictWindow, plain: &Plain, step: &str) {
    assert!(window.current_answers() == plain.answers(), "{step}: the answers");
    let free = plain.free();
    for (index, row) in window.imp().rows.borrow().iter().enumerate() {
        if row.contents().is_none() {
            continue;
        }
        let (shown, checks) = shown_file(row.upcast_ref()).expect("a filled row");
        assert_eq!(shown, index, "{step}");
        for (side, check) in checks.iter().enumerate() {
            assert_eq!(
                check.is_active(),
                plain.sides[index][side],
                "{step}: file {index}"
            );
            let is_free = free.binary_search(&index).is_ok();
            assert_eq!(check.get_sensitive(), is_free, "{step}: file {index}");
        }
    }
    let (incoming, existing) = window.header_checks();
    for (side, header) in [incoming, existing].iter().enumerate() {
        let have = free.iter().filter(|index| plain.sides[**index][side]).count();
        assert_eq!(header.is_active(), have == free.len(), "{step}");
        assert_eq!(header.is_inconsistent(), have > 0 && have < free.len(), "{step}");
    }
    let answered = free.iter().all(|index| plain.sides[*index] != [false, false]);
    assert_eq!(button(window, "Continue").get_sensitive(), answered, "{step}");
}

/// Random clicks, key presses, sides for all and jumps through a long list,
/// each on the file its row names, give the answers that a plain list of
/// choices gives, file by file and after every step.
///
/// parity: OPS-028
#[gtk::test]
fn every_answer_belongs_to_the_file_its_row_named() {
    const COUNT: usize = 1500;
    let fixture = Fixture::empty();
    let test = TestWindow::open(&fixture.uri());
    let window = open(&test, COUNT);
    let bar = scroll(&window);
    let mut plain = Plain {
        sides: vec![[false; 2]; COUNT],
        skips_same: false,
    };
    let mut state = 0x9e37_79b9_u32;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        usize::try_from(state).unwrap() % below
    };
    let toggle = |(index, checks): (usize, Vec<gtk::CheckButton>), side: usize, plain: &mut Plain| {
        if checks[side].get_sensitive() {
            checks[side].activate();
            plain.sides[index][side] ^= true;
        }
        format!("side {side} of file {index}")
    };

    for turn in 0..200 {
        #[expect(clippy::cast_precision_loss, reason = "a place in the list")]
        let part = random(1000) as f64 / 1000.0;
        let page = bar.page_size();
        let step = match random(20) {
            0..=3 => {
                bar.set_value(bar.upper() * part);
                "a jump".to_owned()
            }
            4..=6 => {
                bar.set_value(bar.value() + [page, -page, 120.0, -330.0][random(4)]);
                "scrolling".to_owned()
            }
            7..=13 => match file_at(&window, [40.0, 400.0][random(2)], bar.value() + page * part) {
                Some(file) => toggle(file, random(2), &mut plain),
                None => "between two files".to_owned(),
            },
            14..=17 => {
                use DirectionType::{Down, Left, Right, TabBackward, TabForward, Up};
                list(&window).child_focus([Down, Left, Right, TabBackward, TabForward, Up][random(6)]);
                match GtkWindowExt::focus(&window).and_then(|focus| Some((shown_file(&focus)?, focus))) {
                    Some((file, focus)) => {
                        let side = usize::from(*file.1[0].upcast_ref::<gtk::Widget>() != focus);
                        toggle(file, side, &mut plain)
                    }
                    None => "no focus".to_owned(),
                }
            }
            18 => {
                let side = random(2);
                let (incoming, existing) = window.header_checks();
                let header = [incoming, existing][side].clone();
                let keep = !header.is_active();
                header.activate();
                for index in plain.free() {
                    plain.sides[index][side] = keep;
                }
                format!("side {side} of all files")
            }
            _ => {
                skip_same(&window).activate();
                plain.skips_same ^= true;
                "skipping the same".to_owned()
            }
        };
        // Often the next step comes before the list is laid out again.
        if turn % 4 == 0 {
            wait_for_frames(&window, 1);
        }
        assert_matches(&window, &plain, &format!("turn {turn}, {step}"));
    }
    assert!(filled(&window) < COUNT / 2, "most files were never shown");

    let (incoming, _) = window.header_checks();
    if !incoming.is_active() {
        incoming.activate();
        for index in plain.free() {
            plain.sides[index][0] = true;
        }
    }
    // Every file at last, also those that no step came to.
    window.imp().rows.borrow().iter().for_each(ConflictRow::fill);
    assert_matches(&window, &plain, "all files");
    button(&window, "Continue").emit_clicked();
    let answers = gtk::glib::MainContext::default().block_on(window.answers());
    assert!(
        answers == Some(plain.answers()),
        "Continue sends every file's answer"
    );
}
