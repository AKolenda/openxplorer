// SPDX-License-Identifier: AGPL-3.0-only
//! What the app lets go of once nothing needs it: memory comes back down
//! after a folder of photos is left, and a closed window or dialog keeps
//! nothing it showed.

use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::item_dialogs::{button, press, sub_dialog, tab};
use crate::dialog::Dialog;
use crate::folder_view::cells::FileCell;
use crate::folder_view::model::FolderModel;
use crate::picture_guard::{idle_decoder_ids, UnusedForTests};
use crate::test_support::harness::{
    descendants, settle, wait_until, windows_besides, Fixture, OpenedWindows, TestWindow, WAIT_LIMIT,
};
use crate::test_support::pictures::jpeg_sized;
use crate::thumbnails::kept_preview_count;
use crate::window::session::PaneSide;
use crate::window::BrowserWindow;

/// Browsing photos keeps their decoded previews, for rows scrolled back
/// into view, and picture decoder processes, about 20 MB each, for the
/// next pictures. Once the photos are left and nothing has asked for a
/// picture for a while, both are let go instead of being held for as
/// long as the app runs.
///
/// parity: VIEW-057
#[gtk::test]
fn previews_and_picture_decoders_are_let_go_once_unused() {
    // Long enough that the decoders are still waiting when the test looks
    // for them on a slow runner, well inside the harness's wait.
    let _shortened = UnusedForTests::shorten_to(Duration::from_secs(2));
    let fixture = Fixture::standard();
    for number in 0..12_u32 {
        let color = 0x2040_60ff_u32.wrapping_add(number.wrapping_mul(0x0a0b_0c00));
        std::fs::write(
            fixture.path(&format!("Harbor {number:02}.jpg")),
            jpeg_sized(320, 240, color),
        )
        .expect("a photo");
    }
    let test = TestWindow::open(&fixture.uri());
    test.activate("view", Some("large"));
    test.wait_for_listing("the photos");
    wait_until("the photos' previews", || {
        descendants::<FileCell>(&test.window)
            .iter()
            .filter(|cell| cell.shows_custom_icon())
            .count()
            >= 4
    });
    assert!(
        kept_preview_count() > 0,
        "the previews are kept while they are used"
    );
    // The first previews show while the rest of the folder is still being
    // decoded, each picture by a decoder taken from the pool, so none may
    // wait yet; they wait once the photos are done.
    wait_until("decoder processes to wait for the next pictures", || {
        !idle_decoder_ids().is_empty()
    });
    let decoders = idle_decoder_ids();

    let empty = tempfile::tempdir().expect("a temporary folder");
    let empty_uri = gtk::gio::File::for_path(empty.path()).uri();
    test.window.navigate(&empty_uri).expect("a folder");
    test.wait_for_listing("the empty folder");
    wait_until("the previews and decoders to be let go", || {
        kept_preview_count() == 0 && idle_decoder_ids().is_empty()
    });
    for decoder in decoders {
        assert!(
            !std::path::Path::new(&format!("/proc/{decoder}")).exists(),
            "decoder {decoder} still runs"
        );
    }
}

/// Things that must be gone once what showed them has closed. A handler
/// that owns the object it is connected to, or something that owns that
/// object, keeps both for as long as the app runs.
#[derive(Default)]
pub(crate) struct LetGo(Vec<glib::WeakRef<glib::Object>>);

impl LetGo {
    /// Watches `root` and every widget in it, but for what GTK keeps by
    /// itself: the one tooltip window all windows share, and a notebook's
    /// tab labels, which GTK 4.18 never frees.
    pub(crate) fn watch_widgets(&mut self, root: &impl IsA<gtk::Widget>) {
        let mut widgets = descendants::<gtk::Widget>(root);
        widgets.push(root.clone().upcast());
        let kept_by_gtk = |widget: &gtk::Widget| {
            widget.parent().is_some_and(|parent| parent.css_name() == "tab")
                || std::iter::successors(Some(widget.clone()), WidgetExt::parent)
                    .any(|widget| widget.type_().name() == "GtkTooltipWindow")
        };
        self.0.extend(
            widgets
                .iter()
                .filter(|widget| !kept_by_gtk(widget))
                .map(|widget| widget.upcast_ref::<glib::Object>().downgrade()),
        );
    }

    /// Watches the list models of `model` and the items it shows.
    pub(crate) fn watch_folder(&mut self, model: &FolderModel) {
        self.0.extend(model.parts().iter().map(ObjectExt::downgrade));
        model.with_shown_items(|items| {
            assert!(!items.is_empty(), "the folder shows items to watch");
            self.0.extend(
                items
                    .iter()
                    .map(|item| item.upcast_ref::<glib::Object>().downgrade()),
            );
        });
    }

