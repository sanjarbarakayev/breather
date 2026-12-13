//! The storage run breatherd has queued or running, in words: where it stands and what it is.

use breather_proto::storage::Action;
use breather_proto::{StorageNow, StorageRunState, StorageVerb};

use crate::format::duration;
use crate::strings::{self, fill};

/// "#2 in the queue, ~5 min", "writing the archive", "running".
pub fn state_text(now: &StorageNow) -> String {
    match &now.state {
        StorageRunState::Starting => strings::RUN_STARTING.to_string(),
        StorageRunState::Queued { position, eta_ms } => {
            let place = fill(strings::RUN_QUEUED, "n", position);
            match eta_ms {
                Some(eta) => format!("{place}, ~{}", duration(*eta)),
                None => place,
            }
        }
        // A delete writes its archive first; that is most of its time.
        StorageRunState::Running { .. } => match &now.verb {
            StorageVerb::Act {
                action: Action::Delete,
                ..
            } => strings::RUN_ARCHIVING.to_string(),
            _ => strings::RUN_RUNNING.to_string(),
        },
    }
}

/// What the run is, lower case: "cleanup", "deleting sad-fermat".
pub fn job_name(verb: &StorageVerb) -> String {
    match verb {
        StorageVerb::Clean => strings::JOB_CLEAN.to_string(),
        StorageVerb::Scan => strings::JOB_SCAN.to_string(),
        StorageVerb::DryRun => strings::JOB_DRY_RUN.to_string(),
        StorageVerb::Act { path, action } => {
            let name = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path);
            let template = match action {
                Action::Delete => strings::JOB_DELETE,
                Action::Lighten => strings::JOB_LIGHTEN,
                Action::Keep { .. } => strings::JOB_KEEP,
            };
            fill(template, "name", name)
        }
    }
}

/// The overview line: "Cleanup: running".
pub fn overview_text(now: &StorageNow) -> String {
    let job = job_name(&now.verb);
    let mut chars = job.chars();
    let job: String = chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default();
    format!("{job}: {}", state_text(now))
}

/// The toast for a refused run: names the run in the way, when known.
pub fn busy_text(now: Option<&StorageNow>) -> String {
    match now {
        Some(n) => fill(
            &fill(strings::RUN_BUSY_NAMED, "job", job_name(&n.verb)),
            "state",
            state_text(n),
        ),
        None => strings::RUN_BUSY.to_string(),
    }
}

/// The stop button's label: queued runs are cancelled, running ones stopped.
pub fn stop_label(now: &StorageNow) -> &'static str {
    match now.state {
        StorageRunState::Running { .. } => strings::STOP,
        _ => strings::CANCEL,
    }
}

#[cfg(test)]
mod tests {
    use breather_proto::StorageRunState;
    use breather_proto::storage::Action;

    use super::*;
    use crate::strings;

    const ITEM: &str = "/Users/me/dev/breather/.claude/worktrees/sad-fermat";

    fn now(verb: StorageVerb, state: StorageRunState) -> StorageNow {
        StorageNow {
            verb,
            since_ms: 0,
            queue_id: Some(7),
            state,
        }
    }

    fn act(action: Action) -> StorageVerb {
        StorageVerb::Act {
            path: ITEM.into(),
            action,
        }
    }

    const QUEUED: StorageRunState = StorageRunState::Queued {
        position: 2,
        eta_ms: Some(300_000),
    };
    const RUNNING: StorageRunState = StorageRunState::Running { started_ms: 0 };

    #[test]
    fn queued_runs_say_their_place_and_wait() {
        assert_eq!(
            state_text(&now(StorageVerb::Clean, QUEUED)),
            "#2 in the queue, ~5 min"
        );
        let no_eta = StorageRunState::Queued {
            position: 1,
            eta_ms: None,
        };
        assert_eq!(
            state_text(&now(StorageVerb::Clean, no_eta)),
            "#1 in the queue"
        );
        assert_eq!(
            state_text(&now(StorageVerb::Scan, StorageRunState::Starting)),
            strings::RUN_STARTING
        );
    }

    #[test]
    fn a_running_delete_is_writing_its_archive() {
        assert_eq!(
            state_text(&now(act(Action::Delete), RUNNING)),
            strings::RUN_ARCHIVING
        );
        assert_eq!(
            state_text(&now(act(Action::Lighten), RUNNING)),
            strings::RUN_RUNNING
        );
        assert_eq!(
            state_text(&now(StorageVerb::Clean, RUNNING)),
            strings::RUN_RUNNING
        );
    }

    #[test]
    fn runs_are_named_by_what_they_do() {
        assert_eq!(job_name(&StorageVerb::Clean), strings::JOB_CLEAN);
        assert_eq!(job_name(&StorageVerb::Scan), strings::JOB_SCAN);
        assert_eq!(job_name(&StorageVerb::DryRun), strings::JOB_DRY_RUN);
        assert_eq!(job_name(&act(Action::Delete)), "deleting sad-fermat");
        assert_eq!(
            overview_text(&now(StorageVerb::Clean, RUNNING)),
            "Cleanup: running"
        );
    }

    #[test]
    fn busy_toast_names_the_run_in_the_way() {
        assert_eq!(
            busy_text(Some(&now(StorageVerb::Clean, QUEUED))),
            "Waiting for cleanup to finish: #2 in the queue, ~5 min"
        );
        assert_eq!(busy_text(None), strings::RUN_BUSY);
    }

    #[test]
    fn queued_runs_are_cancelled_running_ones_stopped() {
        assert_eq!(
            stop_label(&now(StorageVerb::Clean, QUEUED)),
            strings::CANCEL
        );
        assert_eq!(stop_label(&now(StorageVerb::Clean, RUNNING)), strings::STOP);
    }
}
