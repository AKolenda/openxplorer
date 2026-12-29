// SPDX-License-Identifier: AGPL-3.0-only
//! What the Details tab of Properties reads from a picture, a video or an
//! audio file (PROP-034).
//!
//! A file is untrusted input, and reading it may be slow (a share) or
//! large, so it is read in a child process: the app itself, started again
//! with [`READER_FLAG`]. The child limits its own processor time and memory, reads at
//! most the start of a picture ([`picture`]) or lets `GStreamer` read a
//! video or audio file ([`streams`]), and writes what it
//! found as JSON. The app waits at most [`READ_TIMEOUT`] for it and stops
//! it then, or when the Properties window closes; a child that crashed,
//! hung or wrote nonsense only leaves the tab without its media rows.
//! The values are read only: nothing here writes to the file.

mod picture;
mod streams;

pub(crate) use picture::HeadReader;

/// Reads `bytes` as a video or audio file, as the reader process does with
/// `GStreamer`, and the Preview pane's rows of what it found, for the fuzz
/// targets. The bytes are written to a file in `folder` first.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_streams(bytes: &[u8], folder: &std::path::Path) {
    let path = folder.join("fuzz.media");
    if std::fs::write(&path, bytes).is_err() {
        return;
    }
    let uri = gio::File::for_path(&path).uri();
    let size = u64::try_from(bytes.len()).ok();
    // Both kinds read the streams alike; the rows differ.
    let details = read_details(&uri, MediaKind::Video, size);
    for kind in [MediaKind::Video, MediaKind::Audio] {
        let _ = crate::properties::pane_media_rows(kind, &details);
    }
}

/// Reads `head` as the start of a picture, as the reader process does, and
/// `head` as the reader's JSON, as the app does, with the Preview pane's
/// rows of each, for the fuzz targets.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_details(head: &[u8]) {
    let mut details = MediaDetails::default();
    picture::read_picture(head, &mut details);
    let _ = crate::properties::pane_media_rows(MediaKind::Picture, &details);
    if let Ok(text) = std::str::from_utf8(head) {
        if let Some(time) = NaiveDateTime::parse_exif(text) {
            let _ = time.local_unix_seconds();
        }
    }
    if let Ok(details) = serde_json::from_slice::<MediaDetails>(head) {
        for kind in [MediaKind::Picture, MediaKind::Video, MediaKind::Audio] {
            let _ = crate::properties::pane_media_rows(kind, &details);
        }
    }
}

use std::ffi::OsStr;
use std::io::Read;
use std::time::Duration;

use gtk::gio;
use gtk::gio::prelude::*;
use gtk::glib;
use serde::{Deserialize, Serialize};

/// The first argument that starts the app as the Details reader.
pub(crate) const READER_FLAG: &str = "--ox-read-media-details";
/// The argument in place of a picture's address when the app hands the
/// reader the picture's first bytes itself, on standard input.
const FROM_STDIN: &str = "-";
/// How long the app waits for the reader.
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// The processor time the reader may use, in seconds.
const READER_CPU_SECONDS: u64 = 20;
/// The memory the reader may allocate, in bytes: room for a decoded 8K
/// frame and a cover picture, and a stop for a file that asks for more.
const READER_MEMORY_BYTES: u64 = 1 << 30;
/// The most the app reads from the reader.
const OUTPUT_LIMIT: usize = 256 * 1024;

/// Which of Windows' layouts a file's Details take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum MediaKind {
    /// A picture: Description, Origin, Image, Camera, Advanced photo.
    Picture,
    /// A video: Description, Video, Audio, Media, Origin, Content.
    Video,
    /// An audio file: Description, Media, Audio, Origin, Content.
    Audio,
}

impl MediaKind {
    /// The kind of a file of `content_type`, if it has media details.
    pub(crate) fn for_content_type(content_type: &str) -> Option<Self> {
        let mime = gio::content_type_get_mime_type(content_type)
            .map_or_else(|| content_type.to_owned(), String::from);
        if mime.starts_with("image/") {
            Some(Self::Picture)
        } else if mime.starts_with("video/") {
            Some(Self::Video)
        } else if mime.starts_with("audio/") {
            Some(Self::Audio)
        } else {
            None
        }
    }

