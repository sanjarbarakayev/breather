use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use breather_proto::{CostRow, FinishedRun, Origin, RunSummary, Sample};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};

use crate::costs::{p50, p90};
use crate::redact::redact_argv;

mod inbox;
mod reports;

pub use inbox::{InboxWriter, apply_persist};
pub use reports::LOG_MAX;

const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Copy, Debug)]
pub enum SampleTable {
    TenSeconds,
    OneMinute,
}

impl SampleTable {
    fn name(self) -> &'static str {
        match self {
            Self::TenSeconds => "samples_10s",
            Self::OneMinute => "samples_1m",
        }
    }
}

/// A process breatherd froze, keyed by pid and start time so a reused pid is never resumed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrozenPid {
    pub pid: i32,
    pub started_ms: i64,
    pub root_pid: i32,
    pub since_ms: i64,
}

type RunKey = (String, Option<String>);

const SCHEMA_VERSION: i64 = 4;

pub struct Store {
    conn: Mutex<Connection>,
    reports: Mutex<Option<reports::Cache>>,
}

fn enum_to_text<T: Serialize>(v: &T) -> Result<String> {
    match serde_json::to_value(v)? {
        serde_json::Value::String(s) => Ok(s),
        other => anyhow::bail!("enum did not serialize to a string: {other}"),
    }
}

fn enum_from_text<T: DeserializeOwned>(s: &str) -> Result<T> {
    Ok(serde_json::from_value(serde_json::Value::String(
        s.to_owned(),
    ))?)
}

const SAMPLE_COLUMNS: &str = "ts_ms INTEGER PRIMARY KEY, mem_total INTEGER NOT NULL, \
    mem_used INTEGER NOT NULL, mem_available INTEGER NOT NULL, mem_compressed INTEGER NOT NULL, \
    swap_used INTEGER NOT NULL, pressure TEXT NOT NULL, cpu_p REAL NOT NULL, cpu_e REAL NOT NULL, \
    load1 REAL NOT NULL, disk_free INTEGER NOT NULL, zone TEXT NOT NULL";

