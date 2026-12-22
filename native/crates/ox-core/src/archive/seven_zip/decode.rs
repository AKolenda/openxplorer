// SPDX-License-Identifier: AGPL-3.0-only
//! Decoding the data of a 7z archive's blocks with the `sevenz-rust2` crate.
//!
//! The crate decodes a block by handing each of its files to a callback
//! in turn. Here that runs on one thread for the whole archive, which
//! opens the archive again and reads its headers once, then decodes the
//! blocks the reader asks for, one after another, and sends their files'
//! data over a short channel; the reader takes it a chunk at a time, as
//! it reads a ZIP or TAR member. An archive that is not solid has a block
//! for every file, so starting a thread, opening the archive and reading
//! all of its headers again for each one would cost far more than
//! decoding a small file. The thread stops as soon as the reader is
//! dropped or the user cancels, and after any failure: the next block
//! asked for starts a new one.
//!
//! The archive opened again must be the one whose headers were checked
//! (the same length and start header), and the crate is given only the
//! header checked by `header`, placed after the archive's own bytes, never
//! the archive's own: a packed header is not unpacked again, and a header
//! that leaves out the optional substreams record gets an empty one.

use std::io::{self, Read, Seek, SeekFrom};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sevenz_rust2::{Archive, BlockDecoder, Password};

use super::header::{self, Block, LZMA, LZMA2, SIGNATURE_HEADER_BYTES};
use super::{damaged, Parsed};
use crate::archive::source::{ArchiveOpener, ArchiveStream};
use crate::archive::ArchiveError;
use crate::transfer::Cancellation;

/// The bytes of one message of data.
const CHUNK: usize = 64 * 1024;
/// Chunks waiting for the reader: a little decoding ahead, never more.
const CHANNEL_CHUNKS: usize = 4;
/// How often a reader waiting for data looks at its cancellation.
const POLL: Duration = Duration::from_millis(100);

/// What the decoding thread sends, with the number of the request it
/// answers.
enum Message {
    /// The file at this index starts.
    Start(usize),
    /// Its next bytes.
    Data(Vec<u8>),
    /// It has ended, checksum checked.
    End,
    /// Decoding failed; the thread has stopped.
    Failed(ArchiveError),
}

/// A block the reader asks for, numbered: a newer request ends the
/// decoding of the block before.
struct Request {
    number: u64,
    block: usize,
    /// The password an encrypted block is decrypted with.
    password: Option<String>,
}

/// The blocks of one archive, decoded on a thread of its own.
pub(super) struct BlockStream {
    opener: Arc<dyn ArchiveOpener>,
    uri: String,
    parsed: Arc<Parsed>,
    cancel: Cancellation,
    /// The thread, once started and until it stops.
    thread: Option<DecoderThread>,
    /// The last request.
    request: u64,
    /// The block being decoded, if any.
    block: Option<usize>,
    /// The password it is decrypted with.
    password: Option<String>,
    /// The first file whose data has not been handed out.
    next_file: usize,
}

