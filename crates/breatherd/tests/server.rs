use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use breather_proto::storage::{Action, Report, RunKind, RunOrigin};
use breather_proto::{
    FinishedRun, Job, Origin, Pressure, ReasonMinutes, Request, Response, Sample, StorageVerb,
    Zone, ZoneReason, read_frame, write_frame,
};
use breather_rules::HeavyRules;
use breatherd::hub::Hub;
use breatherd::paths::Paths;
use breatherd::server::{ACCEPT_BACKOFF, Ctx, bind, serve, serve_conns};
use breatherd::state::State;
use breatherd::storage::Storage;
use breatherd::store::{SampleTable, Store};

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../testing/fake_script.rs"
));

fn sample(ts_ms: i64) -> Sample {
    Sample {
        ts_ms,
        mem_total: 16,
        mem_used: 8,
        mem_available: 8,
        mem_compressed: 1,
        swap_used: 0,
        pressure: Pressure::Normal,
        cpu_p: 1.0,
        cpu_e: 1.0,
        load1: 1.0,
        disk_free: 100,
        swapin_rate: None,
        decompression_rate: None,
        swapin_avg: None,
        zone_reasons: Vec::new(),
        zone: Zone::Green,
    }
}

fn job() -> Job {
    Job {
        pid: 7,
        kind: "tsc".into(),
        project: Some("breather".into()),
        cwd: "/x".into(),
        argv: vec!["tsc".into()],
        origin: Origin::Terminal,
        started_ms: 1,
        footprint: 5,
        peak: 6,
        queue_id: None,
        session: None,
        frozen: false,
        flagged: false,
    }
}

fn run() -> FinishedRun {
    FinishedRun {
        kind: "tsc".into(),
        project: Some("breather".into()),
        origin: Origin::Terminal,
        argv: vec!["tsc".into()],
        cwd: "/x".into(),
        started_ms: 1,
        ended_ms: 2,
        peak: 6,
        session: None,
        queued: None,
    }
}

fn sock_in(dir: &tempfile::TempDir) -> PathBuf {
    // BREATHER_HOME is process-global, so build Paths directly from the dir instead of mutating env.
    Paths {
        home: dir.path().to_path_buf(),
        sock: dir.path().join("breatherd.sock"),
        db: dir.path().join("breatherd.db"),
        heavy: dir.path().join("heavy.toml"),
        sessions: dir.path().join("sessions"),
    }
    .sock
}

fn ctx(st: State, store: Store) -> Arc<Ctx> {
    Arc::new(Ctx::new(
        Arc::new(Hub::new(st)),
        Arc::new(store),
        Arc::new(HeavyRules::builtin()),
        Duration::from_secs(10),
    ))
}

fn start(dir: &tempfile::TempDir, with_sample: bool) -> PathBuf {
    start_with(dir, with_sample, |_| {})
}

fn start_with(dir: &tempfile::TempDir, with_sample: bool, seed: impl FnOnce(&Store)) -> PathBuf {
    let sock = sock_in(dir);
    let listener = bind(&sock).unwrap();
    let mut st = State::new();
    if with_sample {
        st.ring.push(sample(42));
        st.ring.push(sample(43));
    }
    st.jobs.push(job());
    let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
    seed(&store);
    thread::spawn(move || serve(listener, ctx(st, store)));
    sock
}

fn ask(sock: &PathBuf, req: &Request) -> Response {
    let mut c = UnixStream::connect(sock).unwrap();
    write_frame(&mut c, req).unwrap();
    read_frame(&mut c).unwrap()
}

#[test]
fn stale_socket_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let sock = sock_in(&dir);
    std::fs::write(&sock, b"junk").unwrap();
    assert!(bind(&sock).is_ok());
}

#[test]
fn live_socket_refused() {
    let dir = tempfile::tempdir().unwrap();
    let sock = sock_in(&dir);
    let _first = bind(&sock).unwrap();
    let err = bind(&sock).unwrap_err();
    assert!(err.to_string().contains("already running"), "{err}");
}