    /// Asserts that everything watched goes, soon at the latest: a read
    /// that was running may hold a widget until it ends.
    pub(crate) fn assert_gone(self, what: &str) {
        let deadline = Instant::now() + WAIT_LIMIT;
        let kept = || -> Vec<&'static str> {
            let kept = self.0.iter().filter_map(glib::WeakRef::upgrade);
            kept.map(|object| object.type_().name()).collect()
        };
        settle();
        while !kept().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            settle();
        }
        assert!(
            kept().is_empty(),
            "{what} keeps {} of {} objects: {:?}",
            kept().len(),
            self.0.len(),
            kept()
        );
    }
}

/// A closed window keeps nothing of the folders it showed: not the items,
/// their lists or the widgets, whatever hid, sorted and grouped
/// them, in its tabs, a tab closed and opened again, and both panes.
#[gtk::test]
fn a_closed_window_lets_go_of_the_folders_it_showed() {
    let fixture = Fixture::standard();
    fixture.write(".hidden.txt");
    fixture.write("Documents/Plan.txt");
    let first = TestWindow::open(&fixture.uri());
    let closing = first.open_beside(&fixture.uri());
    let mut let_go = LetGo::default();
    let_go.watch_folder(closing.window.folder_model());
    closing.activate("hidden", None);
    closing.activate("sort", Some("size"));
    closing.activate("group-by", Some("type"));
    closing
        .window
        .add_tab(&fixture.uri_of("Documents"))
        .expect("a folder");
    closing.wait_for_listing("the second tab");
    let_go.watch_folder(closing.window.folder_model());
    closing.activate("close-tab", None);
    closing.activate("reopen-closed-tab", None);
    closing.wait_for_listing("the tab opened again");
    let_go.watch_folder(closing.window.folder_model());
    closing.activate("split-view", None);
    closing.wait_for_listing("the second pane");
    for side in [PaneSide::Start, PaneSide::End] {
        let_go.watch_folder(closing.window.pane_on(side).model());
    }
    let_go.watch_widgets(&closing.window);

    closing.window.close();
    drop(closing);

    let_go.assert_gone("the closed window");
    // Hidden items show in every window; the one still open filters on.
    let listed = || first.window.folder_model().n_items();
    wait_until("the hidden items in the other window", || listed() == 6);
    first.activate("hidden", None);
    wait_until("the other window to hide them again", || listed() == 4);
}

/// A tab moved to a new window while its folder is still being listed
/// lists it there, though its old window has closed, and hides and shows
/// the hidden items that arrive there; the new window then lets go of it
/// too.
#[gtk::test]
fn a_moved_tab_outlives_its_old_window_and_goes_with_the_new_one() {
    let fixture = Fixture::with_files(300);
    let first = TestWindow::without_tabs();
    let source = first.open_beside(&fixture.uri());
    source.window.refresh();
    assert!(source.window.is_loading(), "the folder is being listed");
    let mut let_go = LetGo::default();
    let_go.watch_widgets(&source.window);
    let tab = source.window.imp().session.borrow().active_id();
    source.window.move_tab_to_new_window(tab.expect("a tab"));
    let opened = OpenedWindows::only(&[&first.window, &source.window]);
    drop(source);
    let_go.assert_gone("the tab's old window");

    let window = opened.window().clone();
    wait_until("the moved tab to be listed", || window.is_listed());
    assert_eq!(window.folder_model().n_items(), 300);
    fixture.write(".arrived hidden.txt");
    fixture.write("arrived.txt");
    wait_until("the new item", || window.folder_model().n_items() >= 301);
    settle();
    assert_eq!(
        window.folder_model().n_items(),
        301,
        "the hidden one stays hidden"
    );
    WidgetExt::activate_action(&window, "win.hidden", None).expect("Hidden items");
    wait_until("the hidden item", || window.folder_model().n_items() == 302);
    WidgetExt::activate_action(&window, "win.hidden", None).expect("Hidden items");
    wait_until("the hidden item to go", || window.folder_model().n_items() == 301);

    let mut let_go = LetGo::default();
    let_go.watch_folder(window.folder_model());
    let_go.watch_widgets(&window);
    drop(window);
    drop(opened);
    let_go.assert_gone("the tab's new window");
    assert_eq!(windows_besides(&[&first.window]), Vec::<BrowserWindow>::new());
}

