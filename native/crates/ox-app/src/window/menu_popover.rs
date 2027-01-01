// SPDX-License-Identifier: AGPL-3.0-only
//! The app's drop-down and context menus: a glyph, a label and a shortcut
//! per item, in the classic or the compact style.
//!
//! Ports `openMenu` in `v2.0.0:desktop/ui/app.js` with `.menu.win10` and
//! `.menu.win11` in `v2.0.0:desktop/ui/style.css`. GTK's `PopoverMenu` hides the
//! icon of a labelled item, so the items are rows of a `GtkListBox`, which
//! also gives arrow-key movement and Enter activation. Each row runs a
//! window or application action: a disabled action, or an item disabled
//! in this menu, greys its row out, and a checked item shows the check
//! check mark in a column at its left, before its own glyph, as Windows
//! 11 draws it. The compact style (CMD-008) puts a strip of buttons, each
//! an icon with its label under it, above the list: Cut, Copy, Rename,
//! Share and Delete in the context menus, and Paste on a folder while
//! there is something to paste.
//!
//! An item with a submenu (a chevron at the far right of its row) opens it
//! beside the menu, as Windows 11's menus do: resting the pointer on the
//! row for [`SUBMENU_DELAY`] opens it, as does a click, a tap, Right or
//! Enter at once; resting on another row for as long closes it, and so
//! does the pointer staying off every menu for as long, while the menu
//! itself stays open until a click outside it or Escape. The pointer
//! heading for the open submenu, inside the triangle between where it was
//! and the submenu's near edge, does not rest on the rows it crosses
//! however slowly it moves, so it reaches the submenu across them. Its
//! first item is level with the row, and GTK flips it to the left near the
//! screen's edge; with no room on either side, it opens over the menu, as
//! Windows 11 places it.
//! The keyboard moving to another row takes over from the pointer: the
//! submenu it was about to open does not, and one open beside the row it
//! left closes. Left or Escape closes only the open submenu, the innermost one. Choosing an item
//! in a submenu closes every menu, then runs it.
//!
//! A submenu is a popup of the menu it opens from, without a pointer grab
//! of its own (`autohide` off): the menu that opened from the window keeps
//! the only grab, so the compositor sees one grabbing popup, as it does
//! for a menu without submenus, however many submenus open and close.
//! Each submenu was once a second grabbing popup nested on the first, and
//! opening Group by in the Sort menu of a Save dialog froze the KDE Plasma
//! Wayland session. Keys reach a submenu through the menu holding the
//! grab, as GTK sends them to the window's focus, which moves into the
//! submenu. A submenu closes before the menu it opens from.
//!
//! Hyprland is the exception: while a popup holds a grab, it sends the
//! pointer only to the popups that took one and to their parents, so a
//! submenu without a grab of its own never hears it, and a click on it
//! ends the grab and closes every menu without running the item (issue
//! #460). There a submenu of a menu that holds a grab takes one of its
//! own, nested on that menu's, as `xdg_popup.grab` allows. GTK's own
//! side of such a grab, which would send the pointer over the menu's rows
//! to the submenu and move the keyboard into it, is left out
//! ([`show_submenu`]), and the entering GDK makes up for it as the grab
//! begins does not count ([`MenuPopover::pointer_is_on_it`]).

mod height;
#[cfg(test)]
mod inspection;
#[cfg(test)]
pub(crate) use inspection::row_label;
#[cfg(test)]
pub(super) use inspection::CheckLook;
mod items;
mod motion;

use std::time::Duration;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};

use crate::icons::{self, Icon};
use crate::integration;

pub(super) use items::{ItemAvailability, ItemCheck, MenuAction, MenuEntry, MenuItem, MenuStyle};
#[cfg(test)]
pub(crate) use motion::Slide;
pub(crate) use motion::OPENING_MOTION;

/// The class of a row that follows a divider.
const AFTER_DIVIDER: &str = "after-divider";

/// How long the pointer rests on a row before its submenu opens, or on
/// another row before an open submenu closes: Windows' default menu show
/// delay (`SPI_GETMENUSHOWDELAY`, the `MenuShowDelay` setting), 400 ms.
pub(crate) const SUBMENU_DELAY: Duration = Duration::from_millis(400);

/// How many rows a menu builds at once. A longer menu builds the rest a
/// batch at a time when the main loop is idle, so a menu of a thousand
/// subfolders never holds up a frame, and the window keeps answering
/// while it fills.
const ROW_BATCH: usize = 100;

/// The class of a row whose submenu is open, which stays highlighted.
const SUBMENU_OPEN: &str = "submenu-open";

/// The class of a system menu's grayed first row, highlighted while the
/// keyboard is on none of the rows, as Windows highlights Restore on a
/// window that is not maximized when Alt+Space opens its menu.
pub(super) const FIRST_ROW_HIGHLIGHT: &str = "first-row-highlight";

/// A menu row's mark and submenu chevron: 16 pixels, as Windows 11 draws
/// menu icons (ui-spec.md I05; the web app's classic menus drew 15).
const ROW_GLYPH: i32 = 16;

/// The square of a menu row's icon: 18 pixels, so the app's own glyphs,
/// drawn with room around them, ink 14 to 16 pixels as Windows 11's do in
/// their 16-pixel em (measured at 1x), and the label starts 42 pixels in.
const ROW_ICON: i32 = 18;

/// The check mark a row shows when the menu opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckMark {
    /// A command, which is never checked.
    NotCheckable,
    /// A choice or toggle that is off.
    Unchecked,
    /// A choice or toggle that is on: the check mark shows in its column.
    Checked,
}

impl CheckMark {
    /// The mark of a choice or toggle that is on when `checked`.
    fn checked_if(checked: bool) -> Self {
        if checked {
            CheckMark::Checked
        } else {
            CheckMark::Unchecked
        }
    }

    /// The state screen readers announce, `None` for a command.
    fn accessible_state(self) -> Option<gtk::AccessibleTristate> {
        match self {
            CheckMark::NotCheckable => None,
            CheckMark::Unchecked => Some(gtk::AccessibleTristate::False),
            CheckMark::Checked => Some(gtk::AccessibleTristate::True),
        }
    }
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};
    use std::time::Instant;

    use gtk::glib::SourceId;

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::{MenuEntry, MenuItem, MenuStyle};

    /// Private state of [`super::MenuPopover`].
    #[derive(Debug, Default)]
    pub(crate) struct MenuPopover {
        /// The compact style's labeled buttons, above or below the list.
        pub(super) strip: OnceCell<gtk::Box>,
        /// The rows, built by `constructed`.
        pub(super) list: OnceCell<gtk::ListBox>,
        /// What the rows show, dividers included.
        pub(super) entries: RefCell<Vec<MenuEntry>>,
        /// What the strip's buttons run; the strip shows only in the
        /// compact style.
        pub(super) strip_items: RefCell<Vec<MenuItem>>,
        /// The classic or compact look.
        pub(super) style: Cell<MenuStyle>,
        /// Whether the menu is a classic right-click menu drawn as
        /// Windows 11 draws its Win32 menu (`legacy`).
        pub(super) legacy: Cell<bool>,
        /// Whether a legacy menu is drawn as Windows 10 File Explorer
        /// draws its context menu (`win10`), because Settings' Right-click
        /// menu asks for Windows 10, rather than as Windows 11's classic
        /// menu behind "Show more options".
        pub(super) windows_10: Cell<bool>,
        /// Whether a legacy menu underlines its access keys: it was
        /// opened from the keyboard.
        pub(super) keyboard_cues: Cell<bool>,
        /// Whether the menu is the window menu, drawn as Windows' system
        /// menu: 22-pixel rows, and its first item highlighted when the
        /// keyboard opens it, even while grayed.
        pub(super) system_menu: Cell<bool>,
        /// Whether the system menu highlights its grayed first row, as
        /// it does from when the keyboard opens it until the keyboard or
        /// the pointer moves to a row.
        pub(super) first_row_highlighted: Cell<bool>,
        /// Whether the keyboard was used in the menu since it opened,
        /// rather than the pointer, so a menu it opens in its place
        /// underlines its access keys too.
        pub(super) keyboard_last: Cell<bool>,
        /// Each row's access key in a legacy menu, by item index.
        pub(super) access_keys: RefCell<Vec<Option<char>>>,
        /// Whether an item was chosen, so the menu closed for it.
        pub(super) chose: Cell<bool>,
        /// The submenu open beside a row, and that row's item index.
        pub(super) submenu: RefCell<Option<(super::MenuPopover, usize)>>,
        /// While the open submenu waits for its row to be laid out before
        /// it shows, whether the keyboard opened it.
        pub(super) submenu_waits: Cell<Option<bool>>,
        /// The row the pointer rests on, and the timer that opens or closes
        /// a submenu once it has rested there for `SUBMENU_DELAY`.
        pub(super) hover: RefCell<(Option<usize>, Option<SourceId>)>,
        /// In the compact style, the timer that closes the submenu the
        /// pointer opened once the pointer has been off every menu for
        /// `SUBMENU_DELAY`.
        pub(super) away: RefCell<Option<SourceId>>,
        /// Where the pointer last was over the rows, in the menu's
        /// coordinates, to tell whether it heads for the open submenu.
        pub(super) pointer: Cell<Option<(f64, f64)>>,
        /// Whether this menu is a submenu, opened beside a row of another.
        pub(super) is_submenu: Cell<bool>,
        /// Whether GDK just closed this menu's submenu, one with a grab of
        /// its own, for a press on this menu, which it spent on that: the
        /// release left over chooses the item it is on
        /// (`choose_on_release_left_over`).
        pub(super) release_chooses: Cell<bool>,
        /// The least width and height this submenu takes, measured as it
        /// opens, to tell when GTK closed it for want of room.
        pub(super) least_size: Cell<(i32, i32)>,
        /// Whether this submenu opens over the menu's row instead of
        /// beside it, as there was no room beside it on either side.
        pub(super) over_menu: Cell<bool>,
        /// Whether the keyboard opened this submenu, so it goes into it.
        pub(super) by_keyboard: Cell<bool>,
        /// Whether the menu opens beside its button because GTK cut it
        /// short below it (height.rs).
        pub(super) beside_button: Cell<bool>,
        /// Which of the two names its opening motion took last
        /// (motion.rs).
        pub(super) opening_turn: Cell<bool>,
        /// When the menu last began to open.
        pub(super) opening_since: Cell<Option<Instant>>,
        /// Whether GTK has placed the popup since the menu began to open.
        pub(super) placed: Cell<bool>,
        /// Which way the menu slides as it opens.
        pub(super) slide: Cell<Option<super::motion::Slide>>,
        /// The timer that lets the contents count as opaque again once
        /// the menu has faded in.
        pub(super) opaque_again: RefCell<Option<SourceId>>,
        /// Whether the entries changed while the menu was hidden, so its
        /// rows still show earlier ones: they are built once, as the menu
        /// opens.
        pub(super) rows_are_stale: Cell<bool>,
        /// The idle source building the rows past the first batch, while
        /// it runs.
        pub(super) row_filler: RefCell<Option<SourceId>>,
        /// What a kept menu does once it has closed, for its current
        /// opening only ([`super::MenuPopover::after_close`]).
        pub(super) after_close: RefCell<AfterClose>,
    }

    /// What a kept menu runs as it closes.
    type CloseWork = Box<dyn FnOnce(&super::MenuPopover)>;

    /// The work a kept menu does once it has closed.
    #[derive(Default)]
    pub(crate) struct AfterClose(pub(super) Option<CloseWork>);

    impl std::fmt::Debug for AfterClose {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str(if self.0.is_some() {
                "AfterClose(set)"
            } else {
                "AfterClose(none)"
            })
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MenuPopover {
        const NAME: &'static str = "OxMenuPopover";
        type Type = super::MenuPopover;
        type ParentType = gtk::Popover;
    }

    impl ObjectImpl for MenuPopover {
        fn constructed(&self) {
            self.parent_constructed();
            let popover = self.obj();
            // No arrow, the left edges lined up and 4 pixels below the
            // button, as `openMenu` places `.menu` in app.js.
            popover.set_has_arrow(false);
            popover.set_halign(gtk::Align::Start);
            popover.set_offset(0, 4);
            popover.add_css_class("ox-menu");
            let strip = super::strip_box();
            let list = super::item_list(&popover);
            let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
            content.append(&strip);
            // A service catalogue can make a menu taller than the monitor.
            // Keep every command reachable by scrolling and keyboard focus;
            // a menu that fits on its monitor shows in full (height.rs).
            let rows = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vscrollbar_policy(gtk::PolicyType::Automatic)
                .propagate_natural_height(true)
                // The menu is as wide as its longest row, as Windows 11's
                // menus are, so a row such as Hide section "Recent files
                // and Recycle Bin" reads in full; past MOST_MENU_WIDTH a
                // row, such as a long file name, ends in an ellipsis.
                .propagate_natural_width(true)
                .max_content_width(super::MOST_MENU_WIDTH)
                .max_content_height(super::height::UNKNOWN_MONITOR_LIMIT)
                .child(&list)
                // The keyboard goes to the rows, never to the scroller
                // around them, which would draw a ring around the whole
                // list: Windows 11's menus show where the keyboard is with
                // the row's highlight alone (HOME-013, ACC-009).
                .focusable(false)
                .build();
            content.append(&rows);
            // Once shown, the menu fits the monitor its own popup is on.
            popover.connect_realize(super::MenuPopover::follow_monitor_changes);
            // It slides in from where GTK places it (motion.rs).
            popover.connect_realize(super::MenuPopover::follow_placement);
            popover.connect_map(super::MenuPopover::refit_if_shown);
            popover.set_child(Some(&content));
            self.strip.set(strip).expect("constructed runs once per object");
            self.list.set(list).expect("constructed runs once per object");
            popover.set_style(MenuStyle::Classic);
            // The keyboard starts on the first item that can be chosen
            // once the popover is mapped: before that it cannot take focus.
            // A submenu gets the keyboard from the row that opened it,
            // and only when the keyboard opened it.
            popover.connect_show(|popover| {
                // GTK moves the keyboard into a menu that holds the
                // pointer (autohide) itself; a top-level menu without that
                // grab, as the command bar's (command_bar/menu_group.rs),
                // takes it here, once GTK is done showing it.
                if !popover.is_autohide() && !popover.imp().is_submenu.get() && popover.is_mapped() {
                    popover.focus_first_item();
                }
            });
            popover.connect_map(|popover| {
                if !popover.imp().is_submenu.get() {
                    popover.focus_first_item();
                    // A menu made for one opening, as a place's or a Home
                    // tile's, is mapped before GTK has given its new popup
                    // the keyboard, which then went to the first thing that
                    // takes it: the scroller around the rows, with a ring
                    // around the whole list. The first row takes it again
                    // once GTK is done, unless a row has it already.
                    let menu = popover.downgrade();
                    glib::idle_add_local_once(move || {
                        if let Some(menu) = menu.upgrade() {
                            if menu.is_mapped() && !menu.a_row_has_the_keyboard() && !menu.list().has_focus()
                            {
                                menu.focus_first_item();
                            }
                        }
                    });
                }
            });
            popover.connect_closed(super::MenuPopover::forget_hover);
            popover.connect_closed(super::MenuPopover::clear_first_row_highlight);
            // Run last of the handlers above, once the menu has let go of
            // the pointer.
            crate::tooltip_guard::release_tooltip_on_close(&*popover);
        }

        fn dispose(&self) {
            self.obj().stop_filling_rows();
            self.obj().forget_hover();
            self.obj().close_submenu();
        }
    }

    impl WidgetImpl for MenuPopover {
        fn show(&self) {
            // A kept menu opens afresh: nothing chosen yet.
            self.chose.set(false);
            self.obj().forget_last_window_size();
            // Check marks follow the actions' state when the menu opens, so
            // the rows are built now, before GTK places the menu, which
            // then places it at its full size.
            self.obj().redraw();
            self.obj().open_below_button_again();
            self.obj().fit_to_monitor();
            // The strip where it goes for a menu opening downward; GTK's
            // placement moves it if the menu opens upward (motion.rs).
            self.obj().place_strip_for(false);
            // It fades and slides in, as Windows 11's menus open.
            self.obj().start_opening_motion();
            #[expect(
                deprecated,
                reason = "gtk-rs names the show vfunc after gtk_widget_show; the vfunc stays"
            )]
            self.parent_show();
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let (least, natural, least_baseline, natural_baseline) =
                self.parent_measure(orientation, for_size);
            // GTK 4.24 lets a popup narrower than the room beside its
            // anchor only when it can be narrower than it asks to be; one
            // that cannot is placed at its full width beside its row and
            // runs off the monitor, where GTK 4.14 to 4.20 cut it to the
            // room left and then closed it (`gtk_popover_present`). A
            // submenu that can be a pixel narrower is cut to the room again
            // on every version, so GTK closes it when it has none and it
            // opens over the menu (`MenuPopover::open_submenu`).
            if self.is_submenu.get()
                && orientation == gtk::Orientation::Horizontal
                && least == natural
                && least > 0
            {
                return (least - 1, natural, least_baseline, natural_baseline);
            }
            (least, natural, least_baseline, natural_baseline)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            // A submenu opened before the menu laid its rows out, as Right
            // can just after the menu opens, shows beside its row once it
            // has; one already shown follows its row.
            self.obj().point_submenu_at_its_row();
        }

        fn unmap(&self) {
            // A submenu leaves the screen before the menu it opens from,
            // so no popup outlives its parent.
            self.obj().forget_hover();
            self.obj().close_submenu();
            self.release_chooses.set(false);
            self.parent_unmap();
        }
    }

    impl PopoverImpl for MenuPopover {}
}

