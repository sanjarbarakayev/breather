//! What a theme is: plain hex data, one dark and one light set. Theme files hold only this.

/// A hero field: a gradient from `from` to `to` (equal for a flat fill), text in `ink`.
#[derive(Debug, Clone, Copy)]
pub struct FieldDef {
    pub from: u32,
    pub to: u32,
    pub ink: u32,
}

/// One field per tone a page can lead with.
#[derive(Debug, Clone, Copy)]
pub struct Fields {
    pub good: FieldDef,
    pub warning: FieldDef,
    pub critical: FieldDef,
    pub accent: FieldDef,
    pub muted: FieldDef,
}

/// One appearance of a theme. `tint`, `glass` and `glass_line` carry alpha (0xRRGGBBAA).
#[derive(Debug, Clone, Copy)]
pub struct Set {
    pub bg: u32,
    pub pane: u32,
    pub rail: u32,
    pub line: u32,
    pub ink: u32,
    pub muted: u32,
    pub faint: u32,
    pub grid: u32,
    pub axis: u32,
    pub sel: u32,
    pub tip_bg: u32,
    /// The window fill over the blurred desktop.
    pub tint: u32,
    /// The floating sidebar panel and its hairline.
    pub glass: u32,
    pub glass_line: u32,
    pub card: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub series: [u32; 2],
    pub good: u32,
    pub warning: u32,
    pub critical: u32,
    pub fields: Fields,
}

#[derive(Debug)]
pub struct ThemeDef {
    pub id: &'static str,
    /// Shown in ⌘K as "Tema: <name>"; `name_en` when the app is in English.
    pub name: &'static str,
    pub name_en: &'static str,
    pub dark: Set,
    pub light: Set,
}

/// Disk category hues, shared by every theme: they encode data, not brand.
pub const CATS_DARK: [u32; 10] = [
    0x779fdc, 0xcc9050, 0x8f86c9, 0x5fa3a0, 0xb07aa1, 0x9aa25a, 0x8a9099, 0xc0806c, 0x62a7c9,
    0xa89a72,
];
pub const CATS_LIGHT: [u32; 10] = [
    0x4a78c2, 0xb8742f, 0x6f66a8, 0x3f8582, 0x925c84, 0x737a35, 0x7a808a, 0xa65f49, 0x3a86ad,
    0x83765a,
];

impl ThemeDef {
    /// The name in the app's language.
    pub fn label(&self) -> &'static str {
        match crate::strings::language() {
            crate::settings::Language::English => self.name_en,
            crate::settings::Language::Uzbek => self.name,
        }
    }
}
