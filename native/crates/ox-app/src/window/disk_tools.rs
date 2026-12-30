// SPDX-License-Identifier: AGPL-3.0-only
//! The desktop's disk tools in the menus: Open in Disks and Format… for a
//! removable drive (DEV-012), Mount disk image for an `.iso` or `.img`
//! file (DEV-011) and Analyse disk usage for a folder (PROP-015).
//!
//! Dolphin offers these through KDE Partition Manager, image mounting and
//! Filelight; here GNOME Disks, GNOME's Disk Image Mounter and Disk Usage
//! Analyzer (or Filelight) do the work, and an item is only offered where
//! its tool is installed ([`is_installed`]). Format… is the app's own
//! dialog ([`crate::dialogs::format_drive_dialog`]), which formats through
//! UDisks, so it needs no tool.
//!
//! Dolphin's status bar also offers its disk-usage analyser from the menu
//! of its space indicator; here a secondary click on the status bar
//! offers Analyse disk usage for the folder shown.

use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use ox_core::integration::{
    available_file_systems, drive_facts, format_drive, set_drive_label, DiskTool, DriveFacts,
    ExecutableSearch, FileSystem, FormatError, FormatRequest, Formatted, Sandbox, UDISKS_NAME,
};
use ox_core::location::normalise_item;
use ox_core::network::WriteActivity;
use ox_core::ops::FinalChange;
use ox_core::transfer::Cancellation;

use super::actions::text_action;
use super::menu_popover::{MenuEntry, MenuItem, MenuPopover};
use super::window_action::WindowAction;
use super::BrowserWindow;
use crate::dialogs::{confirm_erase, format_drive_dialog, rename_drive_dialog};
use crate::icons::Icon;
use crate::window::Dialog;

/// Shown when a drive has no block device for Disks.
const NO_BLOCK_DEVICE: &str = crate::i18n::message_id("Disks cannot open this drive.");

/// Shown when a drive has no block device to format.
const NOT_FORMATTABLE: &str = crate::i18n::message_id("This drive cannot be formatted.");

/// Shown when the system cannot make any file system the dialog offers.
const NO_FILE_SYSTEMS: &str =
    crate::i18n::message_id("No program to make a file system is installed on this computer.");

/// Shown when Format… is chosen while files are written, as a write
/// could resume on the drive once it is formatted.
const FINISH_WRITING: &str = crate::i18n::message_id("Finish the current operation before formatting.");

/// Why a format waits for another, perhaps of the same drive.
const FORMATTING_ANOTHER: &str =
    crate::i18n::message_id("Wait until the drive is formatted, then try again.");

/// Start's label while the drive is formatted.
const FORMATTING: &str = crate::i18n::message_id("Formatting…");

/// Shown when a drive has no block device whose label could be changed.
const NOT_RENAMABLE: &str = crate::i18n::message_id("This drive cannot be renamed.");

/// Rename's label while the drive's label is changed.
const RENAMING: &str = crate::i18n::message_id("Renaming…");

/// Shown for a location without a local path.
const NO_LOCAL_PATH: &str = crate::i18n::message_id("This tool needs a location on this computer.");

/// Whether the program for `tool` is installed, on the host inside
/// Flatpak.
pub(crate) fn is_installed(tool: DiskTool) -> bool {
    installed_program(tool).is_some()
}

/// The installed program for `tool`.
fn installed_program(tool: DiskTool) -> Option<PathBuf> {
    tool.find(&ExecutableSearch::for_sandbox(Sandbox::detect()))
}

/// The mount at the canonical root `uri` among `mounts`.
fn mount_at<'a>(mounts: &'a [gio::Mount], uri: &str) -> Option<&'a gio::Mount> {
    mounts
        .iter()
        .find(|mount| normalise_item(&mount.root().uri()).as_deref() == Ok(uri))
}

/// The block device, such as `/dev/sdb1`, of the mount at the canonical
/// root `uri` among `mounts`.
fn block_device_of(mounts: &[gio::Mount], uri: &str) -> Option<String> {
    let device = mount_at(mounts, uri)?.volume()?.identifier("unix-device")?;
    Some(device.to_string())
}

/// Whether `facts`, read from UDisks after Format… was chosen, describe
/// the drive chosen: its mount is still `mounted`, and its file system
/// has the UUID GIO gave it then, `uuid`, if any. A drive plugged in at
/// the same device meanwhile has another mount and, usually, another UUID.
fn is_chosen_drive(mounted: bool, uuid: Option<&str>, facts: &DriveFacts) -> bool {
    mounted && uuid.is_none_or(|uuid| uuid == facts.uuid)
}

