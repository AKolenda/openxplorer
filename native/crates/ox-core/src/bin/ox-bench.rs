// SPDX-License-Identifier: AGPL-3.0-only
//! The `ox-bench` executable: times one core operation for
//! `native/tools/bench.py`, which makes the fixtures, repeats each run,
//! measures the process's peak memory and writes the results.
//!
//! It is a developer tool that no package installs. Each command does
//! what the app does for the same request, through the same public API
//! (the transfer engine over GIO, the live search walk, the search cache
//! and the archive extractor), and prints one JSON line with the time the
//! operation itself took, without the start of the process:
//!
//! ```text
//! ox-bench copy <destination-folder> <source>...
//! ox-bench paste <destination-folder> <source>...
//! ox-bench move <destination-folder> <source>...
//! ox-bench trash <source>...
//! ox-bench delete <source>...
//! ox-bench undo-copy|undo-move|undo-trash <destination-folder> <source>...
//! ox-bench conflicts <destination-folder> <source>...
//! ox-bench size <folder>
//! ox-bench list <folder>
//! ox-bench search-live <folder> <text>
//! ox-bench search-contents <folder> <text>
//! ox-bench index <cache-folder> <folder>
//! ox-bench rescan <cache-folder> <folder>
//! ox-bench search-index <cache-folder> <folder> <text>
//! ox-bench extract <archive> <destination-folder>
//! ox-bench pack <folder> <archive>
//! ox-bench zstd <input> <output>
//! ```
//!
//! `copy` runs the transfer engine alone. `paste` and `move` run what the
//! app does for one: the check for taken names, the previous-versions
//! guard, the journal and throttled progress. `undo-…` times only the
//! Undo. `trash` and `undo-…` use the Recycle Bin of the session they run
//! in: give them a private D-Bus session, `HOME` and `XDG_DATA_HOME`.
//!
//! The two live searches also print `first_ms`, when the first matches were
//! handed over. `rescan` scans a folder `index` cached before again, as the
//! app does at every start. `index` and `zstd` make fixtures; their times
//! are not results.
//!
//! Paths are local paths; `copy` and `list` also take the `smb://` address
//! of a mounted share. Point every one of them at disposable folders:
//! they write into their destination, and move and delete their sources.

use std::ffi::OsString;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use ox_core::archive::{
    CompressionRequest, ExtractionRequest, GioArchiveOpener, GioExtractionOutput, ZipCompressor, ZipExtractor,
};
use ox_core::entry::enumerate_folder;
use ox_core::gio_node::GioNode;
use ox_core::integration::ChooserListing;
use ox_core::location::file_uri;
use ox_core::ops::{
    reverse, run_resolved_transfer, run_transfer, scan_name_conflicts, MoveByCopyingAsker, OperationContext,
    TransferOutcome, TransferRequest, WriteProtection,
};
use ox_core::search::{
    walk_search, Caching, FacetMatcher, GioFolderReader, HiddenItems, IndexService, IndexSettings,
    LiveSearch, NamePattern, RootStatus, ScanGeneration, SearchIn, SearchIndex, SearchQuery,
    DEFAULT_RESULT_LIMIT,
};
use ox_core::sizes::{scan_folder_size, PartialReason, ScanStatus};
use ox_core::transfer::{
    Cancellation, ConflictPolicy, JournalFolder, Node, NodeFactory, Operation, TransferEngine, TransferMode,
};
use ox_core::versions::PreviousVersions;

/// How long building the search cache may take before `index` gives up.
const INDEX_PATIENCE: Duration = Duration::from_secs(600);

/// The pause between two ticks of the index service while it scans.
const TICK_PAUSE: Duration = Duration::from_millis(20);

/// What a command measured: how long, and how many items it handled.
struct Measured {
    elapsed: Duration,
    items: usize,
    /// When a search handed its first matches over.
    first: Option<Duration>,
}

impl Measured {
    /// An operation on `items` items that hands nothing over early.
    fn new(elapsed: Duration, items: usize) -> Self {
        Self {
            elapsed,
            items,
            first: None,
        }
    }
}

