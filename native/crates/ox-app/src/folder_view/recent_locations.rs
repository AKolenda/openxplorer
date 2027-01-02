// SPDX-License-Identifier: AGPL-3.0-only
//! Recent locations: the folders visited lately, newest first, listed
//! like a folder (SIDE-026).
//!
//! Dolphin lists them from the desktop's activity history
//! (`recentlyused:/locations`). The native app reads the desktop's
//! recently used list, `recently-used.xbel`, where every folder it lists
//! after a navigation is recorded (OPEN-025), off the main thread
//! ([`recent_list`]). It honours the desktop's privacy settings: with
//! "remember recent files" off the list is empty, and entries older than
//! the desktop's maximum age are left out. "Clear recent locations" removes the folders
//! from that list and leaves the recent files alone.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::entry::{self, Entry, EntryError};
use ox_core::recently_used::Change;
use ox_core::shares::Shares;

use crate::app_context::recent_list;
use crate::share_questions::{share_holding, Questions};

/// The most folders the list shows.
const MAX_RECENT_LOCATIONS: usize = 50;
/// Seconds in a day.
const SECONDS_IN_A_DAY: i64 = 24 * 60 * 60;

/// The folders of the desktop's recently used list, newest visit first,
/// within the desktop's privacy settings.
pub(crate) async fn recent_folder_uris() -> Vec<String> {
    recent_folders_with_time()
        .await
        .into_iter()
        .map(|(uri, _)| uri)
        .collect()
}

/// 返回桌面最近使用列表中的文件夹及其访问时间（Unix 秒），按最近访问倒序排列并遵守隐私策略。
async fn recent_folders_with_time() -> Vec<(String, i64)> {
    if !crate::app_context::desktop_recent_policy().remember {
        return Vec::new();
    }
    let mut folders = recent_list::folders().await;
    // The desktop's settings may have changed while the list was read.
    let policy = crate::app_context::desktop_recent_policy();
    if !policy.remember {
        return Vec::new();
    }
    let now = glib::real_time() / 1_000_000;
    folders.retain(|folder| {
        let age = u64::try_from((now - folder.modified) / SECONDS_IN_A_DAY);
        policy
            .max_age_days
            .is_none_or(|days| age.is_ok_and(|age| age <= days))
    });
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.visited));
    newest_of_each_with(
        folders.into_iter().map(|folder| (folder.uri, folder.visited)),
        |(uri, _)| uri.as_str(),
    )
    .take(MAX_RECENT_LOCATIONS)
    .collect()
}

/// 按 SMB 大小写不敏感规则对同一位置的多个拼写去重，保留最先出现（最新访问）的项。
fn newest_of_each_with<T>(
    items: impl Iterator<Item = T>,
    uri_of: impl Fn(&T) -> &str,
) -> impl Iterator<Item = T> {
    let mut seen = Vec::new();
    items.filter(move |item| {
        let uri = uri_of(item);
        let key = match ox_core::places::network_key(uri) {
            Ok(key) if ox_core::location::is_smb_location(uri) => format!("{key:?}"),
            _ => uri.to_owned(),
        };
        let is_new = !seen.contains(&key);
        seen.push(key);
        is_new
    })
}

/// `uris`, newest first, each folder once: two spellings of one SMB folder
/// that differ only in case (`smb://nas/Private` and `smb://nas/private`,
/// as a share typed and the share mounted spell it) are one folder, as SMB
/// names ignore case, and its newest visit stands for it.
#[cfg(test)]
fn newest_of_each(uris: impl Iterator<Item = String>) -> impl Iterator<Item = String> {
    newest_of_each_with(uris, String::as_str)
}

thread_local! {
    static FOLDERS: Questions<Entry> = Questions::new();
}

/// The entry of the folder at `uri`, if it can be read now.
async fn folder_entry(uri: &str, shares: &Shares) -> Option<Entry> {
    let file = gio::File::for_uri(uri);
    let asked = uri.to_owned();
    Questions::ask(
        &FOLDERS,
        uri,
        shares,
        move || {
            let file = gio::File::for_uri(&asked);
            let flags = gio::FileQueryInfoFlags::NONE;
            let info = file.query_info(entry::ATTRIBUTES, flags, gio::Cancellable::NONE);
            let mut entry = entry::entry_from_info(&file, &info.ok()?);
            if ox_core::tags::enabled() {
                entry.meta.colour_tags = ox_core::tags::load(&entry.uri);
            }
            Some(entry)
        },
        async move {
            let flags = gio::FileQueryInfoFlags::NONE;
            let info = file.query_info_future(entry::ATTRIBUTES, flags, glib::Priority::DEFAULT);
            let mut entry = entry::entry_from_info(&file, &info.await.ok()?);
            // Its colour tags, read off the main thread, as a listing reads
            // them.
            if entry.is_dir && ox_core::tags::enabled() {
                let uri = entry.uri.clone();
                entry.meta.colour_tags = gio::spawn_blocking(move || ox_core::tags::load(&uri))
                    .await
                    .ok()
                    .flatten();
            }
            Some(entry)
        },
    )
    .await
    .filter(|entry| entry.is_dir)
}

