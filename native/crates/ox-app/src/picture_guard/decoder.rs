// SPDX-License-Identifier: AGPL-3.0-only
//! Decoding a picture in a child process, so that no picture can take the
//! app down with it.
//!
//! gdk-pixbuf's loaders are C libraries (libpng, libjpeg, libtiff,
//! librsvg, and on newer systems glycin's glue), and a malformed file can
//! make one of them abort, crash or loop. [`super::decode_to_fit`]
//! therefore never runs them in the app: it keeps a small pool of
//! decoder processes, the app started again with [`DECODER_FLAG`], each
//! serving one picture at a time for many pictures in turn ([`Pool`]). A
//! picture's bytes are streamed to a decoder's standard input and its
//! pixels read back from its standard output. The decoder runs the same
//! guarded decoding as before ([`super::decode_here_to_fit`]), limits its
//! own processor time, memory and file size first, and, where bubblewrap
//! works, runs in the thumbnailers' sandbox without the network, the
//! session bus or any of the user's files
//! ([`crate::thumbnails::decoder_sandbox`]).
//!
//! The app waits at most the picture's time limit and a little more, and
//! kills the decoder when the caller cancels (the selection moved on). A
//! decoder that crashed, hung, was killed or wrote nonsense is a
//! [`Refusal`], and every caller shows the file's icon or "No preview
//! available" for one; the next picture starts a new decoder.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use rustix::process::{kill_process_group, waitid, Pid, Signal, WaitId, WaitIdOptions};

use super::{Decoded, FindSmaller, Limits, Refusal, Smaller, HEADER_LIMIT, READ_CHUNK};

/// The first argument that starts the app as a picture decoder, which
/// serves requests ([`REQUEST`]) on standard input until it ends.
pub(crate) const DECODER_FLAG: &str = "--ox-decode-picture";

/// What every answer starts with.
const MAGIC: &[u8; 8] = b"\0OXPIX1\0";

/// How much longer than the picture's own time limit the app waits for
/// the child, which needs a moment to start.
const GRACE: Duration = Duration::from_secs(3);

/// How often the app looks whether the child finished, was cancelled or
/// ran out of time.
const POLL: Duration = Duration::from_millis(5);

/// The memory the child may allocate (`RLIMIT_DATA`): a progressive JPEG
/// at the JPEG limit needs its coefficients in memory, and anything more
/// is a picture made to exhaust memory.
const MEMORY_LIMIT: u64 = 2 * 1024 * 1024 * 1024;

/// The most file descriptors the child may open: gdk-pixbuf's loaders
/// read their modules, and glycin starts loaders of its own.
const OPEN_FILES: u64 = 256;

/// The pixbuf options the child passes back: a cached thumbnail's keys
/// (`thumbnails::writer`).
const OPTIONS: [&str; 4] = [
    "tEXt::Thumb::URI",
    "tEXt::Thumb::MTime",
    "tEXt::Thumb::Size",
    "tEXt::Thumb::Mimetype",
];

/// The longest option value passed back.
const OPTION_LIMIT: usize = 64 * 1024;

/// What a refusal is called on the wire, and back.
const REFUSALS: [(u8, Refusal); 5] = [
    (1, Refusal::TooLarge { width: 0, height: 0 }),
    (2, Refusal::Unreadable),
    (3, Refusal::Damaged),
    (4, Refusal::TimedOut),
    (5, Refusal::Cancelled),
];

/// Where the picture's bytes come from.
pub(super) enum Source {
    /// A file GIO reads, on this computer or a share.
    File(gio::File),
    /// A file GIO reads, unless `smaller` finds a smaller copy of its
    /// picture in its first bytes to send instead, which sets `used`.
    Smaller {
        file: gio::File,
        smaller: FindSmaller,
        used: Arc<AtomicBool>,
    },
    /// A file the caller opened and checked itself.
    Reader(Box<dyn Read + Send>),
}

/// How the decoders are started on this computer, found once per run.
#[derive(Debug)]
enum Runner {
    /// A pool of decoder processes started with these words: the app
    /// itself, in bubblewrap where that works here.
    Pool(Pool),
    /// No child can be started here (the app's own program cannot be run
    /// again): pictures are decoded in the app, as before.
    InProcess,
}

static RUNNER: OnceLock<Runner> = OnceLock::new();

/// The picture `source` gives, decoded to fit `width` × `height` within
/// `limits` by a decoder process. Blocks.
pub(super) fn decode(
    source: Source,
    width: i32,
    height: i32,
    limits: Limits,
    cancellable: Option<&gio::Cancellable>,
) -> Result<Decoded, Refusal> {
    if cancellable.is_some_and(CancellableExt::is_cancelled) {
        return Err(Refusal::Cancelled);
    }
    match RUNNER.get_or_init(find_runner) {
        Runner::Pool(pool) => {
            let result = pool.decode(source, width, height, limits, cancellable);
            pool.stop_unused_later();
            result
        }
        Runner::InProcess => match source {
            Source::File(file) | Source::Smaller { file, .. } => {
                super::decode_here_to_fit(&file, width, height, limits, cancellable)
            }
            Source::Reader(mut reader) => {
                super::decode_reader_here_to_fit(&mut reader, width, height, limits, cancellable)
            }
        },
    }
}

/// The pictures in `pictures`, each decoded to fit `width` × `height`
/// within `limits` as [`decode`] decodes one, in one batch: by one decoder
/// process where they run, handing each result to `each` with its index as
/// it comes. Blocks.
pub(super) fn decode_batch(
    pictures: Vec<Vec<u8>>,
    width: i32,
    height: i32,
    limits: Limits,
    cancellable: Option<&gio::Cancellable>,
    each: &mut dyn FnMut(usize, Result<Decoded, Refusal>),
) {
    crate::thumbnails::trace::event("decode-batch", &pictures.len().to_string());
    match RUNNER.get_or_init(find_runner) {
        Runner::Pool(pool) => {
            pool.decode_batch(pictures, width, height, limits, cancellable, each);
            pool.stop_unused_later();
        }
        Runner::InProcess => {
            for (index, picture) in pictures.into_iter().enumerate() {
                let mut reader = std::io::Cursor::new(picture);
                each(
                    index,
                    super::decode_reader_here_to_fit(&mut reader, width, height, limits, cancellable),
                );
            }
        }
    }
}

