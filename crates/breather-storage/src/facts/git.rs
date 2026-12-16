//! Read-only git queries for worktree facts.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use crate::tools::{Tool, Tools};

const GIT_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) struct Git<'a> {
    pub(crate) tools: &'a Tools,
}

impl Git<'_> {
    /// Exit code and stdout; `None` when git is missing, timed out or was killed.
    pub(crate) fn code(&self, dir: &Path, args: &[&str]) -> Option<(i32, String)> {
        let mut all = vec!["-c", "core.fsmonitor=false", "-C"];
        let dir = dir.to_str()?;
        all.push(dir);
        all.extend_from_slice(args);
        let out = self.tools.run(Tool::Git, &all, None, GIT_TIMEOUT).ok()?;
        Some((
            out.status.code()?,
            String::from_utf8_lossy(&out.stdout).into_owned(),
        ))
    }

    /// Stdout of a successful run.
    pub(crate) fn out(&self, dir: &Path, args: &[&str]) -> Option<String> {
        match self.code(dir, args)? {
            (0, o) => Some(o),
            _ => None,
        }
    }

    /// Stdout of a successful run fed `input` on stdin.
    pub(crate) fn input(&self, dir: &Path, args: &[&str], input: Vec<u8>) -> Option<String> {
        let mut all = vec!["-c", "core.fsmonitor=false", "-C", dir.to_str()?];
        all.extend_from_slice(args);
        let out = self
            .tools
            .run_input(Tool::Git, &all, None, GIT_TIMEOUT, input)
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub(crate) fn raw(&self, dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
        let mut all = vec!["-c", "core.fsmonitor=false", "-C", dir.to_str()?];
        all.extend_from_slice(args);
        let out = self.tools.run(Tool::Git, &all, None, GIT_TIMEOUT).ok()?;
        out.status.success().then_some(out.stdout)
    }
}

/// `rel` (a folder of the checkout `repo`) is git-ignored and holds no tracked file;
/// `None` when git cannot tell. Force-added files make an ignored folder tracked.
pub(crate) fn ignored_untracked(git: &Git, repo: &Path, rel: &str) -> Option<bool> {
    match git.code(repo, &["check-ignore", "-q", "--", rel])? {
        (0, _) => {}
        (1, _) => return Some(false),
        _ => return None,
    }
    let tracked = git.raw(repo, &["ls-files", "-z", "--", rel])?;
    Some(tracked.is_empty())
}

/// `refs/remotes/origin/HEAD`'s target, else `origin/main`, else local `main`.
pub(super) fn base_ref(git: &Git, repo: &Path) -> Option<String> {
    let exists = |r: &str| {
        matches!(
            git.code(repo, &["rev-parse", "--verify", "-q", r]),
            Some((0, _))
        )
    };
    // origin/HEAD can point at a branch that no longer exists locally.
    if let Some((0, target)) = git.code(repo, &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"])
        && !target.trim().is_empty()
        && exists(target.trim())
    {
        return Some(target.trim().to_owned());
    }
    ["refs/remotes/origin/main", "refs/heads/main"]
        .into_iter()
        .find(|r| exists(r))
        .map(str::to_owned)
}

/// `(in_base, unmerged commits)`, `None` when git could not answer.
pub(super) fn merge_state(git: &Git, repo: &Path, head: &str, base: &str) -> Option<(bool, u32)> {
    match git.code(repo, &["merge-base", "--is-ancestor", head, base])? {
        (0, _) => Some((true, 0)),
        (1, _) => {
            let cherry = git.out(repo, &["cherry", base, head])?;
            let lines: Vec<&str> = cherry.lines().filter(|l| !l.is_empty()).collect();
            let plus = lines.iter().filter(|l| l.starts_with('+')).count() as u32;
            // Not an ancestor yet no commits listed would be a git oddity: not merged.
            Some((plus == 0 && !lines.is_empty(), plus))
        }
        _ => None,
    }
}

/// Index entries `git status` does not show, and submodules (gitlinks).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct IndexFlags {
    /// Assume-unchanged files, and skip-worktree files present on disk
    /// (an absent one is sparse checkout, nothing local).
    pub(crate) hidden: Vec<String>,
    pub(crate) submodules: Vec<String>,
}

