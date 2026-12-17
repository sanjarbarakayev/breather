extern crate gpui_kit as gpui;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use breather_proto::{
    FinishedRun, Job, Origin, Pressure, QueueEntry, Request, Response, RunContext, Sample, Zone,
};
use gpui_kit::{
    AppContext, Entity, TestAppContext, Window, WindowHandle,
    base::{Root, test_support},
    px, size,
    test::TestWindowExt,
};

use crate::machine::commands::commands;
use crate::machine::module::{Machine, MachineModule};
use crate::machine::source::Clock;
use crate::shell::Shell;
use crate::strings;
use crate::testing::fake_breatherd::FakeBreatherd;
use crate::testing::manual_clock::ManualClock;

const NOW: i64 = 10_000_000_000;

#[derive(Default, Clone)]
struct Scenario {
    running: Vec<QueueEntry>,
    waiting: Vec<QueueEntry>,
    jobs: Vec<Job>,
    recent: Vec<FinishedRun>,
    freeze: bool,
    stop_error: Option<String>,
    runs: Vec<FinishedRun>,
    runs_error: Option<String>,
}

fn sample(ts_ms: i64) -> Sample {
    Sample {
        ts_ms,
        mem_total: 16 << 30,
        mem_used: 8 << 30,
        mem_available: 8 << 30,
        mem_compressed: 0,
        swap_used: 0,
        pressure: Pressure::Normal,
        cpu_p: 10.0,
        cpu_e: 20.0,
        load1: 1.0,
        disk_free: 100_000_000_000,
        swapin_rate: None,
        decompression_rate: None,
        swapin_avg: None,
        zone_reasons: Vec::new(),
        zone: Zone::Green,
    }
}

fn entry(id: u64, kind: &str, started: Option<i64>) -> QueueEntry {
    QueueEntry {
        id,
        kind: kind.to_string(),
        project: Some("breather".to_string()),
        command: format!("pnpm {kind}"),
        session: None,
        context: RunContext::Terminal,
        enqueued_ms: NOW - 10_000,
        started_ms: started,
        cost: 1 << 30,
        footprint: 2 << 30,
        peak: 0,
        position: started.is_none().then_some(1),
        eta_ms: None,
        admitted: None,
        stalled: None,
    }
}

fn finished(kind: &str, ended_ms: i64) -> FinishedRun {
    FinishedRun {
        kind: kind.to_string(),
        project: None,
        origin: Origin::Terminal,
        argv: vec![kind.to_string()],
        cwd: "/tmp".to_string(),
        started_ms: ended_ms - 5_000,
        ended_ms,
        peak: 1 << 30,
        session: None,
        queued: None,
    }
}

struct Rig {
    fake: FakeBreatherd,
    clock: Arc<ManualClock>,
    scenario: Arc<Mutex<Scenario>>,
}

impl Rig {
    fn new(scenario: Scenario) -> Rig {
        let fake = FakeBreatherd::start();
        let clock = Arc::new(ManualClock::new(NOW));
        let scenario = Arc::new(Mutex::new(scenario));
        let (c, s) = (clock.clone(), scenario.clone());
        fake.answer(move |req| {
            let mut s = s.lock().ok()?;
            Some(match req {
                Request::Status => Response::Status {
                    sample: Some(sample(c.now_ms())),
                    jobs: s.jobs.clone(),
                    queue: breather_proto::QueueView {
                        running: s.running.clone(),
                        waiting: s.waiting.clone(),
                    },
                },
                Request::Samples { .. } => Response::Samples(Vec::new()),
                Request::Jobs => Response::Jobs {
                    running: Vec::new(),
                    recent: s.recent.clone(),
                },
                Request::Costs => Response::Costs(Vec::new()),
                Request::Freeze { enabled } => {
                    if let Some(on) = enabled {
                        s.freeze = *on;
                    }
                    Response::Freeze {
                        enabled: s.freeze,
                        frozen: Vec::new(),
                    }
                }
                Request::Stop { .. } => match &s.stop_error {
                    Some(e) => Response::Error(e.clone()),
                    None => Response::Done("stopped".into()),
                },
                Request::Allow { .. } => Response::Done("allowed".into()),
                Request::Resume { .. } => Response::Done("resumed".into()),
                Request::Runs { .. } => match &s.runs_error {
                    Some(e) => Response::Error(e.clone()),
                    None => Response::Runs(s.runs.clone()),
                },
                _ => return None,
            })
        });
        Rig {
            fake,
            clock,
            scenario,
        }
    }

    fn count(&self, f: impl Fn(&Request) -> bool) -> usize {
        self.fake.requests().iter().filter(|r| f(r)).count()
    }

    /// Runs the app for `ms` of fake time so polls and replies come through.
    fn run(&self, cx: &mut TestAppContext, ms: u64) {
        for _ in 0..ms.div_ceil(50) {
            self.tick(cx);
        }
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
    }

