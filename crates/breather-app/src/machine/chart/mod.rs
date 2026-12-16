//! Our own time chart: the available history (5 to 60 minutes) on x, data only where it
//! exists, y labels in a gutter outside the plot, threshold rules and a hover crosshair.

pub mod scale;

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{prelude::*, *};

use crate::format::clock;
use crate::strings;
use crate::theme::{self, AREA_ALPHA, Colors, LINE_WIDTH, RULE_ALPHA};
use scale::{Frame, gutter, hovered, project};

/// The plot grows with the pane; label collisions are judged at this smallest height,
/// so labels that clear each other here clear each other at any taller size.
pub const PLOT_MIN: f32 = 150.0;
const GUTTER: f32 = 52.0;
const LABEL_SIZE: f32 = 11.0;
const LABEL_LINE: f32 = 13.0;
// A hovered bucket further than this from any point sits in a gap: no readout.
const HOVER_REACH_MS: i64 = super::model::BUCKET_MS;

/// Where the pointer rests, in which chart: x across the plot in ten-thousandths, so the
/// point under a still pointer is found again on each frame instead of drifting with time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hover {
    pub chart: &'static str,
    pub x: u16,
}

const HOVER_SCALE: f32 = 10_000.0;

pub type HoverCell = Rc<Cell<Option<Hover>>>;

pub struct Series {
    pub runs: Vec<Vec<(i64, f32)>>,
    pub color: Hsla,
    /// Named in the tooltip when a chart has more than one series.
    pub name: Option<&'static str>,
    pub area: bool,
}

pub struct Rule {
    pub value: f32,
    pub color: Hsla,
    pub label: &'static str,
    /// A second line under the label, such as the rule's value.
    pub detail: Option<SharedString>,
}

pub struct Chart {
    pub id: &'static str,
    pub title: &'static str,
    /// The current value(s) and legend, right side of the header.
    pub value: AnyElement,
    pub series: Vec<Series>,
    pub frame: Frame,
    pub ticks: Vec<f32>,
    pub tick_text: fn(f32) -> String,
    pub tip_text: fn(f32) -> String,
    pub rules: Vec<Rule>,
}

fn small(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .text_size(px(LABEL_SIZE))
        .line_height(px(LABEL_LINE))
        .whitespace_nowrap()
        .child(theme::text(text, color))
}

/// A short stroke of the series colour: identity for a legend entry.
pub fn line_key(color: Hsla) -> Div {
    div().w(px(10.0)).h(px(2.0)).bg(color)
}

/// Absolutely placed so its text centre sits at fraction `y` of the plot height, moved
/// down by `nudge` px (a rule label pushed off a neighbour).
fn at_y(y: f32, nudge: f32) -> Div {
    div()
        .absolute()
        .top(relative(y))
        .mt(px(nudge - LABEL_LINE / 2.0))
}

fn y_gutter(chart: &Chart, c: &Colors) -> Div {
    let tick_fs: Vec<f32> = chart.ticks.iter().map(|v| chart.frame.y(*v)).collect();
    let rule_fs: Vec<f32> = chart.rules.iter().map(|r| chart.frame.y(r.value)).collect();
    let at_min = |fs: &[f32]| fs.iter().map(|f| f * PLOT_MIN).collect::<Vec<_>>();
    let rule_ys = at_min(&rule_fs);
    let heights: Vec<f32> = chart
        .rules
        .iter()
        .map(|r| LABEL_LINE * if r.detail.is_some() { 2.0 } else { 1.0 })
        .collect();
    let placed = gutter(&at_min(&tick_fs), &rule_ys, &heights, LABEL_LINE);
    let ticks = placed.ticks.iter().map(|&i| {
        at_y(tick_fs[i], 0.0)
            .right(px(10.0))
            .child(small((chart.tick_text)(chart.ticks[i]), c.text_faint))
    });
    let rules = chart.rules.iter().enumerate().map(|(i, rule)| {
        at_y(rule_fs[i], placed.rules[i] - rule_ys[i])
            .right(px(10.0))
            .flex()
            .flex_col()
            .items_end()
            .child(small(rule.label, rule.color))
            .children(rule.detail.clone().map(|d| small(d, rule.color)))
    });
    div()
        .relative()
        .flex_none()
        .w(px(GUTTER))
        .h_full()
        .children(ticks)
        .children(rules)
}

