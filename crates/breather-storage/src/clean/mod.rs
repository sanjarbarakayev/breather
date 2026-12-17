//! `scan`, `clean` and on-click `act`: every freed byte is measured with statvfs.
//!
//! Each removal re-reads the worktree's facts and judges them on the spot; only
//! a fresh `Delete` verdict proceeds, and only after its summary is archived.

mod apps;
mod caches;
mod entries;
mod guard;
mod lighten;
mod remove;
mod roots;
mod rust_target;
mod scan;
mod snapshot;
mod snooze;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_act;
#[cfg(test)]
mod tests_caches;
#[cfg(test)]
mod tests_dry;
#[cfg(test)]
mod tests_entries;
#[cfg(test)]
mod tests_guard;
#[cfg(test)]
mod tests_remove;
#[cfg(test)]
mod tests_rust_target;
#[cfg(test)]
mod tests_unlink;
mod touched;
mod unlink;
mod worktree;

use std::collections::HashSet;
use std::ffi::CString;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::report::{Report, RunKind, Skip, StepKind, StepResult, Unit, WorktreeRow};
use crate::sessions::{DesktopMemo, SessionRoots};
use crate::tools::{Tool, ToolError, Tools};
use crate::trace;

pub use remove::{REMOVE_MAX, RemoveError, remove};
pub use roots::{CONFIG_FILE, DEFAULT_ROOTS};
pub use rust_target::{RUST_CAP_ABOVE, RUST_TRIM_ABOVE};
pub use scan::scan;
pub use snooze::{SNOOZE_FILE, snoozes};
pub use worktree::act;

pub const GIB: u64 = 1 << 30;
/// `clean` stops once disk free is above this.
pub const STOP_ABOVE: u64 = 40 * GIB;
/// Build caches and DerivedData untouched this long are removed.
pub const UNTOUCHED_MS: i64 = breather_proto::storage::STALE_DAYS * 86_400_000;
/// What "lighten" removes, when git reports the folder as ignored.
pub const LIGHTEN_DIRS: [&str; 5] = ["node_modules", ".next", "dist", ".turbo", "target"];

/// Where to look, which tools to use, and the injectable clock and disk gauge.
pub struct Env {
    pub home: PathBuf,
    /// Folders searched for repos; empty when the config was unusable.
    pub dev_roots: Vec<PathBuf>,
    /// Why `~/.breather/config.toml` was not used, for the report log.
    pub config_problem: Option<String>,
    pub extra_roots: Vec<PathBuf>,
    pub archive_root: PathBuf,
    pub sessions: SessionRoots,
    /// Desktop records read once per run and reused by every re-check.
    pub desktop_memo: DesktopMemo,
    pub npm_cache: PathBuf,
    pub derived_data: PathBuf,
    pub library_caches: PathBuf,
    pub playwright_browsers: PathBuf,
    pub stremio_cache: PathBuf,
    /// Searched one level deep for `.app` bundles, to name Library/Caches entries.
    pub app_dirs: Vec<PathBuf>,
    pub tools: Tools,
    pub clock: Box<dyn Fn() -> i64>,
    /// Bytes free on the data volume; `None` when the reading failed.
    pub free_space: Box<dyn Fn() -> Option<u64>>,
    /// True once the run should stop (a SIGTERM to `breather storage remove`).
    pub stopped: Box<dyn Fn() -> bool>,
    /// What the trim may delete: the units of the dry run the user approved. It lists the rest.
    pub rust_approved: HashSet<Unit>,
    /// Whether the cap may delete; nothing turns it on yet.
    pub rust_cap_live: bool,
    /// A cargo `target/` larger than this is trimmed.
    pub rust_trim_above: u64,
    /// Still larger than this after the trim: the largest profile goes, once idle.
    pub rust_cap_above: u64,
    /// Working folders of the jobs running now; `None` when breatherd could not say.
    pub running_cwds: Box<dyn Fn() -> Option<Vec<PathBuf>>>,
    /// Limit for one cleanup tool run (`pnpm store prune`, `docker builder prune`).
    pub step_timeout: Duration,
}

impl Env {
    pub fn for_home(home: &Path) -> Env {
        let disk = home.to_path_buf();
        let roots = roots::load(home);
        Env {
            home: home.to_path_buf(),
            dev_roots: roots.roots,
            config_problem: roots.problem,
            extra_roots: vec![
                home.join(".codex/worktrees"),
                home.join(".gitbutler-worktrees"),
            ],
            archive_root: home.join(".breather/storage/archive"),
            sessions: SessionRoots::for_home(home),
            desktop_memo: DesktopMemo::default(),
            npm_cache: home.join(".npm/_cacache"),
            derived_data: home.join("Library/Developer/Xcode/DerivedData"),
            library_caches: home.join("Library/Caches"),
            playwright_browsers: home.join("Library/Caches/ms-playwright"),
            stremio_cache: home.join("Library/Application Support/stremio-server/stremio-cache"),
            app_dirs: vec![PathBuf::from("/Applications"), home.join("Applications")],
            tools: Tools::resolve(),
            clock: Box::new(crate::facts::now_ms),
            free_space: Box::new(move || disk_free(&disk)),
            stopped: Box::new(|| false),
            rust_approved: HashSet::new(),
            rust_cap_live: false,
            rust_trim_above: RUST_TRIM_ABOVE,
            // `RUST_CAP_ABOVE` once approved: `CLAUDE.md` forbids it today.
            rust_cap_above: u64::MAX,
            running_cwds: Box::new(|| None),
            step_timeout: Duration::from_secs(20 * 60),
        }
    }

    fn free(&self) -> Option<u64> {
        (self.free_space)()
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }
}