/// How this computer runs the decoders: sandboxed where bubblewrap works
/// (with a `/proc` of its own, then without, as for the thumbnailers),
/// else on their own; each way is tried on a picture of one pixel.
fn find_runner() -> Runner {
    let Some(program) = program() else {
        glib::g_warning!(
            ox_core::LOG_DOMAIN,
            "The picture decoder cannot be started: pictures are decoded in the app"
        );
        return Runner::InProcess;
    };
    let mut candidates: Vec<Vec<OsString>> = Vec::new();
    if !cfg!(test) {
        for proc in [true, false] {
            candidates.extend(crate::thumbnails::decoder_sandbox(&program.0, proc));
        }
    }
    let mut plain = vec![program.0.clone().into_os_string()];
    plain.extend(program.1.iter().cloned());
    candidates.push(plain);
    if let Some(words) = candidates.into_iter().find(|words| works(words)) {
        return Runner::Pool(Pool::new(words));
    }
    glib::g_warning!(
        ox_core::LOG_DOMAIN,
        "The picture decoder does not run here: pictures are decoded in the app"
    );
    Runner::InProcess
}

/// Whether the decoder started with `words` decodes a picture of one
/// pixel.
fn works(words: &[OsString]) -> bool {
    let probe = Source::Reader(Box::new(std::io::Cursor::new(super::ONE_PIXEL_PNG)));
    run(words, probe, 1, 1, Limits::DISPLAY, None).is_ok_and(|decoded| decoded.width == 1)
}

/// The decoder's program and the arguments before its own: the running
/// app itself, by the path of its file (bubblewrap needs a path it can
/// show inside the sandbox; `/proc/self/exe` when the file was replaced
/// by an update while the app runs). In a test, the test program, made to
/// run [`tests::picture_decoder_child`] alone.
fn program() -> Option<(std::path::PathBuf, Vec<OsString>)> {
    let running = std::fs::read_link("/proc/self/exe")
        .ok()
        .filter(|path| path.is_file())
        .or_else(|| {
            let proc = std::path::Path::new("/proc/self/exe");
            proc.exists().then(|| proc.to_path_buf())
        })
        .or_else(|| std::env::current_exe().ok())?;
    let before: Vec<OsString> = if cfg!(test) {
        [
            "--exact",
            "picture_guard::decoder::tests::picture_decoder_child",
            "--nocapture",
            "--quiet",
            "--test-threads=1",
        ]
        .map(OsString::from)
        .to_vec()
    } else {
        Vec::new()
    };
    Some((running, before))
}

/// How many idle decoders are kept waiting for the next picture: the
/// thumbnail slots decode a few at a time, and each decoder serves one
/// picture at a time.
const POOL_SIZE: usize = 8;

/// How many pictures one decoder serves before it is replaced, so that
/// nothing a picture left in it (a leak, a fragmented heap) builds up.
const PICTURES_PER_DECODER: u32 = 500;

/// The processor time one decoder may use over its whole life, in
/// seconds; each picture is held to its own time limit by the app.
const DECODER_CPU_SECONDS: u64 = 600;

/// How long a decoder may take to take the rest of a picture back once
/// it answered, before it is replaced instead.
const RETURN_WAIT: Duration = Duration::from_secs(2);

/// The process IDs of the decoders the app keeps waiting for pictures,
/// for tests.
#[cfg(test)]
pub(crate) fn idle_decoder_ids() -> Vec<u32> {
    match RUNNER.get() {
        Some(Runner::Pool(pool)) => pool
            .idle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|decoder| decoder.child.0.id())
            .collect(),
        _ => Vec::new(),
    }
}

/// How long a decoder waits for another picture before it is stopped,
/// and how long the previews decoded for the folder views are kept once
/// nothing asks for one (`thumbnails`). Browsing a folder of photos keeps
/// both busy; once it is left, the decoders, about 20 MB each, and the
/// previews are let go instead of being held for as long as the app
/// runs. The next picture
/// starts a decoder again in a few milliseconds.
const UNUSED_LIMIT: Duration = Duration::from_secs(30);

/// [`UNUSED_LIMIT`] as a test shortened it, in milliseconds; 0 when not.
#[cfg(test)]
static UNUSED_LIMIT_IN_TESTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How long decoders and the previews they decoded may go unused before
/// they are let go ([`UNUSED_LIMIT`]).
pub(crate) fn unused_limit() -> Duration {
    #[cfg(test)]
    {
        let shortened = UNUSED_LIMIT_IN_TESTS.load(Ordering::Relaxed);
        if shortened > 0 {
            return Duration::from_millis(shortened);
        }
    }
    UNUSED_LIMIT
}

/// Shortens [`unused_limit`] for a test while this lives.
#[cfg(test)]
pub(crate) struct UnusedForTests;

#[cfg(test)]
impl UnusedForTests {
    pub(crate) fn shorten_to(limit: Duration) -> Self {
        let milliseconds = u64::try_from(limit.as_millis()).unwrap_or(u64::MAX).max(1);
        UNUSED_LIMIT_IN_TESTS.store(milliseconds, Ordering::Relaxed);
        // A check an earlier test left waiting for the whole limit would
        // come too late; the next picture starts one with the new limit.
        if let Some(Runner::Pool(pool)) = RUNNER.get() {
            pool.stopping_unused.store(false, Ordering::Release);
        }
        crate::thumbnails::restart_unused_check();
        Self
    }
}

#[cfg(test)]
impl Drop for UnusedForTests {
    fn drop(&mut self) {
        UNUSED_LIMIT_IN_TESTS.store(0, Ordering::Relaxed);
    }
}

/// The decoders kept idle, and how to start more.
#[derive(Debug)]
struct Pool {
    words: Vec<OsString>,
    idle: Mutex<Vec<Decoder>>,
    /// Set while a check for unused decoders is due on the main loop.
    stopping_unused: AtomicBool,
}

/// Starts decoders until `count` wait idle, on a thread of its own, so the
/// first thumbnails a view reads find their decoders started: one takes
/// some tens of milliseconds to start in its sandbox.
pub(super) fn warm_up(count: usize) {
    let _ = thread::Builder::new()
        .name("ox-picture-warm-up".to_owned())
        .spawn(move || {
            if let Runner::Pool(pool) = RUNNER.get_or_init(find_runner) {
                pool.warm_up(count.min(POOL_SIZE));
                // Started for pictures that may never be asked for: they
                // are stopped as any unused decoder is.
                pool.stop_unused_later();
            }
        });
}

