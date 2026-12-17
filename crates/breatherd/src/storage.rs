//! When breatherd starts a storage run, and how: it spawns `breather run ... -- breather storage <verb>` and
//! never touches the disk itself.

mod ctl;
mod now;

pub use ctl::Storage;
pub use now::{Current, storage_now};

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use breather_proto::storage::{
    APPROVAL_MAX_AGE_MS, Action, CategoryKind, Pending, Report, RunKind, RunOrigin, Skip, StepKind,
    Unit,
};
use breather_proto::{StorageVerb, Zone};

const GIB: u64 = 1 << 30;
const HOUR_MS: i64 = 3_600_000;
/// Below this much free disk a clean is due.
pub const LOW_FREE: u64 = 30 * GIB;
pub const CLEAN_SPACING_MS: i64 = 6 * HOUR_MS;
/// A run that never reports stops blocking the next one after this.
pub const RUN_TIMEOUT_MS: i64 = 2 * HOUR_MS;
pub const DAILY_HOUR: u32 = 13;
/// A clean spawned this many hours before 13:00, or later the same day, counts as the daily one.
const DAILY_COVER_HOURS: u32 = 6;
pub const SPAWN_BACKOFF_MS: i64 = 30 * 60_000;
/// Seconds `breather run` waits for a slot before starting anyway.
const MAX_WAIT_SECS: &str = "1200";
/// `storage.log` is moved to `storage.log.1` (replacing it) once it reaches this size.
pub const LOG_ROTATE_BYTES: u64 = 5 * 1024 * 1024;
pub(crate) const LAST_CLEAN_SETTING: &str = "storage_last_clean_ms";
pub(crate) const LAST_DAILY_SETTING: &str = "storage_last_daily_day";
/// Automatic runs (low disk, daily) stay off until the user turns them on.
pub const AUTO_SETTING: &str = "storage.auto";

/// Off when unset or unreadable: an automatic clean deletes, so it needs an explicit yes.
pub fn auto_enabled(store: &crate::store::Store) -> bool {
    matches!(store.setting(AUTO_SETTING), Ok(Some(v)) if v == "on")
}

pub fn set_auto(store: &crate::store::Store, on: bool) -> anyhow::Result<()> {
    store.set_setting(AUTO_SETTING, if on { "on" } else { "off" })
}

/// Set by `breather storage reviewed` once the user has read a dry run.
pub const REVIEWED_SETTING: &str = "storage.reviewed";

/// No when unset or unreadable: a requested clean deletes, so it needs a reviewed dry run.
pub fn reviewed(store: &crate::store::Store) -> bool {
    matches!(store.setting(REVIEWED_SETTING), Ok(Some(v)) if v == "yes")
}

pub fn set_reviewed(store: &crate::store::Store, yes: bool) -> anyhow::Result<()> {
    if !yes {
        store.set_setting(APPROVED_UNITS_SETTING, "[]")?;
    }
    store.set_setting(REVIEWED_SETTING, if yes { "yes" } else { "no" })
}

/// The units a gated step may remove, as JSON. A step added after the flag existed deletes
/// only what is in here, so an old "yes" covers none of it.
pub const APPROVED_UNITS_SETTING: &str = "storage.approved_units";
/// How far back the newest dry run is looked for.
const DRY_RUN_SEARCH: u32 = 20;

/// An approval as stored: it lasts as long as the dry run it was given for.
#[derive(serde::Serialize, serde::Deserialize)]
struct Approved {
    dry_run_ms: i64,
    units: Vec<Unit>,
}

/// A time ahead of the clock would never expire, so it does not count.
fn approvable(now_ms: i64, dry_run_ms: i64) -> bool {
    now_ms
        .checked_sub(dry_run_ms)
        .is_some_and(|age| (0..=APPROVAL_MAX_AGE_MS).contains(&age))
}

/// What may be deleted now; none when unset, unreadable or expired.
pub fn approved_units(store: &crate::store::Store, now_ms: i64) -> Vec<Unit> {
    let Ok(Some(value)) = store.setting(APPROVED_UNITS_SETTING) else {
        return Vec::new();
    };
    serde_json::from_str::<Approved>(&value)
        .ok()
        .filter(|a| approvable(now_ms, a.dry_run_ms))
        .map_or_else(Vec::new, |a| a.units)
}