    const fn argument(self) -> &'static str {
        match self {
            Self::Picture => "picture",
            Self::Video => "video",
            Self::Audio => "audio",
        }
    }

    fn from_argument(argument: &str) -> Option<Self> {
        [Self::Picture, Self::Video, Self::Audio]
            .into_iter()
            .find(|kind| kind.argument() == argument)
    }
}

/// A date and time without a time zone, as EXIF writes it: the camera's
/// local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NaiveDateTime {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
}

impl NaiveDateTime {
    /// `2026:05:01 10:30:00`, as EXIF writes a date.
    pub(crate) fn parse_exif(text: &str) -> Option<Self> {
        // Read as bytes: a broken byte the reader turned into a
        // replacement character must never be sliced through.
        let text = text.trim().as_bytes();
        let number = |range: std::ops::Range<usize>| {
            let digits = text.get(range)?;
            digits
                .iter()
                .all(u8::is_ascii_digit)
                .then(|| std::str::from_utf8(digits).ok()?.parse::<i32>().ok())
                .flatten()
        };
        let separators = [(4, b':'), (7, b':'), (10, b' '), (13, b':'), (16, b':')];
        let well_formed = text.len() == 19
            && separators
                .iter()
                .all(|(at, separator)| text.get(*at) == Some(separator));
        if !well_formed {
            return None;
        }
        let date = Self {
            year: number(0..4)?,
            month: number(5..7)?,
            day: number(8..10)?,
            hour: number(11..13)?,
            minute: number(14..16)?,
            second: number(17..19)?,
        };
        let in_range = (1..=12).contains(&date.month)
            && (1..=31).contains(&date.day)
            && (0..24).contains(&date.hour)
            && (0..60).contains(&date.minute)
            && (0..61).contains(&date.second)
            && date.year > 0;
        in_range.then_some(date)
    }

    /// The moment in this computer's time zone, in seconds since the Unix
    /// epoch.
    pub(crate) fn local_unix_seconds(self) -> Option<u64> {
        let time = glib::DateTime::from_local(
            self.year,
            self.month,
            self.day,
            self.hour,
            self.minute,
            f64::from(self.second),
        )
        .ok()?;
        u64::try_from(time.to_unix()).ok()
    }
}

/// What the reader found in one file. Every field is optional: Windows'
/// rows without a value here are left out.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct MediaDetails {
    // Description
    pub title: Option<String>,
    pub subject: Option<String>,
    /// Stars, 0 to 5.
    pub rating: Option<u8>,
    /// The format keeps a rating, so an unrated file shows empty stars.
    pub rating_readable: bool,
    pub tags: Option<String>,
    pub comments: Option<String>,
    // Origin
    pub authors: Option<String>,
    pub date_taken: Option<NaiveDateTime>,
    pub program_name: Option<String>,
    pub copyright: Option<String>,
    pub publisher: Option<String>,
    pub encoded_by: Option<String>,
    // Image
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Horizontal and vertical dots per inch.
    pub resolution: Option<(f64, f64)>,
    pub bit_depth: Option<u32>,
    /// EXIF's `ColorSpace`: 1 is sRGB, 65535 uncalibrated.
    pub color_space: Option<u16>,
    // Camera
    pub camera_maker: Option<String>,
    pub camera_model: Option<String>,
    pub f_number: Option<f64>,
    /// Seconds, as a fraction.
    pub exposure_time: Option<(u32, u32)>,
    pub iso: Option<u32>,
    pub exposure_bias: Option<f64>,
    /// Millimetres.
    pub focal_length: Option<f64>,
    pub metering_mode: Option<u16>,
    pub flash: Option<u16>,
    pub focal_length_35mm: Option<u32>,
    // Advanced photo
    pub lens_maker: Option<String>,
    pub lens_model: Option<String>,
    pub exposure_program: Option<u16>,
    pub white_balance: Option<u16>,
    pub exif_version: Option<String>,
    // Video
    /// Nanoseconds.
    pub length: Option<u64>,
    pub frame_width: Option<u32>,
    pub frame_height: Option<u32>,
    /// Bits per second.
    pub data_rate: Option<u32>,
    pub total_bitrate: Option<u32>,
    /// Frames per second, as a fraction.
    pub frame_rate: Option<(u32, u32)>,
    // Audio
    pub audio_bitrate: Option<u32>,
    pub channels: Option<u32>,
    /// Hertz.
    pub sample_rate: Option<u32>,
    // Media
    pub artists: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<u32>,
    pub track: Option<u32>,
    pub genre: Option<String>,
    // Content
    pub composers: Option<String>,
    pub conductors: Option<String>,
}

