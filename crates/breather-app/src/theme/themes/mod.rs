//! Every theme Breather.app can show. To add one: copy a file here, change its id, name and values,
//! and list it in `ALL`. The checks in `theme::tests` run on it automatically.

use super::def::ThemeDef;

mod grafit;
mod kobalt;
mod mono;
mod pastel;
mod teal;
mod terrakota;

pub const DEFAULT: &str = "grafit";

/// In ⌘K order.
pub const ALL: &[&ThemeDef] = &[
    &grafit::THEME,
    &teal::THEME,
    &kobalt::THEME,
    &terrakota::THEME,
    &mono::THEME,
    &pastel::THEME,
];

/// The theme with `id`, or the default for an unknown id.
pub fn find(id: &str) -> &'static ThemeDef {
    ALL.iter()
        .copied()
        .find(|t| t.id == id)
        .unwrap_or(&grafit::THEME)
}
