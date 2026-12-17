//! `breather storage`: scans and cleans the disk through `breather-storage`, then hands the report to breatherd.

pub mod lock;
pub mod stop;
mod text;

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use breather_proto::storage::{Action, CategoryKind, Pending, Report, Skip, Unit};
use breather_proto::{Request, Response};
use breather_storage::clean::{self, Env};

use crate::client::{self, ClientError};

pub use text::render;

/// Reports can be large; the daemon writes them to SQLite before answering.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

pub enum Cmd {
    /// Print the newest report breatherd holds.
    Show,
    Scan,
    Clean {
        dry_run: bool,
    },
    Act {
        path: PathBuf,
        action: Action,
    },
    /// Remove category entries the user confirmed; each is re-checked first.
    Remove {
        kind: CategoryKind,
        paths: Vec<PathBuf>,
        bulk: bool,
    },
    /// Turn breatherd's automatic runs on or off.
    Auto {
        enabled: bool,
    },
    /// Record that the user read a dry run: Breather.app then offers a real clean.
    Reviewed {
        /// `None` only shows the state.
        reviewed: Option<bool>,
    },
}

/// What to print and the exit code. `warn` goes to stderr and does not fail the run.
pub struct Done {
    pub out: String,
    pub warn: Option<String>,
    pub code: u8,
}

impl Done {
    fn fail(code: u8, out: String) -> Self {
        Self {
            out,
            warn: None,
            code,
        }
    }
}

/// Exit code when another `breather storage` run holds the lock.
pub const BUSY: u8 = 3;

/// `sock` is `<breatherd home>/breatherd.sock`; the run lock is `<breatherd home>/storage/run.lock`. Every run
/// that reads or changes disk state takes it, dry runs too, so two never overlap.
pub fn execute(cmd: Cmd, env: &Env, sock: &Path) -> Done {
    match cmd {
        Cmd::Show => return show(sock),
        Cmd::Auto { enabled } => return auto(sock, Some(enabled)),
        Cmd::Reviewed { reviewed: yes } => return reviewed(sock, yes),
        _ => {}
    }
    let home = sock.parent().unwrap_or(Path::new("/"));
    let _held = match lock::RunLock::take(&home.join("storage/run.lock")) {
        Ok(Some(held)) => held,
        Ok(None) => {
            return Done::fail(
                BUSY,
                "another storage run is in progress; nothing was done\n".into(),
            );
        }
        Err(e) => {
            return Done::fail(
                1,
                format!("breather: taking the storage run lock failed: {e}\n"),
            );
        }
    };
    match cmd {
        Cmd::Show => show(sock),
        Cmd::Auto { enabled } => auto(sock, Some(enabled)),
        Cmd::Reviewed { reviewed: yes } => reviewed(sock, yes),
        Cmd::Scan => finish(clean::scan(env), sock, 0),
        Cmd::Clean { dry_run } => finish(clean::clean(env, dry_run), sock, 0),
        Cmd::Act { path, action } => act(env, &path, action, sock),
        Cmd::Remove { kind, paths, bulk } => remove(env, kind, &paths, bulk, sock),
    }
}

/// Paths are taken as given: one that is not already canonical is refused, not resolved.
fn remove(env: &Env, kind: CategoryKind, paths: &[PathBuf], bulk: bool, sock: &Path) -> Done {
    match clean::remove(env, kind, paths, bulk) {
        Ok(report) => {
            let all = report.steps.iter().all(|s| s.skipped.is_none());
            finish(report, sock, if all { 0 } else { 1 })
        }
        Err(e) => Done::fail(1, format!("nothing was removed: {e}\n")),
    }
}

/// Transcript results kept between runs: `<breatherd home>/storage/session-index.json`.
pub fn session_cache(sock: &Path) -> Option<PathBuf> {
    sock.parent().map(|h| h.join("storage/session-index.json"))
}

