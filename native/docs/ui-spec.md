# OpenXplorer native UI specification

The visual contract for the GTK 4.14 skin in `native/crates/ox-app/resources/`.
The native app must look like the current Python/WebKit app
(`v2.0.0:desktop/ui/style.css`), moved closer to Windows 11 File Explorer (24H2)
and WinUI 3 where a sourced Windows value exists.

- **Units.** Logical pixels at 100 % text size. Every font size and every
  text-dependent height scales with the text-size setting (80–200 %), as in
  `v2.0.0:desktop/ui/text-size.js` and `native/crates/ox-app/src/theme/fonts.rs`.
- **"Current"** means `v2.0.0:desktop/ui/style.css` and `v2.0.0:desktop/ui/app.js` at this
  commit, plus the screenshots `apps/web/public/assets/screenshots/explorer-{light,dark}.png`
  and `/tmp/ox-work/gtk4-spike/shots/current-*.png`.
- **"Native"** means `native/crates/ox-app/resources/{style,light,dark}.css`
  and the captures `/tmp/ox-native-captures/native-browsing-{light,dark,narrow}.png`.
- **Tags.** *safe*: a change of no more than 2 px or a few luminance steps,
  which users will not notice side by side; apply it without review.
  *visible*: noticeable. Needs product-owner sign-off with before/after
  screenshots at 1440 × 900, light and dark.
- **"(observed, unverified)"** marks Explorer facts that no Microsoft document
  states. Measure them on a Windows 11 24H2 machine at 100 % scaling before
  relying on them.
- Measurements of the PNGs come from scanning pixel runs along fixed rows
  and columns, for example column x = 700 of `explorer-light.png`.

## Contents

