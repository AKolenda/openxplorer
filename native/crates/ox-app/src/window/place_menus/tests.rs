// SPDX-License-Identifier: AGPL-3.0-only
//! The place menus' entries for drives, devices and network places.

use super::*;
use crate::test_support::{studio_nas_mapped_drive, studio_nas_server};
use crate::window::menu_popover::{ItemAvailability, ItemCheck, MenuAction};

/// The labels of `menu`, a divider as `-`, for a place that is not
/// cached for search.
fn labels(menu: &PlaceMenu) -> Vec<String> {
    let caching = menu
        .location()
        .filter(|uri| !is_smb_server(uri))
        .map(|_| Caching::Disabled);
    let entries = menu.entries(PlaceFacts {
        caching,
        ..PlaceFacts::default()
    });
    let label = |entry: &MenuEntry| match entry {
        MenuEntry::Item(item) => item.label.clone(),
        MenuEntry::Divider => "-".to_owned(),
    };
    entries.iter().map(label).collect()
}

/// Whether the item labelled `label` of `menu` is disabled in it.
fn is_disabled(menu: &PlaceMenu, label: &str) -> bool {
    let entries = menu.entries(PlaceFacts::default());
    let item = entries.iter().find_map(|entry| match entry {
        MenuEntry::Item(item) if item.label == label => Some(item),
        _ => None,
    });
    let item = item.unwrap_or_else(|| panic!("the menu has {label}"));
    item.availability == ItemAvailability::Disabled
}

/// parity: SIDE-020
#[test]
fn a_network_share_can_be_kept_removed_and_signed_out_of() {
    let saved = studio_nas_mapped_drive();
    let browsed = NetworkLocation {
        is_saved: false,
        ..saved.clone()
    };
    let common = [
        "Open",
        "Open in new tab",
        "Open in new window",
        "Open in Terminal",
    ];
    let saved_menu = labels(&PlaceMenu::Network(saved));
    let browsed_menu = labels(&PlaceMenu::Network(browsed));
    let server_menu = labels(&PlaceMenu::Network(studio_nas_server()));
    assert_eq!(saved_menu[..4], common);
    assert_eq!(
        saved_menu[4..],
        [
            "Cache this folder for search",
            "Remove saved location",
            "Sign out of server…"
        ]
    );
    assert_eq!(browsed_menu[5..], ["Keep in Network", "Sign out of server…"]);
    // A computer is never saved; it is pinned to Quick access, as in
    // Windows 11.
    assert_eq!(
        server_menu,
        [
            "Open",
            "Open in new tab",
            "Open in new window",
            "Pin to Quick access",
            "Open in Terminal",
            "Sign out of server…"
        ],
        "a server is never saved"
    );
}

/// Network places offer Open in Terminal (not on a server's share
/// list), the cache item where they can be indexed, and Properties of
/// a mount or a connected share, beside `networkLocationMenu`'s items.
///
/// parity: PROP-001
#[test]
fn network_places_open_a_terminal_and_properties_where_they_can() {
    let connected = NetworkLocation {
        is_connected: true,
        ..studio_nas_mapped_drive()
    };
    let mount = NetworkLocation {
        uri: "file:///mnt/nas".into(),
        label: "nas".into(),
        is_saved: false,
        is_connected: true,
        kind: NetworkKind::Mount,
    };
    let server = PlaceMenu::Network(studio_nas_server());

    assert_eq!(
        labels(&PlaceMenu::Network(connected)).last().map(String::as_str),
        Some("Properties")
    );
    assert_eq!(
        labels(&PlaceMenu::Network(mount.clone())),
        [
            "Open",
            "Open in new tab",
            "Open in new window",
            "Open in Terminal",
            "Cache this folder for search",
            "Properties"
        ]
    );
    assert!(!labels(&PlaceMenu::Network(studio_nas_mapped_drive())).contains(&"Properties".to_owned()));
    assert!(is_disabled(&server, "Open in Terminal"));
    assert!(!is_disabled(&PlaceMenu::Network(mount), "Open in Terminal"));
}

