// SPDX-License-Identifier: AGPL-3.0-only
//! The Settings page: the page of the category chosen.
//!
//! Settings is a location of the browsing window, shown where a folder's
//! files are, as Windows 11 shows Control Panel in File Explorer: the
//! window keeps its navigation row and navigation pane, each view of the
//! page is a location of its own ([`pages::SettingsView`]), and the
//! window's search box searches the settings ([`SettingsPage::search_with`]).
//!
//! Ports `renderSettingsPage`, `settingsSearch` and `appendV07Settings` in
//! `v2.0.0:desktop/ui/app.js`, laid out as the owner asked (SET-019 and the
//! settings mockup its note names): only the chosen category is shown,
//! as flat groups of one-line rows, the details of each in an ⓘ bubble
//! ([`info_bubble`]) and the rarely changed ones folded away. A search
//! shows the matching settings of every category on one page of results.
//! [`SettingsPage`] is a `GtkBox` subclass whose frame is the template
//! `resources/ui/settings-page.ui`; each category builds its page in a
//! module of its own ([`general`], [`appearance`], [`menus_shortcuts`],
//! [`files_folders`], [`archives`], [`confirmations`], [`indexing`],
//! [`default_apps`] with [`brave`], [`about`]) as a [`section::SettingsSection`], from the
//! pieces in [`row`], [`group`], [`parts`] and [`choice_list`]. The list
//! and the search are in [`navigation`].
//!
//! A window builds the page the first time Settings is shown
//! ([`building`]). Every row reads and writes the shared settings file
//! through ox-core, with the Python app's keys and checks, so both apps
//! stay in step, and changes show at once in every window.

mod about;
mod appearance;
mod archives;
mod backup;
mod bindings;
mod brave;
mod building;
mod choice_list;
mod confirmations;
mod default_apps;
mod file_icons;
mod files_folders;
mod general;
mod group;
mod indexed_folders;
mod indexing;
mod info_bubble;
mod keyboard_shortcuts;
mod menus_shortcuts;
mod navigation;
mod pages;
mod parts;
mod radio_cards;
mod row;
mod search;

/// Reads `typed` as the Settings search box's words, for the fuzz targets.
#[cfg(feature = "fuzzing")]
pub(crate) fn fuzz_search(typed: &str) {
    let _ = search::SearchQuery::parse(typed);
}
mod section;
mod startup;
mod status_card;
mod troubleshooting;
mod window_decorations;
mod windows_mode;
mod wrap_layout;

#[cfg(test)]
mod tests;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::search::IndexRoot;
use ox_core::settings::Preferences;

use crate::app_context::AppContext;

pub(crate) use choice_list::ChoiceButton;
pub(crate) use indexed_folders::{index_candidates, CandidateSources, IndexCandidate};
#[cfg(test)]
pub(crate) use pages::Subpage;
pub(crate) use pages::{Category, SettingsView};
pub(crate) use row::PageWidth;

/// Emitted when the page shows another view, for the window, which makes
/// it the tab's location.
const VIEW_CHANGED: &str = "view-changed";
/// Emitted with a message for the window's message line.
const MESSAGE: &str = "message";
/// Emitted with a message for the window's message line that an action
/// finished, which Settings may ask to leave out.
const FINISHED: &str = "finished";

/// The class of the page in a narrow window, which narrows the category
/// list (`resources/skin/settings.css`).
const NARROW_CLASS: &str = "narrow";

/// A handler the page connected to an object that outlives it: the
/// shared skin or context.
#[derive(Debug)]
struct SharedHandler {
    /// What the handler is connected to.
    object: glib::Object,
    /// The handler, disconnected when the page goes away.
    id: glib::SignalHandlerId,
}

/// Updates a control from the preferences as last read or saved
/// ([`SettingsPage::follow_preferences`]).
type PreferenceFollower = Box<dyn Fn(&Preferences)>;

