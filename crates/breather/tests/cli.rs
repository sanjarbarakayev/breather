use std::process::Command;
use std::time::{Duration, Instant};

use breather::render;
use breather_proto::{
    AdmitReason, CostRow, FinishedRun, Job, Origin, Pressure, QueueEntry, QueueView, ReasonMinutes,
    RunContext, RunSummary, Sample, Zone, ZoneDay, ZoneReason,
};

// Memory is shown in binary GB, as macOS and the zone thresholds count it; disk stays decimal.
const GIB: u64 = 1 << 30;
const DISK_GB: u64 = 1_000_000_000;

fn gib(tenths: u64) -> u64 {
    tenths * GIB / 10
}

fn sample() -> Sample {
    Sample {
        ts_ms: 0,
        mem_total: 16 * GIB,
        mem_used: gib(112),
        mem_available: gib(48),
        mem_compressed: 0,
        swap_used: gib(4),
        pressure: Pressure::Normal,
        cpu_p: 42.0,
        cpu_e: 18.0,
        load1: 6.1,
        disk_free: 38 * DISK_GB,
        swapin_rate: None,
        decompression_rate: None,
        swapin_avg: None,
        zone_reasons: Vec::new(),
        zone: Zone::Yellow,
    }
}

#[test]
fn not_running_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let start = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_breather"))
        .arg("status")
        .env("BREATHER_HOME", dir.path())
        .output()
        .unwrap();
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("breatherd is not running"));
}

#[test]
fn render_status_line() {
    let text = render::status(&sample(), &[], &QueueView::default(), 0);
    assert!(
        text.contains("memory 11.2 / 16.0 GB (available 4.8)"),
        "{text}"
    );
    assert!(text.starts_with("yellow\n"), "{text}");
    assert!(text.contains("swap 0.4 GB"));
    assert!(text.contains("cpu P 42% E 18%"));
    assert!(text.contains("load 6.1"));
    assert!(text.contains("disk 38 GB free"));
}

#[test]
fn render_memory_binary_disk_decimal() {
    let mut s = sample();
    s.mem_total = 17_179_869_184;
    s.mem_available = 3_200_000_000;
    s.mem_used = s.mem_total - s.mem_available;
    s.disk_free = 460_000_000_000;
    let text = render::status(&s, &[], &QueueView::default(), 0);
    assert!(text.contains("/ 16.0 GB (available 3.0)"), "{text}");
    assert!(text.contains("disk 460 GB free"), "{text}");
}

#[test]
fn render_jobs_peak_in_binary_gb() {
    let run = FinishedRun {
        kind: "test".into(),
        project: Some("breather".into()),
        origin: Origin::Claude,
        argv: vec![],
        cwd: "/x".into(),
        started_ms: 0,
        ended_ms: 120_000,
        peak: 3 * GIB,
        session: None,
        queued: None,
    };
    let text = render::jobs(&QueueView::default(), &[], &[run], 0);
    assert!(
        text.contains("  test breather 3.0 GB 2 min claude"),
        "{text}"
    );
}

#[test]
fn render_status_job_line() {
    let job = Job {
        pid: 1,
        kind: "test".into(),
        project: Some("breather".into()),
        cwd: "/x".into(),
        argv: vec![],
        origin: Origin::GitHook,
        started_ms: 0,
        footprint: 2_147_483_648,
        peak: 0,
        queue_id: None,
        session: None,
        frozen: false,
        flagged: false,
    };
    let text = render::status(&sample(), &[job], &QueueView::default(), 180_000);
    assert!(
        text.contains("test breather 2.0 GB 3 min git_hook"),
        "{text}"
    );
}

#[test]
fn render_costs() {
    let row = CostRow {
        kind: "test".into(),
        project: Some("breather".into()),
        runs: 10,
        p90_peak: 2_147_483_648,
        p50_ms: 0,
    };
    let text = render::costs(&[row]);
    for want in ["test", "breather", "10", "2.0"] {
        assert!(text.contains(want), "{text}");
    }
}

