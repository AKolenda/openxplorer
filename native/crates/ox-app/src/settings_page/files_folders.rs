// SPDX-License-Identifier: AGPL-3.0-only
//! Files & folders: Dolphin's view options, item counts in a folder's Size
//! (VIEW-037), as its "Number of items", folder sizes (the Python "Folder
//! sizes" section, SET-008), whether copied files are verified and how fast
//! copies may write, which Windows lacks, both off by default and in Pure
//! Windows mode, what Replace does with the file it replaces
//! (OPS-028), and previews (VIEW-058), as Dolphin's Previews settings offer
//! them, folded away, and two clipboard extras that Windows 11 File Explorer
//! lacks, both on by default and each one able to be turned off: a picture
//! pasted as a new file (CLIP-015) and the paths copied as text beside the
//! files (CLIP-004). Windows 11's Compact view (VIEW-067) is built here and
//! shown on the Appearance page. The Power tools group, for the app's own
//! tools beyond Windows' such as Bulk rename (OPS-053), hides while it has
//! no rows. Each switch saves its
//! preference or the folder views' options at once, and every window
//! follows.

use gtk::glib;
use gtk::prelude::*;
use ox_core::settings::{CopyVerify, EmptySpaceDoubleClick, PreferencesUpdate, ViewOptions};

use super::bindings::{Choice, PreferenceBinding};
use super::group::SettingsGroup;
use super::pages::{Category, SettingsView, Subpage};
use super::parts;
use super::row::{ControlName, SettingRow};
use super::search::RowText;
use super::section::{PageKind, SettingsSection};
use super::SettingsPage;
use crate::icons::Icon;
use crate::window::WindowAction;

const RELATIVE_DATES: RowText = RowText {
    title: "Relative dates (Today, Yesterday)",
    description: "Show “Today” and “Yesterday” with the time; off, every date is shown in full.",
    keywords: "relative dates date modified time today yesterday absolute short format column",
};

const FOLDER_STYLES: RowText = RowText {
    title: "Remember each folder's view settings",
    description: "Each folder keeps its own layout, sorting and grouping; off, every folder shares one. \
                  Also in Folder Options.",
    keywords: "remember each folder's view properties per folder display style layout sort group \
               remember global folder options",
};

const SHOW_HIDDEN: RowText = RowText {
    title: "Show hidden files, folders, and drives",
    description: "Items whose names start with a dot show in every folder. View > Show > Hidden \
                  items and Folder Options change it too.",
    keywords: "show hidden items hidden files dot files dotfiles invisible ctrl+h folder options",
};

const HIDE_EXTENSIONS: RowText = RowText {
    title: "Hide extensions for known file types",
    description: "“Notes.txt” shows as “Notes”, as in Windows. View > Show > File name extensions \
                  and Folder Options change it too.",
    keywords: "show file name extensions file extensions suffix type known types folder options",
};

const LOCK_EMBLEMS: RowText = RowText {
    title: "Mark items you can't change with a lock",
    description: "Files and folders you can't change show a small lock on their icon. Off, they look \
                  like any other item, as in Windows 11.",
    keywords: "lock emblem overlay read-only readonly permissions write protected icon badge windows",
};

const SORT_FOLDER_SHORTCUTS_WITH_FOLDERS: RowText = RowText {
    title: "Sort folder shortcuts with folders",
    description:
        "Symbolic links to folders appear above files with regular folders when Folders first is on. \
                  Off: they sort among files, as in Windows 11.",
    keywords: "sort folder shortcuts symbolic links symlinks folders first above files order windows",
};

const EMPTY_SPACE_DOUBLE_CLICK: RowText = RowText {
    title: "Double-click on empty space",
    description: "What a double-click on the empty space of a folder or search results does: go up \
                  one folder, as Up (Alt+Up) does, or select all, as Ctrl+A does. Windows does \
                  nothing.",
    keywords: "double-click double click empty space blank area background go up parent folder \
               select all mouse windows",
};

/// What a double-click on empty space does, Windows' nothing first as
/// default.
const EMPTY_SPACE_DOUBLE_CLICKS: [Choice<EmptySpaceDoubleClick>; 3] = [
    Choice {
        value: EmptySpaceDoubleClick::Nothing,
        label: crate::i18n::message_id("Do nothing (default)"),
    },
    Choice {
        value: EmptySpaceDoubleClick::GoUp,
        label: crate::i18n::message_id("Go up one folder"),
    },
    Choice {
        value: EmptySpaceDoubleClick::SelectAll,
        label: crate::i18n::message_id("Select all"),
    },
];