/// Databases from before versioning have user_version 0; the base tables are created if missing, then each
/// later version's additions run once, all inside one transaction.
fn migrate(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version >= SCHEMA_VERSION {
        return Ok(());
    }
    if version < 2 {
        migrate_v2(&tx)?;
    }
    if version < 3 {
        migrate_v3(&tx)?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS inbox_sessions (
            session_id TEXT PRIMARY KEY,
            json TEXT NOT NULL
         );",
    )?;
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

fn migrate_v3(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS storage_reports (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            started_ms INTEGER NOT NULL,
            finished_ms INTEGER NOT NULL,
            json TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS storage_reports_finished ON storage_reports (finished_ms);",
    )?;
    Ok(())
}

fn migrate_v2(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    tx.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS samples_10s ({SAMPLE_COLUMNS});
         CREATE TABLE IF NOT EXISTS samples_1m ({SAMPLE_COLUMNS});
         CREATE TABLE IF NOT EXISTS runs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            kind TEXT NOT NULL,
            project TEXT,
            origin TEXT NOT NULL,
            argv TEXT NOT NULL,
            cwd TEXT NOT NULL,
            started_ms INTEGER NOT NULL,
            ended_ms INTEGER NOT NULL,
            peak INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS runs_kind_project_ended ON runs (kind, project, ended_ms);"
    ))?;
    tx.execute_batch(
        "ALTER TABLE runs ADD COLUMN queued TEXT;
         ALTER TABLE runs ADD COLUMN session TEXT;
         CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS frozen (
            pid INTEGER NOT NULL,
            started_ms INTEGER NOT NULL,
            root_pid INTEGER NOT NULL,
            since_ms INTEGER NOT NULL,
            PRIMARY KEY (pid, started_ms)
         );",
    )?;
    Ok(())
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut conn =
            Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        migrate(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            reports: Mutex::new(None),
        })
    }

    fn conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| anyhow::anyhow!("store mutex poisoned"))
    }

    pub fn insert_sample(&self, table: SampleTable, s: &Sample) -> Result<()> {
        let sql = format!(
            "INSERT OR REPLACE INTO {} (ts_ms, mem_total, mem_used, mem_available, mem_compressed, \
             swap_used, pressure, cpu_p, cpu_e, load1, disk_free, zone) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            table.name()
        );
        self.conn()?.execute(
            &sql,
            params![
                s.ts_ms,
                s.mem_total as i64,
                s.mem_used as i64,
                s.mem_available as i64,
                s.mem_compressed as i64,
                s.swap_used as i64,
                enum_to_text(&s.pressure)?,
                f64::from(s.cpu_p),
                f64::from(s.cpu_e),
                f64::from(s.load1),
                s.disk_free as i64,
                enum_to_text(&s.zone)?,
            ],
        )?;
        Ok(())
    }

    /// A queue entry that never started (no run time, no footprint) is not history.
    pub fn insert_run(&self, r: &FinishedRun) -> Result<()> {
        if r.peak == 0 && r.queued.as_ref().is_some_and(|q| q.ran_ms == 0) {
            return Ok(());
        }
        let queued = r.queued.as_ref().map(serde_json::to_string).transpose()?;
        self.conn()?.execute(
            "INSERT INTO runs (kind, project, origin, argv, cwd, started_ms, ended_ms, peak, \
             queued, session) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                r.kind,
                r.project,
                enum_to_text(&r.origin)?,
                serde_json::to_string(&redact_argv(&r.argv))?,
                r.cwd,
                r.started_ms,
                r.ended_ms,
                r.peak as i64,
                queued,
                r.session,
            ],
        )?;
        Ok(())
    }

    pub fn recent_runs(&self, limit: u32) -> Result<Vec<FinishedRun>> {
        self.query_runs("", params![limit])
    }

    /// Newest first; `project = None` matches `project IS NULL`.
    pub fn runs_for(
        &self,
        kind: &str,
        project: Option<&str>,
        limit: u32,
    ) -> Result<Vec<FinishedRun>> {
        self.query_runs(
            "WHERE kind = ?2 AND project IS ?3 ",
            params![limit, kind, project],
        )
    }

    /// `filter` may only use `?2` and later; `?1` is always the limit.
    fn query_runs(&self, filter: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<FinishedRun>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT kind, project, origin, argv, cwd, started_ms, ended_ms, peak, queued, session \
             FROM runs {filter}ORDER BY ended_ms DESC, id DESC LIMIT ?1"
        ))?;
        let rows = stmt.query_map(args, |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (kind, project, origin, argv, cwd, started_ms, ended_ms, peak, queued, session) =
                row?;
            out.push(FinishedRun {
                kind,
                project,
                origin: enum_from_text::<Origin>(&origin)?,
                // Rows written before redaction existed are masked on the way out.
                argv: redact_argv(&serde_json::from_str::<Vec<String>>(&argv)?),
                cwd,
                started_ms,
                ended_ms,
                peak: peak as u64,
                session,
                queued: queued
                    .map(|q| serde_json::from_str::<RunSummary>(&q))
                    .transpose()?,
            });
        }
        Ok(out)
    }

    /// p90 peak and p50 duration of the last 10 runs per (kind, project); a NULL project groups apart.
    /// A run that stalled and did not exit 0 counts for the peak only, so a hang never looks usual.
    pub fn costs(&self) -> Result<Vec<CostRow>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT kind, project, peak, ended_ms - started_ms,
                    COALESCE(json_extract(queued, '$.stalled_ms'), 0) > 0
                        AND COALESCE(json_extract(queued, '$.exit_code'), -1) != 0
             FROM (
                SELECT kind, project, peak, started_ms, ended_ms, queued,
                       ROW_NUMBER() OVER (PARTITION BY kind, project ORDER BY ended_ms DESC, id DESC) AS rn
                FROM runs
                WHERE NOT (peak = 0 AND ended_ms <= started_ms)
             ) WHERE rn <= 10",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, i64>(2)? as u64,
                row.get::<_, i64>(3)?.max(0) as u64,
                row.get::<_, bool>(4)?,
            ))
        })?;
        let mut groups: BTreeMap<RunKey, Vec<(u64, u64, bool)>> = BTreeMap::new();
        for row in rows {
            let (kind, project, peak, ran_ms, hung) = row?;
            groups
                .entry((kind, project))
                .or_default()
                .push((peak, ran_ms, hung));
        }
        Ok(groups
            .into_iter()
            .filter_map(|((kind, project), runs)| {
                let peaks: Vec<u64> = runs.iter().map(|r| r.0).collect();
                let durations: Vec<u64> = runs.iter().filter(|r| !r.2).map(|r| r.1).collect();
                p90(&peaks).map(|p90_peak| CostRow {
                    kind,
                    project,
                    runs: peaks.len() as u32,
                    p90_peak,
                    p50_ms: p50(&durations).unwrap_or(0),
                })
            })
            .collect())
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn()?
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn()?.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn add_frozen(&self, rows: &[FrozenPid]) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        for r in rows {
            tx.execute(
                "INSERT OR REPLACE INTO frozen (pid, started_ms, root_pid, since_ms) \
                 VALUES (?1,?2,?3,?4)",
                params![r.pid, r.started_ms, r.root_pid, r.since_ms],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn frozen(&self) -> Result<Vec<FrozenPid>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT pid, started_ms, root_pid, since_ms FROM frozen ORDER BY since_ms, pid",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(FrozenPid {
                pid: row.get(0)?,
                started_ms: row.get(1)?,
                root_pid: row.get(2)?,
                since_ms: row.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn clear_frozen(&self, rows: &[(i32, i64)]) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction()?;
        for (pid, started_ms) in rows {
            tx.execute(
                "DELETE FROM frozen WHERE pid = ?1 AND started_ms = ?2",
                params![pid, started_ms],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn prune(&self, now_ms: i64) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            "DELETE FROM samples_10s WHERE ts_ms < ?1",
            params![now_ms - 7 * DAY_MS],
        )?;
        conn.execute(
            "DELETE FROM samples_1m WHERE ts_ms < ?1",
            params![now_ms - 90 * DAY_MS],
        )?;
        conn.execute(
            "DELETE FROM runs WHERE ended_ms < ?1",
            params![now_ms - 180 * DAY_MS],
        )?;
        conn.execute(
            "DELETE FROM storage_reports WHERE finished_ms < ?1",
            params![now_ms - reports::RETENTION_MS],
        )?;
        drop(conn);
        self.drop_report_cache()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use breather_proto::{Pressure, RunSummary, Zone};

    const GB: u64 = 1 << 30;

    fn open() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
        (dir, store)
    }

    fn run(project: Option<&str>, ended_ms: i64, peak: u64) -> FinishedRun {
        FinishedRun {
            kind: "test".into(),
            project: project.map(str::to_owned),
            origin: Origin::Claude,
            argv: vec!["pnpm".into(), "test".into()],
            cwd: "/x".into(),
            started_ms: ended_ms - 1,
            ended_ms,
            peak,
            session: None,
            queued: None,
        }
    }

    fn sample(ts_ms: i64) -> Sample {
        Sample {
            ts_ms,
            mem_total: 16 * GB,
            mem_used: 8 * GB,
            mem_available: 6 * GB,
            mem_compressed: GB,
            swap_used: 0,
            pressure: Pressure::Warn,
            cpu_p: 12.5,
            cpu_e: 3.25,
            load1: 1.5,
            disk_free: 100 * GB,
            zone: Zone::Yellow,
        }
    }

    fn count(store: &Store, table: &str) -> i64 {
        store
            .conn()
            .unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn argv_secrets_never_stored_or_served() {
        let (_dir, store) = open();
        let mut r = run(Some("breather"), 10, GB);
        r.argv = vec!["cargo".into(), "--token=s3cret".into()];
        store.insert_run(&r).unwrap();
        let raw: String = store
            .conn()
            .unwrap()
            .query_row("SELECT argv FROM runs", [], |row| row.get(0))
            .unwrap();
        assert!(!raw.contains("s3cret"), "{raw}");

        store
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO runs (kind, project, origin, argv, cwd, started_ms, ended_ms, peak) \
                 VALUES ('test', 'breather', 'claude', '[\"x\",\"API_KEY=old\"]', '/x', 1, 20, 1)",
                [],
            )
            .unwrap();
        let served = store.recent_runs(10).unwrap();
        assert_eq!(served[0].argv, ["x", "API_KEY=***"]);
        assert_eq!(served[1].argv, ["cargo", "--token=***"]);
    }

    #[test]
    fn costs_use_last_ten_runs() {
        let (_dir, store) = open();
        for i in 1..=12u64 {
            store
                .insert_run(&run(Some("breather"), i as i64, i * GB))
                .unwrap();
        }
        let costs = store.costs().unwrap();
        assert_eq!(costs.len(), 1);
        assert_eq!(costs[0].runs, 10);
        assert_eq!(costs[0].p90_peak, 11 * GB);
    }

    #[test]
    fn null_project_groups_separately() {
        let (_dir, store) = open();
        store.insert_run(&run(Some("breather"), 1, GB)).unwrap();
        store.insert_run(&run(None, 2, 2 * GB)).unwrap();
        assert_eq!(store.costs().unwrap().len(), 2);
    }

    #[test]
    fn recent_runs_round_trip_newest_first() {
        let (_dir, store) = open();
        store.insert_run(&run(Some("breather"), 1, GB)).unwrap();
        store.insert_run(&run(None, 2, 2 * GB)).unwrap();
        let runs = store.recent_runs(1).unwrap();
        assert_eq!(runs, vec![run(None, 2, 2 * GB)]);
        assert_eq!(store.recent_runs(10).unwrap().len(), 2);
    }

    fn run_of(kind: &str, project: Option<&str>, ended_ms: i64) -> FinishedRun {
        FinishedRun {
            kind: kind.into(),
            ..run(project, ended_ms, GB)
        }
    }

    #[test]
    fn runs_for_filters_kind_and_project() {
        let (_dir, store) = open();
        store
            .insert_run(&run_of("tsc", Some("breather"), 1))
            .unwrap();
        store
            .insert_run(&run_of("tsc", Some("breather"), 4))
            .unwrap();
        store.insert_run(&run_of("tsc", None, 2)).unwrap();
        store
            .insert_run(&run_of("vitest", Some("breather"), 3))
            .unwrap();
        let got = store.runs_for("tsc", Some("breather"), 10).unwrap();
        let ended: Vec<i64> = got.iter().map(|r| r.ended_ms).collect();
        assert_eq!(ended, vec![4, 1]);
        assert!(got.iter().all(|r| r.kind == "tsc"));
    }

    #[test]
    fn runs_for_null_project() {
        let (_dir, store) = open();
        store
            .insert_run(&run_of("tsc", Some("breather"), 1))
            .unwrap();
        store.insert_run(&run_of("tsc", None, 2)).unwrap();
        let got = store.runs_for("tsc", None, 10).unwrap();
        assert_eq!(got, vec![run_of("tsc", None, 2)]);
    }

    #[test]
    fn prune_applies_per_table_retention() {
        let (_dir, store) = open();
        store
            .insert_sample(SampleTable::TenSeconds, &sample(0))
            .unwrap();
        store
            .insert_sample(SampleTable::OneMinute, &sample(0))
            .unwrap();
        store.prune(8 * DAY_MS).unwrap();
        assert_eq!(count(&store, "samples_10s"), 0);
        assert_eq!(count(&store, "samples_1m"), 1);
    }

    #[test]
    fn prune_drops_old_runs() {
        let (_dir, store) = open();
        store.insert_run(&run(Some("breather"), 0, GB)).unwrap();
        store
            .insert_run(&run(Some("breather"), 100 * DAY_MS, GB))
            .unwrap();
        store.prune(181 * DAY_MS).unwrap();
        assert_eq!(count(&store, "runs"), 1);
    }

    fn summary() -> RunSummary {
        RunSummary {
            id: 7,
            session: Some("s1".into()),
            waited_ms: 1500,
            ran_ms: 60_000,
            peak: GB,
            exit_code: Some(0),
            stopped: false,
            started_by_timeout: true,
            hint: Some("a tip".into()),
            stalled_ms: 0,
        }
    }

    fn user_version(store: &Store) -> i64 {
        store
            .conn()
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap()
    }

    fn phase1_db(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(&format!(
            "CREATE TABLE samples_10s ({SAMPLE_COLUMNS});
             CREATE TABLE samples_1m ({SAMPLE_COLUMNS});
             CREATE TABLE runs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL, project TEXT, origin TEXT NOT NULL, argv TEXT NOT NULL,
                cwd TEXT NOT NULL, started_ms INTEGER NOT NULL, ended_ms INTEGER NOT NULL,
                peak INTEGER NOT NULL
             );
             CREATE INDEX runs_kind_project_ended ON runs (kind, project, ended_ms);
             INSERT INTO runs (kind, project, origin, argv, cwd, started_ms, ended_ms, peak)
             VALUES ('test', 'breather', 'claude', '[\"pnpm\",\"test\"]', '/x', 1000, 61000, 1073741824);"
        ))
        .unwrap();
    }

    #[test]
    fn migrates_phase1_db() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("breatherd.db");
        phase1_db(&path);
        let store = Store::open(&path).unwrap();
        assert_eq!(user_version(&store), SCHEMA_VERSION);
        let runs = store.recent_runs(10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].queued, None);
        assert_eq!(runs[0].session, None);
        assert_eq!(runs[0].peak, GB);
        assert_eq!(store.costs().unwrap()[0].p50_ms, 60_000);
        store.set_setting("k", "v").unwrap();
        drop(store);

        let again = Store::open(&path).unwrap();
        assert_eq!(user_version(&again), SCHEMA_VERSION);
        assert_eq!(again.recent_runs(10).unwrap().len(), 1);
        assert_eq!(again.setting("k").unwrap().as_deref(), Some("v"));
    }

    #[test]
    fn migrates_v2_db_keeping_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("breatherd.db");
        phase1_db(&path);
        {
            let mut conn = Connection::open(&path).unwrap();
            let tx = conn.transaction().unwrap();
            migrate_v2(&tx).unwrap();
            tx.pragma_update(None, "user_version", 2).unwrap();
            tx.execute("INSERT INTO settings (key, value) VALUES ('k', 'v')", [])
                .unwrap();
            tx.commit().unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(user_version(&store), SCHEMA_VERSION);
        assert_eq!(store.recent_runs(10).unwrap().len(), 1);
        assert_eq!(store.setting("k").unwrap().as_deref(), Some("v"));
        assert!(store.storage_reports(1).unwrap().is_empty());
    }

    #[test]
    fn fresh_db_is_current_version() {
        let (_dir, store) = open();
        assert_eq!(user_version(&store), SCHEMA_VERSION);
    }

    #[test]
    fn queued_run_roundtrip() {
        let (_dir, store) = open();
        let mut r = run(Some("breather"), 10, GB);
        r.session = Some("s1".into());
        r.queued = Some(summary());
        store.insert_run(&r).unwrap();
        assert_eq!(store.recent_runs(10).unwrap(), vec![r]);
    }

    #[test]
    fn never_started_run_is_not_recorded() {
        let (_dir, store) = open();
        let mut r = run(Some("breather"), 10, 0);
        r.started_ms = 0;
        r.queued = Some(RunSummary {
            ran_ms: 0,
            peak: 0,
            exit_code: None,
            ..summary()
        });
        store.insert_run(&r).unwrap();
        assert_eq!(count(&store, "runs"), 0);
        assert!(store.costs().unwrap().is_empty());
    }

    #[test]
    fn costs_include_p50_duration() {
        let (_dir, store) = open();
        for min in 1..=10i64 {
            let mut r = run(Some("breather"), min * 1_000_000, GB);
            r.started_ms = r.ended_ms - min * 60_000;
            store.insert_run(&r).unwrap();
        }
        assert_eq!(store.costs().unwrap()[0].p50_ms, 300_000);
    }

    fn timed(
        end_min: i64,
        ran_min: i64,
        peak: u64,
        stalled_ms: u64,
        exit: Option<i32>,
    ) -> FinishedRun {
        let mut r = run(Some("breather"), end_min * 1_000_000, peak);
        r.started_ms = r.ended_ms - ran_min * 60_000;
        r.queued = Some(RunSummary {
            ran_ms: (ran_min * 60_000) as u64,
            stalled_ms,
            exit_code: exit,
            ..summary()
        });
        r
    }

    #[test]
    fn hung_runs_are_left_out_of_p50() {
        let (_dir, store) = open();
        for end in 1..=3 {
            store.insert_run(&timed(end, 5, GB, 0, Some(0))).unwrap();
        }
        store
            .insert_run(&timed(4, 180, 9 * GB, 600_000, None))
            .unwrap();
        store
            .insert_run(&timed(5, 60, GB, 600_000, Some(0)))
            .unwrap();
        let row = &store.costs().unwrap()[0];
        assert_eq!(row.p50_ms, 300_000, "p50 of 5, 5, 5, 60 min");
        assert_eq!(
            (row.runs, row.p90_peak),
            (5, 9 * GB),
            "the hung run's peak counts"
        );

        // Here the hung runs would move the median, so leaving them out shows.
        let (_dir, store) = open();
        for end in 1..=2 {
            store.insert_run(&timed(end, 5, GB, 0, Some(0))).unwrap();
        }
        for end in 3..=5 {
            store
                .insert_run(&timed(end, 180, GB, 600_000, Some(1)))
                .unwrap();
        }
        assert_eq!(store.costs().unwrap()[0].p50_ms, 300_000);
    }

    #[test]
    fn settings_roundtrip() {
        let (_dir, store) = open();
        assert_eq!(store.setting("freeze").unwrap(), None);
        store.set_setting("freeze", "on").unwrap();
        store.set_setting("freeze", "off").unwrap();
        assert_eq!(store.setting("freeze").unwrap().as_deref(), Some("off"));
    }

    #[test]
    fn frozen_add_list_clear() {
        let (_dir, store) = open();
        let row = |pid, started_ms| FrozenPid {
            pid,
            started_ms,
            root_pid: 1,
            since_ms: 5,
        };
        store.add_frozen(&[row(10, 100), row(11, 100)]).unwrap();
        store.add_frozen(&[row(10, 100)]).unwrap();
        assert_eq!(store.frozen().unwrap().len(), 2);
        store.clear_frozen(&[(10, 100), (99, 1)]).unwrap();
        assert_eq!(store.frozen().unwrap(), vec![row(11, 100)]);
    }

    #[test]
    fn migrates_v3_db_keeping_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("breatherd.db");
        phase1_db(&path);
        {
            let mut conn = Connection::open(&path).unwrap();
            let tx = conn.transaction().unwrap();
            migrate_v2(&tx).unwrap();
            migrate_v3(&tx).unwrap();
            tx.pragma_update(None, "user_version", 3).unwrap();
            tx.execute("INSERT INTO settings (key, value) VALUES ('k', 'v')", [])
                .unwrap();
            tx.commit().unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(user_version(&store), 4);
        assert_eq!(SCHEMA_VERSION, 4);
        assert_eq!(store.recent_runs(10).unwrap().len(), 1);
        assert_eq!(store.setting("k").unwrap().as_deref(), Some("v"));
        assert!(store.inbox_sessions().unwrap().is_empty());
    }

    fn session(id: &str) -> crate::inbox::Session {
        let ev = breather_proto::inbox::InboxEvent {
            event: breather_proto::inbox::HookEvent::Stop,
            session_id: id.into(),
            cwd: "/w/app".into(),
            agent_id: None,
            notification_type: None,
            tool_name: None,
            pid: Some(42),
            parent_pid: None,
            keys: vec![],
        };
        crate::inbox::Session::new(&ev, 7)
    }

    #[test]
    fn inbox_sessions_round_trip_and_skip_bad_json() {
        let (_dir, store) = open();
        let mut a = session("a");
        store.save_inbox_session(&a).unwrap();
        store.save_inbox_session(&session("b")).unwrap();
        a.title = Some("Fix login".into());
        a.pid_started_ms = Some(99);
        store.save_inbox_session(&a).unwrap();
        store
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO inbox_sessions (session_id, json) VALUES ('bad', '{not json')",
                [],
            )
            .unwrap();
        let mut got = store.inbox_sessions().unwrap();
        got.sort_by(|x, y| x.id.cmp(&y.id));
        assert_eq!(got, vec![a, session("b")]);
        store.delete_inbox_session("b").unwrap();
        store.delete_inbox_session("missing").unwrap();
        let ids: Vec<String> = store
            .inbox_sessions()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, vec!["a"]);
    }
}
