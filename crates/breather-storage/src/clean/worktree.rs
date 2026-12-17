//! Removing and lightening worktrees: automatic (from `clean`) and on click (`act`).
//!
//! Nothing acts on a scanned row: facts are read again and judged on the spot.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::lighten::lighten;
use super::snapshot::fingerprint;
use super::{Env, Run, delta, snooze};
use crate::archive::{
    ArchiveDir, ArchiveError, check_submodules, write_bundle, write_local_files, write_summary,
};
use crate::facts::{Facts, Git, Kind, ProcessCwds, collect_with, is_worktree_top};
use crate::report::{
    Action, Outcome, Report, RunKind, Skip, StepKind, StepResult, WorktreeRow, row,
};
use crate::sessions::{Probe, SessionIndex, canon, pid_alive};
use crate::tools::Tool;
use crate::verdict::{Reason, Verdict, judge};

// Background I/O makes deleting a large node_modules slow; a kill mid-delete
// leaves a half-removed tree, which facts then keep as not a worktree top.
const REMOVE_TIMEOUT: Duration = Duration::from_secs(3600);

/// Facts read now, with a fresh session index (the worktree's Desktop records
/// read from disk, not the memo) and process list.
pub(super) fn recheck(env: &Env, main: &Path, wt: &Path) -> Facts {
    let probe = Probe {
        now_ms: crate::facts::now_ms(),
        pid_alive: &pid_alive,
    };
    let index = SessionIndex::load_fresh_for(&env.sessions, &probe, &env.desktop_memo, wt);
    let procs = ProcessCwds::scan(&env.tools);
    collect_with(main, wt, &index, &env.tools, main, &procs)
}

/// Rows of `verdicts`, oldest activity first (unknown activity last).
fn oldest_first(rows: &[WorktreeRow], pick: impl Fn(&WorktreeRow) -> bool) -> Vec<usize> {
    let mut order: Vec<usize> = (0..rows.len()).filter(|i| pick(&rows[*i])).collect();
    order.sort_by_key(|i| (rows[*i].last_active_ms.is_none(), rows[*i].last_active_ms));
    order
}

/// Step "safe worktrees": every scanned `Delete`, re-judged, archived, removed
/// without force. Runs on every clean whatever the free space,
/// except for a worktree under an active Keep snooze.
pub(super) fn remove_safe(run: &mut Run) {
    each_row(
        run,
        StepKind::Worktrees,
        false,
        |r| r.verdict == Verdict::Delete,
        remove_auto,
    );
}

/// Acts on the picked rows, oldest first. With `stop`, the step obeys the
/// 40 GB stop line. The step's freed figure is the sum of its rows' figures.
/// An unreadable snooze file skips the whole step (it may hold a Keep).
pub(super) fn each_row(
    run: &mut Run,
    kind: StepKind,
    stop: bool,
    pick: impl Fn(&WorktreeRow) -> bool,
    act: impl Fn(&Env, &WorktreeRow, bool) -> Outcome,
) {
    if stop && !run.gate(kind, None) {
        return;
    }
    if let Err(problem) = snooze::snoozes(&run.env.archive_root) {
        run.log.push(format!("{kind:?} skipped: {problem}"));
        run.skip(kind, Skip::SnoozesUnreadable);
        return;
    }
    let mut freed = (!run.dry_run).then_some(0i64);
    let mut done = 0usize;
    let mut empty = 0usize;
    let order = oldest_first(&run.rows, pick);
    let total = order.len();
    for i in order {
        if stop && run.enough() {
            break;
        }
        let outcome = act(run.env, &run.rows[i], run.dry_run);
        if nothing_to_do(&outcome) {
            empty += 1;
            continue;
        }
        if let Some(row_freed) = outcome_freed(&outcome) {
            freed = freed.zip(row_freed).map(|(a, b)| a.saturating_add(b));
        }
        run.rows[i].outcome = Some(outcome);
        done += 1;
    }
    run.steps.push(StepResult {
        kind,
        freed_measured: freed,
        detail: format!("{done} of {} worktrees handled", total - empty),
        skipped: run.dry_run.then_some(Skip::DryRun),
        paths: Vec::new(),
        entry: None,
        units: Vec::new(),
    });
}

/// A lighten that found no folder: not worth a line in the report.
fn nothing_to_do(o: &Outcome) -> bool {
    match o {
        Outcome::WouldLighten { folders } => folders.is_empty(),
        Outcome::Lightened {
            folders, errors, ..
        } => folders.is_empty() && errors.is_empty(),
        _ => false,
    }
}