const COLOUR_TAGS: RowText = RowText {
    title: "Colour tags",
    description: "Mark files and folders on this computer with a colour: a dot by the name, the \
                  Tags column, Tags in the right-click menu and the navigation pane, and tag:red in \
                  searches. Tags are kept with the file, as KDE keeps them. Off, as in \
                  Windows 11, no tag shows.",
    keywords: "colour color tags tag label labels mark dot red orange yellow green blue purple gray \
               grey xattr baloo power tools",
};

const PRELOAD_FOLDERS: RowText = RowText {
    title: "Preload folders on hover",
    description: "Start listing a folder when the pointer rests on it so it opens faster. Includes folders on connected SMB shares when network thumbnails are on.",
    keywords: "hover preload folders navigation speed network smb",
};

const FOLDER_OPTIONS: RowText = RowText {
    title: "Folder Options",
    description: "The rest of File Explorer's folder options: browsing folders in one window or \
                  several, privacy, the status bar, pop-up descriptions, typing into the search \
                  box, and Apply to Folders. Also in … > Options.",
    keywords: "folder options file explorer options folder and search options open each folder in \
               its own window single-click double-click show recently used files frequently used \
               folders status bar pop-up description infotips tooltips preview \
               handlers preview pane always show icons never thumbnails check boxes when typing into \
               list view search box always search file names and contents clear file explorer \
               history apply to folders reset folders restore defaults",
};

const ITEM_CHECK_BOXES: RowText = RowText {
    title: "Item check boxes",
    description:
        "Each item has a check box that selects it while keeping the others, as in Windows. Also under View.",
    keywords:
        "check box checkbox select multiple toggle hover selection marker plus minus item windows explorer",
};

const CHECKS_ON_CTRL: RowText = RowText {
    title: "Show check boxes only while Ctrl is held",
    description: "Item check boxes stay out of the way until you hold Ctrl to pick several items. \
                  Turn this off to show them whenever you point at an item, as in Windows.",
    keywords: "check box checkbox ctrl control key hold hover show hide select multiple",
};

const LINUX_NAME_CHARACTERS: RowText = RowText {
    title: "Allow Linux file name characters when renaming",
    description: "Names you type may contain : * ? \" < > | as Linux allows, when renaming in place, in \
                  the Rename dialog and in Properties alike. Such a name cannot be copied to a Windows \
                  share or a USB drive as it is. Off, these are refused as in Windows.",
    keywords: "rename name characters colon asterisk question mark quote pipe forbidden invalid \
               linux windows balloon",
};

const SHORTCUT_SUFFIX: RowText = RowText {
    title: "Add “ - Shortcut” to new shortcuts",
    description: "Shortcuts made by dragging, Create shortcut or Send to are named “Report - Shortcut”, \
                  as in Windows. Off: they keep the item's own name and add (2) only when that name is \
                  taken.",
    keywords: "shortcut suffix symbolic link symlink drag alt drop send to desktop create shortcut name \
               naming windows",
};

const BULK_RENAME: RowText = RowText {
    title: "Offer Bulk Rename for multiple selected items",
    description: "With several items selected, the right-click menu and … offer Bulk rename…, and \
                  Ctrl+Shift+F2 opens it: a template with numbers and dates, find and replace with \
                  regular expressions, a case change and a live preview. F2 still gives them one \
                  numbered name, as in Windows. Off, Bulk rename is gone, as in Windows.",
    keywords: "bulk rename batch multiple several items template regex regular expression find \
               replace case number counter date prefix suffix preview power tools",
};

const EXPANDABLE_FOLDERS: RowText = RowText {
    title: "Expandable folders in Details",
    description: "In the details view, a folder's arrow lists its contents beneath it.",
    keywords: "expandable folders tree expand collapse arrow chevron details subfolders nested",
};

const VERIFY_COPIES: RowText = RowText {
    title: "Verify copied files",
    description: "Checks each copied file before it takes its name. Quick compares its size and date \
                  with the original's; Full reads it back from the destination and compares every \
                  byte. A copy that does not match is not kept, and you can try again. Off, as in \
                  Windows.",
    keywords: "verify check checksum hash blake3 integrity compare read back corrupt corruption \
               copy move paste size date contents",
};

