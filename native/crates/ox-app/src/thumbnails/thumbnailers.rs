// SPDX-License-Identifier: AGPL-3.0-only
//! The thumbnailers the desktop installs, `thumbnailers/*.thumbnailer` in
//! the user's data folder and the system ones (GNOME's convention, which
//! Files reads): one program each, with the MIME types it makes pictures
//! of. They are the only way to a preview of types neither the
//! thumbnailer service nor gdk-pixbuf knows, such as Unity asset bundles,
//! spreadsheets, and videos on a session without tumbler.
//!
//! [`super::make_thumbnail`] asks them after the service: a forked program
//! costs more than gdk-pixbuf decoding a picture in the app, so a picture
//! the app reads is decoded there, and only one it cannot read (a type
//! without a gdk-pixbuf loader) or one of another kind comes here. The
//! user's `org.gnome.desktop.thumbnailers` settings are honoured, as Files
//! honours them: `disable` names MIME types no program is started for, and
//! `disable-all` turns every one of them off. An entry whose `TryExec`
//! program this computer lacks is skipped too, failing on every item
//! otherwise.
//!
//! The program reads a file the user may have downloaded from anywhere,
//! with a parser of its own, so it runs in a bubblewrap sandbox, as Files
//! runs it ([`Sandbox`]): no network and no session bus, the system's
//! programs and libraries read-only, the item alone of the user's files,
//! and a private folder for its picture, which is also its home: an
//! empty one each run, so nothing it reads or keeps there outlives the
//! item. A program installed outside the system's folders, in `/opt` or
//! an unpacked app bundle, sees the folder it was installed in, and on
//! NixOS the store every program lives in. A computer without bubblewrap,
//! or where it cannot make its namespaces, starts none of these programs
//! at all; the service and the app's own decoding still preview what
//! they know.
//!
//! A thumbnailer writes a plain PNG, without the keys that keep a
//! thumbnail valid; the app reads it with care (it was made from an
//! untrusted file) and writes it into the shared cache itself, as Files
//! does, through [`super::writer`].

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use gtk::gdk_pixbuf::Pixbuf;
use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::entry::ThumbnailFlavor;
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::process::{kill_process_group, pidfd_open, Pid, PidfdFlags, Resource, Signal};

use super::writer::{self, Source};

pub(crate) mod documents;

/// The group every thumbnailer file keeps its keys in.
const GROUP: &str = "Thumbnailer Entry";

/// The folder of the `.thumbnailer` files in each data folder.
const FOLDER: &str = "thumbnailers";

/// The largest entry read; a real one names a command and a page of types.
const ENTRY_SIZE_LIMIT: u64 = 64 * 1024;

/// How long a thumbnailer may run before it is killed: a video needs a
/// while, an unresponsive program must not hold a slot for ever.
const TIMEOUT: Duration = Duration::from_secs(30);

/// The most data memory a thumbnailer may use: a frame of an 8K video
/// many times over, far more than a thumbnail needs, and still a fraction
/// of a computer's memory.
const MEMORY_LIMIT: u64 = 2 * 1024 * 1024 * 1024;

/// The largest file a thumbnailer may write: twice the largest picture
/// read back from it ([`OUTPUT_SIZE_LIMIT`]).
const FILE_SIZE_LIMIT: u64 = 2 * OUTPUT_SIZE_LIMIT;

/// How much lower a thumbnailer's priority is than the app's, so making
/// previews never slows the window down.
const NICENESS: i32 = 10;

/// The most processor time, in seconds, any one of a thumbnailer's
/// processes may use: twice its [`TIMEOUT`], so a program working on a
/// few processors at once still finishes a long video.
const CPU_SECONDS: u64 = 60;

/// How many processes and threads a thumbnailer may start, besides those
/// its user already runs (`prlimit --nproc` counts every one of the
/// user's), and the most its scope may hold ([`Limits::Scope`]): a video
/// decoder's threads, not a program forking without end.
const TASKS: u64 = 64;

/// The share of one processor the processes of a thumbnailer's scope may
/// use together.
const CPU_QUOTA: &str = "100%";

/// How long a running thumbnailer is left alone before its request's
/// cancellation and the timeout are looked at again.
const POLL: Duration = Duration::from_millis(50);

/// The start of the name of the private folder a thumbnailer writes its
/// picture in; eight hexadecimal digits follow.
const WORKSPACE: &str = "openxplorer-thumbnailer-";

/// Where the sandbox shows the private folder to the program.
const INSIDE: &str = "/tmp";

/// The name the item has inside the sandbox, before its extension.
const INPUT: &str = "openxplorer-item";

/// The name of the picture the program writes.
const OUTPUT: &str = "openxplorer-thumbnail.png";

/// The largest picture read back from a thumbnailer; a thumbnail is a few
/// hundred pixels square.
const OUTPUT_SIZE_LIMIT: u64 = 32 * 1024 * 1024;

/// The longest side of a thumbnailer's picture the app decodes.
const OUTPUT_SIDE_LIMIT: u32 = 16_384;

/// The most pixels of a thumbnailer's picture the app decodes: a frame of
/// an 8K video, which a program that ignores `%s` may hand back. A small
/// PNG may declare far more, and gdk-pixbuf would allocate them all.
const OUTPUT_PIXEL_LIMIT: u64 = 7680 * 4320;

/// The start of every PNG file.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The chunks of a thumbnailer's PNG the app keeps: those that draw the
/// picture. The others, text and color profiles among them, may hold
/// compressed data that libpng would expand without the pixel limit.
const DRAWN_CHUNKS: [&[u8; 4]; 5] = [b"IHDR", b"PLTE", b"tRNS", b"IDAT", b"IEND"];

/// The `PATH` a thumbnailer runs with.
const PROGRAM_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// The system folders every program needs, shown read-only in the
/// sandbox: each is a folder of its own, or a link into `/usr`.
const SYSTEM_FOLDERS: [&str; 5] = ["/bin", "/sbin", "/lib", "/lib32", "/lib64"];

/// The system files and folders a program may need besides `/usr`, shown
/// read-only when this computer has them: the linker's cache, Debian's
/// alternatives, the fonts, and NixOS's store, system and graphics
/// drivers, where every program and library lives instead of `/usr`
/// (as nixpkgs's `bubblewrap-paths.patch` shows them to GNOME's
/// thumbnailers).
const SYSTEM_EXTRAS: [&str; 7] = [
    "/etc/ld.so.cache",
    "/etc/alternatives",
    "/etc/fonts",
    "/var/cache/fontconfig",
    "/nix/store",
    "/run/current-system",
    "/run/opengl-driver",
];

/// The folders of [`SYSTEM_EXTRAS`] a program may be installed in, which
/// need no folder of its own in the sandbox.
const SYSTEM_PROGRAM_FOLDERS: [&str; 3] = ["/nix/store", "/run/current-system", "/run/opengl-driver"];

/// GNOME's settings for the desktop's thumbnailers, which Files honours:
/// the MIME types no external thumbnailer is started for, and the switch
/// that turns every one of them off.
const DISABLE_SCHEMA: &str = "org.gnome.desktop.thumbnailers";
const DISABLE_KEY: &str = "disable";
const DISABLE_ALL_KEY: &str = "disable-all";

/// The desktop's thumbnailers, read once per run by [`installed`], which a
/// worker thread may also read.
static INSTALLED: OnceLock<Arc<Catalogue>> = OnceLock::new();

/// What a thumbnail is made of: the item, its type and time, and where the
/// cache expects the picture.
#[derive(Debug, Clone)]
pub(super) struct Job {
    /// The cache folder, [`glib::user_cache_dir`].
    pub cache_dir: PathBuf,
    /// The item's URI, as the thumbnail names it.
    pub uri: String,
    /// Its content type, which picks the thumbnailer.
    pub content_type: String,
    /// Its modification time in seconds, which keeps the thumbnail valid.
    pub modified: u64,
    /// The size of the thumbnail wanted.
    pub flavor: ThumbnailFlavor,
    /// Its size in bytes, when known, which keeps the thumbnail valid too.
    pub size: Option<u64>,
    /// The edge it is shown at, in device pixels ([`Source::shown`]).
    pub shown: i32,
}

/// Why a thumbnailer made no thumbnail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NotMade {
    /// No program of the desktop's makes the type, or none can run here:
    /// one installed later may.
    NoProgram,
    /// The program ran to its end and left no picture worth showing: the
    /// file is one it cannot read, and is not given to it again until it
    /// changes, as GNOME's thumbnailer factory does.
    Failed,
    /// The program was stopped (the request was dropped, or it outlasted
    /// its time), or the cache could not be written: it may be tried again.
    Interrupted,
}

/// What the user turned external thumbnailers off for in
/// `org.gnome.desktop.thumbnailers`, read for each request so that a
/// change takes effect at once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Disabled {
    /// The MIME types `disable` names no program is started for.
    pub types: Vec<String>,
    /// `disable-all` is set: no program is started for any type.
    pub all: bool,
}

impl Disabled {
    /// What this session's settings turn off. A session without the
    /// schema turns none off.
    pub(super) fn of_session() -> Self {
        let Some(schema) =
            gio::SettingsSchemaSource::default().and_then(|source| source.lookup(DISABLE_SCHEMA, true))
        else {
            return Self::default();
        };
        let settings = gio::Settings::new(DISABLE_SCHEMA);
        let types = if schema.has_key(DISABLE_KEY) {
            settings
                .strv(DISABLE_KEY)
                .iter()
                .map(ToString::to_string)
                .collect()
        } else {
            Vec::new()
        };
        let all = schema.has_key(DISABLE_ALL_KEY) && settings.boolean(DISABLE_ALL_KEY);
        Self { types, all }
    }

    /// Whether no program may be started for `content_type`: `disable`
    /// names types, and a type it names takes the kinds of it along, as an
    /// entry naming a parent type does.
    pub(super) fn covers(&self, content_type: &str) -> bool {
        self.all || self.types.iter().any(|declared| covers(content_type, declared))
    }
}

/// The thumbnailers a desktop offers, and the ones its user turned off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Catalogue {
    /// The thumbnailers installed, in the order they are tried.
    thumbnailers: Vec<Thumbnailer>,
    /// What the user turned off.
    disabled: Disabled,
    /// How the programs run; `None` runs none.
    sandbox: Option<Sandbox>,
}

impl Catalogue {
    /// Whether its programs run with their memory limited, by a systemd
    /// scope or `prlimit`, so a picture too large for the app to decode
    /// may be handed to one ([`Limits::limit_memory`]). A test's own
    /// programs count as limited.
    pub(super) fn limits_memory(&self) -> bool {
        match &self.sandbox {
            Some(Sandbox::Bubblewrap { limits, .. }) => limits.limit_memory(),
            #[cfg(test)]
            Some(Sandbox::Off) => true,
            None => false,
        }
    }

    /// The thumbnailers the data folders `folders` hold, run in the
    /// sandbox `sandbox` finds: one without a working sandbox keeps none,
    /// and the sandbox is looked for only when there is a program to run
    /// in it.
    fn of(folders: &[PathBuf], sandbox: impl FnOnce() -> Option<Sandbox>) -> Self {
        let mut thumbnailers = read(folders);
        let sandbox = if thumbnailers.is_empty() { None } else { sandbox() };
        if sandbox.is_none() {
            thumbnailers.clear();
        }
        Self {
            thumbnailers,
            disabled: Disabled::default(),
            sandbox,
        }
    }

    /// The thumbnailers of a test, which read no folder of the desktop's
    /// and run without the sandbox, so a test's program sees its files.
    #[cfg(test)]
    pub(super) fn for_test(thumbnailers: Vec<Thumbnailer>) -> Self {
        Self {
            thumbnailers,
            disabled: Disabled::default(),
            sandbox: Some(Sandbox::Off),
        }
    }

    /// These thumbnailers with what `disabled` turns off.
    pub(super) fn with_disabled(&self, disabled: Disabled) -> Self {
        Self {
            disabled,
            ..self.clone()
        }
    }

    /// The thumbnailer that makes `content_type`, unless the user turned
    /// external thumbnailers off for the type or for every type.
    fn for_type(&self, content_type: &str) -> Option<&Thumbnailer> {
        if self.disabled.covers(content_type) {
            return None;
        }
        self.thumbnailers
            .iter()
            .find(|thumbnailer| thumbnailer.handles(content_type))
    }
}

/// One `.thumbnailer` file: what it makes thumbnails of and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Thumbnailer {
    /// The `Exec` line, split into words, with `%i`, `%u`, `%o` and `%s`
    /// still to be replaced.
    command: Vec<String>,
    /// The MIME types it makes thumbnails of.
    types: Vec<String>,
}

