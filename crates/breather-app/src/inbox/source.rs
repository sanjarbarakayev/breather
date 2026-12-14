//! Background connection to breatherd for the Inbox: the full list only while the folder is open
//! and the window shown; the badge comes from the Status poll Machine already makes.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use breather::client::request_with_timeout;
use breather_proto::inbox::InboxList;
use breather_proto::{Request, Response};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use crate::machine::source::Clock;

pub const POLL_EVERY: Duration = Duration::from_secs(5);
/// While inactive the worker only waits for an `Ask`; this bounds one wait.
const IDLE_WAIT: Duration = Duration::from_secs(3_600);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

/// What the app asks the worker for.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// The folder became (or stopped being) selected and visible.
    Active(bool),
    /// Mark the row with this key seen ("Mark as seen").
    Seen(String),
    /// Hide or show again one repo's PRs.
    HideRepo { repo: String, hidden: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Data {
    /// The last list breatherd sent; kept while breatherd does not answer.
    pub list: Option<InboxList>,
    pub connected: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Data(Data),
}

pub struct Source;

impl Source {
    /// The event channel closes when the worker thread ends.
    pub fn spawn(sock: PathBuf, clock: Arc<dyn Clock>) -> (Sender<Ask>, UnboundedReceiver<Event>) {
        let (ask_tx, ask_rx) = mpsc::channel();
        let (event_tx, event_rx) = unbounded();
        thread::spawn(move || {
            Worker {
                sock,
                clock,
                list: None,
            }
            .run(&ask_rx, &event_tx)
        });
        (ask_tx, event_rx)
    }
}

struct Worker {
    sock: PathBuf,
    clock: Arc<dyn Clock>,
    list: Option<InboxList>,
}

impl Worker {
    fn run(mut self, asks: &Receiver<Ask>, events: &UnboundedSender<Event>) {
        let mut active = false;
        let mut next_ms = 0;
        loop {
            let now = self.clock.now_ms();
            let wait = if active {
                Duration::from_millis(u64::try_from(next_ms - now).unwrap_or(0).max(1))
            } else {
                IDLE_WAIT
            };
            let fetch = match self.clock.recv_inbox(asks, wait) {
                Ok(Ask::Active(on)) => {
                    let was = std::mem::replace(&mut active, on);
                    on && !was
                }
                Ok(Ask::Seen(key)) => {
                    // A refused key (the row already moved on) changes nothing; the fetch shows it.
                    let _ = self.ask(&Request::InboxSeen { key });
                    true
                }
                Ok(Ask::HideRepo { repo, hidden }) => {
                    let _ = self.ask(&Request::InboxHideRepo { repo, hidden });
                    true
                }
                Err(RecvTimeoutError::Timeout) => active && self.clock.now_ms() >= next_ms,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if !fetch {
                continue;
            }
            next_ms = self.clock.now_ms() + POLL_EVERY.as_millis() as i64;
            // Sent on every poll so the "n min" ages stay current while the folder is open.
            if events.unbounded_send(Event::Data(self.fetch())).is_err() {
                return;
            }
        }
    }

    fn ask(&self, req: &Request) -> Option<Response> {
        request_with_timeout(&self.sock, req, REQUEST_TIMEOUT).ok()
    }

    fn fetch(&mut self) -> Data {
        match self.ask(&Request::Inbox) {
            Some(Response::Inbox(list)) => {
                self.list = Some(list);
                Data {
                    list: self.list.clone(),
                    connected: true,
                }
            }
            _ => Data {
                list: self.list.clone(),
                connected: false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use breather_proto::inbox::{GithubStatus, InboxList};
    use breather_proto::{Request, Response};
    use futures::channel::mpsc::UnboundedReceiver;

    use super::{Ask, Event, POLL_EVERY, Source};
    use crate::testing::fake_breatherd::FakeBreatherd;
    use crate::testing::manual_clock::ManualClock;

    const NOW: i64 = 1_765_000_000_000;
    const WAIT: Duration = Duration::from_secs(5);

    fn fake() -> FakeBreatherd {
        let fake = FakeBreatherd::start();
        fake.answer(|req| {
            Some(match req {
                Request::Inbox => Response::Inbox(InboxList {
                    rows: vec![],
                    seen: vec![],
                    github: GithubStatus::Off,
                    hidden_repos: vec![],
                }),
                Request::InboxSeen { .. } | Request::InboxHideRepo { .. } => {
                    Response::Done("ok".into())
                }
                _ => return None,
            })
        });
        fake
    }

    fn inbox_requests(fake: &FakeBreatherd) -> usize {
        fake.requests()
            .iter()
            .filter(|r| matches!(r, Request::Inbox))
            .count()
    }

    fn next(rx: &mut UnboundedReceiver<Event>) -> Event {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Ok(e) = rx.try_recv() {
                return e;
            }
            assert!(Instant::now() < deadline, "no event");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Waits until the worker has asked the clock for `n` waits: it is idle again.
    fn settled(clock: &ManualClock, n: usize) {
        let deadline = Instant::now() + WAIT;
        while clock.waits().len() < n {
            assert!(Instant::now() < deadline, "worker never waited {n} times");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn polls_only_while_active() {
        let fake = fake();
        let clock = Arc::new(ManualClock::new(NOW));
        let (tx, mut rx) = Source::spawn(fake.path().to_path_buf(), clock.clone());
        settled(&clock, 1);
        clock.advance(Duration::from_secs(30));
        settled(&clock, 1);
        assert_eq!(inbox_requests(&fake), 0, "polled while inactive");

        tx.send(Ask::Active(true)).expect("send");
        let Event::Data(data) = next(&mut rx);
        assert!(data.connected);
        assert_eq!(inbox_requests(&fake), 1);

        for n in 2..=3 {
            settled(&clock, n);
            clock.advance(POLL_EVERY);
            next(&mut rx);
            assert_eq!(inbox_requests(&fake), n);
        }

        tx.send(Ask::Active(false)).expect("send");
        let waits = clock.waits().len();
        settled(&clock, waits + 1);
        clock.advance(POLL_EVERY * 10);
        settled(&clock, waits + 1);
        assert_eq!(inbox_requests(&fake), 3, "polled after deactivation");
        clock.close();
    }

    #[test]
    fn seen_sends_then_refreshes() {
        let fake = fake();
        let clock = Arc::new(ManualClock::new(NOW));
        let (tx, mut rx) = Source::spawn(fake.path().to_path_buf(), clock.clone());
        tx.send(Ask::Active(true)).expect("send");
        next(&mut rx);

        tx.send(Ask::Seen("s:abc".into())).expect("send");
        next(&mut rx);
        let reqs = fake.requests();
        assert_eq!(
            reqs[reqs.len() - 2..],
            [
                Request::InboxSeen {
                    key: "s:abc".into()
                },
                Request::Inbox
            ]
        );
        clock.close();
    }

    #[test]
    fn hide_repo_sends_then_refreshes() {
        let fake = fake();
        let clock = Arc::new(ManualClock::new(NOW));
        let (tx, mut rx) = Source::spawn(fake.path().to_path_buf(), clock.clone());
        tx.send(Ask::Active(true)).expect("send");
        next(&mut rx);

        tx.send(Ask::HideRepo {
            repo: "o/r".into(),
            hidden: true,
        })
        .expect("send");
        next(&mut rx);
        let reqs = fake.requests();
        assert_eq!(
            reqs[reqs.len() - 2..],
            [
                Request::InboxHideRepo {
                    repo: "o/r".into(),
                    hidden: true
                },
                Request::Inbox
            ]
        );
        clock.close();
    }

    #[test]
    fn a_silent_breatherd_keeps_the_last_list_and_reports_offline() {
        let mut fake = fake();
        let clock = Arc::new(ManualClock::new(NOW));
        let (tx, mut rx) = Source::spawn(fake.path().to_path_buf(), clock.clone());
        tx.send(Ask::Active(true)).expect("send");
        let Event::Data(first) = next(&mut rx);
        assert!(first.list.is_some());

        fake.stop();
        settled(&clock, 2);
        clock.advance(POLL_EVERY);
        let Event::Data(down) = next(&mut rx);
        assert!(!down.connected);
        assert_eq!(down.list, first.list);
        clock.close();
    }
}
