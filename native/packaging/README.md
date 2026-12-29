# Packaging the native app

The native app ships as a Debian package, an RPM, an Arch package, a
Flatpak and an AppImage. Every format installs the same files through
[`tools/package_data.py`](../tools/package_data.py), and
[`tools/verify_layout.py`](../tools/verify_layout.py) checks them, so a desktop
entry, icon or licence cannot go missing from one format only.

| Format | Distributions | Built by | Release asset |
|---|---|---|---|
| Debian package | Ubuntu 24.04 and newer (Zorin OS 18), Debian 13 and newer | [`tools/build_deb.py`](../tools/build_deb.py) | `openxplorer_<version>_all.deb` (stable), `openxplorer-native_<version>_<arch>.deb` (preview) |
| RPM | Fedora, openSUSE Tumbleweed | [`rpm/openxplorer.spec`](rpm/openxplorer.spec) | `openxplorer[-native]-<version>-1.<dist>.<arch>.rpm` |
| Arch package | Arch Linux and its derivatives | [`arch/PKGBUILD`](arch/PKGBUILD) | `openxplorer[-native]-<version>-1-<arch>.pkg.tar.zst` |
| Flatpak | every distribution with Flatpak | [`flatpak/`](flatpak/) | `io.winspace.Development[.Native].flatpak` |
| AppImage | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 | [`tools/build_appimage.py`](../tools/build_appimage.py) | `OpenXplorer[-Native]-<version>-x86_64.AppImage` |

The distribution packages need GTK 4.14 or newer. **Debian 12** has GTK 4.8, so
its users install the Flatpak; the `.deb` refuses to install there because it
depends on `libgtk-4-1 (>= 4.14)`. The same applies to any other distribution
with an older GTK.

## Application ID: preview and stable

**Since 2.0.0 every release package is the stable channel**: `tools/release.py`
and the `native-package` and `native-flatpak` jobs of
`.github/workflows/checks.yml` build `io.winspace.Development`. The preview
remains the default of a plain build and of `native-distros.yml`.

Until the native app has every behaviour of the Python app
(`python3 native/parity/check.py --gate replace`), it is a **preview** that
installs beside the Python app. The release that replaces the Python app builds
the **stable** channel instead.

