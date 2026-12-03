// SPDX-License-Identifier: AGPL-3.0-only
//! The first window, and the first Open dialog the desktop portal asks
//! for, show at once even while a volume monitor of `GVfs` takes long to
//! answer.
//!
//! GIO asks every remote volume monitor `GVfs` installs whether it works
//! here (`IsSupported`) when the volume monitor is first made. After a
//! boot, gphoto2's monitor has taken 24 seconds to answer while it probed
//! a camera and an iPad; the app made the monitor on its main thread, so
//! its first window and the portal's first Open or Save dialog waited for
//! it, and so did the application that called the portal. Here the
//! private session bus starts a process of this test for gphoto2's
//! monitor's name, which takes [`MONITOR_DELAY`] to start, as the camera
//! probe did.
//!
//! Like `launch.rs`, this starts `openxplorer-native` itself, so it runs
//! only inside the isolation `native/tools/check.py` sets up; anywhere
//! else it skips, so a process never reaches the live desktop.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gio::prelude::*;

/// The executable under test.
const APP: &str = env!("CARGO_BIN_EXE_openxplorer-native");

/// The application ID the executable was built with.
const APP_ID: &str = env!("OX_APP_ID");

/// The bus name of `GVfs`'s gphoto2 volume monitor, which the slow
/// monitor takes.
const GPHOTO2_MONITOR: &str = "org.gtk.vfs.GPhoto2VolumeMonitor";

/// How late the slow monitor answers.
const MONITOR_DELAY: Duration = Duration::from_secs(15);

/// How long a window may take to be painted: several times what a test
/// build takes, and well under [`MONITOR_DELAY`].
const BUDGET: Duration = Duration::from_secs(5);

/// How long anything may take before the test gives up waiting.
const PATIENCE: Duration = Duration::from_secs(90);

/// Set in the environment of the slow monitor, this test program started
/// again.
const SLOW_MONITOR: &str = "OX_TEST_SLOW_VOLUME_MONITOR";

/// The remote volume monitor's interface, as far as `GVfs` asks first.
const MONITOR_XML: &str = r#"<node><interface name="org.gtk.Private.RemoteVolumeMonitor">
<method name="IsSupported"><arg type="b" name="is_supported" direction="out"/></method>
</interface></node>"#;

/// Whether the test runs in check.py's isolation (see `launch.rs`).
fn isolated() -> bool {
    let temporary = std::env::temp_dir();
    let is_private = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .is_some_and(|path| path.starts_with(&temporary))
    };
    std::env::var_os("OX_ISOLATED_SESSION").is_some_and(|marker| marker == "1")
        && temporary != Path::new("/tmp")
        && ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"]
            .into_iter()
            .all(is_private)
        && std::env::var_os("DISPLAY").is_some()
}

/// Not a test of its own: the slow monitor, this program started by the
/// private session bus when something first asks for gphoto2's monitor's
/// name ([`SlowMonitor::install`]), with [`SLOW_MONITOR`] set. Like a
/// monitor probing a camera, it takes [`MONITOR_DELAY`] before it owns the
/// name; it then answers `IsSupported` with false, and ends a moment
/// later, so that the next app to ask starts it, and waits, again.
#[test]
fn slow_volume_monitor_child() {
    if std::env::var_os(SLOW_MONITOR).is_none() {
        return;
    }
    thread::sleep(MONITOR_DELAY);
    let connection =
        gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).expect("the private session bus");
    let interface = gio::DBusNodeInfo::for_xml(MONITOR_XML)
        .expect("the monitor's interface")
        .lookup_interface("org.gtk.Private.RemoteVolumeMonitor")
        .expect("the interface is declared");
    let main_loop = gio::glib::MainLoop::new(None, false);
    let ending = main_loop.clone();
    let _registration = connection
        .register_object("/org/gtk/Private/RemoteVolumeMonitor", &interface)
        .method_call(move |_, _, _, _, _, _, invocation| {
            invocation.return_value(Some(&(false,).to_variant()));
            let ending = ending.clone();
            gio::glib::timeout_add_local_once(Duration::from_millis(200), move || ending.quit());
        })
        .build()
        .expect("the monitor object is exported");
    let reply = connection
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(GPHOTO2_MONITOR, 4_u32).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
        )
        .expect("the name can be asked for");
    assert_eq!(
        reply.get::<(u32,)>(),
        Some((1,)),
        "the slow monitor owns the name"
    );
    main_loop.run();
}

/// The slow monitor, installed as the private session bus's service for
/// gphoto2's monitor's name until the test ends.
struct SlowMonitor {
    service_file: PathBuf,
}

