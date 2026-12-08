// SPDX-License-Identifier: AGPL-3.0-only
//! Custom keyboard shortcuts: the keys the user gave a command in
//! Settings > Menus & shortcuts > "Customize keyboard shortcuts", which
//! replace that command's own keys.
//!
//! Stored as `customShortcuts`, an object from a command to its keys:
//!
//! ```json
//! "customShortcuts": { "win.refresh": ["<Control>F12"], "win.help": [] }
//! ```
//!
//! A command is named as the keyboard shortcuts window names it, by its
//! action's detailed name (`win.refresh`, `win.show-tab-number::1`) or the
//! name of a key without an action (`region-next`); its keys are GTK
//! accelerators (`<Control><Shift>n`, `F5`). An empty list leaves the
//! command without a key. The app checks each key again with GTK and
//! leaves out a command it does not have, so a file edited by hand or
//! written by a later version only loses what this version cannot use.
//!
//! "Use custom keyboard shortcuts" (`useCustomShortcuts`) is one of Pure
//! Windows mode's settings; off, every command has its own keys again, and
//! the custom keys stay stored for when it is turned on.

use std::collections::BTreeMap;

use serde_json::Value;

/// The keys given to each command, by its name.
pub type CustomShortcuts = BTreeMap<String, Vec<String>>;

/// The most commands `customShortcuts` keeps.
pub const MAX_CUSTOM_SHORTCUTS: usize = 200;

/// The most keys one command keeps.
pub const MAX_KEYS_PER_COMMAND: usize = 8;

/// The longest command name kept, such as `win.show-tab-number::1`.
const MAX_COMMAND: usize = 64;

/// The longest key kept, such as `<Control><Shift><Alt>ISO_Left_Tab`.
const MAX_KEY: usize = 64;

/// The longest key name after the modifiers, such as `ISO_Left_Tab`.
const MAX_KEY_NAME: usize = 32;

/// The modifiers a key may hold, as GTK spells them.
const MODIFIERS: [&str; 11] = [
    "Primary", "Control", "Ctrl", "Ctl", "Shift", "Shft", "Alt", "Mod1", "Super", "Meta", "Hyper",
];

/// Whether `command` is a name `customShortcuts` may hold: lower-case
/// letters, digits, dots, dashes and colons, at most 64.
pub fn is_shortcut_command(command: &str) -> bool {
    !command.is_empty()
        && command.len() <= MAX_COMMAND
        && command
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | ':' | '_'))
}

/// Whether `key` reads as a GTK accelerator: modifiers in angle brackets,
/// each one GTK knows, then one key name of letters, digits and
/// underscores. GTK itself decides whether the name is a key; this only
/// keeps text that could be one.
pub fn is_shortcut_key(key: &str) -> bool {
    if key.is_empty() || key.len() > MAX_KEY {
        return false;
    }
    let mut rest = key;
    while let Some(after) = rest.strip_prefix('<') {
        let Some((modifier, tail)) = after.split_once('>') else {
            return false;
        };
        if !MODIFIERS.iter().any(|known| known.eq_ignore_ascii_case(modifier)) {
            return false;
        }
        rest = tail;
    }
    !rest.is_empty()
        && rest.len() <= MAX_KEY_NAME
        && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The entries of `shortcuts` the app may keep: known-looking commands with
/// at most [`MAX_KEYS_PER_COMMAND`] keys that each read as a key, each key
/// once, at most [`MAX_CUSTOM_SHORTCUTS`] commands. The file may have been
/// edited by hand.
pub(super) fn canonical_custom_shortcuts(shortcuts: &CustomShortcuts) -> CustomShortcuts {
    shortcuts
        .iter()
        .filter(|(command, keys)| {
            is_shortcut_command(command)
                && keys.len() <= MAX_KEYS_PER_COMMAND
                && keys.iter().all(|key| is_shortcut_key(key))
        })
        .take(MAX_CUSTOM_SHORTCUTS)
        .map(|(command, keys)| {
            let mut kept: Vec<String> = Vec::new();
            for key in keys {
                if !kept.contains(key) {
                    kept.push(key.clone());
                }
            }
            (command.clone(), kept)
        })
        .collect()
}

/// The commands of a `customShortcuts` object and their lists of texts, or
/// `None` when `value` is no object. A command whose keys are not a list
/// of texts is left out.
pub(super) fn read_custom_shortcuts(value: &Value) -> Option<CustomShortcuts> {
    Some(
        value
            .as_object()?
            .iter()
            .filter_map(|(command, keys)| {
                let keys = keys
                    .as_array()?
                    .iter()
                    .map(|key| key.as_str().map(str::to_owned))
                    .collect::<Option<Vec<String>>>()?;
                Some((command.clone(), keys))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn commands_and_keys_are_checked() {
        assert!(is_shortcut_command("win.refresh"));
        assert!(is_shortcut_command("win.show-tab-number::1"));
        assert!(is_shortcut_command("region-next"));
        assert!(!is_shortcut_command(""));
        assert!(!is_shortcut_command("Win.Refresh"));
        assert!(!is_shortcut_command("win refresh"));
        assert!(!is_shortcut_command(&"a".repeat(65)));

        assert!(is_shortcut_key("F5"));
        assert!(is_shortcut_key("<Control><Shift>n"));
        assert!(is_shortcut_key("<Primary>KP_Add"));
        assert!(is_shortcut_key("<Alt>Left"));
        assert!(!is_shortcut_key(""));
        assert!(!is_shortcut_key("<Control>"));
        assert!(
            is_shortcut_key("<Hyper>a"),
            "every modifier the app takes is kept"
        );
        assert!(!is_shortcut_key("<Hyperspace>a"));
        assert!(!is_shortcut_key("<Control>a b"));
        assert!(!is_shortcut_key("<Control"));
        assert!(!is_shortcut_key("<Control>é"));
    }

    #[test]
    fn an_edited_file_keeps_only_what_reads_as_shortcuts() {
        let value = json!({
            "win.refresh": ["<Control>F12", "<Control>F12"],
            "win.help": [],
            "Not a command": ["F5"],
            "win.copy": ["<Control>c", 3],
            "win.paste": "<Control>v",
            "win.cut": ["<Control>"],
        });
        let read = read_custom_shortcuts(&value).expect("an object");
        assert!(
            !read.contains_key("win.copy"),
            "a key that is no text drops its command"
        );
        assert!(!read.contains_key("win.paste"), "keys must be a list");
        let kept = canonical_custom_shortcuts(&read);
        assert_eq!(
            kept,
            CustomShortcuts::from([
                ("win.help".to_owned(), Vec::new()),
                ("win.refresh".to_owned(), vec!["<Control>F12".to_owned()]),
            ])
        );
        assert_eq!(read_custom_shortcuts(&json!([])), None);
    }

    #[test]
    fn at_most_two_hundred_commands_are_kept() {
        let many: CustomShortcuts = (0..300)
            .map(|index| (format!("cmd-{index:03}"), vec!["F5".to_owned()]))
            .collect();
        assert_eq!(canonical_custom_shortcuts(&many).len(), MAX_CUSTOM_SHORTCUTS);
        let too_many_keys = CustomShortcuts::from([("win.refresh".to_owned(), vec!["F5".to_owned(); 9])]);
        assert!(canonical_custom_shortcuts(&too_many_keys).is_empty());
    }
}