/// Projected runs of one series, with its colour and whether it fills an area.
type PaintLine = (Vec<Vec<(f32, f32)>>, Hsla, bool);

struct Paint {
    lines: Vec<PaintLine>,
    grid: Vec<f32>,
    rules: Vec<(f32, Hsla)>,
    colors: Colors,
}

fn to_px(b: &Bounds<Pixels>, (x, y): (f32, f32)) -> Point<Pixels> {
    point(
        b.origin.x + b.size.width * x,
        b.origin.y + b.size.height * y,
    )
}

fn hline(b: &Bounds<Pixels>, y: f32, color: Hsla) -> PaintQuad {
    let top = (b.origin.y + b.size.height * y - px(0.5)).round();
    fill(
        Bounds::new(point(b.origin.x, top), size(b.size.width, px(1.0))),
        color,
    )
}

fn paint(b: Bounds<Pixels>, p: Paint, window: &mut Window) {
    for y in &p.grid {
        let color = if *y >= 0.999 {
            p.colors.axis
        } else {
            p.colors.grid
        };
        window.paint_quad(hline(&b, *y, color));
    }
    for (y, color) in &p.rules {
        let at = (b.origin.y + b.size.height * *y).round() + px(0.5);
        let mut rule = PathBuilder::stroke(px(1.0)).dash_array(&[px(4.0), px(4.0)]);
        rule.move_to(point(b.origin.x, at));
        rule.line_to(point(b.origin.x + b.size.width, at));
        if let Ok(path) = rule.build() {
            window.paint_path(path, color.opacity(RULE_ALPHA));
        }
    }
    for (runs, color, area) in &p.lines {
        for run in runs {
            if run.len() == 1 {
                let c = to_px(&b, run[0]);
                let dot = Bounds::new(point(c.x - px(2.0), c.y - px(2.0)), size(px(4.0), px(4.0)));
                window.paint_quad(fill(dot, *color).corner_radii(px(2.0)));
                continue;
            }
            if *area {
                let mut shape = PathBuilder::fill();
                shape.move_to(to_px(&b, (run[0].0, 1.0)));
                for p in run {
                    shape.line_to(to_px(&b, *p));
                }
                shape.line_to(to_px(&b, (run[run.len() - 1].0, 1.0)));
                shape.close();
                if let Ok(path) = shape.build() {
                    window.paint_path(path, color.opacity(AREA_ALPHA));
                }
            }
            let mut line = PathBuilder::stroke(px(LINE_WIDTH));
            line.move_to(to_px(&b, run[0]));
            for p in &run[1..] {
                line.line_to(to_px(&b, *p));
            }
            if let Ok(path) = line.build() {
                window.paint_path(path, *color);
            }
        }
    }
}