/// The bus UDisks is on: the system bus, and in tests the private session
/// bus they run on, where no UDisks answers.
fn udisks_bus() -> gio::BusType {
    if cfg!(test) {
        gio::BusType::Session
    } else {
        gio::BusType::System
    }
}

/// What the Format dialog needs: the bus UDisks answers on, the drive,
/// and the file systems the system can make.
struct FormatTarget {
    connection: gio::DBusConnection,
    facts: DriveFacts,
    available: Vec<FileSystem>,
}

/// Asks UDisks about the block device `device` for the Format dialog.
async fn read_format_target(device: &str) -> Result<FormatTarget, FormatError> {
    let connection = gio::bus_get_future(udisks_bus())
        .await
        .map_err(FormatError::Unavailable)?;
    let facts = drive_facts(&connection, UDISKS_NAME, device).await?;
    let available = available_file_systems(&connection, UDISKS_NAME, facts.size).await;
    Ok(FormatTarget {
        connection,
        facts,
        available,
    })
}

impl BrowserWindow {
    /// Adds the disk-tool actions, each with a location as its target.
    pub(super) fn install_disk_tool_actions(&self) {
        self.add_action_entries([
            text_action(WindowAction::OpenInDisks, |window, uri| {
                window.open_drive_in_disks(uri, DiskTool::OpenInDisks);
            }),
            text_action(WindowAction::FormatDrive, BrowserWindow::open_format_dialog),
            text_action(WindowAction::RenameDrive, BrowserWindow::open_rename_drive_dialog),
            text_action(WindowAction::MountDiskImage, |window, uri| {
                window.run_disk_tool_at(DiskTool::MountImage, uri);
            }),
            text_action(WindowAction::AnalyseDiskUsage, |window, uri| {
                window.run_disk_tool_at(DiskTool::AnalyseUsage, uri);
            }),
        ]);
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_SECONDARY);
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, _, x, y| {
                window.show_status_bar_menu(x, y);
            }
        ));
        self.status_bar().add_controller(click);
    }

    /// The status bar's menu at (`x`, `y`), when it has something to
    /// offer for the folder shown.
    pub(super) fn show_status_bar_menu(&self, x: f64, y: f64) -> Option<MenuPopover> {
        let folder = self.current_uri()?;
        let entries = status_bar_entries(&folder, is_installed(DiskTool::AnalyseUsage));
        if entries.is_empty() {
            return None;
        }
        // The status bar keeps its menu and shows it again each time
        // ([`MenuPopover::kept_by`]).
        let popover = MenuPopover::kept_by(self.status_bar(), "status-bar-menu");
        popover.set_entries(entries);
        #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.popup();
        Some(popover)
    }

    /// Why no drive may be formatted now, or `None` when one may: a
    /// window writes files, as for Disconnect, or another format runs,
    /// perhaps of the same drive from another window.
    pub(in crate::window) fn format_refusal(&self) -> Option<&'static str> {
        if self.writes_in_any_window() == WriteActivity::Writing {
            return Some(ox_core::i18n::gettext_static(FINISH_WRITING));
        }
        self.context()
            .formats_a_drive()
            .then(|| ox_core::i18n::gettext_static(FORMATTING_ANOTHER))
    }

    /// Format…: asks UDisks about the drive mounted at `uri`, then shows
    /// the Format dialog for it. Refused while any window writes files or
    /// formats a drive (see [`Self::format_refusal`]), so no write goes on
    /// onto the formatted drive and two formats never overlap.
    fn open_format_dialog(&self, uri: &str) {
        if let Some(refusal) = self.format_refusal() {
            self.show_message(refusal);
            return;
        }
        let mounts = crate::volume_monitor::mounts();
        let (Some(mount), Some(device)) = (mount_at(&mounts, uri), block_device_of(&mounts, uri)) else {
            self.show_message(ox_core::i18n::gettext_static(NOT_FORMATTABLE));
            return;
        };
        let name = mount.name().to_string();
        // The drive chosen: its mount, and the UUID of its file system, so
        // a drive plugged in at the same device during the lookup is not
        // taken for it. The volume's UUID, not its "uuid" identifier: for
        // an unlocked encrypted drive the identifier is the container's,
        // while the device UDisks is asked about is the unlocked one.
        let (mount, uuid) = (mount.clone(), mount.volume().and_then(|volume| volume.uuid()));
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            let target = read_format_target(&device).await;
            let Some(window) = window.upgrade() else {
                return;
            };
            let mounted = crate::volume_monitor::mounts().contains(&mount);
            let target = target.and_then(|target| {
                if is_chosen_drive(mounted, uuid.as_deref(), &target.facts) {
                    Ok(target)
                } else {
                    Err(FormatError::NotFound)
                }
            });
            match target {
                Ok(target) => window.show_format_dialog(&name, target),
                Err(error) => window.show_message(&error.to_string()),
            }
        });
    }

    /// Shows the Format dialog for the drive `name` that `target`
    /// describes.
    fn show_format_dialog(&self, name: &str, target: FormatTarget) {
        if target.available.is_empty() {
            self.show_message(ox_core::i18n::gettext_static(NO_FILE_SYSTEMS));
            return;
        }
        let FormatTarget {
            connection,
            facts,
            available,
        } = target;
        let name = name.to_owned();
        let dialog = format_drive_dialog(
            self,
            &name,
            &facts,
            &available,
            glib::clone!(
                #[weak(rename_to = window)]
                self,
                #[strong]
                facts,
                #[strong]
                name,
                move |dialog, request| window.start_format(dialog, &connection, &facts, &name, request)
            ),
        );
        dialog.open();
    }

    /// Start: once the user confirms, formats the drive `facts` describes
    /// as `request` asks, with "Formatting…" in `dialog` meanwhile, and
    /// reports the result there.
    ///
    /// UDisks cannot be stopped once it formats, so the buttons are
    /// disabled until it is done. Closing the dialog meanwhile leaves the
    /// format running, and the window reports how it ended, or another
    /// window once that one is closed.
    fn start_format(
        &self,
        dialog: &Dialog,
        connection: &gio::DBusConnection,
        facts: &DriveFacts,
        name: &str,
        request: FormatRequest,
    ) {
        let (window, form) = (self.downgrade(), dialog.downgrade());
        let (connection, facts) = (connection.clone(), facts.clone());
        let name = name.to_owned();
        glib::spawn_future_local(async move {
            let Some(dialog) = form.upgrade() else {
                return;
            };
            if !confirm_erase(&dialog).await {
                return;
            }
            let Some(holder) = window.upgrade() else {
                return;
            };
            // A write or another format may have started while the dialog
            // was open.
            if let Some(refusal) = holder.format_refusal() {
                dialog.show_error(refusal);
                return;
            }
            // From here until the drive is mounted again no window starts
            // writing or formatting, so no transfer goes on onto the
            // formatted drive. Nothing awaits between the check and the
            // hold, so two confirmed formats cannot both pass. The
            // application stays running too, even if its last window is a
            // picker that closes.
            let hold = holder.context().hold_writes_for_formatting();
            let context = holder.context().clone();
            let app = holder.application();
            let running = app.as_ref().map(gio::prelude::ApplicationExtManual::hold);
            drop(holder);
            // The dialog reads "Formatting…", but the format runs here
            // rather than as the dialog's work, so closing the dialog does
            // not stop it or lose its result.
            dialog.run(ox_core::i18n::gettext_static(FORMATTING), async {});
            dialog.set_busy(Some(&Cancellation::new()));
            drop(dialog);
            let formatted = format_drive(&connection, UDISKS_NAME, &facts, &request).await;
            drop(hold);
            if formatted.is_ok() {
                context.record_final(FinalChange::Formatted);
            }
            // Nothing awaits from here on, so the dialog cannot close
            // between being found open and showing the result.
            let open = form.upgrade().filter(WidgetExt::is_visible);
            match (open, window.upgrade(), formatted) {
                (Some(dialog), Some(window), Ok(formatted)) => {
                    dialog.set_busy(None);
                    dialog.finish();
                    window.show_message(&formatted_message(&name, &formatted));
                }
                (Some(dialog), _, Err(error)) => {
                    dialog.set_busy(None);
                    dialog.show_error(&error.to_string());
                }
                // The dialog or its window was closed: the window reports
                // the result, or another one if that window was closed.
                (open, _, formatted) => {
                    if let Some(dialog) = open {
                        dialog.finish();
                    }
                    let message = match formatted {
                        Ok(formatted) => formatted_message(&name, &formatted),
                        Err(error) => error.to_string(),
                    };
                    report_format_result(&window, app.as_ref(), &message);
                }
            }
            drop(running);
        });
    }

    /// Rename for the drive mounted at `uri`: asks UDisks about it, then
    /// shows the Rename dialog, which changes its volume label. Refused
    /// while a drive is formatted, which may be this one.
    fn open_rename_drive_dialog(&self, uri: &str) {
        let window = self.downgrade();
        let root = uri.to_owned();
        glib::spawn_future_local(async move {
            let Some(target) = window.upgrade() else {
                return;
            };
            let found = target.rename_target(&root).await;
            match found {
                Ok((name, connection, facts)) => {
                    target.show_rename_drive_dialog(&name, &root, connection, facts);
                }
                Err(message) => target.show_message(&message),
            }
        });
    }

    /// What renaming the drive mounted at `uri` needs: its name, the bus
    /// UDisks answers on and what UDisks says of the drive, read again now;
    /// or the message that says why it cannot be renamed, as while a drive
    /// is formatted, which may be this one.
    async fn rename_target(&self, uri: &str) -> Result<(String, gio::DBusConnection, DriveFacts), String> {
        if self.context().formats_a_drive() {
            return Err(ox_core::i18n::gettext(FORMATTING_ANOTHER));
        }
        let mounts = crate::volume_monitor::mounts();
        let (Some(mount), Some(device)) = (mount_at(&mounts, uri), block_device_of(&mounts, uri)) else {
            return Err(ox_core::i18n::gettext(NOT_RENAMABLE));
        };
        let name = mount.name().to_string();
        let (mount, uuid) = (mount.clone(), mount.volume().and_then(|volume| volume.uuid()));
        let target = async {
            let connection = gio::bus_get_future(udisks_bus())
                .await
                .map_err(FormatError::Unavailable)?;
            let facts = drive_facts(&connection, UDISKS_NAME, &device).await?;
            Ok::<_, FormatError>((connection, facts))
        }
        .await;
        let mounted = crate::volume_monitor::mounts().contains(&mount);
        match target {
            Ok((connection, facts)) if is_chosen_drive(mounted, uuid.as_deref(), &facts) => {
                Ok((name, connection, facts))
            }
            Ok(_) => Err(rename_error_text(&FormatError::NotFound)),
            Err(error) => Err(rename_error_text(&error)),
        }
    }

    /// Gives the drive mounted at `uri` the volume label `label`, as
    /// Rename does, for the label box on the drive's General tab
    /// (Properties). The error is the message to show; an empty one means
    /// the password prompt was dismissed, which says nothing.
    pub(crate) async fn rename_drive_at(&self, uri: &str, label: &str) -> Result<(), String> {
        let (_, connection, facts) = self.rename_target(uri).await?;
        match relabel(&self.downgrade(), &connection, &facts, uri, label).await {
            Ok(()) => Ok(()),
            Err(FormatError::Cancelled) => Err(String::new()),
            Err(error) => Err(rename_error_text(&error)),
        }
    }

    /// Shows the Rename dialog for the drive `name` mounted at `root`
    /// that `facts` describes; Rename sets the label through UDisks on
    /// `connection` and closes the dialog, or says in it why the label was
    /// not changed. A drive mounted again to be renamed, at a folder named
    /// after its new label, takes the tabs that showed it there.
    fn show_rename_drive_dialog(
        &self,
        name: &str,
        root: &str,
        connection: gio::DBusConnection,
        facts: DriveFacts,
    ) {
        let shown = facts.clone();
        let (window, root) = (self.downgrade(), root.to_owned());
        let dialog = rename_drive_dialog(self, name, &shown, move |dialog, label| {
            let (connection, facts) = (connection.clone(), facts.clone());
            let (form, window, root) = (dialog.downgrade(), window.clone(), root.clone());
            dialog.run(ox_core::i18n::gettext_static(RENAMING), async move {
                let renamed = relabel(&window, &connection, &facts, &root, &label).await;
                let Some(dialog) = form.upgrade() else {
                    return;
                };
                match renamed {
                    Ok(()) => dialog.finish(),
                    // A dismissed password prompt says nothing; Rename can
                    // be pressed again.
                    Err(FormatError::Cancelled) => dialog.show_error(""),
                    Err(error) => dialog.show_error(&rename_error_text(&error)),
                }
            });
        });
        dialog.open();
    }

    /// Opens Disks for the drive mounted at `uri`.
    fn open_drive_in_disks(&self, uri: &str, tool: DiskTool) {
        match block_device_of(&crate::volume_monitor::mounts(), uri) {
            Some(device) => self.run_disk_tool(tool, PathBuf::from(device)),
            None => self.show_message(ox_core::i18n::gettext_static(NO_BLOCK_DEVICE)),
        }
    }

    /// Runs `tool` on the local path of the file or folder at `uri`.
    fn run_disk_tool_at(&self, tool: DiskTool, uri: &str) {
        match gio::File::for_uri(uri).path() {
            Some(path) => self.run_disk_tool(tool, path),
            None => self.show_message(ox_core::i18n::gettext_static(NO_LOCAL_PATH)),
        }
    }

    /// Starts `tool` on `target` off the main thread and reports a
    /// failure.
    fn run_disk_tool(&self, tool: DiskTool, target: PathBuf) {
        // Test safety: tests record the tool instead of starting it.
        #[cfg(test)]
        if self.context().record_tool_launch(tool, &target) {
            return;
        }
        let window = self.downgrade();
        glib::spawn_future_local(async move {
            let started = gio::spawn_blocking(move || start(tool, &target)).await;
            let failure = match started {
                Ok(Ok(())) => return,
                Ok(Err(message)) => message,
                Err(panic) => std::panic::resume_unwind(panic),
            };
            if let Some(window) = window.upgrade() {
                window.show_message(&failure);
            }
        });
    }
}

