//! One stall detector per running queue job, and what a stall or a resume changes in the state.
use std::collections::HashMap;

use breather_proto::{RunEvent, Stall};

use crate::stall::{Activity, Detector, Limits, Transition};
use crate::state::State;

/// `breather run` prints its stall line into the file whose growth is watched; growth this soon after is that line.
const ECHO_MS: i64 = 10_000;

/// Scans run every 2 s; a longer gap means the Mac slept or the scanner hung, and nothing was watched.
const GAP_MS: i64 = 30_000;

const RESUMED_NOTICE: &str = "breather: making progress again.";

pub struct StallWatch {
    limits: Limits,
    /// By queue id, with the admission time the detector was made for.
    detectors: HashMap<u64, (i64, Detector)>,
    last_tick: Option<i64>,
}

impl StallWatch {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            detectors: HashMap::new(),
            last_tick: None,
        }
    }

    /// Feeds this scan's readings; true when a flag changed, so streams and admission must look.
    /// Under the hub lock: memory only.
    pub fn tick(&mut self, now_ms: i64, activity: &HashMap<u64, Activity>, st: &mut State) -> bool {
        let mut changed = false;
        if let Some(prev) = self.last_tick
            && (now_ms - prev > GAP_MS || now_ms < prev)
        {
            changed |= self.forget(prev, st);
        }
        self.last_tick = Some(now_ms);
        // An entry that ended, or an id admitted anew, starts from nothing.
        self.detectors
            .retain(|id, (started, _)| admitted_at(st, *id) == Some(*started));
        let mut ids: Vec<u64> = activity.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            let a = &activity[&id];
            let Some(started) = admitted_at(st, id) else {
                continue;
            };
            // Quiet because breatherd paused it; a fresh detector after the resume sees only its own quiet.
            if a.procs.iter().any(|p| st.frozen.holds(p.pid, p.started_ms)) {
                self.detectors.remove(&id);
                changed |= clear(st, id, now_ms, false);
                continue;
            }
            let usual = usual_ms(st, id);
            let limits = self.limits;
            let (_, d) = self
                .detectors
                .entry(id)
                .or_insert_with(|| (started, Detector::new(started, limits)));
            match d.observe(now_ms, a, usual) {
                Some(Transition::Stalled { since_ms, reason }) => {
                    if stalled(st, id, now_ms, since_ms, reason) {
                        d.absorb_output_until(now_ms + ECHO_MS);
                    }
                    changed = true;
                }
                Some(Transition::Resumed) => changed |= resumed(st, id, now_ms),
                None => {}
            }
        }
        changed
    }

    /// Starts every job afresh, as a restart would; a flag from before the gap is cleared, booked up to `last_ms`.
    fn forget(&mut self, last_ms: i64, st: &mut State) -> bool {
        let mut flagged: Vec<u64> = self
            .detectors
            .drain()
            .filter(|(_, (_, d))| d.stalled_since().is_some())
            .map(|(id, _)| id)
            .collect();
        flagged.sort_unstable();
        let mut changed = false;
        for id in flagged {
            withdraw_notice(st, id);
            changed |= clear(st, id, last_ms, true);
        }
        changed
    }
}

fn admitted_at(st: &State, id: u64) -> Option<i64> {
    st.queue.entry(id).and_then(|e| e.started_ms)
}

/// p50 of the kind and project, once there are 3 runs to trust it.
fn usual_ms(st: &State, id: u64) -> Option<u64> {
    let e = st.queue.entry(id)?;
    st.costs
        .get(&(e.kind.clone(), e.project.clone()))
        .filter(|row| row.runs >= 3 && row.p50_ms > 0)
        .map(|row| row.p50_ms)
}

/// A reservation's stream closed at admission, so only an `breather run` job has one to tell.
fn mail(st: &mut State, id: u64) -> Option<&mut crate::runs::RunMail> {
    if st.queue.is_reserve(id) {
        return None;
    }
    st.runs.get_mut(&id)
}

/// Flags the entry, tells its stream and its session; true when a stream was told.
fn stalled(st: &mut State, id: u64, now_ms: i64, since_ms: i64, reason: String) -> bool {
    let stall = Stall {
        since_ms,
        reason: reason.clone(),
    };
    st.queue.set_stall(id, Some(stall));
    let text = stall_notice(id, &reason);
    let streamed = match mail(st, id) {
        Some(m) => {
            m.events.push_back(RunEvent::Stalled { since_ms, reason });
            true
        }
        None => false,
    };
    if let Some(session) = st.queue.entry(id).and_then(|e| e.session.clone()) {
        st.notices.push(&session, now_ms, text);
    }
    streamed
}

