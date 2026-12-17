//! Every text the hooks put in front of Claude.

use std::time::Duration;

use breather_proto::{Job, QueueView, Sample};

use crate::render::{gb, minutes, minutes_up, project, zone};

/// Claude caps added context at 10,000 characters; ours stays far below.
pub const MAX_CONTEXT: usize = 1500;
const MAX_RUNNING_LISTED: usize = 5;

pub(super) const APPROVAL: &str = "Only the user approves deletion steps, from their own terminal \
(`breather storage reviewed on`) or Breather.app. Ask him; do not work around this.";

pub const DOWN_START: &str =
    "breather machine: breatherd is not running, so heavy commands run without a slot.";

const RULES: &str = "How this Mac runs heavy work:
- Builds, full test suites, tsc and similar commands wait in breather's queue for a memory slot, then run as usual.
- Run heavy commands with the Bash tool so they queue; run through MCP tools or other routes, they are not queued and are only flagged.
- Prefer targeted runs (one test file, one package) and run full suites once at the end.
- Before planning several heavy steps, check `breather jobs`; the breather skill explains the queue.";

/// After a wait of at least a second; an immediate slot needs no words.
pub fn waited(d: Duration) -> Option<String> {
    let secs = d.as_secs();
    if secs == 0 {
        return None;
    }
    let how_long = if secs < 60 {
        format!("{secs} s")
    } else {
        format!("{} min", minutes_up(d.as_millis() as u64))
    };
    Some(format!(
        "breather machine: waited {how_long} for memory; running now."
    ))
}

pub fn stopped(id: Option<u64>) -> String {
    match id {
        Some(id) => format!("breather stop {id}: the user cancelled this queued command"),
        None => "breather stop: the user cancelled this queued command".to_owned(),
    }
}

fn running(jobs: &[Job], now_ms: i64) -> String {
    if jobs.is_empty() {
        return "Running: nothing heavy.".to_owned();
    }
    let listed: Vec<String> = jobs
        .iter()
        .take(MAX_RUNNING_LISTED)
        .map(|j| {
            format!(
                "{} ({}, {} GB, {} min)",
                j.kind,
                project(&j.project),
                gb(j.footprint),
                minutes(j.started_ms, now_ms)
            )
        })
        .collect();
    let more = jobs.len().saturating_sub(MAX_RUNNING_LISTED);
    let more = if more > 0 {
        format!("; {more} more")
    } else {
        String::new()
    };
    format!("Running: {}{more}.", listed.join("; "))
}

pub fn session_start(
    sample: Option<&Sample>,
    jobs: &[Job],
    queue: &QueueView,
    now_ms: i64,
) -> String {
    let machine = match sample {
        Some(s) => format!(
            "breather machine: {} zone, {} GB of {} GB memory available, disk {:.0} GB free.",
            zone(s.zone),
            gb(s.mem_available),
            gb(s.mem_total),
            s.disk_free as f64 / 1e9
        ),
        None => "breather machine: no memory sample yet.".to_owned(),
    };
    let text = format!(
        "{machine}\n{}\nQueued: {}.\n{RULES}",
        running(jobs, now_ms),
        queue.waiting.len()
    );
    truncate(&text)
}

/// Joins whole parts while they fit in `MAX_CONTEXT`; a first part that alone is too long is cut.
pub fn fit(parts: &[String]) -> Option<String> {
    let mut out = String::new();
    for part in parts {
        let sep = usize::from(!out.is_empty());
        if out.chars().count() + sep + part.chars().count() > MAX_CONTEXT {
            if out.is_empty() {
                out = truncate(part);
            }
            break;
        }
        if sep == 1 {
            out.push('\n');
        }
        out.push_str(part);
    }
    (!out.is_empty()).then_some(out)
}

fn truncate(text: &str) -> String {
    text.chars().take(MAX_CONTEXT).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waited_texts() {
        assert_eq!(waited(Duration::from_millis(900)), None);
        assert_eq!(
            waited(Duration::from_secs(45)).unwrap(),
            "breather machine: waited 45 s for memory; running now."
        );
        assert_eq!(
            waited(Duration::from_secs(150)).unwrap(),
            "breather machine: waited 3 min for memory; running now."
        );
    }

    #[test]
    fn stopped_texts() {
        assert_eq!(
            stopped(Some(7)),
            "breather stop 7: the user cancelled this queued command"
        );
        assert_eq!(
            stopped(None),
            "breather stop: the user cancelled this queued command"
        );
    }

    fn job(kind: &str, footprint: u64, started_ms: i64) -> Job {
        Job {
            pid: 1,
            kind: kind.into(),
            project: Some("breather".into()),
            cwd: "/x".into(),
            argv: vec![],
            origin: breather_proto::Origin::Claude,
            started_ms,
            footprint,
            peak: footprint,
            queue_id: None,
            session: None,
            frozen: false,
            flagged: false,
        }
    }

    #[test]
    fn running_lists_at_most_five() {
        let jobs: Vec<Job> = (0..7).map(|i| job(&format!("k{i}"), 1 << 30, 0)).collect();
        let line = running(&jobs, 180_000);
        assert!(
            line.starts_with("Running: k0 (breather, 1.0 GB, 3 min); k1 "),
            "{line}"
        );
        assert!(
            line.ends_with("; k4 (breather, 1.0 GB, 3 min); 2 more."),
            "{line}"
        );
        assert_eq!(running(&[], 0), "Running: nothing heavy.");
    }

    #[test]
    fn session_start_stays_short() {
        let jobs: Vec<Job> = (0..5).map(|i| job(&"k".repeat(400 + i), 1, 0)).collect();
        let text = session_start(None, &jobs, &QueueView::default(), 0);
        assert_eq!(text.chars().count(), MAX_CONTEXT);
    }

    #[test]
    fn fit_keeps_whole_parts() {
        let parts = vec!["a".repeat(1000), "b".repeat(400), "c".repeat(200)];
        let out = fit(&parts).unwrap();
        assert_eq!(out, format!("{}\n{}", parts[0], parts[1]));
        assert_eq!(
            fit(&["x".repeat(2000)]).unwrap().chars().count(),
            MAX_CONTEXT
        );
        assert_eq!(fit(&[]), None);
    }
}
