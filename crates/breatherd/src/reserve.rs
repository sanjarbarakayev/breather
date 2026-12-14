//! Reservations: Claude's hook waits for a slot and runs the command itself, so the daemon
//! ties the session's heavy job to the slot once the scanner sees it start.

use std::time::{Duration, Instant};

use breather_proto::{Job, Origin};

use crate::freeze::{Key, descendants};
use crate::hub::{admit_now, now_ms};
use crate::jobs::Shells;
use crate::log::RateLimitedLog;
use crate::runs::{store_done, take_entry};
use crate::server::Ctx;
use crate::state::State;

#[cfg(target_os = "macos")]
use crate::mac::signals::{signal_pids, started_ms};
#[cfg(target_os = "macos")]
use crate::mac::tree;

#[cfg(not(target_os = "macos"))]
mod sys {
    pub fn started_ms(_: i32) -> Option<i64> {
        None
    }
    pub fn signal_pids(_: &[(i32, i64)], _: i32) -> usize {
        0
    }
    pub fn tree() -> Vec<(i32, i32, i64)> {
        Vec::new()
    }
}
#[cfg(not(target_os = "macos"))]
use sys::{signal_pids, started_ms, tree};

/// How often a held slot checks that its job still lives.
const POLL: Duration = Duration::from_millis(500);

/// Gives each outside Claude job whose Bash call fills a reservation that reservation's queue
/// id, so it is counted as queue work and never frozen. Under the hub lock: memory only.
/// True when any attached.
pub fn attach(st: &mut State, jobs: Vec<Job>, shells: &Shells) -> (Vec<Job>, bool) {
    let mut any = false;
    let jobs = jobs
        .into_iter()
        .map(|job| {
            let open = job.queue_id.is_none()
                && job.origin == Origin::Claude
                && !st.frozen.holds(job.pid, job.started_ms);
            let shell = shells.get(&(job.pid, job.started_ms)).filter(|_| open);
            let id = job.session.as_deref().zip(shell).and_then(|(session, sh)| {
                st.queue
                    .attach(session, (sh.pid, sh.started_ms), sh.cwd.as_deref())
            });
            match id {
                Some(id) => {
                    any = true;
                    Job {
                        queue_id: Some(id),
                        ..job
                    }
                }
                None => job,
            }
        })
        .collect();
    (jobs, any)
}

/// The root and its live descendants, each checked by start time; empty once the root is gone.
fn subtree((pid, started): Key) -> Vec<Key> {
    if started_ms(pid) != Some(started) {
        return Vec::new();
    }
    std::iter::once((pid, started))
        .chain(descendants(&tree(), pid))
        .collect()
}

#[derive(Default)]
struct Stopping {
    term_at: Option<Instant>,
    pids: Vec<Key>,
    killed: bool,
}

impl Stopping {
    /// SIGTERM to the subtree, never `killpg`: Claude's shell may share the job's group.
    fn term(&mut self, root: Key) {
        self.pids = subtree(root);
        signal_pids(&self.pids, libc::SIGTERM);
        self.term_at = Some(Instant::now());
    }

    /// SIGKILL after the grace, also to children started after the TERM.
    fn kill_when_due(&mut self, root: Key, grace: Duration) {
        let due = self.term_at.is_some_and(|at| at.elapsed() >= grace);
        if !due || self.killed {
            return;
        }
        let late: Vec<Key> = subtree(root)
            .into_iter()
            .filter(|k| !self.pids.contains(k))
            .collect();
        self.pids.extend(late);
        signal_pids(&self.pids, libc::SIGKILL);
        self.killed = true;
    }

    /// Members that ignore the TERM still get the KILL after the root has gone.
    fn kill_pending(&self) -> bool {
        self.term_at.is_some() && !self.killed
    }
}

enum Next {
    Release,
    Lapsed,
    Wait,
    Watch { root: Key, stop: bool },
    Gone,
}

