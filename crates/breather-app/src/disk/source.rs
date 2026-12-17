//! Background connection to breatherd for the Disk section: storage reports every minute and right
//! after each action, over the same socket as the Machine worker.

use std::ffi::CString;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use breather::client::request_with_timeout;
use breather_proto::storage::{Pending, Report, ReportSummary, Unit};
use breather_proto::{Request, Response, StorageNow, StorageVerb};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use super::model::Space;

pub const POLL_EVERY: Duration = Duration::from_secs(60);
/// While a storage run is queued or running, its place and state change by the second, as
/// the Mac page polls its jobs.
pub const BUSY_POLL_EVERY: Duration = Duration::from_secs(1);
const RETRY_EVERY: Duration = Duration::from_secs(10);

/// How often the worker asks breatherd; shorter in tests.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub poll: Duration,
    /// While a storage run is on: only its state is asked for.
    pub busy: Duration,
    pub retry: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            poll: POLL_EVERY,
            busy: BUSY_POLL_EVERY,
            retry: RETRY_EVERY,
        }
    }
}
// The newest report carries every worktree: more than a status poll.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const LOG_LIMIT: u32 = 20;

pub type SpaceFn = Box<dyn Fn() -> Option<Space> + Send>;

#[derive(Debug, Clone, PartialEq)]
pub struct Data {
    /// The newest Scan, Clean or DryRun report: the only source of worktree rows.
    pub report: Option<Report>,
    /// Run summaries, newest first.
    pub log: Vec<ReportSummary>,
    /// breatherd's automatic runs; `None` when unknown.
    pub auto: Option<bool>,
    /// The user has reviewed a dry run (`breather storage reviewed`); `None` when unknown.
    pub reviewed: Option<bool>,
    /// What gated cleanup steps may remove, and the newest dry run still open to approval.
    pub approved: Vec<Unit>,
    pub pending: Option<Pending>,
    pub space: Option<Space>,
    pub connected: bool,
    /// The storage run breatherd has queued or running.
    pub now: Option<StorageNow>,
}

/// What the app asks the worker to send.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    Run(StorageVerb),
    /// The user's yes to the dry run they read, named by its time.
    Approve {
        dry_run_ms: i64,
    },
    /// breatherd's `StorageStop`: breatherd picks its own run, so no id the app saw is sent.
    Stop,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Started,
    /// breatherd already has a storage run queued or running.
    Busy,
    Refused(String),
    /// No answer: breatherd is down or the reply was unusable.
    Down,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Data(Box<Data>),
    Reply(StorageVerb, Reply),
    Stopped(Reply),
    Approved(Reply),
}

