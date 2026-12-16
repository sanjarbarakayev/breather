//! Finding repos and their worktrees.

use std::fs;
use std::path::{Path, PathBuf};

use super::git::Git;
use crate::tools::Tools;

/// Every git repo up to three levels under each of `dev_roots`, plus the repos behind
/// worktrees under `extra_roots`, each with all of its existing worktrees
/// (main checkout first, then by path).
pub fn discover(
    dev_roots: &[PathBuf],
    extra_roots: &[PathBuf],
    tools: &Tools,
) -> Vec<(PathBuf, PathBuf)> {
    let git = Git { tools };
    let mut repos: Vec<PathBuf> = Vec::new();
    for root in dev_roots {
        walk_dirs(root, 3, &mut |dir| {
            if dir.join(".git").is_dir() {
                repos.push(dir.to_path_buf());
            }
        });
    }
    for root in extra_roots {
        walk_dirs(root, 3, &mut |dir| {
            if !dir.join(".git").is_file() {
                return;
            }
            let common = git.out(
                dir,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            );
            if let Some(common) = common.map(|c| PathBuf::from(c.trim()))
                && common.file_name().is_some_and(|n| n == ".git")
                && let Some(main) = common.parent()
            {
                repos.push(main.to_path_buf());
            }
        });
    }

    // Every Codex worktree names its repo again; list each repo's worktrees once.
    let mut seen = std::collections::HashSet::new();
    repos.retain(|r| seen.insert(r.clone()));

    let mut found: Vec<(PathBuf, PathBuf)> = Vec::new();
    for repo in repos {
        let Some(list) = git.out(&repo, &["worktree", "list", "--porcelain"]) else {
            continue;
        };
        let mut main: Option<PathBuf> = None;
        for block in list.split("\n\n") {
            let Some(path) = block.lines().find_map(|l| l.strip_prefix("worktree ")) else {
                continue;
            };
            let path = PathBuf::from(path);
            if block.lines().any(|l| l == "bare") {
                continue;
            }
            // git lists the main worktree first.
            let main = main.get_or_insert_with(|| path.clone()).clone();
            if path.is_dir() && !found.contains(&(main.clone(), path.clone())) {
                found.push((main, path));
            }
        }
    }
    found.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| (a.1 != a.0).cmp(&(b.1 != b.0)))
            .then_with(|| a.1.cmp(&b.1))
    });
    found
}

/// Directories under `root` down to `depth` levels, skipping hidden ones and `node_modules`.
fn walk_dirs(root: &Path, depth: usize, visit: &mut dyn FnMut(&Path)) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            !n.starts_with('.') && n != "node_modules"
        })
        .map(|e| e.path())
        .collect();
    dirs.sort();
    for dir in dirs {
        visit(&dir);
        walk_dirs(&dir, depth - 1, visit);
    }
}