glib::wrapper! {
    /// A drop-down menu of [`MenuEntry`] rows.
    pub(crate) struct MenuPopover(ObjectSubclass<imp::MenuPopover>)
        @extends gtk::Popover, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget,
            gtk::Native, gtk::ShortcutManager;
}

/// The row of labeled buttons of the compact style (`.context-strip`):
/// one fixed width each, packed from the left with the rest of the row
/// empty, as Windows 11 draws them (reference/ref-34), whatever their
/// number; the width is the skin's (`dialogs.css`).
fn strip_box() -> gtk::Box {
    let strip = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .homogeneous(false)
        .css_classes(["context-strip"])
        .accessible_role(gtk::AccessibleRole::Group)
        .build();
    strip.update_property(&[gtk::accessible::Property::Label(&ox_core::i18n::gettext(
        "File actions",
    ))]);
    strip
}

/// The list of rows of `popover`.
/// The widest a menu's rows grow to fit their text, in pixels; a longer
/// row ends in an ellipsis.
const MOST_MENU_WIDTH: i32 = 560;

fn item_list(popover: &MenuPopover) -> gtk::ListBox {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .activate_on_single_click(true)
        .accessible_role(gtk::AccessibleRole::Menu)
        .build();
    // A divider is the header of the row after it, so the keyboard never
    // lands on it. GTK clears the headers of a list without a header
    // function, so rows only carry a class.
    list.set_header_func(|row, _| {
        let divider = row
            .has_css_class(AFTER_DIVIDER)
            .then(|| gtk::Separator::new(gtk::Orientation::Horizontal));
        row.set_header(divider.as_ref());
    });
    list.connect_row_activated(glib::clone!(
        #[weak]
        popover,
        move |_, row| popover.choose_row(row.index())
    ));
    choose_on_release_left_over(popover);
    follow_hover(popover, &list);
    follow_the_keyboard(popover, &list);
    follow_access_keys(popover, &list);
    open_submenus_by_keyboard(popover, &list);
    // Up on the first item and Down on the last wrap around, as `openMenu`
    // moves between enabled items.
    list.connect_keynav_failed(glib::clone!(
        #[weak]
        popover,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |list, direction| {
            popover.clear_first_row_highlight();
            let wrapped_to = match direction {
                gtk::DirectionType::Down => first_enabled_row(list),
                gtk::DirectionType::Up => last_enabled_row(list),
                _ => None,
            };
            match wrapped_to {
                Some(row) => {
                    row.grab_focus();
                    glib::Propagation::Stop
                }
                None => glib::Propagation::Proceed,
            }
        }
    ));
    list
}

/// GDK spends a press on a menu beside its open submenu with a grab of its
/// own (on Hyprland) on closing that submenu; the primary button's release
/// left over then runs the row or strip button it is on, as Windows runs
/// the item clicked beside an open submenu. Any press the menu hears first
/// ends that.
fn choose_on_release_left_over(popover: &MenuPopover) {
    let click = gtk::GestureClick::new();
    click.set_button(0);
    click.connect_pressed(glib::clone!(
        #[weak]
        popover,
        move |_, _, _, _| popover.imp().release_chooses.set(false)
    ));
    click.connect_unpaired_release(glib::clone!(
        #[weak]
        popover,
        move |_, x, y, button, _| {
            if !popover.imp().release_chooses.replace(false) || button != gdk::BUTTON_PRIMARY {
                return;
            }
            // A greyed-out button or row is not picked.
            let Some(picked) = popover.pick(x, y, gtk::PickFlags::DEFAULT) else {
                return;
            };
            let button = picked
                .ancestor(gtk::Button::static_type())
                .and_downcast::<gtk::Button>();
            if let Some(button) = button.filter(|button| button.is_ancestor(popover.strip())) {
                button.emit_clicked();
                return;
            }
            let row = picked
                .ancestor(gtk::ListBoxRow::static_type())
                .and_downcast::<gtk::ListBoxRow>();
            if let Some(row) = row.filter(|row| row.parent().as_ref() == Some(popover.list().upcast_ref())) {
                popover.choose_row(row.index());
            }
        }
    ));
    popover.add_controller(click);
}

/// Opens a row's submenu once the pointer rests on it, and closes an open
/// submenu once it rests on another row. A submenu has no grab of its own,
/// so each menu hears the pointer over its own rows.
fn follow_hover(popover: &MenuPopover, list: &gtk::ListBox) {
    let rest_at = glib::clone!(
        #[weak]
        popover,
        move |x: f64, y: f64| {
            let list = popover.list();
            #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
            let row = list.row_at_y(y as i32);
            #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
            let point = list
                .compute_point(&popover, &gtk::graphene::Point::new(x as f32, y as f32))
                .map(|point| (f64::from(point.x()), f64::from(point.y())));
            popover.pointer_moved(row.and_then(|row| usize::try_from(row.index()).ok()), point);
        }
    );
    let motion = gtk::EventControllerMotion::new();
    let on_enter = rest_at.clone();
    motion.connect_enter(glib::clone!(
        #[weak]
        popover,
        move |_, x, y| {
            if !popover.pointer_is_on_it() {
                popover.forget_made_up_hover();
                return;
            }
            // The pointer reached this submenu: the menu it opens from
            // keeps it open, whatever rows the pointer crossed on its way.
            if let Some(parent) = popover.parent_menu() {
                parent.keep_submenu_open();
            }
            popover.pointer_came_back();
            on_enter(x, y);
        }
    ));
    motion.connect_motion(glib::clone!(
        #[weak]
        popover,
        move |_, x, y| {
            if popover.grabs_as_submenu() {
                if !popover.pointer_is_on_it() {
                    return;
                }
                // GTK took the entering GDK made up for the pointer's, so
                // the pointer really coming onto the submenu sends no
                // enter, only motion, and the row it took for hovered
                // shows no hover (`forget_made_up_hover`).
                if let Some(parent) = popover.parent_menu() {
                    parent.keep_submenu_open();
                }
                #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
                let row = popover.list().row_at_y(y as i32);
                if let Some(row) = row {
                    row.set_state_flags(gtk::StateFlags::PRELIGHT, false);
                }
            }
            popover.pointer_came_back();
            popover.clear_first_row_highlight();
            rest_at(x, y);
        }
    ));
    motion.connect_leave(glib::clone!(
        #[weak]
        popover,
        move |_| {
            // GTK makes up a motion event for the window when something
            // in it changed, as while a menu opens, at the pointer's place
            // on the window; a menu without a pointer grab of its own, as
            // the command bar's, then hears the pointer leave though it
            // never moved off its rows, which would keep a submenu from
            // opening on hover (gdk_surface_ensure_motion, GTK 4.14).
            if !popover.pointer_is_over_rows() {
                popover.pointer_moved(None, None);
                popover.pointer_left();
            }
        }
    ));
    list.add_controller(motion);
}

/// A legacy menu's access keys: a letter (with Alt or without) chooses
/// the row it is underlined in, or opens its submenu with the keyboard in
/// it, as Windows' Win32 menus do; a letter that several rows share moves
/// the keyboard to the next of them instead. The menu also notes whether
/// the keyboard or the pointer was used last
/// ([`MenuPopover::keyboard_used_last`]).
fn follow_access_keys(popover: &MenuPopover, list: &gtk::ListBox) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        popover,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, modifiers| {
            popover.imp().keyboard_last.set(true);
            let plain = !modifiers.intersects(
                gdk::ModifierType::CONTROL_MASK
                    | gdk::ModifierType::SUPER_MASK
                    | gdk::ModifierType::META_MASK,
            );
            match key.to_unicode().filter(|_| plain && popover.imp().legacy.get()) {
                Some(letter) if letter.is_alphanumeric() => {
                    if popover.press_access_key(letter) {
                        glib::Propagation::Stop
                    } else {
                        glib::Propagation::Proceed
                    }
                }
                _ => glib::Propagation::Proceed,
            }
        }
    ));
    list.add_controller(keys);
    let press = gtk::GestureClick::new();
    press.set_button(0);
    press.set_propagation_phase(gtk::PropagationPhase::Capture);
    press.connect_pressed(glib::clone!(
        #[weak]
        popover,
        move |gesture, _, _, _| {
            gesture.set_state(gtk::EventSequenceState::Denied);
            popover.imp().keyboard_last.set(false);
        }
    ));
    list.add_controller(press);
}

/// The keyboard moving between rows, with the arrow keys, Home, End or
/// Page Up and Down, takes over from the pointer, as in Windows: a submenu
/// waiting for the pointer to rest no longer opens or closes, and one open
/// beside the row the keyboard left closes. Runs after the list has moved
/// the focus, wrapping around included.
fn follow_the_keyboard(popover: &MenuPopover, list: &gtk::ListBox) {
    list.connect_local(
        "move-cursor",
        true,
        glib::clone!(
            #[weak]
            popover,
            #[upgrade_or]
            None,
            move |_| {
                popover.keyboard_moved();
                None
            }
        ),
    );
}

