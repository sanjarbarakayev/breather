//! Judging every worktree and sizing the categories. Changes nothing.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{Env, LIGHTEN_DIRS, snooze};
use crate::facts::{Kind, ProcessCwds, collect_with, discover};
use crate::report::{Category, CategoryKind, Report, RunKind, Skip, row};
use crate::sessions::SessionIndex;
use crate::tools::{Tool, ToolError, Tools};
use crate::verdict::judge;

const DU_TIMEOUT: Duration = Duration::from_secs(300);
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

pub fn scan(env: &Env) -> Report {
    let started_ms = env.now();
    let free_before = env.free();
    let index = SessionIndex::load_in(&env.sessions, &env.desktop_memo);
    let procs = ProcessCwds::scan(&env.tools);
    let mut log: Vec<String> = env.config_problem.iter().cloned().collect();
    let snoozed = snooze::snoozes(&env.archive_root).unwrap_or_else(|problem| {
        log.push(problem);
        snooze::Snoozes::new()
    });
    let now = env.now();
    let worktrees: Vec<_> = discover(&env.dev_roots, &env.extra_roots, &env.tools)
        .into_iter()
        .map(|(main, wt)| {
            let f = collect_with(&main, &wt, &index, &env.tools, &main, &procs);
            let (verdict, reasons) = judge(&f, now);
            let mut r = row(&f, verdict, reasons);
            r.snoozed_until_ms = snooze::active(&snoozed, &r.path, now);
            r
        })
        .collect();
    let categories = categories(env, &worktrees);
    Report {
        kind: RunKind::Scan,
        started_ms,
        finished_ms: env.now(),
        free_before,
        free_after: env.free(),
        steps: Vec::new(),
        worktrees,
        categories,
        log,
    }
}

fn categories(env: &Env, rows: &[crate::report::WorktreeRow]) -> Vec<Category> {
    let tools = &env.tools;
    let mut out = Vec::new();
    let mut per_repo: BTreeMap<&str, u64> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.kind != Kind::Main) {
        *per_repo.entry(r.repo.as_str()).or_default() += r.size_estimate;
    }
    out.extend(per_repo.into_iter().map(|(repo, size)| Category {
        kind: CategoryKind::Worktrees,
        label: Some(repo.to_owned()),
        size_estimate: Some(size),
        skipped: None,
    }));

    let probe = PROBE_TIMEOUT.min(env.step_timeout);
    out.push(match pnpm_store(tools, probe) {
        Ok(store) => sized(CategoryKind::PnpmStore, tools, &[store]),
        Err(skip) => skipped(CategoryKind::PnpmStore, skip),
    });
    out.push(sized(
        CategoryKind::NpmCache,
        tools,
        std::slice::from_ref(&env.npm_cache),
    ));
    out.push(docker_size(tools, probe));
    out.push(sized(
        CategoryKind::DerivedData,
        tools,
        std::slice::from_ref(&env.derived_data),
    ));
    // Per entry, without the folders a category of their own already counts.
    out.push(sized(
        CategoryKind::LibraryCaches,
        tools,
        &library_entries(env),
    ));
    let build: Vec<PathBuf> = rows
        .iter()
        .filter(|r| r.kind == Kind::Main)
        .flat_map(|r| LIGHTEN_DIRS.iter().map(move |d| Path::new(&r.repo).join(d)))
        .filter(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()))
        .collect();
    out.push(sized(CategoryKind::BuildOutput, tools, &build));
    out.push(match uv_cache(tools, probe) {
        Ok(dir) => sized(CategoryKind::UvCache, tools, &[dir]),
        Err(skip) => skipped(CategoryKind::UvCache, skip),
    });
    out.push(sized(
        CategoryKind::PlaywrightBrowsers,
        tools,
        std::slice::from_ref(&env.playwright_browsers),
    ));
    out.push(sized(
        CategoryKind::StremioCache,
        tools,
        std::slice::from_ref(&env.stremio_cache),
    ));
    out
}

/// The entries of Library/Caches except Playwright's browsers; the whole folder
/// when it cannot be listed (then `du` reports why).
fn library_entries(env: &Env) -> Vec<PathBuf> {
    match std::fs::read_dir(&env.library_caches) {
        Ok(rd) => rd
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| *p != env.playwright_browsers)
            .collect(),
        Err(_) => vec![env.library_caches.clone()],
    }
}

