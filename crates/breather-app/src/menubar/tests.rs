extern crate gpui_kit as gpui;

use breather_proto::{JobRef, Origin, QueueEntry, QueueView, RunContext, Zone};

use super::{DotColor, MenuAction, menu_model};
use crate::machine::model::MachineModel;
use crate::machine::source::{Link, Snapshot};
use crate::strings;

use std::sync::Arc;
use std::time::Duration;

const GIB: u64 = 1_073_741_824;

fn snap() -> Snapshot {
    Snapshot {
        samples: Arc::default(),
        jobs: Vec::new(),
        queue: QueueView::default(),
        recent: Vec::new(),
        costs: Vec::new(),
        freeze_enabled: None,
        inbox: Default::default(),
        link: Link::Connected,
    }
}

fn sample(zone: Zone) -> breather_proto::Sample {
    breather_proto::Sample {
        ts_ms: 0,
        mem_total: 16 * GIB,
        mem_used: GIB,
        mem_available: 15 * GIB,
        mem_compressed: 0,
        swap_used: 0,
        pressure: breather_proto::Pressure::Normal,
        cpu_p: 1.0,
        cpu_e: 1.0,
        load1: 1.0,
        disk_free: 100,
        swapin_rate: None,
        decompression_rate: None,
        swapin_avg: None,
        zone_reasons: Vec::new(),
        zone,
    }
}

fn entry(id: u64, kind: &str, started: Option<i64>) -> QueueEntry {
    QueueEntry {
        id,
        kind: kind.to_string(),
        project: None,
        command: String::new(),
        session: None,
        context: RunContext::Terminal,
        enqueued_ms: 0,
        started_ms: started,
        cost: GIB,
        footprint: GIB,
        peak: 0,
        position: None,
        eta_ms: None,
        admitted: None,
        stalled: None,
    }
}

fn job(pid: i32, queue_id: Option<u64>, frozen: bool) -> breather_proto::Job {
    breather_proto::Job {
        pid,
        kind: "tsc".to_string(),
        project: None,
        cwd: String::new(),
        argv: Vec::new(),
        origin: Origin::Terminal,
        started_ms: 0,
        footprint: GIB,
        peak: 0,
        queue_id,
        session: None,
        frozen,
        flagged: false,
    }
}

fn model(s: &Snapshot) -> MachineModel {
    MachineModel::new(s, 0)
}

#[test]
fn menu_caps_at_five_jobs() {
    let mut s = snap();
    s.queue.waiting = (1..=64).map(|i| entry(i, "tsc", None)).collect();
    let m = menu_model(&model(&s));
    assert_eq!(m.jobs.len(), 5);
    assert_eq!(m.more, Some(59));
    assert_eq!(m.title, "0 / 64");
}

#[test]
fn dot_grey_when_disconnected() {
    let mut s = snap();
    s.samples = vec![sample(Zone::Green)].into();
    assert_eq!(menu_model(&model(&s)).dot, DotColor::Green);
    s.link = Link::Disconnected {
        last_ok_ms: Some(0),
        retry_in: Duration::from_secs(1),
    };
    let m = menu_model(&model(&s));
    assert_eq!(m.dot, DotColor::Grey);
    assert_eq!(m.zone_line, strings::BREATHERD_DOWN);
}

#[test]
fn dot_follows_zone() {
    for (zone, dot, line) in [
        (Zone::Yellow, DotColor::Yellow, strings::ZONE_YELLOW),
        (Zone::Red, DotColor::Red, strings::ZONE_RED),
    ] {
        let mut s = snap();
        s.samples = vec![sample(zone)].into();
        let m = menu_model(&model(&s));
        assert_eq!((m.dot, m.zone_line.as_str()), (dot, line));
    }
}

#[test]
fn title_empty_when_idle() {
    let mut s = snap();
    s.samples = vec![sample(Zone::Green)].into();
    assert_eq!(menu_model(&model(&s)).title, "");
    s.queue.running = vec![entry(1, "build", Some(0))];
    assert_eq!(menu_model(&model(&s)).title, "1 / 0");
}

#[test]
fn running_job_offers_stop_waiting_offers_allow() {
    let mut s = snap();
    s.queue.running = vec![entry(1, "build", Some(0))];
    s.queue.waiting = vec![entry(2, "tsc", None)];
    s.jobs = vec![job(77, None, true)];
    let m = menu_model(&model(&s));
    let actions: Vec<_> = m.jobs.iter().map(|j| j.action).collect();
    assert_eq!(
        actions,
        [
            MenuAction::Stop(JobRef::Pid(77)),
            MenuAction::Stop(JobRef::Queue(1)),
            MenuAction::Allow(2)
        ]
    );
    // A frozen job is paused, not running: it counts with the waiting ones, as in the badge.
    assert_eq!(m.title, "1 / 2");
}

