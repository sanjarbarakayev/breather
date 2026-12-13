//! The one storage run breatherd may have: started by the trigger or `StorageRun`, reaped from the
//! minute loop.

use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use breather_proto::storage::Report;
use breather_proto::{StorageVerb, Zone};

use super::now::Current;
use super::{
    LAST_CLEAN_SETTING, LAST_DAILY_SETTING, LocalTime, StorageTrigger, auto_enabled, local_time,
    reviewed, spawn_run,
};
use crate::store::Store;

/// breatherd's storage runs: the trigger and the one spawned child. Off (no bin dir) in tests and
/// in-process daemons, so nothing is ever spawned there.
pub struct Storage {
    bin_dir: Option<PathBuf>,
    log: PathBuf,
    inner: Mutex<Inner>,
}

/// Between SIGTERM and SIGKILL when a run past its timeout is stopped.
const KILL_AFTER: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Inner {
    trigger: StorageTrigger,
    child: Option<Child>,
    /// A timed-out child is being stopped outside the lock; the slot stays taken.
    stopping: bool,
}

impl Inner {
    /// A live child holds the slot whatever reports say; without one (after a restart) the
    /// trigger's own flag and its 2 h timeout decide.
    fn busy(&self, now_ms: i64) -> bool {
        self.child.is_some() || self.stopping || self.trigger.is_running(now_ms)
    }
}

impl Storage {
    pub fn off() -> Self {
        Self {
            bin_dir: None,
            log: PathBuf::new(),
            inner: Mutex::default(),
        }
    }

