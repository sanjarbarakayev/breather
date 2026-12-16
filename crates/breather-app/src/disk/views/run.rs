//! A storage run in the hero: a status capsule with Stop and a quiet indeterminate bar while
//! it is queued or running, then its measured result for ten minutes. Also the page of one
//! run from the history.

use std::time::Duration;

use breather_proto::{StorageNow, StorageRunState};
use gpui_kit::{prelude::*, *};

use super::{Disk, muted};
use crate::disk::inflight;
use crate::disk::model::{DiskModel, RowId, RunResult, freed_text, key, report_lines};
use crate::format::when;
use crate::module::Tone;
use crate::shell::SelectRow;
use crate::strings::disk_actions as t;
use crate::theme::{
    self, Colors,
    hero::{self, Hero},
};

const BAR_W: Pixels = px(280.0);
const BAR_H: Pixels = px(3.0);
/// The moving piece's share of the track.
const SEGMENT: f32 = 0.32;
const SWEEP: Duration = Duration::from_millis(1400);

/// Text and wash of the hero's capsules: the field's ink on a loud field, the page's text
/// on a quiet one.
fn inks(tone: Tone, loud: bool, c: &Colors) -> (Hsla, Hsla) {
    if loud {
        let ink = c.field(tone).ink;
        (ink, ink.opacity(0.16))
    } else {
        (c.text, c.text.opacity(0.07))
    }
}

/// A rounded label that is not a button: what the page is doing, or what it did.
fn capsule(id: &'static str, text: String, dot: Hsla, ink: Hsla, wash: Hsla) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(14.0))
        .py(px(6.0))
        .rounded_full()
        .bg(wash)
        .font_weight(FontWeight::MEDIUM)
        .child(div().size(px(7.0)).rounded_full().bg(dot))
        .child(theme::text(text, ink))
        .into_any_element()
}

/// The track with a piece sweeping across; under Reduce Motion the track alone, filled
/// evenly, since a parked piece would read as progress.
fn bar(ink: Hsla, cx: &App) -> AnyElement {
    let track = div()
        .id("disk-run-bar")
        .test_support()
        .relative()
        .w(BAR_W)
        .h(BAR_H)
        .rounded_full()
        .overflow_hidden()
        .bg(ink.opacity(0.14));
    if cx.reduce_motion() {
        return track.bg(ink.opacity(0.32)).into_any_element();
    }
    track
        .child(
            div()
                .absolute()
                .top_0()
                .h_full()
                .w(relative(SEGMENT))
                .rounded_full()
                .bg(ink.opacity(0.7))
                .with_animation(
                    "disk-run-sweep",
                    Animation::new(SWEEP).repeat().with_easing(ease_in_out),
                    |d, p| d.left(relative(p * (1.0 + SEGMENT) - SEGMENT)),
                ),
        )
        .into_any_element()
}

/// The hero's action while `now` is queued or running: the capsule, Stop once breatherd has
/// queued it, and the bar under them.
pub fn status(
    disk: &Disk,
    now: &StorageNow,
    now_ms: i64,
    (tone, loud): (Tone, bool),
    cx: &App,
) -> AnyElement {
    let c = theme::colors(cx);
    let (ink, wash) = inks(tone, loud, &c);
    let running = matches!(now.state, StorageRunState::Running { .. });
    let dot = match (loud, running) {
        (true, _) => ink,
        (false, true) => c.series[0],
        (false, false) => c.text_muted,
    };
    let stop = now.queue_id.map(|_| {
        let disk = disk.clone();
        theme::quiet_button(
            "disk-run-stop",
            inflight::stop_label(now),
            if loud { ink } else { c.critical },
            move |_, _, cx| disk.stop_run(cx),
        )
    });
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(capsule(
                    "disk-run-status",
                    inflight::capsule_text(now, now_ms),
                    dot,
                    ink,
                    wash,
                ))
                .children(stop),
        )
        .child(bar(if loud { ink } else { c.series[0] }, cx))
        .into_any_element()
}

/// The usual action with the finished run's result beside it, and a link to its history.
pub fn with_result(
    action: AnyElement,
    result: &RunResult,
    (tone, loud): (Tone, bool),
    cx: &App,
) -> AnyElement {
    let c = theme::colors(cx);
    let (ink, wash) = inks(tone, loud, &c);
    let dot = match (loud, result.freed) {
        (true, _) => ink,
        (false, true) => c.good,
        (false, false) => c.text_muted,
    };
    let link = result.line.map(|i| {
        let row = key(&RowId::Log(i));
        let hover = ink.opacity(0.1);
        div()
            .id("disk-result-link")
            .test_support()
            .px(px(10.0))
            .py(px(6.0))
            .rounded_full()
            .cursor_pointer()
            .hover(move |d| d.bg(hover))
            .on_click(move |_, window, cx| {
                window.dispatch_action(Box::new(SelectRow(row.clone())), cx)
            })
            .child(theme::text(
                t::RESULT_LINK(),
                if loud { ink } else { c.text_muted },
            ))
    });
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(10.0))
        .child(action)
        .child(capsule("disk-result", result.text.clone(), dot, ink, wash))
        .children(link)
        .into_any_element()
}

/// One run from the history: every line it wrote, each path of a removal on its own.
pub fn log_page(model: &DiskModel, line: usize, cx: &App) -> Option<AnyElement> {
    let c = theme::colors(cx);
    let run = model.run_of(line)?;
    let mut lead = Hero::new(
        Tone::Muted,
        t::LOG_TITLE(),
        when(run.finished_ms, model.now_ms()),
    );
    lead.title_size = px(44.0);
    let lines = report_lines(run, true);
    lead.line = lines.first().map(|h| h.detail.clone().into());
    let rows = lines
        .iter()
        .map(|h| {
            let color = match h.freed {
                Some(Some(_)) => c.good,
                _ => c.text_muted,
            };
            div()
                .flex()
                .items_center()
                .gap_4()
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(theme::text(h.what.clone(), c.text)),
                )
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap()
                        .child(theme::text(freed_text(h.freed), color)),
                )
                .into_any_element()
        })
        .collect::<Vec<_>>();
    let body = if rows.is_empty() {
        vec![muted(crate::strings::HISTORY_EMPTY(), &c).into_any_element()]
    } else {
        rows
    };
    Some(
        div()
            .flex()
            .flex_col()
            .child(hero::render(lead, cx))
            .child(div().mt(px(18.0)).child(theme::facts_card(body, cx)))
            .into_any_element(),
    )
}
