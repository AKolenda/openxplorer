// SPDX-License-Identifier: AGPL-3.0-only
//! The file dialog backend: checking `FileChooser` calls, the opt-in in
//! the portal configuration, and the service on a real, private D-Bus
//! daemon.
//!
//! New in the native app (INT-032). The bus cases start their own
//! `dbus-daemon` with no service directories, as
//! `integration_file_manager.rs` does; a second connection owns
//! `org.freedesktop.portal.Desktop` and plays the desktop portal.

use std::cell::RefCell;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use ox_core::integration::{
    glob_matches, options_from_entries, path_variant, preferred_value, with_preference, without_preference,
    ChooserAnswer, ChooserCall, ChooserMode, ChooserNotShown, ChooserRequest, ChooserRequestError,
    DisabledFileDialogs, FileChooserBus, FileDialogError, FileDialogPaths, FileDialogRegistration,
    FileFilter, FilterPattern, PortalDir, Sandbox, SystemdSession, FILE_CHOOSER_INTERFACE, FILE_CHOOSER_KEY,
    GTK_PORTAL_VARIABLE, KDE_PORTAL_VARIABLE, MAX_LIST_ITEMS, PORTAL_BACKEND_PATH, RESPONSE_CANCELLED,
    RESPONSE_OTHER, RESPONSE_SUCCESS,
};
use tempfile::TempDir;

// ---------------------------------------------------------------- requests

/// `(name, [(kind, pattern)])` as the portal sends a filter.
fn filter(name: &str, patterns: &[(u32, &str)]) -> glib::Variant {
    let patterns: Vec<(u32, String)> = patterns
        .iter()
        .map(|(kind, pattern)| (*kind, (*pattern).to_owned()))
        .collect();
    (name.to_owned(), patterns).to_variant()
}

/// A request for `method` with `entries` as its options.
fn request(method: &str, entries: &[(&str, glib::Variant)]) -> Result<ChooserRequest, ChooserRequestError> {
    ChooserRequest::from_call(method, "", &options_from_entries(entries))
}

/// parity: INT-032
#[test]
fn open_file_reads_its_options() {
    let images = filter("Images", &[(0, "*.png"), (1, "image/jpeg")]);
    let request = request(
        "OpenFile",
        &[
            ("multiple", true.to_variant()),
            ("accept_label", "_Upload".to_variant()),
            (
                "filters",
                glib::Variant::array_from_iter_with_type(images.type_(), [images.clone()]),
            ),
            ("current_filter", images),
            ("current_folder", path_variant("/home/someone/Pictures")),
        ],
    )
    .expect("a valid call");
    assert_eq!(
        request.mode,
        ChooserMode::Open {
            multiple: true,
            directory: false
        }
    );
    assert_eq!(request.accept_label(), "Upload");
    assert_eq!(request.window_title(), "Open");
    assert_eq!(request.filters.len(), 1);
    assert_eq!(request.current_filter, Some(0));
    assert_eq!(
        request.current_folder.as_deref(),
        Some(Path::new("/home/someone/Pictures"))
    );
    assert!(request.filters[0].matches("Photo.PNG", None));
    assert!(request.filters[0].matches("photo.jpg", Some("image/jpeg")));
    assert!(!request.filters[0].matches("notes.txt", Some("text/plain")));
}

/// A current filter the caller did not list joins the list, as GTK's
/// dialog shows it; unknown pattern kinds and empty filters are dropped.
///
/// parity: INT-032
#[test]
fn an_unlisted_current_filter_is_added() {
    let pdf = filter("PDF", &[(0, "*.pdf")]);
    let odd = filter("Odd", &[(7, "x")]);
    let filters = glib::Variant::array_from_iter_with_type(pdf.type_(), [pdf.clone(), odd]);
    let request = request(
        "OpenFile",
        &[
            ("filters", filters),
            ("current_filter", filter("All", &[(0, "*")])),
        ],
    )
    .expect("a valid call");
    assert_eq!(
        request
            .filters
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        ["PDF", "All"]
    );
    assert_eq!(request.current_filter, Some(1));
}

/// The caller's title is the window's, except one that is the name of
/// a filter of the request, or Chromium's English "All Files", which
/// Chromium sends for a Save dialog it has no title for (Chrome's Save
/// page as lists only web-page filters and is still titled "All
/// Files"): those, and an empty title, give way to Windows' own, "Save
/// As", "Open" or "Select Folder".
///
/// parity: INT-032
#[test]
fn a_dialog_is_never_titled_with_a_filter_name() {
    let titled = |method: &str, title: &str, extra: &[(&str, glib::Variant)]| {
        let page = filter("Webpage, Complete", &[(0, "*.htm"), (0, "*.html")]);
        let single = filter("Webpage, Single File", &[(0, "*.mhtml")]);
        let filters = glib::Variant::array_from_iter_with_type(page.type_(), [page.clone(), single]);
        let mut entries = vec![("filters", filters)];
        entries.extend(extra.iter().cloned());
        ChooserRequest::from_call(method, title, &options_from_entries(&entries))
            .expect("a valid call")
            .window_title()
    };
    let folder = [("directory", true.to_variant())];
    // Chrome's Save page as: "All Files" though no filter has that name.
    assert_eq!(titled("SaveFile", "All Files", &[]), "Save As");
    assert_eq!(titled("SaveFile", "", &[]), "Save As");
    assert_eq!(titled("SaveFile", "Webpage, Complete", &[]), "Save As");
    assert_eq!(titled("SaveFile", "Save Page", &[]), "Save Page");
    assert_eq!(titled("OpenFile", "All Files", &[]), "Open");
    assert_eq!(titled("OpenFile", "  ", &[]), "Open");
    assert_eq!(titled("OpenFile", "Upload a page", &[]), "Upload a page");
    assert_eq!(titled("OpenFile", "", &folder), "Select Folder");
    assert_eq!(titled("OpenFile", "All Files", &folder), "Select Folder");
    assert_eq!(titled("OpenFile", "Choose a folder", &folder), "Choose a folder");
    // In another language, Chromium's label gives way as a filter's name.
    let all = filter("Tous les fichiers", &[(0, "*")]);
    let filters = glib::Variant::array_from_iter_with_type(all.type_(), [all.clone()]);
    let french = ChooserRequest::from_call(
        "SaveFile",
        "Tous les fichiers",
        &options_from_entries(&[("filters", filters)]),
    )
    .expect("a valid call");
    assert_eq!(french.window_title(), "Save As");

    let everything = filter("Everything", &[(0, "*")]);
    let narrowed = filter("Text", &[(0, "*.txt"), (0, "*")]);
    let filters =
        glib::Variant::array_from_iter_with_type(everything.type_(), [everything.clone(), narrowed]);
    let request = ChooserRequest::from_call("SaveFile", "x", &options_from_entries(&[("filters", filters)]))
        .expect("a valid call");
    assert!(request.filters[0].is_all_files());
    assert!(!request.filters[1].is_all_files(), "one pattern narrows it");
}

/// parity: INT-032
#[test]
fn save_file_takes_the_name_and_folder_of_the_current_file() {
    let request = request(
        "SaveFile",
        &[("current_file", path_variant("/home/someone/Documents/report.odt"))],
    )
    .expect("a valid call");
    assert_eq!(
        request.mode,
        ChooserMode::Save {
            name: "report.odt".to_owned()
        }
    );
    assert_eq!(
        request.current_folder.as_deref(),
        Some(Path::new("/home/someone/Documents"))
    );
    assert!(request.folder_of_file, "the folder of a full path");
    assert_eq!(request.accept_label(), "Save");
    let suggested = self::request(
        "SaveFile",
        &[
            ("current_folder", path_variant("/home/someone/Downloads")),
            ("current_name", "page.html".to_variant()),
        ],
    )
    .expect("a valid call");
    assert!(
        !suggested.folder_of_file,
        "a suggested folder, as Chrome sends it"
    );
    let both = self::request(
        "SaveFile",
        &[
            ("current_folder", path_variant("/home/someone/Downloads")),
            ("current_file", path_variant("/home/someone/Documents/report.odt")),
        ],
    )
    .expect("a valid call");
    assert_eq!(
        (both.current_folder.as_deref(), both.suggested_folder.as_deref()),
        (
            Some(Path::new("/home/someone/Documents")),
            Some(Path::new("/home/someone/Downloads"))
        ),
        "the file's folder opens, and the suggested folder still keys the memory"
    );
    let named =
        self::request("SaveFile", &[("current_name", "download.zip".to_variant())]).expect("a valid call");
    assert_eq!(
        named.mode,
        ChooserMode::Save {
            name: "download.zip".to_owned()
        }
    );
}