/// parity: HOME-005, OPEN-016
#[test]
fn a_saved_share_card_opens_removes_and_signs_out() {
    let menu = PlaceMenu::SavedShare {
        uri: "smb://nas/media".into(),
        mount: None,
    };
    assert_eq!(
        labels(&menu),
        [
            "Open",
            "Open in new tab",
            "Cache this folder for search",
            "Remove saved location",
            "Sign out of server…"
        ]
    );
}

/// parity: SIDE-017, DEV-003, DEV-007, DEV-008, DEV-012
#[test]
fn a_drive_opens_and_offers_what_it_allows_and_a_volume_mounts() {
    let usb_disk = MountControls {
        can_unmount: true,
        can_eject: true,
        can_stop: true,
        can_open_in_disks: true,
        can_format: true,
        is_optical: false,
    };
    let drive = PlaceMenu::Drive {
        uri: "file:///media/demo/USB".into(),
        kind: VolumeKind::Drive,
        controls: usb_disk,
    };
    // Without GNOME Disks the drive is still formatted in the app's own
    // dialog.
    let without_disks = PlaceMenu::Drive {
        uri: "file:///media/demo/USB".into(),
        kind: VolumeKind::Drive,
        controls: MountControls {
            can_open_in_disks: false,
            ..usb_disk
        },
    };
    let local_disk = PlaceMenu::Drive {
        uri: "file:///".into(),
        kind: VolumeKind::Drive,
        controls: MountControls::FIXED,
    };
    let volume = PlaceMenu::Volume {
        id: "1234-ABCD".into(),
    };
    // The classic menu ("Show more options") lists every item.
    assert_eq!(
        labels(&drive),
        [
            "Open",
            "Open in new tab",
            "Open in new window",
            "Pin to Quick access",
            "Open in Terminal",
            "Cache this folder for search",
            "-",
            "Format…",
            "Open in Disks",
            "Disconnect",
            "Eject",
            "Safely remove",
            "-",
            "Copy",
            "Rename",
            "-",
            "Properties"
        ]
    );
    assert_eq!(
        labels(&without_disks)[7..],
        [
            "Format…",
            "Disconnect",
            "Eject",
            "Safely remove",
            "-",
            "Copy",
            "Rename",
            "-",
            "Properties"
        ]
    );
    assert_eq!(
        labels(&local_disk),
        [
            "Open",
            "Open in new tab",
            "Open in new window",
            "Pin to Quick access",
            "Open in Terminal",
            "Cache this folder for search",
            "-",
            "Copy",
            "Rename",
            "-",
            "Properties"
        ]
    );
    assert_eq!(labels(&volume), ["Mount volume"]);
}

/// A phone's menu has no cache item and its Open in Terminal is
/// disabled; every drive item acts on the drive (`driveMenu`).
///
/// parity: PROP-001, SRCH-021
#[test]
fn a_phone_is_not_cached_or_opened_in_a_terminal_and_drive_items_target_the_drive() {
    let uri = "mtp://%5Busb%3A001%2C010%5D/";
    let phone = PlaceMenu::Drive {
        uri: uri.into(),
        kind: VolumeKind::Device,
        controls: MountControls::UNMOUNTABLE,
    };

    let entries = phone.entries(PlaceFacts {
        caching: Some(Caching::Disabled),
        ..PlaceFacts::default()
    });

    assert!(!labels(&phone).contains(&"Cache this folder for search".to_owned()));
    assert!(is_disabled(&phone, "Open in Terminal"));
    for entry in &entries {
        if let MenuEntry::Item(item) = entry {
            assert_eq!(item.target, Some(uri.to_variant()), "{}", item.label);
        }
    }
}

