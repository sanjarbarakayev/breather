//! Judging every worktree and sizing the categories. Changes nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use super::guard::{Apps, Guard, Roots};
use super::{Env, LIGHTEN_DIRS, entries, snooze};
use crate::facts::{Kind, ProcessCwds, collect_with, discover};
use crate::pool;
use crate::report::{
    Category, CategoryEntry, CategoryKind, Report, RunKind, Skip, WorktreeRow, row,
};
use crate::sessions::{SessionIndex, canon};
use crate::tools::{Tool, ToolError, Tools};
use crate::trace;
use crate::verdict::judge;

const DU_TIMEOUT: Duration = Duration::from_secs(300);
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

pub fn scan(env: &Env) -> Report {
    let started_ms = env.now();
    let free_before = env.free();
    let index = trace::time("scan.sessions", || {
        SessionIndex::load_in(&env.sessions, &env.desktop_memo)
    });
    let procs = trace::time("scan.procs", || ProcessCwds::scan(&env.tools));
    let mut log: Vec<String> = env.config_problem.iter().cloned().collect();
    let snoozed = snooze::snoozes(&env.archive_root).unwrap_or_else(|problem| {
        log.push(problem);
        snooze::Snoozes::new()
    });
    let now = env.now();
    let found = trace::time("scan.discover", || {
        discover(&env.dev_roots, &env.extra_roots, &env.tools)
    });
    let shared = Shared {
        roots: Roots::of(env),
        open: OnceLock::new(),
    };
    let jobs = category_jobs(env, &found, &shared);
    let tools = &env.tools;
    // The category sizes need no facts: they are measured while the worktrees are read.
    let (worktrees, sized) = thread::scope(|s| {
        let sized = s.spawn(|| {
            trace::time("scan.categories", || {
                pool::map(&jobs, CATEGORY_WORKERS, |job| job())
            })
        });
        let rows = trace::time("scan.facts", || {
            facts_rows(&found, |(main, wt)| {
                let f = collect_with(main, wt, &index, tools, main, &procs);
                let (verdict, reasons) = judge(&f, now);
                let mut r = row(&f, verdict, reasons);
                r.snoozed_until_ms = snooze::active(&snoozed, &r.path, now);
                r
            })
        });
        let sized = sized
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        (rows, sized)
    });
    let sized = sized
        .into_iter()
        .map(|c| with_activity(c, &worktrees))
        .collect();
    let categories = [worktree_categories(&worktrees), sized].concat();
    trace::summary();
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

/// Category sizes measured at once; each is one `du`, mostly waiting on the disk.
const CATEGORY_WORKERS: usize = 3;

/// One row per found worktree, in `found`'s order. Main checkouts start first:
/// they are the largest trees, and the run waits on the slowest one.
fn facts_rows<R: Send>(
    found: &[(PathBuf, PathBuf)],
    read: impl Fn(&(PathBuf, PathBuf)) -> R + Sync,
) -> Vec<R> {
    let mut order: Vec<usize> = (0..found.len()).collect();
    order.sort_by_key(|i| found[*i].0 != found[*i].1);
    let done = pool::map(&order, pool::WORKERS, |i| (*i, read(&found[*i])));
    let mut slots: Vec<Option<R>> = found.iter().map(|_| None).collect();
    for (i, r) in done {
        slots[i] = Some(r);
    }
    slots.into_iter().flatten().collect()
}

fn worktree_categories(rows: &[WorktreeRow]) -> Vec<Category> {
    let mut per_repo: BTreeMap<&str, u64> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.kind != Kind::Main) {
        *per_repo.entry(r.repo.as_str()).or_default() += r.size_estimate;
    }
    per_repo
        .into_iter()
        .map(|(repo, size)| Category {
            kind: CategoryKind::Worktrees,
            label: Some(repo.to_owned()),
            size_estimate: Some(size),
            skipped: None,
            entries: Vec::new(),
            entries_more: 0,
        })
        .collect()
}

/// A build folder was last touched when its repo was: the main checkout row's activity.
fn with_activity(c: Category, rows: &[WorktreeRow]) -> Category {
    if c.kind != CategoryKind::BuildOutput {
        return c;
    }
    let active = |entry: &str| {
        let main = Path::new(entry).parent()?.to_string_lossy();
        rows.iter()
            .find(|r| r.kind == Kind::Main && r.path == main)?
            .last_active_ms
    };
    Category {
        entries: c
            .entries
            .iter()
            .map(|e| CategoryEntry {
                touched_ms: active(&e.path),
                ..e.clone()
            })
            .collect(),
        ..c
    }
}

type Job<'a> = Box<dyn Fn() -> Category + Send + Sync + 'a>;