/// Where breatherd's running jobs work; `None` when it could not say.
pub fn running_cwds(sock: &Path) -> Option<Vec<PathBuf>> {
    match client::request(sock, &Request::Jobs) {
        Ok(Response::Jobs { running, .. }) => {
            Some(running.into_iter().map(|j| PathBuf::from(j.cwd)).collect())
        }
        _ => None,
    }
}

/// Reads or sets automatic runs; the answer is the state breatherd now holds.
fn auto(sock: &Path, enabled: Option<bool>) -> Done {
    match client::request(sock, &Request::StorageAuto { enabled }) {
        Ok(Response::StorageAuto { enabled }) => Done::fail(0, auto_line(enabled)),
        Ok(Response::Error(msg)) => Done::fail(1, format!("breatherd: {msg}\n")),
        Ok(_) => Done::fail(1, "breatherd: unexpected response\n".into()),
        Err(ClientError::NotRunning) => Done::fail(2, "breatherd is not running\n".into()),
        Err(e) => Done::fail(1, format!("breather: {e}\n")),
    }
}

fn reviewed(sock: &Path, yes: Option<bool>) -> Done {
    match yes {
        Some(true) => approve(
            sock,
            io::stdin().is_terminal(),
            &mut io::stdin().lock(),
            &mut io::stdout(),
        ),
        Some(false) => match ask_reviewed(sock, Some(false), None) {
            Ok(state) => Done::fail(0, state_lines(&state)),
            Err(done) => done,
        },
        None => match ask_reviewed(sock, None, None) {
            Ok(state) => Done::fail(0, state_lines(&state)),
            Err(done) => done,
        },
    }
}

/// What breatherd holds about approval.
struct Approval {
    reviewed: bool,
    approved: Vec<Unit>,
    pending: Option<Pending>,
}

fn ask_reviewed(sock: &Path, set: Option<bool>, dry_run_ms: Option<i64>) -> Result<Approval, Done> {
    let req = Request::StorageReviewed {
        reviewed: set,
        dry_run_ms,
    };
    match client::request(sock, &req) {
        Ok(Response::StorageReviewed {
            reviewed,
            approved,
            pending,
        }) => Ok(Approval {
            reviewed,
            approved,
            pending,
        }),
        Ok(Response::Error(msg)) => Err(Done::fail(1, format!("breatherd: {msg}\n"))),
        Ok(_) => Err(Done::fail(1, "breatherd: unexpected response\n".into())),
        Err(ClientError::NotRunning) => Err(Done::fail(2, "breatherd is not running\n".into())),
        Err(e) => Err(Done::fail(1, format!("breather: {e}\n"))),
    }
}

fn state_lines(state: &Approval) -> String {
    let yes = if state.reviewed { "yes" } else { "no" };
    let waiting = state.pending.as_ref().map_or(0, |p| {
        p.units
            .iter()
            .filter(|u| !state.approved.contains(u))
            .count()
    });
    format!(
        "dry run reviewed: {yes}\napproved units: {}\nwaiting for approval: {waiting}\n",
        state.approved.len()
    )
}

