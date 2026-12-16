//! The one storage run breatherd may have: started by the trigger or `StorageRun`, reaped from the
//! minute loop.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use breather_proto::storage::{CategoryKind, REMOVE_MAX, Report, RunOrigin};
use breather_proto::{StorageVerb, Zone};

use super::now::Current;
use super::{
    LAST_CLEAN_SETTING, LAST_DAILY_SETTING, LocalTime, StorageTrigger, auto_enabled, local_time,
    remove_kind_arg, reviewed, spawn_run,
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

/// A bulk removal picks by age, so the report it was picked from must be this new.
const BULK_REPORT_MAX_AGE_MS: i64 = 24 * 3_600_000;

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
        let run = (now_ms, local, RunOrigin::Auto);
        if let Err(e) = self.start(&mut inner, bin_dir, store, run, &verb) {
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
        check_verb(verb)?;
        if let StorageVerb::Remove { kind, paths, bulk } = verb {
            offered(store, *kind, paths, bulk.then_some(now_ms))?;
        }
        let mut inner = self.lock();
        reap(&mut inner);
        if inner.busy(now_ms) {
            return Err("a storage run is already queued or running".into());
        }
        let run = (now_ms, local_time(now_ms), RunOrigin::Manual);
        self.start(&mut inner, bin_dir, store, run, verb)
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
    /// (the report comes before `breather run` exits); reaping frees it then. Returns who started
    /// the run, for the stored history.
    pub fn wrote(&self, report: &Report) -> RunOrigin {
        let mut inner = self.lock();
        let origin = inner.trigger.origin_of(report);
        reap(&mut inner);
        if inner.child.is_none() && !inner.stopping {
            inner.trigger.finished(report);
        }
        origin
    }

    fn start(
        &self,
        inner: &mut Inner,
        bin_dir: &Path,
        store: &Store,
        (now_ms, local, origin): (i64, LocalTime, RunOrigin),
        verb: &StorageVerb,
    ) -> Result<()> {
        let child = spawn_run(bin_dir, verb, &self.log)?;
        inner.child = Some(child);
        inner.trigger.started(now_ms, local, verb);
        inner.trigger.running_origin = origin;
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

/// Refused before anything is spawned; `breather storage` re-checks every path itself.
fn check_verb(verb: &StorageVerb) -> Result<(), String> {
    let absolute = |p: &String| {
        if Path::new(p).is_absolute() {
            Ok(())
        } else {
            Err(format!("not an absolute path: {p}"))
        }
    };
    match verb {
        StorageVerb::Act { path, .. } => absolute(path),
        StorageVerb::Remove { kind, paths, bulk } => {
            if remove_kind_arg(*kind).is_none() {
                return Err(format!("{kind:?} entries cannot be removed"));
            }
            if paths.is_empty() || paths.len() > REMOVE_MAX {
                return Err(format!(
                    "{} paths; a removal takes 1 to {REMOVE_MAX}",
                    paths.len()
                ));
            }
            if !bulk && paths.len() > 1 {
                return Err("more than one path needs --bulk".into());
            }
            paths.iter().try_for_each(absolute)
        }
        _ => Ok(()),
    }
}

/// Only what the app was shown as removable: entries of the current report's `kind`.
/// `breather storage remove` still checks each path again before it deletes anything.
fn offered(
    store: &Store,
    kind: CategoryKind,
    paths: &[String],
    bulk_at_ms: Option<i64>,
) -> Result<(), String> {
    let report = store
        .newest_full_report()
        .map_err(|e| format!("reading the storage report failed: {e:#}"))?
        .ok_or("no storage report lists these paths; scan first")?;
    if bulk_at_ms.is_some_and(|now| now - report.finished_ms > BULK_REPORT_MAX_AGE_MS) {
        return Err("the last scan is over 24 hours old; scan again".into());
    }
    let removable: HashSet<&str> = report
        .categories
        .iter()
        .filter(|c| c.kind == kind)
        .flat_map(|c| &c.entries)
        .filter(|e| e.removable)
        .map(|e| e.path.as_str())
        .collect();
    match paths.iter().find(|p| !removable.contains(p.as_str())) {
        Some(p) => Err(format!(
            "not a removable {kind:?} entry of the last scan: {p}"
        )),
        None => Ok(()),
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

    fn rig_with_offered(paths: &[&str]) -> Rig {
        use breather_proto::storage::{Category, CategoryEntry};
        let r = rig("sleep 1");
        let mut scan = report(RunKind::Scan, now_ms() - 10);
        scan.categories = vec![Category {
            kind: CategoryKind::LibraryCaches,
            label: None,
            size_estimate: None,
            skipped: None,
            entries: paths
                .iter()
                .map(|p| CategoryEntry {
                    path: (*p).into(),
                    label: (*p).into(),
                    size: None,
                    touched_ms: None,
                    removable: true,
                    blocked: None,
                })
                .collect(),
            entries_more: 0,
        }];
        r.store
            .insert_storage_report(&scan, RunOrigin::Auto)
            .unwrap();
        r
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
    fn remove_requests_are_checked_before_spawning() {
        use breather_proto::storage::{Category, CategoryEntry};
        let r = rig("sleep 1");
        let remove = |kind, paths: Vec<String>| StorageVerb::Remove {
            kind,
            paths,
            bulk: true,
        };
        let caches = CategoryKind::LibraryCaches;
        let entry = |path: &str, removable| CategoryEntry {
            path: path.into(),
            label: path.into(),
            size: None,
            touched_ms: None,
            removable,
            blocked: None,
        };
        // Nothing is offered before a scan.
        let early = remove(caches, vec!["/c/a".into()]);
        assert!(r.storage.request(&r.store, now_ms(), &early).is_err());
        let mut scan = report(RunKind::Scan, now_ms() - 10);
        scan.categories = vec![Category {
            kind: caches,
            label: None,
            size_estimate: None,
            skipped: None,
            entries: vec![entry("/c/a", true), entry("/c/busy", false)],
            entries_more: 0,
        }];
        r.store
            .insert_storage_report(&scan, RunOrigin::Auto)
            .unwrap();
        for bad in [
            remove(caches, vec![]),
            remove(caches, vec!["/c/a".into(); REMOVE_MAX + 1]),
            remove(caches, vec!["/c/a".into(), "relative".into()]),
            remove(CategoryKind::PnpmStore, vec!["/p".into()]),
            // Not offered: unlisted, listed but not removable, or under another kind.
            remove(caches, vec!["/c/a".into(), "/Users/me/Documents".into()]),
            remove(caches, vec!["/c/busy".into()]),
            remove(CategoryKind::DerivedData, vec!["/c/a".into()]),
        ] {
            assert!(
                r.storage.request(&r.store, now_ms(), &bad).is_err(),
                "{bad:?}"
            );
        }
        assert_eq!(r.storage.current(now_ms()), None);

        let ok = remove(caches, vec!["/c/a".into(); REMOVE_MAX]);
        let now = now_ms();
        r.storage.request(&r.store, now, &ok).unwrap();
        assert_eq!(r.storage.current(now + 1).map(|c| c.verb), Some(ok));
        assert!(eventually(|| r.storage.current(now_ms()).is_none()));
    }

    #[test]
    fn a_non_bulk_removal_of_several_paths_is_refused() {
        let r = rig_with_offered(&["/c/a", "/c/b"]);
        let verb = StorageVerb::Remove {
            kind: CategoryKind::LibraryCaches,
            paths: vec!["/c/a".into(), "/c/b".into()],
            bulk: false,
        };
        let err = r.storage.request(&r.store, now_ms(), &verb).unwrap_err();
        assert!(err.contains("--bulk"), "{err}");
        assert_eq!(r.storage.current(now_ms()), None);
    }

    #[test]
    fn a_single_non_bulk_path_is_still_removed() {
        let r = rig_with_offered(&["/c/a", "/c/b"]);
        let verb = StorageVerb::Remove {
            kind: CategoryKind::LibraryCaches,
            paths: vec!["/c/a".into()],
            bulk: false,
        };
        r.storage.request(&r.store, now_ms(), &verb).unwrap();
    }

    #[test]
    fn a_bulk_removal_needs_a_recent_report() {
        use breather_proto::storage::{Category, CategoryEntry};
        let r = rig("sleep 1");
        let now = now_ms();
        let caches = CategoryKind::LibraryCaches;
        let mut scan = report(RunKind::Scan, now - 25 * HOUR);
        scan.categories = vec![Category {
            kind: caches,
            label: None,
            size_estimate: None,
            skipped: None,
            entries: vec![CategoryEntry {
                path: "/c/a".into(),
                label: "a".into(),
                size: None,
                touched_ms: None,
                removable: true,
                blocked: None,
            }],
            entries_more: 0,
        }];
        r.store
            .insert_storage_report(&scan, RunOrigin::Auto)
            .unwrap();
        let remove = |bulk| StorageVerb::Remove {
            kind: caches,
            paths: vec!["/c/a".into()],
            bulk,
        };
        let err = r.storage.request(&r.store, now, &remove(true)).unwrap_err();
        assert!(err.contains("scan again"), "{err}");
        assert_eq!(r.storage.current(now), None);
        r.storage.request(&r.store, now, &remove(false)).unwrap();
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
    fn a_report_carries_the_origin_of_the_run_that_wrote_it() {
        let r = rig("sleep 2");
        set_auto(&r.store, true).unwrap();
        crate::storage::set_reviewed(&r.store, true).unwrap();
        let now = now_ms();
        assert!(matches!(
            r.storage.tick(&r.store, now, 1 << 30, Zone::Green),
            Ok(Some(StorageVerb::Clean))
        ));
        assert_eq!(
            r.storage.wrote(&report(RunKind::Clean, now + 1)),
            RunOrigin::Auto
        );
        // A report no run of breatherd's matches came from `breather storage` by hand.
        assert_eq!(
            r.storage.wrote(&report(RunKind::Scan, now + 2)),
            RunOrigin::Manual
        );
        assert!(eventually(|| r
            .storage
            .request(&r.store, now_ms(), &StorageVerb::Scan)
            .is_ok()));
        let later = now_ms();
        assert_eq!(
            r.storage.wrote(&report(RunKind::Scan, later + 1)),
            RunOrigin::Manual
        );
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
