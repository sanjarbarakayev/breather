//! `head.bundle`: the commits the base lacks, including those only the
//! worktree's HEAD reflog reaches.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{ArchiveDir, ArchiveError, GIT_TIMEOUT, git, publish, random, temp_path};
use crate::facts::{Facts, REFLOG_WINDOW_MS, index_flags, reflog_only};
use crate::tools::Tools;

const BUNDLE_TIMEOUT: Duration = Duration::from_secs(600);
const HEAD_REF: &str = "refs/breather-archive/head";

/// Writes `head.bundle`; `None` when the base has every commit. Refuses when
/// HEAD or the branch moved since the facts were read, or a submodule holds
/// unpushed commits.
pub fn write_bundle(
    dir: &ArchiveDir,
    f: &Facts,
    tools: &Tools,
) -> Result<Option<PathBuf>, ArchiveError> {
    check_submodules(f, tools)?;
    let wt = f.path.as_path();
    let live = git(tools, wt, &["rev-parse", "--verify", "HEAD"], GIT_TIMEOUT)?;
    if live.trim() != f.head {
        return Err(ArchiveError::Moved(format!("HEAD is now {}", live.trim())));
    }
    let branch_ref = f.branch.as_ref().map(|b| format!("refs/heads/{b}"));
    if let Some(r) = &branch_ref {
        let tip = git(tools, wt, &["rev-parse", "--verify", r], GIT_TIMEOUT)?;
        if tip.trim() != f.head {
            return Err(ArchiveError::Moved(format!("{r} is now {}", tip.trim())));
        }
    }
    let since = dir.removed_at_ms() - REFLOG_WINDOW_MS;
    let (lost, _) =
        reflog_only(tools, wt, since).ok_or(ArchiveError::Facts("HEAD reflog unreadable"))?;
    let base = match &f.base {
        Some(b) => {
            let rev = format!("{b}^{{commit}}");
            Some(
                git(tools, wt, &["rev-parse", "--verify", &rev], GIT_TIMEOUT)?
                    .trim()
                    .to_owned(),
            )
        }
        None => None,
    };
    let not_base: Vec<&str> = base.iter().flat_map(|b| ["--not", b.as_str()]).collect();

    let new_commits = |tips: &[&str]| -> Result<bool, ArchiveError> {
        let mut args = vec!["rev-list", "--count"];
        args.extend(tips);
        args.extend(&not_base);
        Ok(git(tools, wt, &args, BUNDLE_TIMEOUT)?.trim() != "0")
    };
    // Reflog-only commits are off every ref, so never in base.
    let head_new = new_commits(&[f.head.as_str()])?;
    if !head_new && lost.is_empty() {
        return Ok(None);
    }

    // git leaves a ref out of the bundle when base has its commit, so HEAD and
    // the branch go in only when they bring commits.
    let mut refs = Vec::new();
    if head_new {
        refs.push((HEAD_REF.to_owned(), f.head.clone()));
        refs.extend(branch_ref.map(|r| (r, f.head.clone())));
    }
    refs.extend(
        lost.iter()
            .enumerate()
            .map(|(i, sha)| (format!("refs/breather-archive/reflog-{i}"), sha.clone())),
    );
    let scratch = dir.path().join(format!(".bundle-repo-{:016x}", random()));
    let path = dir.path().join("head.bundle");
    let tmp = temp_path(dir.path(), "head.bundle");
    let made = scratch_repo(tools, wt, &scratch, &f.head, &refs)
        .and_then(|()| bundle_in(tools, &scratch, &tmp, &refs, &not_base, head_new, f));
    let _ = fs::remove_dir_all(&scratch);
    if let Err(e) = made {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    publish(&tmp, &path)?;
    Ok(Some(path))
}

/// A bare repo that borrows the worktree's objects (alternates) and holds only
/// the refs to bundle, so `git bundle` gets ref names without the real repo
/// being written to.
fn scratch_repo(
    tools: &Tools,
    wt: &Path,
    scratch: &Path,
    head: &str,
    refs: &[(String, String)],
) -> Result<(), ArchiveError> {
    let common = git(
        tools,
        wt,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        GIT_TIMEOUT,
    )?;
    let objects = Path::new(common.trim()).join("objects");
    let parent = scratch
        .parent()
        .ok_or(ArchiveError::Facts("no archive folder"))?;
    let name = scratch
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(ArchiveError::Facts("archive path is not UTF-8"))?;
    git(tools, parent, &["init", "-q", "--bare", name], GIT_TIMEOUT)?;
    let io = |p: PathBuf, r: std::io::Result<()>| r.map_err(|e| ArchiveError::Io(p, e));
    let alternates = scratch.join("objects/info/alternates");
    let objects = objects
        .to_str()
        .ok_or(ArchiveError::Facts("repo path is not UTF-8"))?;
    io(
        alternates.clone(),
        fs::write(&alternates, format!("{objects}\n")),
    )?;
    // HEAD always resolves, even when only reflog refs are bundled.
    let mut packed = format!("{head} {HEAD_REF}\n");
    packed.extend(
        refs.iter()
            .filter(|(r, _)| r != HEAD_REF)
            .map(|(r, sha)| format!("{sha} {r}\n")),
    );
    let packed_path = scratch.join("packed-refs");
    io(packed_path.clone(), fs::write(&packed_path, packed))?;
    let head = scratch.join("HEAD");
    io(head.clone(), fs::write(&head, format!("ref: {HEAD_REF}\n")))
}

fn bundle_in(
    tools: &Tools,
    scratch: &Path,
    tmp: &Path,
    refs: &[(String, String)],
    not_base: &[&str],
    with_head: bool,
    f: &Facts,
) -> Result<(), ArchiveError> {
    let tmp = tmp
        .to_str()
        .ok_or(ArchiveError::Facts("archive path is not UTF-8"))?;
    let mut args = vec!["bundle", "create", "-q", tmp];
    if with_head {
        args.push("HEAD");
    }
    args.extend(refs.iter().map(|(r, _)| r.as_str()));
    args.extend(not_base);
    git(tools, scratch, &args, BUNDLE_TIMEOUT)?;
    git(
        tools,
        scratch,
        &["bundle", "verify", "-q", tmp],
        BUNDLE_TIMEOUT,
    )?;
    let heads = git(
        tools,
        scratch,
        &["bundle", "list-heads", tmp],
        BUNDLE_TIMEOUT,
    )?;
    let has = |name: &str, sha: &str| {
        heads
            .lines()
            .any(|l| l.split_once(' ') == Some((sha, name)))
    };
    let complete = (!with_head || has("HEAD", &f.head)) && refs.iter().all(|(r, sha)| has(r, sha));
    if complete {
        Ok(())
    } else {
        Err(ArchiveError::Facts("bundle lacks a ref it was given"))
    }
}

/// Refuses while any initialised submodule (recursively) has commits on HEAD
/// or a local branch that none of its remote-tracking refs has: its objects
/// live in the worktree's admin dir and go with it.
pub fn check_submodules(f: &Facts, tools: &Tools) -> Result<(), ArchiveError> {
    check_dir(&f.path, tools)
}

fn check_dir(dir: &Path, tools: &Tools) -> Result<(), ArchiveError> {
    let flags = index_flags(tools, dir).ok_or(ArchiveError::Facts("git ls-files failed"))?;
    for rel in &flags.submodules {
        let sub = dir.join(rel);
        // Not initialised: nothing of it exists locally.
        if fs::symlink_metadata(sub.join(".git")).is_err() {
            continue;
        }
        let local = git(
            tools,
            &sub,
            &[
                "rev-list",
                "--count",
                "HEAD",
                "--branches",
                "--not",
                "--remotes",
            ],
            GIT_TIMEOUT,
        )?;
        if local.trim() != "0" {
            return Err(ArchiveError::Submodule(sub));
        }
        check_dir(&sub, tools)?;
    }
    Ok(())
}