impl SlowMonitor {
    /// Writes the service file into the private data folder and has the
    /// bus read it.
    fn install() -> Self {
        let data = PathBuf::from(std::env::var_os("XDG_DATA_HOME").expect("a private data folder"));
        let services = data.join("dbus-1").join("services");
        std::fs::create_dir_all(&services).expect("the services folder");
        let program = std::env::current_exe().expect("this test program");
        let service_file = services.join(format!("{GPHOTO2_MONITOR}.service"));
        std::fs::write(
            &service_file,
            format!(
                "[D-BUS Service]\nName={GPHOTO2_MONITOR}\nExec=/usr/bin/env {SLOW_MONITOR}=1 {} \
                 slow_volume_monitor_child --exact --nocapture --test-threads=1\n",
                program.display()
            ),
        )
        .expect("the service file");
        reload_bus_configuration();
        Self { service_file }
    }
}

impl Drop for SlowMonitor {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.service_file);
        reload_bus_configuration();
    }
}

/// The name of the desktop portal, which the test takes for itself.
const DESKTOP_PORTAL: &str = "org.freedesktop.portal.Desktop";

/// A service for the desktop portal's name that fails at once, so that
/// the first window's settings lookup cannot start the real
/// xdg-desktop-portal (installed on Fedora and Arch) and leave the test
/// unable to take the name for the dialog's half.
struct NoDesktopPortal {
    service_file: PathBuf,
}

impl NoDesktopPortal {
    fn install() -> Self {
        let data = PathBuf::from(std::env::var_os("XDG_DATA_HOME").expect("a private data folder"));
        let services = data.join("dbus-1").join("services");
        std::fs::create_dir_all(&services).expect("the services folder");
        let service_file = services.join(format!("{DESKTOP_PORTAL}.service"));
        std::fs::write(
            &service_file,
            format!("[D-BUS Service]\nName={DESKTOP_PORTAL}\nExec=/usr/bin/env false\n"),
        )
        .expect("the service file");
        reload_bus_configuration();
        Self { service_file }
    }
}

impl Drop for NoDesktopPortal {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.service_file);
        reload_bus_configuration();
    }
}

/// Has the session bus read its configuration and service files again.
fn reload_bus_configuration() {
    let connection =
        gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).expect("the private session bus");
    connection
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "ReloadConfig",
            None,
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
        )
        .expect("the bus reads its configuration again");
}

/// Microseconds on the monotonic clock the app's trace uses.
fn now() -> i64 {
    gio::glib::monotonic_time()
}

fn elapsed(from: i64, to: i64) -> Duration {
    Duration::from_micros(u64::try_from(to - from).expect("steps follow what they are timed from"))
}

/// The running app, its traced steps as they arrive, stopped when the
/// test ends however it ends.
struct TracedApp {
    child: Child,
    steps: Arc<Mutex<HashMap<String, Vec<i64>>>>,
}

