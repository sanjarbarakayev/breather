//! The hero's run status and result, the caches card, category pages and removals.

use std::time::Duration;

use breather_proto::storage::{
    Category, CategoryEntry, CategoryKind, REMOVE_MAX, Report, RunKind, Skip, StepKind, StepResult,
};
use breather_proto::{Request, StorageRunState, StorageVerb};
use gpui_kit::{AppContext, TestAppContext};

use super::{GB, Held, NOW, Rig, in_flight, open};
use crate::disk::model::tests::report;
use crate::disk::outcome::tests::removed;
use crate::format::{size, when};
use crate::strings::disk_actions as t;

const DAY: i64 = 86_400_000;
const MB: i64 = 1_000_000;

fn entry(name: &str, mb: u64, days: i64) -> CategoryEntry {
    CategoryEntry {
        path: format!("/Users/me/dev/{name}/node_modules"),
        label: format!("{name}/node_modules"),
        size: Some(mb * MB as u64),
        touched_ms: Some(NOW - days * DAY),
        removable: true,
        blocked: None,
    }
}

fn cat(kind: CategoryKind, gb: u64, entries: Vec<CategoryEntry>) -> Category {
    Category {
        kind,
        label: None,
        size_estimate: Some(gb * GB),
        skipped: None,
        entries,
        entries_more: 0,
    }
}

/// Six categories, Build folders the largest with two entries: the card folds two away.
fn categories(build: Vec<CategoryEntry>) -> Vec<Category> {
    vec![
        cat(CategoryKind::BuildOutput, 40, build),
        cat(CategoryKind::PnpmStore, 29, vec![]),
        cat(CategoryKind::Docker, 7, vec![]),
        cat(CategoryKind::NpmCache, 5, vec![]),
        cat(CategoryKind::LibraryCaches, 3, vec![]),
        cat(CategoryKind::StremioCache, 1, vec![]),
    ]
}

fn two_entries() -> Vec<CategoryEntry> {
    vec![entry("breather", 5_000, 30), entry("web-ui", 3_000, 20)]
}

fn step(kind: StepKind, freed: Option<i64>, skipped: Option<Skip>) -> StepResult {
    StepResult {
        kind,
        freed_measured: freed,
        detail: String::new(),
        skipped,
        paths: vec![],
        entry: None,
        units: Vec::new(),
    }
}

/// A run that finished `ago_ms` before NOW with these steps.
fn run(kind: RunKind, ago_ms: i64, steps: Vec<StepResult>) -> Report {
    let mut r = report(kind, NOW - ago_ms, vec![]);
    r.steps = steps;
    r
}

fn with(categories: Vec<Category>, newer: Vec<Report>) -> Rig {
    Rig::holding(Held {
        categories,
        newer,
        ..Rig::held()
    })
}

/// Fires the page's one-second tick.
fn tick(cx: &mut TestAppContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
}

fn removal(paths: &[&str]) -> StorageVerb {
    StorageVerb::Remove {
        kind: CategoryKind::BuildOutput,
        paths: paths.iter().map(|p| p.to_string()).collect(),
        bulk: false,
    }
}

fn bulk_removal(paths: &[&str]) -> StorageVerb {
    match removal(paths) {
        StorageVerb::Remove { kind, paths, .. } => StorageVerb::Remove {
            kind,
            paths,
            bulk: true,
        },
        other => other,
    }
}

#[gpui_kit::test]
fn the_hero_shows_a_queued_run_in_place_of_its_button(cx: &mut TestAppContext) {
    let rig = Rig::holding(Held {
        now: in_flight(
            StorageVerb::Clean,
            StorageRunState::Queued {
                position: 2,
                eta_ms: Some(180_000),
            },
        ),
        ..Rig::held()
    });
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, "Queued #2, ~3 min"));
    assert!(!app.has_id(cx, "disk-clean-now"));
    assert!(
        app.shows(cx, crate::strings::CANCEL()),
        "a queued run is cancelled"
    );
}

