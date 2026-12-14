#![cfg(target_os = "macos")]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use breather_proto::inbox::{
    GithubStatus, HookEvent, InboxEvent, InboxList, InboxRow, SessionOrigin, SessionRow,
    SessionState,
};
use breather_proto::{Request, Response};
use breatherd::daemon::{DaemonHandle, DaemonOpts, run_with};
use breatherd::hub::now_ms;
use breatherd::inbox::Session;
use breatherd::paths::Paths;
use breatherd::store::Store;
use common::{Kid, ask, start};
use serde_json::{Value, json};

fn event(event: HookEvent) -> InboxEvent {
    InboxEvent {
        event,
        session_id: "secret-session".into(),
        cwd: "/Users/x/secret-project".into(),
        agent_id: Some("secret-agent".into()),
        notification_type: Some("permission_prompt".into()),
        tool_name: Some("Bash".into()),
        pid: Some(4242),
        parent_pid: Some(4241),
        keys: vec![
            "cwd".into(),
            "notification_type".into(),
            "session_id".into(),
        ],
    }
}

fn record(sock: &std::path::Path, enabled: Option<bool>) -> Response {
    ask(sock, &Request::InboxRecord { enabled })
}

#[test]
fn shapes_are_recorded_only_while_on() {
    let s = start(Duration::from_secs(1));
    let file = s.dir.path().join("logs/inbox-shapes.jsonl");
    let report = |e: HookEvent| ask(&s.sock, &Request::InboxReport(event(e)));

    assert_eq!(
        record(&s.sock, None),
        Response::InboxRecord { enabled: false }
    );
    assert_eq!(report(HookEvent::Stop), Response::Done("ok".into()));
    assert!(!file.exists(), "off by default");

    assert_eq!(
        record(&s.sock, Some(true)),
        Response::InboxRecord { enabled: true }
    );
    assert_eq!(
        record(&s.sock, None),
        Response::InboxRecord { enabled: true }
    );
    report(HookEvent::Notification);
    report(HookEvent::PermissionRequest);
    let text = std::fs::read_to_string(&file).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    let first = lines[0].as_object().unwrap();
    let mut fields: Vec<&str> = first.keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        [
            "event",
            "keys",
            "notification_type",
            "subagent",
            "tool_name",
            "ts_ms"
        ]
    );
    assert_eq!(first["event"], "notification");
    assert_eq!(lines[1]["event"], "permission_request");
    assert_eq!(
        first["keys"],
        json!(["cwd", "notification_type", "session_id"])
    );
    assert_eq!(first["notification_type"], "permission_prompt");
    assert_eq!(first["tool_name"], "Bash");
    assert_eq!(first["subagent"], true);
    assert!(first["ts_ms"].as_i64().unwrap() > 0);
    for secret in ["secret", "4242", "4241"] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    assert_eq!(
        record(&s.sock, Some(false)),
        Response::InboxRecord { enabled: false }
    );
    report(HookEvent::Stop);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn shape_log_stops_at_its_cap() {
    let s = start(Duration::from_secs(1));
    let logs = s.dir.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let file = logs.join("inbox-shapes.jsonl");
    let full = "x".repeat(breatherd::inbox::SHAPES_CAP as usize - 10);
    std::fs::write(&file, &full).unwrap();
    record(&s.sock, Some(true));
    ask(&s.sock, &Request::InboxReport(event(HookEvent::Stop)));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), full);
}

fn main_event(event: HookEvent, id: &str, pid: Option<i32>) -> InboxEvent {
    InboxEvent {
        event,
        session_id: id.into(),
        cwd: "/w/app".into(),
        agent_id: None,
        notification_type: None,
        tool_name: Some("Bash".into()),
        pid,
        parent_pid: None,
        keys: vec![],
    }
}

fn list(sock: &Path) -> InboxList {
    match ask(sock, &Request::Inbox) {
        Response::Inbox(l) => l,
        other => panic!("{other:?}"),
    }
}

fn sessions(rows: &[InboxRow]) -> Vec<&SessionRow> {
    rows.iter()
        .filter_map(|r| match r {
            InboxRow::Session(s) => Some(s),
            InboxRow::Pr(_) => None,
        })
        .collect()
}

fn action(sock: &Path) -> u32 {
    match ask(sock, &Request::Status) {
        Response::Status { inbox, .. } => inbox.action,
        other => panic!("{other:?}"),
    }
}

fn until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < limit {
        if f() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    f()
}

fn stored(db: &Path) -> Vec<Session> {
    let mut v = Store::open(db).unwrap().inbox_sessions().unwrap();
    v.sort_by(|a, b| a.id.cmp(&b.id));
    v
}

