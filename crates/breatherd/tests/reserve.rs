#![cfg(target_os = "macos")]

mod common;

use breather_storage::spawn::SpawnLocked;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use breather_proto::Job;
use breather_proto::{
    EnqueueMode, EnqueueReq, JobRef, Pressure, QueueView, Request, Response, RunContext, RunEvent,
    Sample, Zone, read_frame, write_frame,
};
use breather_rules::HeavyRules;
use breatherd::hub::{Shared, admit_now};
use breatherd::jobs::{Shell, Shells};
use breatherd::mac::signals::started_ms;
use breatherd::server::{Ctx, bind, serve};
use breatherd::state::State;
use breatherd::store::Store;
use common::{Kid, outside_job};

const GIB: u64 = 1 << 30;
/// The windows of a test that is not about them lapsing: no load stretches a test this far.
const NEVER: Duration = Duration::from_secs(120);
/// Short ones for the tests that are. A test thread stalled this long would miss its step.
const ATTACH_WITHIN: Duration = Duration::from_secs(3);
const RESERVE_CAP: Duration = Duration::from_secs(6);
const POST_GRACE: Duration = Duration::from_secs(3);

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn sample(zone: Zone, available: u64) -> Sample {
    Sample {
        ts_ms: now_ms(),
        mem_total: 32 * GIB,
        mem_used: 32 * GIB - available,
        mem_available: available,
        mem_compressed: 0,
        swap_used: 0,
        pressure: Pressure::Normal,
        cpu_p: 0.0,
        cpu_e: 0.0,
        load1: 0.0,
        disk_free: 100,
        swapin_rate: None,
        decompression_rate: None,
        swapin_avg: None,
        zone_reasons: Vec::new(),
        zone,
    }
}

struct Server {
    _dir: tempfile::TempDir,
    sock: PathBuf,
    hub: Shared,
}

fn start(zone: Zone) -> Server {
    start_with(zone, 64, NEVER, NEVER)
}

fn start_capped(zone: Zone, max_streams: usize) -> Server {
    start_with(zone, max_streams, NEVER, NEVER)
}

/// A daemon whose unused reservations lapse.
fn start_lapsing(zone: Zone) -> Server {
    start_with(zone, 64, ATTACH_WITHIN, RESERVE_CAP)
}

fn start_with(zone: Zone, max_streams: usize, attach: Duration, cap: Duration) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("breatherd.sock");
    let listener = bind(&sock).unwrap();
    let mut st = State::new();
    st.ring.push(sample(zone, 16 * GIB));
    let hub: Shared = Arc::new(breatherd::hub::Hub::new(st));
    let store = Arc::new(Store::open(&dir.path().join("breatherd.db")).unwrap());
    let mut ctx = Ctx::new(
        Arc::clone(&hub),
        store,
        Arc::new(HeavyRules::builtin()),
        Duration::from_secs(1),
    );
    ctx.attach_within = attach;
    ctx.reserve_cap = cap;
    ctx.post_grace = POST_GRACE;
    ctx.max_run_streams = max_streams;
    let ctx = Arc::new(ctx);
    thread::spawn(move || serve(listener, ctx));
    Server {
        _dir: dir,
        sock,
        hub,
    }
}

fn ask(sock: &PathBuf, req: &Request) -> Response {
    let mut c = UnixStream::connect(sock).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write_frame(&mut c, req).unwrap();
    read_frame(&mut c).unwrap()
}

fn queue(sock: &PathBuf) -> QueueView {
    match ask(sock, &Request::Queue) {
        Response::Queue(v) => v,
        other => panic!("unexpected {other:?}"),
    }
}

fn recent_runs(sock: &PathBuf) -> usize {
    match ask(sock, &Request::Jobs) {
        Response::Jobs { recent, .. } => recent.len(),
        other => panic!("unexpected {other:?}"),
    }
}

fn reserve(sock: &PathBuf, line: &str) -> UnixStream {
    reserve_call(sock, line, "/", "toolu_1")
}

fn reserve_call(sock: &PathBuf, line: &str, cwd: &str, tool_use_id: &str) -> UnixStream {
    let mut c = UnixStream::connect(sock).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let req = EnqueueReq {
        argv: vec!["/bin/zsh".into(), "-c".into(), line.into()],
        cwd: cwd.into(),
        session: Some("s1".into()),
        context: RunContext::Interactive,
        max_wait_ms: None,
        client_pid: std::process::id() as i32,
        mode: EnqueueMode::Reserve,
        tool_use_id: Some(tool_use_id.into()),
    };
    write_frame(&mut c, &Request::Enqueue(req)).unwrap();
    c
}

