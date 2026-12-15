// SPDX-License-Identifier: AGPL-3.0-only
//! The fixed choices of the `theme`, `view` and `contextMenu` preferences,
//! and the [`Appearance`] a theme resolves to.
//!
//! Ports the whitelists in `update_preferences` (`v2.0.0:desktop/core.py`) and the
//! light-or-dark decision of `applyTheme` (`v2.0.0:desktop/ui/app.js`). Each
//! choice serialises to the exact string both applications store in
//! `settings.json`; [`from_key`](Theme::from_key) is the case-sensitive
//! check Python's `value in (...)` makes, so anything else is ignored.

use serde::Serialize;

/// The colour theme (`preferences.theme`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    /// Follow the desktop's light or dark style.
    #[default]
    System,
    /// Always the light palette.
    Light,
    /// Always the dark palette.
    Dark,
}

impl Theme {
    /// Every theme, in the order the Appearance menu lists them.
    pub const ALL: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];

    /// The value stored in `settings.json` and used as the action target.
    pub const fn as_str(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }

    /// The theme stored as `key`, or `None` for anything else.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|theme| theme.as_str() == key)
    }

    /// The appearance this theme draws on a desktop whose own colour scheme
    /// is `desktop`: [`Theme::System`] follows the desktop, the others
    /// ignore it (`applyTheme` in `v2.0.0:desktop/ui/app.js`).
    pub const fn appearance(self, desktop: Appearance) -> Appearance {
        match self {
            Theme::System => desktop,
            Theme::Light => Appearance::Light,
            Theme::Dark => Appearance::Dark,
        }
    }
}

/// The colours actually drawn: `data-theme` in `v2.0.0:desktop/ui/app.js`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Appearance {
    /// Light surfaces with dark text; drawn until the desktop's colour
    /// scheme is known, as the web page's stylesheet starts light.
    #[default]
    Light,
    /// Dark surfaces with light text.
    Dark,
}

/// How folders are shown (`preferences.view`).
///
/// The file keeps these two values so the Python app can read it; the
/// native app may offer finer icon sizes that all store [`View::Grid`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    /// The Details list with columns.
    #[default]
    Details,
    /// Icons in a grid.
    Grid,
}

impl View {
    /// Every view.
    pub const ALL: [View; 2] = [View::Details, View::Grid];

    /// The value stored in `settings.json`.
    pub const fn as_str(self) -> &'static str {
        match self {
            View::Details => "details",
            View::Grid => "grid",
        }
    }

    /// The view stored as `key`, or `None` for anything else.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.as_str() == key)
    }
}

/// The context menu style (`preferences.contextMenu`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextMenu {
    /// The classic, full Windows 10 menu.
    Win10,
    /// The compact Windows 11 menu, as Windows 11 Explorer opens it, with
    /// the classic one behind "Show more options".
    #[default]
    Win11,
}

impl ContextMenu {
    /// Every style.
    pub const ALL: [ContextMenu; 2] = [ContextMenu::Win10, ContextMenu::Win11];

    /// The value stored in `settings.json`.
    pub const fn as_str(self) -> &'static str {
        match self {
            ContextMenu::Win10 => "win10",
            ContextMenu::Win11 => "win11",
        }
    }

    /// The style stored as `key`, or `None` for anything else.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|style| style.as_str() == key)
    }
}

/// Where the compact menu's strip of Cut, Copy, Rename, Share and Delete
/// sits (`preferences.menuStripPosition`, CMD-008).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StripPosition {
    /// On the side nearest the pointer, as Windows 11 draws it: at the
    /// top of a menu that opens downward, at the bottom of one that opens
    /// upward.
    #[default]
    Pointer,
    /// Always at the top.
    Top,
    /// Always at the bottom.
    Bottom,
}

impl StripPosition {
    /// Every choice.
    pub const ALL: [StripPosition; 3] = [StripPosition::Pointer, StripPosition::Top, StripPosition::Bottom];