impl Pool {
    /// Starts decoders until `count` wait idle.
    fn warm_up(&self, count: usize) {
        loop {
            if self.idle.lock().unwrap_or_else(PoisonError::into_inner).len() >= count {
                return;
            }
            let Ok(decoder) = Decoder::start(&self.words) else {
                return;
            };
            self.idle
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(decoder);
        }
    }

    fn new(words: Vec<OsString>) -> Self {
        Self {
            words,
            idle: Mutex::new(Vec::new()),
            stopping_unused: AtomicBool::new(false),
        }
    }

    /// Stops the idle decoders that waited at least `limit` for a picture;
    /// returns how long the next of the others has until it has waited
    /// that long, or `None` when no decoder waits.
    fn stop_unused(&self, limit: Duration) -> Option<Duration> {
        let (unused, due) = {
            let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            let (unused, waiting): (Vec<Decoder>, Vec<Decoder>) = idle
                .drain(..)
                .partition(|decoder| decoder.idle_since.elapsed() >= limit);
            *idle = waiting;
            let due = idle
                .iter()
                .map(|decoder| limit.saturating_sub(decoder.idle_since.elapsed()))
                .min();
            (unused, due)
        };
        // Dropping a decoder stops its process and waits for it, which is
        // done after the pool is unlocked.
        drop(unused);
        due
    }

    /// Stops the decoders that waited [`unused_limit`] for a picture, on
    /// the main loop once the first of them is due; again for the others
    /// while any decoder waits.
    fn stop_unused_later(&'static self) {
        if self.stopping_unused.swap(true, Ordering::AcqRel) {
            return;
        }
        self.stop_unused_after(unused_limit());
    }

    /// Checks for unused decoders after `delay`, then when the next one is
    /// due.
    fn stop_unused_after(&'static self, delay: Duration) {
        glib::timeout_add_once(delay, move || match self.stop_unused(unused_limit()) {
            // A decoder that served meanwhile waits from then on.
            Some(due) => self.stop_unused_after(due.max(Duration::from_millis(10))),
            None => self.stopping_unused.store(false, Ordering::Release),
        });
    }

    /// Decodes with an idle decoder, or a new one; a decoder that served
    /// well goes back to the pool, any other is stopped.
    fn decode(
        &self,
        source: Source,
        width: i32,
        height: i32,
        limits: Limits,
        cancellable: Option<&gio::Cancellable>,
    ) -> Result<Decoded, Refusal> {
        crate::thumbnails::trace::event("decode-request", &format!("{width}x{height}"));
        let decoder = match self.take_idle() {
            Some(decoder) => decoder,
            None => Decoder::start(&self.words)?,
        };
        let (result, kept) = decoder.decode(source, width, height, limits, cancellable);
        if let Some(decoder) = kept {
            let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
            if idle.len() < POOL_SIZE && decoder.served < PICTURES_PER_DECODER {
                idle.push(decoder);
            }
        }
        result
    }

    /// An idle decoder still running, if one is. One that ended while it
    /// waited (killed, or out of processor time) is dropped, which reaps
    /// it ([`stop`]), so it neither lingers as a zombie nor refuses the
    /// next picture as damaged.
    fn take_idle(&self) -> Option<Decoder> {
        let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        while let Some(decoder) = idle.pop() {
            if decoder.is_running() {
                return Some(decoder);
            }
        }
        None
    }
}

impl Pool {
    /// Decodes `pictures` in turn with one decoder, handing each result to
    /// `each` with its index as it comes: the cached thumbnails of a
    /// screenful of tiles cost one request and one wait rather than one of
    /// each a picture. A picture that crashes or hangs its decoder is
    /// refused alone, and the pictures after it go to another decoder.
    /// The pictures are shared with the thread that writes them to each
    /// decoder, never copied: a batch of large cached thumbnails, a few
    /// of them at once, would otherwise be held twice.
    fn decode_batch(
        &self,
        pictures: Vec<Vec<u8>>,
        width: i32,
        height: i32,
        limits: Limits,
        cancellable: Option<&gio::Cancellable>,
        each: &mut dyn FnMut(usize, Result<Decoded, Refusal>),
    ) {
        let pictures: Arc<[Vec<u8>]> = pictures.into();
        let mut start = 0;
        while start < pictures.len() {
            if cancellable.is_some_and(CancellableExt::is_cancelled) {
                (start..pictures.len()).for_each(|index| each(index, Err(Refusal::Cancelled)));
                return;
            }
            let decoder = match self.take_idle().map_or_else(|| Decoder::start(&self.words), Ok) {
                Ok(decoder) => decoder,
                Err(refusal) => {
                    (start..pictures.len()).for_each(|index| each(index, Err(refusal)));
                    return;
                }
            };
            let (answered, kept) = decoder.decode_many(
                (Arc::clone(&pictures), start),
                width,
                height,
                limits,
                cancellable,
                &mut |index, result| {
                    each(start + index, result);
                },
            );
            start += answered.max(1);
            if let Some(decoder) = kept {
                let mut idle = self.idle.lock().unwrap_or_else(PoisonError::into_inner);
                if idle.len() < POOL_SIZE && decoder.served < PICTURES_PER_DECODER {
                    idle.push(decoder);
                }
            }
        }
    }
}

/// Starts a decoder with `words`, decodes `source` with it and stops it.
fn run(
    words: &[OsString],
    source: Source,
    width: i32,
    height: i32,
    limits: Limits,
    cancellable: Option<&gio::Cancellable>,
) -> Result<Decoded, Refusal> {
    Decoder::start(words)?
        .decode(source, width, height, limits, cancellable)
        .0
}

/// One decoder process, waiting for pictures.
#[derive(Debug)]
struct Decoder {
    child: Process,
    stdin: std::process::ChildStdin,
    /// Its answers, read off its standard output by a thread of their own:
    /// each one whole, or nothing more once it ended or lied.
    answers: mpsc::Receiver<Vec<u8>>,
    /// The most the next answer may be, which the reading thread holds to.
    limit: Arc<std::sync::atomic::AtomicU64>,
    /// How many pictures it decoded.
    served: u32,
    /// When it last finished a picture, from which it waits for the next.
    idle_since: Instant,
}

impl Decoder {
    /// Whether the decoder's process has not ended. It is not reaped here:
    /// until [`stop`] reaps it its number stays its own, so the kill there
    /// reaches no other process that took the number over.
    fn is_running(&self) -> bool {
        let Some(pid) = i32::try_from(self.child.0.id()).ok().and_then(Pid::from_raw) else {
            return false;
        };
        let ended = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        matches!(waitid(WaitId::Pid(pid), ended), Ok(None))
    }