/// Right, Enter and Space open the focused row's submenu with the keyboard
/// on its first item; Left or Escape closes the submenu open beside the
/// menu, or else the submenu the keyboard is in, and goes back to its row.
fn open_submenus_by_keyboard(popover: &MenuPopover, list: &gtk::ListBox) {
    let keys = gtk::EventControllerKey::new();
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        popover,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| match key {
            gdk::Key::Right
            | gdk::Key::KP_Right
            | gdk::Key::Return
            | gdk::Key::KP_Enter
            | gdk::Key::ISO_Enter
            | gdk::Key::space
            | gdk::Key::KP_Space => {
                let focused = popover.list().focus_child().and_downcast::<gtk::ListBoxRow>();
                let opens = focused
                    .and_then(|row| usize::try_from(row.index()).ok())
                    .filter(|index| popover.opens_submenu(*index));
                match opens {
                    Some(index) => {
                        popover.open_submenu(index, true);
                        glib::Propagation::Stop
                    }
                    None => glib::Propagation::Proceed,
                }
            }
            gdk::Key::Left | gdk::Key::KP_Left | gdk::Key::Escape => {
                // A submenu the pointer opened leaves the keyboard here:
                // the key closes the innermost one open from this menu,
                // not this menu. Otherwise it closes this menu if it is a
                // submenu, and a menu that opened from the window is GTK's
                // to close on Escape.
                let closes = if popover.open_submenu_menu().is_some() {
                    let mut deepest = popover.clone();
                    while let Some(inner) = deepest
                        .open_submenu_menu()
                        .filter(|inner| inner.open_submenu_menu().is_some())
                    {
                        deepest = inner;
                    }
                    Some(deepest)
                } else {
                    popover.parent_menu()
                };
                match closes {
                    Some(menu) => {
                        menu.close_submenu_to_its_row();
                        glib::Propagation::Stop
                    }
                    None => glib::Propagation::Proceed,
                }
            }
            _ => glib::Propagation::Proceed,
        }
    ));
    list.add_controller(keys);
}

/// The rows of `list` a user can choose, in order.
fn enabled_rows(list: &gtk::ListBox) -> impl DoubleEndedIterator<Item = gtk::ListBoxRow> {
    let rows: Vec<gtk::ListBoxRow> = super::widget_tree::children(list)
        .filter_map(|child| child.downcast::<gtk::ListBoxRow>().ok())
        .filter(WidgetExt::is_sensitive)
        .collect();
    rows.into_iter()
}

/// The first row of `list` a user can choose.
fn first_enabled_row(list: &gtk::ListBox) -> Option<gtk::ListBoxRow> {
    enabled_rows(list).next()
}

/// The last row of `list` a user can choose.
fn last_enabled_row(list: &gtk::ListBox) -> Option<gtk::ListBoxRow> {
    enabled_rows(list).next_back()
}

impl MenuPopover {
    /// A menu showing `entries`.
    pub(super) fn new(entries: Vec<MenuEntry>) -> Self {
        let popover: Self = glib::Object::new();
        popover.set_entries(entries);
        popover
    }

    /// A submenu showing `entries` in `style`, to open beside a row of
    /// another menu: to its right, its first item level with the row, or
    /// to its left where there is no room on the right. It takes no
    /// pointer grab: the menu it opens from holds the only one.
    fn new_submenu(entries: Vec<MenuEntry>, style: MenuStyle, parent: &MenuPopover) -> Self {
        let menu: Self = glib::Object::new();
        menu.imp().is_submenu.set(true);
        menu.set_legacy_look(parent.imp().legacy.get(), parent.imp().keyboard_cues.get());
        menu.set_windows_10_look(parent.imp().windows_10.get());
        // On Hyprland, a grab of its own beside the one of the menu it
        // opens from, so the pointer reaches it (see the module's notes).
        menu.set_autohide(parent.is_autohide() && pointer_reaches_only_grabbing_popups(&parent.display()));
        menu.set_position(gtk::PositionType::Right);
        menu.set_valign(gtk::Align::Start);
        // Up by the menu's border and padding, and a compact row's margin,
        // so the first item's top is level with the row's.
        // Windows 10's menu has 4px above its first row inside the border.
        let inset = match style {
            _ if parent.imp().windows_10.get() => 5,
            _ if parent.imp().legacy.get() => 4,
            MenuStyle::Classic => 4,
            MenuStyle::Compact => 5,
        };
        menu.set_offset(0, -inset);
        menu.add_css_class("submenu");
        menu.set_style(style);
        menu.set_entries(entries);
        menu
    }

    /// Whether the menu has the classic look.
    pub(super) fn is_classic(&self) -> bool {
        self.imp().style.get() == MenuStyle::Classic
    }

    /// Draws the menu as Windows 11 draws its classic right-click menu, a
    /// Win32 menu, when `legacy`: compact rows, square corners, access keys
    /// (resources/skin/menus.css). With `keyboard_cues`, as when the
    /// keyboard opened it, the access keys are underlined; they work
    /// either way. Set before the entries, which it draws.
    pub(super) fn set_legacy_look(&self, legacy: bool, keyboard_cues: bool) {
        self.imp().legacy.set(legacy);
        self.imp().keyboard_cues.set(legacy && keyboard_cues);
        self.imp().keyboard_last.set(keyboard_cues);
        if legacy {
            self.add_css_class("legacy");
        } else {
            self.remove_css_class("legacy");
            self.set_windows_10_look(false);
        }
    }

    /// Draws a legacy menu as Windows 10 File Explorer draws its context
    /// menu (`win10`, resources/skin/menus.css): its colours, 22-pixel
    /// rows, separators and drop shadow, in place of Windows 11's classic
    /// menu. Only the Windows 10 choice of Settings' Right-click menu asks
    /// for it; "Show more options" and Shift+right-click under Windows 11
    /// keep Windows 11's look. Its submenus take it too.
    pub(super) fn set_windows_10_look(&self, windows_10: bool) {
        let windows_10 = windows_10 && self.imp().legacy.get();
        self.imp().windows_10.set(windows_10);
        if windows_10 {
            self.add_css_class("win10");
        } else {
            self.remove_css_class("win10");
        }
    }

    /// Whether the keyboard, not the pointer, was used last in the menu,
    /// or opened it: a menu opening in its place, such as the classic menu
    /// from "Show more options", then underlines its access keys.
    pub(super) fn keyboard_used_last(&self) -> bool {
        self.imp().keyboard_last.get()
    }

    /// Draws the menu as Windows' system menu, the window menu of a
    /// title bar: 22-pixel rows (src/theme/fonts.rs), and, opened from the
    /// keyboard, its first item highlighted even while it is grayed, the
    /// keyboard going to the next item on Down. Set before the entries.
    pub(super) fn set_system_menu(&self, system_menu: bool) {
        self.imp().system_menu.set(system_menu);
        if system_menu {
            self.add_css_class("system-menu");
        } else {
            self.remove_css_class("system-menu");
        }
    }

    /// Stops highlighting a grayed first row, once the keyboard or the
    /// pointer is on a row.
    fn clear_first_row_highlight(&self) {
        self.imp().first_row_highlighted.set(false);
        if let Some(first) = self.list().row_at_index(0) {
            first.remove_css_class(FIRST_ROW_HIGHLIGHT);
        }
    }

    /// Replaces the menu's entries.
    pub(super) fn set_entries(&self, entries: Vec<MenuEntry>) {
        self.imp().entries.replace(entries);
        self.entries_changed();
    }

    /// Builds the rows of a menu on screen again. Those of a hidden menu
    /// wait until it opens, when they are built anyway: a context menu is
    /// given its entries, its style and its strip before it opens, and a
    /// window makes menus that may never open.
    fn entries_changed(&self) {
        if self.is_visible() {
            self.redraw_keeping_the_keyboard();
        } else {
            self.imp().rows_are_stale.set(true);
        }
    }

    /// Builds the rows of a hidden menu whose entries changed, for what
    /// reads its rows without opening it.
    fn build_stale_rows(&self) {
        if self.imp().rows_are_stale.get() {
            self.redraw();
        }
    }

    /// Shows the menu in `style`, with `strip_items` as the compact
    /// style's icon buttons (the classic style lists them as rows).
    pub(super) fn set_style_and_strip(&self, style: MenuStyle, strip_items: Vec<MenuItem>) {
        self.imp().strip_items.replace(strip_items);
        self.set_style(style);
        self.entries_changed();
    }

    /// Rebuilds the rows of a menu that may be open, as when the New
    /// menu's templates are read again just after it opened. Removing
    /// the row the keyboard is on leaves the window's keyboard nowhere
    /// in the menu, and an open menu gets no new `show` or `map` to take
    /// it again, so it takes it back here: on the row at the same place,
    /// else the first item that can be chosen.
    fn redraw_keeping_the_keyboard(&self) {
        let focus = self.root().and_then(|root| root.focus());
        let had_keyboard = self.is_mapped() && focus.as_ref().is_some_and(|focus| focus.is_ancestor(self));
        let place = focus
            .and_then(|focus| focus.ancestor(gtk::ListBoxRow::static_type()))
            .and_downcast::<gtk::ListBoxRow>()
            .filter(|row| row.parent().as_ref() == Some(self.list().upcast_ref()))
            .map(|row| row.index());
        self.redraw();
        if !had_keyboard {
            return;
        }
        let same_place = place
            .and_then(|index| self.list().row_at_index(index))
            .filter(WidgetExt::is_sensitive);
        match same_place {
            Some(row) => {
                row.grab_focus();
            }
            None => self.focus_first_item(),
        }
    }

    /// Scrolls the rows as GTK's scrolled window does for `scroll`, a
    /// wheel or touchpad scroll over the menu that GTK sent to the window
    /// under it (`command_bar/menu_group.rs`): a wheel notch moves them
    /// by the page's height to the power of 2/3, a touchpad by its
    /// pixels.
    pub(super) fn scroll_rows_for(&self, scroll: &gdk::ScrollEvent) {
        let Some(rows) = self
            .list()
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_downcast::<gtk::ScrolledWindow>()
        else {
            return;
        };
        let adjustment = rows.vadjustment();
        let notch = adjustment.page_size().powf(2.0 / 3.0);
        let delta = match scroll.direction() {
            gdk::ScrollDirection::Up => -notch,
            gdk::ScrollDirection::Down => notch,
            gdk::ScrollDirection::Smooth => {
                let (_, dy) = scroll.deltas();
                if scroll.unit() == gdk::ScrollUnit::Surface {
                    dy
                } else {
                    dy * notch
                }
            }
            _ => 0.0,
        };
        let last = (adjustment.upper() - adjustment.page_size()).max(adjustment.lower());
        adjustment.set_value((adjustment.value() + delta).clamp(adjustment.lower(), last));
    }

    /// Draws the menu in `style` and names it for screen readers.
    fn set_style(&self, style: MenuStyle) {
        let previous = self.imp().style.replace(style);
        self.remove_css_class(previous.css_class());
        self.add_css_class(style.css_class());
        self.update_property(&[gtk::accessible::Property::Label(style.accessible_name())]);
    }

    /// Calls `on_middle_click` with the index of a row middle-clicked and
    /// the modifiers held, after closing the menu, so a history menu can
    /// open its entry in a new tab (NAV-007).
    pub(super) fn connect_row_middle_click(
        &self,
        on_middle_click: impl Fn(usize, gdk::ModifierType) + 'static,
    ) {
        self.list()
            .add_controller(super::gestures::middle_click(glib::clone!(
                #[weak(rename_to = popover)]
                self,
                move |gesture, _, y| {
                    #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
                    let row = popover.list().row_at_y(y as i32);
                    let Some(index) = row.and_then(|row| usize::try_from(row.index()).ok()) else {
                        return;
                    };
                    popover.popdown();
                    on_middle_click(index, gesture.current_event_state());
                }
            )));
    }

    /// The rows' list, which a drag's drop target watches.
    pub(super) fn row_list(&self) -> gtk::ListBox {
        self.build_stale_rows();
        self.list().clone()
    }

    /// The item of the row at `y` in the rows' list.
    pub(super) fn item_at(&self, y: f64) -> Option<MenuItem> {
        #[expect(clippy::cast_possible_truncation, reason = "pointer positions are small")]
        let row = self.list().row_at_y(y as i32)?;
        self.item(row.index())
    }

    /// Marks the row of the item whose target is `target` with
    /// `css_class`, and no other row.
    pub(super) fn mark_row(&self, target: Option<&glib::Variant>, css_class: &str) {
        for (index, item) in self.items().into_iter().enumerate() {
            let Some(row) = i32::try_from(index)
                .ok()
                .and_then(|index| self.list().row_at_index(index))
            else {
                continue;
            };
            if target.is_some() && item.target.as_ref() == target {
                row.add_css_class(css_class);
            } else {
                row.remove_css_class(css_class);
            }
        }
    }

    /// The entries, dividers included, as the menu shows them now.
    pub(in crate::window) fn entries(&self) -> Vec<MenuEntry> {
        self.imp().entries.borrow().clone()
    }

    /// The items, one per row, without the dividers.
    pub(in crate::window) fn items(&self) -> Vec<MenuItem> {
        items_of(&self.imp().entries.borrow()).cloned().collect()
    }

    /// The item of the row at `index`.
    fn item(&self, index: i32) -> Option<MenuItem> {
        self.items().into_iter().nth(usize::try_from(index).ok()?)
    }