#[gpui_kit::test]
fn a_running_clean_ticks_each_second_and_stop_asks_breatherd(cx: &mut TestAppContext) {
    let rig = Rig::holding(Held {
        now: in_flight(
            StorageVerb::Clean,
            StorageRunState::Running {
                started_ms: NOW - 80_000,
            },
        ),
        ..Rig::held()
    });
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, "Cleaning, 1:20"));
    rig.clock.advance(Duration::from_secs(1));
    tick(cx);
    assert!(app.shows(cx, "Cleaning, 1:21"));
    assert!(app.shows(cx, crate::strings::STOP()));

    app.click(cx, "disk-run-stop");
    rig.wait(cx, |_| rig.fake.requests().contains(&Request::StorageStop));
}

#[gpui_kit::test]
fn a_finished_clean_shows_its_result_for_ten_minutes(cx: &mut TestAppContext) {
    let clean = run(
        RunKind::Clean,
        30_000,
        vec![
            step(StepKind::PnpmStorePrune, Some(300 * MB), None),
            step(StepKind::NpmCacheClean, Some(145 * MB), None),
        ],
    );
    let rig = with(vec![], vec![clean]);
    let app = open(cx, &rig);
    // Nothing here asked for it: breatherd's own clean says so.
    rig.wait(cx, |cx| app.shows(cx, "Automatic cleanup: 445 MB freed"));
    assert!(
        app.has_id(cx, "disk-clean-now"),
        "the button stays beside it"
    );

    // 9:30 after it finished the result still shows; at 10:00 it is gone.
    rig.clock.advance(Duration::from_secs(9 * 60));
    tick(cx);
    assert!(app.shows(cx, "Automatic cleanup: 445 MB freed"));
    rig.clock.advance(Duration::from_secs(30));
    tick(cx);
    assert!(!app.shows(cx, "Automatic cleanup: 445 MB freed"));
    assert!(!app.has_id(cx, "disk-result-link"));
}

#[gpui_kit::test]
fn the_result_links_to_its_run_in_the_history(cx: &mut TestAppContext) {
    let gone = run(
        RunKind::Remove,
        30_000,
        vec![removed("web-ui/node_modules", Some(1_200 * MB), None)],
    );
    let rig = with(vec![], vec![gone]);
    let app = open(cx, &rig);
    rig.wait(cx, |cx| {
        app.shows(cx, "web-ui/node_modules removed: 1.2 GB freed")
    });
    app.click(cx, "disk-result-link");
    assert!(app.shows(cx, t::LOG_TITLE()));
    assert!(app.shows(cx, "web-ui/node_modules removed"));
    assert!(app.has_id(cx, "shell-back"));
}

#[gpui_kit::test]
fn a_cache_row_opens_its_page_and_more_opens_the_card(cx: &mut TestAppContext) {
    let rig = with(categories(two_entries()), vec![]);
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.has_id(cx, "row-cat:build"));
    assert!(app.shows(cx, "+2 more"));
    assert!(!app.has_id(cx, "row-cat:stremio"));

    app.click(cx, "caches-more");
    assert!(app.has_id(cx, "row-cat:stremio"), "opened in place");
    assert!(app.has_id(cx, "row-cat:library"));
    assert!(app.shows(cx, crate::strings::SHOW_LESS()));
    app.click(cx, "caches-more");
    assert!(!app.has_id(cx, "row-cat:stremio"), "folded again");

    app.click(cx, "row-cat:build");
    assert!(app.shows(cx, t::EX_BUILD()));
    assert!(app.shows(cx, "40 GB"));
    assert!(app.shows(cx, "breather/node_modules"));
    assert!(app.has_id(cx, "shell-back"));
    app.click(cx, "shell-back");
    assert!(app.has_id(cx, "row-cat:build"));
}