    /// Starts a decoder with `words`.
    fn start(words: &[OsString]) -> Result<Self, Refusal> {
        crate::thumbnails::trace::event("decoder-start", "");
        let (program, before) = words.split_first().ok_or(Refusal::Unreadable)?;
        let mut command = Command::new(program);
        command
            .args(before)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // The child shows nothing and talks to nobody: it is handed none
            // of the app's environment beyond what finds gdk-pixbuf's loaders
            // and the user's language.
            .env_clear()
            .envs(std::env::vars_os().filter(|(name, _)| name.to_str().is_some_and(passed_on)))
            // A group of its own, so stopping it stops whatever it started.
            .process_group(0);
        if cfg!(test) {
            command.env(TEST_DECODER, "1");
        } else {
            command.arg(DECODER_FLAG);
        }
        let mut child = Process(spawn_lasting(command).map_err(|_| Refusal::Unreadable)?);
        let (Some(stdin), Some(stdout)) = (child.0.stdin.take(), child.0.stdout.take()) else {
            return Err(Refusal::Unreadable);
        };
        let (sender, answers) = mpsc::channel();
        let limit = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let reading = Arc::clone(&limit);
        thread::Builder::new()
            .name("ox-picture-answers".to_owned())
            .spawn(move || {
                let mut stdout = std::io::BufReader::new(stdout);
                while let Some(answer) = read_frame(&mut stdout, &reading) {
                    if sender.send(answer).is_err() {
                        return;
                    }
                }
            })
            .map_err(|_| Refusal::Unreadable)?;
        Ok(Self {
            child,
            stdin,
            answers,
            limit,
            served: 0,
            idle_since: Instant::now(),
        })
    }

    /// Decodes `source`: the result, and the decoder again when it can
    /// serve another picture (it answered, and took the rest of this one
    /// back in time). A decoder that crashed, hung past the time limit,
    /// lied or was no longer wanted is stopped.
    fn decode(
        self,
        source: Source,
        width: i32,
        height: i32,
        limits: Limits,
        cancellable: Option<&gio::Cancellable>,
    ) -> (Result<Decoded, Refusal>, Option<Self>) {
        self.limit
            .store(answer_limit(width, height, limits), Ordering::Relaxed);
        // Drop any answer left from an earlier picture: there is none, as
        // each is taken before the decoder is reused.
        while self.answers.try_recv().is_ok() {}
        let request = request_header(width, height, limits);
        let answered = Arc::new(AtomicBool::new(false));
        let (give_back, returned) = mpsc::channel();
        let stdin = self.stdin;
        feed(
            source,
            stdin,
            request,
            Arc::clone(&answered),
            cancellable.cloned(),
            give_back,
        );
        let deadline = Instant::now() + limits.time.saturating_add(GRACE);
        let outcome = loop {
            match self.answers.recv_timeout(POLL) {
                Ok(answer) => break Ok(answer),
                Err(mpsc::RecvTimeoutError::Disconnected) => break Err(Refusal::Damaged),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if cancellable.is_some_and(CancellableExt::is_cancelled) {
                break Err(Refusal::Cancelled);
            }
            if Instant::now() >= deadline {
                break Err(Refusal::TimedOut);
            }
        };
        answered.store(true, Ordering::Relaxed);
        let child = self.child;
        let answer = match outcome {
            Ok(answer) => answer,
            Err(refusal) => {
                if refusal == Refusal::Damaged {
                    glib::g_debug!(
                        ox_core::LOG_DOMAIN,
                        "A picture's decoder ended without an answer: the picture is not shown"
                    );
                }
                drop(child);
                return (Err(refusal), None);
            }
        };
        let result = parse_answer(&answer);
        // A decoder that lowered its limits for this picture ends after it.
        if answer.first() == Some(&ENDING_MARK) {
            drop(child);
            return (result, None);
        }
        // The decoder serves the next picture once it has taken the rest of
        // this one, which the feeding thread ends and hands back.
        // A decoder that did not take the rest in time is dropped, which
        // stops it.
        let kept = returned
            .recv_timeout(RETURN_WAIT)
            .ok()
            .flatten()
            .map(|stdin| Self {
                child,
                stdin,
                answers: self.answers,
                limit: self.limit,
                served: self.served.saturating_add(1),
                idle_since: Instant::now(),
            });
        (result, kept)
    }
}

impl Decoder {
    /// Decodes the pictures of `batch` from its index on in turn, all of
    /// them sent at once by a thread of their own and answered in order,
    /// counted from that index: how many were answered (the picture a
    /// decoder crashed, hung or ended on is answered by its refusal), and
    /// the decoder again when it answered them all and can serve more.
    fn decode_many(
        self,
        (batch, from): (Arc<[Vec<u8>]>, usize),
        width: i32,
        height: i32,
        limits: Limits,
        cancellable: Option<&gio::Cancellable>,
        each: &mut dyn FnMut(usize, Result<Decoded, Refusal>),
    ) -> (usize, Option<Self>) {
        let count = batch.len().saturating_sub(from);
        self.limit
            .store(answer_limit(width, height, limits), Ordering::Relaxed);
        while self.answers.try_recv().is_ok() {}
        let request = request_header(width, height, limits);
        let (give_back, returned) = mpsc::channel();
        let mut stdin = self.stdin;
        let spawned = thread::Builder::new()
            .name("ox-picture-batch".to_owned())
            .spawn(move || {
                let pictures = batch.get(from..).unwrap_or_default();
                let sent = pictures.iter().try_for_each(|picture| {
                    stdin.write_all(&request)?;
                    for chunk in picture.chunks(READ_CHUNK) {
                        stdin.write_all(&u32::try_from(chunk.len()).unwrap_or(0).to_le_bytes())?;
                        stdin.write_all(chunk)?;
                    }
                    stdin.write_all(&0_u32.to_le_bytes())
                });
                let sent = sent.and_then(|()| stdin.flush());
                let _ = give_back.send(sent.ok().map(|()| stdin));
            });
        if spawned.is_err() {
            (0..count).for_each(|index| each(index, Err(Refusal::Unreadable)));
            return (count, None);
        }
        for index in 0..count {
            let deadline = Instant::now() + limits.time.saturating_add(GRACE);
            let outcome = loop {
                match self.answers.recv_timeout(POLL) {
                    Ok(answer) => break Ok(answer),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break Err(Refusal::Damaged),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                if cancellable.is_some_and(CancellableExt::is_cancelled) {
                    break Err(Refusal::Cancelled);
                }
                if Instant::now() >= deadline {
                    break Err(Refusal::TimedOut);
                }
            };
            match outcome {
                Ok(answer) => {
                    each(index, parse_answer(&answer));
                    if answer.first() == Some(&ENDING_MARK) {
                        return (index + 1, None);
                    }
                }
                Err(Refusal::Cancelled) => {
                    (index..count).for_each(|index| each(index, Err(Refusal::Cancelled)));
                    return (count, None);
                }
                Err(refusal) => {
                    each(index, Err(refusal));
                    return (index + 1, None);
                }
            }
        }
        let kept = returned
            .recv_timeout(RETURN_WAIT)
            .ok()
            .flatten()
            .map(|stdin| Self {
                child: self.child,
                stdin,
                answers: self.answers,
                limit: self.limit,
                served: self
                    .served
                    .saturating_add(u32::try_from(count).unwrap_or(u32::MAX)),
                idle_since: Instant::now(),
            });
        (count, kept)
    }
}

/// What starts a request for a picture `width` × `height` within `limits`.
fn request_header(width: i32, height: i32, limits: Limits) -> Vec<u8> {
    let mut request = REQUEST.to_vec();
    request.extend_from_slice(&width.to_le_bytes());
    request.extend_from_slice(&height.to_le_bytes());
    request.extend_from_slice(&limits.max_pixels.to_le_bytes());
    request.extend_from_slice(&limits.max_jpeg_pixels.to_le_bytes());
    let milliseconds = u64::try_from(limits.time.as_millis()).unwrap_or(u64::MAX);
    request.extend_from_slice(&milliseconds.to_le_bytes());
    request
}

/// A decoder's process, stopped with everything it started when dropped.
#[derive(Debug)]
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        stop(&mut self.0);
    }
}

