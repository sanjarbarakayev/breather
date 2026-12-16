//! The Settings window (Cmd+,): three tabs over the saved settings.

use gpui_kit::{
    component::{
        Icon,
        slider::{Slider, SliderEvent, SliderState},
    },
    prelude::*,
    *,
};

use crate::settings::{self, GLASS_MAX, GLASS_MIN, Language, Mode, Settings};
use crate::strings;
use crate::theme::{self, Colors, themes};

/// Phosphor Icons (MIT, see assets/icons/LICENSE).
const LOOK_ICON: &[u8] = include_bytes!("../assets/icons/paint-brush-duotone.svg");
const LANGUAGE_ICON: &[u8] = include_bytes!("../assets/icons/translate-duotone.svg");
const ALERTS_ICON: &[u8] = include_bytes!("../assets/icons/bell-duotone.svg");

actions!(breather_settings, [OpenSettings, Quit]);

/// The open Settings window, so Cmd+, brings it forward instead of opening a second one.
struct OpenWindow(AnyWindowHandle);

impl Global for OpenWindow {}

/// Binds Cmd+, and applies the saved light or dark choice; call once after `settings::init`.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
    cx.on_action(|_: &OpenSettings, cx| open(cx));
    cx.on_action(|_: &Quit, cx| cx.quit());
    set_menus(cx);
    // The native menu is not redrawn with the windows; rebuild it when the language changes.
    cx.observe_global::<Settings>(set_menus).detach();
    apply_mode(cx);
}

/// The app menu, so Settings is where every Mac app keeps it.
fn set_menus(cx: &mut App) {
    cx.set_menus(vec![Menu {
        name: "Breather".into(),
        items: vec![
            MenuItem::action(strings::SETTINGS_MENU(), OpenSettings),
            MenuItem::separator(),
            MenuItem::action(strings::QUIT(), Quit),
        ],
        disabled: false,
    }]);
}

/// Follows the saved mode: a fixed light or dark, or the system's.
pub fn apply_mode(cx: &mut App) {
    theme::follow_mode(cx);
    let dark = match settings::get(cx).mode {
        Mode::Light => Some(false),
        Mode::Dark => Some(true),
        Mode::System => None,
    };
    for handle in cx.windows() {
        let _ = handle.update(cx, |_, w, _| theme::appearance::set(w, dark));
    }
    cx.refresh_windows();
}

pub fn open(cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenWindow>().map(|w| w.0)
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let size = size(px(640.0), px(560.0));
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(strings::SETTINGS().into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(14.0), px(14.0))),
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
        is_resizable: false,
        window_background: theme::window_background(cx),
        ..Default::default()
    };
    let task = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| SettingsView::new(window, cx))
    });
    cx.spawn(async move |cx| {
        if let Ok((handle, _)) = task.await {
            cx.update(|cx| {
                apply_mode(cx);
                cx.set_global(OpenWindow(handle));
            });
        }
    })
    .detach();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Look,
    Language,
    Alerts,
}

impl Tab {
    const ALL: [Tab; 3] = [Tab::Look, Tab::Language, Tab::Alerts];

    fn label(self) -> &'static str {
        match self {
            Tab::Look => strings::SET_LOOK(),
            Tab::Language => strings::SET_LANGUAGE(),
            Tab::Alerts => strings::SET_ALERTS(),
        }
    }

    fn icon(self) -> &'static [u8] {
        match self {
            Tab::Look => LOOK_ICON,
            Tab::Language => LANGUAGE_ICON,
            Tab::Alerts => ALERTS_ICON,
        }
    }
}

pub struct SettingsView {
    tab: Tab,
    glass: Entity<SliderState>,
    _glass_events: Subscription,
}

