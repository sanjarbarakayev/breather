//! Zone history from the one-minute rows: each row summarizes its minute.

use std::collections::{BTreeMap, BTreeSet};

use breather_proto::{ReasonMinutes, Sample, Zone, ZoneDay, ZoneReason};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinuteRow {
    pub ts_ms: i64,
    pub zone: Zone,
    /// `None` for rows written before reasons were stored.
    pub reasons: Option<Vec<ZoneReason>>,
}

/// The newest sample, carrying the minute's worst zone, every reason seen and the peak rates and average,
/// so a burst inside the minute is not lost.
pub fn summarize_minute(samples: &[Sample]) -> Option<Sample> {
    let newest = samples.iter().max_by_key(|s| s.ts_ms)?;
    let peak = |rate: fn(&Sample) -> Option<f32>| samples.iter().filter_map(rate).reduce(f32::max);
    let reasons: BTreeSet<ZoneReason> = samples
        .iter()
        .flat_map(|s| s.zone_reasons.iter().copied())
        .collect();
    Some(Sample {
        zone: samples.iter().map(|s| s.zone).max()?,
        zone_reasons: reasons.into_iter().collect(),
        swapin_rate: peak(|s| s.swapin_rate),
        decompression_rate: peak(|s| s.decompression_rate),
        swapin_avg: peak(|s| s.swapin_avg),
        ..newest.clone()
    })
}

/// Days since the epoch as proleptic Gregorian `YYYY-MM-DD`.
pub fn civil_date(day: i64) -> String {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[derive(Default)]
struct DayTally {
    minutes: [u32; 3],
    red: BTreeMap<ZoneReason, u32>,
    yellow: BTreeMap<ZoneReason, u32>,
    unrecorded: u32,
}

/// Most minutes first; the map's `ZoneReason` order breaks ties because the sort is stable.
fn ranked(tally: BTreeMap<ZoneReason, u32>) -> Vec<ReasonMinutes> {
    let mut out: Vec<ReasonMinutes> = tally
        .into_iter()
        .map(|(reason, minutes)| ReasonMinutes { reason, minutes })
        .collect();
    out.sort_by_key(|r| std::cmp::Reverse(r.minutes));
    out
}

/// First millisecond of each local day `first..=today + 1`, found by bisecting `day_of` (monotonic) in `lo..hi`.
pub fn day_starts(
    first: i64,
    today: i64,
    lo: i64,
    hi: i64,
    day_of: &dyn Fn(i64) -> i64,
) -> Vec<i64> {
    (first..=today + 1)
        .map(|day| {
            let (mut a, mut b) = (lo, hi);
            while a < b {
                let mid = a + (b - a) / 2;
                if day_of(mid) >= day {
                    b = mid;
                } else {
                    a = mid + 1;
                }
            }
            a
        })
        .collect()
}

/// The local day of `ts_ms` from `day_starts` output, without a local-time call.
pub fn day_in(starts: &[i64], first: i64, ts_ms: i64) -> i64 {
    first - 1 + starts.partition_point(|s| *s <= ts_ms) as i64
}

/// Folds minute rows into per-day tallies one at a time, so callers can stream rows from the store.
pub struct ZoneTally<'a> {
    first: i64,
    today: i64,
    day_of: &'a dyn Fn(i64) -> i64,
    tallies: BTreeMap<i64, DayTally>,
}

impl<'a> ZoneTally<'a> {
    pub fn new(n_days: u32, today: i64, day_of: &'a dyn Fn(i64) -> i64) -> Self {
        Self {
            first: today - i64::from(n_days) + 1,
            today,
            day_of,
            tallies: BTreeMap::new(),
        }
    }

    /// Each row is one minute of its zone; a minute counts only the reasons that name its own zone.
    pub fn push(&mut self, row: &MinuteRow) {
        let day = (self.day_of)(row.ts_ms);
        if day < self.first || day > self.today {
            return;
        }
        let t = self.tallies.entry(day).or_default();
        t.minutes[row.zone as usize] += 1;
        if row.zone == Zone::Green {
            return;
        }
        let recorded = |r: &&ZoneReason| **r != ZoneReason::Unknown;
        let has_reason = row
            .reasons
            .as_ref()
            .is_some_and(|rs| rs.iter().any(|r| recorded(&r)));
        if !has_reason {
            t.unrecorded += 1;
            return;
        }
        for r in row.reasons.iter().flatten() {
            let yellow_reason = *r == ZoneReason::AvailableYellow;
            match (row.zone, yellow_reason) {
                (Zone::Red, false) => *t.red.entry(*r).or_default() += 1,
                (Zone::Yellow, true) => *t.yellow.entry(*r).or_default() += 1,
                _ => {}
            }
        }
    }

