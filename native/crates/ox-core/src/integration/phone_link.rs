// SPDX-License-Identifier: AGPL-3.0-only
//! Send to ▸ a phone (CMD-038): files sent to a phone paired with KDE
//! Connect or GSConnect, as Windows 11 sends them to a phone linked with
//! Phone Link.
//!
//! Both speak the KDE Connect protocol and run as a session service:
//! KDE Connect's `kdeconnectd` as `org.kde.kdeconnect`, GSConnect, its
//! GNOME Shell extension, as `org.gnome.Shell.Extensions.GSConnect`.
//! The rules:
//!
//! - **Only what is there.** A phone is offered while it is paired,
//!   connected and takes files (KDE Connect's share plugin is loaded,
//!   GSConnect's `shareFile` action is enabled). A service is never
//!   started by asking it: every call is `NO_AUTO_START`, so a computer
//!   that has KDE Connect installed but not running offers nothing.
//! - **The service sends.** It copies the files to the phone and shows the
//!   transfer in its own notification; the files are passed as `file:`
//!   addresses, never through a shell.
//! - **Data, never commands.** A device's object path comes from the
//!   service and is checked before it is called, and the menu's target
//!   ([`Phone::target`]) is checked again when it comes back
//!   ([`Phone::from_target`]).

use std::collections::HashMap;
use std::path::Path;

use gio::prelude::*;

use super::sandbox::Sandbox;

/// How long a call to a service may take, in milliseconds; a service that
/// hangs then offers no phone.
const CALL_TIMEOUT_MS: i32 = 5_000;

/// The folders a Flatpak sandbox keeps as its own although the host's
/// files are shared with it: a file there is not the host's file of that
/// path, which the service, running on the host, would read instead.
const SANDBOX_OWN_FOLDERS: [&str; 7] = ["/app", "/usr", "/etc", "/lib", "/lib64", "/bin", "/sbin"];

/// KDE Connect's daemon object and interface.
const KDE_DAEMON_PATH: &str = "/modules/kdeconnect";
const KDE_DAEMON_INTERFACE: &str = "org.kde.kdeconnect.daemon";
/// Where KDE Connect lists each device, followed by its id.
const KDE_DEVICES_PATH: &str = "/modules/kdeconnect/devices/";
/// A KDE Connect device's interface, and its plugin that receives files.
const KDE_DEVICE_INTERFACE: &str = "org.kde.kdeconnect.device";
const KDE_SHARE_PLUGIN: &str = "kdeconnect_share";
/// The share plugin's interface, under the device's path + `/share`.
const KDE_SHARE_INTERFACE: &str = "org.kde.kdeconnect.device.share";

/// GSConnect's object manager, and where it lists each device.
const GS_PATH: &str = "/org/gnome/Shell/Extensions/GSConnect";
const GS_DEVICES_PATH: &str = "/org/gnome/Shell/Extensions/GSConnect/Device/";
/// A GSConnect device's interface.
const GS_DEVICE_INTERFACE: &str = "org.gnome.Shell.Extensions.GSConnect.Device";
/// The action of a GSConnect device that sends a file.
const GS_SHARE_ACTION: &str = "shareFile";

const OBJECT_MANAGER_INTERFACE: &str = "org.freedesktop.DBus.ObjectManager";
const ACTIONS_INTERFACE: &str = "org.gtk.Actions";

/// A session service that sends files to paired phones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PhoneService {
    /// KDE Connect's daemon, `kdeconnectd`.
    KdeConnect,
    /// GSConnect, KDE Connect for GNOME Shell.
    GsConnect,
}

impl PhoneService {
    /// Every service, in the order their phones are listed.
    pub const ALL: [PhoneService; 2] = [Self::KdeConnect, Self::GsConnect];

    /// The service's name on the session bus.
    pub const fn bus_name(self) -> &'static str {
        match self {
            Self::KdeConnect => "org.kde.kdeconnect",
            Self::GsConnect => "org.gnome.Shell.Extensions.GSConnect",
        }
    }

    /// The service's key in a menu's target.
    const fn key(self) -> &'static str {
        match self {
            Self::KdeConnect => "kdeconnect",
            Self::GsConnect => "gsconnect",
        }
    }

    /// Where the service lists its devices.
    const fn devices_path(self) -> &'static str {
        match self {
            Self::KdeConnect => KDE_DEVICES_PATH,
            Self::GsConnect => GS_DEVICES_PATH,
        }
    }

    /// Whether `path` is the object path of one of the service's devices.
    fn is_device_path(self, path: &str) -> bool {
        path.strip_prefix(self.devices_path())
            .is_some_and(|id| !id.is_empty() && !id.contains('/'))
            && glib::Variant::is_object_path(path)
    }
}