/// How copied files are checked.
const COPY_VERIFICATIONS: [Choice<CopyVerify>; 3] = [
    Choice {
        value: CopyVerify::Off,
        label: crate::i18n::message_id("Off (default)"),
    },
    Choice {
        value: CopyVerify::Quick,
        label: crate::i18n::message_id("Quick (size and date)"),
    },
    Choice {
        value: CopyVerify::Full,
        label: crate::i18n::message_id("Full (read back and check contents)"),
    },
];

const COPY_SPEED_LIMIT: RowText = RowText {
    title: "Copy speed limit",
    description: "Copies, and moves to another drive, write at most this fast, so a slow network \
                  or drive stays usable meanwhile. Unlimited, as in Windows.",
    keywords: "copy speed limit throttle bandwidth rate mb/s slow network nas share drive move \
               paste background",
};

/// The copy speed limits, in MiB per second (`COPY_SPEED_LIMITS`).
const COPY_SPEED_LIMITS: [Choice<u32>; 6] = [
    Choice {
        value: 0,
        label: crate::i18n::message_id("Unlimited (default)"),
    },
    Choice {
        value: 10,
        label: crate::i18n::message_id("10 MB/s"),
    },
    Choice {
        value: 25,
        label: crate::i18n::message_id("25 MB/s"),
    },
    Choice {
        value: 50,
        label: crate::i18n::message_id("50 MB/s"),
    },
    Choice {
        value: 100,
        label: crate::i18n::message_id("100 MB/s"),
    },
    Choice {
        value: 250,
        label: crate::i18n::message_id("250 MB/s"),
    },
];

const RECYCLE_REPLACED: RowText = RowText {
    title: "When replacing a file, move the old one to the Recycle Bin",
    description: "Replace in a copy, move or restore keeps the old file in the Recycle Bin, so Undo can \
                  bring it back. Off: the new file overwrites it, as in Windows, and it is gone.",
    keywords: "replace overwrite file conflict copy move paste drag restore recycle bin trash undo old \
               replaced keep windows",
};

const RESTORE_OVER_ORIGINAL: RowText = RowText {
    title: "Restore over the original (Windows)",
    description: "Previous Versions' Restore copies the version back over the item, asking before \
                  it replaces anything, as in Windows. Off: Restore asks where to put a copy, and \
                  the item is never touched.",
    keywords: "previous versions restore snapshot shadow copy overwrite original replace windows",
};

const FILE_ORGANIZER: RowText = RowText {
    title: "File organizer rules",
    description: "\"…\" offers Organize folder… in local folders: rules move or copy files by name, \
                  size, age or kind, after a preview, and one Undo puts them back. Windows has no \
                  organizer. Nothing ever moves on its own.",
    keywords: "organizer organize rules sort tidy downloads move copy files automatically suggestion \
               extension pattern regex age size kind date folders preview undo",
};

const DELETE_REMOVABLE_PERMANENTLY: RowText = RowText {
    title: "Delete files on removable drives permanently (like Windows)",
    description: "Delete on a USB stick or SD card asks, then deletes for good. Off: the items go to the \
                  drive's own Recycle Bin and keep using its space until it is emptied.",
    keywords: "delete permanently removable drive usb stick sd card memory card recycle bin trash space \
               windows erase",
};

const DETAILS_PANE_OPTIONS_MENU: RowText = RowText {
    title: "Details pane options menu",
    description: "Right-click the details pane to choose its fields, make it describe the item under \
                  the pointer, condense dates or play audio and video by themselves. Off, the pane \
                  has no menu and shows everything, as in Windows.",
    keywords: "details pane preview pane right-click menu options fields hover pointer condensed \
               dates auto play audio video windows",
};

/// The app's own Analyze disk usage…, which Windows 11 File Explorer
/// lacks; off, as in Pure Windows mode, the menus leave it out.
const DISK_USAGE_ANALYZER: RowText = RowText {
    title: "Show Analyze disk usage in menus",
    description: "Offer Analyze disk usage… for folders and drives: what takes the most space, biggest first, beside a treemap",
    keywords: "disk usage analyzer analyse space treemap biggest largest files folders du baobab filelight",
};

const SHOW_PREVIEWS: RowText = RowText {
    title: "Show previews",
    description: "Pictures, videos and documents show their contents instead of an icon.",
    keywords: "thumbnails thumbnail image photo preview icons cache",
};

