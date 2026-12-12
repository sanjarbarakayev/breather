//! `breather-app --bench`: chart load harness. Synthetic data, one point per series per second.

use std::{collections::VecDeque, time::Duration};

use gpui_kit::{
    component::{ActiveTheme, chart::LineChart},
    *,
};

const POINTS: usize = 3600;
const SERIES: usize = 5;

/// `BREATHER_BENCH_SERIES` / `BREATHER_BENCH_POINTS` override the load, to tell GPUI's own cost from the charts'.
fn knob(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Deterministic wave per series; `t` is the sample index.
fn sample(series: usize, t: u64) -> f64 {
    let x = t as f64;
    let phase = series as f64 * 1.3;
    50.0 + 30.0 * (x / 40.0 + phase).sin() + 10.0 * (x / 7.0 + phase * 2.0).sin()
}

#[derive(Clone)]
struct Point {
    label: SharedString,
    value: f64,
}

struct Series {
    points: VecDeque<Point>,
}

pub struct BenchView {
    series: Vec<Series>,
    next_t: u64,
}

impl BenchView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let points = knob("BREATHER_BENCH_POINTS", POINTS);
        let series = (0..knob("BREATHER_BENCH_SERIES", SERIES))
            .map(|s| Series {
                points: (0..points as u64).map(|t| point(s, t)).collect(),
            })
            .collect();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this
                    .update(cx, |view, cx| {
                        view.append();
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
        Self {
            series,
            next_t: points as u64,
        }
    }

    fn append(&mut self) {
        let t = self.next_t;
        self.next_t += 1;
        for (s, series) in self.series.iter_mut().enumerate() {
            series.points.pop_front();
            series.points.push_back(point(s, t));
        }
    }
}

fn point(series: usize, t: u64) -> Point {
    Point {
        label: format!("{t}").into(),
        value: sample(series, t),
    }
}

impl Render for BenchView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = [
            cx.theme().chart_1,
            cx.theme().chart_2,
            cx.theme().chart_3,
            cx.theme().chart_4,
            cx.theme().chart_5,
        ];
        let charts = self.series.iter().zip(colors).map(|(s, color)| {
            let data: Vec<Point> = s.points.iter().cloned().collect();
            div().flex_1().child(
                LineChart::new(data)
                    .x(|p: &Point| p.label.clone())
                    .y(|p: &Point| p.value)
                    .linear()
                    .tick_margin(600)
                    .y_axis(true)
                    .stroke(color),
            )
        });
        div()
            .flex()
            .size_full()
            .child(div().w(px(200.0)).h_full())
            .child(div().w(px(300.0)).h_full())
            .child(div().flex().flex_col().flex_1().h_full().children(charts))
    }
}
