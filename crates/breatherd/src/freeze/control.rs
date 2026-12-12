use std::thread;

use breather_proto::{JobRef, Response};

use crate::freeze::apply::{release, resume_rows};
use crate::freeze::{FREEZE_SETTING, descendants, keys};
use crate::mac::signals::{signal_pids, started_ms};
use crate::mac::tree;
use crate::server::Ctx;

/// Persists the setting when given; off also resumes everything frozen, and no freeze lands
/// after it (see `apply::freeze`). Answers with the setting and the frozen outside jobs.
pub fn set_freeze(ctx: &Ctx, enabled: Option<bool>) -> Response {
    let mut failed = None;
    if let Some(on) = enabled {
        if on && ctx.hub.lock().shutting_down {
            return shutting_down();
        }
        let value = if on { "true" } else { "false" };
        if let Err(e) = ctx.store.set_setting(FREEZE_SETTING, value) {
            return Response::Error(format!("saving the freeze setting failed: {e:#}"));
        }
        let held = {
            let mut st = ctx.hub.lock();
            // Checked again: shutdown may have begun while the setting was saved.
            if on && st.shutting_down {
                return shutting_down();
            }
            st.freeze_enabled = on;
            if on { Vec::new() } else { st.frozen.take_all() }
        };
        if !held.is_empty() {
            release(ctx, &held);
            failed = resume_rows(ctx, &held).err();
        }
    }
    if let Some(e) = failed {
        return Response::Error(format!(
            "freezing off and resumed, but clearing the frozen table failed: {e:#}"
        ));
    }
    let st = ctx.hub.lock();
    Response::Freeze {
        enabled: st.freeze_enabled,
        frozen: st
            .jobs
            .iter()
            .filter(|j| st.frozen.holds(j.pid, j.started_ms))
            .cloned()
            .collect(),
    }
}

fn shutting_down() -> Response {
    Response::Error("breatherd is shutting down; freezing stays off".into())
}

/// The user's resume: everything (`None`) or one outside job by its root pid.
pub fn resume(ctx: &Ctx, target: Option<JobRef>) -> Response {
    let rows = match target {
        None => ctx.hub.lock().frozen.take_all(),
        Some(JobRef::Pid(pid)) => ctx.hub.lock().frozen.take_root(pid),
        Some(JobRef::Queue(id)) => {
            return Response::Error(format!(
                "job {id} is in the queue; queue jobs are never frozen"
            ));
        }
    };
    if rows.is_empty() {
        return match target {
            Some(JobRef::Pid(pid)) => Response::Error(format!("pid:{pid} is not frozen")),
            _ => Response::Done("nothing is frozen".into()),
        };
    }
    release(ctx, &rows);
    match resume_rows(ctx, &rows) {
        Ok(n) => Response::Done(format!("resumed {n} of {} processes", rows.len())),
        Err(e) => Response::Error(format!(
            "resumed, but clearing the frozen table failed: {e:#}"
        )),
    }
}

/// The user's stop of an outside job: SIGTERM to its subtree, SIGCONT to its frozen pids so the
/// TERM is delivered, SIGKILL after the grace. Every signal checks pid and start time.
pub fn stop_outside(ctx: &Ctx, pid: i32) -> Response {
    let (started, held) = {
        let mut st = ctx.hub.lock();
        let job = st.jobs.iter().find(|j| j.pid == pid);
        let started = match job {
            Some(j) if j.queue_id.is_none() => j.started_ms,
            Some(j) => {
                let id = j.queue_id.unwrap_or_default();
                return Response::Error(format!(
                    "pid:{pid} is queue job {id}; use breather stop {id}"
                ));
            }
            None => return Response::Error(format!("no job outside the queue with pid {pid}")),
        };
        let held = st.frozen.take_root(pid);
        st.released.insert((pid, started));
        (started, held)
    };
    // A reused pid's children belong to someone else; only the job's own frozen rows remain then.
    let mut pids = Vec::new();
    if started_ms(pid) == Some(started) {
        pids.push((pid, started));
        pids.extend(descendants(&tree(), pid));
    }
    let frozen = keys(&held);
    pids.extend(
        frozen
            .iter()
            .filter(|k| !pids.contains(k))
            .copied()
            .collect::<Vec<_>>(),
    );
    let termed = signal_pids(&pids, libc::SIGTERM);
    signal_pids(&frozen, libc::SIGCONT);
    let cleared = ctx.store.clear_frozen(&frozen);
    if termed == 0 {
        return Response::Error(format!("pid:{pid} has already ended, nothing signalled"));
    }
    let grace = ctx.stop_grace;
    thread::spawn(move || {
        thread::sleep(grace);
        // Children started after the TERM are still under a live root.
        let mut last = pids;
        if started_ms(pid) == Some(started) {
            let more: Vec<_> = descendants(&tree(), pid)
                .into_iter()
                .filter(|k| !last.contains(k))
                .collect();
            last.extend(more);
        }
        signal_pids(&last, libc::SIGKILL);
    });
    match cleared {
        Ok(()) => Response::Done(format!("stopped pid:{pid}")),
        Err(e) => Response::Error(format!(
            "stopped pid:{pid}, but clearing the frozen table failed: {e:#}"
        )),
    }
}
