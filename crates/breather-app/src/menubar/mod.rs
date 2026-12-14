//! The menubar item: a pure model of what it shows, and the objc2 layer that draws it.

use breather_proto::{JobRef, Zone};

use crate::machine::model::{LiveJob, LiveState, MachineModel};
use crate::strings;

pub(crate) mod app_window;
mod status_item;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{AnyWindowHandle, App, Entity, KeyBinding, actions};
use objc2_foundation::MainThreadMarker;

use crate::machine::model::RowId;
use crate::machine::module::{Machine, key};
use crate::shell::Shell;
use status_item::{Click, StatusItem};

actions!(breather_app, [Quit]);

/// Binds cmd-Q; call once at startup.
pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    cx.on_action(|_: &Quit, cx| cx.quit());
}

/// Creates the status item, keeps it in step with `machine` and makes closing the window hide it.
/// Must run on the main thread inside `Application::run`.
pub fn install(machine: Machine, shell: Entity<Shell>, window: AnyWindowHandle, cx: &mut App) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        window.on_window_should_close(cx, |window, _| {
            app_window::hide(window);
            false
        });
    });
    let async_app = cx.to_async();
    let on_click: Rc<dyn Fn(Click)> = {
        let machine = machine.clone();
        Rc::new(move |click| {
            let (machine, shell) = (machine.clone(), shell.clone());
            async_app.update(move |cx| {
                let open = move |cx: &mut App| {
                    let _ = window.update(cx, |_, window, cx| app_window::show(window, cx));
                };
                handle_click(click, &machine, &shell, open, |cx| cx.quit(), cx);
            });
        })
    };
    let item = Rc::new(StatusItem::new(mtm, on_click));
    let shown: Rc<RefCell<Option<MenuModel>>> = Rc::default();
    let refresh = {
        let item = item.clone();
        move |machine: &Machine| {
            let model = menu_model(machine.state().model());
            if shown.borrow().as_ref() == Some(&model) {
                return;
            }
            item.update(&model);
            if std::env::var_os("BREATHER_MENUBAR_DEBUG").is_some() {
                let (title, items) = item.readback();
                eprintln!("menubar: title={title:?} items={items} model={model:?}");
            }
            *shown.borrow_mut() = Some(model);
        }
    };
    refresh(&machine);
    machine.observe(cx, move |m, _| refresh(m)).detach();
}

/// `open` shows the window and `quit` ends the app; tests pass recorders.
fn handle_click(
    click: Click,
    machine: &Machine,
    shell: &Entity<Shell>,
    open: impl Fn(&mut App),
    quit: impl Fn(&mut App),
    cx: &mut App,
) {
    match click {
        Click::Quit => quit(cx),
        Click::Open => open(cx),
        Click::Inbox => {
            shell.update(cx, |s, cx| s.show_folder("inbox", cx));
            open(cx);
        }
        Click::Job(MenuAction::Allow(id)) => machine.allow(id, cx),
        // Stopping live work asks first, on the job's own page, like the palette command.
        // A pid may be reused between the snapshot and the click; the narrow window is accepted.
        Click::Job(MenuAction::Stop(target)) => {
            let id = match target {
                JobRef::Queue(id) => RowId::Queue(id),
                JobRef::Pid(pid) => RowId::Pid(pid),
            };
            machine.stop(target, true, cx);
            shell.update(cx, |s, cx| s.show_row("mac", key(&id), cx));
            open(cx);
        }
    }
}

/// Jobs listed in the menu; the rest are summarised as `more`.
pub const MAX_JOBS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DotColor {
    Green,
    Yellow,
    Red,
    Grey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Stop(JobRef),
    Allow(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuJob {
    pub label: String,
    pub action: MenuAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuModel {
    pub dot: DotColor,
    pub title: String,
    pub zone_line: String,
    /// Rows in the Inbox that wait on the user; `None` when there are none.
    pub inbox: Option<u32>,
    pub jobs: Vec<MenuJob>,
    pub more: Option<u32>,
    /// False while breatherd is unreachable: Stop and Allow would go nowhere.
    pub actions_enabled: bool,
}

pub fn menu_model(m: &MachineModel) -> MenuModel {
    let live = m.live_jobs();
    // Frozen and stalled are not making progress: it counts with the waiting jobs, as the badge does.
    let running = live
        .iter()
        .filter(|j| j.state == LiveState::Running)
        .count();
    let inbox = m.inbox().action;
    let waiting = live.len() - running + inbox as usize;
    let dot = match (m.connected(), m.zone()) {
        (true, Some(Zone::Green)) => DotColor::Green,
        (true, Some(Zone::Yellow)) => DotColor::Yellow,
        (true, Some(Zone::Red)) => DotColor::Red,
        _ => DotColor::Grey,
    };
    let zone_line = match dot {
        DotColor::Green => strings::ZONE_GREEN,
        DotColor::Yellow => strings::ZONE_YELLOW,
        DotColor::Red => strings::ZONE_RED,
        DotColor::Grey => strings::BREATHERD_DOWN,
    };
    let jobs = live.iter().take(MAX_JOBS).map(menu_job).collect();
    MenuModel {
        dot,
        title: if live.is_empty() && inbox == 0 {
            String::new()
        } else {
            format!("{running} / {waiting}")
        },
        zone_line: zone_line.to_string(),
        inbox: (inbox > 0).then_some(inbox),
        jobs,
        actions_enabled: m.connected(),
        more: u32::try_from(live.len().saturating_sub(MAX_JOBS))
            .ok()
            .filter(|n| *n > 0),
    }
}

fn menu_job(job: &LiveJob) -> MenuJob {
    let (verb, action) = match (job.state, job.target) {
        (LiveState::Waiting, JobRef::Queue(id)) => (strings::ALLOW, MenuAction::Allow(id)),
        _ => (strings::STOP, MenuAction::Stop(job.target)),
    };
    let label = match &job.project {
        Some(p) => format!("{verb} {} ({p})", job.kind),
        None => format!("{verb} {}", job.kind),
    };
    MenuJob { label, action }
}
