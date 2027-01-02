// SPDX-License-Identifier: AGPL-3.0-only
//! The title bar: tabs, the new-tab button, an empty drag area and the
//! caption buttons, as in Windows 11's File Explorer.
//!
//! Ports `header.titlebar` in `v2.0.0:desktop/ui/index.html` and `windowsMenu` in
//! `v2.0.0:desktop/ui/app.js`. The window template (`resources/ui/window.ui`)
//! lays the bar out: the "+" right after the last tab, the drag area taking
//! the rest of the width, and the whole bar a `GtkWindowHandle`, so
//! dragging or double-clicking any empty part moves or maximises the
//! window as the desktop expects. A tab that is dragged is the tab drag's
//! instead: its drag source on the handle claims the press first
//! (`tab_moves::drag`). This module gives "+" its glyph and the new-tab
//! action, and builds the open-windows menu. Windows 11 has no
//! open-windows button in its title bar, so the app's is gone from it: the
//! tab menu's "Open windows…", the launcher's and Settings' open the menu
//! (TAB-044).

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use crate::application::AppAction;
use crate::icons::{self, Icon};

use super::caption_buttons::{CaptionButtons, CaptionSide};
use super::menu_popover::{ItemCheck, MenuEntry, MenuItem, MenuPopover};
use super::window_action::WindowAction;
use super::BrowserWindow;

/// The "+" glyph of the new-tab button (`.newtab svg{width:14px}`).
const NEW_TAB_GLYPH: i32 = 14;

/// A browsing window's title for `place`: `Documents - OpenXplorer`, with
/// a hyphen and spaces, as Windows 11 writes `Documents - File Explorer`
/// (LOOK-033).
pub(crate) fn window_title(place: &str) -> String {
    ox_core::i18n::format_message("{place} - OpenXplorer", &[("place", place)])
}

impl BrowserWindow {
    /// Chooses the frame before the window is shown: the desktop's title
    /// bar and borders when Settings or the window menu ask for them
    /// ([`Self::follow_window_decorations`] switches an open window).
    pub(super) fn configure_window_decorations(&self) {
        if self
            .context()
            .settings_data()
            .preferences
            .system_window_decorations
        {
            self.lay_out_window_decorations(true);
        }
    }

    /// Switches an open window to the frame the settings ask for now, as
    /// Chrome's "Use system title bar and borders" does at once. GTK asks
    /// the desktop for a frame (xdg-decoration or KDE's server decoration
    /// protocol on Wayland, the window manager's hints on X11) only as it
    /// makes the window's surface, so a shown window is hidden, gets a new
    /// surface in the new layout and is shown again, maximized or full
    /// screen as it was, with keyboard focus where it was. Its tabs,
    /// listings and file operations go on: they belong to the window, not
    /// to its surface. A file dialog keeps the frame it opened with, and a
    /// window whose tabs are being dragged switches once they land.
    pub(super) fn follow_window_decorations(&self) {
        let wanted = self
            .context()
            .settings_data()
            .preferences
            .system_window_decorations;
        if wanted == self.uses_system_decorations() || self.is_picking() {
            return;
        }
        let tabs_move = self.imp().outgoing_tab.borrow().is_some()
            || self.tab_strip().is_following()
            || self.tab_strip().live_tab().is_some();
        if tabs_move {
            glib::timeout_add_local_once(
                std::time::Duration::from_millis(250),
                glib::clone!(
                    #[weak(rename_to = window)]
                    self,
                    move || window.follow_window_decorations()
                ),
            );
            return;
        }
        change_frame(self.upcast_ref(), || self.lay_out_window_decorations(wanted));
    }

    /// Puts the tab row where the frame wants it: with `system`, the first
    /// row of the content under the desktop's title bar, without the app's
    /// caption buttons; else the window's own title bar. The same handle
    /// and strip (and their drag and click controllers) serve either
    /// layout. With no title bar of the app's GTK negotiates the desktop's
    /// frame, or draws its standard header where the desktop draws none.
    fn lay_out_window_decorations(&self, system: bool) {
        let imp = self.imp();
        let bar = imp.tab_bar.get();
        if system {
            self.set_titlebar(None::<&gtk::Widget>);
            bar.remove_css_class("titlebar");
            if bar.parent().is_none() {
                imp.content_box.prepend(&bar);
            }
            self.add_css_class("system-window-decorations");
        } else {
            if bar.parent().is_some_and(|parent| parent == *imp.content_box) {
                imp.content_box.remove(&bar);
            }
            self.set_titlebar(Some(&bar));
            self.remove_css_class("system-window-decorations");
        }
        imp.start_caption_buttons.set_visible(!system);
        imp.end_caption_buttons.set_visible(!system);
    }