#[gpui_kit::test]
fn each_cache_says_what_the_last_cleanup_did_for_it(cx: &mut TestAppContext) {
    let clean = run(
        RunKind::Clean,
        3_600_000,
        vec![
            step(StepKind::PnpmStorePrune, Some(120 * MB), None),
            step(StepKind::BuildCaches, Some(0), None),
            step(StepKind::Docker, None, Some(Skip::DockerNotRunning)),
        ],
    );
    let rig = with(categories(vec![]), vec![clean]);
    let app = open(cx, &rig);
    let at = when(NOW - 3_600_000, NOW);
    let at = at.strip_prefix("today ").unwrap_or(&at).to_string();
    rig.wait(cx, |cx| {
        app.shows(cx, &format!("{at} cleanup: 120 MB freed"))
    });
    assert!(app.shows(cx, &format!("{at} cleanup left it alone (14-day rule)")));
    assert!(app.shows(cx, &format!("{at} cleanup: Docker is not running")));
    // npm had no step in that run.
    assert!(!app.shows(cx, &format!("{at} cleanup left it alone")));
}

#[gpui_kit::test]
fn the_build_folders_line_counts_the_rust_trim_too(cx: &mut TestAppContext) {
    let clean = run(
        RunKind::Clean,
        3_600_000,
        vec![
            step(StepKind::BuildCaches, Some(0), None),
            step(StepKind::RustTrim, Some(120 * MB), None),
        ],
    );
    let rig = with(categories(vec![]), vec![clean]);
    let app = open(cx, &rig);
    let at = when(NOW - 3_600_000, NOW);
    let at = at.strip_prefix("today ").unwrap_or(&at).to_string();
    rig.wait(cx, |cx| {
        app.shows(cx, &format!("{at} cleanup: 120 MB freed"))
    });
}

/// Opens the Build folders page.
fn open_build(cx: &mut TestAppContext, rig: &Rig) -> super::App {
    let app = open(cx, rig);
    rig.wait(cx, |cx| app.has_id(cx, "row-cat:build"));
    app.click(cx, "row-cat:build");
    assert!(app.shows(cx, t::EX_BUILD()));
    app
}

#[gpui_kit::test]
fn an_entry_is_removed_only_after_its_yes(cx: &mut TestAppContext) {
    let rig = with(categories(two_entries()), vec![]);
    let app = open_build(cx, &rig);
    assert!(app.shows(cx, "untouched 20 days"));

    app.click(cx, ("entry-remove", 1usize));
    assert!(app.shows(cx, t::ENTRY_YES()));
    app.click(cx, ("entry-no", 1usize));
    assert!(!app.shows(cx, t::ENTRY_YES()));
    std::thread::sleep(Duration::from_millis(100));
    cx.run_until_parked();
    assert!(rig.runs().is_empty(), "nothing sent before the yes");

    app.click(cx, ("entry-remove", 1usize));
    app.click(cx, ("entry-yes", 1usize));
    rig.wait(cx, |_| !rig.runs().is_empty());
    assert_eq!(
        rig.runs(),
        [removal(&["/Users/me/dev/web-ui/node_modules"])]
    );
    rig.wait(cx, |cx| app.shows(cx, t::REMOVE_STARTED()));
}

