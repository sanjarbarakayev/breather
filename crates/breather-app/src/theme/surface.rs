//! Card surfaces per appearance, derived so no theme file spells them out.

use gpui_kit::{Hsla, Rgba};

use super::Colors;

/// White mixed into the theme's card to get the dark raised neutral.
const LIFT: f32 = 0.18;
const HERO_ALPHA: f32 = 0.90;
const CARD_ALPHA: f32 = 0.60;
/// White mixed into the raised neutral for selection, hover and off tracks.
const SEL_LIFT: f32 = 0.09;
/// The dark window fill is the theme's tint darkened to this, so cards sit above it.
const WINDOW_SHADE: f32 = 0.6;
/// How far muted and faint text move to the ink, to stay readable on the lighter cards.
const INK_PULL: f32 = 0.35;

fn mix(from: Hsla, to: Hsla, amount: f32) -> Hsla {
    let (a, b) = (Rgba::from(from), Rgba::from(to));
    let ch = |x: f32, y: f32| x + (y - x) * amount;
    Hsla::from(Rgba {
        r: ch(a.r, b.r),
        g: ch(a.g, b.g),
        b: ch(a.b, b.b),
        a: a.a,
    })
}

/// Turns the flat dark palette into layers: window, section card, hero.
pub(super) fn layer_dark(c: &mut Colors) {
    let raised = mix(c.card, gpui_kit::white(), LIFT);
    c.card = raised.opacity(CARD_ALPHA);
    c.hero_card = raised.opacity(HERO_ALPHA);
    c.highlight = gpui_kit::white().opacity(0.14);
    c.sel = mix(raised, gpui_kit::white(), SEL_LIFT);
    c.line = gpui_kit::white().opacity(0.07);
    c.tint = mix(c.tint, gpui_kit::black(), 1.0 - WINDOW_SHADE);
    c.text_muted = mix(c.text_muted, c.text, INK_PULL);
    c.text_faint = mix(c.text_faint, c.text, INK_PULL);
}
