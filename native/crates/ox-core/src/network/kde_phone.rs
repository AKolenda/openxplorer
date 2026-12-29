// SPDX-License-Identifier: AGPL-3.0-only
//! Phones on KDE Plasma: opening the addresses KDE gives them, and getting
//! a phone that KDE's own MTP service keeps to itself.
//!
//! Only one program at a time can speak MTP to a phone. On Plasma that is
//! `kmtpd`, a module of `kiod6`: it opens a phone as soon as Dolphin or the
//! Disks & Devices widget looks at it, and keeps it until the phone is
//! unplugged. `GVfs`, which reads phones for this app, then only gets
//! "Unable to open MTP device". `kmtpd` has no call to give a phone back,
//! so [`release_phone`] asks its process to quit, as it does at logout;
//! D-Bus starts it again the next time a KDE program needs it. The rules:
//!
//! - **Only after `GVfs` failed**, and only when `kmtpd` lists that very
//!   phone.
//! - **Never during a copy.** `kmtpd` reports a copy's progress all the
//!   time and answers nothing between two reports, so a phone it copies
//!   to or from is left alone ([`Release::Copying`]).
//!
//! KDE also names phones its own way ([`KdePhoneAddress`]): by the device
//! in Solid, KDE's hardware list, or by the name the phone gives itself.
//! Both lead to the `GVfs` volume on the same USB device.

use std::cell::Cell;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;

use crate::location::{normalise_item, quote_path, unquote_without_controls, LocationError};

/// `kmtpd`'s name on the session bus, and its object.
const SERVICE: &str = "org.kde.kmtpd5";
const DAEMON_PATH: &str = "/modules/kmtpd";
const DAEMON_INTERFACE: &str = "org.kde.kmtp.Daemon";
const DEVICE_INTERFACE: &str = "org.kde.kmtp.Device";
/// The interface of a phone's storage, which reports a copy's progress.
const STORAGE_INTERFACE: &str = "org.kde.kmtp.Storage";
/// The object every KDE service has for its process, and its interface.
const PROCESS_PATH: &str = "/MainApplication";
const PROCESS_INTERFACE: &str = "org.qtproject.Qt.QCoreApplication";

/// How long `kmtpd` may take to answer, in milliseconds. It answers at
/// once unless it is copying.
const CALL_TIMEOUT_MS: i32 = 3_000;
/// How long to listen for the progress of a copy.
const COPY_WATCH: Duration = Duration::from_millis(400);
/// How long `kmtpd`'s process may take to quit, and how often to look.
const QUIT_PATIENCE: Duration = Duration::from_secs(5);
const QUIT_POLL: Duration = Duration::from_millis(50);

/// What a Solid device ID starts with; the rest is its folder in `/sys`.
const SOLID_UDEV: &str = "/org/kde/solid/udev";
/// What a phone's address by its Solid device ID starts with, decoded.
const UDI_PREFIX: &str = "udi=";

/// A phone's address as KDE writes it, which `GVfs` cannot open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KdePhoneAddress {
    /// `mtp:udi=/org/kde/solid/udev/sys/devices/…/1-3/`, from the Disks &
    /// Devices widget: the device's ID in Solid.
    Device(String),
    /// `mtp:/Pixel 8/Internal shared storage/DCIM`, as Dolphin shows it.
    Folder {
        /// The name the phone gives itself.
        phone: String,
        /// The folder on it, without slashes around it; empty for the phone.
        path: String,
    },
}

impl KdePhoneAddress {
    /// Reads `uri`, as KDE writes it (`mtp:udi=…`) or as GIO spells the
    /// same address (`mtp:///udi=…`). `None` for any other address: those of
    /// `GVfs` name the device between `//` and the next slash.
    pub fn parse(uri: &str) -> Option<Self> {
        let (scheme, rest) = uri.split_once(':')?;
        if !scheme.eq_ignore_ascii_case("mtp") || rest.contains(['?', '#']) {
            return None;
        }
        let path = match rest.strip_prefix("//") {
            Some(path) if path.starts_with('/') => path,
            Some(_) => return None,
            None => rest,
        };
        let path = unquote_without_controls(path).ok()?;
        let path = path.trim_matches('/');
        if let Some(device) = path.strip_prefix(UDI_PREFIX) {
            return Some(Self::Device(device.to_owned()));
        }
        let (phone, path) = path.split_once('/').unwrap_or((path, ""));
        let is_plain = !phone.is_empty() && !path.split('/').any(|name| matches!(name, "." | ".."));
        is_plain.then(|| Self::Folder {
            phone: phone.to_owned(),
            path: path.trim_matches('/').to_owned(),
        })
    }