/// The newest dry run, while it is recent enough to approve.
pub fn pending(store: &crate::store::Store, now_ms: i64) -> Option<Pending> {
    let newest = store
        .storage_reports(DRY_RUN_SEARCH)
        .ok()?
        .into_iter()
        .find(|r| r.kind == RunKind::DryRun)?;
    if !approvable(now_ms, newest.finished_ms) {
        return None;
    }
    Some(Pending {
        dry_run_ms: newest.finished_ms,
        units: newest
            .steps
            .into_iter()
            .filter(|s| s.kind == StepKind::RustTrim && s.skipped == Some(Skip::DryRun))
            .flat_map(|s| s.units)
            .collect(),
    })
}

/// "Yes" for the dry run that was read, named by its time: its units replace those
/// approved before. One that lists none keeps them.
pub fn approve(
    store: &crate::store::Store,
    now_ms: i64,
    dry_run_ms: Option<i64>,
) -> Result<(), String> {
    let read = pending(store, now_ms)
        .filter(|p| Some(p.dry_run_ms) == dry_run_ms)
        .ok_or(
            "that is not the newest dry run of the last 7 days: run `breather storage clean --dry-run`, \
             read it, then confirm",
        )?;
    let save = || -> anyhow::Result<()> {
        if !read.units.is_empty() {
            let approved = Approved {
                dry_run_ms: read.dry_run_ms,
                units: read.units.clone(),
            };
            store.set_setting(APPROVED_UNITS_SETTING, &serde_json::to_string(&approved)?)?;
        }
        set_reviewed(store, true)
    };
    save().map_err(|e| format!("{e:#}"))
}

/// Local calendar day (days since the epoch in the local zone) and hour, 0-23.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub day: i64,
    pub hour: u32,
}

/// Decides when a storage run is due. Pure: the caller passes the clock, the disk and the zone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StorageTrigger {
    /// When the last clean was spawned, whatever started it.
    pub last_clean_ms: Option<i64>,
    /// Local day of the last clean that counts as the daily one (spawned from 07:00).
    pub last_daily_day: Option<i64>,
    pub running_since_ms: Option<i64>,
    pub running: Option<StorageVerb>,
    /// Whether breatherd's schedule or a request started the running run.
    pub running_origin: RunOrigin,
    pub spawn_failed_ms: Option<i64>,
}

impl StorageTrigger {
    /// Low disk (6 h apart) or the daily run (from 13:00, green zone only); never while a run
    /// is queued or running. The daily job is a clean, which scans first.
    pub fn due(
        &self,
        now_ms: i64,
        local: LocalTime,
        free_bytes: u64,
        zone: Zone,
    ) -> Option<StorageVerb> {
        let backing_off = self
            .spawn_failed_ms
            .is_some_and(|t| now_ms - t < SPAWN_BACKOFF_MS);
        if self.is_running(now_ms) || backing_off {
            return None;
        }
        let spaced = self
            .last_clean_ms
            .is_none_or(|t| now_ms - t >= CLEAN_SPACING_MS);
        let low = free_bytes < LOW_FREE && spaced;
        let daily = local.hour >= DAILY_HOUR
            && zone == Zone::Green
            && self.last_daily_day != Some(local.day);
        (low || daily).then_some(StorageVerb::Clean)
    }

    pub fn started(&mut self, now_ms: i64, local: LocalTime, verb: &StorageVerb) {
        self.spawn_failed_ms = None;
        self.running_since_ms = Some(now_ms);
        self.running = Some(verb.clone());
        if *verb == StorageVerb::Clean {
            self.last_clean_ms = Some(now_ms);
            if local.hour >= DAILY_HOUR - DAILY_COVER_HOURS {
                self.last_daily_day = Some(local.day);
            }
        }
    }

    /// Clears the running run when this is its report: same kind, begun after the spawn.
    pub fn finished(&mut self, report: &Report) {
        if self.runs(report) {
            self.exited();
        }
    }

