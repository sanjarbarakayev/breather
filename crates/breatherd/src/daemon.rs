use std::collections::{HashMap, HashSet};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;
use breather_proto::{FinishedRun, Job, Sample, Zone};
use breather_rules::{HeavyRules, live_sessions};

use crate::freeze::FREEZE_SETTING;
use crate::freeze::FlagMemory;
use crate::freeze::apply::{release_all, resume_leftovers};
use crate::freeze::scan::scan;
use crate::hub::{Hub, Shared, admit_now, now_ms, refresh_costs};
use crate::inbox::{self, Inbox, Persist, STALE_MS, Session};
use crate::jobs::{
    Lookups, Proc, bash_shells, find_jobs, job_pids, queue_activity, queue_footprints,
    queue_runs_docker,
};
use crate::log::RateLimitedLog;
use crate::mac::procs::{docker_vm_written, tree};
use crate::mac::{CpuTicks, ProcReader, read_sample, with_details};
use crate::paths::Paths;
use crate::project::project_of;
use crate::reserve::attach;
use crate::server::{ATTACH_WITHIN, Ctx, INBOX_TICK, POST_GRACE, bind, serve};
use crate::stall::Limits;
use crate::stall_watch::StallWatch;
use crate::state::State;
use crate::storage::Storage;
use crate::store::{SampleTable, Store, apply_persist};
use crate::tracker::Tracker;
use crate::zone::Rates;
use crate::zone_history::summarize_minute;

const SAMPLE_EVERY: Duration = Duration::from_secs(1);
const SCAN_EVERY: Duration = Duration::from_secs(2);
const TEN_SECONDS: Duration = Duration::from_secs(10);
const ONE_MINUTE: Duration = Duration::from_secs(60);
const PRUNE_EVERY: Duration = Duration::from_secs(3600);
const PROJECT_CACHE_MAX: usize = 2048;
const STOP_GRACE: Duration = Duration::from_secs(10);
/// Longest sleep of a background thread, so shutdown is noticed within it.
const STOP_CHECK: Duration = Duration::from_secs(1);

pub struct DaemonOpts {
    /// Test-only file of `zone=<green|yellow|red>` and `available_mb=<n>` lines that
    /// override every sample; launchd never sets it.
    pub test_memory: Option<PathBuf>,
    pub stop_grace: Duration,
    pub attach_within: Duration,
    pub post_grace: Duration,
    /// Dir holding the `breather` binary storage runs spawn; `None` turns them off.
    pub storage_bin: Option<PathBuf>,
    /// Stall thresholds; tests shrink the windows.
    pub stall_limits: Limits,
    /// `gh` binaries to try for PR rows; `None` keeps GitHub off.
    pub github: Option<Vec<PathBuf>>,
    /// The inbox worker's period; tests shrink it.
    pub inbox_tick: Duration,
}

impl Default for DaemonOpts {
    fn default() -> Self {
        Self {
            test_memory: None,
            stop_grace: STOP_GRACE,
            attach_within: ATTACH_WITHIN,
            post_grace: POST_GRACE,
            storage_bin: None,
            stall_limits: Limits::REAL,
            github: None,
            inbox_tick: INBOX_TICK,
        }
    }
}

pub struct DaemonHandle {
    ctx: Arc<Ctx>,
    sock: PathBuf,
    accept: JoinHandle<()>,
}

impl DaemonHandle {
    /// Closes the listener and every connection; running jobs are not touched.
    pub fn shutdown(self) {
        self.ctx.shutdown();
        self.ctx.flush_inbox();
        // Wakes the blocked accept so the loop sees the stop flag.
        let _ = UnixStream::connect(&self.sock);
        let _ = self.accept.join();
        let _ = std::fs::remove_file(&self.sock);
    }

    pub fn ctx(&self) -> Arc<Ctx> {
        Arc::clone(&self.ctx)
    }

    /// Blocks until the accept loop ends.
    pub fn wait(self) {
        let _ = self.accept.join();
        let _ = std::fs::remove_file(&self.sock);
    }
}

