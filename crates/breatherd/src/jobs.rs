use std::collections::{HashMap, HashSet};

use breather_proto::{Job, Origin};
use breather_rules::HeavyRules;

use crate::redact::redact_argv;
use crate::stall::{Activity, ProcActivity};

pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub name: String,
    pub argv: Vec<String>,
    pub cwd: Option<String>,
    pub footprint: u64,
    pub cpu_ns: u64,
    pub disk_written: u64,
    pub out_bytes: Option<u64>,
    pub started_ms: i64,
    pub has_tty: bool,
}

const MAX_WALK: usize = 64;

// Some origin categories are inferred from process names.
const ORIGIN_NAMES: OriginNames = OriginNames {
    git: &["git", "but"],
    claude: &["claude"],
    terminal: &[
        "Terminal",
        "iTerm2",
        "login",
        "Ghostty",
        "WezTerm",
        "Alacritty",
        "kitty",
    ],
    editor_prefix: &["Windsurf", "Code Helper", "Cursor", "Claude Helper"],
    editor_exact: &["Code", "Electron"],
    shell: &["zsh", "-zsh", "bash", "-bash", "sh", "fish"],
};

struct OriginNames {
    git: &'static [&'static str],
    claude: &'static [&'static str],
    terminal: &'static [&'static str],
    editor_prefix: &'static [&'static str],
    editor_exact: &'static [&'static str],
    shell: &'static [&'static str],
}

pub(crate) fn ancestors<'a>(
    start: &'a Proc,
    by_pid: &'a HashMap<i32, &'a Proc>,
) -> impl Iterator<Item = &'a Proc> {
    let mut current = start;
    (0..MAX_WALK).map_while(move |_| {
        let parent = by_pid.get(&current.ppid).copied()?;
        current = parent;
        Some(parent)
    })
}

fn origin_of<'a>(proc: &'a Proc, by_pid: &'a HashMap<i32, &'a Proc>) -> Origin {
    let names = &ORIGIN_NAMES;
    let mut seen_shell = false;
    for ancestor in ancestors(proc, by_pid) {
        let name = ancestor.name.as_str();
        if names.git.contains(&name) {
            return Origin::GitHook;
        }
        if names.claude.contains(&name) {
            return Origin::Claude;
        }
        if names.terminal.contains(&name) {
            return Origin::Terminal;
        }
        if names.editor_exact.contains(&name)
            || names.editor_prefix.iter().any(|p| name.starts_with(p))
        {
            return if seen_shell {
                Origin::Terminal
            } else {
                Origin::Editor
            };
        }
        if names.shell.contains(&name) {
            seen_shell = true;
        }
    }
    Origin::Other
}

struct Tree<'a> {
    by_pid: HashMap<i32, &'a Proc>,
    children: HashMap<i32, Vec<&'a Proc>>,
}

impl<'a> Tree<'a> {
    fn new(procs: &'a [Proc]) -> Self {
        let by_pid = procs.iter().map(|p| (p.pid, p)).collect();
        let mut children: HashMap<i32, Vec<&Proc>> = HashMap::new();
        for proc in procs {
            if proc.ppid != proc.pid {
                children.entry(proc.ppid).or_default().push(proc);
            }
        }
        Self { by_pid, children }
    }

    /// The root and every descendant, each once even if the pid graph has a cycle.
    fn subtree(&self, root: &'a Proc) -> Vec<&'a Proc> {
        let mut visited = HashSet::new();
        let mut stack = vec![root];
        let mut out = Vec::new();
        while let Some(proc) = stack.pop() {
            if !visited.insert(proc.pid) {
                continue;
            }
            out.push(proc);
            if let Some(kids) = self.children.get(&proc.pid) {
                stack.extend(kids.iter().copied());
            }
        }
        out
    }
}

/// Topmost heavy processes not started by an editor, with their kind and origin.
fn roots<'a>(
    procs: &'a [Proc],
    rules: &'a HeavyRules,
    tree: &Tree<'a>,
) -> Vec<(&'a Proc, &'a str, Origin)> {
    procs
        .iter()
        .filter_map(|proc| {
            let kind = rules.classify(&proc.argv, proc.has_tty)?;
            let nested =
                ancestors(proc, &tree.by_pid).any(|a| rules.classify(&a.argv, a.has_tty).is_some());
            if nested {
                return None;
            }
            let origin = origin_of(proc, &tree.by_pid);
            (origin != Origin::Editor).then_some((proc, kind, origin))
        })
        .collect()
}

/// Pids whose cwd and footprint `find_jobs` needs: every job's and queue root's subtree, and
/// the Bash call's shell above each Claude job.
pub fn job_pids(
    procs: &[Proc],
    rules: &HeavyRules,
    queue_roots: &HashMap<i32, (u64, i64)>,
) -> HashSet<i32> {
    let tree = Tree::new(procs);
    let heavy = roots(procs, rules, &tree)
        .into_iter()
        .flat_map(|(root, _, origin)| {
            let shell = (origin == Origin::Claude)
                .then(|| shell_of(root, &tree))
                .flatten();
            tree.subtree(root).into_iter().chain(shell)
        });
    let queued = queue_roots
        .keys()
        .filter_map(|pid| tree.by_pid.get(pid).copied())
        .filter(|root| root_id(root, queue_roots).is_some())
        .flat_map(|root| tree.subtree(root));
    heavy.chain(queued).map(|p| p.pid).collect()
}