impl Thumbnailer {
    /// The thumbnailer a test needs, without a `.thumbnailer` file of the
    /// desktop's: `command` as `Exec` would be split, and the types it
    /// takes.
    #[cfg(test)]
    pub(super) fn for_test(command: &[&str], types: &[&str]) -> Self {
        Self {
            command: command.iter().map(|word| (*word).to_owned()).collect(),
            types: types.iter().map(|mime| (*mime).to_owned()).collect(),
        }
    }

    /// The thumbnailer the entry `text` describes, or `None` when it is not
    /// a usable one: a file of another kind, an entry naming no command or
    /// no type, or one whose `TryExec` program this computer lacks. Blocks.
    fn parse(text: &str) -> Option<Self> {
        let entry = glib::KeyFile::new();
        entry.load_from_data(text, glib::KeyFileFlags::NONE).ok()?;
        // An entry whose program is not installed only says what another
        // desktop can make; asking it would fail on every item.
        if let Ok(program) = entry.string(GROUP, "TryExec") {
            if !installed_program(&program) {
                return None;
            }
        }
        let exec = entry.string(GROUP, "Exec").ok()?;
        let command: Vec<String> = glib::shell_parse_argv(exec.as_str())
            .ok()?
            .into_iter()
            .map(|word| word.into_string().ok())
            .collect::<Option<_>>()?;
        if command.is_empty() {
            return None;
        }
        // The list ends with a `;` and real entries pad it with spaces.
        let types: Vec<String> = entry
            .string(GROUP, "MimeType")
            .ok()?
            .split(';')
            .map(str::trim)
            .filter(|mime| !mime.is_empty())
            .map(str::to_owned)
            .collect();
        if types.is_empty() {
            return None;
        }
        Some(Self { command, types })
    }

    /// Whether this thumbnailer makes thumbnails of `content_type`, a type
    /// of its own or a kind of one (`image/x-cbz` of an entry naming
    /// only a parent): GIO's type hierarchy decides, as Files lets it.
    fn handles(&self, content_type: &str) -> bool {
        self.types.iter().any(|declared| covers(content_type, declared))
    }

    /// The command to run for the file at `path` (also named by `uri`),
    /// writing its picture to `output` with `pixels` as its longest edge.
    ///
    /// Both paths are handed over as the bytes the system knows them by: a
    /// file whose name is no UTF-8 still has a thumbnail made of it.
    fn command(&self, path: &Path, uri: &str, output: &Path, pixels: i32) -> Vec<OsString> {
        let pixels = pixels.to_string();
        let values = [
            (b'i', path.as_os_str()),
            (b'u', OsStr::new(uri)),
            (b'o', output.as_os_str()),
            (b's', OsStr::new(pixels.as_str())),
        ];
        self.command.iter().map(|word| expand(word, &values)).collect()
    }
}

/// Reads `bytes` as a `.thumbnailer` entry and builds its command, and as
/// a thumbnailer's picture, for the fuzz targets.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_thumbnailer(bytes: &[u8]) {
    if let Some(thumbnailer) = std::str::from_utf8(bytes).ok().and_then(Thumbnailer::parse) {
        let _ = thumbnailer.handles("image/png");
        let _ = thumbnailer.command(
            Path::new("/home/alex/Pictures/100% done %u.png"),
            "file:///home/alex/Pictures/100%25%20done%20%25u.png",
            Path::new("/tmp/openxplorer-thumbnail.png"),
            256,
        );
    }
    let _ = drawn_png(bytes);
}

/// Whether `declared` names `content_type`, itself or a kind of it.
fn covers(content_type: &str, declared: &str) -> bool {
    declared == content_type
        || gio::content_type_is_mime_type(content_type, declared)
        || gio::content_type_is_a(content_type, declared)
}

/// `word` with each `%i`, `%u`, `%o` and `%s` replaced by the value
/// `values` names, in one pass: a path that itself holds one of them is
/// taken as it is, and a `%` before another letter stays one.
fn expand(word: &str, values: &[(u8, &OsStr)]) -> OsString {
    let mut expanded = Vec::with_capacity(word.len());
    let mut rest = word.as_bytes();
    while let Some(percent) = rest.iter().position(|byte| *byte == b'%') {
        expanded.extend_from_slice(&rest[..percent]);
        let after = &rest[percent + 1..];
        let value = after
            .first()
            .and_then(|letter| values.iter().find(|(replaced, _)| replaced == letter));
        if let Some((_, value)) = value {
            expanded.extend_from_slice(value.as_bytes());
            rest = &after[1..];
        } else {
            expanded.push(b'%');
            rest = after;
        }
    }
    expanded.extend_from_slice(rest);
    OsString::from_vec(expanded)
}

/// The thumbnailers this desktop installs, read the first time a
/// thumbnail has to be made and once per run (`thumbnailers/` holds a
/// handful of small files); what the user turns off is not kept here but
/// read for each request ([`Disabled::of_session`]).
pub(super) fn installed() -> Arc<Catalogue> {
    Arc::clone(INSTALLED.get_or_init(|| Arc::new(session_catalogue())))
}

/// The desktop's thumbnailers, in the sandbox this computer offers.
#[cfg(not(test))]
fn session_catalogue() -> Catalogue {
    let mut folders = vec![glib::user_data_dir()];
    folders.extend(glib::system_data_dirs());
    Catalogue::of(&folders, Sandbox::find)
}

/// None in a test: a window test never starts the programs of the
/// computer it runs on, whose thumbnailers differ from one to the next.
#[cfg(test)]
fn session_catalogue() -> Catalogue {
    Catalogue::for_test(Vec::new())
}

/// The thumbnailers the data folders `folders` hold, the user's folders
/// before the system ones and each folder's files by name, which is the
/// order Files tries them in.
fn read(folders: &[PathBuf]) -> Vec<Thumbnailer> {
    let mut thumbnailers = Vec::new();
    for folder in folders {
        for file in entries(&folder.join(FOLDER)) {
            let Some(text) = read_entry(&file) else {
                continue;
            };
            if let Some(thumbnailer) = Thumbnailer::parse(&text) {
                thumbnailers.push(thumbnailer);
            }
        }
    }
    thumbnailers
}

/// The text of the entry at `path`, or `None` when it is missing, of
/// another kind, or too large to be one.
fn read_entry(path: &Path) -> Option<String> {
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > ENTRY_SIZE_LIMIT {
        return None;
    }
    fs::read_to_string(path).ok()
}

/// The `.thumbnailer` files of `folder` by name; an absent folder holds
/// none.
fn entries(folder: &Path) -> Vec<PathBuf> {
    let Ok(read) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = read
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "thumbnailer")
        })
        .collect();
    files.sort();
    files
}

/// Whether the program an entry names is installed: a path is checked
/// directly, a bare name looked for in `PATH`.
fn installed_program(program: &str) -> bool {
    if program.contains('/') {
        let Ok(metadata) = fs::metadata(program) else {
            return false;
        };
        return metadata.is_file() && metadata.permissions().mode() & 0o111 != 0;
    }
    glib::find_program_in_path(program).is_some()
}

/// Makes the thumbnail of `job` with the thumbnailer of `catalogue` that
/// makes its type, and writes it into the cache as the Thumbnail Managing
/// Standard asks; `None` when none makes the type, the user turned them
/// off for it, it failed, or the request was cancelled. Blocks: run it off
/// the main thread.
#[cfg(test)]
pub(super) fn write_thumbnail(
    job: &Job,
    catalogue: &Catalogue,
    cancellation: &gio::Cancellable,
) -> Option<PathBuf> {
    make_thumbnail(job, catalogue, cancellation)
        .ok()
        .and_then(|made| made.path)
}

/// Makes the thumbnail of `job` as [`write_thumbnail`] does: the
/// thumbnail and its picture, or why there is none. Blocks.
pub(super) fn make_thumbnail(
    job: &Job,
    catalogue: &Catalogue,
    cancellation: &gio::Cancellable,
) -> Result<writer::Made, NotMade> {
    let thumbnailer = catalogue.for_type(&job.content_type).ok_or(NotMade::NoProgram)?;
    let sandbox = catalogue.sandbox.as_ref().ok_or(NotMade::NoProgram)?;
    // A thumbnailer takes a file of this computer, its `%i` being a path: a
    // file on a share, a phone or in an archive is left to the service.
    let path = gio::File::for_uri(&job.uri).path().ok_or(NotMade::NoProgram)?;
    // The program writes its picture in a private folder of its own, never
    // in the cache: the app copies a good picture there itself.
    let workspace = Workspace::new().ok_or(NotMade::Interrupted)?;
    let pixels = job.flavor.pixels();
    let command = sandbox.command(thumbnailer, &path, workspace.path(), pixels);
    super::trace::event("thumbnailer", &job.uri);
    // One that failed on its own may still have written a good picture, so
    // the picture alone decides; a stopped one left none worth reading.
    run_with(&command, sandbox.needs_runtime_dir(), cancellation).ok_or(NotMade::Interrupted)?;
    let picture = read_picture(&workspace.path().join(OUTPUT), pixels);
    drop(workspace);
    if cancellation.is_cancelled() {
        return Err(NotMade::Interrupted);
    }
    let picture = picture.ok_or(NotMade::Failed)?;
    let source = Source {
        uri: job.uri.clone(),
        modified: job.modified,
        size: job.size,
        mime_type: Some(job.content_type.clone()),
        shown: job.shown,
    };
    // Nothing follows this program, so why the cache refused the picture is
    // of no use here: no thumbnail was made.
    writer::save_thumbnail(&job.cache_dir, &source, job.flavor, &picture).map_err(|_| NotMade::Interrupted)
}

/// The poppler program that draws a PDF's pages for the Preview pane.
const PDF_PROGRAM: &str = "pdftoppm";

/// The name of the pages [`PDF_PROGRAM`] writes in its folder, before
/// each page's number.
const PDF_PAGE: &str = "page";

/// How many times its width a PDF page drawn may be tall: a taller page
/// (a long receipt, or a page made to exhaust memory) is cut there.
const PDF_PAGE_ASPECT_LIMIT: i32 = 4;

/// The sandbox the Preview pane draws PDF pages in, looked for once per
/// run: `None` when bubblewrap or poppler's `pdftoppm` is missing, or
/// cannot run here, so no page is drawn outside a sandbox.
static PDF_SANDBOX: OnceLock<Option<Sandbox>> = OnceLock::new();

/// The pages `first` to `last` of the local PDF at `path`, drawn
/// `width` pixels wide and at most [`PDF_PAGE_ASPECT_LIMIT`] times as tall
/// by poppler's `pdftoppm` in the thumbnailers' sandbox ([`Sandbox`]: no
/// network, no session bus, the PDF alone of the user's files, within the
/// thumbnailers' memory, file-size, processor and time limits) and read
/// back with the care a thumbnailer's picture is ([`read_picture`]). Fewer pages than asked for means the document
/// ended; `None` when none could be drawn, nothing draws PDFs here, or
/// `cancellation` was cancelled. Blocks: run it off the main thread.
pub(crate) fn pdf_pages(
    path: &Path,
    first: u32,
    last: u32,
    width: i32,
    cancellation: &gio::Cancellable,
) -> Option<Vec<Pixbuf>> {
    let sandbox = PDF_SANDBOX.get_or_init(pdf_sandbox).as_ref()?;
    pdf_pages_in(sandbox, path, first, last, width, cancellation)
}

/// [`pdf_pages`] in `sandbox`.
fn pdf_pages_in(
    sandbox: &Sandbox,
    path: &Path,
    first: u32,
    last: u32,
    width: i32,
    cancellation: &gio::Cancellable,
) -> Option<Vec<Pixbuf>> {
    let workspace = Workspace::new()?;
    let output = format!("{INSIDE}/{PDF_PAGE}");
    let tallest = width.saturating_mul(PDF_PAGE_ASPECT_LIMIT).to_string();
    let (first, last, width) = (first.to_string(), last.to_string(), width.to_string());
    let words = [
        PDF_PROGRAM,
        "-png",
        "-f",
        &first,
        "-l",
        &last,
        "-scale-to-x",
        &width,
        "-scale-to-y",
        "-1",
        "-H",
        &tallest,
        "%i",
        &output,
    ];
    let program = Thumbnailer {
        command: words.iter().map(|word| (*word).to_owned()).collect(),
        types: Vec::new(),
    };
    let command = sandbox.command(&program, path, workspace.path(), 0);
    run_with(&command, sandbox.needs_runtime_dir(), cancellation)?;
    // pdftoppm names each page `page-7.png`, its number padded with zeros
    // to the width of the last page's.
    let mut pages: Vec<(u32, PathBuf)> = fs::read_dir(workspace.path())
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let number = name
                .strip_prefix(PDF_PAGE)?
                .strip_prefix('-')?
                .strip_suffix(".png")?
                .parse()
                .ok()?;
            Some((number, entry.path()))
        })
        .collect();
    pages.sort_unstable();
    let edge = i32::try_from(OUTPUT_SIDE_LIMIT).unwrap_or(i32::MAX);
    let pictures: Vec<Pixbuf> = pages
        .iter()
        .map_while(|(_, page)| read_picture(page, edge))
        .collect();
    drop(workspace);
    (!pictures.is_empty() && !cancellation.is_cancelled()).then_some(pictures)
}

