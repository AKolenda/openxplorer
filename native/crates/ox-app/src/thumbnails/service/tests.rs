// SPDX-License-Identifier: AGPL-3.0-only
//! The thumbnailer service's bad days, with a stand-in on the private
//! session bus: a file that ends it, and one it never finishes.

use std::cell::Cell;
use std::path::Path;
use std::time::Instant;

use super::*;
use crate::thumbnails::{make_thumbnail, OnScreen};

const INTERFACE_XML: &str = "<node><interface name='org.freedesktop.thumbnails.Thumbnailer1'>\
    <method name='Queue'><arg type='as' direction='in'/><arg type='as' direction='in'/>\
    <arg type='s' direction='in'/><arg type='s' direction='in'/><arg type='u' direction='in'/>\
    <arg type='u' direction='out'/></method>\
    <method name='Dequeue'><arg type='u' direction='in'/></method>\
    <method name='GetSupported'><arg type='as' direction='out'/><arg type='as' direction='out'/></method>\
    <method name='GetFlavors'><arg type='as' direction='out'/></method></interface></node>";

thread_local! {
    /// How long a test has the service keep a file, when not as long as
    /// the app does.
    pub(super) static SHORTER_PATIENCE: Cell<Option<Duration>> = const { Cell::new(None) };
    /// The requests a test began; none outlives it.
    static ASKED: RefCell<Vec<glib::JoinHandle<()>>> = const { RefCell::new(Vec::new()) };
}

impl std::fmt::Debug for Answer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Done(made) => formatter.debug_tuple("Done").field(made).finish(),
            Self::Lost => formatter.write_str("Lost"),
            Self::Late(_) => formatter.write_str("Late"),
        }
    }
}

/// The stand-in. It makes every file's thumbnail at once, but for those
/// named "Silent", which it takes and says nothing of, those named
/// "Second", of which it says nothing the first time, and those named
/// "Bad", which end it, or "Early", which end it before it even replied.
/// It starts again at once, its handles over.
struct StandIn {
    connection: gio::DBusConnection,
    registration: Option<gio::RegistrationId>,
    owner: Rc<RefCell<Option<gio::OwnerId>>>,
    /// The handle it gave last.
    handles: Rc<Cell<u32>>,
    /// The names of the files asked for, in order.
    asked: Rc<RefCell<Vec<String>>>,
    /// The files it says nothing of, with their handles.
    silent: Rc<RefCell<HashMap<String, u32>>>,
    /// The handles taken back.
    taken_back: Rc<RefCell<Vec<u32>>>,
}

fn own_name(connection: &gio::DBusConnection) -> gio::OwnerId {
    gio::bus_own_name_on_connection(
        connection,
        BUS_NAME,
        gio::BusNameOwnerFlags::NONE,
        |_, _| {},
        |_, _| {},
    )
}

/// Ends the service and starts the next one, its handles over.
fn restart(connection: &gio::DBusConnection, owner: &RefCell<Option<gio::OwnerId>>, handles: &Cell<u32>) {
    gio::bus_unown_name(owner.take().expect("it runs"));
    handles.set(0);
    owner.replace(Some(own_name(connection)));
}

fn say(connection: &gio::DBusConnection, signal: &str, handle: u32) {
    let parameters = if signal == "Ready" {
        (handle, Vec::<String>::new()).to_variant()
    } else {
        (handle,).to_variant()
    };
    connection
        .emit_signal(None, OBJECT_PATH, INTERFACE, signal, Some(&parameters))
        .expect("a signal");
}

