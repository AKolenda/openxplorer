# SPDX-License-Identifier: AGPL-3.0-only
# The RPM of the native app for Fedora and openSUSE. It builds the preview
# (openxplorer-native) unless rpmbuild is given
#   --define 'app_id io.winspace.Development'
# for the stable app, which the release replacing the Python app ships as
# openxplorer. The sources are the two archives native/tools/source_archive.py
# --vendor writes, so the build never uses the network.
# native/packaging/README.md explains the dependency grouping.

%{!?app_id: %global app_id io.winspace.Development.Native}
%if "%{app_id}" == "io.winspace.Development"
%global package_name openxplorer
%global summary_text Explorer-style local and SMB file manager
%else
%global package_name openxplorer-native
%global summary_text Preview of the native OpenXplorer file manager
%endif

# Cargo's release profile has no debug information, so there is nothing for
# a debuginfo package to hold.
%global debug_package %{nil}

Name:           %{package_name}
Version:        2.1.13
Release:        1%{?dist}
Summary:        %{summary_text}
# The program is AGPL-3.0-only; the Rust crates compiled into it are MIT,
# Apache-2.0 or both, and BSD-2-Clause for the EXIF reader (kamadak-exif
# and mutate_once), and their licences are installed beside it
# (rust-crates/INDEX.txt).
License:        AGPL-3.0-only AND MIT AND Apache-2.0 AND BSD-2-Clause
URL:            https://openxplorer.app
Source0:        openxplorer-%{version}.tar.gz
Source1:        openxplorer-%{version}-vendor.tar.gz

BuildRequires:  cargo >= 1.95
BuildRequires:  rust >= 1.95
BuildRequires:  pkgconfig(gtk4) >= 4.14
BuildRequires:  pkgconfig(sqlite3)
BuildRequires:  pkgconfig(libsoup-3.0)
BuildRequires:  pkgconfig(gstreamer-pbutils-1.0)
BuildRequires:  /usr/bin/glib-compile-resources
BuildRequires:  python3
BuildRequires:  /usr/bin/desktop-file-validate
BuildRequires:  /usr/bin/appstreamcli

# The linked libraries are found by RPM from the program itself.
Requires:       hicolor-icon-theme
# Document previews. Fedora and openSUSE package the PDF tools differently.
Recommends:     /usr/bin/bwrap
Recommends:     /usr/bin/pdftoppm
Suggests:       libreoffice-writer
Suggests:       libreoffice-calc
Suggests:       libreoffice-impress
# GVfs: SMB shares, phones, the Recycle Bin and the drive list.
Recommends:     gvfs
Recommends:     gvfs-fuse
%if 0%{?suse_version}
# openSUSE splits the SMB backend out of gvfs-backends.
Recommends:     gvfs-backends
Recommends:     gvfs-backend-samba
%else
Recommends:     gvfs-smb
Recommends:     gvfs-mtp
%endif
# GStreamer's base plug-ins, which read videos and audio files for the
# Details tab of Properties.
%if 0%{?suse_version}
Recommends:     gstreamer-plugins-base
Recommends:     gstreamer-plugins-good
%else
Recommends:     gstreamer1-plugins-base
Recommends:     gstreamer1-plugins-good
%endif
# The Secret Service that remembers SMB passwords.
Recommends:     gnome-keyring
# xdg-mime, which makes OpenXplorer the default file manager on request.
Recommends:     xdg-utils
# Open in archive manager.
Recommends:     file-roller
# The Email portal backend that Share uses on GNOME; KDE Plasma's own
# portal backend has Email too.
Recommends:     xdg-desktop-portal-gtk
# pkexec, which asks for the administrator before the permanent-delete
# helper deletes a whole folder under admin://.
Recommends:     polkit
%if "%{app_id}" == "io.winspace.Development"
# mount.cifs, which the persistent SMB mount helper's units run.
Recommends:     cifs-utils
%endif

%description
A file manager with the look of Windows 11 File Explorer, drawn with native
GTK 4 widgets: tabs, a resizable sidebar, SMB shares and phones through GVfs,
indexed filename search and ZIP browsing. Installing it changes no default
applications, mounts or user data.

%prep
%autosetup -n openxplorer-%{version} -a 1
# Cargo takes every crate from the vendored folder instead of crates.io.
mkdir -p .cargo
cat > .cargo/config.toml <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
EOF

%build
export OX_APP_ID=%{app_id}
cargo build --release --locked --offline --manifest-path native/Cargo.toml \
    --package ox-app --bin openxplorer-native \
    --package ox-core --bin openxplorer-mount-share \
    --package ox-core --bin openxplorer-admin-delete

