// SPDX-License-Identifier: AGPL-3.0-only
//! What the developer asks the snapshot hook to show: the variables of
//! [`super`] and how they are read.
//!
//! Each variable is optional except `OPENXPLORER_SNAPSHOT`, whose presence
//! turns the hook on. A value the hook does not know is refused with the
//! variable's name and what it may hold, rather than ignored, so a typo
//! never produces a picture of something else.

use std::path::PathBuf;

use ox_core::settings::Theme;

use super::scene::SceneStep;
use super::SnapshotError;
use crate::settings_page::SettingsView;
use crate::window::FolderView;

/// The variable naming the PNG to write; its presence turns the hook on.
const SNAPSHOT_VARIABLE: &str = "OPENXPLORER_SNAPSHOT";
/// The first tab's location, a path or URI.
const START_VARIABLE: &str = "OPENXPLORER_START";
/// The theme to draw: `light`, `dark` or `system`.
const THEME_VARIABLE: &str = "OPENXPLORER_THEME";
/// The folder view: `details` or an icon size.
const VIEW_VARIABLE: &str = "OPENXPLORER_VIEW";
/// The window size, `<width>x<height>`.
const SIZE_VARIABLE: &str = "OPENXPLORER_SIZE";
/// The Settings category or page to open.
const SETTINGS_VARIABLE: &str = "OPENXPLORER_SETTINGS";
/// What to type into the settings search.
const SETTINGS_SEARCH_VARIABLE: &str = "OPENXPLORER_SETTINGS_SEARCH";
/// What to type into the window's search box.
const SEARCH_VARIABLE: &str = "OPENXPLORER_SEARCH";
/// The scene steps to run before the window is saved.
const SCENE_VARIABLE: &str = "OPENXPLORER_SCENE";
/// The JSON file to write the controls' rectangles to.
const HOTSPOTS_VARIABLE: &str = "OPENXPLORER_HOTSPOTS";
/// The variable naming the tab of the Properties window to save in the
/// browser window's place.
const PROPERTIES_VARIABLE: &str = "OPENXPLORER_PROPERTIES";
/// Whether the window is a Save dialog (`1`).
const SAVE_DIALOG_VARIABLE: &str = "OPENXPLORER_SAVE_DIALOG";
/// Whether to save the dialog the scene opened last (`1`).
const DIALOG_VARIABLE: &str = "OPENXPLORER_DIALOG";

/// The size of a window's title bar and contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowSize {
    /// Width in logical pixels, as `gtk::Window::set_default_size` takes it.
    pub width: i32,
    /// Height in logical pixels.
    pub height: i32,
}

impl WindowSize {
    /// Parses `<width>x<height>`, such as `1440x900`.
    fn parse(text: &str) -> Option<Self> {
        let (width, height) = text.trim().split_once('x')?;
        let width = width.parse().ok().filter(|width| *width > 0)?;
        let height = height.parse().ok().filter(|height| *height > 0)?;
        Some(Self { width, height })
    }
}

/// What the developer asked the snapshot to show.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct SnapshotRequest {
    /// The PNG to write.
    pub png: PathBuf,
    /// The first tab's location, or `None` for the home folder.
    pub start: Option<String>,
    /// The theme to draw, or `None` for the saved one.
    pub theme: Option<Theme>,
    /// The folder view to show, or `None` for the saved one.
    pub view: Option<FolderView>,
    /// The window size, or `None` for the app's default.
    pub size: Option<WindowSize>,
    /// The Settings page to open, or `None` to leave Settings closed.
    pub settings: Option<SettingsView>,
    /// What to type into the settings search, or `None` for nothing.
    pub settings_search: Option<String>,
    /// What to type into the window's search box, or `None` for nothing.
    pub search: Option<String>,
    /// The scene steps to run once the window is listed, in order.
    pub scene: Vec<SceneStep>,
    /// Where to write the controls' rectangles, or `None` for nowhere.
    pub hotspots: Option<PathBuf>,
    /// The tab of the Properties window the scene opened last to save in
    /// place of the browser window (`general`, `customize`, ...), or
    /// `None` to save the browser window.
    pub properties: Option<String>,
    /// Whether the window is another application's Save dialog, saving
    /// `Untitled.txt` in the first tab's folder, as the desktop portal
    /// asks for one (`OPENXPLORER_SAVE_DIALOG=1`).
    pub save_dialog: bool,
    /// Whether to save the dialog window the scene opened last, such as
    /// the keyboard shortcuts window, in the browser window's place
    /// (`OPENXPLORER_DIALOG=1`).
    pub dialog: bool,
}

impl SnapshotRequest {
    /// The request in the process environment, or `None` when
    /// `OPENXPLORER_SNAPSHOT` is not set.
    ///
    /// # Errors
    ///
    /// [`SnapshotError::InvalidValue`] when a variable holds an unknown
    /// theme, view, size or scene step.
    pub(crate) fn from_environment() -> Result<Option<Self>, SnapshotError> {
        Self::from_variables(|name| std::env::var(name).ok())
    }