/// A paired, connected phone that takes files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phone {
    /// The service it is paired with.
    pub service: PhoneService,
    /// The object path of its device.
    pub path: String,
    /// The name it has in the service, such as `Pixel 8`.
    pub name: String,
}

impl Phone {
    /// The phone of `service` at `path` named `name`; `None` unless `path`
    /// is one of the service's device paths.
    fn new(service: PhoneService, path: String, name: String) -> Option<Self> {
        service
            .is_device_path(&path)
            .then_some(Self { service, path, name })
    }

    /// The text a menu item stores to send to this phone.
    pub fn target(&self) -> String {
        format!("{}:{}", self.service.key(), self.path)
    }

    /// The service and device path of a menu item's `target`; `None`
    /// unless it names a device of one of the services.
    pub fn from_target(target: &str) -> Option<(PhoneService, String)> {
        let (key, path) = target.split_once(':')?;
        let service = PhoneService::ALL
            .into_iter()
            .find(|service| service.key() == key)?;
        service.is_device_path(path).then(|| (service, path.to_owned()))
    }
}

/// Whether the service, which runs on the host, finds the file at `path`
/// as the app sees it: always outside a sandbox, and inside Flatpak
/// everywhere but the folders the sandbox keeps as its own.
pub fn host_sees_path(sandbox: Sandbox, path: &Path) -> bool {
    !sandbox.is_flatpak() || !SANDBOX_OWN_FOLDERS.iter().any(|folder| path.starts_with(folder))
}

/// Why the files were not sent. `Display` is the message the window shows.
#[derive(Debug, thiserror::Error)]
pub enum PhoneError {
    /// The service did not take the files; the D-Bus error is the source,
    /// kept out of the message.
    #[error(
        "{}",
        crate::i18n::gettext(
            "The files could not be sent to the phone. Check that it is connected, then send them again."
        )
    )]
    Unavailable(#[source] glib::Error),
    /// The phone stopped taking files (it went away) after the menu
    /// listed it; GSConnect would have dropped the files silently.
    #[error(
        "{}",
        crate::i18n::gettext(
            "The files could not be sent to the phone. Check that it is connected, then send them again."
        )
    )]
    Disconnected,
}

/// The phones `service` offers on `connection`, sorted by name; none when
/// it is not running or does not answer.
pub async fn reachable_phones(connection: &gio::DBusConnection, service: PhoneService) -> Vec<Phone> {
    let mut phones = match service {
        PhoneService::KdeConnect => kde_connect_phones(connection).await,
        PhoneService::GsConnect => gs_connect_phones(connection).await,
    }
    .unwrap_or_default();
    phones.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });
    phones
}

/// Sends the files at the `file:` addresses `uris` to the device of
/// `service` at `path`, which copies them to the phone and shows the
/// transfer itself.
///
/// # Errors
///
/// [`PhoneError::Unavailable`] when the service does not take a file.
pub async fn send_to_phone(
    connection: &gio::DBusConnection,
    service: PhoneService,
    path: &str,
    uris: &[String],
) -> Result<(), PhoneError> {
    for uri in uris {
        // A disabled action ignores Activate without an error, so each
        // file checks that the phone still takes files.
        if service == PhoneService::GsConnect && !gs_connect_takes_files(connection, path).await {
            return Err(PhoneError::Disconnected);
        }
        let (object, interface, method, parameters) = match service {
            PhoneService::KdeConnect => (
                format!("{path}/share"),
                KDE_SHARE_INTERFACE,
                "shareUrl",
                (uri.as_str(),).to_variant(),
            ),
            PhoneService::GsConnect => (
                path.to_owned(),
                ACTIONS_INTERFACE,
                "Activate",
                (
                    GS_SHARE_ACTION,
                    vec![(uri.as_str(), false).to_variant()],
                    HashMap::<String, glib::Variant>::new(),
                )
                    .to_variant(),
            ),
        };
        connection
            .call_future(
                Some(service.bus_name()),
                &object,
                interface,
                method,
                Some(&parameters),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                CALL_TIMEOUT_MS,
            )
            .await
            .map_err(PhoneError::Unavailable)?;
    }
    Ok(())
}

