//! Disk view model: the current worktrees, caches and measured history from breatherd's reports.

use breather_proto::storage::{
    Category, CategoryEntry, CategoryKind, Outcome, Reason, Report, ReportSummary, RunKind,
    RunOrigin, Skip, StepKind, StepResult, Verdict, WorktreeRow,
};
use breather_proto::{StorageNow, StorageVerb};

use super::inflight::state_text;
use super::outcome::{self, LastClean, RESULT_MS};
use crate::format::{size, when};
use crate::module::Tone;
use crate::strings::{self, disk_actions as t, fill};

/// Decide rows listed before the "+N more" row.
pub const TOP_DECIDE: usize = 4;
pub const HISTORY_DAYS: i64 = 7;
const DAY_MS: i64 = 86_400_000;
/// History rows in the list; the overview shows the whole week.
const HISTORY_ROWS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub free: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowId {
    Overview,
    Item(String),
    More,
    Cache(CategoryKind),
    Log(usize),
}

pub fn key(id: &RowId) -> String {
    match id {
        RowId::Overview => "overview".to_string(),
        RowId::Item(path) => format!("wt:{path}"),
        RowId::More => "more".to_string(),
        RowId::Cache(kind) => format!("cat:{}", cache_slug(*kind)),
        RowId::Log(i) => format!("log:{i}"),
    }
}

pub fn parse_key(key: &str) -> RowId {
    match key.split_once(':') {
        Some(("wt", path)) => RowId::Item(path.to_string()),
        Some(("cat", slug)) => CACHE_ORDER
            .iter()
            .find(|k| cache_slug(**k) == slug)
            .map_or(RowId::Overview, |k| RowId::Cache(*k)),
        Some(("log", i)) => i.parse().map_or(RowId::Overview, RowId::Log),
        _ if key == "more" => RowId::More,
        _ => RowId::Overview,
    }
}

const CACHE_ORDER: [CategoryKind; 10] = [
    CategoryKind::Worktrees,
    CategoryKind::PnpmStore,
    CategoryKind::BuildOutput,
    CategoryKind::Docker,
    CategoryKind::NpmCache,
    CategoryKind::DerivedData,
    CategoryKind::LibraryCaches,
    CategoryKind::UvCache,
    CategoryKind::PlaywrightBrowsers,
    CategoryKind::StremioCache,
];

fn cache_slug(kind: CategoryKind) -> &'static str {
    match kind {
        CategoryKind::Worktrees => "worktrees",
        CategoryKind::PnpmStore => "pnpm",
        CategoryKind::NpmCache => "npm",
        CategoryKind::Docker => "docker",
        CategoryKind::DerivedData => "derived",
        CategoryKind::LibraryCaches => "library",
        CategoryKind::BuildOutput => "build",
        CategoryKind::UvCache => "uv",
        CategoryKind::PlaywrightBrowsers => "playwright",
        CategoryKind::StremioCache => "stremio",
    }
}

/// The colour slot of a category: fixed per kind, so a category keeps its colour.
pub fn cache_slot(kind: CategoryKind) -> usize {
    CACHE_ORDER.iter().position(|k| *k == kind).unwrap_or(0)
}

pub fn cache_name(kind: CategoryKind) -> &'static str {
    match kind {
        CategoryKind::Worktrees => strings::CAT_WORKTREES(),
        CategoryKind::PnpmStore => strings::CAT_PNPM(),
        CategoryKind::NpmCache => strings::CAT_NPM(),
        CategoryKind::Docker => strings::CAT_DOCKER(),
        CategoryKind::DerivedData => strings::CAT_DERIVED(),
        CategoryKind::LibraryCaches => strings::CAT_LIBRARY(),
        CategoryKind::BuildOutput => strings::CAT_BUILD(),
        CategoryKind::UvCache => strings::CAT_UV(),
        CategoryKind::PlaywrightBrowsers => strings::CAT_PLAYWRIGHT(),
        CategoryKind::StremioCache => strings::CAT_STREMIO(),
    }
}

