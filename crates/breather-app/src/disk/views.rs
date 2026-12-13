//! Disk pages: the overview (free space, categories, measured history), one page per
//! worktree that waits on a decision, and the list behind "+N more".

use breather_proto::storage::{CategoryKind, Verdict, WorktreeRow};
use gpui_kit::{
    component::{ActiveTheme, label::Label},
    prelude::*,
    *,
};

use super::facts::{self, Fact};
use super::inflight;
use super::model::{
    Cache, DiskModel, HistoryLine, RowId, TOP_DECIDE, cache_name, cache_slot, freed_text, key,
    parse_key, repo_name, worktree_name,
};
use super::module::{Disk, DiskState};
use crate::format::size;
use crate::module::Tone;
use crate::shell::SelectRow;
use crate::strings::{self, fill};
use crate::theme::{self, Colors};
use crate::toast;

const FACT_LABEL_W: Pixels = px(200.0);
const NOTE_MAX_W: Pixels = px(560.0);

pub fn page(disk: &Disk, row: &str, cx: &mut App) -> AnyElement {
    let cx: &App = cx;
    let state = disk.state();
    let model = state.model();
    let body = match parse_key(row) {
        RowId::Item(path) => match model.item(&path) {
            Some(r) => item(disk, &state, r, cx),
            None => overview(disk, &state, cx),
        },
        RowId::More => more(disk, model, cx),
        _ => overview(disk, &state, cx),
    };
    div()
        .id("disk-page")
        .relative()
        .text_size(px(13.0))
        .w_full()
        .min_h_full()
        .flex()
        .flex_col()
        .children((!state.connected()).then(|| banner(cx)))
        .child(div().px(px(32.0)).pt(px(22.0)).pb(px(22.0)).child(body))
        .children(state.toast().map(|text| {
            div()
                .absolute()
                .top_3()
                .right_3()
                .child(toast::render(text, cx))
        }))
        .into_any_element()
}

fn banner(cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .id("disk-banner")
        .px_4()
        .py_2()
        .bg(theme.danger)
        .text_sm()
        .child(theme::text(
            strings::BREATHERD_DOWN,
            theme.danger_foreground,
        ))
        .into_any_element()
}

fn muted(text: impl Into<SharedString>, c: &Colors) -> Label {
    theme::text(text, c.text_muted)
}

// ---- overview -----------------------------------------------------------------

fn overview(disk: &Disk, state: &DiskState, cx: &App) -> AnyElement {
    let c = theme::colors(cx);
    let model = state.model();
    let clean = disk.clone();
    let free = model.free().map(size).unwrap_or_else(|| "–".to_string());
    let of = model
        .total()
        .map(|t| fill(strings::FREE_OF, "total", size(t)))
        .unwrap_or_else(|| strings::FREE.to_string());
    let header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(12.0))
        .gap_y_2()
        .child(
            div()
                .text_size(px(40.0))
                .font_weight(FontWeight::MEDIUM)
                .child(theme::text(free, c.text)),
        )
        .child(div().text_size(px(15.0)).child(muted(of, &c)))
        .child(div().flex_1())
        .children(model.schedule().map(|t| muted(t, &c)))
        .child(theme::quiet_button(
            "disk-clean-now",
            model.clean_label(),
            c.series[0],
            move |_, _, cx| clean.clean_now(cx),
        ));
    let confirm = state.confirm_clean().then(|| {
        let (yes, no) = (disk.clone(), disk.clone());
        confirm_bar(
            ("confirm-clean-yes", "confirm-clean-no"),
            strings::CONFIRM_CLEAN,
            &c,
            move |cx| yes.confirm_clean_yes(cx),
            move |cx| no.confirm_clean_no(cx),
        )
    });
    let running = model
        .running()
        .map(|now| run_bar(disk, inflight::overview_text(now), now, &c));
    let page = div()
        .flex()
        .flex_col()
        .child(header)
        .children(running.map(|bar| div().mt_3().flex().child(bar)))
        .children(confirm.map(|bar| div().mt_3().flex().child(bar)));
    if !model.has_data() {
        return page
            .child(div().mt(px(22.0)).child(muted(strings::NO_REPORT, &c)))
            .into_any_element();
    }
    page.children(categories(model, &c))
        .children(worktree_list(
            strings::WOULD_REMOVE_TITLE,
            Some(strings::WOULD_REMOVE_NOTE),
            &model.would_remove(),
            &c,
        ))
        .children(worktree_list(strings::HELD_TITLE, None, &model.held(), &c))
        .child(history(model, &c))
        .into_any_element()
}

