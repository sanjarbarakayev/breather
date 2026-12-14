use std::fmt::Write;

use breather_proto::inbox::{GithubStatus, InboxList, InboxRow, PrReason, SessionState};
use breather_proto::{
    AdmitReason, CostRow, FinishedRun, Job, Origin, QueueEntry, QueueView, ReasonMinutes,
    RunSummary, Sample, Zone, ZoneDay, ZoneReason,
};

pub const NOT_RUNNING: &str = "breatherd is not running; running without a slot";
pub const LOST_WAITING: &str = "lost breatherd; running without a slot";
pub const LOST_RUNNING: &str = "lost breatherd; the command keeps running";
pub const STOPPED: &str = "stopped by the user";

/// Memory in binary GB, as macOS reports it and the zones count it; disk stays decimal.
pub(crate) fn gb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / (1u64 << 30) as f64)
}

pub(crate) fn zone(z: Zone) -> &'static str {
    match z {
        Zone::Green => "green",
        Zone::Yellow => "yellow",
        Zone::Red => "red",
    }
}

fn origin(o: Origin) -> &'static str {
    match o {
        Origin::Claude => "claude",
        Origin::Editor => "editor",
        Origin::GitHook => "git_hook",
        Origin::Terminal => "terminal",
        Origin::Other => "other",
    }
}

pub(crate) fn minutes(from_ms: i64, to_ms: i64) -> i64 {
    (to_ms - from_ms).max(0) / 60_000
}

pub(crate) fn project(p: &Option<String>) -> &str {
    p.as_deref().unwrap_or("-")
}

fn job_text(j: &Job, now_ms: i64) -> String {
    format!(
        "{} {} {} GB {} min {}",
        j.kind,
        project(&j.project),
        gb(j.footprint),
        minutes(j.started_ms, now_ms),
        origin(j.origin)
    )
}

fn job_line(j: &Job, now_ms: i64) -> String {
    format!("{}\n", job_text(j, now_ms))
}

/// Whole minutes, rounded up, so a short wait never reads as zero.
pub(crate) fn minutes_up(ms: u64) -> u64 {
    ms.div_ceil(60_000).max(1)
}

/// `45s`, `1m12s`, `6m03s`.
fn duration(ms: u64) -> String {
    let secs = ms / 1000;
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m{:02}s", secs / 60, secs % 60)
    }
}

fn queue_line(queue: &QueueView) -> String {
    format!(
        "queue: {} running, {} waiting\n",
        queue.running.len(),
        queue.waiting.len()
    )
}

fn reason(r: ZoneReason) -> &'static str {
    match r {
        ZoneReason::Critical => "critical",
        ZoneReason::Swapins => "swapins",
        ZoneReason::AvailableRed => "available_red",
        ZoneReason::AvailableYellow => "available_yellow",
        ZoneReason::Unknown => "unknown",
    }
}

fn zone_with_reasons(sample: &Sample) -> String {
    if sample.zone_reasons.is_empty() {
        return zone(sample.zone).to_string();
    }
    let names: Vec<&str> = sample.zone_reasons.iter().map(|r| reason(*r)).collect();
    format!("{} ({})", zone(sample.zone), names.join(", "))
}

fn reason_line(label: &str, reasons: &[ReasonMinutes]) -> String {
    if reasons.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = reasons
        .iter()
        .map(|r| format!("{} {} min", reason(r.reason), r.minutes))
        .collect();
    format!("  {label}: {}\n", parts.join(", "))
}

pub fn zones(days: &[ZoneDay]) -> String {
    if days.is_empty() {
        return "no samples recorded\n".to_string();
    }
    let mut out = String::new();
    for d in days {
        let _ = writeln!(
            out,
            "{}  green {} min, yellow {} min, red {} min",
            d.day, d.green_min, d.yellow_min, d.red_min
        );
        out.push_str(&reason_line("red", &d.red_reasons));
        out.push_str(&reason_line("yellow", &d.yellow_reasons));
        if d.unrecorded_min > 0 {
            let _ = writeln!(out, "  no reasons recorded: {} min", d.unrecorded_min);
        }
    }
    out
}