/// The reader's side of a decoding thread.
struct DecoderThread {
    requests: Sender<Request>,
    receiver: Receiver<(u64, Message)>,
    /// The request the thread is to answer; it drops a block as soon as
    /// a newer one is made.
    current: Arc<AtomicU64>,
    /// The first file whose data the reader wants; earlier ones are
    /// decoded but not sent.
    wanted: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Drop for DecoderThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl BlockStream {
    /// The blocks of the archive at `uri`, whose headers are `parsed`;
    /// nothing is opened or decoded before a block is asked for.
    pub(super) fn new(
        opener: Arc<dyn ArchiveOpener>,
        uri: String,
        parsed: Arc<Parsed>,
        cancel: Cancellation,
    ) -> Self {
        Self {
            opener,
            uri,
            parsed,
            cancel,
            thread: None,
            request: 0,
            block: None,
            password: None,
            next_file: 0,
        }
    }

    /// The first file whose data has not been handed out.
    pub(super) fn next_file(&self) -> usize {
        self.next_file
    }

    /// Whether this stream can still hand out file `file` of block
    /// `block`: it decodes that block, with `password`, and has not
    /// passed the file.
    pub(super) fn can_reach(&self, block: usize, file: usize, password: Option<&str>) -> bool {
        self.block == Some(block) && self.next_file <= file && self.password.as_deref() == password
    }

    /// Starts decoding block `block` from its start, for file `file`,
    /// dropping the block decoded before; an encrypted block is decrypted
    /// with `password`.
    pub(super) fn start(&mut self, block: usize, file: usize, password: Option<String>) {
        self.request += 1;
        self.block = Some(block);
        self.password.clone_from(&password);
        self.next_file = 0;
        let request = Request {
            number: self.request,
            block,
            password,
        };
        let request = match &self.thread {
            Some(thread) => {
                thread.wanted.store(file, Ordering::SeqCst);
                thread.current.store(request.number, Ordering::SeqCst);
                match thread.requests.send(request) {
                    Ok(()) => return,
                    // The thread stopped after a failure: a new one.
                    Err(unsent) => unsent.0,
                }
            }
            None => request,
        };
        let thread = DecoderThread::spawn(
            Arc::clone(&self.opener),
            self.uri.clone(),
            Arc::clone(&self.parsed),
            self.cancel.clone(),
            file,
            request.number,
        );
        // A thread that could not start has dropped its receiver: the
        // reader then finds the channel closed and reports a failure.
        let _ = thread.requests.send(request);
        self.thread = Some(thread);
    }

    /// Skips to file `file` and returns its data.
    ///
    /// # Errors
    ///
    /// The decoding's failure, or a cancellation.
    pub(super) fn member(&mut self, file: usize) -> Result<MemberChunks<'_>, ArchiveError> {
        if let Some(thread) = &self.thread {
            thread.wanted.store(file, Ordering::SeqCst);
        }
        loop {
            match self.receive()? {
                Message::Start(index) if index == file => break,
                Message::Start(index) if index > file => return Err(ArchiveError::DamagedSevenZip),
                Message::Start(_) | Message::Data(_) | Message::End => {}
                Message::Failed(error) => return Err(error),
            }
        }
        self.next_file = file + 1;
        Ok(MemberChunks {
            stream: self,
            pending: Vec::new(),
            offset: 0,
            is_finished: false,
        })
    }

    /// The next message answering the last request, looking at the
    /// cancellation while waiting.
    fn receive(&mut self) -> Result<Message, ArchiveError> {
        let received = self.wait_for_message();
        if !matches!(received, Ok(Message::Start(_) | Message::Data(_) | Message::End)) {
            // The thread stops after a failure, and is not waited for after
            // a cancellation: the next block asked for starts a new one.
            self.thread = None;
            self.block = None;
            self.password = None;
        }
        received
    }

    /// The next message answering the last request; those answering
    /// earlier ones are dropped.
    fn wait_for_message(&self) -> Result<Message, ArchiveError> {
        let Some(thread) = &self.thread else {
            return Err(ArchiveError::DamagedSevenZip);
        };
        loop {
            self.cancel.check()?;
            match thread.receiver.recv_timeout(POLL) {
                Ok((number, message)) if number == self.request => return Ok(message),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(ArchiveError::DamagedSevenZip),
            }
        }
    }
}

/// The data of one file, as the decoding thread sends it.
pub(super) struct MemberChunks<'a> {
    stream: &'a mut BlockStream,
    pending: Vec<u8>,
    offset: usize,
    is_finished: bool,
}

impl MemberChunks<'_> {
    /// Waits for the file's first bytes, or its end, without handing them
    /// out: a block that cannot be decoded fails here.
    pub(super) fn prime(&mut self) -> Result<(), ArchiveError> {
        while self.offset >= self.pending.len() && !self.is_finished {
            match self.stream.receive()? {
                Message::Data(data) => {
                    self.pending = data;
                    self.offset = 0;
                }
                Message::End => self.is_finished = true,
                Message::Failed(error) => return Err(error),
                Message::Start(_) => return Err(ArchiveError::DamagedSevenZip),
            }
        }
        Ok(())
    }

    /// Reads the next bytes into `buffer`; 0 at the file's end.
    pub(super) fn read(&mut self, buffer: &mut [u8]) -> Result<usize, ArchiveError> {
        self.prime()?;
        if self.offset >= self.pending.len() {
            return Ok(0);
        }
        let count = buffer.len().min(self.pending.len() - self.offset);
        buffer[..count].copy_from_slice(&self.pending[self.offset..self.offset + count]);
        self.offset += count;
        Ok(count)
    }
}

