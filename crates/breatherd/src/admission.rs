use breather_proto::{AdmitReason, RunContext, Zone};

/// Headroom kept free in green.
pub const RESERVE: u64 = 3 << 30;
/// Headroom kept free in yellow: the reserve doubled.
pub const YELLOW_RESERVE: u64 = 6 << 30;
/// A freshly admitted job has not reached its cost yet; until this long after
/// admission its unclaimed cost still counts against available memory.
pub const RAMP_WINDOW_MS: i64 = 120_000;

/// Service order: every release before every foreground job before every interactive one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lane {
    Release,
    Foreground,
    Interactive,
}

impl Lane {
    pub fn of(context: RunContext, release: bool) -> Lane {
        if release {
            return Lane::Release;
        }
        match context {
            RunContext::Subagent | RunContext::Headless => Lane::Foreground,
            RunContext::Interactive | RunContext::Terminal => Lane::Interactive,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryNow {
    pub zone: Zone,
    pub available: u64,
    /// Any heavy job outside or inside the queue. The scanner side must count a
    /// job missed for one scan (`Tracker::any_live`), or the gap reads as a free slot.
    pub heavy_running: bool,
}

/// Decides for the head of the queue. `nothing_running` means no queue entry is
/// running and none was admitted this round; `m.heavy_running` covers the rest.
pub fn admit_head(
    cost: u64,
    m: &MemoryNow,
    ramp: u64,
    nothing_running: bool,
) -> Option<AdmitReason> {
    let free = m.available.saturating_sub(ramp);
    let reserve = match m.zone {
        Zone::Red => return None,
        Zone::Green => RESERVE,
        Zone::Yellow => YELLOW_RESERVE,
    };
    if cost.saturating_add(reserve) <= free {
        Some(AdmitReason::Fits)
    } else if nothing_running && !m.heavy_running {
        Some(AdmitReason::NotStarved)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn mem(zone: Zone, available: u64, heavy_running: bool) -> MemoryNow {
        MemoryNow {
            zone,
            available,
            heavy_running,
        }
    }

    #[test]
    fn lane_of_context() {
        assert_eq!(Lane::of(RunContext::Interactive, true), Lane::Release);
        assert_eq!(Lane::of(RunContext::Subagent, false), Lane::Foreground);
        assert_eq!(Lane::of(RunContext::Headless, false), Lane::Foreground);
        assert_eq!(Lane::of(RunContext::Interactive, false), Lane::Interactive);
        assert_eq!(Lane::of(RunContext::Terminal, false), Lane::Interactive);
        assert!(Lane::Release < Lane::Foreground && Lane::Foreground < Lane::Interactive);
    }

    #[test]
    fn reserve_boundary_is_inclusive() {
        let m = mem(Zone::Green, 6 * GIB, true);
        assert_eq!(admit_head(3 * GIB, &m, 0, false), Some(AdmitReason::Fits));
        assert_eq!(admit_head(3 * GIB + 1, &m, 0, false), None);
    }

    #[test]
    fn ramp_reduces_free_memory() {
        let m = mem(Zone::Green, 6 * GIB, true);
        assert_eq!(admit_head(3 * GIB, &m, 1, false), None);
        assert_eq!(admit_head(GIB, &m, 20 * GIB, false), None);
    }

    #[test]
    fn starvation_needs_both_signals_idle() {
        let idle = mem(Zone::Yellow, GIB, false);
        assert_eq!(
            admit_head(4 * GIB, &idle, 0, true),
            Some(AdmitReason::NotStarved)
        );
        assert_eq!(admit_head(4 * GIB, &idle, 0, false), None);
        let busy = mem(Zone::Yellow, GIB, true);
        assert_eq!(admit_head(4 * GIB, &busy, 0, true), None);
        let red = mem(Zone::Red, 64 * GIB, false);
        assert_eq!(admit_head(GIB, &red, 0, true), None);
    }
}
