//! Machine view model: rows, badge, folder summary and chart series built from a `Snapshot`.

use std::cell::OnceCell;
use std::sync::Arc;

use breather_proto::{FinishedRun, Job, JobRef, QueueEntry, Sample, Zone};

use super::source::{Link, Snapshot};
use crate::format::{duration, gb, gb_num};
use crate::module::Tone;
use crate::strings;

/// One chart point per 30 s: 120 points for the hour.
pub const BUCKET_MS: i64 = 30_000;
/// Finished-run rows shown, after collapsing repeats.
pub const RECENT_ROWS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowId {
    Overview,
    /// The charts page, reached from the overview's last card.
    Charts,
    Queue(u64),
    Pid(i32),
    Recent(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: RowId,
    pub section: Option<&'static str>,
    pub title: String,
    pub subtitle: String,
    pub trailing: String,
    pub tone: Tone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    MemUsed,
    MemAvailable,
    SwapinRate,
    CpuP,
    CpuE,
    Load,
    DiskFree,
}

const METRICS: usize = Metric::DiskFree as usize + 1;

/// Unbroken runs of (ms, value) chart points.
type Runs = Vec<Vec<(i64, f32)>>;

impl Metric {
    /// `None` when the sample does not carry the metric, as with swap-ins from an older breatherd.
    fn value(self, s: &Sample) -> Option<f32> {
        match self {
            Metric::MemUsed => Some(s.mem_used as f32),
            Metric::MemAvailable => Some(s.mem_available as f32),
            Metric::SwapinRate => s.swapin_rate,
            Metric::CpuP => Some(s.cpu_p),
            Metric::CpuE => Some(s.cpu_e),
            Metric::Load => Some(s.load1),
            Metric::DiskFree => Some(s.disk_free as f32),
        }
    }
}

/// Where a job stands, for the menubar: only running and frozen jobs can be stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveState {
    Running,
    Frozen,
    Stalled,
    Waiting,
}

/// A job someone may act on, most urgent first: frozen, stalled, running, then waiting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveJob {
    pub kind: String,
    pub project: Option<String>,
    pub target: JobRef,
    pub state: LiveState,
}

/// A queued job and how long it has waited, for notification rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingJob {
    pub id: u64,
    pub kind: String,
    pub waited_ms: u64,
}

/// A running queue job that has gone quiet, for notification rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StalledJob {
    pub id: u64,
    pub kind: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct MachineModel {
    rows: Vec<Row>,
    badge: Option<u32>,
    connected: bool,
    live: Vec<LiveJob>,
    folder_summary: String,
    used_short: Option<String>,
    zone: Option<Zone>,
    samples: Arc<[Sample]>,
    waiting: Vec<WaitingJob>,
    stalled: Vec<StalledJob>,
    /// For each finished run, the index of the run its list row is keyed by.
    recent_row: Vec<Option<usize>>,
    now_ms: i64,
    /// Series per metric, built on first use: the views ask on every render and mouse move.
    series: [OnceCell<Runs>; METRICS],
}