1. [Principles](#1-principles)
2. [Sources](#2-sources)
3. [Tokens](#3-tokens) (colour, typography, icon sizes, radii, spacing, elevation, motion)
4. [Regions](#4-regions)
5. [Deviations](#5-deviations) (current app, native capture)
6. [GTK 4.14 CSS notes](#6-gtk-414-css-notes)
7. [Fonts, icons and licensing](#7-fonts-icons-and-licensing)
8. [GNOME integration and the Dolphin bar](#8-gnome-integration-and-the-dolphin-bar)
9. [Verification](#9-verification)

---

## 1. Principles

### 1.1 Identity to keep exactly

These define the product's look. The native app reproduces them to the pixel
and does not "improve" them away.

| Area | Keep |
|---|---|
| Layout order | Tab strip in the title bar → navigation row (Back, Forward, Up, Refresh, breadcrumb address, search) → command bar (New ▾ │ Cut, Copy, Paste, Rename, Share, Delete │ Sort ▾, View ▾, More ··· ⟶ Details) → sidebar │ content │ details pane → status bar. |
| Band heights | Title bar 42 (no border), navigation row 48, command bar 48, column header 32, status bar 30 (each of these four includes its 1 px border); row pitch 32. Windows 11's density (owner decision 2026-11-06, which replaced the identity's navigation row 62, command bar 55, column header 38 and row pitch 38, so about 22 rows fit a 900 px window instead of 17). |
| Widths | Tab 215, sidebar 210 plus a 6 px resizer, details pane 262, search 235, caption buttons 46. |
| Palette character | Neutral tab strip (`#f3f3f3` / `#202020`), a flat stand-in for Mica Alt; the active tab merges into a light chrome band; white (or `#202020`) content; soft blue selection `#e8f1fb` / `#263c50` with a faint blue edge. |
| Artwork | The project's own colour art (`folderIcon`, `appendFolderArt`, `zipFolderIcon`, `fileIcon`, `networkIcon` in `app.js`) and its own stroke glyphs (the `paths` table). Folder art: `#d99a22` back, `#ffce56` / `#f7bd40` front, `#fff0bd` paper. Network pipe: `#23873f` with `#62cf7c` / `#35a854` highlights. |
| Sizes | Row icons 16, sidebar icons 16, Large icons tiles 96, details preview 83. Windows 11's icon sizes (owner decision 2026-11-06; before it 21, 19 and 56). |
| Behaviour you can see | Breakpoints at 1190 / 960 / 680 px, text sizes 80–200 %, the classic Windows 10 (default) or compact Windows 11 context menu, the amber snapshot-tab marker, type-to-select feedback in the status bar, drag-to-pin highlighting, reduced-motion support. |

### 1.2 What "true to spec" means

1. If WinUI or Windows 11 has a sourced value for an element the app already
   has, converge on it when the change is *safe*. Queue *visible* changes for
   sign-off in the order given in §5.
2. Never remove an element or behaviour to match Windows. Rule 1 ("only gain
   functionality") outranks rule 3. Instead, every difference from Windows 11
   File Explorer, a gain or a feature Windows lacks included, is a setting
   whose Windows value is a line of `WINDOWS_SETTINGS`
   (`native/crates/ox-core/src/settings/windows_mode.rs`); for a feature
   Windows lacks, that value is off or hidden. Settings → General → Pure
   Windows mode sets every registered setting
   to its Windows value at once; it reads Custom while one of them differs,
   and turned off it puts the earlier values back. Once every difference is
   registered (the backlog lists those that are not yet), the mode is 1:1
   with Windows. §1.1's identity and each setting's default stay the app's own
   choice, and the switch is off by default. A difference with no Windows
   value to turn to, because Linux cannot do what Windows does, the thing is
   Windows-proprietary (rule 5), or the owner has decided against it for
   safety, is listed here with why:
   - No Segoe fonts, Segoe Fluent Icons or Explorer artwork ship (rule 5,
     §7): the font stack falls back to Noto Sans where Segoe UI is not
     installed, icons are the bundled Fluent files, and folder and file art
     is the project's own. The navigation pane's places take Fluent's colour
     icons, and the project's own colour icons in their style for Desktop,
     Downloads, Music and Network, which Fluent has no colour design of,
     in place of Explorer's shell icons (issue #526).
   - Running programs and scripts (`askToRunPrograms`) is not set: Windows
     runs a program or script on a double-click, which OpenXplorer does not do
     by default for safety, so Pure Windows mode leaves the setting as the user
     chose it (the owner's decision, 2026-12-01). A binary or AppImage asks
     "Run this program?" whatever the setting, and never runs without Run.
   - Disc images (`.iso`) open as a read-only folder in the tab while "Open
     archives as folders" (`browseArchives`) is on, which is also its Windows
     value, as RAR, 7z and TAR do. Windows mounts an ISO as a drive on a
     double-click; Linux mounts one only through a disk-image tool that may
     be missing and asks for udisks or privileges, so "Mount disk image"
     stays in the right-click menu beside "Extract all…" instead (the
     director's WS5 archive-read decision, 2026-12-08).
   - Changing an archive in place (ARC-030) is not a setting: Windows 11
     adds, renames, removes and makes folders in a ZIP opened like a folder,
     and OpenXplorer does the same for TAR (plain, gzip, bzip2, XZ) and 7z
     archives too, in Pure Windows mode as well, as a common-sense extension
     of what Windows does for ZIP (the owner's decision, 2026-12-08). RAR,
     ISO and `.tar.zst` archives, and archives on shares and devices, stay
     read-only. Every change writes the archive again under a private
     staging name and replaces it in one rename, and Delete always asks
     first, as nothing removed from an archive goes to the Recycle Bin.
   - Copying a folder's small files several at a time is not a setting: it
     stays on in Pure Windows mode as a quality-of-life gain that changes
     nothing a person sees but the time a copy takes (the owner's decision,
     2026-12-08). Only between local solid-state drives or memory, and only
     for a folder holding at least 8 regular files of 1 MiB or less (2, once
     the copy has met such a folder), up to 4 files are copied at once; spinning, unknown, network and device storage
     copy one file at a time as before. The copy, its questions, its
     progress and its result are those of a copy made one file at a time
     (`native/crates/ox-core/src/transfer/parallel.rs`).
   - Undo stops at a change nothing can take back (a permanent delete, a
     change inside an archive, formatting, properties, rotated pictures)
     and says so, in Pure Windows mode as well: going on to the step before
     it would change files the user did not mean. The next Undo goes on.
   - Resuming an interrupted copy stays on in Pure Windows mode, with no
     setting (the owner's decision, 2026-12-08, quality of life): Windows
     forgets a copy or move that stopped with the app, but OpenXplorer keeps
     a transfer journal while one runs (`transfer::journal`), which changes
     nothing while it runs. After a crash, the first window's "Unfinished
     file operation" question offers Resume, Discard staging and Later.
     After a move, whose staging may hold the only copy of an item, Discard
     staging is unavailable; Inspect folder opens the destination instead,
     and Forget forgets the move, leaving every source and staging folder
     where it is. Resume leaves out the items that ended and
     continues a local file of 16 MiB or more from its last checkpoint only
     while the original and the partial copy still match; elsewhere it copies
     the interrupted file again whole.
   - Space opens a quick preview (`spaceQuickPreview`, Settings → Files &
     folders → Previews and thumbnails → "Press Space to quick-preview
     files") and stays on in Pure Windows mode: Windows 11 File Explorer has
     no quick preview and its Space only selects, but the owner keeps this
     everyday convenience there (the owner's decision, 2026-12-08). Space
     still types into an active type-to-select prefix and Ctrl+Space still
     toggles the selection, so nothing Windows does with Space is lost; the
     row turns it off.
   - Pictures inside an archive opened like a folder show their thumbnails
     and their previews in the Details pane, the Preview pane and the quick
     preview, in Pure Windows mode as well: Windows shows only type icons
     there, but the owner expects a picture to look the same inside a ZIP
     (the owner's request, 2026-12-28, quality of life). Settings' preview
     options apply as in any folder. A picture is unpacked into memory only,
     never into the shared thumbnail cache; an encrypted one keeps its icon,
     and so do the views' icons in a 7z, a RAR or a compressed TAR, which may
     have to be unpacked from its start for each picture.
   - The divider under the details pane's preview (`detailsPreviewHeight`,
     §4.8) stays in Pure Windows mode: Windows' pane has none, but the owner
     treats a preview the user can make taller or shorter as common-sense
     quality of life, not a difference to switch off (the owner's decision,
     2026-12-08). Until it is moved the preview is as tall as Windows' is.
   - The question of the first start (SET-023, §4.11) is not a setting and
     is asked whatever Pure Windows mode would say: it is how a new user
     learns that the mode exists, and it is the mode's own switch, asked
     once before any setting was chosen (the owner's request, 2026-12-30).
     "Pure Windows" is one of its two answers, so whoever wants Windows
     alone sees one question and never another.
   - A folder on an SMB share that is a link on the server, or holds one, is
     neither permanently deleted nor moved by copying (XFER-015), with no
     setting: the server follows the link, so emptying the folder would empty
     another one the user did not name. Where neither the app nor the server
     can tell, a question comes first, and Cancel is its default. That goes
     for FTP and WebDAV servers too, some of which follow their links and
     show them as folders, unless the server shows a link in that folder or
     beside it. The only thing a setting could turn on is the loss of those
     files.
   - What an archive made on Unix records as private stays private when it
     comes out of it (ARC-018), in Pure Windows mode as well and with no
     setting: an item gets the rights of any new one, less those of group and
     others its record lacks, where Windows' Extract all gives every item the
     rights of the folder it goes into. An archive the app makes or adds items
     to is as private as they are (the owner's decision, 2026-12-30, for
     safety). The only thing a setting could turn on is that others can read
     private files.
   - A job that ends leaves alone what the user selected since it began, an
     open menu and a name being typed (SEL-016), in Pure Windows mode as well,
     with no setting: the next Delete would else take what the job left.
     "Extract all" then opens its folder in a tab behind the one in front.
   - The first notch of the mouse wheel from the very top of a list goes as
     far as every other one, plus the list's own padding (VIEW-077), in Pure
     Windows mode as well: Windows' is shorter, but only three of its values
     are known (2026-12-28: 73 pixels in Details, 296 in Large icons and 192
     in Medium icons, where the others go 84, 351 and 252), and neither the
     rule behind them nor those of the other views. Until they are measured
     it follows rule 3. No setting, as it would only choose between two
     guesses.
   - An item that another program put in the place of the one a delete
     question was about is not deleted, and a file that changed while "Replace
     or Skip Files" was open is not overwritten until the user tries again
     (XFER-015, OPS-028), in Pure Windows mode as well, with no setting: the
     user never saw what would be gone for good.
3. Where Windows gives no value, keep the current one. Do not invent a
   Windows-looking number. This is about values such as sizes and colours,
   not about features Windows lacks (rule 2).
4. New UI such as Dolphin-parity features uses the 4 px grid (§3.5), the
   WinUI state colours (§3.1) and the type ramp (§3.2).
5. Nothing Windows-proprietary is shipped: no Segoe fonts, no Segoe Fluent
   Icons, no Explorer artwork (§7).

---

## 2. Sources

WinUI files are pinned to microsoft-ui-xaml commit `25e7dbb156afb1a7605d7b21d68305efab0738a3`
(main, 2026-09-26). Base URL:
`https://github.com/microsoft/microsoft-ui-xaml/blob/25e7dbb156afb1a7605d7b21d68305efab0738a3/`.
A citation such as `CT#L243` means the base URL, then the path below, then `#L243`.

| Key | Path or URL |
|---|---|
| CT | `controls/dev/CommonStyles/Common_themeresources_any.xaml` (dark = the `Default` dictionary, lines 4–206; light = lines 208–413) |
| CC | `controls/dev/CommonStyles/Common_themeresources.xaml` |
| CR | `controls/dev/CommonStyles/CornerRadius_themeresources.xaml` |
| TV | `controls/dev/TabView/TabView_themeresources.xaml` |
| TVX | `controls/dev/TabView/TabView.xaml` |
| BB | `controls/dev/Breadcrumb/BreadcrumbBar_themeresources.xaml` |
| CB | `controls/dev/CommonStyles/CommandBar_themeresources.xaml` |
| ABB | `controls/dev/CommonStyles/AppBarButton_themeresources.xaml` |
| ABS | `controls/dev/CommonStyles/AppBarSeparator_themeresources.xaml` |
| LV | `controls/dev/CommonStyles/ListViewItem_themeresources.xaml` |
| GV | `controls/dev/CommonStyles/GridViewItem_themeresources.xaml` |
| TR | `controls/dev/TreeView/TreeView_themeresources.xaml` |
| TRI | `controls/dev/TreeView/TreeViewItem.xaml` |
| NV | `controls/dev/NavigationView/NavigationView_themeresources.xaml` |
| MF | `controls/dev/CommonStyles/MenuFlyout_themeresources.xaml` |
| TT | `controls/dev/CommonStyles/ToolTip_themeresources.xaml` |
| TB | `controls/dev/CommonStyles/TextBox_themeresources.xaml` |
| SB | `controls/dev/CommonStyles/ScrollBar_themeresources.xaml` |
| CD | `controls/dev/CommonStyles/ContentDialog_themeresources.xaml` |
| BT | `controls/dev/CommonStyles/Button_themeresources.xaml` |
| TBK | `controls/dev/CommonStyles/TextBlock_themeresources.xaml` |
| TTL | `controls/dev/TitleBar/TitleBar_themeresources.xaml` |
| AC | `controls/dev/Materials/Acrylic/AcrylicBrush_themeresources.xaml` |
| GX | `dxaml/xcp/dxaml/themes/generic.xaml` (dark 7–1969, light 3932–) |
| L-TYPE | https://learn.microsoft.com/en-us/windows/apps/design/signature-experiences/typography |
| L-GEO | https://learn.microsoft.com/en-us/windows/apps/design/signature-experiences/geometry |
| L-SPACE | https://learn.microsoft.com/en-us/windows/apps/design/basics/content-basics |
| L-COLOR | https://learn.microsoft.com/en-us/windows/apps/design/signature-experiences/color |
| L-LAYER | https://learn.microsoft.com/en-us/windows/apps/design/signature-experiences/layering |
| L-MICA | https://learn.microsoft.com/en-us/windows/apps/design/style/mica |
| L-MAT | https://learn.microsoft.com/en-us/windows/apps/design/signature-experiences/materials |
| L-MOTION | https://learn.microsoft.com/en-us/windows/apps/design/signature-experiences/motion |
| L-ICON | https://learn.microsoft.com/en-us/windows/apps/design/signature-experiences/iconography |
| L-SFI | https://learn.microsoft.com/en-us/windows/apps/design/style/segoe-fluent-icons-font |
| L-TITLE | https://learn.microsoft.com/en-us/windows/apps/design/basics/titlebar-design |
| L-FOCUS | https://learn.microsoft.com/en-us/windows/apps/develop/input/guidelines-for-visualfeedback |
| L-FONTFAQ | https://learn.microsoft.com/en-us/typography/fonts/font-faq |
| FT | `@fluentui/tokens` 1.0.0-alpha.24 (MIT): https://unpkg.com/@fluentui/tokens@1.0.0-alpha.24/lib/ plus `utils/shadows.js`, `alias/lightColor.js` (lines 179–180), `alias/darkColor.js` (179–180), `global/durations.js`, `global/curves.js`, `global/borderRadius.js`, `global/spacings.js`, `global/fonts.js` |
| WA | https://valer100.github.io/winaccent/colors/accent-color-and-shades/ ("Accent color and shades": the palette Windows 11 generates for the default accent `#0078D4`, read on a Windows 11 machine: dark 1 `#0067C0`, light 2 `#4CC2FF`). The README of https://github.com/Valer100/winaccent shows the same values only as demo console output. Third-party readout, not a Microsoft document. |
| GTK-SRC | GTK 4.14.5 sources, `https://gitlab.gnome.org/GNOME/gtk/-/blob/4.14.5/` + `gtk/gtkwindow.c`, `gtk/gtkcolumnviewtitle.c`, `gtk/theme/Default/_common.scss` |
| SEL | https://github.com/microsoft/Selawik (`LICENSE.txt`, `README.md`) |
| FSI | https://github.com/microsoft/fluentui-system-icons (licence: MIT) |
| GTK-NEWS | https://gitlab.gnome.org/GNOME/gtk/-/blob/main/NEWS |
| GTK-CSS | https://docs.gtk.org/gtk4/css-properties.html |
| B8-COPY | Building Windows 8 blog, "Improving our file management basics: copy, move, rename, and delete" (2011), archived at https://learn.microsoft.com/en-us/archive/blogs/b8/improving-our-file-management-basics-copy-move-rename-and-delete, with the Windows team's replies under it |
| UX-PROG | Windows UX guidance, "Progress Bars": https://learn.microsoft.com/en-us/windows/win32/uxguide/progress-bars (written for Windows 7) |
| SH-ACT | `SPACTION` in `shobjidl_core.h`: https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/ne-shobjidl_core-spaction |
| W10-CMN | ContextMenuNormalizer, https://github.com/krlvm/ContextMenuNormalizer at `bae00357aca57447dcfa1efd04d2c5f42d60b0d7`: `.screenshots/before.png`, a Windows 10 21H2 (build 19044.1387) desktop menu and its View submenu at 125 % in light mode, measured here (2026-12-14); and `ContextMenuNormalizer/ContextMenuNormalizer.cpp`, the colours it finds in Windows 10's menu theme bitmaps and replaces: the immersive light menu's hot row `255,255,255` since 1903 (lines 104–110), its separator `145,145,145` (96–102), the dark menus' separators and DarkMode::Menu's POPUPBORDERS `128,128,128` (118–140). Third-party readout, not a Microsoft document. |
| W10-WA | Winaero, "Get the Preview context menu item for Photo Viewer in Windows 10" (2015): https://winaero.com/blog/wp-content/uploads/2015/08/Photo-Viewer-Context-Menu-WIndows-10-02.png, Windows 10 1507 File Explorer's menu on a picture at 100 %, measured here (2026-12-14). Its light colours are 1507's (white fill, `#e5e5e5` hot row, `#d7d7d7` separators), which 1903 changed (W10-CMN); its geometry is the one 21H2 shows at 125 %. |
| W10-AVG | AskVG, "[Review] Enable Dark Mode in Windows 10 File Explorer" (1809): https://www.askvg.com/review-enable-dark-mode-in-windows-10-file-explorer/ ("The context menu (right-click menu) is also shown in dark color #2B2B2B") and its picture `Windows_10_File_Explorer_Context_Menu_Dark_Mode.png`, reduced to about 0.82 of 100 %, so only its colours and order are read (2026-12-14) |
| W10-ACR | AcrylicMenus, https://github.com/krlvm/AcrylicMenus at `81a254bd4250f568404b8a0132692f876ebf37b1`: `AcrylicMenus/AppearanceConfiguration.h` (Windows 10's menu tints `0xEEEEEE` light and `0x2B2B2B` dark, lines 13–14; the dark hot row's opaque grey 65, `#414141`, lines 19 and 25) and `github-images/win10.png` (Windows 10 1903 or later, a file's desktop menu: … Share, Open with; Give access to, Restore previous versions; Send to; Cut, Copy; Create shortcut, Delete, Rename; Properties). Third-party, not a Microsoft document. |
| L-CLS | Window class styles, `CS_DROPSHADOW`: "Typically, this is enabled for small, short-lived windows such as menus": https://learn.microsoft.com/en-us/windows/win32/winmsg/window-class-styles |
| L-FONTS | Windows UX guidance, "Fonts": Segoe UI at 9 point is the standard UI font: https://learn.microsoft.com/en-us/windows/win32/uxguide/vis-fonts (written for Windows 7) |
| L-22H2 | "What's new in Windows 10, version 22H2": a scoped release over 21H2, installed on it as an enablement package: https://learn.microsoft.com/en-us/windows/whats-new/whats-new-windows-10-version-22h2 |

Local facts checked on the development machine (Zorin OS 18.1, GTK
4.14.5, Pango 1.52.1):

- The current font stack `"Segoe UI Variable","Segoe UI","Noto Sans"`
  resolves to **Noto Sans** in Pango (checked with `PangoCairo.FontMap.load_font`).
- `"Segoe UI"` alone resolves to Selawik, through Zorin's
  `/etc/fonts/conf.d/31-croscore-zorin-os.conf` alias (package `fonts-selawik-zorin-os`).
  The alias is a `<default>` alias, which fontconfig binds weakly, so a stack
  that names Noto Sans explicitly gets Noto Sans.
- The desktop font is `Inter 10`.
- `org.gnome.desktop.interface` has no `accent-color` key.
- `gtk-decoration-layout` is `menu:minimize,maximize,close` (from
  `org.gnome.desktop.wm.preferences button-layout`).
- Zorin's Selawik (`fonts-selawik-zorin-os` 18.0) has no kerning (no `kern`
  GPOS feature and no `kern` table) and no `tnum` feature. Its default figures
  are already equal-width, as are Noto Sans's (every digit advance is 539 font
  units in Selawik and 572 in Noto Sans).
- The user's `~/.config/gtk-4.0/gtk.css` sets
  `window.csd, window.csd decoration, window.csd headerbar { border-radius: 0; }`.
  GTK loads that file at `GTK_STYLE_PROVIDER_PRIORITY_USER` (800), above the
  skin's `APPLICATION` providers (600–602, `theme.rs`). So window rules in
  the skin lose to it on this machine. Headless captures use a throwaway HOME
  and do not show this.

---

## 3. Tokens

Composite values such as "#616161 on white" are the WinUI alpha colour
flattened onto the named surface. Native targets are written as GTK 4.14
`@define-color` values, and §3.8 has the files ready to paste.

### 3.1 Colour

| ID | Token (`@ox_…`) | Current app, light / dark | Windows 11, light / dark (source) | Native target, light / dark | Tag, note |
|---|---|---|---|---|---|
| C01 | `title`: tab strip | `#eff1f4` / `#191919` | Mica Alt, tinted by the wallpaper (L-MICA); solid fallback SolidBackgroundFillColorBaseAlt `#DADADA` / `#0A0A0A` (CT#L279 / CT#L75) | `#f3f3f3` / `#202020` | Applied (2026-11-06): Mica Alt over a neutral wallpaper, drawn flat, as GTK cannot sample the wallpaper (§6.2); the fallback greys are much darker. |
| C02 | `title_backdrop`: tab strip, inactive window | same as C01 | When the window deactivates, Mica falls back to SolidBackgroundFillColorBase and **Mica Alt to SolidBackgroundFillColorBaseAlt** (L-MICA). The tab strip is Mica Alt (C01), so its fallback is `#DADADA` / `#0A0A0A` (CT#L279 / CT#L75). | `@ox_title` (`#f3f3f3` / `#202020`) | Keep, for the same reason as C01. The inactive state shows through the labels instead (§4.1). |
| C03 | `title_hover`: inactive tab, caption and new-tab buttons | `#ffffff55` / `#ffffff0c` on tabs; `#f0f0f0` / `#343434` on caption buttons | TabViewItemHeaderBackgroundPointerOver = LayerOnMicaBaseAltFillColorSecondary `#0A000000` / `#0FFFFFFF` (TV#L9 / TV#L87; CT#L269 / CT#L65) | `alpha(black, .04)` / `alpha(white, .06)` | Applied, tabs too (2026-11-06: `ox_tab_hover`): hover darkens in light instead of lightening. Fixes the caption hover, which was nearly invisible (`#f0f0f0` on `#eff1f4`). |
| C04 | `chrome`: active tab, navigation row, command bar | `#f7f7f7` / `#262626` | TabViewItemHeaderBackgroundSelected = SolidBackgroundFillColorTertiary `#F9F9F9` / `#282828` (TV#L7 / TV#L85; CT#L274 / CT#L70) | `#f9f9f9` / `#282828` | safe |
| C05 | `bg`: content, details pane, status bar | `#ffffff` / `#202020` | LayerFillColorAlt `#FFFFFF` (CT#L265); SolidBackgroundFillColorBase `#202020` (CT#L68). Explorer content is white, and `#191919` in dark (measured on reference ref-01). | `#ffffff` / `#191919` | Applied (2026-12-08, issue #526): the dark content takes Explorer's `#191919`, so text stands out as it does in Windows. |
| C06 | `sidebar` | `#fafafa` / `#252525` | Explorer's navigation pane shares the content surface, `#191919` in dark (reference ref-01); LayerFillColorDefault `#80FFFFFF` on Mica ≈ `#f9f9f9` (CT#L264) | `#fafafa` / `#191919` | Applied in dark (2026-12-08, issue #526), as C05; light keeps `#fafafa`. |
| C07 | `flyout`: menus and popovers (new; currently `chrome`) | `#f7f7f7` / `#262626` | Acrylic fallback AcrylicBackgroundFillColorDefault `#F9F9F9` / `#2C2C2C` (AC#L95 / AC#L43); MenuFlyoutPresenterBackground is desktop acrylic (MF#L202) | `#f9f9f9` / `#2c2c2c` | visible in dark: menus lift off the content. |
| C08 | `tooltip` (new) | desktop tooltip (not styled); native `@ox_chrome` | The default ToolTip style paints ToolTipBackgroundBrush (TT#L44) = AcrylicInAppFillColorDefaultBrush, fallback `#F9F9F9` / `#2C2C2C` (TT#L38 / TT#L14; AC#L96 / AC#L44). The `ToolTipBackground` key (SystemChromeMediumLowColor, TT#L32) is not used by that style. | `#f9f9f9` / `#2c2c2c` (same as `flyout`) | safe |
| C09 | `card`: drive cards, settings sections | drive card `#ffffff` / `#202020` | CardBackgroundFillColorDefault `#B3FFFFFF` / `#0DFFFFFF` → `#ffffff` on white / `#2b2b2b` on `#202020` (CT#L260 / CT#L56) | `#ffffff` / `#2b2b2b` | visible in dark, P3 |
| C10 | `text` | `#242424` / `#f1f1f1` | TextFillColorPrimary `#E4000000` / `#FFFFFF` → `#1b1b1b` on white (CT#L209 / CT#L5) | `#1b1b1b` / `#ffffff` | light safe; dark visible (subtle, 14 steps brighter), P3 |
| C11 | `muted`: secondary text, header labels, other columns | `#686b70` / `#aaaaaa` | TextFillColorSecondary `#9E000000` / `#C5FFFFFF` → `#616161` on white / `#cccccc` on `#202020` (CT#L210 / CT#L6) | `#616161` / `#cccccc` | light safe; dark visible |
| C12 | `text_tertiary`: breadcrumb dividers, backdrop labels (new; the navigation pane's pins have `@ox_pin`) | dividers `var(--muted)` at 70 % opacity; pin `#92979b` in both themes (native dark `#80858a`) | TextFillColorTertiary `#72000000` / `#87FFFFFF` → `#8d8d8d` / `#969696` (CT#L211 / CT#L7) | `#8d8d8d` / `#969696` | safe; replaces `crumb_divider` and `pin` |
| C13 | `text_disabled` (new) | `opacity: .34` on buttons | TextFillColorDisabled `#5C000000` / `#5DFFFFFF` → `#a3a3a3` / `#717171` (CT#L212 / CT#L8); AppBarButtonForegroundDisabled (ABB#L12) | `#a3a3a3` / `#717171` for glyphs and labels; colour art keeps the current `opacity: .34` | safe |
| C14 | `accent` | `#0067c0` / `#74beff` | AccentFillColorDefault = SystemAccentColorDark1 in light, SystemAccentColorLight2 in dark (CT#L329 / CT#L125); for the default blue these are `#0067C0` / `#4CC2FF` (WA) | `#0067c0` / `#4cc2ff` | light already matches; dark visible, P3 |
| C15 | `accent_hover`, `accent_pressed` (new) | none | AccentFillColorSecondary and Tertiary are the accent at 0.9 and 0.8 opacity (CT#L330–331 / CT#L126–127) | `alpha(@ox_accent, .9)`, `alpha(@ox_accent, .8)` | safe |
| C16 | `on_accent`: text on primary buttons | `#ffffff` / `#142535` (auth dialog `#112438`) | TextOnAccentFillColorPrimary `#FFFFFF` / `#000000` (CT#L216 / CT#L12) | `#ffffff` / `#000000` | safe |
| C17 | `hover`: rows, sidebar, commands, menu items | `#f0f0f0` / `#343434` | SubtleFillColorSecondary `#09000000` / `#0FFFFFFF` → `#f0f0f0` on `#f9f9f9`, `#f6f6f6` on white / `#353535` on `#282828` (CT#L230 / CT#L26) | `#f0f0f0` / `#343434` on every surface but the items below | Keep. Equals WinUI on the chrome, slightly stronger on white. |
| C17 items | `item_hover`: file list rows and tiles, navigation pane rows | as C17 | File Explorer's item view: a pale blue tint in light, a subtle neutral grey in dark (observed, unverified) | `#e5f3ff` / `#2d2d2d` (approximations); in light a GNOME accent other than blue gives `mix(@ox_bg, @ox_accent, .1)` | Applied (2026-11-06). |
| C18 | `pressed` | web `filter: brightness(.96)`; native `#e9e9e9` / `#3a3a3a` | SubtleFillColorTertiary `#06000000` / `#0AFFFFFF` → `#f3f3f3` / `#303030` on chrome (CT#L231 / CT#L27), with the foreground at TextFillColorSecondary (ABB#L83, BT#L121, TTL#L20) | `#f3f3f3` / `#303030` plus `color: @ox_muted` | safe. Windows makes pressed *lighter* than hover. |
| C19 | `selected` | `#e8f1fb` / `#263c50` | WinUI ListView: SubtleFillColorSecondary plus an accent selection pill (LV#L172, LV#L227; the pill's size is drawn in code, not in LV: 3 × 16 (unverified)); the navigation pane no longer paints the pill (Explorer has none, 2026-11-02). Explorer's item view uses a blue tint instead (observed, unverified). | `#e8f1fb` / `#263c50` for commands, menus and the other surfaces | Keep. |
| C19 items | `item_selected`: file list rows and tiles, navigation pane rows; a press shows it at once | as C19, with the C21 edge | File Explorer's item view fills a selected item with a light blue in light (classic Explorer about `#cce8ff`, with a 1 px `#99d1ff` edge while focused; Windows 11 draws the rounded fill without the edge) and a neutral grey in dark, about `#444`–`#4c4c4c`, not a blue (observed, unverified) | `#cce8ff` / `#3d3d3d` (approximations), no edge. Dark stays at `#3d3d3d` so `@ox_muted` (`#aaaaaa`) keeps 4.5:1 on it (4.68:1; `#444` gives 4.19:1). In light a GNOME accent other than blue gives `mix(@ox_bg, @ox_accent, .2)`; dark keeps the grey for every accent, as Windows does. | Applied (2026-11-06). |
| C20 | `item_selected_hover` | none | ListViewItemBackgroundSelectedPointerOver = SubtleFillColorTertiary (LV#L173); whether File Explorer changes a selected item under the pointer is unverified | `@ox_item_selected`, as before | Keep the current behaviour until Windows' value is known. |
| C21 | `selected_edge` | rows `#80b4e028`, tiles `#80b4e060` | none in WinUI; GridViewItem draws a 2 px selected border (GV#L111) | `alpha(#80b4e0, .16)` on Properties' selected list row; file list rows and tiles draw none (C19 items) | Applied (2026-11-06). |
| C22 | `border`: pane dividers, band borders | `#e8e8e8` / `#373737` | DividerStrokeColorDefault `#0F000000` / `#15FFFFFF` → `#eaeaea` on `#f9f9f9` / `#3a3a3a` on `#282828` (CT#L257 / CT#L53) | `#e8e8e8` / `#373737` | Keep (within 2 steps). |
| C23 | `control_stroke`: bordered buttons and fields (new) | `var(--border)` | ControlStrokeColorDefault `#0F000000` / `#12FFFFFF` (CT#L243 / CT#L39) | `alpha(black, .06)` / `alpha(white, .07)` | safe |
| C24 | `control_stroke_edge`: bottom edge in light, top edge in dark (new) | none | ControlElevationBorderBrush: ControlStrokeColorSecondary `#29000000` at the bottom in light (flipped gradient, CT#L382–389), `#18FFFFFF` at the top in dark (CT#L186–190; CT#L244 / CT#L40) | `alpha(black, .16)` / `alpha(white, .09)` | safe |
| C25 | `control_fill`, `_hover`, `_pressed` (new) | `var(--chrome)` on bordered buttons | ControlFillColorDefault `#B3FFFFFF` / `#0FFFFFFF`, Secondary `#80F9F9F9` / `#15FFFFFF`, Tertiary `#4DF9F9F9` / `#08FFFFFF` (CT#L219–221 / CT#L15–17; BT#L30–31) | `alpha(white, .7)`, `alpha(#f9f9f9, .5)`, `alpha(#f9f9f9, .3)` / `alpha(white, .06)`, `alpha(white, .08)`, `alpha(white, .03)` | visible (subtle) |
| C26 | `field_bg`: address and search | `#ffffff` / `#202020` | TextControlBackground = ControlFillColorDefault → `#fdfdfd` / `#353535` on chrome; focused ControlFillColorInputActive `#FFFFFF` / `#B31E1E1E` (TB#L130–132; CT#L225 / CT#L21) | `#ffffff` / `#202020` | Keep: the recessed dark field is part of the identity. |
| C27 | `field_bottom`: address and search bottom edge | `#c9c9c9` in **both** themes (a bug in dark) | TextControlElevationBorderBrush uses ControlStrongStrokeColorDefault at the bottom: `#72000000` / `#8BFFFFFF` → `#8d8d8d` / `#9a9a9a` (TB#L155–162; CT#L252 / CT#L48) | `#c9c9c9` / `#5a5a5a` | Softened identity; dark fixes D-A01. |
| C28 | `input_bottom`: dialog text inputs (new) | `#8e8e8e` (light and dark); auth and network inputs use `var(--muted)` | same as C27: `#8d8d8d` / `#9a9a9a` | `#8d8d8d` / `#9a9a9a` | safe |
| C29 | `focus_outer` (new) | 2 px `@accent`, drawn inside | FocusStrokeColorOuter `#E4000000` / `#FFFFFF`, 2 px (CT#L258 / CT#L54; L-FOCUS) | `alpha(black, .89)` / `#ffffff` | visible, P2. Applied to file list rows and tiles and navigation pane rows as `item_focus_outer` (2026-11-06); buttons and other controls keep the accent. |
| C30 | `focus_inner` (new) | none | FocusStrokeColorInner `#B3FFFFFF` / `#B3000000`, 1 px (CT#L259 / CT#L55; L-FOCUS) | `alpha(white, .7)` / `alpha(black, .7)` | visible, P2. Applied with C29 as `item_focus_inner` (2026-11-06). |
| C31 | `text_selection_bg`, `text_selection_fg` (new) | WebKit default | AccentFillColorSelectedTextBackground = SystemAccentColor, `#0078D4` for the default blue (CT#L328 / CT#L124; WA); TextOnAccentFillColorSelectedText `#FFFFFF` (CT#L215 / CT#L11) | `#0078d4`, `#ffffff` in both themes | safe |
| C32 | `critical`: error text | `#b32323` / `#ff9b96` | SystemFillColorCritical `#C42B1C` / `#FF99A4` (CT#L282 / CT#L78) | `#c42b1c` / `#ff99a4` | safe |
| C33 | `critical_fill`: close-button hover, danger buttons | close `#c42b1c`, danger `#b52a26` | `#C42B1C` (CT#L282). Caption close hover is the same red in both themes (observed, unverified). | `#c42b1c` in both themes; pressed `alpha(#c42b1c, .9)` (unverified: WinUI has no caption-button resource) | safe |
| C34 | `success`: "connected" dot | `#16873c` (offline `#929292`) | SystemFillColorSuccess `#0F7B0F` / `#6CCB5F` (CT#L280 / CT#L76) | `#0f7b0f` / `#6ccb5f`; offline `@ox_text_tertiary` | safe |
| C35 | `caution_*`: snapshot banner, badge and tab marker | banner `#fff7e8` / `#775314` / `#dfcba5`, dark `#302a20` / `#ecc993` / `#51422a`; badge `#fff2d6` / `#714a08`, dark `#443721` / `#f4cc82`; tab top `#c48c2f` | SystemFillColorCautionBackground `#FFF4CE` / `#433519` (CT#L287 / CT#L83) | current values | Keep (identity); within a few steps of WinUI. |
| C36 | `smoke`: modal scrim | `#0004`, auth `#0006` | SmokeFillColorDefault `#4D000000` (CT#L263 / CT#L59) | `alpha(black, .3)` for both dialogs | safe |
| C37 | `tab_text_inactive` (new) | same as the active tab (`@text`) | TabViewItemHeaderForeground = TextFillColorSecondary (TV#L12 / TV#L90) | `@ox_muted` | Applied 2026-11-02 (owner: Explorer fidelity). |
| C38 | `tab_separator` (new) | none | TabViewItemSeparator = DividerStrokeColorDefault (TV#L46 / TV#L124) | `alpha(black, .06)` / `alpha(white, .08)` | Applied (2026-11-06); the strip draws it (`tab_strip/edges.rs`). |
| C39 | `tab_strip_line` (new) | none | TabViewBorderBrush = CardStrokeColorDefault `#0F000000` / `#19000000` (TV#L68 / TV#L146). The strip draws it left of the tabs and right of the add button (TVX#L36–37); each tab draws its own bottom line (TVX#L546), hidden on the selected tab (TVX#L337). The selected tab also gets a 1 px outline of the same colour on its top and sides (TV#L72–80, TV#L268; TVX#L344–345). | `alpha(black, .06)` / `alpha(black, .10)` | visible, P3. §1.1 fixes the title bar as having no border, so this ships only if sign-off amends §1.1. |
| C40 | `scrollbar_thumb` | web `#aaa8`; native `alpha(@ox_text, .35)` | ScrollBarThumbFill = ControlStrongFillColorDefault `#72000000` / `#8BFFFFFF` (SB#L138; CT#L226 / CT#L22) | `alpha(black, .45)` / `alpha(white, .55)` | safe |
| C41 | `window_stroke` (new) | framed preview `#adb7c54a` | Window stroke 1 px (L-LAYER); SurfaceStrokeColorDefault `#66757575` (CT#L254 / CT#L50) | `alpha(#757575, .4)` | safe |
| C42 | `flyout_stroke` (new; currently `@border`) | `var(--border)` | SurfaceStrokeColorFlyout `#0F000000` / `#33000000` (MF#L203, TT#L33; CT#L255 / CT#L51) | `alpha(black, .06)` / `alpha(black, .2)` | safe |
| C43 | `dialog_stroke` (new) | `var(--border)` | ContentDialogBorderBrush = SurfaceStrokeColorDefault (CD#L43) | `@ox_window_stroke` | safe |
| C44 | `shadow_ambient`, `shadow_key` (new) | `#0002`, `#0003`, `#0005`, `#20304e26` | Fluent neutral shadows `rgba(0,0,0,.12)` and `.14` in light, `.24` and `.28` in dark (FT `alias/lightColor.js` and `darkColor.js`, lines 179–180) | `alpha(black, .12)`, `alpha(black, .14)` / `alpha(black, .24)`, `alpha(black, .28)` | safe; used in §3.6 |
| C45 | `rubberband` | none (web) | Explorer: translucent accent rectangle (observed, unverified) | border 1 px `@ox_accent`, fill `alpha(@ox_accent, .15)` | Keep (native). |
| C46 | `doc_paper`, `doc_fold`, `doc_stroke`: file art | `#fafcfe`, `#e5ecf5`, `#c9d3df` / `#dbe3ec`, `#b7c8dc`, `#94a6bb` | none (Explorer artwork is proprietary) | current values | Keep (identity). |
| C47 | `capacity`: drive bar | 4 px `@accent` on a `@hover` track | Explorer: accent bar that turns red when nearly full (observed, unverified) | 4 px `@ox_accent` on `@ox_hover`, radius 2; `@ox_critical_fill` at ≥ 90 % full | Keep; red is a gain. This PC's tiles use 6 px with a 1 px `@ox_border` trough, radius 1, as Windows 11's thin drive bar (§4.16, 2026-11-06); the sidebar keeps 3 px. |

### 3.2 Typography

Windows 11 type ramp, in size/line-height epx (L-TYPE; TBK#L3–9): Caption
12/16, Body 14/20, Body Strong 14/20 semibold, Body Large 18/24, Subtitle 20/28,
Title 28/36, Title Large 40/52, Display 68/92. Use Regular (400) for text and
Semibold (600) for titles. The minimum sizes are "14px Semibold, 12px Regular",
and all UI text is sentence case (L-TYPE). Explorer's item view, navigation
pane and status bar use the 9 pt system font, 12 px at 96 dpi (observed,
unverified). That is why the app's 12 px base is correct.

| ID | Role | Current | Windows 11 (source) | Native target | Tag |
|---|---|---|---|---|---|
| T01 | Family | `"Segoe UI Variable","Segoe UI","Noto Sans",Arial,sans-serif`; renders **Noto Sans** on Zorin 18.1 | Segoe UI Variable (L-TYPE); the XAML default is `XamlAutoFontFamily` (GX#L14) | Keep the rendered face: `"Segoe UI Variable", "Segoe UI", "Noto Sans", sans-serif` (Noto Sans on Zorin, as today). Candidate after sign-off: insert `"Selawik"` before `"Noto Sans"`. | Keep. Selawik is closer to Segoe, but Zorin's copy has no kerning and is Latin-only (§2, §7.1), and it would restyle every label on Zorin, which changes the look users know rather than refining it. It is a visible P2 candidate that needs a side-by-side at 12 px and 13 px. Offer "Use desktop font" as a gain (§8). |
| T02 | UI text: rows, sidebar, commands, tabs, menus, search, crumbs | 12 px / 400 | Caption 12/16 (TBK#L3); TabView header 12 (TV#L245); AppBarButton label 12 (ABB#L33) | 12 px / 400 | Keep. |
| T03 | Window base, address entry, detail header, section titles | 13 px (body `line-height: 1.45`) | Body 14/20 (TBK#L4); BreadcrumbBar item 14 = ControlContentThemeFontSize (BB#L63; GX#L36) | 13 px / 400 | Keep. A 14 px address bar would match WinUI but is visible. |
| T04 | Small text: status bar, detail properties, notes, search-info bar | 11 px | 12 px minimum (L-TYPE) | 12 px | visible, P2 |
| T05 | Tiny text: menu accelerators, sidebar headings, quick-access heading, "connected", cache and version metadata, status mode | 9–10 px | Menu accelerator uses CaptionTextBlockStyle, 12 px (MF#L392); 12 px minimum (L-TYPE) | 12 px | visible, P2 |
| T06 | Sidebar section headings | 10 px, uppercase, `letter-spacing: .06em` | sentence case, no tracking (L-TYPE) | 12 px, sentence case, `letter-spacing: 0`, `@ox_muted` | visible, P3 |
| T07 | Section titles (landing, details "Properties") | 13 / 600 and 12 / 600 | Body Strong 14/20 semibold (L-TYPE) | 13 / 600 and 12 / 600 | Keep. |
| T08 | Details-pane name | 16 / 600, line-height 1.4 | nearest: Body Large 18/24 (L-TYPE) | 16 / 600 | Keep; 18 is optional (visible, P3). |
| T09 | Empty-state title | 16 / 500 | Semibold for titles (L-TYPE) | 16 / 600 | visible (subtle), P3 (T13) |
| T10 | Dialog title | 21 / 600, `letter-spacing: -.3px` (auth 22, `-.45px`) | ContentDialog title 20, SemiBold (CD#L238) | 20 / 600, `letter-spacing: 0` | safe |
| T11 | Page title (landing h1) | 24 / 600, `-.4px` | Title 28/36 (TBK#L7) | 24 / 600, `letter-spacing: 0` | tracking safe; 28 px optional (visible, P3) |
| T12 | Settings page h1 / h2 / h3 | 27 / 19 / 15 (modal section titles) and 19 (settings-page section titles) | Title 28, Subtitle 20, Body Strong 14 (TBK#L4–7) | 28 / 20 / 14 for the modal h3; 20 for the settings-page h3, which works as a subtitle; all 600 | safe (±1 px). Mapping the 19 px settings-page h3 to 14 would be a 5 px drop (visible), so it maps to Subtitle 20. |
| T13 | Weights in use | 400, 500, 600 | 400 and 600 only (L-TYPE) | 400 and 600. Replace every 500 (drive-card name, cache-folder name, property-file name, app-choice name, versions heading and version names, browser-profile name, empty-state title) with 600. | visible (subtle), P3: Zorin installs Noto Sans Medium (500), so these labels render Medium today and SemiBold would be one step bolder. Selawik has no 500. |
| T14 | Figures in the Size, Date and version columns | the font's default figures, which are already equal-width in Noto Sans and Selawik (§2); `tabular-nums` only in `.version-date` | Segoe UI figures (not specified) | `font-feature-settings: "tnum" 1` on those cells, for fonts whose default figures are proportional | safe (no visible change with Noto Sans; Selawik has no `tnum`) |
| T15 | Line height | body 1.45; tile names 1.35; notes 1.65–1.75 | Body 20/14 = 1.43 (L-TYPE) | natural for single lines; tile names `line-height: 1.35`; notes `1.65` | Keep. `line-height` needs GTK ≥ 4.6 (GTK-CSS). |

### 3.3 Icon sizes and glyph stroke

| ID | Where | Current | Windows 11 (source) | Native target | Tag |
|---|---|---|---|---|---|
| I01 | Command-bar glyphs | 18 (icon only), 17 (with label) | Segoe Fluent Icons: a 16 epx font size = a 16 × 16 icon (L-ICON); AppBarButton icons are 16 (observed, unverified) | 16 | safe |
| I02 | Navigation buttons | 16 | 16 | 16 | Keep. |
| I03 | Tab icon | 17 (colour art) | TabViewItemHeaderIconSize 16 (TV#L246) | 16 colour art | safe |
| I04 | Caption glyphs | 12 | ChromeMinimize E921, ChromeMaximize E922, ChromeRestore E923, ChromeClose E8BB; the maximize and restore glyphs have rounded corners (L-TITLE); drawn at 10 (observed, unverified) | 10, with a dedicated 10 × 10 path and a 1 px stroke | visible (crisper) |
| I05 | Menu glyphs | 15 (classic) / 16 (Windows 11) | MenuFlyoutItem icon 16 × 16 (MF#L388); icon column 28 = 16 + 12 (MF#L212) | 16 in both styles | safe |
| I06 | Sidebar icons | 16, the name where it was (19 in a 20 × 24 slot before) | NavigationView icon 16 (NV#L219) | 16 | Applied (owner decision 2026-11-06). |
| I07 | Row icons, details view | 16 (21 before) | Explorer details view uses 16 (observed, unverified) | 16 | Applied (owner decision 2026-11-06). |
| I08 | Tile icons | Small 16, Medium 48, Large 96, Extra large 256 (28 / 40 / 56 / 96 before) | Explorer: Small 16, Medium 48, Large 96, Extra large 256 (observed, unverified) | Windows' four; the zoom levels between them (22 to 192) are a gain | Applied (owner decision 2026-11-06). Small icons stay tiles with the name below; Explorer puts the name beside a small icon. |
| I11 | Tiles and Content icons | none (the views were missing) | Explorer: Tiles 48 beside three lines (name, type, size) in tiles about 250 wide, 8 px apart across and 6 px down; Content 32 in rows 48 tall, 16 px in from each side, a file's name and type beside the icon (a folder's name alone), Date modified and Size at the right, thin lines between rows; a grouped folder keeps its group headings in both (compared side by side with Windows 11, PR #266) | Tiles 48 in 256-pixel cells, 75 tall with padding 8; Content 32 in 48-pixel rows, padding `6 16`, with a 1 px `@ox_border` line under each; both grow with the text size; grouped, each group starts a row under the Details view's heading (VIEW-071) | Applied (2026-11-07). Pictures show Date modified and Size in Content, not Windows' Date taken and Dimensions, which the app does not read for listings. |
| I09 | Status-bar view toggles | 15 | 16 (observed, unverified) | 16 | safe |
| I10 | Glyph stroke | `stroke-width: 1.35` in a 24-unit box: 0.68 px at 12, 0.9 px at 16, 1.0 px at 18 | Monoline, a single 1 epx stroke (L-ICON) | 1 logical px at every size (stroke width in path units = 24 / size) | safe at 16 px and above (0.9 → 1.0 px); visible below 16 px (0.68 → 1.0 px at 12 px is about 50 % bolder), P3. It fixes faint 12 px glyphs. |

### 3.4 Corner radii

| ID | Element | Current | Windows 11 (source) | Native target | Tag |
|---|---|---|---|---|---|
| R01 | Window | framed preview 10; native CSD 8 | 8 for top-level windows; 0 when snapped or maximized (L-GEO) | 8; 0 for `.maximized`, `.fullscreen` and `.tiled*` | safe. On this machine the user's own `gtk.css` forces 0 at a higher priority (§2); leave that choice winning. |
| R02 | Menus (Windows 11 style) and popovers | 10 (`.menu.win11`), 8 (base `.menu`) | 8, OverlayCornerRadius (L-GEO; CR#L13–14) | 8 | safe |
| R03 | Menus (classic style) and the drop-down menus that share it | 8 (2 before 2026-11-06); the classic right-click menu (`.legacy`) 0 | Windows 11 rounds even its classic menu ("Show more options") by OverlayCornerRadius, 8 (L-GEO; CR#L13–14); Windows 10's context menu is square (W10-WA, W10-CMN) | 8 for the drop-down menus; the classic right-click menu 0, submenus the same. With Settings › Menus & shortcuts › Right-click menu › Windows 10 (`.legacy.win10`), 0 as Windows 10 (2026-12-14) | Applied (2026-11-06, 2026-12-14). The style stays a deliberate option. |
| R04 | Dialogs | 9 | 8 (L-GEO; CD `CornerRadius` = OverlayCornerRadius) | 8 | safe |
| R05 | Tab top corners | 8 8 0 0 | TabViewItem CornerRadius = OverlayCornerRadius, top only (TVX#L297, TVX#L562) | 8 8 0 0 | Keep. |
| R06 | Selected-tab bottom flare | none | 4 × 4 outward arcs at both bottom corners of the selected tab (TVX#L547–548) | 4 px concave arcs in `@ox_chrome` | Applied (2026-11-06); the strip draws them (§6.2). |
| R07 | Controls: buttons, rows, sidebar entries, crumbs, fields, list backplates | buttons 4, rows 4, fields **5** | 4, ControlCornerRadius (L-GEO; CR#L13; LV#L210) | 4 everywhere | safe (fields 5 → 4) |
| R08 | Tiles and quick cards | 6 | 4 (GV#L109) | 4 | safe |
| R09 | Large panels: details preview, drive card, network banner, settings section, integration card, transfer panel, toast | 7 / 7 / 7 / 9 / 7 / 7 / 7 | L-GEO gives 8 only to top-level containers and transient or overlay UI (windows, flyouts, dialogs). In-page elements get 4 (L-GEO). | Overlays (transfer panel, toast): 8. In-page panels (details preview, drive card, network banner, settings section, integration card): keep 7, with the settings section 9 → 7. | Overlays safe. In-page panels: keep. 4 would match L-GEO but a 3 px change is visible, P3. |
| R10 | Small boxes: notice, modal note, auth target, versions list, archive list | 5 | 4 (L-GEO) | 4 | safe |
| R11 | Tooltip | desktop default; native 4 | 4 (L-GEO; TT#L52) | 4 | Keep. |
| R12 | Scrollbar thumb | 8 (web, 9 px bar) | 3 (SB#L190) | 3 | Native already (§4.12). |
| R13 | Selection pill | 4 | 2 (NV#L222; TRI#L130); 1.5 (LV#L212) | 2 | safe |
| R14 | Bars: capacity, progress | 4 / 3 / 0 | 4 for bar-shaped elements (L-GEO) | 2 (half of the 4 px height) / 2 / 0 | Keep; a 4 px-tall bar is already a pill. |

### 3.5 Spacing

The Fluent 4 px grid has 2 px sub-steps: 2, 4, 6, 8, 10, 12, 16, 20, 24, 32
(FT `global/spacings.js`). The Windows rules are 8 between buttons, 8 between a
button and its flyout, 8 between a control and its header, 12 between a control
and its label, 12 between content areas, and 16 from a surface's edge to its text
(L-SPACE).

| ID | Rule | Current | Native target | Tag |
|---|---|---|---|---|
| S01 | Grid for **new** UI | none | 4 px, with 2 px sub-steps | n/a |
| S02 | Existing metrics | odd values (9, 11, 13, 15, 22, …) | Keep, except where §4 lists a snap of 2 px or less. | Keep |
| S03 | Row inset from the pane edge | 12 / 12 (`#file-canvas .file-row` overrides the base `.file-row` left 13) | 12 / 12 | Keep. |
| S04 | Dialog button gap | 9 | 8 (ContentDialogButtonSpacing, CD#L50) | safe |
| S05 | Dialog padding | 28 (auth 28–32) | 24 (ContentDialogPadding, CD#L52) | visible (subtle), P3 |
| S06 | Tab icon to title | 9 | 10 (TV#L247) | safe |
| S07 | Command glyph to label | 9 | 8 | safe |
| S08 | Tab strip top | 7: the tab renders 35 high because `.tab{min-height:max(35px,…)}` overrides `height:34px` (measured: `explorer-light.png` column x = 150, tab rows y = 7–41) | 7 (35-high tabs in the 42 bar). WinUI's TabViewHeaderPadding is `0,8,0,0` (TV#L239). | Keep. 8 would need 34-high tabs (1 px, safe, optional). |
| S09 | Menu item insets | item margin 0; menu padding 3 (classic) / 5 (Windows 11) | Windows 11 style: menu padding `2px 0`, item margin `2px 4px`, item padding `0 11px` (WinUI: presenter padding `0,2`, MF#L255; item margin `4,2`, MF#L259; item padding `11,4,11,5` for mouse, pen and keyboard, MF#L261); classic: Windows 11's classic menu spacing, rows 32 high with `0 12px` padding, menu padding 3 (2026-11-06); the classic right-click menu ("Show more options", Shift+right-click, `.legacy`) as Windows 11's Win32 menu measured on reference/ref-05: rows 24 high, menu padding `3px 4px 4px`, icon 10 px and text 36 px in from the menu's edge, 1 px separators 4 px below a row and 2 px above the next (2026-11-23); the Windows 10 choice (`.legacy.win10`) as Windows 10's context menu at 100 % (W10-WA measured at 100 %, W10-CMN at 125 % and divided by 1.25): 22-high rows, the menu's padding `4px 2px` inside its 1 px border, the icon 11 px and the text 36 px in from the menu's edge, 1 px separators in a 7 px band (3 px below a row, 3 px above the next) from 10 px in at the left to 6 px in at the right, a submenu's chevron about 8 px in from the right edge and the longest label about 76 px before it (2026-12-14) | safe |

### 3.6 Elevation

Windows elevation values (L-LAYER): window 128, dialog 128, flyout 32,
tooltip 16, card 8, control 2 (1 when pressed), layer 1; every one has a 1 px
stroke. Fluent's CSS shadow ramp (FT `utils/shadows.js`):
`shadowN = 0 0 2px ambient, 0 (N/2)px Npx key` for N = 2, 4, 8, 16;
`shadow28 = 0 0 8px ambient, 0 14px 28px key`;
`shadow64 = 0 0 8px ambient, 0 32px 64px key`.

| ID | Surface | Current | Native target (GTK CSS) | Tag |
|---|---|---|---|---|
| E01 | Window (CSD) | framed preview `0 16px 54px #20304e26`; native uses GTK's own | Keep GTK's own shadow, so the window matches every other GTK window on GNOME (§8), and set `border-radius: 8px`. A window resized from its edges (`.ox-edge-resize`: browser windows, Open and Save dialogs, File Conflicts) restates GTK's shadow (Default theme `window.csd`: `0 3px 9px 1px alpha(black, .5), 0 0 0 1px` GTK's window edge; on `:backdrop` its lighter pair) and adds a clear `0 0 0 16px transparent` ring, first in both states' lists so the backdrop transition never shrinks it, because GTK takes a press to resize only within the shadow, which reached 6 px above the window; maximized, full-screen and tiled windows keep GTK's shadows (§4.1 "Window edges"). For `.solid-csd` (no compositor): `border: 1px solid @ox_window_stroke; padding: 4px; box-shadow: none; border-radius: 0`. Do not set `padding: 0`. Without a compositor, GTK 4.14 uses the window's border plus padding as the resize area (GTK-SRC `gtkwindow.c`, `get_edge_for_coordinates` and `get_box_border`), so `padding: 0` would leave a 1 px edge that cannot be grabbed to resize (a rule 1 loss). The 5 px band (1 px stroke plus 4 px padding, the same size GTK's theme uses) shows the window's `@ox_chrome` background instead of GTK's grey frame. | safe |
| E02 | Dialog (in-window) | `0 18px 65px #0003`; auth `0 24px 90px #0006` | `box-shadow: 0 0 8px @ox_shadow_ambient, 0 32px 64px @ox_shadow_key;` `border: 1px solid @ox_dialog_stroke` | safe |
| E03 | Menus and popovers | `0 7px 26px #0002` (classic `0 5px 16px #0003`); native `0 7px 26px @ox_menu_shadow` | Windows 11 style: `box-shadow: 0 0 8px @ox_shadow_ambient, 0 14px 28px @ox_shadow_key; border: 1px solid @ox_flyout_stroke`. Classic style: keep `0 5px 16px alpha(black, .2)`; the classic right-click menu (`.legacy`) has no shadow, a 1 px `#a0a0a0` border and square corners, as Windows 11's Win32 menu (measured, 2026-11-23). The Windows 10 choice (`.legacy.win10`): Windows' small drop shadow to the right and below only (`CS_DROPSHADOW`, L-CLS), `box-shadow: 3px 3px 3px -1px alpha(black, .6)`, fitted to W10-WA at 100 %, where the shadow covers about 45 %, 34 %, 21 %, 6 % and 3 % of the background 1 to 5 px beyond the border and starts a few pixels in from the far corners (the fit draws 51 %, 38 %, 22 %, 9 %, 3 %; estimated); a 1 px border, `#a0a0a0` light and `#808080` dark (2026-12-14). | safe |
| E04 | Tooltip | desktop; native `0 2px 8px alpha(black, .15)` | `box-shadow: 0 0 2px @ox_shadow_ambient, 0 8px 16px @ox_shadow_key; border: 1px solid @ox_flyout_stroke` | safe |
| E05 | Cards and panels | 1 px `@border`, no shadow | Same: stroke only. L-LAYER lists cards at elevation 8 with a 1 px stroke. WinUI's card-style controls draw only CardStrokeColorDefault (CT#L250) over CardBackgroundFillColorDefault, without a shadow (observed, unverified). | Keep. shadow8 would be the L-LAYER value (visible, P3). |
| E06 | Bordered buttons (dialogs, details "Open", empty-state action) | 1 px `@border`, flat | `border: 1px solid @ox_control_stroke;` then `border-bottom-color: @ox_control_stroke_edge` in light or `border-top-color: @ox_control_stroke_edge` in dark (CT#L382–389 / CT#L186–190) | safe |
| E07 | Accent buttons | 1 px `@accent` | `border: 1px solid alpha(white, .08); border-bottom-color: alpha(black, .4)` in light; `border-bottom-color: alpha(black, .14)` in dark (ControlStrokeColorOnAccentDefault / Secondary, CT#L245–246 / CT#L41–42) | safe |
| E08 | Toast, transfer panel, drag badge, tab-drag hint | `0 4px 18px #0002` to `#0004` | shadow16 (as E04) | safe |
| E09 | Band separation (title / navigation / commands / content) | 1 px `@border`, no shadow | Same. Windows' layering is two-tone, not shadowed (L-LAYER). | Keep. |

### 3.7 Motion

| ID | Use | Current | Windows 11 (source) | Native target | Tag |
|---|---|---|---|---|---|
| M01 | Hover, pressed and selected colour changes | instant | BrushTransition 83 ms (BT#L174); ControlFasterAnimationDuration 83 ms (CT#L606); "Fade – In + Out, Linear, 83ms" (L-MOTION) | `transition: background-color 83ms linear, color 83ms linear, box-shadow 83ms linear;` | safe |
| M02 | Entrance (surfaces, expanding elements) | menus (M07); otherwise none | Fast-in `cubic-bezier(0,0,0,1)`, 167 / 250 / 333 ms (L-MOTION); ControlFastOutSlowInKeySpline `0,0,0,1` (CT#L602); ControlFastAnimationDuration 167 ms, Normal 250 ms (CT#L603–604) | `167ms cubic-bezier(0,0,0,1)` for anything the app animates | n/a |
| M03 | Exit | none | Fast-out `cubic-bezier(0,0,0,1)`, 167 ms, always with a fade (L-MOTION) | `167ms cubic-bezier(0,0,0,1)` plus `opacity`; menus close at once: fading one out keeps its popup, which holds the pointer grab, on screen after the chosen command has opened the next menu ("Show more options"), and Wayland refuses a second grabbing popup that is not the first's child | n/a |
| M04 | Point to point (moving selection pill) | instant | `cubic-bezier(0.55,0.55,0,1)`, 167 / 250 / 333 ms (L-MOTION) | optional, 167 ms | visible, P3 |
| M05 | Scrollbar expand and contract | web: none | expand 167 ms after 400 ms; contract 167 ms after 500 ms (SB#L173–176, SB#L188–189); spline `0,0,0,1` (SB#L484) | `transition: min-width 167ms cubic-bezier(0,0,0,1), min-height 167ms cubic-bezier(0,0,0,1);` GTK controls the delays. | safe |
| M06 | Loading line | 25 % bar, `1s ease-in-out infinite` | none; Fluent duration and curve tokens are in FT `global/durations.js` and `global/curves.js` | Replaced (VIEW-068): as in Windows Explorer, the address bar's fill is the only progress bar, from the first moment, and no line runs over the items. "Working on it..." and the status bar's "Loading…" wait 300 ms (`slow_delay.rs`) so fast folders never flash them. | safe |
| M07 | Popover open | menus and submenus appear at once, without a fade or slide (2026-12-03, PR #486). Settings › Appearance › Window and layout › Animate menus when they open (`preferences.animateMenus`; off by default and in Pure Windows mode) makes them fade in while sliding 8 px in from the edge nearest what they open from (down below a button or the pointer, up when GTK flips them above it, sideways beside a submenu's row), 167 ms `cubic-bezier(0,0,0,1)`, a CSS animation of `popover.ox-menu > contents` that each opening restarts (menus.css, `window/menu_popover/motion.rs`). Reduced motion takes precedence: while `gtk-enable-animations` is off (M08) menus appear at once whatever the setting says. The address bar's suggestion lists never animate (2026-11-06) | Direct entrance (M02); Windows 11 File Explorer's menus appear at once (PR #486, 2026-12-03) | as now; with the setting on, 8 px stays inside the room GTK keeps for the menu's shadow, so nothing is cut off. While an animated menu opens its contents keep an opacity of 254/255, because GTK 4.14 tells the compositor a popup is opaque from its background colour alone, ignoring CSS opacity, and Weston then drew the fading menu over black | Applied |
| M08 | Reduced motion | `@media (prefers-reduced-motion: reduce)` → 0.01 ms | n/a | GTK disables CSS transitions and animations when `gtk-enable-animations` is false (GNOME "Reduce animation" / `enable-animations`). The address bar's progress fill must then stay still, at a third of the field. | must keep (rule 1) |

### 3.8 Target palette files

Paste these over `light.css` and `dark.css`. Base rules refer only to these
names.

```css
/* light.css */
@define-color ox_title #f3f3f3;
@define-color ox_title_backdrop @ox_title;
@define-color ox_title_hover alpha(black, .04);
@define-color ox_chrome #f9f9f9;
@define-color ox_bg #ffffff;
@define-color ox_sidebar #fafafa;
@define-color ox_flyout #f9f9f9;
@define-color ox_tooltip #f9f9f9;
@define-color ox_card #ffffff;
@define-color ox_text #1b1b1b;
@define-color ox_muted #616161;
@define-color ox_text_tertiary #8d8d8d;
@define-color ox_text_disabled #a3a3a3;
@define-color ox_accent #0067c0;
@define-color ox_accent_hover alpha(@ox_accent, .9);
@define-color ox_accent_pressed alpha(@ox_accent, .8);
@define-color ox_on_accent #ffffff;
@define-color ox_hover #f0f0f0;
@define-color ox_pressed #f3f3f3;
@define-color ox_selected #e8f1fb;
@define-color ox_selected_edge alpha(#80b4e0, .16);
@define-color ox_item_hover #e5f3ff;
@define-color ox_item_selected #cce8ff;
@define-color ox_item_selected_hover @ox_item_selected;
@define-color ox_item_focus_outer alpha(black, .89);
@define-color ox_item_focus_inner alpha(white, .7);
@define-color ox_border #e8e8e8;
@define-color ox_control_stroke alpha(black, .06);
@define-color ox_control_stroke_edge alpha(black, .16);
@define-color ox_control_fill alpha(white, .7);
@define-color ox_control_fill_hover alpha(#f9f9f9, .5);
@define-color ox_control_fill_pressed alpha(#f9f9f9, .3);
@define-color ox_field_bg #ffffff;
@define-color ox_field_bottom #c9c9c9;
@define-color ox_input_bottom #8d8d8d;
@define-color ox_focus_outer alpha(black, .89);
@define-color ox_focus_inner alpha(white, .7);
@define-color ox_text_selection_bg #0078d4;
@define-color ox_text_selection_fg #ffffff;
@define-color ox_critical #c42b1c;
@define-color ox_critical_fill #c42b1c;
@define-color ox_success #0f7b0f;
@define-color ox_smoke alpha(black, .3);
@define-color ox_tab_separator alpha(black, .06);
@define-color ox_tab_strip_line alpha(black, .06);
@define-color ox_scrollbar_thumb alpha(black, .45);
@define-color ox_window_stroke alpha(#757575, .4);
@define-color ox_flyout_stroke alpha(black, .06);
@define-color ox_dialog_stroke alpha(#757575, .4);
@define-color ox_shadow_ambient alpha(black, .12);
@define-color ox_shadow_key alpha(black, .14);
```

```css
/* dark.css */
@define-color ox_title #202020;
@define-color ox_title_backdrop @ox_title;
@define-color ox_title_hover alpha(white, .06);
@define-color ox_chrome #282828;
@define-color ox_bg #191919;
@define-color ox_sidebar #191919;
@define-color ox_flyout #2c2c2c;
@define-color ox_tooltip #2c2c2c;
@define-color ox_card #2b2b2b;
@define-color ox_text #ffffff;
@define-color ox_muted #cccccc;
@define-color ox_text_tertiary #969696;
@define-color ox_text_disabled #717171;
@define-color ox_accent #4cc2ff;
@define-color ox_accent_hover alpha(@ox_accent, .9);
@define-color ox_accent_pressed alpha(@ox_accent, .8);
@define-color ox_on_accent #000000;
@define-color ox_hover #343434;
@define-color ox_pressed #303030;
@define-color ox_selected #263c50;
@define-color ox_selected_edge alpha(#80b4e0, .16);
@define-color ox_item_hover #2d2d2d;
@define-color ox_item_selected #3d3d3d;
@define-color ox_item_selected_hover @ox_item_selected;
@define-color ox_item_focus_outer #ffffff;
@define-color ox_item_focus_inner alpha(black, .7);
@define-color ox_border #373737;
@define-color ox_control_stroke alpha(white, .07);
@define-color ox_control_stroke_edge alpha(white, .09);
@define-color ox_control_fill alpha(white, .06);
@define-color ox_control_fill_hover alpha(white, .08);
@define-color ox_control_fill_pressed alpha(white, .03);
@define-color ox_field_bg #202020;
@define-color ox_field_bottom #5a5a5a;
@define-color ox_input_bottom #9a9a9a;
@define-color ox_focus_outer #ffffff;
@define-color ox_focus_inner alpha(black, .7);
@define-color ox_text_selection_bg #0078d4;
@define-color ox_text_selection_fg #ffffff;
@define-color ox_critical #ff99a4;
@define-color ox_critical_fill #c42b1c;
@define-color ox_success #6ccb5f;
@define-color ox_smoke alpha(black, .3);
@define-color ox_tab_separator alpha(white, .08);
@define-color ox_tab_strip_line alpha(black, .10);
@define-color ox_scrollbar_thumb alpha(white, .55);
@define-color ox_window_stroke alpha(#757575, .4);
@define-color ox_flyout_stroke alpha(black, .2);
@define-color ox_dialog_stroke alpha(#757575, .4);
@define-color ox_shadow_ambient alpha(black, .24);
@define-color ox_shadow_key alpha(black, .28);
```

Staging: *safe* rows can land at once. Until sign-off, the *visible* rows keep
their current values: `ox_accent` stays `#74beff` in dark, `ox_text` stays
`#f1f1f1` in dark, `ox_muted` stays `#aaaaaa` in dark, `ox_card` stays
`#202020` in dark, and the focus colours stay the accent, except the item ring (C29, C30), which file list and navigation pane items draw. `ox_title_hover` in
light is also *visible*. The file art
colours (C46) and snapshot colours (C35) live in the art code, not these
files.

---

## 4. Regions

Every value is a native target. A value in parentheses is the current app
where it differs; ✓ means the target equals the current app.

### 4.1 Title bar and tab strip

| Element | Target | Windows reference | Tag |
|---|---|---|---|
| Bar | height 42 (min `max(42, ceil(25·s + 12))`), `padding-left: 9`, background `@ox_title`, **no bottom border** under the active tab ✓ | WinUI TitleBar is 32 (compact) or 48 (tall) (TTL#L77–78); tabs use the title-bar space and keep the caption buttons on the right (L-TITLE) | Keep. |
| Tab | 35 high (`max(35, ceil(25·s + 7))`; the current app's `height: 34px` loses to this min-height), 7 below the bar top ✓ (S08), natural width 215, shrinking to **100** (80) when crowded, or to the icon, about three letters of the title and the close button when that is wider (the title keeps 7 average characters, as Windows 11 with 25 tabs at 1920 px), radius 8 8 0 0, padding `0 10 0 13`, 2 px apart | TabView: min height 32, width 100–240, header padding `8,3,4,3` (TV#L240–244) | min-width safe |
| Active tab | background `@ox_chrome`, label `@ox_text`, joins the navigation row with no seam; 4 px outward flares at the bottom corners in `@ox_chrome`, drawn by the strip where an edge of the tab shows | TabViewItemHeaderBackgroundSelected (TV#L7); flares: the selected background path extends 4 px past each side (TVX#L551) and 4 × 4 arcs stroke its edge in TabViewBorderBrush (TVX#L547–548). WinUI also sets the selected title SemiBold (TVX#L351); not adopted, because the current app keeps the active tab at 400. | Applied (2026-11-06). |
| Inactive tab | transparent; label `@ox_tab_text_inactive`; hover `@ox_tab_hover` (`alpha(black, .04)` / `alpha(white, .06)`), rounded with the tab's top corners; no pressed fill, as a press brings the tab to the front at once (TAB-004) | Foreground TextFillColorSecondary (TV#L12); hover LayerOnMicaBaseAltFillColorSecondary (TV#L9); pressed LayerOnMicaBaseAltFillColorDefault `#B3FFFFFF` / `#733A3A3A` (TV#L10; CT#L268 / CT#L64) | Applied (2026-11-06). |
| Separators | 1 × 19 px `@ox_tab_separator` (the 35 px tab minus WinUI's 8 px top and bottom margins), in the first pixel of the 2 px gap between two inactive tabs, in the order the tabs show (also while they slide); hidden next to the tab in front or a hovered tab, and none before the first tab or after the last | TabViewItemSeparator, margin `0,8,0,8` (TV#L46, TV#L266) | Applied (2026-11-06); the strip draws them. |
| Tab icon | 16 colour art (folder, drive, network, device), then 10 px to the title | 16 icon, 10 margin (TV#L246–247) | safe |
| Tab title | 12 px, one line, filling the room from 10 px after the icon up to the close button (no spacing but the button's own 5 px around its glyph) or the tab's end, cut at the last pixel where it runs out of room, never an ellipsis; at least 7 average characters wide | 12 (TV#L245); Windows 11 cuts the title at the close button, about 4 px before its glyph (2026-11-17) | Windows 11 (2026-11-17) |
| Close button | 22 × 22, radius 4, glyph 12, hover `@ox_hover` on the active tab and `@ox_title_hover` elsewhere; shown only on the tab in front, a hovered tab, a tab holding the keyboard focus and a dragged tab; elsewhere it takes no room, so the title runs to the tab's end and is cut only where it runs out of room there, as in Windows 11 (2026-11-17; it used to keep its room) | 32 × 24, glyph 12 (TV#L248–251); hover SubtleFillColorSecondary (TV#L49); Explorer shows the × on the selected and the hovered tab (observed) | Keep size; visibility applied (2026-11-06). |
| Snapshot tab | width 330, min 285, `border-top: 2px solid #c48c2f`, badge 10 → 12 px (T05) ✓. Settings' "Mark tabs that show a previous version" off, as Pure Windows mode sets it, leaves the marker and the banner out | Windows 11 shows a previous version as a plain folder | Keep. |
| Scroll arrows | while the tabs overflow, a 24 × 28 button at each end of the strip (`chevron_left_16` and `chevron_right_16`, glyph 12, radius 4, hover `@ox_title_hover`, pressed `@ox_title_pressed`, dimmed at its end), scrolling one tab per click without animation; hidden once the tabs fit; Tab skips them; the strip with its arrows and the + grows up to the window buttons, leaving only the 48 px drag area, and the arrows show only once every tab is at its narrowest (it was capped at 70% before 2026-11-17) | Windows 11 shows ◀ and ▶ at the two ends with 25 tabs at 1920 px (build 26200); its glyph, focus and step are not confirmed | Windows 11 (2026-11-17) |
| New tab (+) | 38 × 34, glyph 14, margin `0 3 0 5`, **directly after the last tab**; hover `@ox_title_hover` | 32 × 24, glyph 12 (TV#L261–263) | Keep size. |
| Drag area | fills the remaining width, **min 48** (16) | TitleBarMinDragRegionWidth 48 (TTL#L85) | safe |
| Open-windows button | none (35 × 30 before): the tab menu's Open windows…, Settings > General and the launcher's Open windows open the list below the tab in front, and the drag area reaches the caption buttons | Windows 11's title bar has none | Removed (2026-11-06). |
| Caption buttons | 46 wide × full bar height (42), radius 0, glyph 10 (I04); hover `@ox_title_hover`; close hover `@ox_critical_fill` with a white glyph; close pressed `alpha(@ox_critical_fill, .9)` with `alpha(white, .7)` | full-bleed backplates; glyphs E921, E922, E923, E8BB (L-TITLE); 46 px width and the close pressed colours (observed, unverified) | glyph visible (crisper) |
| Inactive window (`:backdrop`) | bar unchanged (`@ox_title_backdrop` = `@ox_title`, C02); inactive tab labels and caption glyphs `@ox_text_tertiary`; active tab unchanged | inactive title-bar elements are semi-transparent (L-TITLE); TitleBarDeactivatedOpacity 0.5, deactivated foreground TextFillColorTertiary (TTL#L86, TTL#L33); Mica Alt's inactive fallback is `#DADADA` / `#0A0A0A` (C02) | safe |
| Maximized or tiled | window radius 0; caption buttons flush to the top | L-GEO | safe |
| Window edges | the window resizes from a 4 px band just inside each edge and a 12 × 12 square inside each corner (it covers the 8 px rounded corner), laid over the tabs, panes and caption buttons, and from 16 px outside it (GTK's own is 12); each shows its resize cursor (`nw-resize`, `n-resize`, …) and starts the compositor's resize from its edge (`src/resize_edges.rs`). An edge's band stands aside over a scroll bar (its thumb and its trough) and over a control that takes presses (a button, check box, switch, scale, text field or drop-down), which keep their pixels up to the edge; the corners resize whatever lies under them. None while maximized, full screen, on a tiled edge or on GTK's solid frame (`.solid-csd`, which resizes from its 4 px border and padding). When the desktop names a cursor theme that is not installed, GTK on Wayland finds no named cursor (it does not follow `Inherits`), so the app takes the theme it inherits, `default`'s, or Adwaita (`src/theme/cursor_theme.rs`) | Windows 11 resizes from about 8 px outside its 1 px border and from the border itself (observed, unverified) | Applied (2026-11-10) |
| Tab strip line | 1 px `@ox_tab_strip_line` at the bar bottom, everywhere except under the active tab | TVX#L36–37, TVX#L546, TVX#L337 (C39) | visible, P3; needs §1.1 amended ("no border") |
| Narrow (≤ 960) | tab width 180 ✓ | — | Keep. |
| Narrow (≤ 680) | tab width 150; caption buttons 32 wide; bar `padding-left: 5` ✓ | — | Keep. |

### 4.2 Navigation row, breadcrumbs and search

| Element | Target | Windows reference | Tag |
|---|---|---|---|
| Row | **48** (62) including a 1 px bottom border `@ox_border`; padding `6 16 4 13` around a 37 px content box (room for GTK 4.14, which measures it 35), the 34 px fields 7 px down; group gap 14; background `@ox_chrome`. Children are **vertically centred**, not stretched (D-N08). | Explorer's address row is about 48 (observed, unverified) | Applied (owner decision 2026-11-06). |
| Back, Forward, Up, Refresh | 34 × 34, radius 4, 5 apart, glyph 16; disabled `@ox_text_disabled` | AppBarButton hover and pressed (ABB#L77–79) | safe |
| Address box | 34 high including borders; radius **4** (5); `border: 1px solid @ox_border; border-bottom-color: @ox_field_bottom`; background `@ox_field_bg`; padding `0 8 0 11`; gap 10; location icon **16** (17) | TextBox: min height 32 (GX#L96), padding `10,5,6,6` (CC#L26), strong bottom stroke (TB#L155–162) | safe |
| Address focus or edit | bottom edge 2 px `@ox_accent`, drawn as `border-bottom-color: @ox_accent; box-shadow: inset 0 -1px @ox_accent` (no height change) | Focused border `1,1,1,2` with an accent bottom (CC#L25; TB#L164–171) | Keep. |
| Crumb | 28 high, padding `0 9`, radius 4, 12 px, `border: 1px solid transparent`; hover `@ox_hover` with a `@ox_border` edge; keyboard focus is the focus ring (§4.13) | BreadcrumbBar: normal weight, hover and pressed change only the text colour (BB#L39–42). Explorer shows a hover backplate (observed, unverified). | Keep. |
| Crumb divider | chevron glyph 11 in `@ox_text_tertiary`, 1 px padding each side | E974 at 12 px, padding `2,0` (BB#L36–38, BB#L64) | safe (colour) |
| First chevron | the divider's chevron, 20 wide, right after the location icon and before the first crumb; it lists Home, This PC, Network and the Recycle Bin, the place the crumbs start at in bold; it takes the keyboard as a crumb does (the first stop for Tab and Left; Down, Enter or Space opens its menu) | Explorer's address bar starts with a chevron that lists the top-level places (observed, unverified) | Applied. |
| Crumb overflow | the crumbs that do not fit collapse, from the first on, into a « button (`chevron_double_left`, 20 wide) in the first chevron's place, decided again whenever the bar's width changes; its menu lists them, the nearest last, then the top-level places; the current folder's crumb always shows in full and nothing scrolls. The « takes the keyboard as the first chevron does, and takes over its focus when it replaces it. The web app scrolled instead. | BreadcrumbBar ellipsis flyout (BB#L29 / BB#L60); Explorer's address bar shows « (observed, unverified) | Applied. |
| Crumb menus | every subfolder in one menu, scrolling when it is taller than the monitor; no "More" page | Explorer lists all subfolders (observed, unverified) | Applied. |
| History chevron | 22 × 24, glyph 12, `@ox_muted`, right end | — | Keep. |
| Edit mode | an entry replaces the crumbs; 13 px; all text selected on entry; selection `@ox_text_selection_bg` / `_fg` | CT#L328 | safe |
| Suggestion list | the typed history (F4, the chevron, Alt+Down) or completions of the typed path, up to 12 rows under the entry and as wide as the address box; rows **40** at 100 % text (`22 × s + 18`), radius 4, 1 px margin (4 px in from the flyout's sides, 2 apart), text 16 in, ellipsized in the middle; the selected row `@ox_hover` with a 3 × 16 `@ox_accent` bar (radius 2) at its left edge, as the sidebar's; hover the fill alone; high contrast adds a 1 px accent outline. Down with no row selected takes the first, Up the last; past either end no row is selected and the typed text comes back (the next key wraps); the row's address goes into the entry; Enter or a click goes there; Escape puts back the typed text and closes the list, a second Escape ends editing (2026-11-07) | WinUI list rows are 40 high with the selection pill (the user's Windows 11 screenshot typing `c:/inetpub`); keys as the shell's IAutoComplete drop-down (ReactOS `CAutoComplete::OnListUpDown`; not checked on Windows) | visible |
| Search box | 235 × 34 (195 at ≤ 1190, 175 at ≤ 960, hidden at ≤ 680); radius 4; padding `0 35 0 12`; 12 px; placeholder "Search *folder*" in `@ox_muted`; search glyph 15 in `@ox_muted`, **11 px from the right edge**; focus as the address box | placeholder TextFillColorSecondary (TB#L142); Explorer puts the glyph at the right end (observed, unverified) | Keep. |
| Search results | once a search runs, a step of the tab's history titled "Search Results in *folder*" in the tab, the window title and the Back and Forward tooltips and menus; the address bar shows the folder's crumbs, then a "Search Results in *folder*" crumb that runs the search again, with the search glyph (`ox-search-20-symbolic`) as the location icon and the tab icon; Back returns to the folder with the box empty | Windows 11 File Explorer's search location ("Documents › Search Results in Documents") | gain |

### 4.3 Command bar

| Element | Target | Windows reference | Tag |
|---|---|---|---|
| Bar | **48** (55) including a 1 px bottom border (min `max(47, ceil(30·s + 12))` + 1); padding `0 15`; gap 4; background `@ox_chrome`; scrolls horizontally when too narrow | CommandBar compact height 48 (CB#L72); Explorer is about 48 (observed, unverified) | Applied (owner decision 2026-11-06). |
| Icon command | 34 high, min 38 wide, padding `0 10`, radius 4, glyph **16** (18) | I01 | safe |
| Text command | padding `0 11`, 12 px label, glyph **16** (17), gap **8** (9); dropdown chevron 12 in `@ox_muted`, 4 px after the label | AppBarButton label 12 (ABB#L33) | safe |
| "New" | padding `0 10 0 8` ✓ | — | Keep. |
| Separator | 1 × 20, `margin: 0 10`, `@ox_border` | AppBarSeparator 1 px, DividerStrokeColorDefault, margin `2,8,2,8` (ABS#L8, ABS#L14–16) | Keep. |
| States | hover `@ox_hover`; pressed `@ox_pressed` with `@ox_muted` text; disabled `@ox_text_disabled`; toggled (Details open) `@ox_selected` | ABB#L77–79, ABB#L12 | safe |
| Right group | Update (accent fill, download glyph and "Update" or "Restart", only while a release waits), Settings (gear) and the Details toggle ✓. The Appearance button (sun or moon glyph with a "Light" / "Dark" label) is built but hidden; Settings › Appearance chooses the theme (2026-11-04). Settings' "Show the Settings button in the command bar" off, as Pure Windows mode sets it, hides the gear and lists OpenXplorer settings after Options in "…" | Windows 11's command bar has no gear | Applied. |
| See more (…) | Windows 11 File Explorer's "…" (2026-11-03, the user's requests with current Windows 11 screenshots; CMD-007). In a folder: Undo and Redo, each only while it can run and named plainly, as Windows' "…" names them (the folder's own menu names the step), Redo with Undo's arrow mirrored │ Pin to Quick access, also in a pinned folder, where it leaves the pin as it is (Windows' "…" never offers Unpin; the navigation pane's menu does, 2026-12-03) │ Select all · Select none · Invert selection · Select items matching… (the app's) │ Properties (wrench; the selection's, else the folder's) · Options (gear). In This PC and Network, in Windows' order: Add a network location (the connect dialog with a Type list, titled so and starting at Secure WebDAV, as Windows' wizard adds websites and FTP sites; it saves under Network locations) · Map network drive (Windows 11's dialog, §4.11) · Disconnect network drive (a submenu of the network mounts, one per mount and named as the volume monitor names it, each unmounted with `win.disconnect`; a saved share inside a mount is not listed apart, since disconnecting ends the whole mount; disabled, saying "No network drive is connected.", while there is none) │ the selection commands │ Properties · Options; no Pin. This PC's Properties opens the desktop's system information app, as Windows' opens the system's properties: KDE's Info Center on Plasma, else GNOME Settings' About page (`gnome-about-panel.desktop`, `gnome-control-center system about`) or its System page, found by desktop file; where none is installed it is left out, not greyed (the user's decision, 2026-11-04). Network's Properties stays disabled, saying pages have none. Windows' Connect to a media server is left out: GVfs has no UPnP/DLNA backend (`dav+sd` is WebDAV found through DNS-SD, not a media server), so there is nothing it could open. Glyphs (2026-11-04, compared with the user's Windows 11 screenshots): Undo and Redo (`arrow_undo`, Redo mirrored) and Pin (`pin_16`) in Windows' blue (the same two values), as Windows draws them; Select all, Select none, Invert selection, Options and This PC's Add a network location, Map network drive and Disconnect network drive are **custom, not Fluent**: original icons made for OpenXplorer to match Windows 11's command-bar glyphs (a dashed frame with blue squares, four outline squares, a mix of both; a gear with a blue centre; a monitor, a drive and a crossed-out drive on a blue network connector), with no third-party source, under the project's licence, their grey in the text colour and their blue in Windows' blue, #0078d4 in the light theme and Windows' dark-theme accent fill #60cdff in the dark one (`native/icon-sources/`); Properties (`wrench`) is plain. No item shows shortcut text, as in Windows; the keys work and the keyboard shortcuts window lists them. Windows' newer builds also list Filter ▸ on Home, Recent and search results; it is not built yet. Earlier moves (Settings, appearances, Default file explorer, the cache toggle, Keyboard shortcuts, Help, License & source, About this build, Show hidden files) are as before: Settings, Ctrl+, (Folder Options' More settings… left on 2026-11-07, as Windows' dialog has none), and View > Show > Hidden items; since upstream's 2026-11-04 change Settings also has its gear beside Details again. | File Explorer "…" in a folder and in This PC, Windows 11 (the user's screenshots, 2026-11-03) | Applied. |
| View menu | Extra large icons · Large icons (`rectangle_landscape`) · Medium icons (`desktop`) · Small icons (`grid`) · List (`text_column_two`) · Details (`text_bullet_list_ltr`) · Tiles (`apps_list_detail`) · Content (`content_view`), the chosen view marked with a dot │ Details pane (`panel_right`, Alt+Shift+P) · Preview pane (`panel_right_gallery`, Alt+P), the open one marked with a dot; they share the pane at the right and opening one closes the other, as in Windows; the Preview pane is the details pane showing only its preview, under the heading "Preview" · Show ▸ │ Split view F3 · Folder tree F7 · Terminal │ Larger, Smaller and Reset text. Settings leave out Split view (General ▸ Offer split view), Folder tree and Terminal (Menus & shortcuts ▸ Toolbar and other menus ▸ Show Folder tree and Terminal in the View menu) and the text sizes (Appearance ▸ Theme and text ▸ Theme and text ▸ Show text size in the View menu); Pure Windows mode turns all three off, so View ends with Show, as Windows 11's. Show: Navigation pane (`panel_left`) │ Compact view (`arrow_autofit_height`) │ Item check boxes (`checkbox_checked`) · File name extensions (`document`; off by default, as in Windows: a known type's extension is hidden in the file list, tooltips, the details pane and an opened archive's crumb) · Hidden items (`eye`, Ctrl+H), each with a check mark while on. Split view, Folder tree and Terminal are Dolphin's and stay at the top level, where they were before Show. No item shows shortcut text, as in Windows' View menu (2026-11-04); the keys work and the keyboard shortcuts window lists them. | File Explorer View and View > Show, Windows 11 (the user's screenshots, 2026-11-03) | Applied. |
| Sort menu | Name · Date modified · Type · More ▸ (Size and the further keys) │ Ascending · Descending │ Group by ▸ │ Folders first (the app's own, a toggle with a check mark). Settings ▸ Menus & shortcuts ▸ Toolbar and other menus ▸ Show more items in the Sort and column menus off (Pure Windows mode) leaves out Folders first, folders then staying separated from files as in Windows 11 (first ascending, last descending), and More's Permissions and User group. As in Windows 11 (the user's screenshot, 2026-11-05), no row has a glyph, in More and Group by either: a dot in the mark column marks the chosen column, direction and grouping. The folder's right-click Sort by shows the same rows. No menu row shows a tooltip, as Windows 11's menus show none: not one repeating its label, not one for a label the menu cuts short, and not one for a disabled row, which tells screen readers why in its accessible description. The compact right-click menu's icon-only strip buttons keep their tooltips, as Windows' do. | File Explorer Sort, Windows 11 (the user's screenshot, 2026-11-05) | Applied. |
| Recycle Bin | In the Recycle Bin, as in Windows 11 File Explorer: after View, a separator, **Empty Recycle Bin** (`delete_dismiss`) and **Restore all items** (`arrow_counterclockwise`), text commands like Extract all; Restore all items reads **Restore the selected items** while items are selected. Both are greyed while the Recycle Bin is empty. New stays greyed; Cut, Copy, Paste, Rename and Share stay greyed, as before (Windows also offers Cut there). Empty Recycle Bin asks Windows' "Delete Multiple Items" / "Are you sure you want to permanently delete these N items?" with Yes and No. Restoring onto a name taken again in the original folder asks **Replace or Skip Files** in the progress window under "Moving N items to <folder>", as a move does, also when an item restored before it from the same place took the name; Skip leaves the item in the Recycle Bin and says nothing. Any other failure asks in the progress window too, and nothing is said once the restore ends. | File Explorer in the Recycle Bin, Windows 11 | Applied. |
| Responsive | ≤ 1190: gap 1, padding `0 10`, separator margin `0 6`; ≤ 960: commands padding `0 8`, min width 32; ≤ 680: hide Share, Cut, Rename and the Details toggle (they stay in More) ✓ | CommandBar overflow (CB#L5–8) | Keep. |

### 4.4 Sidebar

| Element | Target | Windows reference | Tag |
|---|---|---|---|
| Pane | width 210 by default (185 at ≤ 1190, 175 at ≤ 960, 150 at ≤ 680), user-resizable; background `@ox_sidebar`; padding **`12 8 0`** (`13 7 0`) | Explorer pane default width about 200–220 (observed, unverified) | safe |
| Resizer | 6 px wide, background `@ox_sidebar`, 1 px `@ox_border` right edge; hover or focus: `@ox_selected` with a 2 px `@ox_accent` centre line | — | Keep. |
| Entry | **31** high (min `max(31, ceil(20·s + 11))`), 1 px above (**32** pitch; 35 and 36 before), radius 4, padding `0 11 0 19` (`0 11` before), 12 px text; a **16** px icon 2 px in and 14 px before the name, so every top-level icon (Home, the pinned folders, This PC, Network) sits in one column 28 px into the pane, a chevron's room in, as in Windows 11 (2026-11-06; Home 20, pins 24 and This PC 28 before); pinned rows are full width on the same pitch (the inset Quick access box is gone); Compact view **23** high, **24** pitch (min `max(23, ceil(20·s + 3))`; 24 high and 25 pitch before), a separator keeping its 24, one row's room, and a removable drive's eject button 20 high so its row is no taller, as Windows 11's Compact view (measured by the owner, 2026-11-08) | NavigationViewItem min height 36 with margin `4,2` (NV#L217, NV#L228); TreeViewItem 28 with margin `4,2` (TR#L79, TR#L82); Explorer's navigation pane rows are about 32 apart, about 24 in Compact view (observed, unverified) | Applied (owner decision 2026-11-06). |
| States | hover `@ox_item_hover`; pressed and current location `@ox_item_selected` (C17 items, C19 items), the pill kept clear (Explorer's navigation pane has none; 2026-11-02); keyboard focus: the two-tone item ring (§4.13); the folder tree's rows the same. A row whose menu a right-click opened stays plain, with the buttons on it, until the pointer has left its area once or the menu closes; every other row lights up as usual meanwhile (SIDE-037, `window/menu_hover.rs`). A chevron under the pointer draws no box, only itself in `@ox_muted` | File Explorer's navigation pane shares the item view's colours (observed, unverified); TreeViewItem hover and selected fills (TR#L47, TR#L50). Measured on Windows 11 26200.9974, dark, 2026-12-31: under an open compact menu the right-clicked row is the pane's own #191919 while the pointer moves inside it, other rows, the command bar and the file list light up, and the row does again once the pointer comes back; an arrow has no box, the row lights up and the arrow turns a little grayer (its color was not measured) | Applied (2026-11-06). |
| Selection pill | 3 × **16**, radius **2** (3 × 15, radius 4), `@ox_accent`, at the left edge, centred vertically | NavigationView indicator 3 × 16, radius 2 (NV#L220–222); TreeViewItem 3 × 16, radius 2 (TRI#L130) | safe |
| Indent | child rows `padding-left: 35`, one 16 px level in from the top-level icons (32 before); expander chevron 9 in `@ox_muted` | TreeView chevron (TRI#L143–145); Windows 11's navigation pane indents a level by about 16 (observed, unverified) | Applied (2026-11-06). |
| Pin glyph | filled, inking 11 × 11 at 1x, in `@ox_pin`, `#95a0a6` in dark and `#848e94` in light (`@ox_text_tertiary` on a hovered or selected row), right-aligned, on pinned Quick access rows; the app's own shape (`ox-pin-11-filled`) | Windows 11 26200.9974 at 100 %, dark, Compact view: 11 × 11, filled, `#95A0A6` on `#191919` (measured 2026-12-31); light was not measured and takes the same tone | Applied (2026-12-31) |
| Group separator | 1 px `@ox_border`, margin `12 13`; between the groups of Windows 11's pane only: Home and Gallery │ pinned folders │ This PC and Network │ saved searches, and Recent files, Recent locations and Recycle Bin while Settings' "Show more items in the navigation pane" is on (none between This PC and Network) | NavigationView separator margin `0,3,0,4` (NV#L247); Windows 11's navigation pane divides Home and Gallery, the pins, and This PC with Network (observed, unverified) | Applied (2026-11-06). |
| Headings | T06 | L-TYPE casing | visible, P3 |
| Quick access drop | block `border: 1px solid @ox_accent` (2 px in high contrast), background `@ox_selected`, heading in `@ox_accent`; insertion line 2 px `@ox_accent`, radius 2; dashed 30 px tail row when empty ✓. With "Show more items in the navigation pane" off, as Pure Windows mode sets it, there is no tail row: the bottom quarter of Gallery pins, with the insertion line | Windows 11's pane has no tail row | Keep (rule 1). |
| Bottom area | None: the list and the folder tree reach the pane's foot. The Python app's "Map network drive" button (`.sidebar-bottom`) is gone; Map network drive is on This PC's and Network's right-click menus and in their "…" (NET-001, CMD-007) | Windows 11's navigation pane has nothing pinned below its tree; Map network drive is on This PC's and Network's menus and in This PC's "…" (observed, unverified) | Applied (2026-11-07). |
| Network rows | network art (folder or server glyph on a green pipe, `networkIcon`) ✓ | — | Keep. |

### 4.5 Details view

| Element | Target | Windows reference | Tag |
|---|---|---|---|
| Header | **32** (38) including a 1 px bottom border `@ox_border` (min `max(32, ceil(24·s + 8))`); 12 px `@ox_muted`, weight 400; column padding `0 12`; header row inset `0 14` so labels line up with cell text | Explorer header labels are 12 px secondary text; the header is about 32 high (observed, unverified) | Applied (owner decision 2026-11-06). |
| Header hover | the title under the pointer `@ox_hover`; a 1 px divider after each title, `alpha(@ox_text, 0.32)`, shown all the time | Explorer draws them all the time, #636363 on #191919 in dark, the titles' full height (reference capture ref-01, no hover, 2026-11-22) | Applied (2026-11-06). |
| Size header | label **left-aligned**, as every title, 12 px left padding; the sizes under it stay right-aligned | Explorer left-aligns every header and right-aligns sizes (observed, unverified) | Applied (2026-11-06). |
| Resize handle | 8 px hit area centred on the column edge; hover `@ox_selected` with a 2 px `@ox_accent` line; column-resize cursor | — | Keep. |
| Sort indicator | chevron glyph 12 (`ox-chevron-up-16` ascending, `ox-chevron-down-16` descending) 6 px after the title, as GTK's own indicator restyled, **primary sort column only**; the sorted title in `@ox_text`; sorted any way but Name ascending, the title, chevron and a 2 px line under it in `@ox_accent` | Explorer draws a small chevron centred on the header's top edge, ^ ascending and v descending (observed, unverified); the owner chose the chevron beside the title and the accent for a non-default sort, as Explorer's was too easy to miss | Applied (2026-11-21, replacing the 2026-11-06 top-edge chevron); see D-N05. |
| Sort indicator, Windows style | Settings > Appearance > Columns > Column header style set to Windows (`preferences.columnHeaderStyle: "windows"`; the app's own style above stays the default and is not stored): chevron glyph 13 (`ox-chevron-up-16` / `ox-chevron-down-16`), so its stroke is 8 × 5 px at 1×, `@ox_muted`, centered over the column on the title's first row (4 px above it, so the stroke sits on rows 0 to 4) as the title's background, **primary sort column only**; every title's text 2 px higher, its caps 8 px down, the title keeping its height, so 3 px stay clear under the stroke; the title keeps `@ox_muted` and normal weight, no accent, no line, no background change; hover `@ox_hover`, pressed `@ox_pressed`; GTK's own indicator stays hidden | Explorer draws a thin gray chevron 8 × 5 px on the header's first row, centered over the whole column, with the title's caps 8 px down and 3 px clear under the chevron, ^ ascending and v descending, and leaves the title as it is (measured on reference ref-01, Windows 11 at 1920 × 1080, 100%, dark) | Applied (2026-11-22) as an opt-in setting; matched to ref-01 2026-11-23. |
| Line under the column titles | Settings > Appearance > Columns > Show a line under column titles: on by default (the owner's choice), a 1px `@ox_border` line under the Details titles; off (`preferences.columnTitleLine: false`, stored only when off) draws none, as Windows 11, and the titles keep their height |
| Columns | Name (flexible, min 170), Date modified 152, Type 135, Size **78** (native 90); at ≤ 1190: 140 / 132 / 112 / 63; at ≤ 680: Name and Size only; user-resized widths persist | — | Keep. |
| Search-results columns | Name (min 160), Folder (min 210, 1.2×), Type 110, Size 74; folder text 11 → **12** px `@ox_muted` | — | Keep, except T04. |
| Row, normal | pitch **32** = 30 row + 2 gap (`row = max(32, ceil(24·s + 8)) − 2`; 38 before); first row 4 below the header (5) | ListViewItem min height 40 (LV#L166); Explorer normal pitch about 30–32 (observed, unverified) | Applied (owner decision 2026-11-06). |
| Row, compact (new) | pitch **21** = 19 + 2 (`max(21, ceil(24·s − 3)) − 2`), behind a "Compact view" toggle in View; a group heading's box **27** (8 taller than a row, `max(21, ceil(24·s − 3)) + 6`), 2 above it and 1 below, so its 15 px title has room inside its hover box and its capitals stand 26 below the row before and 27 above the row after; the column header **26** with its line (titles `max(25, ceil(24·s + 1))`), the first heading's title 14 below it; Tiles' rows 57 apart (padding 4 above and below, a 1 px gap, lines on a 16 px pitch, each line 16 tall whatever the font's own line height) under headings 26 tall (no gap above, a box of padding 4 round the title, 1 below); Content's lines 18 apart (16 tall, 2 between) under headings 32 tall (2 above, padding 5, 3 below); the Icons and List layouts unchanged | Explorer "Compact view" (`UseCompactMode`), measured at 100% by the owner (2026-11-08): rows 21 apart, heading 26 / 27, column header 26, navigation rows 24, Tiles' heading over one row 83 to the next, Content 48 apart with headings 31–32 / 48–49 | Applied (2026-11-08; pitch 26 before, which kept 24 as the lowest row) |
| Row backplate | inset 12 from both pane edges ✓ (S03); radius 4; inner padding `0 2`; cells padding `0 12` | ListViewItemCornerRadius 4 (LV#L210) | Keep. |
| Name cell | icon **16** (21), gap 11, `@ox_text`, ellipsis at the end | Explorer details view uses 16 (I07) | Applied (owner decision 2026-11-06). |
| Other cells | `@ox_muted`; Size right-aligned with 12 px right padding and tabular figures (T14) | — | Keep. |
| Row states | hover `@ox_item_hover`, no edge; pressed and selected `@ox_item_selected`; selected and hovered `@ox_item_selected_hover`; the focused row while the list has the keyboard: a 1 px `@ox_item_focus_outer` outline, selected or not; keyboard navigation: the two-tone item ring (§4.13); cut: the icon only at `opacity: .5`, the name and details at full strength, as Windows 11 draws a cut item (VM check, 2026-11-22); drag source: `opacity: .5`; drop target: `outline: 2px solid @ox_accent` inset with `@ox_selected` | LV#L170–173, LV#L183; File Explorer's item view (C17 items, C19 items) | Applied (2026-11-06); see §3.1 |
| Rubberband | 1 px `@ox_accent`, fill `alpha(@ox_accent, .15)`, radius 0 | — | Keep (native). |
| Rubberband start (new) | a primary drag from below the rows, or from the empty part of an **unselected** row (right of the end of its name, or in its other columns); the icon and name, and a selected row, drag the item; a click without a drag anywhere on a row selects it (full-row select) | Explorer: the white space right of an unselected item's name is the background (The Old New Thing, 2009-08-05); Details view's full-row select selects a row clicked in any column | Applied (SEL-002, SEL-012). |
| Drag label (new) | under the drag icon, over this app's drop targets: "→ Move to Documents", "+ Copy to Documents", "Create link in Documents"; padding `3 8`, 1 px `@ox_border`, radius 4, `@ox_chrome`, text `@ox_text`, glyph 12 (`arrow_right`, `add`, `link`) in `@ox_accent`; none where a release does nothing or for a right-button drag | Explorer's drop description beside the pointer (observed) | Applied (DND-028). |

### 4.6 Icon view

| Element | Target | Windows reference | Tag |
|---|---|---|---|
| Cell | width `max(135, ceil(90·s + 45))`, height `130 + max(0, ceil((s − 1)·46))`; tiles are 4 px apart (cell minus 4 wide, minus 2 high); the grid starts 10 px from the left and 5 px from the top | — | Keep. |
| Tile | radius **4** (6); padding `12 10`; gap 8; icon **96** (Large icons; 56 before, owner decision 2026-11-06), top-aligned; name 12 px, centred, at most two lines, line height 1.35, ellipsis | GridViewItem radius 4 (GV#L109); grid items use centred caption text (L-SPACE) | safe |
| States | as rows, without an edge | GV#L111 draws a 2 px selected border; File Explorer's Windows 11 item view draws none (observed, unverified) | Applied (2026-11-06). |
| Thumbnails (gain) | images and video show the freedesktop thumbnail in the icon box, radius 4, 1 px `@ox_border` | Dolphin and Explorer both preview (§8) | gain |
| Other sizes | Small **16**, Medium **48**, Extra large **256** (28, 40 and 96 before, owner decision 2026-11-06); Ctrl + wheel also stops at 22, 28, 32, 40, 56, 64, 80, 128, 160 and 192 (gain); cell width `max(grid_width, icon + 79)`, height `grid_row + icon − 56`, so a 56 px tile keeps the web's 135 × 130 cell. A size saved before keeps its pixels. | Explorer sizes 16 / 48 / 96 / 256 (observed, unverified) | Applied. |

### 4.7 Status bar

| Element | Target | Windows reference | Tag |
|---|---|---|---|
| Bar | hidden with Folder Options' "Show status bar" off, as in Windows; 30 including a 1 px top border (min `max(29, ceil(15·s + 9))` + 1); padding `0 13 0 19`; gap 18; background `@ox_bg`; text **12** px (11) in `@ox_text`, not dimmed, as Windows 11 writes it (measured 2026-12-03) | 12 px minimum (L-TYPE) | text visible, P2 |
| Left | "N items", then, while something is selected, a 1 × 14 `@ox_text` divider 10 px from each side and "1 item selected  19.0 KB" / "N items selected  1.23 MB" (the size, written as Explorer writes sizes, only when every selected item is a file); type-to-select hint in `@ox_accent`, or `@ox_muted` when nothing matches (left out, with "Not updated live", while Settings' "Show more in the status bar" is off, as Pure Windows mode sets it); ellipsis at 48 % width. No folder total, no name or type of the selected or hovered item, no free space (2026-11-05) | Windows 11 File Explorer's status bar: item count, divider, selection and its size | Keep; D-N13. |
| Right | the update button 24 × 24 only while an update needs the user (the status mode, **12** px, is hidden: Explorer names no build there; 2026-11-02); then the Details view and Large icons toggles, 24 × 24 with glyph **16** (15); active toggle `@ox_selected` with a `@ox_accent` glyph. No free space and no zoom slider (2026-11-05) | Explorer puts Details and Large icons toggles at the right of its status bar (observed, unverified) | safe |

### 4.8 Details pane

| Element | Target | Windows reference | Tag |
|---|---|---|---|
| Default | Closed for a new user; Details or Alt+Shift+P opens it, and the choice is saved | Windows 11 Explorer opens with the Details and Preview panes closed | Keep. |
| Pane | width **262** (from 235 at 1190 down to 180 at 961 as the window narrows, hidden at ≤ 960; the list's Name column gives way first, down to 140, before the list scrolls sideways); user-resizable by its left edge (6 px over the pane, invisible at rest; a 2 px `@ox_border` line under the pointer, `@ox_accent` while dragged or focused; `ew-resize`; no tooltip) from 180 to 1600 and what leaves the files 300 beside the navigation pane, kept for every window (`detailsPaneWidth`), back to the window's width on a double-click, Home, or the layout reset; a Tab stop named "Resize pane" (PROP-041); `border-left: 1px solid @ox_border`; padding `22 22 16`; background `@ox_bg` | Explorer details pane about 260–320 (observed, unverified) | Keep. |
| Order | preview, small icon and name, Share, "Details" heading over the rows, Properties (Windows' Recent Activity has no source here) | Windows 11 Explorer's Details pane (Microsoft's screenshot of build 23451, BleepingComputer 2023: preview, small icon and name, Share, Recent Activity, Details with Type, Size, File location, Date modified, then Properties with a wrench) | visible (owner direction 2026-11-06: Windows 11 parity) |
| Close | no heading or close button: View › Details pane, the command bar's Details toggle and Alt+Shift+P hide the pane (the header with its close button before) | Windows 11's pane has neither (same screenshot) | visible (owner direction 2026-11-06) |
| Preview | 148 high for the art, with no background, border or corners (#233); large icon **96** with `drop-shadow(0 4px 4px alpha(black, .04))`; several items show the art of the first three at 80, stacked 10 px apart, the first in front; a photo, a document's thumbnail or a player fills the width, at most 180 high. A divider over the preview's bottom edge (6 px, invisible at rest; a 2 px `@ox_border` line under the pointer, `@ox_accent` while dragged or focused; `ns-resize` pointer; no tooltip) makes the preview taller or shorter: at least 96, at most 640 and what leaves the name and Details 180 of the pane; a picture keeps its shape inside it, 17 above and 16 below. The height is kept for every window (`detailsPreviewHeight`); a double-click on the divider, Home on it, or Settings' "Sidebar and column widths" reset return the preview to its content's height. It is a Tab stop named "Resize preview" with the separator role and the height as its value; Up and Down move it 10 (40 with Shift), End to its most. Only the Details pane has it | Windows' pane shows the picture itself across the pane, or the large icon; it has no divider (kept in Pure Windows mode, §1.2 rule 2) | visible |
| Icon and name | icon 20 beside the name, 8 apart (a folder's name alone; several items' stack stands for them); name 14 / 600, selectable, wraps anywhere; 14 px above and below (the name was 20 with no icon) | Windows' pane: the small icon beside the name in semibold text (same screenshot) | visible |
| Share | bordered button 32 high with glyph 16, as wide as its text; only where the desktop can share (CMD-037) and something is selected; 18 px below | Windows' pane: Share under the name (same screenshot) | visible |
| Details | heading 13 / 600, 10 px below; grid with an 88 px name column, row gap 10, column gap 12; names `@ox_muted`; values selectable with the pointer, each read as "Name: value"; text 12 px; no label is a Tab stop, the buttons are | Windows' pane: the "Details" heading over muted names and their values (same screenshot; Windows sets the values flush right) | visible |
| Rows | a file: Type, Size, File location, Date modified, Date created (date and time, as the Date modified column); a folder: Type, File location, Date modified (no size, never counted); then a photo's Date taken, Dimensions, Rating, Title, Tags, Authors, Camera maker, Camera model, F-stop, Exposure time, ISO speed, Exposure bias, Focal length, Flash mode, or a recording's Length, bit rates and artists, as Properties' Details tab words them; several: "N items selected" with their Size while every one is a file (#233); none: "Downloads (2 items)" (the folder's name and the items the list shows: a search's results while searching), then the hint box, no rows, Share or Properties | Windows' pane lists Type, Size, File location and Date modified for a file (same screenshot), a photo's dimensions, date taken and exposure | visible |
| Hint | with nothing selected: the (i) glyph 16 and "Select a single file to get more information." (Windows goes on "and share your cloud content"; the app has no cloud content, so it stops there) in a box with `@ox_chrome`, 1 px `@ox_border`, radius 7, padding `10 12` | Windows 11's pane with nothing selected (the PR author's Windows 11 VM, 2026-11-06; the wording is quoted in Microsoft Q&A threads) | visible |
| Properties | bordered button 32 high with the wrench glyph 16 (`wrench_20_regular`, as Windows' pane); 20 px below the rows; not with nothing selected | Windows' pane: Properties with a wrench under the rows (same screenshot) | visible |

### 4.9 Menus and context menus

Both styles stay, because the preference is behaviour (rule 1).
**Classic** is the default.

Settings › Menus & shortcuts › Right-click menu › **Windows 10** draws the
classic right-click menus (a file's, a folder's, several items', the folder
background's, the navigation pane's, This PC's and its drives', Home's, the
Recycle Bin's, and their submenus such as Open with, Send to, New, View,
Sort by and Group by) as Windows 10 (22H2) File Explorer draws its context
menu, with the class `win10` beside `legacy` (`resources/skin/menus.css`,
`MenuPopover::set_windows_10_look`). Windows 11's own classic menu, behind
"Show more options" and on Shift+right-click under the Windows 11 choice,
keeps Windows 11's look, and Pure Windows mode keeps the Windows 11 choice.
22H2 is a scoped release over 21H2 (L-22H2), so 21H2 captures stand for it.
The "Windows 10 look" rows below give its values; it keeps the classic
look's access keys, check marks, bold default command and opening at once.

| Element | Classic target | Windows 11 style target | Windows reference | Tag |
|---|---|---|---|---|
| Surface | width `max(264, 235·s)`; padding 3; radius 8 (2026-11-06; it was 2); 1 px `@ox_flyout_stroke`; background `@ox_flyout`; shadow `0 5px 16px alpha(black, .2)` | width `max(276, 235·s)`; padding `2 0`; radius 8; 1 px `@ox_flyout_stroke`; background `@ox_flyout`; shadow E03 | MF#L202–203, MF#L255; L-GEO; L-LAYER | safe |
| Height and placement | as tall as the monitor it opens on, less 8 px above and below; scrolls only beyond that. At a point, a menu that may fit neither below nor above opens beside it, top at the point, and GTK slides it up to stay on the monitor; below a button, a menu GTK cuts short there opens beside the button the same way (`window/menu_popover/height.rs`) | same | a menu fits on its monitor and scrolls only when taller (observed, unverified) | Keep. |
| Item | min height `22·s + 10` (32, Windows 11's classic menu spacing; it was 33); padding `0 12` (it was `0 9`); radius 0; gap 9; glyph 16 (15) | min height 29 plus a `2 4` margin (33 pitch); padding `0 11`; radius 4; icon column 16 + 12 | MF#L259–261, MF#L212, MF#L388 | safe |
| Label | 12 px `@ox_text`, ellipsis | same | MenuFlyoutItemForeground (MF#L177) | Keep. |
| Accelerator | none in the context menu, its submenus included, as Windows 11's classic menu shows no shortcut text (the keys work; 2026-11-06); 12 px (10) `@ox_muted`, right-aligned, at least 12 px after the label in the other menus that list one | 12 px `@ox_muted`, at least 24 px after the label | Caption style, margin 24 (MF#L392); TextFillColorSecondary (MF#L197); Windows 11's classic menu (observed) | visible, P2 |
| Default command | Open, what Enter and a double-click run, in bold (weight 700), as Windows marks the default command | as before: regular | Windows' classic menu (observed) | Applied (2026-11-06) |
| Glyphs (context menu) | only on the rows Windows' classic menu draws with an icon: Open in Terminal, Open with and the applications' icons, Send to, Properties, Open as administrator; the app's own commands keep theirs; Windows' text-only commands (Open, Open in new tab and window, Pin to Quick access, Cut, Copy, Paste, Rename, Delete, Copy as path, Previous versions, Extract all, Mount, View, Sort by, Group by, New, Refresh, Undo, Redo, Open file location, Restore, Empty Recycle Bin) show none, their glyph column kept empty, as wide as an icon's, so every label starts 36 px in (2026-12-30; rows without an icon started 26 px in before); an application's icon is 16 px whatever its file's size or shape; the text moves up or down by what its font needs, so its capitals stand level with the icon as in Windows (their middle 12.5 px into the 24 px row; 10.5 of 22 in the Windows 10 look) in any font (2026-12-31; a fixed 1 px before, 2 px too low in Segoe UI); submenus keep their glyphs (Send to's destinations, New's types, the command bar's View and Sort as #200 set them) (2026-11-06), except the Compress to… submenu, whose rows (ZIP File, 7z File, TAR File, Additional options) are text alone wherever it shows (the Windows 11 style item menus, the navigation pane's, Home's and the places' menus), as Windows 11 draws them (2026-12-03, PR #486) | as before | Windows 11 classic menu (observed; Windows' exact icon set for Open with, Send to and Properties unverified, so they keep theirs) | Applied |
| Opening motion | at once; fade and slide in only with Settings › Appearance › Window and layout › Animate menus when they open (off by default and in Pure Windows mode), and never while the desktop turns animations off (M07, M08) | same | Windows 11 File Explorer's menus appear at once (PR #486) | Applied (2026-12-03) |
| Hover, keyboard highlight | `@ox_hover` | `@ox_hover` | SubtleFillColorSecondary (MF#L173) | Keep. |
| Pressed | `@ox_pressed` | `@ox_pressed` | SubtleFillColorTertiary (MF#L174) | safe |
| Disabled | `@ox_text_disabled` | `@ox_text_disabled` | TextFillColorDisabled (MF#L180) | safe |
| Separator | 1 px `@ox_border`, margin `4 5` | 1 px `@ox_border`, **full width** (margin `1 0`) | MenuFlyoutSeparatorBackground, padding `-4,1,-4,1` (MF#L171, MF#L258) | visible (subtle), P3 |
| Windows 10 look: surface | square corners; 1 px border; padding `4px 2px`; Windows' drop shadow right and below (E03); no least width; light: fill `#eeeeee`, border `#a0a0a0`; dark: fill `#2b2b2b`, border `#808080` (`ox_win10_menu*` in light.css and dark.css) | — | light fill and border measured on W10-CMN (21H2); dark fill W10-AVG and W10-ACR; dark border W10-CMN's DarkMode::Menu POPUPBORDERS (the reduced W10-AVG capture agrees: a 1 px `#808080` line over `#2b2b2b` reduced to 0.82 reads `#717171`) | Applied (2026-12-14) |
| Windows 10 look: rows | 22 px at 100 % text (`22·s`, fonts.rs); the highlight fills the row, 2 px short of the border at each side; text 12 px (Segoe UI 9 pt at 96 dpi, L-FONTS), its capitals 6 px below the row's top; Open in bold; icon 11 px and text 36 px in from the menu's edge on every row, text-only rows included | — | W10-WA at 100 % (22 px pitch, capitals 6 px down, 9 px high; text 36 px in; highlight 2 px in); W10-CMN at 125 % (28 px rows, icon 15 px and text 44 px in, which give 11–12 and 35 at 100 %; the icon position is estimated) | Applied (2026-12-14) |
| Windows 10 look: colours | under the pointer, keyboard focus and an open submenu's row: light `#ffffff`, dark `#414141`; text black or white; disabled `#6d6d6d` in both (dark estimated) | — | light: W10-CMN measured (`#ffffff` hot row on `#eeeeee`, disabled `#6d6d6d`) and its source (the 1903 change to white); dark: W10-ACR (`#414141`) and W10-AVG, whose reduced capture shows `#414141` and a disabled grey near `#666666` | Applied (2026-12-14) |
| Windows 10 look: separator | 1 px, light `#919191`, dark `#808080`; in a 7 px band, 3 px below a row and 3 px above the next; from 10 px in at the left to 6 px in at the right | — | W10-CMN measured (`#919191`, 13 px and 8 px in at 125 %) and its source (dark `128,128,128`); band and line from W10-WA at 100 % | Applied (2026-12-14) |
| Windows 10 look: shortcut text and arrow | Undo and Redo show "Ctrl+Z" and "Ctrl+Y" in the text's colour and size, ending about 19 px before the menu's edge; no other row shows shortcut text; a submenu's chevron in the text's colour (Fluent's 16 px chevron, smaller than Windows 10's 7 × 12 px glyph) | — | W10-AVG ("Undo Move    Ctrl+Z", Paste without a key, 1809); Redo's "Ctrl+Y" by the same rule (unverified); chevron W10-WA (7 × 12 px ink) and W10-CMN | Applied (2026-12-14) |
| Windows 10 look: order and labels | as the classic menu, but a file's Share sits just above Open with, in the group of the commands that open it, not below it beside Restore previous versions; labels unchanged, since the app's labels already are Windows 10's where it has the command (Open, Open in new window, Pin to Quick access, Open with, Restore previous versions, Send to, Cut, Copy, Create shortcut, Delete, Rename, Properties, Undo …, View, Sort by, Group by, Refresh, New). Kept, though Windows 10 shows them otherwise or not at all: Copy as path (Windows 10 lists it only on Shift+right-click; rule 2), Open in new tab (Windows 10 has no tabs), Open in Terminal (Windows 10 has it only with Windows Terminal installed, as "Open in Windows Terminal") and the app's own commands under "Show OpenXplorer's own commands in menus" | — | W10-ACR (`win10.png`), W10-WA, W10-CMN, W10-AVG | Applied (2026-12-14) |
| Heading | 12 px (10) `@ox_muted`, padding `7 12 5` | same | L-TYPE minimum | visible, P2 |
| Check and radio | a mark column of 16 before the glyph in every row of a menu with a choice or toggle: a check mark for a toggle that is on, a dot (`circle_small_20_filled`) for the chosen choice and the open Details or Preview pane; the glyph stays beside it (2026-11-03; it replaced the glyph before) | same | File Explorer View menu, Windows 11 (the user's screenshots, 2026-11-03) | Applied. |
| Submenu arrow | chevron 12 `@ox_muted`, right end | same | chevron margin 24 (MF#L257) | Keep. |
| Submenu | a flyout beside its row, opening after the pointer rests on the row for 400 ms (Windows' MenuShowDelay) or at once on a click, Right or Enter; the keyboard moving to another row before then keeps it closed, and closes one open beside the row it left; its first item level with the row, overlapping the menu by its border and padding; flipped left near the screen's edge; the row stays highlighted while it is open; the menu's radius and shadow; it appears at once, or with Animate menus when they open on slides in sideways out of its row (M07). In the Windows 11 style a submenu has no least width: it is as wide as its rows, as Windows 11's submenus are (2026-12-03). It is a popup of the menu's surface without a grab of its own | same | Windows 11 cascades a flyout (SPI_GETMENUSHOWDELAY 400 ms) | Keep: only the first menu holds a Wayland popup grab |
| Quick-action strip (Windows 11 style only) | — | up to six buttons of equal width (Cut, Copy, Paste on one folder while there is something to paste, Rename, Share for files, Delete), each 50 high (44 plus 3 px padding above and below) with its icon and its label under it at 0.85 em, thin `@ox_border` lines between them, 2 px gap and padding; above the list, or below it when the menu opens above the pointer (Settings › Menus & shortcuts › Right-click menu › Buttons in the right-click menu can keep it at the top or the bottom) (2026-11-07, PR #287) | Windows 11 24H2 and later label the strip's icons (introduced in Insider build 26058, kept for the 24H2 flights when Beta build 22635.5170 dropped it from 23H2); the strip nearest the pointer: Windows 11 (observed) | Applied |
| Send to (classic item menu only) | a submenu row between dividers above Cut, as in Windows Explorer's classic menu; its rows in Windows' order: Bluetooth device, Compressed (zipped) folder, Desktop (create shortcut), Documents, Mail recipient, then, while the app's own commands are shown, each phone paired with KDE Connect or GSConnect and connected, under its name with the phone glyph, then the removable drives and saved network locations under their This PC names; rows the computer lacks are left out, rows that cannot run are disabled, with the reason in their accessible description and no tooltip, as Windows' menu rows show none; Documents and Mail recipient show Fluent's colour art, as Windows shows colour glyphs, the others their Fluent glyphs, as Fluent has no colour art for them (CMD-038) | — (Windows 11's compact menu has no Send to) | Windows Explorer classic menu, Send To folder | Keep. |
| Right-drag menu (DND-027) | opens at the drop point when a right-button drag is released: Copy here, Move here, Create shortcuts here, a separator, Cancel; only the entries the items allow; what a left drop would do is **bold** (the Item label at weight 700); **text only**: no glyph, the empty glyph column keeps the label where other menus put it; no tooltip of the window shows while it is open; the first item takes the keyboard, Up/Down/Enter choose, Escape closes it doing nothing; no third-party entries | same | Windows 11 right-drag menu (observed) | Keep. |
| The app's own commands (CMD-041) | Settings > Menus & shortcuts > Right-click menu > "Show OpenXplorer's own commands in menus", on by default, lists the app's commands beside Windows' (Duplicate, New folder with selection, Extract here, Compare files, Show target, the classic menus' tools, cache item, Sign out, Open in Disks, Safely remove, Open as administrator…, Configure service actions…, the folder menu's applications and tools, a pin's Open folder with… and Edit…, Send to's and Share with's phones paired with KDE Connect or GSConnect, and "…" > Select items matching…). Off, as Pure Windows mode sets it, every right-click menu and "…" lists only Windows 11's commands; Eject, Format…, Disconnect, Extract all…, Open file location (also for a link) and Open in Terminal stay, and the keys keep working | same | Windows 11 File Explorer's menus (build 26200) | Applied (2026-12-01) |
| Open of a place | Open of a folder, a drive, a share and a Quick access tile shows the app's own colored folder, its launcher icon, 16 px (2026-12-30; a gray outline before), also with a folder of Windows icon files chosen (LOOK-034), whose `windows.openfolder` outline Windows does not draw there; the classic menu's Open is text alone | same | Windows 11 build 26200.9974, side by side (2026-12-28) | Applied (2026-12-30) |
| Navigation pane's drive rows | a drive's and a network drive's row starts with Expand or Collapse, not Open, and a line. Classic, a local drive: Expand (bold) \| Pin to Quick access \| Open in new tab, Open in new window, Restore previous versions, Format… and Eject where the drive allows them \| Open in Terminal \| the app's own commands \| Copy, Paste \| Rename \| New \| Properties; a network drive: the same, with Pin to Quick access and Restore previous versions before Open in new tab, and Disconnect after the Open commands | strip Copy, Paste, Rename; Expand \| Open in new tab, Open in new window, Format… and Eject or Disconnect, Pin to Quick access, New, Properties. Left out: Turn on BitLocker, Scan with Microsoft Defender, Give access to and Pin to Start, which the app has no counterpart of; Paste while there is nothing to paste; Copy and Rename of a share, and New on Local Disk, which could not run | Windows 11 build 26200.9974, side by side (2026-12-31) | Applied (2026-12-31) |
| Right-click timing | the secondary-button press selects the item; the menu opens on release, so the press can start a right-button drag | same | Windows Explorer (observed) | Keep. |

### 4.10 Tooltips

Background `@ox_tooltip`; text `@ox_text` at 12 px; `border: 1px solid @ox_flyout_stroke`;
radius 4; padding `6px 9px 8px 9px`; maximum width 320 (wrap with
`max-width-chars: 48` in code); shadow E04. Sources: ToolTip font size 12,
border 1, padding `9,6,9,8`, max width 320, ControlCornerRadius (TT#L29–33,
TT#L52, TT#L76–77). Tag: safe.

The balloon under a name being renamed in place, when a character Windows
forbids is typed or pasted (OPS-010), has the tooltip's look with a tail
pointing up at the field (`popover.name-balloon`, `skin/folder-views.css`):
Windows' "A file name can't contain any of the following characters:" and,
indented 16 px on the next line, `\ / : * ? " < > |`. It never takes the
keyboard from the field and hides at the next key or after 5 s. Tag: visible.

### 4.11 Dialogs

| Element | Target | Windows reference | Tag |
|---|---|---|---|
| Scrim | `@ox_smoke` over the window (tab-scoped dialogs cover only the tab's content, as now) | SmokeFillColorDefault (CT#L263) | safe |
| Surface | width 510 (settings 790, archive 720, auth 535; Properties is a window of its own, 400 wide, see `resources/skin/properties.css`) within `calc(100vw − 30px)`; radius **8** (9); 1 px `@ox_dialog_stroke`; shadow E02 | ContentDialog width 320–548, height 184–756, border 1, SurfaceStrokeColorDefault (CD#L43–49) | safe |
| Layout | content padding **24** (28); title 20 / 600 (T10), 12 px below; body 12 px `@ox_muted`, line height 1.75 | ContentDialogPadding 24, title margin 12 (CD#L51–52); title 20 SemiBold (CD#L238) | padding visible (P3) |
| Footer (P3) | the auth dialog's footer applied to every dialog: 1 px top border `@ox_border`, background `@ox_chrome` (`#f3f3f3` / `#202020` if WinUI-exact), padding `18 24`, buttons right-aligned | ContentDialog command space: Background = SolidBackgroundFillColorBase under a LayerFillColorAlt content area with a 1 px separator (CD#L40–45, CD#L233, CD#L248) | visible, P3 |
| Buttons | 32 high (33), min width 92, padding `5 17`, 8 apart (9), E06 border, background `@ox_control_fill`; hover `@ox_control_fill_hover`; pressed `@ox_control_fill_pressed` with `@ox_muted` text | ButtonPadding `11,5,11,6`; button fills (BT#L30–31, BT#L152); spacing 8 (CD#L50) | safe |
| Primary | background `@ox_accent`, text `@ox_on_accent`, E07 border (transparent while pressed); hover `@ox_accent_hover`; pressed `@ox_accent_pressed` with text `alpha(@ox_on_accent, .7)` in light and `alpha(@ox_on_accent, .5)` in dark | AccentButton (BT#L5–16); TextOnAccentFillColorSecondary `#B3FFFFFF` / `#80000000` (CT#L217 / CT#L13); pressed border ControlFillColorTransparent (BT#L15) | safe |
| Danger | background `@ox_critical_fill`, white text | SystemFillColorCritical (CT#L282) | safe |
| Text input | 35 high (keep), radius 4, background `@ox_chrome`, `border: 1px solid @ox_border; border-bottom-color: @ox_input_bottom`; focus: bottom 2 px `@ox_accent` | TextBox (§4.2) | safe |
| Checkbox | 16 × 16, accent fill when checked | — | Keep. |
| Auth caption bar | 43 high; close button 44 × 42 with a `@ox_critical_fill` hover ✓; its text is the dialog's title ("Enter network credentials", or "Network connection" for a server's question), not a product name: Windows' caption says "Windows Security", which OpenXplorer does not borrow (2026-11-06) | Windows 11 credential dialog (CredUI) | visible |
| Enter network credentials (NET-007) | Windows' words: heading "Enter network credentials", then "Enter your credentials to connect to: <server>"; "User name" (placeholder "User name") and "Password"; "Remember my credentials"; OK (primary) and Cancel. A first sign-in has no further description, as in Windows; a retry says "The previous sign-in was not accepted. Check your username and password." in the highlight. The server badge, the eye, the keyring note and Connect as guest stay (2026-11-06) | Windows 11 "Enter network credentials" | visible |
| Map network drive (NET-001) | Windows 11's dialog under the heading "Map network drive": "What network folder would you like to map?" and "Specify the drive letter for the connection and the folder that you want to connect to:"; "Drive:" (the letters no other share is mapped to, Z: down to A:, no C:, the highest free one chosen, as Windows lists them), "Folder:" with `Example: \\server\share` under it; check boxes "Save in the sidebar · reconnect when opened" (checked; saves the share under Network locations; where Windows has "Reconnect at sign-in", which OpenXplorer cannot do since it mounts nothing until a share is opened; unchecked, the share is listed with its letter until the app quits) and "Connect using different credentials" (shows Enter network credentials even for a known account; a share that is already connected is refused with Windows' "Multiple connections to a server or shared resource by the same user, using more than one user name, are not allowed. …"); the link "Connect to a Web site that you can use to store your documents and pictures." (`button.link-button`), which closes it and opens Add a network location, where SFTP, FTP, WebDAV and NFS folders and a display name of one's own are given (their addresses typed in Folder work too); Finish (primary) and Cancel. The letter ends the share's label, `Projects (Z:)`, which This PC shows as `Projects (\\nas) (Z:)`; on Linux it is no system-wide drive letter. Windows' Browse… and the Folder list's history are not built (2026-11-06) | Windows 11 Map Network Drive | visible |
| First start (SET-023, once, over the first browsing window of a profile without a settings file) | The app's dialog, 600 wide, under the heading "How should OpenXplorer look and work?". Two choices side by side, 12 px apart and equally wide, each a button (radius 6, 1 px `@ox_control_stroke`, fill `@ox_control_fill`, hover and pressed as a bordered button, padding 14 × 16) with its name in 600 weight over its description in `@ox_muted`: "Windows with extras" and "Pure Windows". Neither is the accent button; the first has the keyboard. In the footer, in `@ox_muted`: "You can change this at any time in Settings → General → Pure Windows mode." Over a browsing window narrower than 560 px the choices are one above the other. Keys: the arrow keys and Tab move between the choices, Enter and Space take the focused one, Escape is "Windows with extras". An alert for screen readers; each choice is read with its name and its description. With higher contrast the choices are outlined in `@ox_text_tertiary` and the descriptions are in `@ox_text`. No animation of its own. | — (the app's own; rule 2 of §1.2 says why it is no setting) | Keep. |
| Folder Options (VIEW-021, "…" > Options) | Windows 11's three tabs, General, View and Search, in Windows' words, each with Restore Defaults at its bottom right; OK, Cancel and Apply (greyed until something changes). General: Open OpenXplorer to (Windows' Open File Explorer to, named for the app: Home, This PC, the Settings folder); Browse folders and Click items as follows as group boxes of choices, Click items as follows with Single-click, its two underline choices indented under it (grayed out while Double-click is chosen, as in Windows) and Double-click (SEL-018: with Single-click a plain click opens an item, pointing at it for 400 ms selects it, the pointer is a hand over items and their names are underlined always or when pointed at); Privacy with Show recently used files and Show frequently used folders, then "Clear OpenXplorer history" (Windows' Clear File Explorer history) with a Clear push button at the right; no More settings… (Settings has the gear and Ctrl+,). View: the Folder views group box, then "Advanced settings:" over a sunken list taking the rest of the tab (`.advanced-settings`, scrolling) holding "Files and Folders" and its options indented 16 px, a choice of two under its own heading indented again. Search: the "When searching non-indexed locations" group box and its one check box. Laid out as Windows 11 draws it at 100 %: a window of its own, modal to its Explorer window, about 380 by 483 px, built on the Properties window (classic tabs, Windows push buttons); group boxes with their title on the top line and a 32 px picture at the left; option rows 16 px apart (`.option-row`), sub-choices indented 16 px; 11 px text, so every row fits on one line where the app's font is wider than Segoe UI. Only options the app honours are listed; Windows' others are left out (Display file icon on thumbnails, Display file size information in folder tips, Hide empty drives, Hide folder merge conflicts, Hide protected operating system files, Launch folder windows in a separate process, Show drive letters, Show encrypted or compressed NTFS files in color, Show sync provider notifications, Use Sharing Wizard, the Navigation pane options, Show files from Office.com, Don't use the index…, Include system directories, Include compressed files) | Windows 11 Folder Options (24H2) | safe |
| Open with (OPEN-011, OPEN-012, OPEN-014) | heading "Select an app to open this .txt file" (20 / 600; "… this file" without an extension, "… this folder" for a folder); a "Find an application" field (not in Windows, kept so filtering is not lost); in one framed 280 px list, "Current default", "Suggested apps" and the "More apps" expander (closed for files, open for folders) as 600 `@ox_muted` headings over 24 px app icons and names; the links "Choose an app on your PC", "Find an app in Software" (while GNOME Software is installed, where Windows links to the Microsoft Store) and "Use a custom command…" in `@ox_accent` under the list; footer **Just once** (primary), **Always** (hidden for folders and for a file without an extension, whose heading is "Select an app to open 'README'") and Cancel, both off until an app is picked (only the current default is preselected); a double-click or Enter on an app is Just once. From Properties' Change…: heading "Select a default app for .txt files", sections "Default app" and "More options", footer **Set default** (primary) and Cancel, no custom command | Windows 11 "Open with > Choose another app" | visible |
| Properties: text and group boxes | every Properties window (a file, a shortcut, several items, a folder, a drive) and its dialogs (Change Icon, Security's Edit and Advanced, Advanced Sharing) draw their text at **12 px** (13 before; scaled with the text size), under `window.ox.ox-properties:not(.ox-folder-options)` in `theme/fonts.rs`, which outranks `window.ox`'s 13 px; Folder Options keeps its own size. A group box (`.properties-group`: Sharing, Customize, Advanced Sharing) draws its title on its top line, lifted by half its line (0.75 em, with 0.34 em of room above the box) with the page colour behind it, as Windows draws a group box; the frame does not clip it. Previous Versions' list is at least 216 high (230 before) and grows to fill the tab, so every tab fits the window as it opens (380 × 520 with its title bar since 2026-11-15; 402 wide and 556 under the title bar in PR #271) under two rows of tabs at 100 %. An item's Properties window can be made larger from its edges and corners, never smaller than that (less only on a screen too short for it), and the list grows with it (owner request, 2026-11-22) | Windows' dialog and property sheet text is Segoe UI 9 pt, 12 px at 96 dpi (Microsoft, Windows UX guidelines, Fonts: https://learn.microsoft.com/en-us/windows/win32/uxguide/vis-fonts); Windows 11 Properties' group boxes | Applied (2026-11-07, #280; text size by addition-official). |
| Properties: Details tab (files only, between Security and Previous Versions) | a sunken list (`.properties-list-frame`, 320 px high, scrolling) under a Property / Value header split by a 1 px `@ox_border` rule; headings `@ox_accent` text followed by a 1 px `alpha(@ox_accent, .35)` rule to the right edge; a 128 px name column and the value; Rating as five 14 px Fluent stars (`star_20_filled` / `star_20_regular`) in `@ox_muted`; the cursor's row `@ox_selected`; no animation; values selectable after Enter, F2 or a click, Ctrl+C copies the cursor's value; rows without a Linux source are left out; no "Remove Properties and Personal Information" link (PROP-035) | Windows 11 Properties > Details | safe |
| Properties: a drive's General tab (a folder the kernel mounts a file system at: Local Disk, a USB stick, a disc, a system-mounted share) | the drive glyph (`hard_drive`) at 32 px beside the volume label in a read-only `.properties-name` field (empty without a label); Type (Local Disk, Removable Disk, Network Drive, CD Drive) and File system (NTFS, FAT32, FAT, exFAT, CDFS, UDF, else Linux's name, such as ext4); Used space and Free space, each after a 12 px swatch (`@ox_accent`, `alpha(@ox_text, .14)`, 1 px `alpha(@ox_text, .2)` inset), then `123,456,789,012 bytes` and `114 GB` in right-aligned columns; Capacity likewise after a divider (these rows and the ring are left out, never shown as zero, when the file system reports no space); a 96 px ring (`spacering`, 22 % of its width thick, used in `@ox_accent` from the top clockwise, free in `alpha(@ox_text, .14)`, drawn as pixels at the device scale like the speed graph) with the drive's name centred under it and Details at its right only where a disk usage analyser is installed (it opens that analyser on the drive, as Windows' Details opens Storage settings). Nothing on the drive is counted. Windows' Compress and indexing boxes and Disk Cleanup are left out: Linux has no per-drive equivalent. Mounted on and Mounted from are on a Hardware tab after General, Windows' place for a disk's own facts; no Tools or Quota tab. Only the root and the drives This PC lists open as a drive; any other mount point (a tmpfs at `/tmp`) is a Mounted Volume, as Windows shows a drive mounted in a folder: the folder's General tab with Type "Mounted Volume", and Target (the volume's label, else its type) with a Properties push button in place of Size, Size on disk and Contains; Properties opens the drive's window, titled with that name, beside the folder's (PROP-004) | Windows 11 Properties of a drive, and of a folder a drive is mounted in | safe |
| Properties: several items (PROP-002) | titled with the first two names, `a.txt, b.txt Properties`, and `a.txt, b.txt, ... Properties` for three or more; Type `All of type <Type>` or `Multiple Types`; after the sizes a divider and Attributes: Read-only and Hidden side by side (one above the other when a folder makes Read-only `Read-only (Only applies to files in folder)`), ticked when every item has it, clear when none has, half ticked (GTK's inconsistent check box) when they differ or a folder is among them; a half-ticked box cycles ticked, clear, unchanged; greyed until the items are read and where any item cannot be changed. No Advanced... (as for one item: nothing on Linux backs Windows' Advanced Attributes) | Windows 11 Properties of a multiple selection | safe |
| Properties: Customize and Change Icon (PROP-016) | the Folder icons group as before (Change Icon..., Restore Default, the 32 px preview); no "What kind of folder do you want?" or "Folder pictures" group (no folder templates, no content pictures in folder icons). Change Icon... opens a 400 wide modal Properties-style dialog titled `Change Icon for <folder> Folder`: `Select an icon from the list below:` (mnemonic S), a `.properties-list-frame` holding a 4-row scrolling grid of 32 px icons (6 px padding, `@ox_hover` under the pointer, `@ox_selected` when selected), the icon theme's `folder` and `folder-*` icons that are files, never `-symbolic`, each with its name as tooltip and accessible name; under it Browse... (a picture joins the grid first, selected), then OK and Cancel only. Double click or Enter on an icon presses OK | Windows 11 Change Icon for a folder | safe |

### 4.12 Scrollbars

| Mode | Target | Windows reference |
|---|---|---|
| Overlay (GNOME `overlay-scrolling` true, GTK's default) | slider 3 px thick when idle, **8** px under the pointer or while dragging (6 now); 2 px from the edge; radius 3; `@ox_scrollbar_thumb`; minimum length 30; transitions per M05; trough transparent when idle, `alpha(@ox_flyout, .85)` while `.hovering` | panning indicator 2 px (SB#L714); thumb min width 8, min length 30 (SB#L181–182); offset 2 (SB#L177); radius 3 (SB#L190); expanded track fill AcrylicInAppFillColorDefault (SB#L143) |
| Always visible (`overlay-scrolling` false) | trough 12 px, slider 8 px centred, radius 3, `@ox_scrollbar_thumb`, no arrow buttons | ScrollBarSize 12 (SB#L180) |
| Web app (legacy) | 9 px bar, thumb `#aaa8` with a 2 px transparent border ✓ | — |
| Mouse wheel over a list (VIEW-077) | one notch moves whole rows, at once, and a row then starts at the visible edge, right under the column titles in Details, with nothing left of the row before (the first notch from the very top so goes on over the list's padding too, 4 px, 12 in List): 3 rows in Details, Large, Medium and Small icons, Tiles, Content and the landing pages, 2 in Extra large icons, 1 column sideways in List; a group heading counts as a row; never more rows than the view shows whole. Touchpads and wheels that report parts of a notch scroll smoothly | Windows 11 26200.9974, measured 2026-12-28: 84 px in Details (3 × 28), 351 Large (3 × 117), 554 Extra large (2 × 277), 252 Medium (3 × 84), 93 Small (3 × 31), 168 Tiles (3 × 56), 144 Content (3 × 48), 133 sideways in List (1 column), not animated (12 of 12 filmed notches). Its shorter first notch from the very top (73, 296 and 192 px in Details, Large and Medium) is not copied |
| Scrolled edges | nothing: no band, glow or line where a list is scrolled past its end or more content hides. GTK's theme draws a dark band with a soft glow there (`scrolledwindow > overshoot`) and a line on some lists (`undershoot`); the skin clears both in every theme (#573) | File Explorer draws no edge effect (observed) |

Tag: safe.

### 4.13 Focus visuals

A focus ring shows for keyboard focus only (`:focus-visible`), never after a
pointer click. That already holds in both apps. The file list's focused row
or tile is the exception: as in Windows 11 File Explorer, it draws a 1 px
outline whenever the list has the keyboard, after a click too (below).

| Element | Target | Windows reference | Tag |
|---|---|---|---|
| Free-standing buttons (navigation, command bar, dialog, details "Open"), cards | `outline: 2px solid @ox_focus_outer; outline-offset: 1px; box-shadow: 0 0 0 1px @ox_focus_inner;` (inner 1 px ring against the edge, then a 2 px ring). Current: `outline: 2px solid accent; outline-offset: -2px`. | A 2 px primary border outside a 1 px secondary border (L-FOCUS). L-FOCUS gives the default margin as 1 px, but Button and GridViewItem set FocusVisualMargin −3 (BT#L167, GV#L149), which puts the secondary ring flush against the edge, as here. Colours CT#L258–259 / CT#L54–55. | visible, P2 |
| Rows, tiles, sidebar entries, menu items, and tabs, crumbs and caption buttons (these sit edge to edge, inside a ScrolledWindow's viewport or at the window edge, and those parents clip with `overflow: hidden`, so an outside ring would be cut off, §6.2) | `box-shadow: inset 0 0 0 2px @ox_focus_outer, inset 0 0 0 3px @ox_focus_inner;`. File list rows and tiles, navigation pane rows and the folder tree draw it now as `outline: 2px solid @ox_item_focus_outer; outline-offset: -2px; box-shadow: inset 0 0 0 3px @ox_item_focus_inner` (GTK 4 paints a later inset shadow over an earlier one, so two stacked inset shadows would put the light ring over the dark one) (black and white in light, white and black in dark; the selected fill shows inside). While the list has the keyboard without keyboard navigation (after a click or Ctrl+click), the focused file list row or tile draws `outline: 1px solid @ox_item_focus_outer; outline-offset: -1px`, selected or not, hovered or not, except as a drop target, which keeps the drop outline; the selected fill alone has no edge while the list does not have the keyboard, and an item under the pointer alone has none; menu items, tabs and caption buttons keep a 1 or 2 px accent ring; crumbs draw the buttons' `outline: 2px solid @ox_focus_outer; outline-offset: -2px` (2026-11-07; their 1 px edge was hard to see) | ListViewItemFocusBorderBrush = FocusStrokeColorOuter (LV#L183); File Explorer draws a 2 px dark ring outside a 1 px light one on the focused item (observed, unverified); in Details, with the list focused, a 1 px outline around the focused item, dark in light and near-white in dark, over the selection's fill or alone after Ctrl+click, and none for hover alone (observed on Windows 11, 2026-11-06; the dark outline came with KB5040442, July 2024, which Microsoft called "a small change to help make the selection easier to see") | Applied to items (2026-11-06); visible, P2 for the rest |
| Fields | none; the 2 px accent bottom edge is the focus indicator ✓ | TB#L164–171 | Keep. |
| Scrolled window with keyboard focus itself | GTK focuses a scrolled window so the keys scroll it when nothing inside it can take the keyboard (the Details pane with no file selected); it draws the buttons' `outline: 2px solid @ox_focus_outer; outline-offset: -2px` (`.keyboard-on-itself`, ACC-016) | — | Applied (2026-11-07). |
| Empty list with keyboard focus | The list has no item to ring and draws no ring around itself, so "This folder is empty." takes the item ring, for the keyboard only (`.folder-pane-overlay.keyboard-on-empty-list`, ACC-016) | — | Applied (2026-11-07). |
| High contrast (GNOME `high-contrast`) | `outline-width: 2px` everywhere; sidebar current row `outline: 1px solid @ox_accent`; pin drop block 2 px border (the current `prefers-contrast: more` rules); the item ring opaque, `outline: 2px solid @ox_text` over `inset 0 0 0 3px @ox_bg`, and the file list's focus outline `2px solid @ox_text`; menu rows 2 px `@ox_focus_outer` | — | Keep (rule 1). |

Tab and Shift+Tab follow Windows Explorer's order, not GTK's widget tree
(ACC-016, `window/tab_order.rs`): the address bar (chevron or «, each
crumb, history chevron), the search box, the command bar, the navigation
pane as one stop, the folder tree, the sidebar's resizer (it lights the
pane handle), Network's info bar and the search strip where they show,
the file list as one stop on its current item, scrolled into view, else
the selected or the first item shown (each pane of a split tab), the
Details pane (its scrolled window, ringed, when it has no control to
focus), the toast and the update notice where they show, the status bar's
buttons, the Open or Save bar, the tab in front and its Close button, New
tab, then Back, Forward, Up and Refresh, wrapping round. The caption
buttons are no stops; a control in no stop keeps GTK's order. Every stop
draws its focus. Esc in the address entry returns to the crumbs with the
keyboard on an item of the file list, ringed, in every view; while
"Working on it..." hides the rows, the note takes the ring.

### 4.14 States summary

| Surface | Rest | Hover | Pressed | Selected | Disabled |
|---|---|---|---|---|---|
| Subtle button (bars, rows, sidebar, menus) | transparent | `@ox_hover` | `@ox_pressed` + `@ox_muted` text | `@ox_selected` | `@ox_text_disabled` |
| Title-strip button (+, caption; inactive tabs per §4.1) | transparent | `@ox_title_hover` | `alpha(black, .02)` / `alpha(white, .04)` (SubtleFillColorTertiary, TV#L23 / TV#L101) | active tab `@ox_chrome` | `@ox_text_disabled` |
| Bordered button | `@ox_control_fill` + E06 | `@ox_control_fill_hover` | `@ox_control_fill_pressed` + `@ox_muted` text, border `@ox_control_stroke` only | — | fill ControlFillColorDisabled (`@ox_control_fill_pressed` in light, `alpha(white, .04)` in dark), border `@ox_control_stroke`, text `@ox_text_disabled`, no opacity (BT#L131, BT#L135, BT#L139; CT#L223 / CT#L19) |
| Accent button | `@ox_accent` | `@ox_accent_hover` | `@ox_accent_pressed` | — | `alpha(black, .22)` / `alpha(white, .16)` fill (AccentFillColorDisabled, CT#L242 / CT#L38) |
| Row or tile, navigation pane row | transparent | `@ox_item_hover` | `@ox_item_selected` | `@ox_item_selected`, no edge; hover `@ox_item_selected_hover` | — |

All transitions follow M01.

### 4.15 Empty, loading and error states

| State | Target | Tag |
|---|---|---|
| Empty folder | The list stays, with its column titles in Details; "This folder is empty." in `@ox_muted`, centred just under the titles (near the top in the icon views), wrapping in a narrow pane, as in Windows Explorer. An empty Recycle Bin looks the same, as in Windows 11 (no "Recycle Bin is empty" page). | safe |
| No results, unavailable location | Centred block starting 30 % down the pane, 20 px from each side, gap 12: glyph 44 at `opacity: .6` in `@ox_muted`; title 16 / **600** in `@ox_text`; message 12 px `@ox_muted`, max width 460, wrapping; optional action as a bordered button, padding `8 20`. | visible (subtle), P3 (weight, T13) |
| Error (unreachable share, denied) | The same block with the error text and a Retry button. A folder on this computer that may not be read, opened in the tab in front, shows the dialog "Location is not available" instead ("<path> is not accessible." and "Access is denied.", the system's error under a Details expander), and the tab stays where it was, as in Windows 11. | Keep; the dialog: Windows 11. |
| Opening a location | As in Windows Explorer, from the first moment: a `@ox_selected` fill crawls along behind the address (`.address.loading`, quickly at first, then ever slower, still at a third of the field when animations are off, M08), the address bar is busy for screen readers, and Refresh is Stop. After 300 ms (M06), "Working on it..." in `@ox_muted` where "This folder is empty." goes, in place of the previous folder's rows (VIEW-068). | safe |
| Search in progress or cached | Search-info bar under the header area: min height 40, padding `7 14`, `@ox_chrome`, 1 px bottom border, **12** px text (11), accent glyph; cache freshness on the right in `@ox_muted`. | text visible, P2 |
| Folder-size scan | Bottom bar: min height 44, padding `8 18`, `@ox_chrome`, 1 px top border, **12** px text (11), "Cancel scan" as a secondary button 27 high. | text visible, P2 (T04) |
| Transfer | The progress window of §4.17, not a panel over the folder pane. | visible |
| Toast | 78 px above the bottom, centred, background `@ox_text`, text `@ox_bg`, radius 8, padding `12 20`, 12 px, shadow E08, max width 650. | safe |

### 4.16 Landing pages (Home, This PC, Network, Settings)

Owner decision 2026-11-06: This PC follows Windows 11 (grouped drive tiles, no heading or Quick access cards). The app's own Home page is unchanged.

- This PC is an item view, laid out as Windows 11 lays it out: no heading, no subtitle and no Quick access cards (Quick access is in the navigation pane). Page padding `4 12 8 8`, the icon view's.
- Group headers, in Windows' order: "Devices and drives (N)", then "Network locations (N)". Each is a 16 px chevron (`chevron_down_16`, `chevron_right_16` while collapsed) in `@ox_muted`, the title and count 12 px / 600, and a 1 px `@ox_border` line to the right edge, as the details view heads its groups (VIEW-022); padding `10 8 4 8`, radius 4, hover `@ox_item_hover`. A click collapses or expands the group. With the keyboard, Up from a group's first row reaches its header, Left collapses it, Right expands it and Down returns to its tiles. An expanded group's header is no Tab stop, as in Explorer; a collapsed group's header is one, so the keyboard can always come back. A group with nothing in it is left out.
- Tiles are the Tiles view's (VIEW-071): `tiles_cell` wide and high, padding 8, margin `1 2`, radius 4, a 48 px icon 10 px from its lines, the rows' hover, selection and focus ring. Lines: the name in `@ox_text`; for a drive, once GIO has measured it, a 6 px capacity bar with a 1 px `@ox_border` trough on `@ox_hover`, its fill `@ox_accent`, `@ox_critical_fill` from 90% used (C47), then "N free of M" 12 px `@ox_muted`; for a volume to mount, "Click to connect".
- A saved share is named as Windows names a mapped drive, label, server and letter (`Backup (\\fileserver) (S:)`), with its sidebar row's art, its address as the tooltip, and its capacity while it is mounted (measuring never mounts), else "Connect on open" (2026-11-03, the user's screenshot).
- Views, sort and grouping (2026-11-24, as Windows 11's This PC; `window/this_pc_views.rs`): View offers every layout, Tiles the default; This PC keeps its own style under `ox:pc`, as Network does, whether or not each folder keeps one, and a folder never takes it. Extra large, Large and Medium icons put the icon above the name and a bar as wide as the icon ("N free of M" as its tooltip); Small icons and List a 16 px icon left of a one-line name; Content a row with a 32 px icon, the name, the bar and "N free of M"; Details a row of Name, Type, Total Size and Free Space (256, 144, 112, 112 px at 100 %) under clickable titles, 21 px apart in Compact view. Type is Properties' word for the drive (Local Disk, Removable Disk, Network Drive, CD Drive), "Portable Device" for a phone or camera and "Network Drive" for a saved share. Sort offers Name, Type and Total Size, then More ▸ Free Space, File System, Percent Full and Network Location (Windows' More also has Comments, which the app has no data for), Ascending or Descending, and Group by ▸ Name, Type, Total Size, Free Space, File System, Percent Full and (None), as Windows 11's This PC (VM, 2026-11-24); it starts sorted and grouped by Type, drives before network locations. Name keeps This PC's own order (Local Disk, then the drives as listed), as Windows sorts drives by letter; Type puts e.g. CD Drive before Local Disk. Grouped by Name, the folders' letter ranges; by Total Size, Windows' System.Capacity bands ("0 GB - 16 GB", "16 GB - 80 GB", "80 GB - 250 GB", "250 GB - 500 GB", "500 GB - 1 TB", ">1 TB": Microsoft's limits; only "16 GB - 80 GB" seen in the Windows 11 VM, the other titles written alike); by Free Space, tenths of room left ("0% - 9% free" up to "90% - 100% free", as the VM shows "60% - 69% free"); by Percent Full, tenths written alike ("70% - 79% full", unverified); by File System, its name; a drive without the value (not yet measured, a share not connected, an empty drive) under "Unspecified", as Windows, until GIO measures it, when it moves to its group. (None) shows every tile in one run without headers. The right-click menu's Sort by and Group by offer the same.
- A click or an arrow selects one tile, in one group at a time; Select all (Ctrl+A), Select none (Escape) and Invert selection act on the tiles of both groups, collapsed ones included, as Windows 11's This PC does. A right-click on a tile that is not selected selects only it. Double-click or Enter opens a tile. A right-click (which selects it), the Menu key or Shift+F10 opens the drive's menu. Alt+Enter opens the drive's Properties. Drawing the page again, as a drive coming or going does, keeps the selected tile, the keyboard's place and collapsed groups.
- A drive is copied as Windows Explorer copies it and never cut (2026-11-07, CMD-038): Ctrl+C, the drive menu's Copy and the command bar's Copy with drive tiles selected put the drives on the clipboard, in the app's own format and as text only, so no other file manager pastes a drive's contents. Paste into a folder makes a shortcut to each drive, named as This PC names it (`Local Disk - Shortcut`, then `(2)`), and selects it; the other pasted items are copied as usual. A drive tile or drive row drags as a link ("Create link in Documents"); a right-drag's drop menu offers only Create shortcuts here. A drive dropped on the Recycle Bin is refused. A phone's or camera's Copy is greyed out: its root has no path a shortcut could point to.
- Network is no landing page: it is listed like a folder, as in Windows 11 (2026-11-06), its discovered computers as items of the type "Computer" with the server on the network bar, in the folder's view. Where the network browser cannot be read, Windows' info bar shows above the items, across the folder panes: "Network discovery is turned off. Network computers and devices are not visible. Click to learn more..." (Windows says "Click to change...": OpenXplorer cannot turn discovery on, so the bar opens Help at Network locations), padding `7 14`, the caution tokens of C35 (`ox_caution_bg`, `ox_caution_text`, a 1 px `ox_caution_border` below), GIO's reason as its tooltip.
- Recent table: 12 px rows with 10 px padding and 1 px `@ox_border` dividers.
- Settings: left navigation 244 wide on `@ox_sidebar`; sections max 1000 wide, radius **7** (9) (R09), padding 24.

### 4.17 Progress window

Every running write of the application (copy, move, Recycle Bin, delete,
extraction, compression, restored copy, Undo) is an action of one small
window of its own, as in Windows Explorer (B8-COPY: "a single dialog" for
all copy jobs). Templates: `resources/ui/progress-window.ui` and
`resources/ui/transfer-panel.ui`; skin: `dialogs.css`.

| Part | Target | Source |
|---|---|---|
| Window | Content 460 wide; not resizable, as the Windows window is not: it takes its natural height each time More details opens or closes and each time an action comes or goes, up to 560 for the list, which then scrolls. No parent, no position, not modal: the desktop places it (Wayland). Background `@ox_bg`. | Width: measured from screenshots, not a source. Fixed size: Windows. No placement: Wayland. |
| Title | One action: its percentage, "44% complete". Several: "2 Running Actions". | UX-PROG ("66% Complete" for a modeless progress window); the plural form from Windows screenshots. |
| When it shows | After an action has run for 1 s, without taking the focus; never for an operation that ends sooner. An action that already waited before it started (a slow New ▸ Text Document or another file from New) shows at once. No widget has focus and no focus ring shows when it opens; Tab reaches the folder links, whose ring the keyboard shows. | UX-PROG ("two seconds or longer" need feedback; "Don't steal input focus"). The 1 s value is not from a source. |
| When it closes | When its last action ends. Closing it cancels every action; finished items stay. | Observed Windows behaviour, not a source. |
| Action | Padding `14 20`; actions divided by 1 px `@ox_border`. Line 1, 12 px: "Copying 1,718 items from Downloads to Backup", each folder a link in `@ox_accent`, underlined only on hover, that opens it in a new window. Line 2: "44% complete", 18 px, with Pause (Play while paused) and Cancel as 28 × 28 flat icon buttons (Fluent `pause_16`, `play_16`, `dismiss_16`), named "Pause", "Resume" and "Cancel". Bar: 14 px trough `@ox_chrome` with a 1 px `@ox_border` edge, fill `@ox_accent`. | Verbs: SH-ACT (Copying, Moving, Recycling, Deleting); Extracting and Compressing are not Shell actions. Links and per-job pause/stop: B8-COPY. Sizes: not a source. |
| Copy checks and speed limit | Only with Settings > Files & folders > Copying, moving and deleting > "Verify copied files" or "Copy speed limit" on (both off by default and in Pure Windows mode): a 12 px `@ox_muted` line under the percentage says "Verifying…" while a copy is read back to check it, and "Limited to 10 MB/s" while copies keep to the limit, joined by " · " when both apply. Hidden while the action asks. A copy that fails its check is not published; the action asks about it as about any failed item. | Not in Windows, which has neither setting; the owner's request. |
| Paused | Bar fill, the graph's area, part done and speed line `@ox_caution`, all on the next frame, with details open or closed, and back on Resume; no fade. Pause becomes Resume. | UX-PROG ("Turn the progress bar yellow … If the user has paused, change the Pause button label to Resume"). |
| More details | A flat toggle at the bottom with a chevron, "More details" / "Fewer details", for every action; remembered across sessions (`progressDetails`), saved without telling the browsing windows that their settings changed, so they do not redraw. While the window's one action asks Replace or Skip Files, the toggle is insensitive (greyed, out of Tab's reach) but keeps its wording, and that action's details stay hidden; they come back once it is answered. | B8-COPY ("'More details' is sticky … across sessions"). Greyed while asking: Windows 10/11 screenshots of Replace or Skip Files show a greyed "Fewer details" with no details under the question. |
| Details | Speed graph 72 high in the bar's place, 1 px `@ox_border` edge on `@ox_bg`: faint gridlines (10 columns, 4 rows, `alpha(@ox_text, .07)`), the part done shaded `alpha(@ox_accent, .12)`, the speed as a filled area `alpha(@ox_accent, .6)` up to the current percentage, its top edge running straight from one report's speed to the next and anti-aliased, the highest speed at 1/1.3 of the height, and a 1 px `@ox_text` line across at the current speed with "Speed: 32.8 MB/s" (11 px) above its right end. Then "Name: <item>", "Time remaining: About 25 seconds" ("Calculating…" at first), "Items remaining: 1,030 (313 MB)". No bar of the file being copied, as in Windows. | B8-COPY ("a real-time throughput graph … the speed of data transfer, the transfer rate trend, and how much data is left"); wording from Windows screenshots; time formats per UX-PROG. Sizes and colours: not a source. |
| Motion | None: the bar and graph change only on reports, and the paused colour applies at once, with or without animations (ACC-010). | — |
| Replace or Skip Files | When a copy or move meets taken names, the items without a conflict go first, then the action asks in place of its bar and details, and the window shows at once, in front, titled "Replace or Skip Files" while it has that one action. The action keeps line 1, its folder links in `@ox_accent`, underlined only on hover; the 18 px line becomes 16 px and says what it found, wrapping. Alone in the window the action shows no Cancel, as in Windows: the window's close button cancels it; beside other actions its Cancel stays: one conflict, 'The destination already has a file named "report.png"' (a folder: 'a folder named'); several, "The destination has 3 files with the same names". Under it three command rows, flat buttons at least 32 high with padding `3 8 3 16`, radius 4, a 20 px glyph 8 from 15 px text: Fluent `checkmark_20` in `@ox_success` with "Replace the file in the destination" / "Replace the files in the destination", `arrow_undo_20` in `@ox_accent` with "Skip this file" / "Skip these files", `document_copy_20` in `@ox_accent` with "Compare info for both files" / "Let me decide for each file". Nothing is focused and no focus ring shows when it asks; Tab reaches the rows. A folder meeting a folder of its name merges without asking; only the files inside with taken names count. | Wording, rows and glyph colours: Windows 11 screenshots (private, not in the repository). Conflicts at the end of the job and the three choices: B8-COPY (the Windows team's replies: "conflicts are all queued to the end of the copy job"; "replace, skip or choose"). Silent merge: Folder Options' "Hide folder merge conflicts", on by default. Sizes: not a source. |
| Not enough space | When the destination's drive is full, before the copy (the free-space check) or during it, the action asks in place of its bar and details, as Windows does, and the window shows at once, titled "1 Interrupted Action" while it has that one action: line 2 says "There is not enough space on USB Drive." (the drive's mount name, "Local Disk" for the system's own), then "4.4 GB is needed to copy this item. Delete or move files so you have enough space.", the drive's "Space free" and "Total size" in `@ox_muted`, and Try Again (accent) and Cancel, right-aligned, 26 high. No Skip, as in Windows. | Wording: Windows 11 screenshots (private, not in the repository). Sizes: not a source. |

#### Failed-item questions

When an item fails for a reason other than a name conflict (OPS-047), a
dialog over the browsing window asks in Windows 11's words. Source:
`src/window/file_ops/failure_dialog.rs`.

| Cause | Caption | Text | Buttons |
|---|---|---|---|
| Permission | File Access Denied (Folder Access Denied) | You need permission to perform this action | Try Again, Skip, Cancel |
| Destination folder not writable | Destination Folder Access Denied | You'll need to provide administrator permission to copy to this folder ("move to") | Try Again, Skip, Cancel (Windows' Continue needs an administrator path a running copy does not have) |
| Busy (EBUSY, ETXTBSY) | File In Use (Folder In Use) | The action can't be completed because the file is open in another program; Close the file and try again. | Try Again, Skip, Cancel |
| Gone | Item Not Found | Could not find this item; This is no longer located in <folder>. Verify the item's location and try again. | Try Again, Skip, Cancel |
| A folder pasted into a folder inside it | Interrupted Action | The destination folder is a subfolder of the source folder. (copy and move alike) | Skip, Cancel |
| Another error of the system | Interrupted Action | An unexpected error is keeping you from copying the file. …; the system's error with its code | Try Again, Skip, Cancel |
| A failure the app itself explains, which has no code | Interrupted Action | The file could not be copied.; what happened | Try Again, Skip, Cancel |

The caption is the dialog's heading (the app's dialogs draw no title bar),
and the text under it starts with Windows' main instruction. Under the
text, the item: its 48 px icon, its name, then "Type:", "Size:"
and "Date modified:" for a file or "Date created:" for a folder (the
destination folder for Destination Folder Access Denied). "Do this for all
current items" shows while other items remain; with it, Skip skips every
later failure. Try Again is the accent button and has the focus; Escape
and closing are Cancel. Nothing is reported afterwards about the failures
answered here.

The graph's pixels are computed in Rust (`render` in
`speed_graph.rs`) at the device's scale and shown as a texture in a
`gtk::Picture`, drawn again only when the action reports, its size or
scale changes or the theme changes its colours, which it reads from hidden
swatches styled in `dialogs.css`. It uses no GTK or Cairo drawing call,
which `native/tools/check.py` forbids for icons. The item count first counts the selected items, then every file
once the free-space check has counted them; Windows counts every file from
the start.

#### File Conflict window

"Compare info for both files" or "Let me decide for each file" opens it.
Source: `src/window/conflict_window.rs`; skin: `dialogs.css`.

| Part | Target | Source |
|---|---|---|
| Window | Title "1 File Conflict" / "3 File Conflicts". Default 560 × 520, resizable. Transient for the progress window and modal within a window group of the two alone: it blocks only the progress window; the browsing windows and other actions stay usable. No position: the desktop places it (Wayland). Background `@ox_bg`. | Windows 11 screenshots; the group is how GTK limits a modal window. |
| Top | Padding `12 16 8`. "Which files do you want to keep?" 16 px `@ox_accent`, a heading for assistive technologies; under it "If you select both versions, the copied file will have a number added to its name." | Windows 11 screenshots; the hint also in B8-COPY's replies. |
| Sides | Two equal columns, padding `0 16 10`, 1 px `@ox_border` under: a check box with "Files from Downloads" and one with "Files already in Desktop", each folder a link in `@ox_accent`, underlined only on hover, that opens it in a new window. Each takes its side for every file not skipped; it shows mixed when only some files have it. | Windows 11 screenshots. |
| Rows | One per file, padding `8 16 10`, 1 px `@ox_border` under: the name (12 px `@ox_muted`, ellipsized in the middle), then for each side a check box, a 64 px thumbnail from the shared cache (the type's colour icon until one loads or when there is none, the folder icon for a folder) and the date modified ("10/31/2026 16:13", the Date modified column's format) over the size, all aligned at the top; clicking the thumbnail or the text toggles the box. Each check box is named "report.png from Downloads, <date>, <size>" or "… already in Desktop, …". Of more than 100 files, a row shows its contents once it comes within a page of the part on screen or the keyboard reaches it; until then it is empty, as high as it will be, and named after its file. | Windows 11 screenshots; thumbnails: B8-COPY ("hover over the thumbnail image"). |
| Footer | Padding `10 12`, 1 px `@ox_border` above: "Skip 1 file with the same date and size" when there are such files (it skips them and greys their check boxes), then Continue (default, enabled once every file has a side) and Cancel, bordered buttons at least 88 × 26, 8 apart. Nothing is focused and no focus ring shows when the window opens; Tab moves in, Enter presses Continue, Escape cancels. | Windows 11 screenshots. |
| Answers | Only the incoming side: Replace. Only the existing side: Skip. Both: Keep both, the copy numbered "report (2).png", then "(3)". Cancel or Escape stops the whole action; what was copied before the question stays. | Windows 11 screenshots and Windows' behaviour. |
| Replace | The replaced file goes to the Recycle Bin first where the Trash works, so Undo brings it back; elsewhere the file is overwritten, as in Windows. Settings > Files & folders > Copying, moving and deleting > "When replacing a file, move the old one to the Recycle Bin" (on by default) turned off overwrites it everywhere, as Windows 11 does (checked in build 26200: nothing new appears in the Recycle Bin), through private staging, so a cancelled or failed Replace keeps the old file; Undo then says it can't bring the old file back. A folder in the way of a restore still goes to the Recycle Bin. | Not Windows by default: Windows overwrites, and the switch turned off does the same (Microsoft Q&A answers; Microsoft documents no Recycle Bin step for Replace). |
| Motion | None. | — |

---

## 5. Deviations

Priorities: P0 breaks the identity or is a bug; P1 is a visible gap in parity;
P2 moves the look to the Windows spec and needs sign-off if tagged *visible*;
P3 is polish.

### 5.1 Current app (`v2.0.0:desktop/ui/style.css`)

The native app is the product going forward. Fix these in the web app only
where marked, so both apps stay comparable during parity testing.

| ID | P | Tag | Deviation | Exact fix |
|---|---|---|---|---|
| D-A01 | P0 | safe | The address and search bottom edges are `#c9c9c9` in dark as well, drawing a bright line under both fields (visible at y = 89 in `explorer-dark.png`). | Add `--field-bottom:#c9c9c9` to `:root` and `--field-bottom:#5a5a5a` to `:root[data-theme="dark"]`, then use `border-bottom-color:var(--field-bottom)` in `.address` and `.search-wrap`. |
| D-A02 | P0 | safe | `--selected-border` is used by `.app-choice.chosen` but never defined, so the border computes to `currentcolor`: a text-coloured frame around the chosen app in "Open with". | Define `--selected-border:#80b4e060` in both themes. |
| D-A03 | P1 | safe | Caption, new-tab and windows-button hover is `#f0f0f0` on `#eff1f4`, so it is nearly invisible in light. | `.titlebar button:not(.close-window):hover{background:#0000000a}` and `.dark .titlebar button:not(.close-window):hover{background:#ffffff0f}`. The `:not()` is required: `.dark .titlebar button:hover` (specificity 0,3,1) would beat `.window-buttons .close-window:hover` (0,3,0) and remove the red close hover in dark mode, which would be a rule 1 loss. |
| D-A04 | P2 | visible | Text is below the 12 px Regular minimum (L-TYPE): status bar 11, menu shortcuts and headings 10, sidebar and quick-access headings 10, details properties and notes 11, search-info bar 11, cache and version metadata 9–10. | Change each `calc(10px …)` and `calc(11px …)` to `calc(12px * var(--text-scale,1))` (T04, T05). |
| D-A05 | P2 | visible | The focus ring is a 2 px accent ring drawn inside the control; Windows uses a black-and-white two-ring visual. | §4.13. |
| D-A06 | P2 | safe | Pressed state darkens (`filter: brightness(.96)`); Windows lightens and dims the text. | `button:not(.primary):not(.danger):not(.close-window):active{filter:none;background:#f3f3f3;color:var(--muted)}`, and `#303030` in dark. |
| D-A07 | P2 | safe | Radii do not match the ramp: fields 5, modal 9, Windows 11 menu 10, overlays (transfer panel, toast) 7, settings section 9, tiles 6. | §3.4, rows R02, R04, R07–R10. In-page panels stay 7 (R09). |
| D-A08 | P2 | safe | The sidebar pill is 3 × 15 with radius 4. | `.side-entry.selected:before{height:16px;top:50%;transform:translateY(-50%);border-radius:2px}`, which stays centred at every text size. |
| D-A09 | P2 | safe | Modal scrims are `#0004` and `#0006`. | `#0000004d` for both (C36). |
| D-A10 | P2 | safe | Weight 500 is not on the ramp, and headings use negative tracking. | T10–T13. |
| D-A11 | P3 | visible | Inactive tabs use primary text; tab hover lightens instead of darkening; there are no tab separators, strip line or bottom flares. | C03, C37–C39, R06. Fixed (2026-11-06) but for the strip line (C39). |
| D-A12 | P3 | visible | The dark accent `#74beff` is not the Windows default (`#4CC2FF`), and text on accent is `#142535` rather than black. | C14, C16. |
| D-A13 | P3 | safe | Dark menus sit on the same `#262626` as the chrome and do not lift off the content. | C07. |

### 5.2 Native capture (`native-browsing-*.png`, 1310 × 800)

**Capture caveats.** The captures were taken under Xvfb without a compositor,
so GTK used its `.solid-csd` frame, which is the 4 px grey border on every
side. Some 1 px lines are split across two half-strength pixels (the header
border at y = 203/204, the status border at y = 765/766) while others are
crisp. That suggests the image was resampled. Re-capture at the exact window
size before judging hairlines.

| ID | P | Tag | Deviation, as measured | Exact fix |
|---|---|---|---|---|
| D-N01 | P0 | visible | The title bar is 45 px (spec 42), and a 2 px grey line (`#d8d6d4`/`#dcdad6`; dark `#141414`/`#181818`) runs under the whole strip, **including under the active tab**, so the tab floats instead of joining the navigation row. GTK gives the `WindowHandle` passed to `set_titlebar()` the class `.titlebar`, and the built-in theme styles `.titlebar:not(headerbar)` as a header bar: `min-height: 46px`, a 1 px bottom border and a gradient `background` (GTK-SRC `_common.scss`). `window.csd > .titlebar` resets the border and background but not the height. The capture window was not composited, so it had `.solid-csd` instead of `.csd` (GTK-SRC `gtkwindow.c`, `gtk_window_enable_csd`), and nothing was reset. Measured in the headless session: the handle is 46 px even under `.csd`, and 42 px with the fix. | `window.ox > .titlebar { min-height: 42px; padding: 0; border: none; box-shadow: none; background: @ox_title; }` (the `background` shorthand also clears the theme's gradient image) and `.ox-titlebar { min-height: 42px; padding-left: 9px; }`. Put the 9 px padding only on the inner box; putting it on both nodes insets the tabs by 18 px. |
| D-N02 | P0 | visible | The caption buttons come from `gtk::WindowControls`, so they use the **desktop icon theme** (bold minimize, a four-arrow maximize, a heavy ×) without the 46 px full-bleed backplates or the red close hover. CSS cannot override a `GtkImage` icon name, and an app icon path loses to the desktop theme. | Replace `WindowControls` with three `gtk::Button`s (class `caption` plus `minimize`, `maximize` or `close`) holding `icons::glyph("minus" / "maximize" or "restore" / "close", 10)` and the built-in actions `window.minimize`, `window.toggle-maximized` and `window.close`. Take their order and presence from `GtkSettings:gtk-decoration-layout`, and re-read it on `notify`. Buttons named after `:` go at the end of the title bar. Buttons named before `:` go at its start, before the tabs. Ignore `menu` and `icon`. If only the part after `:` were read, a left-hand layout such as `close,minimize,maximize:` would show no caption buttons at all. Style per §4.1. |
| D-N03 | P0 | visible | The + button sits at the far right beside the caption buttons, because the tab `ScrolledWindow` is `hexpand(true)`. | `tab_scroll.set_hexpand(false); tab_scroll.set_propagate_natural_width(true);` and change its `hscrollbar_policy` from `Never` to `External`. With `Never`, the content sets the size, so the tab strip's minimum width would grow with every tab. Append `new_tab`, then a `gtk::Box` drag spacer with `hexpand(true)` and `set_size_request(48, -1)`, then the windows button and the caption buttons. |
| D-N04 | P0 | visible | The tab icon is the line glyph `folderline`; the current app uses the colour folder art. | Use `icons::art_image(&ArtKind::Folder …, 16, …)` (the drive, network or device art for those locations). |
| D-N05 | P0 | visible | **Two sort arrows** (Name ▲ and Date modified ▲). Only the primary sort column may show one. GTK 4.14.5 gives every non-primary title's indicator the class `.unsorted` (GTK-SRC `gtkcolumnviewtitle.c`, `gtk_column_view_title_update_sort`), and the built-in theme draws an arrow only for `.ascending` and `.descending`. So the second arrow comes from a stale class or another stylesheet (cause unverified). | Inspect the Date title's `sort-indicator` classes with `GTK_DEBUG=interactive` inside `/tmp/ox-headless/run.sh`, and check that `ColumnViewSorter::primary_sort_column()` is the only sorted column after `sort_by`. As a guard: `columnview.files > header > button sort-indicator:not(.ascending):not(.descending) { -gtk-icon-source: none; min-width: 0; margin: 0; }` Add a test that reads the header widgets' CSS classes. |
| D-N06 | P1 | visible | Row backplates run edge to edge across the pane (x = 226–1066) instead of inset 12 px, and the Name column starts at x = 252 (current: 242). | §6.4 recipe: `columnview.files { margin: 0 12px; }`; drop the header's own bottom border and draw the full-width header line on the parent `scrolledwindow.files-scroll` as a background gradient generated by `fonts.rs` at the header height; first cell `padding-left: 14px` (28). |
| D-N07 | P1 | visible | The Size header is left-aligned; the current app right-aligns it. | GTK 4.14 has no API for header alignment (§6.2). After the view is realized, find the last `header > button > box` and call `set_halign(gtk::Align::End)`, behind a small helper documented as depending on GTK 4.14's title layout and covered by a test. Otherwise accept left alignment, which is closer to Explorer (observed, unverified). |
| D-N08 | P1 | visible | The address and search fields are **40** px high (y = 61–100; spec 34), because GtkBox stretches its children to the row's 40 px content height. | `address_box.set_valign(gtk::Align::Center); search.set_valign(gtk::Align::Center);` Set `.navrow { min-height: 39px; padding: 11px 16px 11px 13px; }` (was 40). 11 + 39 + 11 + 1 px border = 62, as in the current app, whose content box is also 39. |
| D-N09 | P1 | visible | The search glyph is at the left and the placeholder reads "Filter this folder"; the current app reads "Search *folder*" with the glyph on the right. | Use `gtk::Entry` with `set_secondary_icon_paintable(glyph("search", 15))` and set the placeholder to `format!("Search {}", folder_name)`, following the wording rule in `native/README.md`. |
| D-N10 | P1 | visible | Command bar content differs: "New tab / Open / Sort / View … Details / Appearance ▾" against "New ▾ │ Cut Copy Paste Rename Share Delete │ Sort ▾ View ▾ ··· ⟶ Light, Settings, Details". The Details button is not highlighted while the pane is open. | Build the current command set (rule 1). Make Details a `gtk::ToggleButton`, styled `:checked` as `@ox_selected`. Appearance is a button showing the current appearance label, like `#theme-toggle`. |
| D-N11 | P1 | visible | The sidebar has no pin glyphs, no expandable "This PC" (drives) and "Network" (shares) groups, and no "Map network location" footer; the order differs (Home, This PC and Network come first). | §4.4 layout and the Python sidebar model (`v2.0.0:desktop/ui/app.js` sidebar rendering). |
| D-N12 | P1 | visible | The details pane is **238** wide (spec 262), has no Open or Pin button, no "Properties" heading or key/value grid, and shows a raw path. | §4.8. |
| D-N13 | P1 | visible | The status bar joins its parts with " · "; the view toggles are not highlighted; there is no status mode or update button. | §4.7; add class `active` to the current view's toggle. |
| D-N14 | P1 | visible | No responsive behaviour: at 990 px the capture still shows a 238 px details pane and a 218 px sidebar. The current app shows 235 / 185 there and hides the pane at ≤ 960. | Follow `.workspace` width with a `notify::width` handler (or `GtkConstraintLayout`) that applies the §4 breakpoints: 1190, 960 and 680. |
| D-N15 | P1 | visible | The open-windows button was missing. | Since 2026-11-06 the title bar has none on purpose, as Windows 11's (§4.1). |
| D-N16 | P2 | safe | The sidebar default width is 220 (`window.rs`); the current app uses 210 plus a 6 px resizer. | `unwrap_or(210)`; draw the resizer per §4.4. |
| D-N17 | P2 | safe | The Size column is 90 wide (spec 78). | `SortColumn::Size => Some(78)` in `folder_view/details.rs`. |
| D-N18 | P2 | safe | `ox_pressed` is darker than hover (`#e9e9e9` / `#3a3a3a`). | C18. |
| D-N19 | P2 | safe | Menus have min width 215 (current 264 classic / 276 Windows 11), only one style, and a 25 px accelerator gap. | §4.9: add the `classic` class from `preferences.contextMenu`. |
| D-N20 | P2 | visible | Drive capacity bars are 6 px `#26a0da` with `#da2626` when full; drive cards have min height 67 (current 103). | C47; §4.16. |
| D-N21 | P2 | safe | `window.ox.solid-csd` keeps GTK's thick frame. | E01. |
| D-N22 | P3 | — | Date format "09/26/2026" against "31/08/2026". Both follow the locale, and the capture ran under a US locale. | Confirm the native code formats with the user's `LC_TIME` (GLib `%x`), as `toLocaleDateString` does. Not a style change. |
| D-N23 | P3 | safe | The tooltip, menu and details preview use `@ox_chrome`, radius 7 and min heights 146 and 30 instead of the §4 values. | §4.8–4.10. |

---

## 6. GTK 4.14 CSS notes

### 6.1 Selectors (GTK 4.14 CSS nodes)

| Widget | Selector | Notes |
|---|---|---|
| Window | `window.ox`, `.csd`, `.solid-csd`, `.maximized`, `.fullscreen`, `.tiled`, `.tiled-top`/`-left`/`-right`/`-bottom`, `:backdrop` | `:backdrop` = inactive window |
| Title bar | `window.ox > .titlebar` (the `WindowHandle`), `.ox-titlebar` (its box) | GTK adds `.titlebar` to the widget given to `set_titlebar()` |
| Custom tabs | `.ox-titlebar .tabs > .tab`, `.tab.active`, `.tab:hover`, `.tab:focus-visible`, `.tab > button.tab-close`, `.tabs:drop(active)` | A `gtk::Box` gets `:hover` without extra code. Set `gtk::StateFlags::ACTIVE` on press to get `:active`. |
| Caption buttons | `.ox-titlebar button.caption.minimize`, `.maximize`, `.close` | our own buttons (D-N02) |
| ColumnView | `columnview.files`, `> header`, `> header > button` (column title), `> header > button sort-indicator.ascending`/`.descending`, `> listview`, `> listview > row`, `row:hover`, `row:selected`, `row:focus-visible`, `row > cell`, `rubberband` | `sort-indicator` is a built-in icon, so `-gtk-icon-source` and `-gtk-icon-size` apply |
| GridView | `gridview.files`, `> child`, `child:selected`, `rubberband` | tile size via generated `min-width`/`min-height` (`fonts.rs`) |
| Sidebar (ListBox) | `.sidebar list > row`, `row:selected`, `.current`, `.pill` | the pill is a real child widget (no `::before` in GTK) |
| Tree expander | `expander` (built-in icon) inside `treeexpander` | set the chevron with `-gtk-icon-source: -gtk-recolor(url("resource:///…/chevron-symbolic.svg"))` |
| PopoverMenu | `popover.menu.ox-menu > contents`, `modelbutton`, `modelbutton:hover`, `modelbutton:selected`, `modelbutton > check`/`radio`, `modelbutton > accelerator`, `modelbutton > arrow`, `popover.menu separator`, `popover > arrow` | set `has-arrow = false` in code |
| Entry | `entry`, `entry > text`, `entry > text > placeholder`, `entry > text > selection`, `entry > image.left`/`.right`, `entry:focus-within` | `SearchEntry` is `entry.search` |
| Scrollbar | `scrollbar.vertical`/`.horizontal`, `.overlay-indicator`, `.hovering`, `.dragging`, `> range > trough > slider` | |
| Tooltip | `tooltip.background` | |
| Paned | `paned.workspace > separator` | |
| Progress | `progressbar > trough > progress` | capacity bar |

### 6.2 What GTK 4.14 cannot do, and the workaround

| Limitation (source) | Workaround |
|---|---|
| No custom properties (`--x`, `var()`); they arrive in 4.15.1 (stable 4.16) (GTK-CSS; GTK-NEWS) | `@define-color` in per-theme providers (already done); size-dependent rules generated in Rust (`theme/fonts.rs`). |
| No `color-mix()`, relative colours or `color()`; these arrive in 4.15.2 (GTK-NEWS) | Use `alpha()`, `mix()` and `shade()`. They are only deprecated from 4.16 on. |
| No media queries: `prefers-color-scheme` and `prefers-contrast` arrive in 4.19.3 (stable 4.20), reduced motion in 4.21.1 (GTK-NEWS) | Swap palette providers from `theme::system` (already done); add a `.high-contrast` window class from `org.gnome.desktop.a11y.interface high-contrast`; rely on `gtk-enable-animations` for motion. |
| No `text-align`, `width`, `height`, `max-width`, `margin: auto`, `display`, `position` or `cursor` (GTK-CSS property list) | Label `xalign`, `set_size_request`, `max-width-chars` and `set_cursor` in code; `border-spacing` for Box gaps. |
| No `backdrop-filter`, so no Mica or Acrylic (it arrives in 4.21.2, GTK-NEWS) | Static tints: `@ox_title` stands in for Mica Alt and `@ox_flyout` for Acrylic, using the documented fallbacks where they fit (C01, C07). |
| No concave (outward) corners for the tab flare, and a widget paints only inside itself | The skin draws the flares as radial gradients (the corner outside a quarter circle) and the separator as a 1 × 19 box on three small widgets of the tab strip, which shows them over its tabs where they belong (`tab_strip/edges.rs`). It uses no GTK or Cairo drawing call, as the icon guard requires. |
| No `::before` or `::after` | Real child widgets (sidebar pill, drop insertion line). |
| No `:has()` | Toggle state classes in code (`.active`, `.current`, `.classic`, `.editing`). |
| Negative margins are allowed: they parse, and GTK's own theme uses them (for example `margin-top: -1px` on `.solid-csd` header bars, GTK-SRC `_common.scss`). But they push a widget outside its allocation, and `overflow: hidden` parents clip it. | Restructure instead where clipping matters (§6.4). |
| Parents with `overflow: hidden` clip anything drawn outside a child. GtkWindow, GtkViewport, GtkListBase and GtkColumnView all set it (GTK-SRC `gtkwindow.c`, `gtkviewport.c`, `gtklistbase.c`, `gtkcolumnview.c`). A ScrolledWindow wraps non-scrollable children, such as the tab and crumb boxes, in a GtkViewport. | Use the inset focus ring (§4.13) for widgets that touch such a parent's edge: tabs, crumbs, caption buttons, rows. |
| A user's `~/.config/gtk-4.0/gtk.css` loads at `USER` priority (800), above the skin's `APPLICATION` providers (§2) | Leave it winning. It is the user's own GNOME customisation (rule 2). Verification captures use a throwaway HOME (§9). |
| No custom widget for column titles; alignment is fixed | D-N07 helper, or accept left alignment. |
| No shrink-to-fit tab widths (no `flex`) | A small `gtk::LayoutManager` for `.tabs` that gives each tab `clamp(avail / n, 100, 215)`. |
| `WindowControls` icons cannot be restyled | Own caption buttons (D-N02). |
| Popovers cannot animate open or closed | Accept instant (M07). |
| Shadows widen popup surfaces and are not drawn without a compositor | Keep E03 and E04 moderate. `.solid-csd` and non-composited sessions draw no shadow; the 1 px stroke still separates. |
| One `outline` per widget | Two-ring focus = `outline` (outer) + `box-shadow` spread (inner), §4.13. |
| Pango 1.52 cannot register an app font file (`pango_font_map_add_font_file` needs 1.56), and fontconfig registration needs FFI (`unsafe`, which the README forbids) | Do not bundle fonts at runtime. If Selawik is adopted after sign-off (T01), depend on the distribution package (§7.1). |

Supported and worth using: `line-height` and `text-transform` (since 4.6),
`letter-spacing`, `font-feature-settings`, `font-variation-settings`,
`filter`, multiple `box-shadow`s including inset, `outline-offset`, per-corner
`border-radius`, `transition-*`, `animation-*`, `-gtk-icon-size`,
`-gtk-recolor()`, `:drop(active)` (GTK-CSS).

### 6.3 Snippets

```css
/* 4.1 Title bar. The handle needs the `background` shorthand to clear the
   built-in theme's gradient image; the 9 px inset goes on the inner box only. */
window.ox > .titlebar {
  min-height: 42px; padding: 0;
  border: none; box-shadow: none; background: @ox_title;
}
.ox-titlebar { min-height: 42px; padding-left: 9px; background-color: @ox_title; }
window.ox:backdrop .ox-titlebar { background-color: @ox_title_backdrop; }
.ox-titlebar .tabs { margin-top: 7px; border-spacing: 2px; }
.ox-titlebar .tab {
  min-height: 35px; padding: 0 10px 0 13px; border-radius: 8px 8px 0 0;
  color: @ox_muted;
  transition: background-color 83ms linear, color 83ms linear;
}
.ox-titlebar .tab:not(.active):hover { background-color: @ox_tab_hover; }
.ox-titlebar .tab.active { background-color: @ox_chrome; color: @ox_text; }
window.ox:backdrop .ox-titlebar .tab:not(.active),
window.ox:backdrop .ox-titlebar button.caption { color: @ox_text_tertiary; }
.ox-titlebar button.caption { min-width: 46px; min-height: 42px; border-radius: 0; }
.ox-titlebar button.caption:hover,
.ox-titlebar button.newtab:hover { background-color: @ox_title_hover; }
.ox-titlebar button.caption.close:hover { background-color: @ox_critical_fill; color: white; }
.ox-titlebar button.caption.close:active { background-color: alpha(@ox_critical_fill, .9); color: alpha(white, .7); }

/* 4.2 Fields: 32 + 2 px border = 34; valign centre in code */
.address, entry.search {
  min-height: 32px; border-radius: 4px;
  border: 1px solid @ox_border; border-bottom-color: @ox_field_bottom;
  background-color: @ox_field_bg;
}
.address.editing, entry.search:focus-within {
  border-bottom-color: @ox_accent; box-shadow: inset 0 -1px @ox_accent;
}
entry > text > selection { background-color: @ox_text_selection_bg; color: @ox_text_selection_fg; }

/* 4.3 Buttons */
window.ox button {
  transition: background-color 83ms linear, color 83ms linear, box-shadow 83ms linear;
}
window.ox button:hover { background-color: @ox_hover; }
window.ox button:active { background-color: @ox_pressed; color: @ox_muted; }
window.ox button:disabled { color: @ox_text_disabled; }
window.ox button:focus-visible {
  outline: 2px solid @ox_focus_outer; outline-offset: 1px;
  box-shadow: 0 0 0 1px @ox_focus_inner;
}
/* Clipped by a viewport or the window edge: draw the ring inside (§4.13). */
.ox-titlebar .tab:focus-visible, .ox-titlebar button.caption:focus-visible,
.address button.crumb:focus-visible {
  outline: none;
  box-shadow: inset 0 0 0 2px @ox_focus_outer, inset 0 0 0 3px @ox_focus_inner;
}

/* 4.5 Rows */
columnview.files > listview > row {
  margin: 1px 0; border-radius: 4px; transition: background-color 83ms linear;
}
columnview.files > listview > row:hover { background-color: @ox_item_hover; }
columnview.files > listview > row:active,
columnview.files > listview > row:selected { background-color: @ox_item_selected; }
columnview.files > listview > row:selected:hover { background-color: @ox_item_selected_hover; }
columnview.files > listview > row:focus-visible {
  outline: 2px solid @ox_item_focus_outer; outline-offset: -2px;
  box-shadow: inset 0 0 0 3px @ox_item_focus_inner;
}
columnview.files > header > button sort-indicator:not(.ascending):not(.descending) {
  -gtk-icon-source: none; min-width: 0; margin: 0;
}
columnview.files > listview > row > cell { font-feature-settings: "tnum" 1; }

/* 4.9 Menus (Windows 11 style; add .classic overrides) */
popover.menu.ox-menu > contents {
  background-color: @ox_flyout; color: @ox_text;
  border: 1px solid @ox_flyout_stroke; border-radius: 8px; padding: 2px 0;
  box-shadow: 0 0 8px @ox_shadow_ambient, 0 14px 28px @ox_shadow_key;
}
popover.menu.ox-menu modelbutton { min-height: 29px; margin: 2px 4px; padding: 0 11px; border-radius: 4px; }
popover.menu.ox-menu modelbutton accelerator { color: @ox_muted; margin-left: 24px; }
popover.menu.ox-menu separator { margin: 1px 0; min-height: 1px; background-color: @ox_border; }
popover.menu.ox-menu.classic > contents {
  border-radius: 2px; padding: 3px; box-shadow: 0 5px 16px alpha(black, .2);
}
popover.menu.ox-menu.classic modelbutton { margin: 0; padding: 0 9px; border-radius: 0; }

/* 4.10 Tooltip */
tooltip.background {
  background-color: @ox_tooltip; color: @ox_text;
  border: 1px solid @ox_flyout_stroke; border-radius: 4px; padding: 6px 9px 8px 9px;
  box-shadow: 0 0 2px @ox_shadow_ambient, 0 8px 16px @ox_shadow_key;
}

/* 4.12 Overlay scrollbar */
window.ox scrollbar slider {
  border-radius: 3px; margin: 2px; background-color: @ox_scrollbar_thumb;
  transition: min-width 167ms cubic-bezier(0,0,0,1), min-height 167ms cubic-bezier(0,0,0,1);
}
window.ox scrollbar.vertical slider { min-width: 3px; min-height: 30px; }
window.ox scrollbar.horizontal slider { min-height: 3px; min-width: 30px; }
window.ox scrollbar.vertical.hovering slider, window.ox scrollbar.vertical.dragging slider { min-width: 8px; }
window.ox scrollbar.horizontal.hovering slider, window.ox scrollbar.horizontal.dragging slider { min-height: 8px; }

/* E01 Window */
window.ox.csd { border-radius: 8px; }
/* GTK's shadow plus a clear ring: GTK resizes only within the shadow. */
window.ox.ox-edge-resize.csd:not(.maximized):not(.fullscreen):not(.tiled) /* … */ {
  box-shadow: 0 0 0 16px transparent, 0 3px 9px 1px @ox_window_shadow, 0 2px 6px 2px transparent,
    0 0 0 1px @ox_window_edge;
}
window.ox.maximized, window.ox.fullscreen, window.ox.tiled, window.ox.tiled-top,
window.ox.tiled-left, window.ox.tiled-right, window.ox.tiled-bottom { border-radius: 0; }
/* Keep a 5 px resize band without a compositor: border + padding (E01). */
window.ox.solid-csd {
  border-radius: 0; border: 1px solid @ox_window_stroke; padding: 4px; box-shadow: none;
}
```

### 6.4 Inset rows with a full-width header line

GTK gives the header and the rows the same column widths, so horizontal
padding inside the `listview` pushes the last column out of view, as the
comment in `style.css` notes. Instead:

1. Put the inset on the column view itself: `columnview.files { margin: 0 12px; }`.
   The ScrolledWindow still reaches the pane edges, so the scrollbar stays at
   the edge.
2. Remove `border-bottom` from `columnview.files > header`. Give
   `columnview.files`, its `header` and its `listview` `background: none`, so
   the ScrolledWindow (add the class `files-scroll` in code) paints `@ox_bg`
   and the line.
3. Have `fonts.rs` emit the header height `h` for the text size
   (`h = max(32, ceil(24·s + 8)) − 1`, set as the header button
   `min-height`) and this rule:
   `scrolledwindow.files-scroll { background-color: @ox_bg; background-image: linear-gradient(to bottom, transparent {h}px, @ox_border {h}px, @ox_border {h+1}px, transparent {h+1}px); }`
   The header stays fixed while scrolling vertically, and so does this
   background. The listview's 4 px top padding keeps rows off the line.
4. Set the first cell and the first header button to `padding-left: 14px`
   (2 row padding + 12 cell padding), so icons land 26 px from the pane edge,
   as in the current app.

---

## 7. Fonts, icons and licensing

The project is AGPL-3.0-only. Everything shipped must be compatible with it
and listed in `THIRD_PARTY_NOTICES.md`.

### 7.1 Fonts

| Font | Licence facts (source) | Decision |
|---|---|---|
| Segoe UI Variable, Segoe UI | Proprietary Windows fonts. "the redistribution of fonts supplied with Windows is generally not allowed" (L-FONTFAQ). Naming a Windows font in a font stack is allowed: "you don't even need to be a Windows licensee to include a Windows font name in a CSS font stack" (L-FONTFAQ). | Never bundle or download. Keep the names first in the stack so a legitimately installed copy is used. |
| Selawik | Microsoft, SIL OFL 1.1, **Reserved Font Name "Selawik"**; "an open source replacement for Segoe UI"; known issues: "missing kerning to match Segoe UI", "needs improved hinting" (SEL). Covers Latin only (fc-query on Zorin's copy: no Greek or Cyrillic). Zorin's copy has no kerning at all and no `tnum` (§2). Weights: Light, Semilight, Regular, Semibold, Bold. | Not in the default stack (T01). It is a sign-off candidate, **visible** on Zorin, which ships it (`fonts-selawik-zorin-os`); elsewhere text would stay Noto Sans. Judge the missing kerning at 12 px before adopting it. Do not bundle at runtime (§6.2). Packages may recommend the distribution's Selawik; a bundled copy must stay unmodified (any subset must be renamed, per the RFN), with `OFL.txt` in `licenses/` and a notice entry. Non-Latin text falls back to Noto per glyph. |
| Noto Sans | SIL OFL 1.1, a system font | Stays the face that actually renders on Zorin, which is today's look (T01). |
| Desktop font (Inter on Zorin) | system | Optional setting "Use desktop font" (gain, §8). Not the default, because it would change the identity. |

### 7.2 Icons

| Set | Licence facts (source) | Decision |
|---|---|---|
| Segoe Fluent Icons, Segoe MDL2 Assets | "You can download the font for use in design and development, but you may not ship it to another platform." (L-SFI). WinUI's symbol font is `Segoe Fluent Icons,Segoe MDL2 Assets` (GX#L20). | Never bundle or reference. Where the spec names glyph code points (E921 and so on), it names shapes to imitate, not glyphs to use. |
| Fluent System Icons | MIT (FSI). Microsoft's Fluent 2 product icons: SVGs drawn as filled shapes; sizes vary per icon (for example, Dismiss comes at 12/16/20/24/28/32/48), in regular and filled styles and a few light ones. The same visual family as Segoe Fluent Icons, but not the same glyphs. | Compatible with AGPL-3.0 (keep the MIT notice). **Not adopted wholesale.** The project's own stroke glyphs are the identity and already match the 1 epx monoline rule (L-ICON) once I10 is applied. Individual glyphs may be replaced where the own drawing is weak (settings gear, share/open-in, rename, pin): vendor only the SVGs used, as `-symbolic` resources recoloured by GTK, and add an MIT notice. visible, P3. |
| Own stroke glyphs (`paths` in `app.js`, `icons/glyphs.rs`) | project-original, AGPL | Keep as the source of truth. Apply I10 (1 px stroke). Add dedicated 10 × 10 caption glyphs (I04) and a 10 px sort caret. |
| Own colour art (`folderIcon`, `zipFolderIcon`, `fileIcon`, `networkIcon`) | project-original; the folder art comes from the upstream Winspace project (MIT, `licenses/Winspace-MIT.txt`) | Keep exactly. Explorer's artwork is proprietary and must not be copied. |
| Desktop icon theme | system | For application icons only ("Open with" lists, from `GAppInfo`), and file types the own art does not cover, as an option (§8). |

---

## 8. GNOME integration and the Dolphin bar

Rule 2 asks for GNOME's own mechanisms. These change what appears on screen:

| Mechanism | Visual effect | Status |
|---|---|---|
| `org.gnome.desktop.interface color-scheme`, or the portal's `org.freedesktop.appearance color-scheme` | Light and dark palette | done (`theme/system.rs`) |
| Portal `org.freedesktop.appearance accent-color` (GNOME 47+; absent on Zorin 18.1) | Optional "Use desktop accent": derive `ox_accent` for light (darker) and dark (lighter) from it | gain, off by default |
| `org.gnome.desktop.a11y.interface high-contrast` | `.high-contrast` window class: §4.13 rules, 2 px strokes | must keep (rule 1: the current `prefers-contrast: more` rules) |
| `gtk-enable-animations` (GNOME "Reduce animation") | M08 | must keep |
| `gtk-overlay-scrolling` | §4.12 overlay or always-visible scrollbars | automatic |
| `gtk-decoration-layout` | Which caption buttons appear, and their order (D-N02) | to do |
| `org.gnome.desktop.wm.preferences action-double-click-titlebar` | Title-bar double-click | automatic through `WindowHandle` |
| `org.gnome.desktop.interface font-name`, `text-scaling-factor` | Optional desktop font; default text size seeded from the scaling factor when the user has never set one | gain |
| Freedesktop thumbnail cache, GNOME thumbnailers | Thumbnails in tiles and the details preview (§4.6, §4.8) | gain (Dolphin parity) |
| `GAppInfo` icons | Real application icons in "Open with" | gain |
| xdg-desktop-portal `org.freedesktop.impl.portal.FileChooser` backend | Other applications' Open and Save dialogs drawn as this window in picker mode: the caller's title in place of the tabs, and a bar under the status bar on `@ox_chrome` with right-aligned labels ("File name:", and in Save "Save as type:" on a row of its own; an Open dialog's type list sits right of File name without a caption), 30 px fields, the name selected only while File name has the keyboard, and 80 px accent and bordered buttons on a row of their own at the bottom right, as Windows' common file dialog (`skin/picker.css`). It is resized from its edges and corners like any window, down to the 670 × 470 minimum, and opens at the size the last dialog was left at (980 × 640 at first), apart from the explorer windows' size | done, opt-in (INT-032) |

Dolphin features the app does not have yet must still fit the skin. When they
are built, use these rules:

| Dolphin feature | Where and how it looks |
|---|---|
| Split view | Two content panes separated by 1 px `@ox_border`. The inactive pane's header labels use `@ox_text_tertiary`; the active pane keeps them `@ox_muted`. No extra chrome. |
| Filter bar | A strip below the column header, styled as the search-info bar (§4.15), with a 34 px field. |
| Zoom | Ctrl + wheel and Ctrl + +/−, already mapped to text size (80–200 %) and icon size. There is no status-bar slider, because Explorer has none. |
| Free space | Not in the status bar, as Explorer has none there: This PC's drive cards and a drive's Properties show it. |
| Selection checkboxes | Optional 16 × 16 checkbox before the row icon, shown on hover and for selected rows (Explorer "Item check boxes", observed, unverified). |
| Hidden files | View ▾ > Show > Hidden items toggle, as Windows 11 has it (2026-11-03; it was also in See more, then named More options). Hidden entries at `opacity: .6`, like the cut style. |
| Terminal panel | Bottom pane with the status-bar treatment: 1 px `@ox_border` top, `@ox_bg`. |

---

## 9. Verification

Rule 1 needs proof that nothing is lost. Rule 3 needs proof that the look
holds.

1. **Band metrics** (automatable with the pixel-run method used here): at
   1440 × 900 and 100 % text size, the title bar is 42, the navigation row 48
   and the command bar 48; the column header is 32; the row pitch is 32
   (compact 26); the status bar is 30; the sidebar is 210 + 6; the details
   pane is 262. Fields are 34, tabs 35 × 215 at y = 7, caption buttons 46 × 42. Check
   the same at 1190, 960 and 680 against the §4 breakpoint values, and at
   150 % and 200 % text size against the formulas.
2. **Colour probes**: sample C01, C04, C05, C06, C19 and C22 at fixed points
   in light and dark. Allow ±1 per channel for the solid tokens.
3. **Side-by-side captures** of the current app and the native app, from
   the same fixture folder (fictional names, per `AGENTS.md`). Views: details,
   icons, context menu (both styles), a dialog, empty folder, loading, and an
   inactive window. Capture with `/tmp/ox-headless/run.sh`, which never uses
   the live desktop. Capture at the exact window size, with no resampling
   (§5.2 caveat).
4. **State checklist**: hover, pressed, selected, selected + hover, keyboard
   focus, disabled, cut, drag source, drop target and rubberband, for rows,
   tiles, sidebar entries, tabs, crumbs and menu items.
5. **Integration checklist**: flip `color-scheme`, `high-contrast`,
   `enable-animations`, `overlay-scrolling` and `gtk-decoration-layout` in the
   headless session's private GSettings backend (never the user's) and
   re-capture.
6. Every *visible* item in §5 ships with its before/after pair for sign-off.