/// Safety rule "a suggested name stays in its folder".
///
/// parity: INT-032
#[test]
fn a_name_that_leaves_its_folder_is_refused() {
    for name in ["../escape", "a/b", "..", "."] {
        let refused = request("SaveFile", &[("current_name", name.to_variant())]);
        assert!(
            matches!(refused, Err(ChooserRequestError::BadName(_))),
            "{name} must be refused"
        );
    }
    let files =
        glib::Variant::array_from_iter_with_type(glib::VariantTy::BYTE_STRING, [path_variant("../x")]);
    assert!(matches!(
        request("SaveFiles", &[("files", files)]),
        Err(ChooserRequestError::BadName(_))
    ));
    assert!(matches!(
        request("SaveFiles", &[]),
        Err(ChooserRequestError::BadName(_))
    ));
}

/// parity: INT-032
#[test]
fn oversized_lists_and_unknown_methods_are_refused() {
    let one = filter("Any", &[(0, "*")]);
    let many = glib::Variant::array_from_iter_with_type(one.type_(), vec![one.clone(); MAX_LIST_ITEMS + 1]);
    assert_eq!(
        request("OpenFile", &[("filters", many)]),
        Err(ChooserRequestError::TooMany("filters"))
    );
    assert!(matches!(
        request("Delete", &[]),
        Err(ChooserRequestError::UnknownMethod(_))
    ));
}

/// Options of the wrong type are ignored, as the portal's own backends do,
/// and a relative folder is never taken.
///
/// parity: INT-032
#[test]
fn mistyped_options_and_relative_folders_are_ignored() {
    let request = request(
        "OpenFile",
        &[
            ("multiple", "yes".to_variant()),
            ("current_folder", path_variant("relative/folder")),
        ],
    )
    .expect("a valid call");
    assert_eq!(
        request.mode,
        ChooserMode::Open {
            multiple: false,
            directory: false
        }
    );
    assert_eq!(request.current_folder, None);
}

/// parity: INT-032
#[test]
fn replies_carry_uris_filter_and_choices() {
    let choices = vec![(
        "encoding".to_owned(),
        "Encoding".to_owned(),
        vec![("utf8".to_owned(), "UTF-8".to_owned())],
        "utf8".to_owned(),
    )];
    let request = request(
        "SaveFile",
        &[
            ("current_name", "a b.txt".to_variant()),
            (
                "filters",
                glib::Variant::array_from_iter_with_type(
                    filter("T", &[(0, "*.txt")]).type_(),
                    [filter("T", &[(0, "*.txt")])],
                ),
            ),
            ("choices", choices.to_variant()),
        ],
    )
    .expect("a valid call");
    let (response, results) = request.reply(&ChooserAnswer::Chosen {
        locations: vec![PathBuf::from("/home/someone/a b.txt")],
        filter: Some(0),
        choices: Vec::new(),
        writable: false,
    });
    assert_eq!(response, RESPONSE_SUCCESS);
    let results = glib::VariantDict::new(Some(&results));
    let uris: Vec<String> = results.lookup("uris").expect("typed").expect("uris");
    assert_eq!(uris, ["file:///home/someone/a%20b.txt"]);
    let chosen: Vec<(String, String)> = results.lookup("choices").expect("typed").expect("choices");
    assert_eq!(chosen, [("encoding".to_owned(), "utf8".to_owned())]);
    assert!(results.contains("current_filter"));
    assert_eq!(request.reply(&ChooserAnswer::Cancelled).0, RESPONSE_CANCELLED);
    assert_eq!(request.reply(&ChooserAnswer::Ended).0, RESPONSE_OTHER);
}

/// An Open reply passes on whether the user may write what was chosen,
/// which the dialog found out, so a sandboxed caller gets write access to
/// a writable file and only then; a Save reply carries no such flag.
///
/// parity: INT-032
#[test]
fn open_replies_say_whether_the_choice_is_writable() {
    let open = request("OpenFile", &[]).expect("a valid call");
    let save = request("SaveFile", &[]).expect("a valid call");
    let writable_flag = |request: &ChooserRequest, writable: bool| -> Option<bool> {
        let (_, results) = request.reply(&ChooserAnswer::Chosen {
            locations: vec![PathBuf::from("/home/someone/notes.txt")],
            filter: None,
            choices: Vec::new(),
            writable,
        });
        glib::VariantDict::new(Some(&results))
            .lookup("writable")
            .expect("typed")
    };

    assert_eq!(writable_flag(&open, true), Some(true));
    assert_eq!(writable_flag(&open, false), Some(false));
    assert_eq!(writable_flag(&save, true), None);
}

/// `SaveFiles` answers one URI per name, in the folder the user chose.
///
/// parity: INT-032
#[test]
fn save_files_answers_each_name_in_the_chosen_folder() {
    let names = [path_variant("one.png"), path_variant("two.png")];
    let request = request(
        "SaveFiles",
        &[(
            "files",
            glib::Variant::array_from_iter_with_type(glib::VariantTy::BYTE_STRING, names),
        )],
    )
    .expect("a valid call");
    assert!(request.chooses_folder());
    let (_, results) = request.reply(&ChooserAnswer::Chosen {
        locations: vec![PathBuf::from("/srv/out")],
        filter: None,
        choices: Vec::new(),
        writable: false,
    });
    let uris: Vec<String> = glib::VariantDict::new(Some(&results))
        .lookup("uris")
        .expect("typed")
        .expect("uris");
    assert_eq!(uris, ["file:///srv/out/one.png", "file:///srv/out/two.png"]);
}

/// parity: INT-032
#[test]
fn globs_match_like_a_shell_without_case() {
    assert!(glob_matches("*.png", "SHOT.PNG"));
    assert!(glob_matches("*", ""));
    assert!(glob_matches("photo-??.jp*g", "photo-12.jpeg"));
    assert!(glob_matches("[a-c]*.[!x]x", "brief.tx"));
    assert!(!glob_matches("[a-c]*", "draft"));
    assert!(!glob_matches("*.png", "png"));
    assert!(glob_matches("*.tar.*", "backup.tar.gz"));
    assert!(glob_matches("[", "["));
    assert!(matches!(
        FilterPattern::Glob("*.a".to_owned()),
        FilterPattern::Glob(_)
    ));
}

/// Chromium sends its All Files type as the pattern `*.*`, which names
/// every file, also one without a dot, as it does in Windows. Beside
/// other patterns in one type it still lets every file through. A real
/// pattern with a dot keeps asking for it.
///
/// parity: INT-032
#[test]
fn all_files_written_with_a_dot_lets_files_without_a_dot_through() {
    let filter = |globs: &[&str]| FileFilter {
        name: "A type".to_owned(),
        patterns: globs
            .iter()
            .map(|glob| FilterPattern::Glob((*glob).to_owned()))
            .collect(),
    };
    let names = [
        "start-server",
        "notes",
        "Makefile",
        "report.txt",
        ".hidden",
        "a.b.c",
    ];
    for all_files in [filter(&["*.*"]), filter(&["*"]), filter(&["*.png", "*.*"])] {
        for name in names {
            assert!(
                all_files.matches(name, None),
                "{name} under {:?}",
                all_files.patterns
            );
        }
    }
    assert!(filter(&["*.*"]).is_all_files());
    assert!(!filter(&["*.png", "*.*"]).is_all_files(), "it names a type too");

    let archives = filter(&["*.tar.*"]);
    assert!(archives.matches("backup.tar.gz", None));
    assert!(!archives.matches("notes", None));
    assert!(!archives.matches("report.txt", None));
    let pictures = filter(&["*.png"]);
    assert!(pictures.matches("Shot.PNG", None));
    assert!(!pictures.matches("notes", None));
    assert!(
        !filter(&["*.?*"]).matches("notes", None),
        "only *.* itself means every file"
    );
    // The glob by itself stays a glob: only a type's pattern is read so.
    assert!(!glob_matches("*.*", "notes"));
}

// ------------------------------------------------------------- the opt-in

/// The KDE configuration the system ships, which the user file must keep.
const SYSTEM_KDE: &str = "[preferred]\ndefault=kde\norg.freedesktop.impl.portal.Settings=kde;gtk\n";

/// User and system folders in a temporary folder.
struct OptInFixture {
    root: TempDir,
}

impl OptInFixture {
    fn new() -> Self {
        let fixture = Self {
            root: tempfile::tempdir().expect("temporary folder"),
        };
        let system = fixture.system().join("xdg-desktop-portal");
        fs::create_dir_all(&system).expect("system folder");
        fs::write(system.join("kde-portals.conf"), SYSTEM_KDE).expect("system file");
        fixture
    }

    fn system(&self) -> PathBuf {
        self.root.path().join("usr-share")
    }

    fn paths(&self) -> FileDialogPaths {
        FileDialogPaths {
            settings: self.root.path().join("settings"),
            config_home: self.root.path().join("config"),
            system_dirs: vec![self.root.path().join("etc"), self.system()],
            desktops: vec!["kde".to_owned()],
            portal_dir: PortalDir::Fixed(None),
            systemd_session: SystemdSession::Known(true),
        }
    }