impl DecoderThread {
    /// Starts the thread, which is to answer request `first` first and
    /// send the data of file `wanted` on.
    fn spawn(
        opener: Arc<dyn ArchiveOpener>,
        uri: String,
        parsed: Arc<Parsed>,
        cancel: Cancellation,
        wanted: usize,
        first: u64,
    ) -> Self {
        let (requests, waiting) = channel();
        let (sender, receiver) = sync_channel(CHANNEL_CHUNKS);
        let current = Arc::new(AtomicU64::new(first));
        let wanted = Arc::new(AtomicUsize::new(wanted));
        let stop = Arc::new(AtomicBool::new(false));
        let decoding = Decoding {
            sender,
            requests: waiting,
            current: Arc::clone(&current),
            wanted: Arc::clone(&wanted),
            stop: Arc::clone(&stop),
            cancel,
            source_failure: SourceFailure::default(),
        };
        let spawned = std::thread::Builder::new()
            .name("ox-7z-decoder".to_owned())
            .spawn(move || decoding.run(opener.as_ref(), &uri, &parsed));
        drop(spawned);
        Self {
            requests,
            receiver,
            current,
            wanted,
            stop,
        }
    }
}

/// How the decoding of one block ended.
enum Decoded {
    /// Every file was sent, or the reader asked for another block.
    Done,
    /// It failed: the error is sent and the thread stops.
    Failed(ArchiveError),
}

/// The archive as the decoding thread reads it.
struct OpenArchive {
    source: Box<dyn ArchiveStream>,
    /// Lists only the files with data: the crate decodes as many files of a
    /// block as have data, counted from its first, so an empty file or a
    /// folder between them would leave the last one out.
    archive: Archive,
    /// The index of each of its files among all of them.
    files: Vec<usize>,
}

/// The decoding thread's side.
struct Decoding {
    sender: SyncSender<(u64, Message)>,
    requests: Receiver<Request>,
    current: Arc<AtomicU64>,
    wanted: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    cancel: Cancellation,
    source_failure: SourceFailure,
}

impl Decoding {
    fn run(self, opener: &dyn ArchiveOpener, uri: &str, parsed: &Parsed) {
        let mut opened = None;
        // Waits for the next request; ends when the reader is gone.
        while let Ok(request) = self.requests.recv() {
            if request.number != self.current.load(Ordering::SeqCst) {
                continue;
            }
            let result = catch_unwind(AssertUnwindSafe(|| {
                if opened.is_none() {
                    opened = Some(self.open(opener, uri, parsed)?);
                }
                let opened = opened.as_mut().ok_or(ArchiveError::DamagedSevenZip)?;
                self.decode(opened, &request)
            }));
            let failure = match result {
                Ok(Ok(())) => continue,
                Ok(Err(error)) => error,
                // The checked headers keep the crate's reader on its
                // paths; a panic left anyway means damaged data.
                Err(_) => ArchiveError::DamagedSevenZip,
            };
            // The decoder may have made damage of a failed read of the
            // archive (while it started, say): that read's failure is the
            // one reported.
            let failure = self.source_failure.take().unwrap_or(failure);
            let _ = self.sender.send((request.number, Message::Failed(failure)));
            return;
        }
    }

