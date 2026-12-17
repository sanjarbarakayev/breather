use breather_proto::storage::{
    Category, CategoryKind, Kind, Outcome, Reason, Report, RunKind, StepKind, StepResult, Verdict,
    WorktreeRow,
};

use super::{DiskModel, RowId, Space, freed_text};
use crate::module::Tone;
use crate::strings;

const NOW: i64 = 1_765_000_000_000;
const DAY: i64 = 86_400_000;
const GB: u64 = 1_000_000_000;

pub(crate) fn row(name: &str, verdict: Verdict, size: u64) -> WorktreeRow {
    WorktreeRow {
        path: format!("/Users/me/dev/breather/.claude/worktrees/{name}"),
        repo: "/Users/me/dev/breather".into(),
        kind: Kind::Agent,
        branch: None,
        head: "a".repeat(40),
        verdict,
        reasons: vec![Reason::LocalFiles {
            names: vec![".env.local".into()],
            more: 0,
        }],
        size_estimate: size,
        last_active_ms: Some(NOW - 49 * DAY),
        session_titles: vec![],
        snoozed_until_ms: None,
        outcome: None,
    }
}

pub(crate) fn report(kind: RunKind, finished_ms: i64, worktrees: Vec<WorktreeRow>) -> Report {
    Report {
        kind,
        started_ms: finished_ms - 1_000,
        finished_ms,
        free_before: Some(40 * GB),
        free_after: Some(46 * GB),
        steps: vec![],
        worktrees,
        categories: vec![],
        log: vec![],
    }
}

fn step(kind: StepKind, freed: Option<i64>) -> StepResult {
    StepResult {
        kind,
        freed_measured: freed,
        detail: String::new(),
        skipped: None,
        paths: vec![],
        entry: None,
        units: Vec::new(),
    }
}

#[test]
fn badge_counts_decide() {
    let mut snoozed = row("c", Verdict::Decide, GB);
    snoozed.snoozed_until_ms = Some(NOW + DAY);
    let mut expired = row("d", Verdict::Decide, GB);
    expired.snoozed_until_ms = Some(NOW - 1);
    let scan = report(
        RunKind::Scan,
        NOW - 1_000,
        vec![
            row("a", Verdict::Decide, GB),
            row("b", Verdict::Delete, GB),
            row("k", Verdict::Keep, GB),
            row("l", Verdict::Lighten, GB),
            snoozed,
            expired,
        ],
    );
    let m = DiskModel::of_reports(std::slice::from_ref(&scan), None, NOW);
    assert_eq!(m.badge(), Some(2), "a and the expired snooze d");
    assert_eq!(DiskModel::of_reports(&[], None, NOW).badge(), None);

    // A newer on-click act removes one and snoozes the other.
    let mut gone = row("a", Verdict::Decide, GB);
    gone.outcome = Some(Outcome::Removed {
        archive: "/x".into(),
        freed_measured: Some(1),
    });
    let mut kept = row("d", Verdict::Decide, GB);
    kept.snoozed_until_ms = Some(NOW + 30 * DAY);
    kept.outcome = Some(Outcome::Snoozed {
        until_ms: NOW + 30 * DAY,
    });
    let log = [
        report(RunKind::Act, NOW - 10, vec![kept]),
        report(RunKind::Act, NOW - 20, vec![gone]),
        scan,
    ];
    assert_eq!(DiskModel::of_reports(&log, None, NOW).badge(), None);
}

#[test]
fn top_items_by_size_then_more_row() {
    let sizes = [3, 9, 1, 7, 5, 2];
    let rows = sizes
        .iter()
        .enumerate()
        .map(|(i, s)| row(&format!("w{i}"), Verdict::Decide, s * GB))
        .collect();
    let log = [report(RunKind::Scan, NOW - 1_000, rows)];
    let space = Some(Space {
        free: 46 * GB,
        total: 460 * GB,
    });
    let m = DiskModel::of_reports(&log, space, NOW);
    let rows = m.rows(false);
    assert_eq!(rows[0].id, RowId::Overview);
    assert_eq!(rows[0].subtitle, "46 GB free");
    let titles: Vec<&str> = rows[1..5].iter().map(|r| r.title.as_str()).collect();
    assert_eq!(titles, ["w1", "w3", "w4", "w0"]);
    assert_eq!(rows[1].trailing, "9.0 GB");
    assert_eq!(rows[1].subtitle, "breather, 49 days untouched");
    assert_eq!(rows[1].tone, Tone::Warn);
    assert_eq!(rows[5].id, RowId::More);
    assert_eq!(rows[5].title, "+2 more");
    assert_eq!(rows[5].subtitle, "about 3.0 GB in total");
    assert_eq!(rows.len(), 6);

    let all = m.rows(true);
    assert_eq!(all.len(), 8, "every item, then the show-less row");
    assert_eq!(all[7].title, "Show less");
}

