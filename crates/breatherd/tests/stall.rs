#![cfg(target_os = "macos")]

mod common;

use breather_storage::spawn::SpawnLocked;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use breather_proto::{
    AdmitReason, EnqueueMode, EnqueueReq, Job, QueueEntry, Request, Response, RunContext, RunEvent,
    read_frame, write_frame,
};
use breatherd::daemon::{DaemonHandle, DaemonOpts, run_with};
use breatherd::jobs::{Shell, Shells};
use breatherd::mac::signals::started_ms;
use breatherd::paths::Paths;
use breatherd::stall::Limits;
use common::{Kid, ask, outside_job};

/// Windows short enough for a test; the thresholds stay real, and `sleep` uses none of them.
const LIMITS: Limits = Limits {
    quiet_ms: 4_000,
    min_elapsed_ms: 4_000,
    no_history_elapsed_ms: 4_000,
    ..Limits::REAL
};
/// The daemon ignores output growth this long after a stall: `breather run`'s own line.
const ECHO: Duration = Duration::from_secs(10);
/// How often the job prints a progress line once it moves again.
const STEP_EVERY: Duration = Duration::from_millis(500);

struct Daemon {
    dir: tempfile::TempDir,
    sock: PathBuf,
    handle: Option<DaemonHandle>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            h.shutdown();
        }
    }
}

fn daemon(available_mb: u64) -> Daemon {
    let dir = tempfile::tempdir().unwrap();
    let memory = dir.path().join("memory");
    std::fs::write(
        &memory,
        format!("zone=green\navailable_mb={available_mb}\n"),
    )
    .unwrap();
    let paths = Paths {
        home: dir.path().to_path_buf(),
        sock: dir.path().join("breatherd.sock"),
        db: dir.path().join("breatherd.db"),
        heavy: dir.path().join("heavy.toml"),
        sessions: dir.path().join("sessions"),
    };
    let sock = paths.sock.clone();
    let opts = DaemonOpts {
        test_memory: Some(memory),
        stop_grace: Duration::from_secs(1),
        stall_limits: LIMITS,
        ..DaemonOpts::default()
    };
    let handle = run_with(paths, opts).unwrap();
    // The first sample, so admission has memory to go on.
    thread::sleep(Duration::from_millis(1500));
    Daemon {
        dir,
        sock,
        handle: Some(handle),
    }
}

fn enqueue(sock: &Path, line: &str, mode: EnqueueMode) -> UnixStream {
    let mut c = UnixStream::connect(sock).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let req = EnqueueReq {
        argv: vec!["/bin/sh".into(), "-c".into(), line.into()],
        cwd: "/".into(),
        session: Some("s1".into()),
        context: RunContext::Interactive,
        max_wait_ms: None,
        client_pid: std::process::id() as i32,
        mode,
        tool_use_id: (mode == EnqueueMode::Reserve).then(|| "toolu_1".into()),
    };
    write_frame(&mut c, &Request::Enqueue(req)).unwrap();
    c
}

/// Next event that is not a `Tick`; ticks keep coming, so the wait is bounded here.
fn event(c: &mut UnixStream) -> RunEvent {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "no event within 30 s");
        match read_frame::<_, Response>(c).unwrap() {
            Response::Event(RunEvent::Tick) => continue,
            Response::Event(e) => return e,
            other => panic!("unexpected {other:?}"),
        }
    }
}

fn admitted(c: &mut UnixStream) -> (u64, AdmitReason) {
    loop {
        match event(c) {
            RunEvent::Queued { .. } | RunEvent::Notices(_) => continue,
            RunEvent::Admitted { id, reason } => return (id, reason),
            other => panic!("expected Admitted, got {other:?}"),
        }
    }
}

/// `sh -c 'sleep 60'` with stdout and stderr both in `out`, as an agent's background command.
fn quiet_job(out: &Path) -> Kid {
    let file = File::create(out).unwrap();
    let child = Command::new("/bin/sh")
        .args(["-c", "sleep 60"])
        .stdout(file.try_clone().unwrap())
        .stderr(file)
        .locked_spawn()
        .unwrap();
    let kid = Kid(child);
    thread::sleep(Duration::from_millis(100));
    kid
}

fn append(out: &Path, text: &str) {
    let mut f = OpenOptions::new().append(true).open(out).unwrap();
    f.write_all(text.as_bytes()).unwrap();
}