impl TracedApp {
    fn start(arguments: &[&str]) -> Self {
        let mut child = Command::new(APP)
            .args(arguments)
            .env("OX_STARTUP_TRACE", "1")
            // check.py keeps GIO off GVfs's volume monitors, so tests do
            // not see the machine's drives; this one needs them asked.
            .env_remove("GVFS_REMOTE_VOLUME_MONITOR_IGNORE")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the app starts");
        let steps: Arc<Mutex<HashMap<String, Vec<i64>>>> = Arc::default();
        let stderr = child.stderr.take().expect("standard error is piped");
        let collected = Arc::clone(&steps);
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let mut words = line.split(' ');
                if words.next() != Some("ox-startup") {
                    eprintln!("{line}");
                    continue;
                }
                if let (Some(step), Some(Ok(time))) = (words.next(), words.next().map(str::parse::<i64>)) {
                    let mut steps = collected.lock().expect("the steps can be locked");
                    steps.entry(step.to_owned()).or_default().push(time);
                }
            }
        });
        Self { child, steps }
    }

    /// When `step` was first written, waiting for it.
    fn step(&mut self, step: &str) -> i64 {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let time = self
                .steps
                .lock()
                .expect("the steps can be locked")
                .get(step)
                .and_then(|times| times.first().copied());
            if let Some(time) = time {
                return time;
            }
            let exited = self.child.try_wait().expect("the process can be asked");
            assert!(exited.is_none(), "the app exited ({exited:?}) before {step}");
            assert!(Instant::now() < deadline, "timed out waiting for {step}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Stops the app, which the test is done with.
    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for TracedApp {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Whether `GVfs` has a gphoto2 volume monitor for GIO to ask for.
fn gphoto2_monitor_installed() -> bool {
    gio::glib::system_data_dirs().iter().any(|folder| {
        folder
            .join("gvfs/remote-volume-monitors/gphoto2.monitor")
            .exists()
    })
}

/// The unique name that owns `name` on the session bus, if any.
fn owner_of(connection: &gio::DBusConnection, name: &str) -> Option<String> {
    let reply = connection
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetNameOwner",
            Some(&(name,).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            1000,
            gio::Cancellable::NONE,
        )
        .ok()?;
    reply.get::<(String,)>().map(|(owner,)| owner)
}

/// A window, and the Open dialog the desktop portal asks for, are painted
/// within the budget while gphoto2's volume monitor has not answered yet;
/// the drives and devices come after, once the monitor is ready.
///
/// parity: INT-032, PERF-003
#[test]
fn windows_and_the_portals_open_dialog_do_not_wait_for_a_slow_volume_monitor() {
    if !isolated() {
        eprintln!("skipped: run inside native/tools/check.py, which gives the app a private session");
        return;
    }
    let _portal = NoDesktopPortal::install();
    let _monitor = SlowMonitor::install();
    let folder = tempfile::tempdir().expect("a temporary folder");
    std::fs::write(folder.path().join("Notes.txt"), "text").expect("a file");
    let folder = folder.path().to_str().expect("a UTF-8 path").to_owned();

    let launched = now();
    let mut app = TracedApp::start(&[&folder]);
    let painted = elapsed(launched, app.step("painted"));
    let listed = elapsed(launched, app.step("listed"));
    eprintln!("window: painted after {painted:?}, listed after {listed:?}");
    assert!(
        painted <= BUDGET && listed <= BUDGET,
        "the window was painted after {painted:?} and listed after {listed:?}, more than {BUDGET:?}"
    );
    let volumes = elapsed(launched, app.step("volumes"));
    eprintln!("window: devices after {volumes:?}");
    // GIO asks for gphoto2's monitor only where GVfs installs it (Fedora,
    // Arch and openSUSE ship it in a package of its own); elsewhere the
    // devices may come first.
    if gphoto2_monitor_installed() {
        assert!(
            volumes >= listed,
            "the devices come once the monitor answers, after the files"
        );
    }
    app.stop();

    // The desktop portal's own name: the dialog backend answers only it.
    let connection =
        gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).expect("the private session bus");
    let reply = connection
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(DESKTOP_PORTAL, 4_u32).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            gio::Cancellable::NONE,
        )
        .expect("the name can be asked for");
    assert_eq!(
        reply.get::<(u32,)>(),
        Some((1,)),
        "the test takes the portal's name, owned by {:?}",
        owner_of(&connection, DESKTOP_PORTAL)
    );
    // The slow monitor ends once it has answered: the service's own first
    // question starts it, and waits for it, again.
    let deadline = Instant::now() + PATIENCE;
    while owner_of(&connection, GPHOTO2_MONITOR).is_some() {
        assert!(Instant::now() < deadline, "the slow monitor did not end");
        thread::sleep(Duration::from_millis(20));
    }
    let started = now();
    let mut service = TracedApp::start(&["--gapplication-service"]);
    let deadline = Instant::now() + PATIENCE;
    while owner_of(&connection, APP_ID).is_none() {
        assert!(Instant::now() < deadline, "the service did not take its name");
        thread::sleep(Duration::from_millis(20));
    }
    let options: HashMap<String, gio::glib::Variant> = HashMap::new();
    let handle =
        gio::glib::variant::ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_1/ox_test")
            .expect("a request handle");
    let asked = now();
    connection.call(
        Some(APP_ID),
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.impl.portal.FileChooser",
        "OpenFile",
        Some(&(handle, "org.example.Editor", "", "Open File", options).to_variant()),
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        -1,
        gio::Cancellable::NONE,
        |_| {},
    );
    let painted = elapsed(asked, service.step("painted"));
    eprintln!(
        "portal: service started {:?} before the call, dialog painted after {painted:?}",
        elapsed(started, asked)
    );
    assert!(
        painted <= BUDGET,
        "the Open dialog was painted {painted:?} after the portal asked, more than {BUDGET:?}"
    );
    let volumes = elapsed(asked, service.step("volumes"));
    eprintln!("portal: devices after {volumes:?}");
    if gphoto2_monitor_installed() {
        assert!(
            volumes > painted,
            "the dialog came first, the devices once the monitor answered"
        );
    }
    service.stop();
}
