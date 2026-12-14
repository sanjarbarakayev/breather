mod frame;
pub mod inbox;
pub mod storage;

use std::str::FromStr;

use serde::{Deserialize, Serialize};

pub use frame::{MAX_FRAME, read_frame, write_frame};

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Pressure {
    Normal,
    Warn,
    Critical,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Zone {
    Green,
    Yellow,
    Red,
}

/// Why a sample is in its zone; declared order is display and priority order.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ZoneReason {
    Critical,
    Swapins,
    AvailableRed,
    AvailableYellow,
    /// A reason added by a newer breatherd; shown neutrally, never sets a zone.
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReasonMinutes {
    pub reason: ZoneReason,
    pub minutes: u32,
}

/// Minutes per zone for one local day, from the one-minute rows.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ZoneDay {
    /// Local `YYYY-MM-DD`.
    pub day: String,
    pub green_min: u32,
    pub yellow_min: u32,
    pub red_min: u32,
    pub red_reasons: Vec<ReasonMinutes>,
    pub yellow_reasons: Vec<ReasonMinutes>,
    /// Red or yellow minutes written before reasons were stored.
    pub unrecorded_min: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Sample {
    pub ts_ms: i64,
    pub mem_total: u64,
    pub mem_used: u64,
    pub mem_available: u64,
    pub mem_compressed: u64,
    pub swap_used: u64,
    pub pressure: Pressure,
    pub cpu_p: f32,
    pub cpu_e: f32,
    pub load1: f32,
    pub disk_free: u64,
    pub zone: Zone,
    /// Pages per second swapped in since the previous sample.
    #[serde(default)]
    pub swapin_rate: Option<f32>,
    /// Pages per second decompressed since the previous sample.
    #[serde(default)]
    pub decompression_rate: Option<f32>,
    /// Swap-ins per second averaged over 30 s, the value the red rule reads.
    #[serde(default)]
    pub swapin_avg: Option<f32>,
    #[serde(default)]
    pub zone_reasons: Vec<ZoneReason>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Claude,
    Editor,
    GitHook,
    Terminal,
    Other,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Job {
    pub pid: i32,
    pub kind: String,
    pub project: Option<String>,
    pub cwd: String,
    pub argv: Vec<String>,
    pub origin: Origin,
    pub started_ms: i64,
    pub footprint: u64,
    pub peak: u64,
    #[serde(default)]
    pub queue_id: Option<u64>,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub frozen: bool,
    #[serde(default)]
    pub flagged: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct FinishedRun {
    pub kind: String,
    pub project: Option<String>,
    pub origin: Origin,
    pub argv: Vec<String>,
    pub cwd: String,
    pub started_ms: i64,
    pub ended_ms: i64,
    pub peak: u64,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub queued: Option<RunSummary>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CostRow {
    pub kind: String,
    pub project: Option<String>,
    pub runs: u32,
    pub p90_peak: u64,
    #[serde(default)]
    pub p50_ms: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunContext {
    Interactive,
    Subagent,
    Headless,
    Terminal,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AdmitReason {
    Fits,
    NotStarved,
    Allowed,
    Timeout,
}

/// A job named on the command line: a queue id (`12`) or a process id (`pid:4242`).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobRef {
    Queue(u64),
    Pid(i32),
}

impl FromStr for JobRef {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = || format!("expected a queue id or pid:<n>, got `{s}`");
        match s.strip_prefix("pid:") {
            Some(pid) => pid.parse().map(JobRef::Pid).map_err(|_| bad()),
            None => s.parse().map(JobRef::Queue).map_err(|_| bad()),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct EnqueueReq {
    pub argv: Vec<String>,
    pub cwd: String,
    pub session: Option<String>,
    pub context: RunContext,
    pub max_wait_ms: Option<u64>,
    pub client_pid: i32,
    #[serde(default)]
    pub mode: EnqueueMode,
    /// Claude's id for the Bash call a reservation is for; its Post hook ends the reservation.
    #[serde(default)]
    pub tool_use_id: Option<String>,
}

/// `Run`: the client runs the command itself (`breather run`). `Reserve`: the client only waits for
/// the slot (Claude's hook); the daemon ties the session's heavy job to it once it starts.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EnqueueMode {
    #[default]
    Run,
    Reserve,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct QueueEntry {
    pub id: u64,
    pub kind: String,
    pub project: Option<String>,
    /// Redacted, at most 120 characters.
    pub command: String,
    pub session: Option<String>,
    pub context: RunContext,
    pub enqueued_ms: i64,
    pub started_ms: Option<i64>,
    pub cost: u64,
    pub footprint: u64,
    pub peak: u64,
    /// 1-based while waiting.
    pub position: Option<u32>,
    pub eta_ms: Option<u64>,
    pub admitted: Option<AdmitReason>,
    #[serde(default)]
    pub stalled: Option<Stall>,
}

/// A running job that has made no progress for a full quiet window.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Stall {
    pub since_ms: i64,
    pub reason: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct QueueView {
    pub running: Vec<QueueEntry>,
    pub waiting: Vec<QueueEntry>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RunSummary {
    pub id: u64,
    pub session: Option<String>,
    pub waited_ms: u64,
    pub ran_ms: u64,
    pub peak: u64,
    pub exit_code: Option<i32>,
    pub stopped: bool,
    pub started_by_timeout: bool,
    pub hint: Option<String>,
    #[serde(default)]
    pub stalled_ms: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Preview {
    pub kind: String,
    pub project: Option<String>,
    pub cost: u64,
    /// 0 means it would start now.
    pub position: u32,
    pub ahead: Option<QueueEntry>,
    pub eta_ms: Option<u64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum RunEvent {
    Queued {
        /// The queue id `breather allow` and `breather stop` take.
        id: u64,
        position: u32,
        ahead: Option<QueueEntry>,
        eta_ms: Option<u64>,
    },
    Admitted {
        id: u64,
        reason: AdmitReason,
    },
    Tick,
    Stopped,
    Summary(RunSummary),
    /// Sent to a `Reserve` stream just before `Admitted`: the session's pending notices.
    Notices(Vec<String>),
    Stalled {
        since_ms: i64,
        reason: String,
    },
    Resumed,
}

/// What a storage run does; breatherd spawns `breather storage <verb>` through its queue.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum StorageVerb {
    Scan,
    Clean,
    /// `breather storage clean --dry-run`: what a clean would do, changing nothing.
    DryRun,
    Act {
        path: String,
        action: storage::Action,
    },
}

/// The storage run breatherd holds now, for Breather.app to show and stop.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct StorageNow {
    pub verb: StorageVerb,
    /// When breatherd spawned it.
    pub since_ms: i64,
    /// The queue id `Stop` takes; `None` until `breather run` has enqueued it.
    pub queue_id: Option<u64>,
    pub state: StorageRunState,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum StorageRunState {
    /// Spawned, not yet in the queue.
    Starting,
    Queued {
        position: u32,
        eta_ms: Option<u64>,
    },
    Running {
        started_ms: i64,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Status,
    /// Zone minutes per local day over the last `days` days.
    Zones {
        days: u32,
    },
    Samples {
        since_ms: i64,
    },
    Jobs,
    /// Run history of one kind; `project: None` matches runs without a project.
    Runs {
        kind: String,
        project: Option<String>,
        limit: u32,
    },
    Costs,
    Enqueue(EnqueueReq),
    Started {
        id: u64,
        child_pid: i32,
        child_started_ms: i64,
    },
    Finished {
        id: u64,
        exit_code: i32,
    },
    Queue,
    Preview {
        line: String,
        cwd: String,
        context: RunContext,
    },
    Stop {
        target: JobRef,
    },
    Allow {
        id: u64,
    },
    /// `None` resumes every frozen job.
    Resume {
        target: Option<JobRef>,
    },
    Freeze {
        enabled: Option<bool>,
    },
    /// From a Post hook, `tool_use_id` also ends that call's reservation if no job took it.
    Notices {
        session: String,
        #[serde(default)]
        tool_use_id: Option<String>,
    },
    /// The newest Scan, Clean or DryRun report, bounded (`Report::bounded`).
    StorageReport,
    /// Summaries of the newest storage runs, newest first; `limit` is clamped to 1..=20.
    StorageLog {
        limit: u32,
    },
    /// From `breather storage`: its finished report.
    StorageWrite(storage::Report),
    /// Reads automatic storage runs, or turns them on or off; off by default.
    StorageAuto {
        enabled: Option<bool>,
    },
    /// Reads or sets whether the user has reviewed a dry run; until then Breather.app offers
    /// only dry runs and breatherd refuses a requested clean. Off by default.
    StorageReviewed {
        reviewed: Option<bool>,
    },
    /// Starts a storage run through the queue; refused while one is queued or running.
    StorageRun {
        verb: StorageVerb,
    },
    /// The storage run queued or running now → `StorageNow`.
    StorageNow,
    /// Stops the storage run breatherd holds now (never a job named by a client's id) → `Done`.
    StorageStop,
    /// From `breather hook`: one Claude hook call → `Done`.
    InboxReport(inbox::InboxEvent),
    /// The sessions and PRs that wait on the user → `Inbox`.
    Inbox,
    /// Moves a row to the seen list until it changes → `Done`.
    InboxSeen {
        key: String,
    },
    /// Reads or sets the shape recorder for hook inputs; off by default.
    InboxRecord {
        enabled: Option<bool>,
    },
    /// Hides (or shows again) one repo's PRs in the Inbox; GitHub itself is untouched → `Done`.
    InboxHideRepo {
        repo: String,
        hidden: bool,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
// Adjacent tagging: internal tagging cannot serialize the newtype variants (Vec, String).
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Response {
    Zones(Vec<ZoneDay>),
    Status {
        sample: Option<Sample>,
        jobs: Vec<Job>,
        #[serde(default)]
        queue: QueueView,
        #[serde(default)]
        inbox: inbox::InboxSummary,
    },
    Samples(Vec<Sample>),
    Jobs {
        running: Vec<Job>,
        recent: Vec<FinishedRun>,
    },
    /// Newest first.
    Runs(Vec<FinishedRun>),
    Costs(Vec<CostRow>),
    Error(String),
    Event(RunEvent),
    Queue(QueueView),
    /// `None` means the command is not heavy.
    Preview(Option<Preview>),
    Done(String),
    Freeze {
        enabled: bool,
        frozen: Vec<Job>,
    },
    Notices(Vec<String>),
    StorageReport(Option<storage::Report>),
    /// Newest first.
    StorageLog(Vec<storage::ReportSummary>),
    StorageAuto {
        enabled: bool,
    },
    StorageReviewed {
        reviewed: bool,
    },
    StorageNow(Option<StorageNow>),
    Inbox(inbox::InboxList),
    InboxRecord {
        enabled: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::inbox::*;
    use super::*;

    #[test]
    fn old_sample_json_still_parses() {
        let json = r#"{"ts_ms":1,"mem_total":2,"mem_used":1,"mem_available":1,
            "mem_compressed":0,"swap_used":0,"pressure":"normal","cpu_p":0.0,
            "cpu_e":0.0,"load1":0.0,"disk_free":3,"zone":"green"}"#;
        let s: Sample = serde_json::from_str(json).unwrap();
        assert_eq!(s.swapin_rate, None);
        assert_eq!(s.decompression_rate, None);
        assert_eq!(s.swapin_avg, None);
        assert!(s.zone_reasons.is_empty());
    }

    #[test]
    fn reasons_from_a_newer_breatherd_parse_as_unknown() {
        let r: Vec<ZoneReason> = serde_json::from_str(r#"["swapins","thermal"]"#).unwrap();
        assert_eq!(r, vec![ZoneReason::Swapins, ZoneReason::Unknown]);
        let json = r#"{"ts_ms":1,"mem_total":2,"mem_used":1,"mem_available":1,
            "mem_compressed":0,"swap_used":0,"pressure":"normal","cpu_p":0.0,
            "cpu_e":0.0,"load1":0.0,"disk_free":3,"zone":"red","zone_reasons":["thermal"]}"#;
        let s: Sample = serde_json::from_str(json).unwrap();
        assert_eq!(s.zone_reasons, vec![ZoneReason::Unknown]);
    }

    #[test]
    fn zone_orders_green_yellow_red() {
        assert!(Zone::Green < Zone::Yellow && Zone::Yellow < Zone::Red);
        assert_eq!(Zone::Green.max(Zone::Red), Zone::Red);
    }

    fn event() -> InboxEvent {
        InboxEvent {
            event: HookEvent::PermissionRequest,
            session_id: "a".into(),
            cwd: "/x".into(),
            agent_id: None,
            notification_type: Some("permission_prompt".into()),
            tool_name: Some("Bash".into()),
            pid: Some(1),
            parent_pid: Some(2),
            keys: vec!["cwd".into(), "session_id".into()],
        }
    }

    #[test]
    fn inbox_requests_round_trip() {
        let requests = [
            Request::InboxReport(event()),
            Request::Inbox,
            Request::InboxSeen { key: "s:a".into() },
            Request::InboxRecord {
                enabled: Some(true),
            },
            Request::InboxHideRepo {
                repo: "o/r".into(),
                hidden: true,
            },
        ];
        for r in requests {
            let back: Request = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
            assert_eq!(back, r);
        }
        let row = InboxRow::Pr(PrRow {
            key: "pr:o/r#1".into(),
            repo: "o/r".into(),
            number: 1,
            title: "t".into(),
            url: "u".into(),
            reason: PrReason::ChangesRequested,
            since_ms: 5,
        });
        let responses = [
            Response::Inbox(InboxList {
                rows: vec![row.clone()],
                seen: vec![row],
                github: GithubStatus::Ok { fetched_ms: 9 },
                hidden_repos: vec!["o/x".into()],
            }),
            Response::InboxRecord { enabled: false },
            Response::Status {
                sample: None,
                jobs: vec![],
                queue: QueueView::default(),
                inbox: InboxSummary {
                    action: 2,
                    permissions: vec![PermissionWait {
                        key: "s:a".into(),
                        since_ms: 3,
                        title: "t".into(),
                        tool: None,
                    }],
                },
            },
        ];
        for r in responses {
            let back: Response = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
            assert_eq!(back, r);
        }
    }

    #[test]
    fn old_status_json_still_parses() {
        let json = r#"{"type":"status","data":{"sample":null,"jobs":[]}}"#;
        let Response::Status { inbox, .. } = serde_json::from_str(json).unwrap() else {
            panic!("not a status");
        };
        assert_eq!(inbox, InboxSummary::default());
    }
}
