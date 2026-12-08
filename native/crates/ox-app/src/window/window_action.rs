// SPDX-License-Identifier: AGPL-3.0-only
//! The names of the window's actions (`win.*`).
//!
//! Buttons, menus, sidebar rows and keyboard shortcuts run the command
//! handlers of `v2.0.0:desktop/ui/app.js` as window actions, by name. GTK ignores
//! a name it does not know, so a misspelt name would leave a control that
//! silently does nothing. [`WindowAction`] keeps every name in one table,
//! which turns such a typo into a compile error. The templates in
//! `resources/ui/` therefore name no action: their buttons get one through
//! [`WindowAction::assign_to`]. [`super::actions`] registers them.

use gtk::glib;
use gtk::prelude::*;

use crate::text_size::Step;

/// A window action, as the window registers it and widgets name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowAction {
    /// Opens a tab on the home folder (Ctrl+T).
    NewTab,
    /// Closes the active tab (Ctrl+W).
    CloseTab,
    /// Shows the next tab, wrapping around (Ctrl+Tab).
    NextTab,
    /// Shows the previous tab, wrapping around (Ctrl+Shift+Tab).
    PreviousTab,
    /// Closes the window after asking whether it may close: the caption's
    /// Close button.
    CloseWindow,
    /// The title bar's window menu: Restore, as a maximized window's.
    RestoreWindow,
    /// The window menu's Move: the window follows the pointer, or the
    /// arrow keys where the desktop offers that, until a click.
    MoveWindow,
    /// The window menu's Size: the window's lower right corner follows the
    /// pointer until a click.
    SizeWindow,
    /// The window menu's Minimize.
    MinimizeWindow,
    /// The window menu's Maximize.
    MaximizeWindow,
    /// The window menu's "Use system title bar and borders": turns the
    /// desktop's own frame on or off for every window.
    SystemTitleBar,
    /// Shows the tab whose id is the `u64` target.
    SelectTab,
    /// Closes the tab whose id is the `u64` target (its close button).
    CloseTabById,
    /// Shows the tab whose number, counted from 1, is the `u32` target;
    /// 0 shows the last tab (Alt+1…Alt+9, Alt+0).
    ShowTabNumber,
    /// Closes every tab but the one whose id is the `u64` target.
    CloseOtherTabs,
    /// Copies the tab whose id is the `u64` target right after it, in
    /// front, with its history (Duplicate tab).
    DuplicateTab,
    /// Closes every tab to the right of the one whose id is the `u64`
    /// target.
    CloseTabsToTheRight,
    /// Reopens the most recently closed tab (Ctrl+Shift+T).
    ReopenClosedTab,
    /// Reopens the closed tab at the `u32` target, 0 being the most
    /// recent.
    RestoreClosedTab,
    /// Opens every selected folder in a tab of its own, behind the active
    /// one (Open in new tabs).
    OpenSelectionInTabs,
    /// Opens the location in the string target in a new tab in front.
    OpenTab,
    /// Opens the location in the string target in a new tab behind the
    /// active one (a middle-click).
    OpenTabBackground,
    /// Opens the location in the string target in a new window ("Open in
    /// new window" of a place's menu).
    OpenWindow,
    /// Back in the active tab's history (Alt+Left).
    Back,
    /// Forward in the active tab's history (Alt+Right).
    Forward,
    /// Opens the folder that contains the current one (Alt+Up).
    Up,
    /// Opens the home folder in the active tab (Alt+Home).
    Home,
    /// Moves the active tab's history by the `i32` target, skipping the
    /// steps between (the Back and Forward menus).
    GoHistory,
    /// Lists the current folder again (F5, Ctrl+R).
    Refresh,
    /// Makes the address editable (Ctrl+L, Alt+D).
    Location,
    /// Edits the address with the typed history listed (F4, the chevron;
    /// NAV-043).
    AddressHistory,
    /// Copies the current location as the address bar shows it.
    CopyAddress,
    /// Opens the clipboard's text as a typed address.
    PasteAddress,
    /// Puts the folder at the `String` target on the clipboard, as Copy
    /// does (the address bar menu's Copy Address).
    CopyAddressOf,
    /// Puts the address of the `String` target on the clipboard as text
    /// (Copy Address as Text).
    CopyAddressAsText,
    /// Forgets the typed addresses (the address bar menu's Delete
    /// History; NAV-043).
    DeleteAddressHistory,
    /// Keeps the address editable text instead of crumbs (NAV-029).
    EditableLocation,
    /// Shows the full path in the crumbs (NAV-024).
    ShowFullPath,
    /// Windows 11's Compact view: closer rows in the file list and the
    /// sidebar (VIEW-067).
    CompactDensity,
    /// Windows 11's Item check boxes: a check box on each item, and one
    /// that selects all in the Details header (SEL-014).
    ItemCheckBoxes,
    /// Opens the subfolder menu of a crumb; the target is the folder and
    /// the subfolder shown in bold (NAV-020).
    CrumbSubfolders,
    /// Moves keyboard focus to the search box (Ctrl+F).
    Search,
    /// Moves the active tab to the location in the string target.
    GoTo,
    /// Mounts the volume whose id is the string target, then opens it.
    MountVolume,
    /// Opens the one selected item (Enter).
    Open,
    /// Selects every item (Ctrl+A).
    SelectAll,
    /// Collapses the group whose heading the menu opened on (VIEW-022):
    /// a group of the folder's view, or of This PC on This PC.
    CollapseGroup,
    /// Expands the group whose heading the menu opened on.
    ExpandGroup,
    /// Collapses every group of a grouped view, or of This PC on This PC.
    CollapseAllGroups,
    /// Expands every group of a grouped view, or of This PC on This PC.
    ExpandAllGroups,
    /// Clears the selection.
    SelectNone,
    /// Selects exactly the items that were not selected.
    InvertSelection,
    /// Asks for a wildcard pattern and selects the items it matches.
    SelectMatching,
    /// Opens the file organizer's preview of the folder shown ("…" >
    /// Organize folder…).
    OrganizeFolder,
    /// Opens the organizer's preview from its suggestion bar.
    ReviewOrganizerSuggestion,
    /// Hides the organizer's suggestion bar for the folder shown.
    DismissOrganizerSuggestion,
    /// Pins the one selected folder to Quick access.
    PinSelected,
    /// Pins the current folder to Quick access.
    PinFolder,
    /// Pins the location in the string target to Quick access: a drive's
    /// Pin to Quick access.
    PinLocation,
    /// Copies the path of the selection, or of the folder.
    CopyPath,
    /// Emails the selected files through the desktop's Email portal.
    Share,
    /// Shows what this build is.
    /// Opens the offline user manual at the topic of what the window
    /// shows (F1, CMD-033).
    Help,
    /// Opens the manual at "Turning on network discovery", from Network's
    /// info bar.
    NetworkDiscoveryHelp,
    /// Hides Network's info bar until discovery runs again.
    DismissNetworkInfoBar,
    /// Opens the keyboard shortcuts window (Ctrl+?, CMD-032).
    KeyboardShortcuts,
    /// Opens the command palette (Ctrl+Shift+P, "…" > "Command palette…"),
    /// while Settings keeps it.
    CommandPalette,
    About,
    /// Opens the folder view's context menu from the keyboard.
    ContextMenu,
    /// The folder view: `details`, or an icon size (Ctrl+Shift+1 to 4).
    View,
    /// Shows or hides hidden files (Ctrl+H).
    Hidden,
    /// Shows or hides the details pane.
    DetailsPane,
    /// Shows or hides the Preview pane, which shows the selection's
    /// preview alone in the details pane's place (VIEW-070).
    PreviewPane,
    /// Shows or hides the extensions of known file types in names
    /// (View > Show > File name extensions, VIEW-069).
    FileNameExtensions,
    /// Switches the details pane option or field named by the string
    /// target (the pane's menu).
    DetailsPaneOption,
    /// Shows or hides the details column whose key is the string target
    /// (the column titles' menu, VIEW-033).
    DetailsColumn,
    /// Fits the details column whose key is the string target to its
    /// widest content and title ("Size column to fit" in the column
    /// titles' menu, VIEW-072).
    FitColumn,
    /// Fits every shown details column to its widest content and title
    /// ("Size all columns to fit", Ctrl+keypad plus, VIEW-072).
    FitAllColumns,
    /// Opens Choose Details for the details columns ("More..." in the
    /// column titles' menu, VIEW-033).
    ChooseDetails,
    /// Stops the listing of the folder shown (VIEW-049).
    Stop,
    /// Shows or hides the navigation pane (F9, SIDE-024).
    Sidebar,
    /// Splits the tab into two panes, or closes its active pane (View >
    /// Split view, VIEW-059).
    SplitView,
    /// Windows Explorer's Full screen: makes the window fill the screen,
    /// or gives it back its size (F11, CMD-036).
    FullScreen,
    /// Shows or hides the folder tree (F7, SIDE-028).
    FolderTree,
    /// Switches the folder tree option named by the string target (its
    /// menu).
    FolderTreeOption,
    /// The sidebar's icon size: `0` (automatic), `16`, `22`, `32` or `48`.
    SidebarIconSize,
    /// Lists the hidden sidebar rows, dimmed (SIDE-010).
    SidebarShowAll,
    /// Hides the sidebar section whose key is the string target.
    HideSection,
    /// Collapses or expands the sidebar section whose key is the string
    /// target: the chevron of This PC or Network (SIDE-033).
    ToggleSidebarSection,
    /// Expands or collapses the computer under Network whose location is
    /// the string target, to its shares (SIDE-035).
    ToggleComputer,
    /// Expands or collapses the drive, share or folder of the navigation
    /// pane whose location is the string target, to its subfolders.
    ToggleFolder,
    /// Shows the hidden sidebar section whose key is the string target.
    ShowSection,
    /// Hides the sidebar place at the string target (SIDE-010).
    HidePlace,
    /// Shows the hidden place in the string target again: a standard
    /// folder or a place hidden with Hide.
    ShowPlace,
    /// The key the listing sorts by: a details column or a further key.
    Sort,
    /// Whether the details view sorts ascending or descending.
    Direction,
    /// What the items are grouped by, in the string target: a key of
    /// their own (Explorer's Group by), the sort key, or none (VIEW-022).
    GroupBy,
    /// Lists folders before files.
    FoldersFirst,
    /// Opens Folder Options, as "…" > Options does in Windows 11 File
    /// Explorer (VIEW-021).
    FolderOptions,
    /// The light, dark or system appearance.
    Theme,
    /// Makes text larger, smaller or its default size (Ctrl+plus, minus
    /// and 0).
    TextSize(Step),
    /// Returns every window's sidebar and columns to their default widths
    /// (Settings > Appearance).
    ResetLayout,
    /// New ▸ Folder (Ctrl+Shift+N).
    NewFolder,
    /// New folder with selection (Ctrl+Alt+N): creates a folder, moves
    /// selected items into it and renames the folder in place.
    NewFolderWithSelection,
    /// New ▸ Shortcut: the link dialog (OPS-004).
    NewLink,
    /// New ▸ Bitmap image.
    NewBitmapImage,
    /// New ▸ Rich Text Document.
    NewRichTextDocument,
    /// New ▸ Text Document.
    NewTextDocument,
    /// New ▸ Compressed (zipped) Folder.
    NewCompressedFolder,
    /// New ▸ OpenDocument Text and the other OpenDocument types an
    /// application opens: the string target is the new file's extension.
    NewOpenDocument,
    /// Copies the user template whose id is the string target into the
    /// folder and renames the copy in place: a template the New menu
    /// lists (OPS-003).
    NewFromUserTemplate,
    /// Cut (Ctrl+X).
    Cut,
    /// Copy (Ctrl+C).
    Copy,
    /// Paste (Ctrl+V).
    Paste,
    /// Pastes into the folder in the string target, the one selected
    /// folder (CMD-019).
    PasteInto,
    /// Rename (F2): asks for a new name for the one selected item.
    Rename,
    /// Rename items…: renames several selected items with the "Rename
    /// items" dialog's `#` template (OPS-014).
    RenameItems,
    /// Bulk rename…: the "Bulk rename" dialog for several selected items,
    /// with a template, find and replace, a case change and a preview
    /// (OPS-053), while Settings offers it.
    BulkRename,
    /// Delete: moves the selection to the Recycle Bin, or deletes it
    /// permanently after asking where the folder has no Trash.
    Trash,
    /// Shift+Delete: deletes the selection permanently, after asking.
    DeletePermanently,
    /// Copies each selected item next to itself.
    Duplicate,
    /// Cut of the folder in the string target (the folder tree's menu).
    CutFolder,
    /// Copy of the folder in the string target.
    CopyFolder,
    /// Pastes into the folder tree destination in the string target.
    PasteIntoFolder,
    /// Asks for a new name for the folder in the string target.
    RenameFolder,
    /// Moves the folder in the string target to the Recycle Bin, as
    /// Delete does.
    TrashFolder,
    /// Deletes the folder in the string target permanently, after asking.
    DeleteFolder,
    /// Reverses the newest file operation (Ctrl+Z).
    Undo,
    /// Takes the newest Undo back (Ctrl+Shift+Z, Ctrl+Y).
    Redo,
    /// Stops the running file operation (the transfer panel's Cancel).
    CancelOperation,
    /// Puts the selected Recycle Bin items back where they came from.
    Restore,
    /// Puts every item in the Recycle Bin back where it came from (the
    /// command bar's "Restore all items").
    RestoreAllItems,
    /// Deletes everything in the Recycle Bin, after asking.
    EmptyRecycleBin,
    /// The same from the sidebar's Recycle Bin, wherever the window is.
    EmptyTrash,
    /// Empties the recent files of the app and the desktop, from the
    /// sidebar's Recent files (SAFE-022).
    ClearRecentFiles,
    /// Forgets the recently visited folders (SIDE-026).
    ClearRecentLocations,
    /// Copy as path for the folder at the location given (a pinned
    /// folder's menu).
    CopyPathOf,
    /// Compresses the folder at the location given into a ZIP beside it.
    CompressToZipOf,
    /// Compresses the folder at the location given into a plain TAR
    /// beside it.
    CompressToTarOf,
    /// Compresses the folder at the location given into a 7z archive
    /// beside it.
    CompressToSevenZipOf,
    /// Asks for the name and format of an archive of the folder at the
    /// location given.
    CompressToOf,
    /// Opens a folder and runs a New menu item there; the target holds
    /// the folder, the action and its target (`place_commands.rs`).
    NewIn,
    /// Opens the New menu where the last context menu opened (the folder
    /// background's "New…").
    ShowNewMenu,
    /// Opens the classic context menu where the compact one was ("Show
    /// more options").
    ShowMoreOptions,
    /// Opens the navigation pane's classic menu where its compact one
    /// was ("Show more options" in a sidebar menu).
    SidebarMoreOptions,
    /// Opens the classic menu of the place (a This PC tile) whose compact
    /// menu was open, where it was.
    PlaceMoreOptions,
    /// Opens the Sort menu where the folder's context menu was (its
    /// "Sort by", CMD-012).
    ShowSortMenu,
    /// Opens the View menu where the folder's context menu was (its
    /// "View", CMD-012).
    ShowViewMenu,
    /// Removes the Quick access pin of the location in the string target.
    Unpin,
    /// Asks for a label and a location and pins them (SIDE-031).
    AddPlace,
    /// Asks for a new label and location for the pin in the string target
    /// (SIDE-011).
    EditPin,
    /// Shows the menu of open windows (the tab menu's "Open windows…").
    OpenWindows,
    /// Moves a tab into a window of its own.
    MoveTabToNewWindow,
    /// Lists the other open windows to move a tab into ("Move tab to
    /// window…").
    MoveTabToWindow,
    /// Asks for a name and saves the window's tabs under it ("Save
    /// current tabs as session…", TAB-061).
    SaveTabSession,
    /// Opens the named tab session whose id is the string target in a new
    /// window.
    OpenTabSession,
    /// Opens the window listing the named tab sessions ("Manage
    /// sessions…").
    ManageTabSessions,
    /// Moves a tab into another open window; the target is the tab's id
    /// and the window's.
    MoveTabIntoWindow,
    /// Runs the drop the drop menu asks about as the string target says:
    /// `copy`, `move`, `link` or `cancel`.
    DropChoice,
    /// Opens the connect dialog for a network share.
    MapNetworkLocation,
    /// Opens the connect dialog at a web address, as Windows 11's "Add a
    /// network location" (This PC's and Network's "…").
    AddNetworkLocation,
    /// Saves the network location in the string target under Network
    /// ("Keep in Network").
    KeepInNetwork,
    /// Removes the saved network location in the string target; it stays
    /// mounted and its credentials stay saved.
    RemoveSavedLocation,
    /// Signs out of the server of the location in the string target.
    SignOut,
    /// Unmounts the drive or device that holds the location in the string
    /// target.
    Disconnect,
    /// Ejects the medium that holds the location in the string target.
    Eject,
    /// Powers off the drive that holds the location in the string target.
    SafelyRemove,
    /// Shows the drive mounted at the string target in GNOME Disks.
    OpenInDisks,
    /// Opens the Format dialog for the drive mounted at the string
    /// target.
    FormatDrive,
    /// Renames the drive mounted at the string target: sets its volume
    /// label, as Windows' Rename of a drive does.
    RenameDrive,
    /// Attaches the disk image whose URI is the string target, read-only.
    MountDiskImage,
    /// Opens a disk-usage analyser at the folder whose URI is the string
    /// target.
    AnalyseDiskUsage,
    /// Opens the app's own Analyze disk usage window at the current
    /// folder.
    AnalyzeDiskUsage,
    /// Opens the app's own Analyze disk usage window at the folder or
    /// drive whose URI is the string target.
    AnalyzeDiskUsageOf,
    /// Caches the current folder for search, or stops caching it (a
    /// check item).
    CacheFolder,
    /// Search options > All subfolders or Current folder: whether a search
    /// looks in the folder's subfolders too, in the string target `all`
    /// or `current` (SRCH-046).
    SearchDepth,
    /// Search options > Date modified: the date option's position in the
    /// list, in the string target.
    SearchDate,
    /// Search options > Kind: the kind option's position, in the string
    /// target.
    SearchKind,
    /// Search options > Size: the size option's position, in the string
    /// target.
    SearchSize,
    /// Search options > Tag: the colour tag option's position (0 for any
    /// tag, then the colours in order), in the string target; only while
    /// colour tags are on.
    SearchTag,
    /// Search options > File contents: names and contents are searched.
    SearchContents,
    /// Close search: ends the search and shows the folder again.
    CloseSearch,
    /// Caches the folder whose URI is the string target for search, or
    /// stops caching it (the menus of a pin and of a folder).
    CacheFolderOf,
    /// Opens the folder of the one selected search result, with the
    /// result selected.
    OpenFileLocation,
    /// Opens the folder of the selected symbolic link's target with the
    /// target selected (CMD-030).
    ShowTarget,
    /// Explicit `GVfs` administrator access; never runs the app as root.
    OpenAsAdministrator,
    /// Enable installed service actions, each initially disabled.
    ManageServiceActions,
    /// Run an enabled service action on the current selection.
    RunServiceAction,
    /// Opens the folder of the one selected search result in a new tab
    /// behind, with the result selected there.
    OpenFileLocationInTab,
    /// Opens the folder of the one selected search result in a new
    /// window, with the result selected there.
    OpenFileLocationInWindow,
    /// Adds the file in the string target to Favorites (HOME-014).
    AddToFavorites,
    /// Removes the file in the string target from Favorites (HOME-014).
    RemoveFromFavorites,
    /// Takes the file in the target off the desktop's recently used list
    /// (HOME-036).
    RemoveFromRecent,
    /// Chooses the kind of file Home's Recent and Favorites list, the
    /// string target a [`super::home_page::HomeFilter`] key (HOME-038).
    HomeFilter,
    /// Opens the item in the string target as a double-click does: a
    /// folder in the tab, a file in its default application (Home's
    /// Recent and Favorites).
    OpenItemAt,
    /// Opens the folder of the item in the string target with the item
    /// selected (Home's Open file location).
    OpenFileLocationOf,
    /// Gallery's Collection: shows the photos of every folder of the
    /// collection ("all") or of the one in the string target (HOME-025).
    GalleryCollection,
    /// Gallery's Collection > Manage collection: the Gallery Locations
    /// dialog.
    GalleryManage,
    /// Rotate left: turns the selected photos a quarter turn to the left.
    RotateLeft,
    /// Rotate right: turns the selected photos a quarter turn to the right.
    RotateRight,
    /// Set as (desktop) background: always disabled, as the app has no
    /// way to set the desktop's background yet.
    SetAsBackground,
    /// Save search: adds the search shown to the sidebar (SRCH-038).
    SaveSearch,
    /// Opens the saved search whose `(folder, text)` is the target.
    OpenSavedSearch,
    /// Removes the saved search whose `(folder, text)` is the target from
    /// the sidebar.
    ForgetSavedSearch,
    /// Opens the Settings page (Ctrl+,), as a tab of its own.
    Settings,
    /// Shows the licence and where the source is.
    License,
    /// Opens Settings at Default apps, where this app becomes the
    /// desktop's default file manager.
    DefaultFileExplorer,
    /// Looks for a newer release.
    CheckUpdates,
    /// Properties of the first selected item, or of the folder
    /// (Alt+Enter).
    Properties,
    /// Properties on its Previous versions tab.
    PreviousVersions,
    /// Opens the desktop's system information app, from This PC's "…" >
    /// Properties, as Windows opens the system's properties (CMD-007).
    SystemProperties,
    /// Properties of the location in the string target, for the menus of
    /// the sidebar, drives and network places, and `ShowItemProperties`.
    PropertiesOf,
    /// Properties of the location in the string target, on its Previous
    /// versions tab (a Quick access pin's menu).
    PreviousVersionsOf,
    /// Measures the selected folders.
    CalculateFolderSize,
    /// Measures every folder shown.
    CalculateFolderSizes,
    /// Measures the folder whose URI is the string target (Properties).
    CalculateFolderSizeOf,
    /// Cancels the running folder-size scan, or hides the finished bar.
    CancelSizeScan,
    /// Opens a snapshot folder in a new tab; the target is `(uri, snapshot
    /// root, snapshot name)`.
    BrowseSnapshot,
    /// Restores a copy of a previous version; the target is `(version
    /// URI, snapshot name, item name)`.
    RestoreVersion,
    /// Extract all…: the selected ZIP into a new folder of the user's
    /// choice.
    ExtractAll,
    /// Extract here: the selected ZIP into a new folder beside it.
    ExtractHere,
    /// Compress to ZIP file: the selection into a new ZIP beside it.
    CompressToZip,
    /// Compress to › TAR File: the selection into a new plain TAR beside
    /// it, as Windows 11 creates TAR archives besides ZIP (ARC-023).
    CompressToTar,
    /// Compress to › 7z File: the selection into a new 7z archive beside
    /// it, as Windows 11 creates 7z archives (ARC-023).
    CompressToSevenZip,
    /// Compress to…: asks for the new archive's name and format first
    /// (ARC-023).
    CompressTo,
    /// Send to ▸ a folder (Documents, a drive or a network location),
    /// with its URI: copies the selection there (CMD-038).
    SendTo,
    /// Send to ▸ Desktop (create shortcut): a shortcut to each selected
    /// item on the Desktop.
    SendToDesktop,
    /// Create shortcut, in the classic menu: a shortcut to each selected
    /// item beside it, or on the Desktop where the folder takes none
    /// (CMD-040).
    CreateShortcut,
    /// Send to ▸ Bluetooth device: the desktop's Bluetooth sender with the
    /// selected files.
    SendToBluetooth,
    /// Send to ▸ a phone paired with KDE Connect or GSConnect, with its
    /// target ([`ox_core::integration::Phone::target`]): the selected
    /// files to that phone.
    SendToPhone,
    /// The item menu's Tags ▸ a colour, whose key is the string target
    /// (`red`): tags every selected item with it, or takes it off when
    /// each one has it already.
    ToggleColourTag,
    /// The navigation pane's Tags ▸ a colour, whose key is the string
    /// target: searches the home folder for `tag:<colour>`.
    SearchColourTag,
    /// Open with…: the Open with dialog for the one selected item, or the
    /// folder.
    OpenWith,
    /// Change app…: the Open with dialog, over this window, for the file
    /// whose URI is the string target. Properties' Change... opens it over
    /// the Properties window instead (`BrowserWindow::change_app_over`).
    ChangeApp,
    /// Open folder with…: the Open with dialog for the folder whose URI is
    /// the string target (a Quick access pin's menu).
    OpenWithOf,
    /// Open in Terminal: the terminal in the selected folder, the folder
    /// of the selected file, or the folder shown.
    OpenInTerminal,
    /// Open in Terminal in the folder whose URI is the string target (a
    /// Quick access pin's menu).
    OpenInTerminalOf,
    /// Open Terminal (Shift+F4): the terminal in the folder shown.
    OpenTerminal,
    /// Open Terminal Here (Shift+Alt+F4): a terminal in each folder of the
    /// selection, or in the folder shown.
    OpenTerminalHere,
    /// Compare Files: the two selected files in a comparison tool.
    CompareFiles,
    /// Open Preferred Search Tool (Ctrl+Shift+F) at the folder shown.
    SearchTool,
    /// Opens the selected item in the code editor whose desktop ID is the
    /// string target.
    OpenInEditor,
    /// Opens the selected item in the application whose desktop ID is
    /// the string target (the item menu's "Open with <app>").
    OpenWithApp,
    /// The applications of the file type that is the string target
    /// (Properties' "Apps for this type…").
    TypeApplications,
}

