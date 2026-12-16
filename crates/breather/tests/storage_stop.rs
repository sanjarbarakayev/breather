//! Stop during `breather storage remove`: SIGTERM ends the run with a report, long before the
//! SIGKILL breatherd sends 10 s later. Its own test binary: the cancel flag is process-wide.

use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn sigterm_ends_a_removal_with_its_report_within_the_grace() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap().join("home");
    let caches = home.join("Library/Caches");
    let paths: Vec<_> = (0..60)
        .map(|n| {
            let dir = caches.join(format!("app{n}"));
            std::fs::create_dir_all(dir.join("data")).unwrap();
            std::fs::write(dir.join("data/blob"), "x").unwrap();
            dir
        })
        .collect();
    let child = Command::new(env!("CARGO_BIN_EXE_breather"))
        .args(["storage", "remove", "--kind", "library-caches"])
        .args(&paths)
        .env("HOME", &home)
        .env("BREATHER_HOME", tmp.path().join("breatherd"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Every path takes two process listings and a du: 60 of them outlast this wait.
    std::thread::sleep(Duration::from_millis(1500));
    let sent = Instant::now();
    // SAFETY: signals our own child.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let out = child.wait_with_output().unwrap();
    assert!(
        sent.elapsed() < Duration::from_secs(5),
        "{:?}",
        sent.elapsed()
    );
    let text = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("the run was stopped"), "{text}");
    let left = paths.iter().filter(|p| p.exists()).count();
    assert!(left > 0, "every path went before the stop");
    assert!(
        text.lines()
            .filter(|l| l.starts_with("skipped app"))
            .count()
            >= left
    );
}

#[test]
fn a_cancelled_tool_is_killed_at_once() {
    use breather_storage::tools::{Tool, Tools};
    let tmp = tempfile::tempdir().unwrap();
    let du = tmp.path().join("du");
    std::fs::write(&du, "#!/bin/sh\nsleep 30\n").unwrap();
    std::fs::set_permissions(&du, std::fs::Permissions::from_mode(0o755)).unwrap();
    let tools = Tools::resolve_in(&[tmp.path().to_path_buf()]);
    breather::storage::stop::install();
    let started = Instant::now();
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(300));
        // SAFETY: raise only delivers a signal to this process.
        unsafe { libc::raise(libc::SIGTERM) };
    });
    let got = tools.run(Tool::Du, ["-sk", "/"], None, Duration::from_secs(60));
    assert!(got.is_err());
    assert!(breather::storage::stop::requested());
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}
