// SPDX-License-Identifier: AGPL-3.0-only
//! The desktop's recently used list as the app changes, reads and follows
//! it: through one [`RecentlyUsed`], never `GtkRecentManager`, which does
//! its reading, writing and flushing on the main thread.
//!
//! Tests use the list only with a private data folder
//! (native/tools/check.py), never the user's.

use std::cell::OnceCell;
use std::sync::OnceLock;

use gtk::gio;
use gtk::prelude::*;
use ox_core::recently_used::{create_folder_of, Change, Limits, RecentFolder, RecentlyUsed};

/// The user's list, `None` in a test without a private data folder.
#[cfg_attr(
    not(test),
    expect(clippy::unnecessary_wraps, reason = "only tests have no list")
)]
fn list() -> Option<&'static RecentlyUsed> {
    static LIST: OnceLock<RecentlyUsed> = OnceLock::new();
    #[cfg(test)]
    if !gtk::glib::user_data_dir().starts_with(std::env::temp_dir()) {
        return None;
    }
    Some(LIST.get_or_init(RecentlyUsed::for_user))
}

/// Queues `change` of the list; it is saved off the main thread, after
/// every change before it.
pub(crate) fn change(change: Change) {
    // GTK's own defaults without a display.
    let limits = gtk::Settings::default().map_or(
        Limits {
            enabled: true,
            max_age_days: 30,
        },
        |settings| Limits {
            enabled: settings.is_gtk_recent_files_enabled(),
            max_age_days: settings.gtk_recent_files_max_age(),
        },
    );
    if let Some(list) = list() {
        list.change(change, limits);
    }
}

/// The folders of the list, the last to join it first, read off the main
/// thread, with every change made before.
pub(crate) async fn folders() -> Vec<RecentFolder> {
    let Some(list) = list() else {
        return Vec::new();
    };
    gio::spawn_blocking(|| list.folders()).await.unwrap_or_default()
}

/// Saves the queued changes before the session ends.
pub(crate) fn flush() {
    if let Some(list) = list() {
        list.flush();
    }
}

/// Saves the queued changes before the app ends, once GTK has shut down.
pub(crate) fn flush_after_gtk() {
    if let Some(list) = list() {
        list.flush_after_gtk();
    }
}

/// Whether the list has the item at `uri` now, for tests.
#[cfg(test)]
pub(crate) fn contains(uri: &str) -> bool {
    list().is_some_and(|list| list.contains(uri))
}

/// Reports when the list's file changes, whoever changed it; `None` where
/// it cannot be watched. Every page shares one.
pub(crate) fn monitor() -> Option<gio::FileMonitor> {
    thread_local! {
        static MONITOR: OnceCell<Option<gio::FileMonitor>> = const { OnceCell::new() };
    }
    let watch = || {
        let path = RecentlyUsed::user_path();
        // A folder that is not there cannot be watched for the file.
        let _ = create_folder_of(&path);
        gio::File::for_path(path)
            .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            .ok()
    };
    MONITOR.with(|monitor| monitor.get_or_init(watch).clone())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gtk::glib;

    use super::*;

    /// What the list at `path` holds, in its order: address, MIME type,
    /// whether it is private, and each application's name, command and uses.
    fn contents(path: &Path) -> Vec<String> {
        let mut list = glib::BookmarkFile::new();
        list.load_from_file(path).expect("the file is a list");
        let item = |uri: &glib::GString| {
            let used_by: Vec<_> = list
                .applications(uri)
                .expect("it has applications")
                .iter()
                .map(|name| {
                    list.application_info(uri, name)
                        .map(|(exec, count, _)| (name.clone(), exec, count))
                })
                .collect();
            // GTK asks the clock once for each.
            let times = [list.added_date_time(uri), list.visited_date_time(uri)];
            let [added, visited] = times.map(|time| time.expect("it has both times"));
            let is_at_once = visited.difference(&added).as_seconds() == 0;
            format!(
                "{uri} {:?} {used_by:?} {:?} {is_at_once}",
                list.mime_type(uri),
                list.groups(uri)
            )
        };
        list.uris().iter().map(item).collect()
    }

    /// The same changes leave the list `GtkRecentManager` left.
    ///
    /// parity: OPEN-025
    #[gtk::test]
    fn the_list_is_the_one_gtk_would_have_saved() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let ours = folder.path().join("ours.xbel");
        let gtks = folder.path().join("gtks.xbel");
        let limits = Limits {
            enabled: true,
            max_age_days: -1,
        };
        let list = RecentlyUsed::at(ours.clone());
        let manager: gtk::RecentManager = glib::Object::builder()
            .property("filename", gtks.to_str().expect("a UTF-8 path"))
            .build();
        // GTK leaves a freed manager connected to its settings.
        std::mem::forget(manager.clone());
        let folder_type = ox_core::integration::FOLDER_CONTENT_TYPE;
        let record = |uri: &str, mime_type: &str| {
            let exec = "openxplorer %u";
            list.change(
                Change::Record {
                    uri: uri.to_owned(),
                    mime_type: mime_type.to_owned(),
                    exec: exec.to_owned(),
                },
                limits,
            );
            let data = gtk::RecentData::new(None, None, mime_type, "OpenXplorer", exec, &[], false);
            manager.add_full(uri, &data);
        };
        for number in 0..40 {
            record(&format!("file:///srv/Plans/{number}"), folder_type);
        }
        record("file:///srv/Plans/5", folder_type);
        record("file:///srv/R%C3%A9sum%C3%A9%20%26%20more.odt", "application/pdf");
        record("smb://nas.example/Share", folder_type);
        list.change(Change::Remove("file:///srv/Plans/9".to_owned()), limits);
        manager.remove_item("file:///srv/Plans/9").expect("it is listed");
        let (from, to) = ("file:///srv/Plans/11", "file:///srv/Plans/12");
        list.change(
            Change::Rename {
                from: from.to_owned(),
                to: to.to_owned(),
            },
            limits,
        );
        manager.move_item(from, Some(to)).expect("it is listed");

        list.flush();
        crate::test_support::harness::wait_until("GTK to save its list", || gtks.exists());

        let saved = contents(&ours);
        // 42 recorded, one removed and one replaced by the rename.
        assert_eq!(saved.len(), 40);
        assert_eq!(saved, contents(&gtks));
    }
}
