#![cfg(target_os = "macos")]

mod common;

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use breather::client;
use breather_proto::{Request, Response};
use common::{Daemon, GREEN, RED, eventually};

fn breather(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_breather"));
    cmd.env("BREATHER_HOME", home);
    cmd
}

fn breather_out(home: &Path, args: &[&str]) -> Output {
    breather(home).args(args).output().unwrap()
}

/// `breather run` in the background with its stderr in a file, so a test can read it while it waits.
fn spawn_run(home: &Path, args: &[&str]) -> (Child, PathBuf) {
    let err = home.join("run-stderr");
    let child = breather(home)
        .arg("run")
        .args(args)
        .stdout(Stdio::null())
        .stderr(File::create(&err).unwrap())
        .spawn()
        .unwrap();
    (child, err)
}

fn text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn exit_within(child: &mut Child, within: Duration) -> Option<ExitStatus> {
    let mut status = None;
    eventually(within, || {
        status = child.try_wait().unwrap();
        status.is_some()
    });
    status
}

fn group_gone(pgid: i32) -> bool {
    // SAFETY: signal 0 only checks that the group exists.
    let rc = unsafe { libc::killpg(pgid, 0) };
    rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

fn no_running_job(home: &Path) -> bool {
    let out = String::from_utf8(breather_out(home, &["jobs"]).stdout).unwrap();
    out.starts_with("Running\n  none\n")
}

#[test]
fn passthrough_when_daemon_down() {
    let dir = tempfile::tempdir().unwrap();
    let start = Instant::now();
    let out = breather_out(dir.path(), &["run", "--", "/bin/sh", "-c", "exit 7"]);
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(out.status.code(), Some(7));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "breather: breatherd is not running; running without a slot\n"
    );
}

#[test]
fn runs_and_reports_summary() {
    let d = Daemon::start(GREEN);
    let out = breather_out(
        d.dir.path(),
        &["run", "--", "/bin/sh", "-c", "echo hi; exit 3"],
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hi\n");
    assert_eq!(out.status.code(), Some(3));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("breather: starting (memory available)\n"),
        "{err}"
    );
    assert!(err.contains("breather: done (exit 3)"), "{err}");
    assert!(err.lines().all(|l| l.starts_with("breather: ")), "{err}");
}