/// Queue id of `proc` when it is exactly a queue root: same pid and start time, so a reused pid never matches.
fn root_id(proc: &Proc, queue_roots: &HashMap<i32, (u64, i64)>) -> Option<u64> {
    queue_roots
        .get(&proc.pid)
        .filter(|(_, started)| *started == proc.started_ms)
        .map(|(id, _)| *id)
}

/// A queue root's subtree minus any nested queue root's own subtree.
fn queue_subtree<'a>(
    root: &'a Proc,
    tree: &Tree<'a>,
    queue_roots: &HashMap<i32, (u64, i64)>,
) -> Vec<&'a Proc> {
    tree.subtree(root)
        .into_iter()
        .filter(|p| p.pid == root.pid || !is_nested_root(p, root, tree, queue_roots))
        .collect()
}

/// Memory of each queue job: its root's subtree, minus any nested queue root's own subtree.
pub fn queue_footprints(
    procs: &[Proc],
    queue_roots: &HashMap<i32, (u64, i64)>,
) -> HashMap<u64, u64> {
    let tree = Tree::new(procs);
    let mut sums = HashMap::new();
    for root in procs {
        let Some(id) = root_id(root, queue_roots) else {
            continue;
        };
        let sum = queue_subtree(root, &tree, queue_roots)
            .iter()
            .fold(0u64, |sum, p| sum.saturating_add(p.footprint));
        sums.insert(id, sum);
    }
    sums
}

const REASON_MAX: usize = 120;

/// CPU, disk and output readings of each queue job's tree, for stall detection.
pub fn queue_activity(
    procs: &[Proc],
    queue_roots: &HashMap<i32, (u64, i64)>,
    vm_written: Option<u64>,
) -> HashMap<u64, Activity> {
    let tree = Tree::new(procs);
    let mut out = HashMap::new();
    for root in procs {
        let Some(id) = root_id(root, queue_roots) else {
            continue;
        };
        let members = queue_subtree(root, &tree, queue_roots);
        let out_bytes = members
            .iter()
            .filter_map(|p| p.out_bytes)
            .reduce(u64::saturating_add);
        let has_docker = members.iter().any(|p| p.name == "docker");
        let reason = members
            .iter()
            .max_by_key(|p| (depth_below(p, root, &tree), p.started_ms))
            .map(|p| reason_of(p))
            .unwrap_or_default();
        out.insert(
            id,
            Activity {
                procs: members
                    .iter()
                    .map(|p| ProcActivity {
                        pid: p.pid,
                        started_ms: p.started_ms,
                        cpu_ns: p.cpu_ns,
                        disk_written: p.disk_written,
                    })
                    .collect(),
                out_bytes,
                vm_written: vm_written.filter(|_| has_docker),
                reason,
            },
        );
    }
    out
}

/// True when some queue job's tree runs `docker`, the only case that needs the VM's write count.
pub fn queue_runs_docker(procs: &[Proc], queue_roots: &HashMap<i32, (u64, i64)>) -> bool {
    if !procs.iter().any(|p| p.name == "docker") {
        return false;
    }
    let tree = Tree::new(procs);
    procs
        .iter()
        .filter(|root| root_id(root, queue_roots).is_some())
        .any(|root| {
            queue_subtree(root, &tree, queue_roots)
                .iter()
                .any(|p| p.name == "docker")
        })
}

/// Steps from `proc` up to `top`; 0 for `top` itself.
fn depth_below(proc: &Proc, top: &Proc, tree: &Tree) -> usize {
    if proc.pid == top.pid {
        return 0;
    }
    ancestors(proc, &tree.by_pid)
        .position(|p| p.pid == top.pid)
        .map_or(0, |i| i + 1)
}

fn reason_of(proc: &Proc) -> String {
    redact_argv(&proc.argv)
        .join(" ")
        .chars()
        .take(REASON_MAX)
        .collect()
}

/// True when a queue root sits between `proc` (inclusive) and `top` (exclusive).
fn is_nested_root(
    proc: &Proc,
    top: &Proc,
    tree: &Tree,
    queue_roots: &HashMap<i32, (u64, i64)>,
) -> bool {
    std::iter::once(proc)
        .chain(ancestors(proc, &tree.by_pid))
        .take_while(|p| p.pid != top.pid)
        .any(|p| root_id(p, queue_roots).is_some())
}

pub struct Lookups<'a> {
    pub project_of: &'a dyn Fn(&str) -> Option<String>,
    pub session_of: &'a dyn Fn(i32) -> Option<String>,
    pub queue_roots: &'a HashMap<i32, (u64, i64)>,
}

fn queue_id_of(proc: &Proc, tree: &Tree, queue_roots: &HashMap<i32, (u64, i64)>) -> Option<u64> {
    if queue_roots.is_empty() {
        return None;
    }
    std::iter::once(proc)
        .chain(ancestors(proc, &tree.by_pid))
        .find_map(|p| root_id(p, queue_roots))
}

/// The Bash call's shell a Claude job runs under: its ancestor (or itself) directly under `claude`.
#[derive(Debug, Clone, PartialEq)]
pub struct Shell {
    pub pid: i32,
    pub started_ms: i64,
    pub cwd: Option<String>,
}