pub fn status(sample: &Sample, jobs: &[Job], queue: &QueueView, now_ms: i64) -> String {
    let mut out = format!(
        "{}\nmemory {} / {} GB (available {})\nswap {} GB\ncpu P {:.0}% E {:.0}%\nload {:.1}\ndisk {:.0} GB free\n",
        zone_with_reasons(sample),
        gb(sample.mem_used),
        gb(sample.mem_total),
        gb(sample.mem_available),
        gb(sample.swap_used),
        sample.cpu_p,
        sample.cpu_e,
        sample.load1,
        sample.disk_free as f64 / 1e9,
    );
    for j in jobs {
        out.push_str(&job_line(j, now_ms));
    }
    out.push_str(&queue_line(queue));
    out
}

pub fn no_sample(jobs: &[Job], queue: &QueueView, now_ms: i64) -> String {
    let mut out = String::from("no sample yet\n");
    for j in jobs {
        out.push_str(&job_line(j, now_ms));
    }
    out.push_str(&queue_line(queue));
    out
}

fn section(out: &mut String, title: &str, lines: Vec<String>) {
    out.push_str(title);
    out.push('\n');
    if lines.is_empty() {
        out.push_str("  none\n");
    }
    for line in lines {
        let _ = writeln!(out, "  {line}");
    }
}

fn outside_mark(j: &Job) -> &'static str {
    match (j.frozen, j.flagged) {
        (true, _) => " frozen",
        (false, true) => " flagged",
        (false, false) => "",
    }
}

/// Queue jobs come from the queue view; scanned jobs with a queue id are left to it.
pub fn jobs(queue: &QueueView, running: &[Job], recent: &[FinishedRun], now_ms: i64) -> String {
    let mut out = String::new();
    let queue_running = queue.running.iter().map(|e| {
        format!(
            "{} {} {} GB {} min id {}",
            e.kind,
            project(&e.project),
            gb(e.footprint),
            minutes(e.started_ms.unwrap_or(now_ms), now_ms),
            e.id
        )
    });
    section(&mut out, "Running", queue_running.collect());
    let waiting = queue.waiting.iter().map(|e| {
        let eta = e
            .eta_ms
            .map(|ms| format!(" ~{} min", minutes_up(ms)))
            .unwrap_or_default();
        format!(
            "#{} {} {} ~{} GB{eta} id {}",
            e.position.unwrap_or(0),
            e.kind,
            project(&e.project),
            gb(e.cost),
            e.id
        )
    });
    section(&mut out, "Queued", waiting.collect());
    let outside = running
        .iter()
        .filter(|j| j.queue_id.is_none())
        .map(|j| format!("{} pid:{}{}", job_text(j, now_ms), j.pid, outside_mark(j)));
    section(&mut out, "Outside the queue", outside.collect());
    let finished = recent.iter().take(20).map(|r| {
        format!(
            "{} {} {} GB {} min {}",
            r.kind,
            project(&r.project),
            gb(r.peak),
            minutes(r.started_ms, r.ended_ms),
            origin(r.origin)
        )
    });
    section(&mut out, "Recent", finished.collect());
    out
}

/// `breather freeze`: the setting, then the frozen outside jobs with the ref `breather resume` takes.
pub fn freeze(enabled: bool, frozen: &[Job], now_ms: i64) -> String {
    let mut out = String::from(if enabled {
        "freezing on\n"
    } else {
        "freezing off (flag only)\n"
    });
    let lines = frozen
        .iter()
        .map(|j| format!("{} pid:{}", job_text(j, now_ms), j.pid));
    section(&mut out, "Frozen", lines.collect());
    out
}

fn session_state(s: SessionState) -> &'static str {
    match s {
        SessionState::NeedsPermission => "permission",
        SessionState::Asks => "asks",
        SessionState::YourTurn => "your-turn",
        SessionState::Working => "working",
    }
}