%install
# The shared install layout of every package format (native/tools/package_data.py).
python3 native/tools/package_data.py --app-id %{app_id} --layout fhs \
    --program native/target/release/openxplorer-native \
    --mount-helper native/target/release/openxplorer-mount-share \
    --admin-delete native/target/release/openxplorer-admin-delete --destdir %{buildroot}

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/%{app_id}.desktop
appstreamcli validate --no-net %{buildroot}%{_datadir}/metainfo/%{app_id}.metainfo.xml

%files
%{_bindir}/%{name}
%{_datadir}/applications/%{app_id}.desktop
%{_datadir}/metainfo/%{app_id}.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg
%{_datadir}/dbus-1/services/%{app_id}.service
%{_datadir}/xdg-desktop-portal/portals/%{app_id}.portal
# Sets GTK_USE_PORTAL=1 at login while the user's opt-in mark is there;
# removing the package removes it, and with it the variable.
/usr/lib/systemd/user-environment-generators/60-%{name}-file-dialogs
# Each channel's catalogue is named after its package (the gettext
# domain), so the preview and the stable app own one file each.
%{_datadir}/locale/de/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/es/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/fr/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/it/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/ja/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/ko/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/nl/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/pl/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/pt_BR/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/ru/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/tr/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/uk/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/zh_CN/LC_MESSAGES/%{name}.mo
%{_datadir}/locale/zh_TW/LC_MESSAGES/%{name}.mo
%{_datadir}/licenses/%{name}/
# The permanent-delete helper and the polkit action pkexec checks before
# running it. The helper is not a command: it stays out of %{_bindir}.
%{_libexecdir}/%{name}/
%{_datadir}/polkit-1/actions/%{app_id}.policy
%if "%{app_id}" == "io.winspace.Development"
# The Python package's command names and the persistent SMB mount helper.
%{_bindir}/winspace
%{_bindir}/openxplorer-mount-share
%{_bindir}/winspace-mount-share
%endif

%changelog
* Sat Jan 02 2027 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.13-1
- Start PDF previews sooner and reuse first pages of unchanged documents on network shares.
- Match the title bar buttons in file operation windows to those in the main window.

* Fri Jan 01 2027 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.12-1
- Preview PDFs and office documents in Details and open the full right-click menu by default.
- Offer Pure Windows mode on first launch and scroll by whole rows with the mouse wheel.
- Keep folders responsive when a network share stops answering.
- Protect files during moves, deletes, replacements, renames and archive edits.

* Mon Dec 28 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.11-1
- Undo a move or copy correctly when items replaced each other, and ask about names taken meanwhile.
- Fix a crash when a drag starts on a tooltip.
- Open files and folders whose names are not UTF-8 or hold a line break.
- Show pictures inside ZIP files as thumbnails and previews.
- Show Settings in the browsing window.

* Wed Dec 23 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.10-1
- Show a folder's new view when it is opened again before the view is saved.
- Complete the Polish translation.

* Wed Dec 23 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.9-1
- Offer no x86-64 update to a Debian package built for another processor.
- Complete the Polish translation of the archive password and startup options.

* Wed Dec 23 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.8-1
- Speed up local folders, file operations, search and SMB shares.
- Stay in memory for 30 minutes after the last window closes.
- Protect new ZIP and 7z archives with a password.
- Always open a window when OpenXplorer is already running.

* Sun Dec 20 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.7-1
- Adjust parallel copies of small files on SMB shares to server throughput.
- Prepare selected paths on Copy and reduce memory use for large folders.

* Sun Dec 20 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.6-1
- Preload the first rows of a hovered folder and reuse file information
  when preparing to copy a folder.
- Show pictures from SMB shares in the Details and Preview panes.

* Wed Dec 16 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.5-1
- Keep the progress window moving through large copies and pastes with
  name conflicts, open MATE Terminal, and complete the Spanish translation.
- Offer Open with on a folder with the Linux file managers' commands.

* Tue Dec 15 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.4-1
- Remove deleted search results at once, search unindexed SMB subfolders,
  trash local files with very long names, fix a crash after clicking in Large
  icons before they were laid out, and drop the scrolled-edge glow.
- Add a Windows 10 right-click menu look, icon grid spacing, .directory
  folder icons and a double-click on empty space setting.

* Fri Dec 11 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.3-1
- Restore file creation on SMB shares, preserve local paths for media
  players, fix network drive listings, descending sort and Back navigation.
- Add optional tab and disconnect settings and AppImage delta updates.

* Fri Dec 11 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.2-1
- OpenXplorer 2.1.2: faster Details rows and tab switching, resizable
  Details and Preview panes, local Flatpak Recycle Bin fallback, Recent sorted
  newest first, folder shortcut sorting and suffix settings, and complete
  Simplified Chinese translation.

* Wed Dec 09 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.1-1
- OpenXplorer 2.1.1: JSON the app reads, such as the update server's answer,
  can no longer crash it by nesting too deeply; serde_json is updated to
  1.0.157 for RUSTSEC-2026-0649, -0650 and -0659.

