//! Which worktrees have a process working inside them.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::tools::{Tool, Tools};

const LSOF_TIMEOUT: Duration = Duration::from_secs(60);

/// The names lsof printed (working directories or open files), exactly as printed under
/// `LC_ALL=C`; `None` when they could not be listed. Folders are escaped the same way to
/// be compared, so no name has to be decoded.
#[derive(Debug, Clone)]
pub struct ProcessCwds(Option<Vec<Vec<u8>>>);

impl ProcessCwds {
    /// One `lsof` call for the whole scan; other users' processes are not visible.
    pub fn scan(tools: &Tools) -> ProcessCwds {
        Self::listed(tools, &["-w", "-a", "-d", "cwd", "-Fn"])
    }

    /// Every open file of every visible process, working directories and mapped
    /// executables included: one `lsof` call, a fraction of a second.
    pub fn open_files(tools: &Tools) -> ProcessCwds {
        Self::listed(tools, &["-w", "-n", "-P", "-Fn"])
    }

    fn listed(tools: &Tools, args: &[&str]) -> ProcessCwds {
        match tools.run(Tool::Lsof, args, None, LSOF_TIMEOUT) {
            // lsof exits 1 when some process vanished mid-listing; output still counts.
            Ok(out) if !out.stdout.is_empty() => ProcessCwds(Some(Self::parse(&out.stdout))),
            _ => ProcessCwds(None),
        }
    }

    pub fn from_paths(paths: Vec<PathBuf>) -> ProcessCwds {
        ProcessCwds(Some(paths.iter().map(|p| escape(p)).collect()))
    }

    /// `lsof -Fn` output as it was printed.
    pub fn from_lsof(out: &[u8]) -> ProcessCwds {
        ProcessCwds(Some(Self::parse(out)))
    }

    pub fn unknown() -> ProcessCwds {
        ProcessCwds(None)
    }

    /// The `n` (name) lines of `lsof -F` output, as printed.
    pub fn parse(lsof: &[u8]) -> Vec<Vec<u8>> {
        lsof.split(|b| *b == b'\n')
            .filter_map(|l| l.strip_prefix(b"n"))
            .map(<[u8]>::to_vec)
            .collect()
    }

    /// Working folders of `pids`.
    pub(crate) fn of_pids(tools: &Tools, pids: &str) -> ProcessCwds {
        Self::listed(tools, &["-w", "-a", "-p", pids, "-d", "cwd", "-Fn"])
    }

    /// Whether a listed path is `dir`, is inside it or holds it. `None` when unknown.
    pub(crate) fn overlaps(&self, dir: &Path) -> Option<bool> {
        let names = self.0.as_ref()?;
        let dir = escape(dir);
        Some(names.iter().any(|n| under(n, &dir) || under(&dir, n)))
    }

    /// `None` when unknown.
    pub(crate) fn any_inside(&self, dirs: &[&Path]) -> Option<bool> {
        let names = self.0.as_ref()?;
        let dirs: Vec<Vec<u8>> = dirs.iter().map(|d| escape(d)).collect();
        Some(names.iter().any(|n| dirs.iter().any(|d| under(n, d))))
    }
}

/// `name` is `dir` or below it, on a component boundary (`alph` is not inside `alpha`).
fn under(name: &[u8], dir: &[u8]) -> bool {
    let dir = match dir {
        [rest @ .., b'/'] if !rest.is_empty() => rest,
        d => d,
    };
    match name.strip_prefix(dir) {
        Some(rest) => rest.is_empty() || rest[0] == b'/' || dir == b"/",
        None => false,
    }
}

/// A path as lsof prints it without a locale (lsof(8), OUTPUT): printable ASCII as is,
/// `\` and `^` included; `\[bfnrt]`; other controls as `^@`..`^_`, `^?`; the rest `\xNN`.
pub(crate) fn escape(path: &Path) -> Vec<u8> {
    let mut out = Vec::new();
    for &b in path.as_os_str().as_bytes() {
        match b {
            0x20..=0x7e => out.push(b),
            0x08 => out.extend_from_slice(b"\\b"),
            0x0c => out.extend_from_slice(b"\\f"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0x00..=0x1f => out.extend_from_slice(&[b'^', b + 0x40]),
            0x7f => out.extend_from_slice(b"^?"),
            _ => out.extend_from_slice(format!("\\x{b:02x}").as_bytes()),
        }
    }
    out
}