fn entry(id: u64, command: &str) -> QueueEntry {
    QueueEntry {
        id,
        kind: "gate".into(),
        project: Some("breather".into()),
        command: command.into(),
        session: None,
        context: RunContext::Terminal,
        enqueued_ms: 0,
        started_ms: None,
        cost: 1 << 31,
        footprint: 0,
        peak: 0,
        position: None,
        eta_ms: None,
        admitted: None,
        stalled: None,
    }
}

fn outside_job(flagged: bool, queue_id: Option<u64>) -> Job {
    Job {
        pid: 9,
        kind: "test".into(),
        project: Some("web".into()),
        cwd: "/x".into(),
        argv: vec![],
        origin: Origin::Editor,
        started_ms: 0,
        footprint: GIB,
        peak: 0,
        queue_id,
        session: None,
        frozen: false,
        flagged,
    }
}

#[test]
fn render_queued_line() {
    let ahead = entry(4, "pnpm gate");
    assert_eq!(
        render::queued(2, Some(&ahead), Some(180_000)),
        "queued #2 behind pnpm gate (breather, 2.0 GB, ~3 min left)"
    );
    assert_eq!(
        render::queued(2, Some(&ahead), None),
        "queued #2 behind pnpm gate (breather, 2.0 GB)"
    );
    assert_eq!(render::queued(1, None, Some(60_000)), "queued #1");
}

#[test]
fn stalled_line_text() {
    assert_eq!(
        render::stalled(10, "docker pull node:24", 13),
        "no progress for 10 min: docker pull node:24. Still running; stop it with Ctrl-C or breather stop 13."
    );
}

#[test]
fn resumed_line_text() {
    assert_eq!(render::RESUMED, "making progress again.");
}

#[test]
fn render_summary_line() {
    let s = RunSummary {
        id: 1,
        session: None,
        waited_ms: 72_000,
        ran_ms: 363_000,
        peak: 2_254_857_830,
        exit_code: Some(0),
        stopped: false,
        started_by_timeout: false,
        hint: None,
        stalled_ms: 0,
    };
    assert_eq!(
        render::summary(0, &s),
        "done (exit 0), waited 1m12s, ran 6m03s, peak 2.1 GB"
    );
    let short = RunSummary {
        waited_ms: 0,
        ran_ms: 45_400,
        ..s
    };
    assert_eq!(
        render::summary(3, &short),
        "done (exit 3), waited 0s, ran 45s, peak 2.1 GB"
    );
}

#[test]
fn render_starting_reasons() {
    assert_eq!(
        render::starting(AdmitReason::Fits, 0),
        "starting (memory available)"
    );
    assert_eq!(
        render::starting(AdmitReason::NotStarved, 0),
        "starting (nothing else running)"
    );
    assert_eq!(
        render::starting(AdmitReason::Allowed, 0),
        "starting (allowed by the user)"
    );
    assert_eq!(
        render::starting(AdmitReason::Timeout, 8),
        "starting (no slot after 8 min, started anyway)"
    );
}

#[test]
fn render_jobs_sections() {
    let running = QueueEntry {
        started_ms: Some(0),
        footprint: GIB,
        ..entry(3, "pnpm gate")
    };
    let waiting = QueueEntry {
        kind: "test".into(),
        position: Some(1),
        eta_ms: Some(120_000),
        ..entry(5, "pnpm test")
    };
    let view = QueueView {
        running: vec![running],
        waiting: vec![waiting],
    };
    let jobs = [
        outside_job(true, None),
        // Queue jobs also come in the scan; they belong to the queue sections only.
        outside_job(false, Some(3)),
    ];
    let text = render::jobs(&view, &jobs, &[], 120_000);
    assert_eq!(
        text,
        "Running\n  gate breather 1.0 GB 2 min id 3\n\
         Queued\n  #1 test breather ~2.0 GB ~2 min id 5\n\
         Outside the queue\n  test web 1.0 GB 2 min editor pid:9 flagged\n\
         Recent\n  none\n"
    );
    let empty = render::jobs(&QueueView::default(), &[], &[], 0);
    assert_eq!(
        empty,
        "Running\n  none\nQueued\n  none\nOutside the queue\n  none\nRecent\n  none\n"
    );
}

