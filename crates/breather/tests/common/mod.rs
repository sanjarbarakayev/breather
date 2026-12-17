// Shared by run.rs and hook.rs; each uses a different subset.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use breather::client;
use breather_proto::{QueueView, Request, Response};
use breatherd::daemon::{DaemonHandle, DaemonOpts, run_with};
use breatherd::paths::Paths;

pub const GREEN: &str = "zone=green\navailable_mb=16384\n";
/// macOS assesses a new binary on its first run, for seconds on a busy machine: pay that
/// before a test times one.
pub fn warm_up() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::process::Command::new(env!("CARGO_BIN_EXE_breather"))
            .arg("--help")
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
    });
}

pub const RED: &str = "zone=red\navailable_mb=1024\n";

/// How long a poll waits for something that must happen. It only bounds a real hang: every job
/// these tests wait on outlives it, so nothing can pass by ending on its own.
pub const PATIENCE: Duration = Duration::from_secs(15);

/// An in-process breatherd in a temp home, its memory read from a file the test rewrites.
pub struct Daemon {
    pub dir: tempfile::TempDir,
    memory: PathBuf,
    handle: Option<DaemonHandle>,
}

impl Daemon {
    /// Built-in heavy rules.
    pub fn start(memory_text: &str) -> Self {
        Self::launch(memory_text, None, DaemonOpts::default().attach_within)
    }

    /// Own heavy rules, and serving only once the first sample is in.
    pub fn with_rules(memory_text: &str, rules: &str, attach_within: Duration) -> Self {
        let d = Self::launch(memory_text, Some(rules), attach_within);
        assert!(eventually(PATIENCE, || matches!(
            client::request(&d.sock(), &Request::Status),
            Ok(Response::Status {
                sample: Some(_),
                ..
            })
        )));
        d
    }

    fn launch(memory_text: &str, rules: Option<&str>, attach_within: Duration) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let memory = dir.path().join("memory");
        std::fs::write(&memory, memory_text).unwrap();
        if let Some(rules) = rules {
            std::fs::write(dir.path().join("heavy.toml"), rules).unwrap();
        }
        let paths = Paths {
            home: dir.path().to_path_buf(),
            sock: dir.path().join("breatherd.sock"),
            db: dir.path().join("breatherd.db"),
            heavy: dir.path().join("heavy.toml"),
            sessions: dir.path().join("sessions"),
        };
        let opts = DaemonOpts {
            test_memory: Some(memory.clone()),
            stop_grace: Duration::from_secs(1),
            attach_within,
            post_grace: Duration::from_millis(200),
            storage_bin: None,
            ..DaemonOpts::default()
        };
        let handle = Some(run_with(paths, opts).unwrap());
        Self {
            dir,
            memory,
            handle,
        }
    }

    pub fn home(&self) -> &Path {
        self.dir.path()
    }

    pub fn set_memory(&self, text: &str) {
        std::fs::write(&self.memory, text).unwrap();
    }

    pub fn sock(&self) -> PathBuf {
        self.dir.path().join("breatherd.sock")
    }

    pub fn shutdown(&mut self) {
        if let Some(h) = self.handle.take() {
            h.shutdown();
        }
    }

    pub fn queue(&self) -> QueueView {
        match client::request(&self.sock(), &Request::Queue) {
            Ok(Response::Queue(v)) => v,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Id of the only waiting queue entry, once there is one.
    pub fn waiting_id(&self) -> u64 {
        let mut id = None;
        assert!(eventually(PATIENCE, || {
            id = self.queue().waiting.first().map(|e| e.id);
            id.is_some()
        }));
        id.unwrap()
    }

    pub fn running_len(&self) -> usize {
        self.queue().running.len()
    }

    pub fn push_notice(&self, session: &str, text: &str) {
        let ctx = self.handle.as_ref().unwrap().ctx();
        ctx.hub
            .lock()
            .notices
            .push(session, breatherd::hub::now_ms(), text.to_owned());
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn eventually(within: Duration, mut ok: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    ok()
}