    fn wait(&self, cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
        // Returns as soon as `done`; the deadline only bounds a real hang.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            self.tick(cx);
        }
        panic!("condition not reached");
    }

    /// 50 ms on both clocks: the worker's and the executor's (which drives toast timers).
    fn tick(&self, cx: &mut TestAppContext) {
        self.clock.advance(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(2));
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.clock.close();
    }
}

struct App {
    window: WindowHandle<Root>,
    shell: Entity<Shell>,
    machine: Machine,
}

fn open(cx: &mut TestAppContext, rig: &Rig) -> App {
    // The worker thread wakes the app's event task: real cross-thread wakes, as in the app.
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::shell::init(cx);
    });
    let sock = rig.fake.path().to_path_buf();
    let clock = rig.clock.clone();
    let module = cx.update(|cx| MachineModule::start_with_clock(sock, clock, cx));
    let machine = module.machine().clone();
    let mut shell = None;
    let window = cx.open_window(size(px(1200.0), px(800.0)), |window, cx| {
        let s = cx.new(|_| Shell::new(vec![Box::new(module)]));
        shell = Some(s.clone());
        Root::new(s, window, cx)
    });
    let shell = shell.expect("the window ran its builder");
    App {
        window,
        shell,
        machine,
    }
    .frame(cx)
}

impl App {
    fn frame(self, cx: &mut TestAppContext) -> App {
        self.render(cx);
        self
    }

    fn render(&self, cx: &mut TestAppContext) {
        cx.update_window(self.window.into(), |_, w, cx| w.render_frame(cx))
            .expect("window is open");
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        cx.update_window(self.window.into(), |_, w, cx| w.click(id, cx))
            .expect("window is open");
        cx.run_until_parked();
        self.render(cx);
    }

    fn has_id(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        self.render(cx);
        cx.update_window(self.window.into(), |_, w, _| w.try_find(id).is_some())
            .expect("window is open")
    }

    fn shows(&self, cx: &mut TestAppContext, text: &str) -> bool {
        self.render(cx);
        cx.update_window(self.window.into(), |_, w, _| {
            texts(w).iter().any(|t| t == text)
        })
        .expect("window is open")
    }

    fn selected(&self, cx: &mut TestAppContext) -> Option<String> {
        cx.update(|cx| self.shell.read(cx).selected_row())
    }
}

fn texts(window: &Window) -> Vec<String> {
    test_support::texts(window)
        .iter()
        .map(|t| t.text().to_string())
        .collect()
}

fn running_job(pid: i32, queue_id: u64) -> Job {
    Job {
        pid,
        kind: "build".to_string(),
        project: Some("breather".to_string()),
        cwd: "/work/breather".to_string(),
        argv: vec!["pnpm".into(), "build".into()],
        origin: Origin::Terminal,
        started_ms: NOW - 5_000,
        footprint: 2 << 30,
        peak: 0,
        queue_id: Some(queue_id),
        session: None,
        frozen: false,
        flagged: false,
    }
}

/// Opens the app, waits for the rows, and selects the one with `row_id`.
fn select(cx: &mut TestAppContext, rig: &Rig, row_id: &'static str, key: &str) -> App {
    let app = open(cx, rig);
    rig.wait(cx, |cx| app.has_id(cx, row_id));
    app.click(cx, row_id);
    assert_eq!(app.selected(cx).as_deref(), Some(key));
    app
}

#[gpui_kit::test]
fn stalled_job_page_shows_reason_and_quiet_time(cx: &mut TestAppContext) {
    let mut stalled = entry(7, "build", Some(NOW - 900_000));
    stalled.stalled = Some(breather_proto::Stall {
        since_ms: NOW - 720_000,
        reason: "docker pull node:24".to_string(),
    });
    let rig = Rig::new(Scenario {
        running: vec![stalled],
        jobs: vec![running_job(4242, 7)],
        ..Scenario::default()
    });
    let app = select(cx, &rig, "row-q:7", "q:7");
    assert!(app.shows(cx, strings::D_STALL_REASON()));
    assert!(app.shows(cx, "docker pull node:24"));
    assert!(app.shows(cx, strings::D_STALL_QUIET()));
    assert!(app.has_id(cx, "stop"));
}

#[gpui_kit::test]
fn stop_running_asks_then_sends(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario {
        running: vec![entry(7, "build", Some(NOW - 5_000))],
        jobs: vec![running_job(4242, 7)],
        ..Scenario::default()
    });
    let app = select(cx, &rig, "row-q:7", "q:7");
    app.click(cx, "stop");
    assert!(app.shows(cx, strings::CONFIRM_STOP()));
    rig.run(cx, 500);
    assert_eq!(rig.count(|r| matches!(r, Request::Stop { .. })), 0);

    app.click(cx, "confirm-yes");
    rig.wait(cx, |_| {
        rig.count(|r| matches!(r, Request::Stop { .. })) == 1
    });
    rig.run(cx, 500);
    let stops: Vec<_> = rig
        .fake
        .requests()
        .into_iter()
        .filter(|r| matches!(r, Request::Stop { .. }))
        .collect();
    assert_eq!(
        stops,
        [Request::Stop {
            target: breather_proto::JobRef::Queue(7)
        }]
    );
    assert!(!app.shows(cx, strings::CONFIRM_STOP()));
    assert!(app.shows(cx, "stopped"));
}

