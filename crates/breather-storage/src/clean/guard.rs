//! Whether one category entry may be removed now. The same rules run at scan time (for
//! `CategoryEntry::blocked`) and twice at run time: before `du` and right before the delete.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use super::LIGHTEN_DIRS;
use super::worktree::main_checkout;
use crate::facts::{Git, ProcessCwds, ignored_untracked};
use crate::report::{CategoryKind, Skip};
use crate::sessions::{canon, inside};
use crate::tools::Tools;

/// Playwright's browsers are a category of their own.
pub(super) const PLAYWRIGHT: &str = "ms-playwright";
/// How deep below an entry a nested `.git` is looked for; deeper ones are not seen.
const NEST_DEPTH: usize = 4;
/// Past this many entries the search stops and the entry is refused as unreadable.
const NEST_ENTRIES: usize = 100_000;

/// An installed app, by lower-cased bundle id.
#[derive(Debug, Clone)]
pub(super) struct App {
    pub(super) name: String,
    /// The real path of its `.app` bundle.
    pub(super) path: PathBuf,
}

pub(super) type Apps = HashMap<String, App>;

/// `dir` is `home` or an ancestor of it. Files are compared, not names: symlinks, `..`,
/// letter case and firmlinks all reach the same folder. Unreadable counts as holding it.
pub(super) fn holds_home(dir: &Path, home: &Path) -> bool {
    let id = |p: &Path| fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
    let (Ok(dir), Ok(real)) = (fs::canonicalize(dir), fs::canonicalize(home)) else {
        return true;
    };
    let Some(wanted) = id(&real) else {
        return true;
    };
    let parts: Vec<_> = real
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .collect();
    (0..=parts.len()).any(|from| {
        let mut at = dir.clone();
        at.extend(&parts[from..]);
        id(&at) == Some(wanted)
    })
}

/// The category roots as real paths.
#[derive(Debug, Clone)]
pub(super) struct Roots {
    /// Every configured dev root, as real paths.
    pub(super) dev_roots: Vec<PathBuf>,
    pub(super) home: PathBuf,
    pub(super) library_caches: PathBuf,
    pub(super) derived_data: PathBuf,
    pub(super) playwright: PathBuf,
}

impl Roots {
    pub(super) fn of(env: &super::Env) -> Roots {
        Roots {
            dev_roots: env.dev_roots.iter().map(|r| canon(r)).collect(),
            home: canon(&env.home),
            library_caches: canon(&env.library_caches),
            derived_data: canon(&env.derived_data),
            playwright: canon(&env.playwright_browsers),
        }
    }

    /// A real directory at its canonical path, directly in the category's root.
    pub(super) fn shape(&self, kind: CategoryKind, path: &Path) -> Result<(), Skip> {
        let meta = fs::symlink_metadata(path).map_err(gone_or_unreadable)?;
        if !meta.is_dir() {
            return Err(Skip::NotADirectory);
        }
        let real = fs::canonicalize(path).map_err(gone_or_unreadable)?;
        if !path.is_absolute() || real != path {
            return Err(Skip::NotAllowed);
        }
        let parent = path.parent().ok_or(Skip::NotAllowed)?;
        let fits = match kind {
            CategoryKind::LibraryCaches => {
                parent == self.library_caches
                    && path != self.playwright
                    && path.file_name().is_some_and(|n| n != PLAYWRIGHT)
            }
            CategoryKind::DerivedData => parent == self.derived_data,
            // A checkout at or above home: its `dist` could be the user's own `~/dist`.
            CategoryKind::BuildOutput => {
                build_shape(&self.dev_roots, parent, path) && !holds_home(parent, &self.home)
            }
            _ => false,
        };
        if fits { Ok(()) } else { Err(Skip::NotAllowed) }
    }
}

pub(super) struct Guard<'a> {
    pub(super) tools: &'a Tools,
    pub(super) roots: &'a Roots,
    pub(super) apps: &'a Apps,
    /// Open files of all processes (`ProcessCwds::open_files`).
    pub(super) open: &'a ProcessCwds,
}