impl MachineModel {
    pub fn new(snap: &Snapshot, now_ms: i64) -> MachineModel {
        let mut rows = vec![Row {
            id: RowId::Overview,
            section: None,
            title: strings::OVERVIEW().to_string(),
            // The folder footer is hidden in the icon rail, so the summary lives here too.
            subtitle: summary(snap),
            trailing: String::new(),
            tone: Tone::Normal,
        }];
        rows.extend(running_rows(snap, now_ms));
        rows.extend(waiting_rows(snap));
        rows.extend(outside_rows(snap, now_ms));
        let groups = recent_groups(&snap.recent);
        rows.extend(recent_rows(&snap.recent, &groups, now_ms));
        let mut recent_row = vec![None; snap.recent.len()];
        for g in &groups {
            for &i in g {
                recent_row[i] = Some(g[0]);
            }
        }

        let live = live_jobs(snap);
        // Waiting and frozen jobs need someone; the menubar title counts them the same way.
        let pending = live
            .iter()
            .filter(|j| j.state != LiveState::Running)
            .count();
        let pending = u32::try_from(pending).unwrap_or(u32::MAX);

        MachineModel {
            rows,
            badge: (pending > 0).then_some(pending),
            connected: matches!(snap.link, Link::Connected),
            live,
            folder_summary: summary(snap),
            used_short: snap
                .samples
                .last()
                .map(|s| format!("{} GB", gb_num(s.mem_used))),
            zone: snap.samples.last().map(|s| s.zone),
            samples: snap.samples.clone(),
            waiting: snap
                .queue
                .waiting
                .iter()
                .map(|e| WaitingJob {
                    id: e.id,
                    kind: e.kind.clone(),
                    waited_ms: elapsed(now_ms, e.enqueued_ms),
                })
                .collect(),
            stalled: snap
                .queue
                .running
                .iter()
                .filter(|e| !queue_frozen(snap, e))
                .filter_map(|e| {
                    e.stalled.as_ref().map(|st| StalledJob {
                        id: e.id,
                        kind: e.kind.clone(),
                        reason: st.reason.clone(),
                    })
                })
                .collect(),
            recent_row,
            now_ms,
            series: Default::default(),
        }
    }

    /// The time this model was built for.
    pub fn now_ms(&self) -> i64 {
        self.now_ms
    }

