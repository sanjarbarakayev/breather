use std::collections::{HashMap, HashSet};

use breather_proto::{Job, Origin, Zone};

#[cfg(target_os = "macos")]
pub mod apply;
#[cfg(target_os = "macos")]
pub mod control;
mod frozen;
#[cfg(target_os = "macos")]
pub mod scan;

pub use frozen::{FROZEN_MAX_MS, Frozen, Release, keys, overdue};

/// A process by pid and start time, so a reused pid never matches.
pub type Key = (i32, i64);

/// Settings key; anything but `true` (or no row) means flag only.
pub const FREEZE_SETTING: &str = "freeze_enabled";
const HOUR_MS: i64 = 3_600_000;
/// Keeps a notice short: a long argv (vitest with many files) must not crowd the hook's context.
const COMMAND_MAX: usize = 120;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Freeze {
        root: i32,
        pids: Vec<(i32, i64)>,
        session: Option<String>,
        text: String,
    },
    Flag {
        root: i32,
        session: String,
        text: String,
    },
    ResumeAll,
}

/// When each (session, kind) was last told about work outside the queue.
#[derive(Default)]
pub struct FlagMemory {
    last: HashMap<(String, String), i64>,
}

impl FlagMemory {
    pub fn new() -> Self {
        Self::default()
    }

    fn note(&mut self, session: &str, kind: &str, now_ms: i64) {
        self.last
            .insert((session.to_owned(), kind.to_owned()), now_ms);
    }

    /// True (and remembered) unless the pair was flagged within the hour.
    fn allow(&mut self, session: &str, kind: &str, now_ms: i64) -> bool {
        let key = (session.to_owned(), kind.to_owned());
        if self.last.get(&key).is_some_and(|&at| now_ms - at < HOUR_MS) {
            return false;
        }
        self.last.insert(key, now_ms);
        true
    }

    fn forget_old(&mut self, now_ms: i64) {
        self.last.retain(|_, at| now_ms - *at < HOUR_MS);
    }
}

// The plan fixes this signature: one pure call the scanner and the tests share.
#[allow(clippy::too_many_arguments)]
pub fn decide(
    jobs: &[Job],
    zone: Zone,
    red_since_ms: Option<i64>,
    frozen_roots: &HashSet<i32>,
    no_shell: &HashSet<Key>,
    enabled: bool,
    now_ms: i64,
    flags: &mut FlagMemory,
    subtree: &dyn Fn(i32) -> Vec<(i32, i64)>,
) -> Vec<Action> {
    flags.forget_old(now_ms);
    let mut actions = Vec::new();
    let candidates = jobs.iter().filter(|j| {
        j.queue_id.is_none() && j.origin == Origin::Claude && !frozen_roots.contains(&j.pid)
    });
    for job in candidates {
        let new_in_red = zone == Zone::Red && red_since_ms.is_some_and(|r| job.started_ms > r);
        // Work outside a Bash call (MCP tool, hook, status line) never passed the queue hook,
        // so it could not have waited.
        let mcp = no_shell.contains(&(job.pid, job.started_ms));
        if new_in_red && enabled && !mcp {
            // The freeze notice already tells the session; a flag for the same pair would repeat it.
            if let Some(session) = &job.session {
                flags.note(session, &job.kind, now_ms);
            }
            actions.push(Action::Freeze {
                root: job.pid,
                pids: pids_of(job, subtree),
                session: job.session.clone(),
                text: freeze_text(job),
            });
        } else if let Some(session) = &job.session
            && flags.allow(session, &job.kind, now_ms)
        {
            actions.push(Action::Flag {
                root: job.pid,
                session: session.clone(),
                text: if mcp { mcp_text(job) } else { flag_text(job) },
            });
        }
    }
    if zone == Zone::Green && !frozen_roots.is_empty() {
        actions.push(Action::ResumeAll);
    }
    actions
}

/// The root first, so it is stopped before it can start anything new.
fn pids_of(job: &Job, subtree: &dyn Fn(i32) -> Vec<(i32, i64)>) -> Vec<(i32, i64)> {
    std::iter::once((job.pid, job.started_ms))
        .chain(
            subtree(job.pid)
                .into_iter()
                .filter(|&(pid, _)| pid != job.pid),
        )
        .collect()
}

