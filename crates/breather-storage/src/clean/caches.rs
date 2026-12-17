//! Rebuildable data outside worktrees: build caches, Docker, Xcode DerivedData.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use super::guard::holds_home;
use super::{Run, UNTOUCHED_MS, delta, run_tool};
use crate::facts::{MTIME_WALK_LIMIT, newest_mtime_ms};
use crate::report::{Skip, StepKind, StepResult};
use crate::tools::Tool;

const DOCKER_PROBE: Duration = Duration::from_secs(20);
/// How deep under a dev root projects are looked for.
const PROJECT_DEPTH: usize = 3;

/// `.next/cache` and `node_modules/.vite` untouched for 14 days, in projects
/// under the dev roots and in every scanned worktree.
pub(super) fn build_caches(run: &mut Run) {
    let kind = StepKind::BuildCaches;
    if !run.gate(kind, None) {
        return;
    }
    let mut roots: BTreeSet<PathBuf> = run.rows.iter().map(|r| PathBuf::from(&r.path)).collect();
    for root in &run.env.dev_roots {
        walk_dirs(root, PROJECT_DEPTH, &mut |d| {
            roots.insert(d.to_path_buf());
        });
    }
    // No guard runs before these deletes: a checkout holding home is left out whole.
    roots.retain(|r| !holds_home(r, &run.env.home));
    let now = run.env.now();
    // A worktree under the dev root is reached both ways: real paths dedupe it.
    let found: BTreeSet<PathBuf> = roots
        .iter()
        .flat_map(|r| [r.join(".next/cache"), r.join("node_modules/.vite")])
        .filter(|d| is_real_dir(d) && untouched(d, now, deep_newest))
        .filter_map(|d| fs::canonicalize(d).ok())
        .collect();
    let found: Vec<PathBuf> = found.into_iter().collect();
    remove_all(run, kind, found);
}

/// Each project folder in DerivedData untouched for 14 days. Shallow: Xcode
/// touches the folder's `info.plist` and logs when it opens the project.
pub(super) fn derived_data(run: &mut Run) {
    let kind = StepKind::DerivedData;
    if !run.gate(kind, None) {
        return;
    }
    let now = run.env.now();
    let found: Vec<PathBuf> = fs::read_dir(&run.env.derived_data)
        .map(|it| {
            it.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| is_real_dir(p) && untouched(p, now, shallow_newest))
                .collect()
        })
        .unwrap_or_default();
    remove_all(run, kind, found);
}

/// Dangling images and build cache; skipped when the daemon is not running.
pub(super) fn docker(run: &mut Run) {
    let kind = StepKind::Docker;
    if !run.gate(kind, Some(Tool::Docker)) {
        return;
    }
    let tools = &run.env.tools;
    let probe = DOCKER_PROBE.min(run.env.step_timeout);
    let running = tools
        .run(
            Tool::Docker,
            ["info", "--format", "{{.ServerVersion}}"],
            None,
            probe,
        )
        .is_ok_and(|o| o.status.success());
    if !running {
        run.skip(kind, Skip::DockerNotRunning);
        return;
    }
    if run.dry_run {
        run.skip(kind, Skip::DryRun);
        return;
    }
    let before = run.env.free();
    let mut skipped = None;
    let mut details = Vec::new();
    for args in [["builder", "prune", "-f"], ["image", "prune", "-f"]] {
        let (skip, detail) = run_tool(tools, Tool::Docker, &args, run.env.step_timeout);
        details.push(detail);
        skipped = skipped.or(skip);
    }
    run.steps.push(StepResult {
        kind,
        freed_measured: delta(before, run.env.free()),
        detail: details.join("\n"),
        skipped,
        paths: Vec::new(),
        entry: None,
        units: Vec::new(),
    });
}

/// Removes `found` (folders or files), stopping once disk free is above the stop
/// line; on a dry run lists them.
pub(super) fn remove_all(run: &mut Run, kind: StepKind, found: Vec<PathBuf>) {
    let paths = |v: &[PathBuf]| -> Vec<String> {
        v.iter().map(|p| p.to_string_lossy().into_owned()).collect()
    };
    if run.dry_run {
        run.steps.push(StepResult {
            kind,
            freed_measured: None,
            detail: format!("{} folders", found.len()),
            skipped: Some(Skip::DryRun),
            paths: paths(&found),
            entry: None,
            units: Vec::new(),
        });
        return;
    }
    let before = run.env.free();
    let mut removed = Vec::new();
    let mut errors = Vec::new();
    for dir in found {
        if run.enough() {
            break;
        }
        let gone = if is_real_dir(&dir) {
            fs::remove_dir_all(&dir)
        } else {
            fs::remove_file(&dir)
        };
        match gone {
            Ok(()) => removed.push(dir),
            Err(e) => errors.push(format!("{}: {e}", dir.display())),
        }
    }
    // A step that touched nothing freed nothing: other writers' bytes are not its own.
    let untouched = removed.is_empty() && errors.is_empty();
    run.steps.push(StepResult {
        kind,
        freed_measured: if untouched {
            Some(0)
        } else {
            delta(before, run.env.free())
        },
        detail: errors.join("\n"),
        skipped: None,
        paths: paths(&removed),
        entry: None,
        units: Vec::new(),
    });
}

pub(super) fn is_real_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

/// Newest mtime known and older than 14 days; an unreadable folder counts as touched.
pub(super) fn untouched(dir: &Path, now: i64, newest: fn(&Path) -> Option<i64>) -> bool {
    newest(dir).is_some_and(|t| now - t > UNTOUCHED_MS)
}

/// Newest file inside, or the folder's own mtime when it is empty.
pub(super) fn deep_newest(dir: &Path) -> Option<i64> {
    match newest_mtime_ms(dir, Some(&BTreeSet::new()), MTIME_WALK_LIMIT) {
        Ok(Some(t)) => Some(t),
        Ok(None) => mtime_ms(dir),
        Err(()) => None,
    }
}

/// The folder and its direct entries.
pub(super) fn shallow_newest(dir: &Path) -> Option<i64> {
    let entries = fs::read_dir(dir).ok()?;
    let mut newest = mtime_ms(dir)?;
    for e in entries {
        newest = newest.max(mtime_ms(&e.ok()?.path())?);
    }
    Some(newest)
}

pub(super) fn mtime_ms(p: &Path) -> Option<i64> {
    let t = fs::symlink_metadata(p).ok()?.modified().ok()?;
    Some(t.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64)
}

/// Directories under `root` down to `depth` levels, skipping hidden ones and `node_modules`.
fn walk_dirs(root: &Path, depth: usize, visit: &mut dyn FnMut(&Path)) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for e in entries.filter_map(Result::ok) {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            visit(&e.path());
            walk_dirs(&e.path(), depth - 1, visit);
        }
    }
}
