//! Storage reports for the Disk screenshots: the prototype's numbers on today's clock.

use breather_proto::storage::{
    Category, CategoryEntry, CategoryKind, Kind, Outcome, Pending, Reason, Report, RunKind, Skip,
    StepKind, StepResult, Unit, Verdict, WorktreeRow,
};
use breather_proto::{StorageNow, StorageRunState, StorageVerb};

const GB: u64 = 1_000_000_000;
const DAY: i64 = 86_400_000;
pub const HOME: &str = "/Users/dev";

struct Item {
    name: &'static str,
    repo: &'static str,
    gb: f64,
    days: i64,
    reasons: Vec<Reason>,
    title: Option<&'static str>,
}

fn files(names: &[&str]) -> Reason {
    Reason::LocalFiles {
        names: names.iter().map(|n| n.to_string()).collect(),
        more: 0,
    }
}

fn wt(it: &Item, now: i64) -> WorktreeRow {
    WorktreeRow {
        path: format!("{HOME}/dev/{}/.claude/worktrees/{}", it.repo, it.name),
        repo: format!("{HOME}/dev/{}", it.repo),
        kind: Kind::Agent,
        branch: None,
        head: "4f1c".repeat(10),
        verdict: Verdict::Decide,
        reasons: it.reasons.clone(),
        size_estimate: (it.gb * GB as f64) as u64,
        last_active_ms: Some(now - it.days * DAY - 3_600_000),
        session_titles: it.title.map(str::to_string).into_iter().collect(),
        snoozed_until_ms: None,
        outcome: None,
    }
}

fn decide_rows(now: i64) -> Vec<WorktreeRow> {
    let mut items = vec![
        Item {
            name: "sad-fermat-a19705",
            repo: "breather",
            gb: 2.9,
            days: 49,
            reasons: vec![files(&[".e2e-server", ".env.local"])],
            title: Some("Add retries to the upload worker"),
        },
        Item {
            name: "wizardly-payne-d23f9f",
            repo: "breather",
            gb: 2.2,
            days: 47,
            reasons: vec![files(&[".e2e-server", "e2e/.auth"])],
            title: Some("Fix the flaky login test"),
        },
        Item {
            name: "sharp-agnesi-d3bdb1",
            repo: "web-app",
            gb: 1.5,
            days: 29,
            reasons: vec![files(&["data", ".data"])],
            title: Some("Paginate the orders table"),
        },
        Item {
            name: "landing-page",
            repo: "web-app",
            gb: 1.4,
            days: 37,
            reasons: vec![Reason::Uncommitted { files: 6 }, files(&["data", ".data"])],
            title: None,
        },
    ];
    for i in 0..39 {
        items.push(Item {
            name: [
                "eager-hopper",
                "calm-lovelace",
                "brave-turing",
                "quiet-noether",
            ][i % 4],
            repo: if i % 3 == 0 { "web-app" } else { "breather" },
            gb: 1.3 - i as f64 * 0.02,
            days: 20 + i as i64,
            reasons: vec![Reason::Unmerged {
                commits: 2,
                on_remote: true,
            }],
            title: None,
        });
    }
    items
        .iter()
        .enumerate()
        .map(|(i, it)| {
            let mut row = wt(it, now);
            if i >= 4 {
                row.path = format!("{}-{i:02}", row.path);
            }
            row
        })
        .collect()
}

fn cat(kind: CategoryKind, label: Option<&str>, gb: f64) -> Category {
    Category {
        kind,
        label: label.map(str::to_string),
        size_estimate: Some((gb * GB as f64) as u64),
        skipped: None,
        entries: vec![],
        entries_more: 0,
    }
}

/// `(repo, folder, GB, days untouched)`; `in_use` and `tracked` say why one cannot go.
fn build_entries(now: i64) -> Vec<CategoryEntry> {
    let rows: [(&str, &str, f64, i64); 9] = [
        ("breather", "native/target", 14.2, 1),
        ("web-ui", "node_modules", 6.1, 41),
        ("icons", "node_modules", 4.8, 23),
        ("breather", "node_modules", 3.9, 0),
        ("crm-front", "node_modules", 3.2, 67),
        ("crm-front", ".next", 2.4, 67),
        ("ledger", "node_modules", 2.1, 19),
        ("breather-site", "dist", 0.9, 6),
        ("e-imzo-demo", "node_modules", 0.7, 112),
    ];
    rows.iter()
        .map(|(repo, dir, gb, days)| CategoryEntry {
            path: format!("{HOME}/dev/{repo}/{dir}"),
            label: format!("{repo}/{}", dir.rsplit('/').next().unwrap_or(dir)),
            size: Some((gb * GB as f64) as u64),
            touched_ms: Some(now - days * DAY - 3_600_000),
            removable: *repo != "ledger",
            blocked: match (*repo, *days) {
                (_, 0) => Some(Skip::InUse),
                ("ledger", _) => Some(Skip::Tracked),
                _ => None,
            },
        })
        .collect()
}

/// The report keeps only the largest entries; the rest are counted.
fn with_entries(mut c: Category, entries: Vec<CategoryEntry>) -> Category {
    c.entries = entries;
    c.entries_more = 6;
    c
}