/// `breather inbox`: one `{state} {since} {title}` line per row, then the seen count and GitHub.
pub fn inbox(list: &InboxList, now_ms: i64) -> String {
    let mut out = String::new();
    for row in &list.rows {
        let (state, since_ms, title) = match row {
            InboxRow::Session(s) => (session_state(s.state), s.since_ms, s.title.clone()),
            InboxRow::Pr(p) => {
                let reason = match p.reason {
                    PrReason::ReviewRequested => "review",
                    PrReason::ChangesRequested => "changes",
                };
                (
                    reason,
                    p.since_ms,
                    format!("{}#{} {}", p.repo, p.number, p.title),
                )
            }
        };
        let _ = writeln!(out, "{state} {} min {title}", minutes(since_ms, now_ms));
    }
    if list.rows.is_empty() {
        out.push_str("nothing waits\n");
    }
    let github = match &list.github {
        GithubStatus::Off => "off".to_owned(),
        GithubStatus::NotConnected => "not connected".to_owned(),
        GithubStatus::Ok { .. } => "ok".to_owned(),
        GithubStatus::Failing { since_ms } => {
            format!("failing for {} min", minutes(*since_ms, now_ms))
        }
    };
    let _ = write!(out, "seen: {}\ngithub: {github}\n", list.seen.len());
    if !list.hidden_repos.is_empty() {
        let _ = writeln!(out, "hidden repos: {}", list.hidden_repos.join(", "));
    }
    out
}

/// `breather inbox hide|unhide <repo>`.
pub fn inbox_hide(repo: &str, hidden: bool) -> String {
    if hidden {
        format!("{repo}: hidden from the Inbox\n")
    } else {
        format!("{repo}: shown in the Inbox again\n")
    }
}

/// `breather inbox record`: whether breatherd records hook input shapes.
pub fn inbox_record(enabled: bool) -> String {
    format!("inbox record: {}\n", if enabled { "on" } else { "off" })
}

pub fn costs(rows: &[CostRow]) -> String {
    let mut out = String::new();
    for r in rows {
        let _ = writeln!(
            out,
            "{} {} {} runs p90 {} GB",
            r.kind,
            project(&r.project),
            r.runs,
            gb(r.p90_peak)
        );
    }
    if rows.is_empty() {
        out.push_str("no runs recorded\n");
    }
    out
}

/// `queued #2 behind pnpm gate (breather, 2.0 GB, ~3 min left)`; the minutes are this job's wait.
pub fn queued(position: u32, ahead: Option<&QueueEntry>, eta_ms: Option<u64>) -> String {
    let Some(a) = ahead else {
        return format!("queued #{position}");
    };
    let left = eta_ms
        .map(|ms| format!(", ~{} min left", minutes_up(ms)))
        .unwrap_or_default();
    format!(
        "queued #{position} behind {} ({}, {} GB{left})",
        a.command,
        project(&a.project),
        gb(a.cost)
    )
}

/// Printed once while waiting, so the id `breather allow` and `breather stop` take is on screen.
pub fn queue_id(id: u64) -> String {
    format!("id {id}: `breather allow {id}` starts it now, `breather stop {id}` cancels it")
}

/// `max_wait_min` is only read for a start by timeout.
pub fn starting(reason: AdmitReason, max_wait_min: u64) -> String {
    let why = match reason {
        AdmitReason::Fits => "memory available".to_owned(),
        AdmitReason::NotStarved => "nothing else running".to_owned(),
        AdmitReason::Allowed => "allowed by the user".to_owned(),
        AdmitReason::Timeout => format!("no slot after {max_wait_min} min, started anyway"),
    };
    format!("starting ({why})")
}

/// Minutes in the timeout line: the wait limit rounded up.
pub fn wait_minutes(ms: u64) -> u64 {
    minutes_up(ms)
}

/// Printed when breatherd reports the running job stalled; the job is never stopped for it.
pub fn stalled(minutes: u64, reason: &str, id: u64) -> String {
    format!(
        "no progress for {minutes} min: {reason}. Still running; stop it with Ctrl-C or breather stop {id}."
    )
}

pub const RESUMED: &str = "making progress again.";

pub fn summary(exit_code: i32, s: &RunSummary) -> String {
    format!(
        "done (exit {exit_code}), waited {}, ran {}, peak {} GB",
        duration(s.waited_ms),
        duration(s.ran_ms),
        gb(s.peak)
    )
}