/// Work to do each time Settings opens, such as reading which app opens
/// folders now.
type OpenedHook = Box<dyn Fn()>;

/// The folders the search index has and can take, as
/// [`SettingsPage::show_indexed_folders`] was last given them.
#[derive(Debug)]
struct IndexFacts {
    candidates: Vec<IndexCandidate>,
    roots: Vec<IndexRoot>,
    origin: Option<String>,
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};
    use std::collections::HashMap;
    use std::sync::OnceLock;

    use gtk::glib;
    use gtk::glib::subclass::Signal;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    use super::indexed_folders::IndexedFolders;
    use super::indexing::ThisFolder;
    use super::pages::{Category, SettingsView, Subpage};
    use super::row::PageWidth;
    use super::search::SearchQuery;
    use super::section::SettingsSection;
    use super::{OpenedHook, PreferenceFollower, SharedHandler, FINISHED, MESSAGE, VIEW_CHANGED};
    use crate::app_context::AppContext;

    /// Private state of [`super::SettingsPage`].
    #[derive(Default, gtk::CompositeTemplate)]
    #[template(file = "../resources/ui/settings-page.ui")]
    pub(crate) struct SettingsPage {
        /// The window's search box, which searches the settings while
        /// Settings is in front (`SettingsPage::search_with`).
        pub(super) search_field: OnceCell<gtk::SearchEntry>,
        /// Whether Settings is the page in front, so the search box's text
        /// is a settings search.
        pub(super) in_front: Cell<bool>,
        /// Set while the page shows the view of the tab's location, which
        /// is then no change to tell the window about.
        pub(super) follows_location: Cell<bool>,
        /// How many settings of each category match the search typed.
        pub(super) matches: RefCell<HashMap<Category, usize>>,
        /// Set while a tab's search is put back, which leaves the keyboard
        /// where it is.
        pub(super) restores_search: Cell<bool>,
        /// One page per category and sub-page, and the no-match page.
        #[template_child]
        pub(super) pages: TemplateChild<gtk::Stack>,
        /// The windows' shared state, set by `SettingsPage::bind`.
        pub(super) context: OnceCell<AppContext>,
        /// Set once the categories and sub-pages are built, the first time
        /// Settings is shown.
        pub(super) is_built: Cell<bool>,
        /// The width the page was last fitted to, which the sections take
        /// when they are built.
        pub(super) page_width: Cell<PageWidth>,
        /// The categories' pages.
        pub(super) category_sections: RefCell<HashMap<Category, SettingsSection>>,
        /// The box on each category's own page that holds its section
        /// while no search is typed.
        pub(super) category_hosts: RefCell<HashMap<Category, gtk::Box>>,
        /// The page of search results, where every category's section is
        /// while a search is typed.
        pub(super) results: OnceCell<gtk::Box>,
        /// "3 matching settings", at the top of the search results.
        pub(super) match_count: OnceCell<gtk::Label>,
        /// The sub-pages.
        pub(super) subpages: RefCell<HashMap<Subpage, SettingsSection>>,
        /// What the right side shows.
        pub(super) view: Cell<SettingsView>,
        /// What the settings search looks for.
        pub(super) query: RefCell<SearchQuery>,
        /// The folders the search index keeps and can take.
        pub(super) indexed_folders: OnceCell<IndexedFolders>,
        /// Search's "Cache this folder for search" and its folder.
        pub(super) this_folder: OnceCell<ThisFolder>,
        /// The folders to index as the window last listed them, for the
        /// pages built later.
        pub(super) index_facts: RefCell<Option<std::rc::Rc<super::IndexFacts>>>,
        /// The folder shown before Settings opened, where a typed folder
        /// to index starts.
        pub(super) index_origin: RefCell<Option<String>>,
        /// Controls that show a preference.
        pub(super) followers: RefCell<Vec<PreferenceFollower>>,
        /// Set while the controls show the current preferences, so their
        /// change handlers save nothing.
        pub(super) showing_preferences: Cell<bool>,
        /// Work to do each time Settings opens.
        pub(super) opened_hooks: RefCell<Vec<OpenedHook>>,
        /// On the shared skin and context, which outlive the page.
        pub(super) handlers: RefCell<Vec<SharedHandler>>,
    }

    impl std::fmt::Debug for SettingsPage {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter
                .debug_struct("SettingsPage")
                .field("view", &self.view.get())
                .field("query", &self.query.borrow())
                .finish_non_exhaustive()
        }
    }

    impl SettingsPage {
        /// "3 matching settings", at the top of the search results.
        ///
        /// # Panics
        ///
        /// Before the navigation is built with the page.
        pub(super) fn match_count(&self) -> &gtk::Label {
            self.match_count
                .get()
                .expect("the navigation is built with the page")
        }

        /// The box a settings search is typed in.
        ///
        /// # Panics
        ///
        /// Before the window gave the page its search box.
        pub(crate) fn search_entry(&self) -> &gtk::SearchEntry {
            self.search_field
                .get()
                .expect("the window gives the page its search box when it is created")
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SettingsPage {
        const NAME: &'static str = "OxSettingsPage";
        type Type = super::SettingsPage;
        type ParentType = gtk::Box;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(page: &glib::subclass::InitializingObject<Self>) {
            page.init_template();
        }
    }

    impl ObjectImpl for SettingsPage {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    Signal::builder(VIEW_CHANGED).build(),
                    Signal::builder(MESSAGE)
                        .param_types([String::static_type()])
                        .build(),
                    Signal::builder(FINISHED)
                        .param_types([String::static_type()])
                        .build(),
                ]
            })
        }

        fn constructed(&self) {
            self.parent_constructed();
            crate::i18n::translate_template(&*self.obj(), "settings-page.ui");
        }

        fn dispose(&self) {
            for handler in self.handlers.take() {
                handler.object.disconnect(handler.id);
            }
            self.followers.take();
            self.opened_hooks.take();
        }
    }

    impl WidgetImpl for SettingsPage {
        /// Settings is shown: the first time, the page builds its
        /// sections; every time, it reads what may have changed while it
        /// was hidden.
        fn map(&self) {
            self.obj().build_pages_once();
            self.parent_map();
            self.obj().refresh();
        }
    }

    impl BoxImpl for SettingsPage {}
}

