//! Pure chart geometry: the fixed hour window, y scale, ticks, gutter labels and hover snapping.

use super::super::model::BUCKET_MS;

pub const WINDOW_MS: i64 = 3_600_000;
const MIN_WINDOW_MS: i64 = 300_000;
const MINUTE_MS: i64 = 60_000;

/// How far back the x axis reaches: the history there is, in whole minutes, at least
/// 5 minutes so a fresh start is not a sliver, at most the hour breatherd keeps.
pub fn window_ms(oldest_ms: i64, now_ms: i64) -> i64 {
    let span = (now_ms - oldest_ms).max(0);
    let minutes = (span + MINUTE_MS - 1) / MINUTE_MS;
    (minutes * MINUTE_MS).clamp(MIN_WINDOW_MS, WINDOW_MS)
}

/// What a plot spans: the last `window_ms` on x, `lo..hi` on y.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub t0: i64,
    pub t1: i64,
    pub lo: f32,
    pub hi: f32,
}

impl Frame {
    pub fn new(now_ms: i64, window_ms: i64, lo: f32, hi: f32) -> Frame {
        Frame {
            t0: now_ms - window_ms,
            t1: now_ms,
            lo,
            hi,
        }
    }

    #[cfg(test)]
    pub fn hour(now_ms: i64, lo: f32, hi: f32) -> Frame {
        Frame::new(now_ms, WINDOW_MS, lo, hi)
    }

    /// The span in whole minutes, for the left axis label.
    pub fn minutes(&self) -> i64 {
        (self.t1 - self.t0) / MINUTE_MS
    }

    /// 0 at the left edge (an hour ago), 1 at the right (now).
    pub fn x(&self, ts: i64) -> f32 {
        (ts - self.t0) as f32 / (self.t1 - self.t0).max(1) as f32
    }

    /// 0 at the top (`hi`), 1 at the bottom (`lo`); values outside are pinned to the edge.
    pub fn y(&self, v: f32) -> f32 {
        let span = (self.hi - self.lo).max(f32::EPSILON);
        (1.0 - (v - self.lo) / span).clamp(0.0, 1.0)
    }

    /// The bucket time under a pointer at `x` (0..1), so hover changes once per bucket.
    pub fn snap(&self, x: f32) -> i64 {
        let buckets = (self.t1 - self.t0) / BUCKET_MS;
        let at = (x.clamp(0.0, 1.0) * buckets as f32).round() as i64;
        self.t0 + at * BUCKET_MS
    }
}

/// Runs as (x, y) fractions, keeping only points inside the window.
pub fn project(runs: &[Vec<(i64, f32)>], frame: &Frame) -> Vec<Vec<(f32, f32)>> {
    runs.iter()
        .map(|run| {
            run.iter()
                .filter(|(ts, _)| *ts >= frame.t0 && *ts <= frame.t1)
                .map(|(ts, v)| (frame.x(*ts), frame.y(*v)))
                .collect::<Vec<_>>()
        })
        .filter(|run| !run.is_empty())
        .collect()
}

