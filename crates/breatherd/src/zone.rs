use std::collections::VecDeque;

use breather_proto::{Pressure, Zone, ZoneReason};

pub const SWAPIN_WINDOW_MS: i64 = 30_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateReading {
    pub swapin_rate: Option<f32>,
    pub decompression_rate: Option<f32>,
    pub swapin_avg: Option<f32>,
}

#[derive(Default)]
pub struct Rates {
    prev: Option<(i64, u64, u64)>,
    window: VecDeque<(i64, u64)>,
}

impl Rates {
    /// `uptime_ms` is on a clock that stops in sleep, so a long step is a stall whose counter
    /// delta is real; only a counter going backwards resets the window.
    pub fn observe(&mut self, uptime_ms: i64, swapins: u64, decompressions: u64) -> RateReading {
        let monotonic = self
            .prev
            .is_none_or(|(_, s, d)| swapins >= s && decompressions >= d);
        if !monotonic {
            self.window.clear();
        }
        let rates = self.prev.filter(|_| monotonic).and_then(|(t, s, d)| {
            let dt = uptime_ms - t;
            (dt > 0).then(|| {
                let dt = dt as f64;
                (
                    ((swapins - s) as f64 * 1000.0 / dt) as f32,
                    ((decompressions - d) as f64 * 1000.0 / dt) as f32,
                )
            })
        });
        self.prev = Some((uptime_ms, swapins, decompressions));
        self.window.push_back((uptime_ms, swapins));
        // Keep one point at or before the cutoff as the baseline.
        let cutoff = uptime_ms - SWAPIN_WINDOW_MS;
        while self.window.len() >= 2 && self.window[1].0 <= cutoff {
            self.window.pop_front();
        }
        let swapin_avg = match (self.window.front(), self.window.back()) {
            (Some(&(t0, s0)), Some(&(t1, s1))) if self.window.len() >= 2 => {
                let span = (t1 - t0).max(SWAPIN_WINDOW_MS);
                Some(((s1 - s0) as f64 * 1000.0 / span as f64) as f32)
            }
            _ => None,
        };
        RateReading {
            swapin_rate: rates.map(|r| r.0),
            decompression_rate: rates.map(|r| r.1),
            swapin_avg,
        }
    }
}

/// Swap-ins per second (10 MiB/s at 16 KiB pages), averaged over 30 s.
pub const SWAPIN_RED: f32 = 640.0;
pub const AVAILABLE_RED: u64 = 3 << 29;
pub const AVAILABLE_YELLOW: u64 = 3 << 30;

/// Every condition that holds, in `ZoneReason` order.
pub fn reasons(available: u64, pressure: Pressure, swapin_avg: Option<f32>) -> Vec<ZoneReason> {
    let mut out = Vec::new();
    if pressure == Pressure::Critical {
        out.push(ZoneReason::Critical);
    }
    if swapin_avg.is_some_and(|a| a >= SWAPIN_RED) {
        out.push(ZoneReason::Swapins);
    }
    if available < AVAILABLE_RED {
        out.push(ZoneReason::AvailableRed);
    } else if available < AVAILABLE_YELLOW {
        out.push(ZoneReason::AvailableYellow);
    }
    out
}