    /// True when the desktop draws this window's frame and its tabs are
    /// a row of the content ([`Self::configure_window_decorations`]).
    pub(super) fn uses_system_decorations(&self) -> bool {
        self.has_css_class("system-window-decorations")
    }

    /// Gives the template's "+" its glyph and the new-tab action.
    pub(super) fn finish_title_bar(&self) {
        let new_tab = &*self.imp().new_tab_button;
        new_tab.set_child(Some(&icons::image(Icon::Add, NEW_TAB_GLYPH)));
        WindowAction::NewTab.assign_to(new_tab);
        // 中键点击 "+" 复制当前标签页而非打开主文件夹；middle_click 会 claim 按下事件，防止触发 GtkWindowHandle 的标题栏中键动作
        new_tab.add_controller(super::gestures::middle_click(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, _, _| window.duplicate_active_tab()
        )));
    }
}

/// The progress window and its File Conflict window use the same caption
/// buttons as the tab strip. Let the desktop supply the whole frame when
/// requested, including GTK's fallback on desktops without a title bar.
pub(super) fn operation_decorations(window: &impl IsA<gtk::Window>, system: bool) {
    let window = window.upcast_ref::<gtk::Window>();
    change_frame(window, || {
        super::widget_tree::toggle_class(window, "system-window-decorations", system);
        if system {
            window.set_titlebar(None::<&gtk::Widget>);
            return;
        }
        let bar = gtk::Box::builder()
            .css_classes(["ox-titlebar", "operation-titlebar"])
            .build();
        let title = gtk::Label::builder()
            .hexpand(true)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(1)
            .build();
        window
            .bind_property("title", &title, "label")
            .sync_create()
            .build();
        bar.append(&CaptionButtons::new(CaptionSide::Start));
        bar.append(&title);
        bar.append(&CaptionButtons::new(CaptionSide::End));
        window.set_titlebar(Some(&gtk::WindowHandle::builder().child(&bar).build()));
    });
}

/// GTK chooses the frame as it creates the surface. Recreate a mapped
/// window's surface around the same contents, leaving a fixed-size
/// progress window free to grow and shrink with its actions.
fn change_frame(window: &gtk::Window, configure: impl FnOnce()) {
    if !window.is_realized() {
        configure();
        return;
    }
    let shown = window.is_visible();
    // Remapping keeps which window is active and which are minimized:
    // only the active one is presented, which may activate it.
    let active = window.is_active();
    let minimized = window
        .surface()
        .and_downcast::<gtk::gdk::Toplevel>()
        .is_some_and(|toplevel| toplevel.state().contains(gtk::gdk::ToplevelState::MINIMIZED));
    let maximized = window.is_maximized();
    let fullscreen = window.is_fullscreen();
    let (width, height) = (window.width(), window.height());
    let focus = GtkWindowExt::focus(window);
    window.set_visible(false);
    WidgetExt::unrealize(window);
    configure();
    if window.is_resizable() && width > 0 && height > 0 && !maximized && !fullscreen {
        window.set_default_size(width, height);
    }
    if maximized {
        window.maximize();
    }
    if fullscreen {
        window.fullscreen();
    }
    if shown && active {
        window.present();
    } else if shown {
        window.set_visible(true);
    }
    if shown && minimized {
        window.minimize();
    }
    if let Some(focus) = focus.filter(|focus| focus.is_ancestor(window)) {
        focus.grab_focus();
    }
}

/// Makes Settings' "Open windows…" open the list of open windows.
pub(crate) fn list_open_windows_on_click(button: &gtk::MenuButton) {
    let popover = MenuPopover::new(Vec::new());
    button.set_popover(Some(&popover));
    // Built as it opens, so it lists the windows open now.
    button.set_create_popup_func(glib::clone!(
        #[weak]
        popover,
        move |button| popover.set_entries(open_windows_menu(button))
    ));
}

