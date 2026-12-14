//! When to notify: transitions only, never during quiet hours, never queued for later.

use std::collections::HashSet;

use breather_proto::Zone;

use crate::machine::model::{MachineModel, RowId};
use crate::machine::module::key;
use crate::strings;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub title: String,
    pub body: String,
    /// The folder the note's row lives in.
    pub folder: &'static str,
    /// The row to open when the note is clicked.
    pub row_key: String,
}

/// Decimal bytes, as the disk figure is shown elsewhere.
const DISK_LOW: u64 = 20_000_000_000;
const DISK_REARM: u64 = 22_000_000_000;
const LONG_WAIT_MS: u64 = 10 * 60_000;
/// Zones have no hysteresis, so the red note re-arms only after this long out of red.
/// A permission prompt left unanswered this long is worth a banner.
const PERMISSION_NOTE_MS: i64 = 2 * 60_000;
const RED_REARM_MS: i64 = 2 * 60_000;

#[derive(Debug)]
pub struct Notifier {
    /// Waiting jobs already past the long-wait line, delivered or swallowed by quiet hours.
    waited: HashSet<u64>,
    /// Queue jobs currently stalled, delivered or swallowed by quiet hours.
    stalled: HashSet<u64>,
    /// Permission waits as `"{key}@{since_ms}"`, delivered or swallowed; a new ask in the same
    /// session has a new `since_ms` and so notifies again.
    asked: HashSet<String>,
    disk_armed: bool,
    red_armed: bool,
    /// When the zone last left red, while the red note is disarmed.
    left_red_ms: Option<i64>,
}

impl Default for Notifier {
    fn default() -> Self {
        Notifier::new()
    }
}

impl Notifier {
    pub fn new() -> Notifier {
        Notifier {
            waited: HashSet::new(),
            stalled: HashSet::new(),
            asked: HashSet::new(),
            disk_armed: true,
            red_armed: true,
            left_red_ms: None,
        }
    }

    /// Records what is already true in `m` without firing, so it never counts as a transition.
    pub fn baseline(&mut self, m: &MachineModel) {
        for job in m.waiting_jobs() {
            if job.waited_ms >= LONG_WAIT_MS {
                self.waited.insert(job.id);
            }
        }
        self.stalled = m.stalled_jobs().iter().map(|j| j.id).collect();
        for p in &m.inbox().permissions {
            if m.now_ms() - p.since_ms >= PERMISSION_NOTE_MS {
                self.asked.insert(ask_id(&p.key, p.since_ms));
            }
        }
        self.update_disk(m);
        self.update_red(m);
    }

    /// Moves the red arming; true when the zone just entered red while armed.
    fn update_red(&mut self, m: &MachineModel) -> bool {
        let now = m.now_ms();
        match m.zone() {
            Some(Zone::Red) => {
                let rearmed = self
                    .left_red_ms
                    .is_some_and(|left| now - left >= RED_REARM_MS);
                let fire = self.red_armed || rearmed;
                self.red_armed = false;
                self.left_red_ms = None;
                fire
            }
            Some(_) if !self.red_armed => {
                let left = *self.left_red_ms.get_or_insert(now);
                if now - left >= RED_REARM_MS {
                    self.red_armed = true;
                    self.left_red_ms = None;
                }
                false
            }
            _ => false,
        }
    }

    /// Moves the disk arming; true when the disk just crossed below the low line.
    fn update_disk(&mut self, m: &MachineModel) -> bool {
        match m.disk_free() {
            Some(free) if self.disk_armed && free < DISK_LOW => {
                self.disk_armed = false;
                true
            }
            Some(free) if free > DISK_REARM => {
                self.disk_armed = true;
                false
            }
            _ => false,
        }
    }