/// Bytes available to an unprivileged user on the volume holding `path`.
pub fn disk_free(path: &Path) -> Option<u64> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st = MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `c` is a valid C string and `st` is writable storage for one statvfs.
    if unsafe { libc::statvfs(c.as_ptr(), st.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs returned 0, so it filled the struct.
    let st = unsafe { st.assume_init() };
    Some(u64::from(st.f_bavail).saturating_mul(st.f_frsize))
}

pub fn clean(env: &Env, dry_run: bool) -> Report {
    let scanned = scan(env);
    clean_after(env, &scanned, dry_run)
}

/// Cleans using the worktree rows of an earlier scan; each is re-checked on the
/// spot. Steps run in the plan's order. Every step except safe worktree removal
/// is skipped once disk free is above 40 GB (merged, clean agent
/// worktrees go on every run); an unreadable disk counts as below the line.
///
/// A dry run keeps one reading, `free_after` ("free now"): other writers move the
/// disk meanwhile, so a before/after pair would pass their bytes off as freed.
pub fn clean_after(env: &Env, scanned: &Report, dry_run: bool) -> Report {
    let started_ms = env.now();
    let free_before = if dry_run { None } else { env.free() };
    let mut run = Run {
        env,
        dry_run,
        steps: Vec::new(),
        log: Vec::new(),
        rows: scanned
            .worktrees
            .iter()
            .cloned()
            .map(|r| WorktreeRow { outcome: None, ..r })
            .collect(),
    };
    run.tool_step(StepKind::PnpmStorePrune, Tool::Pnpm, &["store", "prune"]);
    run.tool_step(
        StepKind::NpmCacheClean,
        Tool::Npm,
        &["cache", "clean", "--force"],
    );
    run.tool_step(StepKind::UvCachePrune, Tool::Uv, &["cache", "prune"]);
    trace::time("clean.remove_safe", || worktree::remove_safe(&mut run));
    trace::time("clean.build_caches", || caches::build_caches(&mut run));
    trace::time("clean.rust_target", || rust_target::trim(&mut run));
    trace::time("clean.docker", || caches::docker(&mut run));
    trace::time("clean.derived_data", || caches::derived_data(&mut run));
    trace::time("clean.playwright", || apps::playwright(&mut run));
    trace::time("clean.stremio", || apps::stremio(&mut run));
    trace::time("clean.lighten", || lighten::lighten_idle(&mut run));
    trace::summary();
    Report {
        kind: if dry_run {
            RunKind::DryRun
        } else {
            RunKind::Clean
        },
        started_ms,
        finished_ms: env.now(),
        free_before,
        free_after: env.free(),
        steps: run.steps,
        worktrees: run.rows,
        categories: scanned.categories.clone(),
        log: [scanned.log.clone(), run.log].concat(),
    }
}

struct Run<'a> {
    env: &'a Env,
    dry_run: bool,
    steps: Vec<StepResult>,
    log: Vec<String>,
    rows: Vec<WorktreeRow>,
}

impl Run<'_> {
    fn enough(&self) -> bool {
        self.env.free().is_some_and(|f| f > STOP_ABOVE)
    }

    fn skip(&mut self, kind: StepKind, skip: Skip) {
        self.steps.push(StepResult {
            kind,
            freed_measured: None,
            detail: String::new(),
            skipped: Some(skip),
            paths: Vec::new(),
            entry: None,
            units: Vec::new(),
        });
    }

    /// The common gate of a step: enough free, tool present, dry run.
    fn gate(&mut self, kind: StepKind, tool: Option<Tool>) -> bool {
        let missing = tool.filter(|t| self.env.tools.path(*t).is_none());
        let skip = if self.enough() {
            Some(Skip::EnoughFree)
        } else {
            missing.map(|t| Skip::MissingTool {
                tool: t.name().into(),
            })
        };
        match skip {
            Some(s) => {
                self.skip(kind, s);
                false
            }
            None => true,
        }
    }

    fn tool_step(&mut self, kind: StepKind, tool: Tool, args: &[&str]) {
        if !self.gate(kind, Some(tool)) {
            return;
        }
        if self.dry_run {
            self.skip(kind, Skip::DryRun);
            return;
        }
        let before = self.env.free();
        let (skipped, detail) = run_tool(&self.env.tools, tool, args, self.env.step_timeout);
        self.steps.push(StepResult {
            kind,
            freed_measured: delta(before, self.env.free()),
            detail,
            skipped,
            paths: Vec::new(),
            entry: None,
            units: Vec::new(),
        });
    }
}

/// `None` on success, with the tail of the output (stderr on failure).
fn run_tool(tools: &Tools, tool: Tool, args: &[&str], timeout: Duration) -> (Option<Skip>, String) {
    let name = || tool.name().to_owned();
    match tools.run(tool, args, None, timeout) {
        Ok(out) if out.status.success() => (None, tail(&out.stdout)),
        Ok(out) => (Some(Skip::Failed { tool: name() }), tail(&out.stderr)),
        Err(ToolError::Timeout(_)) => (Some(Skip::Timeout { tool: name() }), String::new()),
        Err(ToolError::Missing(_)) => (Some(Skip::MissingTool { tool: name() }), String::new()),
        Err(e) => (Some(Skip::Failed { tool: name() }), e.to_string()),
    }
}

/// The last lines of a tool's output, for the log.
fn tail(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(5)..].join("\n")
}

/// `None` when either reading failed: unmeasured, never a guess.
fn delta(before: Option<u64>, after: Option<u64>) -> Option<i64> {
    let signed = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
    Some(signed(after?).saturating_sub(signed(before?)))
}