    pub fn finish(self) -> Vec<ZoneDay> {
        self.tallies
            .into_iter()
            .map(|(day, t)| ZoneDay {
                day: civil_date(day),
                green_min: t.minutes[Zone::Green as usize],
                yellow_min: t.minutes[Zone::Yellow as usize],
                red_min: t.minutes[Zone::Red as usize],
                red_reasons: ranked(t.red),
                yellow_reasons: ranked(t.yellow),
                unrecorded_min: t.unrecorded,
            })
            .collect()
    }
}

pub fn days(
    rows: &[MinuteRow],
    n_days: u32,
    today: i64,
    day_of: &dyn Fn(i64) -> i64,
) -> Vec<ZoneDay> {
    let mut tally = ZoneTally::new(n_days, today, day_of);
    rows.iter().for_each(|r| tally.push(r));
    tally.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ZoneReason::*;
    use breather_proto::Pressure;

    fn sample(ts_ms: i64, zone: Zone, reasons: Vec<ZoneReason>, swapin: Option<f32>) -> Sample {
        Sample {
            ts_ms,
            mem_total: 16 << 30,
            mem_used: 8 << 30,
            mem_available: 6 << 30,
            mem_compressed: 1 << 30,
            swap_used: 0,
            pressure: Pressure::Normal,
            cpu_p: 1.0,
            cpu_e: 1.0,
            load1: 1.0,
            disk_free: 100 << 30,
            zone,
            swapin_rate: swapin,
            decompression_rate: None,
            swapin_avg: None,
            zone_reasons: reasons,
        }
    }

    #[test]
    fn summary_keeps_the_worst_minute() {
        let mut yellow = sample(3000, Zone::Yellow, vec![AvailableYellow], Some(10.0));
        yellow.decompression_rate = Some(50.0);
        yellow.mem_available = 2 << 30;
        yellow.swapin_avg = Some(600.0);
        let mut red = sample(2000, Zone::Red, vec![Swapins], Some(900.0));
        red.swapin_avg = Some(700.0);
        let samples = [sample(1000, Zone::Green, vec![], None), red, yellow.clone()];
        let got = summarize_minute(&samples).unwrap();
        assert_eq!(got.ts_ms, 3000);
        assert_eq!(got.zone, Zone::Red);
        assert_eq!(got.zone_reasons, vec![Swapins, AvailableYellow]);
        assert_eq!(got.swapin_rate, Some(900.0));
        assert_eq!(got.decompression_rate, Some(50.0));
        assert_eq!(got.swapin_avg, Some(700.0));
        assert_eq!(got.mem_available, yellow.mem_available);
    }

    #[test]
    fn empty_minute_has_no_summary() {
        assert_eq!(summarize_minute(&[]), None);
    }

    fn row(ts_ms: i64, zone: Zone, reasons: Option<Vec<ZoneReason>>) -> MinuteRow {
        MinuteRow {
            ts_ms,
            zone,
            reasons,
        }
    }

    const DAY: i64 = 86_400_000;

    fn day_of(ts: i64) -> i64 {
        ts.div_euclid(DAY)
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(19_782), "2024-02-29");
        assert_eq!(civil_date(20_801), "2026-12-14");
    }

    #[test]
    fn counts_minutes_per_zone_and_reason_per_day() {
        let t = 20_801 * DAY;
        let rows = [
            row(t, Zone::Green, Some(vec![])),
            row(t + 60_000, Zone::Red, Some(vec![Swapins, Critical])),
            row(t + 120_000, Zone::Red, Some(vec![Swapins])),
            row(t + 180_000, Zone::Yellow, Some(vec![AvailableYellow])),
        ];
        let got = days(&rows, 7, 20_801, &day_of);
        assert_eq!(got.len(), 1);
        let d = &got[0];
        assert_eq!(d.day, "2026-12-14");
        assert_eq!((d.green_min, d.yellow_min, d.red_min), (1, 1, 2));
        assert_eq!(
            d.red_reasons,
            vec![
                ReasonMinutes {
                    reason: Swapins,
                    minutes: 2
                },
                ReasonMinutes {
                    reason: Critical,
                    minutes: 1
                },
            ]
        );
        assert_eq!(
            d.yellow_reasons,
            vec![ReasonMinutes {
                reason: AvailableYellow,
                minutes: 1
            }]
        );
        assert_eq!(d.unrecorded_min, 0);
    }

    #[test]
    fn old_rows_count_as_unrecorded() {
        let rows = [row(0, Zone::Red, None), row(60_000, Zone::Green, None)];
        let d = &days(&rows, 7, 0, &day_of)[0];
        assert_eq!((d.green_min, d.red_min), (1, 1));
        assert_eq!(d.unrecorded_min, 1);
        assert!(d.red_reasons.is_empty());
    }

    #[test]
    fn empty_or_unknown_reasons_count_as_unrecorded() {
        let rows = [
            row(0, Zone::Red, Some(vec![])),
            row(60_000, Zone::Yellow, Some(vec![Unknown])),
            row(120_000, Zone::Red, Some(vec![Swapins])),
        ];
        let d = &days(&rows, 7, 0, &day_of)[0];
        assert_eq!((d.yellow_min, d.red_min), (1, 2));
        assert_eq!(d.unrecorded_min, 2);
        assert_eq!(d.red_reasons.len(), 1);
        assert!(d.yellow_reasons.is_empty());
    }

    #[test]
    fn day_lookup_by_boundaries_matches_the_local_day() {
        // A 25-hour day, as on a clock change.
        let odd = |ts: i64| {
            if ts < 3 * DAY + 3_600_000 {
                ts.div_euclid(DAY)
            } else {
                (ts - 3_600_000).div_euclid(DAY)
            }
        };
        let starts = day_starts(1, 6, -DAY, 10 * DAY, &odd);
        assert_eq!(starts.len(), 7);
        for ts in (0..8 * DAY).step_by(1_800_000) {
            assert_eq!(day_in(&starts, 1, ts), odd(ts), "{ts}");
        }
    }

    #[test]
    fn streamed_tally_matches_the_slice_version() {
        let rows = [
            row(0, Zone::Red, Some(vec![Swapins])),
            row(60_000, Zone::Green, None),
            row(2 * DAY, Zone::Yellow, Some(vec![AvailableYellow])),
        ];
        let mut t = ZoneTally::new(7, 2, &day_of);
        rows.iter().for_each(|r| t.push(r));
        assert_eq!(t.finish(), days(&rows, 7, 2, &day_of));
    }

    #[test]
    fn yellow_reason_in_a_red_minute_is_not_counted_under_red() {
        let rows = [row(0, Zone::Red, Some(vec![Swapins, AvailableYellow]))];
        let d = &days(&rows, 7, 0, &day_of)[0];
        assert_eq!(d.red_reasons.len(), 1);
        assert_eq!(d.red_reasons[0].reason, Swapins);
        assert!(d.yellow_reasons.is_empty());
    }

    #[test]
    fn days_window_keeps_the_last_n_local_days() {
        let today = 100;
        let rows: Vec<MinuteRow> = (today - 3..=today)
            .map(|d| row(d * DAY, Zone::Green, Some(vec![])))
            .collect();
        let got = days(&rows, 2, today, &day_of);
        let names: Vec<&str> = got.iter().map(|d| d.day.as_str()).collect();
        assert_eq!(names, vec![civil_date(today - 1), civil_date(today)]);
    }

    #[test]
    fn rates_missing_everywhere_stay_none() {
        let samples = [
            sample(1000, Zone::Green, vec![], None),
            sample(2000, Zone::Green, vec![], None),
        ];
        let got = summarize_minute(&samples).unwrap();
        assert_eq!(got.swapin_rate, None);
        assert_eq!(got.decompression_rate, None);
        assert_eq!(got.zone_reasons, Vec::<ZoneReason>::new());
    }
}