/// How long after a folder on a share is asked for the list shows without
/// it, and how long after that it is not waited for any more.
const SHARES_WAIT: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2_000 });
const LATE_SHARES_WAIT: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 30_000 });

/// Lists the recent folders that still exist, in one batch.
pub(crate) async fn list_recent_locations(on_batch: impl Fn(Vec<Entry>)) -> Result<(), EntryError> {
    list_folders(recent_folders_with_time().await, on_batch).await;
    Ok(())
}

/// Lists those of `folders`, each with when it was visited, that can be
/// read now. One on a share that takes long follows in a batch of its own,
/// and one on a share that does not answer is left out.
async fn list_folders(folders: Vec<(String, i64)>, on_batch: impl Fn(Vec<Entry>)) {
    let remembers = || crate::app_context::desktop_recent_policy().remember;
    let shares = Rc::new(Shares::mounted());
    let now = Instant::now();
    let mut asked = Vec::new();
    for (uri, visited) in folders {
        // A share asked at an earlier visit is not waited for anew.
        let since = share_holding(&uri, &shares).map(|_| {
            now.checked_sub(Questions::open_for(&FOLDERS, &uri))
                .unwrap_or(now)
        });
        let shares = Rc::clone(&shares);
        let answer = glib::spawn_future_local(async move {
            // A folder that was removed, or a share that is not connected
            // now, is left out rather than listed broken.
            let mut entry = folder_entry(&uri, &shares).await?;
            // 使用最近记录的访问时间而非目录自身的 mtime/atime，使最近位置按访问先后排序。
            entry.meta.recent_used = Some(visited);
            Some(entry)
        });
        asked.push((answer, since));
    }
    let mut entries = Vec::new();
    let mut late = Vec::new();
    for (mut answer, since) in asked {
        let Some(since) = since else {
            entries.extend(answer.await.ok().flatten());
            continue;
        };
        let left = SHARES_WAIT.saturating_sub(since.elapsed());
        match glib::future_with_timeout(left, &mut answer).await {
            Ok(entry) => entries.extend(entry.ok().flatten()),
            Err(_) => late.push((answer, since)),
        }
    }
    if !remembers() {
        entries.clear();
        late.clear();
    }
    on_batch(entries);
    for (answer, since) in late {
        let left = LATE_SHARES_WAIT.saturating_sub(since.elapsed());
        let entry = glib::future_with_timeout(left, answer).await;
        if let Some(entry) = entry.ok().and_then(Result::ok).flatten().filter(|_| remembers()) {
            on_batch(vec![entry]);
        }
    }
}

/// Removes every folder from the desktop's recently used list; its files
/// stay.
pub(crate) fn clear_recent_locations() {
    recent_list::change(Change::ClearFolders);
}

/// [`recent_folder_uris`], waited for.
#[cfg(test)]
pub(crate) fn recent_folder_uris_now() -> Vec<String> {
    glib::MainContext::default().block_on(recent_folder_uris())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::harness::{wait_until, Fixture};

    /// A folder on a share that does not answer keeps neither the others
    /// back nor the list from ending.
    ///
    /// parity: SIDE-026
    #[gtk::test]
    fn a_folder_on_a_silent_share_leaves_the_others_listed() {
        let (local, share) = (Fixture::standard(), Fixture::standard());
        let listed = Rc::new(std::cell::RefCell::new(Vec::new()));
        let list = || {
            let folders = vec![(share.uri(), 3), (local.uri(), 2), (share.uri_of("Documents"), 1)];
            let batches = Rc::clone(&listed);
            glib::spawn_future_local(async move {
                let on_batch = |batch: Vec<Entry>| {
                    let times = batch.iter().map(|entry| entry.meta.recent_used);
                    batches.borrow_mut().push(times.collect::<Vec<_>>());
                };
                list_folders(folders, on_batch).await;
                batches.borrow_mut().push(vec![None]);
            });
            wait_until("the list's end", || listed.borrow().last() == Some(&vec![None]));
            listed.take()
        };
        assert_eq!(list(), [vec![Some(3), Some(2), Some(1)], vec![None]]);

        let _stalled = crate::bounded_io::stall::stall(share.root());
        for _ in 0..3 {
            assert_eq!(list(), [vec![Some(2)], vec![None]]);
        }
    }

    /// Recent locations lists a share once however its case was spelled,
    /// at its newest visit; local folders keep their case.
    ///
    /// parity: SIDE-026
    #[test]
    fn a_share_spelled_in_two_cases_is_listed_once() {
        let uris = [
            "smb://harbornas.local/private",
            "file:///home/ana/Plans",
            "smb://harbornas.local/Private",
            "file:///home/ana/plans",
        ];

        let listed: Vec<String> = newest_of_each(uris.iter().map(|uri| (*uri).to_owned())).collect();

        assert_eq!(
            listed,
            [
                "smb://harbornas.local/private",
                "file:///home/ana/Plans",
                "file:///home/ana/plans"
            ]
        );
    }
}
