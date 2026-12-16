use gpui_kit::{component::Icon, prelude::*, *};

use super::Shell;
use crate::module::{FolderEntry, FolderIcon, Tone};
use crate::theme::{self, Colors};

/// The mockup's sidebar: a 270 px panel inside 8 px of padding.
pub(super) const WIDE_WIDTH: Pixels = px(286.0);
/// Room for the traffic lights (about 52 px) with even margins inside the rail's panel.
pub(super) const ICON_WIDTH: Pixels = px(104.0);
/// Where the traffic lights sit: beside the panel's corner when wide, centred in the rail.
pub(super) const LIGHTS_WIDE: Point<Pixels> = Point {
    x: px(22.0),
    y: px(22.0),
};
pub(super) const LIGHTS_RAIL: Point<Pixels> = Point {
    x: px(26.0),
    y: px(22.0),
};
/// Phosphor Icons (MIT, see assets/icons/LICENSE).
const SIDEBAR_ICON: &[u8] = include_bytes!("../../assets/icons/sidebar-simple-duotone.svg");

fn dot_color(tone: Tone, c: &Colors) -> Hsla {
    match tone {
        Tone::Good => c.good,
        Tone::Warn => c.warning,
        Tone::Danger => c.critical,
        Tone::Normal | Tone::Muted => c.text_muted,
    }
}

fn icon(folder: &FolderEntry, c: &Colors) -> AnyElement {
    match folder.icon {
        FolderIcon::Text(t) => theme::text(t, c.text).into_any_element(),
        FolderIcon::Svg(data) => Icon::default()
            .data(data)
            .size(px(20.0))
            .text_color(c.text)
            .into_any_element(),
    }
}

/// The status dot, ringed in the colour behind it so it reads against the glyph.
fn dot(tone: Tone, ring: Hsla, c: &Colors) -> Div {
    div()
        .absolute()
        .size(px(11.0))
        .rounded_full()
        .border_2()
        .border_color(ring)
        .bg(dot_color(tone, c))
}

/// A count that waits on the user is filled in the warning colour; a plain one stays quiet.
fn badge(n: u32, tone: Tone, c: &Colors) -> Div {
    let (bg, fg) = match tone {
        Tone::Warn => (c.warning, c.bg),
        _ => (c.axis, c.text_muted),
    };
    div()
        .min_w(px(18.0))
        .h(px(18.0))
        .px(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(bg)
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(theme::text(n.to_string(), fg))
}

fn entry(
    ix: usize,
    folder: &FolderEntry,
    selected: bool,
    rail: bool,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let c = theme::colors(cx);
    let back = if selected { c.sel } else { c.rail };
    let hover_bg = c.sel.opacity(0.5);
    let id = folder.id;
    let base = div()
        .id(SharedString::from(format!("folder-{id}")))
        .test_support()
        .relative()
        .flex()
        .items_center()
        .rounded(px(11.0))
        .cursor_pointer()
        .text_color(c.text)
        .when(selected, |d| d.bg(c.sel))
        .when(!selected, |d| d.hover(move |d| d.bg(hover_bg)))
        .on_click(cx.listener(move |shell, _, _, cx| shell.select_folder(ix, cx)));
    if rail {
        // A count rides the icon's corner; other values need the
        // wide panel, and the status dot says the rest.
        let count = folder
            .value
            .clone()
            .filter(|v| v.chars().all(|ch| ch.is_ascii_digit()));
        let (accent, on_accent, pane) = (c.accent, c.on_accent, c.rail);
        return base
            .size(px(44.0))
            .justify_center()
            .child(icon(folder, &c))
            .when(count.is_none(), |d| {
                d.children(
                    folder
                        .status
                        .map(|t| dot(t, back, &c).right(px(6.0)).bottom(px(6.0))),
                )
            })
            .children(count.map(|n| {
                div()
                    .absolute()
                    .top(px(1.0))
                    .right(px(1.0))
                    .min_w(px(17.0))
                    .h(px(17.0))
                    .px(px(4.0))
                    .rounded_full()
                    .border_2()
                    .border_color(pane)
                    .bg(accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(theme::text(n, on_accent))
            }))
            .into_any_element();
    }
    base.gap(px(10.0))
        .h(px(36.0))
        .px(px(10.0))
        .text_size(px(15.0))
        .child(
            div().relative().child(icon(folder, &c)).children(
                folder
                    .status
                    .map(|t| dot(t, back, &c).right(px(-3.0)).bottom(px(-3.0))),
            ),
        )
        .child(div().flex_1().child(theme::text(folder.label, c.text)))
        // A value (such as `13.4 GB`) says more than a count; a folder without one keeps
        // its badge.
        .when_some(folder.value.clone(), |d, v| {
            d.child(
                div()
                    .text_size(px(14.0))
                    .child(theme::text(v, c.text_muted)),
            )
        })
        .when(folder.value.is_none(), |d| {
            d.when_some(folder.badge, |d, n| {
                d.child(badge(n, folder.badge_tone, &c))
            })
        })
        .into_any_element()
}

/// `rail`: icons only. Every folder sits at the top in display order.
pub(super) fn render(
    folders: &[FolderEntry],
    selected: usize,
    rail: bool,
    cx: &mut Context<Shell>,
) -> AnyElement {
    let c = theme::colors(cx);
    let (glass, line) = (c.glass, c.glass_line);
    let (muted, hover) = (c.text_muted, c.sel);
    // Wide: beside the traffic lights. Rail: under them, where the panel is too narrow.
    let toggle = div()
        .id("sidebar-toggle")
        .test_support()
        .absolute()
        .when(!rail, |d| d.top(px(8.0)).right(px(8.0)))
        .when(rail, |d| d.top(px(38.0)).left(px(28.0)))
        .size(px(30.0))
        .rounded(px(9.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |d| d.bg(hover))
        .on_click(|_, window, cx| window.dispatch_action(Box::new(super::ToggleSidebar), cx))
        .child(
            Icon::default()
                .data(SIDEBAR_ICON)
                .size(px(18.0))
                .text_color(muted),
        );

    // A panel floating inside its pane, over the window tint.
    let panel = div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .p_2()
        // Room for the traffic lights, which sit inside the panel's top corner, and in the
        // rail for the toggle under them.
        .pt(px(if rail { 76.0 } else { 40.0 }))
        .when(rail, |d| d.items_center())
        .child(toggle)
        .gap_1()
        .rounded(px(18.0))
        .bg(glass)
        .border_1()
        .border_color(line)
        .children(
            folders
                .iter()
                .enumerate()
                .map(|(ix, f)| entry(ix, f, ix == selected, rail, cx)),
        );
    div().size_full().p(px(8.0)).child(panel).into_any_element()
}