/// Reads the details of the file at `uri`, of `size` bytes, on the calling
/// thread. This is what the reader process runs.
pub(crate) fn read_details(uri: &str, kind: MediaKind, size: Option<u64>) -> MediaDetails {
    let mut details = MediaDetails::default();
    match kind {
        MediaKind::Picture => {
            if let Some(head) = read_head(uri) {
                picture::read_picture(&head, &mut details);
            }
        }
        MediaKind::Video | MediaKind::Audio => streams::read_streams(uri, size, &mut details),
    }
    details
}

/// The bytes at the start of the picture at `uri` that its details are
/// read from.
fn read_head(uri: &str) -> Option<Vec<u8>> {
    let stream = gio::File::for_uri(uri).read(gio::Cancellable::NONE).ok()?;
    HeadReader::read(|buffer| {
        let (read, _) = stream.read_all(buffer, gio::Cancellable::NONE).ok()?;
        Some(read)
    })
}

/// The details in `head`, a picture's first bytes.
fn details_in(head: &[u8]) -> MediaDetails {
    let mut details = MediaDetails::default();
    picture::read_picture(head, &mut details);
    details
}

/// Runs the app as the Details reader when `arguments` ask for it:
/// `<app> --ox-read-media-details <kind> <uri> [size]`, or a picture's first
/// bytes on standard input for [`FROM_STDIN`]. Returns the exit status
/// then, `None` for every other command line.
pub(crate) fn run_as_reader(arguments: &[String]) -> Option<glib::ExitCode> {
    if arguments.get(1).map(String::as_str) != Some(READER_FLAG) {
        return None;
    }
    let (Some(kind), Some(uri)) = (
        arguments.get(2).and_then(|kind| MediaKind::from_argument(kind)),
        arguments.get(3),
    ) else {
        return Some(glib::ExitCode::FAILURE);
    };
    let size = arguments.get(4).and_then(|size| size.parse().ok());
    // A file that keeps the reader busy, or makes it allocate without end,
    // is stopped by the kernel too. The memory limit is on written data
    // (RLIMIT_DATA), not address space: GStreamer's threads reserve far more
    // than they use. A refused allocation aborts the reader.
    for (resource, limit) in [
        (rustix::process::Resource::Cpu, READER_CPU_SECONDS),
        (rustix::process::Resource::Data, READER_MEMORY_BYTES),
    ] {
        let limit = rustix::process::Rlimit {
            current: Some(limit),
            maximum: Some(limit),
        };
        let _ = rustix::process::setrlimit(resource, limit);
    }
    let details = if uri == FROM_STDIN {
        let mut head = Vec::new();
        if std::io::stdin().lock().read_to_end(&mut head).is_err() {
            return Some(glib::ExitCode::FAILURE);
        }
        details_in(&head)
    } else {
        read_details(uri, kind, size)
    };
    match serde_json::to_string(&details) {
        Ok(json) => {
            println!("{json}");
            Some(glib::ExitCode::SUCCESS)
        }
        Err(_) => Some(glib::ExitCode::FAILURE),
    }
}

