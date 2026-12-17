//! The overview's approval section: what the automatic cleanup will delete once approved.

use gpui_kit::{prelude::*, *};

use super::{Disk, DiskState, confirm_bar};
use crate::format::under_home;
use crate::strings::{self, disk_actions as t, fill};
use crate::theme;

/// Paths listed before the rest fold behind "+N".
const SHOWN: usize = 6;

/// Nothing when nothing waits. While the question is open every path is listed.
pub(super) fn section(disk: &Disk, state: &DiskState, cx: &App) -> Option<AnyElement> {
    let (dry_run_ms, units) = state.waiting()?;
    let c = theme::colors(cx);
    let asking = state.confirm_approve() == Some(dry_run_ms);
    let open = asking || state.approval_open();
    let count = units.len();
    let home = std::env::var("HOME").unwrap_or_default();

    let shown = if open { count } else { count.min(SHOWN) };
    let mut rows: Vec<AnyElement> = units[..shown]
        .iter()
        .map(|u| {
            // The whole path wraps: what is approved is never cut short.
            div()
                .w_full()
                .min_w_0()
                .py(px(4.0))
                .child(theme::text(under_home(&u.path, &home), c.text))
                .into_any_element()
        })
        .collect();
    if count > SHOWN && !asking {
        let label = if open {
            strings::SHOW_LESS().to_string()
        } else {
            fill(strings::MORE_ITEMS(), "n", count - SHOWN)
        };
        let fold = disk.clone();
        rows.push(
            div()
                .id("disk-approval-more")
                .test_support()
                .w_full()
                .py(px(4.0))
                .cursor_pointer()
                .on_click(move |_, _, cx| fold.toggle_approval(cx))
                .child(theme::text(label, c.text_muted))
                .into_any_element(),
        );
    }

    // The button and the question sit above the list, in reach however long it is.
    let act = if asking {
        let (yes, no) = (disk.clone(), disk.clone());
        confirm_bar(
            ("approve-yes", "approve-no"),
            fill(t::APPROVE_CONFIRM(), "n", count),
            t::APPROVE_YES(),
            &c,
            move |cx| yes.approve_yes(cx),
            move |cx| no.approve_no(cx),
        )
    } else {
        let ask = disk.clone();
        theme::quiet_button("disk-approve", t::APPROVE(), c.critical, move |_, _, cx| {
            ask.ask_approve(dry_run_ms, cx)
        })
    };

    Some(
        div()
            .id("disk-approval")
            .mt(px(18.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .px(px(6.0))
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(theme::text(
                        fill(t::APPROVAL_TITLE(), "n", count),
                        c.warning,
                    )),
            )
            .child(div().flex().child(act))
            .child(theme::facts_card(rows, cx))
            .into_any_element(),
    )
}