/// From `git ls-files -v -s -z`; `None` when git could not answer.
pub(crate) fn index_flags(tools: &Tools, wt: &Path) -> Option<IndexFlags> {
    let out = Git { tools }.raw(wt, &["ls-files", "-v", "-s", "-z"])?;
    let mut flags = IndexFlags::default();
    for entry in out.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let text = std::str::from_utf8(entry).ok()?;
        // "<tag> <mode> <hash> <stage>\t<path>"
        let (meta, path) = text.split_once('\t')?;
        let mut parts = meta.split(' ');
        let (tag, mode) = (parts.next()?, parts.next()?);
        if mode == "160000" {
            flags.submodules.push(path.to_owned());
        }
        let assume = tag.chars().all(|c| c.is_ascii_lowercase());
        // Only a missing file is sparse; any other stat error could hide a change.
        let skip = tag == "S"
            && !matches!(fs::symlink_metadata(wt.join(path)), Err(e) if e.kind() == ErrorKind::NotFound);
        if assume || skip {
            flags.hidden.push(path.to_owned());
        }
    }
    flags.submodules.dedup();
    flags.hidden.dedup();
    Some(flags)
}

/// How far back the worktree's HEAD reflog is read for lost commits.
pub(crate) const REFLOG_WINDOW_MS: i64 = 90 * 86_400_000;
const REFLOG_MAX: usize = 5_000;

/// Commits the worktree's HEAD reflog reached since `since_ms` that no ref or
/// HEAD reaches now; `git worktree remove` deletes that reflog. A commit whose
/// patch is also in a reachable commit (amend, rebase, cherry-pick) is not
/// lost. Returns the lost commits, newest first, and their count.
pub(crate) fn reflog_only(tools: &Tools, wt: &Path, since_ms: i64) -> Option<(Vec<String>, u32)> {
    let git = Git { tools };
    let log = git.out(wt, &["log", "-g", "--date=unix", "--format=%H %gd", "HEAD"])?;
    let mut seen = HashSet::new();
    let mut shas: Vec<&str> = Vec::new();
    for line in log.lines() {
        let (sha, selector) = line.split_once(' ')?;
        let secs: i64 = selector
            .strip_prefix("HEAD@{")?
            .strip_suffix('}')?
            .parse()
            .ok()?;
        if secs * 1000 >= since_ms && seen.insert(sha) {
            shas.push(sha);
        }
    }
    if shas.is_empty() {
        return Some((Vec::new(), 0));
    }
    if shas.len() > REFLOG_MAX {
        return None;
    }
    // A pruned entry is gone already; `--ignore-missing` skips it instead of failing.
    let mut args = vec!["rev-list", "--ignore-missing"];
    args.extend(&shas);
    args.extend(["--not", "--all"]);
    let lost: Vec<String> = git
        .out(wt, &args)?
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    let lost = drop_rewritten(&git, wt, lost, since_ms);
    let count = lost.len() as u32;
    Some((lost, count))
}

/// Lost commits compared by patch-id against at most this many reachable ones.
const PATCH_ID_LOST_MAX: usize = 2_000;
const PATCH_ID_REACHABLE_MAX: &str = "5000";

/// Drops lost commits whose `git patch-id --stable` matches a commit reachable
/// now and made since `since_ms`. Merges have no patch-id and stay lost; if
/// patch-ids cannot be computed, every commit stays lost.
fn drop_rewritten(git: &Git, wt: &Path, lost: Vec<String>, since_ms: i64) -> Vec<String> {
    if lost.is_empty() || lost.len() > PATCH_ID_LOST_MAX {
        return lost;
    }
    let diff = [
        "-p",
        "--no-merges",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--format=commit %H",
    ];
    let mut own = vec!["log", "--no-walk=unsorted"];
    own.extend(diff);
    own.extend(lost.iter().map(String::as_str));
    let since = format!("--since={}", since_ms / 1000);
    let mut reachable = vec![
        "log",
        "--all",
        &since,
        "--max-count",
        PATCH_ID_REACHABLE_MAX,
    ];
    reachable.extend(diff);
    let (Some(mut patches), Some(theirs)) = (git.raw(wt, &own), git.raw(wt, &reachable)) else {
        return lost;
    };
    patches.extend(theirs);
    let Some(ids) = git.input(wt, &["patch-id", "--stable"], patches) else {
        return lost;
    };
    let lost_set: HashSet<&str> = lost.iter().map(String::as_str).collect();
    let mut lost_ids: HashMap<String, String> = HashMap::new();
    let mut reachable_ids = HashSet::new();
    for (id, commit) in ids.lines().filter_map(|l| l.split_once(' ')) {
        if lost_set.contains(commit) {
            lost_ids.insert(commit.to_owned(), id.to_owned());
        } else {
            reachable_ids.insert(id);
        }
    }
    lost.iter()
        .filter(|c| {
            !lost_ids
                .get(*c)
                .is_some_and(|id| reachable_ids.contains(id.as_str()))
        })
        .cloned()
        .collect()
}
