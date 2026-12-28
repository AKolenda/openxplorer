// SPDX-License-Identifier: AGPL-3.0-only
//! The pages of Settings: its categories, and the pages their rows open.
//!
//! The Python app's Settings (`renderSettingsPage` in `v2.0.0:desktop/ui/app.js`)
//! was one long page of sections. The native page shows one [`Category`]
//! at a time, chosen in a list on the left, as the `ChatGPT` and T3 Code
//! settings do (SET-019), and long lists open as a [`Subpage`] of their
//! own. The categories follow the 2026-10 settings mockup, grouped by what
//! the user wants to change; every setting of the Python sections is on
//! one of them:
//!
//! | Category | Python sections |
//! |---|---|
//! | General | Windows & tabs |
//! | Appearance | Appearance & layout |
//! | Menus & shortcuts | Appearance & layout (the menus and keys) |
//! | Files & folders | Appearance & layout, Folder sizes |
//! | ZIP & archives | Default file explorer (ZIP files) |
//! | Confirmations | (Dolphin's Confirmations) |
//! | Search | Search cache |
//! | Default apps | Default file explorer, Brave & downloads |
//! | About | OpenXplorer · License & source |

use crate::icons::Icon;

/// One category of settings, as the list on the left names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Category {
    /// Start up, windows and tabs, the address bar and dragging.
    General,
    /// Theme, text size, the window, the navigation pane, the columns and
    /// the icons.
    Appearance,
    /// The command palette, the keyboard shortcuts, the right-click menu
    /// and the other menus' extra items.
    MenusAndShortcuts,
    /// Folder views, the details view, previews, copying, the clipboard,
    /// folder sizes and the power tools.
    FilesAndFolders,
    /// How ZIP, TAR, 7z, RAR and ISO archives open.
    Archives,
    /// The questions asked before deleting, running and closing.
    Confirmations,
    /// The search index.
    Search,
    /// Which app opens folders, SMB links and ZIP files, Show in folder,
    /// the file dialogs and Brave's downloads.
    DefaultApps,
    /// The build, updates and the licence.
    About,
}

impl Category {
    /// Every category, in the order the list shows them.
    pub(crate) const ALL: [Category; 9] = [
        Category::General,
        Category::Appearance,
        Category::MenusAndShortcuts,
        Category::FilesAndFolders,
        Category::Archives,
        Category::Confirmations,
        Category::Search,
        Category::DefaultApps,
        Category::About,
    ];

    /// The name of the category's page in the page stack, and in
    /// `OPENXPLORER_SETTINGS`.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Category::General => "general",
            Category::Appearance => "appearance",
            Category::MenusAndShortcuts => "menus-shortcuts",
            Category::FilesAndFolders => "files",
            Category::Archives => "archives",
            Category::Confirmations => "confirmations",
            Category::Search => "search",
            Category::DefaultApps => "default-apps",
            Category::About => "about",
        }
    }

    /// The name in the list and the page title.
    pub(crate) const fn title(self) -> &'static str {
        match self {
            Category::General => crate::i18n::message_id("General"),
            Category::Appearance => crate::i18n::message_id("Appearance"),
            Category::MenusAndShortcuts => crate::i18n::message_id("Menus & shortcuts"),
            Category::FilesAndFolders => crate::i18n::message_id("Files & folders"),
            Category::Archives => crate::i18n::message_id("ZIP & archives"),
            Category::Confirmations => crate::i18n::message_id("Confirmations"),
            Category::Search => crate::i18n::message_id("Search"),
            Category::DefaultApps => crate::i18n::message_id("Default apps"),
            Category::About => crate::i18n::message_id("About"),
        }
    }

    /// The line under the page title.
    pub(crate) const fn lead(self) -> &'static str {
        match self {
            Category::General => {
                crate::i18n::message_id("How windows and tabs open, startup behavior, and backups.")
            }
            Category::Appearance => {
                crate::i18n::message_id("Theme, text, window chrome, navigation pane, columns, and icons.")
            }
            Category::MenusAndShortcuts => {
                crate::i18n::message_id("Command palette, keyboard shortcuts, and menu items.")
            }
            Category::FilesAndFolders => {
                crate::i18n::message_id("Views, previews, file transfers, clipboard, and power tools.")
            }
            Category::Archives => crate::i18n::message_id("How ZIP, TAR, 7z, RAR and ISO archives open."),
            Category::Confirmations => {
                crate::i18n::message_id("What OpenXplorer asks before it deletes, runs or closes.")
            }
            Category::Search => crate::i18n::message_id(
                "Keep a private list of file names so searches in these folders are instant.",
            ),
            Category::DefaultApps => crate::i18n::message_id(
                "Choose what opens when you open a folder, a network link or a ZIP file.",
            ),
            Category::About => {
                crate::i18n::message_id("What this build is, how it is updated and its license.")
            }
        }
    }

    /// The glyph before the name in the list.
    pub(crate) const fn icon(self) -> Icon {
        match self {
            Category::General => Icon::WindowMultiple,
            Category::Appearance => Icon::PaintBrush,
            Category::MenusAndShortcuts => Icon::Options24,
            Category::FilesAndFolders => Icon::Folder,
            Category::Archives => Icon::FolderZip,
            Category::Confirmations => Icon::ShieldLock,
            Category::Search => Icon::Search,
            Category::DefaultApps => Icon::Apps,
            Category::About => Icon::Info,
        }
    }

    /// The CSS class that gives the glyph its colour
    /// (`resources/skin/settings.css`).
    pub(crate) const fn css_class(self) -> &'static str {
        match self {
            Category::General => "category-general",
            Category::Appearance => "category-appearance",
            Category::MenusAndShortcuts => "category-menus-shortcuts",
            Category::FilesAndFolders => "category-files",
            Category::Archives => "category-archives",
            Category::Confirmations => "category-confirmations",
            Category::Search => "category-search",
            Category::DefaultApps => "category-default-apps",
            Category::About => "category-about",
        }
    }
}