/// The category a cleanup step empties, if any.
fn step_cache(kind: StepKind) -> Option<CategoryKind> {
    match kind {
        StepKind::PnpmStorePrune => Some(CategoryKind::PnpmStore),
        StepKind::NpmCacheClean => Some(CategoryKind::NpmCache),
        StepKind::BuildCaches | StepKind::RustTrim | StepKind::RustCap => {
            Some(CategoryKind::BuildOutput)
        }
        StepKind::Docker => Some(CategoryKind::Docker),
        StepKind::DerivedData => Some(CategoryKind::DerivedData),
        StepKind::UvCachePrune => Some(CategoryKind::UvCache),
        StepKind::PlaywrightBrowsers => Some(CategoryKind::PlaywrightBrowsers),
        StepKind::StremioCache => Some(CategoryKind::StremioCache),
        _ => None,
    }
}

fn step_name(kind: StepKind) -> &'static str {
    match kind {
        StepKind::PnpmStorePrune => strings::STEP_PNPM(),
        StepKind::BuildCaches => strings::STEP_BUILD(),
        StepKind::RustTrim => strings::STEP_RUST(),
        StepKind::RustCap => strings::STEP_RUST_CAP(),
        other => step_cache(other).map_or("", cache_name),
    }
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

/// One category on the overview: worktrees of every repo are one.
#[derive(Debug, Clone, PartialEq)]
pub struct Cache {
    pub kind: CategoryKind,
    pub size: Option<u64>,
    pub skipped: Option<Skip>,
    /// This category's step in the newest automatic cleanup that had one.
    pub last: Option<LastClean>,
    /// Largest first; only removable categories have them.
    pub entries: Vec<CategoryEntry>,
    pub entries_more: u32,
}

/// A finished run as the hero tells it.
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub text: String,
    pub freed: bool,
    /// Its first line in `DiskModel::history`, when it has one.
    pub line: Option<usize>,
}

/// One line of measured history. `freed` is statvfs-measured; `None` was not measured.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryLine {
    pub at_ms: i64,
    pub what: String,
    pub detail: String,
    /// `None` for a line that freed nothing by design (a refused action).
    pub freed: Option<Option<i64>>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DiskModel {
    items: Vec<WorktreeRow>,
    caches: Vec<Cache>,
    history: Vec<HistoryLine>,
    free: Option<u64>,
    total: Option<u64>,
    now_ms: i64,
    has_data: bool,
    /// breatherd's automatic runs; `None` when it could not be read.
    auto: Option<bool>,
    /// The user has reviewed a dry run; `None` (unknown) counts as not yet.
    reviewed: Option<bool>,
    /// The storage run breatherd has queued or running.
    now: Option<StorageNow>,
    /// Run summaries, newest first.
    log: Vec<ReportSummary>,
}

/// Is `r` still waiting on the user at `now_ms`?
fn decides(r: &WorktreeRow, now_ms: i64) -> bool {
    r.verdict == Verdict::Decide && r.snoozed_until_ms.is_none_or(|until| until <= now_ms)
}

fn same_run(s: &ReportSummary, r: &Report) -> bool {
    s.kind == r.kind && s.started_ms == r.started_ms && s.finished_ms == r.finished_ms
}