    /// The spacing survives a restart: the last clean and daily day are kept as settings.
    pub fn on(bin_dir: PathBuf, log: PathBuf, store: &Store) -> Self {
        let read = |key| {
            store
                .setting(key)
                .ok()
                .flatten()
                .and_then(|v| v.parse::<i64>().ok())
        };
        let trigger = StorageTrigger {
            last_clean_ms: read(LAST_CLEAN_SETTING),
            last_daily_day: read(LAST_DAILY_SETTING),
            ..StorageTrigger::default()
        };
        Self {
            bin_dir: Some(bin_dir),
            log,
            inner: Mutex::new(Inner {
                trigger,
                child: None,
                stopping: false,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn trigger(&self) -> StorageTrigger {
        self.lock().trigger.clone()
    }

    /// Reaps a finished child and starts a run if one is due, automatic runs are on and a
    /// dry run has been reviewed (an automatic run is a real clean).
    /// Called from an existing loop.
    pub fn tick(
        &self,
        store: &Store,
        now_ms: i64,
        free_bytes: u64,
        zone: Zone,
    ) -> Result<Option<StorageVerb>> {
        let Some(bin_dir) = &self.bin_dir else {
            return Ok(None);
        };
        self.stop_if_timed_out(now_ms);
        let mut inner = self.lock();
        reap(&mut inner);
        if inner.busy(now_ms) || !auto_enabled(store) || !reviewed(store) {
            return Ok(None);
        }
        let local = local_time(now_ms);
        let Some(verb) = inner.trigger.due(now_ms, local, free_bytes, zone) else {
            return Ok(None);
        };
        if let Err(e) = self.start(&mut inner, bin_dir, store, now_ms, local, &verb) {
            inner.trigger.spawn_failed(now_ms);
            return Err(e);
        }
        Ok(Some(verb))
    }

    /// A child past `RUN_TIMEOUT_MS` is stopped: TERM to its group, KILL after 10 s, reaped.
    /// The waiting happens outside the lock so requests are answered meanwhile.
    fn stop_if_timed_out(&self, now_ms: i64) {
        let child = {
            let mut inner = self.lock();
            reap(&mut inner);
            if inner.child.is_none() || inner.trigger.is_running(now_ms) {
                return;
            }
            inner.stopping = true;
            inner.child.take()
        };
        if let Some(child) = child {
            stop_group(child);
        }
        let mut inner = self.lock();
        inner.stopping = false;
        inner.trigger.exited();
    }

    /// `StorageRun`: refused while a run is queued or running.
    pub fn request(&self, store: &Store, now_ms: i64, verb: &StorageVerb) -> Result<(), String> {
        let Some(bin_dir) = &self.bin_dir else {
            return Err("storage runs are off in this daemon".into());
        };
        if let StorageVerb::Act { path, .. } = verb
            && !Path::new(path).is_absolute()
        {
            return Err(format!("not an absolute path: {path}"));
        }
        let mut inner = self.lock();
        reap(&mut inner);
        if inner.busy(now_ms) {
            return Err("a storage run is already queued or running".into());
        }
        self.start(&mut inner, bin_dir, store, now_ms, local_time(now_ms), verb)
            .map_err(|e| format!("{e:#}"))
    }

    /// The run queued or running now; `None` when the slot is free.
    pub fn current(&self, now_ms: i64) -> Option<Current> {
        let mut inner = self.lock();
        reap(&mut inner);
        if !inner.busy(now_ms) {
            return None;
        }
        let t = &inner.trigger;
        Some(Current {
            verb: t.running.clone()?,
            since_ms: t.running_since_ms?,
            pid: inner
                .child
                .as_ref()
                .and_then(|c| i32::try_from(c.id()).ok()),
        })
    }

    /// `StorageWrite`: the run's report frees the slot, unless breatherd still holds its live child
    /// (the report comes before `breather run` exits); reaping frees it then.
    pub fn wrote(&self, report: &Report) {
        let mut inner = self.lock();
        reap(&mut inner);
        if inner.child.is_none() && !inner.stopping {
            inner.trigger.finished(report);
        }
    }

    fn start(
        &self,
        inner: &mut Inner,
        bin_dir: &Path,
        store: &Store,
        now_ms: i64,
        local: LocalTime,
        verb: &StorageVerb,
    ) -> Result<()> {
        let child = spawn_run(bin_dir, verb, &self.log)?;
        inner.child = Some(child);
        inner.trigger.started(now_ms, local, verb);
        // The run is started either way; a lost mark only shortens the spacing after a restart.
        let marks = [
            (LAST_CLEAN_SETTING, inner.trigger.last_clean_ms),
            (LAST_DAILY_SETTING, inner.trigger.last_daily_day),
        ];
        for (key, value) in marks {
            if let Some(v) = value
                && let Err(e) = store.set_setting(key, &v.to_string())
            {
                eprintln!("breatherd: saving {key} failed: {e:#}");
            }
        }
        Ok(())
    }
}

/// The child leads its own session and process group (setsid), so the group id is its pid.
fn stop_group(mut child: Child) {
    let pid = i32::try_from(child.id()).unwrap_or(i32::MAX);
    signal_group(pid, Signal::Term);
    let deadline = Instant::now() + KILL_AFTER;
    while Instant::now() < deadline {
        if !matches!(child.try_wait(), Ok(None)) {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    // Also reaches group members that outlived the leader; the group id is not reused while any live.
    signal_group(pid, Signal::Kill);
    let _ = child.kill();
    let _ = child.wait();
}

enum Signal {
    Term,
    Kill,
}

#[cfg(target_os = "macos")]
fn signal_group(pgid: i32, sig: Signal) {
    let sig = match sig {
        Signal::Term => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
    };
    // SAFETY: killpg has no memory effects; the group is our unreaped child's.
    unsafe { libc::killpg(pgid, sig) };
}

#[cfg(not(target_os = "macos"))]
fn signal_group(_pgid: i32, _sig: Signal) {}

fn reap(inner: &mut Inner) {
    let done = match inner.child.as_mut().map(Child::try_wait) {
        None | Some(Ok(None)) => false,
        Some(Ok(Some(_)) | Err(_)) => true,
    };
    if done {
        inner.child = None;
        inner.trigger.exited();
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    use breather_proto::storage::RunKind;

    use super::*;
    use crate::hub::now_ms;
    use crate::storage::{AUTO_SETTING, set_auto};

    const HOUR: i64 = 3_600_000;
    const PLENTY: u64 = 500 << 30;

    struct Rig {
        dir: tempfile::TempDir,
        store: Store,
        storage: Storage,
    }

    fn rig(body: &str) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let breather = bin.join("breather");
        std::fs::write(&breather, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&breather, std::fs::Permissions::from_mode(0o755)).unwrap();
        let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
        let storage = Storage::on(bin, dir.path().join("logs/storage.log"), &store);
        Rig {
            dir,
            store,
            storage,
        }
    }

    fn report(kind: RunKind, started_ms: i64) -> Report {
        Report {
            kind,
            started_ms,
            finished_ms: started_ms + 1,
            free_before: None,
            free_after: None,
            steps: vec![],
            worktrees: vec![],
            categories: vec![],
            log: vec![],
        }
    }

    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks that the pid exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    fn eventually(mut f: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn slot_held_while_the_child_lives() {
        let r = rig("sleep 2");
        let now = now_ms();
        r.storage
            .request(&r.store, now, &StorageVerb::Clean)
            .unwrap();
        // The report arrives before `breather run` exits: the slot stays taken.
        r.storage.wrote(&report(RunKind::Clean, now + 1));
        let err = r
            .storage
            .request(&r.store, now + 2, &StorageVerb::Scan)
            .unwrap_err();
        assert!(err.contains("already"), "{err}");
        assert!(eventually(|| r
            .storage
            .request(&r.store, now_ms(), &StorageVerb::Scan)
            .is_ok()));
    }

    #[test]
    fn timeout_kills_the_run_group_and_frees_the_slot() {
        let r = rig("");
        let pids = r.dir.path().join("pids");
        let breather = r.dir.path().join("bin/breather");
        std::fs::write(
            &breather,
            format!(
                "#!/bin/sh\nsleep 300 &\necho \"$$ $!\" > '{}'\nwait\n",
                pids.display()
            ),
        )
        .unwrap();
        let now = now_ms();
        r.storage
            .request(&r.store, now, &StorageVerb::Scan)
            .unwrap();
        let mut ids = Vec::new();
        assert!(eventually(|| {
            ids = std::fs::read_to_string(&pids)
                .unwrap_or_default()
                .split_whitespace()
                .filter_map(|p| p.parse::<i32>().ok())
                .collect();
            ids.len() == 2
        }));
        assert!(ids.iter().all(|p| alive(*p)));
        // Before the timeout nothing is touched.
        r.storage
            .tick(&r.store, now + HOUR, PLENTY, Zone::Red)
            .unwrap();
        assert!(ids.iter().all(|p| alive(*p)));

        r.storage
            .tick(&r.store, now + 2 * HOUR + 1, PLENTY, Zone::Red)
            .unwrap();
        assert!(eventually(|| ids.iter().all(|p| !alive(*p))), "{ids:?}");
        r.storage
            .request(&r.store, now + 2 * HOUR + 2, &StorageVerb::Scan)
            .unwrap();
    }

    fn spawned(r: &Rig) -> bool {
        r.dir.path().join("spawned").exists()
    }

    fn spawn_marker() -> Rig {
        let r = rig("");
        let mark = r.dir.path().join("spawned");
        std::fs::write(
            r.dir.path().join("bin/breather"),
            format!("#!/bin/sh\ntouch '{}'\n", mark.display()),
        )
        .unwrap();
        r
    }

    #[test]
    fn default_is_off() {
        let r = spawn_marker();
        assert!(!auto_enabled(&r.store));
        let low = 1 << 30;
        assert!(matches!(
            r.storage.tick(&r.store, now_ms(), low, Zone::Green),
            Ok(None)
        ));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!spawned(&r));
    }

    #[test]
    fn auto_off_never_spawns() {
        let r = spawn_marker();
        r.store.set_setting(AUTO_SETTING, "off").unwrap();
        let low = 1 << 30;
        for minute in 0..3 {
            let at = now_ms() + minute * 60_000;
            assert!(matches!(
                r.storage.tick(&r.store, at, low, Zone::Green),
                Ok(None)
            ));
        }
        std::thread::sleep(Duration::from_millis(300));
        assert!(!spawned(&r));
        // A manual run still starts.
        r.storage
            .request(&r.store, now_ms(), &StorageVerb::Clean)
            .unwrap();
        assert!(eventually(|| spawned(&r)));
    }

    #[test]
    fn auto_on_but_unreviewed_never_spawns() {
        let r = spawn_marker();
        set_auto(&r.store, true).unwrap();
        let low = 1 << 30;
        assert!(matches!(
            r.storage.tick(&r.store, now_ms(), low, Zone::Green),
            Ok(None)
        ));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!spawned(&r));
    }

    #[test]
    fn auto_on_spawns_when_due() {
        let r = spawn_marker();
        set_auto(&r.store, true).unwrap();
        crate::storage::set_reviewed(&r.store, true).unwrap();
        assert!(auto_enabled(&r.store));
        let low = 1 << 30;
        assert!(matches!(
            r.storage.tick(&r.store, now_ms(), low, Zone::Green),
            Ok(Some(StorageVerb::Clean))
        ));
        assert!(eventually(|| spawned(&r)));
    }

    #[test]
    fn current_names_the_spawned_child_until_it_exits() {
        let r = rig("sleep 1");
        assert_eq!(r.storage.current(now_ms()), None);
        let now = now_ms();
        let verb = StorageVerb::Act {
            path: "/w".into(),
            action: breather_proto::storage::Action::Lighten,
        };
        r.storage.request(&r.store, now, &verb).unwrap();
        let cur = r.storage.current(now + 1).expect("a run");
        assert_eq!(cur.verb, verb);
        assert_eq!(cur.since_ms, now);
        assert!(cur.pid.is_some_and(alive), "{cur:?}");
        assert!(eventually(|| r.storage.current(now_ms()).is_none()));
    }

    #[test]
    fn spawn_failure_backs_off_and_is_not_running() {
        let r = rig("");
        set_auto(&r.store, true).unwrap();
        crate::storage::set_reviewed(&r.store, true).unwrap();
        std::fs::remove_file(r.dir.path().join("bin/breather")).unwrap();
        let low = 1 << 30;
        let now = now_ms();
        assert!(r.storage.tick(&r.store, now, low, Zone::Red).is_err());
        assert!(!r.storage.trigger().is_running(now));
        assert!(matches!(
            r.storage.tick(&r.store, now + 60_000, low, Zone::Red),
            Ok(None)
        ));
    }
}