/// A page a row of a category opens, with a back arrow to its category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Subpage {
    /// The folders to index for search (the Python app's inline cache
    /// list).
    IndexedFolders,
    /// How folder sizes are counted (the Python "Folder sizes" help).
    FolderSizes,
    /// The Zorin and Brave setup and troubleshooting steps.
    Troubleshooting,
    /// Every command's keys, which the user can change.
    KeyboardShortcuts,
}

impl Subpage {
    /// Every sub-page.
    pub(crate) const ALL: [Subpage; 4] = [
        Subpage::IndexedFolders,
        Subpage::FolderSizes,
        Subpage::Troubleshooting,
        Subpage::KeyboardShortcuts,
    ];

    /// The name of the page in the page stack, and in
    /// `OPENXPLORER_SETTINGS`.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Subpage::IndexedFolders => "indexed-folders",
            Subpage::FolderSizes => "folder-sizes",
            Subpage::Troubleshooting => "troubleshooting",
            Subpage::KeyboardShortcuts => "keyboard-shortcuts",
        }
    }

    /// The category whose row opens it, which the back arrow returns to.
    pub(crate) const fn category(self) -> Category {
        match self {
            Subpage::IndexedFolders => Category::Search,
            Subpage::FolderSizes => Category::FilesAndFolders,
            Subpage::Troubleshooting => Category::DefaultApps,
            Subpage::KeyboardShortcuts => Category::MenusAndShortcuts,
        }
    }

    /// The page's title, which its tab and its crumb in the address bar
    /// show.
    pub(crate) const fn title(self) -> &'static str {
        match self {
            Subpage::IndexedFolders => crate::i18n::message_id("Indexed folders"),
            Subpage::FolderSizes => crate::i18n::message_id("Folder sizes"),
            Subpage::Troubleshooting => super::troubleshooting::GUIDE_TITLE,
            Subpage::KeyboardShortcuts => crate::i18n::message_id("Keyboard shortcuts"),
        }
    }
}

/// What Settings shows: each is a location of its own, below Settings in
/// the address bar ("Settings › Search › Indexed folders"), which Back,
/// Forward and Up move between as between folders. Settings has no page
/// of its own above the categories: Settings itself (`ox:settings`) is
/// General, its first category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SettingsView {
    /// A category's settings.
    Category(Category),
    /// A page one of its rows opened.
    Subpage(Subpage),
}

impl Default for SettingsView {
    /// Settings opens on General, the first category.
    fn default() -> Self {
        SettingsView::Category(Category::General)
    }
}

