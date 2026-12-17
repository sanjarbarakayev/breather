//! Keeping reports inside the frame: a stored report carries only what Breather.app and
//! `breather storage` show, and the history carries summaries without worktree rows.

use serde::{Deserialize, Serialize};

use super::{
    Category, CategoryEntry, Outcome, Reason, Report, RunKind, RunOrigin, StepResult, WorktreeRow,
};

/// Units a stored report keeps, all steps together; an approval covers only what was kept and so shown.
const UNITS_MAX: usize = 2000;
/// Entries a stored category keeps, largest first; the rest are counted in `entries_more`.
pub const ENTRIES_MAX: usize = 50;
const NAMES: usize = 5;
// Breather.app shows the newest session's title only.
const TITLES: usize = 1;
const FOLDERS: usize = 10;
const TEXT: usize = 120;
const DETAIL: usize = 500;
const PATHS: usize = 50;
const LOG_LINES: usize = 50;

/// One run in the history: its steps and counts, and only an on-click act's own row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportSummary {
    pub kind: RunKind,
    pub started_ms: i64,
    pub finished_ms: i64,
    pub free_before: Option<u64>,
    pub free_after: Option<u64>,
    /// Without their folder lists.
    pub steps: Vec<StepResult>,
    pub removed: u32,
    pub lightened: u32,
    /// The rows of an `Act` run (one worktree); empty for every other run.
    pub acted: Vec<WorktreeRow>,
    /// Kept by breatherd beside the report, which `breather storage` writes without knowing it.
    #[serde(default)]
    pub origin: RunOrigin,
}

impl ReportSummary {
    pub fn of(r: &Report) -> ReportSummary {
        let count = |f: fn(&Outcome) -> bool| {
            let n = r
                .worktrees
                .iter()
                .filter(|w| w.outcome.as_ref().is_some_and(f))
                .count();
            u32::try_from(n).unwrap_or(u32::MAX)
        };
        ReportSummary {
            kind: r.kind,
            started_ms: r.started_ms,
            finished_ms: r.finished_ms,
            free_before: r.free_before,
            free_after: r.free_after,
            steps: r
                .steps
                .iter()
                .map(|s| StepResult {
                    detail: cut(&s.detail, DETAIL),
                    paths: Vec::new(),
                    units: Vec::new(),
                    entry: s.entry.as_ref().map(bounded_entry),
                    ..s.clone()
                })
                .collect(),
            removed: count(|o| matches!(o, Outcome::Removed { .. })),
            lightened: count(|o| matches!(o, Outcome::Lightened { .. })),
            acted: if r.kind == RunKind::Act {
                r.worktrees.iter().map(bounded_row).collect()
            } else {
                Vec::new()
            },
            origin: RunOrigin::default(),
        }
    }

    pub fn with_origin(self, origin: RunOrigin) -> ReportSummary {
        ReportSummary { origin, ..self }
    }
}

impl Report {
    /// The report as stored and sent: lists cut to what is shown, counts kept.
    pub fn bounded(&self) -> Report {
        let mut units_left = UNITS_MAX;
        Report {
            steps: self
                .steps
                .iter()
                .map(|s| StepResult {
                    detail: cut(&s.detail, DETAIL),
                    paths: s.paths.iter().take(PATHS).cloned().collect(),
                    units: {
                        let kept: Vec<_> = s.units.iter().take(units_left).cloned().collect();
                        units_left -= kept.len();
                        kept
                    },
                    entry: s.entry.as_ref().map(bounded_entry),
                    ..s.clone()
                })
                .collect(),
            worktrees: self.worktrees.iter().map(bounded_row).collect(),
            categories: self.categories.iter().map(bounded_category).collect(),
            log: self
                .log
                .iter()
                .take(LOG_LINES)
                .map(|l| cut(l, DETAIL))
                .collect(),
            ..self.clone()
        }
    }
}

fn bounded_category(c: &Category) -> Category {
    Category {
        entries: c
            .entries
            .iter()
            .take(ENTRIES_MAX)
            .map(bounded_entry)
            .collect(),
        entries_more: c
            .entries_more
            .saturating_add(dropped(c.entries.len(), ENTRIES_MAX)),
        ..c.clone()
    }
}

fn bounded_entry(e: &CategoryEntry) -> CategoryEntry {
    CategoryEntry {
        label: cut(&e.label, TEXT),
        ..e.clone()
    }
}

fn bounded_row(r: &WorktreeRow) -> WorktreeRow {
    WorktreeRow {
        reasons: r.reasons.iter().map(bounded_reason).collect(),
        session_titles: r
            .session_titles
            .iter()
            .take(TITLES)
            .map(|t| cut(t, TEXT))
            .collect(),
        outcome: r.outcome.as_ref().map(bounded_outcome),
        ..r.clone()
    }
}

fn bounded_reason(r: &Reason) -> Reason {
    match r {
        Reason::LocalFiles { names, more } => Reason::LocalFiles {
            names: names.iter().take(NAMES).map(|n| cut(n, TEXT)).collect(),
            more: more.saturating_add(dropped(names.len(), NAMES)),
        },
        Reason::DesktopSession { title } => Reason::DesktopSession {
            title: title.as_deref().map(|t| cut(t, TEXT)),
        },
        Reason::IdleDesktopSession { title } => Reason::IdleDesktopSession {
            title: title.as_deref().map(|t| cut(t, TEXT)),
        },
        other => other.clone(),
    }
}

fn bounded_outcome(o: &Outcome) -> Outcome {
    let few = |v: &[String]| v.iter().take(FOLDERS).map(|f| cut(f, TEXT)).collect();
    match o {
        // The row's own reasons are the re-judged ones a moment earlier.
        Outcome::Refused { verdict, .. } => Outcome::Refused {
            verdict: *verdict,
            reasons: Vec::new(),
        },
        Outcome::Lightened {
            folders,
            errors,
            freed_measured,
        } => Outcome::Lightened {
            folders: few(folders),
            errors: few(errors),
            freed_measured: *freed_measured,
        },
        Outcome::WouldLighten { folders } => Outcome::WouldLighten {
            folders: few(folders),
        },
        Outcome::ArchiveFailed { error } => Outcome::ArchiveFailed {
            error: cut(error, DETAIL),
        },
        Outcome::RemoveFailed { error } => Outcome::RemoveFailed {
            error: cut(error, DETAIL),
        },
        Outcome::SnoozeFailed { error } => Outcome::SnoozeFailed {
            error: cut(error, DETAIL),
        },
        other => other.clone(),
    }
}

fn dropped(len: usize, keep: usize) -> u32 {
    u32::try_from(len.saturating_sub(keep)).unwrap_or(u32::MAX)
}

/// At most `max` chars, on a char boundary.
fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((at, _)) => format!("{}...", &s[..at]),
        None => s.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::cut;

    #[test]
    fn cut_respects_char_boundaries() {
        assert_eq!(cut("naïveté", 3), "naï...");
        assert_eq!(cut("abc", 3), "abc");
    }
}
