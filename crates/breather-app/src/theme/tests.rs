//! Every theme in `themes::ALL` must stay readable and keep zone colours unambiguous.

use gpui_kit::{Hsla, Rgba, rgb};

use super::Colors;
use super::def::{FieldDef, Set, ThemeDef};
use super::themes::{self, ALL, DEFAULT};

fn channel(hex: u32, shift: u32) -> f32 {
    ((hex >> shift) & 0xff) as f32 / 255.0
}

fn luminance(hex: u32) -> f32 {
    let lin = |c: f32| {
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(channel(hex, 16)) + 0.7152 * lin(channel(hex, 8)) + 0.0722 * lin(channel(hex, 0))
}

/// `fg` at `alpha` over opaque `bg`, as 0xRRGGBB.
fn blend(fg: u32, bg: u32, alpha: f32) -> u32 {
    let mix = |shift| {
        let v = alpha * channel(fg, shift) + (1.0 - alpha) * channel(bg, shift);
        ((v * 255.0).round() as u32) << shift
    };
    mix(16) | mix(8) | mix(0)
}

fn contrast(a: u32, b: u32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Hue in degrees and HSL saturation.
fn hue(hex: u32) -> (f32, f32) {
    let (r, g, b) = (channel(hex, 16), channel(hex, 8), channel(hex, 0));
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    if d == 0.0 {
        return (0.0, 0.0);
    }
    let l = (max + min) / 2.0;
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s)
}

fn hue_gap(a: u32, b: u32) -> f32 {
    let d = (hue(a).0 - hue(b).0).abs() % 360.0;
    d.min(360.0 - d)
}

fn sets() -> Vec<(&'static ThemeDef, &'static str, &'static Set)> {
    ALL.iter()
        .flat_map(|t| [(*t, "dark", &t.dark), (*t, "light", &t.light)])
        .collect()
}

fn fields(s: &Set) -> [(&'static str, FieldDef); 5] {
    let f = &s.fields;
    [
        ("good", f.good),
        ("warning", f.warning),
        ("critical", f.critical),
        ("accent", f.accent),
        ("muted", f.muted),
    ]
}

fn check(fails: &mut Vec<String>, what: String, value: f32, need: f32) {
    if value < need {
        fails.push(format!("{what}: {value:.2} < {need}"));
    }
}

#[test]
fn ids_unique_and_default_exists() {
    let mut ids: Vec<_> = ALL.iter().map(|t| t.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), ALL.len());
    assert!(ALL.iter().any(|t| t.id == DEFAULT));
}

#[test]
fn find_falls_back_to_default() {
    assert_eq!(themes::find("no-such-theme").id, DEFAULT);
    assert_eq!(themes::find("mono").id, "mono");
}

#[test]
fn text_contrast() {
    let mut fails = Vec::new();
    for (t, mode, s) in sets() {
        for (name, surface) in [("bg", s.bg), ("card", s.card), ("pane", s.pane)] {
            let what = format!("{} {mode} text on {name}", t.id);
            check(&mut fails, what, contrast(s.ink, surface), 4.5);
        }
        let what = format!("{} {mode} muted on bg", t.id);
        check(&mut fails, what, contrast(s.muted, s.bg), 3.0);
        // Faint is still text: chart ticks, the "now" label, notes.
        for (name, surface) in [("bg", s.bg), ("card", s.card)] {
            let what = format!("{} {mode} faint on {name}", t.id);
            check(&mut fails, what, contrast(s.faint, surface), 3.0);
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

#[test]
fn field_ink_contrast() {
    let mut fails = Vec::new();
    for (t, mode, s) in sets() {
        for (name, f) in fields(s) {
            for (end, fill) in [("from", f.from), ("to", f.to)] {
                let what = format!("{} {mode} {name} field ink on {end}", t.id);
                check(&mut fails, what, contrast(f.ink, fill), 4.5);
            }
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

#[test]
fn accent_contrast() {
    let mut fails = Vec::new();
    for (t, mode, s) in sets() {
        let what = format!("{} {mode} text on accent", t.id);
        check(&mut fails, what, contrast(s.on_accent, s.accent), 4.5);
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

#[test]
fn accent_hue_gap() {
    let mut fails = Vec::new();
    for (t, mode, s) in sets() {
        if hue(s.accent).1 < 0.15 {
            continue;
        }
        for (name, zone) in [
            ("good", s.good),
            ("warning", s.warning),
            ("critical", s.critical),
        ] {
            let what = format!("{} {mode} accent to {name} hue gap", t.id);
            check(&mut fails, what, hue_gap(s.accent, zone), 25.0);
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

#[test]
fn save_then_load_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Breather/theme");
    assert_eq!(super::active::load_from(&path), None);
    super::active::save_to(&path, "kobalt").unwrap();
    assert_eq!(super::active::load_from(&path).as_deref(), Some("kobalt"));
}

#[test]
fn blank_saved_id_reads_as_none() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("theme");
    std::fs::write(&path, "  \n").unwrap();
    assert_eq!(super::active::load_from(&path), None);
}

#[test]
fn soft_field_text_contrast() {
    let mut fails = Vec::new();
    for (t, mode, s) in sets() {
        for (name, f) in fields(s) {
            for (end, fill) in [("from", f.from), ("to", f.to)] {
                let soft = blend(f.ink, fill, super::hero::SOFT_ALPHA);
                let what = format!("{} {mode} {name} soft text on {end}", t.id);
                check(&mut fails, what, contrast(soft, fill), 4.5);
            }
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// Text sits on the translucent tint over whatever is behind the window: check it over
/// white and over black.
#[test]
fn text_on_tint_over_any_desktop() {
    let mut fails = Vec::new();
    for (t, mode, s) in sets() {
        // The weakest glass the Settings slider allows is the worst case. Under the tint is
        // only a blur of the desktop, so the desktop's own white or black shows through.
        let base = s.tint >> 8;
        let alpha = f32::from(crate::settings::GLASS_MIN) / 100.0;
        for (under, desktop) in [("white", 0xffffff), ("black", 0x000000)] {
            let surface = blend(base, desktop, alpha);
            let what = format!("{} {mode} text on tint over {under}", t.id);
            check(&mut fails, what, contrast(s.ink, surface), 4.5);
            let what = format!("{} {mode} muted on tint over {under}", t.id);
            check(&mut fails, what, contrast(s.muted, surface), 3.0);
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// `fg` over `bg`, both opaque after blending.
fn over(fg: Hsla, bg: Rgba) -> Rgba {
    let f = Rgba::from(fg);
    let mix = |a: f32, b: f32| f.a * a + (1.0 - f.a) * b;
    Rgba {
        r: mix(f.r, bg.r),
        g: mix(f.g, bg.g),
        b: mix(f.b, bg.b),
        a: 1.0,
    }
}

fn packed(c: Rgba) -> u32 {
    let byte = |v: f32| (v * 255.0).round() as u32;
    (byte(c.r) << 16) | (byte(c.g) << 8) | byte(c.b)
}

/// What a dark card sits on: the glass over both ends of a desktop and of the glass
/// setting, and the solid window of Reduce transparency.
fn windows(c: &Colors) -> Vec<(&'static str, Rgba)> {
    let glass = |name, wall: u32, alpha| {
        let mut tint = c.tint;
        tint.a = alpha;
        (name, over(tint, rgb(wall)))
    };
    vec![
        glass("black at 0.8", 0x000000, 0.8),
        glass("white at 0.8", 0xffffff, 0.8),
        glass("black at 0.95", 0x000000, 0.95),
        glass("white at 0.95", 0xffffff, 0.95),
        ("the solid window", Rgba::from(c.bg)),
    ]
}

#[test]
fn dark_cards_stand_above_the_glass() {
    let mut fails = Vec::new();
    for t in ALL {
        let c = super::resolve(&t.dark, true);
        for (name, window) in windows(&c) {
            let card = over(c.card, window);
            let hero = over(c.hero_card, window);
            let at = format!("{} on {name}", t.id);
            if luminance(packed(card)) <= luminance(packed(window)) {
                fails.push(format!("{at}: card is not above the window"));
            }
            if luminance(packed(hero)) <= luminance(packed(card)) {
                fails.push(format!("{at}: hero is not above the card"));
            }
            for (surface_name, surface) in [("card", card), ("hero", hero)] {
                for (role, ink, min) in [
                    ("text", c.text, 4.5),
                    ("muted", c.text_muted, 3.0),
                    ("faint", c.text_faint, 3.0),
                ] {
                    let got = contrast(packed(Rgba::from(ink)), packed(surface));
                    check(
                        &mut fails,
                        format!("{at}: {role} on {surface_name}"),
                        got,
                        min,
                    );
                }
            }
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// Selected and hovered rows, hovered buttons and off switches must show on both layers.
#[test]
fn dark_selection_shows_on_card_and_hero() {
    let mut fails = Vec::new();
    for t in ALL {
        let c = super::resolve(&t.dark, true);
        for (name, window) in windows(&c) {
            let card = over(c.card, window);
            let hero = over(c.hero_card, window);
            // Card rows hover at 0.6 of `sel`; it has to stay visible too.
            let hover = over(c.sel.opacity(0.6), card);
            for (what, mark, surface, min) in [
                ("sel on card", over(c.sel, card), card, 1.15),
                ("sel on hero", over(c.sel, hero), hero, 1.15),
                ("row hover on card", hover, card, 1.1),
            ] {
                let got = contrast(packed(mark), packed(surface));
                check(&mut fails, format!("{} on {name}: {what}", t.id), got, min);
            }
            let ink = contrast(packed(Rgba::from(c.text)), packed(over(c.sel, card)));
            check(
                &mut fails,
                format!("{} on {name}: text on sel", t.id),
                ink,
                4.5,
            );
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

#[test]
fn light_surfaces_are_the_theme_card() {
    for t in ALL {
        let c = super::resolve(&t.light, false);
        let card = Hsla::from(rgb(t.light.card));
        assert_eq!(
            (c.card, c.hero_card, c.sheet),
            (card, card, card),
            "{}",
            t.id
        );
        assert_eq!(c.highlight.a, 0.0, "{}", t.id);
    }
}