/// A titled list of worktrees with repo and size; nothing when `rows` is empty.
fn worktree_list(
    title: &'static str,
    note: Option<&'static str>,
    rows: &[&WorktreeRow],
    c: &Colors,
) -> Option<AnyElement> {
    if rows.is_empty() {
        return None;
    }
    let line = |r: &&WorktreeRow| {
        div()
            .flex()
            .items_center()
            .gap_4()
            .py(px(10.0))
            .border_t_1()
            .border_color(c.line)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(theme::text(worktree_name(r), c.text))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .child(muted(format!("{}, {}", repo_name(r), why(r)), c)),
                    ),
            )
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .child(theme::text(format!("~{}", size(r.size_estimate)), c.text)),
            )
    };
    Some(
        div()
            .mt(px(30.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(theme::text(title, c.text)),
            )
            .children(note.map(|n| div().mt_1().mb_2().child(muted(n, c))))
            .children(rows.iter().map(line))
            .into_any_element(),
    )
}

fn cache_size(cache: &Cache) -> String {
    match (cache.kind, cache.size) {
        (_, None) => strings::UNMEASURED.to_string(),
        // du counts APFS clones and pnpm hard links in full: worktrees are an estimate.
        (CategoryKind::Worktrees, Some(b)) => format!("~{}", size(b)),
        (_, Some(b)) => size(b),
    }
}

fn categories(model: &DiskModel, c: &Colors) -> Option<AnyElement> {
    let caches = model.caches();
    let measured: u64 = caches.iter().filter_map(|k| k.size).sum();
    if caches.is_empty() {
        return None;
    }
    let bar = div()
        .mt(px(22.0))
        .flex()
        .h(px(14.0))
        .rounded(px(7.0))
        .overflow_hidden()
        .gap(px(2.0))
        .children(
            caches
                .iter()
                .filter(|k| k.size.is_some_and(|s| s > 0))
                .map(|k| {
                    let frac = k.size.unwrap_or(0) as f32 / measured.max(1) as f32;
                    div()
                        .h_full()
                        .w(relative(frac))
                        .bg(c.cats[cache_slot(k.kind)])
                }),
        );
    let cell = |k: &Cache| {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_2()
            .py_2()
            .border_t_1()
            .border_color(c.line)
            .child(
                div()
                    .size(px(8.0))
                    .rounded(px(2.0))
                    .bg(c.cats[cache_slot(k.kind)]),
            )
            .child(theme::text(cache_name(k.kind), c.text))
            .child(div().flex_1())
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(theme::text(cache_size(k), c.text)),
            )
            .into_any_element()
    };
    let legend = caches.chunks(3).map(|chunk| {
        let blanks = (chunk.len()..3).map(|_| div().flex_1().into_any_element());
        div()
            .flex()
            .gap(px(28.0))
            .children(chunk.iter().map(cell))
            .children(blanks)
    });
    let rest = model
        .free()
        .zip(model.total())
        .map(|(free, total)| total.saturating_sub(free).saturating_sub(measured))
        .filter(|rest| *rest > 0)
        .map(|rest| fill(strings::REST_NOTE, "rest", size(rest)));
    let note = match rest {
        Some(rest) => format!("{rest} {}", strings::WORKTREE_NOTE),
        None => strings::WORKTREE_NOTE.to_string(),
    };
    Some(
        div()
            .flex()
            .flex_col()
            .child(bar)
            .child(
                div()
                    .mt(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .children(legend),
            )
            .child(
                div()
                    .mt_2()
                    .text_size(px(12.0))
                    .child(theme::text(note, c.text_faint)),
            )
            .into_any_element(),
    )
}

