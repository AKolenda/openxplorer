// SPDX-License-Identifier: AGPL-3.0-only
//! Building the Settings page's categories, sub-pages and list, the first
//! time Settings is shown.
//!
//! The Python app rendered its settings page each time Settings opened
//! (`renderSettingsPage` in `v2.0.0:desktop/ui/app.js`). Every native window
//! holds a Settings page, and most never show it, so a window builds its
//! nine categories, their sub-pages and some sixty rows only from when
//! Settings is first shown or opened, rather than when the window is
//! created, and the page shown before the others.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::pages::{Category, SettingsView, Subpage};
use super::section::SettingsSection;
use super::SettingsPage;
use super::{
    about, appearance, archives, confirmations, default_apps, files_folders, general, indexed_folders,
    indexing, keyboard_shortcuts, menus_shortcuts, troubleshooting,
};

/// How long after Settings is shown the pages out of sight are built.
const REST_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

/// Every page Settings has.
fn every_view() -> impl Iterator<Item = SettingsView> {
    let categories = Category::ALL.into_iter().map(SettingsView::Category);
    categories.chain(Subpage::ALL.into_iter().map(SettingsView::Subpage))
}

impl SettingsPage {
    /// Builds the category list and the first page, the first time it is
    /// called. Each other page is built when it is asked for, or shortly
    /// after, one at a time while the window is idle, so Settings opens
    /// without waiting for all of them.
    pub(super) fn build_pages_once(&self) {
        let imp = self.imp();
        if imp.is_built.replace(true) {
            return;
        }
        self.build_navigation();
        self.show_view(SettingsView::default());
        glib::timeout_add_local_once(
            REST_DELAY,
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                move || page.build_the_rest()
            ),
        );
    }

    /// Builds the pages not built yet, one each time the main loop has
    /// nothing else to do.
    fn build_the_rest(&self) {
        let mut views = every_view();
        glib::idle_add_local_full(
            glib::Priority::LOW,
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                #[upgrade_or]
                glib::ControlFlow::Break,
                move || {
                    match views.by_ref().find(|view| !page.has_page(*view)) {
                        Some(view) => {
                            page.build_page(view);
                            glib::ControlFlow::Continue
                        }
                        None => glib::ControlFlow::Break,
                    }
                }
            ),
        );
    }

    /// Whether the page of `view` is built.
    fn has_page(&self, view: SettingsView) -> bool {
        let imp = self.imp();
        match view {
            SettingsView::Category(category) => imp.category_sections.borrow().contains_key(&category),
            SettingsView::Subpage(subpage) => imp.subpages.borrow().contains_key(&subpage),
        }
    }

    /// Builds every page now, as the idle main loop does shortly after
    /// Settings opens, for tests that look through all of them.
    #[cfg(test)]
    pub(super) fn build_every_page(&self) {
        for view in every_view() {
            self.build_page(view);
        }
    }

    /// The page of `subpage`, built now if it was not, for tests.
    #[cfg(test)]
    pub(super) fn subpage_section(&self, subpage: Subpage) -> SettingsSection {
        self.build_page(SettingsView::Subpage(subpage));
        self.imp().subpages.borrow()[&subpage].clone()
    }

    /// Builds the page of `view` unless it is built, showing what the
    /// pages built before it show.
    pub(super) fn build_page(&self, view: SettingsView) {
        if self.has_page(view) {
            return;
        }
        let imp = self.imp();
        let hooks_run = imp.opened_hooks.borrow().len();
        match view {
            SettingsView::Category(category) => self.add_category(category),
            SettingsView::Subpage(subpage) => self.add_subpage(subpage),
        }
        let facts = imp.index_facts.borrow().clone();
        if let Some(facts) = facts {
            self.show_index_facts(&facts);
        }
        // Settings is open: the page reads now what the others read as it
        // opened. Those of a page built before then wait for that.
        if self.is_mapped() {
            for hook in imp.opened_hooks.borrow().iter().skip(hooks_run) {
                hook();
            }
        }
    }

    fn add_category(&self, category: Category) {
        let section = match category {
            Category::General => general::build(self),
            Category::Appearance => appearance::build(self),
            Category::MenusAndShortcuts => menus_shortcuts::build(self),
            Category::FilesAndFolders => files_folders::build(self),
            Category::Archives | Category::DefaultApps => {
                // The Default apps page builds the ZIP route's group,
                // which the ZIP & archives page shows.
                let (default_apps, zip_files) = default_apps::build(self);
                self.add_section(Category::Archives, archives::build(self, &zip_files));
                self.add_section(Category::DefaultApps, default_apps);
                return;
            }
            Category::Confirmations => confirmations::build(self),
            Category::Search => indexing::build(self),
            Category::About => about::build(self),
        };
        self.add_section(category, section);
    }

    /// Adds `section`, the page of `category`, to the stack, and keeps
    /// the box that holds it: a search shows every category's section on
    /// one page of results, and puts each back here when it ends.
    fn add_section(&self, category: Category, section: SettingsSection) {
        let content = self.add_named_page(category.as_str(), &section);
        self.imp().category_hosts.borrow_mut().insert(category, content);
        self.imp()
            .category_sections
            .borrow_mut()
            .insert(category, section);
    }

    fn add_subpage(&self, subpage: Subpage) {
        let section = match subpage {
            Subpage::IndexedFolders => {
                let (indexed_page, folders) = indexed_folders::build(self);
                self.imp()
                    .indexed_folders
                    .set(folders)
                    .expect("each sub-page is built once");
                indexed_page
            }
            Subpage::FolderSizes => files_folders::build_folder_sizes(),
            Subpage::Troubleshooting => troubleshooting::build(),
            Subpage::KeyboardShortcuts => keyboard_shortcuts::build(self),
        };
        if let Some(back) = section.back_button() {
            back.connect_clicked(glib::clone!(
                #[weak(rename_to = settings)]
                self,
                move |_| settings.show_view(SettingsView::Category(subpage.category()))
            ));
        }
        self.add_named_page(subpage.as_str(), &section);
        self.imp().subpages.borrow_mut().insert(subpage, section);
    }

    /// Adds `section` to the stack as `name`, scrolling on its own and
    /// laid out for the width the page last took, and returns the box that
    /// holds it. GTK works out the style of every visible widget, in sight
    /// or not, so the page stays hidden until it is shown.
    fn add_named_page(&self, name: &str, section: &SettingsSection) -> gtk::Box {
        section.fit_to_width(self.imp().page_width.get());
        let content = gtk::Box::builder().css_classes(["settings-content"]).build();
        content.append(section);
        // A row that cannot narrow further, at a large text size in a
        // narrow window, scrolls sideways rather than widening the window.
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .child(&content)
            .visible(false)
            .build();
        self.imp().pages.add_named(&scrolled, Some(name));
        content
    }

    /// Lays every section out for the width the page last took.
    pub(super) fn fit_sections_to_width(&self) {
        let width = self.imp().page_width.get();
        for section in self.all_sections() {
            section.fit_to_width(width);
        }
    }

    /// Every category's page and every sub-page built so far.
    fn all_sections(&self) -> Vec<SettingsSection> {
        let imp = self.imp();
        let categories = imp.category_sections.borrow();
        let subpages = imp.subpages.borrow();
        categories.values().chain(subpages.values()).cloned().collect()
    }
}