fn next(c: &mut UnixStream) -> Response {
    loop {
        match read_frame::<_, Response>(c).unwrap() {
            Response::Event(RunEvent::Tick) => continue,
            other => return other,
        }
    }
}

fn admitted(c: &mut UnixStream) -> u64 {
    match next(c) {
        Response::Event(RunEvent::Admitted { id, .. }) => id,
        other => panic!("expected Admitted, got {other:?}"),
    }
}

/// How long a poll waits for something that must happen. It only bounds a real hang: every job
/// these tests wait on outlives it, so nothing can pass by ending on its own.
const PATIENCE: Duration = Duration::from_secs(15);

fn eventually(within: Duration, mut ok: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    ok()
}

/// An admitted reservation whose hook has exited.
fn held(srv: &Server) -> u64 {
    let mut c = reserve(&srv.sock, "pnpm gate");
    let id = admitted(&mut c);
    drop(c);
    id
}

fn held_call(srv: &Server, cwd: &str, tool_use_id: &str) -> u64 {
    let mut c = reserve_call(&srv.sock, "pnpm gate", cwd, tool_use_id);
    let id = admitted(&mut c);
    drop(c);
    id
}

/// What the scanner does for a job `pid` run by the Bash call `shell`, in `cwd`.
fn attach_under(srv: &Server, pid: i32, kind: &str, shell: &Kid, cwd: &str) -> Option<u64> {
    let job = Job {
        kind: kind.into(),
        ..outside_job(pid, started_ms(pid).unwrap())
    };
    let sh = Shell {
        pid: shell.pid(),
        started_ms: shell.started(),
        cwd: Some(cwd.into()),
    };
    let shells: Shells = [((job.pid, job.started_ms), sh)].into();
    let mut st = srv.hub.lock();
    let (jobs, _) = breatherd::reserve::attach(&mut st, vec![job], &shells);
    srv.hub.changed.notify_all();
    jobs[0].queue_id
}

fn attach_kid(srv: &Server, kid: &Kid) -> Option<u64> {
    attach_under(srv, kid.pid(), "gate", kid, "/")
}

fn post(srv: &Server, tool_use_id: &str) {
    let req = Request::Notices {
        session: "s1".into(),
        tool_use_id: Some(tool_use_id.into()),
    };
    assert!(matches!(ask(&srv.sock, &req), Response::Notices(_)));
}

fn children(pid: i32) -> Vec<i32> {
    let out = Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .locked_output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(|p| p.parse().unwrap())
        .collect()
}

#[test]
fn eof_before_admitted_drops_the_entry() {
    let srv = start(Zone::Red);
    let mut c = reserve(&srv.sock, "pnpm gate");
    assert!(matches!(
        next(&mut c),
        Response::Event(RunEvent::Queued { .. })
    ));
    assert_eq!(queue(&srv.sock).waiting.len(), 1);
    drop(c);
    assert!(eventually(PATIENCE, || {
        let v = queue(&srv.sock);
        v.waiting.is_empty() && v.running.is_empty()
    }));
    // Memory frees up: nothing starts for the hook that is gone.
    srv.hub.lock().ring.push(sample(Zone::Green, 16 * GIB));
    admit_now(&srv.hub, now_ms());
    assert!(queue(&srv.sock).running.is_empty());
}

#[test]
fn admitted_slot_is_kept_after_the_hook_exits_then_released_unused() {
    let srv = start_lapsing(Zone::Green);
    let id = held(&srv);
    thread::sleep(Duration::from_millis(300));
    let v = queue(&srv.sock);
    assert_eq!(v.running.len(), 1, "{v:?}");
    assert_eq!(v.running[0].id, id);
    assert_eq!(v.running[0].session.as_deref(), Some("s1"));
    assert!(eventually(PATIENCE, || queue(&srv.sock).running.is_empty()));
    assert_eq!(
        recent_runs(&srv.sock),
        0,
        "a never-started reservation is not history"
    );
}

#[test]
fn notices_come_before_admitted() {
    let srv = start(Zone::Green);
    srv.hub
        .lock()
        .notices
        .push("s1", now_ms(), "froze tsc".into());
    srv.hub
        .lock()
        .notices
        .push("s2", now_ms(), "not yours".into());
    let mut c = reserve(&srv.sock, "pnpm gate");
    assert_eq!(
        next(&mut c),
        Response::Event(RunEvent::Notices(vec!["froze tsc".into()]))
    );
    admitted(&mut c);
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Notices {
                session: "s1".into(),
                tool_use_id: None,
            }
        ),
        Response::Notices(vec![])
    );
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Notices {
                session: "s2".into(),
                tool_use_id: None,
            }
        ),
        Response::Notices(vec!["not yours".into()])
    );
}

