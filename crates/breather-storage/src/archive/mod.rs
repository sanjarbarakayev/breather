//! What is saved before a worktree is removed.
//!
//! Each removal gets its own new folder,
//! `<root>/<repo>-<path hash>/<worktree>-<head12>-<ms>-<rand4>/`, holding
//! `summary.json`, `head.bundle`, `files.tar.gz`, `staged.patch` and
//! `worktree.patch`. Nothing is ever replaced: the folder is created
//! exclusively and each file is published with `link`, which fails on an
//! existing name. Any error means the caller must not remove the worktree.

mod bundle;
mod files;
mod summary;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_bundle;
#[cfg(test)]
mod tests_files;

use std::collections::hash_map::RandomState;
use std::fmt;
use std::fs::{self, File};
use std::hash::BuildHasher;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::facts::{Facts, now_ms};
use crate::tools::{Tool, ToolError, Tools};

pub use bundle::{check_submodules, write_bundle};
pub use files::write_local_files;
pub use summary::write_summary;

const GIT_TIMEOUT: Duration = Duration::from_secs(60);
const CREATE_TRIES: usize = 16;

#[derive(Debug)]
pub enum ArchiveError {
    /// The facts lack what the archive needs (HEAD, a readable path).
    Facts(&'static str),
    Io(PathBuf, io::Error),
    Tool(ToolError),
    /// A tool ran and failed; its stderr.
    Failed(Tool, String),
    /// The worktree changed after its facts were read.
    Moved(String),
    /// A submodule holds commits its remote lacks; its history would go with the worktree.
    Submodule(PathBuf),
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArchiveError::Facts(what) => write!(f, "cannot archive: {what}"),
            ArchiveError::Io(p, e) => write!(f, "{}: {e}", p.display()),
            ArchiveError::Tool(e) => write!(f, "{e}"),
            ArchiveError::Failed(t, err) => write!(f, "{} failed: {}", t.name(), err.trim()),
            ArchiveError::Moved(what) => write!(f, "worktree changed since the scan: {what}"),
            ArchiveError::Submodule(p) => {
                write!(f, "submodule {} has unpushed commits", p.display())
            }
        }
    }
}

impl std::error::Error for ArchiveError {}

/// The folder of one removal's archive, created new for it.
#[derive(Debug)]
pub struct ArchiveDir {
    path: PathBuf,
    removed_at_ms: i64,
}

impl ArchiveDir {
    pub fn create(root: &Path, f: &Facts) -> Result<ArchiveDir, ArchiveError> {
        if f.head.len() < 12 {
            return Err(ArchiveError::Facts("HEAD is unknown"));
        }
        let name = |p: &Path| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .ok_or(ArchiveError::Facts("path has no folder name"))
        };
        // Two repos named alike (`~/dev/a/app`, `~/dev/b/app`) must not share a folder.
        let repo_dir = root.join(format!(
            "{}-{:08x}",
            name(&f.repo)?,
            fnv1a(f.repo.as_os_str().as_bytes())
        ));
        fs::create_dir_all(&repo_dir).map_err(|e| ArchiveError::Io(repo_dir.clone(), e))?;
        let removed_at_ms = now_ms();
        let stem = format!("{}-{}-{removed_at_ms}", name(&f.path)?, &f.head[..12]);
        for _ in 0..CREATE_TRIES {
            let path = repo_dir.join(format!("{stem}-{:04x}", random() as u16));
            match fs::create_dir(&path) {
                Ok(()) => {
                    return Ok(ArchiveDir {
                        path,
                        removed_at_ms,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(ArchiveError::Io(path, e)),
            }
        }
        Err(ArchiveError::Facts("no free archive folder name"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn removed_at_ms(&self) -> i64 {
        self.removed_at_ms
    }
}

/// Writes `bytes` to `dir/name`, which must not exist yet.
pub(crate) fn write_new(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, ArchiveError> {
    let tmp = temp_path(dir, name);
    let written = File::create_new(&tmp).and_then(|mut file| file.write_all(bytes));
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(ArchiveError::Io(tmp, e));
    }
    let path = dir.join(name);
    publish(&tmp, &path)?;
    Ok(path)
}

/// A hidden sibling, unique per call, so a reader never sees a partial file
/// under the final name.
fn temp_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!(
        ".{name}.tmp-{}-{:016x}",
        std::process::id(),
        random()
    ))
}

/// Flushes a finished temp file and links it under its final name; `link`
/// fails when that name exists, so nothing is ever replaced. The temp file is
/// removed either way.
fn publish(tmp: &Path, path: &Path) -> Result<(), ArchiveError> {
    let done = File::open(tmp)
        .and_then(|f| f.sync_all())
        .and_then(|()| fs::hard_link(tmp, path));
    let _ = fs::remove_file(tmp);
    done.map_err(|e| ArchiveError::Io(path.to_path_buf(), e))?;
    // The new name itself must survive a crash too.
    if let Some(dir) = path.parent() {
        File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| ArchiveError::Io(dir.to_path_buf(), e))?;
    }
    Ok(())
}

/// Stdout of a successful git run in `dir`.
fn git(
    tools: &Tools,
    dir: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<String, ArchiveError> {
    let out = git_bytes(tools, dir, args, timeout)?;
    String::from_utf8(out).map_err(|_| ArchiveError::Facts("git output is not UTF-8"))
}

fn git_bytes(
    tools: &Tools,
    dir: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<Vec<u8>, ArchiveError> {
    match git_code(tools, dir, args, timeout)? {
        (0, out, _) => Ok(out),
        (_, _, err) => Err(ArchiveError::Failed(Tool::Git, err)),
    }
}

/// Exit code, stdout and stderr; an error only when git could not run to the end.
fn git_code(
    tools: &Tools,
    dir: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<(i32, Vec<u8>, String), ArchiveError> {
    let dir = dir
        .to_str()
        .ok_or(ArchiveError::Facts("path is not UTF-8"))?;
    let mut all = vec!["-c", "core.fsmonitor=false", "-C", dir];
    all.extend_from_slice(args);
    let out = tools
        .run(Tool::Git, &all, None, timeout)
        .map_err(ArchiveError::Tool)?;
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    match out.status.code() {
        Some(code) => Ok((code, out.stdout, stderr)),
        None => Err(ArchiveError::Failed(Tool::Git, "killed by a signal".into())),
    }
}

/// Stable across runs, unlike `std`'s hasher: names the repo's archive folder.
fn fnv1a(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(*b)).wrapping_mul(0x0100_0193)
    })
}

/// Randomly keyed by the OS on each call; enough to keep names apart.
fn random() -> u64 {
    RandomState::new().hash_one(now_ms())
}
