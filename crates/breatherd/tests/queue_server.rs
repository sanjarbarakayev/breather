#![cfg(target_os = "macos")]

use breather_storage::spawn::SpawnLocked;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use breather_proto::{
    AdmitReason, EnqueueMode, EnqueueReq, JobRef, Pressure, QueueView, Request, Response,
    RunContext, RunEvent, RunSummary, Sample, Zone, read_frame, write_frame,
};
use breather_rules::HeavyRules;
use breatherd::daemon::{DaemonOpts, run_with};
use breatherd::hub::{Hub, Shared, admit_now};
use breatherd::mac::signals::{signal_group, signal_pids, started_ms};
use breatherd::paths::Paths;
use breatherd::server::{Ctx, bind, serve};
use breatherd::state::State;
use breatherd::store::Store;

const GIB: u64 = 1 << 30;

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
    store: Arc<Store>,
}

fn start(zone: Zone, available: u64, stop_grace: Duration) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("breatherd.sock");
    let listener = bind(&sock).unwrap();
    let mut st = State::new();
    st.ring.push(sample(zone, available));
    let hub: Shared = Arc::new(Hub::new(st));
    let store = Arc::new(Store::open(&dir.path().join("breatherd.db")).unwrap());
    let ctx = Arc::new(Ctx::new(
        Arc::clone(&hub),
        Arc::clone(&store),
        Arc::new(HeavyRules::builtin()),
        stop_grace,
    ));
    thread::spawn(move || serve(listener, ctx));
    Server {
        _dir: dir,
        sock,
        hub,
        store,
    }
}

fn set_memory(srv: &Server, zone: Zone, available: u64) {
    srv.hub.lock().ring.push(sample(zone, available));
    admit_now(&srv.hub, now_ms());
}

fn ask(sock: &PathBuf, req: &Request) -> Response {
    let mut c = UnixStream::connect(sock).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write_frame(&mut c, req).unwrap();
    read_frame(&mut c).unwrap()
}

fn queue_view(sock: &PathBuf) -> QueueView {
    match ask(sock, &Request::Queue) {
        Response::Queue(v) => v,
        other => panic!("unexpected {other:?}"),
    }
}

fn enqueue(sock: &PathBuf) -> UnixStream {
    let mut c = UnixStream::connect(sock).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let req = EnqueueReq {
        argv: vec!["/bin/sh".into(), "-c".into(), "true".into()],
        cwd: "/".into(),
        session: Some("s1".into()),
        context: RunContext::Subagent,
        max_wait_ms: None,
        client_pid: std::process::id() as i32,
        mode: EnqueueMode::Run,
        tool_use_id: None,
    };
    write_frame(&mut c, &Request::Enqueue(req)).unwrap();
    c
}

