//! `summary.json`: what the worktree held and why it goes.

use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{ArchiveDir, ArchiveError, GIT_TIMEOUT, git, git_bytes, git_code, write_new};
use crate::facts::Facts;
use crate::tools::Tools;

#[derive(Serialize)]
struct Commit {
    hash: String,
    subject: String,
    date_ms: i64,
}

#[derive(Serialize)]
struct Session<'a> {
    id: &'a str,
    title: Option<&'a str>,
    archived: Option<bool>,
    last_activity_ms: Option<i64>,
}

#[derive(Serialize)]
struct Summary<'a> {
    path: &'a Path,
    repo: &'a Path,
    branch: Option<&'a str>,
    head: &'a str,
    detached: bool,
    base: Option<&'a str>,
    in_base: bool,
    unmerged: u32,
    reflog_only: u32,
    uncommitted: u32,
    hidden: u32,
    submodules: u32,
    blocking_ignored: &'a [String],
    last_commits: Vec<Commit>,
    /// `git diff --shortstat` from the merge base; `None` without a base or a merge base.
    diff_stat: Option<String>,
    pr_urls: Vec<&'a str>,
    sessions: Vec<Session<'a>>,
    /// `du` estimate in bytes.
    size_estimate: u64,
    reason: &'a str,
    removed_at_ms: i64,
}

pub fn write_summary(
    dir: &ArchiveDir,
    f: &Facts,
    reason: &str,
    tools: &Tools,
) -> Result<PathBuf, ArchiveError> {
    let summary = Summary {
        path: &f.path,
        repo: &f.repo,
        branch: f.branch.as_deref(),
        head: &f.head,
        detached: f.detached,
        base: f.base.as_deref(),
        in_base: f.in_base,
        unmerged: f.unmerged,
        reflog_only: f.reflog_only,
        uncommitted: f.uncommitted,
        hidden: f.hidden,
        submodules: f.submodules,
        blocking_ignored: &f.blocking_ignored,
        last_commits: last_commits(f, tools)?,
        diff_stat: diff_stat(f, tools)?,
        pr_urls: pr_urls(f),
        sessions: f
            .sessions
            .iter()
            .map(|s| Session {
                id: &s.id,
                title: s.title.as_deref(),
                archived: s.archived,
                last_activity_ms: s.last_activity_ms,
            })
            .collect(),
        size_estimate: f.size_estimate,
        reason,
        removed_at_ms: dir.removed_at_ms(),
    };
    let json = serde_json::to_vec_pretty(&summary)
        .map_err(|e| ArchiveError::Io(dir.path().to_path_buf(), io::Error::other(e)))?;
    write_new(dir.path(), "summary.json", &json)
}

fn last_commits(f: &Facts, tools: &Tools) -> Result<Vec<Commit>, ArchiveError> {
    // A subject in another encoding is shown mangled rather than blocking the archive.
    let log = git_bytes(
        tools,
        &f.path,
        &["log", "-5", "--format=%H%x1f%ct%x1f%s", &f.head],
        GIT_TIMEOUT,
    )?;
    Ok(String::from_utf8_lossy(&log)
        .lines()
        .filter_map(|l| {
            let mut parts = l.splitn(3, '\x1f');
            let hash = parts.next()?.to_owned();
            let date_ms = parts.next()?.parse::<i64>().ok()? * 1000;
            let subject = parts.next().unwrap_or_default().to_owned();
            Some(Commit {
                hash,
                subject,
                date_ms,
            })
        })
        .collect())
}

/// Unrelated histories have no merge base and so no diff; that alone must not
/// block the archive forever.
fn diff_stat(f: &Facts, tools: &Tools) -> Result<Option<String>, ArchiveError> {
    let Some(base) = &f.base else {
        return Ok(None);
    };
    let merge_base = match git_code(tools, &f.path, &["merge-base", base, &f.head], GIT_TIMEOUT)? {
        (0, out, _) => String::from_utf8_lossy(&out).trim().to_owned(),
        (1, _, _) => return Ok(None),
        (_, _, err) => return Err(ArchiveError::Failed(crate::tools::Tool::Git, err)),
    };
    let range = format!("{merge_base}..{}", f.head);
    let stat = git(
        tools,
        &f.path,
        &["diff", "--no-ext-diff", "--shortstat", &range],
        GIT_TIMEOUT,
    )?;
    Ok(Some(stat.trim().to_owned()))
}

fn pr_urls(f: &Facts) -> Vec<&str> {
    let mut urls: Vec<&str> = f
        .sessions
        .iter()
        .flat_map(|s| s.pr_urls.iter().map(String::as_str))
        .collect();
    urls.sort_unstable();
    urls.dedup();
    urls
}