    fn list(&self) -> &gtk::ListBox {
        self.imp().list.get().expect("constructed builds the list")
    }

    fn strip(&self) -> &gtk::Box {
        self.imp().strip.get().expect("constructed builds the strip")
    }

    /// Moves the keyboard to the first item that can be chosen.
    /// Whether one of the menu's rows has the keyboard.
    fn a_row_has_the_keyboard(&self) -> bool {
        let list = self.list().clone();
        let focus = self
            .root()
            .and_downcast::<gtk::Window>()
            .and_then(|window| GtkWindowExt::focus(&window));
        focus.is_some_and(|focus| focus.is::<gtk::ListBoxRow>() && focus.is_ancestor(&list))
    }

    fn focus_first_item(&self) {
        let list = self.list();
        // A system menu opened from the keyboard highlights its first item
        // even while it is grayed, with the keyboard on the list, so Down
        // goes to the first item that can be chosen (`keynav-failed`).
        let grayed_first = list
            .row_at_index(0)
            .filter(|row| !row.is_sensitive())
            .filter(|_| self.imp().system_menu.get() && self.imp().keyboard_cues.get());
        if let Some(first) = grayed_first {
            self.imp().first_row_highlighted.set(true);
            first.add_css_class(FIRST_ROW_HIGHLIGHT);
            list.grab_focus();
            return;
        }
        if let Some(row) = first_enabled_row(list) {
            row.grab_focus();
        }
    }

    /// Rebuilds the strip and the rows, reading each action's state for
    /// its check mark and whether it is enabled.
    fn redraw(&self) {
        self.imp().rows_are_stale.set(false);
        // A submenu opens from a row, which is about to go.
        self.close_submenu();
        self.stop_filling_rows();
        self.redraw_strip();
        self.list().remove_all();
        let mut after_divider = false;
        let entries = self.imp().entries.borrow().clone();
        // A menu with a choice or toggle keeps a column for the marks, as
        // Windows 11 does, so every glyph lines up.
        let marks = if items_of(&entries).any(|item| item.check != ItemCheck::Plain) {
            MarkColumn::Shown
        } else {
            MarkColumn::None
        };
        // A row without a glyph keeps the glyph's column empty where other
        // rows have one, as Windows' classic menu lines up text-only rows
        // with those that show an icon.
        let glyphs = if items_of(&entries).any(shows_a_glyph) {
            GlyphColumn::Shown
        } else {
            GlyphColumn::None
        };
        let more_options_key = self.shift_f10_opens_classic_menu().then_some(SHIFT_F10_TEXT);
        let legacy = self.imp().legacy.get();
        let keys = if legacy {
            access_keys(items_of(&entries).map(|item| (item.label.as_str(), item.access_key_at)))
        } else {
            Vec::new()
        };
        self.imp()
            .access_keys
            .replace(keys.iter().map(|key| key.map(|(_, key)| key)).collect());
        let mut keys = keys.into_iter();
        let mut rows = Vec::new();
        for entry in &entries {
            let MenuEntry::Item(item) = entry else {
                after_divider = true;
                continue;
            };
            let look = RowLook {
                legacy,
                submenu: self.imp().is_submenu.get(),
                access_key: keys
                    .next()
                    .flatten()
                    .map(|(at, _)| at)
                    .filter(|_| self.imp().keyboard_cues.get()),
            };
            rows.push((with_more_options_key(item, more_options_key), after_divider, look));
            after_divider = false;
        }
        let mut rows = rows.into_iter();
        self.append_rows(rows.by_ref().take(ROW_BATCH), marks, glyphs);
        if rows.len() > 0 {
            self.fill_rows_later(rows, marks, glyphs);
        }
        // The rows were drawn again, as when an action's state changed:
        // the grayed first row stays highlighted.
        if self.imp().first_row_highlighted.get() {
            match self.list().row_at_index(0).filter(|row| !row.is_sensitive()) {
                Some(first) => first.add_css_class(FIRST_ROW_HIGHLIGHT),
                None => self.imp().first_row_highlighted.set(false),
            }
        }
        self.refit_if_shown();
    }

    /// Appends a row per item of `rows`, each with whether a divider comes
    /// before it.
    fn append_rows(
        &self,
        rows: impl Iterator<Item = (MenuItem, bool, RowLook)>,
        marks: MarkColumn,
        glyphs: GlyphColumn,
    ) {
        let list = self.list();
        for (item, after_divider, look) in rows {
            let can_choose = self.can_choose(&item);
            let row = item_row(&item, self.check_mark(&item), marks, glyphs, look);
            row.set_sensitive(can_choose);
            describe_unavailable_row(self, &row, &item, can_choose);
            if after_divider {
                row.add_css_class(AFTER_DIVIDER);
            }
            list.append(&row);
        }
    }

    /// Builds the remaining `rows` a batch at a time while the main loop
    /// is idle, after the frames GTK has to draw.
    fn fill_rows_later(
        &self,
        mut rows: std::vec::IntoIter<(MenuItem, bool, RowLook)>,
        marks: MarkColumn,
        glyphs: GlyphColumn,
    ) {
        let menu = self.downgrade();
        let source = glib::idle_add_local(move || {
            let Some(menu) = menu.upgrade() else {
                return glib::ControlFlow::Break;
            };
            menu.append_rows(rows.by_ref().take(ROW_BATCH), marks, glyphs);
            menu.refit_if_shown();
            if rows.len() > 0 {
                return glib::ControlFlow::Continue;
            }
            // Finished: the source ends itself, so it is not removed.
            menu.imp().row_filler.take();
            glib::ControlFlow::Break
        });
        self.imp().row_filler.replace(Some(source));
    }

    /// Stops building rows a batch at a time, as when the rows are built
    /// again.
    fn stop_filling_rows(&self) {
        if let Some(source) = self.imp().row_filler.take() {
            source.remove();
        }
    }

    /// Whether every row is built, for tests.
    #[cfg(test)]
    pub(crate) fn has_every_row(&self) -> bool {
        self.imp().row_filler.borrow().is_none()
    }

    /// Whether Shift+F10 opens the classic menu in the window the menu is
    /// in: the Settings choice "Shift+F10 opens the classic menu". The rows
    /// are drawn again each time the menu shows, inside its window.
    fn shift_f10_opens_classic_menu(&self) -> bool {
        self.root()
            .and_downcast::<super::BrowserWindow>()
            .is_some_and(|window| window.context().settings_data().preferences.shift_f10_classic)
    }

    /// Fills the strip with a button per strip item, in the compact style
    /// only.
    fn redraw_strip(&self) {
        let strip = self.strip();
        while let Some(child) = strip.first_child() {
            strip.remove(&child);
        }
        // A submenu shows its own items only.
        let shows_strip = self.imp().style.get() == MenuStyle::Compact && !self.imp().is_submenu.get();
        let items = self.imp().strip_items.borrow();
        let shown: Vec<&MenuItem> = items
            .iter()
            .filter(|item| {
                item.availability != ItemAvailability::ShownWhileEnabled
                    || item.action.is_enabled(self.upcast_ref())
            })
            .collect();
        // No strip at all when none of its buttons shows, as Windows 11's
        // blank-space menu has none while there is nothing to paste.
        strip.set_visible(shows_strip && !shown.is_empty());
        if !shows_strip {
            return;
        }
        for item in shown {
            strip.append(&self.strip_button(item));
        }
    }

    /// Where Settings puts the strip ("Buttons in the right-click menu"): the
    /// pointer's side unless the window's settings say otherwise.
    fn strip_position(&self) -> ox_core::settings::StripPosition {
        self.root()
            .and_downcast::<crate::window::BrowserWindow>()
            .map(|window| window.context().settings_data().preferences.strip_position)
            .unwrap_or_default()
    }

    /// Puts the strip where Settings asks for a menu that opened upward
    /// (`opened_upward`) or downward.
    pub(super) fn place_strip_for(&self, opened_upward: bool) {
        self.place_strip(self.strip_position().at_bottom(opened_upward));
    }

    /// Puts the strip at the bottom of the menu, `at_bottom` when it opened
    /// above the pointer, or at its top, as Windows 11 keeps it on the side
    /// nearest the pointer.
    pub(super) fn place_strip(&self, at_bottom: bool) {
        let strip = self.strip();
        let Some(content) = strip.parent().and_downcast::<gtk::Box>() else {
            return;
        };
        if at_bottom {
            if content.last_child().as_ref() != Some(strip.upcast_ref()) {
                content.reorder_child_after(strip, content.last_child().as_ref());
            }
            strip.add_css_class("at-bottom");
        } else {
            if content.first_child().as_ref() != Some(strip.upcast_ref()) {
                content.reorder_child_after(strip, None::<&gtk::Widget>);
            }
            strip.remove_css_class("at-bottom");
        }
    }

    /// Whether the strip sits at the bottom of the menu, for tests.
    #[cfg(test)]
    pub(crate) fn strip_at_bottom(&self) -> bool {
        self.strip().has_css_class("at-bottom")
    }

    /// A button of the strip: its icon with its label under it, as
    /// Windows 11 draws Cut, Copy, Rename, Share and Delete.
    fn strip_button(&self, item: &MenuItem) -> gtk::Button {
        let can_choose = self.can_choose(item);
        let face = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        face.append(&icons::accented_image_at(
            item.glyph,
            ROW_ICON,
            explorer_spot(item),
        ));
        let label = gtk::Label::builder()
            .label(&item.label)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(9)
            .css_classes(["strip-label"])
            .build();
        face.append(&label);
        let button = gtk::Button::builder()
            .child(&face)
            .tooltip_text(item_tooltip(item))
            .sensitive(can_choose)
            .build();
        button.update_property(&[gtk::accessible::Property::Label(&item.label)]);
        explain_availability(self, button.upcast_ref(), item, can_choose);
        let item = item.clone();
        button.connect_clicked(glib::clone!(
            #[weak(rename_to = popover)]
            self,
            move |_| popover.choose(&item)
        ));
        button
    }

    /// True when `item` can be chosen now: it is not disabled in this menu
    /// and its action is enabled.
    fn can_choose(&self, item: &MenuItem) -> bool {
        item.availability != ItemAvailability::Disabled && item.action.is_enabled(self.upcast_ref())
    }

    /// Runs the item of the row at `index`, or opens its submenu.
    fn choose_row(&self, index: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        // The release left over from a press GDK spent
        // (`choose_on_release_left_over`)
        // reaches a greyed-out row too.
        if let Some(item) = self
            .items()
            .into_iter()
            .nth(index)
            .filter(|item| self.can_choose(item))
        {
            self.choose(&item);
        }
    }

    /// Closes the menu, then runs `item`'s action, as `closeMenu()` before
    /// `it.fn()` in app.js, so an item may open another menu here. An item
    /// with a submenu opens it instead. In a submenu, every menu closes.
    fn choose(&self, item: &MenuItem) {
        if !item.submenu.is_empty() {
            if let Some(index) = self.items().iter().position(|shown| shown == item) {
                self.open_submenu(index, false);
            }
            return;
        }
        // The first menu runs the action: it hangs from the window, and its
        // submenus close with it.
        let first = self.root_menu();
        first.imp().chose.set(true);
        first.popdown();
        // GTK fails only when no ancestor has the action. Every browser
        // window and the application register them all, so that is a menu
        // outside a window, which has nothing to run.
        let _ = first.activate_action(&item.action.detailed_name(), item.target.as_ref());
    }

    /// Whether the menu closed because an item of it, or of one of its
    /// submenus, was chosen.
    pub(super) fn chose_an_item(&self) -> bool {
        self.imp().chose.get()
    }

    /// The menu `owner` keeps under `name`, made and parented to it the
    /// first time, then shown again each time, as the file list keeps its
    /// menu. A menu made for one opening and unparented once it closed
    /// left GTK (4.14) holding the pointer's focus on a row of its
    /// unrealized popup when a pointer event reached the hidden popup in
    /// between: the window's next layout then asked that gone surface for
    /// the pointer (`gdk_surface_request_motion` on NULL, a crash). A kept
    /// menu's popup lives as long as its owner, and no longer: GTK leaves
    /// it to the owner to let go of a popover, and one left behind stayed
    /// the target of GTK's tooltip timer once its window was gone
    /// (`tooltip_guard.rs`).
    pub(in crate::window) fn kept_by(owner: &impl IsA<gtk::Widget>, name: &str) -> MenuPopover {
        let owner = owner.upcast_ref::<gtk::Widget>();
        let kept = super::widget_tree::children(owner)
            .filter_map(|child| child.downcast::<MenuPopover>().ok())
            .find(|menu| menu.widget_name() == name);
        if let Some(menu) = kept {
            return menu;
        }
        let menu = MenuPopover::new(Vec::new());
        menu.set_widget_name(name);
        menu.set_parent(owner);
        owner.connect_destroy(glib::clone!(
            #[weak]
            menu,
            move |_| {
                if menu.parent().is_some() {
                    menu.unparent();
                }
            }
        ));
        menu.connect_closed(|menu| {
            if let Some(after) = menu.imp().after_close.take().0 {
                after(menu);
            }
        });
        menu
    }

    /// Runs `after` as this opening of a kept menu ([`Self::kept_by`])
    /// closes, before its chosen item runs, in place of what an earlier
    /// opening asked for.
    pub(in crate::window) fn after_close(&self, after: impl FnOnce(&MenuPopover) + 'static) {
        self.imp()
            .after_close
            .replace(imp::AfterClose(Some(Box::new(after))));
    }

