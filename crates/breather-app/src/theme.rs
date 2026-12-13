//! Breather's own palette, one set per appearance: the approved soft-contrast design
//! (`approved-prototype.dc.html`, dark "yumshoq" column and the light set). Surfaces, text,
//! chart chrome, series and status all come from here so the app reads as one calm system.

use gpui_kit::{
    component::{ActiveTheme, label::Label},
    prelude::*,
    *,
};

struct Set {
    bg: u32,
    pane: u32,
    rail: u32,
    line: u32,
    ink: u32,
    muted: u32,
    faint: u32,
    grid: u32,
    axis: u32,
    sel: u32,
    tip_bg: u32,
    series: [u32; 2],
    cats: [u32; 10],
    good: u32,
    warning: u32,
    critical: u32,
}

const DARK: Set = Set {
    bg: 0x17191d,
    pane: 0x1b1e22,
    rail: 0x15171a,
    line: 0x262a30,
    ink: 0xd4d8de,
    muted: 0x878e98,
    faint: 0x646b74,
    grid: 0x23272c,
    axis: 0x2e3238,
    sel: 0x262b33,
    tip_bg: 0x20242a,
    series: [0x779fdc, 0xcc9050],
    // The Disk prototype's five category hues, then five more at the same lightness.
    cats: [
        0x779fdc, 0xcc9050, 0x8f86c9, 0x5fa3a0, 0xb07aa1, 0x9aa25a, 0x8a9099, 0xc0806c, 0x62a7c9,
        0xa89a72,
    ],
    // The prototype shows no green zone; a green stepped to the same calm lightness.
    good: 0x7bb38a,
    warning: 0xd6b04c,
    critical: 0xd9726c,
};

const LIGHT: Set = Set {
    bg: 0xf7f8fa,
    pane: 0xf1f3f6,
    rail: 0xeceff3,
    line: 0xe1e4e9,
    ink: 0x262b32,
    muted: 0x68707b,
    faint: 0x8a919b,
    grid: 0xe8ebef,
    axis: 0xd6dae0,
    sel: 0xe3e9f3,
    tip_bg: 0xffffff,
    series: [0x4a78c2, 0xb8742f],
    cats: [
        0x4a78c2, 0xb8742f, 0x6f66a8, 0x3f8582, 0x925c84, 0x737a35, 0x7a808a, 0xa65f49, 0x3a86ad,
        0x83765a,
    ],
    good: 0x3f8a55,
    warning: 0xb8901f,
    critical: 0xc4554f,
};

/// A wash under a line, never a block.
pub const AREA_ALPHA: f32 = 0.10;
pub const LINE_WIDTH: f32 = 1.5;
/// Zone threshold rules are dashed and a little quieter than the data.
pub const RULE_ALPHA: f32 = 0.7;

#[derive(Debug, Clone, Copy)]
pub struct Colors {
    /// Detail page and window background.
    pub bg: Hsla,
    /// The row list.
    pub pane: Hsla,
    /// The folder rail.
    pub rail: Hsla,
    /// Pane borders and the tooltip outline.
    pub line: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    /// Section headers, axis ticks and labels.
    pub text_faint: Hsla,
    pub grid: Hsla,
    pub axis: Hsla,
    /// Selected row and rail item.
    pub sel: Hsla,
    pub tip_bg: Hsla,
    /// Categorical slots in fixed order: the first series of every chart is slot 1.
    pub series: [Hsla; 2],
    /// Disk categories, one fixed slot per kind (`disk::model::cache_slot`).
    pub cats: [Hsla; 10],
    pub good: Hsla,
    pub warning: Hsla,
    pub critical: Hsla,
}

/// A label in `color`. `Label` sets the theme foreground on itself, so a colour on its
/// parent never reaches the text; every coloured label goes through here.
pub fn text(text: impl Into<SharedString>, color: Hsla) -> Label {
    Label::new(text).text_color(color)
}

/// Fill behind a quiet button's text: the text colour at low alpha.
const QUIET_FILL: f32 = 0.14;
const QUIET_HOVER: f32 = 0.22;

/// A quiet button: `fg` text on a low-alpha wash of the same colour, a little stronger on
/// hover. `fg` decides the meaning (critical for Stop, a series hue for Allow).
pub fn quiet_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    fg: Hsla,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let hover = fg.opacity(QUIET_HOVER);
    div()
        .id(id)
        .test_support()
        .px_3()
        .py_1p5()
        .rounded(px(6.0))
        .cursor_pointer()
        .bg(fg.opacity(QUIET_FILL))
        .hover(move |d| d.bg(hover))
        .font_weight(FontWeight::MEDIUM)
        .on_click(on_click)
        .child(text(label, fg))
        .into_any_element()
}

pub fn colors(cx: &App) -> Colors {
    let set = if cx.theme().mode.is_dark() {
        &DARK
    } else {
        &LIGHT
    };
    let c = |hex: u32| -> Hsla { rgb(hex).into() };
    Colors {
        bg: c(set.bg),
        pane: c(set.pane),
        rail: c(set.rail),
        line: c(set.line),
        text: c(set.ink),
        text_muted: c(set.muted),
        text_faint: c(set.faint),
        grid: c(set.grid),
        axis: c(set.axis),
        sel: c(set.sel),
        tip_bg: c(set.tip_bg),
        series: [c(set.series[0]), c(set.series[1])],
        cats: set.cats.map(c),
        good: c(set.good),
        warning: c(set.warning),
        critical: c(set.critical),
    }
}
