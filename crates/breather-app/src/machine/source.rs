//! Background connection to breatherd: polls over the Unix socket and sends snapshots.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use breather::client::request_with_timeout;
use breather_proto::inbox::InboxSummary;
use breather_proto::{CostRow, FinishedRun, Job, JobRef, QueueView, Request, Response, Sample};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use crate::inbox::source::Ask as InboxAsk;

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
    /// Waits up to `d` for the next action; an action ends the wait at once.
    fn recv(&self, actions: &Receiver<Action>, d: Duration) -> Result<Action, RecvTimeoutError>;
    /// `recv` for the Inbox worker's channel.
    fn recv_inbox(
        &self,
        asks: &Receiver<InboxAsk>,
        d: Duration,
    ) -> Result<InboxAsk, RecvTimeoutError>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    Connected,
    Disconnected {
        last_ok_ms: Option<i64>,
        retry_in: Duration,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// Shared with every model built from this snapshot, so a poll copies the window once.
    pub samples: Arc<[Sample]>,
    pub jobs: Vec<Job>,
    pub queue: QueueView,
    pub recent: Vec<FinishedRun>,
    pub costs: Vec<CostRow>,
    pub freeze_enabled: Option<bool>,
    /// What waits in the Inbox, so the badge and the notes work while the folder is closed.
    pub inbox: InboxSummary,
    pub link: Link,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Stop(JobRef),
    Allow(u64),
    Resume(Option<JobRef>),
    Freeze(bool),
    Runs {
        kind: String,
        project: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Done(String),
    Error(String),
    Runs {
        kind: String,
        project: Option<String>,
        runs: Vec<FinishedRun>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Snapshot(Snapshot),
    Reply(Reply),
}

pub struct RealClock;

impl Clock for RealClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    fn recv(&self, actions: &Receiver<Action>, d: Duration) -> Result<Action, RecvTimeoutError> {
        actions.recv_timeout(d)
    }

    fn recv_inbox(
        &self,
        asks: &Receiver<InboxAsk>,
        d: Duration,
    ) -> Result<InboxAsk, RecvTimeoutError> {
        asks.recv_timeout(d)
    }
}

const REQUEST_TIMEOUT: Duration = Duration::from_millis(300);
const BACKOFF_SECS: [u64; 4] = [1, 2, 5, 10];
const STATUS_EVERY_MS: i64 = 1_000;
const JOBS_EVERY_MS: i64 = 2_000;
const COSTS_EVERY_MS: i64 = 60_000;
const WINDOW_MS: i64 = 3_600_000;
const MAX_SAMPLES: usize = 3_600;
const RUNS_LIMIT: u32 = 20;

pub struct Source;

impl Source {
    /// The event channel is async so the app sleeps until the worker has something; it closes
    /// when the worker thread ends, also by a panic.
    pub fn spawn(
        sock: PathBuf,
        clock: Arc<dyn Clock>,
    ) -> (Sender<Action>, UnboundedReceiver<Event>) {
        let (action_tx, action_rx) = mpsc::channel();
        let (event_tx, event_rx) = unbounded();
        thread::spawn(move || Worker::new(sock, clock).run(&action_rx, &event_tx));
        (action_tx, event_rx)
    }
}

struct Worker {
    sock: PathBuf,
    clock: Arc<dyn Clock>,
    samples: Vec<Sample>,
    jobs: Vec<Job>,
    queue: QueueView,
    recent: Vec<FinishedRun>,
    costs: Vec<CostRow>,
    freeze_enabled: Option<bool>,
    inbox: InboxSummary,
    connected: bool,
    failures: usize,
    last_ok_ms: Option<i64>,
    retry_in: Duration,
    next_retry_ms: i64,
    next_status_ms: i64,
    next_jobs_ms: i64,
    next_costs_ms: i64,
    // A change outside a poll (an action broke the link) that needs a snapshot.
    dirty: bool,
}

impl Worker {
    fn new(sock: PathBuf, clock: Arc<dyn Clock>) -> Worker {
        Worker {
            sock,
            clock,
            samples: Vec::new(),
            jobs: Vec::new(),
            queue: QueueView::default(),
            recent: Vec::new(),
            costs: Vec::new(),
            freeze_enabled: None,
            inbox: InboxSummary::default(),
            connected: false,
            failures: 0,
            last_ok_ms: None,
            retry_in: Duration::ZERO,
            next_retry_ms: 0,
            next_status_ms: 0,
            next_jobs_ms: 0,
            next_costs_ms: 0,
            dirty: false,
        }
    }

    /// Sleeps until the next poll is due or an action arrives, whichever is first.
    fn run(mut self, actions: &Receiver<Action>, events: &UnboundedSender<Event>) {
        loop {
            let now = self.clock.now_ms();
            if self.tick(now)
                && events
                    .unbounded_send(Event::Snapshot(self.snapshot()))
                    .is_err()
            {
                return;
            }
            let wait = (self.next_due_ms() - now).max(1);
            match self.clock.recv(actions, Duration::from_millis(wait as u64)) {
                Ok(action) => {
                    let reply = self.act(action, self.clock.now_ms());
                    if events.unbounded_send(Event::Reply(reply)).is_err() {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn next_due_ms(&self) -> i64 {
        if self.connected {
            self.next_status_ms
                .min(self.next_jobs_ms)
                .min(self.next_costs_ms)
        } else {
            self.next_retry_ms
        }
    }

    /// Does what is due; true when the snapshot changed.
    fn tick(&mut self, now: i64) -> bool {
        let dirty = std::mem::take(&mut self.dirty);
        if !self.connected {
            if now < self.next_retry_ms {
                return dirty;
            }
            if self.fill(now).is_ok() {
                self.connected = true;
                self.failures = 0;
                self.last_ok_ms = Some(now);
                self.next_status_ms = now + STATUS_EVERY_MS;
                self.next_jobs_ms = now + JOBS_EVERY_MS;
                self.next_costs_ms = now + COSTS_EVERY_MS;
            } else {
                self.fail(now);
            }
            return true;
        }
        if now < self.next_status_ms && now < self.next_jobs_ms && now < self.next_costs_ms {
            return false;
        }
        if self.poll(now).is_ok() {
            self.last_ok_ms = Some(now);
        } else {
            self.fail(now);
        }
        true
    }

    fn fail(&mut self, now: i64) {
        self.connected = false;
        self.failures += 1;
        let step = (self.failures - 1).min(BACKOFF_SECS.len() - 1);
        self.retry_in = Duration::from_secs(BACKOFF_SECS[step]);
        self.next_retry_ms = now + self.retry_in.as_millis() as i64;
    }

    fn ask(&self, req: &Request) -> Result<Response, ()> {
        match request_with_timeout(&self.sock, req, REQUEST_TIMEOUT) {
            // breatherd answered but the data is unusable: still a disconnect, logged for the banner.
            Ok(Response::Error(msg)) => {
                eprintln!("breather-app: breatherd refused {req:?}: {msg}");
                Err(())
            }
            Err(_) => Err(()),
            Ok(resp) => Ok(resp),
        }
    }

    /// First contact or reconnect: everything, including the last hour of samples.
    fn fill(&mut self, now: i64) -> Result<(), ()> {
        self.poll_status(now)?;
        match self.ask(&Request::Samples {
            since_ms: now - WINDOW_MS,
        })? {
            Response::Samples(v) => self.merge(v, now),
            _ => return Err(()),
        }
        self.poll_jobs()?;
        self.poll_costs()
    }

    fn poll(&mut self, now: i64) -> Result<(), ()> {
        if now >= self.next_status_ms {
            self.poll_status(now)?;
            self.next_status_ms = now + STATUS_EVERY_MS;
        }
        if now >= self.next_jobs_ms {
            self.poll_jobs()?;
            self.next_jobs_ms = now + JOBS_EVERY_MS;
        }
        if now >= self.next_costs_ms {
            self.poll_costs()?;
            self.next_costs_ms = now + COSTS_EVERY_MS;
        }
        Ok(())
    }

    fn poll_status(&mut self, now: i64) -> Result<(), ()> {
        let Response::Status {
            sample,
            jobs,
            queue,
            inbox,
        } = self.ask(&Request::Status)?
        else {
            return Err(());
        };
        self.jobs = jobs;
        self.queue = queue;
        self.inbox = inbox;
        if let Some(s) = sample {
            // Out-of-order or repeated timestamps are dropped, so the series only grows forward.
            if self.samples.last().is_none_or(|last| s.ts_ms > last.ts_ms) {
                self.samples.push(s);
            }
        }
        self.trim(now);
        Ok(())
    }

    fn poll_jobs(&mut self) -> Result<(), ()> {
        let Response::Jobs { recent, .. } = self.ask(&Request::Jobs)? else {
            return Err(());
        };
        self.recent = recent;
        let Response::Freeze { enabled, .. } = self.ask(&Request::Freeze { enabled: None })? else {
            return Err(());
        };
        self.freeze_enabled = Some(enabled);
        Ok(())
    }

    fn poll_costs(&mut self) -> Result<(), ()> {
        let Response::Costs(rows) = self.ask(&Request::Costs)? else {
            return Err(());
        };
        self.costs = rows;
        Ok(())
    }

    fn merge(&mut self, incoming: Vec<Sample>, now: i64) {
        self.samples.extend(incoming);
        self.samples.sort_by_key(|s| s.ts_ms);
        self.samples.dedup_by_key(|s| s.ts_ms);
        self.trim(now);
    }

    fn trim(&mut self, now: i64) {
        self.samples.retain(|s| s.ts_ms >= now - WINDOW_MS);
        let extra = self.samples.len().saturating_sub(MAX_SAMPLES);
        self.samples.drain(..extra);
    }

    fn act(&mut self, action: Action, now: i64) -> Reply {
        let (req, runs_of) = match action {
            Action::Stop(target) => (Request::Stop { target }, None),
            Action::Allow(id) => (Request::Allow { id }, None),
            Action::Resume(target) => (Request::Resume { target }, None),
            Action::Freeze(on) => (Request::Freeze { enabled: Some(on) }, None),
            Action::Runs { kind, project } => (
                Request::Runs {
                    kind: kind.clone(),
                    project: project.clone(),
                    limit: RUNS_LIMIT,
                },
                Some((kind, project)),
            ),
        };
        let reply = match request_with_timeout(&self.sock, &req, REQUEST_TIMEOUT) {
            Ok(Response::Done(text)) => Reply::Done(text),
            Ok(Response::Freeze { enabled, .. }) => {
                self.freeze_enabled = Some(enabled);
                Reply::Done(String::new())
            }
            Ok(Response::Runs(runs)) => match runs_of {
                Some((kind, project)) => Reply::Runs {
                    kind,
                    project,
                    runs,
                },
                None => self.broken("unexpected response".into(), now),
            },
            // breatherd answered with a refusal: the link is fine.
            Ok(Response::Error(msg)) => Reply::Error(msg),
            Ok(_) => self.broken("unexpected response".into(), now),
            Err(e) => self.broken(e.to_string(), now),
        };
        // Show the effect on the next tick instead of waiting for the poll interval.
        self.next_status_ms = 0;
        self.next_jobs_ms = 0;
        reply
    }

    /// An action found the link broken. Already down, it leaves the reconnect schedule alone.
    fn broken(&mut self, msg: String, now: i64) -> Reply {
        if self.connected {
            self.fail(now);
            self.dirty = true;
        }
        Reply::Error(msg)
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            samples: Arc::from(self.samples.as_slice()),
            jobs: self.jobs.clone(),
            queue: self.queue.clone(),
            recent: self.recent.clone(),
            costs: self.costs.clone(),
            freeze_enabled: self.freeze_enabled,
            inbox: self.inbox.clone(),
            link: if self.connected {
                Link::Connected
            } else {
                Link::Disconnected {
                    last_ok_ms: self.last_ok_ms,
                    retry_in: self.retry_in,
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use futures::channel::mpsc::{UnboundedReceiver, unbounded};

    use breather_proto::{Pressure, QueueView, Request, Response, Sample, Zone};

    use super::{Action, Event, Link, Reply, Snapshot, Source};
    use crate::testing::fake_breatherd::FakeBreatherd;
    use crate::testing::manual_clock::ManualClock;

    const NOW: i64 = 10_000_000_000;
    const WAIT: Duration = Duration::from_secs(2);

    fn sample(ts_ms: i64) -> Sample {
        Sample {
            ts_ms,
            mem_total: 16 << 30,
            mem_used: 8 << 30,
            mem_available: 8 << 30,
            mem_compressed: 0,
            swap_used: 0,
            pressure: Pressure::Normal,
            cpu_p: 1.0,
            cpu_e: 1.0,
            load1: 1.0,
            disk_free: 100 << 30,
            swapin_rate: None,
            decompression_rate: None,
            swapin_avg: None,
            zone_reasons: Vec::new(),
            zone: Zone::Green,
        }
    }

    struct Rig {
        fake: FakeBreatherd,
        clock: Arc<ManualClock>,
        tx: Sender<Action>,
        rx: UnboundedReceiver<Event>,
        history: Arc<Mutex<Vec<Sample>>>,
    }

    impl Rig {
        /// A healthy breatherd whose Status sample carries the clock's time and whose
        /// Samples answer is `history`.
        fn new(history: Vec<Sample>) -> Rig {
            let mut rig = Rig::idle(history);
            rig.spawn();
            rig
        }

        fn idle(history: Vec<Sample>) -> Rig {
            let fake = FakeBreatherd::start();
            let clock = Arc::new(ManualClock::new(NOW));
            let history = Arc::new(Mutex::new(history));
            let (c, h) = (clock.clone(), history.clone());
            fake.answer(move |req| {
                use crate::machine::source::Clock;
                Some(match req {
                    Request::Status => Response::Status {
                        sample: Some(sample(c.now_ms())),
                        jobs: Vec::new(),
                        queue: QueueView::default(),
                        inbox: Default::default(),
                    },
                    Request::Samples { .. } => {
                        Response::Samples(h.lock().map(|v| v.clone()).unwrap_or_default())
                    }
                    Request::Jobs => Response::Jobs {
                        running: Vec::new(),
                        recent: Vec::new(),
                    },
                    Request::Costs => Response::Costs(Vec::new()),
                    Request::Freeze { .. } => Response::Freeze {
                        enabled: false,
                        frozen: Vec::new(),
                    },
                    Request::Allow { .. } => Response::Done("allowed".into()),
                    _ => return None,
                })
            });
            let (tx, _) = std::sync::mpsc::channel::<Action>();
            let (_, rx) = unbounded::<Event>();
            Rig {
                fake,
                clock,
                tx,
                rx,
                history,
            }
        }

        fn spawn(&mut self) {
            let (tx, rx) = Source::spawn(self.fake.path().to_path_buf(), self.clock.clone());
            self.tx = tx;
            self.rx = rx;
        }

        /// The next event, waiting up to `WAIT` of real time for it.
        fn event(&mut self) -> Event {
            let deadline = Instant::now() + WAIT;
            loop {
                if let Ok(event) = self.rx.try_recv() {
                    return event;
                }
                assert!(Instant::now() < deadline, "no event within {WAIT:?}");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn snapshot(&mut self) -> Snapshot {
            loop {
                if let Event::Snapshot(s) = self.event() {
                    return s;
                }
            }
        }

        fn reply(&mut self) -> Reply {
            loop {
                if let Event::Reply(r) = self.event() {
                    return r;
                }
            }
        }

        fn step(&mut self, ms: u64) -> Snapshot {
            self.clock.advance(Duration::from_millis(ms));
            self.snapshot()
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.clock.close();
        }
    }

    fn disconnected(s: &Snapshot) -> (Option<i64>, Duration) {
        match s.link {
            Link::Disconnected {
                last_ok_ms,
                retry_in,
            } => (last_ok_ms, retry_in),
            Link::Connected => panic!("expected a disconnected link"),
        }
    }

    #[test]
    fn initial_fill_requests_one_hour() {
        let mut rig = Rig::new(vec![sample(NOW - 5_000)]);
        let first = rig.snapshot();
        assert_eq!(first.link, Link::Connected);
        assert!(
            rig.fake.requests().contains(&Request::Samples {
                since_ms: NOW - 3_600_000
            }),
            "{:?}",
            rig.fake.requests()
        );
        let ts: Vec<i64> = first.samples.iter().map(|s| s.ts_ms).collect();
        assert_eq!(ts, vec![NOW - 5_000, NOW]);
        assert_eq!(first.freeze_enabled, Some(false));
    }

    #[test]
    fn status_sample_appended_once() {
        let mut rig = Rig::idle(Vec::new());
        rig.fake.answer(|req| {
            Some(match req {
                Request::Status => Response::Status {
                    sample: Some(sample(NOW - 500)),
                    jobs: Vec::new(),
                    queue: QueueView::default(),
                    inbox: Default::default(),
                },
                Request::Samples { .. } => Response::Samples(Vec::new()),
                Request::Jobs => Response::Jobs {
                    running: Vec::new(),
                    recent: Vec::new(),
                },
                Request::Costs => Response::Costs(Vec::new()),
                _ => Response::Freeze {
                    enabled: true,
                    frozen: Vec::new(),
                },
            })
        });
        rig.spawn();
        assert_eq!(rig.snapshot().samples.len(), 1);
        assert_eq!(rig.step(1_000).samples.len(), 1);
        assert_eq!(rig.step(1_000).samples.len(), 1);
    }

    #[test]
    fn ring_capped_at_3600() {
        let history = (1..=4_000).map(|i| sample(NOW - i)).rev().collect();
        let mut rig = Rig::new(history);
        let snap = rig.snapshot();
        assert_eq!(snap.samples.len(), 3_600);
        assert_eq!(snap.samples.last().map(|s| s.ts_ms), Some(NOW));
        assert_eq!(snap.samples.first().map(|s| s.ts_ms), Some(NOW - 3_599));
        assert!(snap.samples.windows(2).all(|w| w[0].ts_ms < w[1].ts_ms));
    }

    #[test]
    fn starts_disconnected_when_no_socket() {
        let mut rig = Rig::idle(Vec::new());
        rig.fake.stop();
        rig.spawn();
        let first = rig.snapshot();
        assert_eq!(disconnected(&first), (None, Duration::from_secs(1)));
        assert!(first.samples.is_empty());
    }

    #[test]
    fn backoff_sequence() {
        let mut rig = Rig::idle(Vec::new());
        rig.fake.stop();
        rig.spawn();
        let mut seen = vec![disconnected(&rig.snapshot()).1];
        for wait in [1_000, 2_000, 5_000, 10_000] {
            seen.push(disconnected(&rig.step(wait)).1);
        }
        let secs: Vec<u64> = seen.iter().map(Duration::as_secs).collect();
        assert_eq!(secs, vec![1, 2, 5, 10, 10]);
    }

    #[test]
    fn breatherd_restart_does_not_duplicate_samples() {
        let mut rig = Rig::new(vec![
            sample(NOW - 5_000),
            sample(NOW - 4_000),
            sample(NOW - 3_000),
        ]);
        assert_eq!(rig.snapshot().link, Link::Connected);

        rig.fake.stop();
        let down = rig.step(1_000);
        assert_eq!(disconnected(&down), (Some(NOW), Duration::from_secs(1)));
        assert_eq!(down.samples.len(), 4, "last good data is kept");

        *rig.history.lock().expect("history lock") =
            (-4..=1).map(|i| sample(NOW + i * 1_000)).collect();
        rig.fake.restart();
        let back = rig.step(1_000);
        assert_eq!(back.link, Link::Connected);
        let ts: Vec<i64> = back.samples.iter().map(|s| s.ts_ms).collect();
        let want: Vec<i64> = (-5..=2).map(|i| NOW + i * 1_000).collect();
        assert_eq!(ts, want);
    }

    #[test]
    fn actions_sent_once_and_replied() {
        let mut rig = Rig::new(Vec::new());
        rig.snapshot();
        rig.tx.send(Action::Allow(7)).expect("send");
        rig.clock.advance(Duration::from_millis(100));
        assert_eq!(rig.reply(), Reply::Done("allowed".into()));
        rig.step(1_000);
        rig.step(1_000);
        let allows = rig
            .fake
            .requests()
            .into_iter()
            .filter(|r| matches!(r, Request::Allow { .. }))
            .count();
        assert_eq!(allows, 1);
        assert!(rig.fake.requests().contains(&Request::Allow { id: 7 }));
    }

    /// Waits until the worker has asked the clock for `n` waits.
    fn waits_after(rig: &Rig, n: usize) -> Vec<Duration> {
        for _ in 0..2_000 {
            let waits = rig.clock.waits();
            if waits.len() >= n {
                return waits;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("the worker never waited {n} times: {:?}", rig.clock.waits());
    }

    #[test]
    fn worker_sleeps_until_the_next_poll() {
        let mut rig = Rig::new(Vec::new());
        assert_eq!(rig.snapshot().link, Link::Connected);
        assert_eq!(waits_after(&rig, 1)[0], Duration::from_millis(1_000));
        rig.step(1_000);
        assert_eq!(waits_after(&rig, 2)[1], Duration::from_millis(1_000));
    }

    #[test]
    fn worker_sleeps_until_the_next_retry_when_down() {
        let mut rig = Rig::idle(Vec::new());
        rig.fake.stop();
        rig.spawn();
        rig.snapshot();
        assert_eq!(waits_after(&rig, 1)[0], Duration::from_secs(1));
    }

    #[test]
    fn an_action_wakes_the_worker_at_once() {
        let mut rig = Rig::new(Vec::new());
        rig.snapshot();
        waits_after(&rig, 1);
        // The clock does not move: only the action can end the wait.
        rig.tx.send(Action::Allow(7)).expect("send");
        assert_eq!(rig.reply(), Reply::Done("allowed".into()));
    }

    /// Healthy for everything but Allow, which gets `allow`.
    fn healthy_but_allow(allow: Option<Response>) -> impl Fn(&Request) -> Option<Response> {
        move |req| match req {
            Request::Allow { .. } => allow.clone(),
            Request::Status => Some(Response::Status {
                sample: None,
                jobs: Vec::new(),
                queue: QueueView::default(),
                inbox: Default::default(),
            }),
            Request::Jobs => Some(Response::Jobs {
                running: Vec::new(),
                recent: Vec::new(),
            }),
            Request::Costs => Some(Response::Costs(Vec::new())),
            _ => Some(Response::Freeze {
                enabled: false,
                frozen: Vec::new(),
            }),
        }
    }

    fn connected_rig_with_allow(allow: Option<Response>) -> Rig {
        let mut rig = Rig::new(Vec::new());
        assert_eq!(rig.snapshot().link, Link::Connected);
        rig.fake.answer(healthy_but_allow(allow));
        rig.tx.send(Action::Allow(7)).expect("send");
        rig.clock.advance(Duration::from_millis(100));
        rig
    }

    #[test]
    fn failed_action_disconnects() {
        // The connection closes without a reply while polls stay healthy.
        let mut rig = connected_rig_with_allow(None);
        assert!(matches!(rig.reply(), Reply::Error(_)));
        let snap = rig.snapshot();
        assert_eq!(disconnected(&snap), (Some(NOW), Duration::from_secs(1)));
    }

    #[test]
    fn unexpected_action_response_disconnects() {
        let mut rig = connected_rig_with_allow(Some(Response::Notices(Vec::new())));
        assert!(matches!(rig.reply(), Reply::Error(_)));
        assert!(matches!(rig.snapshot().link, Link::Disconnected { .. }));
    }

    #[test]
    fn daemon_error_keeps_link_connected() {
        let mut rig = connected_rig_with_allow(Some(Response::Error("gone".into())));
        assert_eq!(rig.reply(), Reply::Error("gone".into()));
        assert_eq!(rig.snapshot().link, Link::Connected);
    }

    #[test]
    fn an_action_while_down_keeps_the_retry_schedule() {
        let mut rig = Rig::idle(Vec::new());
        rig.fake.stop();
        rig.spawn();
        assert_eq!(disconnected(&rig.snapshot()).1, Duration::from_secs(1));
        rig.tx.send(Action::Allow(7)).expect("send");
        assert!(matches!(rig.reply(), Reply::Error(_)));
        rig.fake.restart();
        assert_eq!(rig.step(1_000).link, Link::Connected);
    }

    #[test]
    fn bad_response_is_disconnect() {
        let mut rig = Rig::idle(Vec::new());
        let bad = Arc::new(AtomicBool::new(true));
        let flag = bad.clone();
        rig.fake.answer(move |req| {
            flag.load(Ordering::SeqCst).then(|| match req {
                Request::Status => Response::Notices(Vec::new()),
                _ => Response::Done(String::new()),
            })
        });
        rig.spawn();
        let first = rig.snapshot();
        assert_eq!(disconnected(&first), (None, Duration::from_secs(1)));
    }
}
