#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Build the native app's AppImage.

The stable image is OpenXplorer-<version>-<architecture>.AppImage, the
preview's OpenXplorer-Native-<version>-<architecture>.AppImage. Build it on
the oldest supported base, Ubuntu 24.04, as the Debian package is: the image
runs where that base's C library and GTK 4.14 do.

package_data.py installs the app's files into an AppDir with the appimage
layout, linuxdeploy copies in the libraries the program links and points
the program's RUNPATH at them, and appimagetool packs the folder behind the
static type 2 runtime, which needs no libfuse on the host. GLib, GIO,
gdk-pixbuf and GStreamer are left to the host (EXCLUDED_LIBRARIES): the
host's GVfs, TLS and image and media plug-ins are built for its own copies,
and would not load into older ones from the image. native/packaging/README.md
explains what the AppImage leaves out.

The tools are downloaded once into TOOL_CACHE and checked against the
SHA-256 digests pinned here; they run without FUSE, so the build also works
in a container.
"""
from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request

from build_deb import BuildError, cargo_version
import package_data
from package_data import CARGO_MANIFEST, HOST_CHANNELS, REPOSITORY, Channel, InstallRequest, Layout
import verify_layout

OUTPUT_DIRECTORY = REPOSITORY / 'dist' / 'native'
APPRUN_TEMPLATE = REPOSITORY / 'native' / 'packaging' / 'appimage' / 'AppRun.in'
# The MIT notice of the type 2 runtime appimagetool puts at the start of the
# image, from the pinned release's source (THIRD_PARTY_NOTICES.md).
RUNTIME_LICENCE = REPOSITORY / 'native' / 'packaging' / 'appimage' / 'type2-runtime-LICENSE'
CARGO_PROGRAM = 'openxplorer-native'
RELEASE_REPOSITORY = 'AKolenda/openxplorer'
RELEASE_HOMEPAGE = f'https://github.com/{RELEASE_REPOSITORY}'

# Where the downloaded tools are kept between builds.
TOOL_CACHE = Path(os.environ.get('XDG_CACHE_HOME') or Path.home() / '.cache') / \
    'openxplorer-appimage-tools'


@dataclass(frozen=True)
class Tool:
    """A build tool downloaded from its project's release, pinned by digest."""

    name: str
    url: str
    sha256: str


# linuxdeploy copies the libraries in, appimagetool packs the image, and the
# runtime is the program at the start of the image that mounts and starts it.
# appimagetool would otherwise download the newest runtime on every build.
TOOLS = (
    Tool('linuxdeploy-x86_64.AppImage',
         'https://github.com/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/'
         'linuxdeploy-x86_64.AppImage',
         'c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d'),
    Tool('appimagetool-x86_64.AppImage',
         'https://github.com/AppImage/appimagetool/releases/download/1.9.1/'
         'appimagetool-x86_64.AppImage',
         'ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0'),
    Tool('runtime-x86_64',
         'https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64',
         '2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d'),
)

# The libraries the image takes from the host. GIO loads the host's modules
# (GVfs for network locations, glib-networking for TLS, dconf for settings)
# and gdk-pixbuf and GStreamer their plug-ins, each built against the
# host's own library: an older copy from the image could not load them.
# The image's GTK 4.14 runs on the newer GLib of every system its C library
# allows. The libraries only these, or only libraries linuxdeploy already
# leaves to the host (libxcb, HarfBuzz), link would never be loaded from
# the image, so they stay out too; verify_appdir checks that every bundled
# library is one the program loads.
EXCLUDED_LIBRARIES = (
    'libglib-2.0.so*', 'libgobject-2.0.so*', 'libgio-2.0.so*', 'libgmodule-2.0.so*',
    'libgthread-2.0.so*', 'libgdk_pixbuf-2.0.so*', 'libgst*-1.0.so*',
    # GLib's.
    'libffi.so*', 'libpcre2-8.so*', 'libmount.so*', 'libblkid.so*', 'libselinux.so*',
    # GStreamer's.
    'libdw.so*', 'libelf.so*', 'libunwind.so*', 'liborc-0.4.so*', 'libbz2.so*',
    # libxcb's and HarfBuzz's.
    'libXau.so*', 'libXdmcp.so*', 'libbsd.so*', 'libmd.so*', 'libgraphite2.so*',
)

