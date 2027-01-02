// SPDX-License-Identifier: AGPL-3.0-only
//! The app's modal dialog: a title, a message, fields, an error line and
//! buttons.
//!
//! Ports `showModal`, `showMessage` and `textField` of `v2.0.0:desktop/ui/app.js`
//! with `.modal` of `v2.0.0:desktop/ui/style.css`, refined to the `ContentDialog`
//! of `WinUI` (`native/docs/ui-spec.md` §4.11). The behaviour follows
//! `showModal` and ACC-004:
//!
//! - The first text field has focus with its text selected; without one,
//!   the first button (Cancel) has it, so Enter never confirms a
//!   destructive question by accident.
//! - Enter in a text field presses the primary button.
//! - Escape, the Cancel button and closing the window answer "cancelled";
//!   while the answer is carried out ([`Dialog::set_busy`]) the buttons
//!   are disabled and closing also cancels the running operation, so a
//!   stalled share cannot hold the dialog open. Work that cannot be
//!   cancelled, such as connecting a share, runs with [`Dialog::run`]:
//!   its button reads "Connecting…" meanwhile, Cancel stays usable, and
//!   cancelling drops the work so a late success is ignored.
//! - An error stays inside the dialog, which stays open for another try
//!   ([`Dialog::show_error`]).
//! - Opening a dialog closes the browser window's menus and ends its
//!   type-to-select prefix; closing it gives keyboard focus back to the
//!   control that had it (ACC-005), as GTK keeps a window's focus widget
//!   while a modal dialog covers it.
//!
//! [`Dialog`] is a `GtkWindow` subclass whose layout is the template
//! `resources/ui/dialog.ui`. It is a window of its own, modal and
//! transient for the browser window, so the desktop attaches and dims it
//! as it does every GNOME dialog, and the browser window's shortcuts do
//! not reach through it. A caller awaits [`Dialog::next_response`] on the
//! main loop, so nothing blocks while the dialog is open.

use std::future::Future;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ox_core::transfer::Cancellation;

use super::fields::{check_box, field_caption, wrapped_label};
use crate::window::{BrowserWindow, ButtonStyle};

/// A button of one dialog, as [`Dialog::next_response`] reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DialogButton(usize);

/// The size of the close glyph in a titled dialog's title bar, as in the
/// Properties window's.
const CLOSE_GLYPH: i32 = 12;

/// How wide the widest scroll bar of a dialog's body is, under the pointer
/// or always shown (base.css §4.12).
const SCROLL_BAR_ROOM: i32 = 12;

/// The answer a button, Escape or closing the window gives.
type Answer = Option<DialogButton>;

#[cfg(test)]
mod probes;

mod imp {
    use std::cell::RefCell;

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use ox_core::transfer::Cancellation;

    use super::Answer;
    use crate::dialog::DialogFrame;

    /// Private state of [`super::Dialog`].
    #[derive(Debug, gtk::CompositeTemplate)]
    #[template(file = "../../resources/ui/dialog.ui")]
    pub(crate) struct Dialog {
        /// The heading, message, fields, error line and buttons; its body
        /// scrolls, capped to the parent window's height.
        #[template_child]
        pub(super) frame: TemplateChild<DialogFrame>,
        /// The buttons, in the order added; a [`super::DialogButton`] is
        /// an index into it.
        pub(super) buttons: RefCell<Vec<gtk::Button>>,
        /// Where buttons, Escape and closing send their answer.
        pub(super) answers: async_channel::Sender<Answer>,
        /// Where [`super::Dialog::next_response`] reads it.
        pub(super) answer_queue: async_channel::Receiver<Answer>,
        /// The operation carrying out an answer, while it runs; closing
        /// the dialog cancels it.
        pub(super) running: RefCell<Option<Cancellation>>,
        /// The work [`super::Dialog::run`] started, while it runs;
        /// cancelling the dialog drops it.
        pub(super) work: RefCell<Option<glib::JoinHandle<()>>>,
        /// The button that started the work, disabled meanwhile, with its
        /// own label to show again.
        pub(super) busy_button: RefCell<Option<(gtk::Button, glib::GString)>>,
    }

