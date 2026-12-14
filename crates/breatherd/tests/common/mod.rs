// Shared by the freeze test files; each uses a different subset.
#![allow(dead_code)]

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use breather_proto::{Job, Origin, Request, Response, read_frame, write_frame};
use breather_rules::HeavyRules;
use breatherd::hub::{Hub, Shared};
use breatherd::mac::signals::started_ms;
use breatherd::server::{Ctx, bind, serve};
use breatherd::state::State;
use breatherd::store::{FrozenPid, Store};

/// A test-owned child; killed and reaped on drop so no stopped process outlives the test.
pub struct Kid(pub Child);

impl Kid {
    pub fn spawn(program: &str, args: &[&str]) -> Self {
        let kid = Kid(Command::new(program).args(args).spawn().unwrap());
        // Wait until the exec has happened, so the start time is the final one.
        thread::sleep(Duration::from_millis(100));
        kid
    }

    pub fn pid(&self) -> i32 {
        self.0.id() as i32
    }

    pub fn started(&self) -> i64 {
        started_ms(self.pid()).unwrap()
    }

    pub fn stopped(&self) -> bool {
        let out = Command::new("ps")
            .args(["-o", "stat=", "-p", &self.pid().to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).contains('T')
    }

    pub fn signal(&self, sig: i32) {
        // SAFETY: the pid is this test's own unreaped child.
        assert_eq!(unsafe { libc::kill(self.pid(), sig) }, 0);
    }

    /// True once the child has exited, within `limit`.
    pub fn exits_within(&mut self, limit: Duration) -> bool {
        let t = Instant::now();
        while t.elapsed() < limit {
            if self.0.try_wait().unwrap().is_some() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }
}

impl Drop for Kid {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn row(pid: i32, started_ms: i64, root_pid: i32) -> FrozenPid {
    FrozenPid {
        pid,
        started_ms,
        root_pid,
        since_ms: 1,
    }
}

pub fn outside_job(pid: i32, started_ms: i64) -> Job {
    Job {
        pid,
        kind: "gate".into(),
        project: Some("breather".into()),
        cwd: "/".into(),
        argv: vec!["pnpm".into(), "gate".into()],
        origin: Origin::Claude,
        started_ms,
        footprint: 1 << 30,
        peak: 1 << 30,
        queue_id: None,
        session: Some("s1".into()),
        frozen: false,
        flagged: true,
    }
}

pub struct Server {
    pub dir: tempfile::TempDir,
    pub sock: PathBuf,
    pub hub: Shared,
    pub store: Arc<Store>,
    pub ctx: Arc<Ctx>,
}

pub fn start(stop_grace: Duration) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("breatherd.sock");
    let listener = bind(&sock).unwrap();
    let hub: Shared = Arc::new(Hub::new(State::new()));
    let store = Arc::new(Store::open(&dir.path().join("breatherd.db")).unwrap());
    let mut ctx = Ctx::new(
        Arc::clone(&hub),
        Arc::clone(&store),
        Arc::new(HeavyRules::builtin()),
        stop_grace,
    );
    ctx.logs = Some(dir.path().join("logs"));
    let ctx = Arc::new(ctx);
    let serving = Arc::clone(&ctx);
    thread::spawn(move || serve(listener, serving));
    Server {
        dir,
        sock,
        hub,
        store,
        ctx,
    }
}

pub fn ask(sock: &Path, req: &Request) -> Response {
    let mut c = UnixStream::connect(sock).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write_frame(&mut c, req).unwrap();
    read_frame(&mut c).unwrap()
}
