// SPDX-License-Identifier: AGPL-3.0-only
//! Installed service actions appear only after explicit per-action opt-in.
use super::{
    actions::{plain_action, text_action},
    menu_popover::{MenuEntry, MenuItem},
    window_action::WindowAction,
    BrowserWindow, ButtonStyle,
};
use crate::dialog::{self, Dialog};
use crate::icons::Icon;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use ox_core::service_actions::{self, AppliesTo, ServiceAction};
use ox_core::settings::PreferencesUpdate;

/// How the Service actions dialog was answered: the actions checked
/// then, or Cancel.
enum ServiceActionsAnswer {
    Save(Vec<String>),
    Add(Vec<String>),
    Cancel,
}

/// A service menu tree node, keeping the installer's group order.
enum ServiceMenuNode {
    Item(MenuEntry),
    Group {
        label: String,
        children: Vec<ServiceMenuNode>,
    },
}

fn insert_service_action(nodes: &mut Vec<ServiceMenuNode>, path: &[String], action: &ServiceAction) {
    let Some((label, rest)) = path.split_first() else {
        nodes.push(ServiceMenuNode::Item(
            MenuItem::with_text_target(
                &action.label,
                Icon::Apps,
                WindowAction::RunServiceAction,
                &action.id,
            )
            .into(),
        ));
        return;
    };
    let index = nodes.iter().position(|node| {
        matches!(
            node,
            ServiceMenuNode::Group { label: existing, .. } if existing == label
        )
    });
    let index = match index {
        Some(index) => index,
        None => {
            nodes.push(ServiceMenuNode::Group {
                label: label.clone(),
                children: Vec::new(),
            });
            nodes.len() - 1
        }
    };
    if let ServiceMenuNode::Group { children, .. } = &mut nodes[index] {
        insert_service_action(children, rest, action);
    }
}

fn service_menu_entries(nodes: Vec<ServiceMenuNode>) -> Vec<MenuEntry> {
    nodes
        .into_iter()
        .map(|node| match node {
            ServiceMenuNode::Item(entry) => entry,
            ServiceMenuNode::Group { label, children } => MenuItem::submenu(
                &label,
                Icon::Apps,
                WindowAction::ManageServiceActions,
                service_menu_entries(children),
            )
            .into(),
        })
        .collect()
}