    fn registration(&self) -> FileDialogRegistration {
        FileDialogRegistration::new(self.paths(), "io.winspace.Development", Sandbox::Host)
    }

    /// The folder a tool named in `XDG_DESKTOP_PORTAL_DIR`, set up as on
    /// Zorin OS with such a tool: links to the desktop's packaged
    /// backends and a backend of the tool's own, chosen by `UseIn`.
    fn portal_folder(&self) -> PathBuf {
        let packaged = self.system().join("xdg-desktop-portal/portals");
        fs::create_dir_all(&packaged).expect("packaged backends");
        for name in ["gnome.portal", "io.winspace.Development.portal"] {
            fs::write(packaged.join(name), "[portal]\n").expect("a packaged backend");
        }
        let folder = self.root.path().join("local-share/xdg-desktop-portal/portals");
        fs::create_dir_all(&folder).expect("the portal folder");
        symlink(packaged.join("gnome.portal"), folder.join("gnome.portal")).expect("a link");
        fs::write(folder.join("shortcuts.portal"), "[portal]\nUseIn=gnome\n").expect("the tool's backend");
        folder
    }

    /// The opt-in on GNOME where the portal reads only `folder`.
    fn registration_reading_only(&self, folder: &Path) -> FileDialogRegistration {
        FileDialogRegistration::new(
            FileDialogPaths {
                desktops: vec!["zorin".to_owned(), "gnome".to_owned()],
                portal_dir: PortalDir::Fixed(Some(folder.to_owned())),
                ..self.paths()
            },
            "io.winspace.Development",
            Sandbox::Host,
        )
    }

    fn user_file(&self) -> PathBuf {
        self.root
            .path()
            .join("config/xdg-desktop-portal/kde-portals.conf")
    }

    fn record(&self) -> PathBuf {
        self.root.path().join("settings/file-dialogs.json")
    }
}

/// When the portal's service sets `XDG_DESKTOP_PORTAL_DIR`, the portal
/// reads only that folder: Enable writes the first desktop's file there
/// with nothing but the app's line (no copy of the system file, whose
/// `[preferred]` keys would replace the backends found by `UseIn`), and
/// links the packaged `.portal` file there; Restore takes both away and
/// leaves the other backends.
///
/// parity: INT-032
#[test]
fn where_the_portal_reads_one_folder_enable_works_in_that_folder() {
    let fixture = OptInFixture::new();
    let folder = fixture.portal_folder();
    let registration = fixture.registration_reading_only(&folder);
    let file = folder.join("zorin-portals.conf");
    let link = folder.join("io.winspace.Development.portal");
    assert_eq!(registration.config_file().expect("an absolute folder"), file);
    assert!(!registration.is_enabled());
    assert_eq!(registration.current_backend(), None, "no file there names one");

    registration.enable().expect("enable");
    let written = fs::read_to_string(&file).expect("the portal's file");
    assert_eq!(
        written,
        with_preference("", FILE_CHOOSER_KEY, "io.winspace.Development")
    );
    assert_eq!(preferred_value(&written, "default"), None);
    assert_eq!(
        fs::read_link(&link).expect("a link"),
        fixture
            .system()
            .join("xdg-desktop-portal/portals/io.winspace.Development.portal")
    );
    assert!(
        !fixture.root.path().join("config/xdg-desktop-portal").exists(),
        "the folder the portal ignores is not written"
    );
    assert!(registration.is_enabled());
    assert_eq!(
        registration.current_backend().as_deref(),
        Some("io.winspace.Development")
    );
    registration.enable().expect("enabling again does nothing");
    assert_eq!(fs::read_to_string(&file).expect("the portal's file"), written);

    assert_eq!(
        registration.disable().expect("disable"),
        DisabledFileDialogs::Restored
    );
    assert!(!file.exists());
    assert!(fs::symlink_metadata(&link).is_err(), "the app's link is gone");
    assert!(folder.join("gnome.portal").is_file(), "other backends stay");
    assert!(folder.join("shortcuts.portal").is_file());
    assert!(!registration.is_enabled());

    // The line alone does not make the backend usable there: without its
    // `.portal` file the portal cannot find it.
    registration.enable().expect("enable");
    fs::remove_file(&link).expect("the link");
    assert!(!registration.is_enabled());
    registration.enable().expect("enable again");
    assert!(registration.is_enabled());
    registration.disable().expect("disable");
    assert!(fs::symlink_metadata(&link).is_err());
}

/// In that folder, the file the portal reads there is the one changed and
/// put back byte for byte, and a backend file of that name the app did
/// not make is kept; anything there that is not a usable backend file is
/// not replaced, and Enable says so.
///
/// parity: INT-032
#[test]
fn files_in_the_portal_folder_that_are_not_the_apps_are_kept() {
    let fixture = OptInFixture::new();
    let folder = fixture.portal_folder();
    let registration = fixture.registration_reading_only(&folder);
    let in_use = folder.join("portals.conf");
    let original = "[preferred]\norg.freedesktop.impl.portal.GlobalShortcuts=shortcuts\n";
    fs::write(&in_use, original).expect("the user's file");
    let link = folder.join("io.winspace.Development.portal");
    let packaged = fixture
        .system()
        .join("xdg-desktop-portal/portals/io.winspace.Development.portal");
    symlink(&packaged, &link).expect("a link the user made");
    assert_eq!(registration.config_file().expect("an absolute folder"), in_use);

    registration.enable().expect("enable");
    let written = fs::read_to_string(&in_use).expect("the user's file");
    assert_eq!(
        preferred_value(&written, "org.freedesktop.impl.portal.GlobalShortcuts").as_deref(),
        Some("shortcuts")
    );
    assert!(registration.is_enabled());
    assert!(!folder.join("zorin-portals.conf").exists());
    assert_eq!(
        registration.disable().expect("disable"),
        DisabledFileDialogs::Restored
    );
    assert_eq!(fs::read_to_string(&in_use).expect("the user's file"), original);
    assert_eq!(
        fs::read_link(&link).expect("kept"),
        packaged,
        "the user's link stays"
    );

    // A link that leads nowhere is not replaced.
    fs::remove_file(&link).expect("the link");
    symlink(folder.join("missing.portal"), &link).expect("a dangling link");
    let refused = registration.enable().expect_err("a dangling link is in the way");
    assert!(matches!(refused, FileDialogError::PortalDir { .. }), "{refused}");
    assert!(refused.to_string().contains("in the way"), "{refused}");
    assert_eq!(
        fs::read_to_string(&in_use).expect("the user's file"),
        original,
        "nothing changed"
    );
    assert!(!fixture.record().exists());
    assert_eq!(fs::read_link(&link).expect("kept"), folder.join("missing.portal"));
}

/// A folder the portal is told to read that cannot be used is reported,
/// and nothing claims the dialogs use the app: a relative one, one that
/// cannot be created, and one where the packaged backend is not
/// installed.
///
/// parity: INT-032
#[test]
fn an_unusable_portal_folder_is_reported() {
    let fixture = OptInFixture::new();
    let relative = fixture.registration_reading_only(Path::new("portals"));
    assert!(matches!(
        relative.config_file(),
        Err(FileDialogError::PortalDir { .. })
    ));
    let refused = relative.enable().expect_err("a relative folder");
    assert!(
        refused.to_string().contains("XDG_DESKTOP_PORTAL_DIR"),
        "{refused}"
    );
    assert!(!relative.is_enabled());
    assert_eq!(relative.current_backend(), None);

    let blocker = fixture.root.path().join("a-file");
    fs::write(&blocker, "").expect("a file");
    let blocked = fixture.registration_reading_only(&blocker.join("portals"));
    assert!(matches!(blocked.enable(), Err(FileDialogError::PortalDir { .. })));
    assert!(!fixture.record().exists());

    let folder = fixture.root.path().join("empty-portals");
    let uninstalled = fixture.registration_reading_only(&folder);
    let refused = uninstalled.enable().expect_err("no packaged backend");
    assert!(refused.to_string().contains("not installed"), "{refused}");
    assert!(!folder.join("zorin-portals.conf").exists(), "nothing written");
    assert!(!uninstalled.is_enabled());
}