    /// The value stored in `settings.json`.
    pub const fn as_str(self) -> &'static str {
        match self {
            StripPosition::Pointer => "pointer",
            StripPosition::Top => "top",
            StripPosition::Bottom => "bottom",
        }
    }

    /// The choice stored as `key`, or `None` for anything else.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.as_str() == key)
    }

    /// Whether the strip goes at the bottom of a menu that opened upward
    /// (`opened_upward`) or downward.
    pub const fn at_bottom(self, opened_upward: bool) -> bool {
        match self {
            StripPosition::Pointer => opened_upward,
            StripPosition::Top => false,
            StripPosition::Bottom => true,
        }
    }

    /// True for the pointer's side, the default, which is not stored.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes the field by reference"
    )]
    pub(super) fn is_pointer(&self) -> bool {
        *self == StripPosition::Pointer
    }
}

/// How the Details view draws the sorted column's title
/// (`preferences.columnHeaderStyle`, VIEW-014).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ColumnHeaderStyle {
    /// The app's own: a chevron after the sorted title, which is bright,
    /// and the accent with a line under it for any sort other than Name
    /// ascending (owner decision 2026-11-21).
    #[default]
    OpenXplorer,
    /// Windows 11 File Explorer's: only a small gray chevron centered
    /// over the sorted column, above its title, which keeps its color.
    Windows,
}

impl ColumnHeaderStyle {
    /// Every style, the default first.
    pub const ALL: [ColumnHeaderStyle; 2] = [ColumnHeaderStyle::OpenXplorer, ColumnHeaderStyle::Windows];

    /// The value stored in `settings.json`.
    pub const fn as_str(self) -> &'static str {
        match self {
            ColumnHeaderStyle::OpenXplorer => "openxplorer",
            ColumnHeaderStyle::Windows => "windows",
        }
    }

    /// The style stored as `key`, or `None` for anything else.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|style| style.as_str() == key)
    }

    /// True for the app's own style, the default, which is not stored.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes the field by reference"
    )]
    pub(super) fn is_openxplorer(&self) -> bool {
        *self == ColumnHeaderStyle::OpenXplorer
    }
}

/// How a ZIP opens when the app opens archives itself
/// (`preferences.zipOpening`, ARC-026).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ZipOpening {
    /// In the tab, like a folder, as Windows Explorer opens it.
    #[default]
    Folder,
    /// In the "Compressed folder" window over the tab.
    Window,
}

impl ZipOpening {
    /// Every choice.
    pub const ALL: [ZipOpening; 2] = [ZipOpening::Folder, ZipOpening::Window];

    /// The value stored in `settings.json`.
    pub const fn as_str(self) -> &'static str {
        match self {
            ZipOpening::Folder => "folder",
            ZipOpening::Window => "window",
        }
    }

    /// The choice stored as `key`, or `None` for anything else.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.as_str() == key)
    }

    /// True for the folder, the default, which is not stored.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes the field by reference"
    )]
    pub(super) fn is_folder(&self) -> bool {
        *self == ZipOpening::Folder
    }
}

/// Horizontal and vertical cell spacing in icon views (`preferences.iconSpacing`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum IconSpacing {
    /// Compact Windows 11 measurements (default).
    #[default]
    Windows,
    /// Slightly wider spacing than Windows 11.
    Comfortable,
    /// Classic `OpenXplorer` 2.0.x roomy grid spacing.
    Spacious,
    /// Extra-wide grid spacing for long filenames.
    ExtraSpacious,
}

impl IconSpacing {
    /// Every spacing option, in display order.
    pub const ALL: [IconSpacing; 4] = [
        IconSpacing::Windows,
        IconSpacing::Comfortable,
        IconSpacing::Spacious,
        IconSpacing::ExtraSpacious,
    ];