/// Every browser window by title, this one checked, then New window and
/// Quit (`windowsMenu`). The tabs closed in this window come before New
/// window, most recent first, as Dolphin's "Recently Closed Tabs" (TAB-016).
/// `anchor` is in the window whose menu opens.
pub(super) fn open_windows_menu(anchor: &impl IsA<gtk::Widget>) -> Vec<MenuEntry> {
    let Some(this_window) = anchor.root().and_downcast::<BrowserWindow>() else {
        return Vec::new();
    };
    let windows = this_window
        .application()
        .map(|app| app.windows())
        .unwrap_or_default();
    let browsers = windows
        .into_iter()
        .filter_map(|window| window.downcast::<BrowserWindow>().ok());
    let mut entries: Vec<MenuEntry> = browsers
        .map(|window| window_item(&window, &this_window))
        .collect();
    entries.extend(closed_tab_items(&this_window));
    let new_window = MenuItem::new(
        &ox_core::i18n::gettext("New window"),
        Icon::WindowNew,
        AppAction::NewWindow,
    )
    .with_shortcut("Ctrl+N");
    entries.push(MenuEntry::Divider);
    entries.push(new_window.into());
    let quit = MenuItem::new(
        &ox_core::i18n::gettext("Quit OpenXplorer"),
        Icon::Dismiss,
        AppAction::Quit,
    )
    .with_extra_shortcut("Ctrl+Q");
    entries.push(quit.into());
    entries
}

/// A divider and one "Reopen <title>" item per tab closed in `window`,
/// most recent first; nothing when no tab has closed.
fn closed_tab_items(window: &BrowserWindow) -> Vec<MenuEntry> {
    let closed = window.closed_tabs();
    if closed.is_empty() {
        return Vec::new();
    }
    let locations = window.imp().locations.borrow();
    let items = closed.iter().zip(0_u32..).map(|(tab, index)| {
        let label =
            ox_core::i18n::format_message("Reopen {value1}", &[("value1", &locations.title_for(tab.uri()))]);
        let item = MenuItem::with_target(
            &label,
            Icon::History,
            WindowAction::RestoreClosedTab,
            index.to_variant(),
        );
        let item = if index == 0 {
            item.with_extra_shortcut("Ctrl+Shift+T")
        } else {
            item
        };
        MenuEntry::from(item)
    });
    std::iter::once(MenuEntry::Divider).chain(items).collect()
}

/// The item that brings `window` to the front, checked when it is
/// `this_window`, the one whose menu is open.
fn window_item(window: &BrowserWindow, this_window: &BrowserWindow) -> MenuEntry {
    let title = window.title().map_or_else(
        || ox_core::i18n::gettext("OpenXplorer"),
        |title| title.to_string(),
    );
    let item = MenuItem {
        target: Some(window.id().to_variant()),
        check: ItemCheck::Fixed(window == this_window),
        ..MenuItem::new(&title, Icon::Desktop, AppAction::FocusWindow)
    };
    item.into()
}

#[cfg(test)]
mod tests {
    use ox_core::settings::Theme;

    use super::*;
    use crate::test_support::harness::{Fixture, TestWindow, ThemeGuard};

