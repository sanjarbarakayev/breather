//! Storage reports written by `breather storage`, kept 90 days.
//!
//! The newest full report and the recent summaries stay in memory: Breather.app asks every
//! minute, and parsing every stored report for each ask would cost more than the answer.

use anyhow::Result;
use breather_proto::storage::{Report, ReportSummary, RunKind};
use rusqlite::params;

use super::Store;

pub(super) const RETENTION_MS: i64 = 90 * super::DAY_MS;
/// History entries breatherd hands out; Breather.app shows a week.
pub const LOG_MAX: usize = 20;

/// Filled on first use, kept in step by every write, dropped by a prune.
#[derive(Default)]
pub(super) struct Cache {
    newest_full: Option<Report>,
    /// Newest first, at most `LOG_MAX`.
    recent: Vec<ReportSummary>,
}

fn full(kind: RunKind) -> bool {
    matches!(kind, RunKind::Scan | RunKind::Clean | RunKind::DryRun)
}

impl Cache {
    fn add(&mut self, r: &Report) {
        if full(r.kind)
            && self
                .newest_full
                .as_ref()
                .is_none_or(|n| r.finished_ms >= n.finished_ms)
        {
            self.newest_full = Some(r.clone());
        }
        // Same order as the table: newest finish first, the later write first on a tie.
        let at = self
            .recent
            .iter()
            .position(|s| s.finished_ms <= r.finished_ms)
            .unwrap_or(self.recent.len());
        self.recent.insert(at, ReportSummary::of(r));
        self.recent.truncate(LOG_MAX);
    }
}

impl Store {
    /// Stores the report bounded to what is shown, so no answer outgrows a frame.
    pub fn insert_storage_report(&self, r: &Report) -> Result<()> {
        let r = r.bounded();
        self.conn()?.execute(
            "INSERT INTO storage_reports (started_ms, finished_ms, json) VALUES (?1, ?2, ?3)",
            params![r.started_ms, r.finished_ms, serde_json::to_string(&r)?],
        )?;
        if let Some(cache) = self.report_cache()?.as_mut() {
            cache.add(&r);
        }
        Ok(())
    }

    /// Newest first. A row that no longer parses is skipped, so one bad report cannot hide the rest.
    pub fn storage_reports(&self, limit: u32) -> Result<Vec<Report>> {
        let mut out = Vec::new();
        self.each_report(|r| {
            out.push(r);
            out.len() < limit as usize
        })?;
        Ok(out)
    }

    /// The newest Scan, Clean or DryRun report: the worktrees as last seen.
    pub fn newest_full_report(&self) -> Result<Option<Report>> {
        self.with_cache(|c| c.newest_full.clone())
    }

    /// Summaries of the newest runs, at most `LOG_MAX`.
    pub fn storage_log(&self, limit: usize) -> Result<Vec<ReportSummary>> {
        self.with_cache(|c| c.recent.iter().take(limit.min(LOG_MAX)).cloned().collect())
    }

    pub(super) fn drop_report_cache(&self) -> Result<()> {
        *self.report_cache()? = None;
        Ok(())
    }

