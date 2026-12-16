//! Mono and orange: black and white; colour in the accent and in alarm fields, which fill like
//! every other theme's so an alarm is never the quietest thing on screen.
//! Colours with alpha (`tint`, `glass`, `glass_line`) are 0xRRGGBBAA; the rest 0xRRGGBB.

use crate::theme::def::{FieldDef, Fields, Set, ThemeDef};

pub const THEME: ThemeDef = ThemeDef {
    id: "mono",
    name: crate::strings::uz::THEME_MONO,
    name_en: crate::strings::en::THEME_MONO,
    dark: Set {
        bg: 0x0b0b0b,
        pane: 0x101010,
        rail: 0x0a0a0a,
        line: 0x232323,
        ink: 0xf5f5f5,
        muted: 0x9a9a9a,
        faint: 0x666666,
        grid: 0x1c1c1c,
        axis: 0x2a2a2a,
        sel: 0x222222,
        tip_bg: 0x181818,
        tint: 0x0c0c0cf0,
        glass: 0xffffff0a,
        glass_line: 0xffffff14,
        card: 0x161616,
        accent: 0xff5b1f,
        on_accent: 0x1a0700,
        series: [0xe6e6e6, 0xff5b1f],
        good: 0x2fcf78,
        warning: 0xf2b200,
        critical: 0xe5375f,
        fields: Fields {
            good: FieldDef {
                from: 0x181818,
                to: 0x181818,
                ink: 0x3ddc84,
            },
            warning: FieldDef {
                from: 0xf2b200,
                to: 0xf2b200,
                ink: 0x2a1f00,
            },
            critical: FieldDef {
                from: 0xff5c7a,
                to: 0xff5c7a,
                ink: 0x2a0410,
            },
            accent: FieldDef {
                from: 0xff6a2e,
                to: 0xff6a2e,
                ink: 0x1a0700,
            },
            muted: FieldDef {
                from: 0x181818,
                to: 0x181818,
                ink: 0xf5f5f5,
            },
        },
    },
    light: Set {
        bg: 0xf6f6f6,
        pane: 0xf1f1f1,
        rail: 0xececec,
        line: 0xe0e0e0,
        ink: 0x0d0d0d,
        muted: 0x666666,
        faint: 0x8c8c8c,
        grid: 0xe8e8e8,
        axis: 0xd4d4d4,
        sel: 0xe6e6e6,
        tip_bg: 0xffffff,
        tint: 0xf6f6f6f2,
        glass: 0xffffffe6,
        glass_line: 0x00000012,
        card: 0xffffff,
        accent: 0xe84a10,
        on_accent: 0x1a0700,
        series: [0x1a1a1a, 0xe84a10],
        good: 0x0f8a47,
        warning: 0x8f6a00,
        critical: 0xc42a50,
        fields: Fields {
            good: FieldDef {
                from: 0xffffff,
                to: 0xffffff,
                ink: 0x0b6e39,
            },
            warning: FieldDef {
                from: 0xf2b200,
                to: 0xf2b200,
                ink: 0x2a1f00,
            },
            critical: FieldDef {
                from: 0xff5c7a,
                to: 0xff5c7a,
                ink: 0x2a0410,
            },
            accent: FieldDef {
                from: 0xff6a2e,
                to: 0xff6a2e,
                ink: 0x1a0700,
            },
            muted: FieldDef {
                from: 0xffffff,
                to: 0xffffff,
                ink: 0x0d0d0d,
            },
        },
    },
};