#[test]
fn history_uses_measured_bytes() {
    // du says 50 GB went; statvfs measured 1.7 GB and 14 GB. Only measured figures show.
    let mut removed = row("a", Verdict::Delete, 50 * GB);
    removed.outcome = Some(Outcome::Removed {
        archive: "/x".into(),
        freed_measured: Some(1_700_000_000),
    });
    let mut clean = report(RunKind::Clean, NOW - 3_600_000, vec![removed]);
    clean.steps = vec![
        step(StepKind::PnpmStorePrune, Some(10 * GB as i64)),
        step(StepKind::NpmCacheClean, Some(4 * GB as i64)),
        step(StepKind::Worktrees, Some(1_700_000_000)),
    ];
    let mut unmeasured = report(RunKind::Clean, NOW - 7_200_000, vec![]);
    unmeasured.steps = vec![step(StepKind::Docker, None)];
    let mut old = report(RunKind::Clean, NOW - 8 * DAY, vec![]);
    old.steps = vec![step(StepKind::PnpmStorePrune, Some(GB as i64))];
    let scan = report(RunKind::Scan, NOW - 60_000, vec![]);

    let m = DiskModel::of_reports(&[scan, clean, unmeasured, old], None, NOW);
    let h = m.history();
    let lines: Vec<(&str, Option<Option<i64>>)> =
        h.iter().map(|l| (l.what.as_str(), l.freed)).collect();
    assert_eq!(
        lines,
        [
            ("pnpm store prune, npm cache", Some(Some(14 * GB as i64))),
            ("1 worktree removed", Some(Some(1_700_000_000))),
            ("Docker", Some(None)),
        ]
    );
    assert_eq!(freed_text(h[0].freed), "+14 GB");
    assert_eq!(freed_text(h[2].freed), "not measured");
    let rows = m.rows(false);
    let log_rows: Vec<&str> = rows
        .iter()
        .filter(|r| matches!(r.id, RowId::Log(_)))
        .map(|r| r.trailing.as_str())
        .collect();
    assert_eq!(log_rows, ["+14 GB", "+1.7 GB", "not measured"]);
}

#[test]
fn worktree_categories_add_up_into_one() {
    let mut scan = report(RunKind::Scan, NOW - 1_000, vec![]);
    let cat = |kind, label: Option<&str>, size| Category {
        kind,
        label: label.map(str::to_string),
        size_estimate: size,
        skipped: None,
        entries: vec![],
        entries_more: 0,
    };
    scan.categories = vec![
        cat(CategoryKind::Worktrees, Some("/r/breather"), Some(70 * GB)),
        cat(CategoryKind::Worktrees, Some("/r/web-app"), Some(9 * GB)),
        cat(CategoryKind::PnpmStore, None, Some(29 * GB)),
        cat(CategoryKind::Docker, None, None),
    ];
    let m = DiskModel::of_reports(&[scan], None, NOW);
    let got: Vec<(CategoryKind, Option<u64>)> =
        m.caches().iter().map(|c| (c.kind, c.size)).collect();
    assert_eq!(
        got,
        [
            (CategoryKind::Worktrees, Some(79 * GB)),
            (CategoryKind::PnpmStore, Some(29 * GB)),
            (CategoryKind::Docker, None),
        ]
    );
}

/// breather-storage `clean_after` copies every scanned row into the Clean report (`worktrees:
/// run.rows`), acted on or not: a Clean that removed some keeps the rest on the list.
#[test]
fn clean_report_keeps_every_scanned_row() {
    let mut gone = row("gone", Verdict::Delete, GB);
    gone.outcome = Some(Outcome::Removed {
        archive: "/x".into(),
        freed_measured: Some(1),
    });
    let old_scan = report(
        RunKind::Scan,
        NOW - DAY,
        vec![row("stale", Verdict::Decide, GB)],
    );
    let clean = report(
        RunKind::Clean,
        NOW - 1_000,
        vec![
            gone,
            row("a", Verdict::Decide, GB),
            row("b", Verdict::Decide, GB),
            row("k", Verdict::Keep, GB),
        ],
    );
    let m = DiskModel::of_reports(&[clean, old_scan], None, NOW);
    assert_eq!(m.badge(), Some(2));
    let names: Vec<&str> = m.decide().iter().map(|r| r.path.as_str()).collect();
    assert!(
        names.iter().all(|p| p.ends_with("/a") || p.ends_with("/b")),
        "{names:?}"
    );
}

/// breather-storage `act` re-judges the worktree before it lightens it: lightening removes only
/// rebuildable folders, so the verdict stays Decide and the row stays on the list.
#[test]
fn lightened_row_stays_decide() {
    let scan = report(
        RunKind::Scan,
        NOW - 60_000,
        vec![row("a", Verdict::Decide, 3 * GB)],
    );
    let mut light = row("a", Verdict::Decide, 3 * GB);
    light.outcome = Some(Outcome::Lightened {
        folders: vec!["node_modules".into()],
        errors: vec![],
        freed_measured: Some(GB as i64),
    });
    let mut act = report(RunKind::Act, NOW - 1_000, vec![light]);
    act.steps = vec![step(StepKind::Lighten, Some(GB as i64))];
    let m = DiskModel::of_reports(&[act, scan], None, NOW);
    assert_eq!(m.badge(), Some(1));
    assert_eq!(m.history()[0].what, "a lightened");
    assert_eq!(m.history()[0].freed, Some(Some(GB as i64)));
}