#[test]
fn status_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start(&dir, true);
    match ask(&sock, &Request::Status) {
        Response::Status {
            sample: s, jobs, ..
        } => {
            assert_eq!(s, Some(sample(43)));
            assert_eq!(jobs, vec![job()]);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn bad_client_does_not_kill_server() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start(&dir, true);
    {
        let mut bad = UnixStream::connect(&sock).unwrap();
        bad.write_all(&[0xff, 0xff, 0xff, 0xff]).unwrap();
    }
    assert!(matches!(
        ask(&sock, &Request::Status),
        Response::Status { .. }
    ));
}

#[test]
fn samples_filter_is_exclusive() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start(&dir, true);
    assert_eq!(
        ask(&sock, &Request::Samples { since_ms: 42 }),
        Response::Samples(vec![sample(43)])
    );
    assert_eq!(
        ask(&sock, &Request::Samples { since_ms: 0 }),
        Response::Samples(vec![sample(42), sample(43)])
    );
}

#[test]
fn jobs_and_costs_come_from_state_and_store() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start_with(&dir, false, |s| s.insert_run(&run()).unwrap());
    assert_eq!(
        ask(&sock, &Request::Jobs),
        Response::Jobs {
            running: vec![job()],
            recent: vec![run()],
        }
    );
    match ask(&sock, &Request::Costs) {
        Response::Costs(rows) => assert!(rows.iter().all(|r| r.kind == "tsc")),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn runs_limit_clamped() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start_with(&dir, false, |s| {
        for i in 0..60 {
            s.insert_run(&FinishedRun {
                ended_ms: i,
                ..run()
            })
            .unwrap();
        }
    });
    let count = |limit| match ask(
        &sock,
        &Request::Runs {
            kind: "tsc".into(),
            project: Some("breather".into()),
            limit,
        },
    ) {
        Response::Runs(rows) => rows,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(count(0).len(), 1);
    assert_eq!(count(500).len(), 50);
    assert_eq!(count(5).first().map(|r| r.ended_ms), Some(59));
}

fn report(finished_ms: i64) -> Report {
    Report {
        kind: RunKind::Clean,
        started_ms: finished_ms - 1,
        finished_ms,
        free_before: Some(1),
        free_after: Some(2),
        steps: vec![],
        worktrees: vec![],
        categories: vec![],
        log: vec![],
    }
}

#[test]
fn storage_write_then_report() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start(&dir, false);
    assert_eq!(
        ask(&sock, &Request::StorageReport),
        Response::StorageReport(None)
    );
    for at in [10, 30, 20] {
        assert!(matches!(
            ask(&sock, &Request::StorageWrite(report(at))),
            Response::Done(_)
        ));
    }
    assert_eq!(
        ask(&sock, &Request::StorageReport),
        Response::StorageReport(Some(report(30)))
    );
}

#[test]
fn storage_log_newest_first_and_clamped() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start_with(&dir, false, |s| {
        for i in 1..=60 {
            s.insert_storage_report(&report(i), RunOrigin::Auto)
                .unwrap();
        }
    });
    let log = |limit| match ask(&sock, &Request::StorageLog { limit }) {
        Response::StorageLog(rows) => rows,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(log(0).len(), 1);
    assert_eq!(log(500).len(), 20);
    let ends: Vec<i64> = log(3).iter().map(|r| r.finished_ms).collect();
    assert_eq!(ends, vec![60, 59, 58]);
}

