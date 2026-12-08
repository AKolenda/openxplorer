// SPDX-License-Identifier: AGPL-3.0-only
//! Named tab sessions (TAB-061): a window's tabs saved under a name from
//! the tab menu's "Tab sessions", to open again later in a new window, add
//! to a window or put in place of its tabs.
//!
//! New in the native app, from the session managers of Dolphin and the
//! browsers. Windows 11 File Explorer has none, so the submenu shows only
//! in the app's own tab menu (Settings' "Show more items in the tab menu")
//! while Settings' "Named tab sessions" is on, which Pure Windows mode
//! turns off. A session holds what a start reopens ([`SavedSession`]):
//! each tab's panes, history, selection and scroll position; the Settings
//! tab is never saved. The sessions are [`ox_core::session::NamedSessions`],
//! shared by every window through [`crate::app_context::AppContext`].
//!
//! The submenu offers "Save current tabs as session…", then the sessions,
//! each of which opens in a new window, then "Manage sessions…", whose
//! window lists them with their tab count and date to open, add to this
//! window, put in place of its tabs, update with its tabs, rename or
//! delete.

use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::i18n::{format_message, gettext, ngettext};
use ox_core::session::{
    NamedSession, NamedSessions, SavedSession, TabSessionsError, MAX_NAMED_SESSIONS, MAX_SESSION_NAME_CHARS,
};

use super::actions::{plain_action, text_action};
use super::menu_popover::{MenuEntry, MenuItem};
use super::session::TabId;
use super::window_action::WindowAction;
use super::{BrowserWindow, ButtonStyle};
use crate::dialog::Dialog;
use crate::icons::Icon;

/// The width of the Manage sessions window, in pixels.
const MANAGE_WIDTH: i32 = 560;

/// The height of its list of sessions, in pixels.
const LIST_HEIGHT: i32 = 260;

/// The widget name of that list, which finds it in the window.
const LIST_NAME: &str = "tab-sessions-list";

/// The tab menu's "Tab sessions" item and its submenu: Save current tabs
/// as session…, the sessions in `sessions` by name, each opening in a new
/// window, then Manage sessions….
pub(super) fn tab_sessions_item(sessions: &[NamedSession]) -> MenuItem {
    let mut entries: Vec<MenuEntry> = vec![
        MenuItem::new(
            &gettext("Save current tabs as session…"),
            Icon::Add,
            WindowAction::SaveTabSession,
        )
        .into(),
        MenuEntry::Divider,
    ];
    let mut sorted: Vec<&NamedSession> = sessions.iter().collect();
    sorted.sort_by_key(|session| session.name.to_lowercase());
    for session in sorted {
        entries.push(
            MenuItem::with_text_target(
                &session.name,
                Icon::OpenInNewWindow,
                WindowAction::OpenTabSession,
                &session.id,
            )
            .into(),
        );
    }
    if !sessions.is_empty() {
        entries.push(MenuEntry::Divider);
    }
    entries.push(
        MenuItem::new(
            &gettext("Manage sessions…"),
            Icon::Settings,
            WindowAction::ManageTabSessions,
        )
        .into(),
    );
    MenuItem::submenu(
        &gettext("Tab sessions"),
        Icon::SquareMultiple,
        WindowAction::SaveTabSession,
        entries,
    )
}

/// Seconds since 1970 now, for a session's date.
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// "Session 1", or the first number no session in `sessions` has, as the
/// name the Save dialog suggests. One of the first
/// [`MAX_NAMED_SESSIONS`] + 1 numbers is always free.
fn suggested_name(sessions: &[NamedSession]) -> String {
    (1..=MAX_NAMED_SESSIONS + 1)
        .map(|number| format_message("Session {number}", &[("number", &number.to_string())]))
        .find(|name| {
            !sessions
                .iter()
                .any(|session| session.name.to_lowercase() == name.to_lowercase())
        })
        .unwrap_or_default()
}

