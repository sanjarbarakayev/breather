//! Notifications for the Machine: pure rules in `rules`, delivery in `center`.

mod center;
mod rules;

use std::cell::RefCell;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::{AnyWindowHandle, App, Entity};
use objc2_foundation::MainThreadMarker;

use crate::machine::module::Machine;
use crate::menubar::app_window;
use crate::shell::Shell;
use center::Center;
pub use rules::{Note, Notifier, is_quiet, local_hour};

/// A clicked note: the folder and row it points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Click {
    pub folder: String,
    pub row_key: String,
}

/// The notification center and the clicks it has received so far.
pub struct Notifications {
    center: Center,
    clicks: UnboundedReceiver<Click>,
}

/// Registers the delegate. Call at launch, before the first window, so a click that launched
/// the app is delivered; `install` drains it once the window exists. Main thread only.
pub fn init(_cx: &mut App) -> Option<Notifications> {
    MainThreadMarker::new()?;
    let (tx, clicks) = unbounded();
    Some(Notifications {
        center: Center::start(tx),
        clicks,
    })
}

/// Delivers a note for every transition `machine` reports; a click opens the window at its row.
/// Must run on the main thread inside `Application::run`.
pub fn install(
    notifications: Option<Notifications>,
    machine: Machine,
    shell: Entity<Shell>,
    window: AnyWindowHandle,
    cx: &mut App,
) {
    let Some(Notifications { center, mut clicks }) = notifications else {
        return;
    };
    // The delegate may run off the main thread; its clicks wake this task on it.
    cx.spawn(async move |cx| {
        while let Some(Click { folder, row_key }) = clicks.next().await {
            cx.update(|cx| {
                shell.update(cx, |s, cx| {
                    s.show_row(&folder, row_key, cx);
                });
                let _ = window.update(cx, |_, window, cx| app_window::show(window, cx));
            });
        }
    })
    .detach();
    // An offline seed is covered by the rules' first-connected baseline; a seed that already
    // has data needs the baseline here.
    // Models are shared, not cloned: one is rebuilt every second with the whole sample window.
    let seed = machine.state().shared_model();
    let mut notifier = Notifier::new();
    if seed.connected() {
        notifier.baseline(&seed);
    }
    let state = RefCell::new((notifier, seed));
    machine
        .observe(cx, move |m, cx| {
            let next = m.state().shared_model();
            let (notifier, prev) = &mut *state.borrow_mut();
            let notes = notifier.step(prev, &next, local_hour());
            *prev = next;
            let chosen = crate::settings::get(cx);
            for note in notes.iter().filter(|n| wanted(n, &chosen)) {
                center.deliver(note);
            }
        })
        .detach();
}

/// Whether the user left this kind of note switched on in Settings.
fn wanted(note: &Note, s: &crate::settings::Settings) -> bool {
    use crate::strings::{NOTE_DISK_LOW_TITLE, NOTE_RED_TITLE, NOTE_STALL_TITLE, NOTE_WAIT_TITLE};
    match note.title.as_str() {
        t if t == NOTE_RED_TITLE() => s.notify_red,
        t if t == NOTE_STALL_TITLE() || t == NOTE_WAIT_TITLE() => s.notify_failed,
        t if t == NOTE_DISK_LOW_TITLE() => s.notify_disk,
        _ => true,
    }
}

#[cfg(test)]
mod settings_tests {
    use super::{Note, wanted};
    use crate::settings::Settings;

    fn note(title: &str) -> Note {
        Note {
            title: title.to_string(),
            body: String::new(),
            folder: "mac",
            row_key: String::new(),
        }
    }

    #[test]
    fn a_switched_off_kind_is_not_delivered() {
        let off = Settings {
            notify_red: false,
            notify_disk: false,
            ..Settings::default()
        };
        assert!(!wanted(&note(crate::strings::NOTE_RED_TITLE()), &off));
        assert!(!wanted(&note(crate::strings::NOTE_DISK_LOW_TITLE()), &off));
        assert!(wanted(
            &note(crate::strings::NOTE_STALL_TITLE()),
            &Settings::default()
        ));
    }
}