fn history_line(h: &HistoryLine, now_ms: i64, c: &Colors) -> AnyElement {
    let freed_color = match h.freed {
        Some(Some(_)) => c.good,
        _ => c.text_muted,
    };
    div()
        .flex()
        .gap_4()
        .py(px(10.0))
        .border_t_1()
        .border_color(c.line)
        .child(
            div()
                .w(px(110.0))
                .flex_none()
                .child(muted(crate::format::when(h.at_ms, now_ms), c)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(theme::text(h.what.clone(), c.text))
                .child(div().text_size(px(12.0)).child(muted(h.detail.clone(), c))),
        )
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .child(theme::text(freed_text(h.freed), freed_color)),
        )
        .into_any_element()
}

fn history(model: &DiskModel, c: &Colors) -> AnyElement {
    let lines = model.history();
    div()
        .id("disk-history")
        .mt(px(30.0))
        .flex()
        .flex_col()
        .child(
            div()
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(theme::text(strings::HISTORY_TITLE, c.text)),
        )
        .child(div().mt_1().mb_2().child(muted(strings::HISTORY_NOTE, c)))
        .when(lines.is_empty(), |d| {
            d.child(
                div()
                    .py(px(10.0))
                    .border_t_1()
                    .border_color(c.line)
                    .child(muted(strings::HISTORY_EMPTY, c)),
            )
        })
        .children(lines.iter().map(|h| history_line(h, model.now_ms(), c)))
        .into_any_element()
}

// ---- worktree page --------------------------------------------------------------

fn why(r: &WorktreeRow) -> String {
    let texts: Vec<String> = r.reasons.iter().map(strings::reason).collect();
    texts.join("; ")
}

fn tone_color(tone: Tone, c: &Colors) -> Hsla {
    match tone {
        Tone::Normal => c.text,
        Tone::Good => c.good,
        Tone::Warn => c.warning,
        Tone::Danger => c.critical,
        Tone::Muted => c.text_muted,
    }
}

fn fact(f: Fact, c: &Colors) -> AnyElement {
    let (label, value, color) = (f.label, f.value, tone_color(f.tone, c));
    div()
        .flex()
        .gap(px(20.0))
        .child(div().w(FACT_LABEL_W).flex_none().child(muted(label, c)))
        .child(div().flex_1().min_w_0().child(theme::text(value, color)))
        .into_any_element()
}

fn confirm_bar(
    (yes_id, no_id): (&'static str, &'static str),
    question: &'static str,
    c: &Colors,
    yes: impl Fn(&mut App) + 'static,
    no: impl Fn(&mut App) + 'static,
) -> AnyElement {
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
        .self_start()
        .child(div().pr_2().child(theme::text(question, c.text)))
        .child(theme::quiet_button(
            yes_id,
            strings::CONFIRM,
            c.critical,
            move |_, _, cx| yes(cx),
        ))
        .child(
            div()
                .id(no_id)
                .test_support()
                .px_3()
                .py_1p5()
                .rounded(px(6.0))
                .cursor_pointer()
                .hover(move |d| d.bg(hover))
                .on_click(move |_, _, cx| no(cx))
                .child(theme::text(strings::CANCEL, c.text_muted)),
        )
        .into_any_element()
}

/// The run breatherd holds now, with a button that stops it once it has a queue id.
fn run_bar(disk: &Disk, text: String, now: &breather_proto::StorageNow, c: &Colors) -> AnyElement {
    let stop = disk.clone();
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(theme::text(text, c.text))
        .children(now.queue_id.map(|_| {
            theme::quiet_button(
                "disk-run-stop",
                inflight::stop_label(now),
                c.critical,
                move |_, _, cx| stop.stop_run(cx),
            )
        }))
        .into_any_element()
}

