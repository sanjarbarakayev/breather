//! Pull requests that wait on the user, read through the `gh` CLI (which owns the login).

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use breather_proto::inbox::{PrReason, PrRow};
use breather_storage::sessions::iso_ms;
use serde_json::Value;

pub const QUERY: &str = "query($rr: String!, $mine: String!) {
  rr: search(query: $rr, type: ISSUE, first: 50) { nodes { ... on PullRequest {
    number title url updatedAt repository { nameWithOwner }
    timelineItems(last: 1, itemTypes: [REVIEW_REQUESTED_EVENT]) { nodes { ... on ReviewRequestedEvent { createdAt } } } } } }
  mine: search(query: $mine, type: ISSUE, first: 50) { nodes { ... on PullRequest {
    number title url updatedAt reviewDecision repository { nameWithOwner }
    reviews(last: 1, states: [CHANGES_REQUESTED]) { nodes { submittedAt } } } } }
}";
pub const RR: &str = "is:open is:pr review-requested:@me archived:false";
pub const MINE: &str = "is:open is:pr author:@me archived:false";

/// Rows listed at once, both lists together.
pub const MAX_ROWS: usize = 50;
/// Rows kept per list from one answer; matches the query's `first: 50`.
pub const MAX_PER_LIST: usize = 50;
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
const STDOUT_CAP: usize = 2 * 1024 * 1024;
const STDERR_CAP: usize = 64 * 1024;
const NOT_SIGNED_IN: i32 = 4;
const POLL: Duration = Duration::from_millis(20);
const OK_EVERY_MS: i64 = 5 * 60 * 1000;
const BACKOFF_CAP_MS: i64 = 30 * 60 * 1000;

#[derive(Debug, PartialEq)]
pub enum GhError {
    NotConnected,
    Failed(String),
}

/// The first existing executable file among `candidates`.
pub fn find_gh(candidates: &[PathBuf]) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    candidates
        .iter()
        .find(|p| {
            std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .cloned()
}

pub fn fetch(gh: &Path, timeout: Duration) -> Result<Vec<PrRow>, GhError> {
    fetch_until(gh, timeout, &|| false)
}

/// Like `fetch`, and gives up (killing `gh`) as soon as `stop` is true.
pub fn fetch_until(
    gh: &Path,
    timeout: Duration,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<PrRow>, GhError> {
    let mut child = Command::new(gh)
        .args(["api", "graphql", "-f"])
        .arg(format!("query={QUERY}"))
        .arg("-f")
        .arg(format!("rr={RR}"))
        .arg("-f")
        .arg(format!("mine={MINE}"))
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Own process group, so a timeout kills gh's helpers too.
        .process_group(0)
        .spawn()
        .map_err(|e| GhError::Failed(format!("spawn: {:?}", e.kind())))?;
    let out = reader(child.stdout.take(), STDOUT_CAP);
    let err = reader(child.stderr.take(), STDERR_CAP);
    let deadline = Instant::now() + timeout;
    loop {
        match exited(&child) {
            Ok(true) => break,
            Ok(false) if stop() => return Err(abort(&mut child, "stopping")),
            Ok(false) if Instant::now() >= deadline => return Err(abort(&mut child, "timed out")),
            Ok(false) => thread::sleep(POLL),
            Err(e) => return Err(abort(&mut child, &format!("wait: {:?}", e.kind()))),
        }
    }
    // gh is done but not reaped, so its group id still names only its own helpers: clear any
    // left holding the pipes, then reap.
    kill_group(&child);
    let status = child
        .wait()
        .map_err(|e| GhError::Failed(format!("wait: {:?}", e.kind())))?;
    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    let signed_out = status.code() == Some(NOT_SIGNED_IN) || contains(&err, b"gh auth login");
    if !status.success() && signed_out {
        return Err(GhError::NotConnected);
    }
    if !status.success() {
        return Err(GhError::Failed(match status.code() {
            Some(c) => format!("exit {c}"),
            None => "killed by a signal".into(),
        }));
    }
    if out.len() > STDOUT_CAP {
        return Err(GhError::Failed("answer too large".into()));
    }
    let text = std::str::from_utf8(&out).map_err(|_| GhError::Failed("answer not utf-8".into()))?;
    parse(text).map_err(GhError::Failed)
}

/// Reads up to `cap` + 1 bytes, so an oversized answer is detectable; then closes the pipe.
fn reader<R: Read + Send + 'static>(pipe: Option<R>, cap: usize) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = pipe {
            let _ = p.take(cap as u64 + 1).read_to_end(&mut buf);
        }
        buf
    })
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// True once `gh` has exited; leaves it unreaped (WNOWAIT) so its pid cannot be reused yet.
fn exited(child: &Child) -> std::io::Result<bool> {
    // SAFETY: zeroed is a valid siginfo_t; waitid only writes into it.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
    // SAFETY: the pid is this function's own unreaped child; `info` is a live local.
    let rc = unsafe { libc::waitid(libc::P_PID, child.id() as libc::id_t, &mut info, flags) };
    if rc == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(info.si_pid != 0)
}

