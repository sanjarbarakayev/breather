//! How recently a worktree was used, and roughly how big it is.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use super::ignored::is_rebuildable;
use crate::tools::{Tool, Tools};

const DU_TIMEOUT: Duration = Duration::from_secs(120);
/// Bounds the mtime walk on a huge tree.
pub(crate) const MTIME_WALK_LIMIT: usize = 200_000;

/// Newest mtime of files and symlinks outside `.git`, skipped folders and
/// rebuildable files. `skip`: rebuildable folders git reports as ignored; without
/// it, folders are skipped by name. `Err` when a folder cannot be read or the
/// walk passes `limit` entries: the answer would only be a lower bound.
pub(crate) fn newest_mtime_ms(
    root: &Path,
    skip: Option<&BTreeSet<String>>,
    limit: usize,
) -> Result<Option<i64>, ()> {
    let mut newest: Option<i64> = None;
    let mut stack = vec![String::new()];
    let mut seen = 0usize;
    while let Some(rel) = stack.pop() {
        let entries = fs::read_dir(root.join(&rel)).map_err(|_| ())?;
        for entry in entries {
            let entry = entry.map_err(|_| ())?;
            seen += 1;
            if seen > limit {
                return Err(());
            }
            let meta = entry.metadata().map_err(|_| ())?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if meta.is_dir() {
                let skipped = match skip {
                    Some(dirs) => dirs.contains(&child),
                    None => is_rebuildable(root, &child, true),
                };
                if name != ".git" && !skipped {
                    stack.push(child);
                }
                continue;
            }
            // A linked worktree's `.git` is a file written at creation, not activity.
            if name == ".git" || is_rebuildable(root, &child, false) {
                continue;
            }
            let ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64);
            if let Some(ms) = ms {
                newest = Some(newest.map_or(ms, |n| n.max(ms)));
            }
        }
    }
    Ok(newest)
}

pub(crate) fn du_bytes(tools: &Tools, path: &Path) -> u64 {
    tools
        .run(
            Tool::Du,
            [std::ffi::OsStr::new("-sk"), path.as_os_str()],
            None,
            DU_TIMEOUT,
        )
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })
        .map_or(0, |kb| kb * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_over_the_limit_is_unknown() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "a").unwrap();
        std::fs::write(dir.path().join("b"), "b").unwrap();
        assert!(newest_mtime_ms(dir.path(), None, 2).unwrap().is_some());
        assert_eq!(newest_mtime_ms(dir.path(), None, 1), Err(()));
    }

    #[test]
    fn only_listed_folders_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("bin")).unwrap();
        std::fs::write(dir.path().join("bin/run.sh"), "x").unwrap();
        assert!(
            newest_mtime_ms(dir.path(), Some(&BTreeSet::new()), 10)
                .unwrap()
                .is_some()
        );
        let skip = BTreeSet::from(["bin".to_owned()]);
        assert_eq!(newest_mtime_ms(dir.path(), Some(&skip), 10), Ok(None));
        // By name, a lone `bin/` with no .NET project beside it is scripts.
        assert!(newest_mtime_ms(dir.path(), None, 10).unwrap().is_some());
        std::fs::rename(dir.path().join("bin"), dir.path().join("node_modules")).unwrap();
        assert_eq!(newest_mtime_ms(dir.path(), None, 10), Ok(None));
    }
}