impl SettingsView {
    /// The name of the view's page in the page stack.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            SettingsView::Category(category) => category.as_str(),
            SettingsView::Subpage(subpage) => subpage.as_str(),
        }
    }

    /// Every view: the categories, then their sub-pages.
    pub(crate) fn all() -> impl Iterator<Item = SettingsView> {
        let categories = Category::ALL.into_iter().map(SettingsView::Category);
        let subpages = Subpage::ALL.into_iter().map(SettingsView::Subpage);
        categories.chain(subpages)
    }

    /// The view's location: a category below Settings
    /// (`ox:settings/appearance`) and a sub-page below its category
    /// (`ox:settings/search/indexed-folders`).
    pub(crate) fn uri(self) -> String {
        let keys: Vec<String> = match self {
            SettingsView::Category(category) => vec![category.as_str().to_owned()],
            SettingsView::Subpage(subpage) => {
                vec![
                    subpage.category().as_str().to_owned(),
                    subpage.as_str().to_owned(),
                ]
            }
        };
        ox_core::location::settings_page_uri(&keys)
    }

    /// The view at the Settings location `uri`: the page its last key
    /// names. Settings itself, which had a front page of its own for a
    /// while, and a key that names no page are General, so no stored
    /// location leads nowhere. `None` for a location that is not in
    /// Settings.
    pub(crate) fn from_uri(uri: &str) -> Option<Self> {
        let keys = ox_core::location::settings_page_keys(uri)?;
        let named = keys.last().and_then(|key| Self::from_key(key));
        Some(named.unwrap_or_default())
    }

    /// The view one step up, where Up goes: a sub-page's category. A
    /// category has none: above it is only Settings, which is General.
    pub(crate) const fn parent(self) -> Option<SettingsView> {
        match self {
            SettingsView::Category(_) => None,
            SettingsView::Subpage(subpage) => Some(SettingsView::Category(subpage.category())),
        }
    }

    /// The view's name, untranslated: the category's or the sub-page's
    /// title.
    pub(crate) const fn title(self) -> &'static str {
        match self {
            SettingsView::Category(category) => category.title(),
            SettingsView::Subpage(subpage) => subpage.title(),
        }
    }

    /// The glyph before the view's name in the address bar's menus and
    /// the column of categories: the category's own, and for a sub-page
    /// its category's.
    pub(crate) const fn icon(self) -> Icon {
        match self {
            SettingsView::Category(category) => category.icon(),
            SettingsView::Subpage(subpage) => subpage.category().icon(),
        }
    }

    /// The key and title of every category and sub-page, for the titles
    /// and crumbs of their locations.
    pub(crate) fn page_titles() -> Vec<(String, String)> {
        Self::all()
            .map(|view| (view.as_str().to_owned(), ox_core::i18n::gettext(view.title())))
            .collect()
    }

    /// The view whose page is called `key`, or `None` for another name.
    /// The names of the categories before the settings were rearranged
    /// still lead to where their settings are now.
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        let moved = match key {
            "windows" => Some(Category::General),
            "brave" => Some(Category::DefaultApps),
            _ => None,
        };
        if let Some(category) = moved {
            return Some(SettingsView::Category(category));
        }
        Self::all().find(|view| view.as_str() == key)
    }

    /// The category this view belongs to.
    pub(crate) const fn category(self) -> Category {
        match self {
            SettingsView::Category(category) => category,
            SettingsView::Subpage(subpage) => subpage.category(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_view_is_found_by_its_page_name() {
        for view in SettingsView::all() {
            assert_eq!(SettingsView::from_key(view.as_str()), Some(view));
        }
        assert_eq!(SettingsView::from_key("windows-and-more"), None);
        assert_eq!(
            SettingsView::from_key("windows"),
            Some(SettingsView::Category(Category::General)),
            "an earlier name still leads to its settings"
        );
    }

    #[test]
    fn page_names_titles_and_colours_are_unique() {
        let keys: HashSet<_> = Category::ALL.map(Category::as_str).into();
        let titles: HashSet<_> = Category::ALL.map(Category::title).into();
        let classes: HashSet<_> = Category::ALL.map(Category::css_class).into();
        assert_eq!(keys.len(), Category::ALL.len());
        assert_eq!(titles.len(), Category::ALL.len());
        assert_eq!(classes.len(), Category::ALL.len());
    }

    #[test]
    fn a_subpage_highlights_the_category_that_opens_it() {
        let indexed = SettingsView::Subpage(Subpage::IndexedFolders);
        assert_eq!(indexed.category(), Category::Search);
        let folder_sizes = SettingsView::Subpage(Subpage::FolderSizes);
        assert_eq!(folder_sizes.category(), Category::FilesAndFolders);
        let troubleshooting = SettingsView::Subpage(Subpage::Troubleshooting);
        assert_eq!(troubleshooting.category(), Category::DefaultApps);
    }

    /// Each view is a location below Settings, which leads back to it.
    /// Settings itself, and a location Settings has no page for, are
    /// General: no stored location leads to the front page Settings had
    /// for a while.
    #[test]
    fn every_view_has_a_location_of_its_own() {
        for view in SettingsView::all() {
            assert_eq!(SettingsView::from_uri(&view.uri()), Some(view));
        }
        assert_eq!(
            SettingsView::Category(Category::Appearance).uri(),
            "ox:settings/appearance"
        );
        assert_eq!(
            SettingsView::Subpage(Subpage::IndexedFolders).uri(),
            "ox:settings/search/indexed-folders"
        );
        let general = SettingsView::Category(Category::General);
        assert_eq!(SettingsView::default(), general);
        assert_eq!(general.uri(), "ox:settings/general");
        for stored in [
            "settings:",
            "ox:settings",
            "ox:settings/overview",
            "ox:settings/no-such-page",
        ] {
            assert_eq!(SettingsView::from_uri(stored), Some(general), "{stored}");
        }
        assert_eq!(SettingsView::from_uri("file:///home/demo"), None);
        let titles = SettingsView::page_titles();
        assert_eq!(titles.len(), Category::ALL.len() + Subpage::ALL.len());
        assert!(titles.contains(&("menus-shortcuts".to_owned(), "Menus & shortcuts".to_owned())));
    }
}
