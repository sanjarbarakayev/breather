use std::collections::VecDeque;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(not(target_os = "macos"))]
use breather_proto::JobRef;
use breather_proto::{
    AdmitReason, EnqueueMode, EnqueueReq, FinishedRun, Origin, Preview, QueueEntry, Request,
    Response, RunContext, RunEvent, RunSummary, read_frame, write_frame,
};
use breather_rules::{classify_line, line_dirs};

use crate::classify::{Classified, OTHER, Placing, classify, command_text, new_job};
use crate::hints::hint;
use crate::hub::{Hub, admit_now, now_ms, refresh_costs};
use crate::log::RateLimitedLog;
use crate::project::project_of;
use crate::queue::FinishedEntry;
use crate::reserve;
use crate::server::Ctx;
use crate::state::State;

#[cfg(target_os = "macos")]
use crate::mac::signals::{group_alive, kill_verified_group, signal_group, started_ms};

#[cfg(not(target_os = "macos"))]
mod sys {
    pub fn group_alive(_: i32) -> bool {
        false
    }
    pub fn signal_group(_: i32, _: i64, _: i32) -> bool {
        false
    }
    pub fn kill_verified_group(_: i32) -> bool {
        false
    }
    pub fn started_ms(_: i32) -> Option<i64> {
        None
    }
}
#[cfg(not(target_os = "macos"))]
use sys::{group_alive, kill_verified_group, signal_group, started_ms};

/// The user's resume of frozen work, and their stop of an outside job (`pid:<n>`).
#[cfg(target_os = "macos")]
pub use crate::freeze::control::{resume, set_freeze as freeze, stop_outside};

#[cfg(not(target_os = "macos"))]
pub fn resume(_: &Ctx, _: Option<JobRef>) -> Response {
    Response::Error("freezing needs macOS".into())
}

#[cfg(not(target_os = "macos"))]
pub fn freeze(_: &Ctx, _: Option<bool>) -> Response {
    Response::Error("freezing needs macOS".into())
}

#[cfg(not(target_os = "macos"))]
pub fn stop_outside(_: &Ctx, _: i32) -> Response {
    Response::Error("stopping a process needs macOS".into())
}

const SIGTERM: i32 = 15;
const TICK_EVERY: Duration = Duration::from_secs(2);
/// An admitted client that reports no child within this long has abandoned its slot.
const STARTED_WITHIN: Duration = Duration::from_secs(10);
/// How often a run whose client is gone checks that the job's group has ended.
const GROUP_POLL: Duration = Duration::from_millis(100);

pub enum FromClient {
    /// The child, when the daemon's own start-time read agrees with the client's.
    Started(Option<(i32, i64)>),
    Finished(i32),
    Gone,
}

/// What a run stream's reader thread and the user's Stop leave for the stream.
#[derive(Default)]
pub struct RunMail {
    pub mailbox: VecDeque<FromClient>,
    pub stop: bool,
    /// The stream has handled the client's `Started`, verified or not.
    pub reported: bool,
    /// The Bash call a reservation is for, and when its Post hook came.
    pub tool_use: Option<String>,
    pub ended_at: Option<Instant>,
    /// Stall changes for the client, sent by the stream in order.
    pub events: VecDeque<RunEvent>,
}

/// A reservation whose hook has its slot; `hold` keeps it once the run stream is closed.
pub struct Held {
    id: u64,
    delivered: bool,
}

/// Runs after the connection's slots are given back: a lapsed reservation may wait long.
pub fn hold(ctx: &Ctx, held: Held) {
    reserve::hold(ctx, held.id, held.delivered);
    ctx.hub.lock().runs.remove(&held.id);
}

pub fn preview(ctx: &Ctx, line: &str, cwd: &str, context: RunContext) -> Response {
    // Classification may read package.json files; done before the lock.
    let Some(m) = classify_line(&ctx.rules, line, Path::new(cwd)) else {
        return Response::Preview(None);
    };
    let c = Classified {
        command: command_text(&m.argv),
        kind: m.kind,
        release: m.release,
        argv: m.argv,
    };
    let project = project_of(cwd);
    let placing = Placing {
        cwd: cwd.to_owned(),
        session: None,
        context,
        max_wait_ms: None,
    };
    let st = ctx.hub.lock();
    let job = new_job(&st, &ctx.rules, c, project, placing);
    let p: Preview = st
        .queue
        .preview(now_ms(), &job, &st.memory_now(), &|k, p| st.typical(k, p));
    Response::Preview(Some(p))
}