#[gpui_kit::test]
fn stop_waiting_sends_at_once(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario {
        waiting: vec![entry(8, "tsc", None)],
        ..Scenario::default()
    });
    let app = select(cx, &rig, "row-q:8", "q:8");
    app.click(cx, "stop");
    rig.wait(cx, |_| {
        rig.count(|r| matches!(r, Request::Stop { .. })) == 1
    });
    assert!(!app.shows(cx, strings::CONFIRM_STOP()));
    assert_eq!(
        rig.count(|r| *r
            == Request::Stop {
                target: breather_proto::JobRef::Queue(8)
            }),
        1
    );
}

#[gpui_kit::test]
fn allow_sends_allow(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario {
        waiting: vec![entry(8, "tsc", None)],
        ..Scenario::default()
    });
    let app = select(cx, &rig, "row-q:8", "q:8");
    app.click(cx, "allow");
    rig.wait(cx, |_| {
        rig.count(|r| matches!(r, Request::Allow { .. })) == 1
    });
    rig.run(cx, 500);
    assert_eq!(rig.count(|r| *r == Request::Allow { id: 8 }), 1);
    assert!(app.shows(cx, "allowed"));
}

#[gpui_kit::test]
fn freeze_on_asks_freeze_off_does_not(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario::default());
    let app = open(cx, &rig);
    let freeze_asks = |r: &Request| matches!(r, Request::Freeze { enabled: Some(_) });
    rig.wait(cx, |cx| app.has_id(cx, "freeze"));
    rig.run(cx, 500);

    app.click(cx, "freeze");
    assert!(app.shows(cx, strings::CONFIRM_FREEZE()));
    rig.run(cx, 500);
    assert_eq!(rig.count(freeze_asks), 0);
    app.click(cx, "confirm-yes");
    rig.wait(cx, |_| {
        rig.count(|r| {
            *r == Request::Freeze {
                enabled: Some(true),
            }
        }) == 1
    });
    rig.run(cx, 500);
    // The reply to a Freeze carries no text; the toast names the new state.
    assert!(app.shows(cx, strings::FREEZE_ON()));

    rig.wait(cx, |_| {
        let on = rig.scenario.lock().map(|s| s.freeze).unwrap_or(false);
        on && app.machine.state().snapshot().freeze_enabled == Some(true)
    });
    app.click(cx, "freeze");
    assert!(!app.shows(cx, strings::CONFIRM_FREEZE()));
    rig.wait(cx, |_| {
        rig.count(|r| {
            *r == Request::Freeze {
                enabled: Some(false),
            }
        }) == 1
    });
    rig.run(cx, 500);
    assert!(app.shows(cx, strings::FREEZE_OFF()));
}

#[gpui_kit::test]
fn stop_on_gone_job_shows_error_toast(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario {
        waiting: vec![entry(8, "tsc", None), entry(9, "vitest", None)],
        stop_error: Some("no such job".to_string()),
        ..Scenario::default()
    });
    let app = select(cx, &rig, "row-q:8", "q:8");
    let rows_before = app.machine.state().model().rows().to_vec();
    app.click(cx, "stop");
    rig.wait(cx, |cx| app.shows(cx, "no such job"));
    rig.run(cx, 500);
    let rows_after = app.machine.state().model().rows().to_vec();
    assert_eq!(
        rows_before.iter().map(|r| &r.id).collect::<Vec<_>>(),
        rows_after.iter().map(|r| &r.id).collect::<Vec<_>>()
    );
    app.click(cx, "shell-back");
    assert!(app.has_id(cx, "row-q:9"));
}

#[gpui_kit::test]
fn toast_goes_away_after_four_seconds(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario {
        waiting: vec![entry(8, "tsc", None)],
        ..Scenario::default()
    });
    let app = select(cx, &rig, "row-q:8", "q:8");
    app.click(cx, "allow");
    rig.wait(cx, |cx| app.shows(cx, "allowed"));
    cx.executor().advance_clock(Duration::from_millis(3_900));
    cx.run_until_parked();
    assert!(app.shows(cx, "allowed"));
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert!(!app.shows(cx, "allowed"));
}

#[gpui_kit::test]
fn banner_when_breatherd_down_and_cleared_on_reconnect(cx: &mut TestAppContext) {
    let mut rig = Rig::new(Scenario::default());
    rig.fake.stop();
    let app = open(cx, &rig);
    rig.run(cx, 200);
    assert!(app.has_id(cx, "breatherd-banner"));

    rig.fake.restart();
    rig.wait(cx, |cx| !app.has_id(cx, "breatherd-banner"));
    assert!(app.has_id(cx, "freeze"));
}