    impl Default for Dialog {
        fn default() -> Self {
            let (answers, answer_queue) = async_channel::unbounded();
            Self {
                frame: TemplateChild::default(),
                buttons: RefCell::default(),
                answers,
                answer_queue,
                running: RefCell::default(),
                work: RefCell::default(),
                busy_button: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Dialog {
        const NAME: &'static str = "OxDialog";
        type Type = super::Dialog;
        type ParentType = gtk::Window;

        fn class_init(klass: &mut Self::Class) {
            DialogFrame::ensure_type();
            klass.bind_template();
        }

        fn instance_init(dialog: &glib::subclass::InitializingObject<Self>) {
            dialog.init_template();
        }
    }

    impl ObjectImpl for Dialog {
        fn constructed(&self) {
            self.parent_constructed();
            crate::i18n::translate_template(&*self.obj(), "dialog.ui");
            // Escape closes the dialog, which cancels it (`closeModal` in
            // app.js).
            self.obj().add_controller(crate::modal::escape_closes());
            crate::modal::tab_goes_round(&*self.obj());
            self.obj().add_controller(crate::modal::f4_shows_a_list());
        }

        fn dispose(&self) {
            // A dialog destroyed with its browser window cancels, so the
            // command awaiting it ends instead of waiting forever. After
            // `finish` nobody listens any more, which is fine.
            let _ = self.answers.try_send(None);
        }
    }

    impl WidgetImpl for Dialog {
        /// Fits the dialog to its parent window before its first frame, as
        /// it is realized when it shows.
        fn realize(&self) {
            crate::modal::fit_to_parent(&*self.obj(), &self.frame.scroller());
            self.parent_realize();
        }
    }

    impl WindowImpl for Dialog {
        fn close_request(&self) -> glib::Propagation {
            if let Some(running) = self.running.take() {
                running.cancel();
            }
            self.obj().drop_work();
            // Closing is a cancellation; a caller that already has its
            // answer has stopped listening, which is fine.
            let _ = self.answers.try_send(None);
            self.parent_close_request()
        }
    }
}

glib::wrapper! {
    /// A modal dialog over a browser window.
    pub(crate) struct Dialog(ObjectSubclass<imp::Dialog>)
        @extends gtk::Window, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Native,
            gtk::Root, gtk::ShortcutManager;
}

impl Dialog {
    /// A dialog over `parent` with the heading `title` and `message`
    /// under it; an empty message is not shown. Add fields and buttons,
    /// then [`Self::open`] it.
    pub(crate) fn new(parent: &impl IsA<gtk::Window>, title: &str, message: &str) -> Self {
        let dialog: Self = glib::Object::builder()
            .property("transient-for", parent)
            .property("title", title)
            .build();
        crate::window::follow_text_size_keys(&dialog);
        let frame = &dialog.imp().frame;
        frame.set_title(title);
        frame.set_message(message);
        // A question without fields has no body: its empty scroller would
        // still take the room of a scroll bar.
        frame.scroller().set_visible(false);
        dialog.update_relation(&[gtk::accessible::Relation::LabelledBy(&[frame
            .title_label()
            .upcast_ref()])]);
        dialog
    }

    /// Makes the dialog an alert for screen readers, as a question the app
    /// asks by itself: its role is an alert dialog, named by its heading
    /// and described by its message, so both are read out when it opens.
    pub(crate) fn make_alert(&self) {
        self.set_accessible_role(gtk::AccessibleRole::AlertDialog);
        let message = self.imp().frame.message_label();
        self.update_relation(&[gtk::accessible::Relation::DescribedBy(&[message.upcast_ref()])]);
    }

    /// A dialog over `parent` laid out as a Windows dialog window rather
    /// than a `ContentDialog`: `title` is in a title bar of its own, with
    /// a close button, and not over the body. Format and Map network
    /// drive are such windows in Windows: the title bar shows
    /// it is a window of its own, which can be moved anywhere, even off
    /// its parent, while it stays modal to that window alone (the
    /// parent's window group, [`BrowserWindow`]).
    pub(crate) fn with_title_bar(parent: &impl IsA<gtk::Window>, title: &str, message: &str) -> Self {
        let dialog = Self::new(parent, title, message);
        dialog.add_css_class("titled");
        dialog.imp().frame.title_label().set_visible(false);
        dialog.set_titlebar(Some(&dialog.title_bar(title)));
        dialog
    }

    /// A dialog window like [`Self::with_title_bar`], `caption` in its
    /// title bar, with `heading` over `message`, as Windows' "Network
    /// Error" is laid out.
    pub(crate) fn with_caption(
        parent: &impl IsA<gtk::Window>,
        caption: &str,
        heading: &str,
        message: &str,
    ) -> Self {
        let dialog = Self::with_title_bar(parent, caption, message);
        // Windows draws this heading, its main instruction, in blue.
        dialog.add_css_class("main-instruction");
        dialog.imp().frame.title_label().set_text(heading);
        dialog.imp().frame.title_label().set_visible(true);
        dialog
    }

    /// A Windows message box over `parent`: `title` in its caption, the
    /// warning icon beside `message`, and the buttons added next, as
    /// Windows 11 asks "Rename" before an extension changes
    /// ([`DialogFrame::make_message_box`]). The window is as large as its
    /// content needs, not the 510 pixels of a dialog. Its close button,
    /// like Escape, answers "cancelled".
    pub(crate) fn message_box(parent: &impl IsA<gtk::Window>, title: &str, message: &str) -> Self {
        Self::message_box_with(parent, title, message, crate::icons::Icon::WarningColor32)
    }

    /// [`Self::message_box`] whose icon is `role`'s picture from the
    /// Windows icon files the user chose, while they give it, else the
    /// warning: Windows' delete confirmation shows shell32's page with a
    /// red cross.
    pub(crate) fn message_box_showing(
        parent: &impl IsA<gtk::Window>,
        title: &str,
        message: &str,
        role: ox_core::windows_icons::IconRole,
    ) -> Self {
        let dialog = Self::message_box(parent, title, message);
        dialog
            .imp()
            .frame
            .show_message_role(role, crate::icons::Icon::WarningColor32);
        dialog
    }

    /// [`Self::message_box`] with the error icon, Windows' red circle, as
    /// File Explorer's box that says a typed address was not found.
    pub(crate) fn error_box(parent: &impl IsA<gtk::Window>, title: &str, message: &str) -> Self {
        Self::message_box_with(parent, title, message, crate::icons::Icon::DismissCircleColor32)
    }

    /// A message box with `icon` beside `message`.
    fn message_box_with(
        parent: &impl IsA<gtk::Window>,
        title: &str,
        message: &str,
        icon: crate::icons::Icon,
    ) -> Self {
        let dialog = Self::new(parent, title, message);
        dialog.add_css_class("message-box");
        dialog.set_default_size(-1, -1);
        dialog.imp().frame.make_message_box(icon);
        dialog
    }

    /// The title and the close button, as a handle the window is dragged
    /// by, as the Properties window's title bar is.
    fn title_bar(&self, title: &str) -> gtk::WindowHandle {
        let bar = gtk::Box::builder()
            .css_classes(["ox-titlebar", "dialog-titlebar"])
            .build();
        let label = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(1)
            .css_classes(["dialog-window-title"])
            .build();
        bar.append(&label);
        let close_text = ox_core::i18n::gettext("Close");
        let close = gtk::Button::builder()
            .child(&crate::icons::image(crate::icons::Icon::Dismiss, CLOSE_GLYPH))
            .css_classes(["caption", "close"])
            .focus_on_click(false)
            .tooltip_text(close_text.as_str())
            .build();
        close.update_property(&[gtk::accessible::Property::Label(&close_text)]);
        // Closing the window is a cancellation, as Escape is.
        close.connect_clicked(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |_| dialog.close()
        ));
        bar.append(&close);
        gtk::WindowHandle::builder().child(&bar).build()
    }

    /// The box the fields, notes and check boxes go in, in the order added.
    fn fields(&self) -> gtk::Box {
        self.imp().frame.body()
    }

    /// Adds `widget` under the fields added so far.
    fn append_field(&self, widget: &impl IsA<gtk::Widget>) {
        self.fields().append(widget);
        self.imp().frame.scroller().set_visible(true);
    }

    /// Adds a labelled one-line text field showing `text`
    /// (`textField`), which Enter submits.
    pub(crate) fn add_text_field(&self, label: &str, text: &str) -> gtk::Entry {
        let entry = gtk::Entry::builder().text(text).activates_default(true).build();
        self.add_labelled(label, &entry);
        entry
    }

    /// Adds `control` under a field label, which names it for screen
    /// readers too (`label.field-label`).
    pub(crate) fn add_labelled(&self, label: &str, control: &impl IsA<gtk::Widget>) {
        self.append_field(&field_caption(label, control));
        self.append_field(control);
    }

    /// Adds `widget`, such as a dialog's tabs, under the fields added so
    /// far.
    pub(crate) fn add_field(&self, widget: &impl IsA<gtk::Widget>) {
        self.append_field(widget);
    }

    /// Adds a boxed note in muted text (`.modal-note`).
    pub(crate) fn add_note(&self, text: &str) {
        self.add_text_line(text, "dialog-note");
    }

    /// Adds a line of small muted text that can be selected, such as a
    /// folder's path (`.template-path`), and returns it, so a caller can
    /// change it while the dialog is open.
    pub(crate) fn add_hint(&self, text: &str) -> gtk::Label {
        self.add_text_line(text, "dialog-hint")
    }

    fn add_text_line(&self, text: &str, css_class: &str) -> gtk::Label {
        let line = wrapped_label(text, css_class);
        line.set_max_width_chars(60);
        line.set_selectable(true);
        // Selectable with the pointer, but no stop for the keyboard. Not
        // `focusable` alone: GTK 4.14 still offers Tab to a selectable
        // label, which claims it without taking the keyboard, so Tab went
        // nowhere from there on; without `can-focus` Tab passes it by.
        line.set_focusable(false);
        line.set_can_focus(false);
        self.append_field(&line);
        line
    }

    /// Adds a long selectable text, such as a licence, in a scrolled
    /// box `height` pixels tall.
    pub(crate) fn add_scrolled_text(&self, text: &str, height: i32) {
        let label = gtk::Label::builder()
            .label(text)
            .xalign(0.0)
            .yalign(0.0)
            .selectable(true)
            .css_classes(["dialog-hint", "scrolled-text"])
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .child(&label)
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .min_content_height(height)
            .build();
        self.append_field(&scrolled);
    }

    /// Keeps the body's contents clear of its scroll bar: a gap at the end
    /// as wide as an overlay scroll bar under the pointer (an 8-pixel
    /// slider and its 2-pixel margins, base.css §4.12), which is also the
    /// trough of an always-shown one, so no field or text lies under it.
    pub(crate) fn keep_clear_of_scroll_bar(&self) {
        self.imp().frame.body().set_margin_end(SCROLL_BAR_ROOM);
    }

    /// Shows or hides `field`, added with [`Self::add_labelled`] or
    /// [`Self::add_text_field`], together with its label.
    pub(crate) fn set_field_visible(field: &impl IsA<gtk::Widget>, visible: bool) {
        let caption = field
            .prev_sibling()
            .filter(|caption| caption.has_css_class("field-label"));
        if let Some(caption) = caption {
            caption.set_visible(visible);
        }
        field.set_visible(visible);
    }

    /// Adds a check box (`.checkbox-row`).
    pub(crate) fn add_check_button(&self, label: &str, active: bool) -> gtk::CheckButton {
        let check = check_box(label, active, "dialog-check");
        self.append_field(&check);
        check
    }

    /// Adds the Cancel button, which answers "cancelled" like Escape.
    pub(crate) fn add_cancel_button(&self) {
        let button = self.new_button(ox_core::i18n::gettext_static("Cancel"), ButtonStyle::Bordered);
        let answers = self.imp().answers.clone();
        button.connect_clicked(move |_| {
            let _ = answers.try_send(None);
        });
    }

    /// Adds a button labelled `label` in `style`; clicking it answers the
    /// returned [`DialogButton`]. The accent button is the primary one,
    /// which Enter in a field presses.
    pub(crate) fn add_button(&self, label: &str, style: ButtonStyle) -> DialogButton {
        let button = self.new_button(label, style);
        let answer = DialogButton(self.imp().buttons.borrow().len() - 1);
        let answers = self.imp().answers.clone();
        button.connect_clicked(move |_| {
            let _ = answers.try_send(Some(answer));
        });
        if style == ButtonStyle::Accent {
            self.set_default_widget(Some(&button));
        }
        answer
    }

    /// Makes `button`, a control among the dialog's fields, answer the
    /// returned [`DialogButton`] when it is pressed, for a dialog whose
    /// choices are larger than a footer button, as the question of the
    /// first start.
    pub(crate) fn add_answer(&self, button: &gtk::Button) -> DialogButton {
        self.imp().buttons.borrow_mut().push(button.clone());
        let answer = DialogButton(self.imp().buttons.borrow().len() - 1);
        let answers = self.imp().answers.clone();
        button.connect_clicked(move |_| {
            let _ = answers.try_send(Some(answer));
        });
        answer
    }

    /// Puts `widget` at the left of the footer, before the buttons.
    pub(crate) fn add_footer_start(&self, widget: &impl IsA<gtk::Widget>) {
        self.imp().frame.add_footer_start(widget);
    }

    /// The button that answers `answer`, so a dialog can enable it only
    /// while it can be pressed, as Run organizer waits for its preview.
    pub(crate) fn button(&self, answer: DialogButton) -> Option<gtk::Button> {
        self.imp().buttons.borrow().get(answer.0).cloned()
    }

    /// Lets Alt with `letter` press `answer`'s button too, as Windows'
    /// translated message boxes keep the English key ("是(Y)").
    pub(crate) fn also_press_with(&self, answer: DialogButton, letter: char) {
        if let Some(button) = self.imp().buttons.borrow().get(answer.0) {
            self.imp().frame.also_press_with(button, letter);
        }
    }

    /// Lets each button's letters press it without Alt too, as a Windows
    /// message box takes Y and N for Yes and No: the keys
    /// [`Self::also_press_with`] and the labels give it. Call it once the
    /// buttons are added; for a message box with no text field.
    pub(crate) fn press_with_letters_alone(&self) {
        self.imp().frame.press_with_letters_alone();
    }

    /// A button appended to the actions and remembered.
    fn new_button(&self, label: &str, style: ButtonStyle) -> gtk::Button {
        let button = self.imp().frame.add_button(label, style);
        button.add_css_class("dialog-button");
        self.imp().buttons.borrow_mut().push(button.clone());
        button
    }

    /// Shows the dialog, focusing its first text field with the text
    /// selected, or else its first button.
    pub(crate) fn open(&self) {
        // A field may share its row with a button, as Map network drive's
        // Folder has Browse... beside it.
        let first_field = crate::window::children(&self.fields()).find_map(|child| {
            let in_row = child.downcast_ref::<gtk::Box>().and_then(gtk::Box::first_child);
            in_row.unwrap_or(child).downcast::<gtk::Entry>().ok()
        });
        let first_button = self.imp().buttons.borrow().first().cloned();
        // Set before the window shows, so GTK's initial focus lands there.
        let initial_focus: Option<gtk::Widget> = match (&first_field, first_button) {
            (Some(field), _) => Some(field.clone().upcast()),
            (None, button) => button.map(Cast::upcast),
        };
        GtkWindowExt::set_focus(self, initial_focus.as_ref());
        if let Some(parent) = self.transient_for().and_downcast::<BrowserWindow>() {
            parent.quiet_for_dialog();
        }
        self.present();
        if let Some(field) = first_field {
            field.grab_focus();
            field.select_region(0, -1);
        }
    }

    /// Shows the dialog with its first button focused even when it has a
    /// text field, for a question whose field is only one of the answers:
    /// a reflexive Enter then does not choose it.
    pub(crate) fn open_on_first_button(&self) {
        let first_button = self.imp().buttons.borrow().first().cloned();
        GtkWindowExt::set_focus(self, first_button.as_ref());
        self.present();
        if let Some(button) = first_button {
            button.grab_focus();
        }
    }

    /// Shows the dialog with its primary (accent) button focused, so Enter
    /// presses it, for a question whose answer is that button.
    pub(crate) fn open_on_primary_button(&self) {
        match self.default_widget() {
            Some(primary) => self.open_focusing(&primary),
            None => self.open(),
        }
    }

    /// Shows the dialog with `widget` focused, for a dialog whose first
    /// button must not be the one a reflexive Enter presses.
    pub(crate) fn open_focusing(&self, widget: &impl IsA<gtk::Widget>) {
        GtkWindowExt::set_focus(self, Some(widget));
        if let Some(parent) = self.transient_for().and_downcast::<BrowserWindow>() {
            parent.quiet_for_dialog();
        }
        self.present();
        widget.grab_focus();
    }

    /// Waits for the next answer: the button pressed, or `None` for
    /// Cancel, Escape or closing, which also closes the dialog and drops
    /// the work [`Self::run`] started. After a button the dialog stays
    /// open; call [`Self::finish`] once the answer is accepted.
    pub(crate) async fn next_response(&self) -> Option<DialogButton> {
        let queue = self.imp().answer_queue.clone();
        let answer = queue.recv().await.ok().flatten();
        if answer.is_none() {
            self.drop_work();
            self.finish();
        }
        answer
    }

    /// Calls `on_confirm` each time a button other than Cancel is pressed
    /// (or Enter in a text field presses the primary one), until the
    /// dialog is cancelled or finished; for a dialog that asks one thing
    /// and stays open while the answer is carried out.
    pub(crate) fn connect_confirmed(&self, on_confirm: impl Fn(&Self) + 'static) {
        let dialog = self.clone();
        glib::spawn_future_local(async move {
            // Cancelling and finishing both end the answers.
            while dialog.next_response().await.is_some() {
                on_confirm(&dialog);
            }
        });
    }

    /// Carries out the primary button's answer with `work`, such as
    /// connecting a share: meanwhile the error line hides and the primary
    /// button is disabled and reads `busy_label`, while Cancel stays
    /// usable. Cancelling the dialog drops `work`, so a late success is
    /// ignored (the cancel token of `connectDialog`); [`Self::show_error`]
    /// or [`Self::finish`] ends it.
    pub(crate) fn run(&self, busy_label: &str, work: impl Future<Output = ()> + 'static) {
        let imp = self.imp();
        imp.frame.show_error("");
        if let Some(primary) = self.default_widget().and_downcast::<gtk::Button>() {
            if imp.busy_button.borrow().is_none() {
                let label = primary.label().unwrap_or_default();
                imp.busy_button.replace(Some((primary.clone(), label)));
            }
            primary.set_sensitive(false);
            primary.set_label(busy_label);
        }
        if let Some(earlier) = imp.work.replace(Some(glib::spawn_future_local(work))) {
            earlier.abort();
        }
    }

    /// Shows why the last try failed and keeps the dialog open; the
    /// button whose work failed can be pressed again.
    pub(crate) fn show_error(&self, message: &str) {
        let imp = self.imp();
        imp.work.take();
        if let Some((button, label)) = imp.busy_button.take() {
            button.set_label(&label);
            button.set_sensitive(true);
        }
        imp.frame.show_error(message);
    }

    /// Drops the work [`Self::run`] started, so its result is ignored.
    fn drop_work(&self) {
        if let Some(work) = self.imp().work.take() {
            work.abort();
        }
    }

    /// Hides the line that said why the last try failed.
    pub(crate) fn hide_error(&self) {
        self.imp().frame.show_error("");
    }

    /// Disables the buttons while `running` carries out an answer, as
    /// `Create` is disabled while it runs, and enables them again with
    /// `None`. Closing the dialog meanwhile cancels `running`.
    pub(crate) fn set_busy(&self, running: Option<&Cancellation>) {
        let busy = running.is_some();
        self.imp().running.replace(running.cloned());
        for button in self.imp().buttons.borrow().iter() {
            button.set_sensitive(!busy);
        }
    }

    /// Closes the dialog for good. Work [`Self::run`] started that calls
    /// this runs to its end.
    pub(crate) fn finish(&self) {
        self.imp().work.take();
        self.destroy();
    }
}

/// Shows `text` under `title` with one OK button, as `showMessage` does,
/// and returns once it is dismissed.
pub(crate) async fn show_message(parent: &impl IsA<gtk::Window>, title: &str, text: &str) {
    let dialog = Dialog::new(parent, title, text);
    dialog.add_button(&ox_core::i18n::gettext("OK"), ButtonStyle::Accent);
    dialog.open();
    dialog.next_response().await;
    dialog.finish();
}
