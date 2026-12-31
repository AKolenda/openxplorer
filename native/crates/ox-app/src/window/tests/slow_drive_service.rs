// SPDX-License-Identifier: AGPL-3.0-only
//! A window beside a drive service that is slow, silent or hangs.
//!
//! GIO makes its volume monitor once per process, and reads whether to use
//! `GVfs`'s when it loads its modules. So each test starts this program again
//! for a test of its own ([`in_a_process_of_its_own`]), with a stand-in for
//! `UDisks2`'s monitor on the private bus. It answers when the test says so,
//! and what is checked is what the window shows before and after.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::test_support::harness::{settle, Fixture, TestWindow};

/// `UDisks2`'s monitor, which the stand-in takes the place of.
const NAME: &str = "GProxyVolumeMonitorUDisks2";
const SERVICE: &str = "org.gtk.vfs.UDisks2VolumeMonitor";

/// Where it answers, and as what.
const MONITOR_PATH: &str = "/org/gtk/Private/RemoteVolumeMonitor";
const MONITOR_INTERFACE: &str = "org.gtk.Private.RemoteVolumeMonitor";

/// The drive the stand-in has.
const DRIVE: &str = "Harbour Backup";

/// Set for the stand-in and for the test in a process of its own: the folder
/// both share.
const FOLDER: &str = "OX_TEST_DRIVE_SERVICE_FOLDER";

/// How long anything may take: longer than D-Bus waits for an answer.
const PATIENCE: Duration = Duration::from_mins(1);

/// A little less than D-Bus, and so GIO, waits for an answer: what takes
/// longer has waited for the stand-in.
const GIO_GIVES_UP: Duration = Duration::from_secs(20);

const MONITOR_XML: &str = r#"<node><interface name="org.gtk.Private.RemoteVolumeMonitor">
<method name="IsSupported"><arg type="b" direction="out"/></method>
<method name="List">
<arg type="a(ssssbbbbbbbbuasa{ss}sa{sv})" direction="out"/>
<arg type="a(ssssssbbssa{ss}sa{sv})" direction="out"/>
<arg type="a(ssssssbsassa{sv})" direction="out"/>
</method></interface></node>"#;

/// What `List` answers: no drive or mount, and [`DRIVE`], a volume that can
/// be mounted.
const LISTED: &str = "(@a(ssssbbbbbbbbuasa{ss}sa{sv}) [], \
    [('harbour', 'Harbour Backup', '. GThemedIcon drive-harddisk', '. GThemedIcon drive-harddisk-symbolic', \
    '', '', true, false, '', '', {'unix-device': '/dev/example1'}, '', @a{sv} {})], \
    @a(ssssssbsassa{sv}) [])";

/// The folder the stand-in and the test share.
fn shared() -> PathBuf {
    PathBuf::from(std::env::var_os(FOLDER).expect("the folder both know"))
}

/// Lets the stand-in answer.
fn release() {
    std::fs::write(shared().join("released"), "").expect("the stand-in is told");
}

/// Runs the main loop until `condition`, for at most [`PATIENCE`].
fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        settle();
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Not a test of its own: the stand-in, started by the private bus when
/// something first asks for `UDisks2`'s monitor.
#[test]
#[ignore = "started by the session bus"]
fn drive_service() {
    let released = shared().join("released");
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).expect("the private bus");
    let interface = gio::DBusNodeInfo::for_xml(MONITOR_XML)
        .expect("the interface")
        .lookup_interface(MONITOR_INTERFACE)
        .expect("the interface is declared");
    let _registration = bus
        .register_object(MONITOR_PATH, &interface)
        .method_call(move |_, _, _, _, method, _, invocation| {
            let answer = if method == "IsSupported" {
                (true,).to_variant()
            } else {
                glib::Variant::parse(None, LISTED).expect("the drives")
            };
            let released = released.clone();
            let mut waiting = Some(invocation);
            glib::timeout_add_local(Duration::from_millis(10), move || {
                if !released.exists() {
                    return glib::ControlFlow::Continue;
                }
                if let Some(invocation) = waiting.take() {
                    invocation.return_value(Some(&answer));
                }
                glib::ControlFlow::Break
            });
        })
        .build()
        .expect("the monitor is exported");
    bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        Some(&(SERVICE, 4_u32).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        5000,
        gio::Cancellable::NONE,
    )
    .expect("the name can be asked for");
    // The connection ends the process when the bus goes.
    glib::MainLoop::new(None, false).run();
}

