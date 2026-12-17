//! Storage reports written by `breather storage`, kept 90 days.
//!
//! The newest full report and the recent summaries stay in memory: Breather.app asks every
//! minute, and parsing every stored report for each ask would cost more than the answer.

use anyhow::Result;
use breather_proto::storage::{Report, ReportSummary, RunKind, RunOrigin};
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

/// The `origin` column: NULL on rows from before it existed.
fn origin_text(o: RunOrigin) -> &'static str {
    match o {
        RunOrigin::Auto => "auto",
        RunOrigin::Manual => "manual",
    }
}

fn origin_of(text: Option<&str>) -> RunOrigin {
    match text {
        Some("manual") => RunOrigin::Manual,
        _ => RunOrigin::Auto,
    }
}

impl Cache {
    fn add(&mut self, r: &Report, origin: RunOrigin) {
        if full(r.kind)
            && self
                .newest_full
                .as_ref()
                .is_none_or(|n| r.finished_ms >= n.finished_ms)
        {
            self.newest_full = Some(r.clone());
        }
        // A removal updates the sizes the app shows now, without a new scan.
        if r.kind == RunKind::Remove
            && let Some(full) = &self.newest_full
        {
            self.newest_full = Some(full.after_removal(r));
        }
        // Same order as the table: newest finish first, the later write first on a tie.
        let at = self
            .recent
            .iter()
            .position(|s| s.finished_ms <= r.finished_ms)
            .unwrap_or(self.recent.len());
        self.recent
            .insert(at, ReportSummary::of(r).with_origin(origin));
        self.recent.truncate(LOG_MAX);
    }
}

impl Store {
    /// Stores the report bounded to what is shown, so no answer outgrows a frame, with who
    /// started its run.
    pub fn insert_storage_report(&self, r: &Report, origin: RunOrigin) -> Result<()> {
        let r = r.bounded();
        self.conn()?.execute(
            "INSERT INTO storage_reports (started_ms, finished_ms, json, origin) \
             VALUES (?1, ?2, ?3, ?4)",
            params![
                r.started_ms,
                r.finished_ms,
                serde_json::to_string(&r)?,
                origin_text(origin)
            ],
        )?;
        if let Some(cache) = self.report_cache()?.as_mut() {
            cache.add(&r, origin);
        }
        Ok(())
    }

    /// Newest first. A row that no longer parses is skipped, so one bad report cannot hide the rest.
    pub fn storage_reports(&self, limit: u32) -> Result<Vec<Report>> {
        let mut out = Vec::new();
        self.each_report(|r, _| {
            out.push(r);
            out.len() < limit as usize
        })?;
        Ok(out)
    }

