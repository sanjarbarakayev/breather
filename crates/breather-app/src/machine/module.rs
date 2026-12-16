//! The Machine module: owns the breatherd connection and turns its events into state the views read.

use std::cell::{Cell, Ref, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use breather_proto::{FinishedRun, JobRef, Origin, Zone};
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use gpui_kit::{AnyElement, App, AppContext, Context, Entity, Subscription, Window};

use super::chart::HoverCell;
use super::model::{MachineModel, RowId, newest_first};
use super::source::{Action, Clock, Event, Link, RealClock, Reply, Snapshot, Source};
use super::views;
use crate::format::truncate;
use crate::module::{Command, FolderEntry, FolderIcon, ListRow, Module, Tone};
use crate::shell::Shell;
use crate::strings;
use crate::toast::{self, Toasts};

const COMMAND_CHARS: usize = 200;
// A laptop: screen and base, stroked in the text colour.
/// Phosphor Icons (MIT, see assets/icons/LICENSE).
const MAC_ICON: &[u8] = include_bytes!("../../assets/icons/laptop-duotone.svg");

pub type RunsKey = (String, Option<String>);

/// A failed history request is asked again after this long, or at once on a reconnect.
const RUNS_RETRY_MS: i64 = 10_000;

/// What an action in flight needs from its reply.
#[derive(Debug, Clone, PartialEq)]
enum Inflight {
    Plain,
    /// The freeze value it set: its reply carries no text.
    Freeze(bool),
    /// History is fetched for a page that is only viewed: a failure stays quiet.
    Runs(RunsKey),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Asked {
    /// Sent when this was the newest finished run.
    Sent(Option<i64>),
    Failed {
        at_ms: i64,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Confirm {
    Stop(JobRef),
    Freeze,
}

#[derive(Debug, Clone, PartialEq)]
pub enum JobAction {
    /// `confirm` is true for a job that is running or frozen (it holds live work).
    Stop {
        target: JobRef,
        confirm: bool,
    },
    Allow(u64),
    Resume(JobRef),
}

impl JobAction {
    pub fn targets(&self, other: &JobRef) -> bool {
        matches!(self, JobAction::Stop { target, .. } if target == other)
    }
}

/// What the job page shows, already reduced to display values.
#[derive(Debug, Clone, PartialEq)]
pub struct JobInfo {
    pub kind: String,
    pub project: Option<String>,
    pub command: String,
    pub cwd: Option<String>,
    pub origin: Option<Origin>,
    pub session: Option<String>,
    pub queue_id: Option<u64>,
    pub started_ago_ms: Option<u64>,
    pub waited_ms: Option<u64>,
    pub ran_ms: Option<u64>,
    /// Why a running queue job went quiet, and for how long.
    pub stall: Option<(String, u64)>,
    pub actions: Vec<JobAction>,
}

/// A finished run's identity; its index in `recent` is not stable.
type RunId = (i64, String);

pub struct MachineState {
    tx: Sender<Action>,
    clock: Arc<dyn Clock>,
    snap: Snapshot,
    model: Rc<MachineModel>,
    now_ms: i64,
    confirm: Option<Confirm>,
    toasts: Toasts,
    /// One entry per action sent and not yet answered, in order.
    inflight: VecDeque<Inflight>,
    /// The last history request of each (kind, project) and how it went.
    asked: HashMap<RunsKey, Asked>,
    history: HashMap<RunsKey, Vec<FinishedRun>>,
    before: Vec<RunId>,
    shifted: Cell<bool>,
}

fn run_ids(recent: &[FinishedRun]) -> Vec<RunId> {
    recent
        .iter()
        .map(|r| (r.ended_ms, r.kind.clone()))
        .collect()
}

fn offline() -> Snapshot {
    Snapshot {
        samples: Arc::default(),
        jobs: Vec::new(),
        queue: breather_proto::QueueView::default(),
        recent: Vec::new(),
        costs: Vec::new(),
        freeze_enabled: None,
        link: Link::Disconnected {
            last_ok_ms: None,
            retry_in: Duration::ZERO,
        },
    }
}

impl MachineState {
    fn new(tx: Sender<Action>, clock: Arc<dyn Clock>) -> MachineState {
        let snap = offline();
        let now_ms = clock.now_ms();
        MachineState {
            tx,
            model: Rc::new(MachineModel::new(&snap, now_ms)),
            clock,
            snap,
            now_ms,
            confirm: None,
            toasts: Toasts::default(),
            inflight: VecDeque::new(),
            asked: HashMap::new(),
            history: HashMap::new(),
            before: Vec::new(),
            shifted: Cell::new(false),
        }
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snap
    }

    pub fn model(&self) -> &MachineModel {
        &self.model
    }

    /// The current model by reference count, for a holder that outlives this borrow.
    pub fn shared_model(&self) -> Rc<MachineModel> {
        Rc::clone(&self.model)
    }

    pub fn now_ms(&self) -> i64 {
        self.now_ms
    }

    pub fn confirm(&self) -> Option<&Confirm> {
        self.confirm.as_ref()
    }

    pub fn toast(&self) -> Option<&str> {
        self.toasts.current()
    }

    pub fn runs(&self, key: &RunsKey) -> Option<&[FinishedRun]> {
        self.history.get(key).map(|v| v.as_slice())
    }

    pub fn p90_p50(&self, key: &RunsKey) -> Option<(u64, u64)> {
        self.snap
            .costs
            .iter()
            .find(|c| c.kind == key.0 && c.project == key.1)
            .map(|c| (c.p90_peak, c.p50_ms))
    }

    /// Returns the toast text the event calls for, if any.
    fn apply(&mut self, event: Event) -> Option<String> {
        match event {
            Event::Snapshot(snap) => {
                self.now_ms = self.clock.now_ms();
                let was_up = matches!(self.snap.link, Link::Connected);
                if !was_up && matches!(snap.link, Link::Connected) {
                    // Whatever failed or was missed while down is asked for again.
                    self.asked.clear();
                }
                self.before = run_ids(&self.snap.recent);
                self.snap = snap;
                self.model = Rc::new(MachineModel::new(&self.snap, self.now_ms));
                self.shifted.set(true);
                self.drop_stale_confirm();
                None
            }
            Event::Reply(reply) => self.reply(reply),
        }
    }

    fn reply(&mut self, reply: Reply) -> Option<String> {
        let sent = self.inflight.pop_front().unwrap_or(Inflight::Plain);
        if let (Inflight::Runs(key), Reply::Error(_)) = (&sent, &reply) {
            let at_ms = self.now_ms;
            self.asked.insert(key.clone(), Asked::Failed { at_ms });
            return None;
        }
        match reply {
            // A Freeze answer carries no text: say which state it ended in.
            Reply::Done(text) if text.is_empty() => match sent {
                Inflight::Freeze(true) => Some(strings::FREEZE_ON().to_string()),
                Inflight::Freeze(false) => Some(strings::FREEZE_OFF().to_string()),
                _ => None,
            },
            Reply::Done(text) | Reply::Error(text) => Some(text),
            Reply::Runs {
                kind,
                project,
                runs,
            } => {
                self.history.insert((kind, project), newest_first(runs));
                None
            }
        }
    }

    /// The worker thread ended: its last data stays, but no longer as live.
    fn lost(&mut self) -> Event {
        let last_ok_ms = match &self.snap.link {
            Link::Connected => Some(self.now_ms),
            Link::Disconnected { last_ok_ms, .. } => *last_ok_ms,
        };
        Event::Snapshot(Snapshot {
            link: Link::Disconnected {
                last_ok_ms,
                retry_in: Duration::ZERO,
            },
            ..self.snap.clone()
        })
    }

    /// A Stop confirmation for a job that has since ended has nothing to confirm.
    fn drop_stale_confirm(&mut self) {
        if let Some(Confirm::Stop(target)) = &self.confirm {
            let alive = match target {
                JobRef::Queue(id) => {
                    let q = &self.snap.queue;
                    q.running.iter().chain(&q.waiting).any(|e| e.id == *id)
                }
                JobRef::Pid(pid) => self.snap.jobs.iter().any(|j| j.pid == *pid),
            };
            if !alive {
                self.confirm = None;
            }
        }
    }

    /// Sends the action; false means the worker is gone.
    fn send(&mut self, action: Action) -> bool {
        let inflight = match &action {
            Action::Freeze(on) => Inflight::Freeze(*on),
            Action::Runs { kind, project } => Inflight::Runs((kind.clone(), project.clone())),
            _ => Inflight::Plain,
        };
        let sent = self.tx.send(action).is_ok();
        if sent {
            self.inflight.push_back(inflight);
        }
        sent
    }

    /// Asks breatherd for the history of a (kind, project) once, again after a run finished, and
    /// again a while after a failure. Never while breatherd is down: a reconnect asks anew.
    fn want_history(&mut self, key: &RunsKey) {
        if !matches!(self.snap.link, Link::Connected) {
            return;
        }
        let newest = self.snap.recent.first().map(|r| r.ended_ms);
        match self.asked.get(key) {
            Some(Asked::Sent(at)) if *at == newest => return,
            Some(Asked::Failed { at_ms }) if self.now_ms - at_ms < RUNS_RETRY_MS => return,
            _ => {}
        }
        self.asked.insert(key.clone(), Asked::Sent(newest));
        self.send(Action::Runs {
            kind: key.0.clone(),
            project: key.1.clone(),
        });
    }

    pub fn job_info(&self, id: &RowId) -> Option<JobInfo> {
        let snap = &self.snap;
        let since = |ms: i64| u64::try_from(self.now_ms - ms).unwrap_or(0);
        match id {
            RowId::Overview | RowId::Charts => None,
            RowId::Queue(qid) => {
                let q = &snap.queue;
                let running = q.running.iter().find(|e| e.id == *qid);
                let e = running.or_else(|| q.waiting.iter().find(|e| e.id == *qid))?;
                let job = snap.jobs.iter().find(|j| j.queue_id == Some(*qid));
                let started = e.started_ms.or(job.map(|j| j.started_ms));
                let target = JobRef::Queue(*qid);
                let actions = if job.is_some_and(|j| j.frozen) {
                    vec![
                        JobAction::Resume(target),
                        JobAction::Stop {
                            target,
                            confirm: true,
                        },
                    ]
                } else if running.is_some() {
                    vec![JobAction::Stop {
                        target,
                        confirm: true,
                    }]
                } else {
                    vec![
                        JobAction::Allow(*qid),
                        JobAction::Stop {
                            target,
                            confirm: false,
                        },
                    ]
                };
                Some(JobInfo {
                    kind: e.kind.clone(),
                    project: e.project.clone(),
                    command: truncate(&e.command, COMMAND_CHARS),
                    cwd: job.map(|j| j.cwd.clone()),
                    origin: job.map(|j| j.origin),
                    session: e.session.clone(),
                    queue_id: Some(*qid),
                    started_ago_ms: started.map(since),
                    waited_ms: Some(match started {
                        Some(s) => u64::try_from(s - e.enqueued_ms).unwrap_or(0),
                        None => since(e.enqueued_ms),
                    }),
                    ran_ms: None,
                    stall: running
                        .and_then(|e| e.stalled.as_ref())
                        .filter(|_| !job.is_some_and(|j| j.frozen))
                        .map(|st| (st.reason.clone(), since(st.since_ms))),
                    actions,
                })
            }
            RowId::Pid(pid) => {
                let j = snap.jobs.iter().find(|j| j.pid == *pid)?;
                let target = JobRef::Pid(j.pid);
                let actions = if j.frozen {
                    vec![
                        JobAction::Resume(target),
                        JobAction::Stop {
                            target,
                            confirm: true,
                        },
                    ]
                } else {
                    vec![JobAction::Stop {
                        target,
                        confirm: true,
                    }]
                };
                Some(JobInfo {
                    kind: j.kind.clone(),
                    project: j.project.clone(),
                    command: truncate(&j.argv.join(" "), COMMAND_CHARS),
                    cwd: Some(j.cwd.clone()),
                    origin: Some(j.origin),
                    session: j.session.clone(),
                    queue_id: j.queue_id,
                    started_ago_ms: Some(since(j.started_ms)),
                    waited_ms: None,
                    ran_ms: None,
                    stall: None,
                    actions,
                })
            }
            RowId::Recent(i) => {
                let r = snap.recent.get(*i)?;
                Some(JobInfo {
                    kind: r.kind.clone(),
                    project: r.project.clone(),
                    command: truncate(&r.argv.join(" "), COMMAND_CHARS),
                    cwd: Some(r.cwd.clone()),
                    origin: Some(r.origin),
                    session: r.session.clone(),
                    queue_id: r.queued.as_ref().map(|q| q.id),
                    started_ago_ms: Some(since(r.started_ms)),
                    waited_ms: r.queued.as_ref().map(|q| q.waited_ms),
                    ran_ms: Some(u64::try_from(r.ended_ms - r.started_ms).unwrap_or(0)),
                    stall: None,
                    actions: Vec::new(),
                })
            }
        }
    }

    /// `Some(new_key)` when the selected row moved or vanished with the latest snapshot:
    /// a finished run follows its identity, a queue or pid job that is gone falls to the overview.
    fn follow(&self, selected: &str) -> Option<String> {
        if !self.shifted.replace(false) {
            return None;
        }
        let overview = key(&RowId::Overview);
        match parse_key(selected)? {
            RowId::Overview | RowId::Charts => None,
            id @ (RowId::Queue(_) | RowId::Pid(_)) => {
                (self.model.select(&id) != id).then_some(overview)
            }
            RowId::Recent(at) => {
                let wanted = self.before.get(at)?;
                let now = run_ids(&self.snap.recent);
                let row = now.iter().position(|id| id == wanted);
                // Repeats fold into one row: follow the row the run is listed under now.
                match row.and_then(|j| self.model.recent_row_for(j)) {
                    Some(j) if j == at => None,
                    Some(j) => Some(key(&RowId::Recent(j))),
                    None => Some(overview),
                }
            }
        }
    }
}

pub const OVERVIEW_KEY: &str = "overview";
pub const CHARTS_KEY: &str = "charts";

pub fn key(id: &RowId) -> String {
    match id {
        RowId::Overview => "overview".to_string(),
        RowId::Charts => CHARTS_KEY.to_string(),
        RowId::Queue(id) => format!("q:{id}"),
        RowId::Pid(pid) => format!("pid:{pid}"),
        RowId::Recent(i) => format!("r:{i}"),
    }
}

pub fn parse_key(key: &str) -> Option<RowId> {
    if key == "overview" {
        return Some(RowId::Overview);
    }
    if key == CHARTS_KEY {
        return Some(RowId::Charts);
    }
    let (kind, rest) = key.split_once(':')?;
    match kind {
        "q" => rest.parse().ok().map(RowId::Queue),
        "pid" => rest.parse().ok().map(RowId::Pid),
        "r" => rest.parse().ok().map(RowId::Recent),
        _ => None,
    }
}

/// Cheap handle to the Machine state. The state lives behind a `RefCell` because the
/// `Module` trait reads without a context; `pulse` carries the change notifications.
#[derive(Clone)]
pub struct Machine {
    state: Rc<RefCell<MachineState>>,
    pulse: Entity<Pulse>,
    hover: HoverCell,
}

pub struct Pulse;

impl Machine {
    pub fn state(&self) -> Ref<'_, MachineState> {
        self.state.borrow()
    }

    /// The chart bucket under the pointer; view-only state, redrawn without a pulse.
    pub fn hover(&self) -> &HoverCell {
        &self.hover
    }

    /// Calls `f` after every change to the state (each snapshot, toast and confirmation).
    pub fn observe(
        &self,
        cx: &mut App,
        mut f: impl FnMut(&Machine, &mut App) + 'static,
    ) -> Subscription {
        let machine = self.clone();
        cx.observe(&self.pulse, move |_, cx| f(&machine, cx))
    }

    fn changed(&self, cx: &mut App) {
        self.pulse.update(cx, |_, cx| cx.notify());
    }

    fn apply(&self, event: Event, cx: &mut App) {
        let toast = self.state.borrow_mut().apply(event);
        if let Some(text) = toast {
            self.show_toast(text, cx);
        }
        self.changed(cx);
    }

    fn lost(&self, cx: &mut App) {
        let event = self.state.borrow_mut().lost();
        self.apply(event, cx);
    }

    fn show_toast(&self, text: String, cx: &mut App) {
        let id = self.state.borrow_mut().toasts.push(text);
        let this = self.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(toast::LIFETIME).await;
            cx.update(|cx| {
                if this.state.borrow_mut().toasts.expire(id) {
                    this.changed(cx);
                }
            });
        })
        .detach();
    }

    fn send(&self, action: Action, cx: &mut App) {
        if !self.state.borrow_mut().send(action) {
            self.show_toast(strings::BREATHERD_DOWN().to_string(), cx);
        }
    }

    pub fn stop(&self, target: JobRef, confirm: bool, cx: &mut App) {
        if confirm {
            self.state.borrow_mut().confirm = Some(Confirm::Stop(target));
        } else {
            self.send(Action::Stop(target), cx);
        }
        self.changed(cx);
    }

    pub fn allow(&self, id: u64, cx: &mut App) {
        self.send(Action::Allow(id), cx);
    }

    pub fn resume(&self, target: JobRef, cx: &mut App) {
        self.send(Action::Resume(Some(target)), cx);
    }

    /// Turning freezing on asks first; turning it off acts at once.
    pub fn set_freeze(&self, on: bool, cx: &mut App) {
        if on {
            self.state.borrow_mut().confirm = Some(Confirm::Freeze);
            self.changed(cx);
        } else {
            self.send(Action::Freeze(false), cx);
        }
    }

    pub fn confirm_yes(&self, cx: &mut App) {
        let confirm = self.state.borrow_mut().confirm.take();
        match confirm {
            Some(Confirm::Stop(target)) => self.send(Action::Stop(target), cx),
            Some(Confirm::Freeze) => self.send(Action::Freeze(true), cx),
            None => {}
        }
        self.changed(cx);
    }

    pub fn confirm_no(&self, cx: &mut App) {
        self.state.borrow_mut().confirm = None;
        self.changed(cx);
    }

    pub fn want_history(&self, key: &RunsKey) {
        self.state.borrow_mut().want_history(key);
    }
}

pub struct MachineModule {
    machine: Machine,
}

impl MachineModule {
    /// Connects to breatherd's socket and starts polling.
    pub fn start(sock: PathBuf, cx: &mut App) -> MachineModule {
        Self::start_with_clock(sock, Arc::new(RealClock), cx)
    }

    pub fn start_with_clock(sock: PathBuf, clock: Arc<dyn Clock>, cx: &mut App) -> MachineModule {
        let (tx, rx) = Source::spawn(sock, clock.clone());
        Self::attach(tx, rx, clock, cx)
    }

    /// No socket path to poll (no HOME): the module only shows the disconnected banner.
    pub fn disconnected(cx: &mut App) -> MachineModule {
        let (tx, _rx) = channel();
        Self::build(tx, Arc::new(RealClock), cx)
    }

    fn build(tx: Sender<Action>, clock: Arc<dyn Clock>, cx: &mut App) -> MachineModule {
        let machine = Machine {
            state: Rc::new(RefCell::new(MachineState::new(tx, clock))),
            pulse: cx.new(|_| Pulse),
            hover: HoverCell::default(),
        };
        MachineModule { machine }
    }

    /// Applies the worker's events as they arrive; nothing runs while it has none.
    pub(crate) fn attach(
        tx: Sender<Action>,
        mut rx: UnboundedReceiver<Event>,
        clock: Arc<dyn Clock>,
        cx: &mut App,
    ) -> MachineModule {
        let module = Self::build(tx, clock, cx);
        let machine = module.machine.clone();
        cx.spawn(async move |cx| {
            while let Some(event) = rx.next().await {
                cx.update(|cx| machine.apply(event, cx));
            }
            // The channel closes only when the worker thread is gone.
            cx.update(|cx| machine.lost(cx));
        })
        .detach();
        module
    }

    pub fn machine(&self) -> &Machine {
        &self.machine
    }
}

impl Module for MachineModule {
    fn folder(&self) -> FolderEntry {
        let state = self.machine.state();
        FolderEntry {
            id: "mac",
            label: strings::FOLDER_MAC(),
            icon: FolderIcon::Svg(MAC_ICON),
            badge: state.model().badge(),
            badge_tone: Tone::Normal,
            status: state.model().zone().map(|z| match z {
                Zone::Green => Tone::Good,
                Zone::Yellow => Tone::Warn,
                Zone::Red => Tone::Danger,
            }),
            footer: Some(state.model().folder_summary()),
            value: state.model().used_short(),
            pinned_bottom: true,
        }
    }

    fn rows(&self) -> Vec<ListRow> {
        list_rows(&self.machine.state())
    }

    fn detail(&self, row: &str, _window: &mut Window, cx: &mut App) -> AnyElement {
        views::page(&self.machine, row, cx)
    }

    fn commands(&self) -> Vec<Command> {
        super::commands::commands(&self.machine)
    }

    fn subscribe(&self, cx: &mut Context<Shell>) -> Option<Subscription> {
        Some(cx.observe(&self.machine.pulse, |shell, _, cx| shell.module_changed(cx)))
    }

    fn follow_row(&self, selected: &str) -> Option<String> {
        self.machine.state().follow(selected)
    }

    fn overview_key(&self) -> Option<&'static str> {
        Some(OVERVIEW_KEY)
    }
}

/// The folder's rows, for the shell and for the overview page's cards; the charts page
/// comes last, so the palette and the arrows reach it too.
pub fn list_rows(state: &MachineState) -> Vec<ListRow> {
    let jobs = state.model().rows().iter().map(|r| ListRow {
        key: key(&r.id),
        section: r.section,
        title: r.title.clone(),
        subtitle: r.subtitle.clone(),
        trailing: r.trailing.clone(),
        tone: r.tone,
        muted: false,
    });
    let charts = ListRow {
        key: CHARTS_KEY.to_string(),
        section: Some(strings::SEC_CHARTS()),
        title: strings::SEC_CHARTS().to_string(),
        subtitle: strings::CHARTS_SUB().to_string(),
        trailing: String::new(),
        tone: Tone::Muted,
        muted: false,
    };
    jobs.chain(std::iter::once(charts)).collect()
}
