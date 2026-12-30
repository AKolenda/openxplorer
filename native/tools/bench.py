#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Measure how fast OpenXplorer starts, opens big folders, copies, searches and extracts.

The run is private, as in thumbnail-bench.py: its own Xvfb display, session
bus and temporary HOME and XDG folders, and, when started as root, an
unprivileged user of its own choosing (--user). Every file it times is a
synthetic fixture it makes from a fixed seed under --work, never the live
desktop or anyone's own files. The scenarios:

  start-up        the app started on a folder of 50 files: its first frame,
                  its listing and the first idle moment (OX_STARTUP_TRACE);
  folder open     the app started on flat folders of 1,000, 10,000 and
                  100,000 files: until they are listed and painted;
  copy            1,000 files of 64 KiB, and one file of 512 MiB, through
                  the transfer engine (ox-bench copy);
  search          a name searched in trees of 10,000 and 100,000 files,
                  walked live and in the search cache (ox-bench);
  extraction      1,000 files (50 MiB) in a .zip, a .tar.zst and a .7z,
                  extracted with Extract all (ox-bench extract).

Each is run once to warm up and then --runs times, each run a new process.
It reports the median, the 95th percentile (nearest rank: with 5 runs, the
slowest) and the process's peak resident memory, and with --json writes the
results with the machine, kernel, GTK version, commit and date; the file
names no path, user or host of the machine that ran it.

    python3 native/tools/bench.py [--runs 5] [--json apps/web/lib/benchmarks.json]

Build both programs first:

    cargo build --release --locked --manifest-path native/Cargo.toml \\
        -p ox-app --bin openxplorer-native -p ox-core --bin ox-bench

Needs Xvfb, xvfb-run and dbus-run-session.
"""
from __future__ import annotations

import argparse
from collections.abc import Callable
import datetime
import json
import math
import os
from pathlib import Path
import platform
import random
import re
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import tarfile
import tempfile
import threading
import time

NATIVE = Path(__file__).resolve().parents[1]
REPOSITORY = NATIVE.parent
RELEASE = NATIVE / 'target' / 'release'
DEFAULT_APP = RELEASE / 'openxplorer-native'
DEFAULT_BENCH = RELEASE / 'ox-bench'
INNER = '--inner'
SCHEMA = 1
# The command the published numbers came from, as a reader would type it.
PUBLIC_COMMAND = 'python3 native/tools/bench.py --json apps/web/lib/benchmarks.json'
# How long one run may take before the bench gives up.
RUN_LIMIT = 600.0
# The steps of the first window the app traces (crates/ox-app/src/startup_trace.rs).
STARTUP_STEPS = ('painted', 'listed', 'list-painted', 'idle')
# The name searched for, which one file in a thousand has, so a search walks
# the whole tree rather than stopping at the result limit.
SEARCH_TEXT = 'summary'
SEARCH_EVERY = 1000


def monotonic_us() -> int:
    """CLOCK_MONOTONIC in microseconds, the clock of the app's trace."""
    return time.clock_gettime_ns(time.CLOCK_MONOTONIC) // 1000


# Fixtures -----------------------------------------------------------------


def make_flat_folder(folder: Path, count: int) -> None:
    """count small text files with ordinary names, in one folder."""
    folder.mkdir(parents=True)
    kinds = ('txt', 'md', 'csv', 'log')
    for index in range(count):
        name = f'Report {index + 1:06d}.{kinds[index % len(kinds)]}'
        (folder / name).write_bytes(f'Sample report {index + 1}\n'.encode())