/// Sleeps to the next multiple of `period` since `start`, so ticks do not drift;
/// false once the daemon is stopping.
fn next_tick(ctx: &Ctx, start: Instant, period: Duration) -> bool {
    let p = period.as_nanos();
    let due = (start.elapsed().as_nanos() / p + 1) * p;
    let due = start + Duration::from_nanos(due as u64);
    loop {
        if ctx.stopping() {
            return false;
        }
        let now = Instant::now();
        if now >= due {
            return true;
        }
        thread::sleep((due - now).min(STOP_CHECK));
    }
}

/// Zone and available memory from a test memory file; missing lines keep the measured value.
fn parse_test_memory(text: &str) -> (Option<Zone>, Option<u64>) {
    let mut zone = None;
    let mut available = None;
    for line in text.lines() {
        match line.trim().split_once('=') {
            Some(("zone", "green")) => zone = Some(Zone::Green),
            Some(("zone", "yellow")) => zone = Some(Zone::Yellow),
            Some(("zone", "red")) => zone = Some(Zone::Red),
            Some(("available_mb", mb)) => {
                available = mb.trim().parse::<u64>().ok().map(|mb| mb << 20);
            }
            _ => {}
        }
    }
    (zone, available)
}

fn apply_test_memory(sample: &mut Sample, path: &Path) {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let (zone, available) = parse_test_memory(&text);
    if let Some(zone) = zone {
        sample.zone = zone;
        // Measured reasons would contradict a forced zone.
        sample.zone_reasons.clear();
    }
    sample.mem_available = available.unwrap_or(sample.mem_available);
}

fn sampler(ctx: Arc<Ctx>, test_memory: Option<PathBuf>) {
    let start = Instant::now();
    let mut prev: Option<CpuTicks> = None;
    let mut rates = Rates::default();
    let mut log = RateLimitedLog::new();
    while next_tick(&ctx, start, SAMPLE_EVERY) {
        match read_sample(&mut prev, &mut rates) {
            Ok(mut sample) => {
                if let Some(path) = &test_memory {
                    apply_test_memory(&mut sample, path);
                }
                {
                    let mut st = ctx.hub.lock();
                    st.red_since_ms = match sample.zone {
                        Zone::Red => st.red_since_ms.or(Some(sample.ts_ms)),
                        Zone::Green | Zone::Yellow => None,
                    };
                    st.ring.push(sample);
                }
                admit_now(&ctx.hub, now_ms());
            }
            Err(e) => log.log("sampling failed", &e),
        }
    }
}

fn scanner(ctx: Arc<Ctx>, sessions_dir: PathBuf, stall_limits: Limits) {
    let rules = Arc::clone(&ctx.rules);
    let start = Instant::now();
    let mut tracker = Tracker::new();
    let mut cache: HashMap<String, Option<String>> = HashMap::new();
    let mut log = RateLimitedLog::new();
    let mut reader = ProcReader::new();
    let mut flags = FlagMemory::new();
    let mut stalls = StallWatch::new(stall_limits);
    while next_tick(&ctx, start, SCAN_EVERY) {
        let now = now_ms();
        if cache.len() > PROJECT_CACHE_MAX {
            cache.clear();
        }
        // cwd and footprint cost a syscall each, so only job subtrees get them.
        let queue_roots = ctx.hub.lock().queue.roots();
        let procs = reader.list();
        let wanted = job_pids(&procs, &rules, &queue_roots);
        let procs = with_details(procs, &wanted);
        // find_jobs wants a Fn closure, so the cache is mutated through a RefCell.
        let jobs = {
            let cache_ref = std::cell::RefCell::new(&mut cache);
            // Session files are read once per scan, and only if a Claude job needs them.
            let sessions = std::cell::OnceCell::new();
            find_jobs(
                &procs,
                &rules,
                &Lookups {
                    project_of: &|cwd: &str| {
                        cache_ref
                            .borrow_mut()
                            .entry(cwd.to_owned())
                            .or_insert_with(|| project_of(cwd))
                            .clone()
                    },
                    session_of: &|pid: i32| {
                        sessions
                            .get_or_init(|| live_sessions(&sessions_dir))
                            .iter()
                            .find(|s| s.pid == pid)
                            .map(|s| s.session_id.clone())
                    },
                    queue_roots: &queue_roots,
                },
            )
        };
        // Before freezing and tracking: a job whose Bash call fills a hook's reservation is queue work.
        let shells = bash_shells(&procs, &jobs);
        let jobs = {
            let mut st = ctx.hub.lock();
            let (jobs, attached) = attach(&mut st, jobs, &shells);
            if attached {
                ctx.hub.changed.notify_all();
            }
            jobs
        };
        let footprints = queue_footprints(&procs, &queue_roots);
        // The VM's write count costs a syscall; only a queue job running `docker` needs it.
        let vm_written = queue_runs_docker(&procs, &queue_roots)
            .then(|| docker_vm_written(&procs))
            .flatten();
        let activity = queue_activity(&procs, &queue_roots, vm_written);
        let (queued, running, finished) = track(&mut tracker, now, jobs);
        let running = scan(
            &ctx,
            &procs,
            running,
            now,
            &mut flags,
            &sessions_dir,
            &mut log,
        );
        let stall_changed = {
            let mut st = ctx.hub.lock();
            st.jobs = running.into_iter().chain(queued).collect();
            st.outside_heavy = tracker.any_live();
            for (id, footprint) in footprints {
                st.queue.observe(id, footprint);
            }
            let changed = stalls.tick(now, &activity, &mut st);
            if changed {
                ctx.hub.changed.notify_all();
            }
            changed
        };
        // A stalled job gave its slot back.
        if stall_changed {
            admit_now(&ctx.hub, now_ms());
        }
        for run in &finished {
            if let Err(e) = ctx.store.insert_run(run) {
                log.log("storing a finished run failed", &e);
            }
        }
        if !finished.is_empty()
            && let Err(e) = refresh_costs(&ctx.hub, &ctx.store)
        {
            log.log("reading costs failed", &e);
        }
        inbox_scan(&ctx, &procs, now);
    }
}

