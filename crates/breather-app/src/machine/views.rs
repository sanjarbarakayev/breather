//! Machine pages: the overview with live charts, and one page per job.

use breather_proto::{FinishedRun, Origin, Pressure, Sample, Zone, ZoneReason};
use gpui_kit::{component::ActiveTheme, prelude::*, *};

use super::chart::{
    self, Chart, Rule, Series,
    scale::{Frame, nice_top, ticks, window_ms},
};
use super::model::{MachineModel, Metric, RowId};
use super::module::{Confirm, JobAction, JobInfo, Machine, MachineState, RunsKey, parse_key};
use super::source::Link;
use crate::format::{disk_gb, duration, gb, gb_num};
use crate::strings;
use crate::theme::{self, Colors};
use crate::toast;

const GIB: f32 = 1_073_741_824.0;
const MIB: f32 = 1_048_576.0;
// Mirrors breatherd's zone.rs; the app only draws them, breatherd decides the zone.
const AVAILABLE_YELLOW: f32 = 3.0 * GIB;
const AVAILABLE_RED: f32 = 1.5 * GIB;
const SWAPIN_RED: f32 = 640.0;
const PAGE_BYTES: f32 = 16_384.0;
const CELL_MIN: Pixels = px(340.0);
const CELL_MIN_H: Pixels = px(230.0);

pub fn page(machine: &Machine, row: &str, cx: &mut App) -> AnyElement {
    let id = parse_key(row).unwrap_or(RowId::Overview);
    let info = machine.state().job_info(&id);
    if let Some(info) = &info {
        machine.want_history(&(info.kind.clone(), info.project.clone()));
    }
    let cx: &App = cx;
    let state = machine.state();
    let body = match &info {
        Some(info) => job(machine, &state, info, cx),
        None => overview(machine, &state, cx),
    };
    div()
        .id("machine-page")
        .relative()
        .text_size(px(13.0))
        .w_full()
        // At least the pane's height so the overview can fill it; taller content scrolls.
        .min_h_full()
        .flex()
        .flex_col()
        .children(banner(&state, cx))
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .pt(px(18.0))
                .px(px(28.0))
                .pb(px(22.0))
                .child(body),
        )
        .children(state.toast().map(|text| {
            div()
                .absolute()
                .top_3()
                .right_3()
                .child(toast::render(text, cx))
        }))
        .into_any_element()
}

fn banner(state: &MachineState, cx: &App) -> Option<AnyElement> {
    let Link::Disconnected { last_ok_ms, .. } = &state.snapshot().link else {
        return None;
    };
    let text = match last_ok_ms {
        Some(ms) => {
            let ago = duration(u64::try_from(state.now_ms() - ms).unwrap_or(0));
            format!("{}, {ago} {}", strings::BREATHERD_DOWN, strings::AGO)
        }
        None => strings::BREATHERD_DOWN.to_string(),
    };
    let theme = cx.theme();
    Some(
        div()
            .id("breatherd-banner")
            .test_support()
            .px_4()
            .py_2()
            .bg(theme.danger)
            .text_sm()
            .child(theme::text(text, theme.danger_foreground))
            .into_any_element(),
    )
}

fn origin_name(origin: Origin) -> &'static str {
    match origin {
        Origin::Claude => strings::ORIGIN_CLAUDE,
        Origin::Editor => strings::ORIGIN_EDITOR,
        Origin::GitHook => strings::ORIGIN_GIT_HOOK,
        Origin::Terminal => strings::ORIGIN_TERMINAL,
        Origin::Other => strings::ORIGIN_OTHER,
    }
}

fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(12.0))
        .child(theme::text(text, theme::colors(cx).text_muted))
}

fn confirm_bar(machine: &Machine, text: &'static str, cx: &App) -> AnyElement {
    let (yes, no) = (machine.clone(), machine.clone());
    let c = theme::colors(cx);
    let hover = c.sel;
    div()
        .flex()
        .items_center()
        .gap_3()
        .px_3()
        .py_2()
        .rounded_lg()
        .border_1()
        .border_color(c.line)
        .bg(c.tip_bg)
        // Sized to its content: the question and its answers read as one unit.
        .self_start()
        .child(div().pr_2().child(theme::text(text, c.text)))
        .child(theme::quiet_button(
            "confirm-yes",
            strings::CONFIRM,
            c.critical,
            move |_, _, cx| yes.confirm_yes(cx),
        ))
        .child(
            div()
                .id("confirm-no")
                .test_support()
                .px_3()
                .py_1p5()
                .rounded(px(6.0))
                .cursor_pointer()
                .hover(move |d| d.bg(hover))
                .on_click(move |_, _, cx| no.confirm_no(cx))
                .child(theme::text(strings::CANCEL, c.text_muted)),
        )
        .into_any_element()
}