#[test]
fn zones_request_reads_one_minute_rows() {
    let dir = tempfile::tempdir().unwrap();
    let now = breatherd::hub::now_ms();
    let sock = start_with(&dir, false, |s| {
        let red = Sample {
            zone: Zone::Red,
            zone_reasons: vec![ZoneReason::Swapins],
            ..sample(now - 120_000)
        };
        s.insert_sample(SampleTable::OneMinute, &red).unwrap();
        s.insert_sample(SampleTable::OneMinute, &sample(now - 60_000))
            .unwrap();
    });
    // Two days, summed: the rows may straddle local midnight.
    match ask(&sock, &Request::Zones { days: 2 }) {
        Response::Zones(days) => {
            assert_eq!(days.iter().map(|d| d.red_min).sum::<u32>(), 1);
            assert_eq!(days.iter().map(|d| d.green_min).sum::<u32>(), 1);
            let reasons: Vec<ReasonMinutes> =
                days.iter().flat_map(|d| d.red_reasons.clone()).collect();
            assert_eq!(
                reasons,
                vec![ReasonMinutes {
                    reason: ZoneReason::Swapins,
                    minutes: 1
                }]
            );
        }
        other => panic!("unexpected {other:?}"),
    }
}

fn fake_breather(dir: &tempfile::TempDir, body: &str) -> PathBuf {
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let breather = bin.join("breather");
    fake_script(&breather, body);
    bin
}