pub fn zone_of(reasons: &[ZoneReason]) -> Zone {
    use ZoneReason::*;
    if reasons
        .iter()
        .any(|r| matches!(r, Critical | Swapins | AvailableRed))
    {
        Zone::Red
    } else if reasons.contains(&AvailableYellow) {
        Zone::Yellow
    } else {
        Zone::Green
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use ZoneReason::*;

    fn zr(available: u64, pressure: Pressure, avg: Option<f32>) -> (Zone, Vec<ZoneReason>) {
        let r = reasons(available, pressure, avg);
        (zone_of(&r), r)
    }

    #[test]
    fn available_thresholds() {
        assert_eq!(zr(3 << 30, Pressure::Normal, None), (Zone::Green, vec![]));
        assert_eq!(
            zr((3 << 30) - 1, Pressure::Normal, None),
            (Zone::Yellow, vec![AvailableYellow])
        );
        assert_eq!(
            zr(3 << 29, Pressure::Normal, None),
            (Zone::Yellow, vec![AvailableYellow])
        );
        assert_eq!(
            zr((3 << 29) - 1, Pressure::Normal, None),
            (Zone::Red, vec![AvailableRed])
        );
    }

    #[test]
    fn warn_sets_no_zone() {
        assert_eq!(
            zr(8 << 30, Pressure::Warn, Some(9.0)),
            (Zone::Green, vec![])
        );
    }

    #[test]
    fn critical_is_red() {
        assert_eq!(
            zr(8 << 30, Pressure::Critical, None),
            (Zone::Red, vec![Critical])
        );
    }

    #[test]
    fn swapins_at_the_threshold_are_red() {
        assert_eq!(
            zr(8 << 30, Pressure::Normal, Some(640.0)),
            (Zone::Red, vec![Swapins])
        );
        assert_eq!(zr(8 << 30, Pressure::Normal, Some(639.9)).0, Zone::Green);
        assert_eq!(zr(8 << 30, Pressure::Normal, None).0, Zone::Green);
    }

    #[test]
    fn every_true_condition_is_listed() {
        assert_eq!(
            reasons(600 << 20, Pressure::Critical, Some(700.0)),
            vec![Critical, Swapins, AvailableRed]
        );
    }

    #[test]
    fn sustained_swapins_turn_red_within_thirty_seconds() {
        let mut r = Rates::default();
        let zone_at = |avg| zone_of(&reasons(8 << 30, Pressure::Normal, avg));
        let mut red_at = None;
        for i in 0..=30i64 {
            let avg = r.observe(i * 1000, (i as u64) * 700, 0).swapin_avg;
            if red_at.is_none() && zone_at(avg) == Zone::Red {
                red_at = Some(i);
            }
        }
        assert!(red_at.is_some_and(|t| t <= 30), "red at {red_at:?}");
        // Swap-ins stop: green on the first sample whose 30 s average is below the threshold.
        let swapins = 30 * 700;
        let mut green_at = None;
        for i in 31..=80i64 {
            let avg = r.observe(i * 1000, swapins, 0).swapin_avg;
            if avg.is_some_and(|a| a < SWAPIN_RED) {
                green_at = Some(i);
                assert_eq!(zone_at(avg), Zone::Green);
                break;
            }
            assert_eq!(zone_at(avg), Zone::Red);
        }
        assert!(green_at.is_some());
    }

    fn feed(r: &mut Rates, t: i64, swapins: u64, decomp: u64) -> RateReading {
        r.observe(t, swapins, decomp)
    }

    #[test]
    fn rates_per_second_between_samples() {
        let mut r = Rates::default();
        let first = feed(&mut r, 0, 100, 1000);
        assert_eq!(first.swapin_rate, None);
        assert_eq!(first.decompression_rate, None);
        assert_eq!(first.swapin_avg, None);
        let second = feed(&mut r, 1000, 110, 8400);
        assert_eq!(second.swapin_rate, Some(10.0));
        assert_eq!(second.decompression_rate, Some(7400.0));
    }

    #[test]
    fn a_stall_keeps_its_counter_delta() {
        let mut r = Rates::default();
        feed(&mut r, 0, 0, 0);
        let stall = feed(&mut r, 6000, 4200, 0);
        assert_eq!(stall.swapin_rate, Some(700.0));
        assert!(stall.swapin_avg.is_some());
    }

    #[test]
    fn six_second_steps_of_sustained_swapins_turn_red() {
        let mut r = Rates::default();
        let mut avg = None;
        for i in 0..=6i64 {
            avg = feed(&mut r, i * 6000, (i as u64) * 6 * 700, 0).swapin_avg;
        }
        assert_eq!(avg, Some(700.0));
        assert_eq!(zone_of(&reasons(8 << 30, Pressure::Normal, avg)), Zone::Red);
    }

    #[test]
    fn a_stall_inside_thrashing_does_not_clear_red() {
        let mut r = Rates::default();
        let zone_at = |avg| zone_of(&reasons(8 << 30, Pressure::Normal, avg));
        for i in 0..=30i64 {
            feed(&mut r, i * 1000, (i as u64) * 700, 0);
        }
        let after = feed(&mut r, 36_000, 36 * 700, 0);
        assert_eq!(after.swapin_rate, Some(700.0));
        assert_eq!(zone_at(after.swapin_avg), Zone::Red);
    }

    #[test]
    fn counter_going_back_gives_no_rate() {
        let mut r = Rates::default();
        feed(&mut r, 0, 100, 100);
        let back = feed(&mut r, 1000, 50, 200);
        assert_eq!(back.swapin_rate, None);
        assert_eq!(back.decompression_rate, None);
        assert_eq!(back.swapin_avg, None);
        let after = feed(&mut r, 2000, 60, 300);
        assert_eq!(after.swapin_rate, Some(10.0));
        let avg = after.swapin_avg.unwrap();
        assert!((avg - 10.0 / 30.0).abs() < 1e-3, "avg {avg}");
    }

    #[test]
    fn steady_swapins_average_to_their_rate() {
        let mut r = Rates::default();
        let mut last = None;
        for i in 0..=40i64 {
            last = feed(&mut r, i * 1000, (i as u64) * 700, 0).swapin_avg;
        }
        assert_eq!(last, Some(700.0));
    }

    #[test]
    fn one_second_burst_is_averaged_over_thirty_seconds() {
        let mut r = Rates::default();
        feed(&mut r, 0, 0, 0);
        let mut avg = None;
        for i in 1..=30i64 {
            avg = feed(&mut r, i * 1000, 5000, 0).swapin_avg;
        }
        let avg = avg.unwrap();
        assert!((avg - 166.7).abs() < 0.1, "avg {avg}");
        assert!(avg < 640.0);
    }

    #[test]
    fn short_window_divides_by_thirty_seconds() {
        let mut r = Rates::default();
        feed(&mut r, 0, 0, 0);
        feed(&mut r, 6000, 0, 0);
        let mut avg = None;
        for i in 1..=5i64 {
            avg = feed(&mut r, 6000 + i * 1000, (i as u64) * 1000, 0).swapin_avg;
        }
        let avg = avg.unwrap();
        assert!((avg - 166.7).abs() < 0.1, "avg {avg}");
    }
}