#[test]
fn a_refused_act_keeps_the_row_and_logs_no_figure() {
    let scan = report(
        RunKind::Scan,
        NOW - 60_000,
        vec![row("a", Verdict::Decide, GB)],
    );
    let mut refused = row("a", Verdict::Decide, GB);
    refused.outcome = Some(Outcome::Refused {
        verdict: Verdict::Keep,
        reasons: vec![Reason::ProcessInside],
    });
    let act = report(RunKind::Act, NOW - 1_000, vec![refused]);
    let m = DiskModel::of_reports(&[act, scan], None, NOW);
    assert_eq!(m.badge(), Some(1));
    assert_eq!(m.history()[0].what, "a: failed");
    assert_eq!(freed_text(m.history()[0].freed), "");
}

#[test]
fn expanded_list_ends_with_a_show_less_row() {
    let rows = (0..6)
        .map(|i| row(&format!("w{i}"), Verdict::Decide, (10 - i) * GB))
        .collect();
    let m = DiskModel::of_reports(&[report(RunKind::Scan, NOW - 1, rows)], None, NOW);
    let all = m.rows(true);
    let last = all
        .iter()
        .rfind(|r| r.section == Some(crate::strings::SEC_DECIDE()));
    let last = last.expect("decide rows");
    assert_eq!(
        (last.id.clone(), last.title.as_str()),
        (RowId::More, "Show less")
    );
    assert_eq!(
        all.iter()
            .filter(|r| matches!(r.id, RowId::Item(_)))
            .count(),
        6
    );
}

#[test]
fn schedule_line_follows_the_auto_setting() {
    let m = |auto| DiskModel::of_reports(&[], None, NOW).with_auto(auto);
    assert_eq!(m(Some(false)).schedule(), Some(strings::AUTO_OFF()));
    assert_eq!(m(Some(true)).schedule(), Some(strings::NEXT_CLEAN()));
    // Unknown (breatherd down): no claim either way.
    assert_eq!(m(None).schedule(), None);
}

#[test]
fn a_dry_run_lists_what_it_would_remove_and_holds() {
    let mut gone = row("gone", Verdict::Delete, 2 * GB);
    gone.outcome = Some(Outcome::WouldRemove);
    let mut held = row("held", Verdict::Delete, GB);
    held.outcome = Some(Outcome::Snoozed {
        until_ms: NOW + DAY,
    });
    let dry = report(
        RunKind::DryRun,
        NOW - 1_000,
        vec![gone, held, row("a", Verdict::Decide, GB)],
    );
    let m = DiskModel::of_reports(std::slice::from_ref(&dry), None, NOW);
    let names = |v: Vec<&WorktreeRow>| -> Vec<String> {
        v.iter().map(|r| super::worktree_name(r)).collect()
    };
    assert_eq!(names(m.would_remove()), ["gone"]);
    assert_eq!(names(m.held()), ["held"]);
}

#[test]
fn the_clean_button_runs_a_dry_run_until_reviewed() {
    let m = DiskModel::of_reports(&[], None, NOW);
    assert!(!m.has_data());
    assert_eq!(m.clean_label(), strings::REVIEW_RUN());
    assert_eq!(
        m.clone().with_reviewed(None).clean_label(),
        strings::REVIEW_RUN()
    );
    let reviewed = m.with_reviewed(Some(true));
    assert_eq!(reviewed.clean_label(), strings::CLEAN_NOW());
    assert!(reviewed.reviewed());
}

#[test]
fn a_long_removal_is_one_history_line_and_its_page_lists_every_path() {
    use crate::disk::outcome::tests::removed;
    let mut gone = report(RunKind::Remove, NOW - 1_000, vec![]);
    gone.steps = (0..5)
        .map(|i| removed(&format!("r{i}/dist"), Some(100_000_000), None))
        .collect();
    let m = DiskModel::of_reports(std::slice::from_ref(&gone), None, NOW);
    let whats: Vec<&str> = m.history().iter().map(|h| h.what.as_str()).collect();
    assert_eq!(whats, ["5 folders removed"]);
    assert_eq!(m.history()[0].freed, Some(Some(500_000_000)));
    assert_eq!(m.history()[0].detail, "manual, with your approval");
    let run = m.run_of(0).expect("the run behind the line");
    assert_eq!(super::report_lines(run, true).len(), 5);
    let result = m.result(NOW).expect("a fresh result");
    assert_eq!(result.text, "5 folders removed: 500 MB freed");
    assert_eq!(result.line, Some(0));
    assert!(m.result(NOW + 10 * 60_000).is_none());
}