/// Descendants of `root` (not `root` itself) from `(pid, ppid, started_ms)` entries.
pub fn descendants(entries: &[(i32, i32, i64)], root: i32) -> Vec<(i32, i64)> {
    descendants_except(entries, root, &HashSet::new())
}

/// Like `descendants`, without the `skip` processes and everything under them.
pub fn descendants_except(
    entries: &[(i32, i32, i64)],
    root: i32,
    skip: &HashSet<Key>,
) -> Vec<(i32, i64)> {
    let mut children: HashMap<i32, Vec<(i32, i64)>> = HashMap::new();
    for &(pid, ppid, started) in entries {
        if pid != ppid {
            children.entry(ppid).or_default().push((pid, started));
        }
    }
    let mut seen = HashSet::from([root]);
    let mut stack = vec![root];
    let mut out = Vec::new();
    while let Some(pid) = stack.pop() {
        for &(kid, started) in children.get(&pid).map_or(&[][..], Vec::as_slice) {
            if !skip.contains(&(kid, started)) && seen.insert(kid) {
                out.push((kid, started));
                stack.push(kid);
            }
        }
    }
    out
}

fn command(job: &Job) -> String {
    let text = job.argv.join(" ");
    if text.chars().count() <= COMMAND_MAX {
        return text;
    }
    let cut: String = text.chars().take(COMMAND_MAX).collect();
    format!("{cut}...")
}

fn project(job: &Job) -> &str {
    job.project.as_deref().unwrap_or("-")
}

pub fn freeze_text(job: &Job) -> String {
    let gb = job.footprint as f64 / (1u64 << 30) as f64;
    format!(
        "breather: froze `{}` ({}, {}, {gb:.1} GB): it started outside the queue while memory was red. \
         It resumes when memory is green, or the user resumes (`breather resume pid:{pid}`) or stops it. \
         Heavy Bash commands wait in breather's queue by themselves, so do not retry or work around \
         this; wait, or tell the user.",
        command(job),
        job.kind,
        project(job),
        pid = job.pid,
    )
}

pub fn flag_text(job: &Job) -> String {
    format!(
        "breather: `{}` ({}, {}) ran outside the queue. Heavy Bash commands wait in breather's queue by \
         themselves; if this keeps happening, tell the user (`breather stop pid:{pid}` ends it).",
        command(job),
        job.kind,
        project(job),
        pid = job.pid,
    )
}

/// For a Claude job outside a Bash call (MCP tool, hook, status line): flagged, never frozen.
pub fn mcp_text(job: &Job) -> String {
    format!(
        "breather: `{}` ({}, {}) ran outside the Bash tool (an MCP tool, a hook or the status line), so \
         it skipped breather's queue: only Bash-tool commands are queued. Run heavy commands with the \
         Bash tool so they wait in breather's queue (`breather stop pid:{pid}` ends this one).",
        command(job),
        job.kind,
        project(job),
        pid = job.pid,
    )
}

/// Text for a session whose job breatherd resumed while memory was still not green.
pub fn resumed_text(job: &Job) -> String {
    format!(
        "breather: resumed `{}` ({}, {}) after 15 minutes frozen; memory is not green yet, so it now runs \
         outside the queue. Heavy Bash commands wait in breather's queue by themselves; tell the user if it \
         keeps happening (`breather stop pid:{pid}` ends it).",
        command(job),
        job.kind,
        project(job),
        pid = job.pid,
    )
}

/// Outside jobs `decide` may act on: not released by the user or a timeout, not under `breather run`.
pub fn candidates(
    outside: &[Job],
    released: &HashSet<Key>,
    under_breather_run: &HashSet<Key>,
) -> Vec<Job> {
    outside
        .iter()
        .filter(|j| {
            let key = (j.pid, j.started_ms);
            !released.contains(&key) && !under_breather_run.contains(&key)
        })
        .cloned()
        .collect()
}

