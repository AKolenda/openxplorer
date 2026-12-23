// SPDX-License-Identifier: AGPL-3.0-only
//! The left side of Settings, and which page the right side shows: the
//! category list, the settings search and the keyboard.
//!
//! Ports `settingsSearch` and the section links of `renderSettingsPage` in
//! `v2.0.0:desktop/ui/app.js`. The search filters the rows of every category at
//! once and shows the matches of all of them on one page of results, each
//! category's under its name, as the settings mockup does, so nobody has
//! to look for matches category by category; "N matching settings" heads
//! the results. Of the left side only the search box changes: the category
//! list stays as it is, with no category chosen, and choosing one ends the
//! search and opens it. Enter jumps to the first match, Escape leaves the search, and arrow
//! keys move through the categories. Escape on a sub-page goes back to its
//! category.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene};

use super::category_row::CategoryRow;
use super::pages::{Category, SettingsView};
use super::search::{match_count_text, SearchQuery};
use super::section::SettingsSection;
use super::SettingsPage;
use crate::window::children;

/// The name of the page shown when no setting matches the search.
const NO_MATCHES_PAGE: &str = "no-matches";

/// The name of the page of search results.
const RESULTS_PAGE: &str = "search-results";

/// Room kept above a row the search jumps to, in pixels.
const JUMP_MARGIN: f64 = 24.0;