#[test]
fn storage_run_spawns_one_at_a_time() {
    let dir = tempfile::tempdir().unwrap();
    let calls = dir.path().join("calls");
    let bin = fake_breather(
        &dir,
        &format!("echo \"$9\" >> '{}'\nsleep 1", calls.display()),
    );
    let sock = sock_in(&dir);
    let listener = bind(&sock).unwrap();
    let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
    let log = dir.path().join("logs/storage.log");
    let storage = Storage::on(bin, log.clone(), &store);
    let mut c = Ctx::new(
        Arc::new(Hub::new(State::new())),
        Arc::new(store),
        Arc::new(HeavyRules::builtin()),
        Duration::from_secs(10),
    );
    c.storage = storage;
    let c = Arc::new(c);
    let served = Arc::clone(&c);
    thread::spawn(move || serve(listener, served));
    let run = |verb| ask(&sock, &Request::StorageRun { verb });

    // A real clean waits until the user has reviewed a dry run.
    let early = run(StorageVerb::Clean);
    assert!(
        matches!(&early, Response::Error(m) if m.contains("breather storage reviewed")),
        "{early:?}"
    );
    let at = store_dry_run(&sock, 1000, &[]);
    review(&sock, Some(true), Some(at)).unwrap();
    assert!(matches!(run(StorageVerb::Clean), Response::Done(_)));
    let second = run(StorageVerb::Scan);
    assert!(
        matches!(&second, Response::Error(m) if m.contains("already")),
        "{second:?}"
    );
    let relative = run(StorageVerb::Act {
        path: "w".into(),
        action: Action::Delete,
    });
    assert!(matches!(relative, Response::Error(_)), "{relative:?}");

    // Its report arrives while the process still lives: the slot stays taken.
    let done = report(breatherd::hub::now_ms());
    assert!(matches!(
        ask(&sock, &Request::StorageWrite(done)),
        Response::Done(_)
    ));
    let overlap = run(StorageVerb::Scan);
    assert!(
        matches!(&overlap, Response::Error(m) if m.contains("already")),
        "{overlap:?}"
    );
    // Once the child exits, the next run is accepted.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !matches!(run(StorageVerb::Scan), Response::Done(_)) {
        assert!(std::time::Instant::now() < deadline, "slot never freed");
        thread::sleep(Duration::from_millis(100));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    // Both children start detached, so their lines may land in either order.
    let seen = || {
        let text = std::fs::read_to_string(&calls).unwrap_or_default();
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        lines.sort();
        lines
    };
    while seen() != ["clean", "scan"] {
        assert!(
            std::time::Instant::now() < deadline,
            "fake breather never ran: {:?}",
            std::fs::read_to_string(&calls)
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert!(log.exists());

    // The clean's time survives a restart, so the 6 h spacing holds.
    let reopened = Storage::on(
        dir.path().join("bin"),
        log,
        &Store::open(&dir.path().join("breatherd.db")).unwrap(),
    );
    assert!(reopened.trigger().last_clean_ms.is_some());
}

#[test]
fn storage_now_names_the_spawned_run() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fake_breather(&dir, "sleep 1");
    let sock = sock_in(&dir);
    let listener = bind(&sock).unwrap();
    let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
    let storage = Storage::on(bin, dir.path().join("logs/storage.log"), &store);
    let mut c = Ctx::new(
        Arc::new(Hub::new(State::new())),
        Arc::new(store),
        Arc::new(HeavyRules::builtin()),
        Duration::from_secs(10),
    );
    c.storage = storage;
    let c = Arc::new(c);
    thread::spawn(move || serve(listener, c));

    assert_eq!(ask(&sock, &Request::StorageNow), Response::StorageNow(None));
    let started = breatherd::hub::now_ms();
    assert!(matches!(
        ask(
            &sock,
            &Request::StorageRun {
                verb: StorageVerb::Scan
            }
        ),
        Response::Done(_)
    ));
    match ask(&sock, &Request::StorageNow) {
        Response::StorageNow(Some(now)) => {
            assert_eq!(now.verb, StorageVerb::Scan);
            assert!(now.since_ms >= started);
            // The fake breather never enqueues, so there is no queue entry to stop yet.
            assert_eq!(now.queue_id, None);
            assert_eq!(now.state, breather_proto::StorageRunState::Starting);
        }
        other => panic!("{other:?}"),
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while ask(&sock, &Request::StorageNow) != Response::StorageNow(None) {
        assert!(std::time::Instant::now() < deadline, "run never ended");
        thread::sleep(Duration::from_millis(100));
    }
}

fn storage_ctx(dir: &tempfile::TempDir, breather_body: &str) -> (PathBuf, Arc<Ctx>) {
    let bin = fake_breather(dir, breather_body);
    let sock = sock_in(dir);
    let listener = bind(&sock).unwrap();
    let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
    let storage = Storage::on(bin, dir.path().join("logs/storage.log"), &store);
    let mut c = Ctx::new(
        Arc::new(Hub::new(State::new())),
        Arc::new(store),
        Arc::new(HeavyRules::builtin()),
        Duration::from_secs(10),
    );
    c.storage = storage;
    let c = Arc::new(c);
    let served = Arc::clone(&c);
    thread::spawn(move || serve(listener, served));
    (sock, c)
}

fn waiting_job(c: &Ctx, kind: &str) -> u64 {
    c.hub.lock().queue.enqueue(
        breatherd::hub::now_ms(),
        breatherd::queue::NewJob {
            kind: kind.into(),
            project: None,
            command: format!("{kind} job"),
            argv: vec![],
            cwd: "/".into(),
            session: None,
            context: breather_proto::RunContext::Headless,
            release: false,
            cost: 1 << 40,
            max_wait_ms: None,
        },
    )
}

#[test]
fn storage_stop_after_a_restart_never_stops_another_job() {
    let dir = tempfile::tempdir().unwrap();
    // A fresh breatherd: no storage run, and an unrelated job got the id the app still holds.
    let (sock, c) = storage_ctx(&dir, "sleep 1");
    let other = waiting_job(&c, "build");
    let resp = ask(&sock, &Request::StorageStop);
    assert!(
        matches!(&resp, Response::Error(m) if m.contains("no storage run")),
        "{resp:?}"
    );
    assert!(
        c.hub.lock().queue.entry(other).is_some(),
        "another job was stopped"
    );
}

#[test]
fn storage_stop_takes_out_only_the_current_run() {
    let dir = tempfile::tempdir().unwrap();
    let (sock, c) = storage_ctx(&dir, "sleep 3");
    assert!(matches!(
        ask(
            &sock,
            &Request::StorageRun {
                verb: StorageVerb::Scan
            }
        ),
        Response::Done(_)
    ));
    let pid = c
        .storage
        .current(breatherd::hub::now_ms())
        .and_then(|cur| cur.pid)
        .expect("a spawned child");
    let other = waiting_job(&c, "build");
    let ours = waiting_job(&c, "storage");
    c.hub.lock().queue.set_client(ours, pid);

    let resp = ask(&sock, &Request::StorageStop);
    assert!(matches!(resp, Response::Done(_)), "{resp:?}");
    let st = c.hub.lock();
    assert!(
        st.queue.entry(ours).is_none(),
        "the storage run is still queued"
    );
    assert!(st.queue.entry(other).is_some(), "another job was stopped");
}

#[test]
fn storage_write_rejects_impossible_times() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start(&dir, false);
    let now = breatherd::hub::now_ms();
    let future = report(now + 10 * 60_000);
    let mut backwards = report(now);
    backwards.started_ms = now + 5;
    for bad in [future, backwards] {
        let resp = ask(&sock, &Request::StorageWrite(bad));
        assert!(matches!(resp, Response::Error(_)), "{resp:?}");
    }
    assert_eq!(
        ask(&sock, &Request::StorageReport),
        Response::StorageReport(None)
    );
    assert!(matches!(
        ask(&sock, &Request::StorageWrite(report(now + 30_000))),
        Response::Done(_)
    ));
}

#[test]
fn storage_run_refused_when_runs_are_off() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start(&dir, false);
    let resp = ask(
        &sock,
        &Request::StorageRun {
            verb: StorageVerb::Scan,
        },
    );
    assert!(
        matches!(&resp, Response::Error(m) if m.contains("storage runs are off")),
        "{resp:?}"
    );
}

