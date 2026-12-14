#![cfg(target_os = "macos")]

mod common;

use std::path::Path;
use std::time::Duration;

use breather_proto::{Job, JobRef, Pressure, Request, Response, Sample, Zone};
use breatherd::freeze::FlagMemory;
use breatherd::freeze::scan::scan;
use breatherd::hub::now_ms;
use breatherd::jobs::Proc;
use breatherd::log::RateLimitedLog;
use breatherd::store::FrozenPid;
use common::{Kid, Server, ask, outside_job, start};

const FAKE_CLAUDE: i32 = 900_001;
const FAKE_BREATHER_RUN: i32 = 900_002;
const FAKE_SHELL: i32 = 900_003;
const FAKE_MCP: i32 = 900_004;
const FAKE_NESTED_RUN: i32 = 900_005;
const FAKE_HOOK: i32 = 900_006;
// The Bash tool's per-call shell sources Claude Code's shell snapshot first.
const BASH_TOOL_LINE: &str = "source /Users/u/.claude/shell-snapshots/snapshot-zsh-1765-abc123.sh \
     2>/dev/null || true && eval 'pnpm gate' < /dev/null && pwd -P >| /tmp/claude-9f3a-cwd";

fn red(srv: &Server, since_ms: i64) {
    let mut st = srv.hub.lock();
    st.ring.push(Sample {
        ts_ms: now_ms(),
        mem_total: 16 << 30,
        mem_used: 15 << 30,
        mem_available: 1 << 30,
        mem_compressed: 0,
        swap_used: 0,
        pressure: Pressure::Critical,
        cpu_p: 0.0,
        cpu_e: 0.0,
        load1: 0.0,
        disk_free: 0,
        swapin_rate: None,
        decompression_rate: None,
        swapin_avg: None,
        zone_reasons: Vec::new(),
        zone: Zone::Red,
    });
    st.red_since_ms = Some(since_ms);
    st.freeze_enabled = true;
}

fn proc(pid: i32, ppid: i32, name: &str, argv: &[&str], started_ms: i64) -> Proc {
    Proc {
        pid,
        ppid,
        name: name.into(),
        argv: argv.iter().map(|s| s.to_string()).collect(),
        cwd: None,
        footprint: 0,
        cpu_ns: 0,
        disk_written: 0,
        out_bytes: None,
        started_ms,
        has_tty: false,
    }
}

/// claude -> the Bash call's zsh -> [breather run] -> the kid, as the scan would list it.
fn procs(kid: &Kid, under_breather_run: bool) -> Vec<Proc> {
    let parent = if under_breather_run {
        FAKE_BREATHER_RUN
    } else {
        FAKE_SHELL
    };
    vec![
        proc(FAKE_CLAUDE, 1, "claude", &["claude"], 1),
        proc(
            FAKE_SHELL,
            FAKE_CLAUDE,
            "zsh",
            &["/bin/zsh", "-c", BASH_TOOL_LINE],
            2,
        ),
        proc(
            FAKE_BREATHER_RUN,
            FAKE_SHELL,
            "breather",
            &["breather", "run", "--"],
            3,
        ),
        proc(kid.pid(), parent, "sleep", &["sleep", "30"], kid.started()),
    ]
}

/// claude -> a hook's or the status line's `sh -c` (no shell snapshot) -> the kid.
fn hook_procs(kid: &Kid) -> Vec<Proc> {
    vec![
        proc(FAKE_CLAUDE, 1, "claude", &["claude"], 1),
        proc(
            FAKE_HOOK,
            FAKE_CLAUDE,
            "sh",
            &["/bin/sh", "-c", "pnpm tsc"],
            2,
        ),
        proc(
            kid.pid(),
            FAKE_HOOK,
            "sleep",
            &["sleep", "30"],
            kid.started(),
        ),
    ]
}

/// claude -> an MCP server -> the kid: an MCP tool's command, which no hook queued.
fn mcp_procs(kid: &Kid) -> Vec<Proc> {
    vec![
        proc(FAKE_CLAUDE, 1, "claude", &["claude"], 1),
        proc(
            FAKE_MCP,
            FAKE_CLAUDE,
            "node",
            &["node", "/x/mcp/server.js"],
            2,
        ),
        proc(
            kid.pid(),
            FAKE_MCP,
            "sleep",
            &["sleep", "30"],
            kid.started(),
        ),
    ]
}

