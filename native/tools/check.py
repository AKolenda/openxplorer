#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Run the native checks with a private display, session bus and disposable user data.

The checks run in this order: the parity inventory tests and validation, this
driver's own tests, the guard against icons drawn in code, rustfmt, Clippy
with the workspace lints, then every compiled Rust test executable and the
doctests. Each test executable runs under xvfb-run and dbus-run-session with
its own temporary HOME and XDG directories, so GTK, GIO and settings code never
reach the user's display, session bus or configuration. Every process a test
run starts is stopped before its temporary HOME is deleted, also when the run
times out.

The isolation covers the desktop session, not the filesystem: tests can still
reach absolute paths such as /, so they must keep their writes inside
temporary directories.
"""
from __future__ import annotations

import argparse
from collections.abc import Iterator, Sequence
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from typing import Any

import python_app

NATIVE = Path(__file__).resolve().parents[1]

# The driver runs cargo, git (for the Python app's sources) and the isolation
# tools. The Rust tests themselves call python3 (settings interop) and mkfifo.
REQUIRED_TOOLS = ('cargo', 'git', 'python3', 'dbus-run-session', 'xvfb-run', 'Xvfb', 'xauth',
                  'mkfifo')

# The ox-app test binary runs about 2,400 GTK tests one at a time and takes
# close to twenty minutes on a hosted runner, so each binary gets forty-five.
DEFAULT_TEST_TIMEOUT = 2700.0
# How long a stop signal may take before the next, stronger one is sent.
STOP_GRACE_SECONDS = 5.0
# How often to look whether a stopped process group has emptied.
POLL_SECONDS = 0.05
# One virtual screen of 1440x1000 pixels with 24-bit colour.
XVFB_SERVER_ARGUMENTS = '-screen 0 1440x1000x24'

# Variables that would connect a test to the user's live desktop session, or
# carry its choices into the tests.
LIVE_SESSION_VARIABLES = (
    'DISPLAY',
    'WAYLAND_DISPLAY',
    'DBUS_SESSION_BUS_ADDRESS',
    'DBUS_SESSION_BUS_PID',
    'SESSION_MANAGER',
    # Set at login once Open and Save dialogs use OpenXplorer (INT-032):
    # they would change what the Settings page reports.
    'GTK_USE_PORTAL',
    'PLASMA_INTEGRATION_USE_PORTAL',
)

# Set only inside check.py's private display and session bus.
ISOLATION_MARKER = 'OX_ISOLATED_SESSION'

# Per-user directories, each redirected to this subdirectory of a run's root.
USER_DIRECTORIES = {
    'HOME': 'home',
    'XDG_CONFIG_HOME': 'config',
    'XDG_CACHE_HOME': 'cache',
    'XDG_DATA_HOME': 'data',
    'XDG_STATE_HOME': 'state',
    'XDG_RUNTIME_DIR': 'runtime',
}

# Fixture requirements the driver turns on for every test run.
#
# The tests of which symbolic links an administrator deletion may follow
# need a folder whose whole path from / is on the root mount and writable
# by nobody but its owner; they say so and do nothing where there is
# none. This driver gives each test executable a disposable HOME under
# TMPDIR, and /tmp is world-writable, so that HOME is never such a
# folder: the tests fall back to the crate's own folder in the checkout,
# or to OX_TEST_TRUSTED_BASE. libtest hides what a passing test printed,
# so a run where they all quietly did nothing would still be green. This
# makes it a failure instead, and names the way out
# (native/packaging/ci/run-checks.sh sets OX_TEST_TRUSTED_BASE where the
# checkout is on a host mount).
TEST_REQUIREMENTS = {
    'OX_REQUIRE_TRUSTED_HOME': '1',
}

# Settings that keep GTK and GIO deterministic and away from user state.
GTK_AND_GIO_SETTINGS = {
    # The private display is Xvfb, an X11 server.
    'GDK_BACKEND': 'x11',
    # A GLib or GTK critical warning aborts the test instead of scrolling past.
    'G_DEBUG': 'fatal-criticals',
    # Xvfb has no GPU, so GTK renders in software with Cairo.
    'GSK_RENDERER': 'cairo',
    # GSettings values stay in memory and never reach dconf.
    'GSETTINGS_BACKEND': 'memory',
    # GVfs does not start its FUSE daemon, which would mount a filesystem in
    # the runtime directory.
    'GVFS_DISABLE_FUSE': '1',
    # GIO skips the GVfs volume monitor processes (udisks2, MTP, gphoto2 and
    # others), so tests do not see the machine's drives and phones.
    'GVFS_REMOTE_VOLUME_MONITOR_IGNORE': '1',
}


# The owner ruled out icons drawn in code: every icon is an upstream Fluent
# file, bundled as a GResource and listed with its checksum in
# crates/ox-app/resources/icons/SOURCES.md. The guard reads the code,
# stylesheets, GtkBuilder templates and GResource manifests under
# native/crates, and fails on every way found so far to draw a picture there
# or to ship one that is not a bundled icon.
DRAWN_ICON_SOURCE_SUFFIXES = ('.rs', '.css', '.ui', '.xml')
# The only directory under native/crates that may hold image files: the
# vendored icons, which the guard never reads.
BUNDLED_ICON_DIRECTORY = Path('ox-app/resources/icons/hicolor')
IMAGE_SUFFIXES = ('.svg', '.svgz', '.png', '.jpg', '.jpeg', '.gif', '.webp', '.bmp', '.ico', '.xpm')

# A quote that opens a string or an attribute value, also written as an XML
# entity inside a template.
_QUOTE = r"""(?:["']|&quot;|&apos;)"""
# One SVG coordinate ("12", "-3", ".5"), or a format! placeholder standing in
# for one.
_COORDINATE = r'(?:[-+.]?\d[\d.]*|\{[^{}]*\})'
# A string literal that names an image file.
_IMAGE_FILE = r"""["'][^"']*\.(?:svgz?|png|jpe?g|gif|webp|bmp|ico|xpm)["']"""

DRAWN_ICON_PATTERNS = (
    # SVG path data: a d="M4 12h3" attribute, or a string that starts like
    # one ("M3 5h18v14H3z", "M.5 2h3v4z", "M{x} {y}h{w}"), also when it
    # continues on the next line.
    re.compile(rf'\bd=\\?{_QUOTE}[Mm]\s*[-+.]?\d'),
    re.compile(rf'{_QUOTE}[Mm]\s*{_COORDINATE}(?:[\s,]*{_COORDINATE})+\s*(?:[A-Za-z]|\\$)'),
    # Path data assembled from pieces: concat!("M", "3 5h18v14H3z").
    re.compile(r"""\bconcat!\s*\(\s*["'][Mm]\b"""),
    # GTK's and Cairo's drawing: parsed or built paths, also imported under
    # another name, Cairo, drawing areas and the snapshot's shape primitives.
    re.compile(r'\bPath::parse\s*\('),
    re.compile(r'\bgsk::(?:\{[^}]*\b)?Path(?:Builder)?\b'),
    re.compile(r'\bPathBuilder\b'),
    # Cairo, except its Region and RectangleInt: GDK takes a surface's input
    # region (where presses reach a window, resize_edges.rs) only as those,
    # and they draw nothing. Cairo imported under another name, also inside
    # braces, is still found.
    re.compile(r'\bcairo::(?!(?:Region|RectangleInt)\b)|::cairo\b(?!::(?:Region|RectangleInt)\b)'),
    re.compile(r'\bcairo\s+as\b'),
    re.compile(r'DrawingArea\b|\bset_draw_func\b'),
    re.compile(r'\.append_(?:fill|stroke|color|border|(?:repeating_)?(?:linear|radial|conic)_gradient)\s*\('),
    # Pictures embedded in code: a data: URI, or an image file compiled in.
    re.compile(r'data:image/', re.IGNORECASE),
    re.compile(rf'\binclude_(?:bytes|str)!\s*\(\s*{_IMAGE_FILE}', re.IGNORECASE),
)


class CheckError(Exception):
    """A check failed in a way that has no process exit status to report."""


class CheckTimeoutError(CheckError):
    """A command exceeded its time limit; its processes have been stopped."""

    def __init__(self, command: Sequence[str], timeout: float) -> None:
        super().__init__(
            f'{shlex.join(command)} did not finish within {timeout:g} s; its processes '
            'were stopped. Rerun with a larger --test-timeout if the test is only slow.'
        )
        self.command = list(command)
        self.timeout = timeout


def announce(command: Sequence[str]) -> None:
    """Print the command about to run, so the log shows every step."""
    print('+', shlex.join(command), flush=True)


def run(*command: str, capture_stdout: bool = False) -> subprocess.CompletedProcess[str]:
    """Run one check step in the native workspace and raise if it fails.

    With capture_stdout, standard output is returned instead of printed.
    """
    announce(command)
    stdout = subprocess.PIPE if capture_stdout else None
    return subprocess.run(command, cwd=NATIVE, check=True, stdout=stdout, text=True)


def cargo_messages(output: str) -> Iterator[dict[str, Any]]:
    """Parse Cargo's --message-format=json output, one message per line."""
    for line in output.splitlines():
        yield json.loads(line)


def executables_in(output: str) -> set[Path]:
    """Return the test executables named in Cargo's JSON build messages."""
    executables: set[Path] = set()
    for message in cargo_messages(output):
        is_artifact = message.get('reason') == 'compiler-artifact'
        built_for_tests = is_artifact and message.get('profile', {}).get('test')
        if built_for_tests and message.get('executable'):
            executables.add(Path(message['executable']))
    return executables


def print_compiler_errors(output: str) -> None:
    """Show the compiler diagnostics that JSON output would otherwise hide."""
    for message in cargo_messages(output):
        if message.get('reason') == 'compiler-message':
            diagnostic = message['message']
            print(diagnostic.get('rendered', diagnostic['message']), file=sys.stderr)


def compiled_test_binaries() -> list[Path]:
    """Build every test target and return the executables Cargo produced.

    Asking Cargo, instead of globbing target/, runs exactly the tests that were
    just built and none left over from earlier builds.
    """
    try:
        build = run('cargo', 'test', '--workspace', '--all-targets', '--locked', '--no-run',
                    '--message-format=json', capture_stdout=True)
    except subprocess.CalledProcessError as error:
        print_compiler_errors(error.stdout or '')
        raise
    binaries = sorted(executables_in(build.stdout))
    if not binaries:
        raise CheckError('Cargo produced no test executables.')
    return binaries


def private_user_directories(root: Path) -> dict[str, str]:
    """Create HOME and the XDG directories inside root and return their variables."""
    variables = {}
    for name, directory in USER_DIRECTORIES.items():
        path = root / directory
        path.mkdir(mode=0o700)
        variables[name] = str(path)
    return variables


def isolated_environment(root: Path) -> dict[str, str]:
    """Return an environment that keeps GTK, GIO and Python tests off the real session.

    The display and session bus variables are removed, HOME, the XDG
    directories and TMPDIR point into root, and GSettings keeps its values in
    memory.
    GIO keeps using GVfs on purpose: the app relies on its smb:// and mtp://
    URI handling, and the tests exercise it. The private bus has no user
    mounts and GVfs does not mount remote locations on access; tests must
    never mount one, and use simulated devices for transfers instead.
    """
    environment = os.environ.copy()
    # Cargo and rustup must still find the installed compiler when running
    # doctests with a disposable HOME. These are build-tool directories.
    environment.setdefault('CARGO_HOME', str(Path.home() / '.cargo'))
    environment.setdefault('RUSTUP_HOME', str(Path.home() / '.rustup'))
    for name in LIVE_SESSION_VARIABLES:
        environment.pop(name, None)
    environment.update(private_user_directories(root))
    # Temporary files go into root, which is deleted after the run: Arch
    # Linux's xvfb-run makes a directory under TMPDIR even when given
    # --auth-file and removes it only when it exits normally, so a run stopped
    # by a timeout would leave it behind. The user directories stay below
    # TMPDIR, which the Recycle Bin tests require of XDG_DATA_HOME.
    environment['TMPDIR'] = str(root)
    environment.update(GTK_AND_GIO_SETTINGS)
    environment.update(TEST_REQUIREMENTS)
    # Tests that start real processes run only when they see this: the
    # command runs inside xvfb-run and dbus-run-session (isolated_command).
    environment[ISOLATION_MARKER] = '1'
    # Launched builds never run the daily update check, so no test asks
    # GitHub for a release.
    environment['OX_NO_UPDATE_CHECK'] = '1'
    return environment


def isolated_command(root: Path, command: Sequence[str]) -> list[str]:
    """Wrap a command so it runs on a private X display and D-Bus session.

    The X authority file is kept in root. Without --auth-file, Debian's
    xvfb-run makes its own directory under TMPDIR and removes it only when it
    exits normally, so a run stopped by a timeout would leave the directory
    behind. Arch Linux's makes one in any case; see isolated_environment.
    """
    # The scale test asks for 680 x 480 logical pixels at 2x. A 1000-pixel
    # screen leaves only 20 logical pixels for both edges of GTK's frame.
    # Give the frame room without changing the content or reference pixels.
    screen = XVFB_SERVER_ARGUMENTS
    if Path(command[0]).name.startswith('display_scale-'):
        screen = '-screen 0 1920x1200x24'
    return [
        'xvfb-run',
        '--auto-servernum',
        f'--auth-file={root / "Xauthority"}',
        f'--server-args={screen}',
        'dbus-run-session',
        '--',
        *command,
    ]


def live_group_members(group: int, proc: Path = Path('/proc')) -> list[int] | None:
    """Return the processes of a group that are not zombies, or None without /proc.

    A child left behind by a test, such as a GVfs daemon, is reparented to PID 1.
    In a container whose PID 1 never reaps children it stays a zombie for good;
    it runs nothing, so it must not keep the driver waiting.
    """
    if not proc.is_dir():
        return None
    members = []
    for entry in proc.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            stat = (entry / 'stat').read_text()
        except OSError:
            continue  # The process exited while the table was read.
        # The command name in parentheses may hold spaces and parentheses.
        fields = stat[stat.rfind(')') + 2:].split()
        if len(fields) > 2 and fields[0] != 'Z' and fields[2] == str(group):
            members.append(int(entry.name))
    return members


def group_has_members(process: subprocess.Popen[bytes]) -> bool:
    """Return whether any running process is left in the group led by process."""
    process.poll()  # Reap the leader: an unreaped child still counts as a member.
    members = live_group_members(process.pid)
    if members is not None:
        return bool(members)
    try:
        os.killpg(process.pid, 0)
    except ProcessLookupError:
        return False
    return True


def wait_for_empty_group(process: subprocess.Popen[bytes], grace_seconds: float) -> bool:
    """Wait up to grace_seconds for the group to empty; return whether it did."""
    deadline = time.monotonic() + grace_seconds
    while group_has_members(process):
        if time.monotonic() >= deadline:
            return False
        time.sleep(POLL_SECONDS)
    return True


def stop_process_group(process: subprocess.Popen[bytes], grace_seconds: float) -> None:
    """Stop every process in the group, sending SIGKILL only if SIGTERM is not enough.

    SIGTERM comes first so Xvfb can remove its display lock and socket.
    """
    for stop_signal in (signal.SIGTERM, signal.SIGKILL):
        if not group_has_members(process):
            return
        try:
            os.killpg(process.pid, stop_signal)
        except ProcessLookupError:
            return  # The last member exited after the check above.
        if wait_for_empty_group(process, grace_seconds):
            return
    print(f'warning: processes of group {process.pid} still run after SIGKILL.',
          file=sys.stderr)


def run_in_own_session(command: Sequence[str], environment: dict[str, str], timeout: float,
                       *, grace_seconds: float = STOP_GRACE_SECONDS) -> None:
    """Run a command in a new session and stop all of its processes afterwards.

    xvfb-run starts Xvfb and dbus-run-session starts a bus daemon. A timeout of
    subprocess.run() kills only the direct child, which would leave those and
    the test itself running on a deleted HOME. A new session puts them all in
    one process group that is stopped together, whether the command succeeds,
    fails, times out or the driver is interrupted.
    """
    announce(command)
    process = subprocess.Popen(command, cwd=NATIVE, env=environment, start_new_session=True)
    try:
        returncode = process.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        raise CheckTimeoutError(command, timeout) from None
    finally:
        stop_process_group(process, grace_seconds)
    if returncode != 0:
        raise subprocess.CalledProcessError(returncode, list(command))


def fuse_mounts_under(root: Path, mount_table: str) -> list[Path]:
    """Return the FUSE mount points below root in mount_table, deepest first.

    mount_table is the text of /proc/self/mountinfo, whose fifth field is
    the mount point (with spaces written as \\040) and whose filesystem type
    follows the ' - ' separator.
    """
    points = []
    for line in mount_table.splitlines():
        mount_fields, separator, filesystem_fields = line.partition(' - ')
        fields = mount_fields.split()
        if not separator or len(fields) < 5 or not filesystem_fields.startswith('fuse'):
            continue
        point = Path(fields[4].replace('\\040', ' '))
        if point.is_relative_to(root):
            points.append(point)
    return sorted(points, key=lambda point: len(point.parts), reverse=True)


def release_fuse_mounts(root: Path) -> None:
    """Detach the FUSE mounts a run left below root, so root can be deleted.

    The app asks the desktop portal for the colour scheme; on the private bus
    that starts xdg-document-portal, which mounts $XDG_RUNTIME_DIR/doc.
    Stopping the run's processes leaves that mount dead, and deleting the
    runtime directory would then fail on it. A lazy unmount detaches it.
    Without fusermount3 there is no FUSE, so there is nothing to detach.
    """
    mount_table = Path('/proc/self/mountinfo').read_text(encoding='utf-8')
    unmount = shutil.which('fusermount3')
    if unmount is None:
        return
    for point in fuse_mounts_under(root.resolve(), mount_table):
        subprocess.run([unmount, '-u', '-z', str(point)], check=False,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def run_isolated(command: Sequence[str], timeout: float) -> None:
    """Run a command on a private display and bus with disposable user data.

    A failure names the command itself, not the xvfb-run and dbus-run-session
    wrapper around it: the wrapper hides which test failed, and its authority
    file is deleted by the time the failure is reported. The log line printed
    before the run still shows the full wrapped command.
    """
    with tempfile.TemporaryDirectory(prefix='openxplorer-native-test-') as temporary:
        root = Path(temporary)
        wrapped = isolated_command(root, command)
        try:
            run_in_own_session(wrapped, isolated_environment(root), timeout)
        except CheckTimeoutError:
            raise CheckTimeoutError(command, timeout) from None
        except subprocess.CalledProcessError as error:
            raise subprocess.CalledProcessError(error.returncode, list(command)) from None
        finally:
            release_fuse_mounts(root)


def check_inventories_and_driver() -> None:
    """Test and validate the parity inventories and the message template, then test this driver."""
    python = sys.executable
    run(python, '-m', 'unittest', 'discover', '-s', 'parity', '-p', 'test_*.py')
    run(python, 'parity/check.py')
    run(python, 'tools/i18n.py', 'check')
    run(python, '-m', 'unittest', 'discover', '-s', 'tools', '-p', 'test_*.py')


def drawn_icon_lines(root: Path) -> list[str]:
    """Return 'path:line: text' for each source line under root that draws an icon."""
    findings = []
    sources = sorted(path for path in root.rglob('*') if path.suffix in DRAWN_ICON_SOURCE_SUFFIXES)
    for path in sources:
        lines = path.read_text(encoding='utf-8').splitlines()
        for number, line in enumerate(lines, start=1):
            if any(pattern.search(line) for pattern in DRAWN_ICON_PATTERNS):
                findings.append(f'{path.relative_to(root)}:{number}: {line.strip()}')
    return findings


def stray_images(root: Path) -> list[str]:
    """Return 'path: why' for each image file under root that is not a bundled icon."""
    bundled = root / BUNDLED_ICON_DIRECTORY
    findings = []
    for path in sorted(root.rglob('*')):
        is_image = path.suffix.lower() in IMAGE_SUFFIXES
        if is_image and not path.is_relative_to(bundled):
            findings.append(f'{path.relative_to(root)}: an image outside {BUNDLED_ICON_DIRECTORY}')
    return findings


def check_no_drawn_icons() -> None:
    """Fail when a crate draws an icon, or holds an image that is not a bundled icon."""
    print('+ looking for icons drawn in code under crates/', flush=True)
    crates = NATIVE / 'crates'
    findings = drawn_icon_lines(crates) + stray_images(crates)
    if findings:
        raise CheckError('icons must be bundled Fluent files, never drawn in code or added as '
                         'other images (see crates/ox-app/resources/icons/SOURCES.md):\n'
                         + '\n'.join(findings))


def check_formatting_and_lints() -> None:
    """Check rustfmt formatting and lint every target with the workspace lints.

    The lint set lives in [workspace.lints] in native/Cargo.toml, which every
    crate inherits, so no lint is named here. -D warnings makes each finding
    fail the check.
    """
    run('cargo', 'fmt', '--all', '--check')
    run('cargo', 'clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings')


def check_rust_tests(test_timeout: float) -> int:
    """Run every test executable, then the doctests, each in isolation.

    The tests inside one executable run one at a time, because they share one
    process and one private session. Returns the number of test executables
    that ran.
    """
    binaries = compiled_test_binaries()
    for binary in binaries:
        # GTK is not thread-safe, and parallel tests in one process could call
        # GTK and GDK from two threads at once. The tests of an executable also
        # share its private display, session bus and HOME.
        run_isolated([str(binary), '--test-threads=1'], test_timeout)
    run_isolated(['cargo', 'test', '--workspace', '--doc', '--locked'], test_timeout)
    return len(binaries)


def run_all_checks(test_timeout: float) -> None:
    """Run every check in order, raising on the first failure.

    The compatibility tests run the retired Python app's code, so its sources
    are extracted from their tag for the run (python_app.py) and named in
    $OX_PYTHON_APP, which every test inherits.
    """
    with python_app.sources() as sources:
        os.environ[python_app.VARIABLE] = str(sources)
        check_inventories_and_driver()
        check_no_drawn_icons()
        check_formatting_and_lints()
        executable_count = check_rust_tests(test_timeout)
    print(f'Native checks passed ({executable_count} test executables plus doctests).')


def positive_seconds(text: str) -> float:
    """Parse a command-line duration that must be greater than zero."""
    try:
        seconds = float(text)
    except ValueError:
        raise argparse.ArgumentTypeError(f'not a number: {text!r}') from None
    if not seconds > 0:  # Written this way so that NaN is rejected too.
        raise argparse.ArgumentTypeError(f'must be greater than zero: {text!r}')
    return seconds


def parse_arguments(argv: Sequence[str] | None) -> argparse.Namespace:
    """Read the command-line options."""
    parser = argparse.ArgumentParser(
        description='Run the native checks with a private display, session bus and '
                    'disposable user data. Run it from any directory.')
    parser.add_argument(
        '--test-timeout', type=positive_seconds, default=DEFAULT_TEST_TIMEOUT,
        metavar='SECONDS',
        help='stop a test executable, or the doctest run, that takes longer than this '
             f'(default: {DEFAULT_TEST_TIMEOUT:g})')
    return parser.parse_args(argv)


def describe_failed_command(error: subprocess.CalledProcessError) -> str:
    """Name a failed command and how it ended, quoted as it would be typed in a shell."""
    command = shlex.join(str(part) for part in error.cmd)
    if error.returncode < 0:
        return f'{command} was killed by signal {-error.returncode}'
    return f'{command} exited with status {error.returncode}'


def missing_tools() -> list[str]:
    """Return the required tools that are not on PATH."""
    return [tool for tool in REQUIRED_TOOLS if shutil.which(tool) is None]


def leftover_desktop_note(repository: Path) -> str | None:
    """Return advice to delete a desktop/ folder left behind in an updated clone, or None.

    The Python app was removed from the repository, but updating a clone keeps
    its untracked and ignored files (preview.html, __pycache__) in desktop/.
    No check reads that folder.
    """
    leftover = repository / 'desktop'
    if not leftover.is_dir():
        return None
    return (f'note: {leftover} is left over from the retired Python app and no check reads it; '
            'delete it. Its sources are desktop/ at tag v2.0.0.')


def main(argv: Sequence[str] | None = None) -> int:
    """Run all checks and return the exit status: 0 passed, 1 failed, 2 unusable setup."""
    arguments = parse_arguments(argv)
    note = leftover_desktop_note(NATIVE.parent)
    if note:
        print(note, file=sys.stderr)
    missing = missing_tools()
    if missing:
        print(f'Required native check tools are missing: {", ".join(missing)}. '
              'See "Build and run" and "Checks" in native/README.md for how to install them.',
              file=sys.stderr)
        return 2
    try:
        run_all_checks(arguments.test_timeout)
    except subprocess.CalledProcessError as error:
        print(f'Native checks failed: {describe_failed_command(error)}; its output is above.',
              file=sys.stderr)
        return 1
    except (CheckError, python_app.PythonAppMissing) as error:
        print(f'Native checks failed: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