/// What starts every request: then the width, height, pixel limits and
/// time limit, little-endian, then the picture in chunks, each its
/// length (`u32`) and its bytes, ended by a chunk of no bytes.
const REQUEST: &[u8; 8] = b"\0OXREQ1\0";

/// What starts every answer on the wire, before its length (`u64`).
const FRAME: &[u8; 8] = b"\0OXFRM1\0";

/// The next answer `stdout` gives, of at most `limit` bytes, the limit of
/// the request it answers, read once its length has come (the request is
/// made after this starts waiting): `None` when the decoder ended, or
/// wrote one larger than that or nonsense. Bytes before the frame (a test
/// harness's own lines) are skipped.
fn read_frame(stdout: &mut impl Read, limit: &std::sync::atomic::AtomicU64) -> Option<Vec<u8>> {
    let mut window = [0_u8; 8];
    let mut seen = 0_usize;
    let mut byte = [0_u8; 1];
    // Only the first answer may follow other output; a few kilobytes of
    // it at most.
    for _ in 0..64 * 1024 {
        stdout.read_exact(&mut byte).ok()?;
        window.rotate_left(1);
        window[7] = byte[0];
        seen += 1;
        if seen >= 8 && &window == FRAME {
            let mut length = [0_u8; 8];
            stdout.read_exact(&mut length).ok()?;
            let length = u64::from_le_bytes(length);
            if length > limit.load(Ordering::Relaxed) {
                return None;
            }
            let mut answer = vec![0; usize::try_from(length).ok()?];
            stdout.read_exact(&mut answer).ok()?;
            return Some(answer);
        }
    }
    None
}

/// Whether the child is handed the environment variable `name`.
fn passed_on(name: &str) -> bool {
    matches!(
        name,
        "PATH"
            | "LANG"
            | "LANGUAGE"
            | "XDG_DATA_DIRS"
            | "GDK_PIXBUF_MODULE_FILE"
            | "GDK_PIXBUF_MODULEDIR"
            | "LD_LIBRARY_PATH"
    ) || name.starts_with("LC_")
}

/// Reads the next chunk of a picture into the buffer: how much it read,
/// `None` on an error.
type ReadChunk = dyn FnMut(&mut [u8]) -> Option<usize>;

/// The smaller copy of the picture `whole` reads, when `smaller` finds one
/// in its first bytes, which sets `used`; else the picture `whole` reads,
/// from its first byte on. No more than [`HEADER_LIMIT`] is read to tell,
/// and nothing is read twice.
fn smaller_or_whole(mut whole: Box<ReadChunk>, smaller: &FindSmaller, used: &AtomicBool) -> Box<ReadChunk> {
    let mut start = Vec::new();
    let mut buffer = vec![0; READ_CHUNK];
    let mut ended = false;
    while start.len() < HEADER_LIMIT {
        let Some(read) = whole(&mut buffer).filter(|read| *read > 0) else {
            ended = true;
            break;
        };
        start.extend_from_slice(&buffer[..read]);
        match smaller(&start) {
            Smaller::ReadOn => {}
            Smaller::None => break,
            Smaller::Picture(picture) => {
                used.store(true, Ordering::Relaxed);
                let mut picture = std::io::Cursor::new(picture);
                return Box::new(move |buffer: &mut [u8]| picture.read(buffer).ok());
            }
        }
    }
    let mut start = std::io::Cursor::new(start);
    Box::new(move |buffer: &mut [u8]| match start.read(buffer).ok()? {
        0 if ended => Some(0),
        0 => whole(buffer),
        read => Some(read),
    })
}