    /// The address as GIO spells it; [`Self::parse`] reads it again.
    pub fn uri(&self) -> String {
        let path = match self {
            Self::Device(device) => format!("{UDI_PREFIX}{device}"),
            Self::Folder { phone, path } if path.is_empty() => phone.clone(),
            Self::Folder { phone, path } => format!("{phone}/{path}"),
        };
        format!("mtp:///{}", quote_path(&path))
    }

    /// The `GVfs` volume among `volumes` (the volume monitor's) of this
    /// phone; `None` when it is unplugged, or `GVfs` has no MTP support.
    pub async fn volume(&self, volumes: &[gio::Volume]) -> Option<gio::Volume> {
        let device = match self {
            Self::Device(device) => device.clone(),
            Self::Folder { phone, .. } => {
                let connection = gio::bus_get_future(gio::BusType::Session).await.ok()?;
                let devices = kde_phones(&connection, SERVICE).await.ok()?;
                devices.into_iter().find(|device| device.name == *phone)?.udi
            }
        };
        let node = usb_node(&device)?;
        volumes
            .iter()
            .find(|volume| phone_node(volume).as_ref() == Some(&node))
            .cloned()
    }

    /// Where this address leads on the phone mounted at `root`.
    pub fn location_on(&self, root: &str) -> String {
        let root = root.trim_end_matches('/');
        match self {
            Self::Folder { path, .. } if !path.is_empty() => format!("{root}/{}", quote_path(path)),
            Self::Device(_) | Self::Folder { .. } => format!("{root}/"),
        }
    }
}

/// What came of asking KDE for a phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Release {
    /// KDE does not have the phone, or did not let go of it.
    NotReleased,
    /// KDE let go of the phone: it can be mounted now.
    Released,
    /// KDE copies files to or from the phone, which goes on.
    Copying,
}

/// Whether `volume` is a phone that `GVfs` reads over MTP.
pub(super) fn is_phone(volume: &gio::Volume) -> bool {
    volume
        .activation_root()
        .is_some_and(|root| root.has_uri_scheme("mtp"))
}

/// Makes KDE let go of the phone `volume` when it has it open, as the
/// module's documentation says.
pub(super) async fn release_phone(volume: &gio::Volume) -> Release {
    let Some(node) = phone_node(volume) else {
        return Release::NotReleased;
    };
    let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
        return Release::NotReleased;
    };
    release_node(&connection, |udi| usb_node(udi).as_ref() == Some(&node)).await
}

/// [`release_phone`] for the phone whose Solid ID `is_wanted` accepts.
async fn release_node(connection: &gio::DBusConnection, is_wanted: impl Fn(&str) -> bool) -> Release {
    // Never starts the service: one that does not run has no phone.
    let Some(process) = name_owner(connection).await else {
        return Release::NotReleased;
    };
    let is_copying = Rc::new(Cell::new(false));
    let copying = Rc::clone(&is_copying);
    let _progress = connection.subscribe_to_signal(
        Some(&process),
        Some(STORAGE_INTERFACE),
        None,
        None,
        None,
        gio::DBusSignalFlags::NONE,
        move |_| copying.set(true),
    );
    match kde_phones(connection, &process).await {
        Ok(phones) if phones.iter().any(|phone| is_wanted(&phone.udi)) => {}
        // Too busy to answer: it copies a file.
        Err(error) if error.matches(gio::IOErrorEnum::TimedOut) => return Release::Copying,
        Ok(_) | Err(_) => return Release::NotReleased,
    }
    glib::timeout_future(COPY_WATCH).await;
    if is_copying.get() {
        return Release::Copying;
    }
    let quit = connection
        .call_future(
            Some(&process),
            PROCESS_PATH,
            PROCESS_INTERFACE,
            "quit",
            None,
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            CALL_TIMEOUT_MS,
        )
        .await;
    if let Err(error) = quit {
        glib::g_debug!(crate::LOG_DOMAIN, "KDE keeps the phone: {error}");
        return Release::NotReleased;
    }
    // The phone is free once the process is gone. A new one may take its
    // name at once, so its own bus name is watched.
    let mut waited = Duration::ZERO;
    while is_on_bus(connection, &process).await {
        if waited >= QUIT_PATIENCE {
            return Release::NotReleased;
        }
        glib::timeout_future(QUIT_POLL).await;
        waited += QUIT_POLL;
    }
    Release::Released
}