impl StandIn {
    fn start() -> Self {
        UNANSWERED.take();
        let connection =
            gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).expect("a private session bus");
        let interface = gio::DBusNodeInfo::for_xml(INTERFACE_XML)
            .expect("the interface XML is valid")
            .lookup_interface(INTERFACE)
            .expect("the XML declares the interface");
        let asked = Rc::new(RefCell::new(Vec::new()));
        let silent = Rc::new(RefCell::new(HashMap::new()));
        let taken_back = Rc::new(RefCell::new(Vec::new()));
        let owner = Rc::new(RefCell::new(None));
        let handles = Rc::new(Cell::new(0_u32));
        let registration = connection
            .register_object(OBJECT_PATH, &interface)
            .method_call({
                let (asked, silent, taken_back) = (asked.clone(), silent.clone(), taken_back.clone());
                let (owner, handles) = (Rc::clone(&owner), Rc::clone(&handles));
                move |connection, _, _, _, method, parameters, invocation| match method {
                    "GetSupported" => invocation.return_value(Some(
                        &(vec!["file", "file"], vec!["video/mp4", "image/png"]).to_variant(),
                    )),
                    "GetFlavors" => invocation.return_value(Some(&(vec!["normal"],).to_variant())),
                    "Dequeue" => {
                        taken_back
                            .borrow_mut()
                            .extend(parameters.child_value(0).get::<u32>());
                        invocation.return_value(None);
                    }
                    _ => {
                        let uri = parameters.child_value(0).child_value(0);
                        let name = uri
                            .str()
                            .and_then(|uri| uri.rsplit('/').next())
                            .expect("a name")
                            .to_owned();
                        let is_first = !asked.borrow().contains(&name);
                        asked.borrow_mut().push(name.clone());
                        if name.starts_with("Early") {
                            restart(&connection, &owner, &handles);
                            invocation.return_dbus_error(
                                "org.freedesktop.DBus.Error.NoReply",
                                "it left without replying",
                            );
                            return;
                        }
                        handles.set(handles.get() + 1);
                        let handle = handles.get();
                        invocation.return_value(Some(&(handle,).to_variant()));
                        if name.starts_with("Bad") {
                            restart(&connection, &owner, &handles);
                        } else if name.starts_with("Silent") || is_first && name.starts_with("Second") {
                            silent.borrow_mut().insert(name, handle);
                        } else {
                            say(&connection, "Ready", handle);
                            say(&connection, "Finished", handle);
                        }
                    }
                }
            })
            .build()
            .expect("the object path is free");
        owner.replace(Some(own_name(&connection)));
        Self {
            connection,
            registration: Some(registration),
            owner,
            handles,
            asked,
            silent,
            taken_back,
        }
    }

    /// The app's side of it, newly connected.
    fn service(&self) -> Rc<Service> {
        // The name is taken before the call goes out on the same connection.
        let service = glib::MainContext::default().block_on(Service::connect());
        assert!(self.owner.borrow().is_some());
        Rc::new(service.expect("the stand-in answers"))
    }

    fn times_asked(&self, name: &str) -> usize {
        self.asked.borrow().iter().filter(|asked| *asked == name).count()
    }

    /// Makes the thumbnail of the file `name` it said nothing of so far.
    fn finish(&self, name: &str) {
        let handle = self.silent.borrow_mut().remove(name).expect("it was asked");
        say(&self.connection, "Ready", handle);
        say(&self.connection, "Finished", handle);
    }
}

impl Drop for StandIn {
    fn drop(&mut self) {
        for asked in ASKED.take() {
            asked.abort();
        }
        if let Some(registration) = self.registration.take() {
            let _ = self.connection.unregister_object(registration);
        }
        if let Some(owner) = self.owner.take() {
            gio::bus_unown_name(owner);
        }
        SHORTER_PATIENCE.set(None);
    }
}

fn request(path: &Path, content_type: &str) -> PreviewRequest {
    PreviewRequest {
        uri: gio::File::for_path(path).uri().to_string(),
        content_type: content_type.to_owned(),
        modified: Some(1_700_000_000),
        size: None,
        pixels: 96,
        local_only: false,
        target_uri: None,
        on_network: false,
        on_screen: OnScreen::default(),
    }
}

fn video(name: &str) -> PreviewRequest {
    request(&Path::new("/Clips").join(name), "video/mp4")
}