# GTK's settings schemas (its file chooser, colour chooser and emoji
# chooser), which a system without GTK 4 lacks: GLib aborts the app when a
# schema is missing. AppRun puts them after the host's.
GTK_SCHEMAS = Path('/usr/share/glib-2.0/schemas')
GTK_SCHEMA_PATTERN = 'org.gtk.gtk4.*.gschema.xml'

# Debian's full licence texts, which the bundled packages' copyright files cite.
COMMON_LICENCES = Path('/usr/share/common-licenses')


@dataclass(frozen=True)
class AppImageBuild:
    """What to build: the channel, an optional prebuilt program and where to write the image."""

    channel: Channel
    program: Path | None
    output_directory: Path


def image_name(channel: Channel, version: str, architecture: str) -> str:
    """Return the AppImage's file name."""
    return f'{image_product(channel)}-{version}-{architecture}.AppImage'


def image_product(channel: Channel) -> str:
    """Return the product name used in AppImage asset names."""
    return 'OpenXplorer' if channel is Channel.STABLE else 'OpenXplorer-Native'


def build_program(channel: Channel) -> Path:
    """Build the release program with the channel's application ID and return its path."""
    command = ['cargo', 'build', '--release', '--locked', '--manifest-path', str(CARGO_MANIFEST),
               '--package', 'ox-app', '--bin', CARGO_PROGRAM]
    environment = dict(os.environ, OX_APP_ID=channel.app_id)
    if subprocess.run(command, env=environment, stdout=sys.stderr).returncode != 0:
        raise BuildError('cargo build failed; its output is above.')
    metadata = package_data.cargo_metadata()
    program = Path(metadata['target_directory']) / 'release' / CARGO_PROGRAM
    if not program.is_file():
        raise BuildError(f'cargo build left no {program}.')
    return program


def download(url: str, target: Path) -> None:
    """Save url as target, trying again when the server does not answer or breaks off."""
    for pause in (5, 20, 60, None):
        try:
            with urllib.request.urlopen(url, timeout=120) as response, target.open('wb') as file:
                shutil.copyfileobj(response, file)
            return
        except OSError:  # Also urllib's errors and a timeout.
            if pause is None:
                raise
            time.sleep(pause)


def fetch_tools(cache: Path = TOOL_CACHE) -> dict[str, Path]:
    """Download each tool into cache unless it is there, verify its digest and return the paths."""
    cache.mkdir(parents=True, exist_ok=True)
    paths = {}
    for tool in TOOLS:
        path = cache / tool.name
        if not path.is_file() or sha256_hex(path) != tool.sha256:
            partial = path.with_suffix('.part')
            download(tool.url, partial)
            if sha256_hex(partial) != tool.sha256:
                partial.unlink()
                raise BuildError(f'{tool.name} from {tool.url} does not have the pinned digest.')
            partial.replace(path)
        path.chmod(0o755)
        paths[tool.name] = path
    return paths


def sha256_hex(path: Path) -> str:
    """Return the SHA-256 digest of a file in hexadecimal."""
    digest = hashlib.sha256()
    with path.open('rb') as file:
        for block in iter(lambda: file.read(1 << 20), b''):
            digest.update(block)
    return digest.hexdigest()


def tool_environment() -> dict[str, str]:
    """Return the environment the tools run in: unpacked rather than mounted, as FUSE may be missing."""
    return dict(os.environ, APPIMAGE_EXTRACT_AND_RUN='1', ARCH=platform.machine())


