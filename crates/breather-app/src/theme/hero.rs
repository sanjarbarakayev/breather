//! The field that opens a page: the page's state in its tone's colour, one big figure or
//! title, a plain line under it, a few side facts, and optionally its recent history.

use gpui_kit::{prelude::*, *};

use std::time::Duration;

use super::{Colors, colors, numeral, text};
use crate::module::Tone;

const RADIUS: f32 = 22.0;
/// Secondary text in the field (labels, unit) is ink at this alpha; tests check its contrast.
pub const SOFT_ALPHA: f32 = 0.92;
/// The band sits under the text in its own strip, so a tall figure never runs into it.
const BAND_H: f32 = 80.0;
/// The area under the line fades from this alpha at the top to nothing at the bottom, so a
/// high, flat line does not leave a solid block under it.
const BAND_FILL: f32 = 0.22;
/// Paths are not clipped by the rounded corners, so the band keeps clear of them.
const BAND_INSET: f32 = 26.0;
const BAND_LINE: f32 = 0.95;

/// Runs of `(ms, value)` over `start_ms..end_ms`, drawn between `min` and `max`. A break
/// between runs (breatherd down, the Mac asleep) stays a break.
pub struct Band {
    pub runs: Vec<Vec<(i64, f32)>>,
    pub start_ms: i64,
    pub end_ms: i64,
    pub min: f32,
    pub max: f32,
}

impl Band {
    fn drawable(&self) -> bool {
        self.runs.iter().any(|r| r.len() > 1)
    }
}

pub struct Hero {
    pub tone: Tone,
    /// The tone dot beside the kick of a quiet field; off where the tone means nothing.
    pub dot: bool,
    /// Fill the field with the tone's colour. Off, the field is a quiet card and the tone
    /// shows only in a dot and the band, so a page that changes state often does not flash;
    /// set it where the state asks for action.
    pub loud: bool,
    /// Empty for none.
    pub kick: SharedString,
    /// The figure (a number) or, for pages about one thing, its title.
    pub title: SharedString,
    pub title_size: Pixels,
    pub unit: Option<SharedString>,
    pub line: Option<SharedString>,
    /// A long line wraps at this width instead of running the field's full width.
    pub line_max_w: Option<Pixels>,
    pub side: Vec<(SharedString, SharedString)>,
    pub band: Option<Band>,
    pub action: Option<AnyElement>,
}

impl Hero {
    pub fn new(tone: Tone, kick: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            tone,
            dot: true,
            loud: false,
            kick: kick.into(),
            title: title.into(),
            title_size: px(64.0),
            unit: None,
            line: None,
            line_max_w: None,
            side: Vec::new(),
            band: None,
            action: None,
        }
    }
}

/// One run placed by time in a `w` by `h` box, `max` at the top; values and times outside
/// the window are clamped so nothing leaves the field.
pub fn band_points(
    run: &[(i64, f32)],
    start_ms: i64,
    end_ms: i64,
    w: f32,
    h: f32,
    min: f32,
    max: f32,
) -> Vec<(f32, f32)> {
    let span = (max - min).max(f32::EPSILON);
    let width_ms = (end_ms - start_ms).max(1) as f32;
    run.iter()
        .map(|&(t, v)| {
            let x = ((t - start_ms) as f32 / width_ms).clamp(0.0, 1.0);
            let y = ((v - min) / span).clamp(0.0, 1.0);
            (x * w, h * (1.0 - y))
        })
        .collect()
}

fn paint_run(b: Bounds<Pixels>, points: &[(f32, f32)], ink: Hsla, window: &mut Window) {
    if points.len() < 2 {
        return;
    }
    let at = |(x, y): (f32, f32)| point(b.origin.x + px(x), b.origin.y + px(y));
    let bottom = b.origin.y + b.size.height;
    let (first, last) = (points[0].0, points[points.len() - 1].0);
    let mut area = PathBuilder::fill();
    area.move_to(point(b.origin.x + px(first), bottom));
    for p in points {
        area.line_to(at(*p));
    }
    area.line_to(point(b.origin.x + px(last), bottom));
    if let Ok(path) = area.build() {
        let fade = linear_gradient(
            180.0,
            linear_color_stop(ink.opacity(BAND_FILL), 0.0),
            linear_color_stop(ink.opacity(0.0), 1.0),
        );
        window.paint_path(path, fade);
    }
    let mut line = PathBuilder::stroke(px(2.0));
    line.move_to(at(points[0]));
    for p in &points[1..] {
        line.line_to(at(*p));
    }
    if let Ok(path) = line.build() {
        window.paint_path(path, ink.opacity(BAND_LINE));
    }
}

fn band_canvas(band: Band, ink: Hsla, now: Option<Hsla>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, (), window, _| {
            let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
            let mut last = None;
            for run in &band.runs {
                let points = band_points(run, band.start_ms, band.end_ms, w, h, band.min, band.max);
                paint_run(b, &points, ink, window);
                last = points.last().copied().or(last);
            }
            if let (Some(color), Some((x, y))) = (now, last) {
                let r = 4.5;
                let at = point(b.origin.x + px(x - r), b.origin.y + px(y - r));
                window.paint_quad(
                    fill(Bounds::new(at, size(px(2.0 * r), px(2.0 * r))), color)
                        .corner_radii(px(r)),
                );
            }
        },
    )
    .w_full()
    .h(px(BAND_H))
}