fn step(srv: &Server, procs: &[Proc], outside: Vec<Job>, sessions: &Path) -> Vec<Job> {
    scan(
        &srv.ctx,
        procs,
        outside,
        now_ms(),
        &mut FlagMemory::new(),
        sessions,
        &mut RateLimitedLog::new(),
    )
}

fn session_file(dir: &Path, id: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let body = format!(r#"{{"pid":{FAKE_CLAUDE},"sessionId":"{id}"}}"#);
    std::fs::write(dir.join(format!("{FAKE_CLAUDE}.json")), body).unwrap();
}

#[test]
fn new_claude_job_in_red_is_frozen() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    red(&srv, kid.started() - 1);
    let sessions = srv.dir.path().join("sessions");
    session_file(&sessions, "s1");
    let jobs = vec![outside_job(kid.pid(), kid.started())];
    let marked = step(&srv, &procs(&kid, false), jobs, &sessions);
    assert!(kid.stopped());
    assert!(marked[0].frozen && !marked[0].flagged);
}

#[test]
fn mcp_run_job_in_red_is_flagged_never_frozen() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    red(&srv, kid.started() - 1);
    let sessions = srv.dir.path().join("sessions");
    session_file(&sessions, "s1");
    let jobs = vec![outside_job(kid.pid(), kid.started())];
    let marked = step(&srv, &mcp_procs(&kid), jobs, &sessions);
    assert!(!kid.stopped());
    assert!(srv.store.frozen().unwrap().is_empty());
    assert!(!marked[0].frozen && marked[0].flagged);
    let Response::Notices(texts) = ask(
        &srv.sock,
        &Request::Notices {
            session: "s1".into(),
            tool_use_id: None,
        },
    ) else {
        panic!("expected notices");
    };
    assert_eq!(texts.len(), 1);
    assert!(texts[0].contains("ran outside the Bash tool"), "{texts:?}");
}

#[test]
fn hook_job_in_red_is_flagged_never_frozen() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    red(&srv, kid.started() - 1);
    let sessions = srv.dir.path().join("sessions");
    session_file(&sessions, "s1");
    let jobs = vec![outside_job(kid.pid(), kid.started())];
    let marked = step(&srv, &hook_procs(&kid), jobs, &sessions);
    assert!(!kid.stopped());
    assert!(srv.store.frozen().unwrap().is_empty());
    assert!(!marked[0].frozen && marked[0].flagged);
    let Response::Notices(texts) = ask(
        &srv.sock,
        &Request::Notices {
            session: "s1".into(),
            tool_use_id: None,
        },
    ) else {
        panic!("expected notices");
    };
    assert_eq!(texts.len(), 1);
    assert!(texts[0].contains("ran outside the Bash tool"), "{texts:?}");
}

#[test]
fn freeze_leaves_nested_breather_run_work_running() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    let nested = Kid::spawn("sleep", &["30"]);
    red(&srv, kid.started() - 1);
    let sessions = srv.dir.path().join("sessions");
    session_file(&sessions, "s1");
    // The outside job's script calls `breather run`: that client and its command are queue work.
    let mut tree = procs(&kid, false);
    tree.push(proc(
        FAKE_NESTED_RUN,
        kid.pid(),
        "breather",
        &["breather", "run", "--"],
        4,
    ));
    tree.push(proc(
        nested.pid(),
        FAKE_NESTED_RUN,
        "sleep",
        &["sleep", "30"],
        nested.started(),
    ));
    let jobs = vec![outside_job(kid.pid(), kid.started())];
    step(&srv, &tree, jobs, &sessions);
    assert!(kid.stopped());
    assert!(!nested.stopped());
    let rows = srv.store.frozen().unwrap();
    assert!(rows.iter().all(|r| r.pid != nested.pid()), "{rows:?}");
}