/// Calls `method` of `interface` at `path` of `service`, without starting
/// it.
async fn call(
    connection: &gio::DBusConnection,
    service: PhoneService,
    path: &str,
    interface: &str,
    method: &str,
    parameters: &glib::Variant,
) -> Option<glib::Variant> {
    connection
        .call_future(
            Some(service.bus_name()),
            path,
            interface,
            method,
            Some(parameters),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            CALL_TIMEOUT_MS,
        )
        .await
        .ok()
}

/// KDE Connect's paired, reachable devices whose share plugin is loaded.
async fn kde_connect_phones(connection: &gio::DBusConnection) -> Option<Vec<Phone>> {
    let service = PhoneService::KdeConnect;
    // deviceNames(onlyReachable, onlyPaired) -> a{ss}: id to name.
    let reply = call(
        connection,
        service,
        KDE_DAEMON_PATH,
        KDE_DAEMON_INTERFACE,
        "deviceNames",
        &(true, true).to_variant(),
    )
    .await?;
    let mut phones = Vec::new();
    for phone in kde_connect_devices(&reply) {
        let takes_files = call(
            connection,
            service,
            &phone.path,
            KDE_DEVICE_INTERFACE,
            "hasPlugin",
            &(KDE_SHARE_PLUGIN,).to_variant(),
        )
        .await
        .and_then(|reply| reply.get::<(bool,)>())
        .is_some_and(|(loaded,)| loaded);
        if takes_files {
            phones.push(phone);
        }
    }
    Some(phones)
}

/// The devices of KDE Connect's `deviceNames` reply, `(a{ss})` of id and
/// name; an id that cannot be part of an object path is skipped.
fn kde_connect_devices(reply: &glib::Variant) -> Vec<Phone> {
    let Some((names,)) = reply.get::<(HashMap<String, String>,)>() else {
        return Vec::new();
    };
    names
        .into_iter()
        .filter_map(|(id, name)| {
            Phone::new(PhoneService::KdeConnect, format!("{KDE_DEVICES_PATH}{id}"), name)
        })
        .collect()
}

/// GSConnect's paired, connected devices whose `shareFile` is enabled.
async fn gs_connect_phones(connection: &gio::DBusConnection) -> Option<Vec<Phone>> {
    let service = PhoneService::GsConnect;
    let reply = call(
        connection,
        service,
        GS_PATH,
        OBJECT_MANAGER_INTERFACE,
        "GetManagedObjects",
        &().to_variant(),
    )
    .await?;
    let mut phones = Vec::new();
    for phone in gs_connect_devices(&reply) {
        if gs_connect_takes_files(connection, &phone.path).await {
            phones.push(phone);
        }
    }
    Some(phones)
}

/// Whether the `shareFile` action of GSConnect's device at `path` is
/// enabled, as it is while the device is connected and shares files.
async fn gs_connect_takes_files(connection: &gio::DBusConnection, path: &str) -> bool {
    // Describe(action) -> ((bgav)): enabled, parameter type, state.
    call(
        connection,
        PhoneService::GsConnect,
        path,
        ACTIONS_INTERFACE,
        "Describe",
        &(GS_SHARE_ACTION,).to_variant(),
    )
    .await
    .and_then(|reply| reply.try_child_value(0)?.try_child_value(0)?.get::<bool>())
    .unwrap_or(false)
}

/// The paired, connected devices of GSConnect's `GetManagedObjects`
/// reply, `(a{oa{sa{sv}}})`.
fn gs_connect_devices(reply: &glib::Variant) -> Vec<Phone> {
    let Some(objects) = reply.try_child_value(0).filter(glib::Variant::is_container) else {
        return Vec::new();
    };
    objects
        .iter()
        .filter_map(|object| {
            let path = object.try_child_value(0)?.str()?.to_owned();
            let device = lookup(&object.try_child_value(1)?, GS_DEVICE_INTERFACE)?;
            let flag = |name: &str| lookup(&device, name).and_then(|value| value.get::<bool>()) == Some(true);
            if !flag("Connected") || !flag("Paired") {
                return None;
            }
            let name = lookup(&device, "Name")?.get::<String>()?;
            Phone::new(PhoneService::GsConnect, path, name)
        })
        .collect()
}