#[test]
fn light_command_reservation_is_refused() {
    let srv = start(Zone::Green);
    let mut c = reserve(&srv.sock, "ls -la");
    assert!(matches!(next(&mut c), Response::Error(_)));
    assert!(queue(&srv.sock).running.is_empty());
}

#[test]
fn attached_job_holds_the_slot_until_it_ends() {
    let srv = start_lapsing(Zone::Green);
    let id = held(&srv);
    let mut kid = Kid::spawn("/bin/sleep", &["30"]);
    assert_eq!(attach_kid(&srv, &kid), Some(id));
    // Well past the attach window: an attached job keeps its slot.
    thread::sleep(ATTACH_WITHIN * 2);
    let v = queue(&srv.sock);
    assert_eq!(v.running.len(), 1, "{v:?}");
    kid.signal(libc::SIGKILL);
    assert!(kid.exits_within(Duration::from_secs(2)));
    assert!(eventually(PATIENCE, || queue(&srv.sock).running.is_empty()));
    match ask(&srv.sock, &Request::Jobs) {
        Response::Jobs { recent, .. } => {
            assert_eq!(recent.len(), 1, "{recent:?}");
            assert_eq!(recent[0].session.as_deref(), Some("s1"));
            assert_eq!(recent[0].queued.as_ref().map(|q| q.id), Some(id));
        }
        other => panic!("unexpected {other:?}"),
    }
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[test]
fn stop_signals_the_attached_subtree() {
    let srv = start(Zone::Green);
    let id = held(&srv);
    let mut kid = Kid::spawn("/bin/sh", &["-c", "/bin/sleep 30 & wait"]);
    let out = Command::new("pgrep")
        .args(["-P", &kid.pid().to_string()])
        .locked_output()
        .unwrap();
    let child: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
    assert_eq!(attach_kid(&srv, &kid), Some(id));
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Stop {
                target: JobRef::Queue(id)
            }
        ),
        Response::Done(format!("stopped {id}"))
    );
    assert!(kid.exits_within(Duration::from_secs(3)));
    assert!(eventually(PATIENCE, || !alive(child)));
    assert!(eventually(PATIENCE, || queue(&srv.sock).running.is_empty()));
}

#[test]
fn stop_before_attach_releases_the_slot() {
    let srv = start(Zone::Green);
    let id = held(&srv);
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Stop {
                target: JobRef::Queue(id)
            }
        ),
        Response::Done(format!(
            "released {id}; if Claude still runs it, it runs outside the queue"
        ))
    );
    assert!(eventually(Duration::from_millis(500), || queue(&srv.sock)
        .running
        .is_empty()));
}

#[test]
fn late_attach_after_the_window_is_still_queue_work() {
    let srv = start_lapsing(Zone::Green);
    let id = held(&srv);
    // A permission prompt answered late: the slot's memory is freed meanwhile.
    assert!(eventually(PATIENCE, || queue(&srv.sock).running.is_empty()));
    let mut kid = Kid::spawn("/bin/sleep", &["30"]);
    assert_eq!(attach_kid(&srv, &kid), Some(id));
    assert_eq!(queue(&srv.sock).running.len(), 1);
    kid.signal(libc::SIGKILL);
    assert!(kid.exits_within(Duration::from_secs(2)));
    assert!(eventually(PATIENCE, || recent_runs(&srv.sock) == 1));
}

#[test]
fn post_ends_a_held_or_lapsed_reservation_but_not_an_attached_one() {
    let srv = start(Zone::Green);
    let id = held_call(&srv, "/", "toolu_A");
    post(&srv, "toolu_other");
    assert_eq!(queue(&srv.sock).running.len(), 1);
    post(&srv, "toolu_A");
    assert!(eventually(PATIENCE, || queue(&srv.sock).running.is_empty()));
    let kid = Kid::spawn("/bin/sleep", &["30"]);
    assert_eq!(attach_kid(&srv, &kid), None, "{id} has ended");

    let lapsing = start_lapsing(Zone::Green);
    held_call(&lapsing, "/", "toolu_B");
    thread::sleep(ATTACH_WITHIN + Duration::from_millis(300));
    post(&lapsing, "toolu_B");
    thread::sleep(POST_GRACE + Duration::from_millis(700));
    assert_eq!(attach_kid(&lapsing, &kid), None, "a lapsed one ends too");

    // A backgrounded call gets its Post while its shell still runs: the slot stays.
    let id = held_call(&srv, "/", "toolu_C");
    let kid = Kid::spawn("/bin/sleep", &["30"]);
    assert_eq!(attach_kid(&srv, &kid), Some(id));
    post(&srv, "toolu_C");
    thread::sleep(POST_GRACE + Duration::from_millis(300));
    assert_eq!(queue(&srv.sock).running.len(), 1);
}

