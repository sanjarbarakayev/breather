//! The storage run breatherd has queued or running, in words: where it stands and what it is.

use breather_proto::storage::Action;
use breather_proto::{StorageNow, StorageRunState, StorageVerb};

use crate::format::duration;
use crate::strings::{self, disk_actions as t, fill};

/// "#2 in the queue, ~5 min", "writing the archive", "running".
pub fn state_text(now: &StorageNow) -> String {
    match &now.state {
        StorageRunState::Starting => strings::RUN_STARTING().to_string(),
        StorageRunState::Queued { position, eta_ms } => {
            let place = fill(strings::RUN_QUEUED(), "n", position);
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
            } => strings::RUN_ARCHIVING().to_string(),
            _ => strings::RUN_RUNNING().to_string(),
        },
    }
}

/// What the run is, lower case: "cleanup", "deleting sad-fermat".
pub fn job_name(verb: &StorageVerb) -> String {
    match verb {
        StorageVerb::Clean => strings::JOB_CLEAN().to_string(),
        StorageVerb::Scan => strings::JOB_SCAN().to_string(),
        StorageVerb::DryRun => strings::JOB_DRY_RUN().to_string(),
        StorageVerb::Act { path, action } => {
            let name = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or(path);
            let template = match action {
                Action::Delete => strings::JOB_DELETE(),
                Action::Lighten => strings::JOB_LIGHTEN(),
                Action::Keep { .. } => strings::JOB_KEEP(),
            };
            fill(template, "name", name)
        }
        StorageVerb::Remove { paths, .. } => match paths.as_slice() {
            [one] => fill(t::JOB_REMOVE_ONE(), "name", entry_name(one)),
            many => fill(t::JOB_REMOVE_MANY(), "n", many.len()),
        },
    }
}

/// `repo/node_modules` for a build folder, the folder's own name otherwise.
fn entry_name(path: &str) -> String {
    let mut parts = path.rsplit('/').filter(|s| !s.is_empty());
    let last = parts.next().unwrap_or(path);
    match (last, parts.next()) {
        ("node_modules" | ".next" | "dist" | ".turbo" | "target", Some(repo)) => {
            format!("{repo}/{last}")
        }
        _ => last.to_string(),
    }
}

