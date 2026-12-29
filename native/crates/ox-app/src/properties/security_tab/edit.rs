// SPDX-License-Identifier: AGPL-3.0-only
//! Edit...: Windows' "Permissions for <item>" dialog over the item's
//! permission bits. Object name, the names, and the selected name's
//! permissions with Allow check boxes; Deny boxes are shown, greyed, as
//! Linux has no deny entries. OK or Apply turns on and off only the bits
//! the user changed, on the mode the item has then, so a change made since
//! the dialog opened (Read-only on General) stays; the special bits stay as
//! they are.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use ox_core::permissions::{PermissionClass, PermissionRequest};

use super::{apply_request, changed_bits, NameList, PermissionGrid, SecurityContext, SecurityFacts};
use crate::properties::window::{ApplyFuture, Pending, PropertiesWindow, Rows};

/// The bits the dialog holds until OK or Apply.
struct EditedBits {
    window: glib::WeakRef<PropertiesWindow>,
    facts: RefCell<SecurityFacts>,
    context: SecurityContext,
    /// The bits as the user left them.
    mode: Cell<u32>,
}

impl Pending for EditedBits {
    fn has_changes(&self) -> bool {
        Some(self.mode.get()) != self.facts.borrow().mode
    }

    fn apply(self: Rc<Self>) -> ApplyFuture {
        Box::pin(async move {
            let Some(window) = self.window.upgrade() else {
                return Ok(());
            };
            let facts = self.facts.borrow().clone();
            // A box changed while the change is made stays to apply.
            let submitted = self.mode.get();
            let request = PermissionRequest {
                mode: changed_bits(facts.mode.unwrap_or_default(), submitted),
                owner: None,
                group: None,
                recursive: false,
            };
            apply_request(&window, &facts, &self.context, request).await?;
            self.facts.borrow_mut().mode = Some(submitted);
            Ok(())
        })
    }
}

/// Opens Edit... over `parent` with `selected` chosen.
pub(super) fn open(
    parent: &PropertiesWindow,
    facts: &SecurityFacts,
    context: &SecurityContext,
    selected: PermissionClass,
) -> PropertiesWindow {
    let title = ox_core::i18n::format_message("Permissions for {name}", &[("name", &facts.name)]);
    let dialog = PropertiesWindow::dialog_of(parent, &title);
    let page = crate::properties::window::page();
    let object = Rows::new();
    object.add(&ox_core::i18n::gettext("Object name"), &facts.object_name);
    page.append(object.widget());
    let names = NameList::new(facts);
    page.append(&super::caption(
        &ox_core::i18n::gettext("Group or user names:"),
        names.list.upcast_ref(),
    ));
    page.append(&names.frame);
    let grid = PermissionGrid::new(facts.is_folder, true);
    page.append(grid.heading());
    page.append(grid.frame());
    dialog.add_tab("security", &ox_core::i18n::gettext("Security"), &page);
    // The single tab shows its name, as Windows' dialog does.
    dialog.show_single_tab();

    let edited = Rc::new(EditedBits {
        window: dialog.downgrade(),
        facts: RefCell::new(facts.clone()),
        context: context.clone(),
        mode: Cell::new(facts.mode.unwrap_or_default()),
    });
    dialog.add_pending(Rc::clone(&edited) as Rc<dyn Pending>);
    let is_showing = Rc::new(Cell::new(false));
    // The list's handler holds this and with it the check boxes, whose own
    // handlers hold it and the list weakly, so none keeps itself alive.
    let show = {
        let (grid, edited, is_showing) = (grid.clone(), Rc::clone(&edited), Rc::clone(&is_showing));
        move |list: &gtk::ListBox| {
            is_showing.set(true);
            let class = super::selected_class(list);
            let name = edited.facts.borrow().principal(class);
            grid.show(edited.mode.get(), class, &name);
            is_showing.set(false);
        }
    };
    let show = Rc::new(show);
    for (level, check) in grid.checks() {
        let (list, edited, is_showing, show) = (
            names.list.downgrade(),
            Rc::clone(&edited),
            Rc::clone(&is_showing),
            Rc::downgrade(&show),
        );
        check.connect_toggled(move |check| {
            if is_showing.get() {
                return;
            }
            let (Some(list), Some(show)) = (list.upgrade(), show.upgrade()) else {
                return;
            };
            let is_folder = edited.facts.borrow().is_folder;
            let class = super::selected_class(&list);
            let mode = level.set(edited.mode.get(), class, is_folder, check.is_active());
            edited.mode.set(mode);
            // Ticking one name can tick others, and clearing one clear
            // those that need it.
            show(&list);
            if let Some(window) = edited.window.upgrade() {
                window.changed();
            }
        });
    }
    let reshow = Rc::clone(&show);
    names.list.connect_selected_rows_changed(move |list| reshow(list));
    names.select(selected);
    show(&names.list);
    dialog.present();
    dialog
}