#[gpui_kit::test]
fn the_bulk_confirm_states_what_it_sends_up_to_the_cap(cx: &mut TestAppContext) {
    let many: Vec<CategoryEntry> = (0..REMOVE_MAX as u64 + 20)
        .map(|i| entry(&format!("r{i:03}"), 100 + i, 30))
        .collect();
    let largest: Vec<&CategoryEntry> = many.iter().rev().take(REMOVE_MAX).collect();
    let bytes: u64 = largest.iter().filter_map(|e| e.size).sum();
    let rig = with(categories(many.clone()), vec![]);
    let app = open_build(cx, &rig);
    let label = format!(
        "Remove everything untouched 14+ days ({REMOVE_MAX}, {})",
        size(bytes)
    );
    assert!(app.shows(cx, &label));

    app.click(cx, "disk-bulk");
    let question = format!(
        "Remove {REMOVE_MAX} folders untouched 14+ days, {} in total? {} qualify: the {REMOVE_MAX} largest are taken at once.",
        size(bytes),
        REMOVE_MAX + 20
    );
    assert!(app.shows(cx, &question));
    app.click(cx, "bulk-yes");
    rig.wait(cx, |_| !rig.runs().is_empty());
    let sent = rig.runs();
    let StorageVerb::Remove { kind, paths, bulk } = &sent[0] else {
        panic!("a removal: {sent:?}");
    };
    assert!(*bulk, "the daemon re-checks the age of a bulk removal");
    assert_eq!(*kind, CategoryKind::BuildOutput);
    assert!(*bulk, "the daemon re-checks age only for a bulk removal");
    let want: Vec<String> = largest.iter().map(|e| e.path.clone()).collect();
    assert_eq!(*paths, want);
}

#[gpui_kit::test]
fn a_blocked_entry_says_why_and_offers_nothing(cx: &mut TestAppContext) {
    let mut busy = entry("busy", 4_000, 30);
    busy.blocked = Some(Skip::InUse);
    let mut tracked = entry("vendored", 2_000, 30);
    tracked.removable = false;
    tracked.blocked = Some(Skip::Tracked);
    let mut nested = entry("nested", 900, 30);
    nested.blocked = Some(Skip::NestedRepo);
    let mut open_app = entry("xcode", 800, 30);
    open_app.blocked = Some(Skip::AppRunning {
        app: "Xcode".into(),
    });
    let rig = with(
        categories(vec![
            busy,
            tracked,
            entry("old", 1_000, 30),
            nested,
            open_app,
        ]),
        vec![],
    );
    let app = open_build(cx, &rig);
    assert!(app.shows(cx, "In use, a process is running inside"));
    assert!(app.shows(cx, "Tracked by git"));
    assert!(app.shows(cx, "Another git repo or worktree lives inside"));
    assert!(app.shows(cx, "Xcode is running"));
    assert!(!app.has(cx, ("entry-remove", 3usize)));
    assert!(!app.has(cx, ("entry-remove", 4usize)));
    assert!(!app.has(cx, ("entry-remove", 0usize)));
    assert!(!app.has(cx, ("entry-remove", 1usize)));
    assert!(app.has(cx, ("entry-remove", 2usize)));
    // Only the free entry counts in bulk.
    assert!(app.shows(cx, "Remove everything untouched 14+ days (1, 1.0 GB)"));
}

#[gpui_kit::test]
fn controls_wait_while_a_removal_is_on(cx: &mut TestAppContext) {
    let rig = Rig::holding(Held {
        categories: categories(two_entries()),
        now: in_flight(
            removal(&["/Users/me/dev/breather/node_modules"]),
            StorageRunState::Running { started_ms: NOW },
        ),
        ..Rig::held()
    });
    let app = open_build(cx, &rig);
    assert!(app.shows(cx, "Removing, 0:00"));
    assert!(app.shows(cx, "Running"), "the entry being removed says so");
    assert!(!app.has(cx, ("entry-remove", 0usize)));
    assert!(!app.has(cx, ("entry-remove", 1usize)));
    assert!(app.has(cx, ("entry-remove-off", 1usize)));
    assert!(!app.has_id(cx, "disk-bulk"));

    // The disabled control does nothing.
    app.click(cx, ("entry-remove-off", 1usize));
    assert!(!app.shows(cx, t::ENTRY_YES()));
    assert!(rig.runs().is_empty());
}