/// Runs the ignored test `name` in a process and on a session bus of its
/// own, with the stand-in. Skipped without check.py's private session.
fn in_a_process_of_its_own(name: &str) {
    if std::env::var_os("OX_ISOLATED_SESSION").is_none() {
        eprintln!("skipped: run inside native/tools/check.py, which gives a private session");
        return;
    }
    let folder = tempfile::tempdir().expect("a temporary folder");
    std::fs::write(
        folder.path().join("udisks2.monitor"),
        format!("[RemoteVolumeMonitor]\nName={NAME}\nDBusName={SERVICE}\nIsNative=true\nNativePriority=4\n"),
    )
    .expect("the monitor's file");
    let program = std::env::current_exe().expect("this test program");
    let test = |name: &str| format!("window::tests::slow_drive_service::{name}");
    let stand_in = format!(
        "{} {} --exact --ignored --nocapture",
        program.display(),
        test("drive_service")
    );
    let services = folder.path().join("dbus-1/services");
    std::fs::create_dir_all(&services).expect("the services folder");
    // GVfs asks its daemon for its monitors before it reads their files, and
    // the daemon would list the computer's own.
    for (name, command) in [
        (SERVICE, stand_in.as_str()),
        ("org.gtk.vfs.Daemon", "/usr/bin/env false"),
    ] {
        let service = format!("[D-BUS Service]\nName={name}\nExec={command}\n");
        std::fs::write(services.join(format!("{name}.service")), service).expect("the service file");
    }
    let output = Command::new("dbus-run-session")
        .arg("--")
        .arg(&program)
        .args([&test(name), "--exact", "--ignored", "--test-threads=1"])
        .env(FOLDER, folder.path())
        .env("XDG_DATA_HOME", folder.path())
        .env("GVFS_MONITOR_DIR", folder.path())
        .env_remove("GVFS_REMOTE_VOLUME_MONITOR_IGNORE")
        .output()
        .expect("the test program starts");
    let report = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{name} failed:\n{report}\n{errors}");
    assert!(report.contains("1 passed"), "{name} ran:\n{report}");
}

/// Whether GIO has `GVfs`'s monitor for `UDisks2`, which comes with `GVfs`.
fn gvfs_installed() -> bool {
    let _ = gio::Vfs::default();
    let there = gio::IOExtensionPoint::lookup("gio-native-volume-monitor")
        .is_some_and(|point| point.extension_by_name(NAME).is_some());
    if !there {
        eprintln!("skipped: GVfs's volume monitors are not installed");
    }
    there
}

/// The rows named [`DRIVE`] in the navigation pane.
fn drives(test: &TestWindow) -> usize {
    let labels = test.window.sidebar().labels();
    labels.iter().filter(|label| *label == DRIVE).count()
}

/// A window on `folder`, listed, with file monitors of its own, which did
/// not wait for the drive service.
fn listed_window(folder: &Path) -> TestWindow {
    let started = Instant::now();
    let test = TestWindow::open(gio::File::for_path(folder).uri().as_str());
    let watched =
        gio::File::for_path(folder).monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE);
    assert!(watched.is_ok(), "the folder is watched");
    let took = started.elapsed();
    assert!(
        took < GIO_GIVES_UP,
        "the window waited {took:?} for the drive service"
    );
    test
}

/// parity: PERF-003, DEV-001
#[test]
fn a_window_shows_before_a_slow_drive_service_and_the_drive_after() {
    in_a_process_of_its_own("slow_drive_service");
}

#[gtk::test]
#[ignore = "started by a_window_shows_before_a_slow_drive_service_and_the_drive_after"]
fn slow_drive_service() {
    if !gvfs_installed() {
        return;
    }
    let fixture = Fixture::standard();
    let test = listed_window(fixture.path("").as_path());
    assert!(
        crate::volume_monitor::ready().is_none(),
        "the window is listed while the drive service still starts"
    );
    release();
    wait_for("the drive", || drives(&test) == 1);
}

/// A drive service that says nothing holds up no window, and a worker that
/// asks for a file's mount goes on without it after a while. The drive still
/// comes when the service answers at last.
///
/// parity: PERF-003, DEV-001
#[test]
fn a_silent_drive_service_holds_nothing_up_and_its_drive_still_comes() {
    in_a_process_of_its_own("silent_drive_service");
}

#[gtk::test]
#[ignore = "started by a_silent_drive_service_holds_nothing_up_and_its_drive_still_comes"]
fn silent_drive_service() {
    if !gvfs_installed() {
        return;
    }
    let fixture = Fixture::standard();
    let first = listed_window(fixture.path("").as_path());
    let worker = std::thread::spawn(crate::volume_monitor::made_in_time);
    wait_for("the worker", || worker.is_finished());
    assert!(
        !worker.join().expect("the worker ends"),
        "it does without the mount"
    );
    let second = listed_window(fixture.path("").as_path());
    assert!(
        crate::volume_monitor::ready().is_none(),
        "the service has not answered"
    );
    release();
    wait_for("the drive in both windows", || {
        drives(&first) == 1 && drives(&second) == 1
    });
    assert!(
        crate::volume_monitor::made_in_time(),
        "nothing to wait for any more"
    );
}
