extern crate gpui_kit as gpui;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use breather_proto::storage::{Action, RunKind, Verdict};
use breather_proto::{Request, Response, StorageNow, StorageRunState, StorageVerb};
use gpui_kit::{
    AppContext, TestAppContext, Window, WindowHandle,
    base::{Root, test_support},
    px, size,
    test::TestWindowExt,
};

use crate::disk::model::Space;
use crate::disk::model::tests::{report, row};
use crate::disk::module::{DiskModule, KEEP_MS};
use crate::shell::Shell;
use crate::strings;
use crate::testing::fake_breatherd::FakeBreatherd;
use crate::testing::manual_clock::ManualClock;

const NOW: i64 = 1_765_000_000_000;
const GB: u64 = 1_000_000_000;

struct Rig {
    fake: FakeBreatherd,
    clock: Arc<ManualClock>,
    run_error: Arc<Mutex<Option<String>>>,
    /// Read at each request, so a test can change it under a running app.
    approval: Arc<Mutex<Approval>>,
}

#[derive(Default)]
struct Approval {
    approved: Vec<breather_proto::storage::Unit>,
    pending: Option<breather_proto::storage::Pending>,
    /// breatherd's answer to an approval, when it refuses one.
    refuse: Option<String>,
}

/// What the fake breatherd holds: the newest report (kind and rows, or none) and the review mark.
struct Held {
    kind: RunKind,
    rows: Option<Vec<breather_proto::storage::WorktreeRow>>,
    reviewed: bool,
    /// The storage run breatherd has queued or running.
    now: Option<StorageNow>,
    /// Categories of the newest report.
    categories: Vec<breather_proto::storage::Category>,
    /// Runs newer than the newest report, newest first: they lead the log.
    newer: Vec<breather_proto::storage::Report>,
    /// Who started the newer runs, as breatherd recorded it.
    origin: breather_proto::storage::RunOrigin,
}

impl Rig {
    fn new() -> Rig {
        Rig::with(vec![
            row("sad-fermat", Verdict::Decide, 3 * GB),
            row("old-done", Verdict::Delete, GB),
        ])
    }

    fn with(rows: Vec<breather_proto::storage::WorktreeRow>) -> Rig {
        Rig::holding(Held {
            kind: RunKind::Scan,
            rows: Some(rows),
            reviewed: false,
            now: None,
            categories: vec![],
            newer: vec![],
            origin: breather_proto::storage::RunOrigin::Auto,
        })
    }

    fn reviewed() -> Rig {
        Rig::holding(Held {
            reviewed: true,
            ..Rig::held()
        })
    }

    fn held() -> Held {
        Held {
            kind: RunKind::Scan,
            rows: Some(vec![
                row("sad-fermat", Verdict::Decide, 3 * GB),
                row("old-done", Verdict::Delete, GB),
            ]),
            reviewed: false,
            now: None,
            categories: vec![],
            newer: vec![],
            origin: breather_proto::storage::RunOrigin::Auto,
        }
    }

    fn holding(held: Held) -> Rig {
        let fake = FakeBreatherd::start();
        let run_error: Arc<Mutex<Option<String>>> = Arc::default();
        let err = run_error.clone();
        let approval: Arc<Mutex<Approval>> = Arc::default();
        let asked = approval.clone();
        fake.answer(move |req| {
            let newest = held.rows.clone().map(|rows| {
                let mut r = report(held.kind, NOW - 60_000, rows);
                r.categories = held.categories.clone();
                r
            });
            let of = breather_proto::storage::ReportSummary::of;
            let log = held
                .newer
                .iter()
                .map(|r| of(r).with_origin(held.origin))
                .chain(newest.iter().map(of))
                .collect();
            Some(match req {
                Request::StorageReport => Response::StorageReport(newest),
                Request::StorageLog { .. } => Response::StorageLog(log),
                Request::StorageAuto { .. } => Response::StorageAuto { enabled: false },
                Request::StorageReviewed {
                    reviewed: set,
                    dry_run_ms: _,
                } => {
                    let mut a = asked.lock().ok()?;
                    if *set == Some(true) {
                        if let Some(why) = a.refuse.clone() {
                            return Some(Response::Error(why));
                        }
                        a.approved = a.pending.as_ref().map(|p| p.units.clone())?;
                    }
                    Response::StorageReviewed {
                        reviewed: held.reviewed,
                        approved: a.approved.clone(),
                        pending: a.pending.clone(),
                    }
                }
                Request::StorageRun { .. } => match err.lock().ok()?.clone() {
                    Some(e) => Response::Error(e),
                    None => Response::Done("storage run started".into()),
                },
                Request::StorageNow => Response::StorageNow(held.now.clone()),
                Request::StorageStop => Response::Done("stopped".into()),
                _ => return None,
            })
        });
        Rig {
            fake,
            clock: Arc::new(ManualClock::new(NOW)),
            run_error,
            approval,
        }
    }

