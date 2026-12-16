//! Pure, time-driven stall detection: callers feed process readings, it says when progress stopped.
use std::collections::{HashMap, VecDeque};

/// What counts as quiet, and how long a job must have run before quiet means stalled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub quiet_ms: i64,
    pub cpu_ns: u64,
    pub disk_bytes: u64,
    pub vm_bytes: u64,
    pub min_elapsed_ms: i64,
    pub no_history_elapsed_ms: i64,
}

impl Limits {
    pub const REAL: Limits = Limits {
        quiet_ms: 10 * 60_000,
        cpu_ns: 5_000_000_000,
        disk_bytes: 1_000_000,
        vm_bytes: 1_000_000,
        min_elapsed_ms: 10 * 60_000,
        no_history_elapsed_ms: 20 * 60_000,
    };
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcActivity {
    pub pid: i32,
    pub started_ms: i64,
    pub cpu_ns: u64,
    pub disk_written: u64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Activity {
    pub procs: Vec<ProcActivity>,
    pub out_bytes: Option<u64>,
    pub vm_written: Option<u64>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Transition {
    Stalled { since_ms: i64, reason: String },
    Resumed,
}

struct Sample {
    ts: i64,
    cpu: u64,
    disk: u64,
    vm: u64,
}

pub struct Detector {
    started_ms: i64,
    limits: Limits,
    /// When the previous reading was taken; None before the first.
    prev_ms: Option<i64>,
    procs: HashMap<(i32, i64), (u64, u64)>,
    cpu_total: u64,
    disk_total: u64,
    vm_total: u64,
    vm_last: Option<u64>,
    out_last: Option<u64>,
    last_out_change: i64,
    new_proc_at: Option<i64>,
    absorb_until: i64,
    samples: VecDeque<Sample>,
    stalled: Option<i64>,
    /// When the current stall was declared, and the totals then.
    stalled_at: i64,
    stall_base: (u64, u64, u64),
    resumed_at: i64,
}

impl Detector {
    pub fn new(started_ms: i64, limits: Limits) -> Detector {
        Detector {
            started_ms,
            limits,
            prev_ms: None,
            procs: HashMap::new(),
            cpu_total: 0,
            disk_total: 0,
            vm_total: 0,
            vm_last: None,
            out_last: None,
            last_out_change: started_ms,
            new_proc_at: None,
            absorb_until: i64::MIN,
            samples: VecDeque::new(),
            stalled: None,
            stalled_at: i64::MIN,
            stall_base: (0, 0, 0),
            resumed_at: i64::MIN,
        }
    }

    pub fn stalled_since(&self) -> Option<i64> {
        self.stalled
    }

    /// Output changes that may have happened up to `until_ms` move the baseline without counting as activity.
    pub fn absorb_output_until(&mut self, until_ms: i64) {
        self.absorb_until = until_ms;
    }

    /// Times must not go back; StallWatch makes a fresh detector when the clock jumps.
    pub fn observe(
        &mut self,
        now_ms: i64,
        a: &Activity,
        usual_ms: Option<u64>,
    ) -> Option<Transition> {
        self.absorb_procs(now_ms, a);
        self.absorb_output(now_ms, a.out_bytes);
        self.absorb_vm(a.vm_written);
        self.prev_ms = Some(now_ms);
        self.record(now_ms);

        if self.stalled.is_some() {
            if !self.revived() {
                return None;
            }
            self.stalled = None;
            self.resumed_at = now_ms;
            return Some(Transition::Resumed);
        }
        if self.is_quiet(now_ms) && self.long_enough(now_ms, usual_ms) {
            let since_ms = now_ms - self.limits.quiet_ms;
            self.stalled = Some(since_ms);
            self.stalled_at = now_ms;
            self.stall_base = (self.cpu_total, self.disk_total, self.vm_total);
            return Some(Transition::Stalled {
                since_ms,
                reason: a.reason.clone(),
            });
        }
        None
    }

    /// Hysteresis: only real activity after the stall moment resumes the job, not a quiet window ageing out.
    fn revived(&self) -> bool {
        let l = &self.limits;
        let (cpu, disk, vm) = self.stall_base;
        self.cpu_total - cpu >= l.cpu_ns
            || self.disk_total - disk >= l.disk_bytes
            || self.vm_total - vm >= l.vm_bytes
            || self.last_out_change > self.stalled_at
            || self.new_proc_at.is_some_and(|t| t > self.stalled_at)
    }

    fn absorb_procs(&mut self, now_ms: i64, a: &Activity) {
        let mut live = HashMap::with_capacity(a.procs.len());
        for p in &a.procs {
            let key = (p.pid, p.started_ms);
            match self.procs.get(&key) {
                Some(&(cpu, disk)) => {
                    self.cpu_total += p.cpu_ns.saturating_sub(cpu);
                    self.disk_total += p.disk_written.saturating_sub(disk);
                }
                None if self.prev_ms.is_some() => self.new_proc_at = Some(now_ms),
                None => {}
            }
            live.insert(key, (p.cpu_ns, p.disk_written));
        }
        // A pid that vanished is dropped, never subtracted.
        self.procs = live;
    }

    fn absorb_output(&mut self, now_ms: i64, out: Option<u64>) {
        // The change happened after the previous reading: one taken inside the window means it may be the echo,
        // however late a stalled scanner sees it.
        if let Some(prev) = self.prev_ms
            && self.out_last != out
            && prev >= self.absorb_until
        {
            self.last_out_change = now_ms;
        }
        self.out_last = out;
    }

    fn absorb_vm(&mut self, vm: Option<u64>) {
        let Some(now) = vm else { return };
        if let Some(prev) = self.vm_last {
            self.vm_total += now.saturating_sub(prev);
        }
        self.vm_last = Some(now);
    }

    fn record(&mut self, now_ms: i64) {
        self.samples.push_back(Sample {
            ts: now_ms,
            cpu: self.cpu_total,
            disk: self.disk_total,
            vm: self.vm_total,
        });
        let cutoff = now_ms - self.limits.quiet_ms;
        while self.samples.len() >= 2 && self.samples[1].ts <= cutoff {
            self.samples.pop_front();
        }
    }

    fn is_quiet(&self, now_ms: i64) -> bool {
        let cutoff = now_ms - self.limits.quiet_ms;
        let Some(base) = self
            .samples
            .front()
            .filter(|s| s.ts <= cutoff && s.ts >= self.resumed_at)
        else {
            return false;
        };
        let l = &self.limits;
        self.cpu_total - base.cpu < l.cpu_ns
            && self.disk_total - base.disk < l.disk_bytes
            && self.vm_total - base.vm < l.vm_bytes
            && self.last_out_change <= cutoff
            && self.new_proc_at.is_none_or(|t| t <= cutoff)
    }

    fn long_enough(&self, now_ms: i64, usual_ms: Option<u64>) -> bool {
        let elapsed = now_ms - self.started_ms;
        let needed = match usual_ms {
            Some(u) => (2 * u as i64).max(self.limits.min_elapsed_ms),
            None => self.limits.no_history_elapsed_ms,
        };
        elapsed >= needed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;
    const STEP: i64 = 2_000;

    fn proc(pid: i32, cpu_ns: u64, disk: u64) -> ProcActivity {
        ProcActivity {
            pid,
            started_ms: 1,
            cpu_ns,
            disk_written: disk,
        }
    }

    /// Drives a detector every 2 s of fake time; `feed` builds the reading at a given time.
    struct Run {
        d: Detector,
        now: i64,
        usual: Option<u64>,
        events: Vec<(i64, Transition)>,
    }

    impl Run {
        fn new(usual: Option<u64>) -> Run {
            Run {
                d: Detector::new(0, Limits::REAL),
                now: 0,
                usual,
                events: Vec::new(),
            }
        }

        fn until(&mut self, end: i64, feed: impl Fn(i64) -> Activity) {
            while self.now <= end {
                if let Some(t) = self.d.observe(self.now, &feed(self.now), self.usual) {
                    self.events.push((self.now, t));
                }
                self.now += STEP;
            }
        }

        fn stalls(&self) -> Vec<(i64, i64)> {
            self.events
                .iter()
                .filter_map(|(at, t)| match t {
                    Transition::Stalled { since_ms, .. } => Some((*at, *since_ms)),
                    Transition::Resumed => None,
                })
                .collect()
        }

        fn resumes(&self) -> Vec<i64> {
            self.events
                .iter()
                .filter(|(_, t)| *t == Transition::Resumed)
                .map(|(at, _)| *at)
                .collect()
        }
    }

    fn silent(_: i64) -> Activity {
        Activity {
            procs: vec![proc(10, 1_000, 0)],
            out_bytes: None,
            vm_written: None,
            reason: "sleep".into(),
        }
    }

    #[test]
    fn silent_job_stalls_after_ten_quiet_minutes_past_its_usual_time() {
        let mut r = Run::new(Some(4 * MIN as u64));
        r.until(10 * MIN - STEP, silent);
        assert!(r.events.is_empty());
        r.until(10 * MIN, silent);
        assert_eq!(r.stalls(), vec![(10 * MIN, 0)]);
        assert_eq!(r.d.stalled_since(), Some(0));
    }

    #[test]
    fn job_without_history_needs_twenty_minutes() {
        let mut r = Run::new(None);
        r.until(20 * MIN - STEP, silent);
        assert!(r.events.is_empty());
        r.until(20 * MIN, silent);
        assert_eq!(r.stalls(), vec![(20 * MIN, 10 * MIN)]);
    }

    #[test]
    fn long_usual_time_delays_the_stall() {
        let mut r = Run::new(Some(30 * MIN as u64));
        r.until(60 * MIN - STEP, silent);
        assert!(r.events.is_empty());
        r.until(60 * MIN, silent);
        assert_eq!(r.stalls().len(), 1);
    }

    #[test]
    fn busy_cpu_with_pipe_output_never_stalls() {
        let mut r = Run::new(None);
        r.until(60 * MIN, |t| Activity {
            procs: vec![proc(10, (t / MIN) as u64 * 1_000_000_000, 0)],
            ..silent(t)
        });
        assert!(r.stalls().is_empty());
    }

    #[test]
    fn disk_writes_alone_keep_it_alive() {
        let mut r = Run::new(None);
        r.until(60 * MIN, |t| Activity {
            procs: vec![proc(10, 1_000, (t / MIN) as u64 * 2_000_000)],
            ..silent(t)
        });
        assert!(r.stalls().is_empty());
    }

    #[test]
    fn docker_vm_writes_alone_keep_it_alive() {
        let mut r = Run::new(None);
        r.until(60 * MIN, |t| Activity {
            vm_written: Some((t / MIN) as u64 * 2_000_000),
            ..silent(t)
        });
        assert!(r.stalls().is_empty());
    }

    #[test]
    fn output_growth_alone_keeps_it_alive() {
        let mut r = Run::new(None);
        r.until(60 * MIN, |t| Activity {
            out_bytes: Some((t / MIN) as u64 * 10),
            ..silent(t)
        });
        assert!(r.stalls().is_empty());
    }

    #[test]
    fn truncated_output_file_counts_as_activity() {
        let mut r = Run::new(None);
        let feed = |t: i64| Activity {
            out_bytes: Some(if t >= 15 * MIN { 0 } else { 5_000 }),
            ..silent(t)
        };
        r.until(20 * MIN, feed);
        assert!(r.stalls().is_empty());
        assert_eq!(r.d.stalled_since(), None);
    }

    #[test]
    fn a_process_exiting_is_not_negative_progress() {
        let mut r = Run::new(None);
        let feed = |t: i64| {
            let mut procs = vec![proc(11, 1_000, 0)];
            if t <= 12 * MIN {
                procs.push(proc(10, 1_000 + (t / STEP) as u64 * 10_000_000_000, 0));
            }
            Activity { procs, ..silent(t) }
        };
        r.until(22 * MIN - STEP, feed);
        assert!(r.stalls().is_empty());
        r.until(22 * MIN, feed);
        assert_eq!(r.stalls(), vec![(22 * MIN, 12 * MIN)]);
    }

    #[test]
    fn new_process_counts_as_activity() {
        let mut r = Run::new(None);
        r.until(25 * MIN, |t| {
            let mut a = silent(t);
            if t >= 15 * MIN {
                a.procs.push(proc(20, 0, 0));
            }
            a
        });
        // The new pid at 15 min restarts the quiet window, so the stall waits until 25 min.
        assert_eq!(r.stalls(), vec![(25 * MIN, 15 * MIN)]);
        assert!(r.resumes().is_empty());
    }

    #[test]
    fn resumes_once_and_needs_a_fresh_quiet_window_to_stall_again() {
        let mut r = Run::new(None);
        let feed = |t: i64| Activity {
            procs: vec![proc(
                10,
                1_000 + if t >= 25 * MIN { 6_000_000_000 } else { 0 },
                0,
            )],
            ..silent(t)
        };
        r.until(35 * MIN - STEP, feed);
        assert_eq!(r.stalls().len(), 1);
        assert_eq!(r.resumes(), vec![25 * MIN]);
        r.until(35 * MIN, feed);
        assert_eq!(r.stalls().len(), 2);
        assert_eq!(r.stalls()[1], (35 * MIN, 25 * MIN));
    }

    #[test]
    fn own_stall_line_does_not_resume_the_job() {
        let mut r = Run::new(None);
        let feed = |t: i64| Activity {
            out_bytes: Some(1_000),
            ..silent(t)
        };
        r.until(20 * MIN, feed);
        assert!(r.d.stalled_since().is_some());
        r.d.absorb_output_until(r.now + 10_000);
        let t = r.now + STEP;
        let grown = Activity {
            out_bytes: Some(1_090),
            ..silent(t)
        };
        assert_eq!(r.d.observe(t, &grown, None), None);
        assert!(r.d.stalled_since().is_some());
        assert_eq!(r.d.observe(t + 10_000, &grown, None), None);
        // Growth after a reading past the absorb window is real activity.
        let later = Activity {
            out_bytes: Some(1_200),
            ..silent(t)
        };
        assert_eq!(
            r.d.observe(t + 20_000, &later, None),
            Some(Transition::Resumed)
        );
    }

    #[test]
    fn own_stall_line_seen_only_by_a_late_scan_does_not_resume_the_job() {
        let mut r = Run::new(None);
        let feed = |t: i64| Activity {
            out_bytes: Some(1_000),
            ..silent(t)
        };
        r.until(20 * MIN, feed);
        let stalled_at = r.now - STEP;
        r.d.absorb_output_until(stalled_at + 10_000);
        // A 25 s maintenance sleep: the line written right after the event is first seen past the window.
        let late = stalled_at + 27_000;
        let grown = Activity {
            out_bytes: Some(1_090),
            ..silent(late)
        };
        assert_eq!(r.d.observe(late, &grown, None), None);
        assert!(r.d.stalled_since().is_some());
        let more = Activity {
            out_bytes: Some(1_200),
            ..silent(late)
        };
        assert_eq!(
            r.d.observe(late + STEP, &more, None),
            Some(Transition::Resumed)
        );
    }

    #[test]
    fn bursty_job_does_not_flap() {
        let mut r = Run::new(Some(4 * MIN as u64));
        r.until(90 * MIN, |t| Activity {
            procs: vec![proc(
                10,
                1_000 + (t / (125 * 1_000)) as u64 * 1_000_000_000,
                0,
            )],
            ..silent(t)
        });
        assert!(!r.events.is_empty());
        // Resuming needs 5 s of CPU, i.e. 5 bursts, so a Stalled->Resumed gap cannot be under 4 burst periods.
        let times: Vec<i64> = r.events.iter().map(|(at, _)| *at).collect();
        assert!(
            times.windows(2).all(|w| w[1] - w[0] >= 4 * 125_000),
            "{times:?}"
        );
    }

    #[test]
    fn transitions_fire_once() {
        let mut r = Run::new(None);
        r.until(60 * MIN, silent);
        assert_eq!(r.events.len(), 1);
        assert_eq!(r.stalls().len(), 1);
    }
}