    /// The value stored in `settings.json`.
    pub const fn as_str(self) -> &'static str {
        match self {
            IconSpacing::Windows => "windows",
            IconSpacing::Comfortable => "comfortable",
            IconSpacing::Spacious => "spacious",
            IconSpacing::ExtraSpacious => "extra-spacious",
        }
    }

    /// The spacing option stored as `key`, or `None` for anything else.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|spacing| spacing.as_str() == key)
    }

    /// True for Windows 11's default spacing, which is not stored.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes the field by reference"
    )]
    pub(super) fn is_windows(&self) -> bool {
        *self == IconSpacing::Windows
    }
}

/// What a double-click on the empty space of the file view does
/// (`preferences.emptySpaceDoubleClick`), as KDE Dolphin offers it.
/// Windows 11 File Explorer does nothing there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum EmptySpaceDoubleClick {
    /// Nothing happens, as in Windows (default).
    #[default]
    Nothing,
    /// Opens the folder that contains the current one, as Up (Alt+Up).
    GoUp,
    /// Selects every item, as Ctrl+A.
    SelectAll,
}

impl EmptySpaceDoubleClick {
    /// Every choice, in display order.
    pub const ALL: [EmptySpaceDoubleClick; 3] = [
        EmptySpaceDoubleClick::Nothing,
        EmptySpaceDoubleClick::GoUp,
        EmptySpaceDoubleClick::SelectAll,
    ];

    /// The value stored in `settings.json`.
    pub const fn as_str(self) -> &'static str {
        match self {
            EmptySpaceDoubleClick::Nothing => "nothing",
            EmptySpaceDoubleClick::GoUp => "go-up",
            EmptySpaceDoubleClick::SelectAll => "select-all",
        }
    }

    /// The choice stored as `key`, or `None` for anything else.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.as_str() == key)
    }

    /// True for doing nothing, Windows' behaviour and the default, which
    /// is not stored.
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes the field by reference"
    )]
    pub(super) fn is_nothing(&self) -> bool {
        *self == EmptySpaceDoubleClick::Nothing
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    fn stored<T: Serialize>(choice: T) -> Value {
        serde_json::to_value(choice).expect("a choice serialises to a string")
    }

    /// parity: SET-016
    #[test]
    fn stored_values_match_the_keys() {
        for theme in Theme::ALL {
            assert_eq!(stored(theme), json!(theme.as_str()));
            assert_eq!(Theme::from_key(theme.as_str()), Some(theme));
        }
        for view in View::ALL {
            assert_eq!(stored(view), json!(view.as_str()));
            assert_eq!(View::from_key(view.as_str()), Some(view));
        }
        for style in ContextMenu::ALL {
            assert_eq!(stored(style), json!(style.as_str()));
            assert_eq!(ContextMenu::from_key(style.as_str()), Some(style));
        }
        for choice in EmptySpaceDoubleClick::ALL {
            assert_eq!(stored(choice), json!(choice.as_str()));
            assert_eq!(EmptySpaceDoubleClick::from_key(choice.as_str()), Some(choice));
        }
    }

    /// parity: SET-016
    #[test]
    fn keys_are_the_python_whitelists_and_case_sensitive() {
        assert_eq!(Theme::ALL.map(Theme::as_str), ["system", "light", "dark"]);
        assert_eq!(View::ALL.map(View::as_str), ["details", "grid"]);
        assert_eq!(ContextMenu::ALL.map(ContextMenu::as_str), ["win10", "win11"]);
        assert_eq!(Theme::from_key("Dark"), None);
        assert_eq!(View::from_key("large"), None);
        assert_eq!(ContextMenu::from_key(""), None);
    }

    /// parity: LOOK-003
    #[test]
    fn system_theme_follows_the_desktop() {
        assert_eq!(Theme::System.appearance(Appearance::Dark), Appearance::Dark);
        assert_eq!(Theme::System.appearance(Appearance::Light), Appearance::Light);
        assert_eq!(Theme::Light.appearance(Appearance::Dark), Appearance::Light);
        assert_eq!(Theme::Dark.appearance(Appearance::Light), Appearance::Dark);
    }
}