fn actions(disk: &Disk, path: &str, c: &Colors) -> AnyElement {
    let (del, light, keep) = (disk.clone(), disk.clone(), disk.clone());
    let (p1, p2, p3) = (path.to_string(), path.to_string(), path.to_string());
    let hover = c.sel;
    div()
        .mt(px(18.0))
        .flex()
        .flex_wrap()
        .gap(px(10.0))
        .child(theme::quiet_button(
            "disk-delete",
            strings::DELETE,
            c.critical,
            move |_, _, cx| del.delete(&p1, cx),
        ))
        .child(theme::quiet_button(
            "disk-lighten",
            strings::LIGHTEN,
            c.series[0],
            move |_, _, cx| light.lighten(&p2, cx),
        ))
        .child(
            div()
                .id("disk-keep")
                .test_support()
                .px_3()
                .py_1p5()
                .rounded(px(6.0))
                .cursor_pointer()
                .hover(move |d| d.bg(hover))
                .on_click(move |_, _, cx| keep.keep(&p3, cx))
                .child(muted(strings::KEEP, c)),
        )
        .into_any_element()
}

fn item(disk: &Disk, state: &DiskState, r: &WorktreeRow, cx: &App) -> AnyElement {
    let c = theme::colors(cx);
    let model = state.model();
    let reason = if r.verdict == Verdict::Decide {
        theme::text(format!("{}: {}", strings::SEC_DECIDE, why(r)), c.warning)
    } else {
        muted(why(r), &c)
    };
    let facts = facts::facts(model, r).into_iter().map(|f| fact(f, &c));

    let confirm = (state.confirm() == Some(r.path.as_str())).then(|| {
        let (yes, no) = (disk.clone(), disk.clone());
        confirm_bar(
            ("confirm-yes", "confirm-no"),
            strings::CONFIRM_DELETE,
            &c,
            move |cx| yes.confirm_yes(cx),
            move |cx| no.confirm_no(cx),
        )
    });
    div()
        .flex()
        .flex_col()
        .child(muted(
            format!("{}, {}", repo_name(r), strings::WORKTREE),
            &c,
        ))
        .child(
            div()
                .mt(px(2.0))
                .mb(px(6.0))
                .text_size(px(22.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(theme::text(worktree_name(r), c.text)),
        )
        .child(reason)
        .child(match model.running_for(&r.path) {
            // One run at a time: its state and stop replace the actions.
            Some(now) => div()
                .mt(px(18.0))
                .flex()
                .child(run_bar(disk, inflight::state_text(now), now, &c))
                .into_any_element(),
            None => actions(disk, &r.path, &c),
        })
        .children(confirm.map(|bar| div().mt_3().flex().child(bar)))
        .child(
            div()
                .mt(px(22.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .children(facts),
        )
        .child(
            div()
                .mt(px(22.0))
                .max_w(NOTE_MAX_W)
                .child(muted(strings::ARCHIVE_NOTE, &c)),
        )
        .into_any_element()
}

// ---- "+N more" ---------------------------------------------------------------

fn more(disk: &Disk, model: &DiskModel, cx: &App) -> AnyElement {
    let c = theme::colors(cx);
    let hover = c.sel.opacity(0.5);
    let lines = model
        .decide()
        .into_iter()
        .skip(TOP_DECIDE)
        .enumerate()
        .map(|(i, r)| {
            let disk = disk.clone();
            let row_key = key(&RowId::Item(r.path.clone()));
            let sub = match model.days_untouched(r) {
                Some(days) => format!("{}, {}", repo_name(r), strings::days(days)),
                None => repo_name(r),
            };
            div()
                .id(("disk-more", i))
                .test_support()
                .flex()
                .items_center()
                .gap_4()
                .px_2()
                .py_2()
                .rounded_lg()
                .cursor_pointer()
                .hover(move |d| d.bg(hover))
                .on_click(move |_, window, cx| {
                    disk.expand(cx);
                    window.dispatch_action(Box::new(SelectRow(row_key.clone())), cx);
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(theme::text(worktree_name(r), c.text)),
                )
                .child(muted(sub, &c))
                .child(theme::text(size(r.size_estimate), c.warning))
        });
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .mb_2()
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(theme::text(strings::MORE_PAGE, c.text)),
        )
        .children(lines)
        .into_any_element()
}

#[cfg(test)]
mod tests;
