// SPDX-License-Identifier: AGPL-3.0-only
//! Every keyboard shortcut of the window and the application in one
//! registry: each command's own keys, and the keys it has now, with the
//! custom keys of Settings > Menus & shortcuts > "Customize keyboard
//! shortcuts" (`customShortcuts`, `ox_core::settings::CustomShortcuts`).
//!
//! The keys are bound in several tables, each where it works: the
//! application's accelerators, which work from any focus
//! ([`super::actions`]); the window's tab, window and history keys
//! ([`super::window_keys`]); the file keys ([`super::file_ops`]); the
//! window-wide selection keys ([`super::selection_keys`]); the history
//! keys handled after the focused widget ([`super::navigation_buttons`]);
//! F6 ([`super::focus_regions`]); the file list's own Backspace and Escape
//! ([`super::input`]); the navigation pane's keypad keys
//! ([`super::folder_tree`]) and the context menu keys
//! ([`super::context_menu`]). Each table keeps its own keys as written,
//! and [`default_bindings`] reads them all.
//!
//! A command is named as the keyboard shortcuts window names it: its
//! action's detailed name (`win.refresh`, `win.view::details`) or the name
//! of a key without an action (`region-next`). A command the user gave
//! keys has those keys instead of its own in every table that binds it,
//! while "Use custom keyboard shortcuts" (`useCustomShortcuts`) is on;
//! Pure Windows mode turns it off, and the stored keys wait for it. The
//! context menu keys and the navigation pane's keypad keys are Windows'
//! own keys where the keyboard is, and are not changed.
//!
//! When the custom keys change ([`set_custom_shortcuts`]), the
//! application's accelerators are set again and every window refills the
//! shortcut controllers it made with [`BrowserWindow::add_shortcut_table`],
//! so a new key works, and an old one stops, at once. The keyboard
//! shortcuts window, the command palette and the menus read the keys
//! from here too.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::gdk;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::settings::CustomShortcuts;

use super::shortcuts_window::{describe, key_labels, Group};
use super::BrowserWindow;

/// Where a command's keys are bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Table {
    /// The application's accelerators, from any focus.
    Accelerators,
    /// The tab, window and history keys, before the focused widget.
    Window,
    /// The file keys, after the focused widget (Ctrl+A before it).
    Files,
    /// Ctrl+A and Escape where focus is outside the file list.
    Selection,
    /// The history keys, after the focused widget.
    History,
    /// F6 and Shift+F6.
    Regions,
    /// The file list's own Backspace and Escape.
    FileList,
    /// The navigation pane's keypad keys, which are not changed.
    NavigationPane,
    /// The Menu key and Shift+F10, which are not changed.
    ContextMenu,
}

impl Table {
    /// Whether the table's keys keep their own keys whatever the user
    /// chose: keys taken where the keyboard is, as Windows has them.
    pub(crate) const fn is_fixed(self) -> bool {
        matches!(self, Table::NavigationPane | Table::ContextMenu)
    }
}

/// One table's keys for one command, as the table writes them:
/// alternatives split at `|`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DefaultBinding {
    pub(crate) table: Table,
    pub(crate) command: String,
    pub(crate) keys: String,
}

/// Every command's own keys, table by table, in the order the keyboard
/// shortcuts window and the Settings page list them.
pub(crate) fn default_bindings() -> Vec<DefaultBinding> {
    let mut all = Vec::new();
    let mut add = |table: Table, bindings: Vec<(String, String)>| {
        all.extend(
            bindings
                .into_iter()
                .map(|(command, keys)| DefaultBinding { table, command, keys }),
        );
    };
    add(Table::Accelerators, super::actions::default_accelerators());
    add(Table::Window, owned(super::window_keys::window_key_bindings()));
    add(Table::Files, owned(super::file_ops::file_key_bindings()));
    add(
        Table::Selection,
        owned(super::selection_keys::selection_key_bindings()),
    );
    add(
        Table::History,
        owned(super::navigation_buttons::navigation_key_bindings()),
    );
    add(Table::Regions, owned(super::focus_regions::region_key_bindings()));
    add(Table::FileList, owned(super::input::file_list_key_bindings()));
    add(
        Table::NavigationPane,
        owned(super::folder_tree::tree_key_bindings()),
    );
    add(
        Table::ContextMenu,
        owned([
            ("menu-key".to_owned(), super::context_menu::MENU_KEY),
            ("win.context-menu".to_owned(), super::context_menu::SHIFT_F10_KEY),
        ]),
    );
    all
}