fn skipped(kind: CategoryKind, skip: Skip) -> Category {
    Category {
        kind,
        label: None,
        size_estimate: None,
        skipped: Some(skip),
    }
}

/// Total `du` of the paths that exist; 0 when none does.
fn sized(kind: CategoryKind, tools: &Tools, paths: &[PathBuf]) -> Category {
    let present: Vec<&PathBuf> = paths.iter().filter(|p| p.exists()).collect();
    let size = if present.is_empty() {
        Ok(Some(0))
    } else {
        du_total(tools, &present)
    };
    match size {
        Ok(size) => Category {
            kind,
            label: None,
            size_estimate: size,
            skipped: None,
        },
        Err(skip) => skipped(kind, skip),
    }
}

/// One `du -sk` over all paths; `None` when its output could not be read.
fn du_total(tools: &Tools, paths: &[&PathBuf]) -> Result<Option<u64>, Skip> {
    let mut args: Vec<&OsStr> = vec![OsStr::new("-sk")];
    args.extend(paths.iter().map(|p| p.as_os_str()));
    let out = tools
        .run(Tool::Du, args, None, DU_TIMEOUT)
        .map_err(|e| tool_skip(Tool::Du, &e))?;
    // du exits 1 on an unreadable subfolder but still prints a total per path.
    let kb: Option<u64> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.split_whitespace().next()?.parse::<u64>().ok())
        .sum();
    Ok(kb.map(|k| k * 1024))
}

fn tool_skip(tool: Tool, e: &ToolError) -> Skip {
    let name = tool.name().to_owned();
    match e {
        ToolError::Missing(_) => Skip::MissingTool { tool: name },
        ToolError::Timeout(_) => Skip::Timeout { tool: name },
        ToolError::Spawn(..) => Skip::Failed { tool: name },
    }
}

fn pnpm_store(tools: &Tools, probe: Duration) -> Result<PathBuf, Skip> {
    tool_dir(tools, Tool::Pnpm, &["store", "path"], probe)
}

fn uv_cache(tools: &Tools, probe: Duration) -> Result<PathBuf, Skip> {
    tool_dir(tools, Tool::Uv, &["cache", "dir"], probe)
}

/// A folder a tool prints on stdout; it must be an absolute path.
fn tool_dir(tools: &Tools, tool: Tool, args: &[&str], probe: Duration) -> Result<PathBuf, Skip> {
    let out = tools
        .run(tool, args, None, probe)
        .map_err(|e| tool_skip(tool, &e))?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if out.status.success() && Path::new(&path).is_absolute() {
        Ok(PathBuf::from(path))
    } else {
        Err(Skip::Failed {
            tool: tool.name().into(),
        })
    }
}

fn docker_size(tools: &Tools, probe: Duration) -> Category {
    let out = match tools.run(
        Tool::Docker,
        ["system", "df", "--format", "{{.Size}}"],
        None,
        probe,
    ) {
        Ok(o) => o,
        Err(ToolError::Missing(_)) => {
            return skipped(
                CategoryKind::Docker,
                Skip::MissingTool {
                    tool: "docker".into(),
                },
            );
        }
        Err(_) => return skipped(CategoryKind::Docker, Skip::DockerNotRunning),
    };
    if !out.status.success() {
        return skipped(CategoryKind::Docker, Skip::DockerNotRunning);
    }
    let size = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(docker_bytes)
        .sum();
    Category {
        kind: CategoryKind::Docker,
        label: None,
        size_estimate: size,
        skipped: None,
    }
}

/// Docker's decimal sizes: `0B`, `512kB`, `1.2GB`.
pub(super) fn docker_bytes(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(text.len());
    let (num, unit) = text.split_at(split);
    let num: f64 = num.trim().parse().ok()?;
    let mult = match unit.trim() {
        "B" | "" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    Some((num * mult) as u64)
}

#[cfg(test)]
mod tests {
    use super::docker_bytes;

    #[test]
    fn docker_sizes_parse() {
        assert_eq!(docker_bytes("0B"), Some(0));
        assert_eq!(docker_bytes("512kB"), Some(512_000));
        assert_eq!(docker_bytes("1.5GB"), Some(1_500_000_000));
        assert_eq!(docker_bytes("weird"), None);
    }
}
