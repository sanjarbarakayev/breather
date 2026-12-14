//! Schema migrations, keyed by `PRAGMA user_version`.

use anyhow::Result;
use rusqlite::{Connection, Transaction};

pub(super) const SCHEMA_VERSION: i64 = 6;

const SAMPLE_COLUMNS: &str = "ts_ms INTEGER PRIMARY KEY, mem_total INTEGER NOT NULL, \
    mem_used INTEGER NOT NULL, mem_available INTEGER NOT NULL, mem_compressed INTEGER NOT NULL, \
    swap_used INTEGER NOT NULL, pressure TEXT NOT NULL, cpu_p REAL NOT NULL, cpu_e REAL NOT NULL, \
    load1 REAL NOT NULL, disk_free INTEGER NOT NULL, zone TEXT NOT NULL";

/// Databases from before versioning have user_version 0; the base tables are created if missing, then each
/// later version's additions run once, all inside one transaction.
pub(super) fn migrate(conn: &mut Connection) -> Result<()> {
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
    if version < 4 {
        migrate_v4(&tx)?;
    }
    if version < 5 {
        migrate_v5(&tx)?;
    }
    if version < 6 {
        migrate_v6(&tx)?;
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

/// A separate step because v5 already shipped to a live database without this column.
fn migrate_v6(tx: &Transaction<'_>) -> Result<()> {
    for table in ["samples_10s", "samples_1m"] {
        tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN swapin_avg REAL;"))?;
    }
    Ok(())
}

/// Nullable, so rows from before v5 read as unknown and a v4 binary can still insert.
pub(super) fn migrate_v5(tx: &Transaction<'_>) -> Result<()> {
    for table in ["samples_10s", "samples_1m"] {
        tx.execute_batch(&format!(
            "ALTER TABLE {table} ADD COLUMN swapin_rate REAL;
             ALTER TABLE {table} ADD COLUMN decompression_rate REAL;
             ALTER TABLE {table} ADD COLUMN zone_reasons TEXT;"
        ))?;
    }
    Ok(())
}

pub(super) fn migrate_v4(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS inbox_sessions (
            session_id TEXT PRIMARY KEY,
            json TEXT NOT NULL
         );",
    )?;
    Ok(())
}

pub(super) fn migrate_v3(tx: &Transaction<'_>) -> Result<()> {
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

pub(super) fn migrate_v2(tx: &Transaction<'_>) -> Result<()> {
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

#[cfg(test)]
pub(super) mod tests {
    use std::path::Path;

    use super::super::Store;
    use super::*;

    const GB: u64 = 1 << 30;

    pub(in crate::store) fn user_version(store: &Store) -> i64 {
        store
            .conn()
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap()
    }

    pub(in crate::store) fn phase1_db(path: &Path) {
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
        assert_eq!(user_version(&store), SCHEMA_VERSION);
        assert_eq!(store.recent_runs(10).unwrap().len(), 1);
        assert_eq!(store.setting("k").unwrap().as_deref(), Some("v"));
        assert!(store.inbox_sessions().unwrap().is_empty());
    }

    fn columns(store: &Store, table: &str) -> Vec<String> {
        let conn = store.conn().unwrap();
        let mut stmt = conn
            .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn migrates_v5_db_adding_swapin_avg_and_keeping_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("breatherd.db");
        phase1_db(&path);
        {
            let mut conn = Connection::open(&path).unwrap();
            let tx = conn.transaction().unwrap();
            migrate_v2(&tx).unwrap();
            migrate_v3(&tx).unwrap();
            migrate_v4(&tx).unwrap();
            migrate_v5(&tx).unwrap();
            tx.pragma_update(None, "user_version", 5).unwrap();
            tx.execute_batch(
                "INSERT INTO settings (key, value) VALUES ('k', 'v');
                 INSERT INTO samples_10s VALUES
                    (60000, 1, 1, 1, 1, 0, 'normal', 1, 1, 1, 1, 'red', 900, 4000, 'swapins');
                 INSERT INTO samples_1m VALUES
                    (60000, 1, 1, 1, 1, 0, 'normal', 1, 1, 1, 1, 'red', 900, 4000, 'swapins');",
            )
            .unwrap();
            tx.commit().unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(user_version(&store), 6);
        for table in ["samples_10s", "samples_1m"] {
            assert!(columns(&store, table).contains(&"swapin_avg".to_owned()));
            let (rate, avg): (f64, Option<f64>) = store
                .conn()
                .unwrap()
                .query_row(
                    &format!("SELECT swapin_rate, swapin_avg FROM {table} WHERE ts_ms = 60000"),
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!((rate, avg), (900.0, None));
        }
        assert_eq!(store.recent_runs(10).unwrap().len(), 1);
        assert_eq!(store.setting("k").unwrap().as_deref(), Some("v"));
    }

    #[test]
    fn fresh_db_is_current_version() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
        assert_eq!(user_version(&store), SCHEMA_VERSION);
    }
}