#[test]
fn job_id_reaches_the_command() {
    let d = Daemon::start(GREEN);
    let out = breather_out(
        d.dir.path(),
        &["run", "--", "/bin/sh", "-c", "echo \"$BREATHER_JOB_ID\""],
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n");
}

#[test]
fn waits_in_red_then_runs_on_green() {
    let d = Daemon::start(RED);
    let (mut child, err) = spawn_run(d.dir.path(), &["--", "/bin/sh", "-c", "exit 0"]);
    assert!(
        eventually(Duration::from_secs(2), || {
            let out = breather_out(d.dir.path(), &["jobs"]);
            String::from_utf8_lossy(&out.stdout).contains("Queued\n  #1 other")
        }),
        "{}",
        String::from_utf8_lossy(&breather_out(d.dir.path(), &["jobs"]).stdout)
    );
    let stderr = text(&err);
    assert!(stderr.contains("breather: queued #1"), "{stderr}");
    assert!(
        stderr.contains("breather: id 1: `breather allow 1`"),
        "{stderr}"
    );
    d.set_memory(GREEN);
    let status =
        exit_within(&mut child, Duration::from_secs(4)).expect("breather run still waiting");
    assert_eq!(status.code(), Some(0));
}

#[test]
fn stop_while_waiting_exits_143() {
    let d = Daemon::start(RED);
    let (mut child, err) = spawn_run(d.dir.path(), &["--", "/bin/sh", "-c", "exit 0"]);
    let id = d.waiting_id();
    let out = breather_out(d.dir.path(), &["stop", &id.to_string()]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("stopped {id}\n")
    );
    let status =
        exit_within(&mut child, Duration::from_secs(3)).expect("breather run still waiting");
    assert_eq!(status.code(), Some(143));
    assert!(
        text(&err).contains("breather: stopped by the user\n"),
        "{}",
        text(&err)
    );
}

#[test]
fn stop_and_allow_errors() {
    let d = Daemon::start(RED);
    let out = breather_out(d.dir.path(), &["allow", "99"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "breatherd: no job 99\n"
    );
    let out = breather_out(d.dir.path(), &["stop", "nope"]);
    assert_eq!(out.status.code(), Some(2));
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(
        breather_out(empty.path(), &["stop", "1"]).status.code(),
        Some(2)
    );
}

#[test]
fn allow_in_red() {
    let d = Daemon::start(RED);
    let (mut child, err) = spawn_run(d.dir.path(), &["--", "/bin/sh", "-c", "exit 0"]);
    let id = d.waiting_id();
    let out = breather_out(d.dir.path(), &["allow", &id.to_string()]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("allowed {id}\n")
    );
    let status =
        exit_within(&mut child, Duration::from_secs(3)).expect("breather run still waiting");
    assert_eq!(status.code(), Some(0));
    assert!(
        text(&err).contains("breather: starting (allowed by the user)\n"),
        "{}",
        text(&err)
    );
}

#[test]
fn max_wait_starts_anyway() {
    let d = Daemon::start(RED);
    let (mut child, err) = spawn_run(
        d.dir.path(),
        &["--max-wait", "1", "--", "/bin/sh", "-c", "exit 0"],
    );
    let status =
        exit_within(&mut child, Duration::from_secs(3)).expect("breather run still waiting");
    assert_eq!(status.code(), Some(0));
    assert!(
        text(&err).contains("breather: starting (no slot after 1 min, started anyway)\n"),
        "{}",
        text(&err)
    );
}

/// Starts a two-member group under `breather run` and returns it with the group id.
fn running_group(d: &Daemon) -> (Child, i32) {
    let pidfile = d.dir.path().join("pgid");
    let script = format!("echo $$ > {}; sleep 60 & sleep 60; wait", pidfile.display());
    let (child, _) = spawn_run(d.dir.path(), &["--", "/bin/sh", "-c", &script]);
    let mut pgid = 0;
    assert!(eventually(Duration::from_secs(4), || {
        pgid = text(&pidfile).trim().parse().unwrap_or(0);
        pgid > 0
    }));
    assert!(eventually(Duration::from_secs(2), || d.running_len() == 1));
    // The daemon verifies the child's start time after `Started`; give it that moment.
    thread::sleep(Duration::from_millis(300));
    (child, pgid)
}

#[test]
fn sigterm_to_breather_run_ends_child_group() {
    let d = Daemon::start(GREEN);
    let (mut child, pgid) = running_group(&d);
    // SAFETY: kill only sends a signal to the breather run child of this test.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    assert!(eventually(Duration::from_secs(2), || group_gone(pgid)));
    let status =
        exit_within(&mut child, Duration::from_secs(2)).expect("breather run still running");
    assert_eq!(status.code(), Some(143));
    assert!(eventually(Duration::from_secs(2), || no_running_job(
        d.dir.path()
    )));
}

#[test]
fn sigkill_to_breather_run_daemon_ends_job() {
    let d = Daemon::start(GREEN);
    let (mut child, pgid) = running_group(&d);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(eventually(Duration::from_secs(3), || group_gone(pgid)));
    assert!(eventually(Duration::from_secs(3), || no_running_job(
        d.dir.path()
    )));
}

#[test]
fn sigint_while_waiting_exits_130_and_leaves_the_queue() {
    let d = Daemon::start(RED);
    let (mut child, _) = spawn_run(d.dir.path(), &["--", "/bin/sh", "-c", "exit 0"]);
    d.waiting_id();
    // SAFETY: kill only sends a signal to the breather run child of this test.
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    let status =
        exit_within(&mut child, Duration::from_secs(2)).expect("breather run still waiting");
    assert_eq!(status.code(), Some(130));
    let sock = d.sock();
    assert!(eventually(Duration::from_secs(2), || matches!(
        client::request(&sock, &Request::Queue),
        Ok(Response::Queue(v)) if v.waiting.is_empty()
    )));
}

#[test]
fn daemon_gone_while_waiting_runs_anyway() {
    let mut d = Daemon::start(RED);
    let (mut child, err) = spawn_run(d.dir.path(), &["--", "/bin/sh", "-c", "exit 5"]);
    assert!(eventually(Duration::from_secs(3), || text(&err)
        .contains("breather: queued")));
    d.shutdown();
    let status =
        exit_within(&mut child, Duration::from_secs(12)).expect("breather run still waiting");
    assert_eq!(status.code(), Some(5));
    assert!(
        text(&err).contains("breather: lost breatherd; running without a slot\n"),
        "{}",
        text(&err)
    );
}

#[test]
fn busy_daemon_is_retried_then_skipped() {
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let listener = UnixListener::bind(dir.path().join("breatherd.sock")).unwrap();
    let tries = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&tries);
    thread::spawn(move || {
        // Every accept counts, failed ones too, so a lost attempt shows in the total.
        for conn in listener.incoming() {
            seen.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut conn) = conn {
                let _ = breather_proto::write_frame(&mut conn, &Response::Error("busy".into()));
            }
        }
    });
    let start = Instant::now();
    let out = breather_out(dir.path(), &["run", "--", "/bin/sh", "-c", "exit 4"]);
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "breather: breatherd is not running; running without a slot\n"
    );
    assert_eq!(tries.load(Ordering::SeqCst), 4);
}