/// Ties sessions to their process and drops those whose process is gone. `now` was taken
/// before `procs` was read, as `prune` requires.
fn inbox_scan(ctx: &Ctx, procs: &[Proc], now: i64) {
    // An empty list is a failed read, not a machine with no processes.
    if procs.is_empty() {
        return;
    }
    let alive: HashSet<(i32, i64)> = procs.iter().map(|p| (p.pid, p.started_ms)).collect();
    let by_pid: HashMap<i32, &Proc> = procs.iter().map(|p| (p.pid, p)).collect();
    let mut st = ctx.hub.lock();
    let mut persist = st.inbox.update(|s| inbox::procs::resolve(s, &by_pid));
    persist.extend(
        st.inbox
            .prune(now, &|pid, started| alive.contains(&(pid, started))),
    );
    ctx.inbox_writer.queue(persist);
}

/// Stored sessions whose process still runs (same pid and start time) and that had an event
/// in the last day; the rest are deleted from the store.
fn restore_inbox(store: &Store, now: i64) -> Inbox {
    let stored = match store.inbox_sessions() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("breatherd: reading inbox sessions failed: {e:#}");
            return Inbox::default();
        }
    };
    let alive: Vec<(i32, i64)> = tree().into_iter().map(|(p, _, t)| (p, t)).collect();
    let (keep, stale) = restorable(stored, now, &alive);
    let mut persist: Vec<Persist> = stale.into_iter().map(|s| Persist::Delete(s.id)).collect();
    let mut inbox = Inbox::default();
    persist.extend(inbox.restore(keep));
    let mut log = RateLimitedLog::new();
    apply_persist(store, &persist, &mut log);
    inbox
}

/// Splits stored sessions into those to restore and those to delete. An empty `alive` is a
/// failed read: then only age decides and the first scan judges the pids.
fn restorable(
    stored: Vec<Session>,
    now: i64,
    alive: &[(i32, i64)],
) -> (Vec<Session>, Vec<Session>) {
    let alive: HashSet<(i32, i64)> = alive.iter().copied().collect();
    stored.into_iter().partition(|s| {
        now - s.last_event_ms <= STALE_MS
            && (alive.is_empty()
                || matches!((s.pid, s.pid_started_ms), (Some(p), Some(t)) if alive.contains(&(p, t))))
    })
}