* Tue Dec 08 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.1.0-1
- OpenXplorer 2.1.0: Space previews a file, a command palette, custom keyboard
  shortcuts, nine Settings pages, RAR and ISO browsing, editing inside ZIP,
  TAR and 7z archives, bulk rename, colour tags, Git status, Analyze disk
  usage, folder organizer rules, named tab sessions, verified, limited,
  resumable and parallel copies, 13 new interface languages and an
  AppImage.

* Tue Dec 08 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.31-1
- OpenXplorer 2.0.31: a search of an indexed folder shows each match once;
  a file whose name holds brackets, commas or apostrophes was listed twice.

* Mon Dec 07 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.30-1
- OpenXplorer 2.0.30: permanently deleting a folder counts down the items
  inside it instead of standing at 0%; kernel CIFS mounts are listed under
  This PC again; a selection band in Details selects only the rows it
  touches; a program or AppImage you may execute asks whether to run it
  instead of offering Open with; files can be sent to a phone paired with
  KDE Connect or GSConnect; and menus open at once by default, with Windows
  11's compact and Compress to menus.

* Fri Dec 04 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.29-1
- OpenXplorer 2.0.29: "Behave like Windows Explorer" is now Pure Windows
  mode, sets every setting that has a Windows value and can leave out the
  menu commands, keyboard shortcuts, View and Sort items and window extras
  Windows doesn't have; New folder with selection and Add action... sit
  behind a setting; the navigation pane expands as a tree, This PC offers
  every view, Home has Filter, windows are titled with a hyphen, the first
  window no longer waits for the volume monitor, and submenus work on
  Hyprland.

* Tue Dec 01 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.28-1
- OpenXplorer 2.0.28: a stalled clipboard transfer is closed after 5 seconds,
  so a GNOME Wayland desktop waits at most that long instead of freezing; the
  room between and under icons is the folder's blank space, as in Windows;
  long names in the icon views stop at two lines; document thumbnails carry
  the icon of the app that opens them; opening an item with an app shows no
  message; and New folder with selection, Sharper text and custom Service
  actions are new.

* Sun Nov 29 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.27-1
- OpenXplorer 2.0.27: pictures and videos on network shares show thumbnails
  by default, as in Windows, and videos keep theirs whatever their size; moves
  across drives keep their originals more safely, icon files are checked more
  strictly, and grouped List, sessions, the clipboard and screen reader support
  get many smaller fixes.

* Wed Nov 25 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.26-1
- OpenXplorer 2.0.26: a single click can open items, "Open in Terminal" opens
  the desktop's own terminal (Ghostty and xdg-terminal-exec included), the
  System theme follows dark KDE, Cinnamon, Xfce and MATE desktops, and many
  fixes make copying, menus, views, the address bar, errors, accessibility
  and drives work as in Windows 11 File Explorer.

* Tue Nov 24 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.25-1
- OpenXplorer 2.0.25: Google Drive and OneDrive accounts from GNOME Online
  Accounts show as drives and can be browsed and copied from, read-only for
  now, and the system's window title bar can be used instead of the app's.

* Mon Nov 23 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.24-1
- OpenXplorer 2.0.24: an item's Properties window can be made larger,
  and releases are published in a signed Flatpak repository.

* Sat Nov 21 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.23-1
- OpenXplorer 2.0.23: Previous Versions lists an SMB server's snapshots,
  Details view marks the sorted column, and an app's Open or Save dialog
  moves on its own on GNOME.

* Sat Nov 21 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.22-1
- OpenXplorer 2.0.22: previews play and pictures decode in separate
  processes, so no file can close or freeze the window; fixes to the
  address bar, Extract all, large text, This PC, menus and screen readers.

* Thu Nov 19 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.21-1
- OpenXplorer 2.0.21: choose the icon of folders, ZIP archives, each file
  type and file name endings in Settings > Appearance > File icons.

* Wed Nov 18 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.20-1
- OpenXplorer 2.0.20: 7z archives open like folders, submenus open on
  hover, overwrite on Replace when chosen, Properties without hidden extensions, scrolling tab arrows,
  RTF previews, large-text column widths and screen-reader names.

* Tue Nov 17 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.19-1
- OpenXplorer 2.0.19: Gallery as in Windows 11, Windows search syntax,
  responsive folders of 100,000 items, a fast Recycle Bin, type icons in
  network folders by default, ZIP passwords, ZIP64 and 7z archives,
  reworked Properties and Folder Options, and keyboard fixes.

* Mon Nov 16 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.18-1
- OpenXplorer 2.0.18: thumbnails in network folders by default, one-click
  switching between command bar menus, the keyboard menu at the focused
  item, No ending a rename, Ctrl+A selecting only the name being renamed,
  and duplicated tabs next to the original.