def install_gtk_schemas(appdir: Path) -> None:
    """Copy GTK's settings schemas into the AppDir and compile them."""
    schemas = sorted(GTK_SCHEMAS.glob(GTK_SCHEMA_PATTERN))
    if not schemas:
        raise BuildError(f'No GTK 4 settings schemas in {GTK_SCHEMAS} (libgtk-4-common).')
    target = appdir / 'usr/share/glib-2.0/schemas'
    target.mkdir(parents=True, exist_ok=True)
    for schema in schemas:
        shutil.copyfile(schema, target / schema.name)
        (target / schema.name).chmod(package_data.DATA_MODE)
    subprocess.run(['glib-compile-schemas', str(target)], check=True)


def install_apprun(channel: Channel, work: Path) -> Path:
    """Write AppRun for the channel's command and return its path."""
    apprun = work / 'AppRun'
    template = APPRUN_TEMPLATE.read_text(encoding='utf-8')
    apprun.write_text(template.replace('@COMMAND@', channel.package), encoding='utf-8')
    apprun.chmod(package_data.PROGRAM_MODE)
    return apprun


def bundle_libraries(appdir: Path, channel: Channel, apprun: Path, linuxdeploy: Path) -> None:
    """Copy the libraries the program links into the AppDir and add AppRun and the icon."""
    paths = package_data.installed_paths(channel, Layout.APPIMAGE)
    desktop_entry = paths.share / 'applications' / f'{channel.app_id}.desktop'
    command = [str(linuxdeploy), '--appdir', str(appdir),
               '--executable', str(appdir / paths.program.relative_to('/')),
               '--desktop-file', str(appdir / desktop_entry.relative_to('/')),
               '--custom-apprun', str(apprun)]
    for pattern in EXCLUDED_LIBRARIES:
        command += ['--exclude-library', pattern]
    subprocess.run(command, check=True, env=tool_environment(), stdout=sys.stderr)


def write_launcher_entry(appdir: Path, channel: Channel, version: str, architecture: str) -> None:
    """Replace linuxdeploy's link to the desktop entry at the top of the AppDir with a copy without TryExec.

    Tools that add an AppImage to the app menu copy this entry and point
    its Exec line at the image; a TryExec naming the command, which is not
    on PATH, would hide the entry again. The entry in usr/share keeps it,
    so the app's own GIO does not offer that unusable entry.
    """
    name = f'{channel.app_id}.desktop'
    installed = package_data.installed_paths(channel, Layout.APPIMAGE).share / 'applications' / name
    lines = (appdir / installed.relative_to('/')).read_text(encoding='utf-8').splitlines()
    metadata = [f'X-AppImage-Homepage={RELEASE_HOMEPAGE}',
                f'X-AppImage-Name={image_product(channel)}',
                f'X-AppImage-Version={version}',
                f'X-AppImage-Arch={architecture}']
    if channel is Channel.STABLE:
        metadata.append(f'X-AppImage-UpdateURL={RELEASE_HOMEPAGE}')
    first_key = lines.index('[Desktop Entry]') + 1
    lines[first_key:first_key] = metadata
    entry = appdir / name
    entry.unlink(missing_ok=True)
    entry.write_text(''.join(f'{line}\n' for line in lines if not line.startswith('TryExec=')),
                     encoding='utf-8')
    entry.chmod(package_data.DATA_MODE)


def write_library_sources(appdir: Path, channel: Channel) -> None:
    """List the distribution source package and version of each bundled library.

    The libraries keep their own licences (THIRD_PARTY_NOTICES.md);
    linuxdeploy copies each package's copyright file into usr/share/doc,
    and this list, beside the app's licences, names the source to fetch.
    """
    lines = []
    for library in sorted((appdir / 'usr/lib').iterdir()):
        owner = subprocess.run(['dpkg', '--search', f'*/{library.name}'], capture_output=True,
                               text=True, check=True).stdout.splitlines()[0]
        package = owner.split(': ', 1)[0]
        source = subprocess.run(['dpkg-query', '--show', '--showformat',
                                 '${source:Package} ${source:Version}', package],
                                capture_output=True, text=True, check=True).stdout
        lines.append(f'{library.name}: {package}, built from the source package {source}')
    # The copyright files refer to the full licence texts in
    # /usr/share/common-licenses rather than repeating them.
    shutil.copytree(COMMON_LICENCES, appdir / COMMON_LICENCES.relative_to('/'),
                    dirs_exist_ok=True)
    licences = package_data.installed_paths(channel, Layout.APPIMAGE).licences
    runtime_licence = appdir / licences.relative_to('/') / 'type2-runtime-LICENSE'
    shutil.copyfile(RUNTIME_LICENCE, runtime_licence)
    runtime_licence.chmod(package_data.DATA_MODE)
    target = appdir / licences.relative_to('/') / 'bundled-libraries.txt'
    target.write_text('\n'.join(lines) + '\n', encoding='utf-8')
    target.chmod(package_data.DATA_MODE)