    /// The menu this one is a submenu of, if it is one.
    fn parent_menu(&self) -> Option<MenuPopover> {
        if !self.imp().is_submenu.get() {
            return None;
        }
        self.parent().and_downcast()
    }

    /// The menu that opened from the window, of which this is a submenu or
    /// which this is.
    fn root_menu(&self) -> MenuPopover {
        let mut first = self.clone();
        while let Some(parent) = first.parent_menu() {
            first = parent;
        }
        first
    }

    /// Whether the item of the row at `index` opens a submenu now.
    fn opens_submenu(&self, index: usize) -> bool {
        self.items()
            .into_iter()
            .nth(index)
            .is_some_and(|item| !item.submenu.is_empty() && self.can_choose(&item))
    }

    /// The submenu open beside a row, for tests and the snapshot hook.
    pub(crate) fn open_submenu_menu(&self) -> Option<MenuPopover> {
        self.imp().submenu.borrow().as_ref().map(|(menu, _)| menu.clone())
    }

    /// The row at `index`.
    fn row_at(&self, index: usize) -> Option<gtk::ListBoxRow> {
        self.list().row_at_index(i32::try_from(index).ok()?)
    }

    /// Opens the submenu of the item at `index` beside its row, closing
    /// another one; with `keyboard`, the keyboard moves to its first item,
    /// as Right and Enter do, and otherwise stays where it is, as when the
    /// pointer opens it.
    pub(super) fn open_submenu(&self, index: usize, keyboard: bool) {
        let open = self
            .open_submenu_menu()
            .filter(|_| self.open_submenu_index() == Some(index));
        if let Some(open) = open {
            if let Some(waiting_keyboard) = self.imp().submenu_waits.get() {
                self.imp().submenu_waits.set(Some(waiting_keyboard || keyboard));
            } else if keyboard {
                open.focus_first_item();
            }
            return;
        }
        if !self.opens_submenu(index) {
            return;
        }
        self.cancel_hover();
        self.close_submenu();
        let (Some(item), Some(row)) = (self.items().into_iter().nth(index), self.row_at(index)) else {
            return;
        };
        let menu = MenuPopover::new_submenu(item.submenu.clone(), self.imp().style.get(), self);
        menu.set_parent(self);
        // Escape, or GTK closing it otherwise, lets go of it once GTK is
        // done closing it.
        menu.connect_closed(glib::clone!(
            #[weak(rename_to = popover)]
            self,
            move |closed| {
                if popover.open_submenu_menu().as_ref() != Some(closed) {
                    return;
                }
                if closed.grabs_as_submenu() {
                    popover.keep_the_keyboard_in_the_menus();
                    popover.imp().release_chooses.set(true);
                }
                // GTK closes a popup that the monitor has no room for,
                // once it is laid out smaller than it can be: with no room
                // beside the row on either side, it opens again over the
                // menu. (GTK 4.24 cuts it only as it can be narrower than
                // it asks to be, which a submenu always can be: see
                // `measure`.)
                if closed.was_squeezed() && !closed.imp().over_menu.get() {
                    closed.imp().over_menu.set(true);
                    let closed = closed.clone();
                    glib::idle_add_local_once(glib::clone!(
                        #[weak]
                        popover,
                        move || popover.show_open_submenu_over_menu(&closed)
                    ));
                    return;
                }
                let closed = closed.clone();
                glib::idle_add_local_once(glib::clone!(
                    #[weak]
                    popover,
                    move || {
                        if popover.open_submenu_menu().as_ref() == Some(&closed) {
                            popover.close_submenu();
                        }
                    }
                ));
            }
        ));
        row.add_css_class(SUBMENU_OPEN);
        row.update_state(&[gtk::accessible::State::Expanded(Some(true))]);
        self.imp().submenu.replace(Some((menu.clone(), index)));
        match row_area(self, &row) {
            Some(area) => show_submenu(&menu, &area, keyboard),
            // Not before the row has a place: GTK 4.14 then finds no
            // monitor to place the submenu on (a critical in
            // gdk_x11_surface_layout_popup). The menu shows it once it has
            // laid the row out.
            None => self.imp().submenu_waits.set(Some(keyboard)),
        }
    }

    /// Opens the submenu of the item labelled `label` beside its row, with
    /// the keyboard on its first item, as Right on its row does; false
    /// when no such item has a submenu that can open.
    pub(in crate::window) fn open_submenu_labelled(&self, label: &str) -> bool {
        let Some(index) = self.items().iter().position(|item| item.label == label) else {
            return false;
        };
        self.open_submenu(index, true);
        self.open_submenu_index() == Some(index)
    }

    /// Rests the pointer on the row labelled `label`, as the pointer coming
    /// onto it does, for the snapshot hook's `hover=` step: its submenu, if
    /// it has one, opens after [`SUBMENU_DELAY`]. False when the menu has
    /// no such row.
    pub(crate) fn rest_pointer_on_row(&self, label: &str) -> bool {
        let Some(index) = self.items().iter().position(|item| item.label == label) else {
            return false;
        };
        self.pointer_moved(Some(index), None);
        true
    }

    /// Closes the open submenu and gives the keyboard to its row, as Left
    /// and Escape do.
    fn close_submenu_to_its_row(&self) {
        let row = self.open_submenu_index().and_then(|index| self.row_at(index));
        self.close_submenu();
        if let Some(row) = row {
            row.grab_focus();
        }
    }

    /// Points the open submenu at its row where the menu has laid it out,
    /// if it points elsewhere, or shows one that waited for its row, after
    /// the menu's allocation.
    fn point_submenu_at_its_row(&self) {
        let Some((menu, index)) = self.imp().submenu.borrow().clone() else {
            return;
        };
        let Some(area) = self.row_at(index).and_then(|row| row_area(self, &row)) else {
            return;
        };
        if let Some(keyboard) = self.imp().submenu_waits.take() {
            glib::idle_add_local_once(glib::clone!(
                #[weak(rename_to = popover)]
                self,
                #[weak]
                menu,
                move || {
                    let area = popover.row_at(index).and_then(|row| row_area(&popover, &row));
                    if let (true, Some(area)) = (popover.open_submenu_menu().as_ref() == Some(&menu), area) {
                        show_submenu(&menu, &area, keyboard);
                    }
                }
            ));
            return;
        }
        let anchor = submenu_anchor(&menu, &area);
        let (points, pointing) = menu.pointing_to();
        if !points || pointing != anchor {
            menu.set_pointing_to(Some(&anchor));
        }
    }

    /// Keeps the keyboard in the menus as GTK pops down the submenu open
    /// beside a row, one with a grab of its own, as it does for Escape on
    /// it or for want of room: GTK 4.18 then moves the keyboard to what
    /// the first menu opened from (`cascade_popdown`), after the submenu
    /// says it closed. It goes back where it was, or to the submenu's row
    /// if it was in the submenu.
    fn keep_the_keyboard_in_the_menus(&self) {
        let Some(window) = self.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let first = self.root_menu();
        let Some(focus) =
            gtk::prelude::GtkWindowExt::focus(&window).filter(|focus| focus.is_ancestor(&first))
        else {
            return;
        };
        let row = self
            .open_submenu_index()
            .and_then(|index| self.row_at(index))
            .map(gtk::ListBoxRow::upcast::<gtk::Widget>);
        glib::idle_add_local_once(move || {
            let now = gtk::prelude::GtkWindowExt::focus(&window);
            if !first.is_visible() || now.is_some_and(|now| now.is_ancestor(&first)) {
                return;
            }
            if let Some(back) = Some(focus).filter(WidgetExt::is_mapped).or(row) {
                back.grab_focus();
            }
        });
    }

    /// The item index of the row whose submenu is open.
    fn open_submenu_index(&self) -> Option<usize> {
        self.imp().submenu.borrow().as_ref().map(|(_, index)| *index)
    }

    /// Closes the submenu open beside a row, and any submenu of its own,
    /// if one is. The keyboard, if it was in the submenu, goes back to the
    /// row.
    pub(super) fn close_submenu(&self) {
        let Some((menu, index)) = self.imp().submenu.take() else {
            return;
        };
        self.imp().submenu_waits.set(None);
        let root = self.root();
        let focus = root.as_ref().and_then(gtk::prelude::RootExt::focus);
        let had_keyboard = focus.is_some_and(|focus| focus.is_ancestor(&menu));
        // A submenu of the submenu closes first.
        menu.close_submenu();
        menu.forget_hover();
        // Hidden rather than popped down: GTK 4.18 moves the keyboard to
        // what the first menu opened from as it pops down a popup with a
        // grab (`cascade_popdown`), as a submenu has on Hyprland; 4.14
        // does not.
        menu.set_visible(false);
        menu.unparent();
        if let Some(row) = self.row_at(index) {
            row.remove_css_class(SUBMENU_OPEN);
            row.update_state(&[gtk::accessible::State::Expanded(Some(false))]);
            if had_keyboard && self.is_visible() {
                row.grab_focus();
            }
        }
    }

    /// Whether GTK laid this submenu's popup out smaller than the submenu
    /// can be, as it does when the monitor has no room for it where it was
    /// asked to open; GTK then closes it (`gtk_popover_native_layout`).
    fn was_squeezed(&self) -> bool {
        let (least_width, least_height) = self.imp().least_size.get();
        self.surface()
            .is_some_and(|surface| surface.width() < least_width || surface.height() < least_height)
    }

    /// Shows `submenu`, open beside a row and closed by GTK for want of
    /// room there, over the menu instead: below the top of its row, from its
    /// right end, and slid back onto the monitor (see [`submenu_anchor`]).
    fn show_open_submenu_over_menu(&self, submenu: &MenuPopover) {
        let Some((open, index)) = self.imp().submenu.borrow().clone() else {
            return;
        };
        if open != *submenu {
            return;
        }
        let keyboard = submenu.imp().by_keyboard.get();
        submenu.set_position(gtk::PositionType::Bottom);
        submenu.set_halign(gtk::Align::Start);
        match self.row_at(index).and_then(|row| row_area(self, &row)) {
            Some(area) => show_submenu(submenu, &area, keyboard),
            None => self.close_submenu(),
        }
    }

    /// Whether the pointer is over the menu's rows where they show now,
    /// asked of the pointer itself rather than of the events GTK sent the
    /// menu. False
    /// when the windowing system does not say where it is, as Wayland
    /// does only for the surface under the pointer.
    fn pointer_is_over_rows(&self) -> bool {
        let device = self.display().default_seat().and_then(|seat| seat.pointer());
        let Some((x, y)) = self
            .surface()
            .zip(device)
            .and_then(|(surface, device)| surface.device_position(&device))
            .map(|(x, y, _)| (x, y))
        else {
            return false;
        };
        // What GTK finds there, as it does for a pointer event: the list
        // runs on behind the strip and out of the scroller's sight once
        // the rows have scrolled, where only what is shown counts.
        let (shadow_x, shadow_y) = self.surface_transform();
        let list = self.list();
        self.pick(x - shadow_x, y - shadow_y, gtk::PickFlags::INSENSITIVE)
            .is_some_and(|picked| picked == *list.upcast_ref::<gtk::Widget>() || picked.is_ancestor(list))
    }

    /// Whether this submenu holds a pointer grab of its own, as on
    /// Hyprland ([`MenuPopover::new_submenu`]).
    fn grabs_as_submenu(&self) -> bool {
        self.imp().is_submenu.get() && self.is_autohide()
    }

    /// Whether the pointer is really on this menu, as far as its events
    /// go: GDK makes up the pointer entering a popup as it takes a grab,
    /// wherever the pointer is, at its place on the surface it is really
    /// on (`gdk_wayland_device_maybe_emit_grab_crossing`), which for a
    /// submenu opened by resting on its row is the menu beside it. Only a
    /// submenu with a grab of its own is asked; any other menu hears the
    /// pointer where it is.
    fn pointer_is_on_it(&self) -> bool {
        if !self.grabs_as_submenu() {
            return true;
        }
        let Some(device) = self.display().default_seat().and_then(|seat| seat.pointer()) else {
            return true;
        };
        let (under, _, _) = device.surface_at_position();
        under.is_some() && under == gtk::prelude::NativeExt::surface(self)
    }

    /// Takes the hover off the row GTK took for hovered on the entering
    /// GDK made up, once GTK is done with it ([`Self::pointer_is_on_it`]).
    fn forget_made_up_hover(&self) {
        let list = self.list().clone();
        glib::idle_add_local_once(move || {
            let mut row = list.first_child();
            while let Some(current) = row {
                current.unset_state_flags(gtk::StateFlags::PRELIGHT);
                row = current.next_sibling();
            }
        });
    }

    /// The pointer moved to `point` of the menu, over the row at `index`,
    /// or left the rows. Moving towards the open submenu, the pointer does
    /// not rest on the rows it crosses: the delay starts again with each
    /// step, so the submenu stays open however slowly the pointer goes,
    /// and the row it stops on counts once it has rested there.
    fn pointer_moved(&self, index: Option<usize>, point: Option<(f64, f64)>) {
        let from = self.imp().pointer.replace(point);
        let heading = from
            .zip(point)
            .is_some_and(|(from, to)| self.heads_for_open_submenu(from, to));
        if heading && index.is_some() && index != self.open_submenu_index() {
            self.cancel_hover();
            self.imp().hover.borrow_mut().0 = None;
        }
        self.rest_on(index);
    }