/// `bindings` with their keys owned.
fn owned(bindings: impl IntoIterator<Item = (String, &'static str)>) -> Vec<(String, String)> {
    bindings
        .into_iter()
        .map(|(command, keys)| (command, keys.to_owned()))
        .collect()
}

thread_local! {
    /// The custom keys that work now: `None` while Settings keeps none or
    /// "Use custom keyboard shortcuts" is off.
    static CUSTOM: RefCell<Option<Rc<CustomShortcuts>>> = const { RefCell::new(None) };
}

/// Makes `shortcuts` the custom keys that work, or none with `None`;
/// whether that changed anything.
pub(crate) fn set_custom(shortcuts: Option<&CustomShortcuts>) -> bool {
    let wanted = shortcuts.filter(|shortcuts| !shortcuts.is_empty());
    CUSTOM.with(|custom| {
        let mut custom = custom.borrow_mut();
        if custom.as_deref() == wanted {
            return false;
        }
        *custom = wanted.map(|shortcuts| Rc::new(shortcuts.clone()));
        true
    })
}

/// The custom keys working now.
fn custom_now() -> Option<Rc<CustomShortcuts>> {
    CUSTOM.with(|custom| custom.borrow().clone())
}

/// The keys of `keys` the app binds for `command`: those GTK reads as a
/// key, and bare Backspace only for Back, which the file list alone takes
/// (as it erases a typed prefix there first).
fn usable_keys(command: &str, keys: &[String]) -> Vec<String> {
    keys.iter()
        .filter(|key| gtk::accelerator_parse(key.as_str()).is_some())
        .filter(|key| command == "win.back" || !is_bare_backspace(key))
        .cloned()
        .collect()
}

/// Whether `key` is Backspace without a modifier.
fn is_bare_backspace(key: &str) -> bool {
    gtk::accelerator_parse(key) == Some((gdk::Key::BackSpace, gdk::ModifierType::empty()))
}

/// The keys the user gave `command` in `custom`, when it has some there;
/// a fixed command keeps its own.
fn custom_keys_in(custom: Option<&CustomShortcuts>, command: &str) -> Option<Vec<String>> {
    if is_fixed_command(command) {
        return None;
    }
    custom?.get(command).map(|keys| usable_keys(command, keys))
}

/// The custom keys of `command` working now, if it has any.
pub(crate) fn custom_keys(command: &str) -> Option<Vec<String>> {
    custom_keys_in(custom_now().as_deref(), command)
}

/// The commands whose keys are Windows' own keys where the keyboard is,
/// which are not changed: the Menu key, Shift+F10 and the navigation
/// pane's keypad keys ([`Table::is_fixed`]).
const FIXED_COMMANDS: [&str; 5] = [
    "menu-key",
    "win.context-menu",
    "tree-open",
    "tree-close",
    "tree-open-all",
];

/// Whether `command`'s keys are not changed.
pub(crate) fn is_fixed_command(command: &str) -> bool {
    FIXED_COMMANDS.contains(&command)
}

/// The keys a table binds for its entries: each entry's own keys, or, for
/// a command the user gave keys, those keys at its first entry in the
/// table and none at the others. `custom` says which; a custom key works
/// whether or not Settings keeps the app's extra keys. An entry left
/// without keys is left out.
pub(crate) fn table_keys<T>(entries: impl IntoIterator<Item = (T, String, String)>) -> Vec<TableKeys<T>> {
    let custom = custom_now();
    let mut given: Vec<String> = Vec::new();
    let mut table = Vec::new();
    for (entry, command, defaults) in entries {
        let (keys, is_custom) = match custom_keys_in(custom.as_deref(), &command) {
            Some(_) if given.contains(&command) => continue,
            Some(keys) => {
                given.push(command);
                // The file list alone takes Backspace ([`usable_keys`]).
                let keys: Vec<String> = keys.into_iter().filter(|key| !is_bare_backspace(key)).collect();
                (keys.join("|"), true)
            }
            None => (defaults, false),
        };
        if !keys.is_empty() {
            table.push(TableKeys {
                entry,
                keys,
                custom: is_custom,
            });
        }
    }
    table
}

/// One entry of a table and the keys it binds now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TableKeys<T> {
    /// What the table runs for the keys.
    pub(crate) entry: T,
    /// The keys, alternatives split at `|`.
    pub(crate) keys: String,
    /// Whether they are the user's.
    pub(crate) custom: bool,
}