impl WindowAction {
    /// The name the window registers the action under, such as `new-tab`.
    ///
    /// This is the one table of every action's name, so it is longer than
    /// a function should be.
    #[expect(
        clippy::too_many_lines,
        reason = "one line per action: the table of every name"
    )]
    pub(crate) const fn name(self) -> &'static str {
        match self {
            WindowAction::NewTab => "new-tab",
            WindowAction::CloseTab => "close-tab",
            WindowAction::NextTab => "next-tab",
            WindowAction::PreviousTab => "previous-tab",
            WindowAction::CloseWindow => "close-window",
            WindowAction::RestoreWindow => "restore-window",
            WindowAction::MoveWindow => "move-window",
            WindowAction::SizeWindow => "size-window",
            WindowAction::MinimizeWindow => "minimize-window",
            WindowAction::MaximizeWindow => "maximize-window",
            WindowAction::SystemTitleBar => "system-title-bar",
            WindowAction::SelectTab => "select-tab",
            WindowAction::CloseTabById => "close-tab-by-id",
            WindowAction::ShowTabNumber => "show-tab-number",
            WindowAction::CloseOtherTabs => "close-other-tabs",
            WindowAction::DuplicateTab => "duplicate-tab",
            WindowAction::CloseTabsToTheRight => "close-tabs-to-the-right",
            WindowAction::ReopenClosedTab => "reopen-closed-tab",
            WindowAction::RestoreClosedTab => "restore-closed-tab",
            WindowAction::OpenSelectionInTabs => "open-selection-in-tabs",
            WindowAction::OpenTab => "open-tab",
            WindowAction::OpenTabBackground => "open-tab-background",
            WindowAction::OpenWindow => "open-window",
            WindowAction::Back => "back",
            WindowAction::Forward => "forward",
            WindowAction::Up => "up",
            WindowAction::Home => "home",
            WindowAction::GoHistory => "go-history",
            WindowAction::Refresh => "refresh",
            WindowAction::Location => "location",
            WindowAction::AddressHistory => "address-history",
            WindowAction::CopyAddress => "copy-address",
            WindowAction::PasteAddress => "paste-address",
            WindowAction::CopyAddressOf => "copy-address-of",
            WindowAction::CopyAddressAsText => "copy-address-as-text",
            WindowAction::DeleteAddressHistory => "delete-address-history",
            WindowAction::EditableLocation => "editable-location",
            WindowAction::ShowFullPath => "show-full-path",
            WindowAction::CompactDensity => "compact-density",
            WindowAction::ItemCheckBoxes => "item-check-boxes",
            WindowAction::CrumbSubfolders => "crumb-subfolders",
            WindowAction::Search => "search",
            WindowAction::GoTo => "go-to",
            WindowAction::MountVolume => "mount-volume",
            WindowAction::Open => "open",
            WindowAction::SelectAll => "select-all",
            WindowAction::CollapseGroup => "collapse-group",
            WindowAction::ExpandGroup => "expand-group",
            WindowAction::CollapseAllGroups => "collapse-all-groups",
            WindowAction::ExpandAllGroups => "expand-all-groups",
            WindowAction::SelectNone => "select-none",
            WindowAction::InvertSelection => "invert-selection",
            WindowAction::SelectMatching => "select-matching",
            WindowAction::OrganizeFolder => "organize-folder",
            WindowAction::ReviewOrganizerSuggestion => "review-organizer-suggestion",
            WindowAction::DismissOrganizerSuggestion => "dismiss-organizer-suggestion",
            WindowAction::PinSelected => "pin-selected",
            WindowAction::PinFolder => "pin-folder",
            WindowAction::PinLocation => "pin-location",
            WindowAction::CopyPath => "copy-path",
            WindowAction::Share => "share",
            WindowAction::About => "about",
            WindowAction::Help => "help",
            WindowAction::NetworkDiscoveryHelp => "network-discovery-help",
            WindowAction::DismissNetworkInfoBar => "dismiss-network-info-bar",
            WindowAction::KeyboardShortcuts => "keyboard-shortcuts",
            WindowAction::CommandPalette => "command-palette",
            WindowAction::ContextMenu => "context-menu",
            WindowAction::View => "view",
            WindowAction::Hidden => "hidden",
            WindowAction::DetailsPane => "details-pane",
            WindowAction::PreviewPane => "preview-pane",
            WindowAction::FileNameExtensions => "file-name-extensions",
            WindowAction::DetailsPaneOption => "details-pane-option",
            WindowAction::DetailsColumn => "details-column",
            WindowAction::FitColumn => "fit-column",
            WindowAction::FitAllColumns => "fit-all-columns",
            WindowAction::ChooseDetails => "choose-details",
            WindowAction::Stop => "stop",
            WindowAction::Sidebar => "sidebar",
            WindowAction::SplitView => "split-view",
            WindowAction::FullScreen => "full-screen",
            WindowAction::FolderTree => "folder-tree",
            WindowAction::FolderTreeOption => "folder-tree-option",
            WindowAction::SidebarIconSize => "sidebar-icon-size",
            WindowAction::SidebarShowAll => "sidebar-show-all",
            WindowAction::HideSection => "hide-section",
            WindowAction::ToggleSidebarSection => "toggle-sidebar-section",
            WindowAction::ToggleComputer => "toggle-computer",
            WindowAction::ToggleFolder => "toggle-folder",
            WindowAction::ShowSection => "show-section",
            WindowAction::HidePlace => "hide-place",
            WindowAction::ShowPlace => "show-place",
            WindowAction::Sort => "sort",
            WindowAction::Direction => "direction",
            WindowAction::GroupBy => "group-by",
            WindowAction::FoldersFirst => "folders-first",
            WindowAction::FolderOptions => "folder-options",
            WindowAction::Theme => "theme",
            WindowAction::TextSize(step) => step.action_name(),
            WindowAction::ResetLayout => "reset-layout",
            WindowAction::NewFolder => "new-folder",
            WindowAction::NewFolderWithSelection => "new-folder-with-selection",
            WindowAction::NewLink => "new-link",
            WindowAction::NewBitmapImage => "new-bitmap-image",
            WindowAction::NewRichTextDocument => "new-rich-text-document",
            WindowAction::NewTextDocument => "new-text-document",
            WindowAction::NewCompressedFolder => "new-compressed-folder",
            WindowAction::NewOpenDocument => "new-opendocument",
            WindowAction::NewFromUserTemplate => "new-from-user-template",
            WindowAction::Cut => "cut",
            WindowAction::Copy => "copy",
            WindowAction::Paste => "paste",
            WindowAction::PasteInto => "paste-into",
            WindowAction::Rename => "rename",
            WindowAction::RenameItems => "rename-items",
            WindowAction::BulkRename => "bulk-rename",
            WindowAction::Trash => "trash",
            WindowAction::DeletePermanently => "delete-permanently",
            WindowAction::Duplicate => "duplicate",
            WindowAction::CutFolder => "cut-folder",
            WindowAction::CopyFolder => "copy-folder",
            WindowAction::PasteIntoFolder => "paste-into-folder",
            WindowAction::RenameFolder => "rename-folder",
            WindowAction::TrashFolder => "trash-folder",
            WindowAction::DeleteFolder => "delete-folder",
            WindowAction::Undo => "undo",
            WindowAction::Redo => "redo",
            WindowAction::CancelOperation => "cancel-operation",
            WindowAction::Restore => "restore",
            WindowAction::RestoreAllItems => "restore-all-items",
            WindowAction::EmptyRecycleBin => "empty-recycle-bin",
            WindowAction::EmptyTrash => "empty-trash",
            WindowAction::ClearRecentFiles => "clear-recent-files",
            WindowAction::ClearRecentLocations => "clear-recent-locations",
            WindowAction::CopyPathOf => "copy-path-of",
            WindowAction::CompressToZipOf => "compress-to-zip-of",
            WindowAction::CompressToTarOf => "compress-to-tar-of",
            WindowAction::CompressToSevenZipOf => "compress-to-7z-of",
            WindowAction::CompressToOf => "compress-to-of",
            WindowAction::NewIn => "new-in",
            WindowAction::ShowNewMenu => "show-new-menu",
            WindowAction::ShowMoreOptions => "show-more-options",
            WindowAction::SidebarMoreOptions => "sidebar-more-options",
            WindowAction::PlaceMoreOptions => "place-more-options",
            WindowAction::ShowSortMenu => "show-sort-menu",
            WindowAction::ShowViewMenu => "show-view-menu",
            WindowAction::Unpin => "unpin",
            WindowAction::AddPlace => "add-place",
            WindowAction::EditPin => "edit-pin",
            WindowAction::OpenWindows => "open-windows",
            WindowAction::MoveTabToNewWindow => "move-tab-to-new-window",
            WindowAction::MoveTabToWindow => "move-tab-to-window",
            WindowAction::SaveTabSession => "save-tab-session",
            WindowAction::OpenTabSession => "open-tab-session",
            WindowAction::ManageTabSessions => "manage-tab-sessions",
            WindowAction::MoveTabIntoWindow => "move-tab-into-window",
            WindowAction::DropChoice => "drop-choice",
            WindowAction::MapNetworkLocation => "map-network-location",
            WindowAction::AddNetworkLocation => "add-network-location",
            WindowAction::KeepInNetwork => "keep-in-network",
            WindowAction::RemoveSavedLocation => "remove-saved-location",
            WindowAction::SignOut => "sign-out",
            WindowAction::Disconnect => "disconnect",
            WindowAction::Eject => "eject",
            WindowAction::SafelyRemove => "safely-remove",
            WindowAction::OpenInDisks => "open-in-disks",
            WindowAction::FormatDrive => "format-drive",
            WindowAction::RenameDrive => "rename-drive",
            WindowAction::MountDiskImage => "mount-disk-image",
            WindowAction::AnalyseDiskUsage => "analyse-disk-usage",
            WindowAction::AnalyzeDiskUsage => "analyze-disk-usage",
            WindowAction::AnalyzeDiskUsageOf => "analyze-disk-usage-of",
            WindowAction::CacheFolder => "cache-folder",
            WindowAction::SearchDepth => "search-depth",
            WindowAction::SearchDate => "search-date",
            WindowAction::SearchKind => "search-kind",
            WindowAction::SearchSize => "search-size",
            WindowAction::SearchTag => "search-tag",
            WindowAction::SearchContents => "search-contents",
            WindowAction::CloseSearch => "close-search",
            WindowAction::CacheFolderOf => "cache-folder-of",
            WindowAction::OpenFileLocation => "open-file-location",
            WindowAction::ShowTarget => "show-target",
            WindowAction::OpenAsAdministrator => "open-as-administrator",
            WindowAction::ManageServiceActions => "manage-service-actions",
            WindowAction::RunServiceAction => "run-service-action",
            WindowAction::OpenFileLocationInTab => "open-file-location-in-tab",
            WindowAction::OpenFileLocationInWindow => "open-file-location-in-window",
            WindowAction::AddToFavorites => "add-to-favorites",
            WindowAction::RemoveFromFavorites => "remove-from-favorites",
            WindowAction::RemoveFromRecent => "remove-from-recent",
            WindowAction::HomeFilter => "home-filter",
            WindowAction::OpenItemAt => "open-item-at",
            WindowAction::OpenFileLocationOf => "open-file-location-of",
            WindowAction::GalleryCollection => "gallery-collection",
            WindowAction::GalleryManage => "gallery-manage",
            WindowAction::RotateLeft => "rotate-left",
            WindowAction::RotateRight => "rotate-right",
            WindowAction::SetAsBackground => "set-as-background",
            WindowAction::SaveSearch => "save-search",
            WindowAction::OpenSavedSearch => "open-saved-search",
            WindowAction::ForgetSavedSearch => "forget-saved-search",
            WindowAction::Settings => "settings",
            WindowAction::License => "license",
            WindowAction::DefaultFileExplorer => "default-file-explorer",
            WindowAction::CheckUpdates => "check-updates",
            WindowAction::Properties => "properties",
            WindowAction::PreviousVersions => "previous-versions",
            WindowAction::PropertiesOf => "properties-of",
            WindowAction::SystemProperties => "system-properties",
            WindowAction::PreviousVersionsOf => "previous-versions-of",
            WindowAction::CalculateFolderSize => "calculate-folder-size",
            WindowAction::CalculateFolderSizes => "calculate-folder-sizes",
            WindowAction::CalculateFolderSizeOf => "calculate-folder-size-of",
            WindowAction::CancelSizeScan => "cancel-size-scan",
            WindowAction::BrowseSnapshot => "browse-snapshot",
            WindowAction::RestoreVersion => "restore-version",
            WindowAction::ExtractAll => "extract-all",
            WindowAction::ExtractHere => "extract-here",
            WindowAction::CompressToZip => "compress-to-zip",
            WindowAction::CompressToTar => "compress-to-tar",
            WindowAction::CompressToSevenZip => "compress-to-7z",
            WindowAction::CompressTo => "compress-to",
            WindowAction::SendTo => "send-to",
            WindowAction::SendToDesktop => "send-to-desktop",
            WindowAction::CreateShortcut => "create-shortcut",
            WindowAction::SendToBluetooth => "send-to-bluetooth",
            WindowAction::SendToPhone => "send-to-phone",
            WindowAction::ToggleColourTag => "toggle-colour-tag",
            WindowAction::SearchColourTag => "search-colour-tag",
            WindowAction::OpenWith => "open-with",
            WindowAction::ChangeApp => "change-app",
            WindowAction::OpenWithOf => "open-with-of",
            WindowAction::OpenInTerminal => "open-in-terminal",
            WindowAction::OpenInTerminalOf => "open-in-terminal-of",
            WindowAction::OpenTerminal => "open-terminal",
            WindowAction::OpenTerminalHere => "open-terminal-here",
            WindowAction::CompareFiles => "compare-files",
            WindowAction::SearchTool => "search-tool",
            WindowAction::OpenInEditor => "open-in-editor",
            WindowAction::OpenWithApp => "open-with-app",
            WindowAction::TypeApplications => "type-applications",
        }
    }

    /// The name widgets, menus and accelerators use: `win.` and the name.
    pub(crate) fn detailed_name(self) -> String {
        format!("win.{}", self.name())
    }

    /// Makes `control` run this action when it is clicked or toggled.
    pub(crate) fn assign_to(self, control: &impl IsA<gtk::Actionable>) {
        control.set_action_name(Some(&self.detailed_name()));
    }

    /// Makes `control` run this action with `target` when it is clicked.
    pub(crate) fn assign_with_target_to(self, control: &impl IsA<gtk::Actionable>, target: &glib::Variant) {
        self.assign_to(control);
        control.set_action_target_value(Some(target));
    }

    /// Runs the action with `target` from `widget`, through the browser
    /// window that holds it.
    pub(super) fn activate_from(self, widget: &impl IsA<gtk::Widget>, target: Option<&glib::Variant>) {
        // GTK fails only when no ancestor has the action. Every browser
        // window registers them all, so that is a widget outside one,
        // which has nothing to run.
        let _ = widget.activate_action(&self.detailed_name(), target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widgets_name_an_action_with_the_window_prefix() {
        assert_eq!(WindowAction::NewTab.detailed_name(), "win.new-tab");
        assert_eq!(
            WindowAction::TextSize(Step::Increase).detailed_name(),
            "win.text-larger"
        );
    }
}