/// Free and total bytes of the volume holding `path`.
pub fn disk_space(path: &Path) -> Option<Space> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st = MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `c` is a valid C string and `st` is writable storage for one statvfs.
    if unsafe { libc::statvfs(c.as_ptr(), st.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs returned 0, so it filled the struct.
    let st = unsafe { st.assume_init() };
    let frsize = st.f_frsize;
    Some(Space {
        free: u64::from(st.f_bavail).saturating_mul(frsize),
        total: u64::from(st.f_blocks).saturating_mul(frsize),
    })
}

pub struct Source;

impl Source {
    /// The event channel closes when the worker thread ends.
    pub fn spawn(sock: PathBuf, space: SpaceFn) -> (Sender<Ask>, UnboundedReceiver<Event>) {
        Source::spawn_with(sock, space, Timing::default())
    }

    pub fn spawn_with(
        sock: PathBuf,
        space: SpaceFn,
        timing: Timing,
    ) -> (Sender<Ask>, UnboundedReceiver<Event>) {
        let (action_tx, action_rx) = mpsc::channel();
        let (event_tx, event_rx) = unbounded();
        thread::spawn(move || {
            Worker {
                sock,
                space,
                timing,
            }
            .run(&action_rx, &event_tx)
        });
        (action_tx, event_rx)
    }
}

struct Worker {
    sock: PathBuf,
    space: SpaceFn,
    timing: Timing,
}

impl Worker {
    fn run(self, actions: &Receiver<Ask>, events: &UnboundedSender<Event>) {
        let mut last: Option<Data> = None;
        let mut data = self.fetch(None);
        loop {
            let wait = match (data.connected, data.now.is_some()) {
                (false, _) => self.timing.retry,
                (true, true) => self.timing.busy,
                (true, false) => self.timing.poll,
            };
            // An unchanged poll sends nothing, so the app does not redraw for it.
            if last.as_ref() != Some(&data) {
                if events
                    .unbounded_send(Event::Data(Box::new(data.clone())))
                    .is_err()
                {
                    return;
                }
                last = Some(data.clone());
            }
            match actions.recv_timeout(wait) {
                Ok(ask) => {
                    let event = match ask {
                        Ask::Run(verb) => {
                            let reply = self.act(&verb);
                            Event::Reply(verb, reply)
                        }
                        Ask::Stop => Event::Stopped(self.stop()),
                        Ask::Approve { dry_run_ms } => Event::Approved(self.approve(dry_run_ms)),
                    };
                    if events.unbounded_send(event).is_err() {
                        return;
                    }
                    data = self.fetch(last.as_ref());
                }
                Err(RecvTimeoutError::Timeout) => data = self.poll(&data),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// While a run is on only its state is asked for; the full report again once it
    /// ends (or breatherd stops answering).
    fn poll(&self, data: &Data) -> Data {
        if data.connected
            && data.now.is_some()
            && let Some(Response::StorageNow(Some(now))) = self.ask(&Request::StorageNow)
        {
            return Data {
                now: Some(now),
                space: (self.space)(),
                ..data.clone()
            };
        }
        self.fetch(Some(data))
    }

    fn ask(&self, req: &Request) -> Option<Response> {
        request_with_timeout(&self.sock, req, REQUEST_TIMEOUT).ok()
    }

    /// The newest full report and the run summaries; on failure the last ones stay, marked
    /// offline.
    fn fetch(&self, last: Option<&Data>) -> Data {
        let space = (self.space)();
        let newest = match self.ask(&Request::StorageReport) {
            Some(Response::StorageReport(r)) => Some(r),
            _ => None,
        };
        let log = match self.ask(&Request::StorageLog { limit: LOG_LIMIT }) {
            Some(Response::StorageLog(v)) => Some(v),
            _ => None,
        };
        let auto = match self.ask(&Request::StorageAuto { enabled: None }) {
            Some(Response::StorageAuto { enabled }) => Some(enabled),
            _ => None,
        };
        let (reviewed, approved, pending) = match self.ask(&Request::StorageReviewed {
            reviewed: None,
            dry_run_ms: None,
        }) {
            Some(Response::StorageReviewed {
                reviewed,
                approved,
                pending,
            }) => (Some(reviewed), approved, pending),
            _ => (None, Vec::new(), None),
        };
        let now = match self.ask(&Request::StorageNow) {
            Some(Response::StorageNow(now)) => now,
            _ => None,
        };
        match (newest, log) {
            (Some(report), Some(log)) => Data {
                report,
                log,
                auto,
                reviewed,
                approved,
                pending,
                space,
                connected: true,
                now,
            },
            _ => Data {
                report: last.and_then(|d| d.report.clone()),
                log: last.map(|d| d.log.clone()).unwrap_or_default(),
                auto: last.and_then(|d| d.auto),
                reviewed: last.and_then(|d| d.reviewed),
                approved: last.map(|d| d.approved.clone()).unwrap_or_default(),
                pending: last.and_then(|d| d.pending.clone()),
                space,
                connected: false,
                now: None,
            },
        }
    }

    fn act(&self, verb: &StorageVerb) -> Reply {
        let req = Request::StorageRun { verb: verb.clone() };
        match self.ask(&req) {
            Some(Response::Done(_)) => Reply::Started,
            // breatherd refuses a second run with this text (breatherd/src/storage/ctl.rs); no code exists.
            Some(Response::Error(msg)) if msg.contains("already queued or running") => Reply::Busy,
            Some(Response::Error(msg)) => Reply::Refused(msg),
            _ => Reply::Down,
        }
    }

    fn approve(&self, dry_run_ms: i64) -> Reply {
        let req = Request::StorageReviewed {
            reviewed: Some(true),
            dry_run_ms: Some(dry_run_ms),
        };
        match self.ask(&req) {
            Some(Response::StorageReviewed { .. }) => Reply::Started,
            Some(Response::Error(msg)) => Reply::Refused(msg),
            _ => Reply::Down,
        }
    }

    fn stop(&self) -> Reply {
        match self.ask(&Request::StorageStop) {
            Some(Response::Done(_)) => Reply::Started,
            Some(Response::Error(msg)) => Reply::Refused(msg),
            _ => Reply::Down,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use breather_proto::storage::{ReportSummary, RunKind};
    use breather_proto::{Request, Response, StorageNow, StorageRunState, StorageVerb};

    use super::{Ask, Event, Reply, Source};
    use crate::disk::model::tests::report;
    use crate::testing::fake_breatherd::FakeBreatherd;

    fn next(rx: &mut futures::channel::mpsc::UnboundedReceiver<Event>) -> Event {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(e) = rx.try_recv() {
                return e;
            }
            assert!(Instant::now() < deadline, "no event");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn report_and_summaries_arrive_and_an_action_polls_again() {
        let fake = FakeBreatherd::start();
        fake.answer(|req| {
            Some(match req {
                Request::StorageReport => {
                    Response::StorageReport(Some(report(RunKind::Scan, 100, vec![])))
                }
                Request::StorageLog { limit } => {
                    assert!(*limit <= 20, "{limit}");
                    let act = report(RunKind::Act, 300, vec![]);
                    let scan = report(RunKind::Scan, 100, vec![]);
                    Response::StorageLog(vec![ReportSummary::of(&act), ReportSummary::of(&scan)])
                }
                Request::StorageRun { .. } => {
                    Response::Error("a storage run is already queued or running".into())
                }
                _ => return None,
            })
        });
        let (tx, mut rx) = Source::spawn(fake.path().to_path_buf(), Box::new(|| None));
        let Event::Data(data) = next(&mut rx) else {
            panic!("data first");
        };
        assert!(data.connected);
        assert_eq!(data.report.map(|r| r.finished_ms), Some(100));
        let kinds: Vec<RunKind> = data.log.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, [RunKind::Act, RunKind::Scan]);

        tx.send(Ask::Run(StorageVerb::Clean)).expect("send");
        assert_eq!(next(&mut rx), Event::Reply(StorageVerb::Clean, Reply::Busy));
        let polls = || {
            fake.requests()
                .iter()
                .filter(|r| matches!(r, Request::StorageLog { .. }))
                .count()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while polls() < 2 {
            assert!(Instant::now() < deadline, "no poll after the action");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn the_run_in_flight_arrives_and_stop_asks_breatherd_to_stop_it() {
        let now = StorageNow {
            verb: StorageVerb::Clean,
            since_ms: 1,
            queue_id: Some(7),
            state: StorageRunState::Running { started_ms: 2 },
        };
        let held = now.clone();
        let fake = FakeBreatherd::start();
        fake.answer(move |req| {
            Some(match req {
                Request::StorageReport => Response::StorageReport(None),
                Request::StorageLog { .. } => Response::StorageLog(vec![]),
                Request::StorageNow => Response::StorageNow(Some(held.clone())),
                Request::StorageStop => Response::Done("stopped".into()),
                _ => return None,
            })
        });
        let (tx, mut rx) = Source::spawn(fake.path().to_path_buf(), Box::new(|| None));
        let Event::Data(data) = next(&mut rx) else {
            panic!("data first");
        };
        assert_eq!(data.now, Some(now));

        tx.send(Ask::Stop).expect("send");
        assert_eq!(next(&mut rx), Event::Stopped(Reply::Started));
        assert!(fake.requests().contains(&Request::StorageStop));
    }

    #[test]
    fn while_a_run_is_on_only_its_state_is_polled() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let on = Arc::new(AtomicBool::new(true));
        let held = on.clone();
        let fake = FakeBreatherd::start();
        fake.answer(move |req| {
            Some(match req {
                Request::StorageReport => Response::StorageReport(None),
                Request::StorageLog { .. } => Response::StorageLog(vec![]),
                Request::StorageNow => {
                    Response::StorageNow(held.load(Ordering::SeqCst).then_some(StorageNow {
                        verb: StorageVerb::Clean,
                        since_ms: 1,
                        queue_id: Some(3),
                        state: StorageRunState::Running { started_ms: 2 },
                    }))
                }
                _ => return None,
            })
        });
        let timing = super::Timing {
            poll: Duration::from_secs(60),
            busy: Duration::from_millis(20),
            retry: Duration::from_secs(10),
        };
        let (_tx, mut rx) =
            Source::spawn_with(fake.path().to_path_buf(), Box::new(|| None), timing);
        let Event::Data(first) = next(&mut rx) else {
            panic!("data first");
        };
        assert!(first.now.is_some());
        let count = |want: fn(&Request) -> bool| fake.requests().iter().filter(|r| want(r)).count();
        let deadline = Instant::now() + Duration::from_secs(5);
        while count(|r| matches!(r, Request::StorageNow)) < 6 {
            assert!(Instant::now() < deadline, "no busy polls");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(count(|r| matches!(r, Request::StorageReport)), 1);
        assert_eq!(count(|r| matches!(r, Request::StorageLog { .. })), 1);

        // The run ended: the full report is fetched once more.
        on.store(false, Ordering::SeqCst);
        let Event::Data(after) = next(&mut rx) else {
            panic!("data after the run");
        };
        assert_eq!(after.now, None);
        assert_eq!(count(|r| matches!(r, Request::StorageReport)), 2);
    }
}