/// The sandbox PDF pages are drawn in, when this computer has `pdftoppm`.
#[cfg(not(test))]
fn pdf_sandbox() -> Option<Sandbox> {
    installed_program(PDF_PROGRAM).then(Sandbox::find).flatten()
}

/// None in a test, which never starts the programs of the computer it
/// runs on.
#[cfg(test)]
fn pdf_sandbox() -> Option<Sandbox> {
    None
}

/// How a desktop thumbnailer is run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Sandbox {
    /// In bubblewrap, as Files runs them.
    Bubblewrap {
        /// bubblewrap itself.
        program: PathBuf,
        /// Whether the sandbox has a `/proc` of its own, which a container
        /// may refuse to mount; without one it is tighter still, and only
        /// a program that needs it fails.
        proc: bool,
        /// How the program's resources are limited.
        limits: Limits,
    },
    /// Without a sandbox: only a test's own program, which must see the
    /// files of its test.
    #[cfg(test)]
    Off,
}

impl Sandbox {
    /// The bubblewrap of this computer, if it is installed and can make
    /// the sandbox here: it is tried with `true`, since a container or a
    /// strict kernel may refuse the namespaces it needs, first with a
    /// `/proc` of its own, as Files gives it, then without.
    ///
    /// The strictest limits this computer offers are tried first
    /// ([`Limits::candidates`]); a sandbox that works only without them
    /// still runs the programs, within the timeout alone, and says so in
    /// the log, as it does when no sandbox works at all.
    fn find() -> Option<Self> {
        sweep_stale_workspaces(&glib::tmp_dir());
        let Some(program) = glib::find_program_in_path("bwrap") else {
            glib::g_message!(
                ox_core::LOG_DOMAIN,
                "bubblewrap is not installed: the desktop's thumbnailers are not started"
            );
            return None;
        };
        let candidates = Limits::candidates();
        let strictest = candidates.first().cloned();
        let found = candidates
            .into_iter()
            .flat_map(|limits| {
                let program = program.clone();
                [true, false].into_iter().map(move |proc| Self::Bubblewrap {
                    program: program.clone(),
                    proc,
                    limits: limits.clone(),
                })
            })
            .find(Self::works);
        match &found {
            None => glib::g_warning!(
                ox_core::LOG_DOMAIN,
                "bubblewrap cannot make its sandbox here (a kernel or AppArmor setting may forbid \
                 user namespaces): the desktop's thumbnailers are not started"
            ),
            Some(Self::Bubblewrap {
                limits: Limits::Unlimited,
                ..
            }) => glib::g_warning!(
                ox_core::LOG_DOMAIN,
                "The thumbnailers' resource limits could not be applied (systemd-run, prlimit and \
                 nice are missing or refused): they run within their timeout alone"
            ),
            Some(Self::Bubblewrap {
                limits: Limits::Process { .. },
                ..
            }) if matches!(strictest, Some(Limits::Scope { .. })) => glib::g_debug!(
                ox_core::LOG_DOMAIN,
                "No systemd user scope for the thumbnailers: their limits apply to each process"
            ),
            _ => {}
        }
        found
    }

    /// Whether this sandbox runs `true` here.
    fn works(&self) -> bool {
        let Some(workspace) = Workspace::new() else {
            return false;
        };
        let item = workspace.path().join("probe");
        if fs::write(&item, b"").is_err() {
            return false;
        }
        let probe = Thumbnailer {
            command: vec!["true".to_owned()],
            types: Vec::new(),
        };
        let command = self.command(&probe, &item, workspace.path(), 0);
        run_with(&command, self.needs_runtime_dir(), &gio::Cancellable::new())
            .is_some_and(|status| status.success())
    }

    /// Whether its command needs the user's runtime folder
    /// ([`Limits::needs_runtime_dir`]).
    fn needs_runtime_dir(&self) -> bool {
        match self {
            Self::Bubblewrap { limits, .. } => limits.needs_runtime_dir(),
            #[cfg(test)]
            Self::Off => false,
        }
    }

    /// The command that runs `thumbnailer` for the file at `item`, writing
    /// its picture to [`OUTPUT`] in `workspace` with `pixels` as its
    /// longest edge.
    ///
    /// In the sandbox the program sees `workspace` as [`INSIDE`], and the
    /// item there under a name of the sandbox's own, read-only; it is
    /// given that path and URI.
    fn command(
        &self,
        thumbnailer: &Thumbnailer,
        item: &Path,
        workspace: &Path,
        pixels: i32,
    ) -> Vec<OsString> {
        match self {
            Self::Bubblewrap {
                program: bwrap,
                proc,
                limits,
            } => {
                let inside = Path::new(INSIDE);
                let inside_item = inside.join(format!("{INPUT}{}", extension_of(item)));
                let inside_uri = format!("file://{}", inside_item.display());
                let mut program =
                    thumbnailer.command(&inside_item, &inside_uri, &inside.join(OUTPUT), pixels);
                // The program is named by its full path, since the sandbox's
                // `PATH` holds only the system's folders.
                let resolved = program.first().and_then(|name| program_path(name));
                if let (Some(first), Some(resolved)) = (program.first_mut(), &resolved) {
                    resolved.as_os_str().clone_into(first);
                }
                let folders = resolved
                    .as_deref()
                    .map(|program| program_folders(program, &UserFolders::of_session()))
                    .unwrap_or_default();
                let mut command = limits.words();
                command.push(bwrap.as_os_str().to_owned());
                command.extend(sandbox_arguments(workspace, item, &inside_item, &folders, *proc));
                command.push("--".into());
                command.extend(program);
                command
            }
            #[cfg(test)]
            Self::Off => {
                let uri = gio::File::for_path(item).uri();
                thumbnailer.command(item, &uri, &workspace.join(OUTPUT), pixels)
            }
        }
    }
}

/// How a thumbnailer's resources are limited, so that a program decoding
/// a hostile file can neither take the computer's memory, processes nor
/// processors from the app and the user. Each way runs the next program
/// in its own process (`systemd-run --scope`, `env`, `prlimit` and `nice`
/// all end by executing it), so the limits pass to bubblewrap and
/// everything it starts, and the process group [`run_with`] stops is still the
/// thumbnailer's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Limits {
    /// In a systemd user scope of its own, whose limits hold for all of
    /// its processes together: [`MEMORY_LIMIT`] of memory, [`TASKS`]
    /// processes and threads and [`CPU_QUOTA`] of a processor, besides the
    /// per-process limits of [`Limits::Process`] when this computer has
    /// those programs: the scope's limits do not depend on them.
    Scope {
        /// systemd's `systemd-run`.
        systemd_run: PathBuf,
        /// coreutils' `env`, which takes the user manager's address away
        /// from the program again.
        env: PathBuf,
        /// util-linux's `prlimit`, if this computer has it.
        prlimit: Option<PathBuf>,
        /// coreutils' `nice`, if this computer has it.
        nice: Option<PathBuf>,
    },
    /// With per-process limits from `prlimit` (each process: [`MEMORY_LIMIT`]
    /// of data, which address space merely reserved does not count
    /// towards, [`FILE_SIZE_LIMIT`] for each file, [`CPU_SECONDS`] of
    /// processor time and no core dump; all of the user's processes:
    /// [`TASKS`] more than run already) and `nice`'s lower priority, or
    /// whichever of the two this computer has.
    Process {
        /// util-linux's `prlimit`, if this computer has it.
        prlimit: Option<PathBuf>,
        /// coreutils' `nice`, if this computer has it.
        nice: Option<PathBuf>,
    },
    /// Within the timeout alone: this computer lacks the programs above,
    /// or they cannot run here.
    Unlimited,
}

impl Limits {
    /// The ways this computer has, strictest first, ending with
    /// [`Limits::Unlimited`]; [`Sandbox::find`] keeps the first that works.
    fn candidates() -> Vec<Self> {
        let find = glib::find_program_in_path;
        Self::candidates_of(
            find("systemd-run").zip(find("env")),
            find("prlimit"),
            find("nice"),
        )
    }

    /// [`Self::candidates`] for the programs found: `scope` is
    /// `systemd-run` with `env`, and each way uses whichever of `prlimit`
    /// and `nice` there is.
    fn candidates_of(
        scope: Option<(PathBuf, PathBuf)>,
        prlimit: Option<PathBuf>,
        nice: Option<PathBuf>,
    ) -> Vec<Self> {
        let mut candidates = Vec::new();
        if let Some((systemd_run, env)) = scope {
            candidates.push(Self::Scope {
                systemd_run,
                env,
                prlimit: prlimit.clone(),
                nice: nice.clone(),
            });
        }
        if prlimit.is_some() || nice.is_some() {
            candidates.push(Self::Process { prlimit, nice });
        }
        candidates.push(Self::Unlimited);
        candidates
    }

    /// Whether the programs' memory is limited: by the scope, or by
    /// `prlimit` (`nice` alone limits nothing).
    fn limit_memory(&self) -> bool {
        match self {
            Self::Scope { .. } => true,
            Self::Process { prlimit, .. } => prlimit.is_some(),
            Self::Unlimited => false,
        }
    }

    /// Whether the command needs the user's runtime folder, where
    /// `systemd-run --user` finds the user's service manager.
    fn needs_runtime_dir(&self) -> bool {
        matches!(self, Self::Scope { .. })
    }

    /// The words that start the next program within these limits.
    /// `prlimit --nproc` counts every process and thread of the user's, so
    /// its limit is what the user runs now plus [`TASKS`].
    fn words(&self) -> Vec<OsString> {
        let process = |prlimit: &Option<PathBuf>, nice: &Option<PathBuf>| -> Vec<OsString> {
            let mut words: Vec<OsString> = Vec::new();
            if let Some(prlimit) = prlimit {
                words.extend([
                    prlimit.as_os_str().to_owned(),
                    format!("--data={}", within_inherited(Resource::Data, MEMORY_LIMIT)).into(),
                    format!("--fsize={}", within_inherited(Resource::Fsize, FILE_SIZE_LIMIT)).into(),
                    format!("--cpu={}", within_inherited(Resource::Cpu, CPU_SECONDS)).into(),
                    format!(
                        "--nproc={}",
                        within_inherited(Resource::Nproc, user_tasks().saturating_add(TASKS))
                    )
                    .into(),
                    "--core=0".into(),
                    "--".into(),
                ]);
            }
            if let Some(nice) = nice {
                words.extend([
                    nice.as_os_str().to_owned(),
                    "-n".into(),
                    NICENESS.to_string().into(),
                    "--".into(),
                ]);
            }
            words
        };
        match self {
            Self::Scope {
                systemd_run,
                env,
                prlimit,
                nice,
            } => {
                let mut words: Vec<OsString> = vec![
                    systemd_run.as_os_str().to_owned(),
                    "--user".into(),
                    "--scope".into(),
                    "--quiet".into(),
                    "--collect".into(),
                    format!("--property=MemoryMax={MEMORY_LIMIT}").into(),
                    "--property=MemorySwapMax=0".into(),
                    format!("--property=TasksMax={TASKS}").into(),
                    format!("--property=CPUQuota={CPU_QUOTA}").into(),
                    "--".into(),
                    env.as_os_str().to_owned(),
                    "-u".into(),
                    "XDG_RUNTIME_DIR".into(),
                    "--".into(),
                ];
                words.extend(process(prlimit, nice));
                words
            }
            Self::Process { prlimit, nice } => process(prlimit, nice),
            Self::Unlimited => Vec::new(),
        }
    }
}