#[test]
fn render_status_queue_line() {
    let view = QueueView {
        running: vec![entry(1, "a")],
        waiting: vec![entry(2, "b"), entry(3, "c")],
    };
    let text = render::status(&sample(), &[], &view, 0);
    assert!(text.ends_with("queue: 1 running, 2 waiting\n"), "{text}");
    assert!(render::no_sample(&[], &view, 0).ends_with("queue: 1 running, 2 waiting\n"));
}

#[test]
fn render_freeze() {
    let frozen = Job {
        frozen: true,
        origin: Origin::Claude,
        ..outside_job(false, None)
    };
    assert_eq!(
        render::freeze(true, &[frozen], 120_000),
        "freezing on\nFrozen\n  test web 1.0 GB 2 min claude pid:9\n"
    );
    assert_eq!(
        render::freeze(false, &[], 0),
        "freezing off (flag only)\nFrozen\n  none\n"
    );
}

#[test]
fn resume_needs_a_ref_or_all() {
    let dir = tempfile::tempdir().unwrap();
    let breather = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_breather"))
            .args(args)
            .env("BREATHER_HOME", dir.path())
            .output()
            .unwrap();
        // Usage errors and a missing daemon both exit 2; only the latter reached the socket.
        let reached = String::from_utf8_lossy(&out.stderr).contains("breatherd is not running");
        (out.status.code(), reached)
    };
    assert_eq!(breather(&["resume"]), (Some(2), false));
    assert_eq!(breather(&["resume", "pid:1", "--all"]), (Some(2), false));
    assert_eq!(breather(&["freeze", "maybe"]), (Some(2), false));
    assert_eq!(breather(&["resume", "--all"]), (Some(2), true));
    assert_eq!(breather(&["resume", "pid:1"]), (Some(2), true));
    assert_eq!(breather(&["freeze", "on"]), (Some(2), true));
    assert_eq!(breather(&["freeze"]), (Some(2), true));
}

#[test]
fn inbox_record_renders_and_parses() {
    assert_eq!(render::inbox_record(true), "inbox record: on\n");
    assert_eq!(render::inbox_record(false), "inbox record: off\n");
    let dir = tempfile::tempdir().unwrap();
    let breather = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_breather"))
            .args(args)
            .env("BREATHER_HOME", dir.path())
            .output()
            .unwrap();
        let reached = String::from_utf8_lossy(&out.stderr).contains("breatherd is not running");
        (out.status.code(), reached)
    };
    assert_eq!(breather(&["inbox", "record", "maybe"]), (Some(2), false));
    assert_eq!(breather(&["inbox"]), (Some(2), true));
    assert_eq!(breather(&["inbox", "record"]), (Some(2), true));
    assert_eq!(breather(&["inbox", "record", "on"]), (Some(2), true));
    assert_eq!(breather(&["inbox", "record", "off"]), (Some(2), true));
}