/// What a session row says under its name: its tab count and when it was
/// saved.
fn session_details(session: &NamedSession) -> String {
    let count = session.tab_count();
    let tabs = ngettext(
        "{count} tab",
        "{count} tabs",
        u64::try_from(count).unwrap_or(u64::MAX),
    )
    .replace("{count}", &count.to_string());
    let date = ox_core::format::date_short_time_text(Some(session.saved_at));
    format_message("{tabs} · Saved {date}", &[("tabs", &tabs), ("date", &date)])
}

impl BrowserWindow {
    /// Adds `win.save-tab-session`, `win.open-tab-session` and
    /// `win.manage-tab-sessions`.
    pub(super) fn install_tab_session_actions(&self) {
        self.add_action_entries([
            plain_action(
                WindowAction::SaveTabSession,
                BrowserWindow::ask_to_save_tab_session,
            ),
            text_action(WindowAction::OpenTabSession, |window, id| {
                if let Some(session) = window.named_session(id) {
                    window.open_tab_session_in_new_window(&session.session);
                }
            }),
            plain_action(
                WindowAction::ManageTabSessions,
                BrowserWindow::manage_tab_sessions,
            ),
        ]);
    }

    /// Whether Settings offers named tab sessions here: on, and not in a
    /// file dialog, which keeps one tab.
    fn offers_tab_sessions(&self) -> bool {
        self.context().settings_data().preferences.named_tab_sessions && !self.is_picking()
    }

    /// The named session `id`, as last read.
    fn named_session(&self, id: &str) -> Option<NamedSession> {
        self.context()
            .tab_sessions()
            .iter()
            .find(|session| session.id == id)
            .cloned()
    }

    /// "Save current tabs as session…": asks for a name, then saves the
    /// window's tabs under it.
    fn ask_to_save_tab_session(&self) {
        if !self.offers_tab_sessions() {
            return;
        }
        let Some(session) = self.saved_session() else {
            self.show_message(&gettext("There are no folder tabs to save."));
            return;
        };
        let count = session.tabs.len();
        let message = ngettext(
            "Saves the open tab under a name, to open it again later.",
            "Saves the {count} open tabs under a name, to open them again later.",
            u64::try_from(count).unwrap_or(u64::MAX),
        )
        .replace("{count}", &count.to_string());
        let dialog = Dialog::new(self, &gettext("Save current tabs as session"), &message);
        let name = suggested_name(&self.context().tab_sessions());
        let entry = dialog.add_text_field(&gettext("Session name:"), &name);
        entry.set_max_length(i32::try_from(MAX_SESSION_NAME_CHARS).unwrap_or(i32::MAX));
        dialog.add_button(&gettext("Save"), ButtonStyle::Accent);
        dialog.add_cancel_button();
        let window = self.downgrade();
        dialog.connect_confirmed(move |dialog| {
            let Some(window) = window.upgrade() else {
                return;
            };
            let name = entry.text().to_string();
            let session = session.clone();
            let shown = dialog.downgrade();
            let window_reply = window.downgrade();
            window.context().update_tab_sessions(
                move |file| file.add(&name, &session, unix_now()),
                move |result| {
                    let Some(dialog) = shown.upgrade() else {
                        return;
                    };
                    match result {
                        Ok(()) => {
                            dialog.finish();
                            if let Some(window) = window_reply.upgrade() {
                                window.show_info(&gettext("Tab session saved."));
                            }
                        }
                        Err(error) => dialog.show_error(&error.to_string()),
                    }
                },
            );
        });
        dialog.open();
    }

    /// Opens `saved` in a new window, in front; says so when none of its
    /// tabs could be opened.
    pub(crate) fn open_tab_session_in_new_window(&self, saved: &SavedSession) -> Option<BrowserWindow> {
        let app = self.application()?;
        let window = BrowserWindow::new(&app, self.context());
        window.restore_session(saved);
        if window.tab_count() == 0 {
            window.destroy();
            self.show_message(&gettext("None of the session's folders could be opened."));
            return None;
        }
        window.present_as_new_window();
        Some(window)
    }