const FULL_FOLDER_THUMBNAILS: RowText = RowText {
    title: "Show full-size folder thumbnails",
    description: "Show the whole picture or video frame on the front of each folder in Tiles and Medium icons or larger.",
    keywords: "larger folder thumbnails preview cover photo album image flap",
};

const REMOTE_PREVIEWS: RowText = RowText {
    title: "Show thumbnails in network folders",
    description: "On by default, as in Windows. Turn off to show type icons for files on shares, \
                  servers, phones and cameras, which is faster on slow connections.",
    keywords: "show previews in network folders thumbnails remote network smb nas sftp phone camera \
               also icons slow connection",
};

const LARGE_PREVIEWS: RowText = RowText {
    title: "Skip very large files",
    description: "Pictures and documents larger than 50 MB keep their icon. Videos always show a frame.",
    keywords: "skip previews of large files thumbnails size limit big files",
};

const PREVIEW_PICTURES: RowText = RowText {
    title: "Pictures",
    description: "Photos, drawings and other images.",
    keywords: "preview pictures thumbnails types plugins jpeg png images",
};

const PREVIEW_VIDEOS: RowText = RowText {
    title: "Videos",
    description: "A frame of each video, made by the desktop's thumbnailer.",
    keywords: "preview videos thumbnails types plugins movies films",
};

const PREVIEW_DOCUMENTS: RowText = RowText {
    title: "Documents and other files",
    description: "PDFs, office documents, fonts and every other type the desktop can preview.",
    keywords: "preview documents and other files thumbnails types plugins pdf office fonts",
};

const SPACE_QUICK_PREVIEW: RowText = RowText {
    title: "Press Space to quick-preview files",
    description: "Space shows the item with focus over the window: pictures, videos, text, code, \
                  tables, fonts, PDFs and archives. Space or Esc closes it, the arrow keys go to \
                  the next item. Off: Space only selects, as in Windows.",
    keywords: "quick look quicklook preview space bar spacebar peek glance viewer overlay popup",
};

const PASTE_PICTURES: RowText = RowText {
    title: "Paste pictures as new files",
    description: "Paste in a folder saves a copied picture, such as a screenshot, as a new \
                  image file. Off: Paste is unavailable for a picture, as in Windows.",
    keywords: "paste picture image screenshot clipboard png new file ctrl+v save",
};

const COPY_PATHS: RowText = RowText {
    title: "Also copy paths as text",
    description: "Copy and Cut also put the items' paths on the clipboard, so a terminal or \
                  text editor pastes them. Off: only the files are copied, as in Windows; \
                  Copy as path still copies paths.",
    keywords: "copy cut paths text clipboard terminal editor plain ctrl+c paste location",
};

const COMPACT_DENSITY: RowText = RowText {
    title: "Compact view",
    description: "Rows in the file list and the navigation pane stand closer, so more items fit.",
    keywords: "density spacing padding rows tight dense smaller",
};

const GIT_STATUS: RowText = RowText {
    title: "Show Git status and branch in repositories",
    description: "In a folder of a Git repository on this computer, the Details view adds a Git \
                  status column (Modified, Added, Untracked, Deleted, Renamed, Conflicted or \
                  Ignored) and the status bar shows the branch; click the branch to copy its name. \
                  Uses the installed git program. Off, as in Windows, git never runs.",
    keywords: "git repository branch status modified untracked staged ignored conflict commit \
               version control developer column",
};

const ITEM_COUNTS: RowText = RowText {
    title: "Show the number of items in folders",
    description: "The Size column says how many items a folder on this computer holds.",
    keywords: "details folder size count items contents",
};

const HOW_SIZES_ARE_COUNTED: RowText = RowText {
    title: "How sizes are counted",
    description: "Right-click a folder → Calculate folder size. Results last for this session. This \
                  page explains logical file bytes, the space on disk, what a scan skips, and its \
                  limits.",
    keywords: "calculate folder sizes scans run on demand outside the browsing worker pool compressed \
               zfs logical bytes size on disk space snapshot usage links nested filesystem mounts \
               snapshot collections 1 million entries 5 minutes partial total cancel recalculate",
};