#[gpui_kit::test]
fn job_page_requests_history_once(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario {
        running: vec![entry(7, "build", Some(NOW - 5_000))],
        jobs: vec![running_job(4242, 7)],
        runs: vec![finished("build", NOW - 60_000)],
        ..Scenario::default()
    });
    let app = select(cx, &rig, "row-q:7", "q:7");
    rig.wait(cx, |_| {
        rig.count(|r| matches!(r, Request::Runs { .. })) == 1
    });
    // Several polls and frames later it was still asked for once.
    rig.run(cx, 5_000);
    for _ in 0..3 {
        app.render(cx);
    }
    assert_eq!(rig.count(|r| matches!(r, Request::Runs { .. })), 1);
    assert!(app.shows(cx, "5 s, 1.0 GB"));
}

fn runs_asked(rig: &Rig) -> usize {
    rig.count(|r| matches!(r, Request::Runs { .. }))
}

#[gpui_kit::test]
fn a_failed_history_is_quiet_and_asked_again_later(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario {
        running: vec![entry(7, "build", Some(NOW - 5_000))],
        jobs: vec![running_job(4242, 7)],
        runs: vec![finished("build", NOW - 60_000)],
        runs_error: Some("busy".to_string()),
        ..Scenario::default()
    });
    let app = select(cx, &rig, "row-q:7", "q:7");
    rig.wait(cx, |_| runs_asked(&rig) == 1);
    rig.run(cx, 500);
    // Only viewed, never asked for by a click: no toast.
    assert!(!app.shows(cx, "busy"));
    assert!(app.machine.state().toast().is_none());

    if let Ok(mut s) = rig.scenario.lock() {
        s.runs_error = None;
    }
    rig.wait(cx, |cx| app.shows(cx, "5 s, 1.0 GB"));
    assert_eq!(runs_asked(&rig), 2);
}

#[gpui_kit::test]
fn history_is_asked_again_after_a_reconnect(cx: &mut TestAppContext) {
    let mut rig = Rig::new(Scenario {
        running: vec![entry(7, "build", Some(NOW - 5_000))],
        jobs: vec![running_job(4242, 7)],
        runs: vec![finished("build", NOW - 60_000)],
        ..Scenario::default()
    });
    let app = select(cx, &rig, "row-q:7", "q:7");
    rig.wait(cx, |_| runs_asked(&rig) == 1);
    rig.fake.stop();
    rig.wait(cx, |cx| app.has_id(cx, "breatherd-banner"));
    rig.run(cx, 3_000);
    // Nothing is asked of a daemon that is down.
    assert_eq!(runs_asked(&rig), 1);
    rig.fake.restart();
    rig.wait(cx, |cx| {
        !app.has_id(cx, "breatherd-banner") && runs_asked(&rig) == 2
    });
}

#[gpui_kit::test]
fn a_dead_worker_shows_disconnected_not_stale_live_data(cx: &mut TestAppContext) {
    use crate::machine::source::{Event, Link, Snapshot};
    use crate::menubar::{DotColor, menu_model};

    let clock = Arc::new(ManualClock::new(NOW));
    let (action_tx, _actions) = std::sync::mpsc::channel();
    let (event_tx, event_rx) = futures::channel::mpsc::unbounded();
    let module = cx.update(|cx| MachineModule::attach(action_tx, event_rx, clock, cx));
    let machine = module.machine().clone();
    let live = Snapshot {
        samples: vec![sample(NOW)].into(),
        jobs: Vec::new(),
        queue: breather_proto::QueueView::default(),
        recent: Vec::new(),
        costs: Vec::new(),
        freeze_enabled: Some(false),
        link: Link::Connected,
    };
    event_tx
        .unbounded_send(Event::Snapshot(live))
        .expect("the app listens");
    cx.run_until_parked();
    assert_eq!(menu_model(machine.state().model()).dot, DotColor::Green);

    // The worker thread ends (an exit or a panic drops its sender).
    drop(event_tx);
    cx.run_until_parked();
    let state = machine.state();
    assert_eq!(
        state.snapshot().link,
        Link::Disconnected {
            last_ok_ms: Some(NOW),
            retry_in: Duration::ZERO,
        }
    );
    assert_eq!(state.snapshot().samples.len(), 1, "last good data is kept");
    assert_eq!(menu_model(state.model()).dot, DotColor::Grey);
}