/// `wanted`, or the app's own hard limit of `resource` when that is lower:
/// `prlimit` given one value sets both limits, and raising a hard limit
/// the app inherited is refused, which would cost the thumbnailers every
/// limit, the scope's included ([`Sandbox::find`] would pass over it).
fn within_inherited(resource: Resource, wanted: u64) -> u64 {
    rustix::process::getrlimit(resource)
        .maximum
        .map_or(wanted, |hard| hard.min(wanted))
}

/// How many processes and threads the user runs now, as `prlimit
/// --nproc` counts them: every task of every process the user owns.
fn user_tasks() -> u64 {
    use std::os::unix::fs::MetadataExt;

    let user = rustix::process::getuid().as_raw();
    let Ok(listing) = fs::read_dir("/proc") else {
        return 0;
    };
    listing
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().as_bytes().iter().all(u8::is_ascii_digit))
        .filter(|entry| entry.metadata().is_ok_and(|metadata| metadata.uid() == user))
        .map(|entry| fs::read_dir(entry.path().join("task")).map_or(1, Iterator::count))
        .map(|count| u64::try_from(count).unwrap_or(u64::MAX))
        .fold(0, u64::saturating_add)
}

/// The extension the item keeps inside the sandbox, with its dot, which
/// some thumbnailers go by; one of other characters than letters and
/// digits, or a long one, is left out.
fn extension_of(item: &Path) -> String {
    item.extension()
        .and_then(OsStr::to_str)
        .filter(|extension| {
            !extension.is_empty()
                && extension.len() <= 16
                && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .map(|extension| format!(".{extension}"))
        .unwrap_or_default()
}

/// bubblewrap's arguments for a thumbnailer: the system read-only, the
/// `program` folders of [`program_folders`] read-only, `workspace` as
/// [`INSIDE`] and the item at `inside_item`, in fresh namespaces (no
/// network, no other process, no session bus) that end with the app;
/// `proc` gives it a `/proc` of its own.
///
/// They follow GNOME's own sandbox for thumbnailers, `add_bwrap` in
/// gnome-desktop's `libgnome-desktop/gnome-desktop-thumbnail-script.c`:
/// `/usr`, the linker's cache, `/bin`, `/sbin` and `/lib*` as folders or
/// links into `/usr`, the font cache and `/etc/alternatives` read-only,
/// `/proc`, `/dev`, `/` as the working folder, `GIO_USE_VFS=local`,
/// every namespace unshared, and the output folder as `/tmp` with the
/// item in it under its own extension. GNOME shows its own install
/// prefix when it is not `/usr`; here the thumbnailer's is shown, since
/// it is the program that needs its libraries.
fn sandbox_arguments(
    workspace: &Path,
    item: &Path,
    inside_item: &Path,
    program: &[PathBuf],
    proc: bool,
) -> Vec<OsString> {
    let mut arguments = system_arguments(program, proc);
    let mut add = |words: &[&OsStr]| arguments.extend(words.iter().map(|word| (*word).to_owned()));
    let word = OsStr::new;
    add(&[
        word("--dev"),
        word("/dev"),
        word("--chdir"),
        word("/"),
        word("--setenv"),
        word("GIO_USE_VFS"),
        word("local"),
        word("--setenv"),
        word("HOME"),
        word(INSIDE),
        word("--setenv"),
        word("TMPDIR"),
        word(INSIDE),
        word("--unshare-all"),
        word("--die-with-parent"),
        word("--new-session"),
        word("--bind"),
        workspace.as_os_str(),
        word(INSIDE),
        word("--ro-bind"),
        item.as_os_str(),
        inside_item.as_os_str(),
    ]);
    arguments
}

/// bubblewrap's arguments that show the system read-only (`/usr`, the
/// [`SYSTEM_EXTRAS`] and the [`SYSTEM_FOLDERS`]) and the `program`
/// folders of [`program_folders`] read-only, with a `/proc` of its own
/// when `proc`.
fn system_arguments(program: &[PathBuf], proc: bool) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = Vec::new();
    let mut add = |words: &[&OsStr]| arguments.extend(words.iter().map(|word| (*word).to_owned()));
    let word = OsStr::new;
    add(&[word("--ro-bind"), word("/usr"), word("/usr")]);
    for extra in SYSTEM_EXTRAS {
        add(&[word("--ro-bind-try"), word(extra), word(extra)]);
    }
    for folder in SYSTEM_FOLDERS {
        if let Ok(target) = fs::read_link(folder) {
            add(&[word("--symlink"), target.as_os_str(), word(folder)]);
        } else if Path::new(folder).is_dir() {
            add(&[word("--ro-bind"), word(folder), word(folder)]);
        }
    }
    for folder in program {
        add(&[word("--ro-bind"), folder.as_os_str(), folder.as_os_str()]);
    }
    if proc {
        add(&[word("--proc"), word("/proc")]);
    }
    arguments
}

/// The words that start `program` in a bubblewrap sandbox of its own, for
/// the app's picture decoder ([`crate::picture_guard`]): the system and
/// the program's install folder read-only as a thumbnailer sees them
/// ([`system_arguments`]), an empty private `/tmp` as its home, no
/// network, no session bus, none of the user's files and no other
/// process, ending with the app. The decoder reads the picture from its
/// standard input, so no file is shown to it. `None` when bubblewrap is
/// not installed; whether the sandbox works here is for the caller to
/// try.
pub(crate) fn decoder_sandbox(program: &Path, proc: bool) -> Option<Vec<OsString>> {
    let bwrap = glib::find_program_in_path("bwrap")?;
    let folders = program_folders(program, &UserFolders::of_session());
    let mut words = vec![bwrap.into_os_string()];
    words.extend(system_arguments(&folders, proc));
    words.extend(
        [
            "--dev",
            "/dev",
            "--tmpfs",
            INSIDE,
            "--chdir",
            "/",
            "--setenv",
            "GIO_USE_VFS",
            "local",
            "--setenv",
            "HOME",
            INSIDE,
            "--setenv",
            "TMPDIR",
            INSIDE,
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--",
        ]
        .map(OsString::from),
    );
    words.push(program.as_os_str().to_owned());
    Some(words)
}

/// The user's folders no thumbnailer's install folder may be or hold.
struct UserFolders {
    /// The home folder, as named and as it really is.
    homes: Vec<PathBuf>,
    /// The home folder and the user's data, settings, cache, state and
    /// runtime folders, as named and as they really are.
    own: Vec<PathBuf>,
}

impl UserFolders {
    /// This session's.
    fn of_session() -> Self {
        Self::of(
            &glib::home_dir(),
            &[
                glib::user_data_dir(),
                glib::user_config_dir(),
                glib::user_cache_dir(),
                glib::user_state_dir(),
                glib::user_runtime_dir(),
            ],
        )
    }

    /// Those of a user whose home is `home` and whose data and other
    /// folders are `own`.
    fn of(home: &Path, own: &[PathBuf]) -> Self {
        let named_and_real = |path: &Path| {
            let mut paths = vec![path.to_path_buf()];
            paths.extend(fs::canonicalize(path).ok().filter(|real| real != path));
            paths
        };
        let homes = named_and_real(home);
        let own = homes
            .iter()
            .cloned()
            .chain(own.iter().flat_map(|folder| named_and_real(folder)))
            .collect();
        Self { homes, own }
    }

    /// Whether `folder` may be shown to a thumbnailer as its install
    /// folder: never `/` or a folder directly in it (`/opt`, `/tmp`,
    /// `/home`), the home folder or a folder directly in it (Documents,
    /// `~/.local`), or a folder that holds the user's data, settings or
    /// cache. bubblewrap shows what a link leads to, so the folder must
    /// pass both as named and as it really is.
    fn may_show(&self, folder: &Path) -> bool {
        self.may_name(folder) && fs::canonicalize(folder).is_ok_and(|real| self.may_name(&real))
    }

    /// Whether the path `folder` passes [`Self::may_show`]'s rules.
    fn may_name(&self, folder: &Path) -> bool {
        let mut components = folder.components();
        let plain = components.next() == Some(std::path::Component::RootDir)
            && components.all(|component| matches!(component, std::path::Component::Normal(_)));
        plain
            && folder.components().count() > 2
            && !self
                .homes
                .iter()
                .any(|home| folder.parent() == Some(home.as_path()))
            && !self.own.iter().any(|own| own.starts_with(folder))
    }
}

/// The folders a thumbnailer at `program` is shown read-only in the
/// sandbox: none when it is a system program, else its install folder,
/// which holds the libraries and data it needs. That is the folder it is
/// in or, when that is a `bin` folder, the one above (`/opt/App` for
/// `/opt/App/bin/x`). Where [`UserFolders::may_show`] refuses that, it
/// is the `bin` folder with the `lib` folder and the program's own
/// folder of `share` beside it (`~/.local/bin`, `~/.local/lib` and
/// `~/.local/share/x`, since the rest of `~/.local/share` is the user's
/// keyrings, Recycle Bin and recent files), else the program alone.
///
/// A program reached through a link, such as `/usr/local/bin/x` for
/// `/opt/App/bin/x`, is shown both where it is named and where it is.
fn program_folders(program: &Path, user: &UserFolders) -> Vec<PathBuf> {
    let real = fs::canonicalize(program).ok().filter(|real| real != program);
    let mut folders: Vec<PathBuf> = Vec::new();
    for path in std::iter::once(program).chain(real.as_deref()) {
        let in_system = std::iter::once("/usr")
            .chain(SYSTEM_FOLDERS)
            .chain(SYSTEM_PROGRAM_FOLDERS)
            .any(|folder| path.starts_with(folder));
        if in_system {
            continue;
        }
        for folder in install_folders(path, user) {
            if !folders.iter().any(|shown| folder.starts_with(shown)) {
                folders.push(folder);
            }
        }
    }
    folders
}

/// The folders of [`program_folders`] for one path of the program.
fn install_folders(program: &Path, user: &UserFolders) -> Vec<PathBuf> {
    let Some(folder) = program.parent() else {
        return vec![program.to_path_buf()];
    };
    if folder.file_name() != Some(OsStr::new("bin")) {
        if user.may_show(folder) {
            return vec![folder.to_path_buf()];
        }
        return vec![program.to_path_buf()];
    }
    let Some(prefix) = folder.parent() else {
        return vec![program.to_path_buf()];
    };
    if user.may_show(prefix) {
        return vec![prefix.to_path_buf()];
    }
    if !user.may_show(folder) {
        return vec![program.to_path_buf()];
    }
    let mut folders = vec![folder.to_path_buf()];
    let mut beside = vec![prefix.join("lib")];
    beside.extend(program.file_name().map(|name| prefix.join("share").join(name)));
    folders.extend(
        beside
            .into_iter()
            .filter(|extra| extra.is_dir() && user.may_show(extra)),
    );
    folders
}

/// Where the program an `Exec` line starts with lives: a path as it is,
/// a bare name looked for in `PATH`.
fn program_path(program: &OsStr) -> Option<PathBuf> {
    let path = Path::new(program);
    if program.as_bytes().contains(&b'/') {
        return path.is_absolute().then(|| path.to_path_buf());
    }
    glib::find_program_in_path(path)
}

/// A private folder for one thumbnailer's picture, readable by its owner
/// only and removed with everything in it when dropped.
struct Workspace(PathBuf);

impl Workspace {
    /// A new folder under the system's temporary folder.
    fn new() -> Option<Self> {
        Self::new_in(&glib::tmp_dir())
    }

    /// A new folder in `parent`.
    fn new_in(parent: &Path) -> Option<Self> {
        for _ in 0..8 {
            let path = parent.join(format!("{WORKSPACE}{:08x}", glib::random_int()));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Some(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return None,
            }
        }
        None
    }

    /// The folder.
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        // The program may have taken its folders' permissions away, or
        // nested them deeper than a path may name, to keep what it left:
        // the folder is emptied through the folders' own descriptors, each
        // given back to its owner first, and links are removed, never
        // followed. Its sandbox is gone by now, so nothing changes the
        // folder meanwhile.
        if !remove_tree(&self.0) {
            glib::g_warning!(
                ox_core::LOG_DOMAIN,
                "A thumbnailer's folder could not be removed: {}",
                self.0.display()
            );
        }
    }
}

/// How old a workspace must be to be another run's leftover: a run's own
/// lasts no longer than its thumbnailer's [`TIMEOUT`] and the reading of
/// its picture.
const STALE_WORKSPACE: Duration = Duration::from_mins(2);

