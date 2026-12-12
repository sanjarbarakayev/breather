use std::collections::HashSet;

use breather_proto::Job;

use super::{Key, resumed_text};
use crate::store::FrozenPid;

/// Frozen work keeps its memory, so it may itself hold the zone out of green: after this long
/// it is resumed anyway.
pub const FROZEN_MAX_MS: i64 = 15 * 60_000;

/// Every process breatherd keeps stopped, mirrored in the store's `frozen` table.
#[derive(Default)]
pub struct Frozen {
    rows: Vec<FrozenPid>,
}

impl Frozen {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn rows(&self) -> &[FrozenPid] {
        &self.rows
    }

    pub fn roots(&self) -> HashSet<i32> {
        self.rows.iter().map(|r| r.root_pid).collect()
    }

    /// True when this exact process (pid and start time) is held stopped.
    pub fn holds(&self, pid: i32, started_ms: i64) -> bool {
        self.rows
            .iter()
            .any(|r| r.pid == pid && r.started_ms == started_ms)
    }

    pub fn add(&mut self, rows: Vec<FrozenPid>) {
        self.rows.extend(rows);
    }

    pub fn take_all(&mut self) -> Vec<FrozenPid> {
        std::mem::take(&mut self.rows)
    }

    pub fn take_root(&mut self, root: i32) -> Vec<FrozenPid> {
        let (taken, kept) = std::mem::take(&mut self.rows)
            .into_iter()
            .partition(|r| r.root_pid == root);
        self.rows = kept;
        taken
    }

    pub fn remove(&mut self, gone: &[Key]) {
        self.rows.retain(|r| !gone.contains(&(r.pid, r.started_ms)));
    }
}

/// `(pid, start)` keys of rows.
pub fn keys(rows: &[FrozenPid]) -> Vec<Key> {
    rows.iter().map(|r| (r.pid, r.started_ms)).collect()
}

/// Frozen work to resume before green, with the notice for its session if it gets one.
#[derive(Debug, PartialEq)]
pub struct Release {
    pub root: i32,
    pub notice: Option<(String, String)>,
}

/// Roots to resume now: the root process ended (nothing left to hold), the owning session
/// ended, or the job has been frozen for `FROZEN_MAX_MS`.
pub fn overdue(
    frozen: &Frozen,
    outside: &[Job],
    session_live: &dyn Fn(&str) -> bool,
    now_ms: i64,
) -> Vec<Release> {
    let mut roots: Vec<i32> = frozen.roots().into_iter().collect();
    roots.sort_unstable();
    roots
        .into_iter()
        .filter_map(|root| {
            let rows = frozen.rows.iter().filter(|r| r.root_pid == root);
            let since = rows.clone().map(|r| r.since_ms).min()?;
            let Some(root_row) = rows.clone().find(|r| r.pid == root) else {
                return Some(Release { root, notice: None });
            };
            let job = outside
                .iter()
                .find(|j| j.pid == root && j.started_ms == root_row.started_ms);
            let live_session = job
                .and_then(|j| j.session.as_deref())
                .map(|s| (s, session_live(s)));
            if let Some((_, false)) = live_session {
                return Some(Release { root, notice: None });
            }
            (now_ms - since >= FROZEN_MAX_MS).then(|| Release {
                root,
                notice: job
                    .zip(live_session)
                    .map(|(j, (s, _))| (s.to_owned(), resumed_text(j))),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use breather_proto::Origin;

    use super::*;

    fn row(pid: i32, started_ms: i64, root_pid: i32) -> FrozenPid {
        FrozenPid {
            pid,
            started_ms,
            root_pid,
            since_ms: 1000,
        }
    }

    fn job(pid: i32, started_ms: i64, session: Option<&str>) -> Job {
        Job {
            pid,
            kind: "gate".into(),
            project: Some("breather".into()),
            cwd: "/".into(),
            argv: vec!["pnpm".into(), "gate".into()],
            origin: Origin::Claude,
            started_ms,
            footprint: 0,
            peak: 0,
            queue_id: None,
            session: session.map(str::to_owned),
            frozen: true,
            flagged: false,
        }
    }

    #[test]
    fn frozen_table_by_root_and_key() {
        let mut f = Frozen::new();
        f.add(vec![row(10, 100, 10), row(11, 110, 10), row(20, 200, 20)]);
        assert_eq!(f.roots(), HashSet::from([10, 20]));
        assert!(f.holds(10, 100));
        assert!(!f.holds(10, 999));
        f.remove(&[(11, 110)]);
        assert_eq!(f.take_root(10), [row(10, 100, 10)]);
        assert_eq!(f.take_all(), [row(20, 200, 20)]);
        assert!(f.rows().is_empty());
    }

    fn frozen() -> Frozen {
        let mut f = Frozen::new();
        f.add(vec![row(10, 100, 10), row(11, 110, 10)]);
        f
    }

    #[test]
    fn resumed_after_fifteen_minutes_with_a_notice() {
        let f = frozen();
        let jobs = [job(10, 100, Some("s1"))];
        assert!(overdue(&f, &jobs, &|_| true, 1000 + FROZEN_MAX_MS - 1).is_empty());
        let got = overdue(&f, &jobs, &|_| true, 1000 + FROZEN_MAX_MS);
        assert_eq!(
            got,
            [Release {
                root: 10,
                notice: Some(("s1".into(), resumed_text(&jobs[0]))),
            }]
        );
        assert!(
            resumed_text(&jobs[0])
                .starts_with("breather: resumed `pnpm gate` (gate, breather) after 15")
        );
    }

    #[test]
    fn resumed_at_once_when_the_session_ended() {
        let f = frozen();
        let jobs = [job(10, 100, Some("s1"))];
        assert_eq!(
            overdue(&f, &jobs, &|s| s != "s1", 1001),
            [Release {
                root: 10,
                notice: None
            }]
        );
    }

    #[test]
    fn timeout_without_session_or_job_has_no_notice() {
        let f = frozen();
        let late = 1000 + FROZEN_MAX_MS;
        let no_session = [job(10, 100, None)];
        assert_eq!(overdue(&f, &no_session, &|_| true, late)[0].notice, None);
        // Missed by this scan: still resumed on time, just without a notice.
        assert_eq!(overdue(&f, &[], &|_| true, late)[0].notice, None);
        assert!(overdue(&f, &[], &|_| true, 1001).is_empty());
    }

    #[test]
    fn children_of_an_ended_root_are_resumed_at_once() {
        let mut f = Frozen::new();
        f.add(vec![row(11, 110, 10)]);
        assert_eq!(
            overdue(&f, &[], &|_| true, 1001),
            [Release {
                root: 10,
                notice: None
            }]
        );
    }

    #[test]
    fn reused_root_pid_is_not_the_frozen_job() {
        let f = frozen();
        // Same pid, other start: its session says nothing about the frozen job.
        let jobs = [job(10, 999, Some("s1"))];
        assert!(overdue(&f, &jobs, &|_| false, 1001).is_empty());
    }
}
