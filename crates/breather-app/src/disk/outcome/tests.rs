use breather_proto::storage::{
    CategoryEntry, CategoryKind, ReportSummary, RunKind, Skip, StepKind, StepResult,
};

use super::{LastClean, last_text, result_text};
use crate::disk::model::tests::report;

const NOW: i64 = 1_765_000_000_000;
const MB: i64 = 1_000_000;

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

pub(crate) fn removed(label: &str, freed: Option<i64>, skipped: Option<Skip>) -> StepResult {
    StepResult {
        entry: Some(CategoryEntry {
            path: format!("/Users/me/dev/{label}"),
            label: label.to_string(),
            size: Some(2_000 * MB as u64),
            touched_ms: None,
            removable: true,
            blocked: None,
        }),
        ..step(StepKind::Remove, freed, skipped)
    }
}

fn summary(kind: RunKind, steps: Vec<StepResult>) -> ReportSummary {
    let mut r = report(kind, NOW - 60_000, vec![]);
    r.steps = steps;
    ReportSummary::of(&r)
}

#[test]
fn a_clean_says_what_it_freed_or_that_it_freed_nothing() {
    let freed = summary(
        RunKind::Clean,
        vec![
            step(StepKind::PnpmStorePrune, Some(300 * MB), None),
            step(StepKind::NpmCacheClean, Some(145 * MB), None),
            step(StepKind::Docker, None, Some(Skip::DockerNotRunning)),
        ],
    );
    assert_eq!(
        result_text(&freed, false).as_deref(),
        Some("Cleaned: 445 MB freed")
    );
    let nothing = summary(
        RunKind::Clean,
        vec![step(StepKind::BuildCaches, Some(0), None)],
    );
    assert_eq!(
        result_text(&nothing, false).as_deref(),
        Some("Cleaned: nothing freed")
    );
    assert_eq!(
        result_text(&freed, true).as_deref(),
        Some("Automatic cleanup: 445 MB freed")
    );
    assert_eq!(result_text(&summary(RunKind::Scan, vec![]), false), None);
}

#[test]
fn a_removal_names_one_entry_counts_many_and_says_what_it_left() {
    let one = summary(
        RunKind::Remove,
        vec![removed("web-ui/node_modules", Some(1_200 * MB), None)],
    );
    assert_eq!(
        result_text(&one, false).as_deref(),
        Some("web-ui/node_modules removed: 1.2 GB freed")
    );
    let mixed = summary(
        RunKind::Remove,
        vec![
            removed("a/dist", Some(100 * MB), None),
            removed("b/dist", Some(50 * MB), None),
            removed("c/dist", None, Some(Skip::InUse)),
        ],
    );
    assert_eq!(
        result_text(&mixed, false).as_deref(),
        Some("2 folders removed: 150 MB freed; 1 left in place")
    );
    let none = summary(
        RunKind::Remove,
        vec![removed("c/dist", None, Some(Skip::Tracked))],
    );
    assert_eq!(
        result_text(&none, false).as_deref(),
        Some("Nothing removed: tracked by git")
    );
}

#[test]
fn the_last_cleanup_line_says_what_it_did_for_the_category() {
    let at = NOW - 3_600_000;
    let last = |freed, skipped| LastClean {
        at_ms: at,
        freed,
        skipped,
    };
    let time = crate::format::when(at, NOW);
    let time = time.strip_prefix("today ").unwrap_or(&time).to_string();
    let text = |kind, l: LastClean| last_text(kind, Some(&l), NOW).expect("a line");
    assert_eq!(
        text(CategoryKind::PnpmStore, last(Some(120 * MB), None)),
        format!("{time} cleanup: 120 MB freed")
    );
    assert_eq!(
        text(CategoryKind::NpmCache, last(Some(0), None)),
        format!("{time} cleanup left it alone")
    );
    assert_eq!(
        text(CategoryKind::BuildOutput, last(Some(0), None)),
        format!("{time} cleanup left it alone (14-day rule)")
    );
    assert_eq!(
        text(
            CategoryKind::Docker,
            last(None, Some(Skip::DockerNotRunning))
        ),
        format!("{time} cleanup: Docker is not running")
    );
    assert_eq!(
        last_text(CategoryKind::LibraryCaches, None, NOW).as_deref(),
        Some("the automatic cleanup leaves this alone")
    );
    assert_eq!(last_text(CategoryKind::PnpmStore, None, NOW), None);
}