fn kill_group(child: &Child) {
    // SAFETY: the pid is this function's own child, started as its own process group leader.
    unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
}

/// Kills the whole group and reaps `gh`; the reader threads end by themselves once the pipes close.
fn abort(child: &mut Child, why: &str) -> GhError {
    kill_group(child);
    let _ = child.kill();
    let _ = child.wait();
    GhError::Failed(why.into())
}

/// Review requests first, then the user's PRs with changes requested; one row per PR, each list
/// capped at `MAX_PER_LIST`. The listed total is capped later by `visible`, after hidden repos go.
pub fn parse(json: &str) -> Result<Vec<PrRow>, String> {
    let v: Value = serde_json::from_str(json).map_err(|_| "answer is not json".to_string())?;
    let data = v.get("data").filter(|d| d.is_object());
    let Some(data) = data else {
        return Err("answer has no data".into());
    };
    let nodes = |name: &str| -> Vec<&Value> {
        data.pointer(&format!("/{name}/nodes"))
            .and_then(Value::as_array)
            .map(|a| a.iter().collect())
            .unwrap_or_default()
    };
    let mut rows: Vec<PrRow> = Vec::new();
    for n in nodes("rr").into_iter().take(MAX_PER_LIST) {
        let since = n
            .pointer("/timelineItems/nodes")
            .and_then(Value::as_array)
            .and_then(|a| a.last())
            .and_then(|e| e.get("createdAt"))
            .or_else(|| n.get("updatedAt"))
            .and_then(Value::as_str)
            .and_then(iso_ms)
            .unwrap_or(0);
        push(&mut rows, n, PrReason::ReviewRequested, since);
    }
    let changes = nodes("mine")
        .into_iter()
        .filter(|n| n.get("reviewDecision").and_then(Value::as_str) == Some("CHANGES_REQUESTED"))
        .take(MAX_PER_LIST);
    for n in changes {
        let since = n
            .pointer("/reviews/nodes/0/submittedAt")
            .or_else(|| n.get("updatedAt"))
            .and_then(Value::as_str)
            .and_then(iso_ms)
            .unwrap_or(0);
        push(&mut rows, n, PrReason::ChangesRequested, since);
    }
    Ok(rows)
}

/// The rows to list: hidden repos dropped first, then at most `MAX_ROWS`, with each list
/// guaranteed half the room so a long one cannot push the other out.
pub fn visible<'a>(prs: &'a [PrRow], hidden: &dyn Fn(&str) -> bool) -> Vec<&'a PrRow> {
    let (rr, cr): (Vec<&PrRow>, Vec<&PrRow>) = prs
        .iter()
        .filter(|p| !hidden(&p.repo))
        .partition(|p| p.reason == PrReason::ReviewRequested);
    let rr_take = rr.len().min(MAX_ROWS - cr.len().min(MAX_ROWS / 2));
    let cr_take = cr.len().min(MAX_ROWS - rr_take);
    rr.into_iter()
        .take(rr_take)
        .chain(cr.into_iter().take(cr_take))
        .collect()
}

fn push(rows: &mut Vec<PrRow>, n: &Value, reason: PrReason, since_ms: i64) {
    let text = |p: &str| n.pointer(p).and_then(Value::as_str);
    let (Some(number), Some(repo), Some(url)) = (
        n.get("number").and_then(Value::as_u64),
        text("/repository/nameWithOwner"),
        text("/url"),
    ) else {
        return;
    };
    let key = format!("pr:{repo}#{number}");
    if rows.iter().any(|r| r.key == key) {
        return;
    }
    rows.push(PrRow {
        key,
        repo: repo.into(),
        number,
        title: text("/title").unwrap_or_default().into(),
        url: url.into(),
        reason,
        since_ms,
    });
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Success,
    NotConnected,
    Failed,
}