* Tue Nov 10 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.17-1
- OpenXplorer 2.0.17: TAR archives browsed like folders and made from
  Compress to, resizing from inside a window's edges, resize cursors on
  Wayland without the desktop's cursor theme, Windows 11's message boxes,
  column menu and Choose Details, and its Shift+F10, Ctrl+T, Ctrl+W and
  Esc keys. Windows 11's Home page, tab menu and navigation pane are
  opt-in settings.

* Mon Nov 09 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.16-1
- OpenXplorer 2.0.16: Windows 11's search layout, file contents in the
  Preview pane, pastes that keep going past an unreadable item, Windows
  11's Compact view and group headings, more of its keyboard shortcuts,
  a tab menu from the keyboard, and an Open and Save dialog that keeps
  its size. (The password-free update helper is only in the Debian
  package.)

* Sun Nov 08 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.15-1
- OpenXplorer 2.0.15: Windows 11's layout for the command bar, right-click
  menus with labeled buttons, address bar suggestions, views, This PC,
  Properties, dialogs and progress window, Continue as administrator when
  an operation is denied, sandboxed desktop thumbnailers, pictures pasted
  as files, and no blank file list after a slow share opens.

* Thu Nov 05 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.14-1
- OpenXplorer 2.0.14: a notice when a new release is out, administrator
  folder deletes through a pinned walk, and no crash when a tab is dragged
  out on Wayland.

* Tue Nov 03 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.13-1
- OpenXplorer 2.0.13: administrator folder deletes are also refused on
  drives an ordinary user can mount or plug in.

* Tue Nov 03 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.12-1
- OpenXplorer 2.0.12: a Windows-style progress window, Windows 11's
  Properties windows, renaming several items at once, faster search, and
  administrator folder deletes refused when other accounts can change them.

* Mon Nov 02 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.11-1
- OpenXplorer 2.0.11: shown search results no longer refresh while the
  search cache changes, so a selected result stays selected.

* Fri Oct 30 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.10-1
- OpenXplorer 2.0.10: a Simplified Chinese translation, used when the
  desktop's language is Chinese.

* Thu Oct 29 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.9-1
- OpenXplorer 2.0.9: a name being renamed in place stays open through its
  own right-click menu, item check boxes are off by default, and a search
  word found only in the extension no longer matches.

* Fri Oct 23 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.8-1
- OpenXplorer 2.0.8: Folder Options, Explorer's Ctrl+E, Ctrl+D, F11 and
  Alt+P, a Share button that emails the selected files, Delete to the
  Recycle Bin wherever it works, no message after a file operation that
  succeeds or is cancelled, as in Windows Explorer (failures are still
  reported), and fixes for menus, dialogs, rename and copy errors.

* Fri Oct 23 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.7-1
- OpenXplorer 2.0.7: other apps' Open and Save dialogs, GTK 3 apps'
  included, as part of Make OpenXplorer default, OpenXplorer's own Format
  dialog for removable drives, faster deletes on shares, and fixes for moves
  between drives, Undo, server sign-out and stale search results.

* Tue Oct 13 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.6-1
- OpenXplorer 2.0.6: Brave's downloads, Save as PDF and uploads through
  OpenXplorer's Open and Save dialogs, an option for Brave to ask where to
  save each download, item check boxes shown on hover only while Ctrl is
  held (by default), and memory limits for archives, drags and search.

* Mon Oct 12 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.5-1
- OpenXplorer 2.0.5: copies, drags and new folders that work as in Windows
  Explorer, Size on disk in Properties, a warning before a rename changes an
  extension, Super+E on KDE Plasma and fixes for empty and read-only folders.

* Fri Oct 09 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.4-1
- OpenXplorer 2.0.4: item check boxes as in Windows 11, a redesigned
  Settings page, Open and Save dialogs that no longer wait on shares, and
  a fix for programs run by a drop on Windows drives (GHSA-9x68-px3w-xgg8).

* Tue Oct 06 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.3-1
- OpenXplorer 2.0.3: Group by as in Windows Explorer, safer copies and
  archives, read-only and disconnected drives, and steadier Open and Save
  dialogs.

* Sun Oct 04 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.2-1
- OpenXplorer 2.0.2: ZIPs open like folders, Extract all and the Open and
  Save dialogs work as in Windows, Compact view and collapsible sidebar
  sections.

* Fri Oct 02 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.1-1
- OpenXplorer 2.0.1: split panes, Compact view, folder tree, thumbnails,
  transfer jobs, more network protocols and optional file dialogs.

* Mon Sep 28 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 2.0.0-1
- OpenXplorer 2.0.0: the native GTK 4 app replaces the Python app.

* Mon Sep 28 2026 OpenXplorer contributors <openxplorer@users.noreply.github.com> - 0.1.0-1
- First packaged native preview.