    /// The newest Scan, Clean or DryRun report, with later removals taken out of its categories.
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
        // Removals newer than the full report, newest first, to apply on top of it.
        let mut removals = Vec::new();
        // Newest first: stop once the history is full and a full report is found.
        self.each_report(|r, origin| {
            if cache.recent.len() < LOG_MAX {
                cache.recent.push(ReportSummary::of(&r).with_origin(origin));
            }
            if cache.newest_full.is_none() {
                if full(r.kind) {
                    cache.newest_full = Some(r);
                } else if r.kind == RunKind::Remove {
                    removals.push(r);
                }
            }
            cache.recent.len() < LOG_MAX || cache.newest_full.is_none()
        })?;
        cache.newest_full = cache.newest_full.map(|full| {
            removals
                .iter()
                .rev()
                .fold(full, |acc, removal| acc.after_removal(removal))
        });
        let out = read(&cache);
        *guard = Some(cache);
        Ok(out)
    }

    /// Parses stored reports newest first until `more` says stop.
    fn each_report(&self, mut more: impl FnMut(Report, RunOrigin) -> bool) -> Result<()> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT json, origin FROM storage_reports ORDER BY finished_ms DESC, id DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?;
        for row in rows {
            let (json, origin) = row?;
            if let Ok(report) = serde_json::from_str::<Report>(&json)
                && !more(report, origin_of(origin.as_deref()))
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
    fn the_log_keeps_each_run_origin_across_a_restart_and_old_rows_read_as_auto() {
        let (dir, store) = open();
        store
            .insert_storage_report(&report(RunKind::Clean, 10), RunOrigin::Manual)
            .unwrap();
        store
            .insert_storage_report(&report(RunKind::Clean, 20), RunOrigin::Auto)
            .unwrap();
        // A row written before the column existed.
        store
            .conn()
            .unwrap()
            .execute(
                "INSERT INTO storage_reports (started_ms, finished_ms, json) VALUES (29, 30, ?1)",
                [serde_json::to_string(&report(RunKind::Clean, 30)).unwrap()],
            )
            .unwrap();
        drop(store);
        let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
        let origins: Vec<RunOrigin> = store
            .storage_log(10)
            .unwrap()
            .iter()
            .map(|s| s.origin)
            .collect();
        assert_eq!(
            origins,
            [RunOrigin::Auto, RunOrigin::Auto, RunOrigin::Manual]
        );
    }

    #[test]
    fn storage_write_then_report() {
        let (_dir, store) = open();
        assert!(store.storage_reports(1).unwrap().is_empty());
        let r = report(RunKind::Clean, 10);
        store.insert_storage_report(&r, RunOrigin::Auto).unwrap();
        assert_eq!(store.storage_reports(1).unwrap(), vec![r]);
    }

    #[test]
    fn storage_reports_newest_first() {
        let (_dir, store) = open();
        for (kind, at) in [(RunKind::Scan, 5), (RunKind::Clean, 30), (RunKind::Act, 20)] {
            store
                .insert_storage_report(&report(kind, at), RunOrigin::Auto)
                .unwrap();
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
            .insert_storage_report(&report(RunKind::Scan, 5), RunOrigin::Auto)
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
            .insert_storage_report(&report(RunKind::Scan, 5), RunOrigin::Auto)
            .unwrap();
        store
            .insert_storage_report(&report(RunKind::Act, 10), RunOrigin::Auto)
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
            .insert_storage_report(&report(RunKind::Clean, 20), RunOrigin::Auto)
            .unwrap();
        store
            .insert_storage_report(&report(RunKind::Scan, 15), RunOrigin::Auto)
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
    fn a_removal_updates_the_full_report_now_and_after_a_restart() {
        use breather_proto::storage::{
            Category, CategoryEntry, CategoryKind, Skip, StepKind, StepResult,
        };
        let entry = |path: &str, size| CategoryEntry {
            path: path.into(),
            label: path.into(),
            size: Some(size),
            touched_ms: None,
            removable: true,
            blocked: None,
        };
        let caches = |entries: Vec<CategoryEntry>, size| Category {
            kind: CategoryKind::LibraryCaches,
            label: None,
            size_estimate: Some(size),
            skipped: None,
            entries,
            entries_more: 0,
        };
        let (dir, store) = open();
        let mut scan = report(RunKind::Scan, 5);
        scan.categories = vec![caches(vec![entry("/c/a", 70), entry("/c/b", 30)], 100)];
        store.insert_storage_report(&scan, RunOrigin::Auto).unwrap();
        let step = |path, skipped| StepResult {
            kind: StepKind::Remove,
            freed_measured: None,
            detail: String::new(),
            skipped,
            paths: vec![],
            entry: Some(entry(path, 1)),
            units: Vec::new(),
        };
        let mut removal = report(RunKind::Remove, 10);
        removal.categories = vec![caches(vec![], 0)];
        removal.steps = vec![step("/c/a", None), step("/c/b", Some(Skip::InUse))];
        store
            .insert_storage_report(&removal, RunOrigin::Auto)
            .unwrap();

        let want = caches(vec![entry("/c/b", 30)], 30);
        let shown = |s: &Store| s.newest_full_report().unwrap().unwrap().categories;
        assert_eq!(shown(&store), vec![want.clone()]);
        // A fresh cache rebuilt from the table applies the removal again.
        let reopened = Store::open(&dir.path().join("breatherd.db")).unwrap();
        assert_eq!(shown(&reopened), vec![want]);
        assert_eq!(reopened.storage_log(1).unwrap()[0].kind, RunKind::Remove);
        // A later scan replaces it as measured.
        reopened
            .insert_storage_report(&report(RunKind::Scan, 20), RunOrigin::Auto)
            .unwrap();
        assert!(shown(&reopened).is_empty());
    }

    #[test]
    fn storage_log_is_summaries_and_at_most_20() {
        let (_dir, store) = open();
        for at in 1..=30 {
            store
                .insert_storage_report(&report(RunKind::Clean, at), RunOrigin::Auto)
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
        store.insert_storage_report(&r, RunOrigin::Auto).unwrap();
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
            .insert_storage_report(&report(RunKind::Clean, DAY_MS), RunOrigin::Auto)
            .unwrap();
        store
            .insert_storage_report(&report(RunKind::Clean, 50 * DAY_MS), RunOrigin::Auto)
            .unwrap();
        store.prune(92 * DAY_MS).unwrap();
        let left = store.storage_reports(10).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].finished_ms, 50 * DAY_MS);
    }
}
