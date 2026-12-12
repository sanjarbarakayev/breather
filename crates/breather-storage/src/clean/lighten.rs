//! "Lighten": remove rebuildable folders, keep the code.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use super::worktree::{each_row, recheck, snoozed};
use super::{Env, LIGHTEN_DIRS, Run, delta};
use crate::facts::{Facts, Git, Kind, scan_ignored};
use crate::report::{Outcome, StepKind, WorktreeRow};
use crate::verdict::{Verdict, judge};

/// Step "lighten": agent worktrees judged Decide (idle with work) or Lighten
/// (parked slot), re-judged on the spot; a worktree under an active Keep is left alone.
pub(super) fn lighten_idle(run: &mut Run) {
    let pick = |r: &WorktreeRow| {
        r.kind == Kind::Agent && matches!(r.verdict, Verdict::Decide | Verdict::Lighten)
    };
    each_row(run, StepKind::Lighten, true, pick, |env, r, dry| {
        if let Some(held) = snoozed(env, r) {
            return held;
        }
        let f = recheck(env, Path::new(&r.repo), Path::new(&r.path));
        let (v, reasons) = judge(&f, env.now());
        if matches!(v, Verdict::Decide | Verdict::Lighten) {
            lighten(env, &f, dry)
        } else {
            Outcome::Refused {
                verdict: v,
                reasons,
            }
        }
    });
}

/// Ignored folders named in `LIGHTEN_DIRS`, relative to the worktree. Only
/// those sitting in the tracked tree: a `dist/` inside an ignored data folder
/// (`.data/dist/` under `.data/*`) or under a kept ignored path stays.
fn lighten_folders(env: &Env, f: &Facts) -> Option<Vec<String>> {
    let git = Git { tools: &env.tools };
    let status = git.raw(
        &f.path,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored=matching",
            "-uall",
            "--ignore-submodules=none",
        ],
    )?;
    let tracked = git.raw(&f.path, &["ls-files", "-z"])?;
    let mut tracked_dirs = BTreeSet::from([String::new()]);
    for path in tracked.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let path = String::from_utf8_lossy(path);
        let mut dir = path.as_ref();
        while let Some((parent, _)) = dir.rsplit_once('/') {
            tracked_dirs.insert(parent.to_owned());
            dir = parent;
        }
    }
    let ignored = scan_ignored(&status, &f.path, &f.repo);
    let kept = |rel: &str| {
        ignored
            .blocking
            .iter()
            .any(|b| rel.starts_with(&format!("{b}/")))
    };
    Some(
        ignored
            .rebuildable_dirs
            .iter()
            .filter(|rel| {
                let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
                LIGHTEN_DIRS.contains(&name) && tracked_dirs.contains(parent) && !kept(rel)
            })
            .cloned()
            .collect(),
    )
}

pub(super) fn lighten(env: &Env, f: &Facts, dry_run: bool) -> Outcome {
    let Some(folders) = lighten_folders(env, f) else {
        return Outcome::RemoveFailed {
            error: "git status or ls-files failed".into(),
        };
    };
    if dry_run {
        return Outcome::WouldLighten { folders };
    }
    let before = env.free();
    let mut removed = Vec::new();
    let mut errors = Vec::new();
    for rel in folders {
        let dir = f.path.join(&rel);
        // A nested folder may already have gone with its parent.
        if fs::symlink_metadata(&dir).is_err() {
            continue;
        }
        match fs::remove_dir_all(&dir) {
            Ok(()) => removed.push(rel),
            Err(e) => errors.push(format!("{rel}: {e}")),
        }
    }
    Outcome::Lightened {
        folders: removed,
        errors,
        freed_measured: delta(before, env.free()),
    }
}