struct Daemon {
    dir: tempfile::TempDir,
    sock: PathBuf,
    handle: Option<DaemonHandle>,
}

impl Daemon {
    fn db(&self) -> PathBuf {
        self.dir.path().join("breatherd.db")
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            h.shutdown();
        }
    }
}

fn paths(dir: &Path) -> Paths {
    Paths {
        home: dir.to_path_buf(),
        sock: dir.join("breatherd.sock"),
        db: dir.join("breatherd.db"),
        heavy: dir.join("heavy.toml"),
        sessions: dir.join("sessions"),
        desktop_sessions: dir.join("desktop"),
    }
}

fn daemon_in(dir: tempfile::TempDir) -> Daemon {
    let paths = paths(dir.path());
    let sock = paths.sock.clone();
    let opts = DaemonOpts {
        inbox_tick: Duration::from_millis(100),
        ..DaemonOpts::default()
    };
    let handle = run_with(paths, opts).unwrap();
    Daemon {
        dir,
        sock,
        handle: Some(handle),
    }
}

#[test]
fn report_list_seen_and_status_summary() {
    let s = start(Duration::from_secs(1));
    let report = |e: InboxEvent| ask(&s.sock, &Request::InboxReport(e));
    assert_eq!(
        report(main_event(HookEvent::PermissionRequest, "s1", None)),
        Response::Done("ok".into())
    );
    // Its origin is not known yet: tracked, but not listed and not counted.
    assert!(list(&s.sock).rows.is_empty());
    assert_eq!(action(&s.sock), 0);
    s.hub.lock().inbox.update(|s| {
        s.origin = Some(SessionOrigin::Terminal);
        true
    });
    let l = list(&s.sock);
    let rows = sessions(&l.rows);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, "s:s1");
    assert_eq!(rows[0].state, SessionState::NeedsPermission);
    assert_eq!(rows[0].tool.as_deref(), Some("Bash"));
    assert_eq!(action(&s.sock), 1);
    match ask(&s.sock, &Request::Status) {
        Response::Status { inbox, .. } => assert_eq!(inbox.permissions[0].key, "s:s1"),
        other => panic!("{other:?}"),
    }
    assert!(until(Duration::from_secs(2), || s
        .store
        .inbox_sessions()
        .unwrap()
        .len()
        == 1));

    assert_eq!(
        ask(&s.sock, &Request::InboxSeen { key: "s:s1".into() }),
        Response::Done("seen".into())
    );
    assert_eq!(
        ask(
            &s.sock,
            &Request::InboxSeen {
                key: "s:nope".into()
            }
        ),
        Response::Error("no such row".into())
    );
    assert_eq!(action(&s.sock), 0);
    let l = list(&s.sock);
    assert!(l.rows.is_empty());
    assert_eq!(sessions(&l.seen)[0].key, "s:s1");

    report(main_event(HookEvent::SessionEnd, "s1", None));
    assert!(list(&s.sock).seen.is_empty());
    assert!(until(Duration::from_secs(2), || s
        .store
        .inbox_sessions()
        .unwrap()
        .is_empty()));
}

#[test]
fn session_of_a_dead_process_is_removed_on_scan() {
    let mut kid = Kid::spawn("sleep", &["30"]);
    let (pid, started) = (kid.pid(), kid.started());
    let dir = tempfile::tempdir().unwrap();
    Store::open(&dir.path().join("breatherd.db"))
        .unwrap()
        .save_inbox_session(&waiting("s1", pid, started))
        .unwrap();
    let d = daemon_in(dir);
    assert_eq!(sessions(&list(&d.sock).rows).len(), 1);
    kid.0.kill().unwrap();
    kid.0.wait().unwrap();
    assert!(
        until(Duration::from_secs(6), || list(&d.sock).rows.is_empty()),
        "the row of a dead process stays"
    );
    assert!(until(Duration::from_secs(2), || stored(&d.db()).is_empty()));
}

fn waiting(id: &str, pid: i32, started: i64) -> Session {
    let mut s = Session::new(
        &main_event(HookEvent::PermissionRequest, id, Some(pid)),
        now_ms(),
    );
    s.state = SessionState::NeedsPermission;
    // Set here so the test does not depend on what runs the test binary.
    s.origin = Some(SessionOrigin::Terminal);
    s.pid_started_ms = Some(started);
    s
}

