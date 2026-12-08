// SPDX-License-Identifier: AGPL-3.0-only
//! The Git status of a folder's items and the branch of its repository,
//! for the Details view's "Git status" column and the status bar's branch
//! (Settings › Files & folders › "Show Git status and branch in
//! repositories"). Windows 11 File Explorer has neither, so Pure Windows
//! mode turns the setting off.
//!
//! No Git library is linked: the installed `git` program answers, once
//! per folder, with
//! `git --no-optional-locks status --porcelain=v2 --branch -z`, which
//! takes no lock a commit could trip over. The folder's repository is
//! found by looking for `.git` in the folder and the folders above it on
//! the same local mount ([`repository_of`]); a network place (an SMB or
//! NFS mount, `GVfs`'s FUSE folders, SSHFS) is never searched, and `git`
//! never runs there. The program runs on the caller's thread, which must
//! not be the GTK one, for at most [`TIME_LIMIT`], reads at most
//! [`OUTPUT_LIMIT`] of its answer and stops as soon as it is cancelled.
//!
//! A repository is a folder anyone could have unpacked, so nothing in it
//! may make `git status` run a program of its own: its `core.fsmonitor`
//! is overridden, and every filter driver its own configuration names
//! (whose `clean` or `process` program `git status` would start for a file
//! `.gitattributes` or `.git/info/attributes` sends through it) is
//! emptied on the command line, after `git config --show-scope` lists
//! them, which runs no program. Drivers the user's or the system's
//! configuration names, such as Git LFS's, are the user's own and keep
//! working. Submodules are not looked into, as that would run `git` under
//! each submodule's configuration. A repository `git` does not trust
//! (`safe.directory`), a `git` too old to say where a setting comes from
//! (before 2.26), a missing `git` and any other failure give no status at
//! all, and nothing is said.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use crate::drive::drive_of;

/// How long `git status` may run before it is stopped.
pub const TIME_LIMIT: Duration = Duration::from_secs(2);

/// The most of `git status`'s answer that is read; a larger one gives no
/// status, as a folder with that many changes is not one a column helps
/// with.
pub const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;

/// How often a running `git` is checked for having exited, been cancelled
/// or run out of time.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// The most folders looked through for `.git`, the folder itself and
/// those above it.
const MAX_DEPTH: usize = 64;

/// The most filter drivers emptied; a repository naming more gives no
/// status.
const MAX_FILTERS: usize = 64;

/// The environment variables that would make `git` look at another
/// repository, index or configuration than the folder's.
const REPOSITORY_VARIABLES: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_EXTERNAL_DIFF",
    "GIT_PAGER",
];

/// How many times `git` was started by this process, for the tests that
/// prove it is not started when it must not be.
static RUNS: AtomicUsize = AtomicUsize::new(0);

/// How many times this process started `git` for a status.
#[doc(hidden)]
pub fn runs() -> usize {
    RUNS.load(Ordering::SeqCst)
}

/// What Git says of one item, as the "Git status" column names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GitStatus {
    /// Ignored by `.gitignore` (shown only for the item itself, never for
    /// a folder holding ignored items among others).
    Ignored,
    /// Not tracked and not ignored.
    Untracked,
    /// New in the index.
    Added,
    /// Renamed or copied, in the index or the working tree.
    Renamed,
    /// Deleted from the index or the working tree.
    Deleted,
    /// Changed in the index or the working tree.
    Modified,
    /// A merge left a conflict.
    Conflicted,
}

impl GitStatus {
    /// Every status, cleanest first; a folder takes the last one any item
    /// inside it has.
    pub const ALL: [GitStatus; 7] = [
        GitStatus::Ignored,
        GitStatus::Untracked,
        GitStatus::Added,
        GitStatus::Renamed,
        GitStatus::Deleted,
        GitStatus::Modified,
        GitStatus::Conflicted,
    ];

    /// A short key for CSS classes and sorting, such as `modified`.
    pub const fn key(self) -> &'static str {
        match self {
            GitStatus::Ignored => "ignored",
            GitStatus::Untracked => "untracked",
            GitStatus::Added => "added",
            GitStatus::Renamed => "renamed",
            GitStatus::Deleted => "deleted",
            GitStatus::Modified => "modified",
            GitStatus::Conflicted => "conflicted",
        }
    }

    /// The status of a changed (`1`) entry's two-letter `XY` code: the
    /// index's letter, then the working tree's.
    fn of_change(code: [u8; 2]) -> Self {
        if code.contains(&b'D') {
            GitStatus::Deleted
        } else if code[0] == b'A' {
            GitStatus::Added
        } else if code.contains(&b'R') || code.contains(&b'C') {
            GitStatus::Renamed
        } else {
            GitStatus::Modified
        }
    }
}

