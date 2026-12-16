//! One cache category's page: what it is and costs, what the automatic cleanup last did, and
//! for removable categories its largest entries, each removable after a second click.

use breather_proto::storage::{CategoryEntry, CategoryKind};
use breather_proto::{StorageNow, StorageVerb};
use gpui_kit::{component::Icon, prelude::*, *};

use super::{Disk, DiskState, cache_size, confirm_bar, muted, reveal_button, run};
use crate::disk::category::{self, Bulk, Column, Sort};
use crate::disk::inflight;
use crate::disk::model::{Cache, cache_name};
use crate::disk::outcome;
use crate::format::size;
use crate::module::Tone;
use crate::strings::{disk_actions as t, fill};
use crate::theme::{
    self, Colors,
    hero::{self, Hero},
};

const UNTOUCHED_W: Pixels = px(150.0);
const SIZE_W: Pixels = px(76.0);
const CONTROL_W: Pixels = px(190.0);
const REVEAL_W: Pixels = px(28.0);
const ROW_GROUP: &str = "entry-row";
/// Caret icons, Phosphor Icons (MIT, see assets/icons/LICENSE).
const CARET_DOWN: &[u8] = include_bytes!("../../../assets/icons/caret-down.svg");
const CARET_UP: &[u8] = include_bytes!("../../../assets/icons/caret-up.svg");
const LABEL_W: Pixels = px(200.0);
/// Rows keep one height whether they hold a button or a reason.
const ROW_H: Pixels = px(32.0);
/// The explanation reads as a paragraph, not one line across the field.
const EXPLAIN_W: Pixels = px(720.0);

