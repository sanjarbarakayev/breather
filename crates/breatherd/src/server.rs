use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use breather_proto::inbox::InboxEvent;
use breather_proto::{JobRef, Request, Response, StorageVerb, read_frame, write_frame};
use breather_rules::HeavyRules;

use crate::hub::{Shared, now_ms};
use crate::log::RateLimitedLog;
use crate::runs;
use crate::storage::{Storage, local_time};
use crate::store::{InboxWriter, Store};
use crate::zone_history;

const RECENT_RUNS: u32 = 20;
const MAX_RUNS_LIMIT: u32 = 50;
const DAY_MS: i64 = 86_400_000;
/// How far past now a storage report may claim to have finished.
const WRITE_SKEW_MS: i64 = 60_000;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONNECTIONS: usize = 16;
/// Run streams live as long as their job, so they have their own, larger cap.
pub const MAX_RUN_STREAMS: usize = 64;
pub const ATTACH_WITHIN: Duration = Duration::from_secs(30);
/// How long an unattached reservation survives its Post hook: a backgrounded call's shell is
/// only seen by the next scan.
pub const POST_GRACE: Duration = Duration::from_secs(5);
/// Past Claude's 30 min auto-background: a call with no Post by then (denied) is over.
pub const RESERVE_CAP: Duration = Duration::from_secs(35 * 60);
/// Connections of either kind, including ones whose first frame has not arrived yet.
const MAX_OPEN: usize = MAX_CONNECTIONS + MAX_RUN_STREAMS;
pub const INBOX_TICK: Duration = Duration::from_secs(5);
/// Pause after a failed accept, so a persistent error (EMFILE) cannot spin a core.
pub const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// Binds the socket; a live peer refuses, a stale file is replaced. Only a non-socket,
/// refused or missing peer counts as stale, so an unclear connect error never deletes a live socket.
pub fn bind(sock: &Path) -> Result<UnixListener> {
    if let Some(dir) = sock.parent() {
        if !dir.exists() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .with_context(|| format!("create {}", dir.display()))?;
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod {}", dir.display()))?;
    }
    if let Ok(meta) = fs::symlink_metadata(sock) {
        // A leftover non-socket file cannot belong to a live daemon.
        let stale_file = !meta.file_type().is_socket();
        match UnixStream::connect(sock) {
            Ok(_) => bail!("breatherd already running"),
            Err(e)
                if stale_file
                    || matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) =>
            {
                fs::remove_file(sock).with_context(|| format!("remove stale {}", sock.display()))?
            }
            Err(e) => return Err(e).with_context(|| format!("probe {}", sock.display())),
        }
    }
    let listener = UnixListener::bind(sock).with_context(|| format!("bind {}", sock.display()))?;
    fs::set_permissions(sock, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// What every connection needs: the shared state, the store and the rules.
pub struct Ctx {
    pub hub: Shared,
    pub store: Arc<Store>,
    pub rules: Arc<HeavyRules>,
    /// Between SIGTERM and SIGKILL when a running queue job is stopped.
    pub stop_grace: Duration,
    /// How long an admitted reservation waits for its job to start before the slot is released.
    pub attach_within: Duration,
    /// How long a reservation no shell took lasts at most.
    pub reserve_cap: Duration,
    /// How long after its Post hook an unattached reservation waits for a shell before it ends.
    pub post_grace: Duration,
    /// Open run streams and held reservations together, at most.
    pub max_run_streams: usize,
    pub storage: Storage,
    /// breatherd's log folder; `None` keeps the inbox shape recorder from writing anywhere.
    pub logs: Option<PathBuf>,
    /// The inbox worker's period; tests shrink it.
    pub inbox_tick: Duration,
    /// The `inbox_record` setting, read once at start so a hook report never waits on SQLite.
    inbox_recording: AtomicBool,
    /// Every inbox store write goes through it, queued under the hub lock.
    pub inbox_writer: InboxWriter,
    stopping: AtomicBool,
    /// Every open connection, before and after its first frame.
    open: Arc<AtomicUsize>,
    requests: Arc<AtomicUsize>,
    run_streams: Arc<AtomicUsize>,
    next_conn: AtomicU64,
    conns: Mutex<HashMap<u64, UnixStream>>,
}

impl Ctx {
    pub fn new(
        hub: Shared,
        store: Arc<Store>,
        rules: Arc<HeavyRules>,
        stop_grace: Duration,
    ) -> Self {
        let inbox_recording = AtomicBool::new(crate::inbox::recording(&store));
        let inbox_writer = InboxWriter::spawn(Arc::clone(&store));
        Self {
            hub,
            store,
            rules,
            stop_grace,
            attach_within: ATTACH_WITHIN,
            reserve_cap: RESERVE_CAP,
            post_grace: POST_GRACE,
            max_run_streams: MAX_RUN_STREAMS,
            storage: Storage::off(),
            logs: None,
            inbox_tick: INBOX_TICK,
            inbox_recording,
            inbox_writer,
            stopping: AtomicBool::new(false),
            open: Arc::default(),
            requests: Arc::default(),
            run_streams: Arc::default(),
            next_conn: AtomicU64::new(0),
            conns: Mutex::new(HashMap::new()),
        }
    }

    pub fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// Blocks until every inbox change queued so far is in the store (shutdown, tests).
    pub fn flush_inbox(&self) {
        self.inbox_writer.flush();
    }

    /// Stops accepting work and closes every open connection. Running jobs are left alone.
    pub fn shutdown(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let conns = std::mem::take(&mut *self.conns.lock().unwrap_or_else(|p| p.into_inner()));
        for stream in conns.values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        let _st = self.hub.lock();
        self.hub.changed.notify_all();
    }

    fn register(&self, stream: &UnixStream) -> Option<Registered<'_>> {
        let clone = stream.try_clone().ok()?;
        let id = self.next_conn.fetch_add(1, Ordering::SeqCst);
        self.conns
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, clone);
        // A connection registered after shutdown swept the map must not linger.
        if self.stopping() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        Some(Registered { ctx: self, id })
    }
}