/// The user's Stop of a queue entry: a waiting one is removed here, a running one is
/// signalled by its own run stream, which owns the child.
pub fn stop(hub: &Hub, id: u64) -> Response {
    let (waiting, release_only) = {
        let mut st = hub.lock();
        let Some(waiting) = st.queue.entry(id).map(|e| e.started_ms.is_none()) else {
            return Response::Error(format!("no job {id}"));
        };
        // A reservation's slot can always be released; otherwise only a verified child is signalled.
        let reserve = st.queue.is_reserve(id);
        if !waiting && !reserve && st.queue.child(id).is_none() {
            let why = if st.runs.get(&id).is_some_and(|m| m.reported) {
                "child not verified"
            } else {
                "command not started yet"
            };
            return Response::Error(format!("job {id}: {why}, nothing signalled"));
        }
        if let Some(mail) = st.runs.get_mut(&id) {
            mail.stop = true;
        }
        if waiting {
            st.queue.cancel(id);
        }
        hub.changed.notify_all();
        (waiting, !waiting && reserve && st.queue.child(id).is_none())
    };
    if waiting {
        admit_now(hub, now_ms());
    }
    if release_only {
        // The hook may already have let the call go; a late permission answer can still start it.
        return Response::Done(format!(
            "released {id}; if Claude still runs it, it runs outside the queue"
        ));
    }
    Response::Done(format!("stopped {id}"))
}

pub fn allow(hub: &Hub, id: u64) -> Response {
    let (allowed, known) = {
        let mut st = hub.lock();
        (st.queue.allow(id), st.queue.entry(id).is_some())
    };
    if allowed {
        admit_now(hub, now_ms());
        Response::Done(format!("allowed {id}"))
    } else if known {
        Response::Error(format!("job {id} already started"))
    } else {
        Response::Error(format!("no job {id}"))
    }
}

/// With `tool_use_id`, Claude's call has ended: a reservation for it that no shell took ends.
pub fn notices(hub: &Hub, session: &str, tool_use_id: Option<&str>) -> Response {
    let mut st = hub.lock();
    if let Some(tool_use) = tool_use_id {
        let ids: Vec<u64> = st
            .runs
            .iter()
            .filter(|(_, m)| m.tool_use.as_deref() == Some(tool_use))
            .map(|(id, _)| *id)
            .filter(|id| {
                st.queue.child(*id).is_none()
                    && st.queue.entry(*id).and_then(|e| e.session.as_deref()) == Some(session)
            })
            .collect();
        for id in &ids {
            if let Some(mail) = st.runs.get_mut(id) {
                mail.ended_at.get_or_insert_with(Instant::now);
            }
        }
        if !ids.is_empty() {
            hub.changed.notify_all();
        }
    }
    Response::Notices(st.notices.drain(session, now_ms()))
}

fn post(hub: &Hub, id: u64, msg: FromClient) {
    let mut st = hub.lock();
    if let Some(mail) = st.runs.get_mut(&id) {
        mail.mailbox.push_back(msg);
        hub.changed.notify_all();
    }
}

/// Blocks on client frames. The child's start time is read here, outside any lock.
fn read_client(mut stream: UnixStream, id: u64, hub: Arc<Hub>) {
    loop {
        let msg = match read_frame::<_, Request>(&mut stream) {
            Ok(Request::Started {
                id: got,
                child_pid,
                child_started_ms,
            }) if got == id => {
                let own = started_ms(child_pid);
                FromClient::Started(
                    (own == Some(child_started_ms)).then_some((child_pid, child_started_ms)),
                )
            }
            Ok(Request::Finished { id: got, exit_code }) if got == id => {
                FromClient::Finished(exit_code)
            }
            Ok(_) => continue,
            Err(_) => FromClient::Gone,
        };
        let gone = matches!(msg, FromClient::Gone);
        post(&hub, id, msg);
        if gone {
            return;
        }
    }
}