#[gpui_kit::test]
fn a_removal_reads_in_the_history_with_what_it_left(cx: &mut TestAppContext) {
    let gone = run(
        RunKind::Remove,
        2 * 3_600_000,
        vec![
            removed("web-ui/node_modules", Some(1_200 * MB), None),
            removed("breather/dist", None, Some(Skip::InUse)),
            removed("ledger/dist", None, Some(Skip::Stopped)),
            removed("icons/dist", None, Some(Skip::Unreadable)),
        ],
    );
    let rig = with(vec![], vec![gone]);
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, "web-ui/node_modules removed"));
    assert!(app.shows(cx, t::REMOVE_MANUAL()));
    assert!(app.shows(cx, "breather/dist: in use, a process is running inside"));
    assert!(app.shows(cx, "ledger/dist: stopped, part of it may be gone"));
    assert!(app.shows(cx, "icons/dist: could not be read"));
    assert!(app.shows(cx, "+1.2 GB"));
}

#[gpui_kit::test]
fn the_result_wording_follows_the_recorded_origin_across_a_restart(cx: &mut TestAppContext) {
    use breather_proto::storage::RunOrigin;
    let clean = || {
        run(
            RunKind::Clean,
            30_000,
            vec![step(StepKind::PnpmStorePrune, Some(300 * MB), None)],
        )
    };
    let rig = Rig::holding(Held {
        newer: vec![clean()],
        origin: RunOrigin::Manual,
        ..Rig::held()
    });
    // A fresh app, as after a restart, knows nothing it sent: breatherd's record decides.
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, "Cleaned: 300 MB freed"));
    assert!(
        app.shows(cx, crate::strings::MANUAL()),
        "its history line too"
    );
    assert!(!app.shows(cx, "Automatic cleanup: 300 MB freed"));
    drop(app);

    let rig = Rig::holding(Held {
        newer: vec![clean()],
        origin: RunOrigin::Auto,
        ..Rig::held()
    });
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.shows(cx, "Automatic cleanup: 300 MB freed"));
}

#[gpui_kit::test]
fn the_page_ticks_only_while_it_is_in_view(cx: &mut TestAppContext) {
    let rig = Rig::holding(Held {
        now: in_flight(
            StorageVerb::Clean,
            StorageRunState::Running { started_ms: NOW },
        ),
        ..Rig::held()
    });
    let app = open(cx, &rig);
    cx.update(|cx| app.disk.set_shown(true, cx));
    rig.wait(cx, |cx| app.shows(cx, "Cleaning, 0:00"));
    assert!(app.disk.ticking());

    cx.update(|cx| app.disk.set_shown(false, cx));
    tick(cx);
    assert!(!app.disk.ticking(), "a hidden page stops ticking");
    rig.clock.advance(Duration::from_secs(5));
    cx.update(|cx| app.disk.set_shown(true, cx));
    assert!(app.disk.ticking());
    assert!(app.shows(cx, "Cleaning, 0:05"));
}

#[gpui_kit::test]
fn a_partial_list_is_bulk_removed_as_listed_and_pnpm_links_are_noted(cx: &mut TestAppContext) {
    let mut unknown = entry("unknown", 0, 30);
    unknown.size = None;
    let mut cats = categories(vec![entry("old", 2_000, 30), unknown]);
    cats[0].entries_more = 12;
    let rig = with(cats, vec![]);
    let app = open_build(cx, &rig);
    assert!(app.shows(
        cx,
        "Remove the listed folders untouched 14+ days (2, at least 2.0 GB)"
    ));
    assert!(app.shows(cx, "12 smaller folders not listed"));
    assert!(app.shows(cx, t::PNPM_LINKS()));
    app.click(cx, "disk-bulk");
    assert!(
        app.shows(
            cx,
            &crate::strings::fill(t::BULK_CONFIRM_LISTED(), "n", 2)
                .replace("{size}", "at least 2.0 GB")
        )
    );
}