/// A record from before the app knew the portal's folder (no link in it)
/// still restores; and Enable, once the portal reads only its folder,
/// first puts back the user file it changed then, which the portal now
/// ignores.
///
/// parity: INT-032
#[test]
fn an_older_record_is_restored_and_settled_when_the_portal_folder_appears() {
    let fixture = OptInFixture::new();
    let registration = FileDialogRegistration::new(
        FileDialogPaths {
            desktops: vec!["gnome".to_owned()],
            ..fixture.paths()
        },
        "io.winspace.Development",
        Sandbox::Host,
    );
    let user_file = fixture
        .root
        .path()
        .join("config/xdg-desktop-portal/gnome-portals.conf");
    let older_record = |written: &str| {
        let record = serde_json::json!({ "file": user_file, "previous": null, "written": written });
        fs::write(fixture.record(), record.to_string()).expect("an older record");
    };

    registration.enable().expect("enable");
    let written = fs::read_to_string(&user_file).expect("the user file");
    older_record(&written);
    assert_eq!(
        registration.disable().expect("disable"),
        DisabledFileDialogs::Restored
    );
    assert!(!user_file.exists());

    registration.enable().expect("enable");
    older_record(&fs::read_to_string(&user_file).expect("the user file"));
    let folder = fixture.portal_folder();
    let reading_only = fixture.registration_reading_only(&folder);
    assert!(!reading_only.is_enabled(), "the portal ignores the user file");
    reading_only.enable().expect("enable");
    assert!(!user_file.exists(), "the ignored file is put back");
    assert!(reading_only.is_enabled());
    assert_eq!(
        reading_only.disable().expect("disable"),
        DisabledFileDialogs::Restored
    );
    assert!(!folder.join("zorin-portals.conf").exists());
    assert!(fs::symlink_metadata(folder.join("io.winspace.Development.portal")).is_err());
    assert!(!fixture.record().exists());
}

/// Enabling copies the desktop's system preferences into the user file and
/// sets only the file chooser; disabling removes the file again.
///
/// parity: INT-032
#[test]
fn enabling_keeps_every_other_backend_and_disabling_restores() {
    let fixture = OptInFixture::new();
    let registration = fixture.registration();
    assert!(!registration.is_enabled());
    assert_eq!(registration.current_backend().as_deref(), Some("kde"));
    registration.enable().expect("enable");
    let written = fs::read_to_string(fixture.user_file()).expect("user file");
    assert_eq!(preferred_value(&written, "default").as_deref(), Some("kde"));
    assert_eq!(
        preferred_value(&written, "org.freedesktop.impl.portal.Settings").as_deref(),
        Some("kde;gtk")
    );
    assert_eq!(
        preferred_value(&written, FILE_CHOOSER_KEY).as_deref(),
        Some("io.winspace.Development")
    );
    assert!(registration.is_enabled());
    assert_eq!(
        registration.current_backend().as_deref(),
        Some("io.winspace.Development")
    );
    registration.enable().expect("enabling again does nothing");
    assert_eq!(
        fs::read_to_string(fixture.user_file()).expect("user file"),
        written
    );
    assert_eq!(
        registration.disable().expect("disable"),
        DisabledFileDialogs::Restored
    );
    assert!(!fixture.user_file().exists());
    assert!(!registration.is_enabled());
}

/// A user file the user wrote is changed in one line and put back byte
/// for byte.
///
/// parity: INT-032
#[test]
fn an_existing_user_file_is_restored_exactly() {
    let fixture = OptInFixture::new();
    let original =
        "# mine\n[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.FileChooser=gtk\n\n[other]\nx=1\n";
    fs::create_dir_all(fixture.user_file().parent().expect("folder")).expect("folder");
    fs::write(fixture.user_file(), original).expect("user file");
    let registration = fixture.registration();
    registration.enable().expect("enable");
    let written = fs::read_to_string(fixture.user_file()).expect("user file");
    assert_eq!(
        preferred_value(&written, FILE_CHOOSER_KEY).as_deref(),
        Some("io.winspace.Development")
    );
    assert_eq!(preferred_value(&written, "default").as_deref(), Some("gtk"));
    assert!(written.contains("[other]\nx=1"));
    assert_eq!(
        registration.disable().expect("disable"),
        DisabledFileDialogs::Restored
    );
    assert_eq!(
        fs::read_to_string(fixture.user_file()).expect("user file"),
        original
    );
}

/// When the user's settings are in another file the portal reads (here
/// `portals.conf`), that file is changed in one line and put back; no new
/// desktop file is created to hide it.
///
/// parity: INT-032
#[test]
fn the_user_file_in_use_is_changed_and_not_hidden() {
    let fixture = OptInFixture::new();
    let folder = fixture.root.path().join("config/xdg-desktop-portal");
    let in_use = folder.join("portals.conf");
    let original = "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.Screenshot=gnome\n";
    fs::create_dir_all(&folder).expect("folder");
    fs::write(&in_use, original).expect("user file");
    let registration = fixture.registration();
    assert_eq!(registration.config_file().expect("the usual folders"), in_use);

    registration.enable().expect("enable");
    assert!(
        !fixture.user_file().exists(),
        "no kde-portals.conf hides portals.conf"
    );
    let written = fs::read_to_string(&in_use).expect("user file");
    assert_eq!(preferred_value(&written, "default").as_deref(), Some("gtk"));
    assert_eq!(
        preferred_value(&written, "org.freedesktop.impl.portal.Screenshot").as_deref(),
        Some("gnome")
    );
    assert!(registration.is_enabled());
    assert_eq!(
        registration.disable().expect("disable"),
        DisabledFileDialogs::Restored
    );
    assert_eq!(fs::read_to_string(&in_use).expect("user file"), original);
}

/// On KDE, enabling also writes the login script that makes KDE's own
/// apps ask the portal; disabling removes it; a file of the user's with
/// that name is never replaced; other desktops get no script.
///
/// parity: INT-032
#[test]
fn kde_apps_are_covered_by_a_login_script() {
    let fixture = OptInFixture::new();
    let registration = fixture.registration();
    let script = registration.kde_env_file();
    assert!(script.ends_with("plasma-workspace/env/openxplorer-file-dialogs.sh"));
    assert!(!registration.covers_kde_apps());

    registration.enable().expect("enable");
    let written = fs::read_to_string(&script).expect("the login script");
    assert!(
        written.contains(&format!("export {KDE_PORTAL_VARIABLE}=1\n")),
        "{written}"
    );
    assert!(registration.covers_kde_apps());
    registration.disable().expect("disable");
    assert!(!script.exists());

    // Enabled before KDE apps were covered: enabling again adds the script.
    registration.enable().expect("enable");
    fs::remove_file(&script).expect("an older version wrote none");
    registration.enable().expect("enable again");
    assert!(registration.covers_kde_apps());
    registration.disable().expect("disable");

    fs::write(&script, "export SOMETHING_ELSE=1\n").expect("the user's own file");
    registration.enable().expect("enable");
    registration.disable().expect("disable");
    assert_eq!(
        fs::read_to_string(&script).expect("kept"),
        "export SOMETHING_ELSE=1\n"
    );

    assert!(registration.kde_script_is_someone_elses());

    // A symlink there is not the app's either: Enable and Restore leave it
    // and still change the portal file.
    fs::remove_file(&script).expect("cleared");
    symlink(fixture.user_file(), &script).expect("a symlink");
    registration.enable().expect("enable");
    assert!(registration.is_enabled());
    assert!(registration.kde_script_is_someone_elses());
    registration.disable().expect("disable");
    assert!(!registration.is_enabled());
    assert!(fs::symlink_metadata(&script)
        .expect("kept")
        .file_type()
        .is_symlink());
    fs::remove_file(&script).expect("the symlink");

    let gnome = FileDialogRegistration::new(
        FileDialogPaths {
            desktops: vec!["gnome".to_owned()],
            ..fixture.paths()
        },
        "io.winspace.Development",
        Sandbox::Host,
    );
    gnome.enable().expect("enable on GNOME");
    assert!(!script.exists(), "only KDE's own apps read the script");
}

/// The opt-in on GNOME, where the user's configuration is in a temporary
/// folder.
fn gnome_registration(fixture: &OptInFixture) -> FileDialogRegistration {
    FileDialogRegistration::new(
        FileDialogPaths {
            desktops: vec!["gnome".to_owned()],
            ..fixture.paths()
        },
        "io.winspace.Development",
        Sandbox::Host,
    )
}

/// What the packages' environment generator
/// (`native/packaging/data/file-dialogs-generator`) prints at login for a
/// user whose settings folder is `settings`, as the systemd user manager
/// runs it: with `$XDG_CONFIG_HOME` the folder that holds `winspace`.
fn environment_from(settings: &Path) -> String {
    let generator = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/data/file-dialogs-generator");
    let config_home = settings.parent().expect("the settings folder's folder");
    let winspace = config_home.join("winspace");
    if settings != winspace {
        let _ = fs::remove_file(&winspace);
        symlink(settings, &winspace).expect("the settings folder under its real name");
    }
    let output = Command::new("sh")
        .arg(&generator)
        .env_clear()
        .env("HOME", config_home)
        .env("XDG_CONFIG_HOME", config_home)
        .output()
        .expect("the generator runs");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).expect("text")
}