impl Guard<'_> {
    /// `None` when `path` may go: shape, git, nested repos, then use, cheapest first.
    pub(super) fn blocked(&self, kind: CategoryKind, path: &Path) -> Option<Skip> {
        if let Err(skip) = self.roots.shape(kind, path) {
            return Some(skip);
        }
        let parent = path.parent()?;
        if kind == CategoryKind::BuildOutput
            && let Some(skip) = git_blocks(self.tools, parent, path)
        {
            return Some(skip);
        }
        let skip: &[&str] = match kind {
            // SwiftPM clones; Xcode fetches them again.
            CategoryKind::DerivedData => &["SourcePackages/checkouts"],
            _ => &[],
        };
        match nested_git(path, skip) {
            Ok(false) => {}
            Ok(true) => return Some(Skip::NestedRepo),
            Err(()) => return Some(Skip::Unreadable),
        }
        self.in_use(kind, path)
    }

    /// A build folder is in use while anything works in its repo (`next dev`, `cargo`);
    /// a cache while a file inside is open or its app runs.
    fn in_use(&self, kind: CategoryKind, path: &Path) -> Option<Skip> {
        let open = |dir: &Path| self.open.any_inside(&[dir]);
        let watched = match kind {
            CategoryKind::BuildOutput => path.parent()?,
            _ => path,
        };
        match open(watched) {
            None => return Some(Skip::ProcessesUnreadable),
            Some(true) => return Some(Skip::InUse),
            Some(false) => {}
        }
        if kind != CategoryKind::LibraryCaches {
            return None;
        }
        let id = path.file_name()?.to_string_lossy().to_lowercase();
        let app = self.apps.get(&id)?;
        (open(&app.path) == Some(true)).then(|| Skip::AppRunning {
            app: app.name.clone(),
        })
    }
}

/// `main` is a main checkout; git reports `dir` ignored, tracks nothing in it, and lists
/// none of its worktrees inside it.
pub(super) fn git_blocks(tools: &Tools, main: &Path, dir: &Path) -> Option<Skip> {
    if main_checkout(tools, main).as_deref() != Some(main) {
        return Some(Skip::NotAllowed);
    }
    let git = Git { tools };
    let Some(rel) = dir.strip_prefix(main).ok().and_then(Path::to_str) else {
        return Some(Skip::NotAllowed);
    };
    match ignored_untracked(&git, main, rel) {
        Some(true) => {}
        Some(false) => return Some(Skip::Tracked),
        None => return Some(Skip::GitUnreadable),
    }
    let Some(list) = git.out(main, &["worktree", "list", "--porcelain"]) else {
        return Some(Skip::GitUnreadable);
    };
    let nested = list
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .any(|wt| inside(&canon(Path::new(wt)), dir));
    nested.then_some(Skip::NestedRepo)
}

/// `dir` is one of `LIGHTEN_DIRS` directly in `main`, strictly under one of the dev roots.
pub(super) fn build_shape(dev_roots: &[PathBuf], main: &Path, dir: &Path) -> bool {
    let named = dir
        .file_name()
        .is_some_and(|n| LIGHTEN_DIRS.iter().any(|d| OsStr::new(d) == n));
    named
        && dir.parent() == Some(main)
        && dev_roots
            .iter()
            .any(|root| main != root.as_path() && inside(main, root))
}

/// A `.git` file or folder within `NEST_DEPTH` levels, outside `skip` (relative to `dir`);
/// `Err` when a folder cannot be read or the search passes `NEST_ENTRIES`. No symlinks.
pub(super) fn nested_git(dir: &Path, skip: &[&str]) -> Result<bool, ()> {
    let skipped: Vec<PathBuf> = skip.iter().map(|s| dir.join(s)).collect();
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    let mut seen = 0usize;
    while let Some((d, depth)) = stack.pop() {
        for e in fs::read_dir(&d).map_err(|_| ())? {
            let e = e.map_err(|_| ())?;
            seen += 1;
            if seen > NEST_ENTRIES {
                return Err(());
            }
            if e.file_name() == ".git" {
                return Ok(true);
            }
            let path = e.path();
            if depth < NEST_DEPTH
                && e.file_type().map_err(|_| ())?.is_dir()
                && !skipped.contains(&path)
            {
                stack.push((path, depth + 1));
            }
        }
    }
    Ok(false)
}

/// Only a path that is not there is gone; any other failure (EACCES) leaves it listed.
fn gone_or_unreadable(e: std::io::Error) -> Skip {
    if e.kind() == std::io::ErrorKind::NotFound {
        Skip::Gone
    } else {
        Skip::Unreadable
    }
}

#[cfg(test)]
mod gone_tests {
    use super::gone_or_unreadable;
    use crate::report::Skip;
    use std::io::{Error, ErrorKind};

    #[test]
    fn only_a_missing_path_counts_as_gone() {
        assert_eq!(
            gone_or_unreadable(Error::from(ErrorKind::NotFound)),
            Skip::Gone
        );
        assert_eq!(
            gone_or_unreadable(Error::from(ErrorKind::PermissionDenied)),
            Skip::Unreadable
        );
    }
}