#[test]
fn plain_run_passes_a_signal_exit_through() {
    let dir = tempfile::tempdir().unwrap();
    let out = breather_out(dir.path(), &["run", "--", "/bin/sh", "-c", "kill -TERM $$"]);
    assert_eq!(out.status.code(), Some(143));
}

#[test]
fn daemon_gone_while_running_keeps_the_command() {
    let mut d = Daemon::start(GREEN);
    let started = d.dir.path().join("started");
    let go = d.dir.path().join("go");
    // The command runs until the test lets it end, so the loss always lands while it runs.
    let script = format!(
        "touch {}; while [ ! -e {} ]; do sleep 0.05; done; exit 6",
        started.display(),
        go.display()
    );
    let (mut child, err) = spawn_run(d.dir.path(), &["--", "/bin/sh", "-c", &script]);
    assert!(eventually(Duration::from_secs(5), || started.exists()));
    d.shutdown();
    let lost = "breather: lost breatherd; the command keeps running\n";
    assert!(
        eventually(Duration::from_secs(3), || text(&err).contains(lost)),
        "{}",
        text(&err)
    );
    std::fs::write(&go, "").unwrap();
    let status =
        exit_within(&mut child, Duration::from_secs(3)).expect("breather run still running");
    assert_eq!(status.code(), Some(6));
    assert!(!text(&err).contains("breather: done"), "{}", text(&err));
}

/// A process leading a fresh pty's session, owning it as its controlling terminal.
struct Pty {
    master: File,
    out: Arc<Mutex<Vec<u8>>>,
}

impl Pty {
    /// `breather run` as the foreground job of a fresh pty, as a shell would start it.
    fn spawn(home: &Path, args: &[&str]) -> (Child, Pty) {
        let mut cmd = breather(home);
        cmd.arg("run").args(args);
        Pty::open(cmd)
    }

    /// An interactive job-control shell; `$Breather` names the breather binary.
    fn shell(home: &Path) -> (Child, Pty) {
        let mut cmd = Command::new("/bin/bash");
        cmd.args(["--norc", "--noprofile", "-i"])
            .env("BREATHER_HOME", home)
            .env("Breather", env!("CARGO_BIN_EXE_breather"))
            .env("PS1", "$ ")
            .env("BASH_SILENCE_DEPRECATION_WARNING", "1");
        Pty::open(cmd)
    }

    fn open(mut cmd: Command) -> (Child, Pty) {
        let (mut master, mut slave) = (0, 0);
        // SAFETY: openpty fills two fds; null name, termios and winsize are allowed.
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc, 0);
        // SAFETY: both fds were just opened and are owned here.
        let (master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
        cmd.stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave.try_clone().unwrap());
        // SAFETY: setsid and ioctl are async-signal-safe; stdin is the pty slave by now.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().unwrap();
        drop(slave);
        let out = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&out);
        let mut reader = master.try_clone().unwrap();
        thread::spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                sink.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });
        (child, Pty { master, out })
    }

    fn output(&self) -> String {
        String::from_utf8_lossy(&self.out.lock().unwrap()).into_owned()
    }

    /// The command printed `ready`: it runs, so it already owns the terminal (handed over
    /// before exec). A cold `breather` exec can take over 300 ms, so a fixed sleep raced it.
    fn wait_ready(&self) {
        self.wait_for("ready");
    }

    fn wait_for(&self, text: &str) {
        assert!(
            eventually(Duration::from_secs(5), || self.output().contains(text)),
            "no {text:?} in {}",
            self.output()
        );
    }

    fn write(&mut self, bytes: &[u8]) {
        self.master.write_all(bytes).unwrap();
    }
}

#[test]
fn command_reading_the_terminal_is_not_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let (mut child, mut pty) = Pty::spawn(
        dir.path(),
        &["--", "/bin/sh", "-c", "echo ready; read x; echo got $x"],
    );
    pty.wait_ready();
    pty.write(b"hello\n");
    let status = exit_within(&mut child, Duration::from_secs(3));
    assert!(eventually(Duration::from_secs(1), || pty
        .output()
        .contains("got hello")));
    assert_eq!(status.and_then(|s| s.code()), Some(0), "{}", pty.output());
}