#[test]
fn a_frozen_queue_job_counts_like_the_badge() {
    let mut s = snap();
    s.queue.running = vec![entry(1, "build", Some(0))];
    s.jobs = vec![job(5, Some(1), true)];
    let m = model(&s);
    let menu = menu_model(&m);
    assert_eq!(menu.title, "0 / 1");
    assert_eq!(m.badge(), Some(1));
}

#[test]
fn stale_click_runs_same_job() {
    use super::status_item::Click;
    for click in [
        Click::Job(MenuAction::Allow(12)),
        Click::Job(MenuAction::Stop(JobRef::Queue(7))),
        Click::Job(MenuAction::Stop(JobRef::Pid(4242))),
        Click::Open,
        Click::Quit,
    ] {
        assert_eq!(Click::decode(&click.encode()), Some(click));
    }
    // Two jobs never share a code, so a menu that outlived its snapshot cannot cross them.
    let a = Click::Job(MenuAction::Allow(1)).encode();
    let b = Click::Job(MenuAction::Allow(2)).encode();
    assert_ne!(a, b);
    for junk in ["", "allow", "allow:x", "stop:q", "stop:x:1", "quit:1"] {
        assert_eq!(Click::decode(junk), None, "{junk:?}");
    }
}

#[test]
fn job_actions_disabled_when_disconnected() {
    let mut s = snap();
    s.queue.waiting = vec![entry(2, "tsc", None)];
    assert!(menu_model(&model(&s)).actions_enabled);
    s.link = Link::Disconnected {
        last_ok_ms: Some(0),
        retry_in: Duration::from_secs(1),
    };
    let m = menu_model(&model(&s));
    assert!(!m.actions_enabled);
    assert_eq!(m.jobs.len(), 1);
}

