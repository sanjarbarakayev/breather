use std::io::Cursor;

use breather_proto::storage::{
    Action, Kind, Outcome, Reason, Report, ReportSummary, RunKind, Skip, StepKind, StepResult,
    Verdict, WorktreeRow,
};
use breather_proto::{
    Request, Response, StorageNow, StorageRunState, StorageVerb, read_frame, write_frame,
};
use serde::{Serialize, de::DeserializeOwned};

fn roundtrip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(value: T) {
    let mut buf = Vec::new();
    write_frame(&mut buf, &value).unwrap();
    let back: T = read_frame(&mut Cursor::new(buf)).unwrap();
    assert_eq!(back, value);
}

fn report() -> Report {
    Report {
        kind: RunKind::DryRun,
        started_ms: 1,
        finished_ms: 2,
        free_before: Some(3),
        free_after: Some(4),
        steps: vec![StepResult {
            kind: StepKind::Docker,
            freed_measured: None,
            detail: String::new(),
            skipped: Some(Skip::DockerNotRunning),
            paths: vec![],
            entry: None,
            units: Vec::new(),
        }],
        worktrees: vec![],
        categories: vec![],
        log: vec![],
    }
}

#[test]
fn storage_requests_round_trip() {
    for req in [
        Request::StorageReport,
        Request::StorageLog { limit: 7 },
        Request::StorageAuto { enabled: None },
        Request::StorageAuto {
            enabled: Some(true),
        },
        Request::StorageWrite(report()),
        Request::StorageRun {
            verb: StorageVerb::Scan,
        },
        Request::StorageRun {
            verb: StorageVerb::Clean,
        },
        Request::StorageRun {
            verb: StorageVerb::DryRun,
        },
        Request::StorageReviewed {
            reviewed: None,
            dry_run_ms: None,
        },
        Request::StorageReviewed {
            reviewed: Some(true),
            dry_run_ms: Some(5),
        },
        Request::StorageNow,
        Request::StorageStop,
        Request::StorageRun {
            verb: StorageVerb::Act {
                path: "/w".into(),
                action: Action::Keep { until_ms: 9 },
            },
        },
    ] {
        roundtrip(req);
    }
}

#[test]
fn storage_responses_round_trip() {
    for resp in [
        Response::StorageReport(None),
        Response::StorageAuto { enabled: false },
        Response::StorageReviewed {
            reviewed: true,
            approved: vec![],
            pending: None,
        },
        Response::StorageReport(Some(report())),
        Response::StorageLog(vec![ReportSummary::of(&report()); 2]),
        Response::StorageNow(None),
        Response::StorageNow(Some(StorageNow {
            verb: StorageVerb::Act {
                path: "/w".into(),
                action: Action::Delete,
            },
            since_ms: 5,
            queue_id: Some(7),
            state: StorageRunState::Queued {
                position: 2,
                eta_ms: Some(300_000),
            },
        })),
        Response::StorageNow(Some(StorageNow {
            verb: StorageVerb::Clean,
            since_ms: 5,
            queue_id: None,
            state: StorageRunState::Starting,
        })),
        Response::StorageNow(Some(StorageNow {
            verb: StorageVerb::Scan,
            since_ms: 5,
            queue_id: Some(8),
            state: StorageRunState::Running { started_ms: 9 },
        })),
    ] {
        roundtrip(resp);
    }
}

fn heavy_row(i: usize) -> WorktreeRow {
    let names: Vec<String> = (0..300)
        .map(|n| format!("data/fixtures/recorded-session-{n:04}.json"))
        .collect();
    let reasons = vec![
        Reason::Unmerged {
            commits: 3,
            on_remote: false,
        },
        Reason::LocalFiles { names, more: 0 },
    ];
    WorktreeRow {
        path: format!("/Users/someone/dev/monorepo/.claude/worktrees/agent-{i:05}-3f9c2a7e1b"),
        repo: "/Users/someone/dev/monorepo".into(),
        kind: Kind::Agent,
        branch: Some(format!("feature/a-long-descriptive-branch-name-{i:05}")),
        head: "a".repeat(40),
        verdict: Verdict::Decide,
        reasons: reasons.clone(),
        size_estimate: 1 << 30,
        last_active_ms: Some(1_800_000_000_000),
        session_titles: (0..10)
            .map(|n| format!("A session title {n} ").repeat(8))
            .collect(),
        snoozed_until_ms: None,
        outcome: Some(Outcome::Refused {
            verdict: Verdict::Decide,
            reasons,
        }),
    }
}

/// Bytes of the frame `write_frame` would send, also past its limit.
fn wire_len<T: Serialize>(value: &T) -> usize {
    4 + serde_json::to_vec(value).unwrap().len()
}

#[test]
fn a_2000_worktree_report_stays_under_2_mib_on_the_wire() {
    let mut big = report();
    big.kind = RunKind::Clean;
    big.worktrees = (0..2000).map(heavy_row).collect();
    // Unbounded, the same report does not even fit a frame.
    let unbounded = wire_len(&Request::StorageWrite(big.clone()));
    assert!(
        unbounded > breather_proto::MAX_FRAME as usize,
        "{unbounded} bytes"
    );
    let bounded = big.bounded();
    assert_eq!(bounded.worktrees.len(), 2000);
    for msg in [
        wire_len(&Request::StorageWrite(bounded.clone())),
        wire_len(&Response::StorageReport(Some(bounded.clone()))),
    ] {
        assert!(msg < 2 << 20, "{msg} bytes");
    }
    let log = Response::StorageLog(vec![ReportSummary::of(&bounded); 20]);
    assert!(wire_len(&log) < 64 << 10, "{} bytes", wire_len(&log));
}

#[test]
fn bounded_rows_keep_a_count_of_what_they_drop() {
    let row = &report_with(vec![heavy_row(1)]).bounded().worktrees[0];
    let Some(Reason::LocalFiles { names, more }) = row.reasons.get(1) else {
        panic!("{:?}", row.reasons);
    };
    assert_eq!(names.len(), 5);
    assert_eq!(*more, 295);
    assert_eq!(row.session_titles.len(), 1);
    // The re-judged reasons are already on the row.
    assert!(matches!(
        &row.outcome,
        Some(Outcome::Refused { reasons, .. }) if reasons.is_empty()
    ));
}

#[test]
fn summary_counts_outcomes_and_keeps_only_act_rows() {
    let mut removed = heavy_row(1);
    removed.outcome = Some(Outcome::Removed {
        archive: "/a".into(),
        freed_measured: Some(5),
    });
    let clean = report_with(vec![removed.clone(), heavy_row(2)]);
    let s = ReportSummary::of(&clean);
    assert_eq!((s.removed, s.lightened), (1, 0));
    assert!(s.acted.is_empty());
    let mut act = report_with(vec![removed]);
    act.kind = RunKind::Act;
    assert_eq!(ReportSummary::of(&act).acted.len(), 1);
}

fn report_with(worktrees: Vec<WorktreeRow>) -> Report {
    let mut r = report();
    r.kind = RunKind::Clean;
    r.worktrees = worktrees;
    r
}

#[test]
fn a_summary_keeps_its_origin_and_an_old_one_reads_as_automatic() {
    use breather_proto::storage::RunOrigin;
    let manual = ReportSummary::of(&report()).with_origin(RunOrigin::Manual);
    roundtrip(manual.clone());
    let mut old = serde_json::to_value(&manual).unwrap();
    old.as_object_mut().unwrap().remove("origin");
    let old: ReportSummary = serde_json::from_value(old).unwrap();
    assert_eq!(old.origin, RunOrigin::Auto);
}
