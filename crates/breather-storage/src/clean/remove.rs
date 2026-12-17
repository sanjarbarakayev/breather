//! `remove`: category entries the user confirmed in Breather.app, each re-checked on the spot.
//!
//! The scan's `removable` is only a hint. Every rule is read again before `du` and once
//! more right before the delete, which then goes through directory handles (`unlink`).

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::entries::{app_names, du_each, label};
use super::guard::{Apps, Guard, Roots};
use super::touched::touched_ms;
use super::unlink::{Removal, identity, remove_tree};
use super::{Env, UNTOUCHED_MS, delta};
use crate::facts::ProcessCwds;
use crate::report::{
    Category, CategoryEntry, CategoryKind, Report, RunKind, Skip, StepKind, StepResult,
};

pub use breather_proto::storage::REMOVE_MAX;

const DU_TIMEOUT: Duration = Duration::from_secs(600);

/// A request refused whole, before anything is checked or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveError {
    TooMany(usize),
    /// Only BuildOutput, LibraryCaches and DerivedData entries can be removed.
    Kind(CategoryKind),
}

impl fmt::Display for RemoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RemoveError::TooMany(n) => write!(f, "{n} paths; at most {REMOVE_MAX} per run"),
            RemoveError::Kind(k) => write!(f, "{k:?} entries cannot be removed"),
        }
    }
}

impl std::error::Error for RemoveError {}

/// One step per path, in the given order. Once `Env::stopped` says so, the path at hand
/// is abandoned between two deletes and every later one is skipped as `Stopped`.
/// `bulk`: the untouched-`STALE_DAYS` action, so each folder's age is read again here.
pub fn remove(
    env: &Env,
    kind: CategoryKind,
    paths: &[PathBuf],
    bulk: bool,
) -> Result<Report, RemoveError> {
    if paths.len() > REMOVE_MAX {
        return Err(RemoveError::TooMany(paths.len()));
    }
    if !matches!(
        kind,
        CategoryKind::BuildOutput | CategoryKind::LibraryCaches | CategoryKind::DerivedData
    ) {
        return Err(RemoveError::Kind(kind));
    }
    let started_ms = env.now();
    let free_before = env.free();
    let apps = match kind {
        CategoryKind::LibraryCaches => app_names(&env.tools, &env.app_dirs),
        _ => Apps::new(),
    };
    let roots = Roots::of(env);
    let steps = paths
        .iter()
        .map(|p| one(env, &roots, &apps, kind, p, bulk))
        .collect();
    Ok(Report {
        kind: RunKind::Remove,
        started_ms,
        finished_ms: env.now(),
        free_before,
        free_after: env.free(),
        steps,
        worktrees: Vec::new(),
        categories: vec![Category {
            kind,
            label: None,
            size_estimate: None,
            skipped: None,
            entries: Vec::new(),
            entries_more: 0,
        }],
        log: Vec::new(),
    })
}

fn one(
    env: &Env,
    roots: &Roots,
    apps: &Apps,
    kind: CategoryKind,
    path: &Path,
    bulk: bool,
) -> StepResult {
    let mut entry = CategoryEntry {
        path: path.to_string_lossy().into_owned(),
        label: label(kind, path, apps),
        size: None,
        touched_ms: None,
        removable: false,
        blocked: None,
    };
    let mut step = StepResult {
        kind: StepKind::Remove,
        freed_measured: None,
        detail: String::new(),
        skipped: None,
        paths: Vec::new(),
        entry: None,
        units: Vec::new(),
    };
    let check = || {
        if (env.stopped)() {
            return Some(Skip::Stopped);
        }
        // The age read takes long on a big repo: it goes first, so use is listed last.
        let recent = bulk && roots.shape(kind, path).is_ok() && {
            let stale = |t| env.now() - t >= UNTOUCHED_MS;
            !touched_ms(env, kind, path).is_some_and(stale)
        };
        let open = ProcessCwds::open_files(&env.tools);
        let guard = Guard {
            tools: &env.tools,
            roots,
            apps,
            open: &open,
        };
        let blocked = guard
            .blocked(kind, path)
            .or_else(|| recent.then_some(Skip::Recent));
        // A stop kills lsof and git: their failure is the stop, not an unreadable listing.
        if (env.stopped)() {
            return Some(Skip::Stopped);
        }
        blocked
    };
    if let Some(skip) = check() {
        return refused(step, entry, skip);
    }
    entry.size = du_each(&env.tools, &[&path.to_path_buf()], DU_TIMEOUT)
        .ok()
        .and_then(|(_, each)| each.into_iter().next().flatten());
    // du may take minutes: everything is judged again just before the delete.
    let checked = identity(path);
    if let Some(skip) = check() {
        return refused(step, entry, skip);
    }
    entry.removable = true;
    let before = env.free();
    match checked.and_then(|id| remove_tree(path, id, &*env.stopped)) {
        Ok(Removal::Done) => {}
        Ok(Removal::Stopped) => step.skipped = Some(Skip::Stopped),
        Err(e) => {
            step.skipped = Some(Skip::RemoveFailed);
            step.detail = e.to_string();
        }
    }
    step.freed_measured = delta(before, env.free());
    step.entry = Some(entry);
    step
}

fn refused(mut step: StepResult, mut entry: CategoryEntry, skip: Skip) -> StepResult {
    entry.blocked = Some(skip.clone());
    step.skipped = Some(skip);
    step.entry = Some(entry);
    step
}