/// A phone's Copy is greyed out, saying why: its root has no path a
/// shortcut could point to, so a paste of it could make none. A drive's
/// Copy stays enabled.
///
/// parity: HOME-003, CLIP-001
#[test]
fn a_phone_cannot_be_copied_and_a_drive_can() {
    let phone = PlaceMenu::Drive {
        uri: "mtp://%5Busb%3A001%2C010%5D/".into(),
        kind: VolumeKind::Device,
        controls: MountControls::UNMOUNTABLE,
    };
    let drive = PlaceMenu::Drive {
        uri: "file:///".into(),
        kind: VolumeKind::Drive,
        controls: MountControls::FIXED,
    };
    let copy = |menu: &PlaceMenu| {
        let (_, strip) = menu.styled(PlaceFacts::default(), MenuStyle::Compact);
        strip
            .into_iter()
            .find(|item| item.label == "Copy")
            .expect("the strip has Copy")
    };

    let phone_copy = copy(&phone);
    assert_eq!(phone_copy.availability, ItemAvailability::Disabled);
    assert_eq!(
        phone_copy.disabled_reason,
        Some("A phone or camera cannot be copied. Open it and select what to copy.")
    );
    assert_ne!(copy(&drive).availability, ItemAvailability::Disabled);
}

/// parity: NET-030
#[test]
fn a_connected_sftp_folder_can_be_kept_and_disconnected() {
    let mount = ox_core::places::NetworkMount {
        uri: "sftp://anna@build/".into(),
        label: "build".into(),
        is_mounted: true,
    };
    let visited = ox_core::settings::Bookmark {
        uri: "sftp://anna@build/home/anna".into(),
        label: String::new(),
    };
    let rows = ox_core::places::merge_network_locations(&[], &[mount], &[], &[visited]);
    let [browsed] = <[NetworkLocation; 1]>::try_from(rows).expect("one row for the server");
    let menu = PlaceMenu::Network(browsed);
    let shown = labels(&menu);
    assert!(shown.contains(&"Keep in Network".to_owned()), "{shown:?}");
    assert!(shown.contains(&"Disconnect".to_owned()), "{shown:?}");
    assert!(!is_disabled(&menu, "Open in Terminal"));
}

/// With the Settings switch `ownMenuCommands` off, a
/// drive's, a share's and a Quick access pin's classic menus list only
/// Windows 11's commands: Eject and Format… stay; the cache item, Open in
/// Disks, Safely remove, Sign out of server…, Keep in Network, Open folder
/// with… and Edit… go. A drive that can only be powered off offers that as
/// Eject, and a connected saved share's card offers Disconnect.
///
/// parity: CMD-041
#[test]
fn without_the_apps_own_commands_place_menus_list_windows_commands_only() {
    let controls = MountControls {
        can_unmount: true,
        can_eject: true,
        can_stop: true,
        can_open_in_disks: true,
        can_format: true,
        is_optical: false,
    };
    let usb = PlaceMenu::Drive {
        uri: "file:///media/demo/USB".into(),
        kind: VolumeKind::Drive,
        controls,
    };
    let disk = PlaceMenu::Drive {
        uri: "file:///media/demo/Disk".into(),
        kind: VolumeKind::Drive,
        controls: MountControls {
            can_eject: false,
            ..controls
        },
    };
    let share = PlaceMenu::Network(studio_nas_mapped_drive());
    let pin = PlaceMenu::QuickAccessPin {
        uri: "smb://nas/media".into(),
        editable: true,
    };
    let windows = PlaceFacts {
        caching: Some(Caching::Disabled),
        own_commands: false,
        ..PlaceFacts::default()
    };
    let own = [
        "Cache this folder for search",
        "Open in Disks",
        "Safely remove",
        "Sign out of server…",
        "Open folder with…",
        "Edit…",
    ];
    for menu in [&usb, &share, &pin] {
        let with = labels(menu);
        assert!(
            own.iter().any(|label| with.contains(&(*label).to_owned())),
            "{with:?}"
        );
        let without = labels_of(&menu.entries(windows));
        for label in own {
            assert!(
                !without.contains(&label.to_owned()),
                "{label} left out: {without:?}"
            );
        }
    }
    let usb = labels_of(&usb.entries(windows));
    assert!(
        usb.contains(&"Eject".to_owned()) && usb.contains(&"Format…".to_owned()),
        "{usb:?}"
    );
    let disk = disk.entries(windows);
    let eject = disk.iter().find_map(|entry| match entry {
        MenuEntry::Item(item) if item.label == "Eject" => Some(item.action),
        _ => None,
    });
    assert_eq!(eject, Some(MenuAction::Window(WindowAction::SafelyRemove)));
    let browsed = PlaceMenu::Network(NetworkLocation {
        is_saved: false,
        ..studio_nas_mapped_drive()
    });
    assert!(labels(&browsed).contains(&"Keep in Network".to_owned()));
    let browsed = labels_of(&browsed.entries(windows));
    assert!(!browsed.contains(&"Keep in Network".to_owned()), "{browsed:?}");
    let card = PlaceMenu::SavedShare {
        uri: "smb://nas/media/2024".into(),
        mount: Some("smb://nas/media/".into()),
    };
    let disconnect = card.entries(windows).into_iter().find_map(|entry| match entry {
        MenuEntry::Item(item) if item.label == "Disconnect" => Some((item.action, item.target)),
        _ => None,
    });
    assert_eq!(
        disconnect,
        Some((
            MenuAction::Window(WindowAction::Disconnect),
            Some("smb://nas/media/".to_variant())
        )),
        "a connected card ends its mount"
    );
    assert!(!labels(&card).contains(&"Disconnect".to_owned()));
}