/// Shows a format's result `message` in `window`, or, once that window is
/// closed, in another window of `app`: the focused browsing window, else
/// the most recent one, else a file dialog. A format's result, perhaps a
/// drive that was not mounted again, is never lost.
pub(in crate::window) fn report_format_result(
    window: &glib::WeakRef<BrowserWindow>,
    app: Option<&gtk::Application>,
    message: &str,
) {
    let open = window.upgrade().filter(WidgetExt::is_visible);
    let another = || {
        let windows: Vec<BrowserWindow> = app?
            .windows()
            .into_iter()
            .filter_map(|window| window.downcast::<BrowserWindow>().ok())
            .filter(WidgetExt::is_visible)
            .collect();
        let browsing = || windows.iter().find(|window| !window.is_picking());
        let focused = windows
            .iter()
            .find(|window| window.is_active() && !window.is_picking());
        focused.or_else(browsing).or_else(|| windows.first()).cloned()
    };
    if let Some(window) = open.or_else(another) {
        window.show_message(message);
    }
}

/// Why a drive's label was not changed, in words about renaming where
/// the format error's own are about formatting.
/// Gives the drive mounted at `root`, which `facts` describe, the volume
/// label `label` through UDisks on `connection`: Rename's and the General
/// tab's one way to rename a drive. A drive mounted again to be renamed, at
/// a folder named after its new label, takes the tabs of `window` that
/// showed it there; one that could not be mounted again says so.
async fn relabel(
    window: &glib::WeakRef<BrowserWindow>,
    connection: &gio::DBusConnection,
    facts: &DriveFacts,
    root: &str,
    label: &str,
) -> Result<(), FormatError> {
    let on_purpose = super::mounting::unmount_on_purpose(root);
    let renamed = set_drive_label(connection, UDISKS_NAME, facts, label).await;
    if let (Ok(relabelled), Some(window)) = (&renamed, window.upgrade()) {
        match &relabelled.remounted {
            Some(Ok(path)) => {
                let new_root = ox_core::location::file_uri(std::path::Path::new(path));
                window.move_tabs_to_new_root(root, &new_root);
            }
            Some(Err(reason)) => window.show_message(&ox_core::i18n::format_message(
                "The drive was renamed, but it could not be mounted again: {reason}",
                &[("reason", reason.as_str())],
            )),
            None => {}
        }
    }
    drop(on_purpose);
    renamed.map(drop)
}