/// Sends `request`, then `source` in chunks, then the end, to a decoder's
/// `stdin`, on a thread of its own, so a decoder that stops reading (it
/// decoded a GIF's first frame, refused the header, or hangs) never holds
/// the caller. The picture's bytes stop once `answered` is set or
/// `cancellable` is cancelled, and the end is sent then; `stdin` is
/// handed back through `give_back` once the request is complete, or
/// `None` when it could not be. A read that blocks (a share that stopped
/// answering) leaves only this thread waiting, and the decoder is stopped
/// instead of handed back.
fn feed(
    source: Source,
    mut stdin: std::process::ChildStdin,
    request: Vec<u8>,
    answered: Arc<AtomicBool>,
    cancellable: Option<gio::Cancellable>,
    give_back: mpsc::Sender<Option<std::process::ChildStdin>>,
) {
    let spawned = thread::Builder::new()
        .name("ox-picture-feed".to_owned())
        .spawn(move || {
            let sent = (|| -> Option<()> {
                stdin.write_all(&request).ok()?;
                let mut buffer = vec![0; READ_CHUNK];
                let open = |file: gio::File| {
                    file.read(cancellable.as_ref()).ok().map(|stream| {
                        let cancellable = cancellable.clone();
                        Box::new(move |buffer: &mut [u8]| stream.read(buffer, cancellable.as_ref()).ok())
                            as Box<ReadChunk>
                    })
                };
                let mut next: Option<Box<ReadChunk>> = match source {
                    Source::File(file) => open(file),
                    Source::Smaller { file, smaller, used } => {
                        open(file).map(|whole| smaller_or_whole(whole, &smaller, &used))
                    }
                    Source::Reader(mut reader) => {
                        Some(Box::new(move |buffer: &mut [u8]| reader.read(buffer).ok()) as Box<ReadChunk>)
                    }
                };
                while let Some(read_chunk) = next.as_mut() {
                    let stopped = answered.load(Ordering::Relaxed)
                        || cancellable.as_ref().is_some_and(CancellableExt::is_cancelled);
                    if stopped {
                        break;
                    }
                    let Some(read) = read_chunk(&mut buffer).filter(|read| *read > 0) else {
                        break;
                    };
                    let bytes = buffer.get(..read)?;
                    stdin.write_all(&u32::try_from(read).ok()?.to_le_bytes()).ok()?;
                    stdin.write_all(bytes).ok()?;
                }
                next.take();
                stdin.write_all(&0_u32.to_le_bytes()).ok()?;
                stdin.flush().ok()
            })();
            let _ = give_back.send(sent.map(|()| stdin));
        });
    // Without a thread the request is never sent, and the caller's wait
    // ends at the time limit.
    let _ = spawned;
}

/// The most the app reads of the child's answer: the pixels of the
/// largest picture `limits` let it decode to fit `width` × `height`, at
/// four bytes a pixel and padded rows, and room for the options.
fn answer_limit(width: i32, height: i32, limits: Limits) -> u64 {
    let side = |side: i32| u64::try_from(side.max(1)).unwrap_or(1);
    let fit = side(width).saturating_mul(side(height));
    let largest = limits.max_pixels.max(limits.max_jpeg_pixels);
    // A vector picture is drawn at the size asked for, however large.
    let pixels = fit.min(largest.max(super::MAX_PIXELS));
    pixels
        .saturating_mul(4)
        .saturating_add(side(height).saturating_mul(8))
        .saturating_add(1024 * 1024)
}

/// A start request for the thread that starts decoders: the command, and
/// where to send the process it started.
type SpawnRequest = (Command, mpsc::Sender<std::io::Result<Child>>);

/// Starts `command` on a thread that lasts as long as the app, rather than
/// on the caller's.
///
/// bubblewrap's `--die-with-parent` (`PR_SET_PDEATHSIG`) kills the sandbox
/// when the thread that started it ends, not when the app does: the
/// kernel counts that thread as its parent. The pool's decoders are started
/// from GIO's worker threads, which end once idle for a while, so an idle
/// decoder died with its thread and lay in the pool unreaped until the next
/// picture found it dead. Started here, a decoder ends with the app alone.
fn spawn_lasting(mut command: Command) -> std::io::Result<Child> {
    static SPAWNER: OnceLock<Option<mpsc::Sender<SpawnRequest>>> = OnceLock::new();
    let spawner = SPAWNER.get_or_init(|| {
        let (requests, received) = mpsc::channel::<SpawnRequest>();
        thread::Builder::new()
            .name("ox-picture-spawner".to_owned())
            .spawn(move || {
                for (mut command, reply) in received {
                    let _ = reply.send(command.spawn());
                }
            })
            .ok()
            .map(|_| requests)
    });
    let Some(spawner) = spawner else {
        // No thread could be started: the caller's thread is all there is.
        return command.spawn();
    };
    let (reply, started) = mpsc::channel();
    if let Err(mpsc::SendError((mut command, _))) = spawner.send((command, reply)) {
        return command.spawn();
    }
    started
        .recv()
        .unwrap_or_else(|_| Err(std::io::Error::other("the decoder spawner ended")))
}