    /// Opens the archive again, checks that it is still the one `parsed`
    /// was read from, and reads its checked header with the crate.
    fn open(
        &self,
        opener: &dyn ArchiveOpener,
        uri: &str,
        parsed: &Parsed,
    ) -> Result<OpenArchive, ArchiveError> {
        let mut stream = opener.open(uri, &self.cancel)?;
        // The archive is opened again here: it must still be the one whose
        // headers were checked, or its data would be read under them.
        if !is_same_archive(stream.as_mut(), parsed)? {
            return Err(ArchiveError::SevenZipChanged);
        }
        let mut source: Box<dyn ArchiveStream> = Box::new(WithPlainHeader::new(
            stream,
            parsed.length,
            Arc::clone(&parsed.checked_header),
            self.source_failure.clone(),
        ));
        let mut archive =
            Archive::read(&mut source, &Password::empty()).map_err(|error| crate_error(&error))?;
        if archive.files.len() != parsed.headers.files.len()
            || archive.blocks.len() != parsed.headers.blocks.len()
        {
            return Err(ArchiveError::DamagedSevenZip);
        }
        let records = parsed.headers.files.iter().enumerate();
        let files = records
            .filter(|(_, file)| file.has_stream)
            .map(|(index, _)| index)
            .collect();
        archive.files.retain(|file| file.has_stream);
        let mut first = 0;
        archive.stream_map.block_first_file_index = parsed
            .headers
            .blocks
            .iter()
            .map(|block| {
                let start = first;
                first += block.sub_streams;
                start
            })
            .collect();
        if archive.files.len() != first {
            return Err(ArchiveError::DamagedSevenZip);
        }
        Ok(OpenArchive {
            source,
            archive,
            files,
        })
    }

    /// Decodes the block of `opened` that `request` asks for, sending each
    /// file.
    fn decode(&self, opened: &mut OpenArchive, request: &Request) -> Result<(), ArchiveError> {
        let OpenArchive {
            source,
            archive,
            files,
        } = opened;
        let (block, request, password) = (
            request.block,
            request.number,
            request
                .password
                .as_deref()
                .map_or_else(Password::empty, Password::new),
        );
        let first = *archive
            .stream_map
            .block_first_file_index
            .get(block)
            .ok_or(ArchiveError::DamagedSevenZip)?;
        let mut next = first;
        let mut ended: Option<Decoded> = None;
        let decoder = BlockDecoder::new(1, block, archive, &password, source);
        let outcome = decoder.for_each_entries(&mut |_entry, reader| {
            let Some(&file) = files.get(next) else {
                ended = Some(Decoded::Failed(ArchiveError::DamagedSevenZip));
                return Err(sevenz_rust2::Error::Other("stopped".into()));
            };
            next += 1;
            match self.send_file(request, file, reader) {
                Ok(()) => Ok(true),
                Err(decoded) => {
                    ended = Some(decoded);
                    Err(sevenz_rust2::Error::Other("stopped".into()))
                }
            }
        });
        match (outcome, ended) {
            (_, Some(Decoded::Done)) | (Ok(_), None) => Ok(()),
            (_, Some(Decoded::Failed(error))) => Err(error),
            (Err(error), None) => Err(crate_error(&error)),
        }
    }

    /// Sends file `file`, read from `reader`, in answer to `request`: its
    /// data only when the reader wants it, though it is always decoded
    /// and checked.
    fn send_file(&self, request: u64, file: usize, reader: &mut dyn Read) -> Result<(), Decoded> {
        self.send(request, Message::Start(file))?;
        let is_wanted = file >= self.wanted.load(Ordering::SeqCst);
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return Err(Decoded::Failed(ArchiveError::Cancelled));
            }
            self.cancel
                .check()
                .map_err(|error| Decoded::Failed(error.into()))?;
            let mut chunk = vec![0u8; CHUNK];
            let read = read_full(reader, &mut chunk);
            // A failed read of the archive is that failure, and nothing the
            // decoder made of it is sent.
            if let Some(error) = self.source_failure.take() {
                return Err(Decoded::Failed(error));
            }
            let count = read.map_err(|_| Decoded::Failed(ArchiveError::DamagedSevenZip))?;
            if count == 0 {
                break;
            }
            if is_wanted {
                chunk.truncate(count);
                self.send(request, Message::Data(chunk))?;
            }
        }
        self.send(request, Message::End)
    }

    /// Sends `message` in answer to `request`, unless the reader has made
    /// a newer request since.
    fn send(&self, request: u64, message: Message) -> Result<(), Decoded> {
        if self.current.load(Ordering::SeqCst) != request {
            return Err(Decoded::Done);
        }
        // The reader is gone: stop quietly.
        self.sender
            .send((request, message))
            .map_err(|_| Decoded::Failed(ArchiveError::Cancelled))
    }
}