#[test]
fn post_before_the_scan_sees_a_backgrounded_shell_still_attaches() {
    let srv = start(Zone::Green);
    let id = held_call(&srv, "/", "toolu_bg");
    // A backgrounded call: its Post fires at once, its shell is seen only by the next scan.
    post(&srv, "toolu_bg");
    assert_eq!(queue(&srv.sock).running.len(), 1);
    thread::sleep(POST_GRACE / 4);
    let mut kid = Kid::spawn("/bin/sleep", &["30"]);
    assert_eq!(attach_kid(&srv, &kid), Some(id));
    // Attached: the Post no longer counts, the slot lasts until the shell exits.
    thread::sleep(POST_GRACE * 2);
    let v = queue(&srv.sock);
    assert_eq!(v.running.len(), 1, "{v:?}");
    kid.signal(libc::SIGKILL);
    assert!(kid.exits_within(Duration::from_secs(2)));
    assert!(eventually(PATIENCE, || recent_runs(&srv.sock) == 1));
}

#[test]
fn post_with_no_shell_releases_after_the_grace() {
    let srv = start(Zone::Green);
    held_call(&srv, "/", "toolu_none");
    post(&srv, "toolu_none");
    thread::sleep(POST_GRACE / 4);
    assert_eq!(queue(&srv.sock).running.len(), 1, "inside the grace");
    assert!(eventually(PATIENCE, || queue(&srv.sock).running.is_empty()));
    assert_eq!(recent_runs(&srv.sock), 0);
}

#[test]
fn dynamic_cd_shell_still_attaches_to_its_only_reservation() {
    let srv = start(Zone::Green);
    let id = held_call(&srv, "/", "toolu_cd");
    let kid = Kid::spawn("/bin/sleep", &["30"]);
    assert_eq!(
        attach_under(&srv, kid.pid(), "test", &kid, "/tmp"),
        Some(id)
    );
}

#[test]
fn held_reservations_are_bounded_by_the_run_slots() {
    let srv = start_capped(Zone::Green, 2);
    let first = held_call(&srv, "/", "toolu_1");
    held_call(&srv, "/", "toolu_2");
    assert_eq!(queue(&srv.sock).running.len(), 2);
    let mut c = reserve_call(&srv.sock, "pnpm gate", "/", "toolu_3");
    assert_eq!(
        next(&mut c),
        Response::Error("queue full".into()),
        "a third held reservation would pin another thread"
    );
    // A slot frees when a reservation ends: the next one is accepted.
    post(&srv, "toolu_1");
    assert!(eventually(PATIENCE, || queue(&srv.sock)
        .running
        .iter()
        .all(|e| e.id != first)));
    let mut c = reserve_call(&srv.sock, "pnpm gate", "/", "toolu_4");
    admitted(&mut c);
}

#[test]
fn unclaimed_reservation_ends_at_the_cap() {
    let lapsing = start_lapsing(Zone::Green);
    held(&lapsing);
    thread::sleep(RESERVE_CAP + Duration::from_millis(500));
    let kid = Kid::spawn("/bin/sleep", &["30"]);
    assert_eq!(attach_kid(&lapsing, &kid), None);
}

#[test]
fn whole_bash_call_holds_the_slot() {
    let srv = start(Zone::Green);
    let id = held(&srv);
    let mut shell = Kid::spawn("/bin/sh", &["-c", "/bin/sleep 1; /bin/sleep 1.5"]);
    let first = children(shell.pid())[0];
    assert_eq!(attach_under(&srv, first, "test", &shell, "/"), Some(id));
    assert!(eventually(PATIENCE, || {
        children(shell.pid()).first().is_some_and(|p| *p != first)
    }));
    // The first step has ended, the call has not: the slot is still held.
    assert_eq!(queue(&srv.sock).running.len(), 1);
    assert_eq!(recent_runs(&srv.sock), 0);
    let second = children(shell.pid())[0];
    assert_eq!(attach_under(&srv, second, "gate", &shell, "/"), Some(id));
    assert!(shell.exits_within(Duration::from_secs(3)));
    assert!(eventually(PATIENCE, || queue(&srv.sock).running.is_empty()));
    assert_eq!(recent_runs(&srv.sock), 1);
}