// ---- overview -----------------------------------------------------------------

fn zone_color(zone: Zone, c: &Colors) -> Hsla {
    match zone {
        Zone::Green => c.good,
        Zone::Yellow => c.warning,
        Zone::Red => c.critical,
    }
}

fn zone_name(zone: Zone) -> &'static str {
    match zone {
        Zone::Green => strings::ZONE_GREEN,
        Zone::Yellow => strings::ZONE_YELLOW,
        Zone::Red => strings::ZONE_RED,
    }
}

fn pressure_name(p: Pressure) -> &'static str {
    match p {
        Pressure::Normal => strings::PRESSURE_NORMAL,
        Pressure::Warn => strings::PRESSURE_WARN,
        Pressure::Critical => strings::PRESSURE_CRITICAL,
    }
}

/// `None` for a reason from a newer breatherd this app cannot name.
fn reason_name(r: ZoneReason) -> Option<&'static str> {
    match r {
        ZoneReason::Critical => Some(strings::REASON_CRITICAL),
        ZoneReason::Swapins => Some(strings::REASON_SWAPINS),
        ZoneReason::AvailableRed => Some(strings::REASON_AVAILABLE_RED),
        ZoneReason::AvailableYellow => Some(strings::REASON_AVAILABLE_YELLOW),
        ZoneReason::Unknown => None,
    }
}

/// Why the zone is what it is (breatherd lists the deciding reason first) and what it means for
/// new jobs; green has neither, so it shows pressure.
fn zone_note(sample: &Sample) -> String {
    let meaning = match sample.zone {
        Zone::Green => {
            return format!("{} {}", strings::PRESSURE, pressure_name(sample.pressure));
        }
        Zone::Yellow => strings::ZONE_NOTE_YELLOW,
        Zone::Red => strings::ZONE_NOTE_RED,
    };
    match sample.zone_reasons.iter().find_map(|r| reason_name(*r)) {
        Some(name) => format!("{name}, {meaning}"),
        None => meaning.to_string(),
    }
}

/// Zone (dot plus name, the colour never alone) and `zone_note`; free disk and
/// the freeze control on the right, so the machine-wide control is always in view.
fn status_line(sample: &Sample, freeze: AnyElement, c: &Colors) -> AnyElement {
    let note = zone_note(sample);
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .gap_y_2()
        .child(
            div()
                .size(px(9.0))
                .rounded_full()
                .bg(zone_color(sample.zone, c)),
        )
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .child(theme::text(zone_name(sample.zone), c.text)),
        )
        // Shrinkable, so a narrow pane wraps the reason instead of clipping it.
        .child(div().min_w_0().child(theme::text(note, c.text_muted)))
        .child(div().flex_1())
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .child(theme::text(strings::FACT_DISK, c.text_muted))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(theme::text(disk_gb(sample.disk_free), c.text)),
                )
                .child(div().min_w_0().pl_3().child(freeze)),
        )
        .into_any_element()
}

/// The header number: large value, then a muted remainder such as the unit.
fn big(value: String, rest: Option<String>, c: &Colors) -> Div {
    div()
        .flex()
        .items_baseline()
        .gap(px(10.0))
        .child(
            div()
                .text_size(px(22.0))
                .font_weight(FontWeight::MEDIUM)
                .child(theme::text(value, c.text)),
        )
        .children(rest.map(|r| theme::text(r, c.text_muted)))
}

/// One CPU value with its line key, so the header doubles as the legend.
fn keyed(color: Hsla, name: &'static str, value: f32, c: &Colors) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .ml(px(14.0))
        .child(chart::line_key(color))
        .child(theme::text(name, c.text_muted))
        .child(big(format!("{value:.0}%"), None, c))
}

fn gib_tick(v: f32) -> String {
    let g = v / GIB;
    if g == 0.0 {
        "0".to_string()
    } else if (g - g.round()).abs() < 0.05 {
        format!("{g:.0} GB")
    } else {
        format!("{g:.1} GB")
    }
}

fn gib_tip(v: f32) -> String {
    gb(v.max(0.0) as u64)
}

fn percent(v: f32) -> String {
    if v == 0.0 {
        "0".to_string()
    } else {
        format!("{v:.0}%")
    }
}

