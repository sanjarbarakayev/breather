use std::cell::OnceCell;
use std::collections::HashSet;
use std::path::Path;

use breather_proto::Job;
use breather_rules::live_sessions;

use crate::freeze::apply::{apply, drop_dead, release_root};
use crate::freeze::{FlagMemory, Key, candidates, decide, descendants_except, mark, overdue};
use crate::jobs::{Proc, no_bash_shell, queue_work_keys, under_breather_run};
use crate::log::RateLimitedLog;
use crate::mac::signals::started_ms;
use crate::server::Ctx;

/// One scan's freezing: early resumes, then freeze, flag and resume decisions for the outside
/// jobs, which come back marked for `breather jobs`.
pub fn scan(
    ctx: &Ctx,
    procs: &[Proc],
    outside: Vec<Job>,
    now: i64,
    flags: &mut FlagMemory,
    sessions_dir: &Path,
    log: &mut RateLimitedLog,
) -> Vec<Job> {
    if let Err(e) = drop_dead(ctx) {
        log.log("dropping ended frozen processes failed", &e);
    }
    forget_ended_releases(ctx);
    for release in early_releases(ctx, &outside, sessions_dir, now) {
        if let Err(e) = release_root(ctx, release) {
            log.log("resuming frozen work failed", &e);
        }
    }
    let under = under_breather_run(procs, &outside);
    let no_shell = no_bash_shell(procs, &outside);
    let (zone, red_since, enabled, roots, jobs, queue_roots) = {
        let st = ctx.hub.lock();
        (
            st.ring.last().map(|s| s.zone),
            st.red_since_ms,
            st.freeze_enabled,
            st.frozen.roots(),
            candidates(&outside, &st.released, &under),
            st.queue.roots(),
        )
    };
    if let Some(zone) = zone {
        // Only a freeze walks the tree, so it is built on first use.
        let tree = OnceCell::new();
        let subtree = |root| {
            let (tree, queue_work) = tree.get_or_init(|| {
                let entries: Vec<(i32, i32, i64)> = procs
                    .iter()
                    .map(|p| (p.pid, p.ppid, p.started_ms))
                    .collect();
                (entries, queue_work_keys(procs, &queue_roots))
            });
            // A queue job nested in an outside one keeps running.
            descendants_except(tree, root, queue_work)
        };
        let actions = decide(
            &jobs, zone, red_since, &roots, &no_shell, enabled, now, flags, &subtree,
        );
        apply(ctx, actions, log);
    }
    let st = ctx.hub.lock();
    outside
        .into_iter()
        .map(|j| {
            let queued = under.contains(&(j.pid, j.started_ms));
            mark(j, &st.frozen, queued)
        })
        .collect()
}

/// A release lasts as long as the process: a job the tracker misses for a scan keeps it.
fn forget_ended_releases(ctx: &Ctx) {
    let released: Vec<Key> = ctx.hub.lock().released.iter().copied().collect();
    let ended: HashSet<Key> = released
        .into_iter()
        .filter(|&(pid, started)| started_ms(pid) != Some(started))
        .collect();
    if !ended.is_empty() {
        ctx.hub.lock().released.retain(|k| !ended.contains(k));
    }
}

fn early_releases(
    ctx: &Ctx,
    outside: &[Job],
    sessions_dir: &Path,
    now: i64,
) -> Vec<crate::freeze::Release> {
    if ctx.hub.lock().frozen.rows().is_empty() {
        return Vec::new();
    }
    // Session files are read only while something is frozen.
    let live: HashSet<String> = live_sessions(sessions_dir)
        .into_iter()
        .map(|s| s.session_id)
        .collect();
    let st = ctx.hub.lock();
    overdue(&st.frozen, outside, &|s| live.contains(s), now)
}