/// Appends a progress line every `STEP_EVERY` until dropped, as a job that moves again keeps printing.
struct Progress {
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Progress {
    fn start(out: &Path) -> Progress {
        let stop = Arc::new(AtomicBool::new(false));
        let (flag, out) = (Arc::clone(&stop), out.to_path_buf());
        let thread = thread::spawn(move || {
            let mut n = 2;
            while !flag.load(Ordering::Relaxed) {
                append(&out, &format!("step {n}\n"));
                n += 1;
                thread::sleep(STEP_EVERY);
            }
        });
        Progress {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn running(sock: &Path, id: u64) -> QueueEntry {
    match ask(sock, &Request::Queue) {
        Response::Queue(v) => v.running.into_iter().find(|e| e.id == id).expect("running"),
        other => panic!("unexpected {other:?}"),
    }
}

fn notices(sock: &Path) -> Vec<String> {
    let req = Request::Notices {
        session: "s1".into(),
        tool_use_id: None,
    };
    match ask(sock, &req) {
        Response::Notices(n) => n,
        other => panic!("unexpected {other:?}"),
    }
}

fn notice_text(id: u64) -> String {
    format!(
        "breather: no progress for 10 min: sleep 60. Still running; stop the command or `breather stop {id}`."
    )
}

#[test]
fn breather_run_job_stalls_gives_its_slot_back_and_resumes() {
    // 1 GiB per job plus the 3 GiB reserve: room for one, not for both.
    let d = daemon(4608);
    let out = d.dir.path().join("out.log");
    let mut first = enqueue(&d.sock, "sleep 60", EnqueueMode::Run);
    let (id, reason) = admitted(&mut first);
    assert_eq!(reason, AdmitReason::Fits);
    let kid = quiet_job(&out);
    let started = Request::Started {
        id,
        child_pid: kid.pid(),
        child_started_ms: started_ms(kid.pid()).unwrap(),
    };
    write_frame(&mut first, &started).unwrap();

    let mut second = enqueue(&d.sock, "sleep 60", EnqueueMode::Run);
    assert!(matches!(event(&mut second), RunEvent::Queued { .. }));

    match event(&mut first) {
        RunEvent::Stalled { reason, .. } => assert_eq!(reason, "sleep 60"),
        other => panic!("expected Stalled, got {other:?}"),
    }
    let stalled_at = Instant::now();
    // What `breather run` prints lands in the watched file: not a sign of progress.
    append(&out, "breather: no progress for 10 min: sleep 60.\n");
    assert_eq!(admitted(&mut second).1, AdmitReason::Fits);
    assert_eq!(notices(&d.sock), vec![notice_text(id)]);
    thread::sleep(Duration::from_secs(5));
    assert!(running(&d.sock, id).stalled.is_some(), "still stalled");

    // Any growth that may be the echo is absorbed, so the job resumes on the first line read after the window.
    thread::sleep(ECHO.saturating_sub(stalled_at.elapsed()));
    let progress = Progress::start(&out);
    assert_eq!(event(&mut first), RunEvent::Resumed);
    drop(progress);
    assert_eq!(running(&d.sock, id).stalled, None);
    // The stall notice was already read, so the session hears the job moves again.
    assert_eq!(
        notices(&d.sock),
        vec!["breather: making progress again.".to_owned()]
    );
}

/// What the scanner does when the job `kid` runs in the reserved Bash call's shell `kid`.
fn attach(d: &Daemon, kid: &Kid) -> Option<u64> {
    let job = Job {
        kind: "gate".into(),
        ..outside_job(kid.pid(), kid.started())
    };
    let sh = Shell {
        pid: kid.pid(),
        started_ms: kid.started(),
        cwd: Some("/".into()),
    };
    let shells: Shells = [((job.pid, job.started_ms), sh)].into();
    let ctx = d.handle.as_ref().unwrap().ctx();
    let mut st = ctx.hub.lock();
    let (jobs, _) = breatherd::reserve::attach(&mut st, vec![job], &shells);
    jobs[0].queue_id
}

#[test]
fn reserved_job_stall_is_a_session_notice() {
    let d = daemon(16_384);
    let out = d.dir.path().join("out.log");
    let mut hook = enqueue(&d.sock, "pnpm gate", EnqueueMode::Reserve);
    let (id, _) = admitted(&mut hook);
    drop(hook);
    let kid = quiet_job(&out);
    assert_eq!(attach(&d, &kid), Some(id));

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut got = Vec::new();
    while got.is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(250));
        got = notices(&d.sock);
    }
    assert_eq!(got, vec![notice_text(id)]);
    assert!(running(&d.sock, id).stalled.is_some());
}
