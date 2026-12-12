//! Which worktrees have a process working inside them.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::sessions::inside;
use crate::tools::{Tool, Tools};

const LSOF_TIMEOUT: Duration = Duration::from_secs(60);

/// Working directories of running processes; `None` when they could not be listed.
#[derive(Debug, Clone)]
pub struct ProcessCwds(Option<Vec<PathBuf>>);

impl ProcessCwds {
    /// One `lsof` call for the whole scan; other users' processes are not visible.
    pub fn scan(tools: &Tools) -> ProcessCwds {
        match tools.run(
            Tool::Lsof,
            ["-w", "-a", "-d", "cwd", "-Fn"],
            None,
            LSOF_TIMEOUT,
        ) {
            // lsof exits 1 when some process vanished mid-listing; output still counts.
            Ok(out) if !out.stdout.is_empty() => {
                ProcessCwds(Some(Self::parse(&String::from_utf8_lossy(&out.stdout))))
            }
            _ => ProcessCwds(None),
        }
    }

    pub fn from_paths(paths: Vec<PathBuf>) -> ProcessCwds {
        ProcessCwds(Some(paths))
    }

    pub fn unknown() -> ProcessCwds {
        ProcessCwds(None)
    }

    /// The `n` (name) lines of `lsof -F` output.
    pub fn parse(lsof: &str) -> Vec<PathBuf> {
        lsof.lines()
            .filter_map(|l| l.strip_prefix('n'))
            .map(PathBuf::from)
            .collect()
    }

    /// `None` when unknown.
    pub(crate) fn any_inside(&self, dirs: &[&Path]) -> Option<bool> {
        let cwds = self.0.as_ref()?;
        Some(cwds.iter().any(|c| dirs.iter().any(|d| inside(c, d))))
    }
}