fn plain_tick(v: f32) -> String {
    if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

fn plain_tip(v: f32) -> String {
    format!("{v:.1}")
}

fn mb_tick(v: f32) -> String {
    if v == 0.0 {
        "0".to_string()
    } else {
        format!("{v:.0} MB/s")
    }
}

fn mb_tip(v: f32) -> String {
    format!("{v:.1} MB/s")
}

/// Swap-in pages per second as MiB/s.
fn mib_per_s(pages: f32) -> f32 {
    pages * PAGE_BYTES / MIB
}

/// The memory header: free memory, the plotted value, then the total as the sidebar shows it.
fn memory_header(last: &Sample) -> (String, String) {
    let total = last.mem_total as f32 / GIB;
    let rest = format!("GB {} / {total:.0} GB", strings::FREE);
    (gb_num(last.mem_available), rest)
}

/// The swap-in header: the current rate, the plotted value, then swap in use.
fn swapin_header(last: &Sample) -> (String, String) {
    let rate = last
        .swapin_rate
        .map_or("\u{2013}".to_string(), |r| format!("{:.1}", mib_per_s(r)));
    let rest = format!("MB/s, {} {}", strings::IN_SWAP, gb(last.swap_used));
    (rate, rest)
}

fn peak(runs: &[Vec<(i64, f32)>]) -> f32 {
    runs.iter().flatten().map(|(_, v)| *v).fold(0.0, f32::max)
}

fn line(runs: Vec<Vec<(i64, f32)>>, color: Hsla) -> Series {
    Series {
        runs,
        color,
        name: None,
        area: false,
    }
}

fn charts(model: &MachineModel, oldest: i64, now: i64, last: &Sample, c: &Colors) -> Vec<Chart> {
    let window = window_ms(oldest, now);
    let total = last.mem_total as f32;
    let swapin: Vec<Vec<(i64, f32)>> = model
        .series(Metric::SwapinRate)
        .into_iter()
        .map(|run| run.into_iter().map(|(t, v)| (t, mib_per_s(v))).collect())
        .collect();
    let swapin_red = mib_per_s(SWAPIN_RED);
    // Twice the red rule at least, so the rule sits at mid-height or lower and a calm
    // baseline still shows; a burst raises the top instead of being clipped.
    let swapin_top = nice_top(peak(&swapin), 2.0 * swapin_red);
    let load = model.series(Metric::Load);
    let load_top = nice_top(peak(&load), 1.0);
    let [s1, s2] = c.series;
    let (free, memory_rest) = memory_header(last);
    let (rate, swapin_rest) = swapin_header(last);
    vec![
        Chart {
            id: "chart-memory",
            title: strings::CHART_MEMORY,
            value: div()
                .flex()
                .items_center()
                .gap(px(6.0))
                // The stroke alone: the number beside it already says "free".
                .child(chart::line_key(s1))
                .child(big(free, Some(memory_rest), c))
                .into_any_element(),
            series: vec![Series {
                area: true,
                ..line(model.series(Metric::MemAvailable), s1)
            }],
            frame: Frame::new(now, window, 0.0, total),
            ticks: ticks(0.0, total).to_vec(),
            tick_text: gib_tick,
            tip_text: gib_tip,
            rules: vec![
                Rule {
                    value: AVAILABLE_YELLOW,
                    color: c.warning,
                    label: strings::RULE_YELLOW,
                    detail: None,
                },
                Rule {
                    value: AVAILABLE_RED,
                    color: c.critical,
                    label: strings::RULE_RED,
                    detail: None,
                },
            ],
        },
        Chart {
            id: "chart-swapin",
            title: strings::CHART_SWAPIN,
            value: big(rate, Some(swapin_rest), c).into_any_element(),
            series: vec![line(swapin, s1)],
            frame: Frame::new(now, window, 0.0, swapin_top),
            ticks: ticks(0.0, swapin_top).to_vec(),
            tick_text: mb_tick,
            tip_text: mb_tip,
            rules: vec![Rule {
                value: swapin_red,
                color: c.critical,
                label: strings::RULE_RED,
                detail: Some(mb_tick(swapin_red).into()),
            }],
        },
        Chart {
            id: "chart-cpu",
            title: strings::CHART_CPU,
            value: div()
                .flex()
                .items_center()
                .gap_4()
                .child(keyed(s1, strings::CPU_P, last.cpu_p, c))
                .child(keyed(s2, strings::CPU_E, last.cpu_e, c))
                .into_any_element(),
            series: vec![
                Series {
                    name: Some(strings::CPU_P),
                    ..line(model.series(Metric::CpuP), s1)
                },
                Series {
                    name: Some(strings::CPU_E),
                    ..line(model.series(Metric::CpuE), s2)
                },
            ],
            frame: Frame::new(now, window, 0.0, 100.0),
            ticks: ticks(0.0, 100.0).to_vec(),
            tick_text: percent,
            tip_text: percent,
            rules: Vec::new(),
        },
        Chart {
            id: "chart-load",
            title: strings::CHART_LOAD,
            value: big(format!("{:.1}", last.load1), None, c).into_any_element(),
            series: vec![line(load, s1)],
            frame: Frame::new(now, window, 0.0, load_top),
            ticks: ticks(0.0, load_top).to_vec(),
            tick_text: plain_tick,
            tip_text: plain_tip,
            rules: Vec::new(),
        },
    ]
}

/// A grid cell: two per row when there is room, one below `CELL_MIN`; rows share the
/// pane's height but never shrink a chart below `CELL_MIN_H`.
fn cell() -> Div {
    let mut d = div().min_w(CELL_MIN).min_h(CELL_MIN_H).flex().flex_col();
    d.style().flex_grow = Some(1.0);
    d.style().flex_shrink = Some(1.0);
    d.style().flex_basis = Some(relative(0.4).into());
    d
}

fn overview(machine: &Machine, state: &MachineState, cx: &App) -> AnyElement {
    let snap = state.snapshot();
    let confirm = (state.confirm() == Some(&Confirm::Freeze))
        .then(|| confirm_bar(machine, strings::CONFIRM_FREEZE, cx));
    let c = theme::colors(cx);
    let page = div().flex_1().flex().flex_col().gap_4();
    let Some(last) = snap.samples.last() else {
        return page
            .child(freeze_switch(machine, state, &c))
            .children(confirm)
            .into_any_element();
    };
    let mut grid = div()
        .flex_1()
        .flex()
        .flex_wrap()
        .gap_x(px(32.0))
        .gap_y(px(18.0));
    grid.style().align_content = Some(AlignContent::Stretch);
    let now = state.now_ms();
    let oldest = snap.samples.first().map_or(now, |s| s.ts_ms);
    let grid = grid.children(
        charts(state.model(), oldest, now, last, &c)
            .into_iter()
            .map(|ch| cell().child(chart::render(ch, machine.hover(), &c))),
    );
    page.child(status_line(last, freeze_switch(machine, state, &c), &c))
        .children(confirm)
        .child(grid)
        .into_any_element()
}

/// "Auto-freeze": a small track and knob, the name, and under it what it does and how
/// many jobs it holds now. Turning it on still asks first (`set_freeze`).
fn freeze_switch(machine: &Machine, state: &MachineState, c: &Colors) -> AnyElement {
    let snap = state.snapshot();
    let on = snap.freeze_enabled == Some(true);
    let known = snap.freeze_enabled.is_some();
    let frozen = snap.jobs.iter().filter(|j| j.frozen).count();
    let hint = if frozen > 0 {
        format!(
            "{}, {frozen} {}",
            strings::FREEZE_HINT,
            strings::FROZEN_COUNT
        )
    } else {
        strings::FREEZE_HINT.to_string()
    };
    let toggle = machine.clone();
    let track = div()
        .relative()
        .flex_none()
        .w(px(30.0))
        .h(px(18.0))
        .rounded(px(9.0))
        .bg(if on { c.series[0] } else { c.axis })
        .child(
            div()
                .absolute()
                .top(px(2.0))
                .left(px(if on { 14.0 } else { 2.0 }))
                .size(px(14.0))
                .rounded_full()
                .bg(gpui_kit::white()),
        );
    div()
        .id("freeze")
        .test_support()
        .min_w_0()
        .flex()
        .items_center()
        .gap_2()
        .py_1p5()
        .when(known, |d| {
            d.cursor_pointer()
                .on_click(move |_, _, cx| toggle.set_freeze(!on, cx))
        })
        .when(!known, |d| d.opacity(0.5))
        .child(track)
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .line_height(relative(1.25))
                .child(theme::text(strings::FREEZE, c.text))
                .child(
                    div()
                        .text_size(px(11.0))
                        .child(theme::text(hint, c.text_muted)),
                ),
        )
        .into_any_element()
}

