//! Every theme in `themes::ALL` must stay readable and keep zone colours unambiguous.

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
