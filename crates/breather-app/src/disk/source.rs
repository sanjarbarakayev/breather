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
use breather_proto::storage::{Report, ReportSummary};
use breather_proto::{Request, Response, StorageVerb};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use super::model::Space;

pub const POLL_EVERY: Duration = Duration::from_secs(60);
const RETRY_EVERY: Duration = Duration::from_secs(10);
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
    pub space: Option<Space>,
    pub connected: bool,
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
    Data(Data),
    Reply(StorageVerb, Reply),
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
    pub fn spawn(sock: PathBuf, space: SpaceFn) -> (Sender<StorageVerb>, UnboundedReceiver<Event>) {
        let (action_tx, action_rx) = mpsc::channel();
        let (event_tx, event_rx) = unbounded();
        thread::spawn(move || Worker { sock, space }.run(&action_rx, &event_tx));
        (action_tx, event_rx)
    }
}

struct Worker {
    sock: PathBuf,
    space: SpaceFn,
}

impl Worker {
    fn run(self, actions: &Receiver<StorageVerb>, events: &UnboundedSender<Event>) {
        let mut last: Option<Data> = None;
        loop {
            let data = self.fetch(last.as_ref());
            let wait = if data.connected {
                POLL_EVERY
            } else {
                RETRY_EVERY
            };
            // An unchanged poll sends nothing, so the app does not redraw for it.
            if last.as_ref() != Some(&data) {
                if events.unbounded_send(Event::Data(data.clone())).is_err() {
                    return;
                }
                last = Some(data);
            }
            match actions.recv_timeout(wait) {
                Ok(verb) => {
                    let reply = self.act(&verb);
                    if events.unbounded_send(Event::Reply(verb, reply)).is_err() {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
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
        let reviewed = match self.ask(&Request::StorageReviewed { reviewed: None }) {
            Some(Response::StorageReviewed { reviewed }) => Some(reviewed),
            _ => None,
        };
        match (newest, log) {
            (Some(report), Some(log)) => Data {
                report,
                log,
                auto,
                reviewed,
                space,
                connected: true,
            },
            _ => Data {
                report: last.and_then(|d| d.report.clone()),
                log: last.map(|d| d.log.clone()).unwrap_or_default(),
                auto: last.and_then(|d| d.auto),
                reviewed: last.and_then(|d| d.reviewed),
                space,
                connected: false,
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
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use breather_proto::storage::{ReportSummary, RunKind};
    use breather_proto::{Request, Response, StorageVerb};

    use super::{Event, Reply, Source};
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

        tx.send(StorageVerb::Clean).expect("send");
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
}