/// Keeps an admitted reservation until its Bash call's shell exits. Without a shell within
/// `attach_within` (a late permission answer, a denial) the memory is freed but the reservation
/// stays attachable until the call's Post hook, the user's stop or `reserve_cap`. `delivered`
/// false means the hook never saw its slot: it ran nothing, so the slot goes at once.
pub fn hold(ctx: &Ctx, id: u64, delivered: bool) {
    let mut log = RateLimitedLog::new();
    let since = Instant::now();
    let mut stopping = Stopping::default();
    let mut lapsed = false;
    loop {
        let next = {
            let mut st = ctx.hub.lock();
            if ctx.stopping() {
                return;
            }
            let (stop, ended_at) = st
                .runs
                .get(&id)
                .map_or((false, None), |m| (m.stop, m.ended_at));
            let grace_left = ended_at.map(|at| ctx.post_grace.saturating_sub(at.elapsed()));
            match (st.queue.entry(id).is_some(), st.queue.child(id)) {
                (false, _) => Next::Gone,
                (true, Some(root)) => Next::Watch { root, stop },
                (true, None) => {
                    let age = since.elapsed();
                    if !delivered
                        || stop
                        || grace_left == Some(Duration::ZERO)
                        || age >= ctx.reserve_cap
                    {
                        Next::Release
                    } else if !lapsed && age >= ctx.attach_within {
                        st.queue.lapse(id);
                        lapsed = true;
                        Next::Lapsed
                    } else {
                        let due = if lapsed {
                            ctx.reserve_cap
                        } else {
                            ctx.attach_within
                        };
                        // The scanner notifies when it attaches a shell, the Post hook when it ends one.
                        let wait = (due.saturating_sub(age)).min(POLL);
                        let wait = grace_left.map_or(wait, |g| wait.min(g));
                        drop(ctx.hub.changed.wait_timeout(st, wait));
                        Next::Wait
                    }
                }
            }
        };
        match next {
            Next::Gone => return,
            Next::Wait => continue,
            Next::Lapsed => admit_now(&ctx.hub, now_ms()),
            Next::Release => {
                take_entry(&mut ctx.hub.lock(), id, now_ms(), None, false, false);
                admit_now(&ctx.hub, now_ms());
                return;
            }
            Next::Watch { root, stop } => {
                let alive = started_ms(root.0) == Some(root.1);
                if stop && alive && stopping.term_at.is_none() {
                    stopping.term(root);
                }
                stopping.kill_when_due(root, ctx.stop_grace);
                if !alive && !stopping.kill_pending() {
                    let done = take_entry(
                        &mut ctx.hub.lock(),
                        id,
                        now_ms(),
                        None,
                        stopping.term_at.is_some(),
                        true,
                    );
                    store_done(ctx, done.and_then(|d| d.run), &mut log);
                    return;
                }
                let st = ctx.hub.lock();
                if !ctx.stopping() {
                    drop(ctx.hub.changed.wait_timeout(st, POLL));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::freeze::{FlagMemory, decide};
    use crate::jobs::Shell;
    use crate::queue::NewJob;
    use breather_proto::{AdmitReason, RunContext, Zone};

    const GIB: u64 = 1 << 30;

    fn new_job(session: &str, kind: &str, cwd: &str, cost: u64) -> NewJob {
        NewJob {
            kind: kind.into(),
            project: Some("breather".into()),
            command: format!("pnpm {kind}"),
            argv: vec!["pnpm".into(), kind.into()],
            cwd: cwd.into(),
            session: Some(session.into()),
            context: RunContext::Interactive,
            release: false,
            cost,
            max_wait_ms: None,
        }
    }

    fn reservation_in(st: &mut State, session: &str, cwd: &str, admitted_ms: i64) -> u64 {
        let id = st
            .queue
            .enqueue(admitted_ms - 10, new_job(session, "gate", cwd, GIB));
        st.queue.reserve(id, vec![cwd.into()]);
        st.queue.allow(id);
        let m = st.memory_now();
        assert_eq!(
            st.queue.admit(admitted_ms, &m),
            vec![(id, AdmitReason::Allowed)]
        );
        id
    }

    fn reservation(st: &mut State, session: &str, admitted_ms: i64) -> u64 {
        reservation_in(st, session, "/x", admitted_ms)
    }

    fn job(pid: i32, session: &str, kind: &str, started_ms: i64) -> Job {
        Job {
            pid,
            kind: kind.into(),
            project: Some("breather".into()),
            cwd: "/x".into(),
            argv: vec!["pnpm".into(), kind.into()],
            origin: Origin::Claude,
            started_ms,
            footprint: GIB,
            peak: GIB,
            queue_id: None,
            session: Some(session.into()),
            frozen: false,
            flagged: false,
        }
    }

    /// Each job is its own Bash call's shell, in the job's cwd.
    fn own_shells(jobs: &[Job]) -> Shells {
        jobs.iter()
            .map(|j| {
                let shell = Shell {
                    pid: j.pid,
                    started_ms: j.started_ms,
                    cwd: Some(j.cwd.clone()),
                };
                ((j.pid, j.started_ms), shell)
            })
            .collect()
    }

    fn attach_own(st: &mut State, jobs: Vec<Job>) -> (Vec<Job>, bool) {
        let shells = own_shells(&jobs);
        attach(st, jobs, &shells)
    }

    #[test]
    fn same_session_and_dir_attaches() {
        let mut st = State::new();
        let id = reservation(&mut st, "s1", 10_000);
        let (jobs, any) = attach_own(&mut st, vec![job(42, "s1", "gate", 10_500)]);
        assert!(any);
        assert_eq!(jobs[0].queue_id, Some(id));
        assert_eq!(st.queue.child(id), Some((42, 10_500)));
        assert_eq!(st.queue.roots().get(&42), Some(&(id, 10_500)));
    }

    #[test]
    fn other_session_origin_or_earlier_start_does_not_attach() {
        let mut st = State::new();
        let id = reservation(&mut st, "s1", 10_000);
        let jobs = vec![
            job(1, "s2", "gate", 10_500),
            job(3, "s1", "gate", 7_999),
            Job {
                origin: Origin::Terminal,
                ..job(4, "s1", "gate", 10_500)
            },
            Job {
                session: None,
                ..job(5, "s1", "gate", 10_500)
            },
        ];
        let (jobs, any) = attach_own(&mut st, jobs);
        assert!(!any);
        assert!(jobs.iter().all(|j| j.queue_id.is_none()));
        assert_eq!(st.queue.child(id), None);
        // No shell found, or one whose cwd is unknown: nothing to match on.
        let (jobs, any) = attach(&mut st, vec![job(7, "s1", "gate", 10_500)], &Shells::new());
        assert!(!any && jobs[0].queue_id.is_none());
        // Within the slack a slightly earlier start still counts, and kind does not matter.
        let (jobs, _) = attach_own(&mut st, vec![job(6, "s1", "test", 8_000)]);
        assert_eq!(jobs[0].queue_id, Some(id));
    }

    #[test]
    fn one_call_per_reservation_closest_first() {
        let mut st = State::new();
        let first = reservation(&mut st, "s1", 10_000);
        let second = reservation(&mut st, "s1", 20_000);
        let (jobs, _) = attach_own(
            &mut st,
            vec![job(1, "s1", "gate", 20_100), job(2, "s1", "gate", 20_200)],
        );
        assert_eq!(jobs[0].queue_id, Some(second));
        assert_eq!(jobs[1].queue_id, Some(first));
        let (jobs, any) = attach_own(&mut st, vec![job(3, "s1", "gate", 20_300)]);
        assert!(!any && jobs[0].queue_id.is_none());
    }

    #[test]
    fn every_heavy_step_of_one_bash_call_takes_its_reservation() {
        let mut st = State::new();
        let other = reservation(&mut st, "s1", 10_000);
        let id = reservation(&mut st, "s1", 10_001);
        let shell = Shell {
            pid: 9,
            started_ms: 10_100,
            cwd: Some("/x".into()),
        };
        let shells: Shells = [((1, 10_200), shell.clone()), ((2, 10_900), shell.clone())].into();
        let (jobs, _) = attach(&mut st, vec![job(1, "s1", "test", 10_200)], &shells);
        assert_eq!(jobs[0].queue_id, Some(id));
        assert_eq!(
            st.queue.child(id),
            Some((9, 10_100)),
            "the shell is the root"
        );
        // The next step, of another kind, joins the same reservation, not the free one.
        let (jobs, _) = attach(&mut st, vec![job(2, "s1", "gate", 10_900)], &shells);
        assert_eq!(jobs[0].queue_id, Some(id));
        assert_eq!(st.queue.child(other), None);
    }

    #[test]
    fn same_session_reservations_attach_by_dir() {
        let mut st = State::new();
        let a = reservation_in(&mut st, "s1", "/wt/a", 10_000);
        let b = reservation_in(&mut st, "s1", "/wt/b", 10_001);
        // Started in reverse order: b's call first.
        let jobs = vec![
            Job {
                cwd: "/wt/b".into(),
                ..job(2, "s1", "test", 10_100)
            },
            Job {
                cwd: "/wt/a".into(),
                ..job(1, "s1", "test", 10_200)
            },
        ];
        let (jobs, _) = attach_own(&mut st, jobs);
        assert_eq!(jobs[0].queue_id, Some(b));
        assert_eq!(jobs[1].queue_id, Some(a));
    }

    #[test]
    fn one_reservation_attaches_whatever_the_shell_dir() {
        let mut st = State::new();
        let id = reservation(&mut st, "s1", 10_000);
        let moved = Job {
            cwd: "/somewhere/else".into(),
            ..job(1, "s1", "test", 10_500)
        };
        let (jobs, any) = attach_own(&mut st, vec![moved]);
        assert!(any);
        assert_eq!(jobs[0].queue_id, Some(id));
    }

    #[test]
    fn several_reservations_narrow_by_dir_then_take_the_closest() {
        let mut st = State::new();
        let a1 = reservation_in(&mut st, "s1", "/wt/a", 10_000);
        let b = reservation_in(&mut st, "s1", "/wt/b", 20_000);
        let a2 = reservation_in(&mut st, "s1", "/wt/a", 30_000);
        let in_a = Job {
            cwd: "/wt/a".into(),
            ..job(1, "s1", "test", 30_100)
        };
        let (jobs, _) = attach_own(&mut st, vec![in_a]);
        assert_eq!(jobs[0].queue_id, Some(a2), "same dir, admitted last");
        // A dynamic cd leaves no dir that matches: all remaining candidates, the closest wins.
        let moved = Job {
            cwd: "/dynamic".into(),
            ..job(2, "s1", "test", 30_200)
        };
        let (jobs, _) = attach_own(&mut st, vec![moved]);
        assert_eq!(jobs[0].queue_id, Some(b));
        let in_a = Job {
            cwd: "/wt/a".into(),
            ..job(3, "s1", "test", 30_300)
        };
        let (jobs, _) = attach_own(&mut st, vec![in_a]);
        assert_eq!(jobs[0].queue_id, Some(a1));
    }

    #[test]
    fn stale_lapsed_reservation_does_not_take_a_fresher_calls_shell() {
        let mut st = State::new();
        let stale = reservation(&mut st, "s1", 10_000);
        st.queue.lapse(stale);
        let fresh = reservation(&mut st, "s1", 50_000);
        let (jobs, _) = attach_own(&mut st, vec![job(1, "s1", "gate", 50_100)]);
        assert_eq!(jobs[0].queue_id, Some(fresh));
        assert_eq!(st.queue.child(stale), None);
    }

    #[test]
    fn lapsed_reservation_frees_memory_but_still_attaches() {
        let mut st = State::new();
        st.ring.push(breather_proto::Sample {
            ts_ms: 10_000,
            mem_total: 32 * GIB,
            mem_used: 16 * GIB,
            mem_available: 16 * GIB,
            mem_compressed: 0,
            swap_used: 0,
            pressure: breather_proto::Pressure::Normal,
            cpu_p: 0.0,
            cpu_e: 0.0,
            load1: 0.0,
            disk_free: 100,
            swapin_rate: None,
            decompression_rate: None,
            swapin_avg: None,
            zone_reasons: Vec::new(),
            zone: Zone::Green,
        });
        let id = reservation(&mut st, "s1", 10_000);
        let waiting = st
            .queue
            .enqueue(10_001, new_job("s2", "build", "/y", 1_000 * GIB));
        let m = st.memory_now();
        assert!(st.queue.admit(10_002, &m).is_empty(), "held memory blocks");
        st.queue.lapse(id);
        assert!(st.queue.view(10_003, &|_, _| None).running.is_empty());
        // Nothing holds memory now, so the huge job is let in as the only one.
        let m = st.memory_now();
        assert_eq!(
            st.queue.admit(10_003, &m),
            vec![(waiting, AdmitReason::NotStarved)]
        );
        let (jobs, _) = attach_own(&mut st, vec![job(42, "s1", "gate", 60_000)]);
        assert_eq!(jobs[0].queue_id, Some(id));
        assert_eq!(st.queue.view(60_001, &|_, _| None).running.len(), 2);
    }

    #[test]
    fn waiting_reservation_does_not_attach() {
        let mut st = State::new();
        let id = st.queue.enqueue(0, new_job("s1", "gate", "/x", GIB));
        st.queue.reserve(id, vec!["/x".into()]);
        let (jobs, any) = attach_own(&mut st, vec![job(1, "s1", "gate", 5)]);
        assert!(!any && jobs[0].queue_id.is_none());
    }

    fn cwdless_shells(jobs: &[Job]) -> Shells {
        jobs.iter()
            .map(|j| {
                let shell = Shell {
                    pid: j.pid,
                    started_ms: j.started_ms,
                    cwd: None,
                };
                ((j.pid, j.started_ms), shell)
            })
            .collect()
    }

    #[test]
    fn unknown_shell_cwd_still_attaches_a_single_reservation() {
        let mut st = State::new();
        let id = reservation(&mut st, "s1", 10_000);
        let jobs = vec![job(42, "s1", "gate", 50_500)];
        let (jobs, any) = attach(&mut st, jobs.clone(), &cwdless_shells(&jobs));
        assert!(any);
        assert_eq!(jobs[0].queue_id, Some(id));
        let actions = decide(
            &jobs,
            Zone::Red,
            Some(1_000),
            &Default::default(),
            &Default::default(),
            true,
            51_000,
            &mut FlagMemory::new(),
            &|_| Vec::new(),
        );
        assert!(actions.is_empty(), "{}", actions.len());
    }

    #[test]
    fn unknown_shell_cwd_does_not_guess_between_reservations() {
        let mut st = State::new();
        reservation_in(&mut st, "s1", "/a", 10_000);
        reservation_in(&mut st, "s1", "/b", 10_001);
        let jobs = vec![job(42, "s1", "gate", 10_500)];
        let (jobs, any) = attach(&mut st, jobs.clone(), &cwdless_shells(&jobs));
        assert!(!any && jobs[0].queue_id.is_none());
    }

    #[test]
    fn attached_job_is_never_frozen() {
        let mut st = State::new();
        let id = reservation(&mut st, "s1", 10_000);
        // Lapsed first: a late permission answer still makes it queue work.
        st.queue.lapse(id);
        let (jobs, _) = attach_own(&mut st, vec![job(42, "s1", "gate", 50_500)]);
        assert_eq!(jobs[0].queue_id, Some(id));
        let actions = decide(
            &jobs,
            Zone::Red,
            Some(1_000),
            &Default::default(),
            &Default::default(),
            true,
            51_000,
            &mut FlagMemory::new(),
            &|_| Vec::new(),
        );
        assert!(actions.is_empty(), "{}", actions.len());
        // The same job unattached would be frozen: the test above is not vacuous.
        let loose = decide(
            &[job(42, "s1", "gate", 50_500)],
            Zone::Red,
            Some(1_000),
            &Default::default(),
            &Default::default(),
            true,
            51_000,
            &mut FlagMemory::new(),
            &|_| Vec::new(),
        );
        assert_eq!(loose.len(), 1);
    }
}