/// Elapsed time as a clock reads it: "1:20", "1:02:05".
pub fn elapsed(ms: u64) -> String {
    let secs = ms / 1000;
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// The hero's capsule: "Queued #2, ~3 min", "Cleaning, 1:20".
pub fn capsule_text(now: &StorageNow, now_ms: i64) -> String {
    let started = match &now.state {
        StorageRunState::Starting => return t::RUN_CAP_STARTING().to_string(),
        StorageRunState::Queued { position, eta_ms } => {
            let place = fill(t::RUN_CAP_QUEUED(), "n", position);
            return match eta_ms {
                Some(eta) => format!("{place}, ~{}", duration(*eta)),
                None => place,
            };
        }
        StorageRunState::Running { started_ms } => *started_ms,
    };
    let template = match &now.verb {
        StorageVerb::Clean => t::RUN_CAP_CLEAN(),
        StorageVerb::DryRun => t::RUN_CAP_DRY_RUN(),
        StorageVerb::Scan => t::RUN_CAP_SCAN(),
        StorageVerb::Remove { .. } => t::RUN_CAP_REMOVE(),
        StorageVerb::Act { action, .. } => match action {
            Action::Delete => t::RUN_CAP_ARCHIVE(),
            Action::Lighten => t::RUN_CAP_LIGHTEN(),
            Action::Keep { .. } => t::RUN_CAP_KEEP(),
        },
    };
    let ran = u64::try_from(now_ms - started).unwrap_or(0);
    fill(template, "t", elapsed(ran))
}

/// What the run is about, when the capsule alone does not say: an act or a removal.
pub fn subject(verb: &StorageVerb) -> Option<String> {
    matches!(verb, StorageVerb::Act { .. } | StorageVerb::Remove { .. })
        .then(|| capital(&job_name(verb)))
}

fn capital(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The overview line: "Cleanup: running".
pub fn overview_text(now: &StorageNow) -> String {
    format!("{}: {}", capital(&job_name(&now.verb)), state_text(now))
}

/// The toast for a refused run: names the run in the way, when known.
pub fn busy_text(now: Option<&StorageNow>) -> String {
    match now {
        Some(n) => fill(
            &fill(strings::RUN_BUSY_NAMED(), "job", job_name(&n.verb)),
            "state",
            state_text(n),
        ),
        None => strings::RUN_BUSY().to_string(),
    }
}

/// The stop button's label: queued runs are cancelled, running ones stopped.
pub fn stop_label(now: &StorageNow) -> &'static str {
    match now.state {
        StorageRunState::Running { .. } => strings::STOP(),
        _ => strings::CANCEL(),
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
            strings::RUN_STARTING()
        );
    }

    #[test]
    fn a_running_delete_is_writing_its_archive() {
        assert_eq!(
            state_text(&now(act(Action::Delete), RUNNING)),
            strings::RUN_ARCHIVING()
        );
        assert_eq!(
            state_text(&now(act(Action::Lighten), RUNNING)),
            strings::RUN_RUNNING()
        );
        assert_eq!(
            state_text(&now(StorageVerb::Clean, RUNNING)),
            strings::RUN_RUNNING()
        );
    }

    #[test]
    fn runs_are_named_by_what_they_do() {
        assert_eq!(job_name(&StorageVerb::Clean), strings::JOB_CLEAN());
        assert_eq!(job_name(&StorageVerb::Scan), strings::JOB_SCAN());
        assert_eq!(job_name(&StorageVerb::DryRun), strings::JOB_DRY_RUN());
        assert_eq!(job_name(&act(Action::Delete)), "deleting sad-fermat");
        assert_eq!(
            overview_text(&now(StorageVerb::Clean, RUNNING)),
            "Cleanup: running"
        );
    }

    #[test]
    fn the_capsule_says_where_the_run_stands_and_for_how_long() {
        let running = |verb| now(verb, StorageRunState::Running { started_ms: 1_000 });
        assert_eq!(
            capsule_text(&now(StorageVerb::Clean, QUEUED), 0),
            "Queued #2, ~5 min"
        );
        assert_eq!(
            capsule_text(&running(StorageVerb::Clean), 81_000),
            "Cleaning, 1:20"
        );
        assert_eq!(
            capsule_text(&running(act(Action::Delete)), 3_726_000),
            "Writing the archive, 1:02:05"
        );
        let remove = StorageVerb::Remove {
            kind: breather_proto::storage::CategoryKind::BuildOutput,
            paths: vec!["/Users/me/dev/web-ui/node_modules".into()],
            bulk: false,
        };
        assert_eq!(
            capsule_text(&running(remove.clone()), 6_000),
            "Removing, 0:05"
        );
        assert_eq!(
            subject(&remove).as_deref(),
            Some("Removing web-ui/node_modules")
        );
        assert_eq!(subject(&StorageVerb::Clean), None);
        let many = StorageVerb::Remove {
            kind: breather_proto::storage::CategoryKind::LibraryCaches,
            paths: vec!["/a".into(), "/b".into()],
            bulk: false,
        };
        assert_eq!(job_name(&many), "removing 2 folders");
    }

    #[test]
    fn busy_toast_names_the_run_in_the_way() {
        assert_eq!(
            busy_text(Some(&now(StorageVerb::Clean, QUEUED))),
            "Waiting for cleanup to finish: #2 in the queue, ~5 min"
        );
        assert_eq!(busy_text(None), strings::RUN_BUSY());
    }

    #[test]
    fn queued_runs_are_cancelled_running_ones_stopped() {
        assert_eq!(
            stop_label(&now(StorageVerb::Clean, QUEUED)),
            strings::CANCEL()
        );
        assert_eq!(
            stop_label(&now(StorageVerb::Clean, RUNNING)),
            strings::STOP()
        );
    }
}