| | Preview | Stable |
|---|---|---|
| Application ID | `io.winspace.Development.Native` | `io.winspace.Development` (the Python app's) |
| Package and command | `openxplorer-native` | `openxplorer`, plus the Python package's `winspace`, `openxplorer-mount-share` and `winspace-mount-share` |
| Desktop entry | no MIME types, one quick action | the Python package's, key for key |
| Beside the Python app | yes | replaces it |

The application ID is a compatibility contract (AGENTS.md): the desktop entry,
the AppStream ID, the Flatpak ID and the D-Bus name the program registers must
agree. `build.rs` in `crates/ox-app` reads `OX_APP_ID` at build time, accepts
only these two IDs, and defaults to the preview's, so a plain `cargo build`
never takes over the Python app's name. Every package build sets it.

## Installed files

`package_data.py` installs, for the application ID `<id>` and the command
`<command>` (`openxplorer-native` or `openxplorer`):

| File | Debian | RPM and Arch | Flatpak |
|---|---|---|---|
| Program | `/opt/<command>/bin/<command>` | `/usr/bin/<command>` | `/app/bin/<command>` |
| Command | `/usr/bin/<command>`, a link to the program | the program | the program |
| Desktop entry | `/usr/share/applications/<id>.desktop` | same | `/app/share/applications/<id>.desktop` |
| AppStream metainfo | `/usr/share/metainfo/<id>.metainfo.xml` | same | under `/app/share` |
| Launcher icon | `/usr/share/icons/hicolor/scalable/apps/<id>.svg` | same | under `/app/share` |
| D-Bus service file | `/usr/share/dbus-1/services/<id>.service` | same | under `/app/share` |
| Portal backend file | `/usr/share/xdg-desktop-portal/portals/<id>.portal` | same | none |
| Licences | `/usr/share/doc/<command>/` | `/usr/share/licenses/<command>/` | `/app/share/licenses/<id>/` |
| Mount helper (stable) | `/opt/openxplorer/bin/openxplorer-mount-share`, linked from `/usr/bin` | `/usr/bin/openxplorer-mount-share` | none |
| Permanent-delete helper | `/opt/<command>/libexec/openxplorer-admin-delete` | `/usr/libexec/<command>/openxplorer-admin-delete` | none |
| Its polkit action | `/usr/share/polkit-1/actions/<id>.policy` | same | none |
| Update helper (stable) | `/opt/openxplorer/libexec/openxplorer-install-update` | none | none |
| Its polkit action and rule template | `/usr/share/polkit-1/actions/<id>.install-update.policy`, `/usr/share/openxplorer/install-update.rules` (not an active rule) | none | none |
| Translations | `/usr/share/locale/<lang>/LC_MESSAGES/<package>.mo` | same | under `/app/share` |

- **Program folder.** The Debian program lives in `/opt/openxplorer/bin`
  because the in-app updater allows installing updates only for that folder
  (`Installation::detect` in `crates/ox-core/src/update/installation.rs`, which
  ports `can_install` of `v2.0.0:desktop/updater.py`). An RPM or Arch program in
  `/usr/bin` counts as "installed by another package manager", which updates it.
- **Licences.** The AGPL, `THIRD_PARTY_NOTICES.md`, every text in `licenses/`,
  and the licence files of each Rust crate linked into the program, with an
  index (`rust-crates/INDEX.txt`). The Debian package adds a machine-readable
  `copyright`.
- **Launcher icon.** The Fluent Emoji file folder the app shows for folders,
  byte for byte, following the rule that every icon is an unmodified Fluent
  file. It is an SVG, which GNOME, KDE, GNOME Software and Flatpak all accept.
- **Mount helper.** `openxplorer-mount-share`, the port of
  `v2.0.0:desktop/mount_share.py`, is a second Rust program
  (`crates/ox-core/src/bin/openxplorer-mount-share.rs`) with the same command
  line. Only the stable host packages install it, with the Python package's
  legacy name `winspace-mount-share` as a link: the preview installs beside
  the Python package, which owns that command, and a Flatpak cannot add host
  commands. The mount assistant in a folder's Location tab prints
  `sudo /usr/bin/openxplorer-mount-share …` for the administrator to run; the
  app never runs it. No package ships Python.
- **Permanent-delete helper.** `openxplorer-admin-delete`
  (`crates/ox-core/src/bin/openxplorer-admin-delete.rs`) deletes one whole
  folder under `admin://`, with the rights `pkexec` starts it with. Both
  channels install it, each at its own path and under its own polkit action
  ID (`<id>.admin-delete`), so authenticating for one of them never lets the
  other's helper run. It is not a command: it lives in `libexec`, with no
  link on `PATH`, because only the app starts it and the app finds it beside
  itself (`helper_path` in `crates/ox-core/src/admin_delete/elevation.rs`).
  The action's `allow_active` is `auth_admin_keep`, so an administrator
  authenticates once and can then delete several folders without a prompt
  for each; an inactive or remote session authenticates every time.
  A Flatpak installs neither the helper nor the action: it has no host
  `pkexec` to start one with, so the app refuses a whole-folder `admin://`
  deletion there and says why, rather than falling back to the walk by path
  that `crates/ox-core/src/admin_delete.rs` exists to replace.
- **Update helper.** `openxplorer-install-update`
  (`crates/ox-core/src/bin/openxplorer-install-update.rs`) installs the
  latest release as root when the user updates the app, so that an
  administrator at the machine is not asked for a password. Only the
  stable Debian package installs it, because only that package updates
  itself; the RPM, Arch and Flatpak packages update through their own
  package manager. It takes only a version: it fetches the release itself,
  refuses anything but the latest release newer than the installed
  package, verifies the download's size, SHA-256 digest and package
  identity, and installs it with `apt-get`
  (`crates/ox-core/src/update/install_helper.rs` documents the threat
  model). Its polkit action (`<id>.install-update`) asks for an
  administrator (`auth_admin_keep`).
- **Install updates without asking for a password.** On by default, with
  a switch on Settings › About to turn it off. The package installs the
  polkit rule that lets a member of `sudo`, `admin` or `wheel` in an
  active local session run the update helper without a password as a
  template, `/usr/share/openxplorer/install-update.rules`, which polkit
  does not read, and nothing in `/usr/share/polkit-1/rules.d`. The stable
  `postinst` copies it to `/etc/polkit-1/rules.d/60-<id>.install-update.rules`
  and records the setting as on
  (`packaging/debian/install-update-rule`), on a fresh installation and on
  every upgrade, so the rule is always the installed version's, unless the
  user turned the setting off. Polkit rules cannot read the app's
  settings, so the switch runs
  `pkexec openxplorer-install-update --disable-passwordless` (or
  `--enable-passwordless`) under the update action: turning it on asks for
  an administrator's password, while turning it off does not for an
  administrator at the machine, whom the rule still lets through. As root, the helper deletes the rule, or copies the template,
  never text from the caller, to it (0644, owned by root, written
  atomically and never through a link;
  `crates/ox-core/src/update/passwordless.rs`). Because Ubuntu and Debian
  keep `/etc/polkit-1/rules.d` unreadable to users, the `postinst` and the
  helper also write `/var/lib/openxplorer/install-updates-without-password`,
  `on` or `off`, which the switch reads only when it cannot read the rules
  folder; otherwise the switch is on only while the rule file is there.
  The record's `off` is what keeps the setting off across upgrades. The
  stable `postrm` deletes both on `remove` and `purge`
  (`packaging/debian/remove-update-rule`); an upgrade keeps them, and the
  user's choice. Only the stable Debian package shows the setting, because
  only it has the helper. Polkit older than 0.106 reads no rules files and
  keeps asking. The app falls back to `pkexec apt-get` on its own download
  when a package has no helper, or when the helper cannot reach GitHub.
- **Translations.** One compiled catalogue for each `native/po/<lang>.po`,
  written by `tools/i18n.py` without GNU gettext; the app looks for it in the
  `locale` folder of every XDG data directory (`crates/ox-core/src/i18n.rs`).
  `native/po/openxplorer.pot` is the English template, which
  `python3 native/tools/i18n.py extract` updates. The same catalogue supplies
  translated desktop-entry labels and AppStream descriptions at staging time;
  unqualified English text remains the fallback. Commands, icons, application
  IDs and licence identifiers are not translated. Today it ships German
  (`de`), Spanish (`es`), French (`fr`), Italian (`it`), Japanese (`ja`),
  Korean (`ko`), Dutch (`nl`), Polish (`pl`), Brazilian Portuguese (`pt_BR`),
  Russian (`ru`), Turkish (`tr`), Ukrainian (`uk`), Simplified Chinese
  (`zh_CN`) and Traditional Chinese (`zh_TW`) translations; a missing
  catalogue leaves the interface in English.
- **Catalogue names.** The catalogue is the gettext domain plus `.mo`, and each
  channel's domain is its package name: `openxplorer.mo` for the stable app and
  `openxplorer-native.mo` for the preview. Both packages install into the same
  `/usr/share/locale`, and dpkg and RPM refuse a file that two packages own, so
  a shared name would stop a machine with the preview installed from installing
  the stable package. The program asks for the domain of the channel it was
  built for (`I18N_DOMAIN` in `crates/ox-app/src/config.rs`), and
  `package_data.py` names the file from the same channel.

## Desktop integration data

- **Desktop entries** ([`data/`](data/)). The stable entry is the Python
  package's (`DESKTOP` in `v2.0.0:desktop/tools/build_deb.py`) key for key: name,
  `GenericName=File Explorer`, keywords, `Exec=openxplorer %U`, the icon, the
  MIME types `inode/directory`, `x-scheme-handler/smb` and the three ZIP types,
  `StartupWMClass=io.winspace.Development` and the quick actions New window,
  Open windows… and Settings. Declaring MIME types makes OpenXplorer *offer*
  to open folders and ZIP files; it becomes a default only when the user asks
  in Settings. The preview's entry declares no MIME type. Neither sets
  `DBusActivatable`: the quick actions pass command-line options, which D-Bus
  activation would replace with action calls under other names. The stable
  entry adds `X-KDE-Protocols=mtp`, so KDE Plasma hands the app a phone's own
  address (`mtp:udi=…`) when it is the default file manager; without it KDE's
  `kioexec` tries to download the phone and fails. It is not
  `x-scheme-handler/mtp`, which KDE would prefer over the default file manager:
  making OpenXplorer the default in Settings sets that handler for the user,
  and restoring the previous file manager gives it back.
- **AppStream metainfo** ([`data/`](data/)). The stable metainfo keeps the
  Python app's ID, name, licences and release history, so GNOME Software shows
  one application across the switch; each release adds its `<release>` at the
  top, and `verify_layout.py` requires the newest release to be the package
  version. The preview's releases are marked `development`. The Debian package
  also installs a one-application catalog in `/usr/share/swcatalog/xml` that
  maps the package name to the application, as the Python package does.
- **D-Bus service file** ([`data/dbus-service.in`](data/dbus-service.in)). It
  lets the session bus start the app under its own ID with
  `--gapplication-service` when something calls that name, such as
  `gapplication launch` or a notification action; the app then opens a window
  only when asked. Flatpak exports it with a `flatpak run` command.
- **Portal backend file** ([`data/file-chooser.portal.in`](data/file-chooser.portal.in)).
  It registers the app's own bus name as a desktop-portal backend for
  `org.freedesktop.impl.portal.FileChooser` only, with no `UseIn`, so the
  portal never picks it by itself: it is used only after the user enables
  "Apps' Open and Save dialogs" in Settings, which writes the preference into
  their own `~/.config/xdg-desktop-portal/<desktop>-portals.conf` (INT-032).
  When the user's portal service sets `XDG_DESKTOP_PORTAL_DIR`, the portal
  reads `.portal` files and its configuration only from that folder, so the
  opt-in writes the preference there and links this packaged file into it,
  recording the link so Restore removes only what it made.
  The existing D-Bus service file starts the app for the first call. The
  Flatpak installs none, since the host's portal reads only the host's data
  folders.
- **No FileManager1 service.** No package installs
  `org.freedesktop.FileManager1.service`: a system-wide file would take
  "Show in folder" requests from every user without asking. The opt-in
  integration in Settings writes the per-user file, which runs
  `/usr/bin/winspace --filemanager-service`, so the stable packages keep that
  command.

## Dependency grouping

Each format expresses the same three groups in its own package names.

**Required.** The libraries the program links, found from the program itself:
`dpkg-shlibdeps` for the `.deb` (with GTK raised to 4.14, the oldest version
the app is built and tested against), RPM's automatic library dependencies, and
the PKGBUILD's hand-written list (which also names SQLite and libsoup, which the
program links once its interface uses search and updates). Plus
`hicolor-icon-theme`, which owns the icon folders.