impl SettingsPage {
    /// Fills the category list, and connects the list, the search box and
    /// the Escape key.
    pub(super) fn build_navigation(&self) {
        let imp = self.imp();
        for category in Category::ALL {
            imp.category_list.append(&CategoryRow::new(category));
        }
        let no_matches = gtk::Label::builder()
            .label(ox_core::i18n::gettext("No settings match your search."))
            .valign(gtk::Align::Start)
            .css_classes(["settings-no-matches"])
            .build();
        imp.pages.add_named(&no_matches, Some(NO_MATCHES_PAGE));
        // The results page: "N matching settings", then the matches.
        let match_count = gtk::Label::builder()
            .xalign(0.0)
            .accessible_role(gtk::AccessibleRole::Status)
            .css_classes(["settings-match-count"])
            .visible(false)
            .build();
        let results = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["settings-results"])
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["settings-content"])
            .build();
        content.append(&match_count);
        content.append(&results);
        // A row that cannot narrow further, at a large text size in a
        // narrow window, scrolls sideways rather than widening the window.
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .child(&content)
            .build();
        imp.pages.add_named(&scrolled, Some(RESULTS_PAGE));
        imp.results.set(results).expect("the navigation is built once");
        imp.match_count
            .set(match_count)
            .expect("the navigation is built once");
        self.connect_category_list();
        self.connect_search_entry();
        self.go_back_on_escape();
    }

    fn connect_category_list(&self) {
        let list = &self.imp().category_list;
        self.leave_the_list_with_tab();
        list.connect_row_selected(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, row| {
                let Some(category) = row.and_then(category_of) else {
                    return;
                };
                // A category chosen during a search ends it and opens
                // that category.
                if page.is_searching() {
                    page.imp().view.set(SettingsView::Category(category));
                    page.imp().search_entry.set_text("");
                    return;
                }
                // Selecting the row of the category shown already, as a
                // sub-page does, keeps the page.
                if page.view().category() != category {
                    page.show_view(SettingsView::Category(category));
                }
            }
        ));
        // Enter on a category moves into its page. A click only chooses
        // it (activate-on-single-click is off in the template), so the
        // keyboard stays in the list rather than landing on the page's
        // first ⓘ, whose bubble no pointer would then close.
        list.connect_row_activated(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, _| page.focus_page()
        ));
    }

    /// Makes the category list one Tab stop, as Windows 11 Settings'
    /// list is: GTK's list box takes Tab as Down, so every category was a
    /// stop of its own and each Tab opened the next page. Tab goes on to
    /// "Back to files" and Shift+Tab back to the search; the arrow keys
    /// still move through the categories.
    fn leave_the_list_with_tab(&self) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = page)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                // Caps Lock and Num Lock make no other key: only the
                // shortcut modifiers but Shift do.
                let others =
                    (modifiers & gtk::accelerator_get_default_mod_mask()) - gdk::ModifierType::SHIFT_MASK;
                if !others.is_empty() {
                    return glib::Propagation::Proceed;
                }
                let imp = page.imp();
                match key {
                    gdk::Key::ISO_Left_Tab => {
                        imp.search_entry.grab_focus();
                    }
                    gdk::Key::Tab | gdk::Key::KP_Tab if modifiers.contains(gdk::ModifierType::SHIFT_MASK) => {
                        imp.search_entry.grab_focus();
                    }
                    gdk::Key::Tab | gdk::Key::KP_Tab => {
                        let back = &*imp.back_button;
                        if !(back.is_visible() && back.is_sensitive() && back.grab_focus()) {
                            page.focus_page();
                        }
                    }
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        ));
        self.imp().category_list.add_controller(keys);
    }

    fn connect_search_entry(&self) {
        let entry = &self.imp().search_entry;
        entry.connect_changed(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |entry| {
                page.apply_search(&entry.text());
                keep_typing_in(entry);
            }
        ));
        entry.connect_activate(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| {
                page.jump_to_first_match();
            }
        ));
        // Escape in the search box.
        entry.connect_stop_search(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| page.leave_search()
        ));
    }

    /// Escape on a sub-page returns to its category; elsewhere on the page
    /// it ends a search.
    fn go_back_on_escape(&self) {
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = page)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                if key != gdk::Key::Escape || !modifiers.is_empty() {
                    return glib::Propagation::Proceed;
                }
                page.step_back()
            }
        ));
        self.add_controller(keys);
    }

    /// Leaves a sub-page or the search, whichever is open.
    pub(super) fn step_back(&self) -> glib::Propagation {
        if let SettingsView::Subpage(subpage) = self.view() {
            self.show_view(SettingsView::Category(subpage.category()));
            self.focus_chosen_category();
            return glib::Propagation::Stop;
        }
        if self.imp().query.borrow().is_empty() {
            return glib::Propagation::Proceed;
        }
        self.leave_search();
        glib::Propagation::Stop
    }

    /// What the right side shows.
    pub(crate) fn view(&self) -> SettingsView {
        self.imp().view.get()
    }

    /// Shows `view` on the right and highlights its category on the left.
    /// While a search is typed, a category is shown as its matches among
    /// the results, and no category is highlighted.
    pub(super) fn show_view(&self, view: SettingsView) {
        let imp = self.imp();
        imp.view.set(view);
        match view {
            SettingsView::Category(category) if self.is_searching() => {
                imp.pages.set_visible_child_name(RESULTS_PAGE);
                self.scroll_to(self.category_section(category).upcast_ref());
            }
            _ => self.show_page_of(view),
        }
        self.mark_chosen_category();
    }

    /// Shows the page of `view` on the right.
    fn show_page_of(&self, view: SettingsView) {
        self.build_page(view);
        let pages = &self.imp().pages;
        if let Some(page) = pages.child_by_name(view.as_str()) {
            page.set_visible(true);
            pages.set_visible_child(&page);
        }
    }

    /// Highlights the category shown in the list, or none while a search
    /// is typed: the results are of every category, and choosing one ends
    /// the search.
    fn mark_chosen_category(&self) {
        let list = &self.imp().category_list;
        // Browse keeps a category chosen at all times; while searching,
        // Single lets the list have none.
        if self.is_searching() {
            list.set_selection_mode(gtk::SelectionMode::Single);
            list.unselect_all();
            return;
        }
        let row = self.category_list_row(self.view().category());
        if let Some(row) = row.filter(|row| !row.is_selected()) {
            list.select_row(Some(&row));
        }
        list.set_selection_mode(gtk::SelectionMode::Browse);
    }

    /// Whether a search is typed.
    fn is_searching(&self) -> bool {
        !self.imp().query.borrow().is_empty()
    }

    /// Puts every category's section on the page of results while
    /// `searching`, each under its title, and back on its own page when
    /// the search ends.
    fn gather_results(&self, searching: bool) {
        let imp = self.imp();
        let Some(results) = imp.results.get() else {
            return;
        };
        let gathered = results.first_child().is_some();
        if searching == gathered {
            return;
        }
        let sections = Category::ALL.map(|category| (category, self.category_section(category)));
        let hosts = imp.category_hosts.borrow();
        for (category, section) in sections {
            let Some(host) = hosts.get(&category) else {
                continue;
            };
            let (from, to) = if searching {
                (host, results)
            } else {
                (results, host)
            };
            from.remove(&section);
            to.append(&section);
            section.set_searching(searching);
            section.set_visible(true);
        }
    }

    /// The page of `category`, built now if it was not.
    ///
    /// # Panics
    ///
    /// Never: the page is built first.
    pub(super) fn category_section(&self, category: Category) -> SettingsSection {
        self.build_page(SettingsView::Category(category));
        self.imp()
            .category_sections
            .borrow()
            .get(&category)
            .cloned()
            .expect("the page is built")
    }

    /// Types `text` into the settings search, as the user would.
    pub(crate) fn search(&self, text: &str) {
        self.build_pages_once();
        self.imp().search_entry.set_text(text);
    }

    /// Moves keyboard focus into the settings search (Ctrl+F on the page).
    pub(crate) fn focus_search(&self) {
        self.imp().search_entry.grab_focus();
    }

    /// Filters every category's rows by `typed`, and shows the categories
    /// with matches, their counts and the first page that has any.
    fn apply_search(&self, typed: &str) {
        self.filter_by(typed);
        self.show_search_results();
    }

    /// Filters the rows again by the search typed, as a setting brought a
    /// row or took one away: the results keep their place, unless the
    /// last match went or the first came back.
    pub(super) fn search_again(&self) {
        if !self.is_searching() {
            return;
        }
        let any_match = || {
            Category::ALL
                .into_iter()
                .any(|category| self.matches_in(category) > 0)
        };
        let matched = any_match();
        let typed = self.imp().search_entry.text();
        self.filter_by(&typed);
        if any_match() != matched {
            self.show_search_results();
        }
    }

    /// Filters every category's rows by `typed`, and marks the categories
    /// with matches and their counts.
    fn filter_by(&self, typed: &str) {
        let imp = self.imp();
        let mut query = SearchQuery::parse(typed);
        self.gather_results(!query.is_empty());
        // Several words: first where settings are named; descriptions
        // count only when no setting names them all.
        let mut total = 0;
        if let Some(by_names) = query.by_names() {
            total = self.filter_categories(&by_names);
            if total > 0 {
                query = by_names;
            }
        }
        if total == 0 {
            total = self.filter_categories(&query);
        }
        imp.match_count().set_text(&match_count_text(total));
        imp.match_count().set_visible(!query.is_empty());
        imp.query.replace(query);
        self.mark_chosen_category();
    }

    /// Shows the settings of every category that match `query`, with
    /// each category's count and title, and returns how many match.
    fn filter_categories(&self, query: &SearchQuery) -> usize {
        let mut total = 0;
        for category_row in self.category_rows() {
            let section = self.category_section(category_row.category());
            let matches = section.apply_query(query);
            category_row.set_matches(matches);
            // Among the results, a category without matches leaves out
            // its title too.
            section.set_visible(query.is_empty() || matches > 0);
            total += matches;
        }
        total
    }

    /// Shows the results from the top, or says that nothing matches. The
    /// page the user was on stays chosen, so ending the search returns to
    /// it.
    fn show_search_results(&self) {
        let imp = self.imp();
        if !self.is_searching() {
            self.show_page_of(self.view());
            return;
        }
        let any_match = Category::ALL
            .into_iter()
            .any(|category| self.matches_in(category) > 0);
        if !any_match {
            imp.pages.set_visible_child_name(NO_MATCHES_PAGE);
            return;
        }
        imp.pages.set_visible_child_name(RESULTS_PAGE);
        if let Some(scrolled) = self.shown_scroller() {
            scrolled.vadjustment().set_value(0.0);
        }
    }

    /// The scrolled page the right side shows now.
    fn shown_scroller(&self) -> Option<gtk::ScrolledWindow> {
        self.imp()
            .pages
            .visible_child()
            .and_downcast::<gtk::ScrolledWindow>()
    }

    /// How many rows of `category` match the search typed now.
    fn matches_in(&self, category: Category) -> usize {
        let row = self.category_list_row(category);
        row.map_or(0, |row| row.matches())
    }

    /// The rows of the category list, top to bottom.
    pub(super) fn category_rows(&self) -> Vec<CategoryRow> {
        let rows = children(&*self.imp().category_list);
        rows.filter_map(|row| row.downcast::<CategoryRow>().ok())
            .collect()
    }

    /// The list row of `category`.
    pub(super) fn category_list_row(&self, category: Category) -> Option<CategoryRow> {
        let rows = self.category_rows();
        rows.into_iter().find(|row| row.category() == category)
    }

    /// Shows the first setting, a status card or a row, that matches the
    /// search and gives its control keyboard focus, as Enter in the Python
    /// app's search clicked the first result. False when nothing matches.
    pub(super) fn jump_to_first_match(&self) -> bool {
        if self.imp().query.borrow().is_empty() {
            return false;
        }
        let first_match = Category::ALL.into_iter().find_map(|category| {
            let target = self.category_section(category).first_match()?;
            Some((category, target))
        });
        let Some((category, target)) = first_match else {
            return false;
        };
        self.show_view(SettingsView::Category(category));
        target.jump_here();
        self.scroll_to(target.widget());
        true
    }

    /// Scrolls the shown page so `setting` is near its top, once the page
    /// has been laid out.
    pub(super) fn scroll_to(&self, setting: &gtk::Widget) {
        let Some(scrolled) = self.shown_scroller() else {
            return;
        };
        let setting = setting.downgrade();
        glib::idle_add_local_once(move || {
            let content = scrolled.child().and_then(|viewport| viewport.first_child());
            let (Some(setting), Some(content)) = (setting.upgrade(), content) else {
                return;
            };
            let top = setting.compute_point(&content, &graphene::Point::zero());
            if let Some(top) = top {
                scrolled.vadjustment().set_value(f64::from(top.y()) - JUMP_MARGIN);
            }
        });
    }

    /// Empties the search, which shows every row again and highlights the
    /// category shown, and puts keyboard focus back on the category list.
    fn leave_search(&self) {
        self.imp().search_entry.set_text("");
        self.focus_chosen_category();
    }

    /// Gives the chosen category's row in the list keyboard focus.
    pub(super) fn focus_chosen_category(&self) {
        if let Some(row) = self.imp().category_list.selected_row() {
            row.grab_focus();
        }
    }

    /// Moves keyboard focus to the first control of the page shown, when
    /// Enter is pressed on its category.
    fn focus_page(&self) {
        if let Some(page) = self.imp().pages.visible_child() {
            page.child_focus(gtk::DirectionType::TabForward);
        }
    }
}

/// The category a row of the category list stands for.
fn category_of(row: &gtk::ListBoxRow) -> Option<Category> {
    row.downcast_ref::<CategoryRow>().map(CategoryRow::category)
}

/// Moves the keyboard into `entry` when a search was started by typing
/// elsewhere on the page, which the search box's key capture passes on to
/// it without moving the keyboard: the rest of what is typed, a space
/// too, then goes into the search instead of to the category list, where
/// Space would choose a category and end the search. Nothing is selected
/// and the cursor stays after the text, so typing goes on where it was.
fn keep_typing_in(entry: &gtk::SearchEntry) {
    if entry.text().is_empty() || entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
        return;
    }
    let Some(text) = entry.delegate().and_downcast::<gtk::Text>() else {
        return;
    };
    if text.grab_focus_without_selecting() {
        entry.set_position(-1);
    }
}
