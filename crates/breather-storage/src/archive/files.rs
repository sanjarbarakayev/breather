//! What git's commits do not hold: `staged.patch` (the index),
//! `worktree.patch` (index to disk) and `files.tar.gz` (files on disk that are
//! untracked, changed, hidden from status, or ignored and not rebuildable).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use super::{ArchiveDir, ArchiveError, GIT_TIMEOUT, git, git_bytes, publish, temp_path, write_new};
use crate::facts::{Facts, index_flags, scan_ignored, status_entries};
use crate::tools::{Tool, Tools};

const TAR_TIMEOUT: Duration = Duration::from_secs(600);

/// Same output whatever the repo config says, so `git apply` can restore it.
const DIFF: [&str; 8] = [
    "diff",
    "--binary",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--submodule=short",
];

/// Writes whichever of the three files has content and returns their paths.
/// An error when the facts report local work yet nothing could be saved.
pub fn write_local_files(
    dir: &ArchiveDir,
    f: &Facts,
    tools: &Tools,
) -> Result<Vec<PathBuf>, ArchiveError> {
    let mut saved = Vec::new();
    let staged = git_bytes(
        tools,
        &f.path,
        &[&DIFF[..], &["--cached"]].concat(),
        TAR_TIMEOUT,
    )?;
    if !staged.is_empty() {
        saved.push(write_new(dir.path(), "staged.patch", &staged)?);
    }
    let working = git_bytes(tools, &f.path, &DIFF, TAR_TIMEOUT)?;
    if !working.is_empty() {
        saved.push(write_new(dir.path(), "worktree.patch", &working)?);
    }
    let names = local_files(f, tools)?;
    if !names.is_empty() {
        saved.push(write_tar(dir.path(), &f.path, &names, tools)?);
    }
    let reported = f.uncommitted > 0 || f.hidden > 0 || !f.blocking_ignored.is_empty();
    if reported && saved.is_empty() {
        return Err(ArchiveError::Moved(
            "local work was reported but nothing is left to save".into(),
        ));
    }
    Ok(saved)
}

fn write_tar(
    dir: &Path,
    wt: &Path,
    names: &BTreeSet<String>,
    tools: &Tools,
) -> Result<PathBuf, ArchiveError> {
    let path = dir.join("files.tar.gz");
    let tmp = temp_path(dir, "files.tar.gz");
    let list = temp_path(dir, "files.list");
    // `./` keeps a name like `-C` from reading as a tar option inside the list.
    let body: Vec<u8> = names
        .iter()
        .flat_map(|n| format!("./{n}\0").into_bytes())
        .collect();
    fs::write(&list, body).map_err(|e| ArchiveError::Io(list.clone(), e))?;
    let out = tools.run(
        Tool::Tar,
        [
            "-c".as_ref(),
            "-z".as_ref(),
            "-f".as_ref(),
            tmp.as_os_str(),
            "-C".as_ref(),
            wt.as_os_str(),
            "--null".as_ref(),
            "-T".as_ref(),
            list.as_os_str(),
        ],
        None,
        TAR_TIMEOUT,
    );
    let _ = fs::remove_file(&list);
    let ok = match out {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(ArchiveError::Failed(
            Tool::Tar,
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )),
        Err(e) => Err(ArchiveError::Tool(e)),
    };
    if let Err(e) = ok {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    publish(&tmp, &path)?;
    Ok(path)
}

/// Paths on disk to save, relative to the worktree: changed or untracked
/// (a deleted one is in the patches), hidden from status, ignored and blocking.
/// Ignored paths are read again here and added to the facts' own: a file made
/// since the facts were read must be saved too.
fn local_files(f: &Facts, tools: &Tools) -> Result<BTreeSet<String>, ArchiveError> {
    let status = git(
        tools,
        &f.path,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--ignored=matching",
            "-uall",
            "--ignore-submodules=none",
        ],
        GIT_TIMEOUT,
    )?;
    // `f.repo` is the main checkout the facts compared ignored files against.
    let blocking = scan_ignored(status.as_bytes(), &f.path, &f.repo).blocking;
    let hidden = index_flags(tools, &f.path)
        .ok_or(ArchiveError::Facts("git ls-files failed"))?
        .hidden;
    let on_disk = |rel: &String| fs::symlink_metadata(f.path.join(rel)).is_ok();
    let changed = status_entries(status.as_bytes())
        .into_iter()
        .filter(|(code, _)| code != "!!")
        .map(|(_, rel)| rel);
    let names: BTreeSet<String> = changed
        .chain(hidden)
        .filter(on_disk)
        .chain(f.blocking_ignored.iter().cloned())
        .chain(blocking)
        .map(|n| n.trim_end_matches('/').to_owned())
        .collect();
    let outside = names.iter().any(|n| {
        n.is_empty()
            || Path::new(n)
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
    });
    if outside {
        return Err(ArchiveError::Facts("a local file path leaves the worktree"));
    }
    Ok(names)
}