/// Nine Rust build folders the cleanup would trim, none approved yet.
pub fn pending(now: i64) -> Pending {
    let dirs = [
        "gpui-playground/.claude/worktrees/a-very-long-session-worktree-name-4f1c9b/crates/very-long-application-crate-name/bindings/target",
        "breather/target",
        "breather/.claude/worktrees/sad-fermat-a19705/target",
        "breather/.claude/worktrees/wizardly-payne-d23f9f/target",
        "web-ui/desktop/src-tauri/target",
        "media-tools/.claude/worktrees/sharp-agnesi-d3bdb1/apps/desktop/src-tauri/target",
        "acme/tools/importer/target",
        "shop-front/desktop/src-tauri/target",
        "signing-demo/bridge/target",
    ];
    Pending {
        dry_run_ms: now - 20 * 60_000,
        units: dirs
            .iter()
            .zip(1u64..)
            .map(|(dir, ino)| Unit {
                path: format!("{HOME}/dev/{dir}"),
                dev: 1,
                ino,
            })
            .collect(),
    }
}

/// The clean the user just started, 80 seconds in.
pub fn running(now: i64) -> StorageNow {
    StorageNow {
        verb: StorageVerb::Clean,
        since_ms: now - 85_000,
        queue_id: Some(41),
        state: StorageRunState::Running {
            started_ms: now - 80_000,
        },
    }
}

/// The clean that finished two minutes ago: what the hero reports.
pub fn just_cleaned(now: i64) -> Report {
    Report {
        kind: RunKind::Clean,
        started_ms: now - 4 * 60_000,
        finished_ms: now - 2 * 60_000,
        free_before: Some(46 * GB),
        free_after: Some(46 * GB + 445_000_000),
        steps: vec![
            step(StepKind::PnpmStorePrune, Some(0.3)),
            step(StepKind::NpmCacheClean, Some(0.145)),
            step(StepKind::BuildCaches, Some(0.0)),
        ],
        worktrees: vec![],
        categories: vec![],
        log: vec![],
    }
}

fn step(kind: StepKind, freed: Option<f64>) -> StepResult {
    StepResult {
        kind,
        freed_measured: freed.map(|g| (g * GB as f64) as i64),
        detail: String::new(),
        skipped: None,
        paths: vec![],
        entry: None,
        units: Vec::new(),
    }
}

/// Newest first: this morning's scan, the clean before it, an older on-click delete.
pub fn log(now: i64) -> Vec<Report> {
    let at = |ago_min: i64| now - ago_min * 60_000;
    let scan = Report {
        kind: RunKind::Scan,
        started_ms: at(31),
        finished_ms: at(30),
        free_before: Some(46 * GB),
        free_after: Some(46 * GB),
        steps: vec![],
        worktrees: decide_rows(now),
        categories: vec![
            cat(
                CategoryKind::Worktrees,
                Some("/Users/dev/dev/breather"),
                61.0,
            ),
            cat(
                CategoryKind::Worktrees,
                Some("/Users/dev/dev/web-app"),
                18.0,
            ),
            cat(CategoryKind::PnpmStore, None, 29.0),
            with_entries(
                cat(CategoryKind::BuildOutput, None, 38.3),
                build_entries(now),
            ),
            cat(CategoryKind::Docker, None, 7.1),
            cat(CategoryKind::NpmCache, None, 5.1),
            cat(CategoryKind::LibraryCaches, None, 4.2),
            cat(CategoryKind::DerivedData, None, 2.6),
            cat(CategoryKind::PlaywrightBrowsers, None, 1.9),
            cat(CategoryKind::StremioCache, None, 0.8),
        ],
        log: vec![],
    };
    let removed: Vec<WorktreeRow> = (0..23)
        .map(|i| WorktreeRow {
            verdict: Verdict::Delete,
            reasons: vec![Reason::MergedClean],
            outcome: Some(Outcome::Removed {
                archive: "/archive".into(),
                freed_measured: None,
            }),
            path: format!("{HOME}/dev/breather/.claude/worktrees/gone-{i}"),
            ..decide_rows(now)[0].clone()
        })
        .collect();
    let clean = Report {
        kind: RunKind::Clean,
        started_ms: at(47),
        finished_ms: at(45),
        free_before: Some(30 * GB),
        free_after: Some(46 * GB),
        steps: vec![
            step(StepKind::PnpmStorePrune, Some(10.9)),
            step(StepKind::NpmCacheClean, Some(3.1)),
            step(StepKind::Worktrees, Some(1.7)),
            step(StepKind::BuildCaches, Some(0.0)),
            StepResult {
                skipped: Some(Skip::DockerNotRunning),
                ..step(StepKind::Docker, None)
            },
        ],
        worktrees: removed,
        categories: vec![],
        log: vec![],
    };
    let mut gone = decide_rows(now)[5].clone();
    gone.path = format!("{HOME}/dev/breather/native-target-old");
    gone.outcome = Some(Outcome::Removed {
        archive: "/archive".into(),
        freed_measured: Some(13 * GB as i64),
    });
    let act = Report {
        kind: RunKind::Act,
        started_ms: at(2 * 24 * 60 + 1),
        finished_ms: at(2 * 24 * 60),
        free_before: Some(20 * GB),
        free_after: Some(33 * GB),
        steps: vec![step(StepKind::Delete, Some(13.0))],
        worktrees: vec![gone],
        categories: vec![],
        log: vec![],
    };
    vec![scan, clean, act]
}