/// Queue jobs are tracked by their run stream; only outside jobs go to the tracker. A job
/// attached since the last scan is dropped from it, not recorded as a finished outside run.
fn track(
    tracker: &mut Tracker,
    now: i64,
    jobs: Vec<Job>,
) -> (Vec<Job>, Vec<Job>, Vec<FinishedRun>) {
    let (queued, outside): (Vec<_>, Vec<_>) = jobs.into_iter().partition(|j| j.queue_id.is_some());
    tracker.forget(queued.iter().map(|j| (j.pid, j.started_ms)));
    let (running, finished) = tracker.update(now, &outside);
    (queued, running, finished)
}

/// Every `period` writes a row into `table`: the newest ring sample, or for one minute a
/// summary of the minute (`summarize_minute`). The one-minute pass also checks whether a
/// storage run is due, so storage adds no thread of its own.
fn aggregator(ctx: Arc<Ctx>, table: SampleTable, period: Duration) {
    let start = Instant::now();
    let mut log = RateLimitedLog::new();
    let mut last_minute_ms: Option<i64> = None;
    while next_tick(&ctx, start, period) {
        let one_minute = matches!(table, SampleTable::OneMinute);
        let (latest, row) = {
            let state = ctx.hub.lock();
            let latest: Option<Sample> = state.latest();
            let row = if one_minute {
                let after =
                    last_minute_ms.unwrap_or_else(|| now_ms() - ONE_MINUTE.as_millis() as i64);
                summarize_minute(&state.ring.since(|s| s.ts_ms > after))
            } else {
                latest.clone()
            };
            (latest, row)
        };
        let Some(sample) = latest else {
            continue;
        };
        if let Some(row) = row {
            match ctx.store.insert_sample(table, &row) {
                Ok(()) => last_minute_ms = Some(row.ts_ms),
                Err(e) => log.log("storing a sample failed", &e),
            }
        }
        if one_minute {
            match ctx
                .storage
                .tick(&ctx.store, now_ms(), sample.disk_free, sample.zone)
            {
                Ok(Some(verb)) => eprintln!("breatherd: started storage run {verb:?}"),
                Ok(None) => {}
                Err(e) => log.log("starting a storage run failed", &e),
            }
        }
    }
}

fn pruner(ctx: Arc<Ctx>) {
    let start = Instant::now();
    let mut log = RateLimitedLog::new();
    loop {
        if let Err(e) = ctx.store.prune(now_ms()) {
            log.log("pruning failed", &e);
        }
        if !next_tick(&ctx, start, PRUNE_EVERY) {
            return;
        }
    }
}

fn cost_refresher(ctx: Arc<Ctx>) {
    let start = Instant::now();
    let mut log = RateLimitedLog::new();
    while next_tick(&ctx, start, ONE_MINUTE) {
        if let Err(e) = refresh_costs(&ctx.hub, &ctx.store) {
            log.log("reading costs failed", &e);
        }
    }
}

fn spawn(ctx: &Arc<Ctx>, f: impl FnOnce(Arc<Ctx>) + Send + 'static) {
    let ctx = Arc::clone(ctx);
    thread::spawn(move || f(ctx));
}