    /// Notes for what changed from `prev` to `next`. State advances even in quiet hours, so a
    /// transition that happened while quiet is never delivered later.
    pub fn step(&mut self, prev: &MachineModel, next: &MachineModel, local_hour: u8) -> Vec<Note> {
        let mut notes = Vec::new();
        if self.update_red(next) {
            notes.push(note(
                strings::NOTE_RED_TITLE,
                strings::NOTE_RED_BODY.to_string(),
                RowId::Overview,
            ));
        }
        for job in next.waiting_jobs() {
            if job.waited_ms >= LONG_WAIT_MS && self.waited.insert(job.id) {
                notes.push(note(
                    strings::NOTE_WAIT_TITLE,
                    strings::NOTE_WAIT_BODY.replace("{kind}", &job.kind),
                    RowId::Queue(job.id),
                ));
            }
        }
        // A dropped link empties the queue view; keep the ids so a reconnect does not repeat.
        if next.connected() {
            self.waited
                .retain(|id| next.waiting_jobs().iter().any(|j| j.id == *id));
        }
        for job in next.stalled_jobs() {
            if self.stalled.insert(job.id) {
                notes.push(note(
                    strings::NOTE_STALL_TITLE,
                    strings::NOTE_STALL_BODY
                        .replace("{kind}", &job.kind)
                        .replace("{reason}", &job.reason),
                    RowId::Queue(job.id),
                ));
            }
        }
        for p in &next.inbox().permissions {
            let due = next.now_ms() - p.since_ms >= PERMISSION_NOTE_MS;
            if due && self.asked.insert(ask_id(&p.key, p.since_ms)) {
                let tool = p.tool.as_deref().unwrap_or(strings::SUB_PERMISSION_ANY);
                notes.push(Note {
                    title: strings::NOTE_PERMISSION_TITLE.to_string(),
                    body: strings::NOTE_PERMISSION_BODY
                        .replace("{title}", &p.title)
                        .replace("{tool}", tool),
                    folder: "inbox",
                    row_key: p.key.clone(),
                });
            }
        }
        // Ids are kept while the link is down, so a reconnect does not repeat a note.
        if next.connected() {
            let live: HashSet<String> = next
                .inbox()
                .permissions
                .iter()
                .map(|p| ask_id(&p.key, p.since_ms))
                .collect();
            self.asked.retain(|id| live.contains(id));
        }
        // A resumed job leaves the set, so stalling again notifies again; a dropped link
        // empties the view, so keep the ids then.
        if next.connected() {
            self.stalled
                .retain(|id| next.stalled_jobs().iter().any(|j| j.id == *id));
        }
        if self.update_disk(next) {
            notes.push(note(
                strings::NOTE_DISK_TITLE,
                strings::NOTE_DISK_BODY.to_string(),
                RowId::Overview,
            ));
        }
        // The first snapshot after a (re)connect only sets the baseline: what was already true
        // is not a transition.
        let baseline = !prev.connected() && next.connected();
        if baseline || is_quiet(local_hour) {
            Vec::new()
        } else {
            notes
        }
    }
}

fn ask_id(key: &str, since_ms: i64) -> String {
    format!("{key}@{since_ms}")
}

fn is_quiet(hour: u8) -> bool {
    !(10..19).contains(&hour)
}

fn note(title: &str, body: String, row: RowId) -> Note {
    Note {
        title: title.to_string(),
        body,
        folder: "mac",
        row_key: key(&row),
    }
}