/// Serves one `breather run` (or one hook's reservation) from its `Enqueue` to the end of the job.
/// Canonical, as the scanner reads a shell's cwd; resolving paths is I/O, done before any lock.
fn reserve_dirs(argv: &[String], cwd: &str) -> Vec<String> {
    let line = match argv {
        [_, flag, line] if flag == "-c" => line.as_str(),
        _ => "",
    };
    line_dirs(line, Path::new(cwd))
        .into_iter()
        .map(|d| std::fs::canonicalize(&d).unwrap_or(d))
        .map(|d| d.to_string_lossy().into_owned())
        .collect()
}

pub fn run_stream(mut stream: UnixStream, req: EnqueueReq, ctx: &Ctx) -> Option<Held> {
    let class = classify(&ctx.rules, &req.argv, &req.cwd);
    let reserve = req.mode == EnqueueMode::Reserve;
    // A reservation is attached by session and kind; without both nothing could ever attach.
    if reserve && (class.kind == OTHER || req.session.is_none()) {
        let _ = write_frame(
            &mut stream,
            &Response::Error("reserve needs a heavy command and a session".into()),
        );
        return None;
    }
    let dirs = if reserve {
        reserve_dirs(&req.argv, &req.cwd)
    } else {
        Vec::new()
    };
    let project = project_of(&req.cwd);
    let client_pid = req.client_pid;
    let Ok(reader) = stream.try_clone() else {
        return None;
    };
    let placing = Placing {
        cwd: req.cwd,
        session: req.session,
        context: req.context,
        max_wait_ms: req.max_wait_ms,
    };
    let id = {
        let mut st = ctx.hub.lock();
        let job = new_job(&st, &ctx.rules, class, project, placing);
        let id = st.queue.enqueue(now_ms(), job);
        st.queue.set_client(id, client_pid);
        if reserve {
            st.queue.reserve(id, dirs);
        }
        let mail = RunMail {
            tool_use: req.tool_use_id.filter(|_| reserve),
            ..RunMail::default()
        };
        st.runs.insert(id, mail);
        id
    };
    admit_now(&ctx.hub, now_ms());
    let hub = Arc::clone(&ctx.hub);
    thread::spawn(move || read_client(reader, id, hub));
    let held = Run::new(id, stream, ctx.stop_grace, reserve).drive(ctx);
    if held.is_none() {
        ctx.hub.lock().runs.remove(&id);
    }
    held
}

pub(crate) struct Done {
    pub summary: RunSummary,
    pub run: Option<FinishedRun>,
}

enum Step {
    Send(RunEvent),
    Term(i32, i64),
    Kill(i32),
    Finish(Box<Done>),
    Close(Option<RunEvent>),
    Wait(Duration),
    /// Texts for the session; put back if the hook does not read them.
    Notices(String, Vec<String>),
    /// A reservation was handed its slot; `reserve::hold` keeps it until the job ends.
    Hold,
}

struct Run {
    id: u64,
    stream: UnixStream,
    grace: Duration,
    last_place: Option<(u32, Option<u64>)>,
    admitted_at: Option<Instant>,
    started: bool,
    child: Option<(i32, i64)>,
    finished: Option<i32>,
    gone: bool,
    /// A write failed: the client no longer reads, so nothing more is sent.
    mute: bool,
    group_dead: bool,
    term_at: Option<Instant>,
    /// SIGTERM reached the group while its leader still matched the child's start time.
    term_verified: bool,
    killed: bool,
    last_sent: Instant,
    reserve: bool,
    notices_sent: bool,
}