impl BrowserWindow {
    pub(super) fn install_service_actions(&self) {
        self.add_action_entries([
            plain_action(WindowAction::ManageServiceActions, |window| {
                glib::spawn_future_local(glib::clone!(
                    #[weak]
                    window,
                    async move {
                        window.manage_service_actions().await;
                    }
                ));
            }),
            text_action(WindowAction::RunServiceAction, |window, id| {
                let id = id.to_owned();
                let selection = window.service_selection();
                let folder = window.current_uri().unwrap_or_default();
                glib::spawn_future_local(glib::clone!(
                    #[weak]
                    window,
                    async move {
                        window.run_service_action(&id, &selection, &folder).await;
                    }
                ));
            }),
        ]);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = window)]
            self,
            async move {
                window
                    .imp()
                    .service_actions
                    .replace(service_actions::discover().await);
            }
        ));
    }

    fn service_selection(&self) -> Vec<(String, String)> {
        let locations = self.imp().locations.borrow();
        if self
            .current_uri()
            .is_some_and(|uri| locations.is_snapshot_location(&uri))
            || self
                .folder_pane()
                .model()
                .selected_items()
                .iter()
                .any(|item| locations.is_snapshot_location(&item.entry().uri))
        {
            return Vec::new();
        }
        self.folder_pane()
            .model()
            .selected_items()
            .iter()
            .filter_map(|item| {
                let entry = item.entry();
                if !entry.can_operate || entry.is_virtual {
                    return None;
                }
                let mime = if entry.is_dir {
                    "inode/directory".into()
                } else {
                    entry
                        .content_type
                        .clone()
                        .unwrap_or_else(|| "application/octet-stream".into())
                };
                Some((entry.uri.clone(), mime))
            })
            .collect()
    }

    pub(super) fn append_service_actions(&self, entries: &mut Vec<MenuEntry>, with_configure: bool) {
        let enabled = self.context().settings_data().preferences.enabled_service_actions;
        let selection = self.service_selection();
        let actions = self.imp().service_actions.borrow();
        let available: Vec<&ServiceAction> = actions
            .iter()
            .filter(|action| enabled.contains(&action.id) && action.accepts(&selection))
            .collect();
        let mut top_level = Vec::new();
        let mut regular = Vec::new();
        for action in available {
            if action.top_level && !action.menu_path.is_empty() {
                top_level.push(action);
            } else {
                regular.push(action);
            }
        }
        let mut roots: Vec<ServiceMenuNode> = Vec::new();
        for action in top_level {
            insert_service_action(&mut roots, &action.menu_path, action);
        }
        entries.extend(service_menu_entries(roots));
        let available: Vec<MenuEntry> = regular
            .into_iter()
            .map(|action| {
                MenuItem::with_text_target(
                    &action.name,
                    Icon::Apps,
                    WindowAction::RunServiceAction,
                    &action.id,
                )
                .into()
            })
            .collect();
        if !available.is_empty() {
            entries.push(
                MenuItem::submenu(
                    ox_core::i18n::gettext_static("Service actions"),
                    Icon::Apps,
                    WindowAction::ManageServiceActions,
                    available,
                )
                .into(),
            );
        }
        if with_configure {
            entries.push(
                MenuItem::new(
                    ox_core::i18n::gettext_static("Configure service actions…"),
                    Icon::Settings,
                    WindowAction::ManageServiceActions,
                )
                .into(),
            );
        }
    }

    async fn manage_service_actions(&self) {
        let mut enabled = self.context().settings_data().preferences.enabled_service_actions;
        loop {
            match self.service_actions_dialog(&enabled).await {
                ServiceActionsAnswer::Save(chosen) => {
                    self.save_enabled_service_actions(chosen);
                    return;
                }
                // The choices so far stay until Save; a new action is
                // enabled with them.
                ServiceActionsAnswer::Add(chosen) => {
                    enabled = chosen;
                    if let Some(action) = self.add_service_action().await {
                        enabled.push(action.id);
                    }
                }
                ServiceActionsAnswer::Cancel => return,
            }
        }
    }

    /// The Service actions dialog, with the actions in `enabled` checked.
    async fn service_actions_dialog(&self, enabled: &[String]) -> ServiceActionsAnswer {
        let actions = service_actions::discover().await;
        self.imp().service_actions.replace(actions.clone());
        let prompt = Dialog::new(self, ox_core::i18n::gettext_static("Service actions"), ox_core::i18n::gettext_static("Enable only actions you trust. Enabled programs run with your permissions when chosen from an item’s menu. Edited definitions must be enabled again."));
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let checks: Vec<(ServiceAction, gtk::CheckButton)> = actions
            .into_iter()
            .map(|action| {
                let check = gtk::CheckButton::with_label(&action.name);
                check.set_active(enabled.contains(&action.id));
                check.set_tooltip_text(Some(&action.path.display().to_string()));
                rows.append(&check);
                (action, check)
            })
            .collect();
        // Add action… is one of the commands from other Linux file
        // managers, offered only while Settings turns them on.
        let can_add = self.linux_file_manager_commands();
        if checks.is_empty() && !can_add {
            prompt.add_note(ox_core::i18n::gettext_static("No supported actions are installed. Add KDE .desktop service menus to your XDG data folder’s kio/servicemenus directory, or executable scripts to nautilus/scripts. Embedded shell substitutions and terminal actions are not supported."));
        } else if checks.is_empty() {
            prompt.add_note(ox_core::i18n::gettext_static("No supported actions are installed. Add one here, add KDE .desktop service menus to your XDG data folder’s kio/servicemenus directory, or add executable scripts to nautilus/scripts. Embedded shell substitutions and terminal actions are not supported."));
        } else {
            let scroll = gtk::ScrolledWindow::builder()
                .child(&rows)
                .max_content_height(320)
                .propagate_natural_height(true)
                .build();
            prompt.add_labelled(ox_core::i18n::gettext_static("Installed actions"), &scroll);
        }
        let add = can_add.then(|| {
            prompt.add_button(
                ox_core::i18n::gettext_static("Add action…"),
                ButtonStyle::Bordered,
            )
        });
        prompt.add_cancel_button();
        let save = prompt.add_button(ox_core::i18n::gettext_static("Save"), ButtonStyle::Accent);
        prompt.open();
        let answer = prompt.next_response().await;
        prompt.finish();
        let chosen = || {
            checks
                .iter()
                .filter(|(_, check)| check.is_active())
                .map(|(action, _)| action.id.clone())
                .collect()
        };
        match answer {
            Some(answer) if answer == save => ServiceActionsAnswer::Save(chosen()),
            Some(answer) if Some(answer) == add => ServiceActionsAnswer::Add(chosen()),
            _ => ServiceActionsAnswer::Cancel,
        }
    }

    /// Asks for a new action's name, command and items, and saves it as a
    /// service menu; `None` when the user cancels.
    async fn add_service_action(&self) -> Option<ServiceAction> {
        let dialog = Dialog::new(self, ox_core::i18n::gettext_static("Add action"), ox_core::i18n::gettext_static("Put %f where the path of one selected item goes, or %F for all of them. Each path is passed to the program as its own argument, never through a shell."));
        let name = dialog.add_text_field(ox_core::i18n::gettext_static("Name"), "");
        let command = dialog.add_text_field(ox_core::i18n::gettext_static("Command"), "");
        let shown_for = gtk::DropDown::from_strings(&[
            ox_core::i18n::gettext_static("Files and folders"),
            ox_core::i18n::gettext_static("Files"),
            ox_core::i18n::gettext_static("Folders"),
        ]);
        // Sized as the Compress dialog's drop-downs, not stretched across.
        shown_for.set_halign(gtk::Align::Start);
        shown_for.set_size_request(220, -1);
        shown_for.add_css_class("dialog-choice");
        dialog.add_labelled(ox_core::i18n::gettext_static("Show for"), &shown_for);
        dialog.add_cancel_button();
        dialog.add_button(ox_core::i18n::gettext_static("Add"), ButtonStyle::Accent);
        dialog.open();
        loop {
            dialog.next_response().await?;
            let applies_to = match shown_for.selected() {
                1 => AppliesTo::Files,
                2 => AppliesTo::Folders,
                _ => AppliesTo::Everything,
            };
            match service_actions::create(&name.text(), &command.text(), applies_to).await {
                Ok(action) => {
                    dialog.finish();
                    return Some(action);
                }
                Err(message) => dialog.show_error(&message),
            }
        }
    }

    fn save_enabled_service_actions(&self, enabled_service_actions: Vec<String>) {
        self.context().update_preferences(
            PreferencesUpdate {
                enabled_service_actions: Some(enabled_service_actions),
                ..PreferencesUpdate::default()
            },
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                move |result| {
                    if let Err(error) = result {
                        window.show_message(&ox_core::i18n::format_message(
                            "Could not save service actions: {error}",
                            &[("error", &error.to_string())],
                        ));
                    }
                }
            ),
        );
    }

    async fn run_service_action(&self, id: &str, selection: &[(String, String)], folder: &str) {
        if !self
            .context()
            .settings_data()
            .preferences
            .enabled_service_actions
            .iter()
            .any(|enabled| enabled == id)
        {
            return;
        }
        if self.imp().locations.borrow().is_snapshot_location(folder)
            || selection
                .iter()
                .any(|(uri, _)| self.imp().locations.borrow().is_snapshot_location(uri))
        {
            return;
        }
        // Discover again: replacing or editing an enabled definition revokes its opt-in.
        let actions = service_actions::discover().await;
        let Some(action) = actions
            .into_iter()
            .find(|action| action.id == id && action.accepts(selection))
        else {
            self.show_message(ox_core::i18n::gettext_static(
                "This service action changed or no longer matches the selection. Configure it again.",
            ));
            return;
        };
        let uris: Vec<String> = selection.iter().map(|(uri, _)| uri.clone()).collect();
        let result = async {
            let command = action.command(&uris, folder)?;
            let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
            if let Some(directory) = command.directory {
                launcher.set_cwd(directory);
            }
            for (key, value) in command.environment {
                launcher.setenv(key, value, true);
            }
            let argv: Vec<&std::ffi::OsStr> = command.argv.iter().map(AsRef::as_ref).collect();
            let said = |error: glib::Error| ox_core::system_error::message_of(&error);
            let child = launcher.spawn(&argv).map_err(said)?;
            child.wait_check_future().await.map_err(said)
        }
        .await;
        if let Err(error) = result {
            dialog::show_message(
                self,
                ox_core::i18n::gettext_static("Service action failed"),
                &error,
            )
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use gtk::prelude::*;

    use crate::dialog::Dialog;
    use crate::test_support::harness::{wait_until, Fixture, TestWindow};
    use crate::window::tests::file_ops_support::dialog_over;
    use crate::window::widget_tree::descendants;

    /// Presses the button labelled `label` in `dialog`.
    fn press(dialog: &Dialog, label: &str) {
        descendants::<gtk::Button>(dialog)
            .into_iter()
            .find(|button| button.label().as_deref() == Some(label))
            .unwrap_or_else(|| panic!("a {label} button"))
            .emit_clicked();
    }

    /// The dialog over `test` once it has a check box labelled `label`.
    fn dialog_listing(test: &TestWindow, label: &str) -> (Dialog, gtk::CheckButton) {
        let found = || {
            let dialog = dialog_over(test)?;
            let check = descendants::<gtk::CheckButton>(&dialog)
                .into_iter()
                .find(|check| check.label().as_deref() == Some(label))?;
            Some((dialog, check))
        };
        wait_until("the dialog to list the action", || found().is_some());
        found().expect("wait_until returned once it was listed")
    }

    /// Add action… in the Service actions dialog saves the action as a
    /// service menu the user owns, lists it checked, and Save enables it.
    ///
    /// parity: CMD-024
    #[gtk::test]
    fn an_action_added_in_the_dialog_is_listed_checked_and_saved_enabled() {
        // The action is written to GLib's data folder: only a private one.
        let data_home = std::env::var_os("XDG_DATA_HOME").map(std::path::PathBuf::from);
        assert!(
            data_home
                .as_ref()
                .is_some_and(|folder| folder.starts_with(std::env::temp_dir())),
            "runs only with a private XDG_DATA_HOME; found {data_home:?}"
        );
        assert_eq!(Some(gtk::glib::user_data_dir()), data_home);
        let fixture = Fixture::standard();
        let test = TestWindow::open(&fixture.uri());
        test.set_linux_file_manager_commands(true);
        test.activate("manage-service-actions", None);
        wait_until("the Service actions dialog", || dialog_over(&test).is_some());
        press(&dialog_over(&test).expect("it shows"), "Add action…");

        let fields = || {
            dialog_over(&test)
                .map(|dialog| descendants::<gtk::Entry>(&dialog))
                .unwrap_or_default()
        };
        wait_until("the Add action dialog", || fields().len() == 2);
        let adding = dialog_over(&test).expect("it shows");
        let entries = fields();
        entries[0].set_text("Count lines");
        entries[1].set_text("sh -c 'wc %f'");
        press(&adding, "Add");
        wait_until("the refusal", || adding.error_text().is_some());
        assert!(adding.is_visible(), "a refused command keeps the dialog open");
        assert!(no_definition_saved());
        entries[1].set_text("wc -l %F");
        press(&adding, "Add");

        let (listing, check) = dialog_listing(&test, "Count lines");
        assert!(check.is_active(), "a new action is checked");
        press(&listing, "Save");
        wait_until("the action to be enabled", || {
            test.window
                .context()
                .settings_data()
                .preferences
                .enabled_service_actions
                .iter()
                .any(|id| id.contains("openxplorer-count-lines.desktop"))
        });
    }

    /// Whether no action was saved in the private data folder.
    fn no_definition_saved() -> bool {
        let folder = gtk::glib::user_data_dir().join("kio/servicemenus");
        std::fs::read_dir(folder).map_or(true, |mut entries| entries.next().is_none())
    }
    /// parity: CMD-024
    #[gtk::test]
    fn service_actions_never_receive_read_only_snapshot_selections() {
        let fixture = Fixture::standard();
        let normal = TestWindow::open(&fixture.uri());
        normal.select_named("Notes 2.txt");
        assert_eq!(normal.window.service_selection().len(), 1);
        let folder = fixture.path(".zfs/snapshot/previous");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("example.txt"), "example").unwrap();
        let snapshot = TestWindow::open(&ox_core::location::file_uri(&folder));
        snapshot.select_named("example.txt");
        assert!(snapshot.window.service_selection().is_empty());
        assert!(snapshot.window.administrator_target().is_none());
    }
}