/// Shells by the (pid, start) of their job.
pub type Shells = HashMap<(i32, i64), Shell>;

/// Claude Code's Bash tool starts each call's shell with
/// `-c source <home>/.claude/shell-snapshots/snapshot-...`; hooks and the status line do not.
const BASH_TOOL_MARKER: &str = "/.claude/shell-snapshots/snapshot-";

/// The ancestor (or `proc`) directly under `claude`, when it is a Bash call's shell. Hooks, the
/// status line and MCP servers are children of `claude` too; a job under one has no Bash call.
fn shell_of<'a>(proc: &'a Proc, tree: &'a Tree<'a>) -> Option<&'a Proc> {
    std::iter::once(proc)
        .chain(ancestors(proc, &tree.by_pid))
        .find(|p| {
            tree.by_pid
                .get(&p.ppid)
                .is_some_and(|parent| ORIGIN_NAMES.claude.contains(&parent.name.as_str()))
        })
        .filter(|p| ORIGIN_NAMES.shell.contains(&p.name.as_str()))
        .filter(|p| is_bash_tool_shell(p))
}

/// Uses the raw argv, so the check never depends on what redaction rewrites; it is not stored.
/// Anchored on the `-c` script's first command, so a hook whose text only mentions the path fails.
fn is_bash_tool_shell(shell: &Proc) -> bool {
    shell
        .argv
        .iter()
        .skip_while(|a| a.as_str() != "-c")
        .nth(1)
        .and_then(|script| script.strip_prefix("source "))
        .and_then(|rest| rest.split_whitespace().next())
        .is_some_and(|path| path.contains(BASH_TOOL_MARKER))
}

pub fn bash_shells(procs: &[Proc], jobs: &[Job]) -> Shells {
    let tree = Tree::new(procs);
    jobs.iter()
        .filter(|j| j.origin == Origin::Claude)
        .filter_map(|j| {
            let proc = tree
                .by_pid
                .get(&j.pid)
                .copied()
                .filter(|p| p.started_ms == j.started_ms)?;
            let shell = shell_of(proc, &tree)?;
            Some((
                (j.pid, j.started_ms),
                Shell {
                    pid: shell.pid,
                    started_ms: shell.started_ms,
                    cwd: shell.cwd.clone(),
                },
            ))
        })
        .collect()
}

/// Claude jobs with no Bash call's shell (MCP tools, hooks, status line), by (pid, start); a
/// job missing from `procs` counts too, so a race only ever narrows freezing.
pub fn no_bash_shell(procs: &[Proc], jobs: &[Job]) -> HashSet<(i32, i64)> {
    let shells = bash_shells(procs, jobs);
    jobs.iter()
        .filter(|j| j.origin == Origin::Claude)
        .map(|j| (j.pid, j.started_ms))
        .filter(|key| !shells.contains_key(key))
        .collect()
}

fn claude_pid_of(proc: &Proc, tree: &Tree) -> Option<i32> {
    ancestors(proc, &tree.by_pid)
        .find(|a| ORIGIN_NAMES.claude.contains(&a.name.as_str()))
        .map(|a| a.pid)
}

/// Jobs with an `breather run` ancestor, by (pid, start). They are queue work even before (or without)
/// their queue root being registered, so they are never frozen or flagged.
pub fn under_breather_run(procs: &[Proc], jobs: &[Job]) -> HashSet<(i32, i64)> {
    let tree = Tree::new(procs);
    jobs.iter()
        .filter(|j| {
            tree.by_pid
                .get(&j.pid)
                .filter(|p| p.started_ms == j.started_ms)
                .is_some_and(|p| ancestors(p, &tree.by_pid).any(is_breather_run))
        })
        .map(|j| (j.pid, j.started_ms))
        .collect()
}

/// Processes a freeze must not reach into: queue roots (attached shells included, by pid and
/// start) and `breather run` clients.
pub fn queue_work_keys(
    procs: &[Proc],
    queue_roots: &HashMap<i32, (u64, i64)>,
) -> HashSet<(i32, i64)> {
    procs
        .iter()
        .filter(|p| is_breather_run(p) || root_id(p, queue_roots).is_some())
        .map(|p| (p.pid, p.started_ms))
        .collect()
}

fn is_breather_run(p: &Proc) -> bool {
    p.name == "breather" && p.argv.get(1).is_some_and(|a| a == "run")
}