    /// Whether the pointer moving from `from` to `to`, in the menu's
    /// coordinates, heads for the open submenu: `to` is inside the
    /// triangle between `from` and the two ends of the submenu's edge
    /// nearest the menu.
    fn heads_for_open_submenu(&self, from: (f64, f64), to: (f64, f64)) -> bool {
        if from == to {
            return false;
        }
        let Some(submenu) = self.open_submenu_menu().filter(WidgetExt::is_mapped) else {
            return false;
        };
        let Some((left, top)) = submenu_origin_in(self, &submenu) else {
            return false;
        };
        let bottom = top + f64::from(submenu.height());
        let edge = if left >= from.0 {
            left
        } else {
            left + f64::from(submenu.width())
        };
        point_in_triangle(to, from, (edge, top), (edge, bottom))
    }

    /// The pointer rests on the row at `index`, or on none: after
    /// [`SUBMENU_DELAY`], that row's submenu opens, or the open one closes
    /// when the pointer rests on another row. Leaving the rows keeps an
    /// open submenu open here; leaving every menu closes it after the same
    /// delay, in every style ([`Self::pointer_left`]).
    fn rest_on(&self, index: Option<usize>) {
        if self.imp().hover.borrow().0 == index {
            return;
        }
        self.cancel_hover();
        self.imp().hover.borrow_mut().0 = index;
        let Some(index) = index else {
            return;
        };
        // The row the pointer is on is the one the keyboard goes on from,
        // as on Windows: Right then opens its submenu, Enter chooses it.
        // The pointer put it there, so it shows the hover's gray, not the
        // keyboard's focus: a key pressed just before, such as the Ctrl+S
        // that opened a Save dialog or a Tab to its name, would otherwise
        // draw it in the keyboard's blue. The next key shows focus again.
        if let Some(row) = self
            .row_at(index)
            .filter(|row| row.is_sensitive() && self.is_mapped())
        {
            row.grab_focus();
            if let Some(window) = self.root().and_downcast::<gtk::Window>() {
                window.set_focus_visible(false);
            }
        }
        let open = self.open_submenu_index();
        if open == Some(index) {
            return;
        }
        let opens = self.opens_submenu(index);
        if !opens && open.is_none() {
            return;
        }
        let timer = glib::timeout_add_local_once(
            SUBMENU_DELAY,
            glib::clone!(
                #[weak(rename_to = popover)]
                self,
                move || {
                    popover.imp().hover.borrow_mut().1 = None;
                    // Only for the row the pointer still rests on.
                    if popover.imp().hover.borrow().0 != Some(index) {
                        return;
                    }
                    if opens {
                        popover.open_submenu(index, false);
                    } else {
                        popover.close_submenu();
                    }
                }
            ),
        );
        self.imp().hover.borrow_mut().1 = Some(timer);
    }

    /// The pointer reached the open submenu: it stays open, and its row
    /// counts as the row the pointer rests on.
    fn keep_submenu_open(&self) {
        self.cancel_hover();
        self.imp().hover.borrow_mut().0 = self.open_submenu_index();
    }

    /// The keyboard moved between rows: a submenu the pointer's timer was
    /// to open or close stays as it is, unless it is open beside a row
    /// other than the focused one, which closes it. The row the pointer rests on stays
    /// known, so only the pointer coming onto another row starts a timer
    /// again.
    fn keyboard_moved(&self) {
        self.clear_first_row_highlight();
        self.cancel_hover();
        let focused = self
            .list()
            .focus_child()
            .and_downcast::<gtk::ListBoxRow>()
            .and_then(|row| usize::try_from(row.index()).ok());
        if self
            .open_submenu_index()
            .is_some_and(|open| Some(open) != focused)
        {
            self.close_submenu();
        }
    }

    /// Stops a submenu from opening or closing on its timer. The row the
    /// pointer rests on stays known, so the pointer moving on along it
    /// does not count as coming onto it again.
    fn cancel_hover(&self) {
        if let Some(timer) = self.imp().hover.borrow_mut().1.take() {
            timer.remove();
        }
    }

    /// The pointer left this menu's rows. As in Windows 11, in its compact
    /// menu, its classic menu and the command bar's menus alike (checked
    /// in its VM on 2026-11-24), a submenu the pointer opened closes once
    /// the pointer has stayed off every menu for [`SUBMENU_DELAY`]: the one
    /// open beside this menu's rows, and this menu and any menu it opens
    /// from if they are submenus. The menu that opened from the window
    /// stays open until a click outside it or Escape. The pointer coming
    /// onto a menu again keeps them ([`Self::pointer_came_back`]); a
    /// submenu the keyboard opened or is in stays open.
    fn pointer_left(&self) {
        let mut menu = Some(self.clone());
        while let Some(current) = menu {
            current.close_submenu_when_away();
            menu = current.parent_menu();
        }
    }

    /// Starts the timer that closes the submenu open beside this menu, one
    /// the pointer opened, unless the pointer comes back onto a menu first.
    fn close_submenu_when_away(&self) {
        if self.imp().away.borrow().is_some() {
            return;
        }
        let Some(submenu) = self.open_submenu_menu() else {
            return;
        };
        if submenu.imp().by_keyboard.get() {
            return;
        }
        let timer = glib::timeout_add_local_once(
            SUBMENU_DELAY,
            glib::clone!(
                #[weak(rename_to = popover)]
                self,
                move || {
                    popover.imp().away.replace(None);
                    if popover.open_submenu_menu().as_ref() != Some(&submenu)
                        || popover.pointer_is_over_rows()
                        || pointer_is_over_submenus(&submenu)
                        || keyboard_is_in(&submenu)
                    {
                        return;
                    }
                    popover.close_submenu();
                    // Coming back onto the row opens the submenu again
                    // after the delay.
                    popover.cancel_hover();
                    popover.imp().hover.borrow_mut().0 = None;
                }
            ),
        );
        self.imp().away.replace(Some(timer));
    }

    /// The pointer is over this menu: neither it nor a menu it is a
    /// submenu of closes its submenu for the pointer being away.
    fn pointer_came_back(&self) {
        let mut menu = Some(self.clone());
        while let Some(current) = menu {
            if let Some(timer) = current.imp().away.take() {
                timer.remove();
            }
            menu = current.parent_menu();
        }
    }

    /// Stops the timer and forgets the row the pointer rests on, as when
    /// the menu closes.
    fn forget_hover(&self) {
        if let Some(timer) = self.imp().away.take() {
            timer.remove();
        }
        self.cancel_hover();
        self.imp().hover.borrow_mut().0 = None;
        self.imp().pointer.set(None);
    }

    /// Runs the access key `letter` in a legacy menu: chooses the one row
    /// it belongs to, or opens that row's submenu with the keyboard in it,
    /// or moves the keyboard to the next of the rows sharing it. False
    /// when no row that can be chosen has it.
    pub(in crate::window) fn press_access_key(&self, letter: char) -> bool {
        let letter = letter.to_lowercase().next().unwrap_or(letter);
        let matching: Vec<usize> = self
            .imp()
            .access_keys
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, key)| **key == Some(letter))
            .map(|(index, _)| index)
            .filter(|index| self.row_at(*index).is_some_and(|row| row.is_sensitive()))
            .collect();
        match matching.as_slice() {
            [] => false,
            [index] => {
                if self.opens_submenu(*index) {
                    self.open_submenu(*index, true);
                } else if let Some(item) = self.items().into_iter().nth(*index) {
                    self.choose(&item);
                }
                true
            }
            several => {
                let focused = self
                    .list()
                    .focus_child()
                    .and_downcast::<gtk::ListBoxRow>()
                    .and_then(|row| usize::try_from(row.index()).ok());
                let next = several
                    .iter()
                    .find(|index| focused.is_some_and(|focused| **index > focused))
                    .unwrap_or(&several[0]);
                if let Some(row) = self.row_at(*next) {
                    row.grab_focus();
                    self.keyboard_moved();
                }
                true
            }
        }
    }

    /// The check mark `item` shows now.
    fn check_mark(&self, item: &MenuItem) -> CheckMark {
        match &item.check {
            ItemCheck::Plain => CheckMark::NotCheckable,
            ItemCheck::Fixed(checked) => CheckMark::checked_if(*checked),
            ItemCheck::FollowsAction => {
                let state = item.action.state(self.upcast_ref());
                let expected = item.target.clone().unwrap_or_else(|| true.to_variant());
                CheckMark::checked_if(state.as_ref() == Some(&expected))
            }
        }
    }
}

/// Closes every menu of `window` when a mouse button is pressed anywhere
/// in it but on a menu. A menu normally closes itself on such a press, but
/// on KDE Plasma a press in the app's own window is the app's to handle,
/// and the Sort menu once stayed on screen until a window of another app
/// was clicked; the command bar's menus never close themselves so (see
/// `command_bar/menu_group.rs`). The press goes on to whatever it is on.
/// A primary press on the button a menu drops down from is left to that
/// button, which closes the menu when clicked: closed here first, the
/// click would open it again. A right or middle press there closes the
/// menu here, as the button toggles only on the primary button.
pub(super) fn close_menus_on_press(window: &impl IsA<gtk::Widget>) {
    let gesture = gtk::GestureClick::new();
    gesture.set_button(0);
    gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
    gesture.connect_pressed(|gesture, _, x, y| {
        // Only watching: the press is not taken from the widgets under it.
        gesture.set_state(gtk::EventSequenceState::Denied);
        let pressed = gesture.current_event().and_then(|event| event.surface());
        if let Some(window) = gesture.widget() {
            // A touch counts as the primary button.
            let primary = gesture.current_button() == gdk::BUTTON_PRIMARY;
            let on_widget = primary
                .then(|| window.pick(x, y, gtk::PickFlags::DEFAULT))
                .flatten();
            close_menus_in(&window, pressed.as_ref(), on_widget.as_ref());
        }
    });
    window.as_ref().add_controller(gesture);
}

/// Closes the menus of `root` for a press on `pressed`: all of them,
/// unless the press is on one of them, but for a menu whose own menu
/// button holds `on_widget`, where a primary press was made. A menu that is closed but
/// whose surface is still on screen is taken off it.
pub(super) fn close_menus_in(
    root: &gtk::Widget,
    pressed: Option<&gdk::Surface>,
    on_widget: Option<&gtk::Widget>,
) {
    let mut menus = Vec::new();
    collect_menus(root, &mut menus);
    let on_a_menu = pressed.is_some_and(|pressed| {
        menus
            .iter()
            .any(|menu| menu.is_visible() && gtk::prelude::NativeExt::surface(menu).as_ref() == Some(pressed))
    });
    if on_a_menu {
        return;
    }
    let on_own_button = |menu: &MenuPopover| {
        let button = menu.parent().and_downcast::<gtk::MenuButton>();
        button.is_some_and(|button| {
            on_widget.is_some_and(|widget| {
                widget == button.upcast_ref::<gtk::Widget>() || widget.is_ancestor(&button)
            })
        })
    };
    for menu in &menus {
        if menu.is_visible() && !on_own_button(menu) {
            menu.popdown();
        }
    }
    for menu in &menus {
        let left_on_screen =
            gtk::prelude::NativeExt::surface(menu).is_some_and(|surface| surface.is_mapped());
        if !menu.is_visible() && left_on_screen {
            WidgetExt::unrealize(menu);
        }
    }
}

impl crate::window::BrowserWindow {
    /// Rests the pointer on the row labelled `label` of the innermost open
    /// menu that has one, for the snapshot hook's `hover=` step.
    pub(crate) fn rest_pointer_on_menu_row(&self, label: &str) -> bool {
        let mut menus = Vec::new();
        collect_menus(self.upcast_ref(), &mut menus);
        menus
            .iter()
            .rev()
            .filter(|menu| menu.is_mapped())
            .any(|menu| menu.rest_pointer_on_row(label))
    }
}

/// Globals only Hyprland offers, the last offered to sandboxed apps too.
const HYPRLAND_GLOBALS: [&str; 3] = [
    "hyprland_global_shortcuts_manager_v1",
    "hyprland_focus_grab_manager_v1",
    "hyprland_surface_manager_v1",
];

/// Whether the compositor sends the pointer, while a popup holds a grab,
/// only to the popups that took one and their parents, rather than to
/// every surface of the app as `xdg_popup.grab` says: Hyprland does
/// (`CSeatGrab::accepts`, issue #460).
fn pointer_reaches_only_grabbing_popups(display: &gdk::Display) -> bool {
    display
        .downcast_ref::<gdk_wayland::WaylandDisplay>()
        .is_some_and(|display| {
            HYPRLAND_GLOBALS
                .iter()
                .any(|global| display.query_registry(global))
        })
}

/// Adds the menus among `widget`'s descendants to `menus`.
fn collect_menus(widget: &gtk::Widget, menus: &mut Vec<MenuPopover>) {
    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Some(menu) = current.downcast_ref::<MenuPopover>() {
            menus.push(menu.clone());
        }
        collect_menus(&current, menus);
        child = current.next_sibling();
    }
}