/// `reviewed on`: only at a terminal, after showing what the dry run listed and reading
/// "yes". Breather.app has its own button.
pub fn approve(
    sock: &Path,
    at_terminal: bool,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Done {
    if !at_terminal {
        return Done::fail(
            1,
            "only the user approves deletion, at their own terminal or in Breather.app\n".into(),
        );
    }
    let pending = match ask_reviewed(sock, None, None) {
        Ok(Approval {
            pending: Some(p), ..
        }) => p,
        Ok(_) => {
            return Done::fail(
                1,
                "no dry run in the last 7 days: run `breather storage clean --dry-run` first\n"
                    .into(),
            );
        }
        Err(done) => return done,
    };
    let listed = if pending.units.is_empty() {
        "It names no new units to remove.\n".into()
    } else {
        let paths: String = pending
            .units
            .iter()
            .map(|u| format!("  {}\n", u.path))
            .collect();
        format!("The cleanup may then remove:\n{paths}")
    };
    let also = "Yes also lets real and automatic cleans run: finished worktrees and caches too.\n\
                An approval of listed paths lasts 7 days from the dry run.\n";
    let asked = write!(out, "{listed}{also}Type yes to approve: ").and_then(|()| out.flush());
    let mut answer = String::new();
    if asked.is_err() || input.read_line(&mut answer).is_err() || answer.trim() != "yes" {
        return Done::fail(1, "\nnothing changed\n".into());
    }
    match ask_reviewed(sock, Some(true), Some(pending.dry_run_ms)) {
        Ok(state) => Done::fail(0, state_lines(&state)),
        Err(done) => done,
    }
}

/// The units a clean may remove; none when the flag is off or breatherd could not say.
pub fn approved_units(sock: &Path) -> Vec<Unit> {
    match ask_reviewed(sock, None, None) {
        Ok(state) if state.reviewed => state.approved,
        _ => Vec::new(),
    }
}

fn auto_line(on: bool) -> String {
    if on {
        "automatic runs: on (turn off with: breather storage auto off)\n".into()
    } else {
        "automatic runs: off (turn on with: breather storage auto on)\n".into()
    }
}

/// The newest report, then whether automatic runs are on.
fn show(sock: &Path) -> Done {
    let mut done = show_report(sock);
    if done.code == 0 {
        let state = auto(sock, None);
        done.out.push_str(&state.out);
        done.code = state.code;
    }
    done
}

fn show_report(sock: &Path) -> Done {
    match client::request(sock, &Request::StorageReport) {
        Ok(Response::StorageReport(Some(report))) => Done::fail(0, render(&report)),
        Ok(Response::StorageReport(None)) => Done::fail(0, "no storage report yet\n".into()),
        Ok(Response::Error(msg)) => Done::fail(1, format!("breatherd: {msg}\n")),
        Ok(_) => Done::fail(1, "breatherd: unexpected response\n".into()),
        Err(ClientError::NotRunning) => Done::fail(2, "breatherd is not running\n".into()),
        Err(e) => Done::fail(1, format!("breather: {e}\n")),
    }
}

fn act(env: &Env, path: &Path, action: Action, sock: &Path) -> Done {
    let Ok(path) = std::fs::canonicalize(path) else {
        return Done::fail(1, format!("no such worktree: {}\n", path.display()));
    };
    let report = clean::act(env, &path, action);
    let not_a_worktree = report
        .steps
        .iter()
        .any(|s| s.skipped == Some(Skip::NotAWorktree));
    if not_a_worktree {
        return Done::fail(
            1,
            format!("not a worktree of a readable repo: {}\n", path.display()),
        );
    }
    let code = if text::act_succeeded(&report) { 0 } else { 1 };
    finish(report, sock, code)
}

/// Prints the whole report and stores it, bounded, in breatherd; breatherd being down only warns,
/// the work is done.
fn finish(report: Report, sock: &Path, code: u8) -> Done {
    let out = render(&report);
    let write = Request::StorageWrite(report.bounded());
    let warn = match client::request_with_timeout(sock, &write, WRITE_TIMEOUT) {
        Ok(Response::Done(_)) => None,
        Ok(Response::Error(msg)) => Some(format!("breatherd did not save the report: {msg}")),
        Ok(_) => Some("breatherd did not save the report: unexpected response".into()),
        Err(ClientError::NotRunning) => {
            Some("breatherd is not running; the report was not saved".into())
        }
        Err(e) => Some(format!("breatherd did not save the report: {e}")),
    };
    Done { out, warn, code }
}

/// Background QoS for the whole process: low CPU and I/O priority, so a cleanup never
/// competes with the user's work.
pub fn background() {
    #[cfg(target_os = "macos")]
    // SAFETY: setpriority only changes this process's scheduling class.
    unsafe {
        libc::setpriority(libc::PRIO_DARWIN_PROCESS, 0, libc::PRIO_DARWIN_BG);
    }
}