pub fn find_jobs(procs: &[Proc], rules: &HeavyRules, lk: &Lookups) -> Vec<Job> {
    let tree = Tree::new(procs);
    roots(procs, rules, &tree)
        .into_iter()
        .map(|(proc, kind, origin)| {
            let footprint = tree
                .subtree(proc)
                .iter()
                .fold(0u64, |sum, p| sum.saturating_add(p.footprint));
            let session = (origin == Origin::Claude)
                .then(|| claude_pid_of(proc, &tree))
                .flatten()
                .and_then(|pid| (lk.session_of)(pid));
            Job {
                pid: proc.pid,
                kind: kind.to_string(),
                project: proc.cwd.as_deref().and_then(lk.project_of),
                cwd: proc.cwd.clone().unwrap_or_default(),
                argv: redact_argv(&proc.argv),
                origin,
                started_ms: proc.started_ms,
                footprint,
                peak: footprint,
                queue_id: queue_id_of(proc, &tree, lk.queue_roots),
                session,
                frozen: false,
                flagged: false,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn proc(pid: i32, ppid: i32, name: &str, argv: &[&str], footprint: u64) -> Proc {
        Proc {
            pid,
            ppid,
            name: name.to_string(),
            argv: argv.iter().map(|s| s.to_string()).collect(),
            cwd: Some("/work/breather".to_string()),
            footprint,
            cpu_ns: 0,
            disk_written: 0,
            out_bytes: None,
            started_ms: 1000,
            has_tty: false,
        }
    }

    fn lookups<'a>(
        session_of: &'a dyn Fn(i32) -> Option<String>,
        queue_roots: &'a HashMap<i32, (u64, i64)>,
    ) -> Lookups<'a> {
        Lookups {
            project_of: &|_| Some("breather".to_string()),
            session_of,
            queue_roots,
        }
    }

    fn run(procs: &[Proc]) -> Vec<Job> {
        let roots = HashMap::new();
        find_jobs(procs, &HeavyRules::builtin(), &lookups(&|_| None, &roots))
    }

    #[test]
    fn topmost_match_only() {
        let procs = [
            proc(1, 0, "claude", &["claude"], 0),
            bash_tool_shell(2, 1, "pnpm gate"),
            proc(3, 2, "pnpm", &["pnpm", "gate"], GB),
            proc(4, 3, "node", &["node", "/x/node_modules/.bin/tsc"], 2 * GB),
        ];
        let jobs = run(&procs);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].pid, 3);
        assert_eq!(jobs[0].kind, "gate");
        assert_eq!(jobs[0].footprint, 3 * GB);
        assert_eq!(jobs[0].peak, 3 * GB);
        assert_eq!(jobs[0].origin, Origin::Claude);
        assert_eq!(jobs[0].project.as_deref(), Some("breather"));
        assert_eq!(jobs[0].cwd, "/work/breather");
    }

    #[test]
    fn editor_language_server_ignored() {
        let procs = [
            proc(1, 0, "Windsurf Helper", &["Windsurf"], 0),
            proc(2, 1, "node", &["node", "tsc", "--watch"], GB),
        ];
        assert!(run(&procs).is_empty());
    }

    #[test]
    fn editor_terminal_command_is_terminal() {
        let procs = [
            proc(1, 0, "Windsurf", &["Windsurf"], 0),
            proc(2, 1, "zsh", &["zsh"], 0),
            proc(3, 2, "next", &["next", "build"], GB),
        ];
        let jobs = run(&procs);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].origin, Origin::Terminal);
    }

    #[test]
    fn claude_app_terminal_pane_is_terminal() {
        let procs = [
            proc(1, 0, "Claude Helper", &["Claude Helper"], 0),
            proc(2, 1, "zsh", &["zsh"], 0),
            proc(3, 2, "node", &["node", "tsc", "--noEmit"], GB),
        ];
        let jobs = run(&procs);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].origin, Origin::Terminal);
    }

    #[test]
    fn claude_app_code_session_is_claude() {
        let procs = [
            proc(1, 0, "Claude Helper", &["Claude Helper"], 0),
            proc(2, 1, "claude", &["claude"], 0),
            bash_tool_shell(3, 2, "npx tsc --noEmit"),
            proc(4, 3, "node", &["node", "tsc", "--noEmit"], GB),
        ];
        let jobs = run(&procs);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].origin, Origin::Claude);
    }

    #[test]
    fn git_hook_origin() {
        let procs = [
            proc(1, 0, "claude", &["claude"], 0),
            proc(2, 1, "but", &["but", "commit"], 0),
            proc(3, 2, "git", &["git", "commit"], 0),
            proc(4, 3, "node", &["node", "tsc"], GB),
        ];
        let jobs = run(&procs);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].origin, Origin::GitHook);
    }

    #[test]
    fn terminal_origin() {
        let procs = [
            proc(1, 0, "Terminal", &["Terminal"], 0),
            proc(2, 1, "login", &["login"], 0),
            proc(3, 2, "zsh", &["zsh"], 0),
            proc(4, 3, "next", &["next", "build"], GB),
        ];
        let jobs = run(&procs);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].origin, Origin::Terminal);
    }

    #[test]
    fn missing_parent_tolerated() {
        let procs = [proc(5, 999, "next", &["next", "build"], GB)];
        let jobs = run(&procs);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].origin, Origin::Other);
    }

    #[test]
    fn pid_cycle_cut() {
        let procs = [
            proc(1, 2, "zsh", &["zsh"], 0),
            proc(2, 1, "next", &["next", "build"], GB),
            proc(3, 2, "node", &["node", "tsc"], GB),
        ];
        let _ = run(&procs);
    }

    #[test]
    fn job_pids_are_job_subtrees_only() {
        let procs = [
            proc(1, 0, "claude", &["claude"], 0),
            bash_tool_shell(2, 1, "pnpm gate"),
            proc(3, 2, "pnpm", &["pnpm", "gate"], 0),
            proc(4, 3, "node", &["node", "/x/node_modules/.bin/tsc"], 0),
            proc(5, 4, "node", &["node", "worker.js"], 0),
            proc(6, 1, "node", &["node", "server.js"], 0),
            proc(7, 0, "Windsurf", &["Windsurf"], 0),
            proc(8, 7, "node", &["node", "tsc", "--watch"], 0),
        ];
        let pids = job_pids(&procs, &HeavyRules::builtin(), &HashMap::new());
        // 2 is the Bash call's shell, whose cwd the reservation match needs.
        assert_eq!(pids, HashSet::from([2, 3, 4, 5]));
    }

    #[test]
    fn job_argv_is_redacted() {
        let procs = [proc(
            1,
            0,
            "docker",
            &["docker", "build", "--build-arg", "NPM_TOKEN=ghp_x", "."],
            GB,
        )];
        let jobs = run(&procs);
        assert_eq!(
            jobs[0].argv,
            ["docker", "build", "--build-arg", "NPM_TOKEN=***", "."]
        );
    }

    #[test]
    fn unknown_cwd_gives_empty_string_and_no_project() {
        let mut p = proc(1, 0, "next", &["next", "build"], GB);
        p.cwd = None;
        let roots = HashMap::new();
        let lk = Lookups {
            project_of: &|_| panic!("no cwd"),
            session_of: &|_| None,
            queue_roots: &roots,
        };
        let jobs = find_jobs(&[p], &HeavyRules::builtin(), &lk);
        assert_eq!(jobs[0].cwd, "");
        assert_eq!(jobs[0].project, None);
    }

    fn queued_procs() -> Vec<Proc> {
        vec![
            proc(5, 0, "claude", &["claude"], 0),
            bash_tool_shell(9, 5, "breather run -- pnpm gate"),
            proc(10, 9, "breather", &["breather", "run"], 0),
            proc(11, 10, "zsh", &["zsh"], 100 << 20),
            proc(12, 11, "pnpm", &["pnpm", "gate"], GB),
            proc(13, 12, "node", &["node", "worker.js"], 2 * GB),
        ]
    }

    #[test]
    fn queue_child_marks_job() {
        let procs = queued_procs();
        let roots = HashMap::from([(11, (7u64, 1000))]);
        let jobs = find_jobs(&procs, &HeavyRules::builtin(), &lookups(&|_| None, &roots));
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].pid, 12);
        assert_eq!(jobs[0].queue_id, Some(7));
        assert_eq!(run(&procs)[0].queue_id, None);
    }

    #[test]
    fn job_under_breather_run_is_known_without_its_queue_root() {
        let procs = queued_procs();
        // The scan can see the command before its root is registered, or never (Started(None)).
        let jobs = run(&procs);
        assert_eq!(jobs[0].queue_id, None);
        assert_eq!(jobs[0].origin, Origin::Claude);
        assert_eq!(
            under_breather_run(&procs, &jobs),
            HashSet::from([(12, 1000)])
        );
        let mut other = jobs[0].clone();
        other.started_ms = 5;
        assert!(under_breather_run(&procs, &[other]).is_empty());
        // `breather status` or any other subcommand is not a queue run.
        let mut status = queued_procs();
        status[2].argv = vec!["breather".into(), "status".into()];
        assert!(under_breather_run(&status, &run(&status)).is_empty());
    }

    #[test]
    fn queue_footprints_sum_subtree() {
        let roots = HashMap::from([(11, (7u64, 1000))]);
        let sums = queue_footprints(&queued_procs(), &roots);
        assert_eq!(sums, HashMap::from([(7, 3 * GB + (100 << 20))]));
    }

    #[test]
    fn job_pids_include_queue_root_subtree() {
        let procs = queued_procs();
        let roots = HashMap::from([(11, (7u64, 1000)), (999, (8, 1000))]);
        let pids = job_pids(&procs, &HeavyRules::builtin(), &roots);
        assert_eq!(pids, HashSet::from([9, 11, 12, 13]));
    }

    #[test]
    fn claude_session_attached() {
        let procs = queued_procs();
        let roots = HashMap::new();
        let session_of = |pid: i32| (pid == 5).then(|| "abc".to_string());
        let jobs = find_jobs(
            &procs,
            &HeavyRules::builtin(),
            &lookups(&session_of, &roots),
        );
        assert_eq!(jobs[0].session.as_deref(), Some("abc"));
    }

    #[test]
    fn git_hook_job_has_no_session() {
        let procs = [
            proc(5, 0, "claude", &["claude"], 0),
            proc(6, 5, "but", &["but", "commit"], 0),
            proc(7, 6, "git", &["git", "commit"], 0),
            proc(8, 7, "node", &["node", "tsc"], GB),
        ];
        let roots = HashMap::new();
        let session_of = |_: i32| Some("abc".to_string());
        let jobs = find_jobs(
            &procs,
            &HeavyRules::builtin(),
            &lookups(&session_of, &roots),
        );
        assert_eq!(jobs[0].origin, Origin::GitHook);
        assert_eq!(jobs[0].session, None);
    }

    #[test]
    fn reused_pid_with_other_start_time_is_not_linked() {
        let procs = queued_procs();
        let roots = HashMap::from([(11, (7u64, 5555))]);
        let jobs = find_jobs(&procs, &HeavyRules::builtin(), &lookups(&|_| None, &roots));
        assert_eq!(jobs[0].queue_id, None);
        assert!(queue_footprints(&procs, &roots).is_empty());
        let pids = job_pids(&procs, &HeavyRules::builtin(), &roots);
        assert_eq!(pids, HashSet::from([9, 12, 13]));
    }

    #[test]
    fn two_sessions_under_one_ancestor_stay_separate() {
        let procs = [
            proc(1, 0, "Claude", &["Claude"], 0),
            proc(5, 1, "claude", &["claude"], 0),
            proc(6, 1, "claude", &["claude"], 0),
            proc(7, 5, "pnpm", &["pnpm", "gate"], GB),
            proc(8, 6, "pnpm", &["pnpm", "gate"], GB),
        ];
        let roots = HashMap::new();
        let session_of = |pid: i32| Some(format!("s{pid}"));
        let jobs = find_jobs(
            &procs,
            &HeavyRules::builtin(),
            &lookups(&session_of, &roots),
        );
        let of = |pid| jobs.iter().find(|j| j.pid == pid).unwrap().session.clone();
        assert_eq!(of(7).as_deref(), Some("s5"));
        assert_eq!(of(8).as_deref(), Some("s6"));
    }

    #[test]
    fn nested_queue_roots_do_not_double_count() {
        let procs = [
            proc(1, 0, "zsh", &["zsh"], GB),
            proc(2, 1, "node", &["node", "a.js"], GB),
            proc(3, 2, "zsh", &["zsh"], GB),
            proc(4, 3, "node", &["node", "b.js"], 2 * GB),
        ];
        let roots = HashMap::from([(1, (1u64, 1000)), (3, (2u64, 1000))]);
        let sums = queue_footprints(&procs, &roots);
        assert_eq!(sums, HashMap::from([(1, 2 * GB), (2, 3 * GB)]));
    }

    /// The Bash tool's per-call shell as Claude Code starts it, sandbox on and off.
    fn bash_tool_shell(pid: i32, ppid: i32, cmd: &str) -> Proc {
        let line = format!(
            "source /Users/u/.claude/shell-snapshots/snapshot-zsh-1765-abc123.sh 2>/dev/null \
             || true && setopt NO_EXTENDED_GLOB 2>/dev/null || true && eval '{cmd}' \
             < /dev/null && pwd -P >| /tmp/claude-9f3a-cwd"
        );
        proc(pid, ppid, "zsh", &["/bin/zsh", "-c", &line], 0)
    }

    #[test]
    fn bash_shell_is_the_process_under_claude() {
        let procs = [
            proc(1, 0, "claude", &["claude"], 0),
            bash_tool_shell(2, 1, "pnpm gate && next build"),
            proc(3, 2, "pnpm", &["pnpm", "gate"], GB),
            proc(4, 2, "next", &["next", "build"], GB),
            proc(5, 0, "zsh", &["zsh"], 0),
            proc(6, 5, "next", &["next", "build"], GB),
        ];
        let rules = HeavyRules::builtin();
        let jobs = run(&procs);
        let shells = bash_shells(&procs, &jobs);
        let shell = Shell {
            pid: 2,
            started_ms: 1000,
            cwd: Some("/work/breather".into()),
        };
        assert_eq!(shells.get(&(3, 1000)), Some(&shell));
        assert_eq!(shells.get(&(4, 1000)), Some(&shell));
        assert_eq!(
            shells.get(&(6, 1000)),
            None,
            "terminal job has no Bash call"
        );
        assert!(job_pids(&procs, &rules, &HashMap::new()).contains(&2));
    }

    /// An MCP server is a direct child of `claude` but no Bash call's shell.
    fn mcp_tree() -> Vec<Proc> {
        vec![
            proc(1, 0, "claude", &["claude"], 0),
            proc(2, 1, "node", &["node", "/x/mcp-server/dist/index.js"], 0),
            proc(
                3,
                2,
                "node",
                &["node", "/x/node_modules/.bin/vitest", "run"],
                GB,
            ),
        ]
    }

    #[test]
    fn mcp_server_is_no_bash_shell() {
        let procs = mcp_tree();
        let jobs = run(&procs);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].origin, Origin::Claude);
        assert!(bash_shells(&procs, &jobs).is_empty());
        // A heavy command exec'd straight under claude has no shell either.
        let procs = [
            proc(1, 0, "claude", &["claude"], 0),
            proc(2, 1, "pnpm", &["pnpm", "gate"], GB),
        ];
        assert!(bash_shells(&procs, &run(&procs)).is_empty());
    }

    /// A hook or status line command: a plain `sh -c` directly under claude, no shell snapshot.
    fn hook_tree() -> Vec<Proc> {
        vec![
            proc(1, 0, "claude", &["claude"], 0),
            proc(2, 1, "sh", &["/bin/sh", "-c", "pnpm tsc"], 0),
            proc(
                3,
                2,
                "node",
                &["node", "/x/node_modules/.bin/tsc", "--noEmit"],
                GB,
            ),
        ]
    }

    #[test]
    fn hook_shell_is_no_bash_shell() {
        let procs = hook_tree();
        let jobs = run(&procs);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].origin, Origin::Claude);
        assert!(bash_shells(&procs, &jobs).is_empty());
        let key = (jobs[0].pid, jobs[0].started_ms);
        assert_eq!(no_bash_shell(&procs, &jobs), HashSet::from([key]));
        // A zsh without the snapshot source, or with no readable argv, is not a Bash call either.
        for argv in [&["/bin/zsh", "-c", "pnpm tsc"][..], &[]] {
            let mut procs = hook_tree();
            procs[1] = proc(2, 1, "zsh", argv, 0);
            assert!(bash_shells(&procs, &run(&procs)).is_empty(), "{argv:?}");
        }
    }

    /// Opens a reservation of session `s1` in /work/breather and attaches `procs`' jobs to it.
    fn attaches(procs: &[Proc]) -> bool {
        let jobs: Vec<Job> = run(procs)
            .into_iter()
            .map(|j| Job {
                session: Some("s1".into()),
                ..j
            })
            .collect();
        assert_eq!(jobs.len(), 1);
        let shells = bash_shells(procs, &jobs);
        let mut st = crate::state::State::new();
        let id = st.queue.enqueue(
            900,
            crate::queue::NewJob {
                kind: "test".into(),
                project: Some("breather".into()),
                command: "pnpm test".into(),
                argv: vec!["pnpm".into(), "test".into()],
                cwd: "/work/breather".into(),
                session: Some("s1".into()),
                context: breather_proto::RunContext::Interactive,
                release: false,
                cost: GB,
                max_wait_ms: None,
            },
        );
        st.queue.reserve(id, vec!["/work/breather".into()]);
        st.queue.allow(id);
        let m = st.memory_now();
        assert_eq!(st.queue.admit(950, &m).len(), 1);
        let (jobs, any) = crate::reserve::attach(&mut st, jobs, &shells);
        assert_eq!(any, jobs.iter().any(|j| j.queue_id == Some(id)));
        assert_eq!(any, st.queue.child(id).is_some());
        any
    }

    #[test]
    fn snapshot_path_outside_the_source_command_is_no_bash_shell() {
        let mention = "echo /x/.claude/shell-snapshots/snapshot-zsh-1.sh; pnpm tsc";
        let late = "pnpm tsc; source /x/.claude/shell-snapshots/snapshot-zsh-1.sh";
        let other = "source /x/.zshrc /x/.claude/shell-snapshots/snapshot-zsh-1.sh; pnpm tsc";
        for argv in [
            &["/bin/sh", "-c", mention][..],
            &["/bin/sh", "-c", late],
            &["/bin/sh", "-c", other],
            &["/bin/sh", mention],
            &[
                "/bin/sh",
                "-x",
                "source /x/.claude/shell-snapshots/snapshot-zsh-1.sh",
            ],
        ] {
            let mut procs = hook_tree();
            procs[1] = proc(2, 1, "sh", argv, 0);
            assert!(bash_shells(&procs, &run(&procs)).is_empty(), "{argv:?}");
        }
        let mut procs = hook_tree();
        procs[1] = bash_tool_shell(2, 1, "pnpm tsc");
        assert_eq!(bash_shells(&procs, &run(&procs)).len(), 1);
    }

    #[test]
    fn hook_job_with_an_open_reservation_does_not_attach() {
        assert!(!attaches(&hook_tree()));
    }

    #[test]
    fn bash_tool_job_with_an_open_reservation_attaches() {
        let procs = [
            proc(1, 0, "claude", &["claude"], 0),
            bash_tool_shell(2, 1, "pnpm gate"),
            proc(3, 2, "pnpm", &["pnpm", "gate"], GB),
        ];
        assert!(attaches(&procs));
    }

    #[test]
    fn mcp_run_job_with_an_open_reservation_does_not_attach() {
        assert!(!attaches(&mcp_tree()));
    }

    #[test]
    fn queue_roots_and_breather_run_are_queue_work() {
        let procs = [
            proc(1, 0, "zsh", &["zsh"], 0),
            proc(
                2,
                1,
                "breather",
                &["breather", "run", "--", "pnpm", "gate"],
                0,
            ),
            proc(3, 1, "breather", &["breather", "jobs"], 0),
            proc(4, 1, "zsh", &["zsh", "-c", "pnpm test"], 0),
            proc(5, 1, "zsh", &["zsh", "-c", "pnpm test"], 0),
        ];
        // 5 is listed under its pid with another start: a reused pid.
        let roots = HashMap::from([(4, (7u64, 1000)), (5, (8u64, 1))]);
        let keys = queue_work_keys(&procs, &roots);
        assert_eq!(keys, HashSet::from([(2, 1000), (4, 1000)]));
    }

    #[test]
    fn every_heavy_step_under_a_reserved_shell_is_queue_work() {
        let procs = [
            proc(1, 0, "claude", &["claude"], 0),
            bash_tool_shell(2, 1, "pnpm gate && next build"),
            proc(3, 2, "pnpm", &["pnpm", "gate"], GB),
            proc(4, 2, "next", &["next", "build"], GB),
        ];
        let roots = HashMap::from([(2, (7u64, 1000))]);
        let jobs = find_jobs(&procs, &HeavyRules::builtin(), &lookups(&|_| None, &roots));
        assert_eq!(jobs.len(), 2);
        assert!(jobs.iter().all(|j| j.queue_id == Some(7)), "{jobs:?}");
    }

    fn with_io(mut p: Proc, cpu_ns: u64, disk_written: u64, out_bytes: Option<u64>) -> Proc {
        p.cpu_ns = cpu_ns;
        p.disk_written = disk_written;
        p.out_bytes = out_bytes;
        p
    }

    fn activity_procs() -> [Proc; 4] {
        [
            with_io(proc(10, 1, "zsh", &["zsh"], 0), 5, 50, Some(100)),
            with_io(proc(11, 10, "node", &["node", "a.js"], 0), 7, 70, None),
            with_io(proc(20, 1, "node", &["node", "other"], 0), 9, 90, Some(1)),
            proc(1, 0, "launchd", &["launchd"], 0),
        ]
    }

    #[test]
    fn activity_covers_the_queue_subtree_only() {
        let roots = HashMap::from([(10, (3u64, 1000))]);
        let got = queue_activity(&activity_procs(), &roots, None);
        let a = &got[&3];
        let mut pids: Vec<_> = a.procs.iter().map(|p| p.pid).collect();
        pids.sort();
        assert_eq!(pids, [10, 11]);
        let root = a.procs.iter().find(|p| p.pid == 10).unwrap();
        assert_eq!(
            (root.cpu_ns, root.disk_written, root.started_ms),
            (5, 50, 1000)
        );
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn nested_queue_root_is_left_to_its_own_entry() {
        let procs = [
            with_io(proc(1, 0, "zsh", &["zsh"], 0), 1, 1, Some(10)),
            with_io(proc(2, 1, "node", &["node"], 0), 1, 1, Some(20)),
            with_io(proc(3, 2, "zsh", &["zsh"], 0), 1, 1, Some(40)),
            with_io(proc(4, 3, "node", &["node"], 0), 1, 1, Some(80)),
        ];
        let roots = HashMap::from([(1, (1u64, 1000)), (3, (2u64, 1000))]);
        let got = queue_activity(&procs, &roots, None);
        let pids = |id: u64| {
            let mut v: Vec<_> = got[&id].procs.iter().map(|p| p.pid).collect();
            v.sort();
            v
        };
        assert_eq!(pids(1), [1, 2]);
        assert_eq!(pids(2), [3, 4]);
        assert_eq!(got[&1].out_bytes, Some(30));
        assert_eq!(got[&2].out_bytes, Some(120));
    }

    #[test]
    fn out_bytes_sum_and_none_without_files() {
        let roots = HashMap::from([(10, (3u64, 1000))]);
        assert_eq!(
            queue_activity(&activity_procs(), &roots, None)[&3].out_bytes,
            Some(100)
        );
        let mut procs = activity_procs();
        procs[0].out_bytes = None;
        assert_eq!(queue_activity(&procs, &roots, None)[&3].out_bytes, None);
        procs[0].out_bytes = Some(4);
        procs[1].out_bytes = Some(6);
        assert_eq!(queue_activity(&procs, &roots, None)[&3].out_bytes, Some(10));
    }

    #[test]
    fn vm_writes_only_when_docker_is_in_the_tree() {
        let roots = HashMap::from([(10, (3u64, 1000))]);
        let plain = queue_activity(&activity_procs(), &roots, Some(999));
        assert_eq!(plain[&3].vm_written, None);
        let mut procs = activity_procs();
        procs[1] = proc(11, 10, "docker", &["docker", "build", "."], 0);
        let docker = queue_activity(&procs, &roots, Some(999));
        assert_eq!(docker[&3].vm_written, Some(999));
        assert_eq!(queue_activity(&procs, &roots, None)[&3].vm_written, None);
    }

    #[test]
    fn docker_counts_only_inside_a_queue_tree() {
        let roots = HashMap::from([(10, (3u64, 1000))]);
        assert!(!queue_runs_docker(&activity_procs(), &roots));
        let mut procs = Vec::from(activity_procs());
        procs.push(proc(50, 1, "docker", &["docker", "ps"], 0));
        assert!(!queue_runs_docker(&procs, &roots), "outside the queue");
        procs[1] = proc(11, 10, "docker", &["docker", "pull", "node:24"], 0);
        assert!(queue_runs_docker(&procs, &roots));
    }

    #[test]
    fn reason_is_the_deepest_process_redacted_and_short() {
        let roots = HashMap::from([(10, (3u64, 1000))]);
        let mut procs = activity_procs();
        procs[1] = proc(
            11,
            10,
            "node",
            &["node", "deploy", "--token", "s3cr3t-value"],
            0,
        );
        let reason = &queue_activity(&procs, &roots, None)[&3].reason;
        assert_eq!(reason, "node deploy --token ***");
        assert!(!reason.contains("s3cr3t"));

        let long = "x".repeat(300);
        procs[1] = proc(11, 10, "node", &["node", &long], 0);
        let reason = &queue_activity(&procs, &roots, None)[&3].reason;
        assert_eq!(reason.chars().count(), 120);
    }

    #[test]
    fn reason_tie_goes_to_the_newest_process() {
        let roots = HashMap::from([(10, (3u64, 1000))]);
        let mut a = proc(11, 10, "node", &["node", "old"], 0);
        a.started_ms = 2000;
        let mut b = proc(12, 10, "node", &["node", "new"], 0);
        b.started_ms = 3000;
        let procs = [proc(10, 1, "zsh", &["zsh"], 0), a, b];
        assert_eq!(queue_activity(&procs, &roots, None)[&3].reason, "node new");
    }
}