fn stall_notice(id: u64, reason: &str) -> String {
    format!(
        "breather: no progress for 10 min: {reason}. Still running; stop the command or `breather stop {id}`."
    )
}

/// Takes back the stall notice if its session has not read it; returns the session and whether it was taken back.
fn withdraw_notice(st: &mut State, id: u64) -> Option<(String, bool)> {
    let e = st.queue.entry(id)?;
    let session = e.session.clone()?;
    let text = stall_notice(id, &e.stalled.as_ref()?.reason);
    let withdrawn = st.notices.withdraw(&session, &text);
    Some((session, withdrawn))
}

/// Clears a stall that real activity ended; a session that already read "stop the command" hears the job moves again.
fn resumed(st: &mut State, id: u64, now_ms: i64) -> bool {
    let told = withdraw_notice(st, id);
    if !clear(st, id, now_ms, true) {
        return false;
    }
    if let Some((session, false)) = told {
        st.notices.push(&session, now_ms, RESUMED_NOTICE.to_owned());
    }
    true
}

/// Clears a stall and books its time; `tell` sends `Resumed` to the stream. True when it was stalled.
fn clear(st: &mut State, id: u64, now_ms: i64, tell: bool) -> bool {
    let Some(since) = st
        .queue
        .entry(id)
        .and_then(|e| e.stalled.as_ref())
        .map(|s| s.since_ms)
    else {
        return false;
    };
    st.queue
        .add_stalled_ms(id, u64::try_from(now_ms - since).unwrap_or(0));
    st.queue.set_stall(id, None);
    if tell && let Some(m) = mail(st, id) {
        m.events.push_back(RunEvent::Resumed);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::NewJob;
    use crate::runs::RunMail;
    use crate::stall::ProcActivity;
    use crate::store::FrozenPid;
    use breather_proto::{CostRow, RunContext, RunEvent};

    const MIN: i64 = 60_000;
    const STEP: i64 = 2_000;
    const PID: i32 = 10;

    fn job() -> NewJob {
        NewJob {
            kind: "gate".into(),
            project: Some("breather".into()),
            command: "pnpm gate".into(),
            argv: vec!["pnpm".into(), "gate".into()],
            cwd: "/x".into(),
            session: Some("s1".into()),
            context: RunContext::Interactive,
            release: false,
            cost: 1 << 30,
            max_wait_ms: None,
        }
    }

    /// A state with one queue job admitted at `started_ms` and an open run stream.
    fn running(started_ms: i64) -> (State, u64) {
        let mut st = State::new();
        let id = st.queue.enqueue(started_ms, job());
        st.queue.allow(id);
        let m = st.memory_now();
        assert_eq!(st.queue.admit(started_ms, &m).len(), 1);
        st.runs.insert(id, RunMail::default());
        (st, id)
    }

    fn quiet(id: u64) -> HashMap<u64, Activity> {
        let a = Activity {
            procs: vec![ProcActivity {
                pid: PID,
                started_ms: 5,
                cpu_ns: 0,
                disk_written: 0,
            }],
            out_bytes: Some(100),
            vm_written: None,
            reason: "docker pull node:24".into(),
        };
        HashMap::from([(id, a)])
    }

    /// Ticks every 2 s over `[from, to)`; returns the times a tick reported a change.
    fn drive(w: &mut StallWatch, st: &mut State, id: u64, from: i64, to: i64) -> Vec<i64> {
        let a = quiet(id);
        (from..to)
            .step_by(STEP as usize)
            .filter(|&now| w.tick(now, &a, st))
            .collect()
    }

    fn notices(st: &mut State) -> Vec<String> {
        st.notices.drain("s1", 0)
    }

    #[test]
    fn frozen_jobs_are_never_flagged() {
        let (mut st, id) = running(0);
        st.frozen.add(vec![FrozenPid {
            pid: PID,
            started_ms: 5,
            root_pid: PID,
            since_ms: 1,
        }]);
        let mut w = StallWatch::new(Limits::REAL);
        assert!(drive(&mut w, &mut st, id, 0, 40 * MIN).is_empty());
        assert_eq!(st.queue.entry(id).unwrap().stalled, None);
        assert!(notices(&mut st).is_empty());
    }

    #[test]
    fn detector_goes_with_its_entry() {
        let (mut st, id) = running(0);
        let mut w = StallWatch::new(Limits::REAL);
        drive(&mut w, &mut st, id, 0, 3 * STEP);
        assert!(w.detectors.contains_key(&id));
        st.queue.finish(id);
        w.tick(3 * STEP, &HashMap::new(), &mut st);
        assert!(w.detectors.is_empty());
    }

    #[test]
    fn restart_starts_clean() {
        let (mut st, id) = running(0);
        let mut w = StallWatch::new(Limits::REAL);
        // An hour in, already far past its usual time: only 10 quiet minutes it saw itself count.
        let at = 60 * MIN;
        assert!(drive(&mut w, &mut st, id, at, at + 10 * MIN - STEP).is_empty());
        assert_eq!(
            drive(&mut w, &mut st, id, at + 10 * MIN - STEP, at + 11 * MIN),
            vec![at + 10 * MIN]
        );
    }

    #[test]
    fn usual_time_comes_from_three_runs_or_more() {
        let (mut st, id) = running(0);
        let row = |runs| CostRow {
            kind: "gate".into(),
            project: Some("breather".into()),
            runs,
            p90_peak: 1 << 30,
            p50_ms: (12 * MIN) as u64,
        };
        let key = ("gate".to_owned(), Some("breather".to_owned()));
        st.costs.insert(key.clone(), row(3));
        let mut w = StallWatch::new(Limits::REAL);
        // Quiet from the start, but not past 2 x 12 min until 24 min.
        assert_eq!(drive(&mut w, &mut st, id, 0, 25 * MIN), vec![24 * MIN]);

        let (mut st, id) = running(0);
        st.costs.insert(key, row(2));
        let mut w = StallWatch::new(Limits::REAL);
        assert_eq!(drive(&mut w, &mut st, id, 0, 25 * MIN), vec![20 * MIN]);
    }

    #[test]
    fn stalled_pushes_one_notice_and_one_event() {
        let (mut st, id) = running(0);
        let mut w = StallWatch::new(Limits::REAL);
        assert_eq!(drive(&mut w, &mut st, id, 0, 40 * MIN), vec![20 * MIN]);
        let stall = st
            .queue
            .entry(id)
            .unwrap()
            .stalled
            .clone()
            .expect("stalled");
        assert_eq!(stall.since_ms, 10 * MIN);
        assert_eq!(stall.reason, "docker pull node:24");
        assert_eq!(
            notices(&mut st),
            vec![format!(
                "breather: no progress for 10 min: docker pull node:24. Still running; stop the command or `breather stop {id}`."
            )]
        );
        let events: Vec<RunEvent> = st.runs[&id].events.iter().cloned().collect();
        assert_eq!(
            events,
            vec![RunEvent::Stalled {
                since_ms: 10 * MIN,
                reason: "docker pull node:24".into(),
            }]
        );
    }

    #[test]
    fn the_stream_line_is_not_activity_but_later_output_resumes() {
        let (mut st, id) = running(0);
        let mut w = StallWatch::new(Limits::REAL);
        drive(&mut w, &mut st, id, 0, 20 * MIN + STEP);
        let mut a = quiet(id);
        a.get_mut(&id).unwrap().out_bytes = Some(180);
        // `breather run` printed its line into the watched file just after the event.
        assert!(!w.tick(20 * MIN + 4_000, &a, &mut st));
        assert!(st.queue.entry(id).unwrap().stalled.is_some());
        assert!(!w.tick(20 * MIN + 12_000, &a, &mut st));
        a.get_mut(&id).unwrap().out_bytes = Some(300);
        assert!(w.tick(20 * MIN + 20_000, &a, &mut st));
        assert_eq!(st.queue.entry(id).unwrap().stalled, None);
        assert_eq!(st.runs[&id].events.back(), Some(&RunEvent::Resumed));
        // Stalled from the start of the quiet stretch to the resume.
        assert_eq!(
            st.queue.finish(id).unwrap().stalled_ms,
            (10 * MIN + 20_000) as u64
        );
    }

    #[test]
    fn the_stream_line_first_seen_after_a_late_scan_is_not_activity() {
        let (mut st, id) = running(0);
        let mut w = StallWatch::new(Limits::REAL);
        drive(&mut w, &mut st, id, 0, 20 * MIN + STEP);
        let mut a = quiet(id);
        a.get_mut(&id).unwrap().out_bytes = Some(180);
        // The Mac slept 25 s, under GAP_MS: the line is seen only past the echo window.
        assert!(!w.tick(20 * MIN + 27_000, &a, &mut st));
        assert!(st.queue.entry(id).unwrap().stalled.is_some());
        a.get_mut(&id).unwrap().out_bytes = Some(300);
        assert!(w.tick(20 * MIN + 29_000, &a, &mut st));
        assert_eq!(st.queue.entry(id).unwrap().stalled, None);
    }

    fn resume(w: &mut StallWatch, st: &mut State, id: u64, at: i64) {
        assert!(!w.tick(at - STEP, &quiet(id), st));
        let mut a = quiet(id);
        a.get_mut(&id).unwrap().out_bytes = Some(300);
        assert!(w.tick(at, &a, st));
        assert_eq!(st.queue.entry(id).unwrap().stalled, None);
    }

    #[test]
    fn a_resume_withdraws_the_stall_notice_the_session_never_read() {
        let (mut st, id) = running(0);
        let mut w = StallWatch::new(Limits::REAL);
        drive(&mut w, &mut st, id, 0, 20 * MIN + STEP);
        resume(&mut w, &mut st, id, 20 * MIN + 20_000);
        assert!(notices(&mut st).is_empty());
    }

    #[test]
    fn a_resume_after_the_session_read_the_stall_tells_it() {
        let (mut st, id) = running(0);
        let mut w = StallWatch::new(Limits::REAL);
        drive(&mut w, &mut st, id, 0, 20 * MIN + STEP);
        assert_eq!(notices(&mut st).len(), 1);
        resume(&mut w, &mut st, id, 20 * MIN + 20_000);
        assert_eq!(
            notices(&mut st),
            vec!["breather: making progress again.".to_owned()]
        );
    }

    #[test]
    fn a_sleep_gap_starts_every_detector_clean() {
        let (mut st, id) = running(0);
        let mut w = StallWatch::new(Limits::REAL);
        assert!(drive(&mut w, &mut st, id, 0, 5 * MIN).is_empty());
        // The Mac slept for an hour: no ticks, then nothing moves after waking.
        let wake = 65 * MIN;
        assert!(drive(&mut w, &mut st, id, wake, wake + 10 * MIN - STEP).is_empty());
        assert_eq!(
            drive(&mut w, &mut st, id, wake + 10 * MIN - STEP, wake + 11 * MIN),
            vec![wake + 10 * MIN]
        );
    }

    #[test]
    fn a_short_pause_between_ticks_is_not_a_gap() {
        let (mut st, id) = running(0);
        let mut w = StallWatch::new(Limits::REAL);
        assert!(drive(&mut w, &mut st, id, 0, 10 * MIN).is_empty());
        assert_eq!(
            drive(&mut w, &mut st, id, 10 * MIN - STEP + GAP_MS, 21 * MIN),
            vec![20 * MIN]
        );
    }

    #[test]
    fn a_clock_step_back_starts_every_detector_clean() {
        let (mut st, id) = running(0);
        let mut w = StallWatch::new(Limits::REAL);
        assert!(drive(&mut w, &mut st, id, 0, 15 * MIN).is_empty());
        let back = 14 * MIN;
        assert_eq!(
            drive(&mut w, &mut st, id, back, back + 11 * MIN),
            vec![back + 10 * MIN]
        );
    }

    #[test]
    fn a_gap_clears_a_flag_it_can_no_longer_vouch_for() {
        let (mut st, id) = running(0);
        let mut w = StallWatch::new(Limits::REAL);
        assert_eq!(
            drive(&mut w, &mut st, id, 0, 20 * MIN + STEP),
            vec![20 * MIN]
        );
        let wake = 80 * MIN;
        assert!(w.tick(wake, &quiet(id), &mut st), "the flag goes");
        assert_eq!(st.queue.entry(id).unwrap().stalled, None);
        assert_eq!(st.runs[&id].events.back(), Some(&RunEvent::Resumed));
        // The unread "stop the command" was about the time before the sleep.
        assert!(notices(&mut st).is_empty());
        // Still quiet a full window after waking: flagged again.
        assert_eq!(
            drive(&mut w, &mut st, id, wake + STEP, wake + 11 * MIN),
            vec![wake + 10 * MIN]
        );
        // Booked up to the last tick before the gap, not across it.
        let entry = st.queue.finish(id).unwrap();
        assert_eq!(entry.stalled_ms, (10 * MIN) as u64);
    }

    #[test]
    fn a_reservation_gets_the_notice_but_no_event() {
        let (mut st, id) = running(0);
        st.queue.reserve(id, Vec::new());
        let mut w = StallWatch::new(Limits::REAL);
        assert_eq!(drive(&mut w, &mut st, id, 0, 21 * MIN), vec![20 * MIN]);
        assert_eq!(notices(&mut st).len(), 1);
        assert!(st.runs[&id].events.is_empty());
    }
}