#[test]
fn bad_frame_gets_an_error_before_close() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start(&dir, false);
    let mut bad = UnixStream::connect(&sock).unwrap();
    bad.write_all(&[0xff, 0xff, 0xff, 0xff]).unwrap();
    let resp: Response = read_frame(&mut bad).unwrap();
    assert!(matches!(resp, Response::Error(_)));
    let mut rest = Vec::new();
    bad.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty());
}

#[test]
fn stalled_client_does_not_block_others() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start(&dir, true);
    let _stalled = UnixStream::connect(&sock).unwrap();
    assert!(matches!(
        ask(&sock, &Request::Status),
        Response::Status { .. }
    ));
}

#[test]
fn existing_dir_is_tightened_to_0700() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let sock = sock_in(&dir);
    let _l = bind(&sock).unwrap();
    let mode = std::fs::metadata(dir.path()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    assert!(sock.exists());
}

#[test]
fn accept_errors_back_off() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
    let errors = (0..3).map(|_| Err(std::io::Error::other("too many open files")));
    let start = std::time::Instant::now();
    serve_conns(errors, ctx(State::new(), store));
    assert!(
        start.elapsed() >= ACCEPT_BACKOFF * 3,
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn request_over_the_cap_is_told_busy() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start(&dir, true);
    // A connection keeps its request slot while it stays open.
    let held: Vec<UnixStream> = (0..16)
        .map(|_| {
            let mut c = UnixStream::connect(&sock).unwrap();
            write_frame(&mut c, &Request::Status).unwrap();
            assert!(matches!(
                read_frame::<_, Response>(&mut c).unwrap(),
                Response::Status { .. }
            ));
            c
        })
        .collect();
    assert_eq!(ask(&sock, &Request::Status), Response::Error("busy".into()));
    drop(held);
}