struct Registered<'a> {
    ctx: &'a Ctx,
    id: u64,
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.ctx
            .conns
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.id);
    }
}

/// One taken slot of a counter; released on drop.
struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn take(counter: &Arc<AtomicUsize>, cap: usize) -> Option<Self> {
        if counter.fetch_add(1, Ordering::SeqCst) >= cap {
            counter.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Slot(Arc::clone(counter)))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Accepts connections until shutdown, one thread each, at most `MAX_OPEN` at once. After its
/// first frame a connection takes a request slot (`MAX_CONNECTIONS`) or, if it enqueues, a run slot.
pub fn serve(listener: UnixListener, ctx: Arc<Ctx>) {
    serve_conns(listener.incoming(), ctx);
}

pub fn serve_conns(conns: impl IntoIterator<Item = std::io::Result<UnixStream>>, ctx: Arc<Ctx>) {
    let mut log = RateLimitedLog::new();
    for conn in conns {
        if ctx.stopping() {
            return;
        }
        let stream = match conn {
            Ok(s) => s,
            Err(e) => {
                log.log("accept failed", &e);
                thread::sleep(ACCEPT_BACKOFF);
                continue;
            }
        };
        let Some(slot) = Slot::take(&ctx.open, MAX_OPEN) else {
            refuse_busy(stream);
            continue;
        };
        if stream.set_read_timeout(Some(IO_TIMEOUT)).is_err()
            || stream.set_write_timeout(Some(IO_TIMEOUT)).is_err()
        {
            continue;
        }
        let ctx = Arc::clone(&ctx);
        thread::spawn(move || handle(stream, &ctx, slot));
    }
}

/// Tells a client over the cap to retry. Non-blocking: the accept loop must never stall here.
fn refuse_busy(mut stream: UnixStream) {
    if stream.set_nonblocking(true).is_ok() {
        let _ = write_frame(&mut stream, &Response::Error("busy".into()));
    }
}

fn handle(mut stream: UnixStream, ctx: &Ctx, open: Slot) {
    let Some(registered) = ctx.register(&stream) else {
        return;
    };
    // Taken after the first frame, so a burst of `breather run` connects never counts against requests.
    let mut request_slot: Option<Slot> = None;
    loop {
        let req: Request = match read_frame(&mut stream) {
            Ok(r) => r,
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => return,
            Err(e) => {
                let _ = write_frame(&mut stream, &Response::Error(e.to_string()));
                return;
            }
        };
        if let Request::Enqueue(req) = req {
            drop(request_slot);
            let Some(run_slot) = Slot::take(&ctx.run_streams, ctx.max_run_streams) else {
                let _ = write_frame(&mut stream, &Response::Error("queue full".into()));
                return;
            };
            // A run stream is quiet while it waits and while the job runs; only EOF means the client left.
            if stream.set_read_timeout(None).is_err() {
                return;
            }
            let held = runs::run_stream(stream, req, ctx);
            // A held reservation no longer counts as a connection but keeps its run slot, so
            // the threads parked on them stay under `max_run_streams`.
            drop((registered, open));
            if let Some(held) = held {
                runs::hold(ctx, held);
            }
            drop(run_slot);
            return;
        }
        if request_slot.is_none() {
            request_slot = Slot::take(&ctx.requests, MAX_CONNECTIONS);
            if request_slot.is_none() {
                let _ = write_frame(&mut stream, &Response::Error("busy".into()));
                return;
            }
        }
        if write_frame(&mut stream, &respond(req, ctx)).is_err() {
            return;
        }
    }
}

/// The store write is only queued, so the hook's answer never waits on SQLite.
fn inbox_report(ctx: &Ctx, ev: &InboxEvent) -> Response {
    if let Some(logs) = &ctx.logs {
        crate::inbox::record_shape(ctx.inbox_recording.load(Ordering::Relaxed), logs, ev);
    }
    let mut st = ctx.hub.lock();
    let persist = st.inbox.report(ev, now_ms());
    ctx.inbox_writer.queue(persist);
    Response::Done("ok".into())
}

/// Saved before memory changes, under the hub lock so two edits cannot lose one another.
fn inbox_hide_repo(ctx: &Ctx, repo: &str, hidden: bool) -> Response {
    use crate::inbox::hidden;
    if !hidden::valid(repo) {
        return Response::Error("not a GitHub repo (owner/name)".into());
    }
    let mut st = ctx.hub.lock();
    let Some(next) = hidden::with(&st.inbox.hidden_repos(), repo, hidden) else {
        return Response::Done("unchanged".into());
    };
    if next.len() > hidden::MAX_HIDDEN {
        return Response::Error("too many hidden repos".into());
    }
    if let Err(e) = hidden::save(&ctx.store, &next) {
        return Response::Error(format!("saving hidden repos failed: {e:#}"));
    }
    st.inbox.hide(repo, hidden);
    Response::Done(if hidden { "hidden" } else { "shown" }.into())
}

fn respond(req: Request, ctx: &Ctx) -> Response {
    let hub = &ctx.hub;
    match req {
        Request::Status => {
            let st = hub.lock();
            Response::Status {
                sample: st.latest(),
                jobs: st.jobs.clone(),
                queue: st.queue.view(now_ms(), &|k, p| st.typical(k, p)),
                inbox: st.inbox.summary(),
            }
        }
        Request::Zones { days } => {
            let days = days.clamp(1, 90);
            let now = now_ms();
            match ctx.store.minute_rows(now - (i64::from(days) + 1) * DAY_MS) {
                Ok(rows) => Response::Zones(zone_history::days(
                    &rows,
                    days,
                    local_time(now).day,
                    &|ts| local_time(ts).day,
                )),
                Err(e) => Response::Error(e.to_string()),
            }
        }
        Request::Samples { since_ms } => {
            Response::Samples(hub.lock().ring.since(|s| s.ts_ms > since_ms))
        }
        Request::Jobs => {
            let running = hub.lock().jobs.clone();
            match ctx.store.recent_runs(RECENT_RUNS) {
                Ok(recent) => Response::Jobs { running, recent },
                Err(e) => Response::Error(e.to_string()),
            }
        }
        Request::Runs {
            kind,
            project,
            limit,
        } => match ctx
            .store
            .runs_for(&kind, project.as_deref(), limit.clamp(1, MAX_RUNS_LIMIT))
        {
            Ok(rows) => Response::Runs(rows),
            Err(e) => Response::Error(e.to_string()),
        },
        Request::Costs => match ctx.store.costs() {
            Ok(rows) => Response::Costs(rows),
            Err(e) => Response::Error(e.to_string()),
        },
        Request::Queue => {
            let st = hub.lock();
            Response::Queue(st.queue.view(now_ms(), &|k, p| st.typical(k, p)))
        }
        Request::Preview { line, cwd, context } => runs::preview(ctx, &line, &cwd, context),
        Request::Stop {
            target: JobRef::Queue(id),
        } => runs::stop(hub, id),
        Request::Allow { id } => runs::allow(hub, id),
        Request::Enqueue(_) | Request::Started { .. } | Request::Finished { .. } => {
            Response::Error("not in a run stream".into())
        }
        Request::Stop {
            target: JobRef::Pid(pid),
        } => runs::stop_outside(ctx, pid),
        Request::Resume { target } => runs::resume(ctx, target),
        Request::Freeze { enabled } => runs::freeze(ctx, enabled),
        Request::Notices {
            session,
            tool_use_id,
        } => runs::notices(hub, &session, tool_use_id.as_deref()),
        Request::InboxReport(ev) => inbox_report(ctx, &ev),
        Request::InboxRecord { enabled } => {
            if let Some(on) = enabled {
                if let Err(e) = crate::inbox::set_recording(&ctx.store, on) {
                    return Response::Error(format!("{e:#}"));
                }
                ctx.inbox_recording.store(on, Ordering::Relaxed);
            }
            Response::InboxRecord {
                enabled: ctx.inbox_recording.load(Ordering::Relaxed),
            }
        }
        Request::InboxHideRepo { repo, hidden } => inbox_hide_repo(ctx, &repo, hidden),
        Request::Inbox => Response::Inbox(hub.lock().inbox.list(now_ms())),
        Request::InboxSeen { key } => {
            if hub.lock().inbox.mark_seen(&key) {
                Response::Done("seen".into())
            } else {
                Response::Error("no such row".into())
            }
        }
        Request::StorageStop => {
            // Resolved here, from the child breatherd spawned: an id the app saw before a
            // restart could name another job by now.
            let Some(cur) = ctx.storage.current(now_ms()) else {
                return Response::Error("no storage run to stop".into());
            };
            let id = cur.pid.and_then(|pid| hub.lock().queue.by_client(pid));
            match id {
                Some(id) => runs::stop(hub, id),
                None => Response::Error("the storage run is not in the queue yet".into()),
            }
        }
        Request::StorageNow => {
            let now = now_ms();
            let current = ctx.storage.current(now);
            let st = hub.lock();
            Response::StorageNow(current.map(|cur| {
                crate::storage::storage_now(&cur, &st.queue, now, &|k, p| st.typical(k, p))
            }))
        }
        Request::StorageReport => match ctx.store.newest_full_report() {
            Ok(report) => Response::StorageReport(report),
            Err(e) => Response::Error(e.to_string()),
        },
        Request::StorageLog { limit } => match ctx.store.storage_log((limit as usize).max(1)) {
            Ok(rows) => Response::StorageLog(rows),
            Err(e) => Response::Error(e.to_string()),
        },
        Request::StorageWrite(report) => {
            // A future time would stay "newest" and dodge the 90-day prune.
            if report.finished_ms > now_ms() + WRITE_SKEW_MS
                || report.started_ms > report.finished_ms
            {
                return Response::Error("report times are impossible".into());
            }
            ctx.storage.wrote(&report);
            match ctx.store.insert_storage_report(&report) {
                Ok(()) => Response::Done("stored".into()),
                Err(e) => Response::Error(e.to_string()),
            }
        }
        Request::StorageAuto { enabled } => {
            if let Some(on) = enabled
                && let Err(e) = crate::storage::set_auto(&ctx.store, on)
            {
                return Response::Error(format!("{e:#}"));
            }
            Response::StorageAuto {
                enabled: crate::storage::auto_enabled(&ctx.store),
            }
        }
        Request::StorageReviewed { reviewed } => {
            if let Some(yes) = reviewed
                && let Err(e) = crate::storage::set_reviewed(&ctx.store, yes)
            {
                return Response::Error(format!("{e:#}"));
            }
            Response::StorageReviewed {
                reviewed: crate::storage::reviewed(&ctx.store),
            }
        }
        Request::StorageRun {
            verb: StorageVerb::Clean,
        } if !crate::storage::reviewed(&ctx.store) => Response::Error(
            "review a dry run first, then confirm with: breather storage reviewed".into(),
        ),
        Request::StorageRun { verb } => match ctx.storage.request(&ctx.store, now_ms(), &verb) {
            Ok(()) => Response::Done("storage run started".into()),
            Err(e) => Response::Error(e),
        },
    }
}