/// Where the branch is, as the status bar shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitBranch {
    /// The branch's name; `None` with a detached `HEAD`.
    pub name: Option<String>,
    /// The commit `HEAD` names; `None` before the first commit.
    pub commit: Option<String>,
    /// Commits the branch has that its upstream has not.
    pub ahead: u64,
    /// Commits its upstream has that the branch has not.
    pub behind: u64,
}

impl GitBranch {
    /// What the status bar shows: the branch's name, or the first seven
    /// characters of a detached `HEAD`'s commit, or `None` when neither
    /// is known.
    pub fn shown_name(&self) -> Option<String> {
        self.name.clone().or_else(|| {
            self.commit
                .as_deref()
                .map(|commit| commit.chars().take(7).collect())
        })
    }
}

/// What Git says of a folder: its repository's root and branch, and the
/// status of each item in the folder that is not clean, by file name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderStatus {
    /// The folder the repository's working tree starts in.
    pub root: PathBuf,
    /// Where the branch is.
    pub branch: GitBranch,
    /// The status of each item of the folder Git reported, by its file
    /// name; a folder has the strongest status of anything inside it.
    pub items: HashMap<OsString, GitStatus>,
}

impl FolderStatus {
    /// The status of the folder's item called `name`; `None` when clean.
    pub fn status_of(&self, name: &OsStr) -> Option<GitStatus> {
        self.items.get(name).copied()
    }
}

/// Cancels a running [`folder_status`].
#[derive(Debug, Clone, Default)]
pub struct GitCancel(Arc<AtomicBool>);