/// Kills the process group `child` leads, and reaps the child.
fn stop(child: &mut Child) {
    let group = i32::try_from(child.id())
        .ok()
        .and_then(Pid::from_raw)
        .is_some_and(|group| kill_process_group(group, Signal::KILL).is_ok());
    if !group {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// Reads an answer in `bytes`: [`MAGIC`], then a status byte, then for a
/// decoded picture its own size, the decoded size, row stride, alpha,
/// options and pixels; for a refusal its size. Nothing the child wrote is
/// taken as it is: every length and size is checked before it is used.
fn parse_answer(bytes: &[u8]) -> Result<Decoded, Refusal> {
    let start = find(bytes, MAGIC).ok_or(Refusal::Unreadable)?;
    let mut reader = Wire(bytes.get(start + MAGIC.len()..).ok_or(Refusal::Unreadable)?);
    let bad = Refusal::Unreadable;
    let status = reader.byte().ok_or(bad)?;
    if status != 0 {
        let (_, refusal) = REFUSALS
            .iter()
            .find(|(code, _)| *code == status)
            .copied()
            .ok_or(bad)?;
        if let Refusal::TooLarge { .. } = refusal {
            let width = reader.int().ok_or(bad)?;
            let height = reader.int().ok_or(bad)?;
            return Err(Refusal::TooLarge { width, height });
        }
        return Err(refusal);
    }
    let own_width = reader.int().ok_or(bad)?;
    let own_height = reader.int().ok_or(bad)?;
    let width = reader.int().ok_or(bad)?;
    let height = reader.int().ok_or(bad)?;
    let rowstride = reader.int().ok_or(bad)?;
    let has_alpha = match reader.byte().ok_or(bad)? {
        0 => false,
        1 => true,
        _ => return Err(bad),
    };
    let channels: usize = if has_alpha { 4 } else { 3 };
    let mut options = Vec::new();
    let count = reader.length().ok_or(bad)?;
    if count > OPTIONS.len() {
        return Err(bad);
    }
    for _ in 0..count {
        let key = reader.text().ok_or(bad)?;
        let value = reader.text().ok_or(bad)?;
        if OPTIONS.contains(&key.as_str()) {
            options.push((key, value));
        }
    }
    let pixels = reader.rest();
    let (Ok(columns), Ok(rows), Ok(stride)) = (
        usize::try_from(width),
        usize::try_from(height),
        usize::try_from(rowstride),
    ) else {
        return Err(bad);
    };
    let row = columns.checked_mul(channels).ok_or(bad)?;
    // The last row may be unpadded, as gdk-pixbuf keeps it.
    let needed = stride
        .checked_mul(rows.checked_sub(1).ok_or(bad)?)
        .and_then(|before| before.checked_add(row))
        .ok_or(bad)?;
    let whole = stride.checked_mul(rows).ok_or(bad)?;
    let fits = columns > 0 && rows > 0 && stride >= row && stride - row < 64 && pixels.len() == needed;
    if !fits || own_width <= 0 || own_height <= 0 {
        return Err(bad);
    }
    let mut padded = Vec::with_capacity(whole);
    padded.extend_from_slice(pixels);
    padded.resize(whole, 0);
    let pixbuf = Pixbuf::from_bytes(
        &glib::Bytes::from_owned(padded),
        Colorspace::Rgb,
        has_alpha,
        8,
        width,
        height,
        rowstride,
    );
    for (key, value) in &options {
        pixbuf.set_option(key, value);
    }
    Ok(Decoded {
        pixbuf,
        width: own_width,
        height: own_height,
    })
}

/// Reads `bytes` as the decoder's frames and answers, and as the app's
/// requests, for the fuzz targets: what each side reads from the other.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_answer(bytes: &[u8]) {
    let _ = parse_answer(bytes);
    let limit = std::sync::atomic::AtomicU64::new(64 * 1024 * 1024);
    let mut stream = bytes;
    while let Some(frame) = read_frame(&mut stream, &limit) {
        let _ = parse_answer(&frame);
    }
    let mut stream = bytes;
    while read_request(&mut stream).is_some() {}
}

/// Serves one request for the picture `picture`, sent in the pieces
/// `cuts` gives, as the decoder process does, within `limits`, for the
/// fuzz targets; then reads the answer as the app does.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_serve(picture: &[u8], cuts: &[usize], fit: (i32, i32), limits: Limits) {
    // A vector picture is drawn under resource limits of its own, which
    // would apply to the fuzzing process.
    if super::vector::may_be_vector(picture) {
        return;
    }
    IN_CHILD.store(true, Ordering::Relaxed);
    let mut request = REQUEST.to_vec();
    for value in [fit.0, fit.1] {
        request.extend_from_slice(&value.to_le_bytes());
    }
    let millis = u64::try_from(limits.time.as_millis()).unwrap_or(u64::MAX);
    for value in [limits.max_pixels, limits.max_jpeg_pixels, millis] {
        request.extend_from_slice(&value.to_le_bytes());
    }
    let mut from = 0;
    for &cut in cuts.iter().chain(std::iter::once(&picture.len())) {
        let to = cut.clamp(from, picture.len());
        if to > from {
            request.extend_from_slice(&u32::try_from(to - from).unwrap_or(u32::MAX).to_le_bytes());
            request.extend_from_slice(&picture[from..to]);
        }
        from = to;
    }
    request.extend_from_slice(&0_u32.to_le_bytes());
    let mut output = Vec::new();
    let _ = serve(&mut request.as_slice(), &mut output);
    let limit = std::sync::atomic::AtomicU64::new(u64::MAX);
    if let Some(answer) = read_frame(&mut output.as_slice(), &limit) {
        let answer = answer.strip_prefix(&[ENDING_MARK]).unwrap_or(&answer);
        let _ = parse_answer(answer);
    }
}

/// Where `needle` first starts in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// Reads the answer's fields in order.
struct Wire<'a>(&'a [u8]);

impl Wire<'_> {
    fn take(&mut self, count: usize) -> Option<&[u8]> {
        let (taken, rest) = (self.0.get(..count)?, self.0.get(count..)?);
        self.0 = rest;
        Some(taken)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn int(&mut self) -> Option<i32> {
        Some(i32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn length(&mut self) -> Option<usize> {
        usize::try_from(u32::from_le_bytes(self.take(4)?.try_into().ok()?)).ok()
    }

    fn text(&mut self) -> Option<String> {
        let length = self.length().filter(|length| *length <= OPTION_LIMIT)?;
        String::from_utf8(self.take(length)?.to_vec()).ok()
    }

    fn rest(&self) -> &[u8] {
        self.0
    }
}

/// The answer the child writes for `result`.
fn answer(result: &Result<Decoded, Refusal>) -> Vec<u8> {
    let mut bytes = MAGIC.to_vec();
    let int = |bytes: &mut Vec<u8>, value: i32| bytes.extend_from_slice(&value.to_le_bytes());
    let length = |bytes: &mut Vec<u8>, value: usize| {
        bytes.extend_from_slice(&u32::try_from(value).unwrap_or(u32::MAX).to_le_bytes());
    };
    match result {
        Ok(decoded) => {
            let pixbuf = &decoded.pixbuf;
            // Anything but 8-bit RGB is not passed on.
            if pixbuf.bits_per_sample() != 8 || pixbuf.n_channels() != if pixbuf.has_alpha() { 4 } else { 3 }
            {
                bytes.push(3);
                return bytes;
            }
            bytes.push(0);
            for value in [
                decoded.width,
                decoded.height,
                pixbuf.width(),
                pixbuf.height(),
                pixbuf.rowstride(),
            ] {
                int(&mut bytes, value);
            }
            bytes.push(u8::from(pixbuf.has_alpha()));
            let options: Vec<(&str, glib::GString)> = OPTIONS
                .iter()
                .filter_map(|key| Some((*key, pixbuf.option(key)?)))
                .filter(|(_, value)| value.len() <= OPTION_LIMIT)
                .collect();
            length(&mut bytes, options.len());
            for (key, value) in options {
                length(&mut bytes, key.len());
                bytes.extend_from_slice(key.as_bytes());
                length(&mut bytes, value.len());
                bytes.extend_from_slice(value.as_bytes());
            }
            bytes.extend_from_slice(&pixbuf.read_pixel_bytes());
        }
        Err(refusal) => {
            let code = REFUSALS
                .iter()
                .find(|(_, known)| std::mem::discriminant(known) == std::mem::discriminant(refusal))
                .map_or(2, |(code, _)| *code);
            bytes.push(code);
            if let Refusal::TooLarge { width, height } = refusal {
                int(&mut bytes, *width);
                int(&mut bytes, *height);
            }
        }
    }
    bytes
}

/// The picture's chunks as the decoder reads them: each its length and
/// its bytes, until a chunk of no bytes ends it.
struct Chunks<'a, R: Read> {
    input: &'a mut R,
    /// What is left of the chunk being read.
    left: usize,
    /// The chunk of no bytes was read.
    ended: bool,
}

impl<R: Read> Read for Chunks<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        while self.left == 0 {
            if self.ended {
                return Ok(0);
            }
            let mut length = [0_u8; 4];
            self.input.read_exact(&mut length)?;
            self.left = usize::try_from(u32::from_le_bytes(length)).unwrap_or(0);
            self.ended = self.left == 0;
        }
        let wanted = buffer.len().min(self.left);
        let read = self.input.read(&mut buffer[..wanted])?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= read;
        Ok(read)
    }
}