/// Asks for `request` in the background; its answer, once it came.
fn ask(service: &Rc<Service>, request: PreviewRequest) -> Rc<RefCell<Option<Answer>>> {
    let answer = Rc::new(RefCell::new(None));
    let (service, answered) = (Rc::clone(service), Rc::clone(&answer));
    let asked = glib::spawn_future_local(async move {
        let answer = service.ask(&request, ThumbnailFlavor::Normal).await;
        answered.replace(Some(answer));
    });
    ASKED.with_borrow_mut(|all| all.push(asked));
    answer
}

/// Runs the main loop until `done`, which a broken service would have it
/// wait for without end.
#[track_caller]
fn run_until(done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "it never came");
        if !glib::MainContext::default().iteration(false) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// A file that ends the service each time is asked of it twice and never
/// again in this run; one that waited with it is asked once more, and has
/// its thumbnail.
///
/// parity: VIEW-057
#[gtk::test]
fn a_file_that_ends_the_service_is_asked_twice_and_the_others_get_theirs() {
    let stand_in = StandIn::start();
    let service = stand_in.service();
    let waiting = ask(&service, video("Second.mp4"));
    run_until(|| stand_in.times_asked("Second.mp4") == 1);

    let bad = ask(&service, video("Bad.mp4"));
    run_until(|| bad.borrow().is_some());
    assert!(matches!(*bad.borrow(), Some(Answer::Lost)));
    assert_eq!(
        stand_in.times_asked("Bad.mp4"),
        2,
        "once more, in case another ended it"
    );

    run_until(|| waiting.borrow().is_some());
    assert!(
        matches!(*waiting.borrow(), Some(Answer::Done(true))),
        "{:?}",
        waiting.borrow()
    );

    let again =
        glib::MainContext::default().block_on(service.ask(&video("Bad.mp4"), ThumbnailFlavor::Normal));
    assert!(matches!(again, Answer::Lost));
    assert_eq!(stand_in.times_asked("Bad.mp4"), 2, "never a third time");
}

/// A service that ends over every file is left alone after a while: the
/// app makes the thumbnails itself, and it is not started for each file.
///
/// parity: VIEW-057
#[gtk::test]
fn a_service_that_always_ends_is_no_longer_asked() {
    let stand_in = StandIn::start();
    let service = stand_in.service();
    let context = glib::MainContext::default();
    // One it is busy with each time, so that none of its ends is missed.
    for number in 0..MOST_LOSSES {
        let busy = ask(&service, video(&format!("Silent-{number}.mp4")));
        run_until(|| !service.outcomes.borrow().waiting.is_empty());
        let bad = ask(&service, video(&format!("Bad-{number}.mp4")));
        run_until(|| bad.borrow().is_some() || service.outcomes.borrow().losses >= MOST_LOSSES);
        drop(busy);
        if service.outcomes.borrow().losses >= MOST_LOSSES {
            break;
        }
    }

    let good = context.block_on(service.ask(&video("Good.mp4"), ThumbnailFlavor::Normal));
    assert!(matches!(good, Answer::Lost), "{good:?}");
    assert_eq!(stand_in.times_asked("Good.mp4"), 0);
}

/// So is one that ends before it even took a request, and one that cannot
/// be started at all.
///
/// parity: VIEW-057
#[gtk::test]
fn a_service_that_never_takes_a_request_is_no_longer_asked() {
    for is_there in [true, false] {
        let stand_in = StandIn::start();
        let service = stand_in.service();
        if !is_there {
            gio::bus_unown_name(stand_in.owner.take().expect("it runs"));
        }
        let context = glib::MainContext::default();
        for number in 0..MOST_LOSSES / u32::from(TIMES_ASKED) {
            assert_eq!(service.outcomes.borrow().losses, number * u32::from(TIMES_ASKED));
            let early = video(&format!("Early-{number}.mp4"));
            let answer = context.block_on(service.ask(&early, ThumbnailFlavor::Normal));
            assert!(matches!(answer, Answer::Lost), "{answer:?}");
        }
        assert_eq!(service.outcomes.borrow().losses, MOST_LOSSES);

        let good = context.block_on(service.ask(&video("Good.mp4"), ThumbnailFlavor::Normal));
        assert!(matches!(good, Answer::Lost), "{good:?}");
        assert_eq!(stand_in.times_asked("Good.mp4"), 0);
    }
}