/// Marks an outside job for `breather jobs`: frozen when its root is held, else flagged if Claude
/// started it outside `breather run`.
pub fn mark(job: Job, frozen: &Frozen, under_breather_run: bool) -> Job {
    let held = frozen.holds(job.pid, job.started_ms);
    let flagged =
        !held && !under_breather_run && job.queue_id.is_none() && job.origin == Origin::Claude;
    Job {
        frozen: held,
        flagged,
        ..job
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::FrozenPid;

    const GB: u64 = 1 << 30;

    fn job(pid: i32, origin: Origin, started_ms: i64, session: Option<&str>) -> Job {
        Job {
            pid,
            kind: "gate".into(),
            project: Some("breather".into()),
            cwd: "/work/breather".into(),
            argv: vec!["pnpm".into(), "gate".into()],
            origin,
            started_ms,
            footprint: 2 * GB,
            peak: 2 * GB,
            queue_id: None,
            session: session.map(str::to_owned),
            frozen: false,
            flagged: false,
        }
    }

    fn run(jobs: &[Job], zone: Zone, enabled: bool, frozen: &[i32], now: i64) -> Vec<Action> {
        let frozen: HashSet<i32> = frozen.iter().copied().collect();
        decide(
            jobs,
            zone,
            Some(1000),
            &frozen,
            &HashSet::new(),
            enabled,
            now,
            &mut FlagMemory::new(),
            &|root| vec![(root + 1, 7), (root + 2, 8)],
        )
    }

    fn freezes(actions: &[Action]) -> usize {
        actions
            .iter()
            .filter(|a| matches!(a, Action::Freeze { .. }))
            .count()
    }

    fn flags(actions: &[Action]) -> usize {
        actions
            .iter()
            .filter(|a| matches!(a, Action::Flag { .. }))
            .count()
    }

    #[test]
    fn freezes_new_claude_job_in_red() {
        let actions = run(
            &[job(10, Origin::Claude, 2000, Some("s1"))],
            Zone::Red,
            true,
            &[],
            3000,
        );
        assert_eq!(actions.len(), 1);
        let Action::Freeze {
            root,
            pids,
            session,
            text,
        } = &actions[0]
        else {
            panic!("expected a freeze: {actions:?}");
        };
        assert_eq!(*root, 10);
        assert_eq!(pids[0], (10, 2000));
        assert_eq!(&pids[1..], [(11, 7), (12, 8)]);
        assert_eq!(session.as_deref(), Some("s1"));
        assert_eq!(
            text,
            "breather: froze `pnpm gate` (gate, breather, 2.0 GB): it started outside the queue while memory \
             was red. It resumes when memory is green, or the user resumes (`breather resume pid:10`) or \
             stops it. Heavy Bash commands wait in breather's queue by themselves, so do not retry or \
             work around this; wait, or tell the user."
        );
    }

    #[test]
    fn freeze_without_session_has_none() {
        let actions = run(
            &[job(10, Origin::Claude, 2000, None)],
            Zone::Red,
            true,
            &[],
            3000,
        );
        assert!(matches!(
            &actions[..],
            [Action::Freeze { session: None, .. }]
        ));
    }

    #[test]
    fn flags_instead_when_disabled() {
        let actions = run(
            &[job(10, Origin::Claude, 2000, Some("s1"))],
            Zone::Red,
            false,
            &[],
            3000,
        );
        assert_eq!(
            actions,
            [Action::Flag {
                root: 10,
                session: "s1".into(),
                text: "breather: `pnpm gate` (gate, breather) ran outside the queue. Heavy Bash commands wait in \
                       breather's queue by themselves; if this keeps happening, tell the user (`breather stop pid:10` ends it)."
                    .into(),
            }]
        );
    }

    #[test]
    fn job_without_a_bash_shell_is_flagged_never_frozen() {
        let j = job(10, Origin::Claude, 2000, Some("s1"));
        let no_shell = HashSet::from([(10, 2000)]);
        let actions = decide(
            &[j],
            Zone::Red,
            Some(1000),
            &HashSet::new(),
            &no_shell,
            true,
            3000,
            &mut FlagMemory::new(),
            &|root| vec![(root + 1, 7)],
        );
        assert_eq!(
            actions,
            [Action::Flag {
                root: 10,
                session: "s1".into(),
                text: "breather: `pnpm gate` (gate, breather) ran outside the Bash tool (an MCP tool, a hook \
                       or the status line), so it skipped breather's queue: only Bash-tool commands are \
                       queued. Run heavy commands with the Bash tool so they wait in breather's queue \
                       (`breather stop pid:10` ends this one)."
                    .into(),
            }]
        );
    }

    #[test]
    fn never_freezes_job_started_before_red() {
        let actions = run(
            &[job(10, Origin::Claude, 500, Some("s1"))],
            Zone::Red,
            true,
            &[],
            3000,
        );
        assert_eq!(freezes(&actions), 0);
        assert_eq!(flags(&actions), 1);
        let at_red = run(
            &[job(10, Origin::Claude, 1000, Some("s1"))],
            Zone::Red,
            true,
            &[],
            3000,
        );
        assert_eq!(freezes(&at_red), 0);
    }

    #[test]
    fn never_freezes_outside_red() {
        for zone in [Zone::Green, Zone::Yellow] {
            let actions = run(
                &[job(10, Origin::Claude, 2000, None)],
                zone,
                true,
                &[],
                3000,
            );
            assert!(actions.is_empty(), "{zone:?}: {actions:?}");
        }
    }

    #[test]
    fn never_freezes_other_origins() {
        let jobs: Vec<Job> = [
            Origin::Terminal,
            Origin::GitHook,
            Origin::Other,
            Origin::Editor,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, o)| job(10 + i as i32, o, 2000, Some("s1")))
        .collect();
        assert!(run(&jobs, Zone::Red, true, &[], 3000).is_empty());
        assert!(run(&jobs, Zone::Red, false, &[], 3000).is_empty());
    }

    #[test]
    fn never_freezes_queue_job() {
        let mut j = job(10, Origin::Claude, 2000, Some("s1"));
        j.queue_id = Some(3);
        assert!(run(&[j.clone()], Zone::Red, true, &[], 3000).is_empty());
        assert!(run(&[j], Zone::Green, false, &[], 3000).is_empty());
    }

    #[test]
    fn already_frozen_root_is_left_alone() {
        let actions = run(
            &[job(10, Origin::Claude, 2000, Some("s1"))],
            Zone::Red,
            true,
            &[10],
            3000,
        );
        assert!(actions.is_empty(), "{actions:?}");
    }

    #[test]
    fn resumes_on_green_not_yellow() {
        assert!(run(&[], Zone::Yellow, true, &[10], 3000).is_empty());
        assert!(run(&[], Zone::Red, true, &[10], 3000).is_empty());
        assert_eq!(
            run(&[], Zone::Green, true, &[10], 3000),
            [Action::ResumeAll]
        );
        assert!(run(&[], Zone::Green, true, &[], 3000).is_empty());
    }

    #[test]
    fn flag_once_per_session_kind_hour() {
        let mut mem = FlagMemory::new();
        let none = HashSet::new();
        let mut at = |jobs: &[Job], now| {
            decide(
                jobs,
                Zone::Green,
                None,
                &none,
                &HashSet::new(),
                false,
                now,
                &mut mem,
                &|_| vec![],
            )
        };
        let a = job(10, Origin::Claude, 0, Some("s1"));
        let b = job(11, Origin::Claude, 0, Some("s1"));
        // Two jobs of the same pair in one call: one flag.
        assert_eq!(flags(&at(&[a, b.clone()], 1_000)), 1);
        assert_eq!(flags(&at(std::slice::from_ref(&b), 1_000 + HOUR_MS - 1)), 0);
        assert_eq!(flags(&at(std::slice::from_ref(&b), 1_000 + HOUR_MS)), 1);
        let mut other_kind = b;
        other_kind.kind = "test".into();
        assert_eq!(flags(&at(&[other_kind], 1_000 + HOUR_MS)), 1);
        let other_session = job(12, Origin::Claude, 0, Some("s2"));
        assert_eq!(flags(&at(&[other_session], 1_000 + HOUR_MS)), 1);
    }

    #[test]
    fn job_without_session_gets_no_flag() {
        let actions = run(
            &[job(10, Origin::Claude, 0, None)],
            Zone::Green,
            false,
            &[],
            3000,
        );
        assert!(actions.is_empty());
    }

    #[test]
    fn red_flag_counts_toward_the_hour() {
        let mut mem = FlagMemory::new();
        let none = HashSet::new();
        let j = job(10, Origin::Claude, 2000, Some("s1"));
        let red = decide(
            std::slice::from_ref(&j),
            Zone::Red,
            Some(1000),
            &none,
            &HashSet::new(),
            false,
            3000,
            &mut mem,
            &|_| vec![],
        );
        assert_eq!(flags(&red), 1);
        let green = decide(
            &[j],
            Zone::Green,
            None,
            &none,
            &HashSet::new(),
            false,
            4000,
            &mut mem,
            &|_| vec![],
        );
        assert!(green.is_empty());
    }

    #[test]
    fn long_command_is_cut_in_the_notice() {
        let mut j = job(10, Origin::Claude, 0, Some("s1"));
        j.argv = vec!["vitest".into(), "x".repeat(500)];
        let actions = run(&[j], Zone::Green, false, &[], 3000);
        let [Action::Flag { text, .. }] = &actions[..] else {
            panic!("{actions:?}");
        };
        assert!(text.len() < 400, "{text}");
        assert!(text.contains("...`"), "{text}");
    }

    #[test]
    fn descendants_walk_the_tree_once() {
        let tree = [
            (1, 0, 1),
            (10, 1, 10),
            (11, 10, 11),
            (12, 11, 12),
            (13, 10, 13),
            (20, 1, 20),
        ];
        let mut got = descendants(&tree, 10);
        got.sort_unstable();
        assert_eq!(got, [(11, 11), (12, 12), (13, 13)]);
        // A pid cycle must not loop.
        assert_eq!(descendants(&[(5, 6, 5), (6, 5, 6)], 5), [(6, 6)]);
    }

    #[test]
    fn descendants_except_prunes_queue_work() {
        let tree = [
            (10, 1, 10),
            (11, 10, 11),
            (12, 11, 12),
            (13, 10, 13),
            (14, 13, 14),
        ];
        let mut got = descendants_except(&tree, 10, &HashSet::from([(11, 11)]));
        got.sort_unstable();
        assert_eq!(got, [(13, 13), (14, 14)]);
        // Same pid, other start: a reused pid is not queue work.
        assert_eq!(
            descendants_except(&tree, 10, &HashSet::from([(11, 99)])).len(),
            4
        );
    }

    #[test]
    fn marks_frozen_or_flagged() {
        let mut f = Frozen::new();
        f.add(vec![FrozenPid {
            pid: 10,
            started_ms: 2000,
            root_pid: 10,
            since_ms: 0,
        }]);
        let frozen = mark(job(10, Origin::Claude, 2000, None), &f, false);
        assert!(frozen.frozen && !frozen.flagged);
        // Same pid, other start: a reused pid is not the frozen job.
        let reused = mark(job(10, Origin::Claude, 3000, None), &f, false);
        assert!(!reused.frozen && reused.flagged);
        let terminal = mark(job(11, Origin::Terminal, 0, None), &f, false);
        assert!(!terminal.frozen && !terminal.flagged);
        let mut queued = job(12, Origin::Claude, 0, None);
        queued.queue_id = Some(1);
        assert!(!mark(queued, &f, false).flagged);
        assert!(!mark(job(13, Origin::Claude, 0, None), &f, true).flagged);
    }

    #[test]
    fn candidates_skip_released_and_breather_run_jobs() {
        let jobs = [
            job(10, Origin::Claude, 1, None),
            job(11, Origin::Claude, 2, None),
            job(12, Origin::Claude, 3, None),
        ];
        let released = HashSet::from([(10, 1)]);
        let under = HashSet::from([(11, 2), (12, 99)]);
        let got: Vec<i32> = candidates(&jobs, &released, &under)
            .iter()
            .map(|j| j.pid)
            .collect();
        assert_eq!(got, [12]);
    }
}