impl<R: Read> Chunks<'_, R> {
    /// Reads what is left of the picture, to the chunk that ends it.
    fn drain(&mut self) -> bool {
        let mut buffer = [0_u8; 8192];
        loop {
            match self.read(&mut buffer) {
                Ok(0) => return true,
                Ok(_) => {}
                Err(_) => return false,
            }
        }
    }
}

/// The parameters after a request's [`REQUEST`]: `None` at the end of the
/// input or for anything else.
fn read_request(input: &mut impl Read) -> Option<(i32, i32, Limits)> {
    let mut start = [0_u8; 8];
    input.read_exact(&mut start).ok()?;
    if &start != REQUEST {
        return None;
    }
    let mut fields = [0_u8; 32];
    input.read_exact(&mut fields).ok()?;
    let int = |at: usize| Some(i32::from_le_bytes(fields.get(at..at + 4)?.try_into().ok()?));
    let long = |at: usize| Some(u64::from_le_bytes(fields.get(at..at + 8)?.try_into().ok()?));
    let limits = Limits {
        max_pixels: long(8)?,
        max_jpeg_pixels: long(16)?,
        time: Duration::from_millis(long(24)?),
    };
    Some((int(0)?, int(4)?, limits))
}

/// Set in a decoder process, which then draws a vector picture itself.
static IN_CHILD: AtomicBool = AtomicBool::new(false);

/// Set once a picture lowered this decoder's limits: it ends after
/// answering for that picture, and the app does not keep it.
static ENDING: AtomicBool = AtomicBool::new(false);

/// What comes before the [`MAGIC`] of the answer of a decoder that ends
/// after it, so the app drops that decoder rather than handing it another
/// picture. [`parse_answer`] reads the answer from its magic on.
const ENDING_MARK: u8 = b'E';

/// True in a picture decoder process.
pub(super) fn in_child() -> bool {
    IN_CHILD.load(Ordering::Relaxed)
}

/// Makes this decoder end after it answers for the picture it decodes.
pub(super) fn end_after_this_picture() {
    ENDING.store(true, Ordering::Relaxed);
}

/// Serves requests from `input` until it ends: decodes each picture and
/// writes its answer to `output` as soon as it is known, then takes the
/// rest of the picture. What a decoder process runs.
fn serve(input: &mut impl Read, output: &mut impl Write) -> bool {
    while let Some((width, height, limits)) = read_request(input) {
        let mut chunks = Chunks {
            input: &mut *input,
            left: 0,
            ended: false,
        };
        #[cfg(test)]
        if width == tests::CRASH_WIDTH {
            std::process::abort();
        }
        #[cfg(test)]
        let result = {
            let mut head = Vec::new();
            let _ = (&mut chunks)
                .take(tests::CRASH_PICTURE.len() as u64)
                .read_to_end(&mut head);
            if head == tests::CRASH_PICTURE {
                std::process::abort();
            }
            let mut reader = std::io::Cursor::new(head).chain(&mut chunks);
            super::decode_reader_here_to_fit(&mut reader, width, height, limits, None)
        };
        #[cfg(not(test))]
        let result = super::decode_reader_here_to_fit(&mut chunks, width, height, limits, None);
        let ending = ENDING.load(Ordering::Relaxed);
        let mut answer = answer(&result);
        if ending {
            answer.insert(0, ENDING_MARK);
        }
        let written = output
            .write_all(FRAME)
            .and_then(|()| output.write_all(&u64::try_from(answer.len()).unwrap_or(u64::MAX).to_le_bytes()))
            .and_then(|()| output.write_all(&answer))
            .and_then(|()| output.flush());
        if ending {
            return written.is_ok();
        }
        if written.is_err() || !chunks.drain() {
            return false;
        }
    }
    true
}

/// Limits the decoder process's own resources: a picture that keeps it
/// busy, or makes it allocate without end, is stopped by the kernel too;
/// it writes no file larger than a picture's pixels and leaves no core.
///
/// The file size limit is not 0: glycin's loaders, which gdk-pixbuf runs
/// on Fedora, Arch and openSUSE, inherit it, and size the shared memory
/// they hand the pixels back in with `ftruncate`, which the kernel holds
/// to that limit; at 0 every picture failed there.
fn limit_resources() {
    for (resource, limit) in [
        (rustix::process::Resource::Cpu, DECODER_CPU_SECONDS),
        (rustix::process::Resource::Data, MEMORY_LIMIT),
        (rustix::process::Resource::Fsize, MEMORY_LIMIT),
        (rustix::process::Resource::Core, 0),
        (rustix::process::Resource::Nofile, OPEN_FILES),
    ] {
        let inherited = rustix::process::getrlimit(resource).maximum;
        let limit = inherited.map_or(limit, |hard| hard.min(limit));
        let _ = rustix::process::setrlimit(
            resource,
            rustix::process::Rlimit {
                current: Some(limit),
                maximum: Some(limit),
            },
        );
    }
}

/// Serves the requests on standard input: what the decoder process does.
fn serve_standard_input() -> bool {
    IN_CHILD.store(true, Ordering::Relaxed);
    limit_resources();
    let mut input = std::io::BufReader::new(std::io::stdin().lock());
    let mut output = std::io::stdout().lock();
    serve(&mut input, &mut output)
}

/// Runs the app as a picture decoder when `arguments` ask for it. Returns
/// the exit status then, `None` for every other command line.
pub(crate) fn run_as_decoder(arguments: &[String]) -> Option<glib::ExitCode> {
    if arguments.get(1).map(String::as_str) != Some(DECODER_FLAG) {
        return None;
    }
    Some(if serve_standard_input() {
        glib::ExitCode::SUCCESS
    } else {
        glib::ExitCode::FAILURE
    })
}

/// The environment variable that makes a test program a decoder.
const TEST_DECODER: &str = "OX_TEST_PICTURE_DECODER";

#[cfg(test)]
pub(crate) mod tests;