impl SettingsView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let now = f32::from(settings::get(cx).glass);
        let glass = cx.new(|_| {
            SliderState::new()
                .min(f32::from(GLASS_MIN))
                .max(f32::from(GLASS_MAX))
                .step(5.0)
                .default_value(now)
        });
        let events = cx.subscribe_in(&glass, window, |_, _, event: &SliderEvent, _, cx| {
            // A drag redraws at each step; the file is written once, on release.
            match event {
                SliderEvent::Change(v) => {
                    settings::preview(cx, |s| s.glass = v.start().round() as u8);
                }
                SliderEvent::Release(v) => {
                    settings::preview(cx, |s| s.glass = v.start().round() as u8);
                    settings::save(cx);
                }
            }
        });
        Self {
            tab: Tab::Look,
            glass,
            _glass_events: events,
        }
    }

    fn rows(
        &self,
        s: &Settings,
        c: &Colors,
        cx: &mut Context<Self>,
    ) -> Vec<(&'static str, Vec<AnyElement>)> {
        let flip = |id: &'static str, on: bool, change: fn(&mut Settings)| {
            switch(id, on, c, move |cx| settings::update(cx, change))
        };
        match self.tab {
            Tab::Look => vec![
                (
                    strings::SET_LOOK(),
                    vec![
                        row(
                            strings::SET_THEME(),
                            Some(strings::SET_THEME_HINT()),
                            swatches(cx),
                            c,
                        ),
                        row(
                            strings::SET_MODE(),
                            None,
                            segmented(
                                "mode",
                                &[
                                    (Mode::Light, strings::SET_MODE_LIGHT()),
                                    (Mode::Dark, strings::SET_MODE_DARK()),
                                    (Mode::System, strings::SET_MODE_SYSTEM()),
                                ],
                                s.mode,
                                c,
                                |m, cx| {
                                    settings::update(cx, |s| s.mode = m);
                                    apply_mode(cx);
                                },
                            ),
                            c,
                        ),
                        row(
                            strings::SET_GLASS(),
                            Some(strings::SET_GLASS_HINT()),
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.0))
                                .child(div().w(px(180.0)).child(Slider::new(&self.glass)))
                                .child(
                                    div()
                                        .w(px(42.0))
                                        .flex()
                                        .justify_end()
                                        .child(theme::text(format!("{}%", s.glass), c.text)),
                                )
                                .into_any_element(),
                            c,
                        ),
                    ],
                ),
                (
                    strings::SET_SIDEBAR(),
                    vec![row(
                        strings::SET_SIDEBAR_START(),
                        None,
                        segmented(
                            "sidebar",
                            &[
                                (false, strings::SET_SIDEBAR_WIDE()),
                                (true, strings::SET_SIDEBAR_RAIL()),
                            ],
                            s.sidebar_collapsed,
                            c,
                            |v, cx| settings::update(cx, |s| s.sidebar_collapsed = v),
                        ),
                        c,
                    )],
                ),
            ],
            Tab::Language => vec![(
                strings::SET_LANGUAGE(),
                vec![row(
                    strings::SET_LANGUAGE_APP(),
                    None,
                    segmented(
                        "language",
                        &[
                            (Language::English, strings::SET_LANGUAGE_EN()),
                            (Language::Uzbek, strings::SET_LANGUAGE_UZ()),
                        ],
                        s.language,
                        c,
                        |v, cx| settings::update(cx, |s| s.language = v),
                    ),
                    c,
                )],
            )],
            Tab::Alerts => vec![(
                strings::SET_ALERTS(),
                vec![
                    row(
                        strings::NOTE_RED_TITLE(),
                        None,
                        flip("notify-red", s.notify_red, |s| s.notify_red = !s.notify_red),
                        c,
                    ),
                    row(
                        strings::SET_ALERT_JOBS(),
                        Some(strings::SET_ALERT_JOBS_HINT()),
                        flip("notify-failed", s.notify_failed, |s| {
                            s.notify_failed = !s.notify_failed
                        }),
                        c,
                    ),
                    row(
                        strings::NOTE_DISK_LOW_TITLE(),
                        Some(strings::NOTE_DISK_BODY()),
                        flip("notify-disk", s.notify_disk, |s| {
                            s.notify_disk = !s.notify_disk
                        }),
                        c,
                    ),
                ],
            )],
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_window_title(strings::SETTINGS());
        let c = theme::colors(cx);
        let s = settings::get(cx);
        let sections = self.rows(&s, &c, cx);
        let hover = c.sel.opacity(0.5);
        let tabs = Tab::ALL.iter().map(|&tab| {
            let on = tab == self.tab;
            div()
                .id(SharedString::from(format!("settings-tab-{}", tab.label())))
                .test_support()
                .w(px(96.0))
                .py(px(6.0))
                .rounded(px(9.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(3.0))
                .cursor_pointer()
                .when(on, |d| d.bg(c.sel))
                .when(!on, |d| d.hover(move |d| d.bg(hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = tab;
                    cx.notify();
                }))
                .child(
                    Icon::default()
                        .data(tab.icon())
                        .size(px(22.0))
                        .text_color(if on { c.text } else { c.text_muted }),
                )
                .child(div().text_size(px(11.5)).child(theme::text(
                    tab.label(),
                    if on { c.text } else { c.text_muted },
                )))
        });
        let sections = sections.into_iter().map(|(title, rows)| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .px(px(6.0))
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(theme::text(title, c.text_muted)),
                )
                .child(theme::facts_card(rows, cx))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c.tint)
            .text_color(c.text)
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
                    .pt(px(12.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(theme::text(self.tab.label(), c.text_muted)),
                    )
                    .child(div().flex().gap(px(4.0)).py(px(10.0)).children(tabs)),
            )
            .child(
                div()
                    .id("settings-body")
                    .flex_1()
                    .overflow_y_scroll()
                    .border_t_1()
                    .border_color(c.glass_line)
                    .p(px(18.0))
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .children(sections)
                    .child(
                        div()
                            .id("settings-version")
                            .test_support()
                            .flex()
                            .justify_center()
                            .text_size(px(12.0))
                            .child(theme::text(format!("Breather {}", version()), c.text_muted)),
                    ),
            )
    }
}