    /// Who started the run that wrote `report`: the running run's origin when it is its
    /// report, else `Manual` (`breather storage` run by hand).
    pub fn origin_of(&self, report: &Report) -> RunOrigin {
        if self.runs(report) {
            self.running_origin
        } else {
            RunOrigin::Manual
        }
    }

    /// `report` is the running run's: same kind, begun after the spawn.
    fn runs(&self, report: &Report) -> bool {
        let (Some(verb), Some(since)) = (&self.running, self.running_since_ms) else {
            return false;
        };
        let kind = match verb {
            StorageVerb::Scan => RunKind::Scan,
            StorageVerb::Clean => RunKind::Clean,
            StorageVerb::DryRun => RunKind::DryRun,
            StorageVerb::Act { .. } => RunKind::Act,
            StorageVerb::Remove { .. } => RunKind::Remove,
        };
        report.kind == kind && report.started_ms >= since
    }

    /// A spawn that failed holds off the automatic triggers for `SPAWN_BACKOFF_MS`.
    pub fn spawn_failed(&mut self, now_ms: i64) {
        self.spawn_failed_ms = Some(now_ms);
    }

    /// The spawned process ended, with or without a report.
    pub fn exited(&mut self) {
        self.running = None;
        self.running_since_ms = None;
    }

    pub fn is_running(&self, now_ms: i64) -> bool {
        self.running_since_ms
            .is_some_and(|t| now_ms - t < RUN_TIMEOUT_MS)
    }
}

fn verb_args(verb: &StorageVerb) -> Vec<OsString> {
    let words: Vec<String> = match verb {
        StorageVerb::Scan => vec!["scan".into()],
        StorageVerb::Clean => vec!["clean".into()],
        StorageVerb::DryRun => vec!["clean".into(), "--dry-run".into()],
        StorageVerb::Act { path, action } => {
            let mut v = vec!["act".into(), path.clone()];
            match action {
                Action::Delete => v.push("delete".into()),
                Action::Lighten => v.push("lighten".into()),
                Action::Keep { until_ms } => {
                    v.extend(["keep".into(), "--until-ms".into(), until_ms.to_string()]);
                }
            }
            v
        }
        StorageVerb::Remove { kind, paths, bulk } => {
            let mut v = vec!["remove".into(), "--kind".into()];
            v.push(remove_kind_arg(*kind).unwrap_or("none").into());
            if *bulk {
                v.push("--bulk".into());
            }
            v.push("--".into());
            v.extend(paths.iter().cloned());
            v
        }
    };
    words.into_iter().map(OsString::from).collect()
}

/// `breather storage remove --kind` names; `None` for a category with no removable entries.
pub fn remove_kind_arg(kind: CategoryKind) -> Option<&'static str> {
    match kind {
        CategoryKind::BuildOutput => Some("build-output"),
        CategoryKind::LibraryCaches => Some("library-caches"),
        CategoryKind::DerivedData => Some("derived-data"),
        _ => None,
    }
}

/// Starts `<bin>/breather run --context headless --max-wait 1200 -- <bin>/breather storage <verb>` in its
/// own session, no shell, output appended to `log`. The caller reaps the child.
pub fn spawn_run(bin_dir: &Path, verb: &StorageVerb, log: &Path) -> io::Result<Child> {
    if !bin_dir.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the breather bin dir must be absolute",
        ));
    }
    if let Some(dir) = log.parent() {
        fs::create_dir_all(dir)?;
    }
    if fs::metadata(log).is_ok_and(|m| m.len() >= LOG_ROTATE_BYTES) {
        let mut old = log.as_os_str().to_owned();
        old.push(".1");
        fs::rename(log, old)?;
    }
    let out = OpenOptions::new().create(true).append(true).open(log)?;
    let err = out.try_clone()?;
    let breather = bin_dir.join("breather");
    let mut cmd = Command::new(&breather);
    cmd.args([
        "run",
        "--context",
        "headless",
        "--max-wait",
        MAX_WAIT_SECS,
        "--",
    ])
    .arg(&breather)
    .arg("storage")
    .args(verb_args(verb))
    .stdin(Stdio::null())
    .stdout(out)
    .stderr(err)
    .current_dir("/");
    detach(&mut cmd);
    breather_storage::spawn::spawn(&mut cmd)
}

