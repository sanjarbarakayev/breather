#![cfg(target_os = "macos")]

use breather_storage::spawn::SpawnLocked;
use std::process::Command;
use std::time::{Duration, Instant};

use breather_proto::Pressure;
use std::collections::HashSet;

use breatherd::mac::{ProcReader, read_sample, snapshot, with_details};
use breatherd::zone::Rates;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

#[test]
fn read_sample_reports_sane_values() {
    let mut prev = None;
    let mut rates = Rates::default();
    let first = read_sample(&mut prev, &mut rates).unwrap();
    assert_eq!(first.cpu_p, 0.0);
    assert_eq!(first.cpu_e, 0.0);
    std::thread::sleep(Duration::from_secs(1));
    let s = read_sample(&mut prev, &mut rates).unwrap();
    assert!(s.swapin_rate.is_some_and(|r| r >= 0.0));
    assert!(s.decompression_rate.is_some_and(|r| r >= 0.0));

    assert!(s.mem_total > 0);
    assert!(s.mem_used <= s.mem_total);
    assert!(s.mem_available <= s.mem_total);
    assert_eq!(s.mem_used, s.mem_total - s.mem_available);
    assert!(s.mem_compressed <= s.mem_total);
    assert!((0.0..=100.0).contains(&s.cpu_p), "cpu_p {}", s.cpu_p);
    assert!((0.0..=100.0).contains(&s.cpu_e), "cpu_e {}", s.cpu_e);
    assert!(s.load1 >= 0.0);
    assert!(s.disk_free > 0);
    assert!(s.ts_ms > 0);
    assert!(matches!(
        s.pressure,
        Pressure::Normal | Pressure::Warn | Pressure::Critical
    ));
}

#[test]
fn snapshot_contains_self_with_argv() {
    let procs = snapshot(now_ms());
    let me = std::process::id() as i32;
    let own = procs.iter().find(|p| p.pid == me).expect("own pid listed");
    assert!(!own.argv.is_empty());
    assert!(own.cwd.is_some());
    assert!(own.footprint > 0);
    assert!(own.ppid > 0);
    assert!(!own.name.is_empty());
    assert!(own.started_ms > 0 && own.started_ms <= now_ms());
}

#[test]
fn snapshot_keeps_unreadable_system_processes() {
    let procs = snapshot(now_ms());
    let launchd = procs.iter().find(|p| p.pid == 1).expect("launchd listed");
    assert_eq!(launchd.name, "launchd");
    assert!(launchd.argv.is_empty());
    assert!(launchd.cwd.is_none());
    assert_eq!(launchd.footprint, 0);
}

#[test]
fn snapshot_survives_process_churn() {
    let start = Instant::now();
    let mut rounds = 0;
    for _ in 0..200 {
        let mut child = Command::new("sleep").arg("0").locked_spawn().unwrap();
        let _ = snapshot(now_ms());
        child.wait().unwrap();
        rounds += 1;
    }
    assert_eq!(rounds, 200);
    assert!(start.elapsed() < Duration::from_secs(20));
}

#[test]
fn reader_reads_details_only_when_asked() {
    let me = std::process::id() as i32;
    let mut reader = ProcReader::new();
    for _ in 0..2 {
        let procs = reader.list();
        let own = procs.iter().find(|p| p.pid == me).expect("own pid listed");
        assert!(!own.argv.is_empty());
        assert!(own.cwd.is_none());
        assert_eq!(own.footprint, 0);
    }
    let procs = with_details(reader.list(), &HashSet::from([me]));
    let own = procs.iter().find(|p| p.pid == me).unwrap();
    assert!(own.cwd.is_some());
    assert!(own.footprint > 0);
    let launchd = procs.iter().find(|p| p.pid == 1).expect("launchd listed");
    assert_eq!(launchd.name, "launchd");
    assert!(!launchd.has_tty);
    // Own tty state depends on how the test is run; reading it must simply work.
    let _ = own.has_tty;
}

/// Lists until `want` holds for the process's argv or the deadline passes.
fn wait_for_argv(
    reader: &mut ProcReader,
    pid: i32,
    deadline: Instant,
    want: impl Fn(&[String]) -> bool,
) -> Vec<String> {
    loop {
        // argv reads can fail for a moment right after spawn; the reader retries them.
        let argv = reader
            .list()
            .into_iter()
            .find(|p| p.pid == pid)
            .map(|p| p.argv)
            .unwrap_or_default();
        if want(&argv) || Instant::now() >= deadline {
            return argv;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn reader_sees_argv_change_on_exec() {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "/bin/sleep 0.5; exec /bin/sleep 5"])
        .locked_spawn()
        .unwrap();
    let pid = child.id() as i32;
    let mut reader = ProcReader::new();
    let deadline = Instant::now() + Duration::from_secs(4);
    let before = wait_for_argv(&mut reader, pid, deadline, |a| !a.is_empty());
    let after = wait_for_argv(&mut reader, pid, deadline, |a| {
        a.first().is_some_and(|a0| a0 != "/bin/sh")
    });
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        before.first().map(String::as_str),
        Some("/bin/sh"),
        "{before:?}"
    );
    assert_eq!(after, ["/bin/sleep", "5"]);
}