/// Whether the file list's own `key` still runs `command`: always, unless
/// the user gave the command other keys.
pub(crate) fn file_list_keeps(command: &str, key: &str) -> bool {
    custom_keys(command).is_none_or(|keys| keys.iter().any(|custom| same_key(custom, key)))
}

/// Every binding of the window's tables, not the application's
/// accelerators, with the keys it binds now and whether they are the
/// user's, for the keyboard shortcuts window and the command palette.
pub(crate) fn table_bindings() -> Vec<(String, String, bool)> {
    let entries = default_bindings()
        .into_iter()
        .filter(|binding| binding.table != Table::Accelerators)
        .map(|binding| (binding.command.clone(), binding.command, binding.keys));
    table_keys(entries)
        .into_iter()
        .map(|TableKeys { entry, keys, custom }| (entry, keys, custom))
        .collect()
}

/// A command of the registry, as Settings lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShortcutCommand {
    /// Its name, as `customShortcuts` stores it.
    pub(crate) name: String,
    /// Its group in the keyboard shortcuts window.
    pub(crate) group: Group,
    /// What it does, as the keyboard shortcuts window says it.
    pub(crate) label: String,
    /// Its own keys, from every table, each once.
    pub(crate) defaults: Vec<String>,
    /// Whether its keys are Windows' own keys where the keyboard is,
    /// which are not changed.
    pub(crate) fixed: bool,
}

/// Every command with keys, once each, in the order of the keyboard
/// shortcuts window's groups; the Menu key and Shift+F10, which are not
/// changed and do the same, are one line.
pub(crate) fn commands() -> Vec<ShortcutCommand> {
    let mut commands: Vec<ShortcutCommand> = Vec::new();
    for binding in default_bindings() {
        let keys = binding.keys.split('|').map(str::to_owned);
        if let Some(known) = commands.iter_mut().find(|known| known.name == binding.command) {
            for key in keys {
                if !known.defaults.iter().any(|other| same_key(other, &key)) {
                    known.defaults.push(key);
                }
            }
            continue;
        }
        let Some((group, label)) = describe(&binding.command) else {
            continue;
        };
        // The Menu key and Shift+F10 both open the context menu: one line.
        let fixed = binding.table.is_fixed();
        if let Some(same) = commands
            .iter_mut()
            .find(|known| fixed && known.fixed && known.group == group && known.label == label)
        {
            for key in binding.keys.split('|') {
                if !same.defaults.iter().any(|other| same_key(other, key)) {
                    same.defaults.push(key.to_owned());
                }
            }
            continue;
        }
        let mut defaults: Vec<String> = Vec::new();
        for key in keys {
            if !defaults.iter().any(|other| same_key(other, &key)) {
                defaults.push(key);
            }
        }
        commands.push(ShortcutCommand {
            name: binding.command,
            group,
            label,
            defaults,
            fixed,
        });
    }
    commands.sort_by_key(|command| command.group);
    commands
}

/// The keys `command` has with the custom keys `custom` (`None` while they
/// are off): the user's, or its own.
pub(crate) fn keys_with(command: &ShortcutCommand, custom: Option<&CustomShortcuts>) -> Vec<String> {
    custom_keys_in(custom, &command.name).unwrap_or_else(|| command.defaults.clone())
}

/// What `keys` read as, as the keyboard shortcuts window writes them
/// ("Ctrl+Shift+N"), keypad duplicates left out.
pub(crate) fn labels_of(keys: &[String]) -> Vec<String> {
    key_labels(keys.iter().map(String::as_str))
}

