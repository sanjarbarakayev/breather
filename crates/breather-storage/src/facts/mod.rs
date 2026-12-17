//! What is true about one worktree right now: git state, local files, users.
//!
//! Read-only: git runs with optional locks off and fsmonitor off. A fact that
//! cannot be read is listed in `Facts::unknown`; the verdict must then keep.

mod activity;
mod discover;
mod git;
mod ignored;
mod procs;
#[cfg(test)]
pub(crate) mod tests;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::sessions::{RegistryEntry, SessionIndex, SessionRef, canon};
use crate::tools::Tools;
use crate::trace;

pub use discover::discover;
pub use ignored::{REBUILDABLE_DIRS, REBUILDABLE_NAMES, REBUILDABLE_SUFFIXES, is_rebuildable};
pub use procs::ProcessCwds;

pub(crate) use activity::{MTIME_WALK_LIMIT, du_bytes, newest_mtime_ms};
pub(crate) use git::Git;
pub(crate) use git::{IndexFlags, REFLOG_WINDOW_MS, ignored_untracked, index_flags, reflog_only};
use git::{base_ref, merge_state};
use ignored::count_uncommitted;
pub(crate) use ignored::scan_ignored;
pub(crate) use ignored::status_entries;

pub use breather_proto::storage::{Kind, Unknown};

#[derive(Debug, Clone, Serialize)]
pub struct Facts {
    pub repo: PathBuf,
    pub path: PathBuf,
    pub kind: Kind,
    /// Full commit hash, empty when unknown.
    pub head: String,
    pub branch: Option<String>,
    pub detached: bool,
    pub base: Option<String>,
    /// HEAD is an ancestor of base, or every `git cherry` line is `-` (squash merge).
    pub in_base: bool,
    pub unmerged: u32,
    /// A remote-tracking branch contains HEAD.
    pub on_remote: bool,
    pub uncommitted: u32,
    /// Ignored paths that are neither rebuildable nor identical to the main checkout's copy.
    pub blocking_ignored: Vec<String>,
    pub last_commit_ms: Option<i64>,
    pub newest_mtime_ms: Option<i64>,
    pub process_inside: bool,
    pub sessions: Vec<SessionRef>,
    pub registry: Option<RegistryEntry>,
    /// `du -sk` in bytes, 0 when it timed out; an estimate (APFS clones).
    pub size_estimate: u64,
    /// `git worktree lock`ed: `git worktree remove` refuses it without `--force`.
    pub locked: bool,
    /// Assume-unchanged or present skip-worktree files: `git status` hides their changes.
    pub hidden: u32,
    /// Gitlinks; their objects live in the worktree's admin dir and go with it.
    pub submodules: u32,
    /// Commits only the worktree's HEAD reflog (last 90 days) still reaches.
    pub reflog_only: u32,
    /// Birth time of the worktree folder; `None` when the file system has none.
    pub created_ms: Option<i64>,
    pub unknown: Vec<Unknown>,
}

/// Both paths must be real (canonical). Agent: directly in the main checkout's
/// `.claude/worktrees/`, under a `.codex/worktrees/`, or in Desktop's registry.
pub fn kind_of(wt: &Path, main_checkout: &Path, registry: Option<&RegistryEntry>) -> Kind {
    let parts: Vec<&std::ffi::OsStr> = wt.iter().collect();
    let codex = parts
        .windows(2)
        .any(|w| w[0] == ".codex" && w[1] == "worktrees");
    let claude = wt.parent() == Some(main_checkout.join(".claude/worktrees").as_path());
    if wt == main_checkout {
        Kind::Main
    } else if parts.iter().any(|p| *p == ".gitbutler-worktrees") {
        Kind::GitButler
    } else if claude || codex || registry.is_some() {
        Kind::Agent
    } else {
        Kind::Other
    }
}

pub fn collect(
    repo: &Path,
    wt: &Path,
    index: &SessionIndex,
    tools: &Tools,
    main_checkout: &Path,
) -> Facts {
    collect_with(
        repo,
        wt,
        index,
        tools,
        main_checkout,
        &ProcessCwds::scan(tools),
    )
}