    fn runs(&self) -> Vec<StorageVerb> {
        self.fake
            .requests()
            .into_iter()
            .filter_map(|r| match r {
                Request::StorageRun { verb } => Some(verb),
                _ => None,
            })
            .collect()
    }

    fn polls(&self) -> usize {
        self.fake
            .requests()
            .iter()
            .filter(|r| matches!(r, Request::StorageLog { .. }))
            .count()
    }

    /// Lets the worker thread answer, then the app apply its events.
    fn wait(&self, cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
        // Returns as soon as `done`; the deadline only bounds a real hang.
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("condition not reached");
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.clock.close();
    }
}

struct App {
    window: WindowHandle<Root>,
    shell: gpui_kit::Entity<Shell>,
    disk: crate::disk::module::Disk,
}

fn open(cx: &mut TestAppContext, rig: &Rig) -> App {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::shell::init(cx);
    });
    let sock = rig.fake.path().to_path_buf();
    let clock = rig.clock.clone();
    let space = Box::new(|| {
        Some(Space {
            free: 46 * GB,
            total: 460 * GB,
        })
    });
    let module = cx.update(|cx| DiskModule::start_with(sock, clock, space, cx));
    let disk = module.disk().clone();
    let mut shell = None;
    let window = cx.open_window(size(px(1200.0), px(800.0)), |window, cx| {
        let s = cx.new(|_| Shell::new(vec![Box::new(module)]));
        shell = Some(s.clone());
        Root::new(s, window, cx)
    });
    let shell = shell.expect("the window ran its builder");
    let app = App {
        window,
        shell,
        disk,
    };
    app.render(cx);
    app
}

impl App {
    fn render(&self, cx: &mut TestAppContext) {
        cx.update_window(self.window.into(), |_, w, cx| w.render_frame(cx))
            .expect("window is open");
    }

    fn click(&self, cx: &mut TestAppContext, id: impl Into<gpui_kit::ElementId>) {
        let id = id.into();
        cx.update_window(self.window.into(), |_, w, cx| w.click(id, cx))
            .expect("window is open");
        cx.run_until_parked();
        self.render(cx);
    }

    fn has_id(&self, cx: &mut TestAppContext, id: &str) -> bool {
        self.has(cx, id.to_string())
    }

    fn has(&self, cx: &mut TestAppContext, id: impl Into<gpui_kit::ElementId>) -> bool {
        self.render(cx);
        let id = id.into();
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
}

fn texts(window: &Window) -> Vec<String> {
    test_support::texts(window)
        .iter()
        .map(|t| t.text().to_string())
        .collect()
}

const ITEM: &str = "/Users/me/dev/breather/.claude/worktrees/sad-fermat";

/// Opens the app on the worktree page of `sad-fermat`.
fn open_item(cx: &mut TestAppContext, rig: &Rig) -> App {
    let app = open(cx, rig);
    let row = format!("row-wt:{ITEM}");
    rig.wait(cx, |cx| app.has_id(cx, &row));
    app.click(cx, row.clone());
    assert!(app.has_id(cx, "disk-delete"));
    app
}

fn act(action: Action) -> StorageVerb {
    StorageVerb::Act {
        path: ITEM.to_string(),
        action,
    }
}

#[gpui_kit::test]
fn delete_asks_then_sends_act(cx: &mut TestAppContext) {
    let rig = Rig::new();
    let app = open_item(cx, &rig);
    app.click(cx, "disk-delete");
    assert!(app.shows(cx, strings::CONFIRM_DELETE()));
    std::thread::sleep(Duration::from_millis(100));
    cx.run_until_parked();
    assert!(rig.runs().is_empty(), "nothing sent before the yes");

    let polls = rig.polls();
    app.click(cx, "confirm-yes");
    rig.wait(cx, |_| !rig.runs().is_empty());
    assert_eq!(rig.runs(), [act(Action::Delete)]);
    rig.wait(cx, |_| rig.polls() > polls);
    assert!(!app.shows(cx, strings::CONFIRM_DELETE()));
    rig.wait(cx, |cx| app.shows(cx, strings::DELETE_STARTED()));
}

#[gpui_kit::test]
fn lighten_sends_act_at_once(cx: &mut TestAppContext) {
    let rig = Rig::new();
    let app = open_item(cx, &rig);
    app.click(cx, "disk-lighten");
    rig.wait(cx, |_| !rig.runs().is_empty());
    assert_eq!(rig.runs(), [act(Action::Lighten)]);
    assert!(!app.shows(cx, strings::CONFIRM_DELETE()));
}

#[gpui_kit::test]
fn keep_snoozes_for_30_days(cx: &mut TestAppContext) {
    let rig = Rig::new();
    let app = open_item(cx, &rig);
    app.click(cx, "disk-keep");
    rig.wait(cx, |_| !rig.runs().is_empty());
    assert_eq!(
        rig.runs(),
        [act(Action::Keep {
            until_ms: NOW + KEEP_MS
        })]
    );
}

#[gpui_kit::test]
fn reviewed_clean_now_asks_then_sends_clean(cx: &mut TestAppContext) {
    let rig = Rig::reviewed();
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, strings::CLEAN_NOW()));
    app.click(cx, "disk-clean-now");
    assert!(app.shows(cx, strings::CONFIRM_CLEAN()));
    std::thread::sleep(Duration::from_millis(100));
    cx.run_until_parked();
    assert!(rig.runs().is_empty(), "nothing sent before the yes");

    app.click(cx, "confirm-clean-yes");
    rig.wait(cx, |_| !rig.runs().is_empty());
    assert_eq!(rig.runs(), [StorageVerb::Clean]);
    assert!(!app.shows(cx, strings::CONFIRM_CLEAN()));
    rig.wait(cx, |cx| app.shows(cx, strings::CLEAN_STARTED()));
}