/// A round top for a scale from 0: twice the smallest 1, 2, 2.5 or 5 step (times a power
/// of ten) that covers `peak`, and never below `floor`. Ticks then sit at 0, step, top.
pub fn nice_top(peak: f32, floor: f32) -> f32 {
    let want = peak.max(floor).max(f32::EPSILON) / 2.0;
    let mag = 10f32.powf(want.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .into_iter()
        .map(|m| m * mag)
        .find(|s| *s >= want * 0.999_9)
        .unwrap_or(10.0 * mag);
    2.0 * step
}

/// Three ticks: the bottom, the middle and the top of the scale.
pub fn ticks(lo: f32, hi: f32) -> [f32; 3] {
    [lo, (lo + hi) / 2.0, hi]
}

/// Labels in the y gutter, in pixels from the plot top.
#[derive(Debug, Clone, PartialEq)]
pub struct Gutter {
    /// Tick labels that do not collide with a rule label.
    pub ticks: Vec<usize>,
    /// One y per rule, pushed down just enough to keep `gap` between rule labels.
    pub rules: Vec<f32>,
}

/// Rule labels sit at their lines and win over ticks; a tick whose label would overlap a
/// rule label is dropped rather than moved off its value. Labels are `gap` tall, centred on
/// their y; a rule label of `heights[i]` hangs that far down from its first line.
pub fn gutter(ticks: &[f32], rules: &[f32], heights: &[f32], gap: f32) -> Gutter {
    let mut order: Vec<usize> = (0..rules.len()).collect();
    order.sort_by(|a, b| rules[*a].total_cmp(&rules[*b]));
    let mut placed = vec![0.0; rules.len()];
    let mut floor = f32::NEG_INFINITY;
    for i in order {
        let y = rules[i].max(floor);
        placed[i] = y;
        floor = y + heights[i];
    }
    let kept = ticks
        .iter()
        .enumerate()
        .filter(|(_, t)| {
            placed
                .iter()
                .zip(heights)
                .all(|(r, h)| **t <= r - gap || **t >= r + h)
        })
        .map(|(i, _)| i)
        .collect();
    Gutter {
        ticks: kept,
        rules: placed,
    }
}

/// The point of `runs` nearest to `ts`, as (run, index), when one lies within `max_ms`.
pub fn nearest(runs: &[Vec<(i64, f32)>], ts: i64, max_ms: i64) -> Option<(usize, usize)> {
    runs.iter()
        .enumerate()
        .flat_map(|(r, run)| run.iter().enumerate().map(move |(i, p)| (r, i, p.0)))
        .map(|(r, i, t)| ((t - ts).abs(), r, i))
        .filter(|(d, _, _)| *d <= max_ms)
        .min_by_key(|(d, _, _)| *d)
        .map(|(_, r, i)| (r, i))
}

/// The point under a pointer at `x` (0..1) of `frame`, resolved anew for each frame so a
/// still pointer stays on the same settled point while the window slides.
pub fn hovered(
    runs: &[Vec<(i64, f32)>],
    frame: &Frame,
    x: f32,
    max_ms: i64,
) -> Option<(usize, usize)> {
    let at = frame.t0 + (x.clamp(0.0, 1.0) * (frame.t1 - frame.t0) as f32) as i64;
    nearest(runs, at, max_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 10_000_000_000;

    #[test]
    fn frame_spans_the_last_hour() {
        let f = Frame::hour(NOW, 0.0, 100.0);
        assert_eq!(f.x(NOW - WINDOW_MS), 0.0);
        assert_eq!(f.x(NOW), 1.0);
        assert_eq!(f.x(NOW - WINDOW_MS / 2), 0.5);
        assert_eq!(f.y(100.0), 0.0);
        assert_eq!(f.y(0.0), 1.0);
        assert_eq!(f.y(25.0), 0.75);
        // Out of range values stay on the plot edge.
        assert_eq!(f.y(130.0), 0.0);
        assert_eq!(f.y(-5.0), 1.0);
    }

    #[test]
    fn window_follows_the_history_between_5_and_60_minutes() {
        let min = 60_000;
        assert_eq!(window_ms(NOW - 3 * min, NOW), 5 * min);
        assert_eq!(window_ms(NOW - 20 * min, NOW), 20 * min);
        assert_eq!(window_ms(NOW - 120 * min, NOW), 60 * min);
        // A part minute counts as a whole one, so the oldest sample stays on the plot.
        assert_eq!(window_ms(NOW - 20 * min - 10_000, NOW), 21 * min);
        assert_eq!(window_ms(NOW, NOW), 5 * min);
        assert_eq!(Frame::new(NOW, 20 * min, 0.0, 1.0).minutes(), 20);
    }

    #[test]
    fn three_minutes_of_data_fill_most_of_a_5_minute_window() {
        let f = Frame::new(NOW, window_ms(NOW - 180_000, NOW), 0.0, 1.0);
        let runs = vec![vec![(NOW - 180_000, 0.5), (NOW, 0.5)]];
        let got = project(&runs, &f);
        assert_eq!(got.len(), 1);
        assert!((got[0][0].0 - 0.4).abs() < 1e-6);
        assert_eq!(got[0][1].0, 1.0);
    }

    #[test]
    fn project_drops_points_outside_and_empty_runs() {
        let f = Frame::hour(NOW, 0.0, 1.0);
        let runs = vec![
            vec![(NOW - WINDOW_MS - 10_000, 1.0)],
            vec![(NOW - WINDOW_MS - 5_000, 1.0), (NOW - 60_000, 1.0)],
        ];
        let got = project(&runs, &f);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].len(), 1);
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn nice_tops() {
        for (peak, floor, want) in [
            (0.0, 1.0, 1.0),
            (1.5, 1.0, 2.0),
            (3.4, 1.0, 4.0),
            (4.6, 1.0, 5.0),
            (8.7, 1.0, 10.0),
            (10.5, 1.0, 20.0),
            (0.3, 0.0, 0.4),
        ] {
            let got = nice_top(peak, floor);
            assert!(
                close(got, want),
                "nice_top({peak}, {floor}) = {got}, want {want}"
            );
        }
        assert_eq!(ticks(0.0, 10.0), [0.0, 5.0, 10.0]);
    }

    #[test]
    fn rule_labels_win_over_close_ticks() {
        // Plot 140 px; ticks at 0, 70, 140; rules at 12 and 26.
        let g = gutter(&[0.0, 70.0, 140.0], &[26.0, 12.0], &[13.0, 13.0], 13.0);
        assert_eq!(g.ticks, [1, 2]);
        assert_eq!(g.rules, [26.0, 12.0]);
        // Rules closer than the gap: the lower label moves down, the upper stays on its line.
        let g = gutter(&[70.0], &[10.0, 15.0], &[13.0, 13.0], 13.0);
        assert_eq!(g.rules, [10.0, 23.0]);
        assert_eq!(g.ticks, [0]);
        assert_eq!(gutter(&[0.0, 70.0], &[], &[], 13.0).ticks, [0, 1]);
    }

    #[test]
    fn a_two_line_rule_label_clears_ticks_below_it() {
        // Rule at 120 with a second line: the 140 tick sits under that line and goes,
        // a one-line label would have kept it.
        assert_eq!(gutter(&[0.0, 140.0], &[120.0], &[26.0], 13.0).ticks, [0]);
        assert_eq!(gutter(&[0.0, 140.0], &[120.0], &[13.0], 13.0).ticks, [0, 1]);
        // A rule below a two-line label moves down past both lines.
        assert_eq!(
            gutter(&[], &[10.0, 15.0], &[26.0, 13.0], 13.0).rules,
            [10.0, 36.0]
        );
    }

    #[test]
    fn a_still_pointer_keeps_its_point_as_time_passes() {
        let runs = vec![
            (0..120)
                .map(|i| (NOW - WINDOW_MS + i * BUCKET_MS + BUCKET_MS / 2, i as f32))
                .collect::<Vec<_>>(),
        ];
        // x on point 72 (a bucket middle) at NOW: it stays the hovered point for 15 s.
        let x = (72 * BUCKET_MS + BUCKET_MS / 2) as f32 / WINDOW_MS as f32;
        let at = |now: i64| hovered(&runs, &Frame::hour(now, 0.0, 1.0), x, BUCKET_MS);
        let first = at(NOW);
        assert_eq!(first, Some((0, 72)));
        // The frame moves every second; the point under a still pointer must not.
        assert_eq!(at(NOW + 1_000), first);
        assert_eq!(at(NOW + 2_000), first);
    }

    #[test]
    fn hover_snaps_to_buckets_and_finds_points() {
        let f = Frame::hour(NOW, 0.0, 1.0);
        assert_eq!(f.snap(1.0), NOW);
        assert_eq!(f.snap(0.0), NOW - WINDOW_MS);
        assert_eq!(f.snap(0.5), NOW - WINDOW_MS / 2);
        assert_eq!((f.snap(0.3) - f.t0) % BUCKET_MS, 0);
        let runs = vec![
            vec![(1_000, 1.0), (6_000, 2.0)],
            vec![(60_000, 3.0), (65_000, 4.0)],
        ];
        assert_eq!(nearest(&runs, 5_000, 10_000), Some((0, 1)));
        assert_eq!(nearest(&runs, 62_000, 10_000), Some((1, 0)));
        // Inside a gap nothing is close enough.
        assert_eq!(nearest(&runs, 33_000, 10_000), None);
    }
}