    /// The label and check mark of each item of `entries`, `None` for a
    /// divider.
    fn items(entries: &[MenuEntry]) -> Vec<Option<(String, bool)>> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => Some((item.label.clone(), item.check == ItemCheck::Fixed(true))),
                MenuEntry::Divider => None,
            })
            .collect()
    }

    /// The window is titled after its active tab, and the open-windows
    /// menu lists every window by title, this one checked, then New window
    /// and Quit.
    ///
    /// parity: TAB-044, TAB-045
    #[gtk::test]
    fn the_windows_menu_lists_every_window_by_its_tab_title() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri_of("Documents"));
        let _other = test.open_beside(&fixture.uri());
        let root_name = fixture
            .root()
            .file_name()
            .expect("a named folder")
            .to_string_lossy();

        let entries = open_windows_menu(&test.window);

        assert_eq!(test.window.title().as_deref(), Some("Documents - OpenXplorer"));
        let listed = items(&entries);
        let (windows, rest) = listed.split_at(listed.len() - 3);
        let windows: Vec<_> = windows.iter().flatten().cloned().collect();
        assert!(windows.contains(&("Documents - OpenXplorer".to_owned(), true)));
        assert!(windows.contains(&(format!("{root_name} - OpenXplorer"), false)));
        assert_eq!(
            windows.iter().filter(|(_, checked)| *checked).count(),
            1,
            "only this window is checked"
        );
        assert_eq!(
            rest,
            [
                None,
                Some(("New window".to_owned(), false)),
                Some(("Quit OpenXplorer".to_owned(), false))
            ]
        );
    }

    /// The blank part of the title bar is inside the window handle, so
    /// dragging it moves the window and a double-click maximises it; the
    /// buttons claim their own clicks, and the tab strip a double-click on
    /// a tab (TAB-014).
    ///
    /// parity: TAB-048
    #[gtk::test]
    fn the_blank_title_bar_is_the_window_handle() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        let bar = test.window.titlebar().expect("the window has its title bar");
        let blank = crate::test_support::harness::descendants::<gtk::Box>(&bar)
            .into_iter()
            .find(|child| child.has_css_class("title-drag"))
            .expect("the bar has its blank drag area");

        assert!(bar.is::<gtk::WindowHandle>());
        assert!(blank.hexpands(), "the blank area takes the rest of the bar");
        assert!(blank.ancestor(gtk::WindowHandle::static_type()).is_some());
    }

    /// What a double, middle or right click on the blank bar does is the
    /// desktop's choice: GNOME's title-bar actions reach GTK's settings
    /// (`gtk-titlebar-double-click` and the others), the window handle
    /// acts on them, and neither the skin nor the window sets them or
    /// claims those clicks on the blank area.
    ///
    /// parity: LOOK-027
    #[gtk::test]
    fn the_blank_title_bar_follows_the_desktops_title_bar_actions() {
        const ACTIONS: [(&str, &str); 3] = [
            ("gtk-titlebar-double-click", "minimize"),
            ("gtk-titlebar-middle-click", "lower"),
            ("gtk-titlebar-right-click", "none"),
        ];
        let settings = gtk::Settings::default().expect("GTK tests run on a private display");
        let before: Vec<String> = ACTIONS
            .iter()
            .map(|(name, _)| settings.property::<String>(name))
            .collect();
        for (name, value) in ACTIONS {
            settings.set_property(name, value);
        }
        let _theme = ThemeGuard::keep();
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        crate::test_support::harness::skin().set_theme(Theme::Dark);
        let chosen: Vec<String> = ACTIONS
            .iter()
            .map(|(name, _)| settings.property::<String>(name))
            .collect();
        for ((name, _), value) in ACTIONS.iter().zip(&before) {
            settings.set_property(name, value);
        }

        assert_eq!(chosen, ACTIONS.map(|(_, value)| value.to_owned()));
        let bar = test.window.titlebar().expect("the window has its title bar");
        let blank = crate::test_support::harness::descendants::<gtk::Box>(&bar)
            .into_iter()
            .find(|child| child.has_css_class("title-drag"))
            .expect("the bar has its blank drag area");
        let own_clicks = blank
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(Result::ok)
            .filter(glib::object::ObjectExt::is::<gtk::GestureClick>)
            .count();
        assert_eq!(own_clicks, 0, "the blank area leaves its clicks to the handle");
    }

    /// Every window is titled with a hyphen and spaces, as Windows 11
    /// writes "Documents - File Explorer": `Documents - OpenXplorer`,
    /// `Settings - OpenXplorer` and an archive's `Photos.zip - Compressed
    /// folder`.
    ///
    /// parity: LOOK-033
    #[gtk::test]
    fn window_titles_take_windows_hyphen() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri_of("Documents"));

        assert_eq!(test.window.title().as_deref(), Some("Documents - OpenXplorer"));
        assert_eq!(super::window_title("Settings"), "Settings - OpenXplorer");
        assert_eq!(
            crate::archive_view::compressed_folder_title("Photos.zip"),
            "Photos.zip - Compressed folder"
        );
    }
}
