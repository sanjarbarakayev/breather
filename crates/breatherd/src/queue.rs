use std::collections::HashMap;

use breather_proto::{AdmitReason, Preview, QueueEntry, QueueView, RunContext, Stall};

use crate::admission::{Lane, MemoryNow, RAMP_WINDOW_MS, admit_head};

const COMMAND_MAX_CHARS: usize = 120;
/// Process start times and admission times are read from different clocks; allow this much skew.
pub const ATTACH_SLACK_MS: i64 = 2_000;

/// p50 duration in ms of past runs of a kind and project, when known.
pub type Typical<'a> = &'a dyn Fn(&str, Option<&str>) -> Option<u64>;

pub struct NewJob {
    pub kind: String,
    pub project: Option<String>,
    /// Already redacted; cut to 120 characters on enqueue.
    pub command: String,
    pub argv: Vec<String>,
    pub cwd: String,
    pub session: Option<String>,
    pub context: RunContext,
    pub release: bool,
    pub cost: u64,
    /// From the client's `--max-wait`; `None` waits for a slot however long it takes.
    pub max_wait_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub position: u32,
    pub ahead: Option<QueueEntry>,
    pub eta_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FinishedEntry {
    pub entry: QueueEntry,
    pub argv: Vec<String>,
    pub cwd: String,
    pub child: Option<(i32, i64)>,
    /// Time spent in stalls that ended; an open stall is added by the caller.
    pub stalled_ms: u64,
}

struct Slot {
    entry: QueueEntry,
    lane: Lane,
    argv: Vec<String>,
    cwd: String,
    max_wait_ms: Option<u64>,
    allow: bool,
    child: Option<(i32, i64)>,
    /// Held for a Claude session's Bash call that the scanner attaches once it starts.
    reserve: bool,
    /// Canonical directories the reserved call's shell may be in when it runs its heavy step.
    dirs: Vec<String>,
    /// A reservation nothing took in time: still attachable, but its memory is no longer held.
    lapsed: bool,
    /// The pid of the client that enqueued it (`breather run`).
    client_pid: Option<i32>,
    stalled_ms: u64,
}

impl Slot {
    fn admitted(&self) -> bool {
        self.entry.started_ms.is_some()
    }

    /// Admitted and holding memory.
    fn running(&self) -> bool {
        self.admitted() && !self.lapsed
    }

    /// Running and not stalled: a stalled job gives its slot back to admission.
    fn holds_slot(&self) -> bool {
        self.running() && self.entry.stalled.is_none()
    }

    fn order_key(&self) -> (Lane, i64, u64) {
        (self.lane, self.entry.enqueued_ms, self.entry.id)
    }

    fn admit(&mut self, now_ms: i64, reason: AdmitReason) {
        self.entry.started_ms = Some(now_ms);
        self.entry.admitted = Some(reason);
    }

    fn waited_out(&self, now_ms: i64) -> bool {
        let waited = u64::try_from(now_ms - self.entry.enqueued_ms).unwrap_or(0);
        self.max_wait_ms.is_some_and(|max| waited >= max)
    }

