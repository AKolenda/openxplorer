// SPDX-License-Identifier: AGPL-3.0-only
//! Which page Settings shows, the settings search and the keyboard.
//!
//! Ports `settingsSearch` and the section links of `renderSettingsPage` in
//! `v2.0.0:desktop/ui/app.js`. The search filters the rows of every category at
//! once and shows the matches of all of them on one page of results, each
//! category's under its name, as the settings mockup does, so nobody has
//! to look for matches category by category; "N matching settings" heads
//! the results. The search is typed in the window's search box, which
//! searches the settings while Settings is in front. Enter jumps to the
//! first match and Escape leaves the search. The list of categories is not
//! part of the page: the window shows it beside the page, where the
//! navigation pane is for a folder (`window/settings_column.rs`), and the
//! chevron after the Settings crumb lists them too. Escape on a
//! sub-page goes back to its category. Every view shown tells the window, which makes it the tab's
//! location ([`SettingsPage::connect_view_changed`]).

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene};

use super::pages::{Category, SettingsView};
use super::search::{match_count_text, SearchQuery};
use super::section::SettingsSection;
use super::{SettingsPage, VIEW_CHANGED};

/// The name of the page shown when no setting matches the search.
const NO_MATCHES_PAGE: &str = "no-matches";

/// The name of the page of search results.
const RESULTS_PAGE: &str = "search-results";

/// Room kept above a row the search jumps to, in pixels.
const JUMP_MARGIN: f64 = 24.0;

impl SettingsPage {
    /// Adds the pages of the search, and connects the search box and the
    /// Escape key.
    pub(super) fn build_navigation(&self) {
        let imp = self.imp();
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
        self.connect_search_entry();
        self.go_back_on_escape();
        self.take_keyboard_on_click();
    }

    /// Follows the window's search box while Settings is in front: what
    /// is typed there then is a settings search.
    fn connect_search_entry(&self) {
        let entry = self.imp().search_entry();
        entry.connect_changed(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |entry| {
                if page.is_in_front() {
                    page.apply_search(&entry.text());
                    if !page.imp().restores_search.get() {
                        keep_typing_in(entry);
                    }
                }
            }
        ));
        entry.connect_activate(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| {
                if !page.is_in_front() {
                    return;
                }
                if page.is_searching() {
                    page.jump_to_first_match();
                }
            }
        ));
        // Escape in the search box.
        entry.connect_stop_search(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| {
                if page.is_in_front() {
                    page.leave_search();
                }
            }
        ));
    }

    /// Ends a search as Settings leaves the front: the search box is the
    /// window's, which empties it for the page shown next.
    pub(super) fn end_search(&self) {
        if self.imp().is_built.get() && self.is_searching() {
            self.apply_search("");
        }
    }

    /// A click anywhere on the page takes the keyboard out of the search
    /// box or the address bar, as a click in a folder's files does: onto
    /// Settings as a whole, before the control clicked takes it itself if
    /// it does. What is typed in the search box and its results stay.
    fn take_keyboard_on_click(&self) {
        let click = gtk::GestureClick::new();
        click.set_button(gdk::BUTTON_PRIMARY);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        click.connect_pressed(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_, _, _, _| {
                if !page.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
                    page.focus_itself();
                }
            }
        ));
        self.add_controller(click);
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

    /// Keeps `view` as what Settings shows, and tells the window of a
    /// change the page made itself.
    fn set_view(&self, view: SettingsView) {
        let imp = self.imp();
        let changed = imp.view.replace(view) != view;
        if changed && !imp.follows_location.get() {
            self.emit_by_name::<()>(VIEW_CHANGED, &[]);
        }
    }

    /// Shows the page of `view`. While a search is typed, a category is
    /// shown as its matches among the results.
    pub(super) fn show_view(&self, view: SettingsView) {
        let imp = self.imp();
        self.hold_keyboard();
        self.set_view(view);
        match view {
            SettingsView::Category(category) if self.is_searching() => {
                imp.pages.set_visible_child_name(RESULTS_PAGE);
                self.scroll_to(self.category_section(category).upcast_ref());
            }
            _ => self.show_page_of(view),
        }
    }

    /// Shows the page of `view`.
    fn show_page_of(&self, view: SettingsView) {
        self.build_page(view);
        let pages = &self.imp().pages;
        if let Some(page) = pages.child_by_name(view.as_str()) {
            page.set_visible(true);
            pages.set_visible_child(&page);
        }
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
        self.hold_keyboard();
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
        self.imp().search_entry().set_text(text);
    }

    /// Puts back the search `text` this Settings tab had when the user
    /// left it for another tab, with its results, and leaves the keyboard
    /// where it is.
    pub(crate) fn restore_search(&self, text: &str) {
        let imp = self.imp();
        imp.restores_search.set(true);
        self.search(text);
        imp.restores_search.set(false);
    }

    /// Filters every category's rows by `typed`, and shows the matches of
    /// every category as one page of results.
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
        let typed = self.imp().search_entry().text();
        self.filter_by(&typed);
        if any_match() != matched {
            self.show_search_results();
        }
    }

    /// Filters every category's rows by `typed`, and counts each
    /// category's matches.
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
    }

    /// Shows the settings of every category that match `query`, each
    /// category under its title, and returns how many match.
    fn filter_categories(&self, query: &SearchQuery) -> usize {
        let mut total = 0;
        for category in Category::ALL {
            let section = self.category_section(category);
            let matches = section.apply_query(query);
            self.imp().matches.borrow_mut().insert(category, matches);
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

    /// The scrolled page shown now.
    fn shown_scroller(&self) -> Option<gtk::ScrolledWindow> {
        self.imp()
            .pages
            .visible_child()
            .and_downcast::<gtk::ScrolledWindow>()
    }

    /// How many rows of `category` match the search typed now.
    pub(super) fn matches_in(&self, category: Category) -> usize {
        let matches = self.imp().matches.borrow();
        matches.get(&category).copied().unwrap_or(0)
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

    /// Empties the search, which shows every row of the page shown
    /// again, and puts keyboard focus back on that page.
    fn leave_search(&self) {
        self.imp().search_entry().set_text("");
        self.focus_chosen_category();
    }

    /// Takes the keyboard from a control of the page shown onto Settings
    /// as a whole, before that page gives way to another or its sections
    /// move to the search results: GTK hands the keyboard of a widget that
    /// hides to the next control it finds, the first of the page shown
    /// next, and complains when a widget is moved with the keyboard on it.
    fn hold_keyboard(&self) {
        let within = self.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN);
        if within && !self.has_focus() {
            self.focus_itself();
        }
    }

    /// Puts the keyboard on Settings as a whole, from where Tab goes to
    /// the first control of the page shown and typing starts a search.
    /// Not through `grab_focus`, which a box hands on to its first
    /// control.
    pub(super) fn focus_itself(&self) {
        if let Some(root) = self.root() {
            root.set_focus(Some(self));
        }
    }

    /// Gives Settings keyboard focus, as a whole. The keyboard stays
    /// where it is when it is on a control of the page shown already.
    pub(super) fn focus_chosen_category(&self) {
        if !self.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {
            self.focus_itself();
        }
    }
}

/// Moves the keyboard into `entry` when a search was started by typing
/// elsewhere on the page, which the search box's key capture passes on to
/// it without moving the keyboard: the rest of what is typed, a space
/// too, then goes into the search instead of to the page. Nothing is selected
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
