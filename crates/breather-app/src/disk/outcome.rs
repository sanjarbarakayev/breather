//! What a finished run did, in words: the hero's result line after a run, and what the
//! last automatic cleanup did for one category.

use breather_proto::storage::{
    CategoryKind, Outcome, ReportSummary, RunKind, Skip, StepKind, StepResult,
};

use super::category::{has_auto, has_day_rule};
use crate::format::{size, when};
use crate::strings::{self, disk_actions as t, fill};

/// How long the hero keeps a finished run's result.
pub const RESULT_MS: i64 = 10 * 60_000;

/// One category's step in the newest automatic cleanup that had one.
#[derive(Debug, Clone, PartialEq)]
pub struct LastClean {
    pub at_ms: i64,
    pub freed: Option<i64>,
    pub skipped: Option<Skip>,
}

/// "16:20" today, "yesterday 16:20" before.
fn short_when(ms: i64, now_ms: i64) -> String {
    let w = when(ms, now_ms);
    let today = format!("{} ", strings::TODAY());
    w.strip_prefix(&today).map(str::to_string).unwrap_or(w)
}

/// "16:20 cleanup: 120 MB freed", "16:20 cleanup left it alone (14-day rule)"; for a
/// category no cleanup has touched yet, why not, when known.
pub fn last_text(kind: CategoryKind, last: Option<&LastClean>, now_ms: i64) -> Option<String> {
    let Some(last) = last else {
        return (!has_auto(kind)).then(|| t::NO_AUTO().to_string());
    };
    let at = short_when(last.at_ms, now_ms);
    let why = |text: String| fill(&fill(t::LAST_WHY(), "when", &at), "why", text);
    Some(match (&last.skipped, last.freed) {
        (Some(s), _) => why(strings::skip(s)),
        (None, Some(n)) if n > 0 => fill(
            &fill(t::LAST_FREED(), "when", &at),
            "size",
            size(n.unsigned_abs()),
        ),
        (None, Some(0)) if has_day_rule(kind) => fill(t::LAST_NONE_RULE(), "when", &at),
        (None, Some(0)) => fill(t::LAST_NONE(), "when", &at),
        // Disk free fell while the step ran: others wrote more than it freed.
        (None, Some(_)) => why(t::FREED_NONE().to_string()),
        (None, None) => why(strings::UNMEASURED().to_string()),
    })
}

/// "445 MB freed", "nothing freed", "freed space not measured".
pub fn freed_phrase(freed: Option<i64>) -> String {
    match freed {
        Some(n) if n > 0 => fill(t::FREED(), "size", size(n.unsigned_abs())),
        Some(_) => t::FREED_NONE().to_string(),
        None => t::FREED_UNMEASURED().to_string(),
    }
}

/// The measured total of the steps that ran; `None` when one of them was not measured.
pub fn steps_freed<'a>(steps: impl IntoIterator<Item = &'a StepResult>) -> Option<i64> {
    steps
        .into_iter()
        .filter(|s| s.skipped.is_none())
        .try_fold(0i64, |acc, s| s.freed_measured.map(|f| acc + f))
}

/// The entry steps of a Remove run: removed ones, then the ones left with their reason.
pub fn removal_steps(r: &ReportSummary) -> (Vec<&StepResult>, Vec<&StepResult>) {
    r.steps
        .iter()
        .filter(|s| s.kind == StepKind::Remove && s.entry.is_some())
        .partition(|s| s.skipped.is_none())
}

fn label(s: &StepResult) -> &str {
    s.entry.as_ref().map_or("", |e| e.label.as_str())
}

fn removal_text(r: &ReportSummary) -> String {
    let (done, left) = removal_steps(r);
    let freed = freed_phrase(steps_freed(done.iter().copied()));
    let text = match done.as_slice() {
        [] => {
            let why = left
                .first()
                .and_then(|s| s.skipped.as_ref())
                .map(t::entry_skip)
                .unwrap_or_default();
            return fill(t::RESULT_REMOVED_NONE(), "why", why);
        }
        [one] => fill(
            &fill(t::RESULT_REMOVED_ONE(), "name", label(one)),
            "freed",
            freed,
        ),
        many => fill(
            &fill(t::RESULT_REMOVED_MANY(), "n", many.len()),
            "freed",
            freed,
        ),
    };
    if left.is_empty() {
        text
    } else {
        format!("{text}; {}", fill(t::RESULT_LEFT(), "n", left.len()))
    }
}

fn act_text(r: &ReportSummary) -> Option<String> {
    let row = r.acted.first()?;
    let name = row.path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("");
    let freed = || {
        let step = r
            .steps
            .iter()
            .find(|s| matches!(s.kind, StepKind::Delete | StepKind::Lighten));
        freed_phrase(step.and_then(|s| s.freed_measured))
    };
    let template = match &row.outcome {
        Some(Outcome::Removed { .. }) => t::RESULT_DELETED(),
        Some(Outcome::Lightened { .. }) => t::RESULT_LIGHTENED(),
        Some(Outcome::Snoozed { .. }) | None => return None,
        Some(_) => return Some(fill(strings::ONE_FAILED(), "name", name)),
    };
    Some(fill(&fill(template, "name", name), "freed", freed()))
}

/// The hero's line for a finished run; scans report nothing of their own. `auto` marks a
/// clean breatherd's schedule started, so it does not read as one the user asked for.
pub fn result_text(r: &ReportSummary, auto: bool) -> Option<String> {
    match r.kind {
        RunKind::Clean => Some(fill(
            if auto {
                t::RESULT_AUTO_CLEAN()
            } else {
                t::RESULT_CLEAN()
            },
            "freed",
            freed_phrase(steps_freed(&r.steps)),
        )),
        RunKind::Remove => Some(removal_text(r)),
        RunKind::Act => act_text(r),
        RunKind::DryRun => Some(t::RESULT_DRY_RUN().to_string()),
        RunKind::Scan => None,
    }
}

/// Whether the run freed measured space: the hero's result takes the good tone then.
pub fn freed_any(r: &ReportSummary) -> bool {
    let steps: Vec<&StepResult> = match r.kind {
        RunKind::Remove => removal_steps(r).0,
        _ => r.steps.iter().collect(),
    };
    steps_freed(steps).is_some_and(|n| n > 0)
}

#[cfg(test)]
pub(crate) mod tests;