#[gpui_kit::test]
fn a_snapshot_reaches_the_state_without_copies(cx: &mut TestAppContext) {
    use crate::machine::source::{Event, Link, Snapshot};

    let clock = Arc::new(ManualClock::new(NOW));
    let (action_tx, _actions) = std::sync::mpsc::channel();
    let (event_tx, event_rx) = futures::channel::mpsc::unbounded();
    let module = cx.update(|cx| MachineModule::attach(action_tx, event_rx, clock, cx));
    let machine = module.machine().clone();
    let live = Snapshot {
        samples: vec![sample(NOW)].into(),
        jobs: Vec::new(),
        queue: breather_proto::QueueView::default(),
        recent: Vec::new(),
        costs: Vec::new(),
        freeze_enabled: Some(false),
        link: Link::Connected,
    };
    let samples = live.samples.clone();
    event_tx
        .unbounded_send(Event::Snapshot(live))
        .expect("the app listens");
    cx.run_until_parked();
    let state = machine.state();
    assert!(Arc::ptr_eq(&state.snapshot().samples, &samples));
    // The notifier holds this same model rather than a clone of it.
    assert!(std::ptr::eq(&*state.shared_model(), state.model()));
}

#[gpui_kit::test]
fn a_hidden_window_is_not_redrawn_but_the_state_moves(cx: &mut TestAppContext) {
    use std::cell::Cell;
    use std::rc::Rc;

    let rig = Rig::new(Scenario::default());
    let app = open(cx, &rig);
    rig.wait(cx, |_| app.machine.state().model().connected());
    let (redraws, pulses) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    let (r, p) = (redraws.clone(), pulses.clone());
    cx.update(|cx| {
        cx.observe(&app.shell, move |_, _| r.set(r.get() + 1))
            .detach();
        app.machine
            .observe(cx, move |_, _| p.set(p.get() + 1))
            .detach();
    });

    cx.simulate_window_visibility_change(app.window.into(), gpui_kit::WindowVisibility::Hidden);
    rig.run(cx, 3_000);
    assert_eq!(redraws.get(), 0);
    // The menubar and notifications still see every snapshot.
    assert!(pulses.get() >= 2, "{}", pulses.get());

    cx.simulate_window_visibility_change(app.window.into(), gpui_kit::WindowVisibility::Visible);
    cx.run_until_parked();
    assert_eq!(redraws.get(), 1);
    rig.run(cx, 1_000);
    assert!(redraws.get() >= 2);
}

#[gpui_kit::test]
fn recent_selection_follows_its_run_when_a_new_one_arrives(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario {
        recent: vec![finished("tsc", NOW - 60_000)],
        ..Scenario::default()
    });
    let app = select(cx, &rig, "row-r:0", "r:0");

    if let Ok(mut s) = rig.scenario.lock() {
        s.recent.insert(0, finished("vitest", NOW - 1_000));
    }
    // The page follows its run to the new key; rows are only listed on the overview.
    rig.wait(cx, |cx| app.selected(cx).as_deref() == Some("r:1"));
    rig.run(cx, 100);
    assert_eq!(app.selected(cx).as_deref(), Some("r:1"));
    assert!(app.shows(cx, "tsc"));
}

#[gpui_kit::test]
fn stop_on_frozen_job_asks_and_resume_acts_at_once(cx: &mut TestAppContext) {
    let mut job = running_job(4242, 7);
    job.frozen = true;
    let rig = Rig::new(Scenario {
        running: vec![entry(7, "build", Some(NOW - 5_000))],
        jobs: vec![job],
        ..Scenario::default()
    });
    let app = select(cx, &rig, "row-q:7", "q:7");
    app.click(cx, "stop");
    assert!(app.shows(cx, strings::CONFIRM_STOP()));
    rig.run(cx, 500);
    assert_eq!(rig.count(|r| matches!(r, Request::Stop { .. })), 0);
    app.click(cx, "confirm-no");
    assert!(!app.shows(cx, strings::CONFIRM_STOP()));

    app.click(cx, "resume");
    rig.wait(cx, |_| {
        rig.count(|r| {
            *r == Request::Resume {
                target: Some(breather_proto::JobRef::Queue(7)),
            }
        }) == 1
    });
}

#[gpui_kit::test]
fn selected_queue_job_gone_falls_back_to_overview_for_good(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario {
        waiting: vec![entry(8, "tsc", None)],
        ..Scenario::default()
    });
    let app = select(cx, &rig, "row-q:8", "q:8");
    if let Ok(mut s) = rig.scenario.lock() {
        s.waiting.clear();
    }
    rig.wait(cx, |cx| !app.has_id(cx, "row-q:8"));
    rig.run(cx, 3_000);
    assert_eq!(app.selected(cx).as_deref(), Some("overview"));

    // The same key coming back must not pull the selection back to it.
    if let Ok(mut s) = rig.scenario.lock() {
        s.waiting = vec![entry(8, "tsc", None)];
    }
    rig.wait(cx, |cx| app.has_id(cx, "row-q:8"));
    rig.run(cx, 500);
    assert_eq!(app.selected(cx).as_deref(), Some("overview"));
}

impl App {
    /// Opens the palette, types `query` and runs the best match.
    fn palette(&self, cx: &mut TestAppContext, query: &str) {
        cx.update_window(self.window.into(), |_, w, cx| {
            w.press("cmd-k", cx);
            w.input(query, cx);
            w.press("enter", cx);
        })
        .expect("window is open");
        cx.run_until_parked();
        self.render(cx);
    }
}

