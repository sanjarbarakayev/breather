use std::collections::HashMap;

use breather_proto::{FinishedRun, Job};

type Key = (i32, i64);

struct Entry {
    job: Job,
    last_seen_ms: i64,
    missed: bool,
}

#[derive(Default)]
pub struct Tracker {
    live: HashMap<Key, Entry>,
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// True while any run is tracked, including one missed for a single scan:
    /// admission must not read that gap as a free slot.
    pub fn any_live(&self) -> bool {
        !self.live.is_empty()
    }

    /// Drops jobs that became queue work: their run stream records them, not the tracker.
    pub fn forget(&mut self, keys: impl IntoIterator<Item = Key>) {
        for key in keys {
            self.live.remove(&key);
        }
    }

    /// Returns the current jobs with their running peak, and the runs that
    /// disappeared. A run missing from one scan is kept (a transient read can
    /// drop a process); missing from two in a row it is finished at its last sighting.
    pub fn update(&mut self, now_ms: i64, jobs: &[Job]) -> (Vec<Job>, Vec<FinishedRun>) {
        let mut next: HashMap<Key, Entry> = HashMap::with_capacity(jobs.len());
        let mut out = Vec::with_capacity(jobs.len());
        for job in jobs {
            let key = (job.pid, job.started_ms);
            let prior = self.live.get(&key).map_or(0, |e| e.job.peak);
            let mut tracked = job.clone();
            tracked.peak = prior.max(job.peak).max(job.footprint);
            out.push(tracked.clone());
            next.insert(
                key,
                Entry {
                    job: tracked,
                    last_seen_ms: now_ms,
                    missed: false,
                },
            );
        }
        let mut finished = Vec::new();
        for (key, entry) in std::mem::take(&mut self.live) {
            if next.contains_key(&key) {
                continue;
            }
            if entry.missed {
                let j = entry.job;
                finished.push(FinishedRun {
                    kind: j.kind,
                    project: j.project,
                    origin: j.origin,
                    argv: j.argv,
                    cwd: j.cwd,
                    started_ms: j.started_ms,
                    ended_ms: entry.last_seen_ms,
                    peak: j.peak,
                    session: j.session,
                    queued: None,
                });
            } else {
                next.insert(
                    key,
                    Entry {
                        missed: true,
                        ..entry
                    },
                );
            }
        }
        self.live = next;
        (out, finished)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use breather_proto::Origin;

    const GB: u64 = 1 << 30;

    fn job(pid: i32, started_ms: i64, footprint: u64) -> Job {
        Job {
            pid,
            kind: "test".into(),
            project: Some("breather".into()),
            cwd: "/x".into(),
            argv: vec!["pnpm".into(), "test".into()],
            origin: Origin::Terminal,
            started_ms,
            footprint,
            peak: 0,
            queue_id: None,
            session: None,
            frozen: false,
            flagged: false,
        }
    }

    #[test]
    fn attached_job_is_forgotten_not_finished() {
        let mut t = Tracker::new();
        let j = job(1, 100, GB);
        t.update(1_000, std::slice::from_ref(&j));
        // Attached in the next scan: it leaves the outside jobs without having ended.
        t.forget([(1, 100)]);
        assert!(!t.any_live());
        let (_, finished) = t.update(3_000, &[]);
        assert!(finished.is_empty());
        let (_, finished) = t.update(5_000, &[]);
        assert!(finished.is_empty(), "{finished:?}");
    }

    #[test]
    fn running_peak_then_finished() {
        let mut t = Tracker::new();
        for (now, fp) in [(1, GB), (2, 3 * GB), (3, 2 * GB)] {
            let (jobs, done) = t.update(now, &[job(7, 100, fp)]);
            assert!(done.is_empty());
            assert_eq!(jobs.len(), 1);
        }
        let (jobs, _) = t.update(4, &[job(7, 100, 2 * GB)]);
        assert_eq!(jobs[0].peak, 3 * GB);
        let (jobs, done) = t.update(5, &[]);
        assert!(jobs.is_empty());
        assert!(done.is_empty());
        let (_, done) = t.update(6, &[]);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].peak, 3 * GB);
        assert_eq!(done[0].ended_ms, 4);
        assert_eq!(done[0].started_ms, 100);
    }

    #[test]
    fn same_pid_new_start_is_new_run() {
        let mut t = Tracker::new();
        t.update(1, &[job(7, 100, 3 * GB)]);
        let (jobs, done) = t.update(2, &[job(7, 200, GB)]);
        assert!(done.is_empty());
        let (jobs2, done) = t.update(3, &[job(7, 200, GB)]);
        assert_eq!(jobs2.len(), 1);
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].peak, 3 * GB);
        assert_eq!(jobs[0].peak, GB);
    }

    #[test]
    fn one_missed_scan_is_not_a_finish() {
        let mut t = Tracker::new();
        t.update(1, &[job(7, 100, GB)]);
        let (jobs, done) = t.update(2, &[]);
        assert!(jobs.is_empty());
        assert!(done.is_empty());
        let (jobs, done) = t.update(3, &[job(7, 100, GB)]);
        assert_eq!(jobs.len(), 1);
        assert!(done.is_empty());
        let (_, done) = t.update(4, &[]);
        assert!(done.is_empty());
        let (jobs, done) = t.update(5, &[]);
        assert!(jobs.is_empty());
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].ended_ms, 3);
    }

    #[test]
    fn missed_job_still_counts_as_live() {
        let mut t = Tracker::new();
        assert!(!t.any_live());
        t.update(1, &[job(7, 100, GB)]);
        assert!(t.any_live());
        let (jobs, _) = t.update(2, &[]);
        assert!(jobs.is_empty());
        assert!(
            t.any_live(),
            "a job pending its second miss still holds a slot"
        );
        t.update(3, &[]);
        assert!(!t.any_live());
    }
}