/// Shows `submenu` beside `row_area`, its row's place in the menu it opens
/// from, with the keyboard on its first item if `keyboard` opened it.
///
/// A submenu with a grab of its own (on Hyprland) shows without GTK's own
/// grab, which would send the pointer over the menu it opens from to the
/// submenu, and without GTK moving the keyboard into it: GTK takes
/// neither for a popover that cannot be used as it shows
/// (`gtk_grab_add`, `gtk_popover_show`), and the compositor's grab is
/// GDK's, which it takes all the same.
fn show_submenu(submenu: &MenuPopover, row_area: &gdk::Rectangle, keyboard: bool) {
    submenu.imp().by_keyboard.set(keyboard);
    submenu.set_pointing_to(Some(&submenu_anchor(submenu, row_area)));
    let grabs = submenu.grabs_as_submenu();
    if grabs {
        submenu.set_sensitive(false);
    }
    submenu.popup();
    if grabs {
        submenu.set_sensitive(true);
    }
    let (least_width, _, _, _) = submenu.measure(gtk::Orientation::Horizontal, -1);
    let (least_height, _, _, _) = submenu.measure(gtk::Orientation::Vertical, -1);
    submenu.imp().least_size.set((least_width, least_height));
    if keyboard {
        submenu.focus_first_item();
    }
}

/// Whether the pointer is over the rows of `submenu` or of a submenu open
/// beside it.
fn pointer_is_over_submenus(submenu: &MenuPopover) -> bool {
    let mut menu = Some(submenu.clone());
    while let Some(current) = menu {
        if current.pointer_is_over_rows() {
            return true;
        }
        menu = current.open_submenu_menu();
    }
    false
}

/// Whether the keyboard is in `submenu`, or a submenu beside it, and shows
/// there: a key moved it after the pointer opened the submenu.
fn keyboard_is_in(submenu: &MenuPopover) -> bool {
    let Some(window) = submenu.root().and_downcast::<gtk::Window>() else {
        return false;
    };
    window.gets_focus_visible()
        && gtk::prelude::RootExt::focus(&window).is_some_and(|focus| focus.is_ancestor(submenu))
}

/// Where `row` is in `menu`, once the menu has laid it out.
fn row_area(menu: &MenuPopover, row: &gtk::ListBoxRow) -> Option<gdk::Rectangle> {
    if row.height() == 0 {
        return None;
    }
    let bounds = row.compute_bounds(menu)?;
    #[expect(clippy::cast_possible_truncation, reason = "menu rows are small")]
    let area = gdk::Rectangle::new(
        bounds.x() as i32,
        bounds.y() as i32,
        bounds.width() as i32,
        bounds.height() as i32,
    );
    Some(area)
}

/// What `submenu` points at for its row at `row_area`: the row, which it
/// opens beside; or, opening over the menu, a point at the row's right
/// end, which it opens below and GTK slides along the monitor's edge, so
/// it shows in full whatever room the monitor has beside the menu.
fn submenu_anchor(submenu: &MenuPopover, row_area: &gdk::Rectangle) -> gdk::Rectangle {
    if submenu.imp().over_menu.get() {
        gdk::Rectangle::new(row_area.x() + row_area.width() - 1, row_area.y(), 1, 1)
    } else {
        *row_area
    }
}

/// Where the top left corner of `submenu` is in `menu`'s coordinates, from
/// where its popup is on the menu's: a popup's position is relative to the
/// one it opens from, on Wayland as on X11.
fn submenu_origin_in(menu: &MenuPopover, submenu: &MenuPopover) -> Option<(f64, f64)> {
    let popup = submenu.surface().and_downcast::<gdk::Popup>()?;
    let (menu_x, menu_y) = menu.surface_transform();
    let (submenu_x, submenu_y) = submenu.surface_transform();
    Some((
        f64::from(popup.position_x()) + submenu_x - menu_x,
        f64::from(popup.position_y()) + submenu_y - menu_y,
    ))
}

/// Whether `point` is inside the triangle `a`, `b`, `c`, edges included.
fn point_in_triangle(point: (f64, f64), a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> bool {
    let side = |from: (f64, f64), to: (f64, f64)| {
        (to.0 - from.0) * (point.1 - from.1) - (to.1 - from.1) * (point.0 - from.0)
    };
    let sides = [side(a, b), side(b, c), side(c, a)];
    let below = sides.iter().any(|side| *side < 0.0);
    let above = sides.iter().any(|side| *side > 0.0);
    !(below && above)
}

/// The items among `entries`, without the dividers.
fn items_of(entries: &[MenuEntry]) -> impl Iterator<Item = &MenuItem> {
    entries.iter().filter_map(|entry| match entry {
        MenuEntry::Item(item) => Some(item),
        MenuEntry::Divider => None,
    })
}

/// The tooltip of `item`: its label, which a narrow menu may cut short.
fn item_tooltip(item: &MenuItem) -> String {
    item.label.clone()
}

/// Why `item` cannot be chosen, when something says: the reason this
/// menu gave, or its action's in the window of `menu`.
fn disabled_reason(menu: &MenuPopover, item: &MenuItem) -> Option<String> {
    if item.availability == ItemAvailability::Disabled {
        if let Some(reason) = item.disabled_reason {
            return Some(reason.to_owned());
        }
    }
    let tooltip = item_tooltip(item);
    if tooltip != item.label {
        return None;
    }
    item.action.disabled_reason(menu.upcast_ref()).map(str::to_owned)
}

/// Adds to the tooltip of the strip button `control`, which shows `item`
/// in `menu`, why it cannot be chosen, and tells screen readers too.
fn explain_availability(menu: &MenuPopover, control: &gtk::Widget, item: &MenuItem, can_choose: bool) {
    let reason = (!can_choose).then(|| disabled_reason(menu, item)).flatten();
    let Some(reason) = reason else {
        return;
    };
    control.set_tooltip_text(Some(&format!("{}\n{reason}", item.label)));
    control.update_property(&[gtk::accessible::Property::Description(&reason)]);
}

/// Tells screen readers why `row`, which shows `item` in `menu`, cannot
/// be chosen. The row shows no tooltip, as Windows 11's menu rows show
/// none.
fn describe_unavailable_row(menu: &MenuPopover, row: &gtk::ListBoxRow, item: &MenuItem, can_choose: bool) {
    if let Some(reason) = (!can_choose).then(|| disabled_reason(menu, item)).flatten() {
        row.update_property(&[gtk::accessible::Property::Description(&reason)]);
    }
}

/// Whether a menu's rows keep a column for check marks and dots before
/// their glyphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkColumn {
    /// The menu has no choice or toggle.
    None,
    /// The menu has one, so every row keeps the column.
    Shown,
}

/// Whether a menu's rows keep a column for glyphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GlyphColumn {
    /// No row has a glyph.
    None,
    /// A row has one, so every row keeps the column.
    Shown,
}

/// Whether `item`'s row draws a glyph: its own, or its application's icon.
fn shows_a_glyph(item: &MenuItem) -> bool {
    item.shows_glyph || row_application_icon(item).is_some()
}

/// The application icon `item`'s row draws: its own, or for Open in
/// Terminal the terminal application's icon, as Windows draws Windows
/// Terminal's there. Other rows with the console glyph, such as View >
/// Terminal, keep it.
fn row_application_icon(item: &MenuItem) -> Option<String> {
    let opens_in_terminal = matches!(
        item.action,
        MenuAction::Window(
            super::window_action::WindowAction::OpenInTerminal
                | super::window_action::WindowAction::OpenInTerminalOf
        )
    );
    item.application_icon
        .clone()
        .or_else(|| (item.shows_glyph && opens_in_terminal).then(integration::terminal_icon))
}

/// The mark column of a row: a dot for a chosen choice (or an item that
/// asks for one, such as the open Details pane), a check mark for a toggle
/// that is on, as Windows 11 draws them, else an empty slot.
fn mark_slot(item: &MenuItem, check: CheckMark) -> gtk::Widget {
    if check != CheckMark::Checked {
        let slot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        slot.set_size_request(ROW_GLYPH, ROW_GLYPH);
        slot.add_css_class("menu-mark-slot");
        return slot.upcast();
    }
    let mark = if item.dot_mark {
        Icon::CircleSmallFilled
    } else {
        Icon::Checkmark
    };
    let image = icons::image(mark, ROW_GLYPH);
    image.add_css_class("menu-mark");
    if item.dot_mark {
        image.add_css_class("menu-dot");
    }
    image.upcast()
}

/// The key text "Show more options" shows when Shift+F10 opens the classic
/// menu.
const SHIFT_F10_TEXT: &str = "Shift+F10";

/// `item`, a "Show more options" row (of the file list's, the navigation
/// pane's or a place's menu) showing `key`, or none; any other item as it
/// is.
fn with_more_options_key(item: &MenuItem, key: Option<&'static str>) -> MenuItem {
    let opens_classic_menu = matches!(
        item.action,
        MenuAction::Window(
            super::window_action::WindowAction::ShowMoreOptions
                | super::window_action::WindowAction::SidebarMoreOptions
                | super::window_action::WindowAction::PlaceMoreOptions
        )
    );
    let mut item = item.clone();
    if opens_classic_menu {
        item.shortcut = key;
    }
    item
}

/// A row's mark column when the menu has one, its glyph (the
/// application's own icon for an item that opens one), its label and its
/// shortcut.
fn item_content(item: &MenuItem, check: CheckMark, marks: MarkColumn, glyphs: GlyphColumn) -> gtk::Box {
    let application_icon = row_application_icon(item)
        .as_deref()
        .and_then(|icon| integration::application_image(Some(icon), ROW_GLYPH))
        .inspect(|image| image.set_size_request(ROW_ICON, ROW_ICON));
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 9);
    if marks == MarkColumn::Shown {
        content.append(&mark_slot(item, check));
    }
    let swatch = item.swatch.map(|colour| {
        let frame = gtk::Box::builder()
            .width_request(ROW_ICON)
            .height_request(ROW_ICON)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let dot = crate::folder_view::tag_dot(colour);
        dot.set_hexpand(true);
        dot.set_halign(gtk::Align::Center);
        frame.append(&dot);
        frame.upcast::<gtk::Widget>()
    });
    let glyph = swatch
        .or_else(|| application_icon.map(gtk::Image::upcast))
        .or_else(|| item.art.map(|art| art_slot(art, ROW_ICON)))
        .or_else(|| {
            item.shows_glyph.then(|| {
                // Windows' two-tone glyph, unless the row draws its glyph
                // mirrored or in the accent colour already.
                if !item.glyph_look.mirrored && !item.glyph_look.accent {
                    return icons::accented_image_at(item.glyph, ROW_ICON, explorer_spot(item));
                }
                let image = icons::command_image_at(item.glyph, ROW_ICON, explorer_spot(item));
                if item.glyph_look.mirrored {
                    image.add_css_class("mirrored");
                }
                if item.glyph_look.accent {
                    image.add_css_class("accent-glyph");
                }
                image.upcast()
            })
        });
    if let Some(glyph) = glyph {
        content.append(&glyph);
    } else if marks == MarkColumn::None || glyphs == GlyphColumn::Shown {
        // A row without a glyph or a mark column, such as Windows
        // Explorer's text-only right-drag menu's (DND-027), keeps the
        // glyph's column empty, so its text sits where other menus' does,
        // as does a text-only row of a menu whose other rows have glyphs.
        let column = gtk::Box::builder()
            .width_request(ROW_ICON)
            .height_request(ROW_ICON)
            .build();
        content.append(&column);
    }
    let label = gtk::Label::builder()
        .label(&item.label)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    if item.emphasised {
        let bold = gtk::pango::AttrList::new();
        bold.insert(gtk::pango::AttrInt::new_weight(gtk::pango::Weight::Bold));
        label.set_attributes(Some(&bold));
    }
    content.append(&label);
    if let Some(shortcut) = shown_shortcut(item) {
        let shortcut = gtk::Label::builder()
            .label(&shortcut)
            .css_classes(["shortcut"])
            .build();
        content.append(&shortcut);
    }
    if !item.submenu.is_empty() {
        let chevron = icons::image(Icon::ChevronRight16, ROW_GLYPH);
        chevron.add_css_class("submenu-arrow");
        content.append(&chevron);
    }
    content
}

/// The file icon `art`, 16 pixels as in Details, in a column `edge` wide.
fn art_slot(art: icons::Art, edge: i32) -> gtk::Widget {
    let image = icons::ArtImage::new(art, ROW_GLYPH);
    image.set_size_request(edge, edge);
    image.upcast()
}

/// The edge of the small glyphs of Windows' window menu (Marlett's).
const SYSTEM_MENU_GLYPH: i32 = 10;

/// The edge of a classic (Win32) menu's check mark: Windows draws a small
/// font glyph beside a checked item, its ink 8 by 6 pixels at 100 %
/// (measured on its desktop menu's View submenu, 1x dark, 2026-11-25),
/// which the checkmark glyph's ink (15 by 11 of its 20 units) covers at
/// 10 (measured live: 11 covered 9 by 7).
pub(super) const LEGACY_CHECK: i32 = 10;

/// How a row of a legacy menu is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct RowLook {
    /// Whether the menu is a legacy (Win32 style) menu.
    legacy: bool,
    /// Whether the legacy menu is a submenu, which keeps every row's icon,
    /// as Windows' Send to and New draw them.
    submenu: bool,
    /// The byte offset of the access key the row underlines, if it shows
    /// one.
    access_key: Option<usize>,
}

