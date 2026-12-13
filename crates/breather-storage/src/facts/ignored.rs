//! Ignored files that would be lost with the worktree.

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufReader, Read};
use std::path::Path;

use super::same_dir;

/// Folders anyone can rebuild (`pnpm install`, a build); `.husky/_` is matched as a pair.
/// `bin` and `obj` count only beside a .NET project file (`DOTNET_DIRS`).
pub const REBUILDABLE_DIRS: [&str; 18] = [
    "node_modules",
    ".next",
    "dist",
    "build",
    "coverage",
    ".turbo",
    "target",
    ".cache",
    ".nuxt",
    ".output",
    "test-results",
    "playwright-report",
    ".vite",
    ".svelte-kit",
    ".eslintcache",
    ".vercel",
    "storybook-static",
    ".parcel-cache",
];
pub const REBUILDABLE_SUFFIXES: [&str; 2] = [".tsbuildinfo", ".log"];
pub const REBUILDABLE_NAMES: [&str; 4] = [
    ".DS_Store",
    "auto-imports.d.ts",
    "components.d.ts",
    "typed-router.d.ts",
];

const COMPARE_LIMIT: usize = 10_000;

/// .NET output folders, and the project files that must sit in the same folder:
/// a `bin/` of hand-written scripts is data.
const DOTNET_DIRS: [&str; 2] = ["bin", "obj"];
const DOTNET_PROJECTS: [&str; 3] = [".csproj", ".fsproj", ".vbproj"];

/// .NET build output that `.gitignore` templates ignore below a tracked `bin/`
/// or `obj/` (`[Rr]elease/`): the pair (parent, folder); `*` is any folder.
/// Counts only when a project file sits beside that `bin/` or `obj/`.
const DOTNET_OUTPUT: [(&str, &str); 5] = [
    ("bin", "Debug"),
    ("bin", "debug"),
    ("bin", "Release"),
    ("bin", "release"),
    ("obj", "*"),
];

/// Whether an ignored path under the worktree `wt` can be rebuilt. A folder
/// counts by its own name (`node_modules`, `.husky/_`, a .NET output folder),
/// never by a name higher up its path: `build/certs/` under a tracked `build/`
/// is data. A file counts by its name (`.DS_Store`, `*.log`) or when husky
/// generated it (`.husky/_/`).
pub fn is_rebuildable(wt: &Path, rel: &str, folder: bool) -> bool {
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    let Some(last) = parts.last() else {
        return false;
    };
    if folder {
        REBUILDABLE_DIRS.contains(last)
            || (DOTNET_DIRS.contains(last)
                && dotnet_project_in(&wt.join(parts[..parts.len() - 1].join("/"))))
            || parts.ends_with(&[".husky", "_"])
            || (parts.windows(2).last().is_some_and(|w| {
                DOTNET_OUTPUT
                    .iter()
                    .any(|(parent, name)| w[0] == *parent && (*name == "*" || w[1] == *name))
            }) && dotnet_project_in(&wt.join(parts[..parts.len() - 2].join("/"))))
    } else {
        parts.windows(2).any(|w| w == [".husky", "_"])
            || REBUILDABLE_NAMES.contains(last)
            || REBUILDABLE_SUFFIXES.iter().any(|s| last.ends_with(s))
    }
}

/// `dir` holds a `*.csproj`, `*.fsproj` or `*.vbproj` file.
fn dotnet_project_in(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            DOTNET_PROJECTS.iter().any(|ext| name.ends_with(ext))
                && e.file_type().is_ok_and(|t| t.is_file())
        })
    })
}

/// Entries of `git status -z`: (two status letters, path). A rename or copy
/// entry is followed by its source path as a separate field, which is skipped.
pub(crate) fn status_entries(status: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut fields = status.split(|b| *b == 0).filter(|f| !f.is_empty());
    while let Some(entry) = fields.next() {
        if matches!(entry.first(), Some(b'R' | b'C')) {
            fields.next();
        }
        let text = String::from_utf8_lossy(entry);
        if let (Some(code), Some(path)) = (text.get(..2), text.get(3..)) {
            out.push((code.to_owned(), path.to_owned()));
        }
    }
    out
}