/// The measured figure of an outcome that removed something: `Some(None)` when unmeasured.
fn outcome_freed(o: &Outcome) -> Option<Option<i64>> {
    match o {
        Outcome::Removed { freed_measured, .. } | Outcome::Lightened { freed_measured, .. } => {
            Some(*freed_measured)
        }
        _ => None,
    }
}

/// An active Keep snooze, read now rather than from the scan: the user's Keep
/// holds off every automatic action. A snooze file
/// that broke since the step began holds it off too.
pub(super) fn snoozed(env: &Env, r: &WorktreeRow) -> Option<Outcome> {
    match snooze::snoozes(&env.archive_root) {
        Ok(map) => {
            snooze::active(&map, &r.path, env.now()).map(|until_ms| Outcome::Snoozed { until_ms })
        }
        Err(error) => Some(Outcome::SnoozeFailed { error }),
    }
}

fn remove_auto(env: &Env, r: &WorktreeRow, dry_run: bool) -> Outcome {
    if let Some(held) = snoozed(env, r) {
        return held;
    }
    let f = recheck(env, Path::new(&r.repo), Path::new(&r.path));
    let (verdict, reasons) = judge(&f, env.now());
    if verdict != Verdict::Delete {
        return Outcome::Refused { verdict, reasons };
    }
    if dry_run {
        return Outcome::WouldRemove;
    }
    let archive = match archive(env, &f, "merged-clean", false) {
        Ok(dir) => dir,
        Err(e) => {
            return Outcome::ArchiveFailed {
                error: e.to_string(),
            };
        }
    };
    // A commit made since the recheck (on a detached HEAD) would go with the worktree.
    let git = Git { tools: &env.tools };
    let head = git.out(&f.path, &["rev-parse", "--verify", "HEAD"]);
    if head.as_deref().map(str::trim) != Some(f.head.as_str()) {
        return Outcome::ChangedWhileArchiving {
            archive: archive.to_string_lossy().into_owned(),
        };
    }
    remove(env, &f, archive, false)
}

/// Writes the summary, and on click also the bundle and local files.
fn archive(env: &Env, f: &Facts, reason: &str, full: bool) -> Result<PathBuf, ArchiveError> {
    let tools = &env.tools;
    if full {
        check_submodules(f, tools)?;
    }
    let dir = ArchiveDir::create(&env.archive_root, f)?;
    write_summary(&dir, f, reason, tools)?;
    // A squash-merged HEAD counts as merged, yet its own commits are in no ref of base.
    if full || !ancestor_of_base(tools, f) {
        write_bundle(&dir, f, tools)?;
    }
    if full {
        write_local_files(&dir, f, tools)?;
    }
    Ok(dir.path().to_path_buf())
}

/// HEAD is an ancestor of base; false when git cannot tell.
fn ancestor_of_base(tools: &crate::tools::Tools, f: &Facts) -> bool {
    let Some(base) = &f.base else { return false };
    let git = Git { tools };
    let args = [
        "merge-base",
        "--is-ancestor",
        f.head.as_str(),
        base.as_str(),
    ];
    matches!(git.code(&f.repo, &args), Some((0, _)))
}

/// `git worktree remove` (GitButler's through `but`), then drop a merged branch.
fn remove(env: &Env, f: &Facts, archive: PathBuf, force: bool) -> Outcome {
    let tools = &env.tools;
    let wt = f.path.to_string_lossy().into_owned();
    let before = env.free();
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(&wt);
    let removed = if f.kind == Kind::GitButler {
        tools.run(Tool::But, &args, Some(&f.repo), REMOVE_TIMEOUT)
    } else {
        let repo = f.repo.to_string_lossy();
        let mut all = vec!["-c", "core.fsmonitor=false", "-C", &repo];
        all.extend(&args);
        tools.run(Tool::Git, &all, None, REMOVE_TIMEOUT)
    };
    match removed {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            return Outcome::RemoveFailed {
                error: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            };
        }
        Err(e) => {
            return Outcome::RemoveFailed {
                error: e.to_string(),
            };
        }
    }
    // No `worktree prune`: remove drops its own admin dir, and prune would also
    // drop other worktrees' entries (a renamed folder) with their HEAD and reflog.
    let git = Git { tools };
    if let (true, Some(branch)) = (f.in_base, &f.branch) {
        // Only while the branch still points at the archived HEAD.
        let r = format!("refs/heads/{branch}");
        let _ = git.out(&f.repo, &["update-ref", "-d", &r, &f.head]);
    }
    Outcome::Removed {
        archive: archive.to_string_lossy().into_owned(),
        freed_measured: delta(before, env.free()),
    }
}