/// The tooltip line: when, then each series' value, named when there are several.
fn tip_line(chart: &Chart, ts: i64, values: &[(&Series, f32)]) -> String {
    // Clock time, not "n s ago": a settled point keeps its label while the window slides.
    let when = clock(ts);
    let parts = values.iter().map(|(s, v)| match s.name {
        Some(name) => format!("{name} {}", (chart.tip_text)(*v)),
        None => (chart.tip_text)(*v),
    });
    std::iter::once(when)
        .chain(parts)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Crosshair and a one-line tooltip for the hovered bucket, when it holds data.
fn readout(chart: &Chart, hover: Option<Hover>, c: &Colors) -> Option<AnyElement> {
    let hover = hover.filter(|h| h.chart == chart.id)?;
    let first = chart.series.first()?;
    let x = f32::from(hover.x) / HOVER_SCALE;
    let (run, ix) = hovered(&first.runs, &chart.frame, x, HOVER_REACH_MS)?;
    let ts = first.runs[run][ix].0;
    let x = chart.frame.x(ts);
    let values: Vec<(&Series, f32)> = chart
        .series
        .iter()
        .filter_map(|s| Some((s, s.runs.get(run)?.get(ix)?.1)))
        .collect();
    let tip = div()
        .absolute()
        .top_1()
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .border_1()
        .border_color(c.line)
        .bg(c.tip_bg)
        .text_size(px(12.0))
        .text_color(c.text)
        .whitespace_nowrap()
        .child(theme::text(tip_line(chart, ts, &values), c.text));
    let tip = if x > 0.7 {
        tip.right(relative(1.0 - x)).mr_2()
    } else {
        tip.left(relative(x)).ml_2()
    };
    Some(
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(x))
                    .w(px(1.0))
                    .bg(c.text_muted),
            )
            .child(tip)
            .into_any_element(),
    )
}

fn plot(chart: &Chart, hover: &HoverCell, c: &Colors) -> AnyElement {
    let frame = chart.frame;
    let data = Paint {
        lines: chart
            .series
            .iter()
            .map(|s| (project(&s.runs, &frame), s.color, s.area))
            .collect(),
        grid: chart.ticks.iter().map(|v| frame.y(*v)).collect(),
        rules: chart
            .rules
            .iter()
            .map(|r| (frame.y(r.value), r.color))
            .collect(),
        colors: *c,
    };
    let bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
    let seen = bounds.clone();
    let id = chart.id;
    let (on_move, on_leave) = (hover.clone(), hover.clone());
    div()
        .id(SharedString::from(format!("{id}-plot")))
        .test_support()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(
            canvas(
                move |b, _, _| seen.set(Some(b)),
                move |b, (), window, _| paint(b, data, window),
            )
            .size_full(),
        )
        .children(readout(chart, hover.get(), c))
        .on_mouse_move(move |e: &MouseMoveEvent, window, _| {
            let Some(b) = bounds.get() else {
                return;
            };
            let x = f32::from(e.position.x - b.origin.x) / f32::from(b.size.width).max(1.0);
            let next = Some(Hover {
                chart: id,
                x: (x.clamp(0.0, 1.0) * HOVER_SCALE).round() as u16,
            });
            if on_move.get() != next {
                on_move.set(next);
                window.refresh();
            }
        })
        .on_hover(move |inside, window, _| {
            if !*inside && on_leave.get().is_some_and(|h| h.chart == id) {
                on_leave.set(None);
                window.refresh();
            }
        })
        .into_any_element()
}

pub fn render(chart: Chart, hover: &HoverCell, c: &Colors) -> AnyElement {
    let header = div()
        .flex()
        .items_end()
        .justify_between()
        .gap(px(10.0))
        .pl(px(GUTTER))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(theme::text(chart.title, c.text)),
        );
    let body = div()
        .flex()
        .flex_1()
        .min_h(px(PLOT_MIN))
        .mt_2()
        .child(y_gutter(&chart, c))
        .child(plot(&chart, hover, c));
    let axis = div()
        .flex()
        .justify_between()
        .pl(px(GUTTER))
        .pt_1()
        .child(small(
            format!(
                "{} {} {}",
                chart.frame.minutes(),
                strings::UNIT_MIN(),
                strings::AGO()
            ),
            c.text_faint,
        ))
        .child(small(strings::AXIS_NOW(), c.text_faint));
    div()
        .id(chart.id)
        .flex_1()
        .flex()
        .flex_col()
        .child(header.child(chart.value))
        .child(body)
        .child(axis)
        .into_any_element()
}