/// The labels of `entries`, a divider as `-`.
fn labels_of(entries: &[MenuEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| match entry {
            MenuEntry::Item(item) => item.label.clone(),
            MenuEntry::Divider => "-".to_owned(),
        })
        .collect()
}

/// A drive and a share offer to cache their folder after the Open
/// items and Open in Terminal, checked while it is cached; a server gets
/// no offer.
///
/// parity: SRCH-020
#[test]
fn drives_and_shares_offer_to_cache_their_folder() {
    let drive = PlaceMenu::Drive {
        uri: "file:///media/demo/USB".into(),
        kind: VolumeKind::Drive,
        controls: MountControls::FIXED,
    };
    let share = PlaceMenu::Network(studio_nas_mapped_drive());
    let saved = PlaceMenu::SavedShare {
        uri: "smb://nas/media".into(),
        mount: None,
    };
    let cache = "Cache this folder for search";

    assert_eq!(labels(&drive)[5], cache);
    assert_eq!(labels(&share)[4], cache);
    assert_eq!(labels(&saved)[2], cache);
    let checked = share
        .entries(PlaceFacts {
            caching: Some(Caching::Enabled),
            ..PlaceFacts::default()
        })
        .into_iter()
        .any(|entry| matches!(entry, MenuEntry::Item(item) if item.check == ItemCheck::Fixed(true)));
    assert!(checked, "a cached share's item is checked");
    assert!(!labels(&PlaceMenu::Network(studio_nas_server())).contains(&cache.to_owned()));
}

/// The compact menu of a drive is Windows 11's (checked on Windows 11,
/// 2026-11-07): Copy and Rename in the strip, then Open, Open
/// in new tab, Open in new window, Format… and Eject where the drive
/// allows them, Pin to Quick access (Unpin while pinned) and Properties;
/// Open in Terminal and the cache item wait in the classic menu.
///
/// parity: HOME-003, SIDE-017, DEV-012
#[test]
fn a_drive_menu_follows_windows_11_in_the_compact_style() {
    let usb = PlaceMenu::Drive {
        uri: "file:///media/demo/USB".into(),
        kind: VolumeKind::Drive,
        controls: MountControls {
            can_unmount: false,
            can_eject: true,
            can_stop: false,
            can_open_in_disks: true,
            can_format: true,
            is_optical: false,
        },
    };
    let local_disk = PlaceMenu::Drive {
        uri: "file:///".into(),
        kind: VolumeKind::Drive,
        controls: MountControls::FIXED,
    };
    let names = |entries: &[MenuEntry]| -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => item.label.clone(),
                MenuEntry::Divider => "-".to_owned(),
            })
            .collect()
    };
    let facts = PlaceFacts {
        caching: Some(Caching::Disabled),
        ..PlaceFacts::default()
    };

    let (entries, strip) = usb.styled(facts, MenuStyle::Compact);
    assert_eq!(
        names(&entries),
        [
            "Open",
            "Open in new tab",
            "Open in new window",
            "Format…",
            "Eject",
            "Pin to Quick access",
            "Properties"
        ]
    );
    let strip: Vec<(String, bool)> = strip
        .into_iter()
        .map(|item| (item.label, item.availability == ItemAvailability::Disabled))
        .collect();
    assert_eq!(
        strip,
        [("Copy".to_owned(), false), ("Rename".to_owned(), false)],
        "Copy copies the drive for a paste to make a shortcut to it; Rename changes its label"
    );
    let pinned = PlaceFacts {
        pinned: true,
        ..facts
    };
    let (entries, _) = local_disk.styled(pinned, MenuStyle::Compact);
    assert_eq!(
        names(&entries),
        [
            "Open",
            "Open in new tab",
            "Open in new window",
            "Unpin from Quick access",
            "Properties"
        ]
    );
    let finished = finish_menu(entries, MenuStyle::Compact, WindowAction::PlaceMoreOptions);
    assert_eq!(names(&finished)[5..], ["-", "Show more options"]);
}