/// Hour of day, 0-23, in the system time zone. Unreadable time counts as night: stay quiet.
pub fn local_hour() -> u8 {
    // SAFETY: `tm` is plain data that localtime_r fills; `now` outlives the call.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return 0;
        }
        u8::try_from(tm.tm_hour).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use breather_proto::inbox::{InboxSummary, PermissionWait};
    use breather_proto::{Pressure, QueueEntry, QueueView, RunContext, Sample, Zone};

    use super::Notifier;
    use crate::machine::model::MachineModel;
    use crate::machine::source::{Link, Snapshot};

    const GB: u64 = 1_000_000_000;
    const MIN: i64 = 60_000;

    fn sample(zone: Zone, disk_free: u64) -> Sample {
        Sample {
            ts_ms: 0,
            mem_total: 16 * GB,
            mem_used: GB,
            mem_available: 15 * GB,
            mem_compressed: 0,
            swap_used: 0,
            pressure: Pressure::Normal,
            cpu_p: 1.0,
            cpu_e: 1.0,
            load1: 1.0,
            disk_free,
            swapin_rate: None,
            decompression_rate: None,
            swapin_avg: None,
            zone_reasons: Vec::new(),
            zone,
        }
    }

    fn waiting(id: u64) -> QueueEntry {
        QueueEntry {
            id,
            kind: "build".to_string(),
            project: None,
            command: String::new(),
            session: None,
            context: RunContext::Terminal,
            enqueued_ms: 0,
            started_ms: None,
            cost: GB,
            footprint: 0,
            peak: 0,
            position: None,
            eta_ms: None,
            admitted: None,
            stalled: None,
        }
    }

    /// A model at `now_ms` where every id in `ids` was enqueued at time 0.
    fn model(zone: Zone, disk_free: u64, ids: &[u64], now_ms: i64) -> MachineModel {
        let snap = Snapshot {
            samples: vec![sample(zone, disk_free)].into(),
            jobs: Vec::new(),
            queue: QueueView {
                waiting: ids.iter().map(|id| waiting(*id)).collect(),
                ..QueueView::default()
            },
            recent: Vec::new(),
            costs: Vec::new(),
            freeze_enabled: None,
            inbox: Default::default(),
            link: Link::Connected,
        };
        MachineModel::new(&snap, now_ms)
    }

    #[test]
    fn red_entry_fires_once() {
        let mut n = Notifier::new();
        let yellow = model(Zone::Yellow, 100 * GB, &[], 0);
        let red = model(Zone::Red, 100 * GB, &[], 0);
        let notes = n.step(&yellow, &red, 12);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].row_key, "overview");
        assert!(n.step(&red, &red, 12).is_empty());
    }

    #[test]
    fn red_flap_notifies_once_until_two_minutes_out_of_red() {
        let mut n = Notifier::new();
        let at = |zone, min: i64| model(zone, 100 * GB, &[], min * MIN);
        assert_eq!(n.step(&at(Zone::Yellow, 0), &at(Zone::Red, 1), 12).len(), 1);
        // Flapping around the red line stays quiet.
        assert!(
            n.step(&at(Zone::Red, 1), &at(Zone::Yellow, 2), 12)
                .is_empty()
        );
        assert!(
            n.step(&at(Zone::Yellow, 2), &at(Zone::Red, 3), 12)
                .is_empty()
        );
        assert!(
            n.step(&at(Zone::Red, 3), &at(Zone::Yellow, 4), 12)
                .is_empty()
        );
        assert!(
            n.step(&at(Zone::Yellow, 4), &at(Zone::Red, 5), 12)
                .is_empty()
        );
        // Two minutes out of red re-arm it, even with no step in between.
        assert!(
            n.step(&at(Zone::Red, 5), &at(Zone::Green, 6), 12)
                .is_empty()
        );
        assert_eq!(n.step(&at(Zone::Green, 6), &at(Zone::Red, 8), 12).len(), 1);
    }

    #[test]
    fn long_wait_fires_once_per_job() {
        let mut n = Notifier::new();
        let before = model(Zone::Green, 100 * GB, &[7], 9 * MIN);
        let at = model(Zone::Green, 100 * GB, &[7], 10 * MIN);
        let notes = n.step(&before, &at, 12);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].row_key, "q:7");
        assert!(notes[0].body.starts_with("build:"));
        let later = model(Zone::Green, 100 * GB, &[7], 11 * MIN);
        assert!(n.step(&at, &later, 12).is_empty());
        let two = model(Zone::Green, 100 * GB, &[7, 8], 12 * MIN);
        let notes = n.step(&later, &two, 12);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].row_key, "q:8");
    }

    fn with_stall(stalled: bool, now_ms: i64) -> MachineModel {
        let mut snap = Snapshot {
            samples: vec![sample(Zone::Green, 100 * GB)].into(),
            jobs: Vec::new(),
            queue: QueueView::default(),
            recent: Vec::new(),
            costs: Vec::new(),
            freeze_enabled: None,
            inbox: Default::default(),
            link: Link::Connected,
        };
        let mut e = waiting(7);
        e.started_ms = Some(0);
        if stalled {
            e.stalled = Some(breather_proto::Stall {
                since_ms: 0,
                reason: "docker pull node:24".to_string(),
            });
        }
        snap.queue.running = vec![e];
        MachineModel::new(&snap, now_ms)
    }

    #[test]
    fn stall_notifies_once_and_again_after_resume() {
        let mut n = Notifier::new();
        let ok = with_stall(false, MIN);
        let stalled = with_stall(true, 12 * MIN);
        let notes = n.step(&ok, &stalled, 12);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].row_key, "q:7");
        assert_eq!(notes[0].body, "build: docker pull node:24");
        assert!(n.step(&stalled, &with_stall(true, 13 * MIN), 12).is_empty());
        assert!(
            n.step(&stalled, &with_stall(false, 14 * MIN), 12)
                .is_empty()
        );
        assert_eq!(n.step(&ok, &with_stall(true, 20 * MIN), 12).len(), 1);
    }

    #[test]
    fn stall_in_quiet_hours_is_never_delivered_later() {
        let mut n = Notifier::new();
        let ok = with_stall(false, MIN);
        let stalled = with_stall(true, 12 * MIN);
        assert!(n.step(&ok, &stalled, 23).is_empty());
        assert!(n.step(&stalled, &with_stall(true, 13 * MIN), 10).is_empty());
    }

    #[test]
    fn stall_seen_at_baseline_does_not_notify() {
        let mut n = Notifier::new();
        let stalled = with_stall(true, 12 * MIN);
        n.baseline(&stalled);
        assert!(n.step(&stalled, &with_stall(true, 13 * MIN), 12).is_empty());
        assert!(n.step(&offline(), &stalled, 12).is_empty());
    }

    #[test]
    fn disk_low_rearms_above_22gb() {
        let mut n = Notifier::new();
        let high = model(Zone::Green, 25 * GB, &[], 0);
        let low = model(Zone::Green, 19 * GB, &[], 0);
        assert_eq!(n.step(&high, &low, 12).len(), 1);
        assert!(n.step(&low, &low, 12).is_empty());
        let between = model(Zone::Green, 21 * GB, &[], 0);
        assert!(n.step(&low, &between, 12).is_empty());
        assert!(n.step(&between, &low, 12).is_empty());
        let back = model(Zone::Green, 23 * GB, &[], 0);
        assert!(n.step(&low, &back, 12).is_empty());
        assert_eq!(n.step(&back, &low, 12).len(), 1);
    }

    #[test]
    fn quiet_hours_suppress() {
        let yellow = model(Zone::Yellow, 100 * GB, &[], 0);
        let red = model(Zone::Red, 100 * GB, &[], 0);
        for hour in [19, 23, 0, 9] {
            assert!(
                Notifier::new().step(&yellow, &red, hour).is_empty(),
                "{hour}"
            );
        }
        for hour in [10, 18] {
            assert_eq!(Notifier::new().step(&yellow, &red, hour).len(), 1, "{hour}");
        }
    }

    #[test]
    fn quiet_hours_do_not_queue() {
        let mut n = Notifier::new();
        let yellow = model(Zone::Yellow, 15 * GB, &[7], 11 * MIN);
        let red = model(Zone::Red, 15 * GB, &[7], 12 * MIN);
        assert!(n.step(&yellow, &red, 23).is_empty());
        // At 10:00 the same state persists: red stays red, the wait and the low disk were
        // already consumed, so nothing arrives late.
        let later = model(Zone::Red, 15 * GB, &[7], 600 * MIN);
        assert!(n.step(&red, &later, 10).is_empty());
    }

    fn offline() -> MachineModel {
        let snap = Snapshot {
            samples: Arc::default(),
            jobs: Vec::new(),
            queue: QueueView::default(),
            recent: Vec::new(),
            costs: Vec::new(),
            freeze_enabled: None,
            inbox: Default::default(),
            link: Link::Disconnected {
                last_ok_ms: None,
                retry_in: std::time::Duration::ZERO,
            },
        };
        MachineModel::new(&snap, 0)
    }

    #[test]
    fn first_connected_snapshot_is_baseline() {
        let mut n = Notifier::new();
        let live = model(Zone::Red, 15 * GB, &[7], 12 * MIN);
        assert!(n.step(&offline(), &live, 12).is_empty());
        // The state seen at the baseline stays consumed.
        let later = model(Zone::Red, 15 * GB, &[7], 13 * MIN);
        assert!(n.step(&live, &later, 12).is_empty());
        // A reconnect is a baseline too.
        assert!(n.step(&offline(), &later, 12).is_empty());
        let green = model(Zone::Green, 100 * GB, &[], 14 * MIN);
        assert!(n.step(&later, &green, 12).is_empty());
        let red = model(Zone::Red, 100 * GB, &[], 16 * MIN);
        assert_eq!(n.step(&green, &red, 12).len(), 1);
    }

    #[test]
    fn connected_seed_is_baseline() {
        let mut n = Notifier::new();
        let seed = model(Zone::Green, 15 * GB, &[7], 12 * MIN);
        n.baseline(&seed);
        let same = model(Zone::Green, 15 * GB, &[7], 13 * MIN);
        assert!(n.step(&seed, &same, 12).is_empty());
    }

    const T0: i64 = 1_000_000;

    fn wait(key: &str, since_ms: i64) -> PermissionWait {
        PermissionWait {
            key: key.to_string(),
            since_ms,
            title: "breather".to_string(),
            tool: Some("Bash".to_string()),
        }
    }

    /// A connected model at `now_ms` with the given permission waits.
    fn with_waits(now_ms: i64, waits: Vec<PermissionWait>) -> MachineModel {
        let snap = Snapshot {
            samples: vec![sample(Zone::Green, 100 * GB)].into(),
            jobs: Vec::new(),
            queue: QueueView::default(),
            recent: Vec::new(),
            costs: Vec::new(),
            freeze_enabled: None,
            inbox: InboxSummary {
                action: waits.len() as u32,
                permissions: waits,
            },
            link: Link::Connected,
        };
        MachineModel::new(&snap, now_ms)
    }

    #[test]
    fn permission_waiting_two_minutes_notifies_once() {
        let mut n = Notifier::new();
        let early = with_waits(T0 + MIN, vec![wait("s:a", T0)]);
        assert!(n.step(&early, &early, 12).is_empty());
        let due = with_waits(T0 + 2 * MIN, vec![wait("s:a", T0)]);
        let notes = n.step(&early, &due, 12);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].title, crate::strings::NOTE_PERMISSION_TITLE);
        assert_eq!(notes[0].body, "breather: Bash");
        assert_eq!(
            (notes[0].folder, notes[0].row_key.as_str()),
            ("inbox", "s:a")
        );
        let later = with_waits(T0 + 3 * MIN, vec![wait("s:a", T0)]);
        assert!(n.step(&due, &later, 12).is_empty());
        let mut anon = wait("s:b", T0);
        anon.tool = None;
        let any = with_waits(T0 + 3 * MIN, vec![anon]);
        let notes = n.step(&later, &any, 12);
        assert_eq!(
            notes[0].body,
            format!("breather: {}", crate::strings::SUB_PERMISSION_ANY)
        );
    }

    #[test]
    fn a_new_permission_in_the_same_session_notifies_again() {
        let mut n = Notifier::new();
        let first = with_waits(T0 + 2 * MIN, vec![wait("s:a", T0)]);
        assert_eq!(n.step(&first, &first, 12).len(), 1);
        // Answered, then asked again: same key, a new `since`.
        let gone = with_waits(T0 + 3 * MIN, Vec::new());
        assert!(n.step(&first, &gone, 12).is_empty());
        let again = with_waits(T0 + 6 * MIN, vec![wait("s:a", T0 + 5 * MIN)]);
        assert!(n.step(&gone, &again, 12).is_empty());
        let due = with_waits(T0 + 7 * MIN, vec![wait("s:a", T0 + 5 * MIN)]);
        assert_eq!(n.step(&again, &due, 12).len(), 1);
    }

    #[test]
    fn permission_in_quiet_hours_is_never_delivered_later() {
        let mut n = Notifier::new();
        let early = with_waits(T0 + MIN, vec![wait("s:a", T0)]);
        let due = with_waits(T0 + 2 * MIN, vec![wait("s:a", T0)]);
        assert!(n.step(&early, &due, 23).is_empty());
        let later = with_waits(T0 + 600 * MIN, vec![wait("s:a", T0)]);
        assert!(n.step(&due, &later, 10).is_empty());
    }

    #[test]
    fn permission_already_waiting_at_baseline_is_silent() {
        let mut n = Notifier::new();
        let live = with_waits(T0 + 5 * MIN, vec![wait("s:a", T0)]);
        assert!(n.step(&offline(), &live, 12).is_empty());
        assert!(n.step(&live, &live, 12).is_empty());
        let mut seeded = Notifier::new();
        seeded.baseline(&live);
        assert!(seeded.step(&live, &live, 12).is_empty());
        // A wait that starts after the baseline is still a transition.
        let fresh = with_waits(
            T0 + 8 * MIN,
            vec![wait("s:a", T0), wait("s:c", T0 + 7 * MIN)],
        );
        assert!(seeded.step(&live, &fresh, 12).is_empty());
        let due = with_waits(
            T0 + 9 * MIN,
            vec![wait("s:a", T0), wait("s:c", T0 + 7 * MIN)],
        );
        assert_eq!(seeded.step(&fresh, &due, 12).len(), 1);
    }
}