/// Starts the daemon in this process and returns once it is serving.
pub fn run_with(paths: Paths, opts: DaemonOpts) -> Result<DaemonHandle> {
    // Bound first: a live daemon refuses, so its frozen processes are never touched here.
    let listener = bind(&paths.sock)?;
    let store = Arc::new(Store::open(&paths.db)?);
    match resume_leftovers(&store) {
        Ok(0) => {}
        Ok(n) => eprintln!("breatherd: resumed {n} processes a previous run left frozen"),
        Err(e) => eprintln!("breatherd: resuming processes left frozen failed: {e:#}"),
    }
    let mut state = State::new();
    state.inbox = restore_inbox(&store, now_ms());
    state.inbox.set_hidden(inbox::hidden::load(&store));
    state.freeze_enabled = match store.setting(FREEZE_SETTING) {
        Ok(value) => value.as_deref() == Some("true"),
        Err(e) => {
            eprintln!("breatherd: reading the freeze setting failed, flagging only: {e:#}");
            false
        }
    };
    let hub: Shared = Arc::new(Hub::new(state));
    if let Err(e) = refresh_costs(&hub, &store) {
        eprintln!("breatherd: reading costs failed: {e:#}");
    }
    let mut ctx = Ctx::new(
        hub,
        store,
        Arc::new(HeavyRules::load(&paths.heavy)),
        opts.stop_grace,
    );
    ctx.attach_within = opts.attach_within;
    ctx.post_grace = opts.post_grace;
    ctx.inbox_tick = opts.inbox_tick;
    ctx.logs = Some(paths.home.join("logs"));
    if let Some(bin) = opts.storage_bin {
        ctx.storage = Storage::on(bin, paths.home.join("logs/storage.log"), &ctx.store);
    }
    let ctx = Arc::new(ctx);

    let test_memory = opts.test_memory;
    spawn(&ctx, move |c| sampler(c, test_memory));
    let sessions_dir = paths.sessions.clone();
    let stall_limits = opts.stall_limits;
    spawn(&ctx, move |c| scanner(c, sessions_dir, stall_limits));
    for (table, period) in [
        (SampleTable::TenSeconds, TEN_SECONDS),
        (SampleTable::OneMinute, ONE_MINUTE),
    ] {
        spawn(&ctx, move |c| aggregator(c, table, period));
    }
    spawn(&ctx, pruner);
    spawn(&ctx, cost_refresher);
    let desktop = paths.desktop_sessions.clone();
    let github = opts.github;
    spawn(&ctx, move |c| inbox::worker::run(c, desktop, github));

    let serving = Arc::clone(&ctx);
    let accept = thread::spawn(move || serve(listener, serving));
    Ok(DaemonHandle {
        ctx,
        sock: paths.sock,
        accept,
    })
}

/// A panicking thread would leave frozen work with nothing to resume it; aborting lets launchd
/// restart breatherd, whose start resumes leftovers.
fn abort_on_panic() {
    let log = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log(info);
        std::process::abort();
    }));
}

/// The launchd entry point: serves until SIGTERM (launchctl bootout), SIGINT or SIGHUP, then
/// resumes everything it froze and exits.
pub fn run() -> Result<()> {
    // Blocked before any thread starts, so every thread inherits the mask and only `sigwait` sees them.
    let signals = exit_signals();
    // SAFETY: `signals` is an initialised sigset; a null old-set pointer is allowed.
    let rc = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &signals, std::ptr::null_mut()) };
    anyhow::ensure!(rc == 0, "blocking exit signals failed: {rc}");
    abort_on_panic();
    // `breather` is installed next to breatherd; storage runs spawn it by that absolute path.
    let storage_bin = std::env::current_exe()?.parent().map(Path::to_path_buf);
    let opts = DaemonOpts {
        storage_bin,
        github: Some(vec![
            "/opt/homebrew/bin/gh".into(),
            "/usr/local/bin/gh".into(),
        ]),
        ..DaemonOpts::default()
    };
    let handle = run_with(Paths::from_env()?, opts)?;
    let ctx = handle.ctx();
    thread::spawn(move || {
        let mut sig = 0;
        // SAFETY: both pointers are live locals.
        unsafe { libc::sigwait(&signals, &mut sig) };
        std::process::exit(stop_for_exit(&ctx));
    });
    handle.wait();
    Ok(())
}

/// The exit path on a signal, in `DaemonHandle::shutdown` order plus the release: no new work,
/// then frozen processes resumed before anything that could stall, then the inbox flushed.
pub fn stop_for_exit(ctx: &Ctx) -> i32 {
    ctx.shutdown();
    let code = match release_all(ctx) {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("breatherd: resuming frozen processes on exit failed: {e:#}");
            1
        }
    };
    // Queued inbox writes would otherwise die with the process.
    ctx.flush_inbox();
    code
}

fn exit_signals() -> libc::sigset_t {
    // SAFETY: sigemptyset initialises the set before sigaddset reads it.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, sig);
        }
        set
    }
}