/// The reader process of one Properties window, which stops it when the
/// window closes.
#[derive(Debug, Clone, Default)]
pub(crate) struct ReaderProcess(std::rc::Rc<std::cell::RefCell<Option<gio::Subprocess>>>);

impl ReaderProcess {
    /// Stops the reader, if it still runs.
    pub(crate) fn stop(&self) {
        if let Some(process) = self.0.take() {
            process.force_exit();
        }
    }
}

/// Reads the details of the file at `uri` in a reader process; `None` when
/// it could not start, failed, or did not finish within [`READ_TIMEOUT`].
pub(crate) async fn read_in_reader(
    uri: &str,
    kind: MediaKind,
    size: Option<u64>,
    process: &ReaderProcess,
) -> Option<MediaDetails> {
    // Tests read in the test process, which is not the app.
    if cfg!(test) {
        let uri = uri.to_owned();
        return gio::spawn_blocking(move || read_details(&uri, kind, size))
            .await
            .ok();
    }
    let size = size.map(|size| size.to_string()).unwrap_or_default();
    run_reader([kind.argument(), uri, &size], None, process).await
}

/// Reads the details of the picture that starts with `head` in a reader
/// process, as [`read_in_reader`] reads a file's.
pub(crate) async fn read_head_in_reader(head: Vec<u8>, process: &ReaderProcess) -> Option<MediaDetails> {
    if cfg!(test) {
        return gio::spawn_blocking(move || details_in(&head)).await.ok();
    }
    let arguments = [MediaKind::Picture.argument(), FROM_STDIN, ""];
    run_reader(arguments, Some(glib::Bytes::from_owned(head)), process).await
}

/// What the reader started with `arguments`, and `input` on its standard
/// input, found.
async fn run_reader(
    arguments: [&str; 3],
    input: Option<glib::Bytes>,
    process: &ReaderProcess,
) -> Option<MediaDetails> {
    let program = reader_program()?;
    let [kind, uri, size] = arguments.map(OsStr::new);
    let arguments = [program.as_os_str(), OsStr::new(READER_FLAG), kind, uri, size];
    let output = run_with_timeout(&arguments, input, READ_TIMEOUT, process).await?;
    serde_json::from_slice(&output).ok()
}

/// The program the reader runs: the running app itself, through
/// `/proc/self/exe`, which reaches it even after a package update replaced
/// its file while it runs (the path [`std::env::current_exe`] gives then
/// names a deleted file, which cannot be started); that path where
/// `/proc` is not mounted.
pub(crate) fn reader_program() -> Option<std::path::PathBuf> {
    let running = std::path::Path::new("/proc/self/exe");
    if running.exists() {
        return Some(running.to_path_buf());
    }
    std::env::current_exe().ok()
}

/// Runs `arguments` without the display, with `input` on its standard
/// input, and returns what it wrote if it finished well within `timeout`;
/// it is stopped otherwise.
async fn run_with_timeout(
    arguments: &[&OsStr],
    input: Option<glib::Bytes>,
    timeout: Duration,
    process: &ReaderProcess,
) -> Option<Vec<u8>> {
    let mut flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
    if input.is_some() {
        flags |= gio::SubprocessFlags::STDIN_PIPE;
    }
    let launcher = gio::SubprocessLauncher::new(flags);
    // The reader shows nothing, so it never connects to the display.
    launcher.unsetenv("DISPLAY");
    launcher.unsetenv("WAYLAND_DISPLAY");
    let child = launcher.spawn(arguments).ok()?;
    process.stop();
    process.0.replace(Some(child.clone()));
    let finished = glib::future_with_timeout(timeout, child.communicate_future(input.as_ref())).await;
    let output = match finished {
        Ok(Ok((Some(output), _))) if child.is_successful() => Some(output.to_vec()),
        _ => None,
    };
    if process.0.borrow().as_ref() == Some(&child) {
        process.stop();
    }
    output.filter(|output| output.len() <= OUTPUT_LIMIT)
}

#[cfg(test)]
pub(crate) mod tests;