fn two_jobs() -> Rig {
    Rig::new(Scenario {
        running: vec![entry(7, "build", Some(NOW - 5_000))],
        waiting: vec![entry(8, "tsc", None)],
        jobs: vec![running_job(4242, 7)],
        ..Scenario::default()
    })
}

/// Waits until the rows and the freeze state have arrived.
fn ready(cx: &mut TestAppContext, rig: &Rig, app: &App) {
    rig.wait(cx, |cx| {
        app.has_id(cx, "row-q:8") && app.machine.state().snapshot().freeze_enabled.is_some()
    });
}

#[gpui_kit::test]
fn commands_list_stop_allow_and_freeze(cx: &mut TestAppContext) {
    let rig = two_jobs();
    let app = open(cx, &rig);
    ready(cx, &rig, &app);
    let mut pairs: Vec<(String, String)> = commands(&app.machine)
        .into_iter()
        .map(|c| (c.label, c.alias))
        .collect();
    pairs.sort();
    let mut want: Vec<(String, String)> = [
        ("Turn freeze on", "freeze"),
        ("Allow tsc #8", "allow tsc 8"),
        ("Stop build #7", "stop build 7"),
        ("Stop tsc #8", "stop tsc 8"),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    want.sort();
    assert_eq!(pairs, want);
}

#[gpui_kit::test]
fn palette_stop_on_running_job_opens_its_page_and_asks(cx: &mut TestAppContext) {
    let rig = two_jobs();
    let app = open(cx, &rig);
    ready(cx, &rig, &app);
    app.palette(cx, "stop build 7");
    assert_eq!(app.selected(cx).as_deref(), Some("q:7"));
    assert!(app.shows(cx, strings::CONFIRM_STOP()));
    rig.run(cx, 500);
    assert_eq!(rig.count(|r| matches!(r, Request::Stop { .. })), 0);

    app.click(cx, "confirm-yes");
    rig.wait(cx, |_| {
        rig.count(|r| matches!(r, Request::Stop { .. })) == 1
    });
}

#[gpui_kit::test]
fn palette_stop_waiting_and_allow_act_at_once(cx: &mut TestAppContext) {
    let rig = two_jobs();
    let app = open(cx, &rig);
    ready(cx, &rig, &app);
    app.palette(cx, "allow tsc 8");
    rig.wait(cx, |_| rig.count(|r| *r == Request::Allow { id: 8 }) == 1);
    app.palette(cx, "stop tsc 8");
    rig.wait(cx, |_| {
        rig.count(|r| {
            *r == Request::Stop {
                target: breather_proto::JobRef::Queue(8),
            }
        }) == 1
    });
    assert!(!app.shows(cx, strings::CONFIRM_STOP()));
}

#[gpui_kit::test]
fn palette_freeze_asks_to_turn_on_and_acts_at_once_to_turn_off(cx: &mut TestAppContext) {
    let rig = two_jobs();
    let app = open(cx, &rig);
    ready(cx, &rig, &app);
    app.palette(cx, "freeze");
    assert_eq!(app.selected(cx).as_deref(), Some("overview"));
    assert!(app.shows(cx, strings::CONFIRM_FREEZE()));
    rig.run(cx, 500);
    assert_eq!(
        rig.count(|r| matches!(r, Request::Freeze { enabled: Some(_) })),
        0
    );
    app.click(cx, "confirm-yes");
    rig.wait(cx, |_| {
        app.machine.state().snapshot().freeze_enabled == Some(true)
    });

    app.palette(cx, "freeze");
    assert!(!app.shows(cx, strings::CONFIRM_FREEZE()));
    rig.wait(cx, |_| {
        rig.count(|r| {
            *r == Request::Freeze {
                enabled: Some(false),
            }
        }) == 1
    });
}

#[gpui_kit::test]
fn same_kind_jobs_get_their_own_commands(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario {
        waiting: vec![entry(8, "gate", None), entry(9, "gate", None)],
        ..Scenario::default()
    });
    let app = open(cx, &rig);
    rig.wait(cx, |cx| {
        app.has_id(cx, "row-q:9") && app.machine.state().snapshot().freeze_enabled.is_some()
    });
    let cmds = commands(&app.machine);
    let labels: Vec<&str> = cmds.iter().map(|c| c.label.as_str()).collect();
    let aliases: Vec<&str> = cmds.iter().map(|c| c.alias.as_str()).collect();
    for list in [&labels, &aliases] {
        let mut sorted = list.to_vec();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), list.len(), "duplicates in {list:?}");
    }
    assert!(labels.contains(&"Stop gate #8"));
    assert!(aliases.contains(&"stop gate 9"));

    app.palette(cx, "stop gate 9");
    rig.wait(cx, |_| {
        rig.count(|r| {
            *r == Request::Stop {
                target: breather_proto::JobRef::Queue(9),
            }
        }) == 1
    });
    rig.run(cx, 500);
    assert_eq!(rig.count(|r| matches!(r, Request::Stop { .. })), 1);
}