#[gpui_kit::test]
fn before_a_review_the_button_runs_a_dry_run(cx: &mut TestAppContext) {
    let rig = Rig::new();
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, strings::REVIEW_RUN()));
    assert!(!app.shows(cx, strings::CLEAN_NOW()));
    app.click(cx, "disk-clean-now");
    rig.wait(cx, |_| !rig.runs().is_empty());
    assert_eq!(rig.runs(), [StorageVerb::DryRun]);
    rig.wait(cx, |cx| app.shows(cx, strings::REVIEW_STARTED()));
}

#[gpui_kit::test]
fn overview_says_when_automatic_cleaning_is_off(cx: &mut TestAppContext) {
    let rig = Rig::new();
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, strings::AUTO_OFF()));
    assert!(!app.shows(cx, strings::NEXT_CLEAN()));
    // Running by hand still works.
    app.click(cx, "disk-clean-now");
    rig.wait(cx, |_| rig.runs() == [StorageVerb::DryRun]);
}

#[gpui_kit::test]
fn no_report_yet_says_so(cx: &mut TestAppContext) {
    let rig = Rig::holding(Held {
        rows: None,
        ..Rig::held()
    });
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, strings::NO_REPORT()));
    assert!(!app.shows(cx, strings::HISTORY_EMPTY()));
}

#[gpui_kit::test]
fn a_dry_run_shows_what_a_clean_would_remove(cx: &mut TestAppContext) {
    let mut gone = row("old-done", Verdict::Delete, GB);
    gone.outcome = Some(breather_proto::storage::Outcome::WouldRemove);
    let rig = Rig::holding(Held {
        kind: RunKind::DryRun,
        rows: Some(vec![gone]),
        ..Rig::held()
    });
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, strings::WOULD_REMOVE_TITLE()));
    assert!(app.shows(cx, "old-done"));
}

#[gpui_kit::test]
fn a_run_in_progress_shows_a_toast(cx: &mut TestAppContext) {
    let rig = Rig::new();
    *rig.run_error.lock().expect("lock") =
        Some("a storage run is already queued or running".into());
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, "46 GB"));
    app.click(cx, "disk-clean-now");
    rig.wait(cx, |cx| app.shows(cx, strings::RUN_BUSY()));
}