// ---- job page -----------------------------------------------------------------

fn detail_line(label: &'static str, value: String, cx: &App) -> AnyElement {
    div()
        .flex()
        .gap_3()
        .child(div().w(px(150.0)).child(muted(label, cx)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(theme::text(value, theme::colors(cx).text)),
        )
        .into_any_element()
}

fn action_button(machine: &Machine, action: &JobAction, c: &Colors) -> AnyElement {
    let m = machine.clone();
    let accent = c.series[0];
    match action.clone() {
        JobAction::Stop { target, confirm } => {
            theme::quiet_button("stop", strings::STOP, c.critical, move |_, _, cx| {
                m.stop(target, confirm, cx)
            })
        }
        JobAction::Allow(id) => {
            theme::quiet_button("allow", strings::ALLOW, accent, move |_, _, cx| {
                m.allow(id, cx)
            })
        }
        JobAction::Resume(target) => {
            theme::quiet_button("resume", strings::RESUME, accent, move |_, _, cx| {
                m.resume(target, cx)
            })
        }
    }
}

fn job(machine: &Machine, state: &MachineState, info: &JobInfo, cx: &App) -> AnyElement {
    let key: RunsKey = (info.kind.clone(), info.project.clone());
    let title = match &info.project {
        Some(p) => format!("{} / {p}", info.kind),
        None => info.kind.clone(),
    };
    let mut lines = vec![detail_line(strings::D_COMMAND, info.command.clone(), cx)];
    if let Some(cwd) = &info.cwd {
        lines.push(detail_line(strings::D_FOLDER, cwd.clone(), cx));
    }
    if let Some(origin) = info.origin {
        lines.push(detail_line(
            strings::D_ORIGIN,
            origin_name(origin).to_string(),
            cx,
        ));
    }
    if let Some(session) = &info.session {
        lines.push(detail_line(strings::D_SESSION, session.clone(), cx));
    }
    if let Some(id) = info.queue_id {
        lines.push(detail_line(strings::D_QUEUE_ID, format!("#{id}"), cx));
    }
    if let Some(ms) = info.started_ago_ms {
        let text = format!("{} {}", duration(ms), strings::AGO);
        lines.push(detail_line(strings::D_STARTED, text, cx));
    }
    if let Some((reason, quiet_ms)) = &info.stall {
        lines.push(detail_line(strings::D_STALL_REASON, reason.clone(), cx));
        lines.push(detail_line(strings::D_STALL_QUIET, duration(*quiet_ms), cx));
    }
    if let Some(ms) = info.waited_ms {
        lines.push(detail_line(strings::D_WAITED, duration(ms), cx));
    }
    if let Some(ms) = info.ran_ms {
        lines.push(detail_line(strings::D_RAN, duration(ms), cx));
    }
    if let Some((p90, p50_ms)) = state.p90_p50(&key) {
        lines.push(detail_line(strings::D_PEAK_P90, gb(p90), cx));
        lines.push(detail_line(strings::D_DURATION_P50, duration(p50_ms), cx));
    }

    let confirm = match state.confirm() {
        Some(Confirm::Stop(target)) if info.actions.iter().any(|a| a.targets(target)) => {
            Some(confirm_bar(machine, strings::CONFIRM_STOP, cx))
        }
        _ => None,
    };

    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(
            div()
                .text_xl()
                .child(theme::text(title, theme::colors(cx).text)),
        )
        .child(
            div().flex().gap_2().children(
                info.actions
                    .iter()
                    .map(|a| action_button(machine, a, &theme::colors(cx))),
            ),
        )
        .children(confirm)
        .child(div().flex().flex_col().gap_1p5().children(lines))
        .child(history(state.runs(&key), state.now_ms(), cx))
        .into_any_element()
}

fn run_line(run: &FinishedRun, now_ms: i64, cx: &App) -> AnyElement {
    let ran = duration(u64::try_from(run.ended_ms - run.started_ms).unwrap_or(0));
    let failed = run
        .queued
        .as_ref()
        .and_then(|q| q.exit_code)
        .filter(|code| *code != 0);
    let ago = duration(u64::try_from(now_ms - run.ended_ms).unwrap_or(0));
    div()
        .flex()
        .gap_3()
        .child(
            div()
                .w(px(150.0))
                .child(muted(format!("{ago} {}", strings::AGO), cx)),
        )
        .child(theme::text(
            format!("{ran}, {}", gb(run.peak)),
            theme::colors(cx).text,
        ))
        .children(failed.map(|code| {
            theme::text(
                format!("{} {code}", strings::FAILED),
                theme::colors(cx).critical,
            )
        }))
        .into_any_element()
}

fn history(runs: Option<&[FinishedRun]>, now_ms: i64, cx: &App) -> AnyElement {
    let body = match runs {
        Some(runs) if !runs.is_empty() => div()
            .flex()
            .flex_col()
            .gap_1p5()
            .children(runs.iter().map(|r| run_line(r, now_ms, cx)))
            .into_any_element(),
        _ => muted(strings::D_NO_RUNS, cx).into_any_element(),
    };
    div()
        .id("history")
        .flex()
        .flex_col()
        .gap_2()
        .child(muted(strings::D_LAST_RUNS, cx))
        .child(body)
        .into_any_element()
}

#[cfg(test)]
mod tests;