#[gpui_kit::test]
fn stop_asks_when_the_job_started_after_the_palette_opened(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario {
        waiting: vec![entry(8, "tsc", None)],
        ..Scenario::default()
    });
    let app = open(cx, &rig);
    rig.wait(cx, |cx| {
        app.has_id(cx, "row-q:8") && app.machine.state().snapshot().freeze_enabled.is_some()
    });
    let stop = commands(&app.machine)
        .into_iter()
        .find(|c| c.label == "Stop tsc #8")
        .expect("a stop command for the waiting job");

    if let Ok(mut s) = rig.scenario.lock() {
        s.waiting.clear();
        s.running = vec![entry(8, "tsc", Some(NOW - 1_000))];
        s.jobs = vec![running_job(4243, 8)];
    }
    rig.wait(cx, |_| {
        let state = app.machine.state();
        state
            .job_info(&crate::machine::model::RowId::Queue(8))
            .is_some_and(|i| {
                i.actions.iter().any(|a| {
                    matches!(
                        a,
                        crate::machine::module::JobAction::Stop { confirm: true, .. }
                    )
                })
            })
    });
    // The palette shows the job's page before running the command.
    app.click(cx, "row-q:8");
    cx.update(|cx| (stop.run)(cx));
    cx.run_until_parked();
    assert!(app.shows(cx, strings::CONFIRM_STOP()));
    rig.run(cx, 500);
    assert_eq!(rig.count(|r| matches!(r, Request::Stop { .. })), 0);
}

#[gpui_kit::test]
fn freeze_hint_counts_frozen_jobs(cx: &mut TestAppContext) {
    let mut job = running_job(4242, 7);
    job.frozen = true;
    let rig = Rig::new(Scenario {
        running: vec![entry(7, "build", Some(NOW - 5_000))],
        jobs: vec![job],
        ..Scenario::default()
    });
    let app = open(cx, &rig);
    let hint = format!("{}, 1 {}", strings::FREEZE_HINT(), strings::FROZEN_COUNT());
    rig.wait(cx, |cx| app.shows(cx, &hint));
    assert!(app.shows(cx, strings::FREEZE()));
}

#[gpui_kit::test]
fn a_click_on_the_palette_backdrop_closes_it(cx: &mut TestAppContext) {
    let rig = two_jobs();
    let app = open(cx, &rig);
    ready(cx, &rig, &app);
    cx.update_window(app.window.into(), |_, w, cx| w.press("cmd-k", cx))
        .expect("window is open");
    cx.run_until_parked();
    assert!(cx.update(|cx| app.shell.read(cx).has_overlay()));
    app.click(cx, "palette-backdrop");
    assert!(!cx.update(|cx| app.shell.read(cx).has_overlay()));
}

// ---- charts and the zone line ------------------------------------------------------

/// An hour of 1 s samples: 6 GiB available, 9 swap-ins a second.
fn hour() -> crate::machine::source::Snapshot {
    let samples: Vec<Sample> = (0..3_600)
        .map(|i| {
            let mut s = sample(NOW - 3_600_000 + i * 1_000);
            s.mem_available = 6 << 30;
            s.swapin_rate = Some(9.0);
            s
        })
        .collect();
    crate::machine::source::Snapshot {
        samples: samples.into(),
        jobs: Vec::new(),
        queue: breather_proto::QueueView::default(),
        recent: Vec::new(),
        costs: Vec::new(),
        freeze_enabled: None,
        link: crate::machine::source::Link::Connected,
    }
}

fn hour_charts(cx: &mut TestAppContext, check: impl FnOnce(&[super::chart::Chart])) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        let snap = hour();
        let model = crate::machine::model::MachineModel::new(&snap, NOW);
        let last = snap.samples.last().expect("an hour of samples");
        let oldest = snap.samples[0].ts_ms;
        let c = crate::theme::colors(cx);
        check(&super::charts(&model, oldest, NOW, last, &c));
    });
}

#[gpui_kit::test]
fn memory_chart_plots_available_with_zone_rules(cx: &mut TestAppContext) {
    hour_charts(cx, |charts| {
        let memory = &charts[0];
        assert_eq!(memory.id, "chart-memory");
        let snap = hour();
        let model = crate::machine::model::MachineModel::new(&snap, NOW);
        let available = model.series(crate::machine::model::Metric::MemAvailable);
        assert_eq!(memory.series[0].runs, available);
        let rules: Vec<f32> = memory.rules.iter().map(|r| r.value).collect();
        assert_eq!(rules, [3.0 * super::GIB, 1.5 * super::GIB]);
    });
}

