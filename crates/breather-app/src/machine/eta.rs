//! Rough time estimates for queue jobs from how long their kind usually takes (breatherd's p50).
//! An estimate is only shown while it means something: past the usual length the end is
//! unknown, and so is the start of anything waiting behind it.

/// A running job against its usual length.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Running {
    pub ran_ms: u64,
    pub typical_ms: u64,
}

impl Running {
    /// Share of the usual length done, at most 1.
    pub fn fraction(&self) -> f32 {
        if self.typical_ms == 0 {
            return 1.0;
        }
        (self.ran_ms as f32 / self.typical_ms as f32).min(1.0)
    }

    pub fn late(&self) -> bool {
        self.ran_ms > self.typical_ms
    }

    /// Time left until the usual length; `None` once past it.
    pub fn left_ms(&self) -> Option<u64> {
        (!self.late()).then(|| self.typical_ms - self.ran_ms)
    }
}

/// When a queued job may start: once the running work frees a slot (its longest time left),
/// plus the usual length of each job queued ahead of it. `None` when any of those is unknown.
pub fn wait_ms(running_left: &[Option<u64>], ahead_typical: &[Option<u64>]) -> Option<u64> {
    let mut free = 0;
    for left in running_left {
        free = free.max((*left)?);
    }
    let mut ahead = 0;
    for typical in ahead_typical {
        ahead += (*typical)?;
    }
    Some(free + ahead)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_job_counts_down_to_its_usual_length() {
        let r = Running {
            ran_ms: 30_000,
            typical_ms: 120_000,
        };
        assert_eq!(r.fraction(), 0.25);
        assert_eq!(r.left_ms(), Some(90_000));
        assert!(!r.late());
    }

    #[test]
    fn past_its_usual_length_the_end_is_unknown() {
        let r = Running {
            ran_ms: 150_000,
            typical_ms: 120_000,
        };
        assert_eq!(r.fraction(), 1.0);
        assert_eq!(r.left_ms(), None);
        assert!(r.late());
    }

    #[test]
    fn a_queued_job_waits_for_the_slot_and_the_jobs_ahead() {
        assert_eq!(
            wait_ms(&[Some(20_000), Some(50_000)], &[Some(45_000)]),
            Some(95_000)
        );
        assert_eq!(wait_ms(&[], &[]), Some(0));
        // A late or unmeasured job makes the start unknown rather than wrong.
        assert_eq!(wait_ms(&[None], &[Some(45_000)]), None);
        assert_eq!(wait_ms(&[Some(1_000)], &[None]), None);
    }
}