#[test]
fn ctrl_c_on_the_terminal_ends_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let (mut child, mut pty) =
        Pty::spawn(dir.path(), &["--", "/bin/sh", "-c", "echo ready; read x"]);
    pty.wait_ready();
    pty.write(&[0x03]);
    let status = exit_within(&mut child, Duration::from_secs(3));
    if status.is_none() {
        let _ = child.kill();
    }
    assert_eq!(status.and_then(|s| s.code()), Some(130), "{}", pty.output());
}

/// A job-control shell in a pty, killed with the test so a failure leaves no stopped job.
struct Shell {
    child: Child,
    pty: Pty,
    pgid_file: PathBuf,
}

impl Shell {
    /// Starts `breather run -- /bin/sh -c <script>` from the shell and waits until it runs queued.
    /// Markers are split with `""` so the shell's echo of the typed line never matches them.
    fn run(d: &Daemon, script: &str) -> Shell {
        let (child, pty) = Pty::shell(d.dir.path());
        let pgid_file = d.dir.path().join("job-pgid");
        let mut sh = Shell {
            child,
            pty,
            pgid_file,
        };
        let script = format!("echo $$ > {}; {script}", sh.pgid_file.display());
        sh.line(&format!("\"$Breather\" run -- /bin/sh -c '{script}'"));
        sh.pty.wait_ready();
        assert!(eventually(Duration::from_secs(2), || d.running_len() == 1));
        sh
    }

    fn line(&mut self, text: &str) {
        self.pty.write(format!("{text}\n").as_bytes());
    }

    /// Ctrl-Z: the shell reports the job stopped and reads commands again.
    fn suspend(&mut self) {
        self.pty.write(&[0x1a]);
        self.pty.wait_for("Stopped");
        self.line("echo ba\"\"ck");
        self.pty.wait_for("back");
    }
}

impl Drop for Shell {
    /// On a failure the command may still be stopped: killing its group ends `breather run` too. A passed
    /// test saw it exit, so its group id may already belong to someone else.
    fn drop(&mut self) {
        if thread::panicking()
            && let Ok(pgid) = text(&self.pgid_file).trim().parse::<i32>()
        {
            // SAFETY: killpg only signals this test's own command group.
            unsafe { libc::killpg(pgid, libc::SIGKILL) };
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn ctrl_z_then_fg_hands_the_terminal_back() {
    let d = Daemon::start(GREEN);
    let go = d.dir.path().join("go");
    let passed = d.dir.path().join("passed");
    let mut sh = Shell::run(
        &d,
        &format!(
            "echo re\"\"ady; while [ ! -f {} ]; do sleep 0.05; done; touch {}; read x; echo got-$x",
            go.display(),
            passed.display()
        ),
    );
    sh.suspend();
    std::fs::write(&go, "").unwrap();
    thread::sleep(Duration::from_millis(500));
    assert!(!passed.exists(), "a stopped job ran on");
    assert_eq!(d.running_len(), 1, "the queue entry ended while stopped");
    sh.line("fg");
    assert!(eventually(Duration::from_secs(3), || passed.exists()));
    assert_eq!(d.running_len(), 1);
    // The command reads the terminal: without it back, the read would stop it again.
    sh.line("hello");
    sh.pty.wait_for("got-hello");
    assert!(eventually(Duration::from_secs(3), || d.running_len() == 0));
    sh.line("echo do\"\"ne-$?");
    sh.pty.wait_for("done-0");
}

#[test]
fn ctrl_z_then_bg_runs_on_in_the_background() {
    let d = Daemon::start(GREEN);
    let go = d.dir.path().join("go");
    let end = d.dir.path().join("end");
    let mut sh = Shell::run(
        &d,
        &format!(
            "echo re\"\"ady; while [ ! -f {} ]; do sleep 0.05; done; echo resu\"\"med; \
             while [ ! -f {} ]; do sleep 0.05; done; echo fin\"\"ished",
            go.display(),
            end.display()
        ),
    );
    sh.suspend();
    std::fs::write(&go, "").unwrap();
    thread::sleep(Duration::from_millis(500));
    assert!(!sh.pty.output().contains("resumed"), "a stopped job ran on");
    assert_eq!(d.running_len(), 1, "the queue entry ended while stopped");
    sh.line("bg");
    sh.pty.wait_for("resumed");
    assert_eq!(
        d.running_len(),
        1,
        "the queue entry ended in the background"
    );
    sh.line("echo ag\"\"ain");
    sh.pty.wait_for("again");
    std::fs::write(&end, "").unwrap();
    sh.pty.wait_for("finished");
    assert!(eventually(Duration::from_secs(3), || d.running_len() == 0));
    // The shell kept the terminal throughout; `wait` collects the job's exit code.
    sh.line("wait; echo do\"\"ne-$?");
    sh.pty.wait_for("done-0");
}