/// Pins the per-call shell Claude's Bash tool uses today: an attached entry has no cap and ends
/// only with its shell, so a persistent shell would hold the slot for the whole session.
#[test]
fn each_bash_call_is_its_own_shell_and_entry() {
    let srv = start(Zone::Green);
    let first = held_call(&srv, "/", "toolu_a");
    let mut shell_a = Kid::spawn("/bin/sh", &["-c", "/bin/sleep 1; :"]);
    let job_a = children(shell_a.pid())[0];
    assert_eq!(
        attach_under(&srv, job_a, "test", &shell_a, "/"),
        Some(first)
    );
    assert!(shell_a.exits_within(Duration::from_secs(3)));
    assert!(eventually(PATIENCE, || queue(&srv.sock).running.is_empty()));
    assert_eq!(recent_runs(&srv.sock), 1);
    // The next call of the same session gets a new shell, a new root and a new entry.
    let second = held_call(&srv, "/", "toolu_b");
    assert_ne!(second, first);
    let shell_b = Kid::spawn("/bin/sh", &["-c", "/bin/sleep 5; :"]);
    let job_b = children(shell_b.pid())[0];
    assert_eq!(
        attach_under(&srv, job_b, "test", &shell_b, "/"),
        Some(second)
    );
    let roots = srv.hub.lock().queue.roots();
    assert_eq!(
        roots.get(&shell_b.pid()),
        Some(&(second, shell_b.started()))
    );
    assert!(!roots.contains_key(&shell_a.pid()));
}

#[test]
fn same_session_reservations_attach_by_shell_dir() {
    let srv = start(Zone::Green);
    let dirs = tempfile::tempdir().unwrap();
    let root = dirs.path().canonicalize().unwrap();
    let (a, b) = (root.join("a"), root.join("b"));
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    let (a, b) = (a.to_str().unwrap(), b.to_str().unwrap());
    let id_a = held_call(&srv, a, "toolu_a");
    let id_b = held_call(&srv, b, "toolu_b");
    let kid_b = Kid::spawn("/bin/sleep", &["30"]);
    let kid_a = Kid::spawn("/bin/sleep", &["30"]);
    assert_eq!(
        attach_under(&srv, kid_b.pid(), "gate", &kid_b, b),
        Some(id_b)
    );
    assert_eq!(
        attach_under(&srv, kid_a.pid(), "gate", &kid_a, a),
        Some(id_a)
    );
}

#[test]
fn stop_before_the_hook_hears_admitted_denies() {
    let srv = start(Zone::Green);
    // Admitted in the queue, before its run stream has stepped: no hold yet.
    let id = {
        let mut st = srv.hub.lock();
        let id = st.queue.enqueue(
            now_ms(),
            breatherd::queue::NewJob {
                kind: "gate".into(),
                project: None,
                command: "pnpm gate".into(),
                argv: vec![],
                cwd: "/".into(),
                session: Some("s1".into()),
                context: RunContext::Interactive,
                release: false,
                cost: GIB,
                max_wait_ms: None,
            },
        );
        st.queue.reserve(id, vec!["/".into()]);
        st.runs.insert(id, Default::default());
        id
    };
    admit_now(&srv.hub, now_ms());
    assert_eq!(
        breatherd::runs::stop(&srv.hub, id),
        Response::Done(format!(
            "released {id}; if Claude still runs it, it runs outside the queue"
        ))
    );
}

#[test]
fn notices_survive_a_hook_that_left() {
    let srv = start(Zone::Green);
    srv.hub
        .lock()
        .notices
        .push("s1", now_ms(), "froze tsc".into());
    let c = reserve(&srv.sock, "pnpm gate");
    c.shutdown(std::net::Shutdown::Both).unwrap();
    drop(c);
    assert!(eventually(PATIENCE, || queue(&srv.sock).running.is_empty()));
    let req = Request::Notices {
        session: "s1".into(),
        tool_use_id: None,
    };
    assert_eq!(
        ask(&srv.sock, &req),
        Response::Notices(vec!["froze tsc".into()])
    );
}