pub fn collect_with(
    repo: &Path,
    wt: &Path,
    index: &SessionIndex,
    tools: &Tools,
    main_checkout: &Path,
    procs: &ProcessCwds,
) -> Facts {
    // Every comparison below uses real paths: `/var` vs `/private/var`, symlinks, trailing `/`.
    let given = wt;
    let (repo, wt, main) = (canon(repo), canon(wt), canon(main_checkout));
    let wt = wt.as_path();
    let mut unknown = Vec::new();
    let git = Git { tools };
    let mut t = trace::Steps::new("facts");

    let registry = index.registry(wt);
    let kind = kind_of(wt, &main, registry.as_ref());
    if !t.step("top", || is_worktree_top(&git, &repo, wt)) {
        unknown.push(Unknown::Worktree);
    }

    let (head, branch) = t.step("head", || {
        (
            git.out(wt, &["rev-parse", "--verify", "HEAD"]),
            git.code(wt, &["symbolic-ref", "-q", "--short", "HEAD"]),
        )
    });
    let (branch, detached) = match &branch {
        Some((0, name)) => (Some(name.trim().to_owned()), false),
        Some((1, _)) => (None, true),
        _ => (None, false),
    };
    if head.is_none() || (branch.is_none() && !detached) {
        unknown.push(Unknown::Head);
    }
    let head = head.map(|h| h.trim().to_owned()).unwrap_or_default();

    let base = t.step("base", || base_ref(&git, &repo));
    if base.is_none() {
        unknown.push(Unknown::Base);
    }
    let merge = match (&base, head.is_empty()) {
        (Some(base), false) => t.step("merge", || merge_state(&git, &repo, &head, base)),
        _ => None,
    };
    let (in_base, unmerged) = merge.unwrap_or_else(|| {
        unknown.push(Unknown::Merge);
        (false, 0)
    });
    let on_remote = match &base {
        Some(base) if in_base => base.starts_with("refs/remotes/"),
        _ if head.is_empty() => false,
        _ => t.step("remote", || {
            git.out(&repo, &["branch", "-r", "--contains", &head])
                .is_some_and(|o| {
                    o.lines()
                        .any(|l| !l.trim().is_empty() && !l.contains(" -> "))
                })
        }),
    };

    // One status call for both counts. The flags override repo config
    // (`status.showUntrackedFiles`, `submodule.*.ignore`); `-uall` lists each path.
    let status = t.step("status", || read_status(&git, wt));
    let uncommitted = match &status {
        Some(o) => t.step("untracked", || count_uncommitted(o, wt, &main)),
        None => {
            unknown.push(Unknown::Status);
            0
        }
    };
    let ignored = t.step("ignored", || {
        status.as_deref().map(|o| scan_ignored(o, wt, &main))
    });
    if ignored.is_none() {
        unknown.push(Unknown::Ignored);
    }

    let last_commit_ms = t.step("last_commit", || read_last_commit(&git, wt));
    if last_commit_ms.is_none() {
        unknown.push(Unknown::LastCommit);
    }
    let skip = ignored
        .as_ref()
        .map(|i| t.step("nested", || activity_skip(&git, &repo, wt, kind, i)));
    let newest = t.step("mtime", || {
        newest_mtime_ms(wt, skip.as_ref(), MTIME_WALK_LIMIT)
    });
    let newest_mtime_ms = newest.unwrap_or_else(|()| {
        unknown.push(Unknown::Activity);
        None
    });

    let process_inside = procs.any_inside(&[given, wt]).unwrap_or_else(|| {
        unknown.push(Unknown::Processes);
        true
    });

    let sessions = t.step("sessions", || index.sessions_for(wt));
    if index.taints(wt, kind == Kind::Agent) {
        unknown.push(Unknown::Sessions);
    }
    let flags = t.step("ls_files", || index_flags(tools, wt));
    let flags = flags.unwrap_or_else(|| {
        unknown.push(Unknown::Index);
        IndexFlags::default()
    });
    let since = now_ms() - REFLOG_WINDOW_MS;
    let reflog = t.step("reflog", || reflog_only(tools, wt, since));
    let reflog = reflog.map_or_else(
        || {
            unknown.push(Unknown::Reflog);
            0
        },
        |(_, count)| count,
    );
    let locked = t.step("locked", || {
        git.out(wt, &["rev-parse", "--path-format=absolute", "--git-dir"])
            .is_some_and(|d| Path::new(d.trim()).join("locked").exists())
    });
    let size_estimate = t.step("du", || du_bytes(tools, wt));
    t.finish(wt);

    Facts {
        repo,
        path: wt.to_path_buf(),
        kind,
        head,
        branch,
        detached,
        base,
        in_base,
        unmerged,
        on_remote,
        uncommitted,
        blocking_ignored: ignored.map(|i| i.blocking).unwrap_or_default(),
        last_commit_ms,
        newest_mtime_ms,
        process_inside,
        sessions,
        registry,
        size_estimate,
        locked,
        hidden: flags.hidden.len() as u32,
        submodules: flags.submodules.len() as u32,
        reflog_only: reflog,
        created_ms: created_ms(wt),
        unknown,
    }
}