impl GitCancel {
    /// A token not yet cancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Stops the status it was given to; a running `git` is killed.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// True once [`GitCancel::cancel`] was called.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// The working tree's root of the Git repository `folder` is in: the
/// nearest folder, `folder` itself or one above it, that holds `.git`
/// (a folder, or the file a linked worktree or submodule has). The search
/// stops at the edge of `folder`'s mount and inside a `.git` folder, and
/// finds nothing on a network place. It reads the disk, so call it off
/// the GTK thread.
pub fn repository_of(folder: &Path) -> Option<PathBuf> {
    if !folder.is_absolute() {
        return None;
    }
    let start = drive_of(folder, true)?;
    if start.is_network() {
        return None;
    }
    for (depth, candidate) in folder.ancestors().enumerate() {
        if depth >= MAX_DEPTH || candidate.file_name() == Some(OsStr::new(".git")) {
            return None;
        }
        if depth > 0 && !drive_of(candidate, true).is_some_and(|drive| drive.is_on_same_mount(&start)) {
            return None;
        }
        let marker = candidate.join(".git");
        if std::fs::symlink_metadata(&marker).is_ok_and(|meta| meta.is_dir() || meta.is_file()) {
            return Some(candidate.to_path_buf());
        }
    }
    None
}

/// What Git says of `folder` and the items in it, or `None` when it is in
/// no repository, on a network place, `git` is missing, does not trust the
/// repository, fails, takes longer than [`TIME_LIMIT`], answers with more
/// than [`OUTPUT_LIMIT`] or `cancel` is cancelled. Runs `git` on this
/// thread, so call it off the GTK thread.
pub fn folder_status(folder: &Path, cancel: &GitCancel) -> Option<FolderStatus> {
    let root = repository_of(folder)?;
    folder_status_in(&root, folder, OsStr::new("git"), cancel)
}

/// [`folder_status`] of `folder` in the repository at `root`, asking the
/// program `git`.
fn folder_status_in(root: &Path, folder: &Path, git: &OsStr, cancel: &GitCancel) -> Option<FolderStatus> {
    if cancel.is_cancelled() {
        return None;
    }
    let inside = folder.strip_prefix(root).ok()?;
    let output = run_status(root, folder, git, cancel)?;
    let parsed = parse_porcelain(&output)?;
    Some(FolderStatus {
        root: root.to_path_buf(),
        branch: parsed.branch,
        items: items_in(&parsed.entries, inside),
    })
}

/// `git`, with an environment that keeps it to the repository at `root`,
/// run in `folder`.
fn git_command(root: &Path, folder: &Path, git: &OsStr) -> Command {
    let mut command = Command::new(git);
    for name in REPOSITORY_VARIABLES {
        command.env_remove(name);
    }
    // Git looks no higher than the repository found here.
    if let Some(parent) = root.parent() {
        command.env("GIT_CEILING_DIRECTORIES", parent);
    }
    command
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

/// The command that lists the filter drivers' settings, each after the
/// scope of the file it comes from.
fn filters_command(root: &Path, folder: &Path, git: &OsStr) -> Command {
    let mut command = git_command(root, folder, git);
    command.args([
        "--no-optional-locks",
        "config",
        "-z",
        "--show-scope",
        "--get-regexp",
        r"^filter\.",
    ]);
    command
}

/// The command that asks for `folder`'s status in the repository at
/// `root`, with each of `overrides` (`name=value`) given as `-c`.
fn status_command(root: &Path, folder: &Path, git: &OsStr, overrides: &[String]) -> Command {
    let mut command = git_command(root, folder, git);
    for setting in overrides {
        command.arg("-c").arg(setting);
    }
    command.args([
        "--no-optional-locks",
        "-c",
        "core.quotepath=false",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "status.showUntrackedFiles=normal",
        "status",
        "--porcelain=v2",
        "--branch",
        "--ignored=matching",
        "--untracked-files=normal",
        "--ignore-submodules=all",
        "-z",
        "--",
        ".",
    ]);
    command
}

/// The settings that empty every filter driver the repository's own
/// configuration names in `listing`, `git config -z --show-scope
/// --get-regexp '^filter\.'`'s answer, so `git status` starts none of its
/// programs; a driver only the user's (`global`) or the system's
/// configuration names is left alone. `None` for an answer that is not
/// one, for a driver whose name an override cannot carry exactly (not
/// UTF-8, or holding `=` or a line break), or for more than
/// [`MAX_FILTERS`] drivers.
fn emptied_filters(listing: &[u8]) -> Option<Vec<String>> {
    let mut records: Vec<&[u8]> = listing.split(|&byte| byte == 0).collect();
    if records.last().is_some_and(|last| last.is_empty()) {
        records.pop();
    }
    if !records.len().is_multiple_of(2) {
        return None;
    }
    let mut drivers: Vec<String> = Vec::new();
    for pair in records.chunks_exact(2) {
        let (scope, record) = (pair[0], pair[1]);
        if scope == b"global" || scope == b"system" {
            continue;
        }
        let key = record.split(|&byte| byte == b'\n').next().unwrap_or_default();
        // A name `-c` cannot carry exactly would give an override that
        // misses its driver: one that is not UTF-8, or holds the `=` that
        // ends the key or a line break, which a key cannot hold. Such a
        // repository, or a key that does not read as a driver's setting,
        // gives no status.
        let key = std::str::from_utf8(key).ok()?;
        let driver = key.strip_prefix("filter.")?.rsplit_once('.')?.0;
        if driver.contains(['=', '\n']) {
            return None;
        }
        // An empty name is a driver too: `filter=` selects it.
        if !drivers.iter().any(|known| known == driver) {
            drivers.push(driver.to_owned());
        }
    }
    if drivers.len() > MAX_FILTERS {
        return None;
    }
    let settings = drivers
        .iter()
        .flat_map(|driver| ["clean", "smudge", "process"].map(|key| format!("filter.{driver}.{key}=")));
    Some(settings.collect())
}

/// `git status`'s answer for `folder`, or `None` on any failure. Both
/// runs of `git` share [`TIME_LIMIT`].
fn run_status(root: &Path, folder: &Path, git: &OsStr, cancel: &GitCancel) -> Option<Vec<u8>> {
    let deadline = Instant::now() + TIME_LIMIT;
    // `git config` exits with 1 when no filter is named.
    let listing = run(filters_command(root, folder, git), deadline, cancel, Some(1))?;
    let overrides = emptied_filters(&listing)?;
    run(
        status_command(root, folder, git, &overrides),
        deadline,
        cancel,
        None,
    )
}

/// The answer of `command`, run until `deadline`, or `None` when it fails
/// (but an exit with `empty_on`'s code is an empty answer), runs out of
/// time, answers with more than [`OUTPUT_LIMIT`] or `cancel` is
/// cancelled.
fn run(
    mut command: Command,
    deadline: Instant,
    cancel: &GitCancel,
    empty_on: Option<i32>,
) -> Option<Vec<u8>> {
    if cancel.is_cancelled() {
        return None;
    }
    let mut child = command.spawn().ok()?;
    RUNS.fetch_add(1, Ordering::SeqCst);
    let stdout = child.stdout.take()?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut output = Vec::new();
        // One byte more than the limit tells an answer that is too long.
        let read = stdout
            .take(OUTPUT_LIMIT as u64 + 1)
            .read_to_end(&mut output)
            .map(|_| output);
        let _ = sender.send(read.ok());
    });
    let status = wait(&mut child, deadline, cancel)?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let output = receiver.recv_timeout(remaining).ok().flatten()?;
    if output.len() > OUTPUT_LIMIT {
        None
    } else if status.success() {
        Some(output)
    } else {
        (empty_on.is_some() && status.code() == empty_on).then(Vec::new)
    }
}