    /// Time left by the typical run, floored at 0; `None` when the kind has no history.
    fn remaining(&self, now_ms: i64, typical: Typical) -> Option<u64> {
        let e = &self.entry;
        let elapsed = u64::try_from(now_ms - e.started_ms.unwrap_or(now_ms)).unwrap_or(0);
        typical(&e.kind, e.project.as_deref()).map(|t| t.saturating_sub(elapsed))
    }
}

#[derive(Default)]
pub struct Queue {
    next_id: u64,
    slots: Vec<Slot>,
}

impl Queue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enqueue(&mut self, now_ms: i64, job: NewJob) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let lane = Lane::of(job.context, job.release);
        self.slots.push(Slot {
            entry: QueueEntry {
                id,
                kind: job.kind,
                project: job.project,
                command: job.command.chars().take(COMMAND_MAX_CHARS).collect(),
                session: job.session,
                context: job.context,
                enqueued_ms: now_ms,
                started_ms: None,
                cost: job.cost,
                footprint: 0,
                peak: 0,
                position: None,
                eta_ms: None,
                admitted: None,
                stalled: None,
            },
            lane,
            argv: job.argv,
            cwd: job.cwd,
            max_wait_ms: job.max_wait_ms,
            allow: false,
            child: None,
            reserve: false,
            dirs: Vec::new(),
            lapsed: false,
            client_pid: None,
            stalled_ms: 0,
        });
        id
    }

    pub fn set_client(&mut self, id: u64, pid: i32) {
        if let Some(s) = self.slot_mut(id) {
            s.client_pid = Some(pid);
        }
    }

    /// The entry a client process enqueued.
    pub fn by_client(&self, pid: i32) -> Option<u64> {
        self.slots
            .iter()
            .find(|s| s.client_pid == Some(pid))
            .map(|s| s.entry.id)
    }

    /// Marks an entry as a reservation: no client reports its child, the scanner attaches one.
    pub fn reserve(&mut self, id: u64, dirs: Vec<String>) {
        if let Some(s) = self.slot_mut(id) {
            s.reserve = true;
            s.dirs = dirs;
        }
    }

    pub fn is_reserve(&self, id: u64) -> bool {
        self.slots.iter().any(|s| s.entry.id == id && s.reserve)
    }

    /// Frees a reservation's memory for admission; it stays attachable until it ends.
    pub fn lapse(&mut self, id: u64) {
        if let Some(s) = self.slot_mut(id).filter(|s| s.reserve && s.child.is_none()) {
            s.lapsed = true;
        }
    }

    /// Ties a Bash call's shell to a reservation: the one it already has, else one of the
    /// session's unattached reservations admitted no later than `ATTACH_SLACK_MS` after the
    /// shell started. A single candidate is taken whatever the shell's cwd, or none (a `cd "$DIR"`
    /// the hook could not follow); with several, those whose dirs hold the cwd come first and the
    /// one admitted closest before the shell started wins. Several and no cwd: none, not a guess.
    pub fn attach(&mut self, session: &str, shell: (i32, i64), cwd: Option<&str>) -> Option<u64> {
        if let Some(s) = self
            .slots
            .iter()
            .find(|s| s.reserve && s.child == Some(shell))
        {
            return Some(s.entry.id);
        }
        let candidates: Vec<&Slot> = self
            .slots
            .iter()
            .filter(|s| {
                s.reserve
                    && s.child.is_none()
                    && s.entry.session.as_deref() == Some(session)
                    && s.entry
                        .started_ms
                        .is_some_and(|admitted| shell.1 >= admitted - ATTACH_SLACK_MS)
            })
            .collect();
        let in_dir: Vec<&Slot> = candidates
            .iter()
            .copied()
            .filter(|s| cwd.is_some_and(|cwd| s.dirs.iter().any(|d| d == cwd)))
            .collect();
        // Without a cwd several candidates cannot be told apart: attach none rather than guess.
        let pool = if candidates.len() > 1 && cwd.is_none() {
            Vec::new()
        } else if candidates.len() > 1 && !in_dir.is_empty() {
            in_dir
        } else {
            candidates
        };
        let id = pool
            .into_iter()
            .max_by_key(|s| (s.entry.started_ms, s.entry.id))?
            .entry
            .id;
        let slot = self.slot_mut(id)?;
        slot.child = Some(shell);
        slot.lapsed = false;
        Some(id)
    }

    /// The user's Allow: the waiting entry starts on the next `admit`, whatever the zone.
    pub fn allow(&mut self, id: u64) -> bool {
        match self.slot_mut(id) {
            Some(s) if !s.admitted() => {
                s.allow = true;
                true
            }
            _ => false,
        }
    }

    /// Removes a waiting entry. A running one is stopped by signal, not here.
    pub fn cancel(&mut self, id: u64) -> Option<QueueEntry> {
        let i = self
            .slots
            .iter()
            .position(|s| s.entry.id == id && !s.admitted())?;
        Some(self.slots.remove(i).entry)
    }

    pub fn admit(&mut self, now_ms: i64, m: &MemoryNow) -> Vec<(u64, AdmitReason)> {
        let mut out = Vec::new();
        for id in self.waiting_ids() {
            let Some(slot) = self.slot_mut(id) else {
                continue;
            };
            let reason = if slot.allow {
                AdmitReason::Allowed
            } else if slot.waited_out(now_ms) {
                AdmitReason::Timeout
            } else {
                continue;
            };
            slot.admit(now_ms, reason);
            out.push((id, reason));
        }

        let mut ramp = self.ramp(now_ms);
        for id in self.waiting_ids() {
            // Entries admitted above are running, so this also covers "admitted this round".
            let nothing_running = !self.slots.iter().any(Slot::holds_slot);
            let Some(slot) = self.slot_mut(id) else {
                continue;
            };
            let Some(reason) = admit_head(slot.entry.cost, m, ramp, nothing_running) else {
                break;
            };
            slot.admit(now_ms, reason);
            ramp = ramp.saturating_add(slot.entry.cost);
            out.push((id, reason));
        }
        out
    }

    pub fn started(&mut self, id: u64, child_pid: i32, child_started_ms: i64) -> bool {
        match self.slot_mut(id) {
            Some(s) if s.running() && s.child.is_none() => {
                s.child = Some((child_pid, child_started_ms));
                true
            }
            _ => false,
        }
    }

    pub fn observe(&mut self, id: u64, footprint: u64) {
        if let Some(s) = self.slot_mut(id).filter(|s| s.running()) {
            s.entry.footprint = footprint;
            s.entry.peak = s.entry.peak.max(footprint);
        }
    }

    /// Flags or clears an admitted entry's stall; true when it changed.
    pub fn set_stall(&mut self, id: u64, stall: Option<Stall>) -> bool {
        match self.slot_mut(id).filter(|s| s.admitted()) {
            Some(s) if s.entry.stalled != stall => {
                s.entry.stalled = stall;
                true
            }
            _ => false,
        }
    }

    pub fn add_stalled_ms(&mut self, id: u64, ms: u64) {
        if let Some(s) = self.slot_mut(id) {
            s.stalled_ms = s.stalled_ms.saturating_add(ms);
        }
    }

    /// Removes any entry. A waiting one comes back with `started_ms: None` and
    /// must not be recorded in run history: it never ran.
    pub fn finish(&mut self, id: u64) -> Option<FinishedEntry> {
        let i = self.slots.iter().position(|s| s.entry.id == id)?;
        let s = self.slots.remove(i);
        Some(FinishedEntry {
            entry: s.entry,
            argv: s.argv,
            cwd: s.cwd,
            child: s.child,
            stalled_ms: s.stalled_ms,
        })
    }

    /// Child pid and start time of every started entry, to tie scanned processes to their queue id.
    pub fn roots(&self) -> HashMap<i32, (u64, i64)> {
        self.slots
            .iter()
            .filter_map(|s| s.child.map(|(pid, started)| (pid, (s.entry.id, started))))
            .collect()
    }

    pub fn entry(&self, id: u64) -> Option<&QueueEntry> {
        self.slots
            .iter()
            .find(|s| s.entry.id == id)
            .map(|s| &s.entry)
    }

    pub fn child(&self, id: u64) -> Option<(i32, i64)> {
        self.slots
            .iter()
            .find(|s| s.entry.id == id)
            .and_then(|s| s.child)
    }

    /// Where a waiting entry stands, with the same `ahead` and ETA rules as `preview`.
    pub fn placement(&self, id: u64, now_ms: i64, typical: Typical) -> Option<Placement> {
        let waiting = self.waiting();
        let at = waiting.iter().position(|s| s.entry.id == id)?;
        let etas = self.etas(now_ms, waiting.iter().map(|s| &s.entry), typical);
        let ahead = match at.checked_sub(1) {
            Some(before) => Some(placed(&waiting[before].entry, before, etas[before])),
            None => self.first_to_finish(now_ms, typical),
        };
        Some(Placement {
            position: at as u32 + 1,
            ahead,
            eta_ms: etas[at],
        })
    }

    pub fn view(&self, now_ms: i64, typical: Typical) -> QueueView {
        let mut running: Vec<&Slot> = self.slots.iter().filter(|s| s.running()).collect();
        running.sort_by_key(|s| (s.entry.started_ms, s.entry.id));
        let waiting = self.waiting();
        let etas = self.etas(now_ms, waiting.iter().map(|s| &s.entry), typical);
        // `etas` has one more value than `waiting`; zip drops it.
        QueueView {
            running: running.into_iter().map(|s| s.entry.clone()).collect(),
            waiting: waiting
                .iter()
                .zip(etas)
                .enumerate()
                .map(|(i, (s, eta))| placed(&s.entry, i, eta))
                .collect(),
        }
    }

    pub fn preview(&self, now_ms: i64, job: &NewJob, m: &MemoryNow, typical: Typical) -> Preview {
        let lane = Lane::of(job.context, job.release);
        // A job enqueued now goes after every waiting entry of its own lane or an earlier one.
        let ahead: Vec<&Slot> = self
            .waiting()
            .into_iter()
            .filter(|s| s.lane <= lane)
            .collect();
        let preview = |position: u32, ahead: Option<QueueEntry>, eta_ms: Option<u64>| Preview {
            kind: job.kind.clone(),
            project: job.project.clone(),
            cost: job.cost,
            position,
            ahead,
            eta_ms,
        };
        let nothing_running = !self.slots.iter().any(Slot::holds_slot);
        if ahead.is_empty() && admit_head(job.cost, m, self.ramp(now_ms), nothing_running).is_some()
        {
            return preview(0, None, Some(0));
        }
        let etas = self.etas(now_ms, ahead.iter().map(|s| &s.entry), typical);
        let ahead_entry = match ahead.last() {
            Some(s) => Some(placed(&s.entry, ahead.len() - 1, etas[ahead.len() - 1])),
            None => self.first_to_finish(now_ms, typical),
        };
        preview(ahead.len() as u32 + 1, ahead_entry, etas[ahead.len()])
    }

    fn slot_mut(&mut self, id: u64) -> Option<&mut Slot> {
        self.slots.iter_mut().find(|s| s.entry.id == id)
    }

    fn waiting(&self) -> Vec<&Slot> {
        let mut waiting: Vec<&Slot> = self.slots.iter().filter(|s| !s.admitted()).collect();
        waiting.sort_by_key(|s| s.order_key());
        waiting
    }

    fn waiting_ids(&self) -> Vec<u64> {
        self.waiting().iter().map(|s| s.entry.id).collect()
    }

    /// Cost not yet claimed by entries admitted within the ramp window.
    fn ramp(&self, now_ms: i64) -> u64 {
        self.slots
            .iter()
            // A stalled job's real footprint is already inside measured available memory.
            .filter(|s| {
                s.holds_slot()
                    && s.entry
                        .started_ms
                        .is_some_and(|t| now_ms - t < RAMP_WINDOW_MS)
            })
            .map(|s| s.entry.cost.saturating_sub(s.entry.footprint))
            .fold(0, u64::saturating_add)
    }

    /// ETA of each entry in `order`, then of one placed after them all: the first
    /// waits for the earliest running finish, each later one also for the typical
    /// run of the entry before it.
    fn etas<'a>(
        &self,
        now_ms: i64,
        order: impl Iterator<Item = &'a QueueEntry>,
        typical: Typical,
    ) -> Vec<Option<u64>> {
        let first = self
            .slots
            .iter()
            .filter(|s| s.running())
            .map(|s| s.remaining(now_ms, typical))
            .try_fold(None, |min: Option<u64>, r| {
                r.map(|r| Some(min.map_or(r, |m| m.min(r))))
            })
            .map(|min| min.unwrap_or(0));
        let mut eta = first;
        let mut out = Vec::new();
        for e in order {
            out.push(eta);
            eta = eta
                .zip(typical(&e.kind, e.project.as_deref()))
                .map(|(a, t)| a.saturating_add(t));
        }
        out.push(eta);
        out
    }

    /// The running entry expected to end first; entries with no history sort last.
    fn first_to_finish(&self, now_ms: i64, typical: Typical) -> Option<QueueEntry> {
        self.slots
            .iter()
            .filter(|s| s.running())
            .min_by_key(|s| {
                let left = s.remaining(now_ms, typical);
                (left.is_none(), left, s.entry.started_ms, s.entry.id)
            })
            .map(|s| s.entry.clone())
    }
}