/// Enabling also writes the opt-in mark for which the packages'
/// environment generator makes GTK 3 apps ask the portal from the next
/// login; without it the generator prints nothing. Disabling removes it;
/// a file of the user's with that name, or a symlink, is never replaced;
/// one enabled by an earlier version gets it from Enable. No file is
/// written in `environment.d`, so uninstalling the package, which removes
/// the generator, leaves nothing behind (#143).
///
/// parity: INT-032
#[test]
fn gtk_apps_are_covered_by_an_opt_in_mark_the_generator_reads() {
    let fixture = OptInFixture::new();
    let registration = gnome_registration(&fixture);
    let file = registration.gtk_env_file();
    let settings = fixture.root.path().join("settings");
    assert_eq!(file, settings.join("file-dialogs/gtk-apps"));
    assert!(!registration.covers_gtk_apps());
    assert_eq!(environment_from(&settings), "");

    registration.enable().expect("enable");
    assert!(file.is_file());
    assert!(registration.covers_gtk_apps());
    assert!(!registration.leaves_apps_out());
    assert_eq!(environment_from(&settings), format!("{GTK_PORTAL_VARIABLE}=1\n"));
    assert!(!fixture.root.path().join("config/environment.d").exists());
    registration.disable().expect("disable");
    assert!(!file.exists());
    assert!(!registration.is_enabled());
    assert_eq!(environment_from(&settings), "");

    // Enabled by an earlier version: the dialogs use the app but GTK 3 apps
    // are left out, and enabling again adds the mark.
    registration.enable().expect("enable");
    fs::remove_file(&file).expect("an older version wrote none");
    assert!(registration.leaves_apps_out());
    registration.enable().expect("enable again");
    assert!(registration.covers_gtk_apps());
    assert!(!registration.leaves_apps_out());
    registration.disable().expect("disable");

    fs::write(&file, "the user's own file\n").expect("the user's own file");
    registration.enable().expect("enable");
    assert!(registration.gtk_env_is_someone_elses());
    assert!(
        !registration.leaves_apps_out(),
        "Enable leaves the user's file alone"
    );
    registration.disable().expect("disable");
    assert_eq!(fs::read_to_string(&file).expect("kept"), "the user's own file\n");
    fs::remove_file(&file).expect("cleared");

    symlink(fixture.user_file(), &file).expect("a symlink");
    registration.enable().expect("enable");
    assert!(registration.is_enabled());
    assert!(registration.gtk_env_is_someone_elses());
    registration.disable().expect("disable");
    assert!(fs::symlink_metadata(&file)
        .expect("kept")
        .file_type()
        .is_symlink());
}

/// The environment file an earlier version wrote is replaced by the mark,
/// once, only while it holds exactly what the app wrote: a changed file
/// or a link stays as it is, and Restore removes the old file too.
///
/// parity: INT-032
#[test]
fn the_old_environment_file_is_replaced_by_the_mark_only_when_unchanged() {
    let fixture = OptInFixture::new();
    let registration = gnome_registration(&fixture);
    let old = registration.old_gtk_env_file();
    assert_eq!(
        old,
        fixture
            .root
            .path()
            .join("config/environment.d/60-openxplorer-file-dialogs.conf")
    );
    let written_before = "# Open and Save dialogs of GTK 3 apps go to the desktop portal, which sends them\n\
                          # to OpenXplorer. Set by OpenXplorer (Settings > Default apps); Restore removes it.\n\
                          GTK_USE_PORTAL=1\n";
    assert!(!registration.replace_old_gtk_env_file().expect("nothing to do"));

    fs::create_dir_all(old.parent().expect("its folder")).expect("the folder");
    fs::write(&old, format!("{written_before}# mine\n")).expect("a changed file");
    assert!(!registration.replace_old_gtk_env_file().expect("left alone"));
    assert!(old.is_file());
    assert!(!registration.gtk_env_file().exists());

    fs::remove_file(&old).expect("cleared");
    symlink(fixture.user_file(), &old).expect("a link");
    assert!(!registration.replace_old_gtk_env_file().expect("left alone"));
    assert!(fs::symlink_metadata(&old).expect("kept").file_type().is_symlink());

    fs::remove_file(&old).expect("cleared");
    fs::write(&old, written_before).expect("the app's own file");
    assert!(registration.replace_old_gtk_env_file().expect("replaced"));
    assert!(!old.exists());
    assert!(registration.covers_gtk_apps());
    assert!(!registration.replace_old_gtk_env_file().expect("once"));

    fs::write(&old, written_before).expect("the app's own file again");
    registration.enable().expect("enable");
    registration.disable().expect("disable");
    assert!(!old.exists(), "Restore removes the old file too");
    assert!(!registration.gtk_env_file().exists());
}

/// Dialogs enabled by an earlier version whose environment file's folder
/// cannot be read still count as leaving GTK 3 apps out, so Make default
/// tries Enable and reports the error instead of finding nothing to do.
///
/// parity: INT-032
#[test]
fn an_unreadable_environment_folder_leaves_gtk_apps_out() {
    let fixture = OptInFixture::new();
    let registration = gnome_registration(&fixture);
    registration.enable().expect("enable");
    let folder = registration
        .gtk_env_file()
        .parent()
        .expect("the file's folder")
        .to_path_buf();
    fs::remove_dir_all(&folder).expect("the folder");
    fs::write(&folder, "not a folder\n").expect("a file in the folder's place");

    assert!(registration.is_enabled());
    assert!(!registration.covers_gtk_apps());
    assert!(!registration.gtk_env_is_someone_elses());
    assert!(registration.leaves_apps_out(), "Enable has something to report");
    assert!(registration.enable().is_err(), "the file cannot be written there");
}

/// A session the systemd user manager does not start (Xfce, MATE) never
/// reads `environment.d`, so Enable writes no file there and does not
/// count GTK 3 apps as left out; KDE's script is unaffected.
///
/// parity: INT-032
#[test]
fn sessions_not_started_by_systemd_get_no_gtk_environment_file() {
    let fixture = OptInFixture::new();
    let xfce = FileDialogRegistration::new(
        FileDialogPaths {
            desktops: vec!["xfce".to_owned()],
            systemd_session: SystemdSession::Known(false),
            ..fixture.paths()
        },
        "io.winspace.Development",
        Sandbox::Host,
    );
    assert!(!xfce.reads_gtk_env_file());
    xfce.enable().expect("enable");
    assert!(xfce.is_enabled());
    assert!(!xfce.gtk_env_file().exists());
    assert!(!xfce.leaves_apps_out());
    xfce.disable().expect("disable");

    let kde = FileDialogRegistration::new(
        FileDialogPaths {
            systemd_session: SystemdSession::Known(false),
            ..fixture.paths()
        },
        "io.winspace.Development",
        Sandbox::Host,
    );
    kde.enable().expect("enable");
    assert!(kde.covers_kde_apps(), "Plasma runs its login script either way");
    assert!(!kde.gtk_env_file().exists());
    assert!(!kde.leaves_apps_out());
    // A file written while the session was started by systemd still goes
    // with Restore.
    fs::create_dir_all(kde.gtk_env_file().parent().expect("its folder")).expect("the folder");
    fixture
        .registration()
        .enable()
        .expect("enable where systemd starts the session");
    assert!(kde.gtk_env_file().is_file());
    kde.disable().expect("disable");
    assert!(!kde.gtk_env_file().exists());
}

/// An Enable that cannot write the environment file for GTK 3 apps changes
/// nothing, as with KDE's script.
///
/// parity: INT-032
#[test]
fn a_gtk_environment_file_that_cannot_be_written_leaves_dialogs_off() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = OptInFixture::new();
    let registration = gnome_registration(&fixture);
    let folder = registration
        .gtk_env_file()
        .parent()
        .expect("the file's folder")
        .to_path_buf();
    fs::create_dir_all(&folder).expect("the folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).expect("read-only");

    let refused = registration.enable();

    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).expect("writable again");
    assert!(refused.is_err(), "the file could not be written");
    assert!(!registration.is_enabled(), "dialogs stay as they were");
    assert!(!fixture.record().exists(), "nothing is recorded");
    registration.enable().expect("enable once the folder is writable");
    assert!(registration.covers_gtk_apps());
}

/// An Enable that cannot write KDE's login script changes nothing: the
/// portal file and the record are not written, so dialogs stay as they
/// were.
///
/// parity: INT-032
#[test]
fn a_kde_script_that_cannot_be_written_leaves_dialogs_off() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = OptInFixture::new();
    let registration = fixture.registration();
    let folder = registration
        .kde_env_file()
        .parent()
        .expect("the script's folder")
        .to_path_buf();
    fs::create_dir_all(&folder).expect("the folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).expect("read-only");

    let refused = registration.enable();

    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).expect("writable again");
    assert!(refused.is_err(), "the script could not be written");
    assert!(!registration.is_enabled(), "dialogs stay as they were");
    assert!(!fixture.user_file().exists(), "the portal file is untouched");
    assert!(
        !registration.gtk_env_file().exists(),
        "GTK's file, written first, is taken away again"
    );
    registration.enable().expect("enable once the folder is writable");
    assert!(registration.covers_kde_apps());
}