def verify_appdir(appdir: Path, channel: Channel, version: str) -> None:
    """Run the layout checks every package format passes, and the AppImage's own."""
    report = verify_layout.Report()
    tree = verify_layout.InstalledTree(appdir, channel, Layout.APPIMAGE, version)
    verify_layout.verify_tree(report, tree)
    bundled = {path.name for path in (appdir / 'usr/lib').iterdir()}
    report.check('The image bundles GTK 4', any(name.startswith('libgtk-4.so') for name in bundled))
    report.check('The image takes GLib, gdk-pixbuf and GStreamer from the host',
                 not any(name.startswith(('libglib-', 'libgio-', 'libgobject-', 'libgdk_pixbuf',
                                          'libgst')) for name in bundled))
    unused = sorted(bundled - loaded_libraries(appdir / 'usr/bin', appdir / 'usr/lib'))
    if unused:
        raise verify_layout.VerificationError(
            f'The image bundles libraries the program never loads: {", ".join(unused)}')
    report.check('The program loads every bundled library', True)
    report.check('The image starts through AppRun', os.access(appdir / 'AppRun', os.X_OK))
    report.check('The image has its icon', (appdir / f'{channel.app_id}.svg').exists())


def loaded_libraries(programs: Path, libraries: Path) -> set[str]:
    """Return the bundled libraries the programs in programs load, directly or through each other.

    A library the host provides finds its own dependencies on the host, so
    only a bundled library can bring in another bundled one.
    """
    bundled = {path.name for path in libraries.iterdir()}
    loaded: set[str] = set()
    pending = [path for path in programs.iterdir() if path.is_file()]
    while pending:
        for name in needed_libraries(pending.pop()):
            if name in bundled and name not in loaded:
                loaded.add(name)
                pending.append(libraries / name)
    return loaded


def needed_libraries(program: Path) -> list[str]:
    """Return the sonames in an ELF file's NEEDED entries."""
    result = subprocess.run(['readelf', '--dynamic', '--wide', str(program)], capture_output=True,
                            text=True, check=True)
    return [line.split('[', 1)[1].split(']', 1)[0] for line in result.stdout.splitlines()
            if '(NEEDED)' in line]


def pack(appdir: Path, output: Path, tools: dict[str, Path], update_info: str | None) -> None:
    """Pack the AppDir and, for a stable image, generate its zsync sidecar."""
    command = [str(tools['appimagetool-x86_64.AppImage'].resolve()), '--no-appstream',
               '--runtime-file', str(tools['runtime-x86_64'].resolve())]
    if update_info is not None:
        command += ['--updateinformation', update_info]
    # zsyncmake writes in its working directory, even with an absolute input path.
    environment = tool_environment()
    environment.pop('VERSION', None)  # appimagetool would override the desktop entry's version.
    subprocess.run([*command, str(appdir.resolve()), output.name], cwd=output.parent, check=True,
                   env=environment, stdout=sys.stderr)
    if update_info is not None:
        sidecar = output.with_suffix('.AppImage.zsync')
        if not sidecar.is_file() or not sidecar.stat().st_size:
            raise BuildError(f'appimagetool did not generate {sidecar.name}.')
        runtime = os.environ.copy()
        runtime.pop('APPIMAGE_EXTRACT_AND_RUN', None)
        embedded = subprocess.check_output([str(output), '--appimage-updateinfo'], text=True, env=runtime)
        if embedded.strip() != update_info:
            raise BuildError(f'{output.name} did not embed the expected update information.')


