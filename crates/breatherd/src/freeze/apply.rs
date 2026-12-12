use std::thread;
use std::time::Duration;

use anyhow::Result;

use crate::freeze::{Action, Key, Release, keys};
use crate::hub::now_ms;
use crate::log::RateLimitedLog;
use crate::mac::signals::{signal_pid, signal_pids, started_ms};
use crate::server::Ctx;
use crate::store::{FrozenPid, Store};

/// SIGCONT to every stored process that is still the one frozen (pid and start time), then
/// the table is cleared. Run at daemon start before serving, and by `breatherd --resume-leftovers`.
pub fn resume_leftovers(store: &Store) -> Result<usize> {
    let rows = keys(&store.frozen()?);
    let resumed = signal_pids(&rows, libc::SIGCONT);
    store.clear_frozen(&rows)?;
    Ok(resumed)
}

pub fn apply(ctx: &Ctx, actions: Vec<Action>, log: &mut RateLimitedLog) {
    for action in actions {
        let done = match action {
            Action::Freeze {
                root,
                pids,
                session,
                text,
            } => freeze(ctx, root, &pids, session.as_deref(), text),
            Action::Flag { session, text, .. } => {
                ctx.hub.lock().notices.push(&session, now_ms(), text);
                Ok(())
            }
            Action::ResumeAll => {
                let rows = ctx.hub.lock().frozen.take_all();
                resume_rows(ctx, &rows).map(drop)
            }
        };
        if let Err(e) = done {
            log.log("freezing or resuming failed", &e);
        }
    }
}

/// `may_freeze` (enabled, not shutting down) is checked before the SIGSTOP and again, under the lock that `breather freeze off`
/// and shutdown take, before the rows join the state; a freeze that lost that race is undone.
fn freeze(
    ctx: &Ctx,
    root: i32,
    pids: &[(i32, i64)],
    session: Option<&str>,
    text: String,
) -> Result<()> {
    let Some(_flight) = InFlight::start(ctx) else {
        return Ok(());
    };
    let since = now_ms();
    let rows: Vec<FrozenPid> = pids
        .iter()
        .map(|&(pid, started_ms)| FrozenPid {
            pid,
            started_ms,
            root_pid: root,
            since_ms: since,
        })
        .collect();
    // Rows first: a daemon that dies after SIGSTOP resumes them on its next start.
    ctx.store.add_frozen(&rows)?;
    let mut stopped = Vec::new();
    let mut missed = Vec::new();
    for (i, row) in rows.into_iter().enumerate() {
        // The root goes first; one that already ended leaves no job to hold, so nothing else stops.
        let go = if i == 0 {
            row.pid == root
        } else {
            !stopped.is_empty()
        };
        if go && signal_pid(row.pid, row.started_ms, libc::SIGSTOP) {
            stopped.push(row);
        } else {
            missed.push(row);
        }
    }
    let kept = {
        let mut st = ctx.hub.lock();
        let kept = st.may_freeze() && !stopped.is_empty();
        if kept {
            st.frozen.add(stopped.clone());
            if let Some(session) = session {
                st.notices.push(session, since, text);
            }
        }
        kept
    };
    if !kept {
        signal_pids(&keys(&stopped), libc::SIGCONT);
        missed.extend(stopped);
    }
    ctx.store.clear_frozen(&keys(&missed))
}

/// Counts a freeze between its first check and its last, so shutdown can wait it out.
struct InFlight<'a>(&'a Ctx);

impl<'a> InFlight<'a> {
    fn start(ctx: &'a Ctx) -> Option<Self> {
        let mut st = ctx.hub.lock();
        if !st.may_freeze() {
            return None;
        }
        st.freezes_in_flight += 1;
        Some(Self(ctx))
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.hub.lock().freezes_in_flight -= 1;
    }
}

/// SIGCONT to rows already taken out of the state, then their store rows go.
pub fn resume_rows(ctx: &Ctx, rows: &[FrozenPid]) -> Result<usize> {
    let rows = keys(rows);
    let resumed = signal_pids(&rows, libc::SIGCONT);
    ctx.store.clear_frozen(&rows)?;
    Ok(resumed)
}

/// Drops rows whose process exited or whose pid now names another process; never signals them.
pub fn drop_dead(ctx: &Ctx) -> Result<()> {
    let held = keys(ctx.hub.lock().frozen.rows());
    let gone: Vec<Key> = held
        .into_iter()
        .filter(|&(pid, started)| started_ms(pid) != Some(started))
        .collect();
    if gone.is_empty() {
        return Ok(());
    }
    ctx.hub.lock().frozen.remove(&gone);
    ctx.store.clear_frozen(&gone)
}

/// Roots of `rows` as (pid, start): resumed before green, they are never frozen again.
pub fn release(ctx: &Ctx, rows: &[FrozenPid]) {
    let roots = rows.iter().filter(|r| r.pid == r.root_pid);
    ctx.hub
        .lock()
        .released
        .extend(roots.map(|r| (r.pid, r.started_ms)));
}

/// Resumes one root early (timeout, ended session or root) and tells its session, if any.
pub fn release_root(ctx: &Ctx, r: Release) -> Result<()> {
    let rows = ctx.hub.lock().frozen.take_root(r.root);
    if rows.is_empty() {
        return Ok(());
    }
    release(ctx, &rows);
    let done = resume_rows(ctx, &rows).map(drop);
    if let Some((session, text)) = r.notice {
        ctx.hub.lock().notices.push(&session, now_ms(), text);
    }
    done
}

/// Shutdown: no freeze may land from now on, then everything frozen is resumed, including
/// rows only the store still has (an in-flight freeze writes them before the state).
pub fn release_all(ctx: &Ctx) -> Result<usize> {
    {
        let mut st = ctx.hub.lock();
        st.shutting_down = true;
        st.freeze_enabled = false;
    }
    // A freeze already past its first check undoes itself at its second; the process exits
    // right after this, so it must get there first.
    while ctx.hub.lock().freezes_in_flight > 0 {
        thread::sleep(Duration::from_millis(5));
    }
    let rows = ctx.hub.lock().frozen.take_all();
    let resumed = resume_rows(ctx, &rows)?;
    Ok(resumed + resume_leftovers(&ctx.store)?)
}