/// Enable goes on when something it cannot read sits where KDE's login
/// script goes: like a file of the user's, it is left alone, the dialogs
/// are turned on, and the status says KDE apps keep KDE's dialog.
///
/// parity: INT-032
#[test]
fn enable_leaves_an_unreadable_kde_script_path_alone() {
    let fixture = OptInFixture::new();
    let registration = fixture.registration();
    let script = registration.kde_env_file();
    fs::create_dir_all(&script).expect("a folder of that name");

    registration.enable().expect("Enable goes on");

    assert!(registration.is_enabled());
    assert!(registration.kde_script_is_someone_elses());
    assert!(!registration.covers_kde_apps());
    assert!(script.is_dir(), "left alone");
    registration.disable().expect("Restore");
    assert!(!registration.is_enabled());
    assert!(script.is_dir(), "still left alone");
}

/// Restore goes on when something it cannot read sits where KDE's login
/// script goes: that is not the app's script, so it is left alone and the
/// dialogs are given back.
///
/// parity: INT-032
#[test]
fn restore_goes_on_past_an_unreadable_kde_script_path() {
    let fixture = OptInFixture::new();
    let registration = fixture.registration();
    registration.enable().expect("enable");
    let script = registration.kde_env_file();
    fs::remove_file(&script).expect("the script");
    fs::create_dir(&script).expect("a folder of that name");

    registration.disable().expect("Restore goes on");

    assert!(!registration.is_enabled());
    assert!(script.is_dir(), "left alone");
}

/// The portal's folder named through a symlink to it is the same folder:
/// enabling there again (after the backend's link went missing) keeps the
/// first Enable's record, so Restore still takes the app's line away.
///
/// parity: INT-032
#[test]
fn the_portal_folder_through_a_symlink_keeps_the_record() {
    let fixture = OptInFixture::new();
    let folder = fixture.portal_folder();
    let alias = fixture.root.path().join("portals-alias");
    symlink(&folder, &alias).expect("an alias of the folder");
    fixture
        .registration_reading_only(&folder)
        .enable()
        .expect("enable");
    fs::remove_file(folder.join("io.winspace.Development.portal")).expect("the link goes missing");

    let through_alias = fixture.registration_reading_only(&alias);
    assert!(!through_alias.is_enabled());
    through_alias.enable().expect("enable through the alias");
    assert!(through_alias.is_enabled());
    assert_eq!(
        through_alias.disable().expect("disable"),
        DisabledFileDialogs::Restored
    );
    assert!(
        !folder.join("zorin-portals.conf").exists(),
        "the file the app made is gone"
    );
    assert!(!folder.join("io.winspace.Development.portal").exists());
}

/// The other way round: enabled through an alias of the folder, then
/// again through the folder itself, the record follows the folder, so
/// Restore still works once the alias is gone.
///
/// parity: INT-032
#[test]
fn the_record_follows_the_folder_when_its_alias_goes() {
    let fixture = OptInFixture::new();
    let folder = fixture.portal_folder();
    let alias = fixture.root.path().join("portals-alias");
    symlink(&folder, &alias).expect("an alias of the folder");
    fixture
        .registration_reading_only(&alias)
        .enable()
        .expect("enable through the alias");
    fs::remove_file(folder.join("io.winspace.Development.portal")).expect("the link goes missing");

    let registration = fixture.registration_reading_only(&folder);
    registration.enable().expect("enable through the folder");
    fs::remove_file(&alias).expect("the alias goes");
    assert_eq!(
        registration.disable().expect("disable"),
        DisabledFileDialogs::Restored
    );
    assert!(
        !folder.join("zorin-portals.conf").exists(),
        "the file the app made is gone"
    );
    assert!(!folder.join("io.winspace.Development.portal").exists());
}

/// Apply now refuses, before restarting anything, when the folder the
/// portal reads could not be told, since the change could not be checked.
///
/// parity: INT-032
#[test]
fn apply_now_refuses_when_the_portal_folder_is_unknown() {
    let fixture = OptInFixture::new();
    let registration = FileDialogRegistration::new(
        FileDialogPaths {
            portal_dir: PortalDir::Unknown("its environment file uses escapes".to_owned()),
            ..fixture.paths()
        },
        "io.winspace.Development",
        Sandbox::Host,
    );
    assert!(matches!(
        registration.restart_portal(),
        Err(FileDialogError::PortalUnknown(_))
    ));
    assert!(matches!(
        registration.enable(),
        Err(FileDialogError::PortalUnknown(_))
    ));
    assert!(!registration.is_enabled());
}

/// Enabling again after the user changed the file (here: another backend
/// for file dialogs and another default) keeps that change: Restore then
/// puts back the file as the user left it, not as it was before the
/// first Enable.
///
/// parity: INT-032
#[test]
fn enabling_again_after_an_edit_restores_the_edit() {
    let fixture = OptInFixture::new();
    let registration = fixture.registration();
    registration.enable().expect("enable");
    let enabled = fs::read_to_string(fixture.user_file()).expect("file");
    let edited = with_preference(
        &enabled.replace("default=kde", "default=gtk"),
        FILE_CHOOSER_KEY,
        "kde",
    );
    fs::write(fixture.user_file(), &edited).expect("edit");
    assert!(!registration.is_enabled());

    registration.enable().expect("enable again");
    assert!(registration.is_enabled());
    assert_eq!(
        registration.disable().expect("disable"),
        DisabledFileDialogs::Restored
    );
    assert_eq!(
        fs::read_to_string(fixture.user_file()).expect("user file"),
        edited
    );
}

/// A later edit by the user wins: disabling then removes only the app's
/// line.
///
/// parity: INT-032
#[test]
fn a_later_edit_is_kept_when_disabling() {
    let fixture = OptInFixture::new();
    let registration = fixture.registration();
    registration.enable().expect("enable");
    let edited = format!(
        "{}org.freedesktop.impl.portal.Screenshot=gnome\n",
        fs::read_to_string(fixture.user_file()).expect("file")
    );
    fs::write(fixture.user_file(), &edited).expect("edit");
    assert_eq!(
        registration.disable().expect("disable"),
        DisabledFileDialogs::LineRemoved
    );
    let left = fs::read_to_string(fixture.user_file()).expect("user file");
    assert_eq!(preferred_value(&left, FILE_CHOOSER_KEY), None);
    assert_eq!(
        preferred_value(&left, "org.freedesktop.impl.portal.Screenshot").as_deref(),
        Some("gnome")
    );
    assert!(!left.contains("OpenXplorer"));
}

/// parity: INT-032
#[test]
fn a_symlink_is_never_replaced_and_flatpak_is_refused() {
    let fixture = OptInFixture::new();
    fs::create_dir_all(fixture.user_file().parent().expect("folder")).expect("folder");
    symlink("/etc/hostname", fixture.user_file()).expect("symlink");
    assert!(matches!(
        fixture.registration().enable(),
        Err(FileDialogError::Symlink(_))
    ));
    let sandboxed = FileDialogRegistration::new(fixture.paths(), "io.winspace.Development", Sandbox::Flatpak);
    assert!(!sandboxed.is_available());
    assert!(matches!(sandboxed.enable(), Err(FileDialogError::Unsupported)));
}

/// parity: INT-032
#[test]
fn preferences_are_set_and_removed_in_their_section() {
    let set = with_preference("[other]\na=1\n", FILE_CHOOSER_KEY, "x");
    assert_eq!(preferred_value(&set, FILE_CHOOSER_KEY).as_deref(), Some("x"));
    assert!(set.starts_with("[other]\na=1\n\n[preferred]\n"));
    let replaced = with_preference(&set, FILE_CHOOSER_KEY, "y");
    assert_eq!(replaced.matches(FILE_CHOOSER_KEY).count(), 1);
    assert_eq!(preferred_value(&replaced, FILE_CHOOSER_KEY).as_deref(), Some("y"));
    let removed = without_preference(&replaced, FILE_CHOOSER_KEY);
    assert_eq!(preferred_value(&removed, FILE_CHOOSER_KEY), None);
    assert!(!removed.contains("OpenXplorer"));
    assert_eq!(
        ox_core::integration::desktops_from(Some("ubuntu:GNOME:bad/name")),
        ["ubuntu".to_owned(), "gnome".to_owned()]
    );
}

// -------------------------------------------------------------- the service

/// The desktop portal's bus name, which the frontend connection owns.
const FRONTEND_NAME: &str = "org.freedesktop.portal.Desktop";

/// A `dbus-daemon` of its own, stopped when dropped.
struct PrivateBus {
    daemon: Child,
    address: String,
    _directory: TempDir,
}