def check_image_starts(image: Path) -> None:
    """Run the packed image's --version, which needs no display."""
    result = subprocess.run([str(image), '--version'], capture_output=True, text=True,
                            env=tool_environment(), check=True)
    if cargo_version() not in result.stdout:
        raise BuildError(f'{image.name} --version printed {result.stdout!r}.')


def build(request: AppImageBuild) -> Path:
    """Build the AppImage and return its path."""
    architecture = platform.machine()
    if architecture != 'x86_64':
        raise BuildError('The pinned AppImage tools are for x86_64 only.')
    version = cargo_version()
    program = request.program or build_program(request.channel)
    tools = fetch_tools()
    request.output_directory.mkdir(parents=True, exist_ok=True)
    output = request.output_directory.resolve() / image_name(request.channel, version, architecture)
    update_info = None
    if request.channel is Channel.STABLE:
        owner, repository = RELEASE_REPOSITORY.split('/')
        pattern = image_name(request.channel, '*', architecture)
        update_info = f'gh-releases-zsync|{owner}|{repository}|latest|{pattern}.zsync'
    with tempfile.TemporaryDirectory(prefix='.openxplorer-appimage-', dir=output.parent) as temporary:
        work = Path(temporary)
        appdir = work / 'AppDir'
        package_data.install(InstallRequest(request.channel, Layout.APPIMAGE, program, appdir),
                             package_data.linked_crates())
        install_gtk_schemas(appdir)
        apprun = install_apprun(request.channel, work)
        bundle_libraries(appdir, request.channel, apprun, tools['linuxdeploy-x86_64.AppImage'])
        write_launcher_entry(appdir, request.channel, version, architecture)
        write_library_sources(appdir, request.channel)
        verify_appdir(appdir, request.channel, version)
        packed = work / output.name
        pack(appdir, packed, tools, update_info)
        check_image_starts(packed)
        packed.replace(output)
        if update_info is not None:
            packed.with_suffix('.AppImage.zsync').replace(output.with_suffix('.AppImage.zsync'))
    return output


def missing_tools(channel: Channel) -> list[str]:
    """Return the build tools that are not on PATH."""
    # appimagetool runs file on the AppDir's programs.
    tools = ('cargo', 'rustc', 'glib-compile-schemas', 'readelf', 'dpkg', 'dpkg-query', 'file',
             'desktop-file-validate', 'appstreamcli')
    if channel is Channel.STABLE:
        tools += ('zsyncmake',)
    return [tool for tool in tools if shutil.which(tool) is None]


def parse_arguments(argv: list[str] | None) -> argparse.Namespace:
    """Read the command-line options."""
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--app-id', default=Channel.PREVIEW.value,
                        choices=[channel.value for channel in HOST_CHANNELS],
                        help='the application ID to build (default: the preview)')
    parser.add_argument('--program', type=Path,
                        help='package this executable instead of building one; it must have '
                             'been built with OX_APP_ID set to --app-id')
    parser.add_argument('--output-directory', type=Path, default=OUTPUT_DIRECTORY,
                        help='where to write the AppImage (default: dist/native)')
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    """Build the AppImage, print its path and return the exit status."""
    arguments = parse_arguments(argv)
    channel = Channel(arguments.app_id)
    missing = missing_tools(channel)
    if missing:
        print(f'Building the AppImage needs {", ".join(missing)}. Build it on Ubuntu 24.04: '
              'sudo apt install libgtk-4-dev desktop-file-utils appstream zsync, and Rust from '
              'rustup.rs.',
              file=sys.stderr)
        return 2
    request = AppImageBuild(channel, arguments.program, arguments.output_directory)
    try:
        print(build(request))
    except (BuildError, OSError, RuntimeError, subprocess.CalledProcessError,
            verify_layout.VerificationError) as error:
        print(f'Building the AppImage failed: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