/// A phone `kmtpd` has open.
struct KdePhone {
    /// Its device ID in Solid.
    udi: String,
    /// The name it gives itself.
    name: String,
}

/// The phones `kmtpd` has open, asked of `process`, its name on the bus.
async fn kde_phones(connection: &gio::DBusConnection, process: &str) -> Result<Vec<KdePhone>, glib::Error> {
    let call =
        |path: String, interface: &'static str, method: &'static str, parameters: Option<glib::Variant>| {
            connection.call_future(
                Some(process),
                &path,
                interface,
                method,
                parameters.as_ref(),
                None,
                gio::DBusCallFlags::NONE,
                CALL_TIMEOUT_MS,
            )
        };
    let listed = call(DAEMON_PATH.to_owned(), DAEMON_INTERFACE, "listDevices", None).await?;
    let paths: Vec<String> = listed
        .child_value(0)
        .iter()
        .filter_map(|path| path.str().map(str::to_owned))
        .collect();
    let mut phones = Vec::new();
    for path in paths {
        let reply = call(
            path,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some((DEVICE_INTERFACE,).to_variant()),
        )
        .await?;
        let properties = glib::VariantDict::new(Some(&reply.child_value(0)));
        if let Ok(Some(udi)) = properties.lookup::<String>("udi") {
            let name = properties.lookup::<String>("friendlyName");
            let name = name.ok().flatten().unwrap_or_default();
            phones.push(KdePhone { udi, name });
        }
    }
    Ok(phones)
}

/// Asks the bus itself about `name`.
async fn ask_bus(connection: &gio::DBusConnection, method: &str, name: &str) -> Option<glib::Variant> {
    let reply = connection
        .call_future(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            method,
            Some(&(name,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
        )
        .await;
    reply.ok()
}

/// The process that runs `kmtpd`, by its own name on the bus.
async fn name_owner(connection: &gio::DBusConnection) -> Option<String> {
    let reply = ask_bus(connection, "GetNameOwner", SERVICE).await?;
    reply.get::<(String,)>().map(|(owner,)| owner)
}

/// Whether the process with the bus name `process` still runs.
async fn is_on_bus(connection: &gio::DBusConnection, process: &str) -> bool {
    let reply = ask_bus(connection, "NameHasOwner", process).await;
    reply.and_then(|reply| reply.get::<(bool,)>()) == Some((true,))
}

/// The USB device node of the phone `volume`, such as
/// `/dev/bus/usb/001/004`.
fn phone_node(volume: &gio::Volume) -> Option<PathBuf> {
    volume.identifier("unix-device").map(PathBuf::from)
}

/// The USB device node of the device with the Solid ID `udi`.
fn usb_node(udi: &str) -> Option<PathBuf> {
    let folder = sys_folder(udi)?;
    let number = |name: &str| -> Option<u16> {
        let text = std::fs::read_to_string(folder.join(name)).ok()?;
        text.trim().parse().ok()
    };
    let (bus, device) = (number("busnum")?, number("devnum")?);
    Some(PathBuf::from(format!("/dev/bus/usb/{bus:03}/{device:03}")))
}

/// The folder in `/sys/devices` that the Solid ID `udi` names. An ID comes
/// from another program, so one that leads elsewhere is refused.
fn sys_folder(udi: &str) -> Option<&Path> {
    let folder = Path::new(udi.strip_prefix(SOLID_UDEV)?.trim_end_matches('/'));
    let climbs = folder.components().any(|part| part == Component::ParentDir);
    (folder.starts_with("/sys/devices") && !climbs).then_some(folder)
}

/// [`normalise_item`] for a location another program opens here, which may be a phone's address in KDE's
/// form ([`KdePhoneAddress`]).
///
/// # Errors
///
/// As [`normalise_item`].
pub fn normalise_opened(uri: &str) -> Result<String, LocationError> {
    match KdePhoneAddress::parse(uri) {
        Some(phone) => Ok(phone.uri()),
        None => normalise_item(uri),
    }
}