/// Where `label` is drawn among the window's texts, top to bottom.
fn place(app: &super::App, cx: &mut TestAppContext, label: &str) -> usize {
    app.render(cx);
    let all = cx
        .update_window(app.window.into(), |_, w, _| super::texts(w))
        .expect("window is open");
    all.iter()
        .position(|t| t == label)
        .unwrap_or_else(|| panic!("{label} is not shown"))
}

#[gpui_kit::test]
fn the_column_titles_sort_the_list_and_bulk_ignores_it(cx: &mut TestAppContext) {
    let rig = with(
        categories(vec![
            entry("breather", 5_000, 30),
            entry("web-ui", 3_000, 60),
            entry("ledger", 1_000, 10),
        ]),
        vec![],
    );
    let app = open_build(cx, &rig);
    let order = |app: &super::App, cx: &mut TestAppContext| {
        let mut v: Vec<(usize, &str)> = ["breather", "web-ui", "ledger"]
            .iter()
            .map(|n| (place(app, cx, &format!("{n}/node_modules")), *n))
            .collect();
        v.sort();
        v.into_iter().map(|(_, n)| n).collect::<Vec<_>>()
    };
    assert_eq!(
        order(&app, cx),
        ["breather", "web-ui", "ledger"],
        "largest first"
    );
    app.click(cx, "sort-untouched");
    assert_eq!(
        order(&app, cx),
        ["web-ui", "breather", "ledger"],
        "oldest first"
    );
    app.click(cx, "sort-untouched");
    assert_eq!(order(&app, cx), ["ledger", "breather", "web-ui"]);
    app.click(cx, "sort-name");
    assert_eq!(order(&app, cx), ["breather", "ledger", "web-ui"]);

    // The bulk pick stays the largest stale entries, whatever the list shows.
    app.click(cx, "disk-bulk");
    app.click(cx, "bulk-yes");
    rig.wait(cx, |_| !rig.runs().is_empty());
    assert_eq!(
        rig.runs(),
        [bulk_removal(&[
            "/Users/me/dev/breather/node_modules",
            "/Users/me/dev/web-ui/node_modules"
        ])]
    );
}

#[gpui_kit::test]
fn show_in_finder_opens_the_parent_of_a_gone_folder_and_says_so(cx: &mut TestAppContext) {
    let mut busy = entry("busy", 4_000, 30);
    busy.blocked = Some(Skip::InUse);
    let dir = tempfile::tempdir().expect("a temp dir");
    let mut here = entry("here", 1_000, 30);
    here.path = dir.path().to_string_lossy().into_owned();
    let rig = with(categories(vec![busy, here]), vec![]);
    let app = open_build(cx, &rig);

    // A blocked entry can still be shown; its folder does not exist here.
    app.click(cx, ("entry-reveal", 0usize));
    let ran = crate::disk::reveal::ran();
    let last = ran.last().expect("a reveal ran");
    assert!(last.gone);
    assert_eq!(
        last.args[0], "-R",
        "the nearest parent is selected, never launched"
    );
    assert!(app.shows(cx, t::REVEAL_GONE()));

    app.click(cx, ("entry-reveal", 1usize));
    let ran = crate::disk::reveal::ran();
    let last = ran.last().expect("a reveal ran");
    assert!(!last.gone);
    assert_eq!(last.args, ["-R".into(), dir.path().as_os_str().to_owned()]);
}

#[gpui_kit::test]
fn a_decide_row_shows_its_worktree_in_finder(cx: &mut TestAppContext) {
    let rig = Rig::new();
    let app = open(cx, &rig);
    rig.wait(cx, |cx| app.has(cx, ("decide-reveal", 0usize)));
    app.click(cx, ("decide-reveal", 0usize));
    let ran = crate::disk::reveal::ran();
    assert!(ran.last().is_some(), "a reveal ran");
    let selected = cx.update(|cx| app.shell.read(cx).selected_row());
    assert_ne!(
        selected.as_deref(),
        Some("wt:/Users/me/dev/breather/.claude/worktrees/sad-fermat"),
        "the button does not open the row"
    );
}