/// The worktrees as they stand: the newest full report, then the on-click acts after it.
fn current_items(base: Option<&Report>, log: &[ReportSummary]) -> Vec<WorktreeRow> {
    let mut items: Vec<WorktreeRow> = base
        .map(|b| {
            b.worktrees
                .iter()
                .filter(|r| !matches!(r.outcome, Some(Outcome::Removed { .. })))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let newer = log
        .iter()
        .take_while(|s| base.is_none_or(|b| !same_run(s, b) && s.finished_ms >= b.finished_ms));
    let acts: Vec<&ReportSummary> = newer.filter(|s| s.kind == RunKind::Act).collect();
    for act in acts.into_iter().rev() {
        for row in &act.acted {
            let at = items.iter().position(|r| r.path == row.path);
            match (&row.outcome, at) {
                (Some(Outcome::Removed { .. }), Some(i)) => {
                    items.remove(i);
                }
                (Some(Outcome::Removed { .. }), None) => {}
                (_, Some(i)) => items[i] = row.clone(),
                (_, None) => items.push(row.clone()),
            }
        }
    }
    items
}

fn caches(base: Option<&Report>, log: &[ReportSummary]) -> Vec<Cache> {
    let Some(base) = base else {
        return Vec::new();
    };
    let mut out: Vec<Cache> = Vec::new();
    for c in &base.categories {
        merge_category(&mut out, c);
    }
    for cache in &mut out {
        // A skipped step counts too: the line then says why the cleanup left it alone.
        cache.last = log
            .iter()
            .filter(|r| r.kind == RunKind::Clean)
            .find_map(|r| {
                // A category can have several steps: what ran counts, else why none did.
                let of_cache = |s: &&StepResult| step_cache(s.kind) == Some(cache.kind);
                let first = r.steps.iter().find(of_cache)?;
                let ran: Vec<&StepResult> = r
                    .steps
                    .iter()
                    .filter(of_cache)
                    .filter(|s| s.skipped.is_none())
                    .collect();
                let (freed, skipped) = if ran.is_empty() {
                    (first.freed_measured, first.skipped.clone())
                } else {
                    (sum_freed(&ran), None)
                };
                Some(LastClean {
                    at_ms: r.finished_ms,
                    freed,
                    skipped,
                })
            });
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.size.unwrap_or(0)));
    out
}

/// Worktree categories come one per repo: they add up into one.
fn merge_category(out: &mut Vec<Cache>, c: &Category) {
    match out.iter_mut().find(|o| o.kind == c.kind) {
        Some(o) => {
            o.size = match (o.size, c.size_estimate) {
                (Some(a), Some(b)) => Some(a + b),
                (a, b) => a.or(b),
            };
            o.entries.extend(c.entries.iter().cloned());
            o.entries_more += c.entries_more;
        }
        None => out.push(Cache {
            kind: c.kind,
            size: c.size_estimate,
            skipped: c.skipped.clone(),
            last: None,
            entries: c.entries.clone(),
            entries_more: c.entries_more,
        }),
    }
}

fn name_of(path: &str) -> String {
    path.rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or(path)
        .to_string()
}

fn sum_freed(steps: &[&breather_proto::storage::StepResult]) -> Option<i64> {
    steps
        .iter()
        .map(|s| s.freed_measured)
        .try_fold(0i64, |acc, f| f.map(|f| acc + f))
}

/// Removals of this many paths or more read as one line in the history list.
const GROUP_REMOVED: usize = 4;

/// Lines of one run: caches, removed and lightened worktrees, each with its measured figure.
/// `full` lists every removed path; the history list groups a long removal.
pub fn report_lines(r: &ReportSummary, full: bool) -> Vec<HistoryLine> {
    let detail = match r.kind {
        RunKind::Act => strings::MANUAL(),
        RunKind::Remove => t::REMOVE_MANUAL(),
        _ if r.origin == RunOrigin::Manual => strings::MANUAL(),
        _ => strings::AUTO(),
    };
    let line = |what: String, freed: Option<Option<i64>>| HistoryLine {
        at_ms: r.finished_ms,
        what,
        detail: detail.to_string(),
        freed,
    };
    let ran = |k: StepKind| {
        r.steps
            .iter()
            .filter(move |s| s.kind == k && s.skipped.is_none())
    };
    let mut out = Vec::new();
    if r.kind == RunKind::Remove {
        let (done, left) = outcome::removal_steps(r);
        if !full && done.len() >= GROUP_REMOVED {
            let freed = outcome::steps_freed(done.iter().copied());
            out.push(line(
                fill(t::HIST_REMOVED_MANY(), "n", done.len()),
                Some(freed),
            ));
        } else {
            for s in done {
                let name = s.entry.as_ref().map_or("", |e| e.label.as_str());
                out.push(line(
                    fill(t::ENTRY_REMOVED(), "name", name),
                    Some(s.freed_measured),
                ));
            }
        }
        for s in left {
            let name = s.entry.as_ref().map_or("", |e| e.label.as_str());
            let why = s.skipped.as_ref().map(t::entry_skip).unwrap_or_default();
            out.push(line(
                fill(&fill(t::ENTRY_SKIPPED(), "name", name), "why", why),
                None,
            ));
        }
        return out;
    }

    let cache_steps: Vec<_> = r
        .steps
        .iter()
        .filter(|s| s.skipped.is_none() && step_cache(s.kind).is_some())
        .collect();
    if !cache_steps.is_empty() {
        let names: Vec<&str> = cache_steps.iter().map(|s| step_name(s.kind)).collect();
        out.push(line(names.join(", "), Some(sum_freed(&cache_steps))));
    }

    let (removed, lightened) = (r.removed, r.lightened);
    if r.kind == RunKind::Act {
        for w in &r.acted {
            let name = name_of(&w.path);
            let freed = ran(StepKind::Delete)
                .chain(ran(StepKind::Lighten))
                .next()
                .map(|s| s.freed_measured);
            match &w.outcome {
                Some(Outcome::Removed { .. }) => {
                    out.push(line(fill(strings::ONE_REMOVED(), "name", &name), freed));
                }
                Some(Outcome::Lightened { .. }) => {
                    out.push(line(fill(strings::ONE_LIGHTENED(), "name", &name), freed));
                }
                Some(Outcome::Snoozed { .. }) | None => {}
                Some(_) => out.push(line(fill(strings::ONE_FAILED(), "name", &name), None)),
            }
        }
        return out;
    }
    if removed > 0 {
        let steps: Vec<_> = ran(StepKind::Worktrees).collect();
        out.push(line(
            fill(strings::WT_REMOVED(), "n", removed),
            Some(sum_freed(&steps)),
        ));
    }
    if lightened > 0 {
        let steps: Vec<_> = ran(StepKind::Lighten).collect();
        out.push(line(
            fill(strings::WT_LIGHTENED(), "n", lightened),
            Some(sum_freed(&steps)),
        ));
    }
    out
}

fn history(log: &[ReportSummary], now_ms: i64) -> Vec<HistoryLine> {
    let since = now_ms - HISTORY_DAYS * DAY_MS;
    log.iter()
        .filter(|r| {
            r.finished_ms >= since
                && matches!(r.kind, RunKind::Clean | RunKind::Act | RunKind::Remove)
        })
        .flat_map(|r| report_lines(r, false))
        .collect()
}

impl DiskModel {
    /// `report` is the newest full report, `log` the run summaries newest first; `space` is
    /// read live, the reports' own reading is the fallback.
    pub fn new(
        report: Option<&Report>,
        log: &[ReportSummary],
        space: Option<Space>,
        now_ms: i64,
    ) -> DiskModel {
        let newest_free = log
            .iter()
            .map(|r| (r.free_after, r.free_before))
            .chain(report.map(|r| (r.free_after, r.free_before)))
            .find_map(|(after, before)| after.or(before));
        DiskModel {
            items: current_items(report, log),
            caches: caches(report, log),
            history: history(log, now_ms),
            free: space.map(|s| s.free).or(newest_free),
            total: space.map(|s| s.total),
            now_ms,
            has_data: report.is_some() || !log.is_empty(),
            auto: None,
            reviewed: None,
            now: None,
            log: log.to_vec(),
        }
    }

    pub fn with_auto(self, auto: Option<bool>) -> DiskModel {
        DiskModel { auto, ..self }
    }

    pub fn with_reviewed(self, reviewed: Option<bool>) -> DiskModel {
        DiskModel { reviewed, ..self }
    }

    pub fn with_now(self, now: Option<StorageNow>) -> DiskModel {
        DiskModel { now, ..self }
    }

    /// Any storage run queued or running: the overview shows it, act included.
    pub fn running(&self) -> Option<&StorageNow> {
        self.now.as_ref()
    }

    /// The on-click run of the worktree at `path`, queued or running.
    pub fn running_for(&self, path: &str) -> Option<&StorageNow> {
        self.now
            .as_ref()
            .filter(|n| matches!(&n.verb, StorageVerb::Act { path: p, .. } if p == path))
    }

    /// The Remove run of `kind` entries, queued or running.
    pub fn running_remove(&self, kind: CategoryKind) -> Option<&StorageNow> {
        self.now
            .as_ref()
            .filter(|n| matches!(&n.verb, StorageVerb::Remove { kind: k, .. } if *k == kind))
    }

    /// The newest run's result while no run is on and it finished under `RESULT_MS` ago:
    /// its text, whether it freed space, and its first line in `history()`.
    pub fn result(&self, now_ms: i64) -> Option<RunResult> {
        if self.now.is_some() {
            return None;
        }
        let r = self.log.first()?;
        if now_ms - r.finished_ms >= RESULT_MS {
            return None;
        }
        let auto = r.origin == RunOrigin::Auto;
        Some(RunResult {
            text: outcome::result_text(r, auto)?,
            freed: outcome::freed_any(r),
            line: self.history.iter().position(|h| h.at_ms == r.finished_ms),
        })
    }

    /// The run behind a history line, for its own page.
    pub fn run_of(&self, line: usize) -> Option<&ReportSummary> {
        let at = self.history.get(line)?.at_ms;
        self.log.iter().find(|r| r.finished_ms == at)
    }

    pub fn cache(&self, kind: CategoryKind) -> Option<&Cache> {
        self.caches.iter().find(|c| c.kind == kind)
    }

    /// Only a known yes: until then the clean button runs a dry run.
    pub fn reviewed(&self) -> bool {
        self.reviewed == Some(true)
    }

    pub fn clean_label(&self) -> &'static str {
        if self.reviewed() {
            strings::CLEAN_NOW()
        } else {
            strings::REVIEW_RUN()
        }
    }

    /// Worktrees the newest dry run would remove, largest first.
    pub fn would_remove(&self) -> Vec<&WorktreeRow> {
        self.largest(|r| matches!(r.outcome, Some(Outcome::WouldRemove)))
    }

    /// Delete verdicts the newest run left alone because the user kept them.
    pub fn held(&self) -> Vec<&WorktreeRow> {
        self.largest(|r| {
            r.verdict == Verdict::Delete
                && matches!(
                    r.outcome,
                    Some(Outcome::Snoozed { .. } | Outcome::SnoozeFailed { .. })
                )
        })
    }

    fn largest(&self, pick: impl Fn(&WorktreeRow) -> bool) -> Vec<&WorktreeRow> {
        let mut v: Vec<&WorktreeRow> = self.items.iter().filter(|r| pick(r)).collect();
        v.sort_by(|a, b| {
            b.size_estimate
                .cmp(&a.size_estimate)
                .then(a.path.cmp(&b.path))
        });
        v
    }

    /// The line about automatic cleaning; nothing while its state is unknown.
    pub fn schedule(&self) -> Option<&'static str> {
        self.auto.map(|on| {
            if on {
                strings::NEXT_CLEAN()
            } else {
                strings::AUTO_OFF()
            }
        })
    }

    /// From whole reports, newest first, as breatherd would split them.
    #[cfg(test)]
    pub(crate) fn of_reports(log: &[Report], space: Option<Space>, now_ms: i64) -> DiskModel {
        let full = log
            .iter()
            .find(|r| matches!(r.kind, RunKind::Scan | RunKind::Clean | RunKind::DryRun));
        let summaries: Vec<ReportSummary> = log.iter().map(ReportSummary::of).collect();
        DiskModel::new(full, &summaries, space, now_ms)
    }

    pub fn has_data(&self) -> bool {
        self.has_data
    }

    pub fn free(&self) -> Option<u64> {
        self.free
    }

    pub fn total(&self) -> Option<u64> {
        self.total
    }

    /// Decide worktrees, largest first.
    pub fn decide(&self) -> Vec<&WorktreeRow> {
        self.largest(|r| decides(r, self.now_ms))
    }

    pub fn badge(&self) -> Option<u32> {
        let n = self.decide().len();
        (n > 0).then(|| u32::try_from(n).unwrap_or(u32::MAX))
    }

    pub fn item(&self, path: &str) -> Option<&WorktreeRow> {
        self.items.iter().find(|r| r.path == path)
    }

    pub fn caches(&self) -> &[Cache] {
        &self.caches
    }

    pub fn history(&self) -> &[HistoryLine] {
        &self.history
    }

    pub fn now_ms(&self) -> i64 {
        self.now_ms
    }

    /// Whole days since the worktree was last touched.
    pub fn days_untouched(&self, r: &WorktreeRow) -> Option<i64> {
        r.last_active_ms
            .map(|ms| ((self.now_ms - ms) / DAY_MS).max(0))
    }

    /// `expanded` lists every Decide row instead of the top ones and a "+N more" row.
    pub fn rows(&self, expanded: bool) -> Vec<Row> {
        let mut rows = vec![Row {
            id: RowId::Overview,
            section: None,
            title: strings::OVERVIEW().to_string(),
            subtitle: self
                .free
                .map(|f| format!("{} {}", size(f), strings::FREE()))
                .unwrap_or_default(),
            trailing: String::new(),
            tone: Tone::Normal,
        }];
        let decide = self.decide();
        let shown = if expanded { decide.len() } else { TOP_DECIDE };
        for r in decide.iter().take(shown) {
            rows.push(self.item_row(r));
        }
        let hidden = &decide[shown.min(decide.len())..];
        if expanded && decide.len() > TOP_DECIDE {
            // The same key as "+N more": picking it again folds the list.
            rows.push(Row {
                id: RowId::More,
                section: Some(strings::SEC_DECIDE()),
                title: strings::SHOW_LESS().to_string(),
                subtitle: String::new(),
                trailing: String::new(),
                tone: Tone::Muted,
            });
        }
        if !hidden.is_empty() {
            let total: u64 = hidden.iter().map(|r| r.size_estimate).sum();
            rows.push(Row {
                id: RowId::More,
                section: Some(strings::SEC_DECIDE()),
                title: fill(strings::MORE_ITEMS(), "n", hidden.len()),
                subtitle: fill(strings::MORE_TOTAL(), "size", size(total)),
                trailing: String::new(),
                tone: Tone::Muted,
            });
        }
        for c in self
            .caches
            .iter()
            .filter(|c| c.kind != CategoryKind::Worktrees)
        {
            rows.push(Row {
                id: RowId::Cache(c.kind),
                section: Some(strings::SEC_CACHES()),
                title: cache_name(c.kind).to_string(),
                subtitle: self.cache_sub(c),
                trailing: c.size.map(size).unwrap_or_default(),
                tone: Tone::Muted,
            });
        }
        for (i, h) in self.history.iter().take(HISTORY_ROWS).enumerate() {
            rows.push(Row {
                id: RowId::Log(i),
                section: Some(strings::SEC_HISTORY()),
                title: h.what.clone(),
                subtitle: when(h.at_ms, self.now_ms),
                trailing: freed_text(h.freed),
                tone: Tone::Good,
            });
        }
        rows
    }

    fn item_row(&self, r: &WorktreeRow) -> Row {
        let mut sub = name_of(&r.repo);
        if let Some(now) = self.running_for(&r.path) {
            sub = state_text(now);
        } else if let Some(days) = self.days_untouched(r) {
            sub = format!("{sub}, {} {}", strings::days(days), strings::UNTOUCHED());
        }
        Row {
            id: RowId::Item(r.path.clone()),
            section: Some(strings::SEC_DECIDE()),
            title: name_of(&r.path),
            subtitle: sub,
            trailing: size(r.size_estimate),
            tone: Tone::Warn,
        }
    }

    pub fn cache_sub(&self, c: &Cache) -> String {
        if let Some(text) = outcome::last_text(c.kind, c.last.as_ref(), self.now_ms) {
            return text;
        }
        if let Some(s) = &c.skipped {
            return strings::skip(s);
        }
        match c.kind {
            CategoryKind::Docker => strings::DOCKER_SUB().to_string(),
            CategoryKind::BuildOutput => strings::BUILD_SUB().to_string(),
            _ => String::new(),
        }
    }
}

/// "+14 GB" for a measured figure, "not measured" when it was not measured.
pub fn freed_text(freed: Option<Option<i64>>) -> String {
    match freed {
        Some(Some(bytes)) => crate::format::signed_size(bytes),
        Some(None) => strings::UNMEASURED().to_string(),
        None => String::new(),
    }
}

pub fn repo_name(r: &WorktreeRow) -> String {
    name_of(&r.repo)
}

pub fn worktree_name(r: &WorktreeRow) -> String {
    name_of(&r.path)
}

/// The names shown and how many more a bounded report left out.
pub fn local_files(r: &WorktreeRow) -> Option<(&[String], u32)> {
    r.reasons.iter().find_map(|x| match x {
        Reason::LocalFiles { names, more } => Some((names.as_slice(), *more)),
        _ => None,
    })
}

#[cfg(test)]
pub(crate) mod tests;