    /// "Add tabs": adds the tabs of `saved` after this window's, the one
    /// that was in front of them in front. False when none was added, for
    /// the caller to say so.
    pub(crate) fn add_tab_session(&self, saved: &SavedSession) -> bool {
        if self.is_picking() || self.refuse_while_tabs_move() {
            return false;
        }
        self.save_tab_view();
        let before = self.tab_count();
        self.restore_session(saved);
        let added = self.tab_count() > before;
        if added {
            self.render_tabs();
        }
        added
    }

    /// "Replace": puts the tabs of `saved` in place of this window's,
    /// which close as Close tab closes them, so Ctrl+Shift+T reopens them.
    /// The tabs stay when none of the session's could be opened: false.
    pub(crate) fn replace_with_tab_session(&self, saved: &SavedSession) -> bool {
        let old: Vec<TabId> = self
            .imp()
            .session
            .borrow()
            .tabs()
            .iter()
            .map(|tab| tab.id)
            .collect();
        if !self.add_tab_session(saved) {
            return false;
        }
        for id in old {
            self.close_tab(id);
        }
        true
    }

    /// "Manage sessions…": the window listing the named sessions.
    fn manage_tab_sessions(&self) {
        if !self.offers_tab_sessions() {
            return;
        }
        let manager = SessionManager::build(self);
        manager.fill(None);
        manager.connect();
        match manager.list.row_at_index(0) {
            Some(row) => {
                manager.list.select_row(Some(&row));
                manager.dialog.open_focusing(&row);
            }
            None => manager.dialog.open(),
        }
    }
}

/// The Manage sessions window and its parts.
struct SessionManager {
    /// The window, a dialog over the browser window.
    dialog: Dialog,
    /// The browser window it opened from, which Add tabs, Replace and
    /// Update work on.
    window: glib::WeakRef<BrowserWindow>,
    /// The sessions, one row each, in the order of `ids`.
    list: gtk::ListBox,
    /// The id of each row's session.
    ids: Rc<std::cell::RefCell<Vec<String>>>,
    /// Says there are none, in place of the list.
    empty: gtk::Label,
    /// The buttons that act on the selected session.
    buttons: SessionButtons,
}

/// The Manage sessions window as its controls' callbacks hold it: weakly,
/// so the window is freed once it closes. The controls own their
/// callbacks, so a callback owning the controls would keep them alive.
#[derive(Clone)]
struct WeakSessionManager {
    dialog: glib::WeakRef<Dialog>,
    window: glib::WeakRef<BrowserWindow>,
    list: glib::WeakRef<gtk::ListBox>,
    ids: Rc<std::cell::RefCell<Vec<String>>>,
    empty: glib::WeakRef<gtk::Label>,
    buttons: [glib::WeakRef<gtk::Button>; 6],
}

impl WeakSessionManager {
    /// The window's parts, while it is still there.
    fn upgrade(&self) -> Option<SessionManager> {
        let [open, add, replace, update, rename, delete] =
            self.buttons.each_ref().map(glib::WeakRef::upgrade);
        Some(SessionManager {
            dialog: self.dialog.upgrade()?,
            window: self.window.clone(),
            list: self.list.upgrade()?,
            ids: Rc::clone(&self.ids),
            empty: self.empty.upgrade()?,
            buttons: SessionButtons {
                open: open?,
                add: add?,
                replace: replace?,
                update: update?,
                rename: rename?,
                delete: delete?,
            },
        })
    }

    /// Runs `act` on the window's parts, while it is still there.
    fn with(&self, act: impl FnOnce(&SessionManager)) {
        if let Some(manager) = self.upgrade() {
            act(&manager);
        }
    }
}

/// What a button of the Manage sessions window does.
type ManagerAction = fn(&SessionManager);

/// The Manage sessions window's buttons beside the list.
struct SessionButtons {
    open: gtk::Button,
    add: gtk::Button,
    replace: gtk::Button,
    update: gtk::Button,
    rename: gtk::Button,
    delete: gtk::Button,
}