fn rename_error_text(error: &FormatError) -> String {
    match error {
        FormatError::Unavailable(_) => {
            ox_core::i18n::gettext("Renaming a drive needs the UDisks service, which is not available.")
        }
        FormatError::NotAuthorized => ox_core::i18n::gettext("You are not allowed to rename this drive."),
        FormatError::Cancelled => ox_core::i18n::gettext("The drive was not renamed."),
        FormatError::Failed(reason) => ox_core::i18n::format_message(
            "Could not rename the drive: {error}",
            &[("error", reason.as_str())],
        ),
        FormatError::NotFound
        | FormatError::ReadOnly
        | FormatError::Busy
        | FormatError::NotMountedAgain { .. } => error.to_string(),
    }
}

/// The status bar's menu for the folder at `folder`: Analyse disk usage
/// when an analyser is installed and the folder is on this computer.
fn status_bar_entries(folder: &str, has_analyser: bool) -> Vec<MenuEntry> {
    let is_local = folder.starts_with("file:") && gio::File::for_uri(folder).path().is_some();
    if !(has_analyser && is_local) {
        return Vec::new();
    }
    let analyse = MenuItem::with_text_target(
        &ox_core::i18n::gettext("Analyse disk usage"),
        Icon::HardDrive,
        WindowAction::AnalyseDiskUsage,
        folder,
    );
    vec![analyse.into()]
}