#[gpui_kit::test]
fn swapin_chart_has_red_rule_at_ten_mb_s(cx: &mut TestAppContext) {
    hour_charts(cx, |charts| {
        let swapin = charts
            .iter()
            .find(|ch| ch.id == "chart-swapin")
            .expect("a swap-in chart");
        assert_eq!(swapin.title, strings::CHART_SWAPIN());
        let rules: Vec<f32> = swapin.rules.iter().map(|r| r.value).collect();
        assert_eq!(rules, [10.0]);
        assert_eq!(swapin.rules[0].label, strings::RULE_RED());
        let detail = swapin.rules[0].detail.as_ref().map(|d| d.to_string());
        assert_eq!(detail.as_deref(), Some("10 MB/s"));
        assert_eq!(swapin.frame.hi, 20.0);
        // 9 pages/s of 16 KiB pages, in MiB/s.
        let first = swapin.series[0].runs[0][0].1;
        assert!((first - 9.0 * 16_384.0 / 1_048_576.0).abs() < 1e-6);
    });
}

#[test]
fn zone_line_names_the_reason() {
    use breather_proto::ZoneReason;
    let mut red = sample(NOW);
    red.zone = Zone::Red;
    red.zone_reasons = vec![ZoneReason::Swapins, ZoneReason::AvailableRed];
    let note = super::zone_note(&red);
    assert!(note.starts_with(strings::REASON_SWAPINS()), "{note}");
    assert!(note.contains(strings::ZONE_NOTE_RED()), "{note}");
    assert!(!note.contains(strings::REASON_AVAILABLE_RED()), "{note}");
    assert!(!note.contains(strings::PRESSURE()), "{note}");

    let mut yellow = sample(NOW);
    yellow.zone = Zone::Yellow;
    yellow.zone_reasons = vec![ZoneReason::AvailableYellow];
    let note = super::zone_note(&yellow);
    assert!(
        note.starts_with(strings::REASON_AVAILABLE_YELLOW()),
        "{note}"
    );
    assert!(!note.contains(strings::PRESSURE()), "{note}");

    let green = sample(NOW);
    let note = super::zone_note(&green);
    assert_eq!(
        note,
        format!("{} {}", strings::PRESSURE(), strings::PRESSURE_NORMAL())
    );
}

#[test]
fn zone_line_skips_reasons_it_cannot_name() {
    use breather_proto::ZoneReason;
    let mut red = sample(NOW);
    red.zone = Zone::Red;
    red.zone_reasons = vec![ZoneReason::Unknown, ZoneReason::Swapins];
    let note = super::zone_note(&red);
    assert!(note.starts_with(strings::REASON_SWAPINS()), "{note}");

    red.zone_reasons = vec![ZoneReason::Unknown];
    assert_eq!(super::zone_note(&red), strings::ZONE_NOTE_RED());
}

#[test]
fn swapin_header_leads_with_the_current_rate() {
    let mut s = sample(NOW);
    s.swap_used = 3 << 29;
    s.swapin_rate = Some(640.0);
    let tail = format!("MB/s, {} 1.5 GB", strings::IN_SWAP());
    assert_eq!(super::swapin_header(&s), ("10.0".to_string(), tail.clone()));
    s.swapin_rate = None;
    assert_eq!(super::swapin_header(&s), ("\u{2013}".to_string(), tail));
}

#[test]
fn memory_header_leads_with_available() {
    let mut s = sample(NOW);
    s.mem_available = 5 << 30;
    let tail = format!("GB {} / 16 GB", strings::FREE());
    assert_eq!(super::memory_header(&s), ("5.0".to_string(), tail));
}

#[gpui_kit::test]
fn the_job_cards_keep_their_places_when_empty(cx: &mut TestAppContext) {
    let rig = Rig::new(Scenario::default());
    let app = open(cx, &rig);
    // The cards come with the first sample; the freeze switch shows before it.
    rig.wait(cx, |cx| app.shows(cx, strings::SEC_QUEUE()));
    // Each card stays on the page, saying it has nothing, rather than vanishing.
    for title in [
        strings::SEC_ATTENTION(),
        strings::SEC_QUEUE(),
        strings::SEC_RECENT(),
    ] {
        assert!(app.shows(cx, title), "{title} card is missing");
    }
    // The default scenario has no jobs, so every card says so.
    for empty in [
        strings::ATTENTION_EMPTY(),
        strings::QUEUE_EMPTY(),
        strings::RECENT_EMPTY(),
    ] {
        assert!(app.shows(cx, empty), "{empty} is missing");
    }
}

#[test]
fn the_hero_band_spans_the_history_there_is() {
    // A fresh start fills the field: the span is the drawn points' own, edge to edge.
    let runs = vec![
        vec![(1_000, 1.0), (31_000, 2.0)],
        vec![(61_000, 2.0), (91_000, 3.0)],
    ];
    assert_eq!(super::band_span(&runs), Some((1_000, 91_000)));
    // Past the hour breatherd keeps, the band shows the last hour.
    let long = vec![vec![(0, 1.0), (5_000_000, 1.0)]];
    assert_eq!(super::band_span(&long), Some((1_400_000, 5_000_000)));
    assert_eq!(super::band_span(&[]), None);
}
