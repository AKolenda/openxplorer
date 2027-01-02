# 2.1.13 — 2027-01-02

PDF previews start sooner when you select a file. On a network share, the Details pane can reuse the first page of an unchanged PDF or Office document when you return to it. Preview and Quick Preview show the first PDF page while the next pages load.

## What's Changed
* [Speed up PDF previews and fix two timing failures in the Arch Linux checks](https://github.com/AKolenda/openxplorer/pull/809)
* [Match the file operation window's title bar buttons to the main window](https://github.com/AKolenda/openxplorer/pull/808)

## Packages
Choose a package from the release assets below. Availability varies by distribution.

| Package | For |
| --- | --- |
| `openxplorer_2.1.13_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.13-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.13-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.1.13-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.13-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `OpenXplorer-2.1.13-x86_64.AppImage.zsync` | Delta updates for compatible AppImage managers |
| `openxplorer-2.1.13-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of the published packages and source archive |

**[Full changelog](https://github.com/AKolenda/openxplorer/compare/v2.1.12...v2.1.13)**

# 2.1.12 — 2027-01-01

Select a PDF, spreadsheet, document or presentation to see its first page in the Details pane. Right-click now opens the full Windows 10 menu by default. You can still choose the compact menu in Settings. The first time you start OpenXplorer, you can choose Pure Windows mode.

Large folders, searches and file operations stay responsive when a network share stops answering. When a copy or extraction finishes, it leaves your newer selection alone. Delete and Replace check that the files are still the ones you confirmed.

## What's Changed
* [Preview PDF, Excel, Word, PowerPoint and OpenDocument files in Details](https://github.com/AKolenda/openxplorer/pull/806)
* [Choose Pure Windows mode on first launch](https://github.com/AKolenda/openxplorer/pull/803) by @addition-official
* [Scroll by whole rows with the mouse wheel](https://github.com/AKolenda/openxplorer/pull/804) by @addition-official
* [Update navigation pane hover, pins and drive menus](https://github.com/AKolenda/openxplorer/pull/805) by @addition-official
* [Keep your selection when a job finishes](https://github.com/AKolenda/openxplorer/pull/798) by @addition-official
* [Check for changed files before deleting or replacing them](https://github.com/AKolenda/openxplorer/pull/797) by @addition-official
* [Protect originals on servers with links, aliases and stale listings](https://github.com/AKolenda/openxplorer/pull/799) by @addition-official
* [Recover interrupted renames](https://github.com/AKolenda/openxplorer/pull/800) by @addition-official
* [Preserve permissions, backups and settings](https://github.com/AKolenda/openxplorer/pull/801) by @addition-official
* [Detect damaged archives and preserve file metadata](https://github.com/AKolenda/openxplorer/pull/802) by @addition-official
* [Keep mounted drives safe during moves](https://github.com/AKolenda/openxplorer/pull/785)
* [Open folders](https://github.com/AKolenda/openxplorer/pull/784), [search](https://github.com/AKolenda/openxplorer/pull/791) and [copy files](https://github.com/AKolenda/openxplorer/pull/792) when a share is unavailable
* [Reduce work when opening a saved folder view](https://github.com/AKolenda/openxplorer/pull/777)
* [Open phones on KDE Plasma](https://github.com/AKolenda/openxplorer/pull/696)
* [Update the libraries used to communicate over D-Bus](https://github.com/AKolenda/openxplorer/pull/776)

## Packages
Choose a package from the release assets below. Availability varies by distribution.

| Package | For |
| --- | --- |
| `openxplorer_2.1.12_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.12-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.12-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.1.12-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.12-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `OpenXplorer-2.1.12-x86_64.AppImage.zsync` | Delta updates for compatible AppImage managers |
| `openxplorer-2.1.12-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of the published packages and source archive |

**[Full changelog](https://github.com/AKolenda/openxplorer/compare/v2.1.11...v2.1.12)**

# 2.1.11 — 2026-12-28

Undo is safer: after a move or copy in which files replaced each other, it puts each file back where it came from, or says why it can't. If a name is taken while a copy or move runs, OpenXplorer now asks about it instead of skipping the item. Dragging a file right after a tooltip showed no longer crashes the app, and files whose names contain unreadable characters now open. Pictures inside a ZIP file show as thumbnails and previews. Settings now opens in the browsing window, with Back, Forward, the address bar and the search box.

Settings keeps the navigation row: Back and Forward step through its pages, you can type an address such as `Settings/Appearance`, and the search box at the top right searches the settings.

The app's connection to your keyring also gets a security fix: a malformed message could cut it off.

## What's Changed
* [Show Settings in the browsing window](https://github.com/AKolenda/openxplorer/pull/665) by @addition-official
* [Ask, tell and clean up honestly when a copy or move meets trouble](https://github.com/AKolenda/openxplorer/pull/663) by @addition-official
* [Fix a crash when a drag starts on a tooltip](https://github.com/AKolenda/openxplorer/pull/649) by @addition-official
* [Open, search and start with names that are not UTF-8 or hold a line break](https://github.com/AKolenda/openxplorer/pull/660) by @addition-official
* [Let a click reach the item under a pointer that has not moved](https://github.com/AKolenda/openxplorer/pull/662) by @addition-official
* [Show pictures inside a ZIP as thumbnails and previews](https://github.com/AKolenda/openxplorer/pull/668)
* [Keep a tab's scroll position when you come back to it](https://github.com/AKolenda/openxplorer/pull/670)
* [Keep a ZIP's own comment when something in it is changed](https://github.com/AKolenda/openxplorer/pull/664) by @addition-official
* [Take the cursor out of the search box on a click on Home or in the details pane](https://github.com/AKolenda/openxplorer/pull/648) by @addition-official
* [Say plainly what the GNOME Open/Save dialog setting does](https://github.com/AKolenda/openxplorer/pull/661) by @addition-official
* [Add a separate build for Flathub; existing packages keep their app ID](https://github.com/AKolenda/openxplorer/pull/669)
* [Update the Rust packages, with a security fix for the keyring connection (RUSTSEC-2026-0724)](https://github.com/AKolenda/openxplorer/pull/667)
* [Update the website packages](https://github.com/AKolenda/openxplorer/pull/666)

## Packages
Choose a package from the release assets below. Availability varies by distribution.

| Package | For |
| --- | --- |
| `openxplorer_2.1.11_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.11-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.11-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.1.11-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.11-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `OpenXplorer-2.1.11-x86_64.AppImage.zsync` | Delta updates for compatible AppImage managers |
| `openxplorer-2.1.11-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of the published packages and source archive |

**[Full changelog](https://github.com/AKolenda/openxplorer/compare/v2.1.10...v2.1.11)**

# 2.1.10 — 2026-12-23

A folder now keeps its new view when you open or duplicate it right after changing the view. Before, it could go back to the old view or columns, most likely on a slow disk. The Polish translation is complete.

## What's Changed
* [Show a folder's new view before it is saved](https://github.com/AKolenda/openxplorer/pull/646)
* [Complete the Polish translation](https://github.com/AKolenda/openxplorer/pull/645) by @wojko6

## Packages
Choose a package from the release assets below. Availability varies by distribution.

| Package | For |
| --- | --- |
| `openxplorer_2.1.10_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.10-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.10-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.1.10-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.10-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `OpenXplorer-2.1.10-x86_64.AppImage.zsync` | Delta updates for compatible AppImage managers |
| `openxplorer-2.1.10-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of the published packages and source archive |

**[Full changelog](https://github.com/AKolenda/openxplorer/compare/v2.1.9...v2.1.10)**

# 2.1.9 — 2026-12-23

On an arm64 or other non-x86-64 computer, a Debian package you built yourself no longer offers to install updates made for x86-64. It still tells you when a newer version is out and explains how to build it. The Polish translation now covers the new archive password and startup options.

The releases are still built for x86-64 only. If you install one of them on another processor, the package now tells you to build OpenXplorer on that computer instead of pointing to a Flatpak that does not run there. The new [Other processors](https://github.com/AKolenda/openxplorer/blob/main/native/packaging/README.md#other-processors) guide has the steps. Nothing changes on x86-64 computers.

## What's Changed
* [Offer no x86-64 release to a package built for another processor](https://github.com/AKolenda/openxplorer/pull/642) by @takagen99
* [Translate new archive and startup messages into Polish](https://github.com/AKolenda/openxplorer/pull/643) by @wojko6

## Packages
Choose a package from the release assets below. Availability varies by distribution. This release has no openSUSE RPM: its build did not pass one of the automated checks. On openSUSE, use the Flatpak or stay on 2.1.8.

| Package | For |
| --- | --- |
| `openxplorer_2.1.9_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.9-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.9-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.9-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `OpenXplorer-2.1.9-x86_64.AppImage.zsync` | Delta updates for compatible AppImage managers |
| `openxplorer-2.1.9-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of the published packages and source archive |

**[Full changelog](https://github.com/AKolenda/openxplorer/compare/v2.1.8...v2.1.9)**

# 2.1.8 — 2026-12-23

Local folders, file operations, searches and SMB shares are much faster. Closing the last window now keeps OpenXplorer in memory for 30 minutes, so the next window opens at once; **Settings → General → Start up → Keep OpenXplorer ready** turns that off. New ZIP and 7z archives can be protected with a password, and opening OpenXplorer while it is already running no longer sometimes does nothing.

These are measurements from test machines and a test SMB server with 1 ms of delay. Your times depend on your PC, drive and network.

| | Before | Now |
| --- | --- | --- |
| Download 400 small files you select from a share | 10.0 s | 3.7 s |
| Upload 400 small files you select to a share | 15.9 s | 5.8 s |
| Upload one 500 MB file to a share | 3.7 s | 0.8 s |
| Paste 2,000 local files | 1.0 s | 0.2 s |
| Search 200,000 local files for a rare word | 2.3 s | 0.1 s |
| Open a window again after closing the last one | 190 ms | 50 ms |

While it waits without a window, OpenXplorer uses roughly 40 to 80 MB of memory. Started from a terminal, it still ends with its last window.

**Settings → ZIP & archives → Creating archives** has two new options, both off by default: ask for a password when compressing to ZIP or 7z, and open the Create archive dialog straight from Compress to. OpenXplorer now also opens and extracts password-protected 7z archives and AES-encrypted ZIPs made by other apps. 7z archives that hide their file names are still not supported.

Pure Windows mode now also covers settings added by updates after you turned it on. Settings you changed yourself stay as they are.

## What's Changed
* Faster SMB shares: [copies and browsing](https://github.com/AKolenda/openxplorer/pull/622), [opening folders and links](https://github.com/AKolenda/openxplorer/pull/623), and [uploading, moving and deleting many files](https://github.com/AKolenda/openxplorer/pull/633)
* Faster local files: [copying, moving, deleting and archives](https://github.com/AKolenda/openxplorer/pull/627), [large folders](https://github.com/AKolenda/openxplorer/pull/628), and [everyday folders](https://github.com/AKolenda/openxplorer/pull/637)
* [Faster search and indexing](https://github.com/AKolenda/openxplorer/pull/626)
* [Windows, Settings and menus open sooner](https://github.com/AKolenda/openxplorer/pull/625), and [the app stays ready after its last window closes](https://github.com/AKolenda/openxplorer/pull/635)
* [Protect new ZIP and 7z archives with a password](https://github.com/AKolenda/openxplorer/pull/624)
* [Always open when OpenXplorer is already running](https://github.com/AKolenda/openxplorer/pull/632)
* [Apply Pure Windows mode to settings added later](https://github.com/AKolenda/openxplorer/pull/631)
* [Keep a menu open when it opens again right after a smaller one on X11](https://github.com/AKolenda/openxplorer/pull/629)
* [Show a setting's ⓘ bubble for the keyboard far down the page](https://github.com/AKolenda/openxplorer/pull/638)
* Building from source now needs [Rust 1.95](https://github.com/AKolenda/openxplorer/pull/630), which also updates the 7z reader.

## Packages
Choose a package from the release assets below. Availability varies by distribution.

| Package | For |
| --- | --- |
| `openxplorer_2.1.8_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.8-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.8-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.1.8-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.8-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `OpenXplorer-2.1.8-x86_64.AppImage.zsync` | Delta updates for compatible AppImage managers |
| `openxplorer-2.1.8-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of the published packages and source archive |

**[Full changelog](https://github.com/AKolenda/openxplorer/compare/v2.1.7...v2.1.8)**

# 2.1.7 — 2026-12-20

When you copy a folder with many small files to or from an SMB share, OpenXplorer now adjusts how many files it copies at once. Ctrl+C also prepares the selected paths in the background so Paste can get started sooner.

Eligible SMB copies start with two files at a time and adjust between one and four as the transfer progresses. Large files still copy one at a time. OpenXplorer also uses less memory when listing large folders for a copy.

Ctrl+C prepares up to 1,024 paths totaling at most 256 KiB. It reads no file contents. Larger selections use the usual paste process, and OpenXplorer always checks for name conflicts when you paste.

Replace and Undo now recognize files in paths containing characters such as `:`, `+`, or parentheses, including Windows drive paths on SFTP servers. Large pastes also use an index to match completed copies to the original selection.

## What's Changed
* [Keep file paths consistent when replacing files and merging folders](https://github.com/AKolenda/openxplorer/pull/603)
* Updated [SQLite support](https://github.com/AKolenda/openxplorer/pull/605), [font rendering](https://github.com/AKolenda/openxplorer/pull/606), and [LZMA compression](https://github.com/AKolenda/openxplorer/pull/607) dependencies.
* [Adapt small-file SMB copies and prepare clipboard selections on Copy](https://github.com/AKolenda/openxplorer/pull/617)

## Packages
Choose a package from the release assets below. Availability varies by distribution.

| Package | For |
| --- | --- |
| `openxplorer_2.1.7_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.7-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.7-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.1.7-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.7-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `OpenXplorer-2.1.7-x86_64.AppImage.zsync` | Delta updates for compatible AppImage managers |
| `openxplorer-2.1.7-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of the published packages and source archive |

**[Full changelog](https://github.com/AKolenda/openxplorer/compare/v2.1.6...v2.1.7)**

# 2.1.6 — 2026-12-20

OpenXplorer starts reading a folder when you pause over it, so the first items can appear sooner when you open it. Folder copies reuse file sizes and types from directory listings to reduce repeated lookups. The Details and Preview panes can now show pictures directly from SMB shares when network thumbnails are enabled.

**Preload folders on hover** is on by default under **Settings → Files & folders**. After 100 ms over a folder, OpenXplorer reads up to 64 entries in advance. Each window keeps at most one pending listing and releases it when you move away or after 1.5 seconds. Preloading skips file contents and requires network thumbnails on SMB shares. Pure Windows mode turns it off.

## What's Changed
* [Preload hovered folders, streamline copies and restore SMB image previews](https://github.com/AKolenda/openxplorer/pull/613)
* [Wait for the sidebar row to be ready in the right-click test](https://github.com/AKolenda/openxplorer/pull/604)

## Packages
Choose a package from the release assets below. Availability varies by distribution.

| Package | For |
| --- | --- |
| `openxplorer_2.1.6_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.6-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.6-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.1.6-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.6-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `OpenXplorer-2.1.6-x86_64.AppImage.zsync` | Delta updates for compatible AppImage managers |
| `openxplorer-2.1.6-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of the published packages and source archive |

**[Full changelog](https://github.com/AKolenda/openxplorer/compare/v2.1.5...v2.1.6)**

# 2.1.5 — 2026-12-16

The copy progress window now moves from the start of a paste with name conflicts and through large files, instead of staying at 0% with a speed of 0 bytes per second, including on SMB shares mounted with CIFS. Open in Terminal opens MATE Terminal on Linux Mint MATE and follows MATE's preferred terminal, and the Spanish translation has the 101 messages it was missing. With “Commands from other Linux file managers” turned on in Settings, a folder's right-click menu now offers Open with, as GNOME Files does; it stays off by default and in Pure Windows mode, as Windows 11 has no Open with on a folder.

## What's Changed
* fix(transfers): Keep the progress window moving through large copies and conflicts by @AKolenda in https://github.com/AKolenda/openxplorer/pull/591
* fix(terminal): Open in Terminal in MATE Terminal by @AKolenda in https://github.com/AKolenda/openxplorer/pull/596
* fix(i18n): Translate the 101 missing Spanish messages by @HeyTurcios in https://github.com/AKolenda/openxplorer/pull/589
* feat(menus): Offer Open with on a folder with the Linux file managers' commands by @AKolenda in https://github.com/AKolenda/openxplorer/pull/597
* docs(changelog): List the PRs 2.1.4 shipped after its release PR by @AKolenda in https://github.com/AKolenda/openxplorer/pull/590

## Packages
Choose a package from the release assets below. Availability varies by distribution. The Fedora and Arch packages were added after a successful rebuild.

| Package | For |
| --- | --- |
| `openxplorer_2.1.5_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.5-1.fc45.x86_64.rpm` | Fedora 45 |
| `openxplorer-2.1.5-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.1.5-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.5-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `OpenXplorer-2.1.5-x86_64.AppImage.zsync` | Delta updates for compatible AppImage managers |
| `openxplorer-2.1.5-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of the original assets, excluding the Fedora and Arch packages |

Fedora 45 SHA-256: `5c7c27c6038804b8ba88974c60228e07c444d499cbbfe33a661fbb5f4041ab56`

Arch Linux SHA-256: `db28ff23d7b0f0191a209d2bfc40e47aa64badb35921693e89cee6b41a721384`

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.1.4...v2.1.5

# 2.1.4 — 2026-12-15

Deleting a search result now takes it out of the results at once, and searches find files in SMB subfolders that are not indexed. Local files whose names are too long for GLib now go to the Recycle Bin, scrolled lists no longer show a dark glow at their edges, and a crash that could follow clicking or selecting in Large icons before the icons were laid out is fixed. The Windows 10 · Classic right-click menu now looks like Windows 10's. Three new options in Settings set the icon grid spacing, keep custom folder icons in a folder's .directory file as KDE Dolphin does, and choose what a double-click on empty space does; Pure Windows mode keeps Windows 11's spacing and leaves the other two off.

## What's Changed
* fix(search): Take a deleted result out of the search at once by @AKolenda in https://github.com/AKolenda/openxplorer/pull/578
* fix(search): Find files in unindexed SMB subfolders by @AKolenda in https://github.com/AKolenda/openxplorer/pull/584
* fix(trash): Move files with names too long for GLib to the Recycle Bin by @ivancandelas in https://github.com/AKolenda/openxplorer/pull/576
* fix(views): Draw no glow at a scrolled list's edge by @AKolenda in https://github.com/AKolenda/openxplorer/pull/577
* fix(views): Scroll the icon grid only once it has laid out its tiles by @AKolenda in https://github.com/AKolenda/openxplorer/pull/583
* test(trash): Find a long name in the Trash however GLib stores it by @AKolenda in https://github.com/AKolenda/openxplorer/pull/587
* fix(rename): Wait for an icon view just shown to lay out before renaming by @AKolenda in https://github.com/AKolenda/openxplorer/pull/588
* feat(menus): Draw the Windows 10 right-click menu as Windows 10 does by @AKolenda in https://github.com/AKolenda/openxplorer/pull/581
* feat(views): Add configurable icon grid spacing by @Matt-Adroited in https://github.com/AKolenda/openxplorer/pull/571
* feat(icons): Keep custom folder icons in the folder's .directory file by @AKolenda in https://github.com/AKolenda/openxplorer/pull/579
* feat(views): Add a setting for what a double-click on empty space does by @AKolenda in https://github.com/AKolenda/openxplorer/pull/580
* chore(deps): bump lzma-rust2 from 0.25.0 to 0.26.0 in /native by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/492
* chore(deps): bump serde from 1.0.229 to 1.0.230 in /native by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/567
* chore(deps-dev): bump wrangler from 4.171.1 to 4.172.1 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/570
* chore(deps): bump next from 16.5.0 to 16.5.1 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/569

## Packages
Choose a package from the release assets below. Availability varies by distribution. This release has no openSUSE RPM: the openSUSE package mirror was unavailable when it was built.

| Package | For |
| --- | --- |
| `openxplorer_2.1.4_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.4-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.4-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.4-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `OpenXplorer-2.1.4-x86_64.AppImage.zsync` | Delta updates for compatible AppImage managers |
| `openxplorer-2.1.4-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.1.3...v2.1.4

# 2.1.3 — 2026-12-11

With Folders first enabled, descending sorts now put files before folders, as in Windows 11. Folder highlighting keeps working after you use the Back button on your mouse. You can create files on SMB shares again, and media players receive a local path when one is available. This PC no longer lists the same kernel-mounted SMB share under both Devices and drives and Network locations. Two new options in Settings let you duplicate a tab by middle-clicking the new tab button or return to your previous folder when disconnecting a drive. Both are off by default and in Pure Windows mode.

Starting with this release, compatible AppImage managers can use the embedded update feed and matching .zsync file to download only the parts that change in future releases. GitHub build attestations are available for the release assets.

## What's Changed
* fix(sorting): Put files before folders when sorting descending, like Windows 11 by @AKolenda in https://github.com/AKolenda/openxplorer/pull/559
* fix(navigation): Keep folder hover working after pressing mouse Back by @AKolenda in https://github.com/AKolenda/openxplorer/pull/561
* fix(new): Create new files on SMB shares again by @AKolenda in https://github.com/AKolenda/openxplorer/pull/560
* ci(release): Attest the release assets by @lordra9-svg in https://github.com/AKolenda/openxplorer/pull/550
* feat(tabs): Duplicate the active tab when middle-clicking the new-tab button by @clansty in https://github.com/AKolenda/openxplorer/pull/553
* feat(mounting): Add setting to return to the previous folder when disconnecting a mount by @clansty in https://github.com/AKolenda/openxplorer/pull/555
* fix(places): Deduplicate kernel fstab network mounts under This PC and show capacity bars on connected network rows by @clansty in https://github.com/AKolenda/openxplorer/pull/556
* fix(appimage): Publish delta updates and preserve local paths for shared files by @AKolenda in https://github.com/AKolenda/openxplorer/pull/565

## Packages
Choose a package from the release assets below. Availability varies by distribution.

| Package | For |
| --- | --- |
| `openxplorer_2.1.3_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.3-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.3-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.1.3-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.3-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `OpenXplorer-2.1.3-x86_64.AppImage.zsync` | Delta updates for compatible AppImage managers |
| `openxplorer-2.1.3-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.1.2...v2.1.3

# 2.1.2 — 2026-12-11

Opening, switching and closing tabs is faster: Details builds rows with less work, and recently used tabs keep their rows built so switching back is much faster. The Details and Preview panes can be widened or narrowed by dragging their left edge. In Flatpak, deleting a local file moves it to the Recycle Bin when the Trash portal refuses it and Trash storage is available, and Home's Recent files and Recent locations sort by time used descending by default. Settings adds options to sort folder shortcuts with folders and to omit the " - Shortcut" suffix on new shortcuts, and the Simplified Chinese translation is complete.

## What's Changed
* perf(details): Build Details rows with less work, so tabs open and switch faster by @AKolenda in https://github.com/AKolenda/openxplorer/pull/544
* fix(flatpak): Move files to the Recycle Bin when the Trash portal refuses them by @AKolenda in https://github.com/AKolenda/openxplorer/pull/546
* feat(details-pane): Drag the pane's left edge to make the details and Preview panes wider by @AKolenda in https://github.com/AKolenda/openxplorer/pull/547
* perf(tabs): Keep each tab's rows built, so switching and closing tabs is instant by @AKolenda in https://github.com/AKolenda/openxplorer/pull/549
* chore(deps): bump next from 16.4.6 to 16.5.0 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/494
* chore(deps-dev): bump @types/node from 26.6.10 to 26.6.11 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/495
* feat(i18n): Complete Simplified Chinese translation and wire remaining hardcoded UI strings by @clansty in https://github.com/AKolenda/openxplorer/pull/554
* chore(deps-dev): bump wrangler from 4.168.0 to 4.171.1 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/496
* fix(recent): Sort Recent files and Recent locations by time used descending by default by @clansty in https://github.com/AKolenda/openxplorer/pull/557
* feat(sorting): Add a setting to sort folder shortcuts with folders by @clansty in https://github.com/AKolenda/openxplorer/pull/552
* feat(shortcuts): Add a setting to omit the " - Shortcut" suffix on new shortcuts by @clansty in https://github.com/AKolenda/openxplorer/pull/551

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.1.2_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.2-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.2-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.1.2-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.2-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `openxplorer-2.1.2-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.1.1...v2.1.2

# 2.1.1 — 2026-12-09

JSON the app reads, such as the update server's answer, can no longer crash it by nesting too deeply. serde_json, the library that reads it, is updated to 1.0.157 for three security advisories (RUSTSEC-2026-0649, -0650 and -0659).

## What's Changed
* fix(deps): Upgrade serde_json past three security advisories by @AKolenda in https://github.com/AKolenda/openxplorer/pull/541

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.1.1_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.1-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.1-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.1.1-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.1-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `openxplorer-2.1.1-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.1.0...v2.1.1

# 2.1.0 — 2026-12-08

Space shows a quick preview of the file with keyboard focus, Ctrl+Shift+P opens a command palette, and any command's keyboard shortcut can be changed in Settings, which now has nine pages, a new Menus & shortcuts among them. RAR archives and ISO disc images open like folders, and items can be added, renamed and removed inside ZIP, TAR and 7z archives. Several items can be renamed at once with a template, find and replace and a change of case, with a live preview. Files and folders can carry colour tags, once they are turned on in Settings, a folder in a Git repository shows each item's Git status and the branch, Analyze disk usage… lists what takes the most space beside a treemap, Organize folder… sorts a folder's files by rules after a preview, with one Undo, and a window's tabs can be saved as a named session to open again later.

Copies can verify the files they copied and keep to a speed limit, a copy the app never finished can be resumed at the next start, and a folder of small files copies several files at a time between solid-state drives. The details pane's preview can be made taller or shorter by dragging the line under it, the app asks once whether to become the default file explorer, and the interface is translated into German, French, Spanish, Italian, Brazilian Portuguese, Dutch, Polish, Japanese, Korean, Traditional Chinese, Russian, Ukrainian and Turkish. Pure Windows mode turns off the features Windows 11 File Explorer doesn't have, such as the command palette, Git status and colour tags; the quick preview and resuming a copy stay on. The navigation pane, tabs and Home draw places in colour and the dark theme is darker, as in Windows 11, and 7z archives extract several times faster. OpenXplorer also ships as an AppImage, and the website publishes the app's benchmark results.

## What's Changed
* docs(github): Ask issue reporters to open a pull request when they can by @AKolenda in https://github.com/AKolenda/openxplorer/pull/509
* feat(bench): WS17 benchmark: Measure start-up, big folders, copies, search and extraction by @AKolenda in https://github.com/AKolenda/openxplorer/pull/510
* feat(transfers): WS1 copy-verify: Verify copied files and limit copy speed by @AKolenda in https://github.com/AKolenda/openxplorer/pull/515
* feat(default-apps): WS19 default-prompt: Ask once to make OpenXplorer the default file explorer by @AKolenda in https://github.com/AKolenda/openxplorer/pull/516
* feat(archive): WS5 archive-read: Browse RAR archives and ISO disc images as folders by @AKolenda in https://github.com/AKolenda/openxplorer/pull/512
* feat(archives): WS6 archive-edit: Add, rename and remove items inside ZIP, TAR and 7z archives by @AKolenda in https://github.com/AKolenda/openxplorer/pull/511
* feat(command-palette): WS7 command-palette: Open a command palette with Ctrl+Shift+P by @AKolenda in https://github.com/AKolenda/openxplorer/pull/521
* feat(git): WS11 git-status: Show Git status and the branch in repositories by @AKolenda in https://github.com/AKolenda/openxplorer/pull/519
* feat(settings): WS18 settings-layout: Regroup Settings into nine pages with Menus & shortcuts by @AKolenda in https://github.com/AKolenda/openxplorer/pull/513
* feat(tabs): WS14 tab-sessions: Save tabs as named sessions to reopen later by @AKolenda in https://github.com/AKolenda/openxplorer/pull/520
* feat(rename): WS9 bulk-rename: Rename several items with a template, find and replace, case and a live preview by @AKolenda in https://github.com/AKolenda/openxplorer/pull/518
* feat(organizer): WS13 organizer-rules: Organize a folder by rules, after a preview, with one Undo by @AKolenda in https://github.com/AKolenda/openxplorer/pull/523
* feat(disk-usage): WS12 disk-usage: Analyze a folder's or drive's disk usage in a list and treemap by @AKolenda in https://github.com/AKolenda/openxplorer/pull/517
* feat(tags): WS10 colour-tags: Mark files and folders with colour tags by @AKolenda in https://github.com/AKolenda/openxplorer/pull/514
* perf(transfers): WS3 copy-parallel: Copy a folder's small files several at a time on SSDs by @AKolenda in https://github.com/AKolenda/openxplorer/pull/525
* feat(transfers): WS2 copy-resume: Resume a copy the app never finished by @AKolenda in https://github.com/AKolenda/openxplorer/pull/524
* feat(previews): WS4 space-preview: Quick-preview the focused file with Space by @AKolenda in https://github.com/AKolenda/openxplorer/pull/522
* feat(details-pane): Resize the preview by dragging the line under it by @AKolenda in https://github.com/AKolenda/openxplorer/pull/527
* feat(shortcuts): WS8 rebindable-shortcuts: Change any command's keyboard shortcut in Settings by @AKolenda in https://github.com/AKolenda/openxplorer/pull/528
* feat(web): Publish the benchmark results by @AKolenda in https://github.com/AKolenda/openxplorer/pull/529
* feat(i18n): Translate the interface into Japanese, Korean, Traditional Chinese, Russian, Ukrainian and Turkish by @AKolenda in https://github.com/AKolenda/openxplorer/pull/531
* feat(i18n): Translate the interface into German, French, Spanish, Italian, Portuguese, Dutch and Polish by @AKolenda in https://github.com/AKolenda/openxplorer/pull/530
* feat(packaging): Ship an AppImage by @AKolenda in https://github.com/AKolenda/openxplorer/pull/535
* fix(copy): Check parallel copies by the file as it is copied and resume folders in parallel by @AKolenda in https://github.com/AKolenda/openxplorer/pull/532
* fix(shortcuts): Stop the file list's own Ctrl+A once Select all has other keys by @AKolenda in https://github.com/AKolenda/openxplorer/pull/534
* fix(i18n): Word Details per place, count files in whole sentences and name months in the interface's language by @AKolenda in https://github.com/AKolenda/openxplorer/pull/536
* perf(archive): Extract 7z archives without a thread and a full dictionary per file by @AKolenda in https://github.com/AKolenda/openxplorer/pull/537
* feat(look): Draw places in colour and darken the dark theme, as Windows 11 does by @AKolenda in https://github.com/AKolenda/openxplorer/pull/538
* feat(tags): Turn colour tags off by default, as Windows 11 has none by @AKolenda in https://github.com/AKolenda/openxplorer/pull/539

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.1.0_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.1.0-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.1.0-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.1.0-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `OpenXplorer-2.1.0-x86_64.AppImage` | x86-64 distributions as new as Ubuntu 24.04 or Debian 13 |
| `openxplorer-2.1.0-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.31...v2.1.0

# 2.0.31 — 2026-12-08

A search of an indexed folder, such as Downloads, shows each match once. A file whose name holds brackets, commas or apostrophes, such as a second download named "(1)", was listed twice.

## What's Changed
* fix(search): Show each match once when its name holds brackets or commas by @AKolenda in https://github.com/AKolenda/openxplorer/pull/505

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.31_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.31-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.31-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.31-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.31-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.30...v2.0.31

# 2.0.30 — 2026-12-07

Permanently deleting a folder, as on a network share, counts down the items inside it instead of standing at 0% until it is gone. Shares the kernel mounted at a folder (CIFS in /etc/fstab) are listed under This PC again, a selection band in Details selects only the rows it touches, a program or AppImage you may execute asks whether to run it instead of offering Open with, files can be sent to a phone paired with KDE Connect or GSConnect, and menus open at once by default with Windows 11's compact and Compress to menus.

## What's Changed
* fix(status-bar): Write the status bar's text and dividers in the text color by @addition-official in https://github.com/AKolenda/openxplorer/pull/488
* fix(address-bar): Draw a gray clear X, size the search box as Windows does and end the crumbs with a chevron by @addition-official in https://github.com/AKolenda/openxplorer/pull/485
* fix(icons): Take each command's picture from Windows Explorer's own command-to-file table by @addition-official in https://github.com/AKolenda/openxplorer/pull/487
* fix(command-bar): Always offer Pin to Quick access in See more by @addition-official in https://github.com/AKolenda/openxplorer/pull/489
* fix(menus): Show menus at once and match Windows 11's compact and Compress to menus by @addition-official in https://github.com/AKolenda/openxplorer/pull/486
* feat(send-to): Send files to a phone paired with KDE Connect or GSConnect by @AKolenda in https://github.com/AKolenda/openxplorer/pull/491
* fix(opening): Ask to run an executable or AppImage instead of offering Open with by @AKolenda in https://github.com/AKolenda/openxplorer/pull/498
* fix(selection,sidebar): Select only rows a band touches and list kernel CIFS mounts again by @AKolenda in https://github.com/AKolenda/openxplorer/pull/500
* fix(delete): Count down the items inside a folder deleted permanently by @AKolenda in https://github.com/AKolenda/openxplorer/pull/502

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.30_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.30-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.30-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.30-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.30-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.29...v2.0.30

# 2.0.29 — 2026-12-04

The "Behave like Windows Explorer" switch is now Pure Windows mode: it sets every setting that has a Windows value, and through new settings leaves out the menu commands, keyboard shortcuts, View and Sort extras and window extras that Windows 11 File Explorer doesn't have. The navigation pane expands drives, shares and folders as a tree, This PC offers every view, sort and grouping, Home has Filter, windows are titled with Windows' hyphen, the first window no longer waits for the volume monitor after login, and submenus work on Hyprland.

## What's Changed
* docs(rules): Require every difference from Windows to be a setting that Behave like Windows Explorer turns off by @AKolenda in https://github.com/AKolenda/openxplorer/pull/464
* feat(settings): Rename Behave like Windows Explorer to Pure Windows mode by @AKolenda in https://github.com/AKolenda/openxplorer/pull/466
* feat(settings): Let Pure Windows mode set every existing setting with a Windows value by @AKolenda in https://github.com/AKolenda/openxplorer/pull/477
* fix(menus): Let a click choose an item in a submenu on Hyprland by @AKolenda in https://github.com/AKolenda/openxplorer/pull/465
* feat(settings): Put New folder with selection and Add action… behind a setting by @AKolenda in https://github.com/AKolenda/openxplorer/pull/463
* feat(view): Let Pure Windows mode hide the View and Sort menus' extras and split view by @AKolenda in https://github.com/AKolenda/openxplorer/pull/479
* feat(keys): Let Pure Windows mode turn off keyboard shortcuts Windows doesn't have by @AKolenda in https://github.com/AKolenda/openxplorer/pull/481
* feat(ui): Let Pure Windows mode hide the window's own extras by @AKolenda in https://github.com/AKolenda/openxplorer/pull/482
* feat(settings): Let Pure Windows mode set the navigation pane menus, search options, Details menu, toasts and Open with by @AKolenda in https://github.com/AKolenda/openxplorer/pull/480
* feat(menus): Let Pure Windows mode leave OpenXplorer's own commands out of menus by @AKolenda in https://github.com/AKolenda/openxplorer/pull/478
* fix(startup): Make the volume monitor on a worker so the first window and Open dialog never wait for it by @addition-official in https://github.com/AKolenda/openxplorer/pull/467
* fix(tooltips): Stop GTK criticals from closed popovers and redrawn This PC tiles by @addition-official in https://github.com/AKolenda/openxplorer/pull/468
* feat(appearance): Apply the system title bar to open windows and title windows with Windows' hyphen by @addition-official in https://github.com/AKolenda/openxplorer/pull/469
* fix(menus): Close submenus on leave and match Windows 11's menus of a Recent file by @addition-official in https://github.com/AKolenda/openxplorer/pull/470
* feat(home): Add Filter to Home and lay out Quick access and "…" as Windows 11 does by @addition-official in https://github.com/AKolenda/openxplorer/pull/471
* feat(sidebar): Expand drives, shares and folders as a tree and show tooltips only where Windows 11 does by @addition-official in https://github.com/AKolenda/openxplorer/pull/472
* fix(address-bar): Draw the address bar, its root list and the search box as Windows 11 does by @addition-official in https://github.com/AKolenda/openxplorer/pull/473
* feat(this-pc): Offer every view, sort and grouping in This PC and draw it as Windows 11 does by @addition-official in https://github.com/AKolenda/openxplorer/pull/474
* fix(gallery): Open Gallery without flashing, show its photos sooner and draw the scrubber's mark as Windows 11 does by @addition-official in https://github.com/AKolenda/openxplorer/pull/475
* feat(icons): Draw commands from the user's own Windows Explorer icons folder and Windows 11's two-tone glyphs by @addition-official in https://github.com/AKolenda/openxplorer/pull/476

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.29_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.29-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.29-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.29-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.29-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.28...v2.0.29

# 2.0.28 — 2026-12-01

Clipboard reads no longer leave a transfer open while GNOME Shell waits on it: a stalled one is closed after 5 seconds, so a Wayland desktop waits at most that long instead of freezing. The room between and under icons is the folder's blank space, as in Windows File Explorer; long names in the icon views stop at two lines; document thumbnails carry the icon of the app that opens them; opening an item with an app shows no message, and other messages hide once the pointer leaves them; and New folder with selection, Sharper text and custom Service actions are new.

## What's Changed
* fix(dialogs): Open a file on a share the dialog showed while it was being mounted by @AKolenda in https://github.com/AKolenda/openxplorer/pull/443
* fix(transfers): Collect folder entries before unlinking during local and admin delete by @clansty in https://github.com/AKolenda/openxplorer/pull/444
* feat(ops): Add New folder with selection by @clansty in https://github.com/AKolenda/openxplorer/pull/445
* feat(appearance): Add Sharper text, and draw setting titles regular by @AKolenda in https://github.com/AKolenda/openxplorer/pull/449
* feat(service-actions): Add custom actions from the Service actions dialog by @AKolenda in https://github.com/AKolenda/openxplorer/pull/450
* fix(clipboard): Never leave a clipboard transfer open while GNOME Shell waits on it by @AKolenda in https://github.com/AKolenda/openxplorer/pull/453
* feat(thumbnails): Badge document thumbnails with the app that opens them by @AKolenda in https://github.com/AKolenda/openxplorer/pull/455
* fix(open-with): Let the toast hide after the pointer leaves it, and open apps without a message as Windows does by @AKolenda in https://github.com/AKolenda/openxplorer/pull/454
* fix(dialogs): Let a dialog with a long title narrow by @AKolenda in https://github.com/AKolenda/openxplorer/pull/457
* fix(clipboard): Dim cut items whose URIs contain sub-delimiters by @clansty in https://github.com/AKolenda/openxplorer/pull/452
* fix(views): Cut long names in the icon sizes at two lines, and show the selected one whole by @AKolenda in https://github.com/AKolenda/openxplorer/pull/456
* fix(views): Treat the room between and under icons as the folder's blank space, as Windows does by @AKolenda in https://github.com/AKolenda/openxplorer/pull/458

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.28_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.28-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.28-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.28-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.28-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.27...v2.0.28

# 2.0.27 — 2026-11-29

Pictures and videos on network shares show thumbnails by default, as Windows File Explorer does, and videos keep their thumbnail whatever their size. A review of 2.0.26's changes makes moves across drives, icon files, grouped List, sessions, the clipboard and screen reader support safer and more reliable.

## What's Changed
* fix(previews): Show thumbnails in network folders by default, as Windows does by @AKolenda in https://github.com/AKolenda/openxplorer/pull/435
* fix(review): Follow up the Codex review of #396 to #430 by @AKolenda in https://github.com/AKolenda/openxplorer/pull/436
* chore(deps): bump crc32fast from 1.5.5 to 1.5.6 in /native by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/438
* chore(deps-dev): bump @types/react from 19.3.0 to 19.3.3 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/439
* chore(deps-dev): bump @types/node from 26.6.6 to 26.6.10 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/440
* chore(deps-dev): bump wrangler from 4.164.0 to 4.168.0 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/441

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.27_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.27-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.27-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.27-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.27-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.26...v2.0.27

# 2.0.26 — 2026-11-25

Items can now open with a single click, "Open in Terminal" opens the desktop's own terminal, and the System theme follows dark desktops beyond GNOME. A series of 32 changes makes copying, menus, views, the address bar, errors, accessibility, shortcuts and drives behave as in Windows 11 File Explorer.

## What's Changed
* fix(appearance): Follow a dark desktop on KDE, Cinnamon, Xfce and MATE, not only GNOME by @AKolenda in https://github.com/AKolenda/openxplorer/pull/395
* fix(transfers): Copy to USB sticks, keep a move's originals until its copy is on the drive, and stop a file drag crash by @addition-official in https://github.com/AKolenda/openxplorer/pull/396
* fix(undo): Ask when Undo Move finds the old name taken, and make extraction undoable by @addition-official in https://github.com/AKolenda/openxplorer/pull/397
* fix(rename): Keep a typed name on a click away, merge folders as Windows asks and refuse the same characters everywhere by @addition-official in https://github.com/AKolenda/openxplorer/pull/398
* fix(sidebar): Fix pinning, drops, saved width, eject failures and expanding in the navigation pane by @addition-official in https://github.com/AKolenda/openxplorer/pull/399
* fix(address-bar): Match Windows 11's address bar menu, typed paths, standard folders and history by @addition-official in https://github.com/AKolenda/openxplorer/pull/400
* fix(menus): Match Windows 11's right-click menus, Small icons, Properties and status bar by @addition-official in https://github.com/AKolenda/openxplorer/pull/401
* feat(network): Make Network work like Windows with one row per device, a discovery banner and computers in the navigation pane by @addition-official in https://github.com/AKolenda/openxplorer/pull/402
* fix(views): Head groups in the icon sizes and List, fill Small icons by rows and fix Home and reflow in grouped views by @addition-official in https://github.com/AKolenda/openxplorer/pull/403
* fix(open-with): Open files, choose apps and change defaults as Windows 11 does by @addition-official in https://github.com/AKolenda/openxplorer/pull/404
* fix(layout): Keep commands, Settings and thumbnails usable in narrow windows, at large text and on high scales by @addition-official in https://github.com/AKolenda/openxplorer/pull/405
* fix(home): Act on Recent and Favorites files, and drag Quick access tiles into a new order by @addition-official in https://github.com/AKolenda/openxplorer/pull/406
* feat(new): Offer the OpenDocument types in New, and show a new item that sorts last in a long folder by @addition-official in https://github.com/AKolenda/openxplorer/pull/407
* fix(details-pane): Make the Details pane and status bar read as Windows 11's and stop decoding every photo passed by @addition-official in https://github.com/AKolenda/openxplorer/pull/408
* perf(startup): Open later windows without reading the whole executable, and let go of picture decoders and previews by @addition-official in https://github.com/AKolenda/openxplorer/pull/409
* fix(tabs): Reopen every window, keep both panes of a moved split tab, and put the keyboard in new tabs by @addition-official in https://github.com/AKolenda/openxplorer/pull/410
* fix(errors): Say every system error in Windows 11's words, with Windows' error codes by @addition-official in https://github.com/AKolenda/openxplorer/pull/411
* fix(clipboard): Keep copied files after the last window and paste shares and odd names into other apps by @addition-official in https://github.com/AKolenda/openxplorer/pull/412
* fix(shortcuts): Open shortcuts' targets, ask Problem with Shortcut and add the Create Shortcut wizard by @addition-official in https://github.com/AKolenda/openxplorer/pull/413
* fix(drives): Handle pulled-out and busy drives, rename drives and case-only names, and add opt-in permanent delete by @addition-official in https://github.com/AKolenda/openxplorer/pull/414
* fix(a11y): Make the app heard by screen readers, usable from the keyboard and readable in high contrast by @addition-official in https://github.com/AKolenda/openxplorer/pull/415
* feat(details): Offer Windows' column header style as a setting by @addition-official in https://github.com/AKolenda/openxplorer/pull/416
* fix(parsers): Fuzz the readers of untrusted bytes and fix what the fuzzing found by @addition-official in https://github.com/AKolenda/openxplorer/pull/417
* feat(preview): Show Office and OpenDocument files in the Preview pane and as thumbnails by @addition-official in https://github.com/AKolenda/openxplorer/pull/418
* fix(previews): Keep idle picture decoders alive and write "Today at" dates from the new day by @addition-official in https://github.com/AKolenda/openxplorer/pull/419
* feat(icons): Draw icons and glyphs from Windows files the user chooses by @addition-official in https://github.com/AKolenda/openxplorer/pull/420
* fix(views): Space icon views, Tiles and Content as Windows 11 measures, and add two Details column settings by @addition-official in https://github.com/AKolenda/openxplorer/pull/421
* fix(native): Fix a crash, a silent recursive change, freezes and smaller gaps found in the 2.0 audit by @addition-official in https://github.com/AKolenda/openxplorer/pull/422
* fix(native): Keep compressed folders complete and fix Open, Share, indexing, Hidden and error pages by @addition-official in https://github.com/AKolenda/openxplorer/pull/423
* feat(thumbnails): Show a revisited folder's thumbnails at once from the shared cache, and a folder's contents in its icon by @addition-official in https://github.com/AKolenda/openxplorer/pull/424
* feat(settings): Export and import settings, and let mapped network folders drop their drive letters by @addition-official in https://github.com/AKolenda/openxplorer/pull/425
* feat(settings): Add "Behave like Windows Explorer", one switch for every setting with a Windows behavior by @addition-official in https://github.com/AKolenda/openxplorer/pull/426
* feat(menus): Draw the classic right-click menu as Windows 11's Win32 menu by @addition-official in https://github.com/AKolenda/openxplorer/pull/427
* feat(folder-options): Let a single click open items, as Windows' "Click items as follows" does by @AKolenda in https://github.com/AKolenda/openxplorer/pull/429
* fix(terminal): Open the terminal the desktop is set to use, Ghostty and xdg-terminal-exec included by @AKolenda in https://github.com/AKolenda/openxplorer/pull/430
* test(memory): Give the idle decoders two seconds before they are let go by @AKolenda in https://github.com/AKolenda/openxplorer/pull/432

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.26_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.26-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.26-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.26-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.26-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.25...v2.0.26

# 2.0.25 — 2026-11-24

Google Drive and OneDrive accounts signed in under GNOME Online Accounts now show as drives that can be browsed and copied from, read-only for now. The system's own window title bar can also be turned on instead of the app's.

## What's Changed
* feat(drives): Browse Google Drive and OneDrive read-only, as GNOME Files does by @AKolenda in https://github.com/AKolenda/openxplorer/pull/392
* feat(appearance): Add opt-in system window decorations by @DurkaEbanaya in https://github.com/AKolenda/openxplorer/pull/389

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.25_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.25-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.25-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.25-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.25-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.24...v2.0.25

# 2.0.24 — 2026-11-23

An item's Properties window can now be made larger, and Previous Versions' list grows with it. Releases are also published in a signed Flatpak repository, so a Flatpak install updates like any other app.

## What's Changed
* fix(properties): Let an item's Properties window be made larger by @AKolenda in https://github.com/AKolenda/openxplorer/pull/387
* docs(readme): Show the project's star history by @AKolenda in https://github.com/AKolenda/openxplorer/pull/390
* feat(flatpak): Publish releases in a signed Flatpak repository by @AKolenda in https://github.com/AKolenda/openxplorer/pull/386
* chore(deps): bump rusqlite from 0.42.0 to 0.43.0 in /native by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/379
* chore(deps): bump glib from 0.22.10 to 0.22.11 in /native by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/378
* chore(deps-dev): bump wrangler from 4.160.1 to 4.164.0 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/377
* chore(deps): bump gio from 0.22.10 to 0.22.11 in /native by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/376

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.24_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.24-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.24-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.24-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.24-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.23...v2.0.24

# 2.0.23 — 2026-11-21

Previous Versions lists the snapshots an SMB server keeps, as Windows does, and Details view marks the sorted column more clearly. On GNOME and Zorin OS, an app's Open or Save dialog now moves without dragging that app's window along.

## What's Changed
* fix(dialogs): Let an app's Open or Save dialog move without its window on GNOME by @AKolenda in https://github.com/AKolenda/openxplorer/pull/382
* docs(readme): Drop Get it and shorten Contribute and License by @AKolenda in https://github.com/AKolenda/openxplorer/pull/381
* docs(readme): Pitch the app and leave build details to CONTRIBUTING by @AKolenda in https://github.com/AKolenda/openxplorer/pull/380
* fix(details): Show the sort arrow on every sorted column and color non-default sorts by @AKolenda in https://github.com/AKolenda/openxplorer/pull/374
* feat(versions): List the previous versions an SMB server keeps, as Windows does by @AKolenda in https://github.com/AKolenda/openxplorer/pull/373
* feat(updates): Ask once for a GitHub star, as T3 Code does by @AKolenda in https://github.com/AKolenda/openxplorer/pull/372

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.23_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.23-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.23-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.23-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.23-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.22...v2.0.23

# 2.0.22 — 2026-11-21

Recordings play, and pictures are decoded, in separate processes, so no damaged or unusual file can close or freeze OpenXplorer any more. The address bar, Extract all, large text, This PC, menus and screen readers also work more like Windows 11.

## What's Changed
* fix(ui): Fix review 4 bugs in the address bar, Extract all, large text, This PC, menus and screen-reader names by @addition-official in https://github.com/AKolenda/openxplorer/pull/370
* fix(details-pane): Play previews in a separate process so no media file can close the app by @addition-official in https://github.com/AKolenda/openxplorer/pull/368
* fix(native): Keep the window running and responsive whatever a file holds by @addition-official in https://github.com/AKolenda/openxplorer/pull/369

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.22_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.22-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.22-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.22-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.22-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.21...v2.0.22

# 2.0.21 — 2026-11-19

You can choose the icon of folders, ZIP archives and each type of file, so a ZIP archive no longer has to look like a folder. Files whose names end a certain way, such as `.iso`, can have an icon of their own.

## Updating from 2.0.20
* Nothing looks different until you choose an icon: every item keeps its usual one.

## What's Changed
* **File icons:** **Settings › Appearance › File icons** has a row for folders, ZIP archives, documents, text files, spreadsheets, pictures, videos, music and code. **Change…** offers the app's own pictures, including a document with a zipper for ZIP archives, or **Browse for a picture…** for one of your own, and **Reset** brings the usual icon back. **File name endings** gives files ending in `.iso`, `.tar.gz` and so on an icon of their own; the longest matching ending wins. Open folder views and the Details pane change at once, Properties shows the icon when opened, and screen readers name the chosen icon ([#357](https://github.com/AKolenda/openxplorer/issues/357)).
* **Contributing:** pull requests from outside contributors accept the new [contributor licence agreement](https://github.com/AKolenda/openxplorer/blob/main/CLA.md) with a `CLA: I agree` line.

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.21_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.21-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.21-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.21-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.21-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.20...v2.0.21

# 2.0.20 — 2026-11-18

7z archives open like folders, as ZIP and TAR archives do, and every submenu opens when the pointer rests on its row. Properties leaves out an extension the window hides, overflowing tabs scroll with arrows, and Replace can overwrite the old file as Windows 11 does. A mistyped address, new files, RTF previews, large text and screen readers all work more like Windows 11. Much of this release is the work of @addition-official.

## Updating from 2.0.19
* In the Debian package, **Check for updates** installs 2.0.20 without asking for a password when **Settings › About › Install updates without asking for a password** is on (the default). As before, that holds for an administrator in an active session at the computer; anyone else, and any remote or inactive session, is asked for an administrator's password.
* Replace still moves the old file to the Recycle Bin by default. Turning **Settings › Files & folders › When replacing a file, move the old one to the Recycle Bin** off now overwrites it as Windows 11 does, safely: the new file is written under a temporary name and swapped in at the end.
* Files made with **New** are created as other apps create them (readable by others, as your umask allows), no longer private to you.

## What's Changed
* **7z archives:** double-clicking a `.7z` opens it like a folder, following the same setting as ZIP files. Its folders can be browsed and sorted, a file inside opens as a read-only copy, and Extract all and Extract here unpack it with progress, Cancel and Replace or Skip. Encrypted 7z archives and the rare Deflate and PPMd methods are refused with a plain message, and an archive that can't be read says so on its own page instead of the network "unavailable" page. Empty folders in a 7z made with Compress to are kept when 7-Zip or Windows extracts it.
* **Menus:** resting the pointer on a row with a submenu, such as View › Show in the command bar, opens it after a moment, as in Windows 11; before, the command bar's submenus often opened only on a click. Moving towards an open submenu across other rows keeps it open, and a submenu with no room beside its menu opens over the menu instead of not at all.
* **Replace:** with the Recycle Bin switch off, Replace overwrites the old file, and Undo says it can't bring the old file back while still undoing the rest of the copy.
* **Properties:** with **Hide extensions for known file types** on, the General tab's name box and the window title leave the extension out, and a name typed there keeps it, as renaming in place does.
* **Tabs:** many tabs shrink only as far as their icon, about three letters and the close button, and arrow buttons at the ends of the tab strip scroll through the rest.
* **Address bar:** a mistyped address is answered as Windows 11 answers it, with a message box saying OpenXplorer can't find it, and the typed text stays in the address bar.
* **Preview pane:** an RTF file shows its text, with paragraphs, tabs and accented letters, instead of its markup.
* **This PC:** the status bar counts the drives, the Details pane shows This PC's own icon, and a drive's free space and capacity are the same on This PC and in its Properties.
* **Large text:** at 200% text, default column widths and the navigation pane's default width grow with the text and shrink back with it, and the list scrolls sideways when the window is too narrow. In split view with the details pane open, a horizontal scroll bar shows while the columns are wider than the pane.
* **Reopen my tabs:** the open tabs are saved while the window is open and when the session ends, so tabs are kept when the app is closed by a logout or a signal.
* **Settings:** a Language row names the language the window is in, searching Settings for "language" finds it, and rows with nothing to change show their help under the title.
* **Keyboard shortcuts and screen readers:** the keyboard shortcuts window writes keys as Windows does (Ctrl+Shift+N, Esc, Spacebar) and lists more of Windows' File Explorer keys. The Details button, the search box, tabs, rows and column titles have the names the window shows.
* **Other fixes:** sizes in bytes say "1 byte", and a new bitmap too small to see as a thumbnail keeps its type icon.

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.20_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.20-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.20-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.20-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.20-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.19...v2.0.20

# 2.0.19 — 2026-11-17

Gallery looks and works as in Windows 11, the search box understands Windows search syntax, and folders of 100,000 items stay responsive. Network folders show type icons again by default, as Windows 11 does. Properties, Folder Options, the Recycle Bin, ZIP archives, drag and drop and the keyboard all work more like Windows 11's. Much of this release is the work of @addition-official.

## Updating from 2.0.18
* In the Debian package, **Check for updates** installs 2.0.19 without asking for a password when **Settings › About › Install updates without asking for a password** is on (the default). As before, that holds for an administrator in an active session at the computer; anyone else, and any remote or inactive session, is asked for an administrator's password.
* Network folders show type icons again, as Windows 11 does, unless you saved **Settings › Files & folders › Show thumbnails in network folders** (called **Also in network folders** in 2.0.18) on. A choice you saved is kept.
* Undo of a copy onto a share, which has no Recycle Bin, now asks Delete's own question and deletes the copy permanently only on Yes. Before, it always stopped with "Trash is not supported at this location".

## What's Changed
* **Gallery:** it sits under Home in the navigation pane and shows the photos in Pictures and its subfolders, newest first, in justified rows that keep each photo's shape. A date scrubber at the right edge jumps between months and years, and the command bar has Rotate left, Rotate right and a Collection menu. Manage collection chooses Gallery's folders, and a JPEG is turned by its EXIF orientation alone, so its pixels stay the same.
* **Search:** the search box reads Windows search syntax: quoted phrases, `AND`, `OR` and `NOT`, parentheses, and `name:`, `ext:`, `date:` and `size:` with comparisons and ranges, such as `ext:pdf date:>2026-01-31` or `size:5kb..10kb`. While a search or a folder is still loading, its tab shows a spinning progress ring. Searching from Home searches the home folder and its subfolders, and matches show as they are found. A wildcard word such as `a?b` is found within a name, as a plain word is.
* **Large folders:** in a folder of 100,000 items, Ctrl+A, Shift+End, Copy, Cut and Group by answer in a fraction of a second instead of 3 to 4 seconds, and the folder is listed in half the time.
* **Network folders:** files on shares, servers, phones and cameras show their type icons, and **Show thumbnails in network folders** turns their thumbnails on. Copying one large file from a share shows real progress and time remaining, the progress window names a share as its tab does, and a wrong password keeps the user name you typed. An offline share says "\\\\server\\share is unavailable" with the system's error under Details, and Open and Save dialogs name a share's folders by their network address.
* **Recycle Bin:** emptying 50,000 items takes seconds instead of minutes, with progress. Opening an item in the Recycle Bin shows its Properties, as in Windows, and Date modified is listed after its own columns.
* **Properties:** every Properties window is 380 by 520 pixels, and its tabs fit without scrolling. Shortcuts and launchers have a Shortcut tab, a Recycle Bin item shows where and when it was deleted, the Sharing tab works with Samba 4.15 and newer, and Alt with an underlined letter presses the buttons and check boxes.
* **ZIP and other archives:** opening a file in a password-protected ZIP, extracting or copying out of it asks for the password, which is kept only in memory until the window closes. Names written with backslashes by Windows tools open as folders, Compress to makes ZIPs over 4 GiB or with more than 65,535 items, and Compress to › 7z File makes 7z archives. A safe link inside a TAR archive is listed.
* **Settings and Folder Options:** Settings uses Windows' names for folder options, has **Show hidden files, folders, and drives** and **Hide extensions for known file types**, and opens Folder Options, whose choices its search finds. Folder Options has access keys, Enter presses OK, and it follows changes made elsewhere while it is open. **Use the desktop font** stays on.
* **Keyboard:** Tab no longer gets lost in question dialogs, F4 opens drop-down lists, F6 reaches both panes of a split tab, dialogs inside the window keep Tab inside themselves and give the keyboard back when they close, and Left and Right keep the keyboard in the navigation pane and folder tree. Focus rings show only after the keyboard is used, Backspace in Open and Save dialogs opens the folder one level up, and the keyboard comes back to an item when its menu closes.
* **Drag and drop:** Alt at a drop makes shortcuts, as in Windows. A plain drag into Thunar copies without a menu, the folder tree takes drops, a drop on an open ZIP says why it is refused, and the green frame around the whole navigation pane during a drag is gone.
* **Dialogs and Home:** Windows' Open and Save dialogs keep their columns and the keyboard where Windows keeps them. Quick access tiles on Home have Windows 11's menu, Recent and Favorites follow the File name extensions choice, Home's Compact tiles stand apart, and standard folders' tabs show their own icons. Renaming to a taken name asks in Windows 11's Rename File message box.
* **Other fixes:** Undo warns when a copy it would remove has changed, also when part of the Undo goes to the Recycle Bin. On KDE Plasma, Super+E is never handed back to an uninstalled OpenXplorer package. No tooltip stays over a menu, the rename box or the next folder, Ctrl+A on Home or Settings selects no hidden items, a window saved larger than the screen opens fitted to it, and a finished move on a share is no longer reported as failed.

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.19_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.19-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.19-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.19-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.19-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.18...v2.0.19

# 2.0.18 — 2026-11-16

Pictures and PDFs in network folders show thumbnails by default, as in Windows. The command bar's menus switch with one click, the keyboard menu opens at the item the keyboard is on, No in the Rename question ends the rename, Duplicate tab puts the copy next to the original, and Ctrl+A while renaming selects just the name. Much of this release is the work of @addition-official.

## Updating from 2.0.17
* In the Debian package, **Check for updates** installs 2.0.18 without asking for a password when **Settings › About › Install updates without asking for a password** is on (the default). As before, that holds for an administrator in an active session at the computer; anyone else, and any remote or inactive session, is asked for an administrator's password.
* Network folders now show thumbnails unless you turned **Settings › Files and folders › Also in network folders** off before. A choice you saved is kept.

## What's Changed
* **Network folders:** pictures, PDFs and every other type that gets a thumbnail locally get one on shares, servers and phones too, as in Windows File Explorer. With **Skip very large files** on, files over 50 MB stay icons, and **Settings › Files and folders › Also in network folders** turns network thumbnails off.
* **Command bar:** while one of its menus (New, Sort, View, Search options or See more) is open, one click on another menu button opens that menu, as in Windows 11. A click on a file, the address bar or the navigation pane closes the menu and does what it does there, instead of only closing the menu.
* **Keyboard menu:** Shift+F10 and the Menu key with several items selected open the menu at the selected item the keyboard is on, not at the first selected item.
* **Renaming:** No in the Rename question about a changed extension ends the rename and keeps the old name, as do Escape, N and Alt+N; plain Y and N answer it. In Properties, No puts the old name back without a message. Ctrl+A while renaming in place selects the whole name and no longer selects every item in the folder too, which happened with GTK 4.14 (Zorin OS 18, Ubuntu 24.04).
* **Tabs:** Duplicate tab, and a double-click on a tab, put the copy right after the original and in front, with the same folder, view and Back and Forward history.

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.18_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.18-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.18-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.18-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.18-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.17...v2.0.18

# 2.0.17 — 2026-11-10

TAR archives open like folders and can be made from Compress to, windows resize from just inside their edges and corners, and the resize cursors show on Wayland desktops whose cursor theme is missing. More of Windows 11's File Explorer comes across: its message boxes for renaming and saving, the column titles' menu and Choose Details, and its Shift+F10, Ctrl+T, Ctrl+W and Esc keys. Windows 11's Home page, tab menu and navigation pane are new settings to turn on, and the command bar's Update button can be hidden. Much of this release is the work of @addition-official.

## Updating from 2.0.16
* In the Debian package, **Check for updates** installs 2.0.17 without asking for a password when **Settings › About › Install updates without asking for a password** is on (the default), since 2.0.16 already has the helper. As before, that holds for an administrator in an active session at the computer; anyone else, and any remote or inactive session, is asked for an administrator's password.

## Opt-in settings
These Windows 11 behaviours each wait for a setting, so nothing changes for existing users until it is changed:
* **Settings › General › Start up › Open Quick access on Home** shows Windows 11's Home page (see Home below). Off by default.
* **Settings › Appearance › Layout › Show more items in the tab menu** and **Show more items in the navigation pane** are on by default and keep OpenXplorer's own tab menu and navigation pane. Turning them off gives Windows 11's.
* **Settings › About › Show the Update button in the command bar** is on by default. Turning it off hides the command bar's Update button, as long as the status bar is shown.

## What's Changed
* **Archives:** .tar, .tar.gz, .tgz, .tar.bz2, .tar.xz and .tar.zst open in the tab like folders, as ZIPs do, following **Settings › ZIP & archives › Double-clicking a ZIP**. **Compress to** lists ZIP File, TAR File and Additional options. TAR File writes a .tar beside the selection, and after ZIP File or TAR File the new archive is renamed in place and Undo takes it away. Additional options opens a **Create archive** window laid out like Windows 11's, with the path, zip or tar, the compression method (GZip, BZip2 or XZ for tar) and a level. Extracting a TAR keeps a symbolic link whose target is relative and stays inside the extracted folder, and refuses any other link before anything is written. Replace or Skip now names the archive instead of a hidden folder.
* **Windows:** an explorer window, the Open and Save dialogs and the File Conflicts window resize from a 4 px band just inside each edge and a 12 px square inside each corner, as well as from up to 16 px outside, and controls near the edges, such as the close button and scroll bars, keep working. On Wayland, when the desktop's cursor theme isn't installed, the window finds the theme it inherits from (or Adwaita), so resize, text and hand cursors show instead of the plain arrow.
* **Home (opt-in):** with Open Quick access on Home on, Home, Alt+Home, a new tab and a new window open Windows 11's Home page: Quick access as folder tiles, then a Recent / Favorites switcher over a list with Name, Date accessed and File location. Recent shows the desktop's recent files; **Add to Favorites** on a file's right-click menu adds it to Favorites. Sections fold and stay folded, and the page works from the keyboard. Nothing is sent anywhere.
* **Tabs and navigation pane:** the tab menu gains **Close tabs to the right**, and Ctrl+W in a tab's menu closes that tab, not the one in front. The This PC and Recycle Bin tabs have their own icons, and Recent files and Recent locations tabs show their navigation pane icons. With the opt-in switches off, the tab menu is Windows 11's four items and the navigation pane leaves out drive usage bars and the Recent files, Recent locations and Recycle Bin rows.
* **Address bar:** typing Recycle Bin (or Trash), Recent or Recent locations and pressing Enter opens that place, as in Windows 11. A folder of that name in the current folder still comes first.
* **Keyboard:** Shift+F10 opens the same menu as a right-click, as in Windows 11; **Settings › Appearance › Layout › Shift+F10 opens the classic menu** brings back the old one. Ctrl+T and Ctrl+W work while the address bar is edited and from the search box. Esc in Replace or Skip Files cancels that job, and Esc during a file drag cancels the drag.
* **Message boxes:** changing an extension while renaming asks in Windows 11's small "Rename" box with Yes and No, and saving over a file asks in a compact "Confirm Save As" box with No focused. With known extensions hidden (the default), the Save dialog's File name leaves out the extension, and Save still adds it.
* **Details:** right-clicking the column titles opens Windows 11's menu, with Size Column to Fit, Size All Columns to Fit, the columns and **More...**, which opens **Choose Details** to show, hide, order and size columns. Search results and the Recycle Bin list their own columns there.
* **Properties:** Created and Modified always start with the weekday, also for today and yesterday.
* **Split view:** Downloads stays grouped by date in the pane beside the active one.

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.17_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.17-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.17-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.17-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.17-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.16...v2.0.17

# 2.0.16 — 2026-11-09

Updates install without a password for administrators at the computer, search looks and works like Windows 11's, the Preview pane shows what's in a file, and more of Windows 11's File Explorer keyboard shortcuts work. A paste keeps going past an unreadable or missing item, Compact view and group headings match Windows 11, Recent files open as the real file, the Open and Save dialog keeps its size, and a tab's menu opens from the keyboard. Much of this release is the work of @addition-official.

## Security
* In the Debian package, **Check for updates** now installs through a small helper of its own instead of a general administrator command, so an administrator (a member of `sudo`, `admin` or `wheel`) in an active session at the computer installs updates without typing a password. Anyone else, and any remote or inactive session, is still asked for an administrator's password. The helper takes only a version number: it installs only GitHub's current latest official release, only when that is newer than the installed version, and only after checking the download's size, checksum and package details. It never downgrades or reinstalls, runs with a cleared environment, and reads no settings or files the user can change. Trust in the release is the same as before: GitHub's connection and its checksum, not an independent signature.
* It is on by default. **Settings › About › Install updates without asking for a password** turns it off, and turning it back on asks for an administrator's password. Updating to 2.0.16 itself still asks once, since the helper arrives with it. The RPM, Arch, Flatpak and preview packages never update themselves, so they are unchanged.

## What's Changed
* **Preview pane:** View › Preview pane (Alt+P) shows the selected file's contents, as in Windows 11: text and source files as plain wrapped text (the first 1 MB), pictures as large as the pane allows, PDF pages one under another, and audio and video in the pane's player. A folder, several items or a file with no preview says "No preview available.". PDF pages are drawn by `pdftoppm` in the same sandbox and limits as the thumbnailers, and nothing is read for a network file while network previews are off.
* **Search:** searching looks like Windows 11's by default. There is no filter bar above the results: the command bar shows **Search options** (All subfolders or Current folder, Date modified, Kind, Size and File contents) and **Close search**, the tab reads "notes - Search Results in Documents", and the words searched for are highlighted in the names. Size has Windows' groups from Empty to Gigantic, Date modified runs to Last year, and `kind:`, `datemodified:` and `size:` typed in the search box work as in Windows (`kind:picture`, `size:tiny`). "…" › Pin to Quick access saves a search, and results show sooner in a big folder. Settings › Search › Show the search filter bar brings back the filter bar.
* **Keyboard shortcuts:** more of Windows 11's File Explorer keys work: Ctrl+1 to Ctrl+9 show that tab (and that tab of a Properties window), Ctrl+Shift+E opens the navigation pane down to the current folder, the keypad's plus, minus and asterisk open and close folders in the navigation pane, Ctrl+F5 refreshes, and Ctrl+Insert and Shift+Insert copy and paste files. Ctrl+Shift+1 to Ctrl+Shift+8 now work when typed, on any keyboard layout. Alt pressed alone moves the keyboard to the command bar, and Escape gives it back; the command bar's "…" is named See more. The Keyboard shortcuts window finds a shortcut by its keys however they are typed ("ctrl shift e"), and its scroll bar no longer covers the keys.
* **Tabs:** Shift+F10 or the Menu key on a focused tab opens its menu, and Escape gives the keyboard back to the tab. F6 reaches the tab in front, and no outline is left on the tab strip after files are dropped on a tab.
* **Views:** Compact view spaces Details, Tiles, Content and the navigation pane as Windows 11's Compact view does. Group headings are drawn as Windows 11 draws them: the title in regular weight, a quarter larger than the names, with no line after it.
* **Names and sizes:** with Hide extensions for known file types on, every type the desktop knows hides its extension, `sunset.png` and `data.json` included. The Details pane and tooltips write sizes as the status bar does, and the Size column is always wide enough for "9,999,999 KB". Renaming and new items drop periods and spaces at the end of a name, erasing the whole name in place keeps the old one, and names with a line break or that aren't valid UTF-8 can be renamed, copied and recycled.
* **Copying and moving:** a paste no longer stops at the first unreadable folder or missing item: everything else is pasted, and that item is asked about in the progress window (Folder Access Denied, Item Not Found). A folder pasted or dropped into its own subfolder is refused with Windows 11's "Interrupted Action", "The destination folder is a subfolder of the source folder.". Undo after a partial copy or move reverses only what was done.
* **Recent files:** a Recent files row opens, copies, drags and shows Properties as the file it stands for, and says Item Not Found when that file is gone. As in Windows 11's Recent list, it can be copied but not cut, renamed or deleted.
* **Open and Save dialogs:** the dialog opens at the size it was last left at, and on GNOME a dialog whose app's window handle has a space in it now stays attached to that app instead of falling behind it.
* **Details:** dragging a column's edge past its start stops the column at its narrowest width instead of folding it to nothing.

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.16_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.16-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.16-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.16-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.16-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.15...v2.0.16

# 2.0.15 — 2026-11-08

OpenXplorer now looks and works much more like Windows 11's File Explorer, from the command bar, menus and status bar to Properties, This PC and the progress window. It also makes previews with the desktop's own thumbnailers in a sandbox, can paste a picture as a file, and offers to continue as administrator when a copy, move or delete is denied. Much of this release is the work of @addition-official and @clansty.

## Security
* Previews made by the desktop's own thumbnailers, new in this release, run in bubblewrap, as GNOME's Files runs them: with no network, no session bus and no other processes, a private empty home and `/tmp`, and only the previewed item of your files, read-only. Together they may use at most 2 GiB of memory, 64 processes and one processor's worth of time, at a lower priority than the app. Where bubblewrap is missing or can't run, no outside thumbnailer is started.
* A picture whose header asks for more than 64 megapixels (256 for a JPEG), a damaged picture, or one that takes longer than about 10 seconds to decode keeps its type icon instead of being decoded, in thumbnails, the Details pane's preview and custom icons, and is not handed to a thumbnailer either.
* **Continue**, offered when a copy, move or delete is denied, checks the location with the same refusals as the **Open as administrator** folder delete before it asks for a password: a folder other accounts can change, or one on a drive users can mount, is refused and the reason is shown. It uses the existing administrator paths and adds no new privilege mechanism. GVfs has no administrator Recycle Bin, so in a Recycle Bin delete Continue first asks whether to delete the item permanently.

## What's Changed
* **Look:** Windows 11's density, with 32 px rows, 48 px bars and 16 px icons, about 22 rows in a 900 px window. The title bar and tab strip, the file list's sort chevron, hover, selection and focus ring, and the menus' rounded corners, spacing and fade-in are drawn as in Windows 11. The classic menu shows a bold Open and no shortcut text, menu rows show no tooltips, and the Back, Forward, Up and Refresh tooltips name where they lead. File types are named as Windows names them ("ODS Spreadsheet", "PNG File").
* **Command bar and status bar:** "…", View and This PC's commands are laid out as in Windows 11, and the Recycle Bin has Empty Recycle Bin and Restore all items there. The status bar reads like Windows 11's: the item count, the selection and its size, and the Details and Large icons toggles.
* **Views:** new Tiles and Content views (Ctrl+Shift+7 and Ctrl+Shift+8), which keep a folder's groups. Groups collapse and expand under their headings in Details, Tiles and Content. In Details, a click anywhere on a row selects it, a rubber band can start beside a name, and Ctrl+plus on the number pad or the column titles' menu sizes the columns to fit. New users start with the Details pane closed and en-US dates written as 9/13/2026.
* **Details pane:** laid out as in Windows 11: the picture, the name, Share, Properties and the file's details, photo details included.
* **Navigation pane:** in Windows 11's order: Home, the pinned folders, then This PC and Network. This PC, Network and drives have Windows 11's right-click menus, and the Map network drive button below the pane is gone (it stays in those menus and in "…"). **Recent files** now opens, and its rows offer Open file location.
* **This PC and Network:** This PC shows drives and network locations as tiles with a capacity bar, in collapsible groups. Network lists the computers on your network as items, with an info bar when discovery is off. A drive can be copied and pasted or dragged into a folder as a shortcut, as in Windows. Map network drive, Enter network credentials and Disconnect use Windows 11's layout and words, and Map network drive offers only free drive letters.
* **Address bar and keys:** a chevron before the crumbs lists the top-level places, a long path folds its first crumbs into «, and a crumb's menu lists every subfolder. The keyboard reaches the « and the chevron, and every Tab stop shows where the keyboard is. Address bar suggestions have 40 px rows and show the current one with a light fill and a blue bar; Up and Down wrap back to what you typed, and Escape puts it back. F3 goes to search, Space only selects, and scrolling over the address bar no longer changes folder. The file list's focused item is outlined only while the list has the keyboard.
* **Menus and dragging:** right-click menus are laid out as in Windows 11 24H2: the top strip's Cut, Copy, Rename, Share and Delete buttons carry labels, with thin lines between them, and the strip sits on the side nearest the pointer; Settings › Appearance › Buttons in the right-click menu can keep it always at the top or the bottom instead. This PC's group headings have Collapse group, Expand all groups and Collapse all groups, as the file list's do. Submenus fly out to the side on hover. Show more options has Send to: a compressed folder, a shortcut on the desktop, Documents, a mail recipient, drives and Bluetooth devices. A right-button drag asks Copy here, Move here or Create shortcuts here, and a drag says what a drop will do ("Move to Documents"). New lists Windows 11's items and creates each file at once, ready to rename. Open with chooses an app as Windows 11 does: the current default, suggested apps, More apps, Just once and Always.
* **Copying, moving and deleting:** Delete sends items to the Recycle Bin without asking, and a permanent delete asks Windows' Yes or No question. Copy, cut and drag take up to 100,000 items, and a folder held under a drag no longer opens. The progress window asks Replace or Skip Files, with a File Conflict window to compare both files, and asks about every failed item in Windows 11's words, with nothing reported afterwards; the Operation result dialog is gone. Compress and extract show their progress there too. A new setting lets Replace overwrite the old file as Windows does; by default it still goes to the Recycle Bin first, and cancelling the copy brings it back.
* **Renaming:** the part of the name Windows 11 selects is selected, shortcuts are treated as Windows treats them, Windows' forbidden characters are refused as you type, and a taken name offers "name (2)".
* **Properties:** every Properties window has Windows 11's fixed size and 9-point text. Files gain a Details tab, local folders the whole Customize tab (folder templates, a folder picture and Change Icon's grid of icons), drives Windows 11's used and free space ring without counting their files, and several items show their names, Read-only and Hidden. A folder that is a mount point shows as a folder, and Read-only stays in step with a change made on the Security tab.
* **Folder Options:** its own compact window, with Windows 11's General, View and Search tabs: Browse folders, Privacy, the View tree and the search options.
* **Open and Save dialogs:** laid out as Windows lays them out. The name is drawn selected only while it has the keyboard, and a window opened from inside a dialog belongs to it.
* **Recycle Bin:** a restore that meets a taken name asks Replace or Skip Files, also when two items go back to the same name.
* **Search:** results are a step in the tab's history ("Search Results in Documents"), so Back and Forward move between a folder and its results, also in a middle-clicked tab, and files whose text matches are kept.
* **Thumbnails and clipboard:** the desktop's own thumbnailers make previews of videos and other files, also when installed outside `/usr` or on NixOS, and pictures no gdk-pixbuf loader declares get previews. Paste writes a picture on the clipboard, such as a screenshot, as a new image file, and Copy and Cut also put the items' paths on the clipboard as text; Settings › Files & folders › Clipboard can turn either off. Open in Terminal can start kitty, and pasting into a folder opened through a symbolic link works.
* **Fixes:** the file list is drawn again after "Working on it..." on a slow share, instead of staying blank. A hovered submenu no longer opens after the keyboard moves on. Select all, Select none and Invert selection work on This PC's drives. A template given to subfolders is kept when only the folder changes later. Tiles and Content write sizes as the status bar does.

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.15_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.15-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.15-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.15-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.15-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.14...v2.0.15

# 2.0.14 — 2026-11-05

## Security
* Deleting a whole folder permanently while using **Open as administrator** no longer goes through GVfs, which deleted it by path as root. OpenXplorer now asks for administrator authentication and deletes it with its own small helper, which holds each folder open while it empties it, so another user who swaps a folder inside it for a shortcut cannot redirect the deletion, and nothing on another drive is entered. This replaces the refusals in 2.0.12 and 2.0.13: folders in a user's home, `/tmp`, `/var/tmp`, group-writable folders such as `/var/log`, and folders on removable drives, drives other users can mount and network shares can be deleted this way again. A drive mounted inside the folder is left in place and named. A shortcut on the way to the folder is followed only when it belongs to the administrator on the system drive and nobody else can change the folders above it. In the Flatpak, a whole folder still can't be deleted under **Open as administrator**. Single files and links are deleted as before.

## What's Changed
* fix(tabs): Don't crash on Wayland when a tab is dragged out quickly by @AKolenda in https://github.com/AKolenda/openxplorer/pull/199
* feat(updates): Pop up new releases, show Update in the bars and bring back the Settings gear by @AKolenda in https://github.com/AKolenda/openxplorer/pull/198
* fix(focus): Return the keyboard to the file list after navigating or editing the address by @clansty in https://github.com/AKolenda/openxplorer/pull/197
* fix(ops): Delete admin:// folders through a pinned walk, building on #192 by @addition-official in https://github.com/AKolenda/openxplorer/pull/196

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.14_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.14-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.14-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.14-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.14-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.13...v2.0.14

# 2.0.13 — 2026-11-03

## Security
* Deleting a folder permanently while using **Open as administrator** is now also refused, before anything is deleted, when the folder or a folder on the way to it is on a drive an ordinary user can mount or plug in, wherever that drive is mounted, or when such a drive can be mounted on the way to the folder or inside it. That covers drives with a `user`, `users`, `owner`, `group` or `x-udisks-auth` entry in `/etc/fstab`, drives a user mounted, and removable, USB, SD card, FireWire, Thunderbolt and loop devices. Internal drives mounted through `/etc/fstab`, the root filesystem and a separate `/home` partition are unaffected.

## What's Changed
* fix(ops): Refuse administrator folder deletes on drives a user can mount by @AKolenda in https://github.com/AKolenda/openxplorer/pull/194

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.13_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.13-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.13-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.13-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.13-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.12...v2.0.13

# 2.0.12 — 2026-11-03

## Security
* Deleting a folder permanently while using **Open as administrator** is now refused, before anything is deleted, when other user accounts can change that folder, a folder inside it or a folder on the way to it, when it is on a drive whose permissions can't be checked, or when a drive is mounted at or inside it. Single files and links are deleted as before. This means some folders can no longer be deleted this way, such as folders in a user's home, `/tmp` and other shared or group-writable system folders, and folders on removable drives; in the Flatpak, every folder delete under **Open as administrator** is refused.
* A network share that another application asks OpenXplorer to show (Show in folder) is no longer connected to on its own: its tab says the share is not mounted until you choose **Try again**.

## What's Changed
* feat(look): fix the selection band, open ZIPs like folders and match Windows 11 Explorer's menus and defaults by @AKolenda in https://github.com/AKolenda/openxplorer/pull/183
* fix(ops): Claim the transfer panel in one place that refuses a busy window by @addition-official in https://github.com/AKolenda/openxplorer/pull/176
* fix(details): Hide folders' item counts as soon as the setting is turned off by @addition-official in https://github.com/AKolenda/openxplorer/pull/175
* fix(clipboard): Quote each path in Copy as path, as Windows does by @addition-official in https://github.com/AKolenda/openxplorer/pull/168
* chore(deps): bump next from 16.4.2 to 16.4.3 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/171
* feat(new): Create a text document at once and rename it in place by @addition-official in https://github.com/AKolenda/openxplorer/pull/174
* fix(search): Reuse SQLite connections so the WAL stays in place by @clansty in https://github.com/AKolenda/openxplorer/pull/187
* fix(dialogs): Save to network folders and remember each app's last folder by @addition-official in https://github.com/AKolenda/openxplorer/pull/178
* fix(integration): Open Show in folder by the setting, at the share's address by @addition-official in https://github.com/AKolenda/openxplorer/pull/180
* chore(deps): bump crc32fast from 1.5.2 to 1.5.3 in /native by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/159
* chore(deps): bump rustix from 1.1.5 to 1.1.6 in /native by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/170
* chore(deps): bump lzma-rust2 from 0.22.0 to 0.24.0 in /native by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/172
* perf(search): Keep each root's entry count instead of counting it by @clansty in https://github.com/AKolenda/openxplorer/pull/186
* perf(search): Skip build output and installed dependencies when indexing by @clansty in https://github.com/AKolenda/openxplorer/pull/188
* feat(rename): Rename several selected items at once, as Windows Explorer does by @addition-official in https://github.com/AKolenda/openxplorer/pull/184
* fix(view): Show at once that a slow location is being opened, as Explorer does by @addition-official in https://github.com/AKolenda/openxplorer/pull/185
* chore(deps-dev): bump wrangler from 4.151.0 to 4.154.0 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/173
* fix(tabs): Drag tabs as Chrome does on Wayland, keeping the window still by @addition-official in https://github.com/AKolenda/openxplorer/pull/177
* feat(properties): Redo Properties as Windows 11's Properties windows by @addition-official in https://github.com/AKolenda/openxplorer/pull/179
* feat(transfers): Show running operations in a Windows-style progress window by @addition-official in https://github.com/AKolenda/openxplorer/pull/190
* fix(ops): Refuse administrator deletes of folders other users can change by @AKolenda in https://github.com/AKolenda/openxplorer/pull/192
* fix(integration): Don't connect to a share opened over D-Bus until asked by @AKolenda in https://github.com/AKolenda/openxplorer/pull/191

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.12_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.12-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.12-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.12-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.12-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.11...v2.0.12

# 2.0.11 — 2026-11-02

## What's Changed
* fix(search): stop shown search results from refreshing while the cache changes by @AKolenda in https://github.com/AKolenda/openxplorer/pull/181

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.11_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.11-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.11-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.11-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.11-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.10...v2.0.11

# 2.0.10 — 2026-10-30

## What's Changed
* feat(i18n): Add a Simplified Chinese translation, keeping English the default by @AKolenda in https://github.com/AKolenda/openxplorer/pull/166 (translation by @clansty, from https://github.com/AKolenda/openxplorer/pull/165)

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.10_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.10-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.10-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.10-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.10-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.9...v2.0.10

# 2.0.9 — 2026-10-29

## What's Changed
* fix(rename,views): keep the rename field open and turn item check boxes off by default by @AKolenda in https://github.com/AKolenda/openxplorer/pull/162
* fix(search): stop a word found only in the extension from matching by @AKolenda in https://github.com/AKolenda/openxplorer/pull/164

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.9_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.9-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.9-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.9-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.9-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.8...v2.0.9

# 2.0.8 — 2026-10-23

## What's Changed
* fix(properties,shortcuts): follow up Codex review on Size on disk and Super+E records by @addition-official in https://github.com/AKolenda/openxplorer/pull/136
* fix(menus): show submenus in the same popup as their menu by @addition-official in https://github.com/AKolenda/openxplorer/pull/135
* fix(files): do nothing when a cut item is pasted into its own folder by @addition-official in https://github.com/AKolenda/openxplorer/pull/134
* revert(devices): remove the read-only drive notice and greyed-out commands from #71 by @addition-official in https://github.com/AKolenda/openxplorer/pull/137
* revert(notifications): stop sending a desktop notification when a file operation ends by @addition-official in https://github.com/AKolenda/openxplorer/pull/139
* fix(keys): keep Delete away from files behind an open dialog by @addition-official in https://github.com/AKolenda/openxplorer/pull/151
* revert(ui): stop showing confirmation messages Windows Explorer does not show by @addition-official in https://github.com/AKolenda/openxplorer/pull/141
* fix(rename): cancel a pending slow-click rename on commands and keep it on the clicked item by @addition-official in https://github.com/AKolenda/openxplorer/pull/153
* fix(transfers): name the real file when a copy fails by @addition-official in https://github.com/AKolenda/openxplorer/pull/146
* feat(keys): add Explorer's Ctrl+E, Ctrl+D, F11 and Alt+P by @addition-official in https://github.com/AKolenda/openxplorer/pull/144
* revert(menus): keep New and Paste on in folders you cannot write to by @addition-official in https://github.com/AKolenda/openxplorer/pull/138
* fix(delete): move items to the Recycle Bin wherever it works by @addition-official in https://github.com/AKolenda/openxplorer/pull/145
* fix(ops): show no result dialog after the user cancels by @addition-official in https://github.com/AKolenda/openxplorer/pull/147
* fix(menus): show menus in full when they fit on the monitor by @addition-official in https://github.com/AKolenda/openxplorer/pull/148
* feat(share): make the command bar Share button email the selected files by @addition-official in https://github.com/AKolenda/openxplorer/pull/149
* feat(views): replace Adjust view display style with Windows Folder Options by @addition-official in https://github.com/AKolenda/openxplorer/pull/150
* revert(ops): stop showing a message and Undo button after a file operation by @addition-official in https://github.com/AKolenda/openxplorer/pull/140

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.8_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.8-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.8-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.8-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.8-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.7...v2.0.8

# 2.0.7 — 2026-10-23

## What's Changed
* feat(defaults): include other apps' Open and Save dialogs in Make OpenXplorer default by @AKolenda in https://github.com/AKolenda/openxplorer/pull/132
* fix(native,web): resolve safety, correctness, and performance bugs by @AKolenda in https://github.com/AKolenda/openxplorer/pull/126
* feat(devices): format drives in OpenXplorer's own Format dialog by @AKolenda in https://github.com/AKolenda/openxplorer/pull/133
* feat(archives): press Enter in the Extract dialog to extract by @AKolenda in https://github.com/AKolenda/openxplorer/pull/142
* chore(web): Upgrade Next.js to 16.4.2 by @AKolenda in https://github.com/AKolenda/openxplorer/pull/152
* perf(delete): Ask a share once per file instead of three times when deleting by @AKolenda in https://github.com/AKolenda/openxplorer/pull/154
* feat(defaults): send GTK 3 apps' Open and Save dialogs to OpenXplorer by @AKolenda in https://github.com/AKolenda/openxplorer/pull/143

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.7_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.7-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.7-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.7-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.7-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.6...v2.0.7

# 2.0.6 — 2026-10-13

## What's Changed
* ci(checks): validate website and dependency changes before merge by @AKolenda in https://github.com/AKolenda/openxplorer/pull/108
* fix(web): render standalone designs with the pinned compiler by @AKolenda in https://github.com/AKolenda/openxplorer/pull/110
* fix(release): preserve package inputs and check publication data by @AKolenda in https://github.com/AKolenda/openxplorer/pull/109
* fix(capture): run native builds from home-directory checkouts by @AKolenda in https://github.com/AKolenda/openxplorer/pull/111
* fix(archives): bound decoder memory for compressed files by @AKolenda in https://github.com/AKolenda/openxplorer/pull/112
* fix(launchers): bound metadata reads during file dragging by @AKolenda in https://github.com/AKolenda/openxplorer/pull/114
* fix(mounts): scope rollback to owned setup changes by @AKolenda in https://github.com/AKolenda/openxplorer/pull/115
* fix(search): cap listed matches before showing results by @AKolenda in https://github.com/AKolenda/openxplorer/pull/116
* perf(native): reduce cache, sorting and progress overhead by @AKolenda in https://github.com/AKolenda/openxplorer/pull/113
* feat(dialogs): make Brave's downloads, Save as PDF and uploads reach OpenXplorer's dialogs by @AKolenda in https://github.com/AKolenda/openxplorer/pull/107
* feat(views,search): Ctrl-only item check boxes and experimental frequent-folder indexing by @AKolenda in https://github.com/AKolenda/openxplorer/pull/106

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.6_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.6-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.6-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.6-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.6-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.5...v2.0.6

# 2.0.5 — 2026-10-12

## What's Changed
* fix(ci): stop waiting 10 s on zombie processes after each test binary by @AKolenda in https://github.com/AKolenda/openxplorer/pull/90
* feat(drag): move a plain drag within a drive and copy it across drives by @addition-official in https://github.com/AKolenda/openxplorer/pull/91
* feat(properties): show Size on disk like Windows Explorer by @addition-official in https://github.com/AKolenda/openxplorer/pull/93
* feat(rename): ask before a rename changes a file's extension by @addition-official in https://github.com/AKolenda/openxplorer/pull/94
* feat(integration): let Super+E open OpenXplorer on KDE Plasma by @addition-official in https://github.com/AKolenda/openxplorer/pull/95
* feat(files): make a new folder at once and rename it in place, as Windows does by @addition-official in https://github.com/AKolenda/openxplorer/pull/100
* fix(menus): disable New and Paste in a folder you cannot write to by @addition-official in https://github.com/AKolenda/openxplorer/pull/101
* fix(views): make Apply to all folders apply the choices in the dialog by @addition-official in https://github.com/AKolenda/openxplorer/pull/103
* fix(notifications): make Show after a delete open the Recycle Bin by @addition-official in https://github.com/AKolenda/openxplorer/pull/102
* chore(deps): bump next from 16.3.8 to 16.4.0 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/96
* chore(deps-dev): bump wrangler from 4.147.0 to 4.148.0 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/97
* feat(files): name copies like Windows Explorer ("name - Copy", "name - Copy (2)") by @addition-official in https://github.com/AKolenda/openxplorer/pull/92
* fix(views): let Apply to all and Reset cover Downloads' Group by by @addition-official in https://github.com/AKolenda/openxplorer/pull/104
* fix(views): let an empty folder take right-click, paste and drops by @addition-official in https://github.com/AKolenda/openxplorer/pull/98
* feat(views): show an empty folder as Windows Explorer does by @addition-official in https://github.com/AKolenda/openxplorer/pull/99

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.5_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.5-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.5-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.5-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.5-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.4...v2.0.5

# 2.0.4 — 2026-10-09

## What's Changed
* ci(repo): Require Conventional Commits pull request titles by @AKolenda in https://github.com/AKolenda/openxplorer/pull/78
* fix(dialogs): keep shares from blocking, say why Save can't save, filter both panes, guard Close by @addition-official in https://github.com/AKolenda/openxplorer/pull/73
* chore(deps-dev): bump wrangler from 4.145.0 to 4.147.0 by @dependabot[bot] in https://github.com/AKolenda/openxplorer/pull/79
* ci(repo): Require a Model line in PRs and protect the release runner and Cloudflare token by @AKolenda in https://github.com/AKolenda/openxplorer/pull/83
* ci(release): Retry failed release and deploy jobs on main by @AKolenda in https://github.com/AKolenda/openxplorer/pull/84
* fix(views): keep a folder's expand arrow inside its row's highlight by @addition-official in https://github.com/AKolenda/openxplorer/pull/86
* fix(views): show item check boxes as Windows 11 does by @addition-official in https://github.com/AKolenda/openxplorer/pull/85
* feat(settings): lay out the Settings page anew by @addition-official in https://github.com/AKolenda/openxplorer/pull/82
* fix(security): run a dropped-on file only when it really is a program by @addition-official in https://github.com/AKolenda/openxplorer/pull/89 (GHSA-9x68-px3w-xgg8)

## Packages
Download them from the assets below.

| Package | For |
| --- | --- |
| `openxplorer_2.0.4_all.deb` | Zorin OS 18, Ubuntu 24.04 and newer, Debian 13 (OpenXplorer 1.1.x offers it in **Check for updates**) |
| `openxplorer-2.0.4-1.fc*.x86_64.rpm` | Fedora |
| `openxplorer-2.0.4-1.opensuse_tumbleweed.x86_64.rpm` | openSUSE Tumbleweed |
| `openxplorer-2.0.4-1-x86_64.pkg.tar.zst` | Arch Linux |
| `io.winspace.Development.flatpak` | Any distribution with Flatpak |
| `openxplorer-2.0.4-source.zip` | Corresponding source (AGPL-3.0-only) |
| `SHA256SUMS` | Checksums of every file above |

**Full Changelog**: https://github.com/AKolenda/openxplorer/compare/v2.0.3...v2.0.4

# 2.0.3 — 2026-10-06

Windows Explorer's Group by, safer copies and archives, drives that are
read-only or gone, and Open and Save dialogs that no longer freeze or get
stuck.

- Group by, as in Windows Explorer: Sort > Group by groups a folder apart
  from its sort, so a folder grouped by date modified can be sorted by name
  within each group. The choices are Name (A - H, I - P, Q - Z), Date
  modified (Today, Yesterday, ... A long time ago), Type, Size, Date
  created, Same as sort (the former Show in groups) and (None). Downloads
  is grouped by date modified until another choice is made there. The Sort
  menu now matches Explorer's: Name, Date modified and Type, with Size and
  the further keys under More. The first group's heading is no longer
  hidden when a grouped folder opens.
- No more crash when Details columns change while groups are shown, such as
  going Back from the Recycle Bin to Downloads grouped by date.
- Group headings keep their counts right ("Today (3)") as files are added
  or removed, and date groups move on at midnight: today's files become
  Yesterday's without opening the folder again.
- Turning groups off in a long Details list no longer crashes with GTK 4.22
  ("gtk_list_item_manager_ensure_items"), so (None) is saved and the groups
  go away. The headings now come off before the list changes and go back on
  after, whenever the grouping changes.
- Choosing an item in a side menu, such as Sort > Group by > Date
  modified, closes every menu, and a click anywhere in the window closes
  any menu still open. On KDE Plasma the Sort menu could stay on screen
  until a window of another app was clicked.
- An Open or Save dialog can no longer get stuck with Save, Cancel and
  Escape doing nothing:
  - "Replace it?" is asked inside the dialog, not in a window of its own
    that could open out of sight and take every click and key.
  - The dialog answers only once its window really closes. A window that
    refused to close (an update installing, files being written in it)
    used to keep a dead dialog after answering; now it says why and the
    dialog stays usable.
  - No tab can be moved into a dialog, which made closing it ask about
    tabs.
  - Escape cancels with Caps Lock or Num Lock on.
  - Opening a window no longer waits for the Recycle Bin's watch, which
    could hold the whole app, an open dialog included, while a network
    share or drive stopped answering.
- An Open or Save dialog opened by another application now belongs to that
  application's window on Wayland, as Windows' dialog and KDE's own do: it
  stays above the window, and the window cannot be used until the dialog
  is answered or cancelled. The other OpenXplorer windows stay usable. This
  needs a compositor with xdg-foreign and xdg-dialog (KDE Plasma 6.1 or
  newer) and GTK 4.22 or newer; under X11 the dialog is a window of its
  own, as before.
- A drive Linux mounted read-only, such as the Windows drive of a
  dual-boot computer while Windows is hibernated or used Fast startup,
  is noticed: New, Paste, Cut, Rename, Duplicate and Delete are turned
  off there and say why, Copy still works, and the status bar shows
  "Read-only drive" with what to do (shut Windows down fully, then mount
  the drive again). A write that still fails there says the drive is
  read-only instead of the bare "Read-only file system".
- Copying to a Windows drive (NTFS), or to a FAT or exFAT stick, no
  longer creates names Windows cannot use. A device name such as CON,
  PRN, AUX, NUL, COM1 or LPT1 (also with an extension, like `nul.txt`)
  and a name ending in a dot or a space are asked about like names with
  forbidden characters: Rename gives the item a name Windows opens
  (`_nul.txt`, `notes_`), Skip leaves it out, and "Do this for all such
  items" covers the rest of the copy.
- A tab showing a USB drive that was unplugged, or a share or disk that
  was unmounted by another program, no longer keeps showing the old
  files. Every tab and split pane on it drops them and says "This
  location is unavailable: the drive or network share that holds this
  folder was disconnected", with Try again, which lists the folder once
  the drive or share is back.
- The Checksums tab no longer hangs on a named pipe (FIFO): a pipe, a
  device or a socket is refused at once with a message, since it has no
  contents to sum and reading a pipe waits forever for a writer, which
  Cancel could not stop. Closing a window now also stops its folder-size
  scan and the work of its Properties dialogs, which kept running.
- Copying or moving a folder no longer fails as a whole when one file
  inside it cannot be read (a locked or protected file, a socket, a pipe
  or another special file). As in Windows Explorer, OpenXplorer asks about
  that file by its path inside the folder: Retry copies only it again,
  Skip or Skip all leave only it out, and the rest of the folder is
  copied. The files left out are listed at the end, and a move keeps them,
  with their folders, where they were.
- Copying files out of a ZIP opened like a folder no longer fails because
  of one bad item elsewhere in the ZIP, such as a symbolic link: only the
  items you copy are checked. A link or special file inside a copied
  folder, which the folder view hides, is left out, and the message says
  so. Extract all still refuses a ZIP with such items.
- TAR archives get the ZIP safety limits they were missing. A compressed
  TAR that unpacks to over 1,000 times its size (a "TAR bomb") is refused
  before anything is extracted, as such a ZIP is: each file counts its
  share of the archive's compressed size. A crafted size near the largest
  number a header can hold is a damaged archive instead of a crash in
  debug builds. And a TAR's file names are kept only up to 32 MiB, as for
  a ZIP's directory, so a 1.3 MB archive of long names no longer takes
  2.4 GB of memory to list; it says its names are too long instead.
- A file list at its top stays at its top when files come before the one
  at the top edge, in every view: in an Open or Save dialog switching
  from one file type to more (`*.svg`, then All files) no longer scrolls
  the list down past its first files. GTK kept the row that was at the
  top edge there. A position restored by Back or a tab switch, a file the
  window scrolls to and a list scrolled down by hand are left alone.
- Folder views, as in Windows' Folder Options: the view display style
  dialog (View > Adjust view display style…) has "Apply to all folders",
  which makes every folder show the current folder's view and forget its
  own, and "Reset folders", which makes every folder forget its view and
  show the default one. Both ask first, and every open window follows at
  once.
- Open and Save dialogs no longer freeze the app when their folder is on a
  network share that stopped answering. The dialog checks the caller's
  folder, typed names and files it would replace off the main thread and
  waits at most three seconds: a folder that does not answer opens the
  dialog in the home folder, and Save or Open says the share is not
  answering. A file opened from such a share is sent as read-only.
- The right-click menu of a This PC or Network card no longer crashes the
  app when the page is drawn again while it is open (a drive or share
  connecting, a server being found, or the menu's own Remove or Sign out).
- Deleting permanently (Shift+Delete, or Delete where there is no Recycle
  Bin) never goes into another drive. A folder where a drive, share or bind
  mount is mounted is refused with "… is where a drive or share is mounted",
  and a folder with one mounted inside it is refused before anything is
  deleted, naming the mount. Before, the deletion went into the mounted
  drive, deleted its files and only failed at the end with "Device busy".
- Settings' small grey text is no longer cut off at the top or bottom
  (#34). With GTK 4.22's Vulkan and NGL renderers, Segoe UI drawn at a
  fractional size such as 12.5 pixels could lose the tops or bottoms of
  its letters. Settings' descriptions and notes are now 12 pixels and its
  titles 14, and every font size is rounded to a whole pixel at every text
  size.

# 2.0.2 — 2026-10-04

More of Windows 11 File Explorer's behaviour: ZIPs, the Open and Save
dialogs, Delete, Compact view and the navigation pane.

- Extract all works like Windows Explorer's: it appears in the command bar
  while a ZIP is selected, and its dialog is as short as Explorer's, with
  one field, "Files will be extracted to this folder", filled in with the
  ZIP's folder and name, and Browse…. A missing folder is created; an
  existing one (such as Downloads) receives the files directly, asking
  before any file is replaced; a ZIP holding one folder of the same name is
  no longer nested (`tidewater/tidewater`). The counts, notes and Open in
  archive manager are behind the (i) button; a password-protected ZIP says
  so straight away and offers the archive manager, which no longer reopens
  the archive in OpenXplorer when OpenXplorer is the default for ZIPs.
- ZIPs can open like folders, as in Windows Explorer: Settings > Windows &
  tabs > Open ZIP files > Like a folder (Windows). The ZIP opens in the tab,
  with the address bar, crumbs, Back and Up working through it, Extract all
  in the bar, and Copy, Paste and dragging items out (as real copies). It
  stays read-only. The default, In a pop-up window, keeps today's window.
- Copies made from inside a ZIP are cleaned up: a file opened from a ZIP no
  longer leaves its copy in memory until logout (it is removed ten minutes
  after it was opened), and items copied or dragged out are removed after a
  day, when OpenXplorer starts or copies again.
- Open and Save dialogs behave more like Windows':
  - Escape closes the dialog while a file is selected in the list,
    instead of only clearing the selection.
  - The keyboard starts in File name with the name selected (without its
    extension), so typing replaces it instead of jumping through the
    file list.
  - Open dialogs have a File name box too; File name takes a path from the
    folder shown, `~/...` or a full path, and a folder typed there opens.
  - Save adds the chosen type's extension to a name without one, Chrome's
    types included; a name that ends in a dot is saved without one.
  - A file typed in the address bar is chosen instead of being opened in
    another application; in a Save dialog, that file or one double-clicked
    is replaced after asking.
  - Alt+Left, Alt+Right and Alt+Up work from the File name box.
  - Ctrl+Q cancels the dialog instead of closing every window. Ctrl+N,
    Open file location in new tab or new window, and Split view open
    nothing from it.
  - A dialog for one file keeps one item selected.
  - Several files selected in an Open dialog for several are all chosen:
    File name lists them in quotes (`"a.txt" "b.txt"`), and a quoted list
    typed there opens every file in it.
- Holding Shift while clicking Delete, in the command bar, the right-click
  menu or the folder tree's menu, deletes permanently after asking, as in
  Windows Explorer. Before, only the Shift+Delete key did.
- The note at the bottom of the Details pane ("Select an item to see its
  properties…") uses the pane's whole width instead of a narrow column.
- Compact view, as in Windows 11: View > Compact view, and the same switch
  in Settings > Appearance > Files and folders, draws the Details rows and
  the navigation pane's rows closer together, so more items fit. Off by
  default. (Not the List layout, which Dolphin calls "Compact".)
- The arrows beside This PC and Network in the sidebar now collapse and
  expand those sections, as in Windows, with their own highlight; Left
  and Right on the section's row do the same from the keyboard. Clicking
  the name still opens the place. While the open place is inside a
  collapsed section, the section's row is highlighted.
- Settings > Appearance > Layout > "Hide expand arrows", as in Windows:
  the navigation pane's arrows (This PC, Network and the folder tree)
  show only while the pointer is over the pane or keyboard focus is in
  it. The arrows show by default. The file list's folder arrows stay
  with Settings > Appearance > Files and folders > "Expandable folders".

# 2.0.1 — 2026-10-02

Most of the gaps left by 2.0.0 are closed: 635 of the tracked behaviours of
Dolphin, Windows 11 File Explorer and the 1.x app are now native. The 67 still
open are listed in [native/BACKLOG.md](native/BACKLOG.md).

- **Views:** a Compact view, Dolphin's per-folder view properties ("Remember
  display style for each folder"), Show in groups (headed groups in Details),
  more sort keys, configurable columns, zoom with Ctrl+wheel and thumbnail
  previews from the desktop's thumbnail cache.
- **Split panes** (F3), each with its own tabs, history and selection, and a
  folder tree that expands folders in place in Details.
- **Sessions:** with Settings > Windows & tabs > "Restore previous tabs at
  startup" on, the tabs, split panes and histories come back at the next
  start.
- **Tabs:** tab numbers, Close other tabs, reopen closed tabs
  (Ctrl+Shift+T), open several folders in tabs, and closing or quitting is
  guarded while files are written.
- **File operations:** Undo and Redo for copy, move, rename, new items,
  duplicates, links and Recycle Bin; batch rename; New link; a richer name
  conflict dialog; per-file progress; independent transfer jobs with speed,
  remaining time and their own Cancel; a report of what an interrupted copy
  left behind.
- **Navigation and commands:** breadcrumb subfolder menus, Back/Forward
  history menus, typed-address history and completion, Recent locations,
  template menus for New, offline help and a shortcuts list, opt-in service
  actions and Open as administrator (asks first, through GVfs and polkit).
- **Network:** SFTP, FTP, WebDAV and NFS besides SMB, with servers found on
  the network; Disconnect for remote mounts; the Sharing tab in Properties.
- **Search:** file contents, wildcards, live search of folders without an
  index, saved searches, and Kind and Date filters.
- **Selection and keyboard:** rubber-band selection, type-ahead, F6/F8 focus
  cycling and screen-reader names and announcements.
- **Look:** accent colours from Zorin and the desktop portal, desktop text
  scaling, emblems.
- **Optional: other applications' Open and Save dialogs in OpenXplorer.**
  Settings > Default apps > "Apps' Open and Save dialogs" > Enable makes
  applications that use the desktop portal (Chrome, Firefox, Flatpak apps)
  choose and save files in an OpenXplorer window. It is off until enabled,
  keeps every other portal backend, and Restore Open and Save dialogs undoes
  it. The Flatpak cannot offer it. On KDE Plasma, Enable also adds a login
  script, `~/.config/plasma-workspace/env/openxplorer-file-dialogs.sh`, that
  sets `PLASMA_INTEGRATION_USE_PORTAL=1`, so KDE's own apps (Plasma and its
  widgets, Kate, System Settings) follow from the next login; Restore
  removes it, and a file of the user's with that name is left alone.
- **Flatpak:** Show in folder works inside the sandbox and the System theme
  follows a dark desktop.
- **Translations:** the interface uses message catalogues; no reviewed
  language ships yet.
- The Python app of 1.x is no longer in the source tree; its last release is
  1.1.4 and its final sources are `desktop/` at tag v2.0.0.

## Known gaps

The open items, the owner decisions still pending and the hardware acceptance
still owed (SMB servers other than the maintainer's, phones, USB drives,
Orca, mixed-DPI Wayland) are listed in [native/BACKLOG.md](native/BACKLOG.md).

Rollback: `sudo apt install --allow-downgrades ./openxplorer_2.0.0_all.deb`
returns to 2.0.0; settings and saved passwords are shared.

# 2.0.0 — 2026-09-28

OpenXplorer is now a native GTK 4 application written in Rust. It replaces the
Python/WebKitGTK app of 1.x under the same name, command, application ID
(`io.winspace.Development`), settings, pins, search cache and saved SMB
passwords. OpenXplorer 1.1.x offers it in **Check for updates**.

- The same Windows 11 File Explorer look, now drawn with native GTK 4 widgets
  instead of a web view.
- Microsoft Fluent icons for folders, files, drives and commands.
- A categorised Settings page: a category list on the left, one category at
  a time on the right.
- Undo and redo (Ctrl+Z, Ctrl+Shift+Z) for copy, move, rename, new files and
  folders, and Move to Recycle Bin.
- Drop files onto a program or script to run it with those files.
- Tear a tab out into a new window, or drag it onto another window to merge
  it.
- Pinned folders are indexed for search by default.
- Packages for more distributions: the `.deb` for Zorin OS 18, Ubuntu 24.04
  and newer and Debian 13; RPMs for Fedora and openSUSE and a package for Arch
  Linux where the release lists them; and a Flatpak bundle for every
  distribution with Flatpak, including those whose GTK is older than 4.14.
- The Python app in `desktop/` is deprecated and no longer shipped (its sources remain at tag v2.0.0).

## Known gaps

- The **Location** tab of a known folder's Properties (moving Documents,
  Downloads and the other user folders) is a placeholder.
- The mount assistant's **Location** section (choosing where a persistent
  share is mounted) is not available yet.
- A few network protocols that Dolphin offers beyond SMB are not supported.
- Not yet in the native app: searching within Settings, dropping onto
  `.desktop` launchers, creating links and batch rename.
- Behaviour that is implemented but not yet covered by an automated native
  test, and the hardware acceptance still owed (SMB servers other than the
  maintainer's, phones, USB drives), are listed in
  [native/BACKLOG.md](native/BACKLOG.md).
- Inside the Flatpak, "Show in folder" cannot be turned on, the System theme
  stays light on a dark desktop, and settings are kept apart from a
  distribution package's (native/packaging/README.md, "Differences inside the
  Flatpak").

Rollback: `sudo apt install --allow-downgrades ./openxplorer_1.1.4_all.deb`
restores the Python app; settings and saved passwords are shared.

Earlier releases: [desktop/CHANGELOG.md at tag v1.1.4](https://github.com/AKolenda/openxplorer/blob/v1.1.4/desktop/CHANGELOG.md).