/// A key as GTK reads it, with a letter in lower case, so `<Control>A`
/// and `<Primary>a` compare equal.
fn parsed_key(key: &str) -> Option<(gdk::Key, gdk::ModifierType)> {
    let (key, modifiers) = gtk::accelerator_parse(key)?;
    Some((key.to_lower(), modifiers))
}

/// Whether `one` and `other` are the same key, however they are spelt.
pub(crate) fn same_key(one: &str, other: &str) -> bool {
    match (parsed_key(one), parsed_key(other)) {
        (Some(one), Some(other)) => one == other,
        _ => one == other,
    }
}

/// Why a key pressed for a command is not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// A key that types or moves without Ctrl, Alt or Super.
    NeedsModifier,
    /// A key another command has, named by its label.
    Taken(String),
}

impl Refusal {
    /// What the capture dialog says.
    pub(crate) fn message(&self) -> String {
        match self {
            Refusal::NeedsModifier => ox_core::i18n::gettext_static(
                "Hold Ctrl, Alt or Super with this key. Only F1 to F12, Delete, Insert and Backspace work alone.",
            )
            .to_owned(),
            Refusal::Taken(command) => ox_core::i18n::format_message(
                "Already assigned to {command}. Clear that shortcut first.",
                &[("command", command)],
            ),
        }
    }
}

/// The keys that work without Ctrl, Alt or Super: F1 to F12, Delete,
/// Insert and Backspace.
fn works_alone(key: gdk::Key) -> bool {
    let function_keys = [
        gdk::Key::F1,
        gdk::Key::F2,
        gdk::Key::F3,
        gdk::Key::F4,
        gdk::Key::F5,
        gdk::Key::F6,
        gdk::Key::F7,
        gdk::Key::F8,
        gdk::Key::F9,
        gdk::Key::F10,
        gdk::Key::F11,
        gdk::Key::F12,
    ];
    function_keys.contains(&key)
        || matches!(
            key,
            gdk::Key::Delete
                | gdk::Key::KP_Delete
                | gdk::Key::Insert
                | gdk::Key::KP_Insert
                | gdk::Key::BackSpace
        )
}

/// The keys the window takes where the keyboard is, with no binding, that
/// no command may have: Ctrl+Spacebar and Ctrl with an arrow, which move
/// and select in the file list, with their names.
fn keys_taken_by_lists() -> Vec<(&'static str, &'static str)> {
    let select = ox_core::i18n::gettext_static("Select or clear the item the keyboard is on");
    let move_to = ox_core::i18n::gettext_static("Move to an item without selecting it");
    vec![
        ("<Control>space", select),
        ("<Control>Left", move_to),
        ("<Control>Right", move_to),
        ("<Control>Up", move_to),
        ("<Control>Down", move_to),
    ]
}

/// The modifiers that make a key a shortcut.
fn shortcut_modifiers() -> gdk::ModifierType {
    gdk::ModifierType::CONTROL_MASK
        | gdk::ModifierType::ALT_MASK
        | gdk::ModifierType::SUPER_MASK
        | gdk::ModifierType::META_MASK
        | gdk::ModifierType::HYPER_MASK
}

/// `key` with `modifiers` as `customShortcuts` stores it, when `command`
/// may have it with the custom keys `custom`: a key that types or moves
/// needs Ctrl, Alt or Super (F1 to F12, Delete, Insert and Backspace work
/// alone), and no other command may have it, nor the file list's own
/// keys.
pub(crate) fn check_key(
    command: &str,
    key: gdk::Key,
    modifiers: gdk::ModifierType,
    custom: Option<&CustomShortcuts>,
) -> Result<String, Refusal> {
    let modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
    if !modifiers.intersects(shortcut_modifiers()) && !works_alone(key) {
        return Err(Refusal::NeedsModifier);
    }
    let accelerator = gtk::accelerator_name(key.to_lower(), modifiers).to_string();
    for (taken, label) in keys_taken_by_lists() {
        if same_key(taken, &accelerator) {
            return Err(Refusal::Taken(label.to_owned()));
        }
    }
    for other in commands().iter().filter(|other| other.name != command) {
        if keys_with(other, custom)
            .iter()
            .any(|key| same_key(key, &accelerator))
        {
            return Err(Refusal::Taken(other.label.clone()));
        }
    }
    Ok(accelerator)
}