/// Rename on a removable drive changes its volume label, as Windows'
/// Rename of a USB drive does: enabled in the strip and the classic menu,
/// it opens the app's Rename dialog for the drive (win.rename-drive).
/// Local Disk and drives the app cannot relabel keep it grayed out,
/// saying why.
///
/// parity: HOME-003, SIDE-017, DEV-012
#[test]
fn rename_changes_a_removable_drives_label() {
    let usb = PlaceMenu::Drive {
        uri: "file:///media/demo/USB".into(),
        kind: VolumeKind::Drive,
        controls: MountControls {
            can_unmount: true,
            can_eject: true,
            can_stop: true,
            can_open_in_disks: false,
            can_format: true,
            is_optical: false,
        },
    };
    let local_disk = PlaceMenu::Drive {
        uri: "file:///".into(),
        kind: VolumeKind::Drive,
        controls: MountControls::FIXED,
    };
    let facts = PlaceFacts {
        caching: Some(Caching::Disabled),
        ..PlaceFacts::default()
    };
    let rename_of = |items: Vec<MenuItem>| {
        items
            .into_iter()
            .find(|item| item.label == "Rename")
            .expect("a Rename item")
    };

    let (_, strip) = usb.styled(facts, MenuStyle::Compact);
    let rename = rename_of(strip);
    assert_eq!(rename.availability, ItemAvailability::FollowsAction);
    assert_eq!(rename.action, MenuAction::Window(WindowAction::RenameDrive));
    assert_eq!(
        rename.target.as_ref().and_then(gtk::glib::Variant::str),
        Some("file:///media/demo/USB")
    );
    let (classic, _) = usb.styled(facts, MenuStyle::Classic);
    let classic: Vec<MenuItem> = classic
        .into_iter()
        .filter_map(|entry| match entry {
            MenuEntry::Item(item) => Some(item),
            MenuEntry::Divider => None,
        })
        .collect();
    assert_eq!(rename_of(classic).availability, ItemAvailability::FollowsAction);

    let (_, strip) = local_disk.styled(facts, MenuStyle::Compact);
    assert_eq!(rename_of(strip).availability, ItemAvailability::Disabled);
}

/// A tile This PC drew again while its menu was asked for is in no
/// window: its menu does not open, where GTK would fail to show a popover
/// there (`gtk_native_get_surface`: `GTK_IS_NATIVE (self)` failed, which
/// ended the deb 61 run of `a_drive_tile_has_the_drive_menu_and_its_properties`).
#[gtk::test]
fn a_menu_for_a_tile_in_no_window_does_not_open() {
    let tile = gtk::FlowBoxChild::new();
    let menu = PlaceMenu::SavedShare {
        uri: "smb://nas.example/share/".to_owned(),
        mount: None,
    };
    let shown = popup_place_menu(&menu, &tile, 10.0, 10.0, MenuStyle::Compact);
    assert!(shown.is_none(), "no menu for a tile in no window");
}