/// Properties of a folder and of several items, with the dialogs Edit...
/// and Advanced open over the Security tab, keep none of their pages.
#[gtk::test]
fn closed_properties_windows_let_go_of_their_pages() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.select_named("Documents");
    test.activate("properties", None);
    let window = test.wait_for_properties("Documents Properties");
    for name in ["sharing", "customize", "security"] {
        window.select_tab(name);
        settle();
    }
    let security = tab(&window, "security");
    wait_until("the names", || !descendants::<gtk::ListBox>(&security).is_empty());
    let mut let_go = LetGo::default();
    for (opens, title) in [
        ("Edit...", "Permissions for Documents"),
        ("Advanced", "Advanced Security Settings for Documents"),
    ] {
        press(&security, opens);
        let dialog = sub_dialog(&window, title);
        let_go.watch_widgets(&dialog);
        dialog.close();
    }
    let_go.watch_widgets(&window);
    window.close();
    drop((security, window));
    let_go.assert_gone("Properties of a folder");

    test.activate("select-all", None);
    test.activate("properties", None);
    let find = || test.window.properties_windows().into_iter().next();
    wait_until("Properties of the selection", || find().is_some());
    let window = find().expect("just waited for");
    window.select_tab("security");
    let security = tab(&window, "security");
    wait_until("the permissions editor", || {
        !descendants::<gtk::DropDown>(&security).is_empty()
    });
    let apply = button(&security, "Apply permissions");
    descendants::<gtk::DropDown>(&security)[2].set_selected(0);
    assert!(apply.is_sensitive(), "the editor still follows its controls");
    let mut let_go = LetGo::default();
    let_go.watch_widgets(&window);
    window.close();
    drop((apply, security, window));
    let_go.assert_gone("Properties of several items");
}

/// The Create archive dialog keeps none of its fields once closed.
#[gtk::test]
fn a_closed_create_archive_dialog_lets_go_of_its_fields() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    test.select_named("Notes 2.txt");
    test.activate("compress-to", None);
    let frame = test.wait_for_dialog("the Create archive dialog");
    let path = descendants::<gtk::Entry>(&frame).remove(0);
    descendants::<gtk::DropDown>(&frame)[0].set_selected(1);
    assert!(path.text().ends_with(".7z"), "the path follows the format");
    let mut let_go = LetGo::default();
    let_go.watch_widgets(&frame);

    frame.close();
    drop((path, frame));

    let_go.assert_gone("the Create archive dialog");
}

/// The rule editor of the file organizer keeps none of its conditions once
/// closed, also after one was added and one removed.
#[gtk::test]
fn a_closed_organizer_rule_lets_go_of_its_conditions() {
    let fixture = Fixture::standard();
    let test = TestWindow::open(&fixture.uri());
    let dialog_over = |parent: &gtk::Window| {
        let parent = parent.clone();
        let find = move || {
            let windows = gtk::Window::list_toplevels().into_iter();
            windows
                .filter_map(|window| window.downcast::<Dialog>().ok())
                .find(|dialog| dialog.is_visible() && dialog.transient_for().as_ref() == Some(&parent))
        };
        wait_until("a dialog", || find().is_some());
        find().expect("just waited for")
    };
    test.activate("organize-folder", None);
    let organizer = dialog_over(test.window.upcast_ref());
    press(&organizer, "Add rule…");
    let editor = dialog_over(organizer.upcast_ref());
    let removes = || {
        let buttons = descendants::<gtk::Button>(&editor).into_iter();
        buttons
            .filter(|button| button.tooltip_text().as_deref() == Some("Remove condition"))
            .collect::<Vec<_>>()
    };
    let before = removes().len();
    press(&editor, "Add condition");
    assert_eq!(removes().len(), before + 1);
    let mut let_go = LetGo::default();
    let_go.watch_widgets(&editor);
    removes()[0].emit_clicked();
    assert_eq!(removes().len(), before);

    editor.close();
    drop(editor);

    let_go.assert_gone("the rule editor");
    organizer.close();
}

/// Settings, with every page built, goes with the window that showed it.
#[gtk::test]
fn a_closed_window_lets_go_of_its_settings_pages() {
    let fixture = Fixture::standard();
    let first = TestWindow::open(&fixture.uri());
    let closing = first.open_beside(&fixture.uri());
    closing.activate("settings", None);
    let pages = descendants::<crate::settings_page::SettingsPage>(&closing.window);
    pages[0].build_every_page();
    let mut let_go = LetGo::default();
    let_go.watch_widgets(&closing.window);
    drop(pages);

    closing.window.close();
    drop(closing);

    let_go.assert_gone("the closed window's Settings");
}