impl Drop for Run {
    /// The reader thread holds a clone of the socket, so dropping ours alone would not close it.
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Run {
    fn new(id: u64, stream: UnixStream, grace: Duration, reserve: bool) -> Self {
        Self {
            id,
            stream,
            grace,
            last_place: None,
            admitted_at: None,
            started: false,
            child: None,
            finished: None,
            gone: false,
            mute: false,
            group_dead: false,
            term_at: None,
            term_verified: false,
            killed: false,
            last_sent: Instant::now(),
            reserve,
            notices_sent: false,
        }
    }

    fn drive(mut self, ctx: &Ctx) -> Option<Held> {
        let mut log = RateLimitedLog::new();
        loop {
            // Once seen empty the group stays dead: a later group with this id is not ours.
            if self.term_at.is_some()
                && !self.group_dead
                && let Some((pgid, _)) = self.child
            {
                self.group_dead = !group_alive(pgid);
            }
            let step = {
                let mut st = ctx.hub.lock();
                if ctx.stopping() {
                    return None;
                }
                match self.step(&mut st) {
                    Step::Wait(d) => {
                        drop(ctx.hub.changed.wait_timeout(st, d));
                        continue;
                    }
                    step => step,
                }
            };
            match step {
                Step::Send(event) => {
                    self.send(event);
                }
                Step::Notices(session, texts) => {
                    if !self.send(RunEvent::Notices(texts.clone())) {
                        ctx.hub.lock().notices.requeue(&session, now_ms(), texts);
                    }
                }
                Step::Term(pgid, started) => {
                    self.term_verified = signal_group(pgid, started, SIGTERM);
                }
                Step::Kill(pgid) => {
                    kill_verified_group(pgid);
                }
                Step::Finish(done) => {
                    let Done { summary, run } = *done;
                    store_done(ctx, run, &mut log);
                    self.send(RunEvent::Summary(summary));
                    return None;
                }
                Step::Hold => {
                    let _ = self.stream.shutdown(Shutdown::Both);
                    // A failed write means the hook never saw its slot: it ran nothing, so drop it.
                    return Some(Held {
                        id: self.id,
                        delivered: !self.mute,
                    });
                }
                Step::Close(last) => {
                    if let Some(event) = last {
                        self.send(event);
                    }
                    admit_now(&ctx.hub, now_ms());
                    return None;
                }
                Step::Wait(_) => unreachable!("handled under the lock"),
            }
        }
    }

    /// False when the event did not reach the client.
    fn send(&mut self, event: RunEvent) -> bool {
        if self.mute || self.gone {
            return false;
        }
        self.last_sent = Instant::now();
        if write_frame(&mut self.stream, &Response::Event(event)).is_err() {
            self.mute = true;
        }
        !self.mute
    }

    fn read_mail(&mut self, st: &mut State) -> bool {
        let Some(mail) = st.runs.get_mut(&self.id) else {
            return false;
        };
        let stop = mail.stop;
        let msgs: Vec<FromClient> = mail.mailbox.drain(..).collect();
        for msg in msgs {
            match msg {
                FromClient::Started(child) => {
                    self.started = true;
                    if let Some((pid, at)) = child
                        && st.queue.started(self.id, pid, at)
                    {
                        self.child = Some((pid, at));
                    }
                }
                FromClient::Finished(code) => self.finished = Some(code),
                FromClient::Gone => self.gone = true,
            }
        }
        if self.started
            && let Some(mail) = st.runs.get_mut(&self.id)
        {
            mail.reported = true;
        }
        stop
    }

    /// Decides the next action; runs under the hub lock and does no I/O.
    fn step(&mut self, st: &mut State) -> Step {
        let stop = self.read_mail(st);
        let now = now_ms();
        let Some(entry) = st.queue.entry(self.id) else {
            return Step::Close(stop.then_some(RunEvent::Stopped));
        };
        let running = entry.started_ms.is_some();
        let reason = entry.admitted.unwrap_or(AdmitReason::Fits);
        // The leader exiting on SIGTERM ends `breather run`, but members that ignore it still get the SIGKILL.
        if let Some(code) = self.finished
            && !self.kill_pending()
        {
            return self.finish(st, now, Some(code), stop, true);
        }
        if !running {
            if self.gone {
                st.queue.cancel(self.id);
                return Step::Close(None);
            }
            if let Some(p) = st.queue.placement(self.id, now, &|k, p| st.typical(k, p)) {
                let key = (p.position, p.ahead.as_ref().map(|e| e.id));
                if self.last_place != Some(key) {
                    self.last_place = Some(key);
                    return Step::Send(RunEvent::Queued {
                        id: self.id,
                        position: p.position,
                        ahead: p.ahead,
                        eta_ms: p.eta_ms,
                    });
                }
            }
            return self.idle(None);
        }
        let Some(admitted_at) = self.admitted_at else {
            if self.reserve {
                // The hook died before it learned of its slot, so it ran nothing: drop the entry.
                if self.gone {
                    return self.finish(st, now, None, stop, false);
                }
                // The user stopped it before the hook learned of its slot: the hook denies the call.
                if stop {
                    take_entry(st, self.id, now, None, true, false);
                    return Step::Close(Some(RunEvent::Stopped));
                }
                if !self.notices_sent {
                    self.notices_sent = true;
                    if let Some(session) = st.queue.entry(self.id).and_then(|e| e.session.clone()) {
                        let notices = st.notices.drain(&session, now);
                        if !notices.is_empty() {
                            return Step::Notices(session, notices);
                        }
                    }
                }
            }
            self.admitted_at = Some(Instant::now());
            return Step::Send(RunEvent::Admitted {
                id: self.id,
                reason,
            });
        };
        if self.reserve {
            return Step::Hold;
        }
        if let Some(event) = st.runs.get_mut(&self.id).and_then(|m| m.events.pop_front()) {
            return Step::Send(event);
        }
        if !self.started {
            if self.gone || admitted_at.elapsed() >= STARTED_WITHIN {
                return self.finish(st, now, None, stop, false);
            }
            return self.idle(Some(STARTED_WITHIN.saturating_sub(admitted_at.elapsed())));
        }
        if (stop || self.gone)
            && let Some(step) = self.end_child(st, now, stop)
        {
            return step;
        }
        let watching = self.term_at.is_some() && !self.group_dead && (self.gone || !self.killed);
        let poll = watching.then_some(GROUP_POLL);
        let kill_in = match (self.term_at, self.killed) {
            (Some(at), false) => Some(self.grace.saturating_sub(at.elapsed())),
            _ => None,
        };
        self.idle(poll.into_iter().chain(kill_in).min())
    }

    /// SIGTERM to the group, SIGKILL after the grace; a run whose client is gone ends
    /// once the group is gone (or a grace after the SIGKILL, if the leader left first).
    fn end_child(&mut self, st: &mut State, now: i64, stop: bool) -> Option<Step> {
        let Some((pgid, started)) = self.child else {
            return self.gone.then(|| self.finish(st, now, None, stop, true));
        };
        let Some(term_at) = self.term_at else {
            self.term_at = Some(Instant::now());
            return Some(Step::Term(pgid, started));
        };
        let waited = term_at.elapsed();
        if !self.killed && waited >= self.grace {
            self.killed = true;
            if self.term_verified && !self.group_dead {
                return Some(Step::Kill(pgid));
            }
        }
        let given_up = self.killed && waited >= self.grace * 2;
        (self.gone && (self.group_dead || given_up)).then(|| self.finish(st, now, None, stop, true))
    }

    fn kill_pending(&self) -> bool {
        self.term_at.is_some() && self.term_verified && !self.killed && !self.group_dead
    }

    fn idle(&self, deadline: Option<Duration>) -> Step {
        // With nobody to write to there is no tick to wait for, only the deadline.
        let quiet = self.gone || self.mute;
        let since = self.last_sent.elapsed();
        if !quiet && since >= TICK_EVERY {
            return Step::Send(RunEvent::Tick);
        }
        let tick = if quiet {
            TICK_EVERY
        } else {
            TICK_EVERY.saturating_sub(since)
        };
        Step::Wait(deadline.map_or(tick, |d| d.min(tick)))
    }

    fn finish(
        &mut self,
        st: &mut State,
        now: i64,
        exit_code: Option<i32>,
        stopped: bool,
        record: bool,
    ) -> Step {
        match take_entry(st, self.id, now, exit_code, stopped, record) {
            Some(done) if done.run.is_some() || record => Step::Finish(Box::new(done)),
            _ => Step::Close(None),
        }
    }
}

/// Removes an entry and builds its summary; the run is recorded only if it started and `record`.
pub(crate) fn take_entry(
    st: &mut State,
    id: u64,
    now: i64,
    exit_code: Option<i32>,
    stopped: bool,
    record: bool,
) -> Option<Done> {
    let fin = st.queue.finish(id)?;
    let summary = summarize(&fin, now, exit_code, stopped);
    let run = fin
        .entry
        .started_ms
        .filter(|_| record)
        .map(|started| finished_run(fin, started, now, summary.clone()));
    Some(Done { summary, run })
}

/// Stores a finished run and lets the next entry in; called without the hub lock.
pub(crate) fn store_done(ctx: &Ctx, run: Option<FinishedRun>, log: &mut RateLimitedLog) {
    if let Some(run) = run {
        if let Err(e) = ctx.store.insert_run(&run) {
            log.log("storing a queued run failed", &e);
        }
        if let Err(e) = refresh_costs(&ctx.hub, &ctx.store) {
            log.log("reading costs failed", &e);
        }
    }
    admit_now(&ctx.hub, now_ms());
}

fn summarize(fin: &FinishedEntry, now: i64, exit_code: Option<i32>, stopped: bool) -> RunSummary {
    let e: &QueueEntry = &fin.entry;
    let started = e.started_ms.unwrap_or(now);
    let ran_ms = u64::try_from(now - started).unwrap_or(0);
    RunSummary {
        id: e.id,
        session: e.session.clone(),
        waited_ms: u64::try_from(started - e.enqueued_ms).unwrap_or(0),
        ran_ms,
        peak: e.peak,
        exit_code,
        stopped,
        started_by_timeout: e.admitted == Some(AdmitReason::Timeout),
        hint: e
            .started_ms
            .and_then(|_| hint(&e.kind, &fin.argv, ran_ms, e.peak)),
        stalled_ms: stalled_ms(fin, now),
    }
}

/// Ended stalls plus one still open at the finish.
fn stalled_ms(fin: &FinishedEntry, now: i64) -> u64 {
    let open = fin
        .entry
        .stalled
        .as_ref()
        .map_or(0, |s| u64::try_from(now - s.since_ms).unwrap_or(0));
    fin.stalled_ms.saturating_add(open)
}

fn finished_run(fin: FinishedEntry, started: i64, now: i64, summary: RunSummary) -> FinishedRun {
    let e = fin.entry;
    FinishedRun {
        kind: e.kind,
        project: e.project,
        origin: match e.context {
            RunContext::Terminal => Origin::Terminal,
            RunContext::Interactive | RunContext::Subagent | RunContext::Headless => Origin::Claude,
        },
        argv: fin.argv,
        cwd: fin.cwd,
        started_ms: started,
        ended_ms: now,
        peak: e.peak,
        session: e.session,
        queued: Some(summary),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use breather_proto::Stall;

    fn finished(stalled_ms: u64, open_since: Option<i64>) -> FinishedEntry {
        FinishedEntry {
            entry: QueueEntry {
                id: 1,
                kind: "gate".into(),
                project: None,
                command: "pnpm gate".into(),
                session: None,
                context: RunContext::Terminal,
                enqueued_ms: 0,
                started_ms: Some(0),
                cost: 0,
                footprint: 0,
                peak: 0,
                position: None,
                eta_ms: None,
                admitted: Some(AdmitReason::Fits),
                stalled: open_since.map(|since_ms| Stall {
                    since_ms,
                    reason: "sleep".into(),
                }),
            },
            argv: Vec::new(),
            cwd: "/".into(),
            child: None,
            stalled_ms,
        }
    }

    #[test]
    fn summary_counts_ended_and_open_stalls() {
        assert_eq!(
            summarize(&finished(0, None), 9_000, Some(0), false).stalled_ms,
            0
        );
        assert_eq!(
            summarize(&finished(500, None), 9_000, None, false).stalled_ms,
            500
        );
        let open = summarize(&finished(500, Some(4_000)), 9_000, None, false);
        assert_eq!(open.stalled_ms, 5_500);
    }
}