impl SessionButtons {
    /// Every button, top to bottom.
    fn all(&self) -> [&gtk::Button; 6] {
        [
            &self.open,
            &self.add,
            &self.replace,
            &self.update,
            &self.rename,
            &self.delete,
        ]
    }
}

/// A button beside the list.
fn side_button(label: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    button.add_css_class(ButtonStyle::Bordered.css_class());
    button.add_css_class("dialog-button");
    button.set_tooltip_text(Some(tooltip));
    button
}

/// The row of `session`: its name, and its tab count and date under it.
fn session_row(session: &NamedSession) -> gtk::ListBoxRow {
    let name = gtk::Label::builder()
        .label(&session.name)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["heading"])
        .build();
    let details_text = session_details(session);
    let details = gtk::Label::builder()
        .label(&details_text)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["dim-label"])
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(8)
        .margin_end(8)
        .build();
    content.append(&name);
    content.append(&details);
    let row = gtk::ListBoxRow::builder().child(&content).build();
    row.update_property(&[gtk::accessible::Property::Label(&format!(
        "{}, {details_text}",
        session.name
    ))]);
    row
}

impl SessionManager {
    /// Builds the window over `window`.
    fn build(window: &BrowserWindow) -> Self {
        let dialog = Dialog::with_title_bar(
            window,
            &gettext("Tab sessions"),
            &gettext("Open, update, rename or delete the tab sessions you saved."),
        );
        dialog.set_default_width(MANAGE_WIDTH);
        dialog.add_css_class("tab-sessions");

        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .activate_on_single_click(false)
            .build();
        list.set_widget_name(LIST_NAME);
        let empty = gtk::Label::builder()
            .label(gettext(
                "No sessions yet. Right-click a tab and choose Tab sessions > Save current tabs as session…",
            ))
            .wrap(true)
            .xalign(0.0)
            .valign(gtk::Align::Start)
            .margin_top(8)
            .margin_start(8)
            .margin_end(8)
            .css_classes(["dim-label"])
            .build();
        let stack = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        stack.append(&list);
        stack.append(&empty);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&stack)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .min_content_height(LIST_HEIGHT)
            .max_content_height(LIST_HEIGHT)
            .hexpand(true)
            .has_frame(true)
            .build();
        let caption = gtk::Label::builder()
            .label(gettext("Sessions:"))
            .xalign(0.0)
            .css_classes(["field-label"])
            .mnemonic_widget(&list)
            .build();
        list.update_relation(&[gtk::accessible::Relation::LabelledBy(&[caption.upcast_ref()])]);