/// A drive's menu, in This PC and the navigation pane, offers the app's
/// own Analyze disk usage… before Properties while Settings offers it.
///
/// parity: PROP-039
#[test]
fn a_drive_offers_analyze_disk_usage_while_settings_offer_it() {
    let uri = "file:///media/demo/USB";
    let offered = PlaceFacts {
        disk_usage: true,
        ..PlaceFacts::default()
    };
    let label = |entry: &MenuEntry| match entry {
        MenuEntry::Item(item) => item.label.clone(),
        MenuEntry::Divider => "-".to_owned(),
    };

    for style in [MenuStyle::Compact, MenuStyle::Classic] {
        let (entries, _) = super::drive_menu(uri, VolumeKind::Drive, MountControls::FIXED, offered, style);
        let labels: Vec<String> = entries.iter().map(label).collect();
        let analyze = labels.iter().position(|label| label == "Analyze disk usage…");
        let properties = labels.iter().position(|label| label == "Properties");
        assert!(analyze.is_some() && analyze < properties, "{style:?}: {labels:?}");
        let (entries, _) = super::drive_menu(
            uri,
            VolumeKind::Drive,
            MountControls::FIXED,
            PlaceFacts::default(),
            style,
        );
        assert!(!entries
            .iter()
            .map(label)
            .any(|label| label == "Analyze disk usage…"));
    }
}

#[test]
fn fstab_network_mount_menu_offers_disconnect_when_unmountable() {
    let mount = PlaceMenu::Network(NetworkLocation {
        uri: "file:///mnt/nas".into(),
        label: "nas".into(),
        is_saved: false,
        is_connected: true,
        kind: NetworkKind::Mount,
    });
    let label = |entry: &MenuEntry| match entry {
        MenuEntry::Item(item) => item.label.clone(),
        MenuEntry::Divider => "-".to_owned(),
    };
    let unmountable = PlaceFacts {
        removal: Some(Removal::Disconnect),
        ..PlaceFacts::default()
    };
    let with_disconnect: Vec<String> = mount.entries(unmountable).iter().map(label).collect();
    assert!(
        with_disconnect.contains(&"Disconnect".to_owned()),
        "{with_disconnect:?}"
    );
    let without_disconnect: Vec<String> = mount.entries(PlaceFacts::default()).iter().map(label).collect();
    assert!(
        !without_disconnect.contains(&"Disconnect".to_owned()),
        "{without_disconnect:?}"
    );
}

/// The labels of `place`'s row in the navigation pane in `style`, a line as
/// `-`, after its strip.
fn row_labels(place: &PlaceMenu, facts: PlaceFacts, style: MenuStyle, takes_items: bool) -> Vec<String> {
    let item = |label: &str, action| MenuItem::with_text_target(label, Icon::Copy, action, "");
    let row = TreeRow {
        expander: Some(item("Expand", WindowAction::ToggleFolder)),
        strip: vec![
            item("Copy", WindowAction::CopyFolder),
            item("Paste", WindowAction::PasteIntoFolder),
            item("Rename", WindowAction::RenameDrive),
        ],
        new: takes_items.then(|| item("New", WindowAction::NewIn)),
    };
    let (entries, strip) = tree_row_menu(place, row, facts, style).expect("a drive");
    let strip = strip.into_iter().map(|item| item.label);
    let entries = entries.into_iter().map(|entry| match entry {
        MenuEntry::Item(item) => item.label,
        MenuEntry::Divider => "-".to_owned(),
    });
    strip.chain(entries).collect()
}

/// A USB stick that can be ejected and formatted.
fn usb_stick() -> PlaceMenu {
    PlaceMenu::Drive {
        uri: "file:///media/demo/USB".into(),
        kind: VolumeKind::Drive,
        controls: MountControls {
            can_eject: true,
            can_format: true,
            can_open_in_disks: true,
            ..MountControls::FIXED
        },
    }
}

