#![cfg(target_os = "macos")]

mod common;

use breather_storage::spawn::SpawnLocked;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use breatherd::server::bind;
use breatherd::store::Store;
use common::{Kid, row};

/// The breatherd binary with its home, HOME and session dir all inside `dir`.
fn breatherd(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_breatherd"));
    cmd.env("HOME", dir)
        .env("BREATHER_HOME", dir.join("breatherd"))
        .env("BREATHER_CLAUDE_SESSIONS", dir.join("sessions"));
    cmd
}

fn db(dir: &Path) -> Store {
    std::fs::create_dir_all(dir.join("breatherd")).unwrap();
    Store::open(&dir.join("breatherd/breatherd.db")).unwrap()
}

fn stopped_kid_with_row(store: &Store) -> Kid {
    let kid = Kid::spawn("sleep", &["30"]);
    kid.signal(libc::SIGSTOP);
    // The daemon may hold the write lock for a moment; SQLite then answers busy.
    let t = Instant::now();
    while store
        .add_frozen(&[row(kid.pid(), kid.started(), kid.pid())])
        .is_err()
    {
        assert!(t.elapsed() < Duration::from_secs(15));
        thread::sleep(Duration::from_millis(20));
    }
    assert!(kid.stopped());
    kid
}

fn run(cmd: &mut Command) -> Output {
    cmd.locked_output().unwrap()
}

#[test]
fn resume_leftovers_once_releases_a_dead_daemons_rows() {
    let dir = tempfile::tempdir().unwrap();
    let store = db(dir.path());
    let kid = stopped_kid_with_row(&store);
    let out = run(breatherd(dir.path()).arg("--resume-leftovers"));
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "breatherd: resumed 1 processes left frozen\n"
    );
    assert!(!kid.stopped());
    assert!(store.frozen().unwrap().is_empty());
}

#[test]
fn resume_leftovers_once_without_a_db_does_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(breatherd(dir.path()).arg("--resume-leftovers"));
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(!dir.path().join("breatherd/breatherd.db").exists());
}

#[test]
fn resume_leftovers_once_refuses_while_a_daemon_serves() {
    let dir = tempfile::tempdir().unwrap();
    let store = db(dir.path());
    let _listener = bind(&dir.path().join("breatherd/breatherd.sock")).unwrap();
    let kid = stopped_kid_with_row(&store);
    let out = run(breatherd(dir.path()).arg("--resume-leftovers"));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("breatherd is running"));
    assert!(kid.stopped());
    assert_eq!(store.frozen().unwrap().len(), 1);
}

#[test]
fn sigterm_resumes_frozen_work_then_exits() {
    let dir = tempfile::tempdir().unwrap();
    let store = db(dir.path());
    let mut daemon = breatherd(dir.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .locked_spawn()
        .unwrap();
    let sock = dir.path().join("breatherd/breatherd.sock");
    let t = Instant::now();
    while !sock.exists() {
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "breatherd did not start"
        );
        thread::sleep(Duration::from_millis(20));
    }
    // A row the daemon has only in the store, like a freeze still in flight.
    let kid = stopped_kid_with_row(&store);
    // SAFETY: the daemon is this test's own child.
    assert_eq!(unsafe { libc::kill(daemon.id() as i32, libc::SIGTERM) }, 0);
    let t = Instant::now();
    let status = loop {
        if let Some(status) = daemon.try_wait().unwrap() {
            break status;
        }
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "breatherd did not exit"
        );
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(0));
    assert!(!kid.stopped());
    assert!(store.frozen().unwrap().is_empty());
}
