//! A fingerprint of everything an on-click archive saves, to tell whether the
//! worktree changed while the archive was being written.

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::facts::{Git, is_rebuildable, status_entries};
use crate::tools::Tools;

/// HEAD, branch, index and working-tree diffs, the status list, and size and
/// mtime of every untracked or ignored non-rebuildable file. `None` when git
/// or the file walk failed.
pub(super) fn fingerprint(tools: &Tools, wt: &Path) -> Option<u64> {
    let git = Git { tools };
    let mut h = DefaultHasher::new();
    git.out(wt, &["rev-parse", "--verify", "HEAD"])?
        .hash(&mut h);
    git.code(wt, &["symbolic-ref", "-q", "HEAD"])?.hash(&mut h);
    let status = git.raw(
        wt,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored=matching",
            "-uall",
            "--ignore-submodules=none",
        ],
    )?;
    status.hash(&mut h);
    for args in [
        &[
            "diff",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            "--cached",
        ][..],
        &["diff", "--binary", "--no-ext-diff", "--no-textconv"][..],
    ] {
        git.raw(wt, args)?.hash(&mut h);
    }
    // A second edit to an already untracked or ignored file leaves the status line as it was.
    for (code, raw) in status_entries(&status) {
        let folder = raw.ends_with('/');
        let rel = raw.trim_end_matches('/');
        if (code == "??" || code == "!!") && !is_rebuildable(wt, rel, folder) {
            stat_tree(wt, rel, &mut h)?;
        }
    }
    Some(h.finish())
}

/// Path, size and mtime of `rel` and everything under it, rebuildable folders skipped.
fn stat_tree(wt: &Path, rel: &str, h: &mut DefaultHasher) -> Option<()> {
    let meta = fs::symlink_metadata(wt.join(rel)).ok()?;
    rel.hash(h);
    meta.len().hash(h);
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .hash(h);
    if meta.is_dir() {
        let mut names: Vec<String> = fs::read_dir(wt.join(rel))
            .ok()?
            .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect::<Result<_, _>>()
            .ok()?;
        names.sort();
        for name in names {
            let child = format!("{rel}/{name}");
            let is_dir = fs::symlink_metadata(wt.join(&child)).is_ok_and(|m| m.is_dir());
            if !is_rebuildable(wt, &child, is_dir) {
                stat_tree(wt, &child, h)?;
            }
        }
    }
    Some(())
}