    fn report_cache(&self) -> Result<std::sync::MutexGuard<'_, Option<Cache>>> {
        self.reports
            .lock()
            .map_err(|_| anyhow::anyhow!("report cache mutex poisoned"))
    }

    fn with_cache<T>(&self, read: impl FnOnce(&Cache) -> T) -> Result<T> {
        let mut guard = self.report_cache()?;
        if let Some(cache) = guard.as_ref() {
            return Ok(read(cache));
        }
        let mut cache = Cache::default();
        // Newest first: stop once the history is full and a full report is found.
        self.each_report(|r| {
            if cache.recent.len() < LOG_MAX {
                cache.recent.push(ReportSummary::of(&r));
            }
            if cache.newest_full.is_none() && full(r.kind) {
                cache.newest_full = Some(r);
            }
            cache.recent.len() < LOG_MAX || cache.newest_full.is_none()
        })?;
        let out = read(&cache);
        *guard = Some(cache);
        Ok(out)
    }

    /// Parses stored reports newest first until `more` says stop.
    fn each_report(&self, mut more: impl FnMut(Report) -> bool) -> Result<()> {
        let conn = self.conn()?;
        let mut stmt =
            conn.prepare("SELECT json FROM storage_reports ORDER BY finished_ms DESC, id DESC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for json in rows {
            if let Ok(report) = serde_json::from_str::<Report>(&json?)
                && !more(report)
            {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use breather_proto::storage::RunKind;

    use super::*;
    use crate::store::DAY_MS;

    fn open() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
        (dir, store)
    }

    fn report(kind: RunKind, finished_ms: i64) -> Report {
        Report {
            kind,
            started_ms: finished_ms - 1,
            finished_ms,
            free_before: Some(1),
            free_after: Some(2),
            steps: vec![],
            worktrees: vec![],
            categories: vec![],
            log: vec![],
        }
    }

    #[test]
    fn storage_write_then_report() {
        let (_dir, store) = open();
        assert!(store.storage_reports(1).unwrap().is_empty());
        let r = report(RunKind::Clean, 10);
        store.insert_storage_report(&r).unwrap();
        assert_eq!(store.storage_reports(1).unwrap(), vec![r]);
    }

    #[test]
    fn storage_reports_newest_first() {
        let (_dir, store) = open();
        for (kind, at) in [(RunKind::Scan, 5), (RunKind::Clean, 30), (RunKind::Act, 20)] {
            store.insert_storage_report(&report(kind, at)).unwrap();
        }
        let got: Vec<i64> = store
            .storage_reports(10)
            .unwrap()
            .iter()
            .map(|r| r.finished_ms)
            .collect();
        assert_eq!(got, vec![30, 20, 5]);
        assert_eq!(store.storage_reports(2).unwrap().len(), 2);
    }

    #[test]
    fn corrupt_row_is_skipped() {
        let (_dir, store) = open();
        store
            .insert_storage_report(&report(RunKind::Scan, 5))
            .unwrap();
        store
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO storage_reports (started_ms, finished_ms, json) VALUES (1, 9, '{')",
                [],
            )
            .unwrap();
        assert_eq!(store.storage_reports(10).unwrap().len(), 1);
    }

    #[test]
    fn newest_full_report_skips_acts_and_stays_in_memory() {
        let (_dir, store) = open();
        store
            .insert_storage_report(&report(RunKind::Scan, 5))
            .unwrap();
        store
            .insert_storage_report(&report(RunKind::Act, 10))
            .unwrap();
        assert_eq!(
            store.newest_full_report().unwrap().map(|r| r.finished_ms),
            Some(5)
        );
        // Served from memory: the table is not read again.
        store
            .conn()
            .unwrap()
            .execute("DELETE FROM storage_reports", [])
            .unwrap();
        assert_eq!(
            store.newest_full_report().unwrap().map(|r| r.finished_ms),
            Some(5)
        );
        assert_eq!(store.storage_log(20).unwrap().len(), 2);
        // A newer full report replaces it; an older one does not.
        store
            .insert_storage_report(&report(RunKind::Clean, 20))
            .unwrap();
        store
            .insert_storage_report(&report(RunKind::Scan, 15))
            .unwrap();
        assert_eq!(
            store.newest_full_report().unwrap().map(|r| r.finished_ms),
            Some(20)
        );
        let ends: Vec<i64> = store
            .storage_log(20)
            .unwrap()
            .iter()
            .map(|s| s.finished_ms)
            .collect();
        assert_eq!(ends, vec![20, 15, 10, 5]);
    }

    #[test]
    fn storage_log_is_summaries_and_at_most_20() {
        let (_dir, store) = open();
        for at in 1..=30 {
            store
                .insert_storage_report(&report(RunKind::Clean, at))
                .unwrap();
        }
        let log = store.storage_log(50).unwrap();
        assert_eq!(log.len(), 20);
        assert_eq!(log[0].finished_ms, 30);
    }

    #[test]
    fn stored_report_is_bounded() {
        use breather_proto::storage::{Kind, Reason, Verdict, WorktreeRow};
        let (_dir, store) = open();
        let mut r = report(RunKind::Scan, 5);
        r.worktrees = vec![WorktreeRow {
            path: "/w".into(),
            repo: "/r".into(),
            kind: Kind::Agent,
            branch: None,
            head: "a".repeat(40),
            verdict: Verdict::Decide,
            reasons: vec![Reason::LocalFiles {
                names: (0..100).map(|n| format!("f{n}")).collect(),
                more: 0,
            }],
            size_estimate: 1,
            last_active_ms: None,
            session_titles: vec![],
            snoozed_until_ms: None,
            outcome: None,
        }];
        store.insert_storage_report(&r).unwrap();
        let stored = store.storage_reports(1).unwrap();
        assert_eq!(
            stored[0].worktrees[0].reasons,
            r.bounded().worktrees[0].reasons
        );
        assert_ne!(stored[0], r);
    }

    #[test]
    fn prune_drops_reports_older_than_90_days() {
        let (_dir, store) = open();
        store
            .insert_storage_report(&report(RunKind::Clean, DAY_MS))
            .unwrap();
        store
            .insert_storage_report(&report(RunKind::Clean, 50 * DAY_MS))
            .unwrap();
        store.prune(92 * DAY_MS).unwrap();
        let left = store.storage_reports(10).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].finished_ms, 50 * DAY_MS);
    }
}
