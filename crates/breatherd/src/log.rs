use std::time::{Duration, Instant};

pub const LOG_EVERY: Duration = Duration::from_secs(60);

/// Logs at most once per interval so a persistent failure does not flood stderr.
pub struct RateLimitedLog {
    every: Duration,
    last: Option<Instant>,
}

impl Default for RateLimitedLog {
    fn default() -> Self {
        Self::new()
    }
}

impl RateLimitedLog {
    pub fn new() -> Self {
        Self {
            every: LOG_EVERY,
            last: None,
        }
    }

    /// Whether a line may be written at `now`; a `true` starts a new interval.
    pub fn allow(&mut self, now: Instant) -> bool {
        let open = self
            .last
            .is_none_or(|t| now.saturating_duration_since(t) >= self.every);
        if open {
            self.last = Some(now);
        }
        open
    }

    pub fn log(&mut self, what: &str, err: &dyn std::fmt::Display) {
        if self.allow(Instant::now()) {
            eprintln!("breatherd: {what}: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn once_per_interval() {
        let mut log = RateLimitedLog::new();
        let t0 = Instant::now();
        assert!(log.allow(t0));
        assert!(!log.allow(t0 + Duration::from_secs(1)));
        assert!(!log.allow(t0 + Duration::from_secs(59)));
        assert!(log.allow(t0 + LOG_EVERY));
        assert!(!log.allow(t0 + LOG_EVERY + Duration::from_millis(100)));
    }
}