/// Being used, leased by Claude Desktop or unreadable: no click acts on it.
fn in_use(reasons: &[Reason]) -> bool {
    reasons.iter().any(|r| {
        matches!(
            r,
            Reason::LiveSession | Reason::ProcessInside | Reason::Leased | Reason::Unknown { .. }
        )
    })
}

fn delete_on_click(env: &Env, f: &Facts, verdict: Verdict, reasons: Vec<Reason>) -> Outcome {
    let locked = reasons.contains(&Reason::Locked);
    if f.kind == Kind::Main || locked || in_use(&reasons) {
        return Outcome::Refused { verdict, reasons };
    }
    let Some(saved) = fingerprint(&env.tools, &f.path) else {
        return Outcome::RemoveFailed {
            error: "could not read the worktree's state".into(),
        };
    };
    let archive = match archive(env, f, "on-click", true) {
        Ok(dir) => dir,
        Err(e) => {
            return Outcome::ArchiveFailed {
                error: e.to_string(),
            };
        }
    };
    // Writing the bundle and tar takes time: what is removed must be what was saved.
    if fingerprint(&env.tools, &f.path) != Some(saved) {
        return Outcome::ChangedWhileArchiving {
            archive: archive.to_string_lossy().into_owned(),
        };
    }
    let procs = ProcessCwds::scan(&env.tools);
    if procs.any_inside(&[&f.path]) != Some(false) {
        let reasons = [reasons, vec![Reason::ProcessInside]].concat();
        return Outcome::Refused { verdict, reasons };
    }
    // git refuses untracked or changed files and submodules without force; all are archived now.
    let force = f.uncommitted > 0 || f.hidden > 0 || f.submodules > 0;
    remove(env, f, archive, force)
}

/// The main checkout of the repo `wt` belongs to; `None` unless `wt` is the
/// top of one of that repo's worktrees.
pub(super) fn main_checkout(tools: &crate::tools::Tools, wt: &Path) -> Option<PathBuf> {
    let git = Git { tools };
    let common = git.out(
        wt,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let common = PathBuf::from(common.trim());
    if common.file_name()? != ".git" {
        return None;
    }
    let main = common.parent().map(canon)?;
    is_worktree_top(&git, &main, wt).then_some(main)
}

/// One on-click action on one worktree.
pub fn act(env: &Env, path: &Path, action: Action) -> Report {
    let started_ms = env.now();
    let free_before = env.free();
    let kind = match action {
        Action::Delete => StepKind::Delete,
        Action::Lighten => StepKind::Lighten,
        Action::Keep { .. } => StepKind::Keep,
    };
    let path = canon(path);
    let mut step = StepResult {
        kind,
        freed_measured: None,
        detail: path.to_string_lossy().into_owned(),
        skipped: None,
        paths: Vec::new(),
        entry: None,
        units: Vec::new(),
    };
    let mut rows = Vec::new();
    let mut log = Vec::new();
    match main_checkout(&env.tools, &path) {
        None => step.skipped = Some(Skip::NotAWorktree),
        Some(main) => {
            let f = recheck(env, &main, &path);
            let (verdict, reasons) = judge(&f, env.now());
            let mut r = row(&f, verdict, reasons.clone());
            let outcome = match action {
                Action::Delete => delete_on_click(env, &f, verdict, reasons),
                Action::Lighten if in_use(&reasons) => Outcome::Refused { verdict, reasons },
                Action::Lighten => lighten(env, &f, false),
                Action::Keep { until_ms } => {
                    match snooze::set(&env.archive_root, &f.path, until_ms, env.now()) {
                        Ok(()) => Outcome::Snoozed { until_ms },
                        Err(e) => Outcome::SnoozeFailed {
                            error: e.to_string(),
                        },
                    }
                }
            };
            match snooze::snoozes(&env.archive_root) {
                Ok(map) => r.snoozed_until_ms = snooze::active(&map, &r.path, env.now()),
                Err(problem) => log.push(problem),
            }
            step.freed_measured = outcome_freed(&outcome).unwrap_or(Some(0));
            r.outcome = Some(outcome);
            rows.push(r);
        }
    }
    Report {
        kind: RunKind::Act,
        started_ms,
        finished_ms: env.now(),
        free_before,
        free_after: env.free(),
        steps: vec![step],
        worktrees: rows,
        categories: Vec::new(),
        log,
    }
}