glib::wrapper! {
    /// The Settings page of one window.
    pub(crate) struct SettingsPage(ObjectSubclass<imp::SettingsPage>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl SettingsPage {
    /// Makes `entry`, the search box of the window's navigation row, the
    /// box a settings search is typed in while Settings is in front
    /// ([`Self::set_in_front`]): the page has no search box of its own.
    ///
    /// # Panics
    ///
    /// When called twice.
    pub(crate) fn search_with(&self, entry: &gtk::SearchEntry) {
        self.imp()
            .search_field
            .set(entry.clone())
            .expect("a settings page is given its search box once");
        // Typing anywhere on the page outside a text field starts a
        // settings search, as in GNOME Settings.
        entry.set_key_capture_widget(Some(self));
    }

    /// Settings came to the front of the window, or left it. Behind
    /// another page, what the search box holds is no settings search, and
    /// a search typed before ends.
    pub(crate) fn set_in_front(&self, in_front: bool) {
        let was_in_front = self.imp().in_front.replace(in_front);
        if was_in_front && !in_front {
            self.end_search();
        }
    }

    /// Whether Settings is the page in front.
    pub(super) fn is_in_front(&self) -> bool {
        self.imp().in_front.get()
    }

    /// Shows the settings `context` shares, and keeps the rows showing its
    /// values from now on. The rows are built the first time Settings is
    /// shown or opened.
    ///
    /// # Panics
    ///
    /// When called twice: a page belongs to one window's context.
    pub(crate) fn bind(&self, context: &AppContext) {
        self.imp()
            .context
            .set(context.clone())
            .expect("a settings page is bound once");
        self.follow_shared_state();
    }

    /// The windows' shared state.
    pub(super) fn context(&self) -> &AppContext {
        self.imp()
            .context
            .get()
            .expect("the window binds its settings page when it is created")
    }

    /// Calls `on_changed` when the page itself shows another view: a
    /// page one of a category's rows opened
    /// opened, or the way back from one. Not for a view the window asked
    /// for ([`Self::show_location`]).
    pub(crate) fn connect_view_changed(&self, on_changed: impl Fn(SettingsView) + 'static) {
        self.connect_local(VIEW_CHANGED, false, move |values| {
            let page = values.first().and_then(|value| value.get::<SettingsPage>().ok());
            if let Some(page) = page {
                on_changed(page.view());
            }
            None
        });
    }

    /// Calls `show` with every message for the window's message line,
    /// and `show_finished` with those that say an action finished.
    pub(crate) fn connect_message(
        &self,
        show: impl Fn(&str) + 'static,
        show_finished: impl Fn(&str) + 'static,
    ) {
        let message_of = |values: &[glib::Value]| values.get(1).and_then(|value| value.get::<String>().ok());
        self.connect_local(MESSAGE, false, move |values| {
            show(message_of(values).as_deref().unwrap_or_default());
            None
        });
        self.connect_local(FINISHED, false, move |values| {
            show_finished(message_of(values).as_deref().unwrap_or_default());
            None
        });
    }

    /// Shows `view`, the page of the location the tab in front is at.
    /// The window calls this for every Settings location it shows; the
    /// page tells it of no change then.
    pub(crate) fn show_location(&self, view: SettingsView) {
        // Built here too: a window opened at Settings is not shown yet.
        self.build_pages_once();
        if self.view() == view {
            return;
        }
        let imp = self.imp();
        imp.follows_location.set(true);
        self.show_view(view);
        imp.follows_location.set(false);
    }

    /// Gives the page shown the keyboard, so Escape and typing reach
    /// Settings at once.
    pub(crate) fn take_focus(&self) {
        self.build_pages_once();
        self.focus_chosen_category();
    }

    /// What the settings search box holds, for tests.
    #[cfg(test)]
    pub(crate) fn search_text(&self) -> String {
        self.imp().search_entry().text().to_string()
    }

    /// Lists the indexed `roots` and the other `candidates` on the Indexed
    /// folders page; a folder typed there starts at `origin`, the folder
    /// shown before Settings.
    pub(crate) fn show_indexed_folders(
        &self,
        candidates: &[IndexCandidate],
        roots: &[IndexRoot],
        origin: Option<&str>,
    ) {
        let imp = self.imp();
        imp.index_origin.replace(origin.map(str::to_owned));
        let facts = std::rc::Rc::new(IndexFacts {
            candidates: candidates.to_vec(),
            roots: roots.to_vec(),
            origin: origin.map(str::to_owned),
        });
        imp.index_facts.replace(Some(std::rc::Rc::clone(&facts)));
        self.show_index_facts(&facts);
    }

    /// Shows `facts` on the pages built so far.
    fn show_index_facts(&self, facts: &IndexFacts) {
        if let Some(folders) = self.imp().indexed_folders.get() {
            folders.show(&facts.candidates, &facts.roots, self);
        }
        self.show_this_folder(&facts.candidates, &facts.roots, facts.origin.as_deref());
    }

    /// The folder shown before Settings opened, if any.
    pub(super) fn index_origin(&self) -> Option<String> {
        self.imp().index_origin.borrow().clone()
    }

    /// Lays every page out for a window `width` wide, and the pages built
    /// later too.
    pub(crate) fn fit_to_width(&self, width: PageWidth) {
        self.imp().page_width.set(width);
        self.fit_sections_to_width();
        match width {
            PageWidth::Roomy => self.remove_css_class(NARROW_CLASS),
            PageWidth::Narrow => self.add_css_class(NARROW_CLASS),
        }
    }
}
