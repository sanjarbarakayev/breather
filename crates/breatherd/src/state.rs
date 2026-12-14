use std::collections::{HashMap, HashSet};

use breather_proto::{CostRow, Job, Sample, Zone};
use breather_rules::HeavyRules;

use crate::admission::MemoryNow;
use crate::freeze::Frozen;
use crate::inbox::Inbox;
use crate::notices::Notices;
use crate::queue::Queue;
use crate::ring::Ring;
use crate::runs::RunMail;

/// One hour of 1 s samples.
pub const RING_CAP: usize = 3600;
const SWAP_WINDOW_MS: i64 = 300_000;

pub type CostKey = (String, Option<String>);

pub struct State {
    pub ring: Ring<Sample>,
    /// Outside-queue jobs from the tracker, then queue jobs (`queue_id` set).
    pub jobs: Vec<Job>,
    /// `Tracker::any_live()` over outside-queue jobs, so a job missed for one scan still counts.
    pub outside_heavy: bool,
    pub queue: Queue,
    pub costs: HashMap<CostKey, CostRow>,
    pub red_since_ms: Option<i64>,
    /// Mailbox of each open run stream, by queue id.
    pub runs: HashMap<u64, RunMail>,
    pub notices: Notices,
    pub frozen: Frozen,
    /// The `freeze_enabled` setting; off means flag only.
    pub freeze_enabled: bool,
    /// Outside jobs (pid, start) resumed before green (the user, timeout, ended session) or
    /// stopped: never frozen again while they live.
    pub released: HashSet<(i32, i64)>,
    /// Freezes between their first `freeze_enabled` check and their last.
    pub freezes_in_flight: usize,
    /// One-way: set when shutdown begins; from then on nothing is frozen and freezing stays off.
    pub shutting_down: bool,
    pub inbox: Inbox,
}

impl State {
    pub fn new() -> Self {
        Self {
            ring: Ring::new(RING_CAP),
            jobs: Vec::new(),
            outside_heavy: false,
            queue: Queue::new(),
            costs: HashMap::new(),
            red_since_ms: None,
            runs: HashMap::new(),
            notices: Notices::new(),
            frozen: Frozen::new(),
            freeze_enabled: false,
            released: HashSet::new(),
            freezes_in_flight: 0,
            shutting_down: false,
            inbox: Inbox::default(),
        }
    }

    /// Admission input from the newest sample; with none yet, nothing fits.
    pub fn memory_now(&self) -> MemoryNow {
        let (zone, available) = self
            .ring
            .last()
            .map_or((Zone::Red, 0), |s| (s.zone, s.mem_available));
        MemoryNow {
            zone,
            available,
            heavy_running: self.outside_heavy,
        }
    }

    fn learned(&self, kind: &str, project: Option<&str>) -> Option<&CostRow> {
        self.costs
            .get(&(kind.to_owned(), project.map(str::to_owned)))
            .filter(|row| row.runs >= 1)
    }

    /// Learned p90 peak; a peak of 0 is no data, so the kind's default applies.
    pub fn cost_of(&self, rules: &HeavyRules, kind: &str, project: Option<&str>) -> u64 {
        self.learned(kind, project)
            .map(|row| row.p90_peak)
            .filter(|&peak| peak > 0)
            .unwrap_or_else(|| rules.default_cost(kind))
    }

    /// p50 run time in ms of a kind and project, when known.
    pub fn typical(&self, kind: &str, project: Option<&str>) -> Option<u64> {
        self.learned(kind, project)
            .map(|row| row.p50_ms)
            .filter(|&ms| ms > 0)
    }

    /// Whether a freeze may stop a process right now.
    pub fn may_freeze(&self) -> bool {
        self.freeze_enabled && !self.shutting_down
    }

    pub fn latest(&self) -> Option<Sample> {
        self.ring.last().cloned()
    }

    /// Swap growth against the newest sample at least 5 minutes old; 0 when there is none.
    pub fn swap_growth_5m(&self, now_ms: i64, swap_used: u64) -> i64 {
        let cutoff = now_ms - SWAP_WINDOW_MS;
        match self.ring.rfind(|s| s.ts_ms <= cutoff) {
            Some(old) => swap_used as i64 - old.swap_used as i64,
            None => 0,
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use breather_proto::Pressure;

    use super::*;

    fn sample(ts_ms: i64, swap_used: u64) -> Sample {
        Sample {
            ts_ms,
            mem_total: 0,
            mem_used: 0,
            mem_available: 0,
            mem_compressed: 0,
            swap_used,
            pressure: Pressure::Normal,
            cpu_p: 0.0,
            cpu_e: 0.0,
            load1: 0.0,
            disk_free: 0,
            zone: Zone::Green,
        }
    }

    fn row(runs: u32, p90_peak: u64, p50_ms: u64) -> CostRow {
        CostRow {
            kind: "test".into(),
            project: Some("breather".into()),
            runs,
            p90_peak,
            p50_ms,
        }
    }

    #[test]
    fn learned_cost_and_zero_peak_fallback() {
        let rules = HeavyRules::builtin();
        let default = rules.default_cost("test");
        let key = ("test".to_owned(), Some("breather".to_owned()));
        let mut st = State::new();
        assert_eq!(st.cost_of(&rules, "test", Some("breather")), default);
        assert_eq!(st.typical("test", Some("breather")), None);
        st.costs.insert(key.clone(), row(3, 5 << 30, 60_000));
        assert_eq!(st.cost_of(&rules, "test", Some("breather")), 5 << 30);
        assert_eq!(st.cost_of(&rules, "test", None), default);
        assert_eq!(st.typical("test", Some("breather")), Some(60_000));
        st.costs.insert(key, row(3, 0, 0));
        assert_eq!(st.cost_of(&rules, "test", Some("breather")), default);
        assert_eq!(st.typical("test", Some("breather")), None);
    }

    #[test]
    fn memory_now_without_a_sample_admits_nothing() {
        let mut st = State::new();
        st.outside_heavy = true;
        let m = st.memory_now();
        assert_eq!((m.zone, m.available, m.heavy_running), (Zone::Red, 0, true));
        st.ring.push(sample(1, 0));
        assert_eq!(st.memory_now().zone, Zone::Green);
    }

    #[test]
    fn growth_is_zero_without_an_old_enough_sample() {
        let mut st = State::new();
        st.ring.push(sample(100_000, 10));
        assert_eq!(st.swap_growth_5m(200_000, 50), 0);
    }

    #[test]
    fn growth_uses_newest_sample_at_least_five_minutes_old() {
        let mut st = State::new();
        st.ring.push(sample(0, 10));
        st.ring.push(sample(100_000, 20));
        st.ring.push(sample(250_000, 30));
        assert_eq!(st.swap_growth_5m(400_000, 50), 30);
        assert_eq!(st.latest().map(|s| s.ts_ms), Some(250_000));
    }
}