#[test]
fn load_drops_dead_and_reused_pids() {
    let kid = Kid::spawn("sleep", &["30"]);
    let mut gone = Kid::spawn("true", &[]);
    assert!(gone.exits_within(Duration::from_secs(2)));
    let dir = tempfile::tempdir().unwrap();
    {
        let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
        store
            .save_inbox_session(&waiting("live", kid.pid(), kid.started()))
            .unwrap();
        store
            .save_inbox_session(&waiting("dead", gone.pid(), 1))
            .unwrap();
        store
            .save_inbox_session(&waiting("reused", kid.pid(), kid.started() - 5_000))
            .unwrap();
        let mut old = waiting("old", kid.pid(), kid.started());
        old.last_event_ms = now_ms() - 25 * 60 * 60 * 1000;
        store.save_inbox_session(&old).unwrap();
    }
    let d = daemon_in(dir);
    let l = list(&d.sock);
    let keys: Vec<&str> = sessions(&l.rows).iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, vec!["s:live"]);
    let ids: Vec<String> = stored(&d.db()).into_iter().map(|s| s.id).collect();
    assert_eq!(ids, vec!["live"]);
}

/// A process reparented to launchd: no Claude Desktop ancestor, whatever runs the tests.
struct Orphan(i32);

impl Orphan {
    fn spawn() -> Self {
        let out = std::process::Command::new("sh")
            .args(["-c", "sleep 30 >/dev/null 2>&1 & echo $!"])
            .output()
            .unwrap();
        let pid = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        thread::sleep(Duration::from_millis(100));
        Orphan(pid)
    }
}

impl Drop for Orphan {
    fn drop(&mut self) {
        // SAFETY: the pid is this test's own sleep.
        unsafe { libc::kill(self.0, libc::SIGKILL) };
    }
}

#[test]
fn a_session_is_listed_once_the_scan_resolves_a_terminal_origin() {
    let d = daemon_in(tempfile::tempdir().unwrap());
    let claude = Orphan::spawn();
    ask(
        &d.sock,
        &Request::InboxReport(main_event(
            HookEvent::PermissionRequest,
            "s1",
            Some(claude.0),
        )),
    );
    // The scan resolves the origin from the process tree; until then the row stays out.
    assert!(
        until(Duration::from_secs(6), || {
            sessions(&list(&d.sock).rows)
                .first()
                .is_some_and(|r| r.origin == Some(SessionOrigin::Terminal))
        }),
        "{:?}",
        list(&d.sock)
    );
    assert_eq!(action(&d.sock), 1);
}

#[test]
fn desktop_title_takes_a_session_out_of_the_list() {
    let dir = tempfile::tempdir().unwrap();
    let org = dir.path().join("desktop/acct/org");
    std::fs::create_dir_all(&org).unwrap();
    std::fs::write(
        org.join("local_d1.json"),
        json!({ "sessionId": "local_d1", "title": "Fix login", "cliSessionId": "s1" }).to_string(),
    )
    .unwrap();
    let kid = Kid::spawn("sleep", &["30"]);
    Store::open(&dir.path().join("breatherd.db"))
        .unwrap()
        .save_inbox_session(&waiting("s1", kid.pid(), kid.started()))
        .unwrap();
    let d = daemon_in(dir);
    // Desktop lists that session itself: its title proves Desktop and the row goes.
    assert!(
        until(Duration::from_secs(3), || list(&d.sock).rows.is_empty()),
        "{:?}",
        list(&d.sock)
    );
    assert_eq!(action(&d.sock), 0);
    assert!(until(Duration::from_secs(2), || stored(&d.db())
        .first()
        .is_some_and(
            |s| s.title.as_deref() == Some("Fix login") && s.origin == Some(SessionOrigin::Desktop)
        )));
}

#[test]
fn restart_restores_the_last_state_not_an_earlier_wait() {
    let kid = Kid::spawn("sleep", &["30"]);
    let started = kid.started();
    let mut d = daemon_in(tempfile::tempdir().unwrap());
    let report = |sock: &Path, e: HookEvent| {
        ask(
            sock,
            &Request::InboxReport(main_event(e, "s1", Some(kid.pid()))),
        )
    };
    report(&d.sock, HookEvent::PermissionRequest);
    assert!(until(Duration::from_secs(6), || stored(&d.db())
        .first()
        .is_some_and(|s| s.pid_started_ms == Some(started))));
    report(&d.sock, HookEvent::PostToolUse);
    d.handle.take().unwrap().shutdown();
    let state: Vec<SessionState> = stored(&d.db()).iter().map(|s| s.state).collect();
    assert_eq!(state, vec![SessionState::Working]);

    let dir = std::mem::replace(&mut d.dir, tempfile::tempdir().unwrap());
    let again = daemon_in(dir);
    assert!(
        list(&again.sock).rows.is_empty(),
        "a stale permission row came back"
    );
    let state: Vec<SessionState> = stored(&again.db()).iter().map(|s| s.state).collect();
    assert_eq!(state, vec![SessionState::Working]);
}