/// Whether `stream` is the archive `parsed` was read from: the same
/// length and the same first 32 bytes, which hold the checksum of its last
/// header. Any change to the names, sizes or checksums of its files
/// changes that header; damaged data then fails its own checksum.
fn is_same_archive(stream: &mut dyn ArchiveStream, parsed: &Parsed) -> Result<bool, ArchiveError> {
    let length = stream.seek(SeekFrom::End(0)).map_err(source_error)?;
    stream.seek(SeekFrom::Start(0)).map_err(source_error)?;
    if length != parsed.length {
        return Ok(false);
    }
    let mut start = [0u8; 32];
    match stream.read_exact(&mut start) {
        Ok(()) => Ok(start == parsed.start),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(source_error(error)),
    }
}

/// Fills `chunk` as far as `reader` goes; fewer bytes only at its end.
fn read_full(reader: &mut dyn Read, chunk: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < chunk.len() {
        match reader.read(&mut chunk[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

/// The first failed read or seek of the archive itself, kept as it came:
/// the decoders hand such an error on as one of their own, or lose it, so
/// it is looked at before any decoding failure is called damage.
#[derive(Clone, Default)]
struct SourceFailure(Arc<Mutex<Option<io::Error>>>);

impl SourceFailure {
    /// Keeps `error` unless one is kept already, and returns one of the
    /// same kind for the decoder.
    fn record(&self, error: io::Error) -> io::Error {
        if error.kind() == io::ErrorKind::Interrupted {
            return error;
        }
        let stand_in = io::Error::new(error.kind(), error.to_string());
        if let Ok(mut kept) = self.0.lock() {
            if kept.is_none() {
                *kept = Some(error);
            }
        }
        stand_in
    }

    /// The app's error for the failure kept, if any.
    fn take(&self) -> Option<ArchiveError> {
        let error = self.0.lock().ok()?.take()?;
        Some(source_error(error))
    }
}

/// The app's error for a failed read of the archive: GIO's own error when
/// it came from GIO, so a share that must be mounted says so, and damage
/// when the archive ends early.
fn source_error(error: io::Error) -> ArchiveError {
    match error.downcast::<glib::Error>() {
        Ok(gio) => gio.into(),
        Err(error) => damaged(error),
    }
}

/// The app's error for an error of the crate.
fn crate_error(error: &sevenz_rust2::Error) -> ArchiveError {
    use sevenz_rust2::Error;
    match error {
        Error::MaxMemLimited { .. } => ArchiveError::DecoderMemoryLimit,
        Error::UnsupportedCompressionMethod(_) | Error::Unsupported(_) => ArchiveError::SevenZipMethod,
        // Only an encrypted block is decoded with a password: one the
        // crate finds missing or wrong is the user's to type again.
        Error::PasswordRequired => ArchiveError::PasswordRequired,
        Error::MaybeBadPassword(_) => ArchiveError::WrongPassword,
        _ => ArchiveError::DamagedSevenZip,
    }
}

/// Unpacks the packed header `block` of the archive in `stream`: one LZMA
/// or LZMA2 coder, as 7-Zip packs headers, with its checksum checked.
///
/// # Errors
///
/// [`ArchiveError::SevenZipMethod`] for any other coding,
/// [`ArchiveError::DamagedSevenZip`] for damaged data, or the source's
/// error.
pub(super) fn unpack_header(stream: &mut dyn ArchiveStream, block: &Block) -> Result<Vec<u8>, ArchiveError> {
    let [coder] = block.coders.as_slice() else {
        return Err(ArchiveError::SevenZipMethod);
    };
    stream.seek(SeekFrom::Start(block.packed_offset))?;
    let packed = stream.take(block.packed_size);
    let size = usize::try_from(block.unpack_size).map_err(|_| ArchiveError::DamagedSevenZip)?;
    let mut plain = vec![0u8; size];
    if coder.method == LZMA {
        let dictionary = header::lzma_dictionary(&coder.properties).ok_or(ArchiveError::DamagedSevenZip)?;
        let dictionary = u32::try_from(dictionary).map_err(|_| ArchiveError::DecoderMemoryLimit)?;
        let mut reader = lzma_rust2::LzmaReader::new_with_props(
            packed,
            block.unpack_size,
            coder.properties[0],
            dictionary,
            None,
        )
        .map_err(damaged)?;
        reader.read_exact(&mut plain).map_err(damaged)?;
    } else if coder.method == LZMA2 {
        let dictionary = header::lzma2_dictionary(&coder.properties).ok_or(ArchiveError::DamagedSevenZip)?;
        let dictionary = u32::try_from(dictionary).map_err(|_| ArchiveError::DecoderMemoryLimit)?;
        let mut reader = lzma_rust2::Lzma2Reader::new(packed, dictionary, None);
        reader.read_exact(&mut plain).map_err(damaged)?;
    } else {
        return Err(ArchiveError::SevenZipMethod);
    }
    if block.crc.is_some_and(|crc| crc != crc32fast::hash(&plain)) {
        return Err(ArchiveError::DamagedSevenZip);
    }
    Ok(plain)
}

/// An archive whose header is replaced by the header checked here: a new
/// start header pointing past the archive's own bytes, where the checked
/// header follows. The packed data stays where the headers say it is.
struct WithPlainHeader {
    inner: Box<dyn ArchiveStream>,
    start: [u8; 32],
    length: u64,
    plain: Arc<[u8]>,
    position: u64,
    /// Where `inner` is, when known.
    inner_position: Option<u64>,
    /// Where a failed read or seek of `inner` is kept.
    failure: SourceFailure,
}

impl WithPlainHeader {
    fn new(inner: Box<dyn ArchiveStream>, length: u64, plain: Arc<[u8]>, failure: SourceFailure) -> Self {
        let mut fields = Vec::with_capacity(20);
        fields.extend_from_slice(&(length - SIGNATURE_HEADER_BYTES).to_le_bytes());
        fields.extend_from_slice(&(plain.len() as u64).to_le_bytes());
        fields.extend_from_slice(&crc32fast::hash(&plain).to_le_bytes());
        let mut start = [0u8; 32];
        start[..6].copy_from_slice(&super::SIGNATURE);
        start[7] = 4;
        start[8..12].copy_from_slice(&crc32fast::hash(&fields).to_le_bytes());
        start[12..].copy_from_slice(&fields);
        Self {
            inner,
            start,
            length,
            plain,
            position: 0,
            inner_position: None,
            failure,
        }
    }

    fn total(&self) -> u64 {
        self.length + self.plain.len() as u64
    }
}

impl Read for WithPlainHeader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = if self.position < SIGNATURE_HEADER_BYTES {
            let start = usize::try_from(self.position).unwrap_or(0);
            let count = buffer.len().min(32 - start);
            buffer[..count].copy_from_slice(&self.start[start..start + count]);
            count
        } else if self.position < self.length {
            let wanted = usize::try_from(self.length - self.position).unwrap_or(usize::MAX);
            let limit = buffer.len().min(wanted);
            if self.inner_position != Some(self.position) {
                self.inner
                    .seek(SeekFrom::Start(self.position))
                    .map_err(|error| self.failure.record(error))?;
            }
            self.inner_position = None;
            let count = self
                .inner
                .read(&mut buffer[..limit])
                .map_err(|error| self.failure.record(error))?;
            self.inner_position = Some(self.position + count as u64);
            count
        } else {
            let start = usize::try_from(self.position - self.length).unwrap_or(usize::MAX);
            let available = self.plain.get(start..).unwrap_or_default();
            let count = buffer.len().min(available.len());
            buffer[..count].copy_from_slice(&available[..count]);
            count
        };
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for WithPlainHeader {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let target = match position {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(offset) => self.total().checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        };
        self.position = target.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.position)
    }
}