/// Waits for `child` until `deadline`: how it exited, or `None` once it
/// was killed because it ran out of time or `cancel` was cancelled.
fn wait(child: &mut Child, deadline: Instant, cancel: &GitCancel) -> Option<ExitStatus> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if cancel.is_cancelled() || Instant::now() >= deadline => break,
            Ok(None) => thread::sleep(POLL_INTERVAL),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

/// One entry of `git status`'s answer: a path from the repository's root
/// and what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StatusEntry {
    /// The path, from the working tree's root, as Git writes it; a folder
    /// Git reports whole ends in `/`.
    path: Vec<u8>,
    status: GitStatus,
}

/// `git status --porcelain=v2 --branch -z`'s answer, read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Porcelain {
    branch: GitBranch,
    entries: Vec<StatusEntry>,
}

/// Reads `output`, `git status --porcelain=v2 --branch -z`'s answer;
/// `None` for an answer that is not one.
fn parse_porcelain(output: &[u8]) -> Option<Porcelain> {
    let mut parsed = Porcelain::default();
    let mut records = output.split(|&byte| byte == 0);
    while let Some(record) = records.next() {
        if record.is_empty() {
            continue;
        }
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        match record[0] {
            b'#' => read_header(&text(record), &mut parsed.branch),
            b'1' => {
                let (code, path) = fields(record, 8)?;
                parsed.entries.push(StatusEntry {
                    path: path.to_vec(),
                    status: GitStatus::of_change(code),
                });
            }
            b'2' => {
                let (code, path) = fields(record, 9)?;
                // The path the item had before follows as a record of its
                // own; the item is no longer there.
                records.next()?;
                let status = match GitStatus::of_change(code) {
                    GitStatus::Modified => GitStatus::Renamed,
                    other => other,
                };
                parsed.entries.push(StatusEntry {
                    path: path.to_vec(),
                    status,
                });
            }
            b'u' => {
                let (_, path) = fields(record, 10)?;
                parsed.entries.push(StatusEntry {
                    path: path.to_vec(),
                    status: GitStatus::Conflicted,
                });
            }
            b'?' | b'!' => {
                let path = record.get(2..).filter(|path| !path.is_empty())?;
                let status = if record[0] == b'?' {
                    GitStatus::Untracked
                } else {
                    GitStatus::Ignored
                };
                parsed.entries.push(StatusEntry {
                    path: path.to_vec(),
                    status,
                });
            }
            _ => return None,
        }
    }
    Some(parsed)
}

/// The `XY` code and the path of a record whose path follows `skipped`
/// fields separated by single spaces; the path may hold spaces itself.
fn fields(record: &[u8], skipped: usize) -> Option<([u8; 2], &[u8])> {
    let mut parts = record.splitn(skipped + 1, |&byte| byte == b' ');
    parts.next()?;
    let code = parts.next()?;
    let code = [*code.first()?, *code.get(1)?];
    let path = parts.nth(skipped - 2)?;
    (!path.is_empty()).then_some((code, path))
}

/// Takes a `# branch.…` header line into `branch`; other headers are
/// skipped.
fn read_header(line: &str, branch: &mut GitBranch) {
    let Some((key, value)) = line.strip_prefix("# ").and_then(|line| line.split_once(' ')) else {
        return;
    };
    match key {
        "branch.oid" if value != "(initial)" => branch.commit = Some(value.to_owned()),
        "branch.head" if value != "(detached)" => branch.name = Some(value.to_owned()),
        "branch.ab" => {
            let mut counts = value.split(' ');
            let ahead = counts.next().and_then(|count| count.strip_prefix('+'));
            let behind = counts.next().and_then(|count| count.strip_prefix('-'));
            branch.ahead = ahead.and_then(|count| count.parse().ok()).unwrap_or(0);
            branch.behind = behind.and_then(|count| count.parse().ok()).unwrap_or(0);
        }
        _ => {}
    }
}