/// The two paragraphs of the Python "Folder sizes" section.
const FOLDER_SIZES_HELP: [&str; 2] = [
    crate::i18n::message_id(
        "Right-click a folder → Calculate folder size. Scans run on demand, outside the browsing worker \
         pool. Size is the logical file bytes; Size on disk is the space the files take, which on \
         ZFS is the compressed space. Neither is snapshot usage. Results are kept only for this \
         window session. Recalculate to pick up later changes.",
    ),
    crate::i18n::message_id(
        "Scans include hidden files, but skip links, nested filesystem mounts and snapshot \
         collections. Each folder is limited to 1 million entries or 5 minutes between I/O calls. \
         Inaccessible or excluded entries produce a partial total. Cancel stops the active scan and \
         any queued folders.",
    ),
];

/// How a switch reads and changes one of the folder views' options.
#[derive(Clone, Copy)]
struct ViewOptionBinding {
    read: fn(&ViewOptions) -> bool,
    write: fn(&mut ViewOptions, bool),
}

/// The Files & folders page.
pub(super) fn build(page: &SettingsPage) -> SettingsSection {
    let category = Category::FilesAndFolders;
    let files = SettingsSection::new(category.title(), category.lead(), PageKind::Category);
    files.append_group(&folder_views_group(page));
    files.append_group(&details_group(page));
    files.append_group(&previews_group(page));
    files.append_group(&transfers_group(page));
    files.append_group(&clipboard_group(page));
    files.append_group(&power_tools_group(page));
    files
}