#[gpui_kit::test]
fn a_hidden_item_is_picked_from_the_more_page_and_the_list_folds_again(cx: &mut TestAppContext) {
    let rows = (0..6u64)
        .map(|i| row(&format!("w{i}"), Verdict::Decide, (10 - i) * GB))
        .collect();
    let rig = Rig::with(rows);
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.has_id(cx, "row-more"));
    app.click(cx, "row-more");
    assert!(app.shows(cx, strings::MORE_PAGE()));

    let fifth = "/Users/me/dev/breather/.claude/worktrees/w4";
    let fifth_row = format!("row-wt:{fifth}");
    assert!(!app.has_id(cx, &fifth_row), "hidden before the pick");
    app.click(cx, ("disk-more", 0usize));
    let selected = cx.update(|cx| app.shell.read(cx).selected_row());
    assert_eq!(selected.as_deref(), Some(format!("wt:{fifth}").as_str()));
    assert!(app.has_id(cx, "disk-delete"), "the worktree page is shown");

    // Rows are cards on the overview; going back there leaves the picked row, so the full
    // list folds again.
    app.click(cx, "shell-back");
    assert!(!app.has_id(cx, &fifth_row), "folded again");
    assert!(app.shows(cx, "+2 more"));
}

fn in_flight(verb: StorageVerb, state: StorageRunState) -> Option<StorageNow> {
    Some(StorageNow {
        verb,
        since_ms: NOW - 1_000,
        queue_id: Some(7),
        state,
    })
}

#[gpui_kit::test]
fn an_act_in_flight_shows_on_its_row_and_page_and_can_be_cancelled(cx: &mut TestAppContext) {
    let rig = Rig::holding(Held {
        now: in_flight(
            act(Action::Delete),
            StorageRunState::Queued {
                position: 2,
                eta_ms: Some(300_000),
            },
        ),
        ..Rig::held()
    });
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, "#2 in the queue, ~5 min"));
    let row = format!("row-wt:{ITEM}");
    app.click(cx, row);
    assert!(app.shows(cx, "#2 in the queue, ~5 min"));
    assert!(
        !app.has_id(cx, "disk-delete"),
        "no second action while one waits"
    );

    app.click(cx, "disk-run-stop");
    rig.wait(cx, |_| rig.fake.requests().contains(&Request::StorageStop));
    rig.wait(cx, |cx| app.shows(cx, strings::RUN_STOPPED()));
    // breatherd picks the run itself: an id seen before a restart is never sent.
    assert!(
        !rig.fake
            .requests()
            .iter()
            .any(|r| matches!(r, Request::Stop { .. }))
    );
}

#[gpui_kit::test]
fn a_running_delete_says_it_writes_the_archive(cx: &mut TestAppContext) {
    let rig = Rig::holding(Held {
        now: in_flight(
            act(Action::Delete),
            StorageRunState::Running { started_ms: NOW },
        ),
        ..Rig::held()
    });
    let app = open(cx, &rig);
    let row = format!("row-wt:{ITEM}");
    rig.wait(cx, |cx| app.has_id(cx, &row));
    app.click(cx, row);
    rig.wait(cx, |cx| app.shows(cx, strings::RUN_ARCHIVING()));
    assert!(app.shows(cx, strings::STOP()));
}

#[gpui_kit::test]
fn a_clean_in_flight_shows_on_the_overview(cx: &mut TestAppContext) {
    let rig = Rig::holding(Held {
        now: in_flight(
            StorageVerb::Clean,
            StorageRunState::Running { started_ms: NOW },
        ),
        ..Rig::held()
    });
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, "Cleaning, 0:00"));
    assert!(app.has_id(cx, "disk-run-stop"));
    assert!(app.has_id(cx, "disk-run-bar"));
    assert!(
        !app.has_id(cx, "disk-clean-now"),
        "the status takes the button's place"
    );
}

#[gpui_kit::test]
fn the_busy_toast_names_the_run_in_the_way(cx: &mut TestAppContext) {
    let rig = Rig::holding(Held {
        now: in_flight(
            StorageVerb::Scan,
            StorageRunState::Queued {
                position: 1,
                eta_ms: None,
            },
        ),
        ..Rig::held()
    });
    *rig.run_error.lock().expect("lock") =
        Some("a storage run is already queued or running".into());
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, "Queued #1"));
    // The hero shows the run instead of the button; the palette's command still asks.
    cx.update(|cx| app.disk.clean_now(cx));
    rig.wait(cx, |cx| {
        app.shows(cx, "Waiting for scan to finish: #1 in the queue")
    });
}

#[gpui_kit::test]
fn an_act_in_flight_also_shows_on_the_overview(cx: &mut TestAppContext) {
    let rig = Rig::holding(Held {
        now: in_flight(
            act(Action::Delete),
            StorageRunState::Queued {
                position: 2,
                eta_ms: Some(300_000),
            },
        ),
        ..Rig::held()
    });
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, "Queued #2, ~5 min"));
    assert!(app.shows(cx, "Deleting sad-fermat"));
    assert!(app.has_id(cx, "disk-run-stop"));
}

mod actions;
mod approval;
