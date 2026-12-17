//! Stop during `breather storage remove`: SIGTERM ends the run with a report, long before the
//! SIGKILL breatherd sends 10 s later. Its own test binary: the cancel flag is process-wide.

use breather_storage::spawn::SpawnLocked;
use std::fs::File;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../testing/fake_script.rs"
));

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
            // Several paths are a bulk removal, which leaves folders touched in the last 14 days.
            let old = std::time::SystemTime::now() - Duration::from_secs(30 * 86_400);
            for p in [dir.join("data/blob"), dir.join("data"), dir.clone()] {
                File::open(p).unwrap().set_modified(old).unwrap();
            }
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
        .locked_spawn()
        .unwrap();
    // Stop once the run is under way: its handler is in place and most paths are still there.
    // Every path takes two process listings and a du, so the rest outlast the signal.
    let deadline = Instant::now() + Duration::from_secs(120);
    while paths.iter().all(|p| p.exists()) {
        assert!(Instant::now() < deadline, "the run removed nothing");
        std::thread::sleep(Duration::from_millis(10));
    }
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
    fake_script(&du, "sleep 30");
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
    // Far short of the tool's own 30 s.
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}