    /// The request that the variables `lookup` finds describe; separate
    /// from the process environment so it can be tested.
    fn from_variables(lookup: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, SnapshotError> {
        let Some(png) = non_empty(&lookup, SNAPSHOT_VARIABLE) else {
            return Ok(None);
        };
        let theme = parse_variable(&lookup, THEME_VARIABLE, "light, dark or system", |value| {
            Theme::from_key(value)
        })?;
        let view = parse_variable(
            &lookup,
            VIEW_VARIABLE,
            "details, compact, tiles, content or an icon size",
            FolderView::from_key,
        )?;
        let size = parse_variable(&lookup, SIZE_VARIABLE, "<width>x<height>", WindowSize::parse)?;
        let settings = parse_variable(
            &lookup,
            SETTINGS_VARIABLE,
            "a settings category or page",
            SettingsView::from_key,
        )?;
        let scene = parse_variable(
            &lookup,
            SCENE_VARIABLE,
            "select=<name> or action=<name>[:<target>] steps separated by ;",
            SceneStep::parse_scene,
        )?;
        let start = non_empty(&lookup, START_VARIABLE);
        let save_dialog = parse_variable(&lookup, SAVE_DIALOG_VARIABLE, "1", |value| {
            (value == "1").then_some(true)
        })?
        .unwrap_or(false);
        if let Some(start) = start.as_deref().filter(|_| save_dialog) {
            if save_dialog_folder(start).is_none() {
                return Err(SnapshotError::InvalidValue {
                    variable: START_VARIABLE,
                    value: start.to_owned(),
                    expected:
                        "an absolute local folder, as a Save dialog (OPENXPLORER_SAVE_DIALOG=1) starts in one",
                });
            }
        }
        Ok(Some(Self {
            png: PathBuf::from(png),
            start,
            theme,
            view,
            size,
            settings,
            settings_search: non_empty(&lookup, SETTINGS_SEARCH_VARIABLE),
            search: non_empty(&lookup, SEARCH_VARIABLE),
            scene: scene.unwrap_or_default(),
            hotspots: non_empty(&lookup, HOTSPOTS_VARIABLE).map(PathBuf::from),
            save_dialog,
            dialog: parse_variable(&lookup, DIALOG_VARIABLE, "1", |value| {
                (value == "1").then_some(true)
            })?
            .unwrap_or(false),
            properties: parse_variable(
                &lookup,
                PROPERTIES_VARIABLE,
                "a Properties tab such as customize",
                |tab| {
                    (tab.len() <= 32 && tab.chars().all(|c| c.is_ascii_lowercase())).then(|| tab.to_owned())
                },
            )?,
        }))
    }
}

/// The local folder a Save dialog for `start` opens in: an absolute path,
/// or a `file://` URI's path, of a folder that exists; `None` for a share's
/// address, a page such as `pc:`, a relative path, which the desktop portal
/// cannot name, or a missing folder or a file, which the dialog would
/// silently replace with another folder.
pub(crate) fn save_dialog_folder(start: &str) -> Option<PathBuf> {
    use gtk::gio::prelude::FileExt;
    let path = if start.contains("://") {
        gtk::gio::File::for_uri(start).path()?
    } else {
        PathBuf::from(start)
    };
    (path.is_absolute() && path.is_dir()).then_some(path)
}

/// The value of the variable `name`, or `None` when it is unset or empty.
fn non_empty(lookup: impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    lookup(name).filter(|value| !value.is_empty())
}

/// Parses the optional variable `name` with `parse`.
///
/// # Errors
///
/// [`SnapshotError::InvalidValue`], naming `expected`, when `parse`
/// refuses the value.
fn parse_variable<T>(
    lookup: impl Fn(&str) -> Option<String>,
    name: &'static str,
    expected: &'static str,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<Option<T>, SnapshotError> {
    let Some(value) = non_empty(lookup, name) else {
        return Ok(None);
    };
    match parse(&value) {
        Some(parsed) => Ok(Some(parsed)),
        None => Err(SnapshotError::InvalidValue {
            variable: name,
            value,
            expected,
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::folder_view::grid::IconSize;

    fn request(variables: &[(&str, &str)]) -> Result<Option<SnapshotRequest>, SnapshotError> {
        let variables: HashMap<String, String> = variables
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        SnapshotRequest::from_variables(|name| variables.get(name).cloned())
    }

    #[test]
    fn without_a_snapshot_file_the_app_runs_normally() {
        let asked = request(&[(THEME_VARIABLE, "dark")]).expect("valid variables");
        assert_eq!(asked, None);
    }

    #[test]
    fn the_snapshot_variables_describe_the_window() {
        let asked = request(&[
            (SNAPSHOT_VARIABLE, "/tmp/window.png"),
            (START_VARIABLE, "pc:"),
            (THEME_VARIABLE, "dark"),
            (VIEW_VARIABLE, "large"),
            (SIZE_VARIABLE, "1440x900"),
        ]);
        let expected = SnapshotRequest {
            png: PathBuf::from("/tmp/window.png"),
            start: Some("pc:".to_owned()),
            theme: Some(Theme::Dark),
            view: Some(FolderView::Icons(IconSize::LARGE)),
            size: Some(WindowSize {
                width: 1440,
                height: 900,
            }),
            settings: None,
            settings_search: None,
            search: None,
            scene: Vec::new(),
            hotspots: None,
            properties: None,
            save_dialog: false,
            dialog: false,
        };
        assert_eq!(asked.expect("valid variables"), Some(expected));
    }

    #[test]
    fn the_settings_variables_open_a_page_and_type_a_search() {
        let asked = request(&[
            (SNAPSHOT_VARIABLE, "/tmp/settings.png"),
            (SETTINGS_VARIABLE, "indexed-folders"),
            (SETTINGS_SEARCH_VARIABLE, "zoom"),
        ])
        .expect("valid variables")
        .expect("a snapshot is asked for");
        assert_eq!(
            asked.settings,
            Some(SettingsView::Subpage(
                crate::settings_page::Subpage::IndexedFolders
            ))
        );
        assert_eq!(asked.settings_search.as_deref(), Some("zoom"));
        assert_eq!(asked.search, None);
        let refused = request(&[(SNAPSHOT_VARIABLE, "a.png"), (SETTINGS_VARIABLE, "colours")]);
        assert!(refused.is_err(), "colours is not a settings page");
    }

    #[test]
    fn the_scene_variables_add_steps_and_a_hotspot_file() {
        let asked = request(&[
            (SNAPSHOT_VARIABLE, "/tmp/menu.png"),
            (SCENE_VARIABLE, "select=Notes.md;action=context-menu"),
            (HOTSPOTS_VARIABLE, "/tmp/menu.json"),
        ])
        .expect("valid variables")
        .expect("a snapshot is asked for");
        assert_eq!(asked.scene.len(), 2);
        assert_eq!(asked.hotspots, Some(PathBuf::from("/tmp/menu.json")));
        let refused = request(&[(SNAPSHOT_VARIABLE, "a.png"), (SCENE_VARIABLE, "rename=Notes.md")]);
        assert!(refused.is_err(), "rename is not a scene step");
    }

    /// A Save dialog starts in a local folder, as the desktop portal names
    /// it by its path: a start with no local path, such as a share's
    /// address, a relative path, a missing folder or a file is refused,
    /// never replaced by another folder.
    #[test]
    fn a_save_dialog_needs_a_local_folder_to_start_in() {
        let with_start = |start: &str| {
            request(&[
                (SNAPSHOT_VARIABLE, "a.png"),
                (SAVE_DIALOG_VARIABLE, "1"),
                (START_VARIABLE, start),
            ])
        };
        let folder = std::env::temp_dir();
        let file = folder.join(format!("ox-snapshot-start-{}.txt", std::process::id()));
        std::fs::write(&file, b"").expect("a file in the temporary folder");
        let missing = folder.join("ox-snapshot-no-such-folder");
        let refused = [
            "smb://studio-nas/projects".to_owned(),
            "Documents".to_owned(),
            "pc:".to_owned(),
            file.to_string_lossy().into_owned(),
            missing.to_string_lossy().into_owned(),
        ];
        for refused in &refused {
            let message = with_start(refused).expect_err(refused).to_string();
            assert!(message.starts_with("OPENXPLORER_START cannot be"), "{message}");
        }
        std::fs::remove_file(&file).expect("the file is removed");
        let uri = gtk::gio::prelude::FileExt::uri(&gtk::gio::File::for_path(&folder)).to_string();
        for accepted in [folder.to_string_lossy().into_owned(), uri] {
            let asked = with_start(&accepted)
                .expect(&accepted)
                .expect("a snapshot is asked for");
            assert!(asked.save_dialog);
        }
        let home = request(&[(SNAPSHOT_VARIABLE, "a.png"), (SAVE_DIALOG_VARIABLE, "1")]);
        assert!(home.is_ok(), "without a start, the home folder");
        let shared = request(&[
            (SNAPSHOT_VARIABLE, "a.png"),
            (START_VARIABLE, "smb://studio-nas/projects"),
        ]);
        assert!(shared.is_ok(), "a browser window may start on a share");
    }

    #[test]
    fn an_unknown_value_is_refused_with_its_variable() {
        let refused = request(&[(SNAPSHOT_VARIABLE, "a.png"), (VIEW_VARIABLE, "filmstrip")]);
        let message = refused.expect_err("filmstrip is not a view").to_string();
        assert_eq!(
            message,
            "OPENXPLORER_VIEW cannot be “filmstrip”: expected details, compact, tiles, content or an icon size"
        );
        let tiles = request(&[(SNAPSHOT_VARIABLE, "a.png"), (VIEW_VARIABLE, "tiles")]);
        let tiles = tiles.expect("tiles is a view").expect("a snapshot is asked for");
        assert_eq!(tiles.view, Some(FolderView::Tiles));
        let refused = request(&[(SNAPSHOT_VARIABLE, "a.png"), (SIZE_VARIABLE, "wide")]);
        assert!(refused.is_err(), "a size needs a width and a height");
    }
}