/// `breatherd --resume-leftovers`: after the agent is booted out, resumes what a daemon that died
/// earlier left frozen. Refuses while a daemon serves, since the rows are then its own.
pub fn resume_leftovers_once() -> Result<usize> {
    let paths = Paths::from_env()?;
    if UnixStream::connect(&paths.sock).is_ok() {
        anyhow::bail!("breatherd is running; use `breather resume --all`");
    }
    if !paths.db.exists() {
        return Ok(0);
    }
    resume_leftovers(&Store::open(&paths.db)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(id: &str, pid: Option<i32>, started: Option<i64>, last_ms: i64) -> Session {
        let ev = breather_proto::inbox::InboxEvent {
            event: breather_proto::inbox::HookEvent::Stop,
            session_id: id.into(),
            cwd: "/w".into(),
            agent_id: None,
            notification_type: None,
            tool_name: None,
            pid,
            parent_pid: None,
            keys: vec![],
        };
        let mut s = Session::new(&ev, last_ms);
        s.pid_started_ms = started;
        s
    }

    fn ids(v: &[Session]) -> Vec<&str> {
        let mut ids: Vec<&str> = v.iter().map(|s| s.id.as_str()).collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn restore_keeps_live_recent_sessions_and_skips_the_pid_filter_on_an_empty_tree() {
        let now = STALE_MS * 2;
        let all = || {
            vec![
                stored("live", Some(7), Some(70), now),
                stored("reused", Some(7), Some(71), now),
                stored("dead", Some(8), Some(80), now),
                stored("unknown", None, None, now),
                stored("old", Some(7), Some(70), now - STALE_MS - 1),
            ]
        };
        let alive: Vec<(i32, i64)> = vec![(7, 70), (1, 0)];
        let (keep, stale) = restorable(all(), now, &alive);
        assert_eq!(ids(&keep), vec!["live"]);
        assert_eq!(ids(&stale), vec!["dead", "old", "reused", "unknown"]);
        // An empty tree is a failed read: only age decides, the next scan judges the pids.
        let (keep, stale) = restorable(all(), now, &[]);
        assert_eq!(ids(&keep), vec!["dead", "live", "reused", "unknown"]);
        assert_eq!(ids(&stale), vec!["old"]);
    }

    #[test]
    fn test_memory_lines() {
        assert_eq!(
            parse_test_memory("zone=red\navailable_mb=512\n"),
            (Some(Zone::Red), Some(512 << 20))
        );
        assert_eq!(
            parse_test_memory("zone=yellow\n"),
            (Some(Zone::Yellow), None)
        );
        assert_eq!(parse_test_memory("zone=blue\nnoise"), (None, None));
    }

    #[test]
    fn job_attached_after_one_scan_leaves_no_outside_run() {
        let outside = Job {
            pid: 7,
            kind: "test".into(),
            project: None,
            cwd: "/x".into(),
            argv: vec!["pnpm".into(), "test".into()],
            origin: breather_proto::Origin::Claude,
            started_ms: 100,
            footprint: 1 << 30,
            peak: 1 << 30,
            queue_id: None,
            session: Some("s1".into()),
            frozen: false,
            flagged: false,
        };
        let attached = Job {
            queue_id: Some(3),
            ..outside.clone()
        };
        let mut tracker = Tracker::new();
        let (_, running, _) = track(&mut tracker, 1_000, vec![outside]);
        assert_eq!(running.len(), 1);
        for now in [3_000, 5_000, 7_000] {
            let (queued, running, finished) = track(&mut tracker, now, vec![attached.clone()]);
            assert_eq!((queued.len(), running.len()), (1, 0));
            assert!(finished.is_empty(), "{finished:?}");
        }
    }

    const PANIC_CHILD: &str = "BREATHERD_TEST_PANIC_CHILD";

    /// Runs only as the child of `a_panicking_thread_aborts_the_daemon`.
    #[test]
    fn panic_child() {
        if std::env::var_os(PANIC_CHILD).is_none() {
            return;
        }
        abort_on_panic();
        let _ = thread::spawn(|| panic!("scanner bug")).join();
        // Reached only if the panic did not abort.
        std::process::exit(0);
    }

    #[test]
    fn a_panicking_thread_aborts_the_daemon() {
        use std::os::unix::process::ExitStatusExt;
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "daemon::tests::panic_child", "--nocapture"])
            .env(PANIC_CHILD, "1")
            .output()
            .unwrap();
        assert_eq!(out.status.signal(), Some(libc::SIGABRT), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("scanner bug"));
    }
}