/// The status of each item of the folder `inside` the working tree (`""`
/// for its root), from `entries`: an entry in the folder gives its item
/// its own status, and one deeper down gives the folder it is in the
/// strongest status of the entries inside it. An ignored entry marks only
/// itself.
fn items_in(entries: &[StatusEntry], inside: &Path) -> HashMap<OsString, GitStatus> {
    let prefix: Vec<u8> = if inside.as_os_str().is_empty() {
        Vec::new()
    } else {
        let mut prefix = inside.as_os_str().as_bytes().to_vec();
        prefix.push(b'/');
        prefix
    };
    let mut items: HashMap<OsString, GitStatus> = HashMap::new();
    for entry in entries {
        let Some(rest) = entry.path.strip_prefix(prefix.as_slice()) else {
            continue;
        };
        let rest = rest.strip_suffix(b"/").unwrap_or(rest);
        let (name, is_deeper) = match rest.iter().position(|&byte| byte == b'/') {
            Some(slash) => (&rest[..slash], true),
            None => (rest, false),
        };
        if name.is_empty() || (is_deeper && entry.status == GitStatus::Ignored) {
            continue;
        }
        let slot = items
            .entry(OsString::from_vec(name.to_vec()))
            .or_insert(entry.status);
        *slot = (*slot).max(entry.status);
    }
    items
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// `records`, each ended by NUL, as `-z` writes them.
    fn z(records: &[&str]) -> Vec<u8> {
        records
            .iter()
            .flat_map(|record| record.bytes().chain([0]))
            .collect()
    }

    fn statuses(output: &[u8], inside: &str) -> Vec<(String, GitStatus)> {
        let parsed = parse_porcelain(output).expect("a porcelain answer");
        let mut items: Vec<_> = items_in(&parsed.entries, Path::new(inside))
            .into_iter()
            .map(|(name, status)| (name.to_string_lossy().into_owned(), status))
            .collect();
        items.sort();
        items
    }

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    fn changed(code: &str, path: &str) -> String {
        format!("1 {code} N... 100644 100644 100644 {HASH} {HASH} {path}")
    }

    #[test]
    fn each_kind_of_entry_reads_as_the_column_names_it() {
        let renamed = format!("2 R. N... 100644 100644 100644 {HASH} {HASH} R100 new name.txt");
        let conflicted = format!("u UU N... 100644 100644 100644 100644 {HASH} {HASH} {HASH} both.txt");
        let output = z(&[
            &changed(".M", "edited.txt"),
            &changed("M.", "staged.txt"),
            &changed("A.", "added.txt"),
            &changed("AM", "added then edited.txt"),
            &changed(".D", "gone.txt"),
            &changed(".T", "type changed"),
            &renamed,
            "old name.txt",
            &conflicted,
            "? new.txt",
            "! build/",
        ]);
        assert_eq!(
            statuses(&output, ""),
            [
                ("added then edited.txt".to_owned(), GitStatus::Added),
                ("added.txt".to_owned(), GitStatus::Added),
                ("both.txt".to_owned(), GitStatus::Conflicted),
                ("build".to_owned(), GitStatus::Ignored),
                ("edited.txt".to_owned(), GitStatus::Modified),
                ("gone.txt".to_owned(), GitStatus::Deleted),
                ("new name.txt".to_owned(), GitStatus::Renamed),
                ("new.txt".to_owned(), GitStatus::Untracked),
                ("staged.txt".to_owned(), GitStatus::Modified),
                ("type changed".to_owned(), GitStatus::Modified),
            ]
        );
    }

    #[test]
    fn the_branch_and_how_far_it_is_from_its_upstream_are_read() {
        let output = z(&[
            &format!("# branch.oid {HASH}"),
            "# branch.head feature/columns",
            "# branch.upstream origin/feature/columns",
            "# branch.ab +3 -12",
        ]);
        let branch = parse_porcelain(&output).expect("parsed").branch;
        assert_eq!(branch.name.as_deref(), Some("feature/columns"));
        assert_eq!((branch.ahead, branch.behind), (3, 12));
        assert_eq!(branch.shown_name().as_deref(), Some("feature/columns"));
    }

    #[test]
    fn a_detached_head_shows_its_short_commit_and_a_new_repository_nothing() {
        let detached = z(&[&format!("# branch.oid {HASH}"), "# branch.head (detached)"]);
        let branch = parse_porcelain(&detached).expect("parsed").branch;
        assert_eq!(branch.name, None);
        assert_eq!(branch.shown_name().as_deref(), Some("0123456"));
        let initial = z(&["# branch.oid (initial)", "# branch.head main"]);
        let branch = parse_porcelain(&initial).expect("parsed").branch;
        assert_eq!(
            (branch.commit.as_deref(), branch.shown_name().as_deref()),
            (None, Some("main"))
        );
    }

    #[test]
    fn names_with_spaces_newlines_and_other_bytes_are_kept_whole() {
        let odd = "line\nbreak and  spaces ünïcode \"quoted\".txt";
        let output = z(&[&changed(".M", odd), "? tab\there.txt"]);
        assert_eq!(
            statuses(&output, ""),
            [
                (odd.to_owned(), GitStatus::Modified),
                ("tab\there.txt".to_owned(), GitStatus::Untracked),
            ]
        );
        let mut raw = b"? not utf-8 \xff.bin".to_vec();
        raw.push(0);
        let parsed = parse_porcelain(&raw).expect("parsed");
        let items = items_in(&parsed.entries, Path::new(""));
        let name = OsString::from_vec(b"not utf-8 \xff.bin".to_vec());
        assert_eq!(items.get(&name), Some(&GitStatus::Untracked));
    }

    #[test]
    fn a_folder_takes_the_strongest_status_inside_it_but_not_an_ignored_one() {
        let output = z(&[
            &changed(".M", "src/lib.rs"),
            "? src/new.rs",
            &changed(".D", "docs/old.md"),
            "? docs/draft.md",
            "! src/generated.rs",
            "! target/",
            "! notes/private/",
            "? untracked/",
            &changed("UU", "other/deeper/file"),
        ]);
        assert_eq!(
            statuses(&output, ""),
            [
                ("docs".to_owned(), GitStatus::Deleted),
                ("other".to_owned(), GitStatus::Modified),
                ("src".to_owned(), GitStatus::Modified),
                ("target".to_owned(), GitStatus::Ignored),
                ("untracked".to_owned(), GitStatus::Untracked),
            ]
        );
    }

    #[test]
    fn only_the_items_of_the_folder_shown_are_reported() {
        let output = z(&[
            &changed(".M", "src/lib.rs"),
            &changed(".M", "src/window/mod.rs"),
            "? src/window/new.rs",
            "? srcfile.txt",
            "! src/window/target/",
        ]);
        assert_eq!(
            statuses(&output, "src"),
            [
                ("lib.rs".to_owned(), GitStatus::Modified),
                ("window".to_owned(), GitStatus::Modified)
            ]
        );
        assert_eq!(
            statuses(&output, "src/window"),
            [
                ("mod.rs".to_owned(), GitStatus::Modified),
                ("new.rs".to_owned(), GitStatus::Untracked),
                ("target".to_owned(), GitStatus::Ignored),
            ]
        );
    }

    #[test]
    fn an_answer_that_is_not_porcelain_is_refused() {
        assert_eq!(parse_porcelain(b"fatal: not a git repository\0"), None);
        assert_eq!(parse_porcelain(b"1 .M\0"), None);
        assert_eq!(parse_porcelain(b""), Some(Porcelain::default()));
    }

    /// A program at `path` that runs `script` with `sh`.
    fn fake_git(folder: &Path, script: &str) -> PathBuf {
        let path = folder.join("fake-git");
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("the script");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("executable");
        path
    }

    fn work_tree() -> tempfile::TempDir {
        let tree = tempfile::tempdir().expect("a temporary folder");
        fs::create_dir(tree.path().join(".git")).expect("a .git folder");
        tree
    }

    #[test]
    fn a_git_that_runs_too_long_is_stopped_at_the_time_limit() {
        let tree = work_tree();
        let git = fake_git(tree.path(), "sleep 30");
        let started = Instant::now();
        let status = folder_status_in(tree.path(), tree.path(), git.as_os_str(), &GitCancel::new());
        assert_eq!(status, None);
        assert!(started.elapsed() < TIME_LIMIT + Duration::from_secs(2));
    }

    #[test]
    fn a_cancelled_status_stops_git_at_once() {
        let tree = work_tree();
        let git = fake_git(tree.path(), "sleep 30");
        let cancel = GitCancel::new();
        let stopper = cancel.clone();
        let started = Instant::now();
        let waiter = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            stopper.cancel();
        });
        let status = folder_status_in(tree.path(), tree.path(), git.as_os_str(), &cancel);
        waiter.join().expect("the canceller");
        assert_eq!(status, None);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn an_answer_over_the_output_limit_gives_no_status() {
        let tree = work_tree();
        // 5 MiB of untracked-file records.
        let git = fake_git(
            tree.path(),
            "head -c 5242880 /dev/zero | tr '\\0' 'a' | fold -w 100 | sed 's/^/? /' | tr '\\n' '\\0'",
        );
        let status = folder_status_in(tree.path(), tree.path(), git.as_os_str(), &GitCancel::new());
        assert_eq!(status, None);
    }

    #[test]
    fn a_missing_or_failing_git_gives_no_status() {
        let tree = work_tree();
        let missing = tree.path().join("no-such-git");
        assert_eq!(
            folder_status_in(tree.path(), tree.path(), missing.as_os_str(), &GitCancel::new()),
            None
        );
        // Git refusing a repository it does not trust exits with 128.
        let distrusting = fake_git(
            tree.path(),
            "echo 'fatal: detected dubious ownership' >&2; exit 128",
        );
        assert_eq!(
            folder_status_in(
                tree.path(),
                tree.path(),
                distrusting.as_os_str(),
                &GitCancel::new()
            ),
            None
        );
    }

    #[test]
    fn the_repository_is_found_in_the_folder_or_above_it_but_not_inside_git() {
        let tree = work_tree();
        let deep = tree.path().join("a/b/c");
        fs::create_dir_all(&deep).expect("folders");
        assert_eq!(repository_of(&deep).as_deref(), Some(tree.path()));
        assert_eq!(repository_of(tree.path()).as_deref(), Some(tree.path()));
        assert_eq!(repository_of(&tree.path().join(".git")), None);
        let linked = tempfile::tempdir().expect("a temporary folder");
        fs::write(linked.path().join(".git"), "gitdir: /elsewhere\n").expect("a .git file");
        assert_eq!(repository_of(linked.path()).as_deref(), Some(linked.path()));
        assert_eq!(repository_of(Path::new("relative/folder")), None);
    }

    /// `git` itself, when it is installed, in a repository made here.
    #[test]
    fn a_real_repository_reports_its_branch_and_changes() {
        if Command::new("git").arg("--version").output().is_err() {
            eprintln!("git is not installed; skipped");
            return;
        }
        let tree = tempfile::tempdir().expect("a temporary folder");
        let root = tree.path();
        let git = |arguments: &[&str]| {
            let status = Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.invalid"])
                .args(["-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false"])
                .args(arguments)
                .current_dir(root)
                .env("HOME", root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("git runs");
            assert!(status.success(), "git {arguments:?}");
        };
        git(&["init", "-q"]);
        fs::write(root.join("kept.txt"), "one").expect("a file");
        fs::write(root.join("edited.txt"), "one").expect("a file");
        fs::write(root.join(".gitignore"), "build/\n").expect("a file");
        fs::create_dir(root.join("src")).expect("a folder");
        fs::write(root.join("src/lib.rs"), "one").expect("a file");
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "first"]);
        fs::write(root.join("edited.txt"), "two").expect("an edit");
        fs::write(root.join("src/lib.rs"), "two").expect("an edit");
        fs::write(root.join("new file.txt"), "new").expect("a new file");
        fs::create_dir(root.join("build")).expect("an ignored folder");
        fs::write(root.join("build/out"), "x").expect("an ignored file");
        let status = folder_status(root, &GitCancel::new()).expect("a status");
        assert_eq!(status.root, root);
        assert_eq!(status.branch.name.as_deref(), Some("main"));
        assert_eq!(
            status.status_of(OsStr::new("edited.txt")),
            Some(GitStatus::Modified)
        );
        assert_eq!(status.status_of(OsStr::new("src")), Some(GitStatus::Modified));
        assert_eq!(
            status.status_of(OsStr::new("new file.txt")),
            Some(GitStatus::Untracked)
        );
        assert_eq!(status.status_of(OsStr::new("build")), Some(GitStatus::Ignored));
        assert_eq!(status.status_of(OsStr::new("kept.txt")), None);
        let inner = folder_status(&root.join("src"), &GitCancel::new()).expect("a status");
        assert_eq!(inner.status_of(OsStr::new("lib.rs")), Some(GitStatus::Modified));
        assert_eq!(inner.items.len(), 1);
    }

    /// A repository whose configuration names a file system monitor and
    /// filter programs, which `git status` would start for a changed file,
    /// never gets one started.
    #[test]
    fn a_repositorys_own_programs_are_never_started() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let tree = tempfile::tempdir().expect("a temporary folder");
        let root = tree.path();
        let git = |arguments: &[&str]| {
            let status = Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.invalid"])
                .args(["-c", "commit.gpgsign=false"])
                .args(arguments)
                .current_dir(root)
                .env("HOME", root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("git runs");
            assert!(status.success(), "git {arguments:?}");
        };
        git(&["init", "-q"]);
        fs::write(root.join("file.txt"), "same").expect("a file");
        git(&["add", "file.txt"]);
        git(&["commit", "-q", "-m", "first"]);
        let marker = root.join("ran");
        let program = root.join(".git/program");
        fs::write(
            &program,
            format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display()),
        )
        .expect("a program");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("executable");
        let config = root.join(".git/config");
        let mut text = fs::read_to_string(&config).expect("the configuration");
        let program = program.display();
        let _ = write!(
            text,
            "[core]\n\tfsmonitor = {program}\n\
             [filter \"evil\"]\n\tclean = {program}\n\tprocess = {program}\n\trequired = true\n\
             [filter \"a.b\"]\n\tclean = {program}\n"
        );
        fs::write(&config, text).expect("the configuration");
        fs::write(root.join(".gitattributes"), "* filter=evil\n").expect("attributes");
        fs::write(root.join(".git/info/attributes"), "file.txt filter=a.b\n").expect("attributes");
        // The same size and a new time: Git must read the file again.
        let file = fs::File::options()
            .write(true)
            .open(root.join("file.txt"))
            .expect("the file");
        file.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(86_400))
            .expect("a new time");
        let status = folder_status(root, &GitCancel::new());
        assert!(!marker.exists(), "git started the repository's own program");
        assert!(status.is_some(), "the status is still read");
    }

    /// A repository with a tracked file whose time changed, which
    /// `.git/info/attributes` sends through a filter driver named `driver`
    /// (raw bytes) that its own `.git/config` defines; the driver's
    /// program creates the returned marker if it ever runs. `None` where
    /// git is not installed.
    fn repository_with_filter(driver: &[u8]) -> Option<(tempfile::TempDir, PathBuf)> {
        Command::new("git").arg("--version").output().ok()?;
        let tree = tempfile::tempdir().expect("a temporary folder");
        let root = tree.path().to_path_buf();
        let git = |arguments: &[&str]| {
            let status = Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.invalid"])
                .args(["-c", "commit.gpgsign=false"])
                .args(arguments)
                .current_dir(&root)
                .env("HOME", &root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("git runs");
            assert!(status.success(), "git {arguments:?}");
        };
        git(&["init", "-q"]);
        fs::write(root.join("file.txt"), "same").expect("a file");
        git(&["add", "file.txt"]);
        git(&["commit", "-q", "-m", "first"]);
        let marker = root.join("ran");
        let program = root.join(".git/program");
        fs::write(
            &program,
            format!("#!/bin/sh\ntouch '{}'\ncat\n", marker.display()),
        )
        .expect("a program");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("executable");
        let config_path = root.join(".git/config");
        let mut config = fs::read(&config_path).expect("the configuration");
        config.extend_from_slice(b"[filter \"");
        config.extend_from_slice(driver);
        config.extend_from_slice(
            format!("\"]\n\tclean = {0}\n\tprocess = {0}\n", program.display()).as_bytes(),
        );
        fs::write(&config_path, config).expect("the configuration");
        let mut attributes = b"file.txt filter=".to_vec();
        attributes.extend_from_slice(driver);
        attributes.push(b'\n');
        fs::write(root.join(".git/info/attributes"), attributes).expect("attributes");
        // The same size and a new time: Git must read the file again.
        let file = fs::File::options()
            .write(true)
            .open(root.join("file.txt"))
            .expect("the file");
        file.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(86_400))
            .expect("a new time");
        Some((tree, marker))
    }

    /// Filter drivers whose names `-c` cannot name (an `=`, which ends the
    /// key, or bytes that are not UTF-8) give no status rather than an
    /// override that misses them; their programs never run.
    #[test]
    fn a_filter_driver_no_override_can_name_never_runs() {
        for driver in [&b"a=b"[..], b"bad\xffname"] {
            let Some((tree, marker)) = repository_with_filter(driver) else {
                return;
            };
            let status = folder_status(tree.path(), &GitCancel::new());
            assert!(!marker.exists(), "git started the program of {driver:?}");
            assert_eq!(status, None, "{driver:?}");
        }
    }

    /// A driver with an empty name, which `filter=` in the attributes
    /// selects, is emptied like any other.
    #[test]
    fn a_filter_driver_with_an_empty_name_never_runs() {
        let Some((tree, marker)) = repository_with_filter(b"") else {
            return;
        };
        let status = folder_status(tree.path(), &GitCancel::new());
        assert!(
            !marker.exists(),
            "git started the program of the driver named \"\""
        );
        assert!(status.is_some(), "the status is still read");
    }

    #[test]
    fn a_driver_name_no_override_can_name_refuses_the_listing() {
        for driver in [&b"a=b"[..], b"bad\xffname", b"line\nbreak"] {
            let mut record = b"filter.".to_vec();
            record.extend_from_slice(driver);
            record.extend_from_slice(b".clean\nprogram");
            let mut listing = b"local\0".to_vec();
            listing.extend_from_slice(&record);
            listing.push(0);
            assert_eq!(emptied_filters(&listing), None, "{driver:?}");
        }
    }

    #[test]
    fn every_filter_driver_the_repository_names_is_emptied_and_the_users_kept() {
        let listing = z(&[
            "global",
            "filter.lfs.clean\ngit-lfs clean -- %f",
            "global",
            "filter.lfs.required\ntrue",
            "system",
            "filter.system.clean\nprogram",
            "local",
            "filter.evil.clean\nprogram",
            "worktree",
            "filter.a.b.process\nprogram",
            "local",
            "filter.evil.required\ntrue",
        ]);
        assert_eq!(
            emptied_filters(&listing).expect("a few drivers"),
            [
                "filter.evil.clean=",
                "filter.evil.smudge=",
                "filter.evil.process=",
                "filter.a.b.clean=",
                "filter.a.b.smudge=",
                "filter.a.b.process=",
            ]
        );
        assert_eq!(emptied_filters(b""), Some(Vec::new()));
        assert_eq!(emptied_filters(&z(&["local"])), None);
        let many: Vec<String> = (0..=MAX_FILTERS)
            .flat_map(|n| ["local".to_owned(), format!("filter.f{n}.clean\nx")])
            .collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(emptied_filters(&z(&many)), None);
    }
}