/// Stores a dry run that listed these paths, finished `age_ms` ago; returns its time.
fn store_dry_run(sock: &PathBuf, age_ms: i64, paths: &[&str]) -> i64 {
    use breather_proto::storage::{Report, RunKind, Skip, StepKind, StepResult, Unit};
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
        - age_ms;
    let report = Report {
        kind: RunKind::DryRun,
        started_ms: at - 1,
        finished_ms: at,
        free_before: None,
        free_after: None,
        steps: vec![StepResult {
            kind: StepKind::RustTrim,
            freed_measured: None,
            detail: String::new(),
            skipped: Some(Skip::DryRun),
            paths: paths.iter().map(|p| (*p).into()).collect(),
            entry: None,
            units: paths.iter().map(|p| unit(p)).collect::<Vec<Unit>>(),
        }],
        worktrees: vec![],
        categories: vec![],
        log: vec![],
    };
    ask(sock, &Request::StorageWrite(report));
    at
}

fn unit(path: &str) -> breather_proto::storage::Unit {
    breather_proto::storage::Unit {
        path: path.into(),
        dev: 1,
        ino: path.len() as u64,
    }
}

/// `(reviewed, approved paths, pending dry run)`, or the daemon's refusal.
type Reviewed = Result<(bool, Vec<String>, Option<i64>), String>;

fn review(sock: &PathBuf, reviewed: Option<bool>, dry_run_ms: Option<i64>) -> Reviewed {
    let req = Request::StorageReviewed {
        reviewed,
        dry_run_ms,
    };
    match ask(sock, &req) {
        Response::StorageReviewed {
            reviewed,
            approved,
            pending,
        } => Ok((
            reviewed,
            approved.into_iter().map(|u| u.path).collect(),
            pending.map(|p| p.dry_run_ms),
        )),
        Response::Error(e) => Err(e),
        other => panic!("{other:?}"),
    }
}

#[test]
fn storage_reviewed_needs_a_named_recent_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start(&dir, false);
    let off = Ok((false, vec![], None));
    assert_eq!(review(&sock, None, None), off);
    assert!(review(&sock, Some(true), None).is_err());

    let week = 7 * 86_400_000;
    let old = store_dry_run(&sock, week + 60_000, &["/r/a"]);
    assert!(review(&sock, Some(true), Some(old)).is_err(), "too old");
    assert_eq!(review(&sock, None, None), off);

    let at = store_dry_run(&sock, 1000, &["/r/a"]);
    assert_eq!(review(&sock, None, None), Ok((false, vec![], Some(at))));
    assert!(
        review(&sock, Some(true), Some(at - 1)).is_err(),
        "not the one read"
    );
    assert_eq!(
        review(&sock, Some(true), Some(at)),
        Ok((true, vec!["/r/a".into()], Some(at)))
    );
}

#[test]
fn an_approval_is_the_units_of_the_dry_run_that_was_read() {
    let dir = tempfile::tempdir().unwrap();
    let sock = start(&dir, false);
    let first = store_dry_run(&sock, 5000, &["/r/a", "/r/b"]);
    review(&sock, Some(true), Some(first)).unwrap();

    // A later dry run changes nothing until it is read and confirmed.
    let second = store_dry_run(&sock, 1000, &["/r/c"]);
    let (_, approved, pending) = review(&sock, None, None).unwrap();
    assert_eq!(
        (approved, pending),
        (vec!["/r/a".into(), "/r/b".into()], Some(second))
    );
    // The one read earlier is no longer the newest: it cannot be confirmed again.
    assert!(review(&sock, Some(true), Some(first)).is_err());
    let (_, approved, _) = review(&sock, Some(true), Some(second)).unwrap();
    assert_eq!(approved, ["/r/c"]);

    // One that lists nothing keeps what was approved.
    let empty = store_dry_run(&sock, 10, &[]);
    let (_, approved, _) = review(&sock, Some(true), Some(empty)).unwrap();
    assert_eq!(approved, ["/r/c"]);

    let (reviewed, approved, _) = review(&sock, Some(false), None).unwrap();
    assert!(!reviewed && approved.is_empty());
}