/// Whether `name` is one [`Workspace::new`] gives: [`WORKSPACE`] and eight
/// lowercase hexadecimal digits, and nothing else, so a folder of the
/// user's that only starts the same way is never taken for one.
fn is_workspace_name(name: &str) -> bool {
    name.strip_prefix(WORKSPACE).is_some_and(|suffix| {
        suffix.len() == 8
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// Removes the workspaces under `parent` that an earlier run of the app
/// left: one that was closed, or ended, while a thumbnailer ran has no
/// [`Workspace`] left to drop. Only this user's folders older than
/// [`STALE_WORKSPACE`] go, so a workspace another window's thumbnailer
/// still writes in stays; a link is never followed.
fn sweep_stale_workspaces(parent: &Path) {
    use std::os::unix::fs::MetadataExt;

    let user = rustix::process::getuid().as_raw();
    let Ok(listing) = fs::read_dir(parent) else {
        return;
    };
    for entry in listing.filter_map(Result::ok) {
        let is_workspace = entry.file_name().to_str().is_some_and(is_workspace_name);
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        let is_stale = metadata
            .modified()
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age >= STALE_WORKSPACE);
        if is_workspace && metadata.is_dir() && metadata.uid() == user && is_stale {
            remove_tree(&entry.path());
        }
    }
}

/// How deep a workspace's folders are emptied; a thumbnailer has no need
/// of more, and a deeper one is left, as a deeper walk could exhaust the
/// stack or the descriptors.
const CLEANUP_DEPTH: usize = 32;

/// Removes the folder `folder` with everything in it, as [`Workspace`]'s
/// drop describes; whether it is gone.
fn remove_tree(folder: &Path) -> bool {
    use rustix::fs::{Mode, OFlags};

    if !fs::symlink_metadata(folder).is_ok_and(|metadata| metadata.is_dir()) {
        return fs::remove_file(folder).is_ok() || !folder.exists();
    }
    let _ = fs::set_permissions(folder, fs::Permissions::from_mode(0o700));
    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::RDONLY | OFlags::CLOEXEC;
    if let Ok(descriptor) = rustix::fs::open(folder, flags, Mode::empty()) {
        empty_folder(&descriptor, 0);
    }
    fs::remove_dir(folder).is_ok()
}

/// Removes what it can of everything in the open folder `folder`, `depth`
/// folders below the workspace; the folder's own removal tells whether it
/// all went.
fn empty_folder(folder: &std::os::fd::OwnedFd, depth: usize) {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags};

    let Ok(listing) = rustix::fs::Dir::read_from(folder) else {
        return;
    };
    // The names are taken first, so removing them does not disturb the
    // listing.
    let names: Vec<_> = listing
        .map_while(Result::ok)
        .map(|entry| (entry.file_name().to_owned(), entry.file_type()))
        .filter(|(name, _)| name.as_bytes() != b"." && name.as_bytes() != b"..")
        .collect();
    for (name, kind) in names {
        let kind = if kind == FileType::Unknown {
            rustix::fs::statat(folder, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)
                .map_or(FileType::Unknown, |stat| FileType::from_raw_mode(stat.st_mode))
        } else {
            kind
        };
        if kind != FileType::Directory {
            let _ = rustix::fs::unlinkat(folder, name.as_c_str(), AtFlags::empty());
            continue;
        }
        if depth < CLEANUP_DEPTH {
            let _ = rustix::fs::chmodat(folder, name.as_c_str(), Mode::RWXU, AtFlags::empty());
            let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::RDONLY | OFlags::CLOEXEC;
            if let Ok(inner) = rustix::fs::openat(folder, name.as_c_str(), flags, Mode::empty()) {
                empty_folder(&inner, depth + 1);
            }
        }
        // An inner folder that could not be opened or emptied may be empty
        // all the same: its removal is tried whatever happened above.
        let _ = rustix::fs::unlinkat(folder, name.as_c_str(), AtFlags::REMOVEDIR);
    }
}

/// The picture a thumbnailer wrote at `path`, decoded to fit `edge`
/// pixels square. The program read an untrusted file, so what it left is
/// taken with care: a link, a pipe or a device is not followed or read,
/// and a file larger than [`OUTPUT_SIZE_LIMIT`] is refused.
fn read_picture(path: &Path, edge: i32) -> Option<Pixbuf> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > OUTPUT_SIZE_LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(OUTPUT_SIZE_LIMIT).read_to_end(&mut bytes).ok()?;
    let png = drawn_png(&bytes)?;
    writer::scaled_png(&png, edge).filter(|picture| picture.width() > 0 && picture.height() > 0)
}

/// The PNG in `bytes` with only the chunks that draw it ([`DRAWN_CHUNKS`]),
/// or `None` when `bytes` are no well-formed PNG or it declares a picture
/// larger than [`OUTPUT_SIDE_LIMIT`] or [`OUTPUT_PIXEL_LIMIT`]: a
/// thumbnailer writes PNG, and only a PNG's size can be checked before
/// gdk-pixbuf allocates it.
fn drawn_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut rest = bytes.strip_prefix(PNG_SIGNATURE)?;
    let mut png = PNG_SIGNATURE.to_vec();
    let mut first = true;
    loop {
        let length = usize::try_from(u32::from_be_bytes(rest.get(..4)?.try_into().ok()?)).ok()?;
        let kind = rest.get(4..8)?;
        // The length, the kind, the data and the checksum.
        let chunk = rest.get(..length.checked_add(12)?)?;
        if first {
            // The header comes first, and says how large the picture is.
            if kind != b"IHDR" || length != 13 {
                return None;
            }
            let side = |at: usize| chunk.get(at..at + 4)?.try_into().ok().map(u32::from_be_bytes);
            let (width, height) = (side(8)?, side(12)?);
            let fits = (1..=OUTPUT_SIDE_LIMIT).contains(&width)
                && (1..=OUTPUT_SIDE_LIMIT).contains(&height)
                && u64::from(width) * u64::from(height) <= OUTPUT_PIXEL_LIMIT;
            if !fits {
                return None;
            }
            first = false;
        } else if kind == b"IHDR" {
            return None;
        }
        if DRAWN_CHUNKS.iter().any(|drawn| kind == drawn.as_slice()) {
            png.extend_from_slice(chunk);
        }
        if kind == b"IEND" {
            return Some(png);
        }
        rest = &rest[chunk.len()..];
    }
}

/// Runs `command` with nothing of its output shown, and returns how it
/// ended; `None` when it could not start or had to be killed, because the
/// request was cancelled or it outlasted [`TIMEOUT`].
///
/// The wait polls instead of blocking on the child so that a cancelled
/// request stops the program within [`POLL`]: a request scrolled away must
/// not keep a slot for the whole timeout.
///
/// With `runtime_dir` the command is handed the user's runtime folder,
/// where `systemd-run --user` finds the user's service manager; the
/// command takes it away from the program again ([`Limits::Scope`]).
fn run_with(command: &[OsString], runtime_dir: bool, cancellation: &gio::Cancellable) -> Option<ExitStatus> {
    run_within(command, runtime_dir, cancellation, TIMEOUT)
}

/// [`run_with`], with `timeout` in place of [`TIMEOUT`].
fn run_within(
    command: &[OsString],
    runtime_dir: bool,
    cancellation: &gio::Cancellable,
    timeout: Duration,
) -> Option<ExitStatus> {
    let (program, arguments) = command.split_first()?;
    let mut child = std::process::Command::new(program)
        .args(arguments)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        // The program reads an untrusted file, so it is handed none of the
        // app's environment, which may hold tokens or the addresses of the
        // display and the session bus: only the system's `PATH` and the
        // user's language.
        .env_clear()
        .env("PATH", PROGRAM_PATH)
        .envs(std::env::vars_os().filter(|(name, _)| {
            name.to_str()
                .is_some_and(|name| name == "LANG" || name == "LANGUAGE" || name.starts_with("LC_"))
        }))
        .envs(runtime_dir.then(|| ("XDG_RUNTIME_DIR", glib::user_runtime_dir())))
        // The thumbnailer gets a process group of its own, so stopping it
        // stops the programs it started too: a wrapper script's `cp`, or
        // ffmpeg, would otherwise keep writing the picture the app deletes.
        .process_group(0)
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    // A small PDF can finish well within one cancellation interval. Wake
    // when the child exits, with the old timed wait on older kernels or
    // in containers that don't allow opening a process descriptor.
    let exited = i32::try_from(child.id())
        .ok()
        .and_then(Pid::from_raw)
        .and_then(|pid| pidfd_open(pid, PidfdFlags::empty()).ok());
    let interval = Timespec::try_from(POLL).expect("a short poll interval");
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if cancellation.is_cancelled() || Instant::now() >= deadline {
            stop(&mut child);
            return None;
        }
        if let Some(fd) = &exited {
            if poll(&mut [PollFd::new(fd, PollFlags::IN)], Some(&interval)).is_ok() {
                continue;
            }
        }
        thread::sleep(POLL);
    }
}