/// The action inside a field: an ink capsule with the field's colour as its text, so it
/// reads on every field of every theme (the accent may match the field).
pub fn field_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let field = colors(cx).field(tone);
    let hover = field.ink.opacity(0.86);
    div()
        .id(id)
        .test_support()
        .px(px(14.0))
        .py(px(6.0))
        .rounded_full()
        .cursor_pointer()
        .font_weight(FontWeight::MEDIUM)
        .bg(field.ink)
        .hover(move |d| d.bg(hover))
        .on_click(on_click)
        .child(text(label, field.from))
        .into_any_element()
}

/// The tone's own colour, for the dot and band of a quiet field.
fn tone_color(tone: Tone, c: &Colors) -> Hsla {
    match tone {
        Tone::Normal => c.accent,
        Tone::Good => c.good,
        Tone::Warn => c.warning,
        Tone::Danger => c.critical,
        Tone::Muted => c.text_muted,
    }
}

pub fn render(h: Hero, cx: &App) -> AnyElement {
    let c = colors(cx);
    let field = c.field(h.tone);
    let mark = tone_color(h.tone, &c);
    let (ink, soft, band_ink): (Hsla, Hsla, Hsla) = if h.loud {
        (field.ink, field.ink.opacity(SOFT_ALPHA), field.ink)
    } else {
        // A quiet field keeps its band neutral; the zone's colour is the dot by the title and
        // the "now" mark at the band's end.
        (c.text, c.text_muted, c.text_muted)
    };
    let fill: Background = if !h.loud {
        c.hero_card.into()
    } else if field.from == field.to {
        field.from.into()
    } else {
        linear_gradient(
            165.0,
            linear_color_stop(field.from, 0.0),
            linear_color_stop(field.to, 1.0),
        )
    };
    let band = h.band.filter(Band::drawable);
    let has_band = band.is_some();
    // Bottom-aligned with a lift: the figure is plain text and the unit a label, so their
    // baselines do not line up on their own.
    let lift = h.title_size * 0.12;
    let figure = div()
        .flex()
        // A long unit drops under the figure in a narrow window, and wraps there.
        .flex_wrap()
        .items_end()
        .gap(px(10.0))
        .child(numeral(h.title, h.title_size, ink, cx))
        .children(h.unit.map(|u| {
            div()
                .min_w_0()
                .pb(lift)
                .text_size(px(22.0))
                .child(text(u, soft))
        }));
    let words = div()
        .relative()
        .min_w_0()
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .when(!h.kick.is_empty(), |d| {
            d.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(!h.loud && h.dot, |d| {
                        d.child(div().size(px(9.0)).rounded_full().bg(mark))
                    })
                    .child(text(h.kick, ink)),
            )
        })
        .child(figure)
        .children(h.line.map(|l| {
            div()
                .text_size(px(14.0))
                .when_some(h.line_max_w, |d, w| d.max_w(w))
                .child(text(l, ink))
        }))
        .children(h.action.map(|a| div().pt(px(6.0)).flex().child(a)));
    let side = div()
        .relative()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(8.0))
        .children(h.side.into_iter().map(|(label, value)| {
            div()
                .flex()
                .flex_col()
                .items_end()
                .child(div().text_size(px(12.0)).child(text(label, soft)))
                .child(numeral(value, px(17.0), ink, cx))
        }));
    let loud = h.loud;
    div()
        .id("hero")
        .relative()
        .w_full()
        .rounded(px(RADIUS))
        .overflow_hidden()
        .bg(fill)
        .when(!loud, |d| {
            d.border_1().border_color(c.glass_line).child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(RADIUS))
                    .right(px(RADIUS))
                    .h(px(1.0))
                    .bg(c.highlight),
            )
        })
        .px(px(BAND_INSET))
        .pt(px(22.0))
        .pb(px(if has_band { 14.0 } else { 22.0 }))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(div().flex().gap(px(24.0)).child(words).child(side))
        .children(band.map(|b| band_canvas(b, band_ink, (!h.loud).then_some(mark))))
        // A change of state fades in instead of snapping; the id changes with it, which is
        // what replays the animation.
        .with_animation(
            ("hero-state", usize::from(loud)),
            Animation::new(Duration::from_millis(220)).with_easing(ease_in_out),
            |d, t| d.opacity(0.35 + 0.65 * t),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::band_points;

    #[test]
    fn band_points_place_by_time() {
        let run = [(0, 0.0), (500, 5.0), (1000, 10.0)];
        let p = band_points(&run, 0, 1000, 200.0, 100.0, 0.0, 10.0);
        assert_eq!(p, vec![(0.0, 100.0), (100.0, 50.0), (200.0, 0.0)]);
    }

    #[test]
    fn a_late_run_starts_where_its_time_is() {
        let run = [(750, 5.0), (1000, 5.0)];
        let p = band_points(&run, 0, 1000, 200.0, 100.0, 0.0, 10.0);
        assert_eq!(p[0].0, 150.0);
    }

    #[test]
    fn band_points_clamp_out_of_range() {
        let run = [(-100, -5.0), (2000, 20.0)];
        let p = band_points(&run, 0, 1000, 10.0, 10.0, 0.0, 10.0);
        assert_eq!(p, vec![(0.0, 10.0), (10.0, 0.0)]);
    }

    #[test]
    fn band_points_empty() {
        assert!(band_points(&[], 0, 1, 10.0, 10.0, 0.0, 1.0).is_empty());
    }
}