#[test]
fn job_under_breather_run_is_never_frozen_or_flagged() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    red(&srv, kid.started() - 1);
    let sessions = srv.dir.path().join("sessions");
    // The queue root is not registered yet: the job reaches the scan as an outside Claude job.
    let jobs = vec![outside_job(kid.pid(), kid.started())];
    let marked = step(&srv, &procs(&kid, true), jobs, &sessions);
    assert!(!kid.stopped());
    assert!(srv.store.frozen().unwrap().is_empty());
    assert!(!marked[0].frozen && !marked[0].flagged);
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Notices {
                session: "s1".into(),
                tool_use_id: None,
            }
        ),
        Response::Notices(vec![])
    );
}

#[test]
fn resume_holds_across_a_missed_scan() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    red(&srv, kid.started() - 1);
    let sessions = srv.dir.path().join("sessions");
    session_file(&sessions, "s1");
    let job = outside_job(kid.pid(), kid.started());
    step(&srv, &procs(&kid, false), vec![job.clone()], &sessions);
    assert!(kid.stopped());
    assert!(matches!(
        ask(
            &srv.sock,
            &Request::Resume {
                target: Some(JobRef::Pid(kid.pid()))
            }
        ),
        Response::Done(_)
    ));
    // The tracker misses the job for one scan, then sees it again, still in red.
    step(&srv, &procs(&kid, false), vec![], &sessions);
    step(&srv, &procs(&kid, false), vec![job], &sessions);
    assert!(!kid.stopped(), "the user's resume must hold");
}

/// Holds the kid stopped as if frozen at `since_ms`.
fn held_since(srv: &Server, kid: &Kid, since_ms: i64) {
    kid.signal(libc::SIGSTOP);
    let row = FrozenPid {
        pid: kid.pid(),
        started_ms: kid.started(),
        root_pid: kid.pid(),
        since_ms,
    };
    srv.store.add_frozen(std::slice::from_ref(&row)).unwrap();
    srv.hub.lock().frozen.add(vec![row]);
}

#[test]
fn resumed_after_fifteen_minutes_frozen_with_a_notice() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    red(&srv, kid.started() - 1);
    let sessions = srv.dir.path().join("sessions");
    session_file(&sessions, "s1");
    held_since(&srv, &kid, now_ms() - 15 * 60_000 - 1);
    let job = outside_job(kid.pid(), kid.started());
    step(&srv, &procs(&kid, false), vec![job.clone()], &sessions);
    assert!(!kid.stopped());
    assert!(srv.store.frozen().unwrap().is_empty());
    let Response::Notices(texts) = ask(
        &srv.sock,
        &Request::Notices {
            session: "s1".into(),
            tool_use_id: None,
        },
    ) else {
        panic!("expected notices");
    };
    assert_eq!(texts.len(), 1);
    assert!(
        texts[0].starts_with("breather: resumed `pnpm gate`"),
        "{texts:?}"
    );
    // Still red, still a new Claude job: never frozen again.
    step(&srv, &procs(&kid, false), vec![job], &sessions);
    assert!(!kid.stopped());
}

#[test]
fn recent_freeze_with_a_live_session_stays() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    red(&srv, kid.started() - 1);
    let sessions = srv.dir.path().join("sessions");
    session_file(&sessions, "s1");
    held_since(&srv, &kid, now_ms() - 60_000);
    step(
        &srv,
        &procs(&kid, false),
        vec![outside_job(kid.pid(), kid.started())],
        &sessions,
    );
    assert!(kid.stopped());
}

#[test]
fn resumed_at_once_when_its_session_ended() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    red(&srv, kid.started() - 1);
    let sessions = srv.dir.path().join("sessions");
    session_file(&sessions, "other");
    held_since(&srv, &kid, now_ms());
    step(
        &srv,
        &procs(&kid, false),
        vec![outside_job(kid.pid(), kid.started())],
        &sessions,
    );
    assert!(!kid.stopped());
    assert!(srv.hub.lock().frozen.rows().is_empty());
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Notices {
                session: "s1".into(),
                tool_use_id: None,
            }
        ),
        Response::Notices(vec![])
    );
}