/// The app's version; a build not yet on main carries its commit, as `0.1.0+eb94c108`.
pub fn version() -> String {
    let release = env!("CARGO_PKG_VERSION");
    match option_env!("BREATHER_BUILD_COMMIT") {
        Some(commit) if !commit.is_empty() => format!("{release}+{commit}"),
        _ => release.to_string(),
    }
}

/// One setting: its name and an optional quiet line on the left, its control on the right.
fn row(
    label: &'static str,
    hint: Option<&'static str>,
    control: AnyElement,
    c: &Colors,
) -> AnyElement {
    div()
        .w_full()
        .min_h(px(46.0))
        .flex()
        .items_center()
        .gap(px(16.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(14.5))
                        .font_weight(FontWeight::MEDIUM)
                        .child(theme::text(label, c.text)),
                )
                .children(hint.map(|h| {
                    div()
                        .text_size(px(12.5))
                        .child(theme::text(h, c.text_muted))
                })),
        )
        .child(control)
        .into_any_element()
}

fn segmented<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: &[(T, &'static str)],
    current: T,
    c: &Colors,
    pick: impl Fn(T, &mut App) + Clone + 'static,
) -> AnyElement {
    // The chosen option sits above the track: on dark, a card is darker than the track, so it
    // is lifted from the track itself.
    let raised = if c.card.l < 0.5 {
        Hsla {
            l: c.sel.l + 0.09,
            ..c.sel
        }
    } else {
        c.card
    };
    div()
        .flex()
        .gap(px(4.0))
        .p(px(3.0))
        .rounded(px(11.0))
        .bg(c.sel)
        .children(options.iter().enumerate().map(|(i, &(value, label))| {
            let on = value == current;
            let pick = pick.clone();
            div()
                .id(SharedString::from(format!("{id}-{i}")))
                .test_support()
                .px(px(12.0))
                .py(px(5.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .text_size(px(13.0))
                .when(on, |d| d.bg(raised))
                .on_click(move |_, _, cx| pick(value, cx))
                .child(theme::text(label, if on { c.text } else { c.text_muted }))
        }))
        .into_any_element()
}

fn switch(id: &'static str, on: bool, c: &Colors, flip: impl Fn(&mut App) + 'static) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .w(px(42.0))
        .h(px(24.0))
        .p(px(2.0))
        .rounded_full()
        .flex()
        .when(on, |d| d.justify_end())
        .bg(if on { c.accent } else { c.sel })
        .cursor_pointer()
        .on_click(move |_, _, cx| flip(cx))
        .child(
            div()
                .size(px(20.0))
                .rounded_full()
                .bg(if on { c.on_accent } else { c.text_muted }),
        )
        .into_any_element()
}

/// Each theme as a two-tone square: its window colour and its accent.
fn swatches(cx: &App) -> AnyElement {
    let current = theme::active::current(cx);
    let c = theme::colors(cx);
    let ink = c.text;
    div()
        .flex()
        .gap(px(4.0))
        .children(themes::ALL.iter().map(|t| {
            let id = t.id;
            let on = id == current;
            // GPUI clips children to the box, not to its radius: each half rounds its own
            // outer corners, and the selection ring sits outside with a gap.
            div()
                .id(SharedString::from(format!("swatch-{id}")))
                .test_support()
                .p(px(2.0))
                .rounded(px(12.0))
                .border_2()
                .border_color(if on {
                    ink
                } else {
                    gpui_kit::transparent_black()
                })
                .cursor_pointer()
                .on_click(move |_, _, cx| theme::active::set(id, cx))
                // A hairline frame, so the dark half keeps its edge on a dark card.
                .child(
                    div()
                        .size(px(30.0))
                        .p(px(1.0))
                        .rounded(px(9.0))
                        .bg(c.text.opacity(if c.card.l < 0.5 { 0.18 } else { 0.12 }))
                        .flex()
                        .child(div().flex_1().rounded_l(px(8.0)).bg(rgb(t.dark.bg)))
                        .child(div().flex_1().rounded_r(px(8.0)).bg(rgb(t.dark.accent))),
                )
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_version_starts_with_the_crate_version() {
        let v = super::version();
        assert!(v.starts_with(env!("CARGO_PKG_VERSION")), "{v}");
        assert!(!v.ends_with('+'), "{v}");
    }
}