#[derive(Default)]
pub struct Schedule {
    failures: u32,
}

impl Schedule {
    /// When the next call is due, given how this one ended.
    pub fn next_after(&mut self, now_ms: i64, outcome: Outcome) -> i64 {
        match outcome {
            Outcome::Success | Outcome::NotConnected => {
                self.failures = 0;
                now_ms + OK_EVERY_MS
            }
            Outcome::Failed => {
                self.failures = self.failures.saturating_add(1);
                let wait = OK_EVERY_MS.saturating_mul(1 << self.failures.min(10));
                now_ms + wait.min(BACKOFF_CAP_MS)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const FIXTURE: &str = include_str!("fixtures/github.json");

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn gone(pid: i32) -> bool {
        let out = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let s = String::from_utf8_lossy(&out.stdout);
        s.trim().is_empty() || s.trim().starts_with('Z')
    }

    #[test]
    fn parses_review_requests_and_changes_requested() {
        let rows = parse(FIXTURE).unwrap();
        let keys: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(
            keys,
            ["pr:owner/repo#12", "pr:owner/other#7", "pr:owner/repo#30"]
        );
        assert_eq!(rows[0].reason, PrReason::ReviewRequested);
        assert_eq!(rows[0].title, "Add login form");
        assert_eq!(rows[0].url, "https://github.com/owner/repo/pull/12");
        assert_eq!(rows[0].number, 12);
        assert_eq!(rows[0].repo, "owner/repo");
        // Newest review request, not the PR's updatedAt.
        assert_eq!(rows[0].since_ms, iso_ms("2026-12-09T10:00:00Z").unwrap());
        // No request event: falls back to updatedAt.
        assert_eq!(
            rows[1].since_ms,
            iso_ms("2026-12-11T09:30:00.000Z").unwrap()
        );
        assert_eq!(rows[2].reason, PrReason::ChangesRequested);
        assert_eq!(rows[2].since_ms, iso_ms("2026-12-12T12:00:00Z").unwrap());
    }

    #[test]
    fn duplicate_pr_listed_once() {
        let rows = parse(FIXTURE).unwrap();
        let twelve: Vec<_> = rows.iter().filter(|r| r.number == 12).collect();
        assert_eq!(twelve.len(), 1);
        assert_eq!(twelve[0].reason, PrReason::ReviewRequested);
    }

    fn answer(rr: usize, mine: usize) -> String {
        let node = |n: usize| {
            serde_json::json!({
                "number": n, "title": "t", "url": "u", "updatedAt": "2026-12-01T00:00:00Z",
                "repository": { "nameWithOwner": "o/r" },
                "timelineItems": { "nodes": [] },
            })
        };
        let mine_node = |n: usize| {
            serde_json::json!({
                "number": n, "title": "t", "url": "u", "reviewDecision": "CHANGES_REQUESTED",
                "repository": { "nameWithOwner": "o/r" },
                "reviews": { "nodes": [ { "submittedAt": "2026-12-01T00:00:00Z" } ] },
            })
        };
        serde_json::json!({ "data": {
            "rr": { "nodes": (1..=rr).map(node).collect::<Vec<_>>() },
            "mine": { "nodes": (1000..1000 + mine).map(mine_node).collect::<Vec<_>>() },
        }})
        .to_string()
    }

    fn count(rows: &[&PrRow], reason: PrReason) -> usize {
        rows.iter().filter(|r| r.reason == reason).count()
    }

    #[test]
    fn each_list_is_capped_on_its_own_when_parsed() {
        let rows = parse(&answer(60, 60)).unwrap();
        assert_eq!(rows.len(), 2 * MAX_PER_LIST);
        let all: Vec<&PrRow> = rows.iter().collect();
        assert_eq!(count(&all, PrReason::ReviewRequested), MAX_PER_LIST);
        assert_eq!(count(&all, PrReason::ChangesRequested), MAX_PER_LIST);
    }

    #[test]
    fn changes_requested_rows_survive_fifty_review_requests() {
        let rows = parse(&answer(50, 3)).unwrap();
        let shown = visible(&rows, &|_| false);
        assert_eq!(shown.len(), MAX_ROWS);
        assert_eq!(count(&shown, PrReason::ChangesRequested), 3);
        assert_eq!(count(&shown, PrReason::ReviewRequested), MAX_ROWS - 3);
        // Both lists full: each keeps half.
        let rows = parse(&answer(50, 50)).unwrap();
        let shown = visible(&rows, &|_| false);
        assert_eq!(count(&shown, PrReason::ReviewRequested), MAX_ROWS / 2);
        assert_eq!(count(&shown, PrReason::ChangesRequested), MAX_ROWS / 2);
        // Few review requests leave the rest of the room to changes requested.
        let rows = parse(&answer(2, 50)).unwrap();
        let shown = visible(&rows, &|_| false);
        assert_eq!(count(&shown, PrReason::ReviewRequested), 2);
        assert_eq!(count(&shown, PrReason::ChangesRequested), MAX_ROWS - 2);
    }

    #[test]
    fn hidden_repos_are_dropped_before_the_cap() {
        let mut rows: Vec<PrRow> = parse(&answer(50, 0))
            .unwrap()
            .into_iter()
            .map(|r| PrRow {
                key: format!("pr:acme/noise#{}", r.number),
                repo: "acme/noise".into(),
                ..r
            })
            .collect();
        rows.push(PrRow {
            key: "pr:acme/web#12".into(),
            repo: "acme/web".into(),
            number: 12,
            title: "t".into(),
            url: "u".into(),
            reason: PrReason::ReviewRequested,
            since_ms: 0,
        });
        let shown = visible(&rows, &|repo| repo == "acme/noise");
        let keys: Vec<&str> = shown.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["pr:acme/web#12"]);
    }

    #[test]
    fn unreadable_answers_are_errors() {
        assert!(parse("not json").is_err());
        assert!(parse(r#"{"errors":[{"message":"x"}],"data":null}"#).is_err());
    }

    #[test]
    fn schedule_backs_off_to_thirty_minutes_and_resets() {
        const MIN: i64 = 60_000;
        let mut s = Schedule::default();
        assert_eq!(s.next_after(0, Outcome::Success), 5 * MIN);
        assert_eq!(s.next_after(0, Outcome::Failed), 10 * MIN);
        assert_eq!(s.next_after(0, Outcome::Failed), 20 * MIN);
        assert_eq!(s.next_after(0, Outcome::Failed), 30 * MIN);
        assert_eq!(s.next_after(0, Outcome::Failed), 30 * MIN);
        assert_eq!(s.next_after(100, Outcome::Success), 100 + 5 * MIN);
        assert_eq!(s.next_after(0, Outcome::Failed), 10 * MIN);
        assert_eq!(s.next_after(0, Outcome::NotConnected), 5 * MIN);
        assert_eq!(s.next_after(0, Outcome::Failed), 10 * MIN);
    }

    #[test]
    fn find_gh_takes_the_first_executable_file() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain");
        std::fs::write(&plain, "x").unwrap();
        let exe = script(dir.path(), "gh", "true");
        let missing = dir.path().join("missing");
        assert_eq!(find_gh(&[missing.clone(), plain, exe.clone()]), Some(exe));
        assert_eq!(find_gh(&[missing]), None);
    }

    #[test]
    fn gh_missing_or_signed_out_is_not_connected() {
        let dir = tempfile::tempdir().unwrap();
        let out = script(
            dir.path(),
            "out",
            "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2\nexit 4",
        );
        assert_eq!(
            fetch(&out, Duration::from_secs(5)),
            Err(GhError::NotConnected)
        );
        let text = script(
            dir.path(),
            "text",
            "echo 'run gh auth login first' >&2\nexit 1",
        );
        assert_eq!(
            fetch(&text, Duration::from_secs(5)),
            Err(GhError::NotConnected)
        );
        let other = script(dir.path(), "other", "echo boom >&2\nexit 1");
        assert!(matches!(
            fetch(&other, Duration::from_secs(5)),
            Err(GhError::Failed(_))
        ));
        let absent = dir.path().join("absent");
        assert!(matches!(
            fetch(&absent, Duration::from_secs(5)),
            Err(GhError::Failed(_))
        ));
    }

    #[test]
    fn fetch_passes_the_query_and_returns_rows() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("answer.json");
        std::fs::write(&fixture, FIXTURE).unwrap();
        let args = dir.path().join("args");
        let gh = script(
            dir.path(),
            "gh",
            &format!(
                "printf '%s\\n' \"$@\" > '{}'\ntest \"$GH_PROMPT_DISABLED\" = 1 || exit 9\ncat '{}'",
                args.display(),
                fixture.display()
            ),
        );
        assert_eq!(fetch(&gh, Duration::from_secs(5)).unwrap().len(), 3);
        let got = std::fs::read_to_string(args).unwrap();
        let lines: Vec<&str> = got.lines().collect();
        assert_eq!(&lines[..3], ["api", "graphql", "-f"]);
        assert!(got.contains(&format!("rr={RR}")));
        assert!(got.contains(&format!("mine={MINE}")));
        assert!(got.contains("query=query($rr: String!"));
    }

    #[test]
    fn oversized_output_fails() {
        let dir = tempfile::tempdir().unwrap();
        let gh = script(
            dir.path(),
            "gh",
            "yes aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa | head -c 3000000",
        );
        assert!(matches!(
            fetch(&gh, Duration::from_secs(10)),
            Err(GhError::Failed(_))
        ));
    }

    #[test]
    fn changes_requested_without_a_review_time_dates_from_the_pr_update() {
        let json = serde_json::json!({ "data": { "rr": { "nodes": [] }, "mine": { "nodes": [ {
            "number": 5, "title": "t", "url": "u", "reviewDecision": "CHANGES_REQUESTED",
            "updatedAt": "2026-12-12T08:00:00Z",
            "repository": { "nameWithOwner": "o/r" },
            "reviews": { "nodes": [] },
        } ] } } })
        .to_string();
        let rows = parse(&json).unwrap();
        assert_eq!(rows[0].since_ms, iso_ms("2026-12-12T08:00:00Z").unwrap());
        assert!(QUERY.contains("number title url updatedAt reviewDecision"));
    }

    #[test]
    fn auth_hint_on_a_successful_call_is_not_signed_out() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("answer.json");
        std::fs::write(&fixture, FIXTURE).unwrap();
        let gh = script(
            dir.path(),
            "gh",
            &format!(
                "echo 'hint: gh auth login --with-token' >&2\ncat '{}'",
                fixture.display()
            ),
        );
        assert_eq!(fetch(&gh, Duration::from_secs(5)).unwrap().len(), 3);
    }

    #[test]
    fn helper_left_by_a_finished_gh_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("answer.json");
        std::fs::write(&fixture, FIXTURE).unwrap();
        let pid = dir.path().join("pid");
        let gh = script(
            dir.path(),
            "gh",
            &format!(
                "cat '{}'\nsleep 60 &\necho $! > '{}'",
                fixture.display(),
                pid.display()
            ),
        );
        let t = Instant::now();
        assert_eq!(fetch(&gh, Duration::from_secs(10)).unwrap().len(), 3);
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        let helper: i32 = std::fs::read_to_string(&pid)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !gone(helper) {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(gone(helper), "helper {helper} left behind");
    }

    #[test]
    fn hanging_gh_is_killed_and_backs_off() {
        let dir = tempfile::tempdir().unwrap();
        let pids = dir.path().join("pids");
        let gh = script(
            dir.path(),
            "gh",
            &format!(
                "echo $$ > '{}'\nsleep 60 &\necho $! >> '{}'\nwait",
                pids.display(),
                pids.display()
            ),
        );
        // A loaded machine can take over a second to start the script; retry until it ran.
        let mut res = Err(GhError::NotConnected);
        for _ in 0..5 {
            let t = Instant::now();
            res = fetch(&gh, Duration::from_secs(1));
            assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
            if std::fs::read_to_string(&pids).is_ok_and(|t| t.lines().count() == 2) {
                break;
            }
        }
        assert!(matches!(res, Err(GhError::Failed(_))));
        let text = std::fs::read_to_string(&pids).unwrap();
        let ids: Vec<i32> = text.lines().map(|l| l.trim().parse().unwrap()).collect();
        assert_eq!(ids.len(), 2);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && !ids.iter().all(|p| gone(*p)) {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(ids.iter().all(|p| gone(*p)), "left behind: {ids:?}");
        let mut s = Schedule::default();
        assert_eq!(s.next_after(0, Outcome::Failed), 10 * 60_000);
    }
}
