// SPDX-License-Identifier: AGPL-3.0-only
//! Questions about places that are asked again at every visit: how full a
//! drive is, when a file was last opened.
//!
//! GIO asks on a few threads the whole program shares, and cannot give up
//! a question that a mounted share does not answer. Each visit to This PC
//! left two of them waiting for a silent share, and after five visits
//! every file operation and thumbnail had to wait for a thread.
//!
//! So a question is open only once: whoever asks it meanwhile gets the
//! same answer ([`Questions`]), and the last one is there to be shown until
//! then. A share is asked on threads of its own, [`AT_ONCE`] at most.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::thread::LocalKey;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};
use ox_core::shares::{Share, Shares};

use crate::bounded_io;

/// The most threads that wait for one share: a slow one answers several
/// questions at a time.
const AT_ONCE: usize = 4;

/// What bounds the threads of one share: full while they all ask.
type Lane = (async_channel::Sender<()>, async_channel::Receiver<()>);

thread_local! {
    static LANES: RefCell<HashMap<Share, Lane>> = RefCell::new(HashMap::new());
}

/// What is asked about: the address, and the share it was on. Another
/// share mounted there since is asked anew.
type Subject = (String, Option<u64>);

/// An open question.
struct Open<T> {
    asked: Instant,
    /// Who waits for the answer.
    waiting: Vec<async_channel::Sender<Option<T>>>,
}

/// The questions of one kind.
pub(crate) struct Questions<T> {
    open: RefCell<HashMap<Subject, Open<T>>>,
    /// The last answer about each address, unless nobody could tell.
    last: RefCell<HashMap<String, T>>,
}

impl<T: Clone + Send + 'static> Questions<T> {
    pub(crate) fn new() -> Self {
        Self {
            open: RefCell::default(),
            last: RefCell::default(),
        }
    }

    /// The last answer about `uri`; `None` when it was not asked yet or
    /// nobody could tell.
    pub(crate) fn last(questions: &'static LocalKey<Self>, uri: &str) -> Option<T> {
        questions.with(|questions| questions.last.borrow().get(uri).cloned())
    }

    /// How long the question about `uri` is open already; zero when it is
    /// not.
    pub(crate) fn open_for(questions: &'static LocalKey<Self>, uri: &str) -> Duration {
        questions
            .with(|questions| {
                let open = questions.open.borrow();
                let times = open.iter().filter(|((asked, _), _)| asked == uri);
                times.map(|(_, open)| open.asked.elapsed()).max()
            })
            .unwrap_or_default()
    }

    /// The answer about `uri`, however long it takes; `None` when nobody
    /// can tell. While the question is open it is not asked again. If one of
    /// `shares` holds `uri`, `job` asks it, on a thread of the share's own,
    /// else `elsewhere` does.
    pub(crate) async fn ask(
        questions: &'static LocalKey<Self>,
        uri: &str,
        shares: &Shares,
        job: impl FnOnce() -> Option<T> + Send + 'static,
        elsewhere: impl Future<Output = Option<T>> + 'static,
    ) -> Option<T> {
        let share = share_holding(uri, shares);
        let subject: Subject = (uri.to_owned(), share.as_ref().map(|share| share.mount));
        let (sender, receiver) = async_channel::bounded(1);
        let is_open = questions.with(|questions| {
            let mut open = questions.open.borrow_mut();
            let question = open.entry(subject.clone()).or_insert_with(|| Open {
                asked: Instant::now(),
                waiting: Vec::new(),
            });
            question.waiting.push(sender);
            question.waiting.len() > 1
        });
        if !is_open {
            glib::spawn_future_local(async move {
                let answer = match share {
                    Some(share) => ask_share(share, &subject.0, job).await,
                    None => elsewhere.await,
                };
                let question = questions.with(|questions| {
                    let mut last = questions.last.borrow_mut();
                    match &answer {
                        Some(answer) => last.insert(subject.0.clone(), answer.clone()),
                        None => last.remove(&subject.0),
                    };
                    questions.open.borrow_mut().remove(&subject)
                });
                for asker in question.into_iter().flat_map(|question| question.waiting) {
                    let _ = asker.try_send(answer.clone());
                }
            });
        }
        receiver.recv().await.ok().flatten()
    }
}

/// The one of `shares` that holds `uri`, if it is a path. `GVfs` is asked
/// about other addresses over D-Bus, which takes no thread.
pub(crate) fn share_holding(uri: &str, shares: &Shares) -> Option<Share> {
    #[cfg(test)]
    if bounded_io::stall::is_stalled(uri) {
        return Some(Share {
            path: "/stalled".into(),
            mount: 0,
        });
    }
    let file = gio::File::for_uri(uri);
    if !file.is_native() {
        return None;
    }
    shares.holding(&file.path()?).cloned()
}