/// `wt` (canonical) is the top of a worktree that `repo` lists. git walks up
/// from a subfolder or a half-removed worktree and would describe the enclosing
/// checkout instead.
pub(crate) fn is_worktree_top(git: &Git, repo: &Path, wt: &Path) -> bool {
    let top = git.out(wt, &["rev-parse", "--show-toplevel"]);
    if !top.is_some_and(|t| canon(Path::new(t.trim())) == wt) {
        return false;
    }
    git.out(repo, &["worktree", "list", "--porcelain"])
        .is_some_and(|list| {
            list.lines()
                .filter_map(|l| l.strip_prefix("worktree "))
                .any(|p| canon(Path::new(p)) == wt)
        })
}

fn read_status(git: &Git, wt: &Path) -> Option<Vec<u8>> {
    git.raw(
        wt,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored=matching",
            "-uall",
            "--ignore-submodules=none",
        ],
    )
}

fn read_last_commit(git: &Git, wt: &Path) -> Option<i64> {
    let out = git.out(wt, &["log", "-1", "--format=%ct", "HEAD"])?;
    out.trim().parse::<i64>().ok().map(|s| s * 1000)
}

/// Folders whose files are not activity: rebuildable ones, and in a main checkout the
/// nested worktrees (`.claude/worktrees/*`), which have rows of their own.
fn activity_skip(
    git: &Git,
    repo: &Path,
    wt: &Path,
    kind: Kind,
    ignored: &ignored::Ignored,
) -> BTreeSet<String> {
    let mut dirs = ignored.rebuildable_dirs.clone();
    if kind == Kind::Main {
        dirs.extend(nested_worktrees(git, repo, wt));
    }
    dirs
}

/// A main checkout's `last_active_ms` read now, by the scan's definition. `None` when
/// any part of it cannot be read, which a caller must take as recent.
pub(crate) fn main_activity_ms(main: &Path, index: &SessionIndex, tools: &Tools) -> Option<i64> {
    let main = canon(main);
    let git = Git { tools };
    let status = read_status(&git, &main)?;
    let ignored = scan_ignored(&status, &main, &main);
    let skip = activity_skip(&git, &main, &main, Kind::Main, &ignored);
    let commit = read_last_commit(&git, &main)?;
    let mtime = newest_mtime_ms(&main, Some(&skip), MTIME_WALK_LIMIT).ok()?;
    if index.taints(&main, false) {
        return None;
    }
    let sessions = index.sessions_for(&main);
    crate::verdict::newest_ms(Some(commit), mtime, &sessions)
}

/// Linked worktrees of `repo` inside `wt`, relative to it; empty when git cannot list them.
fn nested_worktrees(git: &Git, repo: &Path, wt: &Path) -> Vec<String> {
    let Some(list) = git.out(repo, &["worktree", "list", "--porcelain"]) else {
        return Vec::new();
    };
    list.lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .filter_map(|p| {
            let p = canon(Path::new(p));
            let rel = p.strip_prefix(wt).ok()?.to_str()?.to_owned();
            (!rel.is_empty()).then_some(rel)
        })
        .collect()
}

/// The folder's birth time: `git worktree add` made it, later writes leave it.
fn created_ms(wt: &Path) -> Option<i64> {
    let created = fs::metadata(wt).ok()?.created().ok()?;
    let ms = created
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    Some(ms as i64)
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub(crate) fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}
