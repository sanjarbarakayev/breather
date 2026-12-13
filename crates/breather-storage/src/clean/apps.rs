//! Caches of single apps: unused Playwright browser revisions and Stremio's stream cache.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::Run;
use super::caches::{deep_newest, is_real_dir, mtime_ms, remove_all, untouched};
use crate::report::{Skip, StepKind};
use crate::tools::{Tool, ToolError};

const PGREP_TIMEOUT: Duration = Duration::from_secs(20);

/// Browser folders (`<family>-<revision>`) that no live project uses.
/// `.links/*` names each project's playwright-core; its `browsers.json` pins the
/// revisions. Links to projects that are gone count for nothing; anything else
/// unreadable skips the step, since then nothing says what is still in use.
pub(super) fn playwright(run: &mut Run) {
    let kind = StepKind::PlaywrightBrowsers;
    if !run.gate(kind, None) {
        return;
    }
    let root = &run.env.playwright_browsers;
    if !root.exists() {
        remove_all(run, kind, Vec::new());
        return;
    }
    let Some(pinned) = pinned_folders(root) else {
        run.skip(kind, Skip::PlaywrightLinksUnreadable);
        return;
    };
    let mut found: Vec<PathBuf> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| is_real_dir(p))
        .filter(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
            name.is_some_and(|n| is_browser_folder(&n) && !pinned.contains(&n))
        })
        .collect();
    found.sort();
    remove_all(run, kind, found);
}

/// `chromium-1140`, `chromium_headless_shell-1140`: a family and a numeric revision.
fn is_browser_folder(name: &str) -> bool {
    name.rsplit_once('-').is_some_and(|(family, rev)| {
        !family.is_empty()
            && !family.starts_with('.')
            && !rev.is_empty()
            && rev.chars().all(|c| c.is_ascii_digit())
    })
}

/// Folder names every live link pins; `None` when a link or its list cannot be read.
fn pinned_folders(root: &Path) -> Option<BTreeSet<String>> {
    let mut pinned = BTreeSet::new();
    for link in fs::read_dir(root.join(".links")).ok()? {
        let link = link.ok()?.path();
        let target = fs::read_to_string(&link).ok()?;
        let core = Path::new(target.trim());
        if !core.exists() {
            continue;
        }
        let text = fs::read_to_string(core.join("browsers.json")).ok()?;
        let list: Value = serde_json::from_str(&text).ok()?;
        for b in list.get("browsers")?.as_array()? {
            let name = b.get("name")?.as_str()?.replace('-', "_");
            let mut revs = vec![b.get("revision")?.as_str()?.to_owned()];
            // Platform overrides pin other revisions; keep them all.
            if let Some(o) = b.get("revisionOverrides").and_then(Value::as_object) {
                revs.extend(o.values().filter_map(Value::as_str).map(str::to_owned));
            }
            pinned.extend(revs.into_iter().map(|r| format!("{name}-{r}")));
        }
    }
    Some(pinned)
}

/// Entries of Stremio's stream cache untouched for 14 days, only while no
/// Stremio process runs: the server streams from these files.
pub(super) fn stremio(run: &mut Run) {
    let kind = StepKind::StremioCache;
    if !run.gate(kind, Some(Tool::Pgrep)) {
        return;
    }
    if let Some(skip) = stremio_running(run) {
        run.skip(kind, skip);
        return;
    }
    let now = run.env.now();
    let mut found: Vec<PathBuf> = fs::read_dir(&run.env.stremio_cache)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            if is_real_dir(p) {
                untouched(p, now, deep_newest)
            } else {
                untouched(p, now, mtime_ms)
            }
        })
        .collect();
    found.sort();
    remove_all(run, kind, found);
}

/// `None` when pgrep found no Stremio process; a failed check counts as running.
fn stremio_running(run: &Run) -> Option<Skip> {
    let timeout = PGREP_TIMEOUT.min(run.env.step_timeout);
    let tool = || "pgrep".to_owned();
    match run
        .env
        .tools
        .run(Tool::Pgrep, ["-i", "-f", "stremio"], None, timeout)
    {
        Ok(out) if out.status.code() == Some(1) => None,
        Ok(out) if out.status.success() => Some(Skip::AppRunning {
            app: "Stremio".into(),
        }),
        Ok(_) | Err(ToolError::Spawn(..)) => Some(Skip::Failed { tool: tool() }),
        Err(ToolError::Timeout(_)) => Some(Skip::Timeout { tool: tool() }),
        Err(ToolError::Missing(_)) => Some(Skip::MissingTool { tool: tool() }),
    }
}