/// "Compact view", which the Appearance page shows.
pub(super) fn compact_view_row(page: &SettingsPage) -> SettingRow {
    let row = SettingRow::new(COMPACT_DENSITY);
    let binding = PreferenceBinding {
        read: |preferences| preferences.compact_density,
        write: |on| PreferencesUpdate {
            compact_density: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    row
}

/// "Remember each folder's view settings", the hidden files, the file
/// name extensions, which Folder Options, View > Show and Ctrl+H change,
/// the lock on items the user cannot change, what a double-click on empty
/// space does, and the row that opens Folder Options for the rest of its
/// options.
fn folder_views_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new(&ox_core::i18n::gettext("Folder views"));
    let rows = [
        (
            FOLDER_STYLES,
            PreferenceBinding {
                read: |preferences| preferences.per_folder_views,
                write: |on| PreferencesUpdate {
                    per_folder_views: Some(on),
                    ..PreferencesUpdate::default()
                },
            },
        ),
        (
            SHOW_HIDDEN,
            PreferenceBinding {
                read: |preferences| preferences.show_hidden,
                write: |on| PreferencesUpdate {
                    show_hidden: Some(on),
                    ..PreferencesUpdate::default()
                },
            },
        ),
        (
            HIDE_EXTENSIONS,
            PreferenceBinding {
                read: |preferences| !preferences.show_extensions,
                write: |hidden| PreferencesUpdate {
                    show_extensions: Some(!hidden),
                    ..PreferencesUpdate::default()
                },
            },
        ),
        (
            LOCK_EMBLEMS,
            PreferenceBinding {
                read: |preferences| preferences.lock_emblems,
                write: |on| PreferencesUpdate {
                    lock_emblems: Some(on),
                    ..PreferencesUpdate::default()
                },
            },
        ),
        (
            SORT_FOLDER_SHORTCUTS_WITH_FOLDERS,
            PreferenceBinding {
                read: |preferences| preferences.sort_folder_shortcuts_with_folders,
                write: |on| PreferencesUpdate {
                    sort_folder_shortcuts_with_folders: Some(on),
                    ..PreferencesUpdate::default()
                },
            },
        ),
    ];
    for (text, binding) in rows {
        let row = SettingRow::new(text);
        row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
        group.add_row(&row);
    }
    let preload = SettingRow::new(PRELOAD_FOLDERS);
    let binding = ViewOptionBinding {
        read: |options| options.preload_folders,
        write: |options, on| options.preload_folders = on,
    };
    preload.add_control(&view_option_switch(page, binding), ControlName::RowTitle);
    group.add_row(&preload);
    group.add_row(&empty_space_double_click_row(page));
    let options = SettingRow::new(FOLDER_OPTIONS);
    let open = parts::button_with_glyph(&ox_core::i18n::gettext("Open Folder Options"), Icon::Options24);
    WindowAction::FolderOptions.assign_to(&open);
    options.add_control(&open, ControlName::OwnLabel);
    group.add_row(&options);
    group
}

/// "Double-click on empty space": go up a folder, select every item or,
/// as in Windows, nothing.
fn empty_space_double_click_row(page: &SettingsPage) -> SettingRow {
    let row = SettingRow::new(EMPTY_SPACE_DOUBLE_CLICK);
    let binding = PreferenceBinding {
        read: |preferences| preferences.empty_space_double_click,
        write: |choice| PreferencesUpdate {
            empty_space_double_click: Some(choice),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(
        &page.preference_choice(&EMPTY_SPACE_DOUBLE_CLICKS, binding),
        ControlName::RowTitle,
    );
    row
}

/// What the views show of each item, and folder sizes.
fn details_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new(&ox_core::i18n::pgettext("settings group", "Details"));
    let relative_dates = SettingRow::new(RELATIVE_DATES);
    let binding = PreferenceBinding {
        read: |preferences| !preferences.absolute_dates,
        write: |on| PreferencesUpdate {
            absolute_dates: Some(!on),
            ..PreferencesUpdate::default()
        },
    };
    relative_dates.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&relative_dates);
    let item_counts = SettingRow::new(ITEM_COUNTS);
    let binding = ViewOptionBinding {
        read: |options| options.count_folder_items,
        write: |options, on| options.count_folder_items = on,
    };
    item_counts.add_control(&view_option_switch(page, binding), ControlName::RowTitle);
    group.add_row(&item_counts);
    let rows = [
        (
            EXPANDABLE_FOLDERS,
            PreferenceBinding {
                read: |preferences| preferences.expandable_folders,
                write: |on| PreferencesUpdate {
                    expandable_folders: Some(on),
                    ..PreferencesUpdate::default()
                },
            },
        ),
        (
            ITEM_CHECK_BOXES,
            PreferenceBinding {
                read: |preferences| preferences.selection_marker,
                write: |on| PreferencesUpdate {
                    selection_marker: Some(on),
                    ..PreferencesUpdate::default()
                },
            },
        ),
        (
            CHECKS_ON_CTRL,
            PreferenceBinding {
                read: |preferences| preferences.item_checks_on_ctrl,
                write: |on| PreferencesUpdate {
                    item_checks_on_ctrl: Some(on),
                    ..PreferencesUpdate::default()
                },
            },
        ),
    ];
    for (text, binding) in rows {
        let row = SettingRow::new(text);
        row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
        group.add_row(&row);
    }
    // On by default, the owner's choice; off, no menu, as Windows.
    let pane_menu = SettingRow::new(DETAILS_PANE_OPTIONS_MENU);
    let binding = PreferenceBinding {
        read: |preferences| preferences.details_pane_options_menu,
        write: |on| PreferencesUpdate {
            details_pane_options_menu: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    pane_menu.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&pane_menu);
    // On by default, the owner's choice; off, as Windows, which has no Git.
    let git_status = SettingRow::new(GIT_STATUS);
    let binding = PreferenceBinding {
        read: |preferences| preferences.show_git_status,
        write: |on| PreferencesUpdate {
            show_git_status: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    git_status.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&git_status);
    add_folder_size_rows(page, &group);
    group
}

/// What Replace does with the file it replaces in a copy, move, paste,
/// drag or Recycle Bin restore. On by default, the owner's choice; off,
/// the old file is overwritten, as in Windows 11. Then whether Previous
/// Versions' Restore copies back over the item, as Windows' does, the
/// characters a new name may hold, and what Delete does on a removable
/// drive.
fn transfers_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new(&ox_core::i18n::gettext("Copying, moving and deleting"));
    add_copy_option_rows(page, &group);
    let row = SettingRow::new(RECYCLE_REPLACED);
    let binding = PreferenceBinding {
        read: |preferences| preferences.recycle_replaced_files,
        write: |on| PreferencesUpdate {
            recycle_replaced_files: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&row);
    // Off by default, the owner's choice; on, Restore works as Windows'.
    let row = SettingRow::new(RESTORE_OVER_ORIGINAL);
    let binding = PreferenceBinding {
        read: |preferences| preferences.restore_over_original,
        write: |on| PreferencesUpdate {
            restore_over_original: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&row);
    // Off by default, as in Windows; one rule for every name field (#212).
    let row = SettingRow::new(LINUX_NAME_CHARACTERS);
    let binding = PreferenceBinding {
        read: |preferences| preferences.allow_linux_name_characters,
        write: |on| PreferencesUpdate {
            allow_linux_name_characters: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&row);
    // On by default to match Windows; off, shortcuts keep the item's name without " - Shortcut".
    let row = SettingRow::new(SHORTCUT_SUFFIX);
    let binding = PreferenceBinding {
        read: |preferences| preferences.shortcut_suffix,
        write: |on| PreferencesUpdate {
            shortcut_suffix: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&row);
    // What Delete does on a removable drive: the drive's own Recycle Bin by
    // default (OPS-018), or a permanent delete after Windows' question, as
    // Windows 11 does.
    let row = SettingRow::new(DELETE_REMOVABLE_PERMANENTLY);
    let binding = PreferenceBinding {
        read: |preferences| preferences.delete_removable_permanently,
        write: |on| PreferencesUpdate {
            delete_removable_permanently: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&row);
    group
}

/// "Verify copied files" and "Copy speed limit", which Windows lacks:
/// off by default, and in Pure Windows mode.
fn add_copy_option_rows(page: &SettingsPage, group: &SettingsGroup) {
    let row = SettingRow::new(VERIFY_COPIES);
    let binding = PreferenceBinding {
        read: |preferences| preferences.copy_verify,
        write: |verify| PreferencesUpdate {
            copy_verify: Some(verify),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(
        &page.preference_choice(&COPY_VERIFICATIONS, binding),
        ControlName::RowTitle,
    );
    group.add_row(&row);
    let row = SettingRow::new(COPY_SPEED_LIMIT);
    let binding = PreferenceBinding {
        read: |preferences| preferences.copy_speed_limit_mib,
        write: |limit| PreferencesUpdate {
            copy_speed_limit_mib: Some(limit),
            ..PreferencesUpdate::default()
        },
    };
    row.add_control(
        &page.preference_choice(&COPY_SPEED_LIMITS, binding),
        ControlName::RowTitle,
    );
    group.add_row(&row);
}

/// The clipboard's extras beyond Windows, each on by default.
fn clipboard_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new(&ox_core::i18n::gettext("Clipboard"));
    let rows = [
        (
            PASTE_PICTURES,
            PreferenceBinding {
                read: |preferences| preferences.paste_pictures_as_files,
                write: |on| PreferencesUpdate {
                    paste_pictures_as_files: Some(on),
                    ..PreferencesUpdate::default()
                },
            },
        ),
        (
            COPY_PATHS,
            PreferenceBinding {
                read: |preferences| preferences.copy_paths_as_text,
                write: |on| PreferencesUpdate {
                    copy_paths_as_text: Some(on),
                    ..PreferencesUpdate::default()
                },
            },
        ),
    ];
    for (text, binding) in rows {
        let row = SettingRow::new(text);
        row.add_control(&page.preference_switch(binding), ControlName::RowTitle);
        group.add_row(&row);
    }
    group
}

/// The app's own tools beyond Windows 11 File Explorer, off in Pure
/// Windows mode: Bulk rename for several selected items (OPS-053), colour
/// tags (off by default, the owner's choice), the file organizer
/// (ORG-001) and Analyze disk usage… (PROP-039), the others on by
/// default. The group hides while it has no rows.
fn power_tools_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new(&ox_core::i18n::gettext("Power tools"));
    group.add_row(&page.switch_row(
        BULK_RENAME,
        PreferenceBinding {
            read: |preferences| preferences.advanced_bulk_rename,
            write: |on| PreferencesUpdate {
                advanced_bulk_rename: Some(on),
                ..PreferencesUpdate::default()
            },
        },
    ));
    let colour_tags = PreferenceBinding {
        read: |preferences| preferences.colour_tags,
        write: |on| PreferencesUpdate {
            colour_tags: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    group.add_row(&page.switch_row(COLOUR_TAGS, colour_tags));
    group.add_row(&page.switch_row(
        FILE_ORGANIZER,
        PreferenceBinding {
            read: |preferences| preferences.file_organizer,
            write: |on| PreferencesUpdate {
                file_organizer: Some(on),
                ..PreferencesUpdate::default()
            },
        },
    ));
    group.add_row(&page.switch_row(
        DISK_USAGE_ANALYZER,
        PreferenceBinding {
            read: |preferences| preferences.disk_usage_analyzer,
            write: |on| PreferencesUpdate {
                disk_usage_analyzer: Some(on),
                ..PreferencesUpdate::default()
            },
        },
    ));
    group.hidden_while_empty()
}

/// Previews, folded away: what most people never change.
fn previews_group(page: &SettingsPage) -> SettingsGroup {
    let group = SettingsGroup::new_folded(&ox_core::i18n::gettext("Previews and thumbnails"));
    let quick_preview = SettingRow::new(SPACE_QUICK_PREVIEW);
    let binding = PreferenceBinding {
        read: |preferences| preferences.space_quick_preview,
        write: |on| PreferencesUpdate {
            space_quick_preview: Some(on),
            ..PreferencesUpdate::default()
        },
    };
    quick_preview.add_control(&page.preference_switch(binding), ControlName::RowTitle);
    group.add_row(&quick_preview);
    add_preview_rows(page, &group);
    group
}

/// The preview settings, which share the folder views' options record.
fn add_preview_rows(page: &SettingsPage, group: &SettingsGroup) {
    let rows = [
        (
            SHOW_PREVIEWS,
            ViewOptionBinding {
                read: |options| options.show_previews,
                write: |options, on| options.show_previews = on,
            },
        ),
        (
            FULL_FOLDER_THUMBNAILS,
            ViewOptionBinding {
                read: |options| options.full_folder_thumbnails,
                write: |options, on| options.full_folder_thumbnails = on,
            },
        ),
        (
            REMOTE_PREVIEWS,
            ViewOptionBinding {
                read: |options| options.remote_previews,
                write: |options, on| options.remote_previews = on,
            },
        ),
        (
            LARGE_PREVIEWS,
            ViewOptionBinding {
                read: |options| options.skip_large_previews,
                write: |options, on| options.skip_large_previews = on,
            },
        ),
        (
            PREVIEW_PICTURES,
            ViewOptionBinding {
                read: |options| options.preview_pictures,
                write: |options, on| options.preview_pictures = on,
            },
        ),
        (
            PREVIEW_VIDEOS,
            ViewOptionBinding {
                read: |options| options.preview_videos,
                write: |options, on| options.preview_videos = on,
            },
        ),
        (
            PREVIEW_DOCUMENTS,
            ViewOptionBinding {
                read: |options| options.preview_documents,
                write: |options, on| options.preview_documents = on,
            },
        ),
    ];
    for (text, binding) in rows {
        let row = SettingRow::new(text);
        row.add_control(&view_option_switch(page, binding), ControlName::RowTitle);
        group.add_row(&row);
    }
}

/// A switch showing the option `binding` reads, which saves the user's
/// changes into the current options.
fn view_option_switch(page: &SettingsPage, binding: ViewOptionBinding) -> gtk::Switch {
    let switch = parts::switch();
    let read = binding.read;
    page.follow_preferences(glib::clone!(
        #[weak]
        switch,
        move |preferences| switch.set_active(read(&preferences.view_options))
    ));
    let write = binding.write;
    switch.connect_active_notify(glib::clone!(
        #[weak]
        page,
        move |switch| {
            if !page.is_user_change() {
                return;
            }
            page.save_view_option(write, switch.is_active());
        }
    ));
    switch
}

/// The row that opens how sizes are counted, whose ⓘ says where
/// Calculate folder size is: a command of a folder's context menu, with
/// nothing to change here.
fn add_folder_size_rows(page: &SettingsPage, group: &SettingsGroup) {
    let details = SettingRow::new(HOW_SIZES_ARE_COUNTED);
    let open = parts::chevron_button(HOW_SIZES_ARE_COUNTED.title);
    open.connect_clicked(glib::clone!(
        #[weak]
        page,
        move |_| page.show_view(SettingsView::Subpage(Subpage::FolderSizes))
    ));
    details.add_control(&open, ControlName::OwnLabel);
    group.add_row(&details);
}

/// The page of how folder sizes are counted: the Python section's help.
pub(super) fn build_folder_sizes() -> SettingsSection {
    let sizes = SettingsSection::new(
        &ox_core::i18n::gettext("Folder sizes"),
        ox_core::i18n::gettext_static("How Calculate folder size counts a folder, and what it leaves out."),
        PageKind::Subpage,
    );
    for paragraph in FOLDER_SIZES_HELP {
        sizes.append_text(&parts::paragraph(ox_core::i18n::gettext_static(paragraph)));
    }
    sizes
}