impl PrivateBus {
    fn start() -> Self {
        let directory = tempfile::tempdir().expect("temporary folder");
        let config = directory.path().join("bus.conf");
        let listen = format!("unix:dir={}", directory.path().display());
        fs::write(
            &config,
            format!(
                "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\"\n \
                 \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n<busconfig><type>session</type>\
                 <listen>{listen}</listen><auth>EXTERNAL</auth><policy context=\"default\">\
                 <allow send_destination=\"*\" eavesdrop=\"true\"/><allow eavesdrop=\"true\"/><allow own=\"*\"/>\
                 </policy></busconfig>\n"
            ),
        )
        .expect("bus configuration");
        let mut daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon is installed with dbus-run-session");
        let stdout = daemon.stdout.take().expect("standard output is piped");
        let mut address = String::new();
        BufReader::new(stdout)
            .read_line(&mut address)
            .expect("the daemon prints its address");
        Self {
            daemon,
            address: address.trim().to_owned(),
            _directory: directory,
        }
    }

    fn connect(&self) -> gio::DBusConnection {
        let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
        gio::DBusConnection::for_address_sync(&self.address, flags, None, gio::Cancellable::NONE)
            .expect("connect to the private bus")
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

/// The backend on a private bus, a frontend that owns the portal's name,
/// and the calls the handler received.
struct ServiceFixture {
    context: glib::MainContext,
    _service: FileChooserBus,
    service_name: String,
    frontend: gio::DBusConnection,
    received: Rc<RefCell<Vec<ChooserCall>>>,
    bus: PrivateBus,
}

impl ServiceFixture {
    fn new() -> Self {
        Self::preparing(|_| {})
    }

    /// A fixture whose backend `prepare` sets up before it is exported.
    fn preparing(prepare: impl FnOnce(&mut FileChooserBus)) -> Self {
        let context = glib::MainContext::new();
        let bus = PrivateBus::start();
        let received: Rc<RefCell<Vec<ChooserCall>>> = Rc::default();
        let connection = bus.connect();
        let service_name = connection
            .unique_name()
            .expect("a bus connection has a name")
            .to_string();
        let service = context
            .with_thread_default(|| {
                let recorded = Rc::clone(&received);
                let mut service = FileChooserBus::new(connection.clone(), move |call| {
                    recorded.borrow_mut().push(call);
                    Ok::<(), ChooserNotShown>(())
                });
                prepare(&mut service);
                service.export().expect("export");
                service
            })
            .expect("the context is free");
        let frontend = bus.connect();
        let fixture = Self {
            context,
            _service: service,
            service_name,
            frontend,
            received,
            bus,
        };
        fixture.own(&fixture.frontend.clone(), FRONTEND_NAME);
        fixture
    }

    /// Makes `connection` own `name` before going on.
    fn own(&self, connection: &gio::DBusConnection, name: &str) {
        let reply = self.context.block_on(connection.call_future(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(name, 4_u32).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5000,
        ));
        assert_eq!(
            reply.expect("RequestName").get::<(u32,)>(),
            Some((1,)),
            "{name} is owned"
        );
    }

    /// Starts `method` from `caller` and returns its pending reply.
    fn start_call(
        &self,
        caller: &gio::DBusConnection,
        method: &str,
        handle: &str,
        options: &glib::VariantDict,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<glib::Variant, glib::Error>>>> {
        self.start_call_for(caller, "org.example.App", method, handle, options)
    }

    /// [`Self::start_call`] for the application the portal names `app_id`.
    fn start_call_for(
        &self,
        caller: &gio::DBusConnection,
        app_id: &str,
        method: &str,
        handle: &str,
        options: &glib::VariantDict,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<glib::Variant, glib::Error>>>> {
        let handle = glib::variant::ObjectPath::try_from(handle).expect("path");
        let parameters = glib::Variant::tuple_from_iter([
            handle.to_variant(),
            app_id.to_variant(),
            "".to_variant(),
            "Pick".to_variant(),
            options.end(),
        ]);
        Box::pin(caller.call_future(
            Some(&self.service_name),
            PORTAL_BACKEND_PATH,
            FILE_CHOOSER_INTERFACE,
            method,
            Some(&parameters),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            10_000,
        ))
    }

    /// Runs the loop until `condition` holds, for at most thirty seconds.
    fn run_until(&self, what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        self.context
            .with_thread_default(|| {
                while !condition() {
                    assert!(Instant::now() < deadline, "timed out waiting for {what}");
                    self.context.iteration(false);
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .expect("the context is free");
    }

    /// Runs the loop until `future` is ready.
    fn finish<T>(&self, future: impl std::future::Future<Output = T>) -> T {
        self.context.block_on(future)
    }
}

/// A call from the portal reaches the window, and the user's choice comes
/// back as its reply.
///
/// parity: INT-032
#[test]
fn the_portal_gets_the_users_choice() {
    let fixture = ServiceFixture::new();
    let pending = fixture.start_call(
        &fixture.frontend,
        "OpenFile",
        "/org/freedesktop/portal/desktop/request/1_1/t1",
        &options_from_entries(&[("multiple", true.to_variant())]),
    );
    let reply = fixture.context.spawn_local(pending);
    fixture.run_until("the call", || !fixture.received.borrow().is_empty());
    let call = fixture.received.borrow_mut().remove(0);
    assert_eq!(call.app_id, "org.example.App");
    assert_eq!(call.request.title, "Pick");
    call.reply.send(&ChooserAnswer::Chosen {
        locations: vec![PathBuf::from("/tmp/one"), PathBuf::from("/tmp/two")],
        filter: None,
        choices: Vec::new(),
        writable: false,
    });
    call.reply.send(&ChooserAnswer::Cancelled);
    let reply = fixture.finish(reply).expect("joined").expect("answered");
    let (response, results) = reply.get::<(u32, glib::VariantDict)>().expect("(ua{sv})");
    assert_eq!(response, RESPONSE_SUCCESS);
    let uris: Vec<String> = results.lookup("uris").expect("typed").expect("uris");
    assert_eq!(uris, ["file:///tmp/one", "file:///tmp/two"]);
}

/// Dropping the backend while a call still waits for its answer stops
/// the dispatch thread cleanly: what waits there is dropped on that
/// thread, never on the thread that dropped the backend, which `GLib`
/// 2.86 and later report as a critical (`g_source_get_context` on a
/// destroyed source) and which aborted the tests on Arch Linux and
/// openSUSE Tumbleweed at random.
#[test]
fn dropping_the_backend_with_a_call_waiting_stops_cleanly() {
    for round in 0..20 {
        let fixture = ServiceFixture::new();
        let pending = fixture.start_call(
            &fixture.frontend,
            "OpenFile",
            &format!("/org/freedesktop/portal/desktop/request/1_1/t{round}"),
            &options_from_entries(&[]),
        );
        let _reply = fixture.context.spawn_local(pending);
        fixture.run_until("the call", || !fixture.received.borrow().is_empty());
        let unanswered = fixture.received.borrow_mut().remove(0);

        let ServiceFixture {
            context,
            _service: service,
            ..
        } = fixture;
        context
            .with_thread_default(|| drop(service))
            .expect("the context is free");
        drop(unanswered);
    }
}

/// A backend dropped as soon as it is exported, as by a launch that finds
/// the app running, always stops its dispatch thread. Told to stop before
/// its loop ran, that thread used to run on, and the launch never got to
/// ask the running app for a window.
///
/// parity: INT-032
#[test]
fn dropping_the_backend_right_after_the_export_never_hangs() {
    /// More than there are processors, so a dispatch thread is often kept
    /// from running between the export and the drop.
    const LAUNCHES: usize = 128;
    let bus = PrivateBus::start();
    let (finished, outcomes) = std::sync::mpsc::channel();
    for _ in 0..LAUNCHES {
        let connection = bus.connect();
        let finished = finished.clone();
        std::thread::spawn(move || {
            let context = glib::MainContext::new();
            let dropped = context.with_thread_default(|| {
                for _ in 0..100 {
                    let mut service =
                        FileChooserBus::new(connection.clone(), |_| Ok::<(), ChooserNotShown>(()));
                    service.export().expect("export");
                }
            });
            let _ = finished.send(dropped.is_ok());
        });
    }
    for _ in 0..LAUNCHES {
        assert_eq!(outcomes.recv_timeout(Duration::from_secs(30)), Ok(true));
    }
}

/// The calling application is named for the folder its dialogs
/// remember: by the portal's application ID, else, for an unsandboxed
/// program the portal could not name, by the program's file name, found
/// from the connection the request handle names; else not at all.
///
/// parity: INT-035
#[test]
fn the_caller_is_named_by_its_app_id_or_its_program() {
    let fixture = ServiceFixture::new();
    let app = fixture.bus.connect();
    let sender = app
        .unique_name()
        .expect("a name")
        .trim_start_matches(':')
        .replace('.', "_");
    let handle = format!("/org/freedesktop/portal/desktop/request/{sender}/t1");
    let program = ox_core::integration::program_of(std::process::id()).expect("this test's program");
    let mut cases = vec![
        (
            "org.example.App",
            handle.clone(),
            Some("org.example.App".to_owned()),
        ),
        ("", handle, Some(format!("exe:{program}"))),
        (
            "",
            "/org/freedesktop/portal/desktop/request/1_999/t3".to_owned(),
            None,
        ),
    ];
    for (app_id, handle, expected) in cases.drain(..) {
        let pending = fixture.start_call_for(
            &fixture.frontend,
            app_id,
            "OpenFile",
            &handle,
            &options_from_entries(&[]),
        );
        let reply = fixture.context.spawn_local(pending);
        fixture.run_until("the call", || !fixture.received.borrow().is_empty());
        let call = fixture.received.borrow_mut().remove(0);
        assert_eq!(call.caller, expected, "{app_id:?} {handle}");
        call.reply.send(&ChooserAnswer::Cancelled);
        fixture.finish(reply).expect("joined").expect("answered");
    }
}

/// A request the portal closes while the backend is still finding out
/// which program asked is answered "other" and never reaches the window,
/// which would otherwise show a dialog nobody can answer.
///
/// parity: INT-035
#[test]
fn a_request_closed_while_its_caller_is_looked_up_is_not_shown() {
    let (release, released) = futures_channel::oneshot::channel::<()>();
    let released = Rc::new(RefCell::new(Some(released)));
    let asked = Rc::new(std::cell::Cell::new(false));
    let lookup_asked = Rc::clone(&asked);
    let fixture = ServiceFixture::preparing(move |service| {
        service.set_caller_lookup(move |_, _| {
            lookup_asked.set(true);
            let released = released.borrow_mut().take();
            Box::pin(async move {
                if let Some(released) = released {
                    let _ = released.await;
                }
                Some("example-browser".to_owned())
            })
        });
    });
    let handle = "/org/freedesktop/portal/desktop/request/1_1/closing";
    let pending = fixture.start_call_for(
        &fixture.frontend,
        "",
        "SaveFile",
        handle,
        &options_from_entries(&[]),
    );
    let reply = fixture.context.spawn_local(pending);
    fixture.run_until("the caller lookup", || asked.get());

    let closing = fixture.frontend.call_future(
        Some(&fixture.service_name),
        handle,
        "org.freedesktop.impl.portal.Request",
        "Close",
        None,
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        5000,
    );
    fixture.finish(closing).expect("the portal may close its request");
    let _ = release.send(());
    let reply = fixture.finish(reply).expect("joined").expect("answered");
    // Give a dispatch that should not happen the chance to run.
    for _ in 0..20 {
        fixture.context.iteration(false);
    }

    let (response, _) = reply.get::<(u32, glib::VariantDict)>().expect("(ua{sv})");
    assert_eq!(response, RESPONSE_OTHER);
    assert!(
        fixture.received.borrow().is_empty(),
        "no dialog for a closed request"
    );
}

/// Safety rule "only the portal may ask".
///
/// parity: INT-032
#[test]
fn another_program_is_refused() {
    let fixture = ServiceFixture::new();
    let stranger = fixture.bus.connect();
    let pending = fixture.start_call(
        &stranger,
        "SaveFile",
        "/org/example/request/1",
        &options_from_entries(&[]),
    );
    let error = fixture.finish(pending).expect_err("refused");
    assert!(error.to_string().contains("Only the desktop portal"), "{error}");
    assert!(fixture.received.borrow().is_empty());
}

/// Only the portal connection that made the request may close its
/// dialog: another program's `Close` on the handle is refused and the
/// dialog stays open until the portal closes it.
///
/// parity: INT-032
#[test]
fn another_program_cannot_close_the_dialog() {
    let fixture = ServiceFixture::new();
    let handle = "/org/freedesktop/portal/desktop/request/1_1/t5";
    let pending = fixture.start_call(&fixture.frontend, "OpenFile", handle, &options_from_entries(&[]));
    let reply = fixture.context.spawn_local(pending);
    fixture.run_until("the call", || !fixture.received.borrow().is_empty());
    let call = fixture.received.borrow_mut().remove(0);
    let closed = Rc::new(std::cell::Cell::new(false));
    let noticed = Rc::clone(&closed);
    call.reply.connect_closed(move || noticed.set(true));

    let stranger = fixture.bus.connect();
    let close = stranger.call_future(
        Some(&fixture.service_name),
        handle,
        "org.freedesktop.impl.portal.Request",
        "Close",
        None,
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        5000,
    );
    let error = fixture.finish(close).expect_err("refused");
    assert_eq!(
        gio::DBusError::remote_error(&error).as_deref(),
        Some("org.freedesktop.DBus.Error.AccessDenied"),
        "{error}"
    );
    assert!(!closed.get());
    assert!(!call.reply.is_answered());

    let close = fixture.frontend.call_future(
        Some(&fixture.service_name),
        handle,
        "org.freedesktop.impl.portal.Request",
        "Close",
        None,
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        5000,
    );
    fixture.finish(close).expect("Close is answered");
    assert!(closed.get());
    assert!(call.reply.is_answered());
    let reply = fixture.finish(reply).expect("joined").expect("answered");
    assert_eq!(
        reply.get::<(u32, glib::VariantDict)>().expect("(ua{sv})").0,
        RESPONSE_OTHER
    );
}

/// The portal's `Close` ends the call with "other" and lets the window go;
/// a reply dropped unanswered ends it the same way.
///
/// parity: INT-032
#[test]
fn closing_or_dropping_ends_the_call() {
    let fixture = ServiceFixture::new();
    let handle = "/org/freedesktop/portal/desktop/request/1_1/t2";
    let pending = fixture.start_call(&fixture.frontend, "SaveFile", handle, &options_from_entries(&[]));
    let reply = fixture.context.spawn_local(pending);
    fixture.run_until("the call", || !fixture.received.borrow().is_empty());
    let call = fixture.received.borrow_mut().remove(0);
    let closed = Rc::new(std::cell::Cell::new(false));
    let noticed = Rc::clone(&closed);
    call.reply.connect_closed(move || noticed.set(true));
    let close = fixture.frontend.call_future(
        Some(&fixture.service_name),
        handle,
        "org.freedesktop.impl.portal.Request",
        "Close",
        None,
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        5000,
    );
    fixture.finish(close).expect("Close is answered");
    assert!(closed.get());
    assert!(call.reply.is_answered());
    let reply = fixture.finish(reply).expect("joined").expect("answered");
    assert_eq!(
        reply.get::<(u32, glib::VariantDict)>().expect("(ua{sv})").0,
        RESPONSE_OTHER
    );

    let pending = fixture.start_call(
        &fixture.frontend,
        "OpenFile",
        "/org/freedesktop/portal/desktop/request/1_1/t3",
        &options_from_entries(&[]),
    );
    let reply = fixture.context.spawn_local(pending);
    fixture.run_until("the second call", || !fixture.received.borrow().is_empty());
    drop(fixture.received.borrow_mut().remove(0));
    let reply = fixture.finish(reply).expect("joined").expect("answered");
    assert_eq!(
        reply.get::<(u32, glib::VariantDict)>().expect("(ua{sv})").0,
        RESPONSE_OTHER
    );
}

/// A call the app refuses ends at once with a D-Bus error.
///
/// parity: INT-032
#[test]
fn a_refused_call_is_an_error() {
    let fixture = ServiceFixture::new();
    let bad = options_from_entries(&[("current_name", "../x".to_variant())]);
    let pending = fixture.start_call(
        &fixture.frontend,
        "SaveFile",
        "/org/freedesktop/portal/desktop/request/1_1/t4",
        &bad,
    );
    let error = fixture.finish(pending).expect_err("refused");
    assert!(error.to_string().contains("Not a file name"), "{error}");
}

/// The portal loads a backend's properties while it starts, when a GTK
/// application's startup may be blocked waiting for the portal. The
/// backend answers from its own thread, so the request succeeds while the
/// main context is not running at all.
///
/// parity: INT-032
#[test]
fn properties_are_answered_while_the_main_thread_is_blocked() {
    let fixture = ServiceFixture::new();
    // A synchronous call, with the fixture's main context never iterated
    // meanwhile, stands in for the app's blocked startup.
    let reply = fixture.frontend.call_sync(
        Some(&fixture.service_name),
        PORTAL_BACKEND_PATH,
        "org.freedesktop.DBus.Properties",
        "GetAll",
        Some(&(FILE_CHOOSER_INTERFACE,).to_variant()),
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        2000,
        gio::Cancellable::NONE,
    );
    let properties = reply.expect("GetAll is answered without the main context");
    assert_eq!(properties.type_().as_str(), "(a{sv})");
    let introspection = fixture.frontend.call_sync(
        Some(&fixture.service_name),
        PORTAL_BACKEND_PATH,
        "org.freedesktop.DBus.Introspectable",
        "Introspect",
        None,
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        2000,
        gio::Cancellable::NONE,
    );
    assert!(introspection.is_ok(), "introspection is answered too");
}
