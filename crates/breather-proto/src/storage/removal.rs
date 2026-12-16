//! A newer `Remove` run applied to the last full report, so category sizes follow a
//! removal without waiting for the next scan.

use std::collections::BTreeSet;

use super::{Category, Report, RunKind, Skip, StepKind};

impl Report {
    /// This report with the entries `removal` removed taken out of their category and
    /// their scanned size subtracted. Paths this report does not list change nothing:
    /// their size is unknown here. Unchanged unless `removal` is a later Remove run.
    pub fn after_removal(&self, removal: &Report) -> Report {
        if removal.kind != RunKind::Remove || removal.finished_ms < self.finished_ms {
            return self.clone();
        }
        let gone: BTreeSet<&str> = removal
            .steps
            .iter()
            // A path found already gone is off the disk too; listing it again only invites a retry.
            .filter(|s| s.kind == StepKind::Remove && matches!(s.skipped, None | Some(Skip::Gone)))
            .filter_map(|s| s.entry.as_ref())
            .map(|e| e.path.as_str())
            .collect();
        Report {
            categories: self.categories.iter().map(|c| without(c, &gone)).collect(),
            ..self.clone()
        }
    }
}

fn without(c: &Category, gone: &BTreeSet<&str>) -> Category {
    let (removed, kept): (Vec<_>, Vec<_>) = c
        .entries
        .iter()
        .cloned()
        .partition(|e| gone.contains(e.path.as_str()));
    let freed: u64 = removed.iter().filter_map(|e| e.size).sum();
    Category {
        size_estimate: c.size_estimate.map(|s| s.saturating_sub(freed)),
        entries: kept,
        ..c.clone()
    }
}