#[test]
fn render_inbox_rows_seen_and_github() {
    use breather_proto::inbox::{
        GithubStatus, InboxList, InboxRow, PrReason, PrRow, SessionRow, SessionState,
    };
    let now = 10 * 60_000;
    let session = |id: &str, state, since_ms, title: &str| {
        InboxRow::Session(SessionRow {
            key: format!("s:{id}"),
            session_id: id.into(),
            state,
            since_ms,
            title: title.into(),
            project: None,
            cwd: "/w".into(),
            origin: None,
            tool: Some("Bash".into()),
        })
    };
    let list = InboxList {
        rows: vec![
            session(
                "a",
                SessionState::NeedsPermission,
                now - 3 * 60_000,
                "Fix login",
            ),
            InboxRow::Pr(PrRow {
                key: "pr:o/r#7".into(),
                repo: "o/r".into(),
                number: 7,
                title: "Add cache".into(),
                url: "u".into(),
                reason: PrReason::ReviewRequested,
                since_ms: now - 60 * 60_000,
            }),
            session("b", SessionState::YourTurn, now, "breather"),
        ],
        seen: vec![session("c", SessionState::Asks, 0, "x")],
        github: GithubStatus::Off,
        hidden_repos: vec![],
    };
    assert_eq!(
        render::inbox(&list, now),
        "permission 3 min Fix login\n\
         review 60 min o/r#7 Add cache\n\
         your-turn 0 min breather\n\
         seen: 1\n\
         github: off\n"
    );
    let empty = InboxList {
        rows: vec![],
        seen: vec![],
        github: GithubStatus::Failing {
            since_ms: now - 120_000,
        },
        hidden_repos: vec![],
    };
    assert_eq!(
        render::inbox(&empty, now),
        "nothing waits\nseen: 0\ngithub: failing for 2 min\n"
    );
    let ok = InboxList {
        github: GithubStatus::Ok { fetched_ms: now },
        ..empty.clone()
    };
    assert!(render::inbox(&ok, now).ends_with("github: ok\n"));
    let nc = InboxList {
        github: GithubStatus::NotConnected,
        ..empty
    };
    assert!(render::inbox(&nc, now).ends_with("github: not connected\n"));
}

fn zone_day() -> ZoneDay {
    ZoneDay {
        day: "2026-12-14".into(),
        green_min: 1310,
        yellow_min: 92,
        red_min: 38,
        red_reasons: vec![
            ReasonMinutes {
                reason: ZoneReason::Swapins,
                minutes: 30,
            },
            ReasonMinutes {
                reason: ZoneReason::AvailableRed,
                minutes: 8,
            },
        ],
        yellow_reasons: vec![ReasonMinutes {
            reason: ZoneReason::AvailableYellow,
            minutes: 92,
        }],
        unrecorded_min: 40,
    }
}

#[test]
fn render_zones() {
    assert_eq!(
        render::zones(&[zone_day()]),
        "2026-12-14  green 1310 min, yellow 92 min, red 38 min\n  red: swapins 30 min, available_red 8 min\n  yellow: available_yellow 92 min\n  no reasons recorded: 40 min\n"
    );
}

#[test]
fn render_zones_omits_empty_lines() {
    let day = ZoneDay {
        red_reasons: vec![],
        yellow_reasons: vec![],
        unrecorded_min: 0,
        ..zone_day()
    };
    assert_eq!(
        render::zones(&[day]),
        "2026-12-14  green 1310 min, yellow 92 min, red 38 min\n"
    );
}

#[test]
fn render_zones_empty() {
    assert_eq!(render::zones(&[]), "no samples recorded\n");
}

#[test]
fn render_status_names_zone_reasons() {
    let red = Sample {
        zone: Zone::Red,
        zone_reasons: vec![ZoneReason::Swapins, ZoneReason::Critical],
        ..sample()
    };
    let text = render::status(&red, &[], &QueueView::default(), 0);
    assert!(text.starts_with("red (swapins, critical)\n"), "{text}");
    let green = Sample {
        zone: Zone::Green,
        ..sample()
    };
    let text = render::status(&green, &[], &QueueView::default(), 0);
    assert!(text.starts_with("green\n"), "{text}");
}

#[test]
fn render_status_names_an_unknown_reason_neutrally() {
    let red = Sample {
        zone: Zone::Red,
        zone_reasons: vec![ZoneReason::Unknown],
        ..sample()
    };
    let text = render::status(&red, &[], &QueueView::default(), 0);
    assert!(text.starts_with("red (unknown)\n"), "{text}");
}