    /// The finished run whose row lists run `index`, if it is listed at all.
    pub fn recent_row_for(&self, index: usize) -> Option<usize> {
        self.recent_row.get(index).copied().flatten()
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn badge(&self) -> Option<u32> {
        self.badge
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    pub fn live_jobs(&self) -> &[LiveJob] {
        &self.live
    }

    pub fn folder_summary(&self) -> String {
        self.folder_summary.clone()
    }

    /// Memory in use for the sidebar, such as `13.4 GB`; none before the first sample.
    pub fn used_short(&self) -> Option<String> {
        self.used_short.clone()
    }

    pub fn zone(&self) -> Option<Zone> {
        self.zone
    }

    pub fn waiting_jobs(&self) -> &[WaitingJob] {
        &self.waiting
    }

    /// Running queue jobs that went quiet; a frozen one is not listed.
    pub fn stalled_jobs(&self) -> &[StalledJob] {
        &self.stalled
    }

    /// Free disk bytes from the latest sample.
    pub fn disk_free(&self) -> Option<u64> {
        self.samples.last().map(|s| s.disk_free)
    }

    /// Unbroken runs of points, one per settled 30 s bucket: its samples averaged, drawn at
    /// the bucket's middle. The oldest and newest buckets are left out because the ring
    /// still drops and adds samples there, so a drawn point never moves. A bucket with no
    /// samples, or none carrying the metric, is a gap and starts a new run.
    pub fn series(&self, metric: Metric) -> Runs {
        self.series[metric as usize]
            .get_or_init(|| self.build_series(metric))
            .clone()
    }

    fn build_series(&self, metric: Metric) -> Runs {
        let buckets: Vec<(i64, Option<f32>)> = self
            .samples
            .chunk_by(|a, b| bucket(a) == bucket(b))
            .map(|chunk| (bucket(&chunk[0]), average(chunk, metric)))
            .collect();
        let settled = buckets
            .get(1..buckets.len().saturating_sub(1))
            .unwrap_or(&[]);
        let mut runs: Runs = Vec::new();
        let mut prev: Option<i64> = None;
        for &(at, value) in settled {
            let Some(value) = value else { continue };
            let point = (at * BUCKET_MS + BUCKET_MS / 2, value);
            match runs.last_mut() {
                Some(run) if prev == Some(at - 1) => run.push(point),
                _ => runs.push(vec![point]),
            }
            prev = Some(at);
        }
        runs
    }

    /// Keeps the selection when its row still exists, else falls back to the overview.
    pub fn select(&self, prev: &RowId) -> RowId {
        if self.rows.iter().any(|r| &r.id == prev) {
            prev.clone()
        } else {
            RowId::Overview
        }
    }
}

/// A running queue entry is frozen when breatherd froze the process it started.
fn queue_frozen(snap: &Snapshot, e: &QueueEntry) -> bool {
    job_for(&snap.jobs, e.id).is_some_and(|j| j.frozen)
}

fn live_jobs(snap: &Snapshot) -> Vec<LiveJob> {
    let queued = snap.queue.running.iter().map(|e| {
        let state = if queue_frozen(snap, e) {
            LiveState::Frozen
        } else if e.stalled.is_some() {
            LiveState::Stalled
        } else {
            LiveState::Running
        };
        (
            e.kind.clone(),
            e.project.clone(),
            JobRef::Queue(e.id),
            state,
        )
    });
    let outside = snap.jobs.iter().filter(|j| j.queue_id.is_none()).map(|j| {
        let state = if j.frozen {
            LiveState::Frozen
        } else {
            LiveState::Running
        };
        (j.kind.clone(), j.project.clone(), JobRef::Pid(j.pid), state)
    });
    let mut active: Vec<_> = queued.chain(outside).collect();
    // Stable sort keeps the arrival order inside each state.
    active.sort_by_key(|(_, _, _, state)| match state {
        LiveState::Frozen => 0,
        LiveState::Stalled => 1,
        _ => 2,
    });
    let waiting = snap.queue.waiting.iter().map(|e| LiveJob {
        kind: e.kind.clone(),
        project: e.project.clone(),
        target: JobRef::Queue(e.id),
        state: LiveState::Waiting,
    });
    active
        .into_iter()
        .map(|(kind, project, target, state)| LiveJob {
            kind,
            project,
            target,
            state,
        })
        .chain(waiting)
        .collect()
}
fn bucket(s: &Sample) -> i64 {
    s.ts_ms.div_euclid(BUCKET_MS)
}

/// The mean over a bucket's samples that carry the metric; `None` when none do.
fn average(chunk: &[Sample], metric: Metric) -> Option<f32> {
    let values: Vec<f32> = chunk.iter().filter_map(|s| metric.value(s)).collect();
    (!values.is_empty()).then(|| values.iter().sum::<f32>() / values.len() as f32)
}

fn summary(snap: &Snapshot) -> String {
    match snap.samples.last() {
        Some(s) => format!(
            "{} / {:.0} GB, {} {}",
            gb_num(s.mem_used),
            s.mem_total as f64 / 1_073_741_824.0,
            snap.queue.waiting.len(),
            strings::SEC_WAITING().to_lowercase()
        ),
        None => strings::BREATHERD_DOWN().to_string(),
    }
}

fn elapsed(now_ms: i64, started_ms: i64) -> u64 {
    u64::try_from(now_ms - started_ms).unwrap_or(0)
}

fn project_line(project: &Option<String>, bytes: u64) -> String {
    match project {
        Some(p) => format!("{p}, {}", gb(bytes)),
        None => gb(bytes),
    }
}

fn job_for(jobs: &[Job], id: u64) -> Option<&Job> {
    jobs.iter().find(|j| j.queue_id == Some(id))
}

fn running_rows(snap: &Snapshot, now_ms: i64) -> Vec<Row> {
    snap.queue
        .running
        .iter()
        .map(|e| {
            let job = job_for(&snap.jobs, e.id);
            let footprint = job.map_or(e.footprint, |j| j.footprint);
            let started = e
                .started_ms
                .or(job.map(|j| j.started_ms))
                .unwrap_or(e.enqueued_ms);
            let mut subtitle = project_line(&e.project, footprint);
            let (trailing, tone) = if queue_frozen(snap, e) {
                (strings::FROZEN().to_string(), Tone::Danger)
            } else if let Some(stall) = &e.stalled {
                subtitle = stall.reason.clone();
                let quiet = elapsed(now_ms, stall.since_ms) / 60_000;
                (
                    strings::STALLED_FOR()
                        .replace("{state}", strings::STALLED())
                        .replace("{n}", &quiet.to_string()),
                    Tone::Danger,
                )
            } else {
                (duration(elapsed(now_ms, started)), Tone::Muted)
            };
            Row {
                id: RowId::Queue(e.id),
                section: Some(strings::SEC_RUNNING()),
                title: e.kind.clone(),
                subtitle,
                trailing,
                tone,
            }
        })
        .collect()
}

fn waiting_rows(snap: &Snapshot) -> Vec<Row> {
    snap.queue
        .waiting
        .iter()
        .enumerate()
        .map(|(i, e)| Row {
            id: RowId::Queue(e.id),
            section: Some(strings::SEC_WAITING()),
            title: e.kind.clone(),
            subtitle: project_line(&e.project, waiting_cost(e)),
            trailing: wait_text(e, i),
            tone: Tone::Muted,
        })
        .collect()
}

// A waiting entry has not started, so its footprint is 0: show the expected cost.
fn waiting_cost(e: &QueueEntry) -> u64 {
    if e.footprint > 0 { e.footprint } else { e.cost }
}

fn wait_text(e: &QueueEntry, index: usize) -> String {
    let pos = e.position.map_or(index + 1, |p| p as usize);
    match e.eta_ms {
        Some(eta) => format!("#{pos}, ~{}", duration(eta)),
        None => format!("#{pos}"),
    }
}

fn outside_rows(snap: &Snapshot, now_ms: i64) -> Vec<Row> {
    snap.jobs
        .iter()
        .filter(|j| j.queue_id.is_none())
        .map(|j| {
            let (trailing, tone) = if j.frozen {
                (strings::FROZEN().to_string(), Tone::Danger)
            } else if j.flagged {
                (strings::FLAGGED().to_string(), Tone::Warn)
            } else {
                (duration(elapsed(now_ms, j.started_ms)), Tone::Muted)
            };
            Row {
                id: RowId::Pid(j.pid),
                section: Some(strings::SEC_OUTSIDE()),
                title: j.kind.clone(),
                subtitle: project_line(&j.project, j.footprint),
                trailing,
                tone,
            }
        })
        .collect()
}

/// Finished runs grouped by (kind, project), newest group first; each group holds indexes
/// into `recent`, newest first. Only the first `RECENT_ROWS` groups are kept.
fn recent_groups(recent: &[FinishedRun]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..recent.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(recent[i].ended_ms));
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for i in order {
        let r = &recent[i];
        let same = |g: &&mut Vec<usize>| {
            let head = &recent[g[0]];
            head.kind == r.kind && head.project == r.project
        };
        match groups.iter_mut().find(same) {
            Some(g) => g.push(i),
            None => groups.push(vec![i]),
        }
    }
    groups.truncate(RECENT_ROWS);
    groups
}

/// breatherd's run history in display order: newest first by end time.
pub fn newest_first(mut runs: Vec<FinishedRun>) -> Vec<FinishedRun> {
    runs.sort_by_key(|r| std::cmp::Reverse(r.ended_ms));
    runs
}

fn exit_code(run: &FinishedRun) -> Option<i32> {
    run.queued.as_ref().and_then(|q| q.exit_code)
}

fn recent_rows(recent: &[FinishedRun], groups: &[Vec<usize>], now_ms: i64) -> Vec<Row> {
    groups
        .iter()
        .map(|g| {
            let head = g[0];
            let r = &recent[head];
            let took = duration(elapsed(r.ended_ms, r.started_ms));
            let runs = if g.len() > 1 {
                format!(
                    "{} {}, {} {took}",
                    g.len(),
                    strings::TIMES(),
                    strings::LAST()
                )
            } else {
                took
            };
            let (trailing, tone) = match exit_code(r) {
                Some(code) if code != 0 => (format!("{} {code}", strings::FAILED()), Tone::Danger),
                _ => (
                    format!(
                        "{} {}",
                        duration(elapsed(now_ms, r.ended_ms)),
                        strings::AGO()
                    ),
                    Tone::Muted,
                ),
            };
            Row {
                id: RowId::Recent(head),
                section: Some(strings::SEC_RECENT()),
                title: r.kind.clone(),
                subtitle: match &r.project {
                    Some(p) => format!("{p}, {runs}"),
                    None => runs,
                },
                trailing,
                tone,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use breather_proto::{
        Origin, Pressure, QueueEntry, QueueView, RunContext, RunSummary, Sample, Zone,
    };

    use super::{LiveState, MachineModel, Metric, RowId, Tone};
    use crate::machine::source::{Link, Snapshot};
    use crate::strings;

    const GIB: u64 = 1_073_741_824;

    fn snap() -> Snapshot {
        Snapshot {
            samples: Arc::default(),
            jobs: Vec::new(),
            queue: QueueView::default(),
            recent: Vec::new(),
            costs: Vec::new(),
            freeze_enabled: None,
            link: Link::Connected,
        }
    }

    fn sample(ts_ms: i64, used: u64) -> Sample {
        Sample {
            ts_ms,
            mem_total: 16 * GIB,
            mem_used: used,
            mem_available: 16 * GIB - used,
            mem_compressed: 0,
            swap_used: 0,
            pressure: Pressure::Normal,
            cpu_p: 1.0,
            cpu_e: 2.0,
            load1: 3.0,
            disk_free: 100,
            swapin_rate: None,
            decompression_rate: None,
            swapin_avg: None,
            zone_reasons: Vec::new(),
            zone: Zone::Green,
        }
    }

    fn entry(id: u64, kind: &str, started: Option<i64>) -> QueueEntry {
        QueueEntry {
            id,
            kind: kind.to_string(),
            project: Some("breather".to_string()),
            command: String::new(),
            session: None,
            context: RunContext::Terminal,
            enqueued_ms: 0,
            started_ms: started,
            cost: GIB,
            footprint: 2 * GIB,
            peak: 0,
            position: None,
            eta_ms: None,
            admitted: None,
            stalled: None,
        }
    }

    fn job(pid: i32, queue_id: Option<u64>) -> breather_proto::Job {
        breather_proto::Job {
            pid,
            kind: "tsc".to_string(),
            project: None,
            cwd: String::new(),
            argv: Vec::new(),
            origin: Origin::Terminal,
            started_ms: 0,
            footprint: GIB,
            peak: 0,
            queue_id,
            session: None,
            frozen: false,
            flagged: false,
        }
    }

    fn finished(code: Option<i32>) -> breather_proto::FinishedRun {
        breather_proto::FinishedRun {
            kind: "vitest".to_string(),
            project: Some("breather".to_string()),
            origin: Origin::Terminal,
            argv: Vec::new(),
            cwd: String::new(),
            started_ms: 0,
            ended_ms: 240_000,
            peak: 0,
            session: None,
            queued: code.map(|c| RunSummary {
                id: 1,
                session: None,
                waited_ms: 0,
                ran_ms: 0,
                peak: 0,
                exit_code: Some(c),
                stopped: false,
                started_by_timeout: false,
                hint: None,
                stalled_ms: 0,
            }),
        }
    }

    #[test]
    fn sections_in_order_and_empty_omitted() {
        let mut s = snap();
        s.recent = vec![finished(Some(0))];
        s.queue.running = vec![entry(1, "build", Some(0))];
        s.queue.waiting = vec![entry(2, "tsc", None)];
        s.jobs = vec![job(77, None), job(5, Some(1))];
        let m = MachineModel::new(&s, 45_000);
        let ids: Vec<_> = m.rows().iter().map(|r| r.id.clone()).collect();
        assert_eq!(
            ids,
            [
                RowId::Overview,
                RowId::Queue(1),
                RowId::Queue(2),
                RowId::Pid(77),
                RowId::Recent(0)
            ]
        );
        // Only a flagged, frozen or failed job colours its trailing text.
        assert!(m.rows()[1..4].iter().all(|r| r.tone == Tone::Muted));
        // The queue-bound job uses its own footprint and elapsed time.
        assert_eq!(m.rows()[1].subtitle, "breather, 1.0 GB");
        assert_eq!(m.rows()[1].trailing, "45 s");

        let empty = MachineModel::new(&snap(), 0);
        assert_eq!(empty.rows().len(), 1);
        assert_eq!(empty.rows()[0].title, strings::OVERVIEW());
        assert_eq!(empty.rows()[0].subtitle, strings::BREATHERD_DOWN());
    }

    #[test]
    fn waiting_row_shows_position_and_eta() {
        let mut s = snap();
        let mut e = entry(2, "tsc", None);
        e.position = Some(3);
        e.eta_ms = Some(240_000);
        let mut no_eta = entry(3, "tsc", None);
        no_eta.position = Some(4);
        s.queue.waiting = vec![e, no_eta];
        let m = MachineModel::new(&s, 0);
        assert_eq!(m.rows()[1].trailing, "#3, ~4 min");
        assert_eq!(m.rows()[2].trailing, "#4");
    }

    #[test]
    fn badge_counts_waiting_and_frozen() {
        assert_eq!(MachineModel::new(&snap(), 0).badge(), None);
        let mut s = snap();
        s.queue.waiting = vec![entry(2, "tsc", None)];
        let mut frozen = job(9, None);
        frozen.frozen = true;
        s.jobs = vec![frozen];
        let m = MachineModel::new(&s, 0);
        assert_eq!(m.badge(), Some(2));
        assert_eq!(m.rows()[2].trailing, "frozen");
        assert_eq!(m.rows()[2].tone, Tone::Danger);
    }

    #[test]
    fn a_frozen_queue_job_is_frozen_on_every_surface() {
        let mut s = snap();
        s.queue.running = vec![entry(1, "build", Some(0))];
        let mut frozen = job(5, Some(1));
        frozen.frozen = true;
        s.jobs = vec![frozen];
        let m = MachineModel::new(&s, 45_000);
        assert_eq!(m.live_jobs()[0].state, LiveState::Frozen);
        assert_eq!(m.badge(), Some(1));
        let row = m
            .rows()
            .iter()
            .find(|r| r.id == RowId::Queue(1))
            .expect("the queue row");
        assert_eq!(row.trailing, strings::FROZEN());
        assert_eq!(row.tone, Tone::Danger);
    }

    fn stalled_entry(id: u64, since_ms: i64) -> QueueEntry {
        let mut e = entry(id, "build", Some(0));
        e.stalled = Some(breather_proto::Stall {
            since_ms,
            reason: "docker pull node:24".to_string(),
        });
        e
    }

    #[test]
    fn stalled_queue_job_shows_reason_and_quiet_minutes() {
        let mut s = snap();
        s.queue.running = vec![stalled_entry(1, 18 * 60_000)];
        let m = MachineModel::new(&s, 30 * 60_000);
        let row = &m.rows()[1];
        assert_eq!(row.trailing, "Stalled: no progress for 12 min");
        assert!(row.subtitle.contains("docker pull node:24"));
        assert_eq!(row.tone, Tone::Danger);
        assert_eq!(m.live_jobs()[0].state, LiveState::Stalled);
    }

    #[test]
    fn badge_counts_stalled_jobs() {
        let mut s = snap();
        s.queue.running = vec![entry(1, "tsc", Some(0)), stalled_entry(2, 0)];
        let m = MachineModel::new(&s, 60_000);
        assert_eq!(m.badge(), Some(1));
        assert_eq!(m.live_jobs()[0].target, breather_proto::JobRef::Queue(2));
        assert_eq!(m.live_jobs()[1].state, LiveState::Running);
    }

    #[test]
    fn frozen_wins_over_stalled() {
        let mut s = snap();
        s.queue.running = vec![stalled_entry(1, 0)];
        let mut frozen = job(5, Some(1));
        frozen.frozen = true;
        s.jobs = vec![frozen];
        let m = MachineModel::new(&s, 60_000);
        assert_eq!(m.live_jobs()[0].state, LiveState::Frozen);
        assert_eq!(m.rows()[1].trailing, strings::FROZEN());
        assert!(m.stalled_jobs().is_empty());
    }

    #[test]
    fn folder_summary_text() {
        let mut s = snap();
        s.samples = vec![sample(0, 11 * GIB + GIB / 2)].into();
        s.queue.waiting = vec![entry(2, "tsc", None)];
        assert_eq!(
            MachineModel::new(&s, 0).folder_summary(),
            "11.5 / 16 GB, 1 queued"
        );
        assert_eq!(MachineModel::new(&s, 0).zone(), Some(Zone::Green));
        assert_eq!(MachineModel::new(&snap(), 0).zone(), None);
    }

    #[test]
    fn an_empty_bucket_breaks_the_series() {
        let mut s = snap();
        // Buckets 0, 1, 3 and 4 hold samples, bucket 2 (60..90 s) none.
        s.samples = vec![
            sample(1_000, 1),
            sample(31_000, 1),
            sample(95_000, 1),
            sample(125_000, 1),
        ]
        .into();
        let runs = MachineModel::new(&s, 0).series(Metric::MemUsed);
        assert_eq!(runs, [vec![(45_000, 1.0)], vec![(105_000, 1.0)]]);
        // 49 s apart but in neighbouring buckets: no gap.
        s.samples = vec![
            sample(25_000, 1),
            sample(31_000, 1),
            sample(80_000, 1),
            sample(95_000, 1),
        ]
        .into();
        assert_eq!(MachineModel::new(&s, 0).series(Metric::MemUsed).len(), 1);
    }

    #[test]
    fn missing_swapin_rates_break_the_series() {
        let mut s = snap();
        // Buckets 0..=5, rates everywhere but bucket 2: settled buckets 1..=4 give two runs.
        s.samples = (0..6)
            .map(|b| {
                let mut x = sample(b * 30_000 + 1_000, 1);
                x.swapin_rate = (b != 2).then_some(64.0);
                x
            })
            .collect();
        let runs = MachineModel::new(&s, 0).series(Metric::SwapinRate);
        assert_eq!(
            runs,
            [vec![(45_000, 64.0)], vec![(105_000, 64.0), (135_000, 64.0)]]
        );
    }

    #[test]
    fn a_full_hour_draws_every_settled_bucket() {
        let mut s = snap();
        s.samples = (0..3_600).map(|i| sample(i * 1_000, GIB)).collect();
        let runs = MachineModel::new(&s, 0).series(Metric::MemUsed);
        assert_eq!(runs.len(), 1);
        // 120 buckets less the oldest and the newest, which may still change.
        assert_eq!(runs[0].len(), 118);
        assert!(runs[0].windows(2).all(|w| w[1].0 - w[0].0 == 30_000));
    }

    #[test]
    fn buckets_average_their_samples() {
        let mut s = snap();
        s.samples = (0..90)
            .map(|i| sample(i * 1_000, (i / 30) as u64 * 10))
            .collect();
        let runs = MachineModel::new(&s, 0).series(Metric::MemUsed);
        assert_eq!(runs, [vec![(45_000, 10.0)]]);
    }

    #[test]
    fn drawn_points_stay_put_as_samples_come_and_go() {
        let mut s = snap();
        // A full ring at 1 s a sample, then one more second: the newest bucket gains a
        // sample and the oldest loses one, as breatherd's ring does.
        let ring = |from: i64| -> Vec<Sample> {
            (from..from + 3_600)
                .map(|i| sample(i * 1_000, (i * 7 % 13) as u64))
                .collect()
        };
        s.samples = ring(10).into();
        let before = MachineModel::new(&s, 0).series(Metric::MemUsed);
        s.samples = ring(11).into();
        let after = MachineModel::new(&s, 0).series(Metric::MemUsed);
        assert_eq!(before, after);
    }

    #[test]
    fn selected_job_gone_selects_overview() {
        let mut s = snap();
        s.queue.running = vec![entry(1, "build", Some(0))];
        let m = MachineModel::new(&s, 0);
        assert_eq!(m.select(&RowId::Queue(1)), RowId::Queue(1));
        let gone = MachineModel::new(&snap(), 0);
        assert_eq!(gone.select(&RowId::Queue(1)), RowId::Overview);
        assert_eq!(gone.select(&RowId::Recent(0)), RowId::Overview);
    }

    fn run(
        kind: &str,
        project: &str,
        ended_ms: i64,
        code: Option<i32>,
    ) -> breather_proto::FinishedRun {
        let mut r = finished(code);
        r.kind = kind.to_string();
        r.project = Some(project.to_string());
        r.started_ms = ended_ms - 43_000;
        r.ended_ms = ended_ms;
        r
    }

    #[test]
    fn repeated_runs_collapse_into_one_row() {
        let mut s = snap();
        let now = 10_000_000;
        s.recent = (0..16)
            .map(|i| {
                run(
                    "cargo-build",
                    "breather",
                    now - 180_000 - i * 240_000,
                    Some(0),
                )
            })
            .collect();
        s.recent
            .insert(2, run("vitest", "breather", now - 600_000, Some(2)));
        s.recent
            .insert(3, run("cargo-build", "web-app", now - 700_000, None));
        let m = MachineModel::new(&s, now);
        let recent: Vec<_> = m.rows().iter().skip(1).collect();
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0].id, RowId::Recent(0));
        assert_eq!(recent[0].title, "cargo-build");
        assert_eq!(recent[0].subtitle, "breather, 16 runs, last 43 s");
        assert_eq!(recent[0].trailing, "3 min ago");
        assert_eq!(recent[0].tone, Tone::Muted);
        // A failed run says so instead of its age.
        assert_eq!(recent[1].id, RowId::Recent(2));
        assert_eq!(recent[1].trailing, "exit 2");
        assert_eq!(recent[1].tone, Tone::Danger);
        // Same kind, another project: its own row; a single run shows only its duration.
        assert_eq!(recent[2].subtitle, "web-app, 43 s");
        assert_eq!(recent[2].trailing, "11 min ago");
        // Every run maps to the row it is folded into.
        assert_eq!(m.recent_row_for(5), Some(0));
        assert_eq!(m.recent_row_for(3), Some(3));
        assert_eq!(m.recent_row_for(99), None);
    }

    #[test]
    fn history_sorts_newest_first() {
        let ends = [660_000, 900_000, 1_260_000, 1_140_000, 1_380_000];
        let runs = ends
            .iter()
            .map(|e| run("cargo-build", "breather", -*e, Some(0)))
            .collect();
        let got: Vec<i64> = super::newest_first(runs)
            .iter()
            .map(|r| -r.ended_ms)
            .collect();
        assert_eq!(got, [660_000, 900_000, 1_140_000, 1_260_000, 1_380_000]);
    }

    #[test]
    fn at_most_eight_recent_rows() {
        let mut s = snap();
        s.recent = (0..12)
            .map(|i| {
                run(
                    &format!("kind{i}"),
                    "breather",
                    1_000_000 - i * 1_000,
                    Some(0),
                )
            })
            .collect();
        let m = MachineModel::new(&s, 1_000_000);
        assert_eq!(m.rows().len(), 1 + 8);
        assert_eq!(m.recent_row_for(7), Some(7));
        assert_eq!(m.recent_row_for(8), None);
    }

    #[test]
    fn disconnected_link_is_not_required_for_rows() {
        let mut s = snap();
        s.link = Link::Disconnected {
            last_ok_ms: None,
            retry_in: Duration::from_secs(1),
        };
        assert_eq!(
            MachineModel::new(&s, 0).folder_summary(),
            strings::BREATHERD_DOWN()
        );
    }

    #[test]
    fn waiting_jobs_carry_wait_and_disk_free() {
        let mut s = snap();
        s.samples = vec![sample(0, GIB)].into();
        let mut e = entry(7, "build", None);
        e.enqueued_ms = 1_000;
        s.queue.waiting = vec![e];
        let m = MachineModel::new(&s, 61_000);
        assert_eq!(m.waiting_jobs().len(), 1);
        assert_eq!(m.waiting_jobs()[0].id, 7);
        assert_eq!(m.waiting_jobs()[0].waited_ms, 60_000);
        assert_eq!(m.disk_free(), Some(100));
        assert_eq!(MachineModel::new(&snap(), 0).disk_free(), None);
    }

    #[test]
    fn the_model_shares_the_snapshot_samples() {
        let mut s = snap();
        s.samples = vec![sample(0, GIB)].into();
        let m = MachineModel::new(&s, 0);
        assert!(Arc::ptr_eq(&m.samples, &s.samples));
    }
}