mod clicks {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, TryRecvError};

    use breather_proto::{JobRef, Zone};
    use futures::channel::mpsc::UnboundedSender;
    use gpui_kit::{AppContext, Entity, TestAppContext};

    use super::{entry, job, sample, snap};
    use crate::inbox::module::InboxModule;
    use crate::machine::module::{Confirm, Machine, MachineModule};
    use crate::machine::source::{Action, Event};
    use crate::menubar::status_item::Click;
    use crate::menubar::{MenuAction, handle_click};
    use crate::shell::Shell;
    use crate::testing::manual_clock::ManualClock;

    struct Rig {
        machine: Machine,
        shell: Entity<Shell>,
        actions: Receiver<Action>,
        opened: Rc<Cell<u32>>,
        quit: Rc<Cell<u32>>,
        // Held so the Machine stays connected: dropping it reads as a dead worker.
        _events: UnboundedSender<Event>,
    }

    impl Rig {
        /// A Machine with queue job 7 running and pid 4242 outside the queue.
        fn new(cx: &mut TestAppContext) -> Rig {
            let (action_tx, actions) = std::sync::mpsc::channel();
            let (event_tx, event_rx) = futures::channel::mpsc::unbounded();
            let clock = Arc::new(ManualClock::new(0));
            let module = cx.update(|cx| MachineModule::attach(action_tx, event_rx, clock, cx));
            let machine = module.machine().clone();
            let mut s = snap();
            s.samples = vec![sample(Zone::Green)].into();
            s.queue.running = vec![entry(7, "build", Some(0))];
            s.jobs = vec![job(4242, None, false)];
            event_tx
                .unbounded_send(Event::Snapshot(s))
                .expect("the app listens");
            cx.run_until_parked();
            let shell = cx.update(|cx| {
                let inbox = InboxModule::disconnected(machine.clone(), cx);
                cx.new(|_| Shell::new(vec![Box::new(inbox), Box::new(module)]))
            });
            Rig {
                machine,
                shell,
                actions,
                opened: Rc::default(),
                quit: Rc::default(),
                _events: event_tx,
            }
        }

        fn click(&self, cx: &mut TestAppContext, click: Click) {
            let (opened, quit) = (self.opened.clone(), self.quit.clone());
            cx.update(|cx| {
                handle_click(
                    click,
                    &self.machine,
                    &self.shell,
                    move |_| opened.set(opened.get() + 1),
                    move |_| quit.set(quit.get() + 1),
                    cx,
                )
            });
            cx.run_until_parked();
        }

        fn selected(&self, cx: &mut TestAppContext) -> Option<String> {
            cx.update(|cx| self.shell.read(cx).selected_row())
        }
    }

    #[gpui_kit::test]
    fn allow_sends_allow_for_its_job(cx: &mut TestAppContext) {
        let rig = Rig::new(cx);
        assert!(rig.machine.state().model().connected());
        rig.click(cx, Click::Job(MenuAction::Allow(12)));
        assert_eq!(rig.actions.try_recv(), Ok(Action::Allow(12)));
        assert_eq!((rig.opened.get(), rig.quit.get()), (0, 0));
    }

    #[gpui_kit::test]
    fn stop_asks_on_the_page_of_its_job(cx: &mut TestAppContext) {
        let rig = Rig::new(cx);
        for (target, key, opened) in [
            (JobRef::Queue(7), "q:7", 1),
            (JobRef::Pid(4242), "pid:4242", 2),
        ] {
            assert!(rig.machine.state().model().connected());
            rig.click(cx, Click::Job(MenuAction::Stop(target)));
            assert_eq!(rig.machine.state().confirm(), Some(&Confirm::Stop(target)));
            assert_eq!(rig.selected(cx).as_deref(), Some(key));
            assert_eq!(rig.opened.get(), opened);
            // Live work is never stopped without the confirmation.
            assert_eq!(rig.actions.try_recv(), Err(TryRecvError::Empty));
        }
    }

    #[gpui_kit::test]
    fn inbox_item_opens_the_inbox_folder(cx: &mut TestAppContext) {
        let rig = Rig::new(cx);
        rig.click(cx, Click::Open);
        cx.update(|cx| {
            rig.shell
                .update(cx, |s, cx| s.show_row("mac", "q:7".into(), cx))
        });
        assert_eq!(
            cx.update(|cx| rig.shell.read(cx).selected_folder_id()),
            Some("mac")
        );
        rig.click(cx, Click::Inbox);
        assert_eq!(
            cx.update(|cx| rig.shell.read(cx).selected_folder_id()),
            Some("inbox")
        );
        assert_eq!(rig.opened.get(), 2);
        assert_eq!(Click::decode(&Click::Inbox.encode()), Some(Click::Inbox));
        assert_eq!(rig.actions.try_recv(), Err(TryRecvError::Empty));
    }

    #[gpui_kit::test]
    fn open_shows_the_window_and_quit_quits(cx: &mut TestAppContext) {
        let rig = Rig::new(cx);
        rig.click(cx, Click::Open);
        assert_eq!((rig.opened.get(), rig.quit.get()), (1, 0));
        rig.click(cx, Click::Quit);
        assert_eq!((rig.opened.get(), rig.quit.get()), (1, 1));
        assert_eq!(rig.actions.try_recv(), Err(TryRecvError::Empty));
    }
}

#[test]
fn a_stalled_queue_job_counts_with_the_waiting_ones() {
    let mut s = snap();
    let mut e = entry(1, "build", Some(0));
    e.stalled = Some(breather_proto::Stall {
        since_ms: 0,
        reason: "docker pull node:24".to_string(),
    });
    s.queue.running = vec![e];
    let m = model(&s);
    let menu = menu_model(&m);
    assert_eq!(menu.title, "0 / 1");
    assert_eq!(m.badge(), Some(1));
}

#[test]
fn inbox_action_rows_join_the_waiting_count() {
    let mut s = snap();
    s.samples = vec![sample(Zone::Green)].into();
    s.inbox.action = 2;
    let m = menu_model(&model(&s));
    assert_eq!(m.title, "0 / 2", "shown with no jobs at all");
    assert_eq!(m.inbox, Some(2));
    s.queue.running = vec![entry(1, "build", Some(0))];
    s.queue.waiting = vec![entry(2, "tsc", None)];
    let m = menu_model(&model(&s));
    assert_eq!(m.title, "1 / 3");
    assert_eq!(m.jobs.len(), 2, "the inbox is not a job");
}

#[test]
fn your_turn_never_reaches_the_menubar() {
    // breatherd leaves "your turn" rows out of `action`, so a clean summary changes nothing.
    let mut s = snap();
    s.samples = vec![sample(Zone::Green)].into();
    s.queue.running = vec![entry(1, "build", Some(0))];
    let m = menu_model(&model(&s));
    assert_eq!((m.title.as_str(), m.inbox), ("1 / 0", None));
}