/// The value of `key` in the dictionary `dictionary` (`a{s*}`), a
/// variant's (`v`) content rather than the variant.
fn lookup(dictionary: &glib::Variant, key: &str) -> Option<glib::Variant> {
    if !dictionary.is_container() {
        return None;
    }
    let value = dictionary
        .iter()
        .find(|entry| entry.try_child_value(0).as_ref().and_then(glib::Variant::str) == Some(key))?
        .try_child_value(1)?;
    if value.type_() == glib::VariantTy::VARIANT {
        value.as_variant()
    } else {
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// parity: CMD-038
    #[test]
    fn kde_connect_devices_are_read_and_odd_ids_skipped() {
        let mut names = HashMap::new();
        names.insert("a1b2_c3".to_owned(), "Pixel 8".to_owned());
        names.insert("../etc".to_owned(), "Bad".to_owned());
        names.insert(String::new(), "Empty".to_owned());
        let phones = kde_connect_devices(&(names,).to_variant());

        assert_eq!(
            phones,
            [Phone {
                service: PhoneService::KdeConnect,
                path: "/modules/kdeconnect/devices/a1b2_c3".to_owned(),
                name: "Pixel 8".to_owned(),
            }]
        );
    }

    /// parity: CMD-038
    #[test]
    fn gs_connect_lists_only_paired_connected_devices() {
        // The interfaces of a device object, a{sa{sv}}.
        let device = |name: &str, connected: bool, paired: bool| {
            let properties = glib::VariantDict::new(None);
            properties.insert("Name", name);
            properties.insert("Connected", connected);
            properties.insert("Paired", paired);
            glib::Variant::array_from_iter_with_type(
                glib::VariantTy::new("{sa{sv}}").expect("the entry type"),
                [glib::Variant::from_dict_entry(
                    &GS_DEVICE_INTERFACE.to_variant(),
                    &properties.end(),
                )],
            )
        };
        let entry = |id: &str, interfaces: glib::Variant| {
            glib::Variant::from_dict_entry(
                &glib::variant::ObjectPath::try_from(format!("{GS_DEVICES_PATH}{id}"))
                    .expect("a path")
                    .to_variant(),
                &interfaces,
            )
        };
        let objects = glib::Variant::array_from_iter_with_type(
            glib::VariantTy::new("{oa{sa{sv}}}").expect("the entry type"),
            [
                entry("phone", device("Phone", true, true)),
                entry("away", device("Away", false, true)),
                entry("stranger", device("Stranger", true, false)),
            ],
        );
        let reply = glib::Variant::tuple_from_iter([objects]);

        assert_eq!(
            gs_connect_devices(&reply),
            [Phone {
                service: PhoneService::GsConnect,
                path: format!("{GS_DEVICES_PATH}phone"),
                name: "Phone".to_owned(),
            }]
        );
    }

    /// parity: CMD-038
    #[test]
    fn inside_flatpak_only_files_the_host_shares_are_sent() {
        let os_release = Path::new("/etc/os-release");
        let plan = Path::new("/home/demo/Documents/plan.txt");

        assert!(host_sees_path(Sandbox::Host, os_release));
        assert!(!host_sees_path(Sandbox::Flatpak, os_release));
        assert!(!host_sees_path(
            Sandbox::Flatpak,
            Path::new("/usr/share/doc/readme")
        ));
        assert!(host_sees_path(Sandbox::Flatpak, plan));
        assert!(host_sees_path(Sandbox::Flatpak, Path::new("/usrdata/plan.txt")));
    }

    /// parity: CMD-038
    #[test]
    fn a_target_names_only_a_device_of_its_service() {
        let phone = Phone {
            service: PhoneService::GsConnect,
            path: format!("{GS_DEVICES_PATH}phone"),
            name: "Phone".to_owned(),
        };

        assert_eq!(
            Phone::from_target(&phone.target()),
            Some((PhoneService::GsConnect, phone.path.clone()))
        );
        assert_eq!(
            Phone::from_target("kdeconnect:/modules/kdeconnect/devices/abc/share"),
            None
        );
        assert_eq!(
            Phone::from_target(&format!("kdeconnect:{GS_DEVICES_PATH}phone")),
            None
        );
        assert_eq!(
            Phone::from_target("bluetooth:/modules/kdeconnect/devices/abc"),
            None
        );
        assert_eq!(
            Phone::from_target("kdeconnect:/modules/kdeconnect/devices/a-b"),
            None
        );
    }
}