fn capital(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

pub fn page(disk: &Disk, state: &DiskState, kind: CategoryKind, cx: &App) -> AnyElement {
    let c = theme::colors(cx);
    let model = state.model();
    let empty = Cache {
        kind,
        size: None,
        skipped: None,
        last: None,
        entries: Vec::new(),
        entries_more: 0,
    };
    let cache = model.cache(kind).unwrap_or(&empty);
    let removable = category::removable(kind);
    let now_ms = state.now_ms();
    // One run at a time: while any is on, nothing new is offered here.
    let running = model.running();

    let mut lead = Hero::new(Tone::Muted, cache_name(kind), cache_size(cache));
    lead.title_size = px(44.0);
    lead.line = Some(category::explain(kind).into());
    lead.line_max_w = Some(EXPLAIN_W);
    let bulk = removable
        .then(|| category::bulk(kind, &cache.entries, cache.entries_more, now_ms))
        .flatten();
    lead.action = match (running, &bulk) {
        (Some(now), _) => Some(run::status(disk, now, now_ms, (Tone::Muted, false), cx)),
        (None, Some(b)) if state.confirm_bulk().is_none() => Some(bulk_button(disk, b, &c)),
        _ => None,
    };
    let confirm = state
        .confirm_bulk()
        .filter(|b| b.kind == kind && running.is_none())
        .map(|b| {
            let (yes, no) = (disk.clone(), disk.clone());
            confirm_bar(
                ("bulk-yes", "bulk-no"),
                b.question(),
                t::ENTRY_YES(),
                &c,
                move |cx| yes.bulk_yes(cx),
                move |cx| no.bulk_no(cx),
            )
        });
    let auto = outcome::last_text(kind, cache.last.as_ref(), model.now_ms())
        .unwrap_or_else(|| t::NO_AUTO_YET().to_string());
    let auto_row = div()
        .flex()
        .gap(px(20.0))
        .child(div().w(LABEL_W).flex_none().child(muted(t::CAT_AUTO(), &c)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(theme::text(capital(&auto), c.text)),
        )
        .into_any_element();

    div()
        .flex()
        .flex_col()
        .child(hero::render(lead, cx))
        .children(confirm.map(|bar| div().mt_3().flex().child(bar)))
        .child(
            div()
                .mt(px(18.0))
                .child(theme::facts_card(vec![auto_row], cx)),
        )
        // du counts pnpm's hard links in full: removing a node_modules frees less.
        .children((kind == CategoryKind::BuildOutput).then(|| {
            div()
                .id("disk-pnpm-links")
                .mt_2()
                .px(px(6.0))
                .max_w(EXPLAIN_W)
                .text_size(px(12.0))
                .child(theme::text(t::PNPM_LINKS(), c.text_faint))
        }))
        .children(removable.then(|| entries(disk, state, cache, running, &c, cx)))
        .into_any_element()
}

fn bulk_button(disk: &Disk, b: &Bulk, c: &Colors) -> AnyElement {
    let (disk, kind) = (disk.clone(), b.kind);
    theme::quiet_button("disk-bulk", b.label(), c.critical, move |_, _, cx| {
        disk.ask_bulk(kind, cx)
    })
}

fn entries(
    disk: &Disk,
    state: &DiskState,
    cache: &Cache,
    running: Option<&StorageNow>,
    c: &Colors,
    cx: &App,
) -> AnyElement {
    let now_ms = state.now_ms();
    let sort = state.sort(cache.kind);
    let listed = category::sorted(&cache.entries, sort);
    let mut rows: Vec<AnyElement> = Vec::new();
    if !listed.is_empty() {
        rows.push(header(disk, cache.kind, sort, c));
    }
    rows.extend(listed.into_iter().enumerate().map(|(i, e)| {
        let control = control(disk, state, cache.kind, e, i, running, c);
        let reveal = reveal_button(("entry-reveal", i), disk, &e.path, c);
        entry_row(e, now_ms, (reveal, control), c)
    }));
    if cache.entries_more > 0 {
        rows.push(muted(fill(t::ENTRIES_MORE(), "n", cache.entries_more), c).into_any_element());
    }
    if rows.is_empty() {
        rows.push(muted(t::ENTRIES_EMPTY(), c).into_any_element());
    }
    div()
        .mt(px(22.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .px(px(6.0))
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(theme::text(t::ENTRIES_TITLE(), c.text_muted)),
        )
        .child(theme::facts_card(rows, cx))
        .into_any_element()
}

/// The column titles; a click sorts by one, a second click flips it.
fn header(disk: &Disk, kind: CategoryKind, sort: Sort, c: &Colors) -> AnyElement {
    let title = |id: &'static str, column: Column, label: &'static str| {
        let disk = disk.clone();
        let on = sort.column == column;
        // The caret points the way the eye reads the list: down for the column's own order.
        let caret = on.then(|| {
            Icon::default()
                .data(if sort.reversed { CARET_UP } else { CARET_DOWN })
                .size(px(11.0))
                .text_color(c.text)
        });
        div()
            .id(id)
            .test_support()
            .flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .on_click(move |_, _, cx| disk.sort_by(kind, column, cx))
            .text_size(px(12.0))
            .font_weight(if on {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .child(theme::text(label, if on { c.text } else { c.text_muted }))
            .children(caret)
    };
    div()
        .flex()
        .items_center()
        .gap_4()
        .w_full()
        .child(div().flex_1().min_w_0().flex().child(title(
            "sort-name",
            Column::Name,
            t::SORT_NAME(),
        )))
        .child(div().w(UNTOUCHED_W).flex_none().flex().child(title(
            "sort-untouched",
            Column::Untouched,
            t::SORT_UNTOUCHED(),
        )))
        .child(
            div()
                .w(SIZE_W)
                .flex_none()
                .flex()
                .justify_end()
                .child(title("sort-size", Column::Size, t::SORT_SIZE())),
        )
        .child(div().w(REVEAL_W).flex_none())
        .child(div().w(CONTROL_W).flex_none())
        .into_any_element()
}

fn entry_row(
    e: &CategoryEntry,
    now_ms: i64,
    (reveal, control): (AnyElement, AnyElement),
    c: &Colors,
) -> AnyElement {
    let figure = e.size.map(size).unwrap_or_else(|| "–".to_string());
    div()
        .group(ROW_GROUP)
        .flex()
        .items_center()
        .gap_4()
        .w_full()
        .py(px(4.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(theme::text(e.label.clone(), c.text)),
        )
        .child(
            div()
                .w(UNTOUCHED_W)
                .flex_none()
                .child(muted(category::untouched_text(e, now_ms), c)),
        )
        .child(
            div()
                .w(SIZE_W)
                .flex_none()
                .flex()
                .justify_end()
                .font_weight(FontWeight::MEDIUM)
                .child(theme::text(figure, c.text)),
        )
        // Quiet until the row is pointed at, so it never competes with Remove.
        .child(
            div()
                .w(REVEAL_W)
                .flex_none()
                .flex()
                .justify_center()
                .opacity(0.45)
                .group_hover(ROW_GROUP, |s| s.opacity(1.0))
                .child(reveal),
        )
        .child(
            div()
                .w(CONTROL_W)
                .h(ROW_H)
                .flex_none()
                .flex()
                .items_center()
                .justify_end()
                .child(control),
        )
        .into_any_element()
}

/// Remove, its inline yes and cancel, the in-flight state of a path being removed, or why
/// the entry cannot go.
fn control(
    disk: &Disk,
    state: &DiskState,
    kind: CategoryKind,
    e: &CategoryEntry,
    i: usize,
    running: Option<&StorageNow>,
    c: &Colors,
) -> AnyElement {
    if !category::offered(e) {
        let why = e
            .blocked
            .as_ref()
            .map(t::entry_skip)
            .unwrap_or_else(|| t::ENTRY_FIXED().to_string());
        return muted(capital(&why), c).into_any_element();
    }
    if let Some(now) = running {
        let mine =
            matches!(&now.verb, StorageVerb::Remove { paths, .. } if paths.contains(&e.path));
        if mine {
            return muted(capital(&inflight::state_text(now)), c).into_any_element();
        }
        return disabled(("entry-remove-off", i), t::ENTRY_REMOVE(), c);
    }
    if state.confirm_entry() == Some(e.path.as_str()) {
        let (yes, no) = (disk.clone(), disk.clone());
        let hover = c.sel;
        return div()
            .flex()
            .items_center()
            .gap_2()
            .child(theme::quiet_button(
                ("entry-yes", i),
                t::ENTRY_YES(),
                c.critical,
                move |_, _, cx| yes.remove_yes(kind, cx),
            ))
            .child(
                div()
                    .id(("entry-no", i))
                    .test_support()
                    .px_3()
                    .py_1p5()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(move |d| d.bg(hover))
                    .on_click(move |_, _, cx| no.remove_no(cx))
                    .child(theme::text(t::ENTRY_NO(), c.text_muted)),
            )
            .into_any_element();
    }
    let (disk, path) = (disk.clone(), e.path.clone());
    theme::quiet_button(
        ("entry-remove", i),
        t::ENTRY_REMOVE(),
        c.critical,
        move |_, _, cx| disk.ask_remove(&path, cx),
    )
}

/// A remove control that does nothing while another run holds breatherd.
fn disabled(id: impl Into<ElementId>, label: &'static str, c: &Colors) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .px(px(14.0))
        .py(px(6.0))
        .rounded_full()
        .bg(c.text_muted.opacity(0.08))
        .font_weight(FontWeight::MEDIUM)
        .child(theme::text(label, c.text_faint))
        .into_any_element()
}