        let buttons = SessionButtons {
            open: side_button(&gettext("Open"), &gettext("Open the session in a new window")),
            add: side_button(
                &gettext("Add tabs"),
                &gettext("Add the session's tabs to this window"),
            ),
            replace: side_button(
                &gettext("Replace"),
                &gettext("Close this window's tabs and open the session's"),
            ),
            update: side_button(
                &gettext("Update with current tabs"),
                &gettext("Save this window's tabs in the session"),
            ),
            rename: side_button(&gettext("Rename…"), &gettext("Rename the session")),
            delete: side_button(&gettext("Delete"), &gettext("Delete the session")),
        };
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .valign(gtk::Align::Start)
            .build();
        for button in buttons.all() {
            column.append(button);
        }
        let columns = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .build();
        columns.append(&scroller);
        columns.append(&column);
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .build();
        body.append(&caption);
        body.append(&columns);
        dialog.add_field(&body);
        dialog.add_button(&gettext("Close"), ButtonStyle::Bordered);
        Self {
            dialog,
            window: window.downgrade(),
            list,
            ids: Rc::default(),
            empty,
            buttons,
        }
    }

    /// A handle that does not keep the window alive.
    fn weak(&self) -> WeakSessionManager {
        WeakSessionManager {
            dialog: self.dialog.downgrade(),
            window: self.window.clone(),
            list: self.list.downgrade(),
            ids: Rc::clone(&self.ids),
            empty: self.empty.downgrade(),
            buttons: self.buttons.all().map(ObjectExt::downgrade),
        }
    }

    /// The browser window it opened from, while it is open.
    fn window(&self) -> Option<BrowserWindow> {
        self.window.upgrade()
    }

    /// Lists the sessions again, `selected` selected, else the first.
    fn fill(&self, selected: Option<&str>) {
        let Some(window) = self.window() else {
            return;
        };
        let mut sessions: Vec<NamedSession> = window.context().tab_sessions().to_vec();
        sessions.sort_by_key(|session| session.name.to_lowercase());
        self.list.remove_all();
        for session in &sessions {
            self.list.append(&session_row(session));
        }
        let ids: Vec<String> = sessions.into_iter().map(|session| session.id).collect();
        let index = selected
            .and_then(|selected| ids.iter().position(|id| id == selected))
            .unwrap_or(0);
        let has_rows = !ids.is_empty();
        self.ids.replace(ids);
        self.list.set_visible(has_rows);
        self.empty.set_visible(!has_rows);
        let row = i32::try_from(index)
            .ok()
            .and_then(|index| self.list.row_at_index(index));
        self.list.select_row(row.as_ref());
        self.follow_selection();
    }

    /// Enables the buttons while a session is selected.
    fn follow_selection(&self) {
        let selected = self.selected_id().is_some();
        for button in self.buttons.all() {
            button.set_sensitive(selected);
        }
    }

    /// The id of the selected session.
    fn selected_id(&self) -> Option<String> {
        let index = usize::try_from(self.list.selected_row()?.index()).ok()?;
        self.ids.borrow().get(index).cloned()
    }

    /// The selected session, as last read.
    fn selected(&self) -> Option<NamedSession> {
        let id = self.selected_id()?;
        self.window()?.named_session(&id)
    }

    /// Connects the list and the buttons, through [`WeakSessionManager`].
    fn connect(&self) {
        let handle = self.weak();
        self.list.connect_selected_rows_changed(glib::clone!(
            #[strong]
            handle,
            move |_| handle.with(SessionManager::follow_selection)
        ));
        self.list.connect_row_activated(glib::clone!(
            #[strong]
            handle,
            move |_, _| handle.with(SessionManager::open_selected)
        ));
        let buttons: [(&gtk::Button, ManagerAction); 6] = [
            (&self.buttons.open, SessionManager::open_selected),
            (&self.buttons.add, |manager| {
                if let (Some(window), Some(session)) = (manager.window(), manager.selected()) {
                    manager.close_if(window.add_tab_session(&session.session));
                }
            }),
            (&self.buttons.replace, |manager| {
                if let (Some(window), Some(session)) = (manager.window(), manager.selected()) {
                    manager.close_if(window.replace_with_tab_session(&session.session));
                }
            }),
            (&self.buttons.update, SessionManager::ask_to_update),
            (&self.buttons.rename, SessionManager::ask_to_rename),
            (&self.buttons.delete, SessionManager::ask_to_delete),
        ];
        for (button, act) in buttons {
            button.connect_clicked(glib::clone!(
                #[strong]
                handle,
                move |_| handle.with(act)
            ));
        }
        let dialog = self.dialog.clone();
        glib::spawn_future_local(async move {
            // Close, Escape and the title bar's close button all close it;
            // so do Open, Add tabs and Replace, through `close`, so this
            // always ends and lets the window go.
            if dialog.next_response().await.is_some() {
                dialog.finish();
            }
        });
    }

    /// Closes the window once its session `opened`, else says none of its
    /// folders could be opened and stays.
    fn close_if(&self, opened: bool) {
        if opened {
            self.dialog.close();
        } else {
            self.dialog
                .show_error(&gettext("None of the session's folders could be opened."));
        }
    }

    /// Opens the selected session in a new window and closes this one.
    fn open_selected(&self) {
        if let (Some(window), Some(session)) = (self.window(), self.selected()) {
            self.dialog.close();
            window.open_tab_session_in_new_window(&session.session);
        }
    }

    /// Runs `change` on the sessions for the answered `question`, then
    /// closes it and lists the sessions again with the session `id`
    /// selected, or shows in it why the change failed.
    fn change(
        &self,
        question: &Dialog,
        id: Option<String>,
        change: impl FnOnce(&NamedSessions) -> Result<Vec<NamedSession>, TabSessionsError> + Send + 'static,
    ) {
        let Some(window) = self.window() else {
            return;
        };
        let manager = self.weak();
        let question = question.downgrade();
        window.context().update_tab_sessions(change, move |result| {
            let Some(question) = question.upgrade() else {
                return;
            };
            match result {
                Ok(()) => {
                    question.finish();
                    manager.with(|manager| {
                        manager.fill(id.as_deref());
                        if let Some(row) = manager.list.selected_row() {
                            row.grab_focus();
                        }
                    });
                }
                Err(error) => question.show_error(&error.to_string()),
            }
        });
    }

    /// "Update with current tabs": asks, then saves the window's tabs in
    /// the selected session in place of its own.
    fn ask_to_update(&self) {
        let (Some(window), Some(session)) = (self.window(), self.selected()) else {
            return;
        };
        let Some(current) = window.saved_session() else {
            self.dialog
                .show_error(&gettext("There are no folder tabs to save."));
            return;
        };
        let count = current.tabs.len();
        let question = ngettext(
            "Replace the tabs saved in “{name}” with the tab open in this window?",
            "Replace the tabs saved in “{name}” with the {count} tabs open in this window?",
            u64::try_from(count).unwrap_or(u64::MAX),
        );
        let question = Dialog::message_box(
            &self.dialog,
            &gettext("Update session"),
            &format_message(
                &question,
                &[("name", &session.name), ("count", &count.to_string())],
            ),
        );
        question.add_button(&gettext("Update"), ButtonStyle::Accent);
        question.add_cancel_button();
        let manager = self.weak();
        question.connect_confirmed(move |question| {
            let id = session.id.clone();
            let current = current.clone();
            manager.with(|manager| {
                manager.change(question, Some(id.clone()), move |file| {
                    file.update(&id, &current, unix_now())
                });
            });
        });
        question.open_on_primary_button();
    }

    /// "Rename…": asks for the selected session's new name.
    fn ask_to_rename(&self) {
        let Some(session) = self.selected() else {
            return;
        };
        let question = Dialog::new(&self.dialog, &gettext("Rename session"), "");
        let entry = question.add_text_field(&gettext("Session name:"), &session.name);
        entry.set_max_length(i32::try_from(MAX_SESSION_NAME_CHARS).unwrap_or(i32::MAX));
        question.add_button(&gettext("Rename"), ButtonStyle::Accent);
        question.add_cancel_button();
        let manager = self.weak();
        question.connect_confirmed(move |question| {
            let id = session.id.clone();
            let name = entry.text().to_string();
            manager.with(|manager| {
                manager.change(question, Some(id.clone()), move |file| file.rename(&id, &name));
            });
        });
        question.open();
    }

    /// "Delete": asks, then deletes the selected session. Its tabs, if
    /// open, stay open.
    fn ask_to_delete(&self) {
        let Some(session) = self.selected() else {
            return;
        };
        let question = Dialog::message_box(
            &self.dialog,
            &gettext("Delete session"),
            &format_message(
                "Delete the session “{name}”? Tabs that are open stay open.",
                &[("name", &session.name)],
            ),
        );
        question.add_button(&gettext("Delete"), ButtonStyle::Accent);
        question.add_cancel_button();
        let manager = self.weak();
        question.connect_confirmed(move |question| {
            let id = session.id.clone();
            manager.with(|manager| manager.change(question, None, move |file| file.delete(&id)));
        });
        question.open_on_primary_button();
    }
}