/// In the navigation pane a network drive's menu and a local drive's are
/// Windows 11's (measured on build 26200.9974), without what the app has no
/// counterpart of: `BitLocker`, Scan with Microsoft Defender, Give access to
/// and Pin to Start.
///
/// parity: SIDE-033, CMD-041
#[test]
fn a_drives_and_a_network_drives_rows_have_windows_order() {
    let network = PlaceMenu::Network(NetworkLocation {
        uri: "file:///mnt/nas".into(),
        label: "nas".into(),
        is_saved: false,
        is_connected: true,
        kind: NetworkKind::Mount,
    });
    let usb = usb_stick();
    let windows_only = PlaceFacts {
        own_commands: false,
        removal: Some(Removal::Disconnect),
        ..PlaceFacts::default()
    };
    assert_eq!(
        row_labels(&network, windows_only, MenuStyle::Compact, true),
        [
            "Copy",
            "Paste",
            "Rename",
            "Expand",
            "-",
            "Open in new tab",
            "Open in new window",
            "Disconnect",
            "Pin to Quick access",
            "New",
            "Properties"
        ]
    );
    assert_eq!(
        row_labels(&network, windows_only, MenuStyle::Classic, true),
        [
            "Expand",
            "-",
            "Pin to Quick access",
            "Restore previous versions",
            "Open in new tab",
            "Open in new window",
            "Disconnect",
            "-",
            "Open in Terminal",
            "-",
            "Copy",
            "Paste",
            "-",
            "Rename",
            "-",
            "New",
            "-",
            "Properties"
        ]
    );
    assert_eq!(
        row_labels(&usb, windows_only, MenuStyle::Compact, true)[3..],
        [
            "Expand",
            "-",
            "Open in new tab",
            "Open in new window",
            "Format…",
            "Eject",
            "Pin to Quick access",
            "New",
            "Properties"
        ]
    );
    assert_eq!(
        row_labels(&usb, windows_only, MenuStyle::Classic, false)[..10],
        [
            "Expand",
            "-",
            "Pin to Quick access",
            "-",
            "Open in new tab",
            "Open in new window",
            "Restore previous versions",
            "Format…",
            "Eject",
            "-"
        ]
    );
}

/// The app's own commands follow Open in Terminal, in a group of their own.
///
/// parity: SIDE-033, CMD-041
#[test]
fn the_apps_own_commands_have_a_group_of_their_own_in_a_drives_row() {
    let usb = usb_stick();
    let own = PlaceFacts {
        caching: Some(Caching::Disabled),
        disk_usage: true,
        ..PlaceFacts::default()
    };
    let with_own = row_labels(&usb, own, MenuStyle::Classic, false);
    let terminal = with_own.iter().position(|label| label == "Open in Terminal");
    assert_eq!(
        with_own[terminal.expect("a terminal") + 1..][..5],
        [
            "-",
            "Cache this folder for search",
            "Open in Disks",
            "Analyze disk usage…",
            "-"
        ]
    );
}

/// A saved share that is not connected has nothing that needs the
/// connection: no Disconnect, New, Restore previous versions or Properties.
/// Removing it from the pane stands where Windows has Disconnect, and a
/// computer has a menu of its own.
///
/// parity: SIDE-033, CMD-041
#[test]
fn a_saved_share_that_is_not_connected_offers_what_works() {
    let windows_only = PlaceFacts {
        own_commands: false,
        ..PlaceFacts::default()
    };
    let row = || TreeRow {
        expander: None,
        strip: Vec::new(),
        new: None,
    };
    let saved = PlaceMenu::Network(studio_nas_mapped_drive());
    let labels_in = |style| {
        let (entries, strip) = tree_row_menu(&saved, row(), windows_only, style).expect("a share");
        assert!(strip.is_empty());
        entries
            .into_iter()
            .map(|entry| match entry {
                MenuEntry::Item(item) => item.label,
                MenuEntry::Divider => "-".to_owned(),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        labels_in(MenuStyle::Compact),
        [
            "Open",
            "-",
            "Open in new tab",
            "Open in new window",
            "Remove saved location",
            "Pin to Quick access"
        ]
    );
    assert_eq!(
        labels_in(MenuStyle::Classic),
        [
            "Open",
            "-",
            "Pin to Quick access",
            "Open in new tab",
            "Open in new window",
            "Remove saved location",
            "-",
            "Open in Terminal"
        ]
    );
    let server = PlaceMenu::Network(studio_nas_server());
    assert!(tree_row_menu(&server, row(), windows_only, MenuStyle::Compact).is_none());
}