fn main() -> ExitCode {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    match run(&arguments) {
        Ok(measured) => {
            let milliseconds = |time: Duration| time.as_secs_f64() * 1000.0;
            let mut line = serde_json::json!({
                "ms": milliseconds(measured.elapsed),
                "items": measured.items,
            });
            if let Some(first) = measured.first {
                line["first_ms"] = milliseconds(first).into();
            }
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("ox-bench: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Runs the command `arguments` name.
fn run(arguments: &[OsString]) -> Result<Measured, String> {
    let command = arguments
        .first()
        .and_then(|command| command.to_str())
        .ok_or_else(usage)?;
    let rest: Vec<PathBuf> = arguments[1..].iter().map(PathBuf::from).collect();
    match (command, rest.as_slice()) {
        ("copy", [destination, sources @ ..]) if !sources.is_empty() => copy(destination, sources),
        ("paste", [destination, sources @ ..]) if !sources.is_empty() => {
            paste(TransferMode::Copy, destination, sources).map(|(measured, _)| measured)
        }
        ("move", [destination, sources @ ..]) if !sources.is_empty() => {
            paste(TransferMode::Move, destination, sources).map(|(measured, _)| measured)
        }
        ("trash", sources) if !sources.is_empty() => {
            remove(TransferMode::Trash, sources).map(|(measured, _)| measured)
        }
        ("delete", sources) if !sources.is_empty() => {
            remove(TransferMode::Delete, sources).map(|(measured, _)| measured)
        }
        ("undo-copy", [destination, sources @ ..]) if !sources.is_empty() => {
            undo(&paste(TransferMode::Copy, destination, sources)?.1)
        }
        ("undo-move", [destination, sources @ ..]) if !sources.is_empty() => {
            undo(&paste(TransferMode::Move, destination, sources)?.1)
        }
        ("undo-trash", [_, sources @ ..]) if !sources.is_empty() => {
            undo(&remove(TransferMode::Trash, sources)?.1)
        }
        ("conflicts", [destination, sources @ ..]) if !sources.is_empty() => conflicts(destination, sources),
        ("size", [folder]) => size(folder),
        ("list", [folder]) => list(folder),
        ("search-live", [folder, text]) => search_live(folder, &text_of(text)?, SearchIn::Names),
        ("search-contents", [folder, text]) => {
            search_live(folder, &text_of(text)?, SearchIn::NamesAndContents)
        }
        ("index", [cache, folder]) => index(cache, folder),
        ("rescan", [cache, folder]) => rescan(cache, folder),
        ("search-index", [cache, folder, text]) => search_index(cache, folder, &text_of(text)?),
        ("extract", [archive, destination]) => extract(archive, destination),
        ("pack", [folder, archive]) => pack(folder, archive),
        ("zstd", [input, output]) => zstd(input, output),
        _ => Err(usage()),
    }
}

fn usage() -> String {
    "usage: ox-bench copy|paste|move|trash|delete|undo-copy|undo-move|undo-trash|conflicts|size|list|\
     search-live|search-contents|index|rescan|search-index|extract|pack|zstd ARGUMENTS \
     (see its documentation)"
        .to_owned()
}

fn text_of(argument: &Path) -> Result<String, String> {
    argument
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| "the search text is not UTF-8".to_owned())
}

/// The URI of the local `path`, made absolute; an `smb://` address as given.
fn uri_of(path: &Path) -> Result<String, String> {
    if let Some(address) = path.to_str().filter(|text| text.starts_with("smb://")) {
        return Ok(address.to_owned());
    }
    let absolute = std::path::absolute(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(file_uri(&absolute))
}

/// Nodes over GIO, as the app's transfers and extractions use.
fn gio_factory() -> NodeFactory {
    Arc::new(|uri: &str| Ok(Box::new(GioNode::new(uri)) as Box<dyn Node>))
}

/// Copies `sources` into `destination` with the transfer engine, as a
/// paste does: staged, then published.
fn copy(destination: &Path, sources: &[PathBuf]) -> Result<Measured, String> {
    let folder = uri_of(destination)?;
    let uris = sources
        .iter()
        .map(|source| uri_of(source))
        .collect::<Result<Vec<String>, String>>()?;
    let mut engine = TransferEngine::new(gio_factory());
    let operation = Operation::Copy {
        destination_folder: &folder,
        policy: ConflictPolicy::Skip,
    };
    let started = Instant::now();
    let result = engine
        .run(operation, &uris, &Cancellation::new())
        .map_err(|error| error.to_string())?;
    let elapsed = started.elapsed();
    if !result.errors.is_empty() || result.done.len() != uris.len() {
        return Err(format!(
            "the copy did not finish: {} of {} copied, errors {:?}",
            result.done.len(),
            uris.len(),
            result.errors
        ));
    }
    Ok(Measured::new(elapsed, result.done.len()))
}

/// The addresses of `paths`.
fn uris_of(paths: &[PathBuf]) -> Result<Vec<String>, String> {
    paths.iter().map(|path| uri_of(path)).collect()
}

/// What the app runs a file operation with: its previous-versions guard,
/// over the user's settings folder, and yes to a move by copying.
fn app_context() -> OperationContext {
    let versions = Arc::new(PreviousVersions::new(&glib::user_config_dir().join("winspace")));
    let mut context = OperationContext::new(WriteProtection::new(versions.write_guard()));
    context.move_by_copying = Some(MoveByCopyingAsker::new(|_| true));
    context
}

/// Copies or moves (`mode`) `sources` into `destination`, as pasting them
/// does when no name is taken.
fn paste(
    mode: TransferMode,
    destination: &Path,
    sources: &[PathBuf],
) -> Result<(Measured, TransferOutcome), String> {
    let folder = uri_of(destination)?;
    let uris = uris_of(sources)?;
    let mut context = app_context();
    let main = glib::MainContext::default();
    let started = Instant::now();
    let scan = main
        .block_on(scan_name_conflicts(mode, &uris, &folder, &context.cancel))
        .map_err(|error| error.to_string())?;
    if scan.has_conflicts() {
        return Err("the destination already has items of these names".to_owned());
    }
    let run = JournalFolder::in_cache_directory()
        .start(mode, &folder, &uris)
        .map_err(|error| error.to_string())?;
    context.journal = Some(run.journal());
    let outcome = main
        .block_on(run_resolved_transfer(&scan, &[], &context, |_| {}))
        .map_err(|error| error.to_string())?;
    drop(run);
    let elapsed = started.elapsed();
    finished(elapsed, outcome, uris.len())
}

/// Moves `sources` to the Recycle Bin or deletes them, as `mode` says.
fn remove(mode: TransferMode, sources: &[PathBuf]) -> Result<(Measured, TransferOutcome), String> {
    let request = TransferRequest {
        mode,
        uris: uris_of(sources)?,
        destination_folder: None,
        policy: ConflictPolicy::Skip,
    };
    let context = app_context();
    let started = Instant::now();
    let outcome = glib::MainContext::default()
        .block_on(run_transfer(&request, &context, |_| {}))
        .map_err(|error| error.to_string())?;
    finished(started.elapsed(), outcome, sources.len())
}

/// `outcome` when all `count` items were done.
fn finished(
    elapsed: Duration,
    outcome: TransferOutcome,
    count: usize,
) -> Result<(Measured, TransferOutcome), String> {
    let result = &outcome.result;
    if !result.errors.is_empty() || result.done.len() != count {
        return Err(format!(
            "{} of {count} items done, errors {:?}",
            result.done.len(),
            result.errors
        ));
    }
    let items = result.done.len();
    Ok((Measured::new(elapsed, items), outcome))
}

/// Undoes the operation that ended with `outcome`.
fn undo(outcome: &TransferOutcome) -> Result<Measured, String> {
    let record = outcome.undo.as_ref().ok_or("nothing to undo")?;
    let context = app_context();
    let started = Instant::now();
    let reversal = glib::MainContext::default()
        .block_on(reverse(record, &context, |_| {}))
        .map_err(|error| error.to_string())?;
    let elapsed = started.elapsed();
    if !reversal.result.errors.is_empty() || reversal.result.done.is_empty() {
        return Err(format!("the undo did not finish: {:?}", reversal.result.errors));
    }
    Ok(Measured::new(elapsed, reversal.result.done.len()))
}

/// Looks for the taken names of pasting `sources` into `destination`.
fn conflicts(destination: &Path, sources: &[PathBuf]) -> Result<Measured, String> {
    let folder = uri_of(destination)?;
    let uris = uris_of(sources)?;
    let started = Instant::now();
    let scan = glib::MainContext::default()
        .block_on(scan_name_conflicts(
            TransferMode::Copy,
            &uris,
            &folder,
            &Cancellation::new(),
        ))
        .map_err(|error| error.to_string())?;
    Ok(Measured::new(started.elapsed(), scan.conflicts.len()))
}

/// Totals `folder` as its Properties does.
fn size(folder: &Path) -> Result<Measured, String> {
    let uri = uri_of(folder)?;
    let started = Instant::now();
    let size = scan_folder_size(&uri, &Cancellation::new(), |_| {}).map_err(|error| error.to_string())?;
    let elapsed = started.elapsed();
    let whole = matches!(
        size.status,
        ScanStatus::Complete | ScanStatus::Partial(PartialReason::EntriesExcluded)
    );
    if !whole {
        return Err(format!("the scan stopped: {:?}", size.status));
    }
    Ok(Measured::new(
        elapsed,
        usize::try_from(size.entries).unwrap_or(usize::MAX),
    ))
}

/// Lists `folder` as opening it does.
fn list(folder: &Path) -> Result<Measured, String> {
    let uri = uri_of(folder)?;
    let mut items = 0;
    let started = Instant::now();
    glib::MainContext::default()
        .block_on(enumerate_folder(&uri, |rows| items += rows.len()))
        .map_err(|error| error.to_string())?;
    Ok(Measured::new(started.elapsed(), items))
}

/// Searches the tree of `folder` for `text` without the cache, as typing
/// into the search box of a folder that is not cached does: by name, or by
/// the text of its files too.
fn search_live(folder: &Path, text: &str, search_in: SearchIn) -> Result<Measured, String> {
    let search = LiveSearch {
        folder: uri_of(folder)?,
        pattern: NamePattern::new(text),
        hidden_items: HiddenItems::Skip,
        limit: DEFAULT_RESULT_LIMIT,
        search_in,
        filter: FacetMatcher::default(),
        chooser: ChooserListing::default(),
        subfolders: true,
        system_directories: false,
        archives: None,
        newest_folders_first: false,
    };
    let mut found = 0;
    let mut first = None;
    let started = Instant::now();
    walk_search(&search, &gio::Cancellable::new(), &mut |batch| {
        first.get_or_insert_with(|| started.elapsed());
        found += batch.len();
    })
    .map_err(|error| error.to_string())?;
    Ok(Measured {
        elapsed: started.elapsed(),
        items: found,
        first,
    })
}

/// Caches `folder` in a search cache in `cache`, as "Cache this folder
/// for search" does, and waits until its first scan is ready.
fn index(cache: &Path, folder: &Path) -> Result<Measured, String> {
    let started = Instant::now();
    let service = index_service(cache)?;
    service
        .configure(&uri_of(folder)?, Caching::Enabled, "", HiddenItems::Skip)
        .map_err(|error| error.to_string())?;
    let measured = wait_for_scan(&service, folder, None, started);
    service.shut_down();
    measured
}

/// Scans `folder`, cached in `cache` by `index`, again, as the app does for
/// every cached folder when it starts.
fn rescan(cache: &Path, folder: &Path) -> Result<Measured, String> {
    let root = uri_of(folder)?;
    let started = Instant::now();
    let service = index_service(cache)?;
    let roots = service.index().roots().map_err(|error| error.to_string())?;
    let before = roots.into_iter().find(|candidate| candidate.uri == root);
    let generation = before
        .and_then(|before| before.generation)
        .ok_or_else(|| format!("{} is not cached", folder.display()))?;
    let measured = wait_for_scan(&service, folder, Some(&generation), started);
    service.shut_down();
    measured
}

/// The index service of the search cache in `cache`.
fn index_service(cache: &Path) -> Result<IndexService, String> {
    let index = SearchIndex::open(cache).map_err(|error| error.to_string())?;
    IndexService::start(index, GioFolderReader, || {}).map_err(|error| error.to_string())
}

/// Ticks `service` until a scan of `folder` other than `before` is ready,
/// and measures from `started` until then.
fn wait_for_scan(
    service: &IndexService,
    folder: &Path,
    before: Option<&ScanGeneration>,
    started: Instant,
) -> Result<Measured, String> {
    let root = uri_of(folder)?;
    let settings = IndexSettings::default();
    let entries = loop {
        service.tick(&settings).map_err(|error| error.to_string())?;
        let roots = service.index().roots().map_err(|error| error.to_string())?;
        let scanned = roots
            .iter()
            .find(|candidate| candidate.uri == root && candidate.generation.as_ref() != before);
        match scanned {
            Some(state) if state.status == RootStatus::Ready => break state.entry_count,
            Some(state) if matches!(state.status, RootStatus::Incomplete | RootStatus::Interrupted) => {
                return Err(format!(
                    "the scan stopped: {}",
                    state.error.clone().unwrap_or_default()
                ));
            }
            _ if started.elapsed() > INDEX_PATIENCE => return Err("the scan did not finish".to_owned()),
            _ => thread::sleep(TICK_PAUSE),
        }
    };
    let elapsed = started.elapsed();
    Ok(Measured::new(
        elapsed,
        usize::try_from(entries).unwrap_or(usize::MAX),
    ))
}

/// Searches the cached tree of `folder` in the cache in `cache` for
/// `text`, as the search box of a cached folder does.
fn search_index(cache: &Path, folder: &Path, text: &str) -> Result<Measured, String> {
    let index = SearchIndex::open(cache).map_err(|error| error.to_string())?;
    let query = SearchQuery {
        scope: Some(uri_of(folder)?),
        ..SearchQuery::new(text)
    };
    let started = Instant::now();
    let results = index.search(&query, None).map_err(|error| error.to_string())?;
    Ok(Measured::new(started.elapsed(), results.hits.len()))
}

/// Extracts `archive` into a new folder in `destination`, as Extract all
/// does.
fn extract(archive: &Path, destination: &Path) -> Result<Measured, String> {
    let request = ExtractionRequest {
        archive_uri: uri_of(archive)?,
        destination_uri: uri_of(destination)?,
        folder_name: "Extracted".to_owned(),
    };
    let versions = Arc::new(PreviousVersions::new(&glib::user_config_dir().join("winspace")));
    let mut extractor = ZipExtractor::new(
        Arc::new(GioArchiveOpener),
        gio_factory(),
        Arc::new(GioExtractionOutput),
    )
    .with_write_guard(versions.write_guard());
    let started = Instant::now();
    let extracted = extractor
        .extract(&request, &Cancellation::new())
        .map_err(|error| error.to_string())?;
    Ok(Measured::new(started.elapsed(), extracted.summary.file_count))
}

/// Compresses `folder` into `archive` with the app's Compress to, whose
/// format the name's extension chooses.
fn pack(folder: &Path, archive: &Path) -> Result<Measured, String> {
    let name = archive
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "the archive needs a UTF-8 name".to_owned())?;
    let parent = archive.parent().unwrap_or(Path::new("."));
    let request = CompressionRequest {
        uris: vec![uri_of(folder)?],
        destination_uri: uri_of(parent)?,
        archive_name: name.to_owned(),
    };
    let started = Instant::now();
    ZipCompressor::new()
        .compress(&request, &Cancellation::new())
        .map_err(|error| error.to_string())?;
    Ok(Measured::new(started.elapsed(), 1))
}

/// Compresses `input` into the Zstandard file `output`, for a `.tar.zst`
/// fixture: the app reads that format but does not write it.
fn zstd(input: &Path, output: &Path) -> Result<Measured, String> {
    let source = File::open(input).map_err(|error| format!("{}: {error}", input.display()))?;
    let target = File::create_new(output).map_err(|error| format!("{}: {error}", output.display()))?;
    let mut target = BufWriter::new(target);
    let started = Instant::now();
    ruzstd::encoding::compress(
        BufReader::new(source),
        &mut target,
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    target
        .flush()
        .map_err(|error| format!("{}: {error}", output.display()))?;
    Ok(Measured::new(started.elapsed(), 1))
}