/// Whether a legacy menu's row draws its own glyph. Windows 11's classic
/// menu draws an icon only on a few rows (reference/ref-05): an
/// application's own icon, as on "Edit in Notepad", which rows with an
/// application icon show anyway, and Share's glyph. Every other row is
/// text alone, its icon column kept empty so the text lines up. A
/// submenu, such as Send to or New, keeps its icons, as Windows draws
/// them.
fn legacy_row_shows_glyph(item: &MenuItem) -> bool {
    item.action == MenuAction::Window(super::window_action::WindowAction::Share)
}

/// `icon` drawn `size` pixels square with `class`, centered over an empty
/// column `edge` pixels square, as wide as the text-only rows' own, so the
/// labels line up: a classic menu's small glyphs and marks, drawn in the
/// row's text color.
fn small_glyph_slot(icon: Icon, size: i32, class: &str, edge: i32) -> gtk::Widget {
    let image = icons::image(icon, size);
    image.add_css_class(class);
    image.set_halign(gtk::Align::Center);
    image.set_valign(gtk::Align::Center);
    let slot = gtk::Overlay::new();
    slot.set_child(Some(
        &gtk::Box::builder()
            .width_request(edge)
            .height_request(edge)
            .build(),
    ));
    slot.add_overlay(&image);
    slot.upcast()
}

/// The margin above (or, negative, below) a legacy menu's text that puts
/// its capitals where Windows' menu draws them, whatever the font: half a
/// pixel below the middle of Windows 11's row, where the icon is centered,
/// and half a pixel above it in Windows 10's. GTK centers the line, which is
/// `line` pixels high, and halves the margin; the capitals' ink is
/// `capitals` high, from `top` on.
pub(super) const fn capitals_margin(top: i32, capitals: i32, line: i32, windows_10: bool) -> i32 {
    let below_the_middle = 2 * top + capitals - line;
    let wanted = if windows_10 { -1 } else { 1 };
    wanted - below_the_middle
}

/// Keeps `label`'s capitals level with its row's icon, as
/// [`capitals_margin`] says for its font.
fn level_capitals(label: &gtk::Label) {
    let level = |label: &gtk::Label| {
        let menu = label.ancestor(MenuPopover::static_type());
        let windows_10 = menu.is_some_and(|menu| menu.has_css_class("win10"));
        let (ink, line) = label.create_pango_layout(Some("H")).pixel_extents();
        let margin = capitals_margin(ink.y() - line.y(), ink.height(), line.height(), windows_10);
        // Setting the same margin again queues no new layout.
        label.set_margin_top(margin.max(0));
        label.set_margin_bottom((-margin).max(0));
    };
    // The font is known once the menu holds the label.
    label.connect_root_notify(level);
    label.connect_map(level);
}

/// A legacy menu's row, as Windows 11 lays out its Win32 menu: one 16px
/// column for the check mark or the icon (empty for a text-only row), the
/// label with its access key underlined when `access_key` says where, and
/// a column at the right for a submenu's arrow, which every row keeps, so
/// the menu is as wide as its longest label and Windows' room after it.
fn legacy_item_content(item: &MenuItem, check: CheckMark, look: RowLook) -> gtk::Box {
    let access_key = look.access_key;
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let edge = ROW_GLYPH;
    let glyph: gtk::Widget = if check == CheckMark::Checked {
        // Windows' Win32 menu marks a checked item with a small check, and
        // a chosen one of a group with a small round bullet, in the
        // glyph column, centered, in the text's color: no accent, no box.
        let (mark, size, class) = if item.dot_mark {
            (Icon::CircleSmallFilled, ROW_GLYPH, "legacy-dot")
        } else {
            (Icon::Checkmark, LEGACY_CHECK, "legacy-check")
        };
        small_glyph_slot(mark, size, class, edge)
    } else if let Some(image) = row_application_icon(item)
        .as_deref()
        .and_then(|icon| integration::application_image(Some(icon), edge))
    {
        image.upcast()
    } else if item.shows_glyph && item.legacy_glyph {
        // Windows' window menu draws Restore, Minimize, Maximize and Close
        // with small Marlett glyphs.
        small_glyph_slot(item.glyph, SYSTEM_MENU_GLYPH, "system-menu-glyph", edge)
    } else if item.shows_glyph && (look.submenu || legacy_row_shows_glyph(item)) {
        let image = icons::image(item.glyph, ROW_GLYPH);
        if item.glyph_look.mirrored {
            image.add_css_class("mirrored");
        }
        if item.glyph_look.accent {
            image.add_css_class("accent-glyph");
        }
        image.upcast()
    } else {
        // An empty column of the icon's width, held open by the size
        // request below.
        gtk::Box::new(gtk::Orientation::Horizontal, 0).upcast()
    };
    glyph.set_size_request(edge, edge);
    glyph.set_valign(gtk::Align::Center);
    glyph.add_css_class("legacy-glyph");
    content.append(&glyph);
    let label = gtk::Label::builder()
        .label(&item.label)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    let attributes = gtk::pango::AttrList::new();
    if item.emphasised {
        attributes.insert(gtk::pango::AttrInt::new_weight(gtk::pango::Weight::Bold));
    }
    if let Some(start) = access_key {
        let end = item.label[start..]
            .chars()
            .next()
            .map_or(start, |key| start + key.len_utf8());
        let mut underline = gtk::pango::AttrInt::new_underline(gtk::pango::Underline::Single);
        #[expect(clippy::cast_possible_truncation, reason = "menu labels are short")]
        {
            underline.set_start_index(start as u32);
            underline.set_end_index(end as u32);
        }
        attributes.insert(underline);
    }
    label.set_attributes(Some(&attributes));
    level_capitals(&label);
    content.append(&label);
    let has_shortcut = if let Some(shortcut) = shown_shortcut(item) {
        let shortcut = gtk::Label::builder()
            .label(&shortcut)
            .css_classes(["shortcut"])
            .build();
        // The default item's shortcut is bold too, as Close's "Alt+F4" in
        // Windows' window menu.
        if item.emphasised {
            let bold = gtk::pango::AttrList::new();
            bold.insert(gtk::pango::AttrInt::new_weight(gtk::pango::Weight::Bold));
            shortcut.set_attributes(Some(&bold));
        }
        level_capitals(&shortcut);
        content.append(&shortcut);
        true
    } else {
        false
    };
    let arrow_slot = gtk::Box::builder()
        .css_classes(["legacy-arrow-slot"])
        .halign(gtk::Align::End)
        .build();
    // Windows 10's menu ends the shortcut text near the right edge, in the
    // room the other rows keep after their labels (resources/skin/menus.css).
    if has_shortcut {
        arrow_slot.add_css_class("after-shortcut");
    }
    if !item.submenu.is_empty() {
        let chevron = icons::image(Icon::ChevronRight16, ROW_GLYPH);
        chevron.add_css_class("submenu-arrow");
        arrow_slot.append(&chevron);
    }
    content.append(&arrow_slot);
    content
}

/// Windows' own access keys for the labels its classic menus share with
/// the app's (in English), as the character to underline counted from
/// the start; other labels, and labels in other languages, take the
/// first letter not taken yet in their menu.
const WINDOWS_ACCESS_KEYS: [(&str, usize); 40] = [
    ("Open", 0),
    ("Edit", 0),
    ("Print", 0),
    ("Open with…", 8),
    ("Open with", 8),
    ("Open folder with…", 15),
    ("Give access to", 0),
    ("Copy as path", 5),
    ("Share", 1),
    ("Restore previous versions", 17),
    ("Send to", 2),
    ("Cut", 2),
    ("Copy", 0),
    ("Paste", 0),
    ("Create shortcut", 7),
    ("Delete", 0),
    ("Rename", 4),
    ("Properties", 1),
    ("Open in new window", 12),
    ("Open in new tab", 12),
    ("Pin to Quick access", 7),
    ("Unpin from Quick access", 11),
    ("Open in Terminal", 8),
    ("View", 0),
    ("Sort by", 1),
    ("Group by", 4),
    ("New", 2),
    ("Refresh", 1),
    ("Extract all…", 4),
    ("Restore", 1),
    ("Empty Recycle Bin", 14),
    ("Delete permanently", 7),
    ("Eject", 1),
    ("Format…", 1),
    ("Disconnect", 3),
    ("Open file location", 10),
    ("Open as administrator…", 8),
    ("Mount disk image", 0),
    ("Add a network location", 6),
    ("Previous versions", 9),
];

/// Each label's access key in a menu of `labels`: the byte offset of its
/// character and the character in lower case. Windows' own come first;
/// an "Undo …" or "Redo …" step takes its first letter, as Windows' "Undo
/// Rename"; any other label the first letter of its words not taken yet,
/// then any letter not taken yet. Two labels may share one, as Windows
/// lets them; the key then moves between them.
fn access_keys<'a>(labels: impl Iterator<Item = (&'a str, Option<usize>)>) -> Vec<Option<(usize, char)>> {
    let (labels, own_keys): (Vec<&str>, Vec<Option<usize>>) = labels.unzip();
    let at_char = |label: &str, nth: usize| {
        label
            .char_indices()
            .nth(nth)
            .filter(|(_, key)| key.is_alphanumeric())
            .map(|(at, key)| (at, key.to_lowercase().next().unwrap_or(key)))
    };
    let mut keys: Vec<Option<(usize, char)>> = labels
        .iter()
        .zip(&own_keys)
        .map(|(label, own)| {
            own.and_then(|nth| at_char(label, nth))
                .or_else(|| {
                    WINDOWS_ACCESS_KEYS
                        .iter()
                        .find(|(known, _)| known == label)
                        .and_then(|(_, nth)| at_char(label, *nth))
                })
                .or_else(|| {
                    (label.starts_with("Undo ") || label.starts_with("Redo "))
                        .then(|| at_char(label, 0))
                        .flatten()
                })
        })
        .collect();
    let mut taken: Vec<char> = keys.iter().flatten().map(|(_, key)| *key).collect();
    for (label, key) in labels.iter().zip(keys.iter_mut()) {
        if key.is_some() {
            continue;
        }
        let word_starts = label
            .char_indices()
            .filter(|(at, _)| *at == 0 || label[..*at].ends_with(' '));
        let letters = word_starts.chain(label.char_indices());
        let free = letters
            .filter(|(_, letter)| letter.is_alphanumeric())
            .map(|(at, letter)| (at, letter.to_lowercase().next().unwrap_or(letter)))
            .find(|(_, letter)| !taken.contains(letter));
        if let Some((_, letter)) = free {
            taken.push(letter);
        }
        *key = free;
    }
    keys
}

/// The row for `item`, showing `check` in the menu's `marks` column, and
/// its glyph, or an empty slot, in the `glyphs` column.
fn item_row(
    item: &MenuItem,
    check: CheckMark,
    marks: MarkColumn,
    glyphs: GlyphColumn,
    look: RowLook,
) -> gtk::ListBoxRow {
    let role = match check {
        CheckMark::NotCheckable => gtk::AccessibleRole::MenuItem,
        CheckMark::Unchecked | CheckMark::Checked => gtk::AccessibleRole::MenuItemCheckbox,
    };
    let row = gtk::ListBoxRow::builder()
        .child(&if look.legacy {
            legacy_item_content(item, check, look)
        } else {
            item_content(item, check, marks, glyphs)
        })
        .accessible_role(role)
        .build();
    row.update_property(&[gtk::accessible::Property::Label(&item.label)]);
    // No tooltip, as Windows 11's menus show none on their rows (not
    // `b.title=it.label` in app.js): not for a label the menu cuts short,
    // nor for a disabled row, which tells screen readers why in its
    // accessible description ([`describe_unavailable_row`]).
    if let Some(state) = check.accessible_state() {
        row.update_state(&[gtk::accessible::State::Checked(state)]);
    }
    if check == CheckMark::Checked {
        row.add_css_class("checked");
    }
    if !item.submenu.is_empty() {
        // Screen readers announce a submenu and whether it is open.
        row.update_property(&[gtk::accessible::Property::HasPopup(true)]);
        row.update_state(&[gtk::accessible::State::Expanded(Some(false))]);
    }
    row
}

/// Names an icon-only menu button for screen readers. GTK 4.14 gives
/// keyboard focus to the menu button's inner toggle, which does not take
/// the menu button's name, so both carry it.
pub(super) fn name_menu_button(button: &gtk::MenuButton, name: &str) {
    crate::accessible_names::describe_menu_button(button, Some(name));
}

/// Where `item`'s glyph stands for Windows Explorer's own pictures
/// (LOOK-034): its window action's picture first, then its icon's.
fn explorer_spot(item: &MenuItem) -> icons::explorer_icons::Spot {
    match item.action {
        MenuAction::Window(action) if item.action_picture => {
            icons::explorer_icons::Spot::Action(action.name())
        }
        MenuAction::Window(_) | MenuAction::Application(_) => icons::explorer_icons::Spot::Command,
    }
}

/// The shortcut `item` shows at the right: the one its menu wrote, or the
/// user's own first key for its command, or none when they gave the
/// command none ([`super::shortcut_registry`]).
fn shown_shortcut(item: &MenuItem) -> Option<String> {
    let own = item.shortcut?;
    let mut command = item.action.detailed_name();
    if let Some(target) = item.target.as_ref().and_then(glib::Variant::str) {
        command = format!("{command}::{target}");
    }
    super::shortcut_registry::menu_shortcut(&command, own)
}