fn fake_gh(dir: &Path, body: &str) -> PathBuf {
    let p = dir.join("gh");
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn daemon_with_gh(dir: tempfile::TempDir, github: Vec<PathBuf>) -> Daemon {
    let paths = paths(dir.path());
    let sock = paths.sock.clone();
    let opts = DaemonOpts {
        inbox_tick: Duration::from_millis(100),
        github: Some(github),
        ..DaemonOpts::default()
    };
    let handle = run_with(paths, opts).unwrap();
    Daemon {
        dir,
        sock,
        handle: Some(handle),
    }
}

#[test]
fn github_rows_reach_the_list() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/inbox/fixtures/github.json"
    );
    let gh = fake_gh(dir.path(), &format!("cat '{fixture}'"));
    let d = daemon_with_gh(dir, vec![gh]);
    assert!(
        until(Duration::from_secs(5), || !list(&d.sock).rows.is_empty()),
        "{:?}",
        list(&d.sock)
    );
    let l = list(&d.sock);
    let keys: Vec<&str> = l.rows.iter().map(InboxRow::key).collect();
    assert_eq!(
        keys,
        ["pr:owner/repo#12", "pr:owner/other#7", "pr:owner/repo#30"]
    );
    assert!(
        matches!(l.github, GithubStatus::Ok { .. }),
        "{:?}",
        l.github
    );
    assert_eq!(action(&d.sock), 3);
}

#[test]
fn signed_out_gh_reports_not_connected() {
    let dir = tempfile::tempdir().unwrap();
    let gh = fake_gh(dir.path(), "echo 'gh auth login' >&2\nexit 4");
    let d = daemon_with_gh(dir, vec![gh]);
    assert!(until(Duration::from_secs(5), || list(&d.sock).github
        == GithubStatus::NotConnected));
    assert!(list(&d.sock).rows.is_empty());
}

#[test]
fn github_is_off_without_candidates() {
    let d = daemon_in(tempfile::tempdir().unwrap());
    thread::sleep(Duration::from_millis(400));
    assert_eq!(list(&d.sock).github, GithubStatus::Off);
}

fn hide(sock: &Path, repo: &str, hidden: bool) -> Response {
    ask(
        sock,
        &Request::InboxHideRepo {
            repo: repo.into(),
            hidden,
        },
    )
}

fn pr_keys(l: &InboxList) -> Vec<String> {
    l.rows.iter().map(|r| r.key().to_string()).collect()
}

#[test]
fn hidden_repo_leaves_both_lists_and_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/inbox/fixtures/github.json"
    );
    let gh = fake_gh(dir.path(), &format!("cat '{fixture}'"));
    let mut d = daemon_with_gh(dir, vec![gh.clone()]);
    assert!(until(Duration::from_secs(5), || list(&d.sock).rows.len() == 3));
    for bad in ["", "owner", "owner/repo/x", "../etc", &"o".repeat(300)] {
        assert!(
            matches!(hide(&d.sock, bad, true), Response::Error(_)),
            "{bad}"
        );
    }
    // owner/repo has a review request and a PR of the user's: both go at once, no poll needed.
    assert_eq!(
        hide(&d.sock, "Owner/Repo", true),
        Response::Done("hidden".into())
    );
    let l = list(&d.sock);
    assert_eq!(pr_keys(&l), ["pr:owner/other#7"]);
    assert_eq!(l.hidden_repos, ["Owner/Repo"]);
    assert_eq!(action(&d.sock), 1);

    // After a restart the first fetch is filtered by the stored list.
    d.handle.take().unwrap().shutdown();
    let dir = std::mem::replace(&mut d.dir, tempfile::tempdir().unwrap());
    let again = daemon_with_gh(dir, vec![gh]);
    assert!(until(Duration::from_secs(5), || matches!(
        list(&again.sock).github,
        GithubStatus::Ok { .. }
    )));
    let l = list(&again.sock);
    assert_eq!(pr_keys(&l), ["pr:owner/other#7"]);
    assert_eq!(l.hidden_repos, ["Owner/Repo"]);

    assert_eq!(
        hide(&again.sock, "owner/repo", false),
        Response::Done("shown".into())
    );
    assert_eq!(list(&again.sock).rows.len(), 3);
    assert!(list(&again.sock).hidden_repos.is_empty());
}