def make_search_tree(folder: Path, count: int) -> None:
    """count empty files, 100 to a folder, in folders of ten projects each;
    one file in SEARCH_EVERY has SEARCH_TEXT in its name."""
    for index in range(count):
        project, group = divmod(index // 100, 10)
        parent = folder / f'Area {project:03d}' / f'Project {group}'
        if index % 100 == 0:
            parent.mkdir(parents=True)
        if index % SEARCH_EVERY == SEARCH_EVERY // 2:
            name = f'Quarterly {SEARCH_TEXT} {index:06d}.pdf'
        else:
            name = f'Notes {index:06d}.txt'
        (parent / name).touch()


def random_bytes(rng: random.Random, size: int) -> bytes:
    """size bytes from rng."""
    return rng.randbytes(size)


def make_small_files(folder: Path, count: int, size: int, seed: int) -> None:
    """count files of size bytes, each different and incompressible."""
    folder.mkdir(parents=True)
    rng = random.Random(seed)
    for index in range(count):
        (folder / f'Photo {index + 1:04d}.raw').write_bytes(random_bytes(rng, size))


def make_large_file(path: Path, size: int, seed: int) -> None:
    """One incompressible file of size bytes, written a MiB at a time."""
    rng = random.Random(seed)
    chunk = 1 << 20
    with open(path, 'wb') as output:
        for _ in range(size // chunk):
            output.write(random_bytes(rng, chunk))


def make_archive_source(folder: Path, count: int, size: int, seed: int) -> None:
    """count files of size bytes, half random and half repeated text, so
    each archive compresses them about two to one."""
    folder.mkdir(parents=True)
    rng = random.Random(seed)
    text = b'OpenXplorer benchmark sample line with ordinary words.\n'
    for index in range(count):
        parent = folder / f'Section {index // 100:02d}'
        parent.mkdir(exist_ok=True)
        half = size // 2
        body = random_bytes(rng, half) + (text * (half // len(text) + 1))[:size - half]
        (parent / f'Document {index + 1:04d}.dat').write_bytes(body)


def make_tar(folder: Path, archive: Path) -> None:
    """A plain TAR of folder, with fixed owners and times."""
    def tidy(member: tarfile.TarInfo) -> tarfile.TarInfo:
        member.uid = member.gid = 1000
        member.uname = member.gname = 'demo'
        member.mtime = 1_700_000_000
        return member
    with tarfile.open(archive, 'w', format=tarfile.PAX_FORMAT) as tar:
        tar.add(folder, arcname=folder.name, filter=tidy)


# Running ------------------------------------------------------------------


def percentile(values: list[float], fraction: float) -> float:
    """The nearest-rank percentile of values."""
    ordered = sorted(values)
    rank = max(1, math.ceil(fraction * len(ordered)))
    return ordered[rank - 1]


def summary(samples: list[float], memory_kib: list[int]) -> dict[str, object]:
    """Median, p95 and peak memory of the timed runs."""
    return {
        'median_ms': round(statistics.median(samples), 1),
        'p95_ms': round(percentile(samples, 0.95), 1),
        'runs_ms': [round(sample, 1) for sample in samples],
        'peak_rss_mib': round(max(memory_kib) / 1024, 1),
    }


def wait_with_usage(process: subprocess.Popen[bytes], timeout: float) -> tuple[int, int]:
    """Waits for process, returning its exit status and peak resident memory
    in KiB."""
    deadline = time.monotonic() + timeout
    while True:
        pid, status, usage = os.wait4(process.pid, os.WNOHANG)
        if pid:
            process.returncode = os.waitstatus_to_exitcode(status)
            return process.returncode, usage.ru_maxrss
        if time.monotonic() > deadline:
            os.killpg(process.pid, signal.SIGKILL)
            pid, status, usage = os.wait4(process.pid, 0)
            raise SystemExit(f'{process.args[0]} took longer than {timeout:.0f} s')
        time.sleep(0.01)


def run_core(bench: Path, arguments: list[str], environment: dict[str, str]) -> tuple[float, int, int]:
    """Runs ox-bench once: the time it measured, the items it handled and
    its peak memory in KiB."""
    process = subprocess.Popen([str(bench), *arguments], env=environment, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, start_new_session=True)
    status, memory = wait_with_usage(process, RUN_LIMIT)
    output = process.stdout.read().decode() if process.stdout else ''
    errors = process.stderr.read().decode(errors='replace') if process.stderr else ''
    if status != 0:
        raise SystemExit(f'ox-bench {arguments[0]} failed: {errors.strip()}')
    result = json.loads(output.strip().splitlines()[-1])
    return float(result['ms']), int(result['items']), memory


def repeat(label: str, runs: int, warmup: int, once: Callable[[], tuple[float, int, int]],
           prepare: Callable[[], None] | None = None, expected: int | None = None) -> dict[str, object]:
    """Runs once warmup + runs times, after prepare each time, and
    summarises the timed runs."""
    samples: list[float] = []
    memory: list[int] = []
    for index in range(warmup + runs):
        if prepare:
            prepare()
        # Nothing an earlier run wrote is still being written back.
        os.sync()
        elapsed, items, peak = once()
        if expected is not None and items != expected:
            raise SystemExit(f'{label}: handled {items} items, expected {expected}')
        if index >= warmup:
            samples.append(elapsed)
            memory.append(peak)
    result = summary(samples, memory)
    print(f"{label:<44} median {result['median_ms']:>10.1f} ms   p95 {result['p95_ms']:>10.1f} ms   "
          f"peak {result['peak_rss_mib']:>7.1f} MiB", flush=True)
    return result


def emptied(folder: Path) -> None:
    """folder, made again empty."""
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True)


def launch_traced(app: Path, folder: Path, environment: dict[str, str],
                  config: Path) -> tuple[dict[str, float], int]:
    """Starts the app on folder and waits until its first window is idle
    after listing: the ms from the launch to each traced step, and the
    process's peak memory in KiB."""
    # Each start is a first start: nothing of an earlier run is restored.
    for item in config.iterdir():
        if item.name != 'settings.json':
            shutil.rmtree(item) if item.is_dir() else item.unlink()
    steps: dict[str, int] = {}
    idle_or_eof = threading.Event()
    log: list[str] = []
    launched = monotonic_us()
    process = subprocess.Popen([str(app), str(folder)], env=environment, stdout=subprocess.DEVNULL,
                               stderr=subprocess.PIPE, start_new_session=True)

    def read() -> None:
        assert process.stderr
        for raw in process.stderr:
            line = raw.decode(errors='replace').rstrip('\n')
            words = line.split(' ')
            if len(words) == 3 and words[0] == 'ox-startup' and words[2].isdigit():
                steps.setdefault(words[1], int(words[2]))
                if words[1] == 'idle':
                    idle_or_eof.set()
            elif len(log) < 200:
                log.append(line)
        # No more steps can arrive. STARTUP_STEPS still requires idle.
        idle_or_eof.set()

    reader = threading.Thread(target=read, daemon=True)
    reader.start()
    finished = idle_or_eof.wait(RUN_LIMIT)
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass  # Everything in its session has exited already.
    try:
        _, memory = wait_with_usage(process, 30)
    except SystemExit:
        memory = 0
    reader.join(5)
    if not finished or any(step not in steps for step in STARTUP_STEPS):
        raise SystemExit(f'The app did not finish opening {folder.name}:\n' + '\n'.join(log[-40:]))
    bad = [line for line in log if 'CRITICAL' in line or 'panicked' in line]
    if bad:
        raise SystemExit('The app reported errors:\n' + '\n'.join(bad[:20]))
    return {step: (steps[step] - launched) / 1000 for step in STARTUP_STEPS}, memory


def repeat_launch(label: str, runs: int, warmup: int, app: Path, folder: Path, environment: dict[str, str],
                  config: Path, steps: tuple[str, ...]) -> dict[str, dict[str, object]]:
    """Starts the app on folder warmup + runs times and summarises the
    timed runs of each of steps."""
    times: dict[str, list[float]] = {step: [] for step in steps}
    memory: list[int] = []
    for index in range(warmup + runs):
        os.sync()
        traced, peak = launch_traced(app, folder, environment, config)
        if index >= warmup:
            for step in steps:
                times[step].append(traced[step])
            memory.append(peak)
    results = {step: summary(times[step], memory) for step in steps}
    for step, result in results.items():
        print(f"{label + ' (' + step + ')':<44} median {result['median_ms']:>10.1f} ms   "
              f"p95 {result['p95_ms']:>10.1f} ms   peak {result['peak_rss_mib']:>7.1f} MiB", flush=True)
    return results


# The machine --------------------------------------------------------------


def read_text(path: str) -> str:
    """The text of path, or '' when it cannot be read."""
    try:
        return Path(path).read_text(errors='replace')
    except OSError:
        return ''


def machine(app: Path, work: Path) -> dict[str, object]:
    """What the run ran on, without a path, user or host name."""
    cpu = next((line.split(':', 1)[1].strip() for line in read_text('/proc/cpuinfo').splitlines()
                if line.startswith('model name')), platform.processor() or 'unknown')
    memory_kib = next((int(line.split()[1]) for line in read_text('/proc/meminfo').splitlines()
                       if line.startswith('MemTotal:')), 0)
    release = read_text('/etc/os-release')
    pretty = re.search(r'^PRETTY_NAME="?([^"\n]*)"?', release, re.MULTILINE)
    # The kernel's version, without the local build's suffix.
    kernel = re.match(r'\d+\.\d+(?:\.\d+)?', platform.release())
    gtk = 'unknown'
    linked = subprocess.run(['ldd', str(app)], capture_output=True, text=True, check=False).stdout
    library = re.search(r'libgtk-4\.so\.1 => (\S+)', linked)
    if library and library.group(1) != 'not':
        # libgtk-4.so.1.1800.6 is GTK 4.18.6.
        version = re.search(r'\.so\.1\.(\d+?)(\d{2})\.(\d+)$', os.path.realpath(library.group(1)))
        if version:
            gtk = f'4.{int(version.group(1))}.{int(version.group(3))}'
    filesystem = subprocess.run(['stat', '-f', '-c', '%T', str(work)], capture_output=True, text=True,
                                check=False).stdout.strip() or 'unknown'
    virtualization = 'none'
    if shutil.which('systemd-detect-virt'):
        virtualization = subprocess.run(['systemd-detect-virt'], capture_output=True, text=True,
                                        check=False).stdout.strip() or 'none'
    return {
        'cpu': cpu,
        'logical_cpus': os.cpu_count(),
        'memory_gib': round(memory_kib / 1024 / 1024),
        'os': pretty.group(1) if pretty else platform.system(),
        'kernel': kernel.group(0) if kernel else 'unknown',
        'gtk': gtk,
        'filesystem': filesystem,
        'virtualization': virtualization,
        'display': 'Xvfb, 1440 x 1000, 24-bit',
    }


def commit(reference: str) -> dict[str, object]:
    """The commit the programs were built from, and whether the app's and
    the core's sources in the working tree differ from it (the bench's own
    files aside)."""
    def git(*arguments: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(['git', '-C', str(REPOSITORY), *arguments], capture_output=True, text=True,
                              check=False)
    sha = git('rev-parse', '--verify', f'{reference}^{{commit}}').stdout.strip()
    if not sha:
        raise SystemExit(f'{reference} is not a commit')
    changed = git('diff', '--quiet', sha, '--', 'native/crates', 'native/Cargo.lock',
                  ':!native/crates/ox-core/src/bin/ox-bench.rs', ':!native/crates/ox-core/Cargo.toml').returncode != 0
    return {'sha': sha, 'short': sha[:9], 'modified': changed}


def load_average() -> float:
    """The one-minute load average, how busy the machine was with other work."""
    return round(os.getloadavg()[0], 1)


def version() -> str:
    """The workspace version in native/Cargo.toml."""
    match = re.search(r'^version = "([^"]+)"', (NATIVE / 'Cargo.toml').read_text(), re.MULTILINE)
    return match.group(1) if match else 'unknown'


def check_private(text: str, private: list[str]) -> None:
    """Refuses to publish text that names one of private."""
    for value in private:
        if value and len(value) > 2 and value in text:
            raise SystemExit('The results name a path, user or host of this machine; nothing was written.')


# The run ------------------------------------------------------------------


def inner(arguments: argparse.Namespace) -> int:
    """The run itself, inside the private display and session bus."""
    work = Path(arguments.work)
    work.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix='ox-bench-', dir=work))
    try:
        for name in ('home', 'config', 'cache', 'data', 'state', 'runtime'):
            (root / name).mkdir(mode=0o700)
        environment = dict(os.environ, HOME=str(root / 'home'), XDG_CONFIG_HOME=str(root / 'config'),
                           XDG_CACHE_HOME=str(root / 'cache'), XDG_DATA_HOME=str(root / 'data'),
                           XDG_STATE_HOME=str(root / 'state'), XDG_RUNTIME_DIR=str(root / 'runtime'),
                           GTK_A11Y='none', NO_AT_BRIDGE='1', GSETTINGS_BACKEND='memory',
                           OX_STARTUP_TRACE='1')
        for variable in ('WAYLAND_DISPLAY', 'GTK_USE_PORTAL'):
            environment.pop(variable, None)
        config = root / 'config' / 'winspace'
        config.mkdir(mode=0o700)
        # No update check reaches the network during a run.
        (config / 'settings.json').write_text(json.dumps({'preferences': {'updateChecks': False}}) + '\n')
        (config / 'settings.json').chmod(0o600)

        load_before = load_average()
        scale = 10 if arguments.quick else 1
        sizes = {
            'folders': (1_000, 10_000, 100_000 // scale),
            'search': (10_000 // scale, 100_000 // scale),
            'small': (1_000, 64 * 1024),
            'large': (512 << 20) // scale,
            'archive': (1_000, 50 * 1024),
        }
        files = root / 'home' / 'Benchmark'
        started = time.monotonic()
        start_folder = files / 'Start'
        make_flat_folder(start_folder, 50)
        flat = {count: files / f'Flat {count}' for count in sizes['folders']}
        for count, folder in flat.items():
            make_flat_folder(folder, count)
        trees = {count: files / f'Tree {count}' for count in sizes['search']}
        for count, folder in trees.items():
            make_search_tree(folder, count)
        small = files / 'Small files'
        make_small_files(small, *sizes['small'], seed=1)
        large = files / 'Large file.raw'
        make_large_file(large, sizes['large'], seed=2)
        source = files / 'Archive source'
        make_archive_source(source, *sizes['archive'], seed=3)
        archives = files / 'Archives'
        archives.mkdir()
        bench = Path(arguments.bench)
        for name in ('Sample.zip', 'Sample.7z'):
            run_core(bench, ['pack', str(source), str(archives / name)], environment)
        make_tar(source, root / 'Sample.tar')
        run_core(bench, ['zstd', str(root / 'Sample.tar'), str(archives / 'Sample.tar.zst')], environment)
        (root / 'Sample.tar').unlink()
        caches = {count: root / f'cache-{count}' for count in sizes['search']}
        for count, cache in caches.items():
            _, indexed, _ = run_core(bench, ['index', str(cache), str(trees[count])], environment)
            if indexed < count:
                raise SystemExit(f'The search cache holds {indexed} items, fewer than the {count} files')
        print(f'Made the fixtures in {time.monotonic() - started:.0f} s.', flush=True)

        runs, warmup = arguments.runs, arguments.warmup
        app = Path(arguments.app)
        results: list[dict[str, object]] = []

        def add(identifier: str, group: str, label: str, fixture: str, result: dict[str, object]) -> None:
            results.append({'id': identifier, 'group': group, 'label': label, 'fixture': fixture, **result})

        start = repeat_launch('Start-up', runs, warmup, app, start_folder, environment, config,
                              ('painted', 'listed', 'idle'))
        add('startup-painted', 'Start-up', 'First frame', 'A new process on a folder of 50 files',
            start['painted'])
        add('startup-listed', 'Start-up', 'Folder listed', 'A new process on a folder of 50 files',
            start['listed'])
        add('startup-idle', 'Start-up', 'Ready for input', 'A new process on a folder of 50 files',
            start['idle'])
        for count, folder in flat.items():
            opened = repeat_launch(f'Open {count:,} files', runs, warmup, app, folder, environment, config,
                                   ('listed', 'list-painted'))
            add(f'open-{count}', 'Open a folder', f'{count:,} files listed', f'One folder of {count:,} small files',
                opened['listed'])
            add(f'open-{count}-painted', 'Open a folder', f'{count:,} files, first frame after listing',
                f'One folder of {count:,} small files', opened['list-painted'])

        destination = root / 'Copies'
        count, size = sizes['small']
        add('copy-small', 'Copy', f'{count:,} files of {size // 1024} KiB',
            f'A folder of {count:,} incompressible files, {count * size >> 20} MiB in all',
            repeat('Copy small files', runs, warmup,
                   lambda: run_core(bench, ['copy', str(destination), str(small)], environment),
                   prepare=lambda: emptied(destination), expected=1))
        add('copy-large', 'Copy', f'One file of {sizes["large"] >> 20} MiB',
            f'One incompressible file of {sizes["large"] >> 20} MiB',
            repeat('Copy one large file', runs, warmup,
                   lambda: run_core(bench, ['copy', str(destination), str(large)], environment),
                   prepare=lambda: emptied(destination), expected=1))
        shutil.rmtree(destination, ignore_errors=True)

        for count, tree in trees.items():
            matches = count // SEARCH_EVERY
            add(f'search-live-{count}', 'Search by name', f'{count:,} files, walked live',
                f'{count:,} files in {count // 100:,} folders; {matches:,} match{"" if matches == 1 else "es"}',
                repeat(f'Search {count:,} files live', runs, warmup,
                       lambda tree=tree: run_core(bench, ['search-live', str(tree), SEARCH_TEXT], environment),
                       expected=matches))
            add(f'search-index-{count}', 'Search by name', f'{count:,} files, from the search cache',
                f'{count:,} files in {count // 100:,} folders; {matches:,} match{"" if matches == 1 else "es"}',
                repeat(f'Search {count:,} files in the cache', runs, warmup,
                       lambda tree=tree, count=count: run_core(
                           bench, ['search-index', str(caches[count]), str(tree), SEARCH_TEXT], environment),
                       expected=matches))

        unpacked = root / 'Unpacked'
        count, size = sizes['archive']
        for name, label in (('Sample.zip', 'ZIP'), ('Sample.tar.zst', 'TAR (Zstandard)'), ('Sample.7z', '7z')):
            archive = archives / name
            add(f'extract-{name.split(".", 1)[1].replace(".", "-")}', 'Extract', label,
                f'{count:,} files, {count * size >> 20} MiB unpacked, {archive.stat().st_size >> 20} MiB packed',
                repeat(f'Extract {name}', runs, warmup,
                       lambda archive=archive: run_core(bench, ['extract', str(archive), str(unpacked)],
                                                        environment),
                       prepare=lambda: emptied(unpacked), expected=count))
        shutil.rmtree(unpacked, ignore_errors=True)

        if arguments.results:
            command = PUBLIC_COMMAND if arguments.runs == 5 and arguments.warmup == 1 else (
                f'python3 native/tools/bench.py --runs {arguments.runs} --warmup {arguments.warmup} '
                '--json apps/web/lib/benchmarks.json')
            # The parent adds the version and the commit, and writes the
            # published file: a run started as root runs here as --user, who
            # may not be allowed to read the checkout's git data or to write
            # the output.
            measured = {
                'date': datetime.datetime.now(datetime.UTC).strftime('%Y-%m-%d'),
                'command': command + (' --quick' if arguments.quick else ''),
                'quick': arguments.quick,
                'machine': machine(app, work),
                'method': {
                    'warmup_runs': warmup,
                    'load_average': {'before': load_before, 'after': load_average(),
                                     'logical_cpus': os.cpu_count()},
                    'timed_runs': runs,
                    'statistics': 'Median and 95th percentile (nearest rank) of the timed runs; peak resident '
                                  'memory is the largest of the timed runs.',
                    'notes': [
                        'Every file is a synthetic fixture made from a fixed seed in a private home folder, '
                        'on a private X display and session bus.',
                        'Start-up and folder times run from the launch of a new process to the step the app '
                        'traces (OX_STARTUP_TRACE).',
                        'Copy, search and extraction times are the operation alone, in a new process each run, '
                        'through the same core code the app runs.',
                        'Files are read with a warm page cache. A copy counts until it is published under its '
                        'name, as the progress window does, not until the disk has written it.',
                    ],
                },
                'results': results,
            }
            Path(arguments.results).write_text(json.dumps(measured) + '\n')
        return 0
    finally:
        shutil.rmtree(root, ignore_errors=True)


def main() -> int:
    """Parse the command line and run inside a private session."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--app', type=Path, default=DEFAULT_APP, help='the openxplorer-native executable')
    parser.add_argument('--bench', type=Path, default=DEFAULT_BENCH, help='the ox-bench executable')
    parser.add_argument('--runs', type=int, default=5, help='timed runs of each scenario (default 5)')
    parser.add_argument('--warmup', type=int, default=1, help='untimed runs before them (default 1)')
    parser.add_argument('--work', type=Path, default=Path(tempfile.gettempdir()),
                        help='where the private folder with the fixtures is made; its file system is the one '
                             'measured (default: the temporary folder)')
    parser.add_argument('--quick', action='store_true',
                        help='a tenth of the largest fixtures, to try the bench; not for publishing')
    parser.add_argument('--json', help='write the results here as JSON')
    parser.add_argument('--commit-ref', default='HEAD',
                        help='the commit the programs were built from, recorded with the results (default HEAD)')
    parser.add_argument('--user', default='nobody',
                        help='the unprivileged user the run uses when started as root')
    parser.add_argument(INNER, action='store_true', help=argparse.SUPPRESS)
    parser.add_argument('--results', help=argparse.SUPPRESS)
    arguments = parser.parse_args()
    if arguments.runs < 1 or arguments.warmup < 0:
        parser.error('--runs must be at least 1 and --warmup at least 0')
    if arguments.inner:
        return inner(arguments)
    for tool in ('xvfb-run', 'Xvfb', 'dbus-run-session'):
        if not shutil.which(tool):
            print(f'{tool} is required.', file=sys.stderr)
            return 2
    for program in (arguments.app, arguments.bench):
        if not program.exists():
            print(f'Build the programs first: {program} is missing. See --help.', file=sys.stderr)
            return 2
    environment = {key: value for key, value in os.environ.items()
                   if key not in ('DISPLAY', 'WAYLAND_DISPLAY', 'DBUS_SESSION_BUS_ADDRESS')}
    command = ['xvfb-run', '-a', '-s', '-screen 0 1440x1000x24', 'dbus-run-session', '--',
               sys.executable, str(Path(__file__).resolve()), INNER,
               '--app', str(arguments.app.resolve()), '--bench', str(arguments.bench.resolve()),
               '--runs', str(arguments.runs), '--warmup', str(arguments.warmup),
               '--work', str(arguments.work.resolve())]
    if arguments.quick:
        command.append('--quick')
    # Read before the run, so a wrong --commit-ref fails at once.
    built_from = commit(arguments.commit_ref) if arguments.json else None
    handoff = Path(tempfile.mkdtemp(prefix='ox-bench-results-'))
    try:
        results = handoff / 'results.json'
        if arguments.json:
            command += ['--results', str(results)]
        if os.geteuid() == 0:
            # A test of the real thing runs as a user, never as root.
            command = ['runuser', '-u', arguments.user, '--', *command]
            environment['TMPDIR'] = '/tmp'
            shutil.chown(handoff, user=arguments.user)
        status = subprocess.run(command, env=environment, check=False).returncode
        if status != 0 or not arguments.json:
            return status
        measured = json.loads(results.read_text())
        document = {'schema': SCHEMA, 'date': measured.pop('date'), 'version': version(), 'commit': built_from,
                    **measured}
        text = json.dumps(document, indent=2, ensure_ascii=False) + '\n'
        private = [str(arguments.work.resolve()), str(Path.home()), str(REPOSITORY), socket.gethostname(),
                   os.environ.get('USER', ''), os.environ.get('LOGNAME', ''), os.environ.get('SUDO_USER', '')]
        check_private(text, private)
        Path(arguments.json).write_text(text)
        print(f'Wrote {arguments.json}.')
        return 0
    finally:
        shutil.rmtree(handoff, ignore_errors=True)


if __name__ == '__main__':
    sys.exit(main())