/// Next event that is not a `Tick`.
fn event(c: &mut UnixStream) -> RunEvent {
    loop {
        match read_frame::<_, Response>(c).unwrap() {
            Response::Event(RunEvent::Tick) => continue,
            Response::Event(e) => return e,
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// The daemon closes the stream after its last event.
fn assert_closed(c: &mut UnixStream) {
    match read_frame::<_, Response>(c) {
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof, "{e}"),
        Ok(r) => panic!("expected close, got {r:?}"),
    }
}

fn admitted(c: &mut UnixStream) -> (u64, AdmitReason) {
    match event(c) {
        RunEvent::Admitted { id, reason } => (id, reason),
        other => panic!("expected Admitted, got {other:?}"),
    }
}

fn summary(c: &mut UnixStream) -> RunSummary {
    match event(c) {
        RunEvent::Summary(s) => s,
        other => panic!("expected Summary, got {other:?}"),
    }
}

fn waiting_id(sock: &PathBuf) -> u64 {
    let v = queue_view(sock);
    assert_eq!(v.waiting.len(), 1, "{v:?}");
    v.waiting[0].id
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

fn report_started(c: &mut UnixStream, id: u64, pid: i32) {
    let started = started_ms(pid).expect("start time of a live pid");
    let req = Request::Started {
        id,
        child_pid: pid,
        child_started_ms: started,
    };
    write_frame(c, &req).unwrap();
}

fn group_gone(child: &mut Child) -> bool {
    // Reap the leader so a zombie does not keep the group visible.
    let _ = child.try_wait();
    let pgid = child.id() as i32;
    // SAFETY: signal 0 only checks that the group exists.
    unsafe { libc::killpg(pgid, 0) != 0 }
}

#[test]
fn enqueue_admitted_when_fits() {
    let srv = start(Zone::Green, 16 * GIB, Duration::from_secs(10));
    let mut c = enqueue(&srv.sock);
    assert_eq!(admitted(&mut c).1, AdmitReason::Fits);
}

#[test]
fn enqueue_waits_then_admitted_on_green() {
    let srv = start(Zone::Red, GIB, Duration::from_secs(10));
    let mut c = enqueue(&srv.sock);
    match event(&mut c) {
        RunEvent::Queued { id, position, .. } => {
            assert_eq!(position, 1);
            assert_eq!(id, waiting_id(&srv.sock));
        }
        other => panic!("expected Queued, got {other:?}"),
    }
    set_memory(&srv, Zone::Green, 16 * GIB);
    assert_eq!(admitted(&mut c).1, AdmitReason::Fits);
}

#[test]
fn stop_waiting_job() {
    let srv = start(Zone::Red, GIB, Duration::from_secs(10));
    let mut c = enqueue(&srv.sock);
    assert!(matches!(event(&mut c), RunEvent::Queued { .. }));
    let id = waiting_id(&srv.sock);
    let stop = Request::Stop {
        target: JobRef::Queue(id),
    };
    assert_eq!(
        ask(&srv.sock, &stop),
        Response::Done(format!("stopped {id}"))
    );
    assert_eq!(event(&mut c), RunEvent::Stopped);
    assert_closed(&mut c);
    assert_eq!(queue_view(&srv.sock), QueueView::default());
    assert_eq!(
        ask(&srv.sock, &stop),
        Response::Error(format!("no job {id}"))
    );
}

#[test]
fn allow_starts_in_red() {
    let srv = start(Zone::Red, GIB, Duration::from_secs(10));
    let mut c = enqueue(&srv.sock);
    assert!(matches!(event(&mut c), RunEvent::Queued { .. }));
    let id = waiting_id(&srv.sock);
    assert_eq!(
        ask(&srv.sock, &Request::Allow { id }),
        Response::Done(format!("allowed {id}"))
    );
    assert_eq!(admitted(&mut c), (id, AdmitReason::Allowed));
    assert_eq!(
        ask(&srv.sock, &Request::Allow { id: id + 100 }),
        Response::Error(format!("no job {}", id + 100))
    );
}

#[test]
fn client_gone_while_waiting_frees_entry() {
    let srv = start(Zone::Red, GIB, Duration::from_secs(10));
    let mut c = enqueue(&srv.sock);
    assert!(matches!(event(&mut c), RunEvent::Queued { .. }));
    drop(c);
    assert!(eventually(PATIENCE, || queue_view(&srv.sock)
        .waiting
        .is_empty()));
}

#[test]
fn finished_returns_summary_and_records_run() {
    let srv = start(Zone::Green, 16 * GIB, Duration::from_secs(10));
    let mut c = enqueue(&srv.sock);
    let (id, _) = admitted(&mut c);
    report_started(&mut c, id, std::process::id() as i32);
    thread::sleep(Duration::from_millis(30));
    write_frame(&mut c, &Request::Finished { id, exit_code: 3 }).unwrap();
    let s = summary(&mut c);
    assert_eq!((s.id, s.exit_code, s.stopped), (id, Some(3), false));
    assert_eq!(s.session.as_deref(), Some("s1"));
    assert_closed(&mut c);
    let runs = srv.store.recent_runs(1).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].queued.as_ref().map(|q| q.id), Some(id));
    assert!(queue_view(&srv.sock).running.is_empty());
}

#[test]
fn status_fills_the_queue() {
    let srv = start(Zone::Red, GIB, Duration::from_secs(10));
    let mut c = enqueue(&srv.sock);
    assert!(matches!(event(&mut c), RunEvent::Queued { .. }));
    match ask(&srv.sock, &Request::Status) {
        Response::Status { queue, .. } => assert_eq!(queue.waiting.len(), 1),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn run_streams_do_not_use_request_slots() {
    let srv = start(Zone::Red, GIB, Duration::from_secs(10));
    let mut streams: Vec<UnixStream> = (0..20).map(|_| enqueue(&srv.sock)).collect();
    for c in &mut streams {
        assert!(matches!(event(c), RunEvent::Queued { .. }));
    }
    let t = Instant::now();
    assert!(matches!(
        ask(&srv.sock, &Request::Status),
        Response::Status { .. }
    ));
    // Short of the client's own read timeout, which a blocked request would run into.
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
}

#[test]
fn quiet_run_stream_outlives_the_request_timeout() {
    let srv = start(Zone::Red, GIB, Duration::from_secs(10));
    let mut c = enqueue(&srv.sock);
    assert!(matches!(event(&mut c), RunEvent::Queued { .. }));
    thread::sleep(Duration::from_secs(6));
    set_memory(&srv, Zone::Green, 16 * GIB);
    let (id, _) = admitted(&mut c);
    report_started(&mut c, id, std::process::id() as i32);
    thread::sleep(Duration::from_secs(6));
    write_frame(&mut c, &Request::Finished { id, exit_code: 0 }).unwrap();
    assert_eq!(summary(&mut c).exit_code, Some(0));
}

fn spawn_group(script: &str) -> Child {
    Command::new("/bin/sh")
        .args(["-c", script])
        .process_group(0)
        .locked_spawn()
        .unwrap()
}

/// A group that has run `setup` (a trap, say) by the time this returns: the script touches `$0`.
fn spawn_ready(script: &str) -> Child {
    let dir = tempfile::tempdir().unwrap();
    let ready = dir.path().join("ready");
    let child = Command::new("/bin/sh")
        .args(["-c", script])
        .arg(&ready)
        .process_group(0)
        .locked_spawn()
        .unwrap();
    assert!(eventually(PATIENCE, || ready.exists()), "{script}");
    child
}

/// Stops job `id`, asking again until the daemon has taken the `Started` report, which travels
/// on another connection; a refused stop signals nothing.
fn stop_started(srv: &Server, id: u64) {
    let stop = Request::Stop {
        target: JobRef::Queue(id),
    };
    let done = Response::Done(format!("stopped {id}"));
    assert!(eventually(PATIENCE, || ask(&srv.sock, &stop) == done));
}

fn stop_running(srv: &Server, script: &str) {
    let mut c = enqueue(&srv.sock);
    let (id, _) = admitted(&mut c);
    let mut child = spawn_ready(script);
    report_started(&mut c, id, child.id() as i32);
    stop_started(srv, id);
    assert!(
        eventually(PATIENCE, || group_gone(&mut child)),
        "group of {script} still alive"
    );
    write_frame(&mut c, &Request::Finished { id, exit_code: 143 }).unwrap();
    let s = summary(&mut c);
    assert!(s.stopped);
    assert_eq!(s.exit_code, Some(143));
}

#[test]
fn stop_running_kills_group() {
    let srv = start(Zone::Green, 16 * GIB, Duration::from_secs(1));
    stop_running(&srv, ": > \"$0\"; sleep 60");
    stop_running(&srv, "trap '' TERM; : > \"$0\"; sleep 60");
}

#[test]
fn client_gone_while_running_ends_group() {
    let srv = start(Zone::Green, 16 * GIB, Duration::from_secs(1));
    let mut c = enqueue(&srv.sock);
    let (id, _) = admitted(&mut c);
    let mut child = spawn_group("sleep 60");
    report_started(&mut c, id, child.id() as i32);
    assert!(eventually(PATIENCE, || queue_view(&srv.sock).running.len() == 1));
    drop(c);
    assert!(eventually(PATIENCE, || group_gone(&mut child)));
    assert!(eventually(PATIENCE, || queue_view(&srv.sock)
        .running
        .is_empty()));
    let runs = srv.store.recent_runs(1).unwrap();
    assert_eq!(runs[0].queued.as_ref().map(|q| q.exit_code), Some(None));
}

#[test]
fn stop_without_a_verified_child_is_refused() {
    let srv = start(Zone::Green, 16 * GIB, Duration::from_secs(1));
    let mut c = enqueue(&srv.sock);
    let (id, _) = admitted(&mut c);
    let stop = Request::Stop {
        target: JobRef::Queue(id),
    };
    assert_eq!(
        ask(&srv.sock, &stop),
        Response::Error(format!(
            "job {id}: command not started yet, nothing signalled"
        ))
    );
    let mut child = spawn_group("sleep 60");
    let req = Request::Started {
        id,
        child_pid: child.id() as i32,
        child_started_ms: 1,
    };
    write_frame(&mut c, &req).unwrap();
    let refused = Response::Error(format!("job {id}: child not verified, nothing signalled"));
    assert!(eventually(PATIENCE, || ask(&srv.sock, &stop) == refused));
    thread::sleep(Duration::from_millis(1500));
    assert!(!group_gone(&mut child));
    write_frame(&mut c, &Request::Finished { id, exit_code: 0 }).unwrap();
    assert!(!summary(&mut c).stopped);
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn members_ignoring_term_are_killed_after_the_leader_exits() {
    let srv = start(Zone::Green, 16 * GIB, Duration::from_secs(1));
    let mut c = enqueue(&srv.sock);
    let (id, _) = admitted(&mut c);
    let mut child = spawn_ready("(trap '' TERM; : > \"$0\"; sleep 60) & wait");
    report_started(&mut c, id, child.id() as i32);
    stop_started(&srv, id);
    assert!(eventually(PATIENCE, || child.try_wait().unwrap().is_some()));
    let pgid = child.id() as i32;
    // SAFETY: signal 0 only checks that the group exists.
    assert_eq!(
        unsafe { libc::killpg(pgid, 0) },
        0,
        "member must outlive TERM"
    );
    // `breather run` reports the leader's exit at once; the pending SIGKILL must survive it.
    write_frame(&mut c, &Request::Finished { id, exit_code: 143 }).unwrap();
    assert!(eventually(PATIENCE, || group_gone(&mut child)));
    let s = summary(&mut c);
    assert!(s.stopped);
    assert_eq!(s.exit_code, Some(143));
}

#[test]
fn stale_pid_not_signalled() {
    assert_eq!(signal_pids(&[(std::process::id() as i32, 1)], 0), 0);
    let own = std::process::id() as i32;
    let started = started_ms(own).unwrap();
    assert_eq!(signal_pids(&[(own, started)], 0), 1);

    let mut child = spawn_group("sleep 60");
    let pgid = child.id() as i32;
    assert!(!signal_group(pgid, 1, libc::SIGKILL));
    assert!(!group_gone(&mut child));
    let started = started_ms(pgid).unwrap();
    assert!(signal_group(pgid, started, libc::SIGKILL));
    assert!(eventually(PATIENCE, || group_gone(&mut child)));
}

#[test]
fn daemon_admits_from_test_memory_and_shuts_down() {
    let dir = tempfile::tempdir().unwrap();
    let memory = dir.path().join("memory");
    std::fs::write(&memory, "zone=red\navailable_mb=1024\n").unwrap();
    let paths = Paths {
        home: dir.path().to_path_buf(),
        sock: dir.path().join("breatherd.sock"),
        db: dir.path().join("breatherd.db"),
        heavy: dir.path().join("heavy.toml"),
        sessions: dir.path().join("sessions"),
    };
    let sock = paths.sock.clone();
    let opts = DaemonOpts {
        test_memory: Some(memory.clone()),
        stop_grace: Duration::from_secs(1),
        ..DaemonOpts::default()
    };
    let handle = run_with(paths, opts).unwrap();
    thread::sleep(Duration::from_millis(1500));
    let mut c = enqueue(&sock);
    assert!(matches!(event(&mut c), RunEvent::Queued { .. }));
    std::fs::write(&memory, "zone=green\navailable_mb=16384\n").unwrap();
    assert_eq!(admitted(&mut c).1, AdmitReason::Fits);

    let mut waiting = enqueue(&sock);
    std::fs::write(&memory, "zone=red\navailable_mb=1024\n").unwrap();
    let t = Instant::now();
    handle.shutdown();
    // The hang this guards is forever: a shutdown that waits on its open streams.
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    // Both streams end: the waiting one and the admitted one.
    for stream in [&mut c, &mut waiting] {
        loop {
            match read_frame::<_, Response>(stream) {
                Ok(_) => continue,
                Err(e) => {
                    assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof, "{e}");
                    break;
                }
            }
        }
    }
    assert!(!sock.exists());
}