#[cfg(test)]
mod tests {
    use ox_core::session::{SavedTab, TabSnapshot};
    use serde_json::json;

    use super::super::menu_popover::MenuEntry;
    use super::super::session::PaneSide;
    use super::super::tab_menu::{tab_menu, TabMenuFacts};
    use super::*;
    use crate::test_support::harness::{settle, wait_until, Fixture, OpenedWindows, TestWindow};

    fn tab() -> TabId {
        TabId::from_variant(&1_u64.to_variant()).expect("a tab id is a u64")
    }

    fn named(id: &str, name: &str) -> NamedSession {
        let pane = TabSnapshot::from_json(
            &json!({ "uri": "file:///srv/demo", "history": ["file:///srv/demo"], "index": 0 }),
        )
        .expect("a valid tab");
        NamedSession {
            id: id.to_owned(),
            name: name.to_owned(),
            saved_at: 0,
            session: SavedSession {
                tabs: vec![SavedTab {
                    panes: vec![pane],
                    active_pane: 0,
                }],
                active_tab: 0,
            },
        }
    }

    fn labels(entries: &[MenuEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => item.label.clone(),
                MenuEntry::Divider => "-".to_owned(),
            })
            .collect()
    }

    /// The app's own tab menu offers Tab sessions after Open windows…,
    /// whose submenu saves the tabs, lists the sessions by name, each
    /// opening in a new window, and manages them; it is left out while
    /// Settings' "Named tab sessions" is off, and from Windows 11's menu,
    /// as Pure Windows mode gives it.
    ///
    /// parity: TAB-061
    #[test]
    fn the_tab_menu_offers_tab_sessions_only_in_the_apps_own_menu() {
        let facts = |extra_items, named_sessions| TabMenuFacts {
            is_only_tab: false,
            is_last_tab: false,
            extra_items,
            named_sessions,
        };
        let sessions = [named("b", "photos"), named("a", "Budget")];
        let entries = tab_menu(tab(), facts(true, true), &sessions);
        assert_eq!(
            labels(&entries),
            [
                "Move tab to new window",
                "Move tab to window…",
                "Duplicate tab",
                "Open windows…",
                "Tab sessions",
                "-",
                "Close tab",
                "Close other tabs",
                "Close tabs to the right",
            ]
        );
        let MenuEntry::Item(item) = &entries[4] else {
            panic!("Tab sessions is an item");
        };
        assert_eq!(
            labels(&item.submenu),
            [
                "Save current tabs as session…",
                "-",
                "Budget",
                "photos",
                "-",
                "Manage sessions…",
            ]
        );
        let MenuEntry::Item(budget) = &item.submenu[2] else {
            panic!("a session is an item");
        };
        assert_eq!(budget.action, WindowAction::OpenTabSession.into());
        assert_eq!(budget.target.as_ref().and_then(glib::Variant::str), Some("a"));
        let empty = tab_sessions_item(&[]);
        assert_eq!(
            labels(&empty.submenu),
            ["Save current tabs as session…", "-", "Manage sessions…"]
        );

        for (extra_items, named_sessions) in [(true, false), (false, true), (false, false)] {
            let entries = tab_menu(tab(), facts(extra_items, named_sessions), &sessions);
            assert!(
                !labels(&entries).contains(&"Tab sessions".to_owned()),
                "hidden with more items {extra_items}, sessions {named_sessions}"
            );
        }
    }

    /// A saved window's tabs, a split one included, open in a new window
    /// with the tab and the pane that were in front; added to a window,
    /// they follow its tabs; put in place of its tabs, they are the only
    /// ones left.
    ///
    /// parity: TAB-061
    #[gtk::test]
    fn a_named_session_opens_in_a_new_window_or_joins_or_replaces_tabs() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.window
            .add_tab(&fixture.uri_of("Documents"))
            .expect("a folder");
        test.wait_for_listing("the second tab");
        test.window.split_tab(Some(&fixture.uri())).expect("a folder");
        let saved = test.window.saved_session().expect("tabs to save");
        let split_front = |window: &BrowserWindow| {
            let session = window.imp().session.borrow();
            let front = session.active().expect("a tab in front");
            assert_eq!(front.side, PaneSide::End);
            assert_eq!(front.uri(), fixture.uri());
            let beside = front.beside().expect("the session's second tab is split");
            assert_eq!(beside.uri(), fixture.uri_of("Documents"));
        };

        let opened = test
            .window
            .open_tab_session_in_new_window(&saved)
            .expect("a new window");
        let windows = OpenedWindows::only(&[&test.window]);
        assert_eq!(windows.window(), &opened);
        assert_eq!(opened.tab_count(), 2);
        split_front(&opened);
        drop(windows);

        let other = test.open_beside(&fixture.uri_of("Documents"));
        assert!(other.window.add_tab_session(&saved));
        assert_eq!(other.window.tab_count(), 3, "added after the window's own tab");
        assert_eq!(
            other.window.imp().session.borrow().tabs()[0].uri(),
            fixture.uri_of("Documents")
        );
        split_front(&other.window);

        assert!(other.window.replace_with_tab_session(&saved));
        settle();
        assert_eq!(other.window.tab_count(), 2, "only the session's tabs are left");
        split_front(&other.window);
        other.window.destroy();
    }

    /// Save current tabs as session… saves the window's tabs under the
    /// name typed, which the tab menu then lists; Manage sessions… lists
    /// it too, with its tab count.
    ///
    /// parity: TAB-061
    #[gtk::test]
    fn saving_the_tabs_lists_the_session_in_the_menu_and_the_manager() {
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.window
            .add_tab(&fixture.uri_of("Documents"))
            .expect("a folder");
        test.wait_for_listing("the second tab");

        WindowAction::SaveTabSession.activate_from(&test.window, None);
        let dialog = wait_for_dialog(&test.window);
        let entry = super::super::widget_tree::descendants::<gtk::Entry>(&dialog)
            .into_iter()
            .next()
            .expect("the name field");
        assert_eq!(entry.text(), "Session 1");
        entry.set_text("Quarter plans");
        super::super::widget_tree::descendants::<gtk::Button>(&dialog)
            .into_iter()
            .find(|button| button.label().as_deref() == Some("Save"))
            .expect("the Save button")
            .emit_clicked();
        wait_until("the session is saved", || test.context.tab_sessions().len() == 1);
        let saved = &test.context.tab_sessions()[0];
        assert_eq!(saved.name, "Quarter plans");
        assert_eq!(saved.tab_count(), 2);
        wait_until("the dialog closes", || !dialog.is_visible());

        WindowAction::ManageTabSessions.activate_from(&test.window, None);
        let manager = wait_for_dialog(&test.window);
        let list = super::super::widget_tree::descendants::<gtk::ListBox>(&manager)
            .into_iter()
            .find(|list| list.widget_name() == LIST_NAME)
            .expect("the list of sessions");
        let row = list.row_at_index(0).expect("the session's row");
        let labels: Vec<String> = super::super::widget_tree::descendants::<gtk::Label>(&row)
            .into_iter()
            .map(|label| label.text().to_string())
            .collect();
        assert_eq!(labels[0], "Quarter plans");
        assert!(labels[1].starts_with("2 tabs · Saved "), "{}", labels[1]);

        // Closed, as Close and Escape close it, the window and its
        // controls are freed: their callbacks do not keep them alive.
        let (dialog_left, list_left) = (manager.downgrade(), list.downgrade());
        drop((row, list));
        manager.close();
        drop(manager);
        wait_until("Manage sessions to be freed", || {
            dialog_left.upgrade().is_none() && list_left.upgrade().is_none()
        });
    }

    /// The dialog shown over `window`, once one is.
    fn wait_for_dialog(window: &BrowserWindow) -> Dialog {
        let shown = || {
            gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|widget| widget.downcast::<Dialog>().ok())
                .find(|dialog| {
                    dialog.is_visible() && dialog.transient_for().as_ref() == Some(window.upcast_ref())
                })
        };
        wait_until("a dialog", || shown().is_some());
        shown().expect("a dialog")
    }
}