**Recommended** (installed by default by APT, DNF and zypper; optional
dependencies in Arch). What features beyond local browsing need; the app
explains a missing one when that feature is used:

| Feature | Debian | Fedora | openSUSE | Arch |
|---|---|---|---|---|
| SMB shares, phones, Recycle Bin, drive list | `gvfs`, `gvfs-backends`, `gvfs-fuse` | `gvfs`, `gvfs-smb`, `gvfs-mtp`, `gvfs-fuse` | `gvfs`, `gvfs-backends`, `gvfs-backend-samba`, `gvfs-fuse` | `gvfs`, `gvfs-smb`, `gvfs-mtp` |
| Remembering SMB passwords (Secret Service) | `gnome-keyring \| keepassxc` | `gnome-keyring` | `gnome-keyring` | `gnome-keyring` |
| Making OpenXplorer the default file manager | `xdg-utils` | `xdg-utils` | `xdg-utils` | `xdg-utils` |
| Open in Terminal | `gnome-terminal \| x-terminal-emulator` | (every desktop has one) | (every desktop has one) | (every desktop has one) |
| Open in archive manager | `file-roller` | `file-roller` | `file-roller` | `file-roller` |
| Share on GNOME (the Email portal; KDE Plasma's portal has its own) | `xdg-desktop-portal-gtk` | `xdg-desktop-portal-gtk` | `xdg-desktop-portal-gtk` | `xdg-desktop-portal-gtk` |
| In-app updates, and deleting a whole folder as administrator | `pkexec` | `polkit` | `polkit` | `polkit` |
| Persistent SMB mount helper (stable only) | `cifs-utils` | `cifs-utils` | `cifs-utils` | `cifs-utils` |

**Not dependencies.** The Python package depended on Python, PyGObject,
WebKitGTK, libsecret and `xdg-user-dirs`; the native programs need none of
them (the Secret Service client is pure Rust, and the mount helper is a Rust
program). Python is only a build tool: `tools/package_data.py` installs the
files. RPM and Arch have no virtual
terminal package, so they name none. The Flatpak needs no addition for
Share: the sandbox reaches the host's desktop portal, whose backends the
host installs.

## Debian package

```sh
python3 native/tools/build_deb.py                      # the preview
python3 native/tools/build_deb.py --app-id io.winspace.Development   # the stable app
python3 native/tools/verify_deb.py dist/native/<package>.deb
```

It needs Cargo, `dpkg-deb` and `dpkg-shlibdeps` (`sudo apt install dpkg-dev`).
Build release packages on Ubuntu 24.04, the oldest supported base:
`dpkg-shlibdeps` records the library versions of the build system.

- **"Architecture: all" and the preinst.** The 1.1.x updater downloads only
  `openxplorer_<version>_all.deb` and installs it only if its fields are
  exactly Package `openxplorer`, the release's version and Architecture `all`.
  The stable package therefore says `all` although its program is built for
  one processor, and its preinst
  ([`debian/preinst.in`](debian/preinst.in)) stops the installation on any
  other processor before a file changes, pointing to the Flatpak on amd64 and
  to [Other processors](#other-processors) elsewhere. The preview names its
  real architecture.
- **Maintainer scripts.** postinst and postrm
  ([`debian/refresh-caches`](debian/refresh-caches)) refresh the application,
  icon and AppStream caches, as the Python package's do: installing never
  changes defaults, user data, passwords, folder locations or mounts. dpkg
  triggers do not refresh the AppStream cache for the swcatalog catalog,
  which is why the scripts exist. The stable postinst first runs
  [`debian/install-update-rule`](debian/install-update-rule), which installs
  the rule of "Install updates without asking for a password" unless the
  user turned it off, and the stable postrm first runs
  [`debian/remove-update-rule`](debian/remove-update-rule): on `remove` and
  `purge` it deletes that rule and its record, so uninstalling never leaves
  updates without a password behind.
- **Relations.** The stable package replaces, conflicts with and provides
  `winspace-explorer (<< 0.8.0)`, as the Python package does.
- **Reproducible.** File times come from `SOURCE_DATE_EPOCH` or the last
  commit, every entry is owned by root, directories are 0755, files 0644 or
  0755, `DEBIAN/md5sums` lists every file, and the payload is xz-compressed.
- **Verification.** `verify_deb.py` checks the identity and dependencies, that
  the payload cannot escape the package (no absolute or traversing paths, no
  links out of it, root-owned, nothing group- or world-writable), the scripts,
  the checksums, the processor, the catalog and every installed file
  (`verify_layout.py`); for the stable package it also runs the real
  `Updater.check` and `Updater.install` of `v2.0.0:desktop/updater.py` against it,
  with only the network, the administrator prompt and the package database
  simulated.

## Other processors

Releases are built for x86-64 (amd64) only: the release workflow runs on
GitHub's `ubuntu-24.04` runners, and the Flatpak, the AppImage and the packages
for other distributions are x86-64 too. On another processor, such as an arm64
computer, build the stable package on that computer from the release's tag. The
build needs nothing else: `build_deb.py` builds for the processor
`dpkg --print-architecture` reports and writes it into the preinst, and
`verify_deb.py` checks the program's processor.

```sh
git clone https://github.com/AKolenda/openxplorer.git
cd openxplorer
git checkout v<version>
python3 native/tools/build_deb.py --app-id io.winspace.Development
python3 native/tools/verify_deb.py dist/native/openxplorer_<version>_all.deb
sudo apt install ./dist/native/openxplorer_<version>_all.deb
```

Install the build packages listed under "Local development" in
[CONTRIBUTING.md](../../CONTRIBUTING.md) and the Rust version in
`native/Cargo.toml` first. The package is labelled `all`, as every stable
package is, and its preinst accepts only the processor it was built on.

Such a package cannot install releases: they are x86-64, and their preinst
would refuse it. Its updater therefore still says when a release is newer, but
offers no "Install update" and says to build the new version instead
(`Installation::DebianPackageOnOtherProcessor` in
`crates/ox-core/src/update/installation.rs`). To update, build the new tag the
same way and install it over the old package; settings and user data stay.

## Moving existing users to the native app

The Python app's updater and the native updater (`crates/ox-core/src/update/`)
accept exactly one asset: **`openxplorer_<version>_all.deb`**, published at
`https://github.com/<owner>/openxplorer/releases/download/v<version>/`, from a
non-draft, non-prerelease release tagged `v<version>` with a newer
`MAJOR.MINOR.PATCH` version. Its control fields must be Package `openxplorer`,
Version `<version>` and Architecture `all`. The other assets (preview `.deb`,
RPMs, Arch packages, Flatpak bundles and the source archive) may sit beside it;
the updaters ignore them.

The release that replaces the Python app:

1. Passes `python3 native/parity/check.py --require-replacement --gate replace`.
   The installed app must accept the options the Python app's files and
   updater use: `--restart` (the Python updater runs
   `/usr/bin/openxplorer --restart` after installing), `--filemanager-service`
   (the per-user "Show in folder" files), `--new-window`, `--windows` and
   `--settings` (the desktop entry), and set its program name to the
   application ID so its X11 window class matches `StartupWMClass`.
2. Raises `[workspace.package] version` in `native/Cargo.toml` above the Python
   app's (`build_deb.py` refuses anything else), with the same version in
   `rpm/openxplorer.spec` and `arch/PKGBUILD` and a new `<release>` at the top of
   `data/io.winspace.Development.metainfo.xml`.
3. Builds the stable `.deb` on Ubuntu 24.04 and checks it:

   ```sh
   python3 native/tools/build_deb.py --app-id io.winspace.Development
   python3 native/tools/verify_deb.py dist/native/openxplorer_<version>_all.deb
   python3 native/tools/verify_upgrade.py --python openxplorer_1.1.4_all.deb \
       --stable dist/native/openxplorer_<version>_all.deb \
       --preview dist/native/openxplorer-native_<version>_amd64.deb
   ```

   `verify_upgrade.py` installs real packages into a disposable dpkg root inside
   a read-only bubblewrap sandbox: the Python package then the native one (no
   Python file may remain, `openxplorer` and `winspace` must run the native
   program, the desktop entry must keep every key), the Python package again
   (a rollback restores exactly its files), and the preview beside the Python
   package.
4. Publishes `openxplorer_<version>_all.deb` with its source archive and
   `SHA256SUMS`, never overwriting an existing asset.

**Rollback.** Installing the previous Python package restores it completely:
`sudo apt install --allow-downgrades ./openxplorer_1.1.4_all.deb`. Settings,
pins, the search cache and saved passwords are shared by both apps and stay.

## Flatpak

The manifests build on **GNOME 51**, the newest stable GNOME runtime, whose base
is Freedesktop 26.08, with the `rust-stable` SDK extension. flatpak-builder
builds without network access, so
[`flatpak/cargo-sources.json`](flatpak/cargo-sources.json) lists every crate of
`Cargo.lock` with its checksum; regenerate it after every `Cargo.lock` change
(a test fails until you do):

```sh
python3 native/tools/flatpak_cargo_sources.py
```

Build, install and run it for the current user only (no administrator rights):

```sh
flatpak install --user flathub org.flatpak.Builder org.gnome.Sdk//51 \
    org.freedesktop.Sdk.Extension.rust-stable//26.08
flatpak run org.flatpak.Builder --user --force-clean --repo=repo build \
    native/packaging/flatpak/io.winspace.Development.Native.yml
flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    repo io.winspace.Development.Native.flatpak io.winspace.Development.Native
flatpak install --user io.winspace.Development.Native.flatpak
flatpak run io.winspace.Development.Native
```

### Flatpak permissions

| Permission | Why |
|---|---|
| `--socket=wayland`, `--socket=fallback-x11`, `--share=ipc` | The window: Wayland, and X11 only without Wayland, which needs shared memory to draw at a usable speed. |
| `--device=dri` | GTK 4 renders with the GPU. |
| `--filesystem=host` | A file manager shows, copies and changes the user's files wherever they are: home, other disks under `/media`, `/run/media` and `/mnt`, `/opt`, `/srv`. When the Trash portal refuses an item, as xdg-desktop-portal 1.20.4 to 1.22 do for many ordinary files, the app moves it to the host's Trash itself, as the freedesktop Trash specification describes. |
| `--talk-name=org.gtk.vfs.*`, `--filesystem=xdg-run/gvfsd`, `--filesystem=xdg-run/gvfs` | GVfs: the sandbox's GIO asks the host's GVfs daemons for `smb://`, `mtp://`, `trash:///` and the drive and phone list, reaches their private sockets, and opens files on shares through their FUSE paths. |
| `--talk-name=org.freedesktop.secrets` | Saved SMB passwords live in the desktop's Secret Service under the Python app's schema, so both apps find each other's sign-ins. |
| `--own-name=org.freedesktop.FileManager1` | "Show in folder" (opt-in): after the user turns it on in Settings, the running app answers browsers' and other apps' requests to show a downloaded file in its folder. Flatpak only permits owning the name; the app claims it only while the integration is on. |
| `--talk-name=org.freedesktop.Flatpak` | `flatpak-spawn --host`: Open in Terminal starts the host's terminal, and making OpenXplorer the default file manager (opt-in) runs the host's `xdg-mime`. |
| `--system-talk-name=org.freedesktop.UDisks2` | Format… on a removable drive: the app's Format dialog asks the host's UDisks to unmount, format and mount the drive again. UDisks checks with polkit, which may ask for the user's password. |
| `--talk-name=org.kde.kdeconnect`, `--talk-name=org.gnome.Shell.Extensions.GSConnect` | Send to ▸ a phone: while KDE Connect or GSConnect runs, the app asks it for the paired phones and hands it the files to send; it is never started by asking. |
| `--talk-name=org.kde.kmtpd5` | Opening a phone on KDE Plasma: only one program can use a phone at a time, so when KDE's MTP service has it open the app asks that service to let go, and GVfs then reads the phone. |
| `--share=network` | "Check for updates" asks GitHub whether a newer release exists. Previous Versions asks an SMB server for its snapshots over a connection of the app's own, since GVfs cannot. All other SMB and phone traffic goes through GVfs on the host. |

The desktop portals, which every Flatpak may use, cover opening files with other
applications, moving files to the Trash, notifications and the desktop's dark
style, so none of them needs a permission. A test
(`tools/test_flatpak.py`) keeps this table and the manifest's list equal.

### Differences inside the Flatpak

- Settings, pins and the search cache live in
  `~/.var/app/<id>/`, Flatpak's per-app folders, not in `~/.config/winspace`, so
  the Flatpak does not share them with a distribution package's app. Saved
  passwords are shared through the Secret Service.
- System folders (`/usr`, `/etc`) are the sandbox's own; the host's appear
  under `/run/host` only with the `host-os` and `host-etc` permissions, which
  the manifest does not request.
- "Show in folder" works while OpenXplorer runs, and after login if the desktop
  allows it. A Flatpak may not install the per-user D-Bus service file and
  autostart entry the host package writes, so turning it on writes only an
  opt-in record in the app's settings folder, claims
  `org.freedesktop.FileManager1` (the permission above), and asks the
  Background portal (`org.freedesktop.portal.Background`) to start the app at
  login without a window. When the desktop refuses or has no Background
  portal, a message says that Show in folder answers only while OpenXplorer
  runs. Nothing starts the app on demand when a request arrives
  (`crates/ox-core/src/integration/reveal.rs`,
  `crates/ox-core/src/integration/background_portal.rs`).
- Updates come from Flatpak (GNOME Software or `flatpak update`); the app
  never installs one itself.
- "Apps' Open and Save dialogs" is unavailable: choosing a portal backend
  means writing the host's portal configuration and installing a host
  `.portal` file, which a sandbox cannot do.
- The System theme follows the desktop's light or dark style through the
  Settings portal (`org.freedesktop.appearance` `color-scheme`), not GNOME's
  `org.gnome.desktop.interface` keys: the runtime ships that schema too, but
  the sandbox cannot read the host's values, so it holds only defaults
  (`crates/ox-app/src/theme/system.rs`). With `color-scheme` at "default",
  the app looks for "dark" in the GTK theme's name, as the host package
  does; GNOME-based portals serve it (`org.gnome.desktop.interface`
  `gtk-theme`). Where the portal has neither, the Flatpak keeps GTK's own
  preference.

### Flatpak repository

Each release's Flatpak is published in a signed Flatpak repository,
`https://flatpak.openxplorer.app/repo/`, so users install it once from
[`openxplorer.flatpakref`](../../apps/web/public/openxplorer.flatpakref)
(on the website, `https://openxplorer.app/openxplorer.flatpakref`) and get
every later release through `flatpak update`, GNOME Software or KDE Discover.
`docs/installation.md` ("Install the Flatpak") is the user's side.

- [`.github/workflows/flatpak-repo.yml`](../../.github/workflows/flatpak-repo.yml)
  runs after each run of the release workflow on main. When that run
  published a release, it imports the release's
  `io.winspace.Development.flatpak` into a new repository
  (`flatpak build-import-bundle`), signs it and writes its summary and
  AppStream branch (`flatpak build-update-repo`), checks that Flatpak lists
  the app with the trusted key, and deploys it to GitHub Pages, whose custom
  domain is `flatpak.openxplorer.app`. The repository holds only the newest
  release, which is all `flatpak update` needs. Run it by hand
  (workflow_dispatch) to publish again; on a branch, or with publish off, it
  signs with a throwaway key and publishes nothing.
- The signing key is the OpenXplorer Flatpak repository key, fingerprint
  `4483F86DFCF321FDD1753FEFB6B1B6ABF57D00E2`. Its public half is
  [`flatpak/openxplorer-repo.gpg`](flatpak/openxplorer-repo.gpg), embedded
  (base64) as `GPGKey` in `openxplorer.flatpakref` and
  `openxplorer.flatpakrepo`; the workflow refuses a secret key with another
  fingerprint. The private key is the `FLATPAK_GPG_PRIVATE_KEY` secret of the
  `github-pages` environment, which only main may use. A new key needs new
  `GPGKey` lines and makes every user add the remote again.
- The runtime, `org.gnome.Platform//51`, comes from Flathub: the
  `.flatpakref` names Flathub as its `RuntimeRepo`.
- A bundle installed from a GitHub release has no remote and never updates;
  its users install from the `.flatpakref` once (same ID, so settings stay).

### Publishing on Flathub

The app is ready to be built for Flathub under its own ID,
`app.openxplorer.OpenXplorer`. The submission itself, and the manifest in it,
must be written by a person (below).

**The ID.** Flathub takes only an ID whose domain the project controls.
`winspace.io` does not resolve, so `io.winspace.Development` cannot go there;
`openxplorer.app` is the project's. Flathub gets a channel of its own instead
of a rename, because the old ID is a compatibility contract (AGENTS.md): the
packages, the release's bundle and `flatpak.openxplorer.app` keep it, and
nobody's installed app changes. The two Flatpaks are separate apps to Flatpak.
Each keeps its own settings in `~/.var/app/<id>/`; saved SMB passwords are
shared through the Secret Service.

**What the channel changes.** Building with
`OX_APP_ID=app.openxplorer.OpenXplorer` sets the bus name, window class and
desktop ID (`crates/ox-app/build.rs`). `package_data.py --app-id
app.openxplorer.OpenXplorer --layout flatpak` installs the stable desktop
entry and metainfo with the ID replaced, so release notes are written once;
no other layout accepts the ID. That build never checks GitHub for a release
on its own, because Flathub updates it and publishes later than GitHub; the
user can still check in Settings › About.

**Flathub's generative AI policy**
(https://docs.flathub.org/docs/for-app-authors/requirements#generative-ai-policy):

- The manifest must contain nothing AI-generated or AI-assisted. The manifests
  in `flatpak/` do not qualify, so do not copy them or their comments; there is
  no Flathub manifest in this repository for that reason.
- AI tools must not open the pull request or write its commit messages,
  description or replies. The text of this file does not qualify either: use
  it for facts and explain them in your own words.
- AI-generated code, documentation, translations and packaging in the app must
  be disclosed, with the parts and the approximate extent. Reviewers may
  reject the app for it.

**Facts the submission needs:**

- The channel exists from the first release after 2.1.10. An older tag's
  build stops at the unknown ID.
- Flathub builds from the release's git tag and commit, not from a local
  folder, and without network access. The crate sources are generated from
  that tag's `native/Cargo.lock`.
- `appstreamcli validate` accepts the installed metainfo, and its screenshots
  are served from `openxplorer.app`.
- Flathub's linter (`manifest`, `builddir` and `repo`) reports no error for a
  build with these permissions, only the warning
  `finish-args-flatpak-spawn-access`, for `org.freedesktop.Flatpak` (below).
- Flathub also builds for aarch64 unless told not to. Releases are built and
  tested on x86-64 only.
- Flathub reviews file managers strictly and takes one only from its own
  developers.

**After Flathub accepts the app,** its developer portal gives a token to serve
at `https://openxplorer.app/.well-known/org.flathub.VerifiedApps.txt`
(`apps/web/public/.well-known/`), which marks the app as verified.

#### Why each permission is needed

- `--socket=wayland`, `--socket=fallback-x11`, `--share=ipc`,
  `--device=dri`: the standard set for a GTK 4 window drawn with the GPU.
- `--filesystem=host`: OpenXplorer is a file manager. Users browse, copy,
  rename and delete files anywhere they have access, including other disks
  under `/media`, `/run/media` and `/mnt`, `/opt` and `/srv`; the file
  chooser portal cannot give a file manager its folders one at a time.
  `host-os` and `host-etc` are not requested.
- `--talk-name=org.gtk.vfs.*`, `--filesystem=xdg-run/gvfsd`,
  `--filesystem=xdg-run/gvfs`: SMB shares, phones (MTP), cameras (PTP), the
  Trash and the drive list come from the host's GVfs: GIO inside the
  sandbox needs the daemons' D-Bus names, their private sockets and their
  FUSE paths.
- `--talk-name=org.freedesktop.secrets`: SMB passwords the user asks to
  remember are stored in the Secret Service, under the schema the 1.x app
  used, so both find the same saved sign-ins.
- `--own-name=org.freedesktop.FileManager1`: the opt-in "Show in folder"
  integration. After the user turns it on in Settings, browsers' "Show in
  folder" requests reach OpenXplorer, as they reach Nautilus or Dolphin. The
  app claims the name only while the integration is on.
- `--talk-name=org.freedesktop.Flatpak`: `flatpak-spawn --host` for two
  explicit user actions: Open in Terminal starts the host's terminal in the
  current folder, and "Make OpenXplorer the default file manager" (opt-in)
  runs the host's `xdg-mime`, since the default applications are the host's.
- `--system-talk-name=org.freedesktop.UDisks2`: Format… on a removable
  drive. The app's own Format dialog asks the host's UDisks service to
  unmount the drive, make the new file system and mount it again, as GNOME
  Disks does; UDisks checks every request with polkit, which may ask for the
  user's password.
- `--talk-name=org.kde.kdeconnect`,
  `--talk-name=org.gnome.Shell.Extensions.GSConnect`: Send to ▸ a phone.
  While KDE Connect or GSConnect runs, the app asks it for the paired,
  connected phones and hands it the files to send, which it sends and shows
  in its own notification; the app never starts either service.
- `--talk-name=org.kde.kmtpd5`: opening a phone on KDE Plasma. Only one
  program can use a phone at a time; when KDE's MTP service has it open, the
  app asks that service to let go, unless it is copying files, and the host's
  GVfs then reads the phone.
- `--share=network`: "Check for updates" reads GitHub's public release list to
  say whether a newer version exists; Flatpak installs it. Previous Versions
  asks an SMB server for its snapshots over a connection of the app's own
  (`crates/ox-core/src/network/shadow_copies.rs`), because GVfs cannot send
  that request. All other SMB and phone traffic goes through the host's GVfs.

## AppImage

```sh
python3 native/tools/build_appimage.py --app-id io.winspace.Development
```

builds `dist/native/OpenXplorer-<version>-x86_64.AppImage` (the preview's is
`OpenXplorer-Native-…`). Stable builds also need Ubuntu's `zsync` package.
They embed the GitHub Releases update feed and produce a matching `.AppImage.zsync`
file, which is published alongside the AppImage. Build on Ubuntu 24.04 with
the Debian package's build dependencies. The image needs a C library at
least as new as the one it was built against, so it runs on Ubuntu 24.04
(Zorin OS 18), Debian 13 and newer distributions. Debian 12 users can use the
Flatpak.

`package_data.py` installs the app's files into an AppDir with the
`appimage` layout (`/usr/bin` and `/usr/share` inside the image, no
helpers), [linuxdeploy](https://github.com/linuxdeploy/linuxdeploy) copies in
the libraries the program links and points its RUNPATH at them, and
[appimagetool](https://github.com/AppImage/appimagetool) packs the folder
behind the static [type 2 runtime](https://github.com/AppImage/type2-runtime),
which needs no libfuse on the host. The script downloads the three tools
once into `~/.cache/openxplorer-appimage-tools` and refuses any whose SHA-256
digest is not the one pinned in it; they run unpacked, so the build works in
a container without FUSE. `verify_layout.py` checks the AppDir as it checks
every other format, and the script then starts the packed image.

- **Bundled and host libraries.** The image bundles GTK 4.14 and the
  libraries it and the app need that a desktop may lack (Pango, Cairo,
  libsoup 3, SQLite and so on), and takes GLib, GIO, gdk-pixbuf and
  GStreamer from the host. GIO loads the host's own modules, GVfs for
  network places and the Recycle Bin, glib-networking for TLS and dconf for
  settings, and gdk-pixbuf and GStreamer load their plug-ins, the codecs
  included; each is built against the host's copy of its library and would
  not load into an older one from the image. Libraries only those link are
  left out too, and the script checks that the program loads every library
  the image bundles.
- **Environment.** `AppRun` ([`appimage/AppRun.in`](appimage/AppRun.in))
  only appends the image's `share` folder to `XDG_DATA_DIRS`, for the app's
  translations and icon and for GTK's settings schemas on a system without
  GTK 4; the host's come first. It sets no `LD_LIBRARY_PATH` and no plug-in
  path, so the programs the app opens files with run as they would from
  any other file manager.
- **Desktop entry.** The image's top-level entry, which tools such as
  Gear Lever and AppImageLauncher copy into the app menu, has no `TryExec`:
  the command is not on `PATH`. The entry in `usr/share/applications` keeps
  it, so the app's own GIO never offers that entry, which could not start.

### Differences in the AppImage

The AppImage runs on the host but installs nothing there, and its program
disappears when the image is unmounted
(`ox_core::integration::running_from_appimage`):

- Settings › Default apps says to install the distribution package or the
  Flatpak to make OpenXplorer the default, and Make default, its options,
  Show in folder's Enable, Use OpenXplorer for ZIPs, Super+E on KDE Plasma
  and Apps' Open and Save dialogs are disabled. Each points the desktop at
  an installed desktop entry, D-Bus service, `.portal` file or
  `/usr/bin/winspace`, none of which the image provides.
- Deleting a whole folder under `admin://` is refused, as in the Flatpak:
  there is no permanent-delete helper for `pkexec` to start.
- The app never updates itself: Check for updates says to download the new
  release from GitHub.
- Settings live in `~/.config/winspace`, as for the distribution packages,
  so the AppImage and an installed package share them.

## RPM

```sh
python3 native/tools/source_archive.py --vendor --output-directory ~/rpmbuild/SOURCES
rpmbuild -bb native/packaging/rpm/openxplorer.spec
rpmbuild -bb --define 'app_id io.winspace.Development' native/packaging/rpm/openxplorer.spec
```

The spec builds offline from `openxplorer-<version>.tar.gz` (the committed
sources) and `openxplorer-<version>-vendor.tar.gz` (every crate, from
`cargo vendor`), with the distribution's own Rust. It works on Fedora and
openSUSE; the GVfs backend names differ and are chosen with `%{suse_version}`.
Fedora tags the release with its version (`.fc44`); openSUSE sets no tag, so
`ci/build-package.sh` passes the distribution's ID (`.opensuse_tumbleweed`)
and the two RPMs of a release have different names.

## Arch package

```sh
python3 native/tools/source_archive.py --output-directory build
cp native/packaging/arch/PKGBUILD build/ && cd build && makepkg
```

Set `_app_id=io.winspace.Development` for the stable app. The PKGBUILD follows
the Arch Rust package guidelines: `cargo fetch` in `prepare()`, then a frozen
offline build.

## Continuous integration

[`.github/workflows/native-checks.yml`](../../.github/workflows/native-checks.yml)
runs the check driver (`tools/check.py`) once on each of Ubuntu 24.04, Debian
13, Fedora, openSUSE Tumbleweed and Arch Linux, against the distribution's own
GTK, GLib and GVfs.
[`.github/workflows/native-distros.yml`](../../.github/workflows/native-distros.yml),
started by hand, builds and verifies the preview package of each
distribution's format in its container and publishes it as an artifact; one
more Ubuntu 24.04 leg builds the preview AppImage, and a separate job builds
the Flatpak bundle. The scripts in [`ci/`](ci/) are its steps:
`prepare-container.sh` installs the distribution's packages and adds the
unprivileged user the checks run as, `install-rust.sh` installs Rust 1.95.0
(the minimum supported version) and stable, `run-checks.sh` runs the driver
and `build-package.sh` builds and verifies the package.

The `native-package` job of
[`.github/workflows/checks.yml`](../../.github/workflows/checks.yml) runs the
same steps for the release after a merge to `main` that changes the version
or a file the packaging reads, building the stable app:
the `.deb` on Ubuntu 24.04, an RPM on Fedora and on openSUSE Tumbleweed, and
the Arch package, and the AppImage on Ubuntu 24.04; `native-flatpak` builds
the stable Flatpak bundle. The release waits for `native-checks.yml`, called
for the same commit. It needs the checks of Ubuntu and Debian, the `.deb`
(the 1.1.x updater installs it) and the Flatpak. An RPM, Arch or AppImage
build that fails, or the checks of Fedora, openSUSE or Arch, are marked as
allowed to fail, so the release goes ahead without that package, and `tools/release.py --packages` stages and
checksums the packages that were built.