/// Changed tracked files plus untracked files that would be lost. Only
/// `.DS_Store` and a byte-identical copy of the main checkout's file are
/// skipped: generator names (`components.d.ts`) count, since the repo does not
/// ignore them.
pub(super) fn count_uncommitted(status: &[u8], wt: &Path, main_checkout: &Path) -> u32 {
    status_entries(status)
        .iter()
        .filter(|(code, rel)| match code.as_str() {
            "!!" => false,
            "??" => {
                let rel = rel.trim_end_matches('/');
                let ds_store = rel.rsplit('/').next() == Some(".DS_Store");
                !(ds_store || same_tree_as_main(wt, main_checkout, rel, Walk::Everything))
            }
            _ => true,
        })
        .count() as u32
}

/// What `git status -z --ignored=matching -uall` says about ignored paths.
pub(crate) struct Ignored {
    /// Paths that are neither rebuildable nor identical to the main checkout's copy.
    pub(crate) blocking: Vec<String>,
    /// Rebuildable folders ignored as a whole, relative to the worktree.
    pub(crate) rebuildable_dirs: BTreeSet<String>,
}

/// Each matched path is listed as itself (a folder ends in `/`), never a
/// parent collapsed over it.
pub(crate) fn scan_ignored(status: &[u8], wt: &Path, main_checkout: &Path) -> Ignored {
    let mut out = Ignored {
        blocking: Vec::new(),
        rebuildable_dirs: BTreeSet::new(),
    };
    for (code, raw) in status_entries(status) {
        if code != "!!" {
            continue;
        }
        let folder = raw.ends_with('/');
        let rel = raw.trim_end_matches('/');
        if is_rebuildable(wt, rel, folder) {
            if folder {
                out.rebuildable_dirs.insert(rel.to_owned());
            }
        } else if !same_tree_as_main(wt, main_checkout, rel, Walk::SkipRebuildable) {
            out.blocking.push(rel.to_owned());
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Walk {
    /// Inside an ignored folder: rebuildable files and folders are not compared.
    SkipRebuildable,
    /// An untracked path (a file, or a nested repo): every file is compared.
    Everything,
}

/// A file, or every file under a folder, has a byte-identical copy at the same
/// place in the main checkout (`.claude/settings.local.json`).
fn same_tree_as_main(wt: &Path, main_checkout: &Path, rel: &str, walk: Walk) -> bool {
    let skip = walk == Walk::SkipRebuildable;
    let mut stack = vec![rel.to_owned()];
    let mut seen = 0usize;
    while let Some(rel) = stack.pop() {
        let path = wt.join(&rel);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return false;
        };
        if !meta.is_dir() {
            if !(skip && is_rebuildable(wt, &rel, false))
                && !same_as_main(&path, &main_checkout.join(&rel))
            {
                return false;
            }
            continue;
        }
        let Ok(entries) = fs::read_dir(&path) else {
            return false;
        };
        for entry in entries {
            seen += 1;
            // A folder too large to compare is treated as local data.
            let Ok(entry) = entry else { return false };
            if seen > COMPARE_LIMIT {
                return false;
            }
            let child = format!("{rel}/{}", entry.file_name().to_string_lossy());
            let folder = entry.file_type().is_ok_and(|t| t.is_dir());
            if !(skip && is_rebuildable(wt, &child, folder)) {
                stack.push(child);
            }
        }
    }
    true
}

/// Both are regular files with the same bytes.
fn same_as_main(file: &Path, main: &Path) -> bool {
    if same_dir(file, main) {
        return false;
    }
    let (Ok(a), Ok(b)) = (fs::metadata(file), fs::metadata(main)) else {
        return false;
    };
    if !a.is_file() || !b.is_file() || a.len() != b.len() {
        return false;
    }
    let (Ok(fa), Ok(fb)) = (fs::File::open(file), fs::File::open(main)) else {
        return false;
    };
    let (mut ra, mut rb) = (BufReader::new(fa), BufReader::new(fb));
    let (mut ba, mut bb) = ([0u8; 8192], [0u8; 8192]);
    loop {
        let (Ok(na), Ok(nb)) = (ra.read(&mut ba), rb.read(&mut bb)) else {
            return false;
        };
        if na != nb || ba[..na] != bb[..nb] {
            return false;
        }
        if na == 0 {
            return true;
        }
    }
}
