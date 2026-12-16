//! The folders inside BuildOutput, LibraryCaches and DerivedData, named and sized
//! one by one so each can be removed on request.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::caches::shallow_newest;
use super::guard::{App, Apps, Guard, PLAYWRIGHT};
use crate::pool;
use crate::report::{CategoryEntry, CategoryKind, Skip};
use crate::sessions::canon;
use crate::tools::{Tool, Tools};

const PLUTIL_TIMEOUT: Duration = Duration::from_secs(5);

/// Installed apps by lower-cased bundle id, from `.app` bundles directly inside `dirs`.
pub(super) fn app_names(tools: &Tools, dirs: &[PathBuf]) -> Apps {
    let apps: Vec<PathBuf> = dirs
        .iter()
        .filter_map(|d| fs::read_dir(d).ok())
        .flat_map(|rd| rd.filter_map(Result::ok).map(|e| e.path()))
        .filter(|p| p.extension() == Some(OsStr::new("app")))
        .collect();
    pool::map(&apps, pool::WORKERS, |app| {
        let plist = app.join("Contents/Info.plist");
        let id = plist_key(tools, &plist, "CFBundleIdentifier")?;
        let stem = app.file_stem()?.to_string_lossy().into_owned();
        let name = plist_key(tools, &plist, "CFBundleName").unwrap_or(stem);
        let path = canon(app);
        Some((id.to_lowercase(), App { name, path }))
    })
    .into_iter()
    .flatten()
    .collect()
}

fn plist_key(tools: &Tools, plist: &Path, key: &str) -> Option<String> {
    let args = [
        OsStr::new("-extract"),
        OsStr::new(key),
        OsStr::new("raw"),
        OsStr::new("-o"),
        OsStr::new("-"),
        plist.as_os_str(),
    ];
    let out = tools.run(Tool::Plutil, args, None, PLUTIL_TIMEOUT).ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !text.is_empty()).then_some(text)
}

/// The Xcode project name: the folder name before its `-<hash>` suffix.
pub(super) fn derived_label(name: &str) -> String {
    match name.rsplit_once('-') {
        Some((project, hash)) if !project.is_empty() && !hash.is_empty() => project.to_owned(),
        _ => name.to_owned(),
    }
}

/// How an entry is shown, without its size or activity.
pub(super) fn label(kind: CategoryKind, path: &Path, apps: &Apps) -> String {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    let own = name(path).unwrap_or_default();
    match kind {
        CategoryKind::BuildOutput => match path.parent().and_then(name) {
            Some(repo) => format!("{repo}/{own}"),
            None => own,
        },
        CategoryKind::LibraryCaches => match apps.get(&own.to_lowercase()) {
            Some(app) => app.name.clone(),
            None => own,
        },
        CategoryKind::DerivedData => derived_label(&own),
        _ => own,
    }
}

/// Direct children of `root` as canonical paths; Playwright's browsers left out.
pub(super) fn children(root: &Path) -> Option<Vec<PathBuf>> {
    let real = canon(root);
    let rd = fs::read_dir(&real).ok()?;
    Some(
        rd.filter_map(Result::ok)
            .map(|e| real.join(e.file_name()))
            .filter(|p| p.file_name() != Some(OsStr::new(PLAYWRIGHT)))
            .collect(),
    )
}

/// One entry per path, largest first, each judged by the guard a removal uses.
pub(super) fn entries(
    guard: &Guard,
    kind: CategoryKind,
    sized: Vec<(PathBuf, Option<u64>)>,
) -> Vec<CategoryEntry> {
    let mut out: Vec<CategoryEntry> = sized
        .into_iter()
        .map(|(path, size)| {
            let blocked = guard.blocked(kind, &path);
            CategoryEntry {
                label: label(kind, &path, guard.apps),
                path: path.to_string_lossy().into_owned(),
                size,
                touched_ms: match kind {
                    // Filled from the repo's activity once the worktree facts are in.
                    CategoryKind::BuildOutput => None,
                    _ => shallow_newest(&path),
                },
                removable: blocked.is_none(),
                blocked,
            }
        })
        .collect();
    out.sort_by_key(|e| std::cmp::Reverse(e.size));
    out
}

/// `du -sk` over `paths` at once: the total, and each path's own figure. The total is
/// `None` when a line could not be read; a path du printed nothing for has `None`.
pub(super) fn du_each(
    tools: &Tools,
    paths: &[&PathBuf],
    timeout: Duration,
) -> Result<(Option<u64>, Vec<Option<u64>>), Skip> {
    let mut args: Vec<&OsStr> = vec![OsStr::new("-sk")];
    args.extend(paths.iter().map(|p| p.as_os_str()));
    let out = tools
        .run(Tool::Du, args, None, timeout)
        .map_err(|e| super::scan::tool_skip(Tool::Du, &e))?;
    // du exits 1 on an unreadable subfolder but still prints a total per path.
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<Option<(u64, &str)>> = text
        .lines()
        .map(|l| {
            let (kb, path) = l.split_once('\t')?;
            Some((kb.trim().parse::<u64>().ok()? * 1024, path))
        })
        .collect();
    let total = lines.iter().map(|l| l.map(|(b, _)| b)).sum();
    let by_path: HashMap<&str, u64> = lines.into_iter().flatten().map(|(b, p)| (p, b)).collect();
    let each = paths
        .iter()
        .map(|p| by_path.get(p.to_string_lossy().as_ref()).copied())
        .collect();
    Ok((total, each))
}