fn placed(entry: &QueueEntry, index: usize, eta_ms: Option<u64>) -> QueueEntry {
    QueueEntry {
        position: Some(index as u32 + 1),
        eta_ms,
        ..entry.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::Tracker;
    use breather_proto::{Job, Origin, Zone};
    use breather_rules::{FOREGROUND_MAX_WAIT_MS, INTERACTIVE_MAX_WAIT_MS};

    const GIB: u64 = 1 << 30;

    fn job(kind: &str, context: RunContext, cost: u64) -> NewJob {
        NewJob {
            kind: kind.into(),
            project: Some("breather".into()),
            command: format!("pnpm {kind}"),
            argv: vec!["pnpm".into(), kind.into()],
            cwd: "/x".into(),
            session: None,
            context,
            release: false,
            cost,
            max_wait_ms: None,
        }
    }

    fn mem(zone: Zone, available: u64, heavy_running: bool) -> MemoryNow {
        MemoryNow {
            zone,
            available,
            heavy_running,
        }
    }

    fn one(cost: u64) -> (Queue, u64) {
        let mut q = Queue::new();
        let id = q.enqueue(0, job("test", RunContext::Interactive, cost));
        (q, id)
    }

    fn no_history(_: &str, _: Option<&str>) -> Option<u64> {
        None
    }

    #[test]
    fn fits_in_green() {
        let (mut q, id) = one(3 * GIB);
        let m = mem(Zone::Green, 8 * GIB, false);
        assert_eq!(q.admit(0, &m), vec![(id, AdmitReason::Fits)]);
    }

    #[test]
    fn waits_when_reserve_not_met() {
        let (mut q, _) = one(3 * GIB);
        assert_eq!(q.admit(0, &mem(Zone::Green, 5 * GIB, true)), vec![]);
    }

    #[test]
    fn yellow_doubles_reserve() {
        let (mut q, id) = one(2 * GIB);
        let m = mem(Zone::Yellow, 8 * GIB, false);
        assert_eq!(q.admit(0, &m), vec![(id, AdmitReason::Fits)]);
        let (mut q, _) = one(2 * GIB + 1);
        assert_eq!(q.admit(0, &mem(Zone::Yellow, 8 * GIB, true)), vec![]);
    }

    #[test]
    fn red_admits_nothing_even_when_idle() {
        let (mut q, _) = one(GIB);
        assert_eq!(q.admit(0, &mem(Zone::Red, 12 * GIB, false)), vec![]);
    }

    #[test]
    fn never_starved() {
        let (mut q, id) = one(3 * GIB);
        let idle = mem(Zone::Green, 2 * GIB, false);
        assert_eq!(q.admit(0, &idle), vec![(id, AdmitReason::NotStarved)]);
        let (mut q, _) = one(3 * GIB);
        assert_eq!(q.admit(0, &mem(Zone::Green, 2 * GIB, true)), vec![]);
    }

    #[test]
    fn not_starved_starts_only_one() {
        let mut q = Queue::new();
        let a = q.enqueue(0, job("test", RunContext::Interactive, 3 * GIB));
        q.enqueue(1, job("test", RunContext::Interactive, 3 * GIB));
        let idle = mem(Zone::Green, 2 * GIB, false);
        assert_eq!(q.admit(2, &idle), vec![(a, AdmitReason::NotStarved)]);
        // The first is now a running queue entry, even before the scanner sees it.
        assert_eq!(q.admit(3, &idle), vec![]);
    }

    #[test]
    fn job_missed_for_one_scan_still_blocks_starvation() {
        let scanned = Job {
            pid: 7,
            kind: "build".into(),
            project: Some("breather".into()),
            cwd: "/x".into(),
            argv: vec!["next".into(), "build".into()],
            origin: Origin::Terminal,
            started_ms: 100,
            footprint: 3 * GIB,
            peak: 0,
            queue_id: None,
            session: None,
            frozen: false,
            flagged: false,
        };
        let mut t = Tracker::new();
        t.update(1, &[scanned]);
        let (jobs, _) = t.update(2, &[]);
        assert!(jobs.is_empty());
        let (mut q, _) = one(3 * GIB);
        let m = mem(Zone::Green, 2 * GIB, t.any_live());
        assert_eq!(q.admit(2, &m), vec![]);
    }

    #[test]
    fn fifo_no_backfill() {
        let mut q = Queue::new();
        q.enqueue(0, job("build", RunContext::Interactive, 6 * GIB));
        q.enqueue(1, job("tsc", RunContext::Interactive, GIB));
        assert_eq!(q.admit(2, &mem(Zone::Green, 8 * GIB, true)), vec![]);
    }

    #[test]
    fn release_and_foreground_jump() {
        let mut q = Queue::new();
        let a = q.enqueue(0, job("test", RunContext::Interactive, GIB));
        let b = q.enqueue(1, job("test", RunContext::Subagent, GIB));
        let c = q.enqueue(
            2,
            NewJob {
                release: true,
                ..job("release", RunContext::Interactive, GIB)
            },
        );
        let v = q.view(3, &no_history);
        let ids: Vec<u64> = v.waiting.iter().map(|e| e.id).collect();
        let positions: Vec<Option<u32>> = v.waiting.iter().map(|e| e.position).collect();
        assert_eq!(ids, vec![c, b, a]);
        assert_eq!(positions, vec![Some(1), Some(2), Some(3)]);
        assert!(v.running.is_empty());
    }

    #[test]
    fn allow_ignores_zone() {
        let (mut q, id) = one(GIB);
        assert!(!q.allow(id + 1));
        assert!(q.allow(id));
        let red = mem(Zone::Red, 0, true);
        assert_eq!(q.admit(0, &red), vec![(id, AdmitReason::Allowed)]);
        assert!(!q.allow(id), "a running entry cannot be allowed again");
    }

    #[test]
    fn max_wait_starts_anyway() {
        assert_eq!(FOREGROUND_MAX_WAIT_MS, 480_000);
        assert_eq!(INTERACTIVE_MAX_WAIT_MS, 1_200_000);
        let red = mem(Zone::Red, 0, true);
        for (context, max) in [
            (RunContext::Subagent, 480_000),
            (RunContext::Interactive, 1_200_000),
        ] {
            let mut q = Queue::new();
            let enqueued = 1_000;
            let id = q.enqueue(
                enqueued,
                NewJob {
                    max_wait_ms: Some(max),
                    ..job("test", context, GIB)
                },
            );
            let max = max as i64;
            assert_eq!(q.admit(enqueued + max - 1, &red), vec![]);
            assert_eq!(
                q.admit(enqueued + max, &red),
                vec![(id, AdmitReason::Timeout)]
            );
        }
    }

    #[test]
    fn no_max_wait_waits_forever() {
        let (mut q, _) = one(GIB);
        assert_eq!(q.admit(i64::MAX / 2, &mem(Zone::Red, 0, true)), vec![]);
    }

    #[test]
    fn allowed_and_timed_out_entries_skip_the_head() {
        let mut q = Queue::new();
        q.enqueue(0, job("build", RunContext::Interactive, 6 * GIB));
        let b = q.enqueue(1, job("test", RunContext::Interactive, GIB));
        let c = q.enqueue(
            2,
            NewJob {
                max_wait_ms: Some(10),
                ..job("tsc", RunContext::Interactive, GIB)
            },
        );
        q.allow(b);
        let m = mem(Zone::Green, 8 * GIB, true);
        assert_eq!(
            q.admit(12, &m),
            vec![(b, AdmitReason::Allowed), (c, AdmitReason::Timeout)]
        );
    }

    #[test]
    fn ramp_reserve() {
        let mut q = Queue::new();
        let ids: Vec<u64> = (0..3)
            .map(|i| q.enqueue(i, job("test", RunContext::Interactive, 3 * GIB)))
            .collect();
        let admitted = 10;
        let m = mem(Zone::Green, 10 * GIB, true);
        assert_eq!(
            q.admit(admitted, &m),
            vec![(ids[0], AdmitReason::Fits), (ids[1], AdmitReason::Fits)]
        );
        // Unclaimed cost of both still counts: 10 - 6 = 4 GiB free.
        assert_eq!(q.admit(admitted + 1, &m), vec![]);
        q.observe(ids[0], 3 * GIB);
        q.observe(ids[1], 3 * GIB);
        assert_eq!(
            q.admit(admitted + 2, &mem(Zone::Green, 4 * GIB, true)),
            vec![]
        );
        // Still inside the window, but both have claimed their cost: no ramp left.
        assert_eq!(
            q.admit(admitted + 3, &mem(Zone::Green, 7 * GIB, true)),
            vec![(ids[2], AdmitReason::Fits)]
        );
    }

    #[test]
    fn allowed_and_timed_out_costs_count_in_ramp() {
        let m = mem(Zone::Green, 8 * GIB, true);
        for allow in [true, false] {
            let mut q = Queue::new();
            let a = q.enqueue(
                0,
                NewJob {
                    max_wait_ms: (!allow).then_some(10),
                    ..job("test", RunContext::Interactive, 3 * GIB)
                },
            );
            q.enqueue(1, job("test", RunContext::Interactive, 3 * GIB));
            if allow {
                q.allow(a);
            }
            let reason = if allow {
                AdmitReason::Allowed
            } else {
                AdmitReason::Timeout
            };
            // Without the first job's ramp the second would fit: 3 + 3 <= 8.
            assert_eq!(q.admit(10, &m), vec![(a, reason)]);
        }
    }

    #[test]
    fn finish_of_a_waiting_entry() {
        let (mut q, id) = one(GIB);
        let done = q.finish(id).expect("waiting entry");
        assert_eq!(done.entry.id, id);
        assert_eq!(done.entry.started_ms, None);
        assert_eq!(done.entry.admitted, None);
        assert_eq!(done.entry.peak, 0);
        assert_eq!(done.child, None);
        assert!(q.view(0, &no_history).waiting.is_empty());
    }

    #[test]
    fn ramp_window_expires() {
        let mut q = Queue::new();
        let a = q.enqueue(0, job("test", RunContext::Interactive, 3 * GIB));
        let b = q.enqueue(1, job("test", RunContext::Interactive, 3 * GIB));
        let m = mem(Zone::Green, 7 * GIB, true);
        assert_eq!(q.admit(0, &m), vec![(a, AdmitReason::Fits)]);
        assert_eq!(q.admit(RAMP_WINDOW_MS - 1, &m), vec![]);
        assert_eq!(q.admit(RAMP_WINDOW_MS, &m), vec![(b, AdmitReason::Fits)]);
    }

    fn typical(kind: &str, _: Option<&str>) -> Option<u64> {
        match kind {
            "gate" => Some(600_000),
            "test" => Some(120_000),
            _ => None,
        }
    }

    #[test]
    fn eta() {
        let mut q = Queue::new();
        let gate = q.enqueue(0, job("gate", RunContext::Interactive, GIB));
        assert_eq!(q.admit(0, &mem(Zone::Green, 64 * GIB, false)).len(), 1);
        q.enqueue(1, job("test", RunContext::Interactive, 64 * GIB));
        q.enqueue(2, job("gate", RunContext::Interactive, GIB));
        let v = q.view(240_000, &typical);
        assert_eq!(v.running.len(), 1);
        assert_eq!(v.running[0].id, gate);
        let etas: Vec<Option<u64>> = v.waiting.iter().map(|e| e.eta_ms).collect();
        assert_eq!(etas, vec![Some(360_000), Some(480_000)]);

        q.enqueue(3, job("lint", RunContext::Interactive, GIB));
        q.enqueue(4, job("test", RunContext::Interactive, GIB));
        q.enqueue(5, job("gate", RunContext::Interactive, GIB));
        let etas: Vec<Option<u64>> = q
            .view(240_000, &typical)
            .waiting
            .iter()
            .map(|e| e.eta_ms)
            .collect();
        assert_eq!(
            etas,
            vec![Some(360_000), Some(480_000), Some(1_080_000), None, None]
        );
    }

    #[test]
    fn eta_floors_and_needs_every_running_typical() {
        let mut q = Queue::new();
        q.enqueue(0, job("test", RunContext::Interactive, GIB));
        q.admit(0, &mem(Zone::Green, 64 * GIB, false));
        q.enqueue(1, job("gate", RunContext::Interactive, 64 * GIB));
        let late = q.view(500_000, &typical);
        assert_eq!(late.waiting[0].eta_ms, Some(0));

        q.enqueue(2, job("lint", RunContext::Subagent, GIB));
        q.admit(3, &mem(Zone::Green, 64 * GIB, true));
        let v = q.view(10, &typical);
        assert_eq!(v.running.len(), 2);
        assert_eq!(v.waiting[0].eta_ms, None);
    }

    #[test]
    fn eta_is_zero_with_nothing_running() {
        let (q, _) = one(GIB);
        assert_eq!(q.view(5, &typical).waiting[0].eta_ms, Some(0));
    }

    #[test]
    fn preview_position() {
        let mut q = Queue::new();
        q.enqueue(0, job("test", RunContext::Interactive, GIB));
        let second = q.enqueue(1, job("gate", RunContext::Interactive, GIB));
        let full = mem(Zone::Green, 2 * GIB, true);

        let sub = q.preview(2, &job("test", RunContext::Subagent, GIB), &full, &typical);
        assert_eq!(sub.position, 1);
        assert_eq!(sub.ahead, None);
        assert_eq!(sub.eta_ms, Some(0));

        let inter = q.preview(
            2,
            &job("tsc", RunContext::Interactive, GIB),
            &full,
            &typical,
        );
        assert_eq!(inter.position, 3);
        assert_eq!(inter.kind, "tsc");
        let ahead = inter.ahead.expect("the entry right ahead");
        assert_eq!(ahead.id, second);
        assert_eq!(ahead.position, Some(2));
        assert_eq!(ahead.eta_ms, Some(120_000));
        assert_eq!(inter.eta_ms, Some(720_000));

        let empty = Queue::new();
        let room = mem(Zone::Green, 64 * GIB, true);
        let p = empty.preview(
            2,
            &job("test", RunContext::Interactive, GIB),
            &room,
            &typical,
        );
        assert_eq!((p.position, p.ahead, p.eta_ms), (0, None, Some(0)));
    }

    #[test]
    fn preview_at_head_names_the_running_job_that_ends_first() {
        let mut q = Queue::new();
        let gate = q.enqueue(0, job("gate", RunContext::Interactive, GIB));
        let test = q.enqueue(1, job("test", RunContext::Interactive, GIB));
        let room = mem(Zone::Green, 64 * GIB, false);
        assert_eq!(q.admit(2, &room).len(), 2);
        let full = mem(Zone::Green, 2 * GIB, true);
        let p = q.preview(
            60_002,
            &job("tsc", RunContext::Subagent, GIB),
            &full,
            &typical,
        );
        assert_eq!(p.position, 1);
        assert_eq!(p.ahead.map(|e| e.id), Some(test));
        assert_eq!(p.eta_ms, Some(60_000));
        assert_ne!(gate, test);
    }

    #[test]
    fn cancel_and_finish() {
        let (mut q, a) = one(GIB);
        assert_eq!(q.admit(0, &mem(Zone::Green, 64 * GIB, false)).len(), 1);
        assert!(q.started(a, 4242, 99));
        assert!(!q.started(a, 4243, 100));
        q.observe(a, 2 * GIB);
        q.observe(a, GIB);
        assert_eq!(q.roots(), HashMap::from([(4242, (a, 99))]));
        assert_eq!(q.cancel(a), None);

        let b = q.enqueue(1, job("tsc", RunContext::Interactive, GIB));
        assert!(!q.started(b, 1, 1), "a waiting entry has no child yet");
        assert_eq!(q.cancel(b).map(|e| e.id), Some(b));
        assert_eq!(q.cancel(b), None);

        let done = q.finish(a).expect("running entry");
        assert_eq!(done.entry.id, a);
        assert_eq!((done.entry.footprint, done.entry.peak), (GIB, 2 * GIB));
        assert_eq!(done.child, Some((4242, 99)));
        assert_eq!(done.cwd, "/x");
        assert_eq!(done.argv, vec!["pnpm".to_string(), "test".to_string()]);
        assert!(q.roots().is_empty());
        assert_eq!(q.finish(a), None);
    }

    #[test]
    fn placement_matches_the_view() {
        let mut q = Queue::new();
        let gate = q.enqueue(0, job("gate", RunContext::Interactive, GIB));
        assert_eq!(q.admit(0, &mem(Zone::Green, 64 * GIB, false)).len(), 1);
        let a = q.enqueue(1, job("test", RunContext::Interactive, 64 * GIB));
        let b = q.enqueue(2, job("gate", RunContext::Interactive, GIB));

        let first = q.placement(a, 240_000, &typical).expect("waiting");
        assert_eq!(first.position, 1);
        assert_eq!(first.ahead.map(|e| e.id), Some(gate));
        assert_eq!(first.eta_ms, Some(360_000));

        let second = q.placement(b, 240_000, &typical).expect("waiting");
        assert_eq!(second.position, 2);
        let ahead = second.ahead.expect("entry right ahead");
        assert_eq!((ahead.id, ahead.position), (a, Some(1)));
        assert_eq!(second.eta_ms, Some(480_000));

        assert_eq!(q.placement(gate, 240_000, &typical), None, "running");
        assert_eq!(q.entry(gate).map(|e| e.id), Some(gate));
        assert!(q.started(gate, 42, 7));
        assert_eq!(q.child(gate), Some((42, 7)));
        assert_eq!(q.child(a), None);
    }

    #[test]
    fn command_is_cut_to_120_chars() {
        let mut q = Queue::new();
        q.enqueue(
            0,
            NewJob {
                command: "é".repeat(200),
                ..job("test", RunContext::Interactive, GIB)
            },
        );
        let v = q.view(0, &no_history);
        assert_eq!(v.waiting[0].command.chars().count(), 120);
    }

    fn stall(reason: &str) -> Option<Stall> {
        Some(Stall {
            since_ms: 1,
            reason: reason.into(),
        })
    }

    #[test]
    fn a_stalled_job_does_not_block_the_fallback_start() {
        let short = mem(Zone::Green, 2 * GIB, false);
        let (mut q, running) = one(GIB);
        assert_eq!(q.admit(0, &short), vec![(running, AdmitReason::NotStarved)]);
        let head = q.enqueue(1, job("test", RunContext::Interactive, 3 * GIB));
        assert_eq!(q.admit(2, &short), vec![]);
        assert!(q.set_stall(running, stall("sleep")));
        assert!(q.set_stall(running, None));
        assert_eq!(q.admit(3, &short), vec![], "resumed: running again");
        assert!(q.set_stall(running, stall("sleep")));
        assert_eq!(q.admit(4, &short), vec![(head, AdmitReason::NotStarved)]);
        q.enqueue(5, job("test", RunContext::Interactive, 3 * GIB));
        assert_eq!(q.admit(6, &short), vec![], "the new head is running");
    }

    #[test]
    fn a_stalled_job_leaves_the_ramp() {
        let m = mem(Zone::Green, 6 * GIB, false);
        let (mut q, running) = one(2 * GIB);
        assert_eq!(q.admit(0, &m), vec![(running, AdmitReason::Fits)]);
        let head = q.enqueue(1, job("test", RunContext::Interactive, 2 * GIB));
        assert_eq!(q.admit(2, &m), vec![], "its unclaimed cost still counts");
        q.set_stall(running, stall("sleep"));
        assert_eq!(q.admit(3, &m), vec![(head, AdmitReason::Fits)]);
    }

    #[test]
    fn set_stall_reports_change_once() {
        let (mut q, id) = one(GIB);
        assert!(!q.set_stall(id, stall("a")), "a waiting entry cannot stall");
        q.admit(0, &mem(Zone::Green, 64 * GIB, false));
        assert!(q.set_stall(id, stall("a")));
        assert!(!q.set_stall(id, stall("a")));
        assert!(q.set_stall(id, stall("b")));
        assert_eq!(q.entry(id).and_then(|e| e.stalled.clone()), stall("b"));
        assert_eq!(q.view(0, &no_history).running[0].stalled, stall("b"));
        assert!(q.set_stall(id, None));
        assert!(!q.set_stall(id, None));
        assert!(!q.set_stall(id + 1, stall("a")));
    }

    #[test]
    fn stalled_time_adds_up() {
        let (mut q, id) = one(GIB);
        q.admit(0, &mem(Zone::Green, 64 * GIB, false));
        q.add_stalled_ms(id, 700);
        q.add_stalled_ms(id, 300);
        assert_eq!(q.finish(id).map(|f| f.stalled_ms), Some(1_000));
    }
}
