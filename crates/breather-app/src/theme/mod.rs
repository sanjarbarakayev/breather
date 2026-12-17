//! Breather's colours by role. The active theme (`active`) and the system appearance pick one `Set`
//! from `themes`; views only ever ask `colors(cx)` for roles, never for hex values.

pub mod active;
pub mod appearance;
pub mod def;
pub mod hero;
mod parts;
mod surface;
#[cfg(test)]
mod tests;
pub mod themes;

use gpui_kit::{
    component::{ActiveTheme as KitTheme, label::Label},
    *,
};

use crate::module::Tone;
use def::{CATS_DARK, CATS_LIGHT, FieldDef, Set};

pub use parts::{facts_card, numeral, primary_button, quiet_button};

/// A wash under a line, never a block.
pub const AREA_ALPHA: f32 = 0.10;
pub const LINE_WIDTH: f32 = 1.5;
/// Zone threshold rules are dashed and a little quieter than the data.
pub const RULE_ALPHA: f32 = 0.7;

/// A hero field resolved to colours: `from` to `to` (equal when flat), text in `ink`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Field {
    pub from: Hsla,
    pub to: Hsla,
    pub ink: Hsla,
}

#[derive(Debug, Clone, Copy)]
pub struct Colors {
    /// Detail page and window background when opaque.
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
    /// The window fill over the blurred desktop.
    pub tint: Hsla,
    /// The floating sidebar panel and its hairline.
    pub glass: Hsla,
    pub glass_line: Hsla,
    /// Grouped blocks on a page; translucent in dark.
    pub card: Hsla,
    /// The quiet hero, one step more solid than a card.
    pub hero_card: Hsla,
    /// Opaque surface for what floats over the page: palette, speech bubble.
    pub sheet: Hsla,
    /// The 1 px top edge of the quiet hero.
    pub highlight: Hsla,
    pub accent: Hsla,
    /// Text on an accent fill.
    pub on_accent: Hsla,
    fields: [Field; 5],
}

impl Colors {
    /// The hero field for `tone`: Normal leads with the accent, Muted with a quiet card.
    pub fn field(&self, tone: Tone) -> Field {
        let ix = match tone {
            Tone::Good => 0,
            Tone::Warn => 1,
            Tone::Danger => 2,
            Tone::Normal => 3,
            Tone::Muted => 4,
        };
        self.fields[ix]
    }
}

/// A label in `color`. `Label` sets the theme foreground on itself, so a colour on its
/// parent never reaches the text; every coloured label goes through here.
pub fn text(text: impl Into<SharedString>, color: Hsla) -> Label {
    Label::new(text).text_color(color)
}

fn solid(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn alpha(hex: u32) -> Hsla {
    rgba(hex).into()
}

fn field(f: FieldDef) -> Field {
    Field {
        from: solid(f.from),
        to: solid(f.to),
        ink: solid(f.ink),
    }
}

/// `set` resolved for `dark` or light appearance.
pub fn resolve(set: &Set, dark: bool) -> Colors {
    let f = &set.fields;
    let mut c = Colors {
        bg: solid(set.bg),
        pane: solid(set.pane),
        rail: solid(set.rail),
        line: solid(set.line),
        text: solid(set.ink),
        text_muted: solid(set.muted),
        text_faint: solid(set.faint),
        grid: solid(set.grid),
        axis: solid(set.axis),
        sel: solid(set.sel),
        tip_bg: solid(set.tip_bg),
        series: set.series.map(solid),
        cats: if dark { CATS_DARK } else { CATS_LIGHT }.map(solid),
        good: solid(set.good),
        warning: solid(set.warning),
        critical: solid(set.critical),
        tint: alpha(set.tint),
        glass: alpha(set.glass),
        glass_line: alpha(set.glass_line),
        card: solid(set.card),
        hero_card: solid(set.card),
        sheet: solid(set.card),
        highlight: gpui_kit::transparent_black(),
        accent: solid(set.accent),
        on_accent: solid(set.on_accent),
        fields: [f.good, f.warning, f.critical, f.accent, f.muted].map(field),
    };
    if dark {
        surface::layer_dark(&mut c);
    }
    c
}

/// Present when macOS asks for less transparency: the window opens opaque and the shell
/// paints `bg` where it would paint the translucent tint.
pub struct SolidWindow;

impl Global for SolidWindow {}

/// Puts the kit's theme in the saved light or dark mode. The kit paints its own background
/// over the whole window; it is cleared, so the glass tint is the only one.
pub fn follow_mode(cx: &mut App) {
    use crate::settings::Mode;
    // No notice comes for the Reduce motion switch: it is read again wherever this runs.
    cx.set_reduce_motion(reduce_motion());
    use gpui_kit::component::{Theme, ThemeMode};
    match crate::settings::get(cx).mode {
        Mode::Light => Theme::change(ThemeMode::Light, None, cx),
        Mode::Dark => Theme::change(ThemeMode::Dark, None, cx),
        Mode::System => Theme::sync_system_appearance(None, cx),
    }
    if !cx.has_global::<SolidWindow>() {
        let theme = Theme::global_mut(cx);
        theme.colors.background = gpui_kit::transparent_black();
        theme.tokens.background = gpui_kit::transparent_black().into();
    }
}

/// The system's "Reduce transparency" setting.
pub fn reduce_transparency() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency()
}

/// The system's "Reduce motion" setting.
pub fn reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// How the main window draws behind the shell: macOS's glass material, or opaque on request.
pub fn window_background(cx: &App) -> WindowBackgroundAppearance {
    if cx.has_global::<SolidWindow>() {
        WindowBackgroundAppearance::Opaque
    } else {
        // A plain blur of the desktop, no system veil: the tint alone sets how much shows through.
        WindowBackgroundAppearance::Blurred
    }
}

pub fn colors(cx: &App) -> Colors {
    let def = themes::find(active::current(cx));
    let dark = cx.theme().mode.is_dark();
    let mut c = resolve(if dark { &def.dark } else { &def.light }, dark);
    if cx.has_global::<SolidWindow>() {
        c.tint = c.bg;
    } else {
        // The theme fixes the tint's colour; how much it covers the desktop is the user's.
        c.tint.a = f32::from(crate::settings::get(cx).glass) / 100.0;
    }
    c
}
