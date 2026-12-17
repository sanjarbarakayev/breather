//! Report rows built from facts; the wire types live in `breather-proto`.

pub use breather_proto::storage::{
    Action, Category, CategoryEntry, CategoryKind, Outcome, Report, RunKind, Skip, StepKind,
    StepResult, Unit, WorktreeRow,
};

use crate::facts::Facts;
use crate::verdict::{Reason, Verdict, last_active_ms};

pub fn row(f: &Facts, verdict: Verdict, reasons: Vec<Reason>) -> WorktreeRow {
    WorktreeRow {
        path: f.path.to_string_lossy().into_owned(),
        repo: f.repo.to_string_lossy().into_owned(),
        kind: f.kind,
        branch: f.branch.clone(),
        head: f.head.clone(),
        verdict,
        reasons,
        size_estimate: f.size_estimate,
        last_active_ms: last_active_ms(f),
        session_titles: f.sessions.iter().filter_map(|s| s.title.clone()).collect(),
        snoozed_until_ms: None,
        outcome: None,
    }
}