#[cfg(target_os = "macos")]
fn detach(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid is async-signal-safe and touches no memory of the parent.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "macos"))]
fn detach(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

/// Local day and hour of `now_ms`; an unreadable zone counts as UTC.
pub fn local_time(now_ms: i64) -> LocalTime {
    let secs = now_ms.div_euclid(1000);
    let offset = utc_offset_secs(secs);
    let local = secs + offset;
    LocalTime {
        day: local.div_euclid(86_400),
        hour: u32::try_from(local.rem_euclid(86_400) / 3600).unwrap_or(0),
    }
}

#[cfg(target_os = "macos")]
fn utc_offset_secs(secs: i64) -> i64 {
    // SAFETY: `tm` is plain data that localtime_r fills; `t` outlives the call.
    unsafe {
        let t: libc::time_t = secs;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return 0;
        }
        tm.tm_gmtoff
    }
}

#[cfg(not(target_os = "macos"))]
fn utc_offset_secs(_secs: i64) -> i64 {
    0
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testing/fake_script.rs"
    ));

    use breather_proto::storage::{Action, RunKind};

    use super::*;

    #[test]
    fn an_approval_expires_with_its_dry_run() {
        use breather_proto::storage::{Report, StepResult};
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(&dir.path().join("breatherd.db")).unwrap();
        let unit = Unit {
            path: "/r/a".into(),
            dev: 1,
            ino: 2,
        };
        let dry_run = |at: i64, units: Vec<Unit>| Report {
            kind: RunKind::DryRun,
            started_ms: at - 1,
            finished_ms: at,
            free_before: None,
            free_after: None,
            steps: vec![StepResult {
                kind: StepKind::RustTrim,
                freed_measured: None,
                detail: String::new(),
                skipped: Some(Skip::DryRun),
                paths: Vec::new(),
                entry: None,
                units,
            }],
            worktrees: Vec::new(),
            categories: Vec::new(),
            log: Vec::new(),
        };
        let day = 24 * HOUR;
        store
            .insert_storage_report(&dry_run(T0, vec![unit.clone()]), RunOrigin::Manual)
            .unwrap();
        approve(&store, T0 + 1, Some(T0)).unwrap();
        assert_eq!(
            approved_units(&store, T0 + 7 * day),
            std::slice::from_ref(&unit)
        );
        assert!(approved_units(&store, T0 + 7 * day + 1).is_empty());
        // A time ahead of the clock never expires, so it does not count.
        assert!(approved_units(&store, T0 - 1).is_empty());
        assert!(pending(&store, T0 - 1).is_none());
        let absurd = format!("{{\"dry_run_ms\":{},\"units\":[]}}", i64::MIN);
        store.set_setting(APPROVED_UNITS_SETTING, &absurd).unwrap();
        assert!(approved_units(&store, T0).is_empty());
        store
            .set_setting(APPROVED_UNITS_SETTING, "{broken")
            .unwrap();
        assert!(approved_units(&store, T0 + 1).is_empty());
        approve(&store, T0 + 1, Some(T0)).unwrap();
        // A later dry run that lists nothing does not renew the old units.
        store
            .insert_storage_report(&dry_run(T0 + 6 * day, Vec::new()), RunOrigin::Manual)
            .unwrap();
        approve(&store, T0 + 6 * day, Some(T0 + 6 * day)).unwrap();
        assert!(approved_units(&store, T0 + 8 * day).is_empty());
    }

    const GIB: u64 = 1 << 30;
    const HOUR: i64 = 3_600_000;
    const T0: i64 = 1_000 * HOUR;

    fn at(hour: u32) -> LocalTime {
        LocalTime { day: 100, hour }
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

    #[test]
    fn due_when_free_below_30gb() {
        let t = StorageTrigger::default();
        assert_eq!(
            t.due(T0, at(9), 29 * GIB, Zone::Red),
            Some(StorageVerb::Clean)
        );
        assert_eq!(t.due(T0, at(9), 31 * GIB, Zone::Green), None);
    }

    #[test]
    fn six_hour_spacing() {
        let mut t = StorageTrigger::default();
        t.started(T0, at(9), &StorageVerb::Clean);
        t.finished(&report(RunKind::Clean, T0 + 1));
        let low = 10 * GIB;
        assert_eq!(t.due(T0 + 5 * HOUR, at(14), low, Zone::Yellow), None);
        assert_eq!(
            t.due(T0 + 6 * HOUR, at(15), low, Zone::Yellow),
            Some(StorageVerb::Clean)
        );
    }

    #[test]
    fn daily_scan_at_13_when_green() {
        let mut t = StorageTrigger::default();
        let plenty = 100 * GIB;
        assert_eq!(t.due(T0, at(12), plenty, Zone::Green), None);
        assert_eq!(
            t.due(T0, at(13), plenty, Zone::Green),
            Some(StorageVerb::Clean)
        );
        // Asleep at 13:00: the first green moment later that day still runs it.
        assert_eq!(
            t.due(T0, at(17), plenty, Zone::Green),
            Some(StorageVerb::Clean)
        );
        t.started(T0, at(13), &StorageVerb::Clean);
        t.finished(&report(RunKind::Clean, T0 + 1));
        assert_eq!(t.due(T0 + 7 * HOUR, at(20), plenty, Zone::Green), None);
        let tomorrow = LocalTime { day: 101, hour: 13 };
        assert_eq!(
            t.due(T0 + 24 * HOUR, tomorrow, plenty, Zone::Green),
            Some(StorageVerb::Clean)
        );
    }

    #[test]
    fn daily_skipped_after_a_recent_clean() {
        let plenty = 100 * GIB;
        let mut t = StorageTrigger::default();
        t.started(T0, at(9), &StorageVerb::Clean);
        t.finished(&report(RunKind::Clean, T0 + 1));
        assert_eq!(t.due(T0 + 4 * HOUR, at(13), plenty, Zone::Green), None);
        assert_eq!(t.due(T0 + 9 * HOUR, at(18), plenty, Zone::Green), None);

        let mut early = StorageTrigger::default();
        early.started(T0, at(6), &StorageVerb::Clean);
        early.finished(&report(RunKind::Clean, T0 + 1));
        assert_eq!(
            early.due(T0 + 7 * HOUR, at(13), plenty, Zone::Green),
            Some(StorageVerb::Clean)
        );
    }

    #[test]
    fn spawn_failure_backs_off_30_min() {
        let mut t = StorageTrigger::default();
        let low = 10 * GIB;
        t.spawn_failed(T0);
        assert_eq!(t.due(T0 + 29 * 60_000, at(13), low, Zone::Green), None);
        assert_eq!(
            t.due(T0 + 30 * 60_000, at(13), low, Zone::Green),
            Some(StorageVerb::Clean)
        );
    }

    #[test]
    fn no_scan_in_red() {
        let t = StorageTrigger::default();
        for zone in [Zone::Red, Zone::Yellow] {
            assert_eq!(t.due(T0, at(13), 100 * GIB, zone), None, "{zone:?}");
        }
    }

    #[test]
    fn one_storage_run_at_a_time() {
        let mut t = StorageTrigger::default();
        let low = 10 * GIB;
        t.started(T0, at(10), &StorageVerb::Scan);
        assert!(t.is_running(T0 + 1));
        assert_eq!(t.due(T0 + 1, at(13), low, Zone::Green), None);
        // Another kind of report, or one that began before the spawn, is not this run's.
        t.finished(&report(RunKind::DryRun, T0 + 2));
        t.finished(&report(RunKind::Scan, T0 - 5));
        assert!(t.is_running(T0 + 3));
        t.finished(&report(RunKind::Scan, T0 + 2));
        assert!(!t.is_running(T0 + 3));
        assert_eq!(
            t.due(T0 + 3, at(13), low, Zone::Green),
            Some(StorageVerb::Clean)
        );

        // A run that never reports frees the slot after 2 h.
        t.started(T0 + 4, at(13), &StorageVerb::Clean);
        assert!(t.is_running(T0 + 2 * HOUR));
        assert!(!t.is_running(T0 + 4 + 2 * HOUR));
    }

    fn fake_bin(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let breather = bin.join("breather");
        fake_script(&breather, body);
        (dir, bin)
    }

    fn wait(child: &mut Child) {
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "fake breather hung"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn spawn_uses_absolute_bin_path() {
        let (dir, bin) = fake_bin("echo \"$0\" \"$@\"\nsleep 1");
        let log = dir.path().join("logs/storage.log");
        let verb = StorageVerb::Act {
            path: "/w/a b".into(),
            action: Action::Keep { until_ms: 77 },
        };
        let mut child = spawn_run(&bin, &verb, &log).unwrap();
        let pid = child.id() as i32;
        // Detached: it leads its own session, so it outlives breatherd's.
        // SAFETY: getsid only reads the session id of a pid.
        let (sid, ours) = unsafe { (libc::getsid(pid), libc::getsid(0)) };
        assert_eq!(sid, pid);
        assert_ne!(sid, ours);
        wait(&mut child);
        let text = std::fs::read_to_string(&log).unwrap();
        let breather = bin.join("breather");
        let first = text.lines().next().unwrap();
        assert_eq!(
            first,
            format!(
                "{0} run --context headless --max-wait 1200 -- {0} storage act /w/a b keep --until-ms 77",
                breather.display()
            )
        );

        let err = spawn_run(Path::new("relative/bin"), &StorageVerb::Scan, &log).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn dry_run_verb_is_a_clean_with_dry_run() {
        assert_eq!(
            verb_args(&StorageVerb::DryRun),
            vec![OsString::from("clean"), OsString::from("--dry-run")]
        );
        // A dry run is not a clean: it neither spaces nor stands in for the daily run.
        let mut t = StorageTrigger::default();
        t.started(T0, at(14), &StorageVerb::DryRun);
        assert_eq!(t.last_clean_ms, None);
        assert_eq!(t.last_daily_day, None);
        t.finished(&report(RunKind::DryRun, T0 + 1));
        assert!(!t.is_running(T0 + 2));
    }

    #[test]
    fn remove_verb_passes_kind_and_paths() {
        let verb = StorageVerb::Remove {
            kind: CategoryKind::LibraryCaches,
            paths: vec!["/c/a b".into(), "/c/d".into()],
            bulk: true,
        };
        let want = [
            "remove",
            "--kind",
            "library-caches",
            "--bulk",
            "--",
            "/c/a b",
            "/c/d",
        ];
        assert_eq!(verb_args(&verb), want.map(OsString::from));
        let one = StorageVerb::Remove {
            kind: CategoryKind::LibraryCaches,
            paths: vec!["/c/d".into()],
            bulk: false,
        };
        let want = ["remove", "--kind", "library-caches", "--", "/c/d"];
        assert_eq!(verb_args(&one), want.map(OsString::from));
        // A removal is no clean: it neither spaces nor stands in for the daily run.
        let mut t = StorageTrigger::default();
        t.started(T0, at(14), &verb);
        assert_eq!(t.last_clean_ms, None);
        t.finished(&report(RunKind::Act, T0 + 1));
        assert!(t.is_running(T0 + 2));
        t.finished(&report(RunKind::Remove, T0 + 1));
        assert!(!t.is_running(T0 + 2));
    }

    #[test]
    fn spawn_rotates_a_full_log() {
        let (dir, bin) = fake_bin("echo fresh");
        let log = dir.path().join("storage.log");
        std::fs::write(&log, vec![b'x'; LOG_ROTATE_BYTES as usize]).unwrap();
        wait(&mut spawn_run(&bin, &StorageVerb::Scan, &log).unwrap());
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "fresh\n");
        let old = dir.path().join("storage.log.1");
        assert_eq!(std::fs::metadata(&old).unwrap().len(), LOG_ROTATE_BYTES);
    }

    #[test]
    fn spawn_appends_to_the_log() {
        let (dir, bin) = fake_bin("echo \"$8 $9\"");
        let log = dir.path().join("storage.log");
        for verb in [StorageVerb::Scan, StorageVerb::Clean] {
            wait(&mut spawn_run(&bin, &verb, &log).unwrap());
        }
        let text = std::fs::read_to_string(&log).unwrap();
        assert_eq!(text, "storage scan\nstorage clean\n");
    }
}