/// Every category but the worktrees, in report order.
fn category_jobs<'a>(
    env: &'a Env,
    found: &[(PathBuf, PathBuf)],
    shared: &'a Shared,
) -> Vec<Job<'a>> {
    let tools = &env.tools;
    let probe = PROBE_TIMEOUT.min(env.step_timeout);
    let app_dirs = env.app_dirs.as_slice();
    let one = |kind: CategoryKind, path: &PathBuf| -> Job<'a> {
        let path = path.clone();
        Box::new(move || sized(kind, tools, std::slice::from_ref(&path)))
    };
    let per_entry = move |kind: CategoryKind, root: PathBuf| -> Job<'a> {
        Box::new(move || {
            let Some(paths) = entries::children(&root) else {
                return sized(kind, tools, std::slice::from_ref(&root));
            };
            let apps = match kind {
                CategoryKind::LibraryCaches => {
                    trace::time("scan.app_names", || entries::app_names(tools, app_dirs))
                }
                _ => Apps::new(),
            };
            listed(tools, shared, kind, &paths, &apps)
        })
    };
    // Main checkouts as their rows name them: canonical, `kind_of` == Main.
    let build: Vec<PathBuf> = found
        .iter()
        .map(|(main, wt)| (canon(main), canon(wt)))
        .filter(|(main, wt)| main == wt)
        .flat_map(|(main, _)| LIGHTEN_DIRS.iter().map(move |d| main.join(d)))
        .filter(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()))
        .collect();
    vec![
        Box::new(move || match pnpm_store(tools, probe) {
            Ok(store) => sized(CategoryKind::PnpmStore, tools, &[store]),
            Err(skip) => skipped(CategoryKind::PnpmStore, skip),
        }),
        one(CategoryKind::NpmCache, &env.npm_cache),
        Box::new(move || docker_size(tools, probe)),
        per_entry(CategoryKind::DerivedData, env.derived_data.clone()),
        // Without Playwright's browsers: a category of their own counts them.
        per_entry(CategoryKind::LibraryCaches, env.library_caches.clone()),
        Box::new(move || {
            listed(
                tools,
                shared,
                CategoryKind::BuildOutput,
                &build,
                &Apps::new(),
            )
        }),
        Box::new(move || match uv_cache(tools, probe) {
            Ok(dir) => sized(CategoryKind::UvCache, tools, &[dir]),
            Err(skip) => skipped(CategoryKind::UvCache, skip),
        }),
        one(CategoryKind::PlaywrightBrowsers, &env.playwright_browsers),
        one(CategoryKind::StremioCache, &env.stremio_cache),
    ]
}

fn category(kind: CategoryKind, size_estimate: Option<u64>, skipped: Option<Skip>) -> Category {
    Category {
        kind,
        label: None,
        size_estimate,
        skipped,
        entries: Vec::new(),
        entries_more: 0,
    }
}

fn skipped(kind: CategoryKind, skip: Skip) -> Category {
    category(kind, None, Some(skip))
}

/// Total `du` of the paths that exist; 0 when none does.
fn sized(kind: CategoryKind, tools: &Tools, paths: &[PathBuf]) -> Category {
    trace::time(&format!("category.{kind:?}"), || {
        let present: Vec<&PathBuf> = paths.iter().filter(|p| p.exists()).collect();
        match du_present(tools, &present) {
            Ok((total, _)) => category(kind, total, None),
            Err(skip) => skipped(kind, skip),
        }
    })
}

/// Like `sized`, with one entry per path that exists, from the same single `du`.
fn listed(
    tools: &Tools,
    shared: &Shared,
    kind: CategoryKind,
    paths: &[PathBuf],
    apps: &Apps,
) -> Category {
    trace::time(&format!("category.{kind:?}"), || {
        let present: Vec<&PathBuf> = paths.iter().filter(|p| p.exists()).collect();
        match du_present(tools, &present) {
            Ok((total, each)) => {
                let sized = present.into_iter().cloned().zip(each).collect();
                let guard = Guard {
                    tools,
                    roots: &shared.roots,
                    apps,
                    open: shared.open.get_or_init(|| {
                        trace::time("scan.open_files", || ProcessCwds::open_files(tools))
                    }),
                };
                Category {
                    entries: entries::entries(&guard, kind, sized),
                    ..category(kind, total, None)
                }
            }
            Err(skip) => skipped(kind, skip),
        }
    })
}

/// What every entry-listing job shares: the roots and one open-files listing.
struct Shared {
    roots: Roots,
    open: OnceLock<ProcessCwds>,
}

type Sizes = (Option<u64>, Vec<Option<u64>>);

fn du_present(tools: &Tools, present: &[&PathBuf]) -> Result<Sizes, Skip> {
    if present.is_empty() {
        return Ok((Some(0), Vec::new()));
    }
    entries::du_each(tools, present, DU_TIMEOUT)
}

pub(super) fn tool_skip(tool: Tool, e: &ToolError) -> Skip {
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
    category(CategoryKind::Docker, size, None)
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