/// Finds and starts `tool` on `target`; the message to show when it
/// cannot.
fn start(tool: DiskTool, target: &Path) -> Result<(), String> {
    let sandbox = Sandbox::detect();
    let program =
        installed_program(tool).ok_or_else(|| ox_core::i18n::gettext("The tool is not installed."))?;
    tool.launch(&program, target, sandbox).map_err(|error| {
        ox_core::i18n::format_message(
            "Could not start {display}: {error}",
            &[
                (
                    "display",
                    &program.file_name().map_or_else(
                        || program.display().to_string(),
                        |name| name.to_string_lossy().into_owned(),
                    ),
                ),
                ("error", &ox_core::system_error::describe_io(&error)),
            ],
        )
    })
}

/// What the window says once the drive `name` is `formatted`: that it is
/// formatted, and why it is not mounted again when it is not.
fn formatted_message(name: &str, formatted: &Formatted) -> String {
    match formatted {
        Formatted::Mounted => ox_core::i18n::format_message("{drive} is formatted.", &[("drive", name)]),
        Formatted::NotMounted(error) => {
            glib::g_debug!(ox_core::LOG_DOMAIN, "{name} was not mounted again: {error}");
            ox_core::i18n::format_message(
                "{drive} is formatted, but could not be mounted again.",
                &[("drive", name)],
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The status bar offers the analyser for a folder on this computer,
    /// and only where one is installed.
    ///
    /// parity: PROP-015
    #[test]
    fn the_status_bar_offers_the_analyser_for_a_local_folder() {
        let entries = status_bar_entries("file:///srv/media", true);
        let [MenuEntry::Item(item)] = entries.as_slice() else {
            panic!("one item: {entries:?}");
        };
        assert_eq!(item.label, "Analyse disk usage");
        assert_eq!(item.action, WindowAction::AnalyseDiskUsage.into());
        assert_eq!(item.target, Some("file:///srv/media".to_variant()));
        assert!(status_bar_entries("file:///srv/media", false).is_empty());
        assert!(status_bar_entries("smb://nas/share", true).is_empty());
        assert!(status_bar_entries("ox:this-pc", true).is_empty());
    }

    /// A drive formatted but not mounted again says why it is not mounted,
    /// not only that it is formatted.
    ///
    /// parity: DEV-012
    #[test]
    fn a_drive_not_mounted_again_says_why() {
        assert_eq!(
            formatted_message("USB Drive", &Formatted::Mounted),
            "USB Drive is formatted."
        );
        assert_eq!(
            formatted_message("USB Drive", &Formatted::NotMounted("Not permitted".to_owned())),
            "USB Drive is formatted, but could not be mounted again."
        );
    }

    /// Format… formats only the drive it was chosen for: not one plugged
    /// in at the same device while the dialog looked it up.
    ///
    /// parity: DEV-012
    #[test]
    fn format_keeps_to_the_drive_chosen() {
        let facts = DriveFacts {
            object: "/org/freedesktop/UDisks2/block_devices/sdb1".to_owned(),
            drive: "/org/freedesktop/UDisks2/drives/USB_Stick_1234".to_owned(),
            uuid: "ABCD-1234".to_owned(),
            size: 16_000_000_000,
            label: "STICK".to_owned(),
            file_system: Some(FileSystem::Fat32),
            read_only: false,
            has_file_system: true,
        };
        assert!(is_chosen_drive(true, Some("ABCD-1234"), &facts));
        assert!(
            is_chosen_drive(true, None, &facts),
            "a volume GIO knows no UUID for"
        );
        assert!(
            !is_chosen_drive(false, Some("ABCD-1234"), &facts),
            "its mount is gone"
        );
        assert!(
            !is_chosen_drive(true, Some("EF01-5678"), &facts),
            "another drive at the device"
        );
    }
}