/// The key a key press with `key` and `modifiers` is, as a shortcut reads
/// it: a letter in lower case, and Shift+Tab as Tab, as GTK writes it.
pub(crate) fn pressed_key(key: gdk::Key, modifiers: gdk::ModifierType) -> (gdk::Key, gdk::ModifierType) {
    let key = if key == gdk::Key::ISO_Left_Tab {
        gdk::Key::Tab
    } else {
        key.to_lower()
    };
    (key, modifiers & gtk::accelerator_get_default_mod_mask())
}

/// The shortcut a menu shows for the command `command`, whose own shortcut
/// the menu writes as `own`: the user's first key while they gave the
/// command keys, none when they gave it none, else `own`.
pub(crate) fn menu_shortcut(command: &str, own: &'static str) -> Option<String> {
    match custom_keys(command) {
        Some(keys) => labels_of(&keys).into_iter().next(),
        None => Some(own.to_owned()),
    }
}

/// Gives the application's accelerators and every window's tables the
/// custom keys `shortcuts`, or none while `on` is false, as Settings says.
pub(crate) fn set_custom_shortcuts(app: &gtk::Application, on: bool, shortcuts: &CustomShortcuts) {
    if !set_custom(on.then_some(shortcuts)) {
        return;
    }
    super::actions::apply_accelerators(app);
    for window in app.windows() {
        if let Ok(window) = window.downcast::<BrowserWindow>() {
            window.refill_shortcut_tables();
        }
    }
}

/// A shortcut controller of the window and what fills it with its
/// table's keys.
#[derive(Clone)]
pub(crate) struct ShortcutTable {
    controller: gtk::ShortcutController,
    fill: Rc<dyn Fn(&gtk::ShortcutController)>,
}

impl std::fmt::Debug for ShortcutTable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ShortcutTable")
            .field("controller", &self.controller)
            .finish_non_exhaustive()
    }
}

impl BrowserWindow {
    /// Adds `controller` to the window with the keys `fill` gives it, and
    /// fills it again whenever the custom keys change.
    pub(super) fn add_shortcut_table(
        &self,
        controller: &gtk::ShortcutController,
        fill: impl Fn(&gtk::ShortcutController) + 'static,
    ) {
        fill(controller);
        self.add_controller(controller.clone());
        self.imp().shortcut_tables.borrow_mut().push(ShortcutTable {
            controller: controller.clone(),
            fill: Rc::new(fill),
        });
    }

    /// Fills every table [`Self::add_shortcut_table`] added again, in
    /// place, so each keeps its turn among the window's controllers.
    pub(crate) fn refill_shortcut_tables(&self) {
        let tables = self.imp().shortcut_tables.borrow().clone();
        for ShortcutTable { controller, fill } in tables {
            while let Some(shortcut) = controller.item(0).and_downcast::<gtk::Shortcut>() {
                controller.remove_shortcut(&shortcut);
            }
            fill(&controller);
        }
    }
}

/// Uses the custom keys `shortcuts` until dropped, for tests.
#[cfg(test)]
pub(super) struct CustomShortcutsOn {
    app: gtk::Application,
}

#[cfg(test)]
impl CustomShortcutsOn {
    /// Gives `app` the custom keys `shortcuts`.
    pub(super) fn new(app: &gtk::Application, shortcuts: &[(&str, &[&str])]) -> Self {
        let shortcuts: CustomShortcuts = shortcuts
            .iter()
            .map(|(command, keys)| {
                (
                    (*command).to_owned(),
                    keys.iter().map(|key| (*key).to_owned()).collect(),
                )
            })
            .collect();
        set_custom_shortcuts(app, true, &shortcuts);
        Self { app: app.clone() }
    }
}

#[cfg(test)]
impl Drop for CustomShortcutsOn {
    fn drop(&mut self) {
        set_custom_shortcuts(&self.app, false, &CustomShortcuts::new());
    }
}