/// What `job`, which asks `share` about `uri`, returns, once one of the
/// share's threads is free for it.
async fn ask_share<T: Send + 'static>(
    share: Share,
    uri: &str,
    job: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    let (enter, leave) = LANES.with_borrow_mut(|lanes| {
        let lane = lanes.entry(share);
        lane.or_insert_with(|| async_channel::bounded(AT_ONCE)).clone()
    });
    enter.send(()).await.ok()?;
    let answer = bounded_io::look(uri, job).await;
    let _ = leave.try_recv();
    answer.flatten()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};

    use super::*;
    use crate::test_support::harness::{wait_for, wait_until};

    thread_local! {
        static NUMBERS: Questions<usize> = Questions::new();
        static ANSWERS: RefCell<Vec<Option<usize>>> = const { RefCell::new(Vec::new()) };
    }

    /// A share that answers while it is `on`, and counts what it is asked.
    #[derive(Default)]
    struct TestShare {
        on: Mutex<bool>,
        turned: Condvar,
        asked: AtomicUsize,
    }

    impl TestShare {
        fn answer(&self) -> usize {
            let number = self.asked.fetch_add(1, Ordering::SeqCst) + 1;
            let on = self.on.lock().expect("no test panicked with it");
            drop(self.turned.wait_while(on, |on| !*on).expect("as before"));
            number
        }

        fn turn(&self, on: bool) {
            *self.on.lock().expect("no test panicked with it") = on;
            self.turned.notify_all();
        }

        fn asked(&self) -> usize {
            self.asked.load(Ordering::SeqCst)
        }
    }

    /// Asks `share`, mounted at `/mnt/nas` with the number `mount`, about
    /// `uri`, and notes the answer once it comes.
    fn ask(share: &Arc<TestShare>, mount: u64, uri: &str) {
        let (share, uri) = (Arc::clone(share), uri.to_owned());
        glib::spawn_future_local(async move {
            let path = "/mnt/nas".into();
            let shares = Shares(vec![Share { path, mount }]);
            let elsewhere = async { Some(0) };
            let answer = Questions::ask(&NUMBERS, &uri, &shares, move || Some(share.answer()), elsewhere);
            let answer = answer.await;
            ANSWERS.with_borrow_mut(|answers| answers.push(answer));
        });
    }

    fn answers() -> Vec<Option<usize>> {
        ANSWERS.take()
    }

    /// However often a silent share is asked, a question about it is open
    /// once, and no more than its own threads wait. Other places answer
    /// meanwhile. Everybody who asked gets the answer, and whoever asks
    /// after that has it asked again.
    ///
    /// parity: HOME-004
    #[gtk::test]
    fn a_silent_share_is_asked_once_by_however_many() {
        let share = Arc::new(TestShare::default());
        for _ in 0..50 {
            ask(&share, 1, "file:///mnt/nas");
        }
        wait_until("the share asked", || share.asked() == 1);
        for file in 0..10 {
            ask(&share, 1, &format!("file:///mnt/nas/Letter%20{file}.txt"));
        }
        ask(&share, 1, "file:///home/example");
        wait_until("the place that answers", || answers() == [Some(0)]);
        wait_for(Duration::from_millis(100));
        assert_eq!(share.asked(), AT_ONCE);
        assert_eq!(Questions::last(&NUMBERS, "file:///mnt/nas"), None);

        share.turn(true);
        wait_until("all the answers", || ANSWERS.with_borrow(Vec::len) == 60);
        assert_eq!(share.asked(), 11);
        // The share's threads answer at the same time, in any order.
        let to_all_who_asked = answers().iter().filter(|answer| **answer == Some(1)).count();
        assert_eq!(to_all_who_asked, 50);
        assert_eq!(Questions::last(&NUMBERS, "file:///mnt/nas"), Some(1));

        ask(&share, 1, "file:///mnt/nas");
        wait_until("the next answer", || answers() == [Some(12)]);
        assert_eq!(Questions::last(&NUMBERS, "file:///mnt/nas"), Some(12));
    }

    /// What was known does not outlive an answer that nobody can tell, as a
    /// crashed share gives.
    #[gtk::test]
    fn an_answer_is_forgotten_once_nobody_can_tell() {
        let asked = |answer: Option<usize>| {
            let shares = Shares::default();
            let asking = Questions::ask(&NUMBERS, "file:///home", &shares, || None, async move { answer });
            glib::MainContext::default().block_on(asking)
        };
        assert_eq!(asked(Some(3)), Some(3));
        assert_eq!(Questions::last(&NUMBERS, "file:///home"), Some(3));

        assert_eq!(asked(None), None);
        assert_eq!(Questions::last(&NUMBERS, "file:///home"), None);
    }

    /// A share mounted where another one never answered is asked itself.
    #[gtk::test]
    fn another_share_mounted_there_is_asked_anew() {
        let (silent, other) = (Arc::new(TestShare::default()), Arc::new(TestShare::default()));
        other.turn(true);
        ask(&silent, 1, "file:///mnt/nas");
        for file in 0..AT_ONCE {
            ask(&silent, 1, &format!("file:///mnt/nas/{file}"));
        }
        wait_until("all its threads", || silent.asked() == AT_ONCE);

        ask(&other, 2, "file:///mnt/nas");

        wait_until("the other share's answer", || answers() == [Some(1)]);
        silent.turn(true);
        wait_until("the silent share's answers", || {
            ANSWERS.with_borrow(Vec::len) == AT_ONCE + 1
        });
    }
}