/// Kills the process group `child` leads, and reaps the child.
///
/// The group is the child's own, [`run_with`] having put it in one: its number
/// is the child's. A group that is gone already is no failure — the
/// program may have exited between the last look and this kill — so the
/// outcome is not reported. In the sandbox, killing bubblewrap ends every
/// program inside it too (`--die-with-parent` and its own process
/// namespace).
fn stop(child: &mut std::process::Child) {
    let group = i32::try_from(child.id())
        .ok()
        .and_then(Pid::from_raw)
        .is_some_and(|group| kill_process_group(group, Signal::KILL).is_ok());
    if !group {
        // Without a group of its own the child is all the app can end.
        let _ = child.kill();
    }
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use ox_core::entry::thumbnail_file;

    use super::*;

    /// The type of the Unity asset bundles the app is asked to preview.
    const BUNDLE: &str = "application/x-unity-assetbundle";

    /// A data folder with `entries` written as `(file name, text)`.
    fn data_dir(entries: &[(&str, &str)]) -> (tempfile::TempDir, Vec<PathBuf>) {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let data = folder.path().join("share");
        for (name, text) in entries {
            let path = data.join(FOLDER).join(name);
            fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
            fs::write(&path, text).expect("the entry");
        }
        (folder, vec![data])
    }

    /// The entry a desktop installs names the types it makes thumbnails of
    /// and the command it runs for them; one whose program is missing, or
    /// which names no command or type, is of no use and is skipped.
    ///
    /// parity: VIEW-057
    #[test]
    fn an_entry_names_its_types_and_its_command() {
        let entry = Thumbnailer::parse(
            "[Thumbnailer Entry]\n\
             TryExec=/bin/sh\n\
             Exec=/bin/sh -c %i %o %s\n\
             MimeType=application/x-unity-assetbundle; video/mp4 ;\n",
        )
        .expect("an entry");
        assert_eq!(entry.types, [BUNDLE, "video/mp4"]);
        assert!(entry.handles(BUNDLE));
        assert!(!entry.handles("image/png"));

        // TryExec is optional; a program this computer lacks makes the
        // entry unusable, as does one it may not run.
        let no_try_exec =
            Thumbnailer::parse("[Thumbnailer Entry]\nExec=/bin/sh %i %o %s\nMimeType=video/mp4;\n")
                .expect("an entry without TryExec");
        assert!(no_try_exec.handles("video/mp4"));
        assert!(Thumbnailer::parse(
            "[Thumbnailer Entry]\nTryExec=/nonexistent/ox-thumbnailer\n\
             Exec=/nonexistent/ox-thumbnailer %i %o %s\nMimeType=video/mp4;\n"
        )
        .is_none());
        assert!(Thumbnailer::parse(
            "[Thumbnailer Entry]\nTryExec=/etc/hostname\nExec=/etc/hostname %i %o %s\nMimeType=video/mp4;\n"
        )
        .is_none());

        // A file of another kind, and an entry without a command or a type.
        assert!(Thumbnailer::parse("this is not an entry").is_none());
        assert!(Thumbnailer::parse("[Thumbnailer Entry]\nMimeType=video/mp4;\n").is_none());
        assert!(Thumbnailer::parse("[Thumbnailer Entry]\nExec=/bin/sh %i %o %s\n").is_none());
        assert!(Thumbnailer::parse("[Thumbnailer Entry]\nExec=\nMimeType=video/mp4;\n").is_none());

        // Only .thumbnailer files are read.
        let (_folder, dirs) = data_dir(&[
            (
                "unity.thumbnailer",
                "[Thumbnailer Entry]\nExec=/bin/sh %i %o %s\nMimeType=video/mp4;\n",
            ),
            (
                "notes.txt",
                "[Thumbnailer Entry]\nExec=/bin/sh %i %o %s\nMimeType=video/mp4;\n",
            ),
        ]);
        assert_eq!(read(&dirs).len(), 1);
    }

    /// A type of an entry's own, or a kind of one, matches it: GIO's type
    /// hierarchy says that `text/x-python` is a `text/plain`.
    ///
    /// parity: VIEW-057
    #[test]
    fn the_types_of_an_entry_cover_the_kinds_of_them() {
        let entry = Thumbnailer::parse("[Thumbnailer Entry]\nExec=/bin/sh %i %o %s\nMimeType=text/plain;\n")
            .expect("an entry");
        assert!(entry.handles("text/plain"), "the type itself");
        assert!(entry.handles("text/x-python"), "a kind of it");
        assert!(!entry.handles(BUNDLE), "another type");
    }

    /// `%i` is the item's path, `%u` its URI, `%o` where the picture goes
    /// and `%s` the edge wanted, also more than once in a word; a path that
    /// holds one of them itself is still taken as it is.
    ///
    /// parity: VIEW-057
    #[test]
    fn the_parameters_of_an_exec_line_are_replaced() {
        let entry = Thumbnailer::parse(
            "[Thumbnailer Entry]\n\
             Exec=/usr/bin/f3d --output=%o --resolution=%s,%s %i %u plain 100%%\n\
             MimeType=model/3mf;\n",
        )
        .expect("an entry");
        let words = |command: Vec<OsString>| -> Vec<String> {
            command
                .into_iter()
                .map(|word| word.to_string_lossy().into_owned())
                .collect()
        };
        let command = words(entry.command(
            Path::new("/home/demo/Sprite.ab"),
            "file:///home/demo/Sprite.ab",
            Path::new("/home/demo/cache/.tmp.png"),
            128,
        ));
        assert_eq!(
            command,
            [
                "/usr/bin/f3d",
                "--output=/home/demo/cache/.tmp.png",
                "--resolution=128,128",
                "/home/demo/Sprite.ab",
                "file:///home/demo/Sprite.ab",
                "plain",
                "100%%",
            ]
        );

        // A file whose name holds a parameter is passed once, not
        // substituted a second time.
        let odd = words(entry.command(
            Path::new("/home/demo/a%s%b.ab"),
            "file:///home/demo/a%s%25b.ab",
            Path::new("/home/demo/cache/.tmp.png"),
            128,
        ));
        assert_eq!(odd[3], "/home/demo/a%s%b.ab");
    }

    /// A thumbnailer the desktop installs makes the thumbnail of a type
    /// the app cannot read, and the app writes it into the cache with the
    /// keys that keep it valid, as it writes its own.
    ///
    /// parity: VIEW-057
    #[test]
    fn a_desktop_thumbnailer_makes_a_thumbnail_in_the_cache() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let picture = folder.path().join("picture.png");
        let pixbuf = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 300, 200).expect("a picture");
        pixbuf.fill(0x3366_99ff);
        pixbuf.savev(&picture, "png", &[]).expect("the picture");
        // A thumbnailer of the test's own: it hands back the picture above,
        // refusing an item it was not given a path to and a size it was not
        // asked for, so the parameters of the command are proven too.
        let script = folder.path().join("ox-test-thumbnailer");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ntest -f \"$1\" || exit 1\ntest \"$3\" = 128 || exit 1\ncp '{}' \"$2\"\n",
                picture.display()
            ),
        )
        .expect("the script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("the mode");
        // Its entry lives in a data folder of its own, never in the
        // desktop's: no test depends on what this computer installs.
        let (_data, dirs) = data_dir(&[(
            "ox-test.thumbnailer",
            &format!(
                "[Thumbnailer Entry]\nTryExec={script}\nExec={script} %i %o %s\nMimeType={BUNDLE};\n",
                script = script.display()
            ),
        )]);
        let item = folder.path().join("Sprite.ab");
        fs::write(&item, b"an asset bundle of no interest to the test").expect("the item");
        let cache = folder.path().join("cache");
        let job = Job {
            cache_dir: cache.clone(),
            uri: gio::File::for_path(&item).uri().to_string(),
            content_type: BUNDLE.to_owned(),
            modified: 1_700_000_000,
            flavor: ThumbnailFlavor::Normal,
            size: None,
            shown: 128,
        };
        let catalogue = Catalogue::of(&dirs, || Some(Sandbox::Off));
        // Without a sandbox that works here no program is kept at all, and
        // without an entry no sandbox is looked for.
        assert!(Catalogue::of(&dirs, || None).thumbnailers.is_empty());
        let (_none, no_entries) = data_dir(&[]);
        let empty = Catalogue::of(&no_entries, || panic!("no sandbox is looked for"));
        assert!(empty.thumbnailers.is_empty());

        let written = write_thumbnail(&job, &catalogue, &gio::Cancellable::new()).expect("a thumbnail");

        assert_eq!(written, thumbnail_file(&cache, &job.uri, ThumbnailFlavor::Normal));
        let thumbnail = Pixbuf::from_file(&written).expect("a PNG");
        assert_eq!((thumbnail.width(), thumbnail.height()), (128, 85));
        assert_eq!(
            thumbnail.option("tEXt::Thumb::URI").as_deref(),
            Some(job.uri.as_str())
        );
        assert_eq!(
            thumbnail.option("tEXt::Thumb::MTime").as_deref(),
            Some("1700000000")
        );
        let mode = fs::metadata(&written).expect("the file").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(
            fs::read_dir(written.parent().expect("a folder"))
                .expect("the cache folder")
                .count(),
            1,
            "the thumbnailer's own file is gone"
        );

        // A type no entry names is left to the app, and a thumbnailer that
        // writes nothing makes no thumbnail either.
        let other = Job {
            content_type: "image/png".to_owned(),
            ..job.clone()
        };
        assert!(write_thumbnail(&other, &catalogue, &gio::Cancellable::new()).is_none());
        let silent = Catalogue::for_test(vec![Thumbnailer {
            command: vec!["true".to_owned()],
            types: vec![BUNDLE.to_owned()],
        }]);
        let empty_cache = folder.path().join("empty-cache");
        let job = Job {
            cache_dir: empty_cache,
            ..job
        };
        assert!(write_thumbnail(&job, &silent, &gio::Cancellable::new()).is_none());
    }

    /// A request the user scrolled away from stops its thumbnailer at once
    /// and leaves no picture behind.
    ///
    /// parity: VIEW-057
    #[test]
    fn a_cancelled_request_stops_its_thumbnailer() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let script = folder.path().join("ox-slow-thumbnailer");
        fs::write(&script, "#!/bin/sh\nsleep 5\n").expect("the script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("the mode");
        let item = folder.path().join("Sprite.ab");
        fs::write(&item, b"an asset bundle").expect("the item");
        let cache = folder.path().join("cache");
        let job = Job {
            cache_dir: cache.clone(),
            uri: gio::File::for_path(&item).uri().to_string(),
            content_type: BUNDLE.to_owned(),
            modified: 1_700_000_000,
            flavor: ThumbnailFlavor::Normal,
            size: None,
            shown: 128,
        };
        let slow = Catalogue::for_test(vec![Thumbnailer::for_test(
            &[script.to_str().expect("a path"), "%i", "%o", "%s"],
            &[BUNDLE],
        )]);
        let cancellation = gio::Cancellable::new();
        cancellation.cancel();

        let written = write_thumbnail(&job, &slow, &cancellation);

        assert!(written.is_none(), "a cancelled request makes no thumbnail");
        assert!(!cache.exists(), "and leaves nothing in the cache");
    }

    /// A request the user scrolled away from stops the programs its
    /// thumbnailer started too: none of them keeps writing the picture the
    /// app deletes.
    ///
    /// parity: VIEW-057
    #[test]
    fn a_stopped_request_stops_the_programs_its_thumbnailer_started() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let started = folder.path().join("grandchild");
        let script = folder.path().join("ox-forking-thumbnailer");
        // A thumbnailer that starts a program of its own, writes its number
        // down and waits for it, as a wrapper script or ffmpeg does.
        fs::write(
            &script,
            format!("#!/bin/sh\nsleep 60 &\necho $! > '{}'\nwait\n", started.display()),
        )
        .expect("the script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("the mode");
        let catalogue = Catalogue::for_test(vec![Thumbnailer::for_test(
            &[script.to_str().expect("a path"), "%i", "%o", "%s"],
            &[BUNDLE],
        )]);
        let item = folder.path().join("Sprite.ab");
        fs::write(&item, b"an asset bundle").expect("the item");
        let job = Job {
            cache_dir: folder.path().join("cache"),
            uri: gio::File::for_path(&item).uri().to_string(),
            content_type: BUNDLE.to_owned(),
            modified: 1_700_000_000,
            flavor: ThumbnailFlavor::Normal,
            size: None,
            shown: 128,
        };
        let cancellation = gio::Cancellable::new();

        let (grandchild, written) = thread::scope(|scope| {
            let making = scope.spawn(|| write_thumbnail(&job, &catalogue, &cancellation));
            let grandchild = pid_in(&started);
            cancellation.cancel();
            (grandchild, making.join().expect("the worker"))
        });

        assert!(written.is_none(), "a cancelled request makes no thumbnail");
        assert!(
            !still_runs(grandchild),
            "the program the thumbnailer started went with it"
        );
    }

    /// A type the user turned external thumbnailers off for starts none,
    /// while another type still gets its thumbnailer.
    ///
    /// parity: VIEW-057
    #[test]
    fn a_type_the_user_turned_off_starts_no_thumbnailer() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let (script, started, _argument) = fake_program(folder.path());
        let script = script.to_str().expect("a path");
        let picture = Thumbnailer::for_test(&[script, "%i", "%o", "%s"], &["image/png"]);
        let video = Thumbnailer::for_test(&[script, "%i", "%o", "%s"], &["video/mp4"]);
        let mut catalogue = Catalogue::for_test(vec![picture, video]);
        // The user's `disable` names MIME types, not files.
        catalogue.disabled.types = vec!["image/png".to_owned()];
        let (png, mp4) = (folder.path().join("photo.png"), folder.path().join("clip.mp4"));
        fs::write(&png, b"not a picture").expect("the item");
        fs::write(&mp4, b"not a video").expect("the item");
        let job_of = |path: &Path, content_type: &str| Job {
            cache_dir: folder.path().join("cache"),
            uri: gio::File::for_path(path).uri().to_string(),
            content_type: content_type.to_owned(),
            modified: 1_700_000_000,
            flavor: ThumbnailFlavor::Normal,
            size: None,
            shown: 128,
        };

        assert!(write_thumbnail(&job_of(&png, "image/png"), &catalogue, &gio::Cancellable::new()).is_none());
        assert!(!started.exists(), "no program runs for a type turned off");
        assert!(write_thumbnail(&job_of(&mp4, "video/mp4"), &catalogue, &gio::Cancellable::new()).is_some());
        assert!(started.exists(), "another type still gets its thumbnailer");
    }

    /// A desktop with `disable-all` set starts no program, and one where
    /// the user turned it back off again starts them at once: the setting
    /// is read for each request, the entries once.
    ///
    /// parity: VIEW-057
    #[test]
    fn a_desktop_with_every_thumbnailer_off_starts_none() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let (script, started, _argument) = fake_program(folder.path());
        let (_data, dirs) = data_dir(&[(
            "fake.thumbnailer",
            &format!(
                "[Thumbnailer Entry]\nTryExec={script}\nExec={script} %i %o %s\nMimeType={BUNDLE};\n",
                script = script.display()
            ),
        )]);
        let item = folder.path().join("Sprite.ab");
        fs::write(&item, b"an asset bundle").expect("the item");
        let job = Job {
            cache_dir: folder.path().join("cache"),
            uri: gio::File::for_path(&item).uri().to_string(),
            content_type: BUNDLE.to_owned(),
            modified: 1_700_000_000,
            flavor: ThumbnailFlavor::Normal,
            size: None,
            shown: 128,
        };
        let on = Catalogue::of(&dirs, || Some(Sandbox::Off));
        let off = on.with_disabled(Disabled {
            types: Vec::new(),
            all: true,
        });

        assert_eq!(on.thumbnailers.len(), 1, "the entry a desktop installs");
        assert!(write_thumbnail(&job, &off, &gio::Cancellable::new()).is_none());
        assert!(!started.exists(), "no program ran");
        assert!(write_thumbnail(&job, &on, &gio::Cancellable::new()).is_some());
        assert!(started.exists(), "and one does when the user allows them");
    }

    /// A file whose name is no UTF-8 gets its thumbnail all the same, from
    /// an entry taking its URI and from one taking its path: both are
    /// handed over as the bytes the system knows them by.
    ///
    /// parity: VIEW-057
    #[test]
    fn a_name_that_is_no_utf8_is_still_previewed() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let name = OsStr::from_bytes(b"Sprite\xff.ab");
        let item = folder.path().join(name);
        fs::write(&item, b"an asset bundle").expect("the item");
        let (script, started, argument) = fake_program(folder.path());
        let script = script.to_str().expect("a path");
        let uri = gio::File::for_path(&item).uri().to_string();

        for (index, (placeholder, expected)) in [("%u", OsStr::new(uri.as_str())), ("%i", item.as_os_str())]
            .into_iter()
            .enumerate()
        {
            let cache = folder.path().join(format!("cache-{index}"));
            let entry = Thumbnailer::for_test(&[script, placeholder, "%o"], &[BUNDLE]);
            let job = Job {
                cache_dir: cache.clone(),
                uri: uri.clone(),
                content_type: BUNDLE.to_owned(),
                modified: 1_700_000_000,
                flavor: ThumbnailFlavor::Normal,
                size: None,
                shown: 128,
            };

            let written = write_thumbnail(&job, &Catalogue::for_test(vec![entry]), &gio::Cancellable::new())
                .unwrap_or_else(|| panic!("a thumbnail from an entry taking {placeholder}"));

            assert_eq!(written, thumbnail_file(&cache, &uri, ThumbnailFlavor::Normal));
            assert_eq!(
                fs::read(&argument).expect("the argument the program was given"),
                expected.as_bytes(),
                "{placeholder} is handed over as it is"
            );
            assert!(started.exists(), "the program ran for {placeholder}");
        }
    }

    /// A program for a test's thumbnailer: it touches `started`, writes its
    /// first argument to `argument`, and copies `handed.png` where it is
    /// asked.
    fn fake_program(folder: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let started = folder.join("started");
        let argument = folder.join("argument");
        let handed = folder.join("handed.png");
        let picture = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 64, 64).expect("a picture");
        picture.fill(0xcc_3333ff);
        picture.savev(&handed, "png", &[]).expect("the picture");
        let script = folder.join("ox-fake-thumbnailer");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\ntouch '{}'\nprintf '%s' \"$1\" > '{}'\ncp '{}' \"$2\"\n",
                started.display(),
                argument.display(),
                handed.display()
            ),
        )
        .expect("the script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("the mode");
        (script, started, argument)
    }

    /// The number `path` holds, waited for while the worker starts its
    /// program.
    fn pid_in(path: &Path) -> u32 {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(pid) = fs::read_to_string(path)
                .ok()
                .and_then(|text| text.trim().parse().ok())
            {
                return pid;
            }
            assert!(
                Instant::now() < deadline,
                "the thumbnailer never started its program"
            );
            thread::sleep(POLL);
        }
    }

    /// Whether `pid` still runs; a zombie that nobody reaps runs nothing,
    /// as in a container whose PID 1 does not.
    fn still_runs(pid: u32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            let state = stat
                .rsplit_once(')')
                .map(|(_, rest)| rest.trim().to_owned())
                .unwrap_or_default();
            let runs = !state.is_empty() && !state.starts_with('Z');
            if !runs || Instant::now() >= deadline {
                return runs;
            }
            thread::sleep(POLL);
        }
    }

    /// In bubblewrap a thumbnailer is given the item, read-only under a
    /// name of the sandbox's own, a private folder for its picture, and
    /// the folder it was installed in, read-only; the user's other files
    /// are out of its sight. Runs where bubblewrap
    /// can make its sandbox.
    ///
    /// parity: VIEW-057
    #[test]
    fn a_sandboxed_thumbnailer_sees_only_its_item() {
        let Some(sandbox) = Sandbox::find() else {
            eprintln!("skipped: bubblewrap cannot make its sandbox here");
            return;
        };
        let folder = tempfile::tempdir().expect("a temporary folder");
        let secret = folder.path().join("secret.txt");
        fs::write(&secret, b"another file of the user's").expect("a file");
        let escaped = folder.path().join("escaped");
        // The item is a picture, so the program can hand it back as its
        // own: what the app gets proves the program read it.
        let item = folder.path().join("Sprite.ab");
        let pixbuf = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 300, 200).expect("a picture");
        pixbuf.fill(0x3366_99ff);
        pixbuf.savev(&item, "png", &[]).expect("the item");
        // The program is installed in a folder of its own, which it sees
        // with the data it was installed with.
        let installed = folder.path().join("App");
        let data = installed.join("share/data");
        fs::create_dir_all(installed.join("bin")).expect("the install folder");
        fs::create_dir_all(installed.join("share")).expect("the install folder");
        fs::write(&data, b"installed with the program").expect("its data");
        let script = installed.join("bin/ox-sandboxed-thumbnailer");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 test \"$1\" = /tmp/openxplorer-item.ab || exit 1\n\
                 test \"$2\" = file:///tmp/openxplorer-item.ab || exit 2\n\
                 test -e '{secret}' && exit 3\n\
                 test -e '{data}' || exit 5\n\
                 (: > '{data}') 2>/dev/null && exit 6\n\
                 touch '{escaped}' 2>/dev/null\n\
                 (: > \"$1\") 2>/dev/null && exit 4\n\
                 cp \"$1\" \"$3\"\n",
                secret = secret.display(),
                data = data.display(),
                escaped = escaped.display(),
            ),
        )
        .expect("the script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("the mode");
        let mut catalogue = Catalogue::for_test(vec![Thumbnailer::for_test(
            &[script.to_str().expect("a path"), "%i", "%u", "%o", "%s"],
            &[BUNDLE],
        )]);
        catalogue.sandbox = Some(sandbox);
        let cache = folder.path().join("cache");
        let job = Job {
            cache_dir: cache.clone(),
            uri: gio::File::for_path(&item).uri().to_string(),
            content_type: BUNDLE.to_owned(),
            modified: 1_700_000_000,
            flavor: ThumbnailFlavor::Normal,
            size: None,
            shown: 128,
        };

        let written = write_thumbnail(&job, &catalogue, &gio::Cancellable::new())
            .expect("a thumbnail made in the sandbox");

        assert_eq!(written, thumbnail_file(&cache, &job.uri, ThumbnailFlavor::Normal));
        let thumbnail = Pixbuf::from_file(&written).expect("a PNG");
        assert_eq!((thumbnail.width(), thumbnail.height()), (128, 85));
        assert!(!escaped.exists(), "the program wrote nothing outside its folder");
        assert!(secret.exists() && item.exists());
    }

    /// A thumbnailer's limits: in a systemd user scope its processes
    /// share one memory, task and processor budget, the user manager's
    /// address is taken away before bubblewrap starts, and every process
    /// keeps the per-process limits; without systemd those alone apply,
    /// with room for the processes the user already runs.
    ///
    /// parity: VIEW-057
    #[test]
    fn a_thumbnailer_is_limited_in_a_scope_or_per_process() {
        let path = |name: &str| PathBuf::from(format!("/usr/bin/{name}"));
        let scope = Limits::Scope {
            systemd_run: path("systemd-run"),
            env: path("env"),
            prlimit: Some(path("prlimit")),
            nice: Some(path("nice")),
        };
        let words: Vec<String> = scope
            .words()
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        let at = |word: &str| words.iter().position(|each| each == word).expect(word);
        assert_eq!(words[..3], ["/usr/bin/systemd-run", "--user", "--scope"]);
        for property in [
            format!("--property=MemoryMax={MEMORY_LIMIT}"),
            format!("--property=TasksMax={TASKS}"),
            format!("--property=CPUQuota={CPU_QUOTA}"),
        ] {
            assert!(at(&property) < at("/usr/bin/env"), "{property} is the scope's");
        }
        assert!(at("XDG_RUNTIME_DIR") < at("/usr/bin/prlimit"));
        assert!(at("/usr/bin/prlimit") < at("/usr/bin/nice"));
        assert_eq!(words.last().map(String::as_str), Some("--"));
        assert!(scope.needs_runtime_dir());

        let process = Limits::Process {
            prlimit: Some(path("prlimit")),
            nice: Some(path("nice")),
        };
        let words: Vec<String> = process
            .words()
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert_eq!(words[0], "/usr/bin/prlimit");
        assert!(words.contains(&format!("--cpu={CPU_SECONDS}")));
        assert!(words.contains(&"--core=0".to_owned()));
        let nproc: u64 = words
            .iter()
            .find_map(|word| word.strip_prefix("--nproc="))
            .and_then(|limit| limit.parse().ok())
            .expect("a process limit");
        assert!(nproc > TASKS, "room for the user's own processes");
        assert!(!process.needs_runtime_dir());
        // Only a scope or prlimit limits memory, which a picture too large
        // for the app to decode needs.
        assert!(scope.limit_memory() && process.limit_memory());
        assert!(!Limits::Process {
            prlimit: None,
            nice: Some(path("nice"))
        }
        .limit_memory());
        assert!(!Limits::Unlimited.limit_memory());
        assert!(Limits::Unlimited.words().is_empty());
        assert_eq!(Limits::candidates().last(), Some(&Limits::Unlimited));

        // The scope's own limits do not need prlimit or nice: without them
        // it is still offered, first, and starts the program directly
        // after env.
        let systemd = Some((path("systemd-run"), path("env")));
        let candidates = Limits::candidates_of(systemd.clone(), None, None);
        assert_eq!(
            candidates,
            [
                Limits::Scope {
                    systemd_run: path("systemd-run"),
                    env: path("env"),
                    prlimit: None,
                    nice: None,
                },
                Limits::Unlimited
            ]
        );
        let words: Vec<String> = candidates[0]
            .words()
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect();
        assert!(words.contains(&format!("--property=MemoryMax={MEMORY_LIMIT}")));
        assert!(!words
            .iter()
            .any(|word| word.contains("prlimit") || word.contains("nice")));
        assert_eq!(words.last().map(String::as_str), Some("--"));
        // Either per-process program alone is used too.
        let nice_only = Limits::candidates_of(None, None, Some(path("nice")));
        assert_eq!(
            nice_only[0],
            Limits::Process {
                prlimit: None,
                nice: Some(path("nice"))
            }
        );
        assert_eq!(nice_only[0].words()[0], path("nice").into_os_string());
        assert_eq!(Limits::candidates_of(None, None, None), [Limits::Unlimited]);
    }

    /// A workspace an earlier run left, when the app was closed while its
    /// thumbnailer ran, is removed with what it holds; a recent one,
    /// another of the user's folders and a link are left alone.
    ///
    /// parity: VIEW-057
    #[test]
    fn workspaces_an_earlier_run_left_are_removed() {
        let parent = tempfile::tempdir().expect("a temporary folder");
        let aged = |path: &Path| {
            let old = std::time::SystemTime::now() - STALE_WORKSPACE - Duration::from_mins(1);
            fs::File::open(path)
                .and_then(|folder| folder.set_modified(old))
                .expect("an old time");
        };
        let stale = parent.path().join(format!("{WORKSPACE}0a1b2c3d"));
        fs::create_dir(&stale).expect("a workspace");
        fs::write(stale.join("openxplorer-item.pdf"), b"").expect("its item");
        fs::set_permissions(
            stale.join("openxplorer-item.pdf"),
            fs::Permissions::from_mode(0o444),
        )
        .expect("read-only");
        aged(&stale);
        let fresh = parent.path().join(format!("{WORKSPACE}4e5f6a7b"));
        fs::create_dir(&fresh).expect("a workspace in use");
        let other = parent.path().join("holiday-photos");
        fs::create_dir(&other).expect("another folder");
        aged(&other);
        // A folder of the user's whose name only starts like a workspace's
        // is never taken for one, however old.
        let lookalikes: Vec<PathBuf> = ["backup", "0a1b2c3", "0a1b2c3d4", "0A1B2C3D", "0a1b2c3g"]
            .iter()
            .map(|suffix| parent.path().join(format!("{WORKSPACE}{suffix}")))
            .collect();
        for lookalike in &lookalikes {
            fs::create_dir(lookalike).expect("a lookalike");
            fs::write(lookalike.join("notes.txt"), b"kept").expect("its file");
            aged(lookalike);
        }
        let kept = parent.path().join("kept");
        fs::create_dir(&kept).expect("a folder a link names");
        let link = parent.path().join(format!("{WORKSPACE}deadbeef"));
        std::os::unix::fs::symlink(&kept, &link).expect("a link");

        sweep_stale_workspaces(parent.path());

        assert!(!stale.exists(), "the leftover is gone");
        assert!(fresh.exists(), "a workspace in use stays");
        assert!(other.exists() && kept.exists() && link.exists());
        for lookalike in &lookalikes {
            assert!(
                lookalike.join("notes.txt").exists(),
                "{} stays",
                lookalike.display()
            );
        }
        assert!(is_workspace_name(&format!("{WORKSPACE}{:08x}", 0x0a1b_2c3d_u32)));
    }

    /// A sandboxed thumbnailer runs with its resource limits and at a
    /// lower priority than the app: no more data memory than
    /// [`MEMORY_LIMIT`], no file over [`FILE_SIZE_LIMIT`], no core dump.
    /// Runs where bubblewrap can make its sandbox and the computer has
    /// `prlimit` and `nice`.
    ///
    /// parity: VIEW-057
    #[test]
    fn a_sandboxed_thumbnailer_runs_within_its_limits() {
        let Some(sandbox) = Sandbox::find() else {
            eprintln!("skipped: bubblewrap cannot make its sandbox here");
            return;
        };
        let Sandbox::Bubblewrap { limits, .. } = &sandbox else {
            unreachable!("found sandboxes are bubblewrap's");
        };
        if *limits == Limits::Unlimited {
            eprintln!("skipped: prlimit or nice is missing, or refused here");
            return;
        }
        let folder = tempfile::tempdir().expect("a temporary folder");
        let item = folder.path().join("Level.ab");
        let pixbuf = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 64, 64).expect("a picture");
        pixbuf.fill(0x3366_99ff);
        pixbuf.savev(&item, "png", &[]).expect("the item");
        let installed = folder.path().join("App");
        fs::create_dir_all(installed.join("bin")).expect("the install folder");
        let script = installed.join("bin/ox-limited-thumbnailer");
        let own_niceness = rustix::process::getpriority_process(None).expect("the app's niceness");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\n\
                 test \"$(ulimit -c)\" = 0 || exit 1\n\
                 test \"$(ulimit -d)\" = {data_kib} || exit 2\n\
                 test \"$(ulimit -f)\" = {file_blocks} || exit 3\n\
                 test \"$(ulimit -t)\" = {cpu} || exit 5\n\
                 test \"$(nice)\" = {niceness} || exit 4\n\
                 cp \"$1\" \"$3\"\n",
                data_kib = MEMORY_LIMIT / 1024,
                // The shell counts files in blocks of 512 bytes.
                file_blocks = FILE_SIZE_LIMIT / 512,
                niceness = (own_niceness + NICENESS).min(19),
                cpu = CPU_SECONDS,
            ),
        )
        .expect("the script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("the mode");
        let mut catalogue = Catalogue::for_test(vec![Thumbnailer::for_test(
            &[script.to_str().expect("a path"), "%i", "%u", "%o", "%s"],
            &[BUNDLE],
        )]);
        catalogue.sandbox = Some(sandbox.clone());
        let cache = folder.path().join("cache");
        let job = Job {
            cache_dir: cache.clone(),
            uri: gio::File::for_path(&item).uri().to_string(),
            content_type: BUNDLE.to_owned(),
            modified: 1_700_000_000,
            flavor: ThumbnailFlavor::Normal,
            size: None,
            shown: 128,
        };

        assert!(
            write_thumbnail(&job, &catalogue, &gio::Cancellable::new()).is_some(),
            "the program saw its limits and wrote its picture"
        );
    }

    /// A thumbnailer installed outside the system's folders sees the
    /// folder it was installed in, read-only, but never the user's home,
    /// a folder directly in it or one holding the user's data; NixOS's
    /// store is shown to every one, and the home it gets is its own
    /// empty folder.
    ///
    /// parity: VIEW-057
    #[test]
    fn a_thumbnailer_sees_the_folder_it_was_installed_in() {
        let temporary = tempfile::tempdir().expect("a temporary folder");
        let root = fs::canonicalize(temporary.path()).expect("the folder");
        let home = root.join("home");
        let local = home.join(".local");
        let make = |path: &Path| {
            fs::create_dir_all(path.parent().expect("a folder")).expect("the folders");
            fs::write(path, b"#!/bin/sh\n").expect("the program");
        };
        for folder in [
            local.join("lib"),
            local.join("share/viewer"),
            local.join("share/keyrings"),
            home.join(".config"),
            home.join(".cache"),
        ] {
            fs::create_dir_all(folder).expect("a folder");
        }
        let user = UserFolders::of(
            &home,
            &[
                local.join("share"),
                home.join(".config"),
                home.join(".cache"),
                local.join("state"),
                root.join("run"),
            ],
        );
        let installed = root.join("opt/App/bin/viewer");
        let alone = root.join("opt/Tool/viewer");
        let user_installed = local.join("bin/viewer");
        let documents = home.join("Documents/viewer");
        let own_bin = home.join("bin/viewer");
        let in_home = home.join("viewer");
        for program in [
            &installed,
            &alone,
            &user_installed,
            &documents,
            &own_bin,
            &in_home,
        ] {
            make(program);
        }
        let linked = local.join("bin/linked");
        std::os::unix::fs::symlink(&installed, &linked).expect("the link");
        // A folder that is a link into the home folder is not shown.
        let into_home = root.join("opt/Linked");
        std::os::unix::fs::symlink(&home, &into_home).expect("the link");
        let through_link = into_home.join("bin/viewer");

        let folders = |program: &Path| program_folders(program, &user);
        assert_eq!(folders(&installed), [root.join("opt/App")]);
        assert_eq!(folders(&alone), [root.join("opt/Tool")]);
        // Of ~/.local, only its programs, libraries and the program's own
        // data are shown; the rest of ~/.local/share is the user's.
        assert_eq!(
            folders(&user_installed),
            [local.join("bin"), local.join("lib"), local.join("share/viewer")]
        );
        assert_eq!(
            folders(&linked),
            [local.join("bin"), local.join("lib"), root.join("opt/App")]
        );
        assert_eq!(folders(&through_link), [through_link.clone(), own_bin.clone()]);
        // A program kept among the user's files is shown alone.
        assert_eq!(folders(&documents), std::slice::from_ref(&documents));
        assert_eq!(folders(&own_bin), std::slice::from_ref(&own_bin));
        assert_eq!(folders(&in_home), std::slice::from_ref(&in_home));
        assert!(folders(Path::new("/usr/bin/true")).is_empty());
        assert!(folders(Path::new("/nix/store/0000-viewer/bin/viewer")).is_empty());
        assert!(folders(Path::new("/run/current-system/sw/bin/viewer")).is_empty());
        for refused in ["/", "/opt", "/tmp"] {
            assert!(!user.may_show(Path::new(refused)), "{refused}");
        }
        for refused in [
            &root,
            &home,
            &local,
            &local.join("share"),
            &home.join("Documents"),
        ] {
            assert!(!user.may_show(refused), "{}", refused.display());
        }
        assert!(!user.may_show(&root.join("opt/App/../../home/Documents/Taxes")));
    }

    /// bubblewrap's arguments show NixOS's store to every thumbnailer, its
    /// install folder read-only, and its private folder as its home; the
    /// user's home is not shown.
    ///
    /// parity: VIEW-057
    #[test]
    fn the_sandbox_shows_the_store_and_the_install_folder() {
        let home = Path::new("/home/someone");
        let app = Path::new("/opt/App");
        let workspace = Path::new("/tmp/openxplorer-thumbnailer-0000");
        let item = home.join("Sprite.ab");
        let arguments = sandbox_arguments(
            workspace,
            &item,
            Path::new("/tmp/openxplorer-item.ab"),
            &[app.to_path_buf()],
            true,
        );
        let has = |words: &[&OsStr]| {
            arguments
                .windows(words.len())
                .any(|window| window.iter().zip(words).all(|(argument, word)| argument == word))
        };
        let word = OsStr::new;
        for nix in ["/nix/store", "/run/current-system", "/run/opengl-driver"] {
            assert!(has(&[word("--ro-bind-try"), word(nix), word(nix)]), "{nix}");
        }
        assert!(has(&[word("--ro-bind"), app.as_os_str(), app.as_os_str()]));
        assert!(has(&[word("--setenv"), word("HOME"), word(INSIDE)]));
        assert!(has(&[word("--bind"), workspace.as_os_str(), word(INSIDE)]));
        assert!(has(&[word("--unshare-all")]));
        assert!(
            !arguments
                .iter()
                .any(|argument| argument.as_os_str() == home.as_os_str()),
            "the home folder is not shown"
        );
    }

    /// What a thumbnailer leaves is read only when it is a picture file of
    /// a sensible size: a link is not followed, and a pipe is not opened
    /// for a read that would never end.
    ///
    /// parity: VIEW-057
    #[test]
    fn only_a_picture_file_is_read_back() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let picture = folder.path().join("picture.png");
        let pixbuf = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 300, 200).expect("a picture");
        pixbuf.fill(0x3366_99ff);
        pixbuf.savev(&picture, "png", &[]).expect("the picture");
        let link = folder.path().join("link.png");
        std::os::unix::fs::symlink(&picture, &link).expect("the link");
        let pipe = folder.path().join("pipe.png");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &pipe,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            0,
        )
        .expect("the pipe");
        let large = folder.path().join("large.png");
        fs::File::create(&large)
            .and_then(|file| file.set_len(OUTPUT_SIZE_LIMIT + 1))
            .expect("the large file");

        let read = read_picture(&picture, 128).expect("a picture file is read");
        assert_eq!((read.width(), read.height()), (128, 85));
        assert!(read_picture(&link, 128).is_none(), "a link is not followed");
        assert!(read_picture(&pipe, 128).is_none(), "a pipe is not read");
        assert!(read_picture(&large, 128).is_none(), "a huge file is not read");
        // A PNG declaring a picture far larger than any thumbnail is not
        // decoded, nor is a file of another kind.
        let declared = folder.path().join("declared.png");
        let mut header = PNG_SIGNATURE.to_vec();
        header.extend_from_slice(&13_u32.to_be_bytes());
        header.extend_from_slice(b"IHDR");
        header.extend_from_slice(&100_000_u32.to_be_bytes());
        header.extend_from_slice(&100_000_u32.to_be_bytes());
        header.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        fs::write(&declared, &header).expect("the header");
        assert!(read_picture(&declared, 128).is_none(), "a bomb is not decoded");
        // A text chunk is dropped before decoding; the picture stays.
        let mut texted = fs::read(&picture).expect("the picture");
        let mut text = Vec::new();
        text.extend_from_slice(&10_u32.to_be_bytes());
        text.extend_from_slice(b"zTXtComment\0\0x");
        text.extend_from_slice(&[0, 0, 0, 0]);
        texted.splice(33..33, text);
        let drawn = drawn_png(&texted).expect("a PNG");
        assert!(!drawn.windows(4).any(|window| window == b"zTXt"));
        assert!(drawn.len() < texted.len());
        assert!(
            drawn_png(&texted[..texted.len() - 12]).is_none(),
            "a PNG without its end"
        );
        let other = folder.path().join("other.png");
        fs::write(&other, b"GIF89a, not a PNG at all").expect("the file");
        assert!(read_picture(&other, 128).is_none(), "only a PNG is read");
        // A folder the program locked is still removed with its files.
        let workspace = Workspace::new().expect("a workspace");
        let path = workspace.path().to_path_buf();
        let locked = path.join("locked");
        fs::create_dir(&locked).expect("a folder");
        fs::write(locked.join("kept"), b"left behind").expect("a file");
        // Folders nested deeper than a path may name, made as a program
        // makes them, one inside the other.
        let mut deep = rustix::fs::open(
            &path,
            rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .expect("the workspace");
        let long = "d".repeat(250);
        for _ in 0..20 {
            rustix::fs::mkdirat(&deep, long.as_str(), rustix::fs::Mode::RWXU).expect("a folder");
            deep = rustix::fs::openat(
                &deep,
                long.as_str(),
                rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )
            .expect("the folder");
        }
        drop(deep);
        // A link out of the workspace goes, and what it names stays.
        std::os::unix::fs::symlink(&picture, path.join("out")).expect("the link");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("the mode");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o500)).expect("the mode");
        drop(workspace);
        assert!(!path.exists(), "the workspace is gone");
        assert!(picture.exists(), "and a link in it was not followed");
        assert_eq!(extension_of(Path::new("/a/Clip.MP4")), ".MP4");
        assert_eq!(extension_of(Path::new("/a/odd.p n g")), "");
        assert_eq!(extension_of(Path::new("/a/none")), "");
    }
}