/// A request given up after the service ended takes back nothing from the
/// next one, where its handle is another file's.
///
/// parity: VIEW-057
#[gtk::test]
fn a_request_of_a_service_that_ended_takes_no_other_back() {
    let stand_in = StandIn::start();
    SHORTER_PATIENCE.set(Some(SLOT_TIME * 2));
    let service = stand_in.service();
    let late = ask(&service, video("Silent-old.mp4"));
    run_until(|| late.borrow().is_some());
    assert!(matches!(*late.borrow(), Some(Answer::Late(_))));
    SHORTER_PATIENCE.set(None);
    restart(&stand_in.connection, &stand_in.owner, &stand_in.handles);
    run_until(|| service.outcomes.borrow().ended == 1);
    let next = ask(&service, video("Silent-new.mp4"));
    run_until(|| service.outcomes.borrow().waiting.contains_key(&1));

    // As when the app made the thumbnail itself meanwhile.
    drop(late.take());

    stand_in.finish("Silent-new.mp4");
    run_until(|| next.borrow().is_some());
    assert!(
        matches!(*next.borrow(), Some(Answer::Done(true))),
        "{:?}",
        next.borrow()
    );
    assert_eq!(stand_in.times_asked("Silent-new.mp4"), 1);
    assert!(stand_in.taken_back.borrow().is_empty());
}

/// What the service said before it ended is not taken for the answer about
/// another file, whose handle has the same number in the next one.
///
/// parity: VIEW-057
#[gtk::test]
fn an_answer_of_a_service_that_ended_is_not_another_files() {
    let stand_in = StandIn::start();
    let service = stand_in.service();
    // Made, for nobody: handle 1 stays kept.
    say(&stand_in.connection, "Ready", 1);
    say(&stand_in.connection, "Finished", 1);
    run_until(|| service.outcomes.borrow().finished.contains_key(&1));
    restart(&stand_in.connection, &stand_in.owner, &stand_in.handles);
    run_until(|| service.outcomes.borrow().ended == 1);

    let answer = ask(&service, video("Silent.mp4"));
    run_until(|| service.outcomes.borrow().waiting.contains_key(&1) || answer.borrow().is_some());
    assert!(
        answer.borrow().is_none(),
        "nothing was said of this file yet: {:?}",
        answer.borrow()
    );
}

/// Files the service never finishes give their slots back while they
/// wait, so the folder's other files have their thumbnails.
///
/// parity: VIEW-057
#[gtk::test]
fn files_the_service_never_finishes_hold_no_slots() {
    let stand_in = StandIn::start();
    let service = stand_in.service();
    let silent: Vec<_> = (0..super::super::MAKING_AT_MOST)
        .map(|number| ask(&service, video(&format!("Silent-{number}.mp4"))))
        .collect();
    let good = ask(&service, video("Good.mp4"));
    run_until(|| good.borrow().is_some());
    assert!(matches!(*good.borrow(), Some(Answer::Done(true))));
    assert!(
        silent.iter().all(|answer| answer.borrow().is_none()),
        "they still wait, and are not given up"
    );
}

/// A service that is only busy is waited for, however long the files
/// before this one take: it goes on answering them. The app makes the
/// thumbnail itself once nothing comes at all.
///
/// parity: VIEW-057
#[gtk::test]
fn a_busy_service_is_waited_for() {
    let stand_in = StandIn::start();
    SHORTER_PATIENCE.set(Some(SLOT_TIME * 2));
    let service = stand_in.service();
    assert!(service.outcomes.borrow().heard.is_none());
    say(&stand_in.connection, "Started", 1_000);
    run_until(|| service.outcomes.borrow().heard.is_some());

    // As if it said something at every moment of the next hour.
    let busy = Instant::now() + Duration::from_hours(1);
    service.outcomes.borrow_mut().heard = Some(busy);
    let answer = ask(&service, video("Silent.mp4"));
    let waited = Rc::new(Cell::new(false));
    let over = Rc::clone(&waited);
    glib::timeout_add_local_once(SLOT_TIME * 8, move || over.set(true));
    run_until(|| waited.get());
    assert!(answer.borrow().is_none(), "it has its turn to come");

    service.outcomes.borrow_mut().heard = None;
    run_until(|| answer.borrow().is_some());
    assert!(matches!(*answer.borrow(), Some(Answer::Late(_))));
}

/// A service that answers after all, once slots were given back, is slow
/// rather than stuck: the next requests keep theirs for longer, so it is
/// not handed a whole folder at once.
///
/// parity: VIEW-057
#[gtk::test]
fn a_slow_service_is_not_handed_everything_at_once() {
    let stand_in = StandIn::start();
    let service = stand_in.service();
    assert_eq!(service.outcomes.borrow().slot_time(), SLOT_TIME);
    let files: Vec<_> = (0..=super::super::MAKING_AT_MOST)
        .map(|number| ask(&service, video(&format!("Silent-{number}.mp4"))))
        .collect();
    // The last one is asked in a slot given back.
    let last = format!("Silent-{}.mp4", super::super::MAKING_AT_MOST);
    run_until(|| stand_in.times_asked(&last) == 1);
    stand_in.finish("Silent-0.mp4");
    run_until(|| files[0].borrow().is_some());
    assert!(matches!(*files[0].borrow(), Some(Answer::Done(true))));
    assert_eq!(service.outcomes.borrow().slot_time(), SLOT_TIME * 2);

    let slowest = Outcomes {
        slow: u32::MAX,
        ..Outcomes::default()
    };
    assert_eq!(slowest.slot_time(), SLOT_TIME * 8);
}

/// A file the service takes too long over is made by the app itself, and
/// the request taken back; one the app cannot make keeps waiting, and a
/// late answer still counts.
///
/// parity: VIEW-057
#[gtk::test]
fn a_late_answer_is_replaced_by_the_apps_own_or_still_taken() {
    let stand_in = StandIn::start();
    SHORTER_PATIENCE.set(Some(SLOT_TIME * 2));
    let service = stand_in.service();
    SERVICE.set(Availability::Present(service));
    let folder = tempfile::tempdir().expect("a temporary folder");
    let cache = folder.path().join("cache");
    let context = glib::MainContext::default();
    let make = |request: PreviewRequest| {
        let cache = cache.clone();
        let version = request.version().expect("a version");
        async move { make_thumbnail(&request, &cache, ThumbnailFlavor::Normal, &version).await }
    };

    let photo = folder.path().join("Silent.png");
    let pixels = gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 400, 200)
        .expect("a picture");
    pixels.fill(0x3366_99ff);
    pixels.savev(&photo, "png", &[]).expect("the picture");
    let made = context.block_on(make(request(&photo, "image/png")));
    assert!(matches!(made, Ok(Some(_))), "the app made it: {made:?}");
    run_until(|| !stand_in.taken_back.borrow().is_empty());
    assert_eq!(stand_in.times_asked("Silent.png"), 1);

    // The app has no way of its own to make a video's in a test.
    let made = Rc::new(RefCell::new(None));
    let (future, answered) = (make(video("Silent.mp4")), Rc::clone(&made));
    glib::spawn_future_local(async move {
        answered.replace(Some(future.await));
    });
    let waited = Rc::new(Cell::new(false));
    let over = Rc::clone(&waited);
    glib::timeout_add_local_once(SLOT_TIME * 6, move || over.set(true));
    run_until(|| waited.get());
    assert!(
        made.borrow().is_none(),
        "it waits on, rather than be marked as failed: {:?}",
        made.borrow()
    );
    stand_in.finish("Silent.mp4");
    run_until(|| made.borrow().is_some());
    assert!(matches!(*made.borrow(), Some(Ok(None))), "the service's own");
    SERVICE.set(Availability::Unknown);
}
