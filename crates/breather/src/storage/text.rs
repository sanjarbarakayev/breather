//! English text of a storage report: one line per step and per worktree that was acted on.

use std::fmt::Write;

use breather_proto::storage::{
    Category, CategoryEntry, CategoryKind, Outcome, Reason, Report, RunKind, Skip, StepKind,
    StepResult, Verdict, WorktreeRow,
};

const DAY_MS: i64 = 86_400_000;

/// Disk sizes are decimal, as Finder shows them.
fn size(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{} MB", bytes / 1_000_000)
    }
}

fn freed(measured: Option<i64>) -> String {
    match measured {
        Some(n) if n < 0 => format!("freed -{}", size(n.unsigned_abs())),
        Some(n) => format!("freed {}", size(n.unsigned_abs())),
        None => "freed: not measured".into(),
    }
}

fn step_name(kind: StepKind) -> &'static str {
    match kind {
        StepKind::PnpmStorePrune => "pnpm store prune",
        StepKind::NpmCacheClean => "npm cache clean",
        StepKind::Worktrees => "worktrees",
        StepKind::BuildCaches => "build caches",
        StepKind::RustTrim => "Rust target trim",
        StepKind::RustCap => "Rust target over the cap",
        StepKind::Docker => "docker",
        StepKind::DerivedData => "Xcode DerivedData",
        StepKind::UvCachePrune => "uv cache prune",
        StepKind::PlaywrightBrowsers => "unused Playwright browsers",
        StepKind::StremioCache => "Stremio cache",
        StepKind::Lighten => "lighten",
        StepKind::Delete => "delete",
        StepKind::Keep => "keep",
        StepKind::Remove => "remove",
    }
}

fn skip_text(skip: &Skip) -> String {
    match skip {
        Skip::MissingTool { tool } => format!("{tool} is not installed"),
        Skip::Timeout { tool } => format!("{tool} timed out"),
        Skip::Failed { tool } => format!("{tool} failed"),
        Skip::DockerNotRunning => "Docker is not running".into(),
        Skip::EnoughFree => "over 40 GB free".into(),
        Skip::DryRun => "dry run".into(),
        Skip::NotAWorktree => "not a worktree".into(),
        Skip::SnoozesUnreadable => "snoozes.json is unreadable, repair it".into(),
        Skip::AppRunning { app } => format!("{app} is running"),
        Skip::PlaywrightLinksUnreadable => "Playwright's .links could not be read".into(),
        Skip::NotAllowed => "not an allowed path for its category".into(),
        Skip::Gone => "no longer there".into(),
        Skip::NotADirectory => "a symlink or a file, not a folder".into(),
        Skip::Tracked => "git does not report it ignored".into(),
        Skip::GitUnreadable => "git could not tell whether it is ignored".into(),
        Skip::InUse => "a process works inside".into(),
        Skip::ProcessesUnreadable => "running processes could not be listed".into(),
        Skip::RemoveFailed => "removing failed".into(),
        Skip::NestedRepo => "a git repo or worktree lives inside".into(),
        Skip::Unreadable => "its contents could not all be checked".into(),
        Skip::Recent => "touched in the last 14 days, or the time could not be read".into(),
        Skip::BuildRunning => "cargo is building there".into(),
        Skip::JobRunning => "a job runs in that repo".into(),
        Skip::JobsUnreadable => "running jobs could not be listed".into(),
        Skip::RecentlyBuilt => "built within the last hour".into(),
        Skip::AwaitingApproval => "waiting for approval".into(),
        Skip::Stopped => "the run was stopped".into(),
    }
}

fn reason_text(r: &Reason) -> String {
    match r {
        Reason::MergedClean => "merged and clean".into(),
        Reason::ParkedSlot => "parked Desktop slot".into(),
        Reason::NotAgent => "not an agent worktree".into(),
        Reason::MainCheckout => "main checkout".into(),
        Reason::Unmerged { commits, on_remote } => {
            let remote = if *on_remote { ", on a remote" } else { "" };
            format!("{commits} unmerged commits{remote}")
        }
        Reason::Uncommitted { files } => format!("{files} uncommitted files"),
        Reason::LocalFiles { names, more } => match more {
            0 => format!("local files: {}", names.join(", ")),
            n => format!("local files: {} and {n} more", names.join(", ")),
        },
        Reason::LiveSession => "live session".into(),
        Reason::ProcessInside => "a process works inside".into(),
        Reason::Recent => "recently active".into(),
        Reason::Locked => "locked".into(),
        Reason::Unknown { facts } => format!("unreadable: {facts:?}"),
        Reason::HiddenChanges { files } => format!("{files} files with hidden changes"),
        Reason::ReflogOnly { commits } => format!("{commits} commits only in the reflog"),
        Reason::Submodules { count } => format!("{count} submodules"),
        Reason::Leased => "leased by Claude Desktop".into(),
        Reason::DesktopSession { title } => session_text("Desktop session", title),
        Reason::IdleDesktopSession { title } => {
            session_text("Desktop session idle over 14 days", title)
        }
        Reason::JustCreated => "created under an hour ago".into(),
    }
}

fn session_text(what: &str, title: &Option<String>) -> String {
    match title {
        Some(t) => format!("{what}: {t}"),
        None => what.into(),
    }
}

fn reasons(rs: &[Reason]) -> String {
    rs.iter().map(reason_text).collect::<Vec<_>>().join("; ")
}

fn verdict_name(v: Verdict) -> &'static str {
    match v {
        Verdict::Delete => "delete",
        Verdict::Decide => "decide",
        Verdict::Lighten => "lighten",
        Verdict::Keep => "keep",
    }
}

fn header(r: &Report) -> String {
    let kind = match r.kind {
        RunKind::Scan => "scan",
        RunKind::Clean => "clean",
        RunKind::DryRun => "dry run",
        RunKind::Act => "act",
        RunKind::Remove => "remove",
    };
    let free = match (r.kind, r.free_before, r.free_after) {
        // One reading only: what other processes did meanwhile is not ours to claim.
        (RunKind::DryRun, _, Some(a)) => format!("free now {}", size(a)),
        (_, Some(b), Some(a)) => {
            let delta = i64::try_from(a).unwrap_or(i64::MAX) - i64::try_from(b).unwrap_or(0);
            format!("free {} -> {} ({})", size(b), size(a), freed(Some(delta)))
        }
        _ => "free space: not measured".into(),
    };
    format!("{kind}: {free}\n")
}

/// What a dry run would do to worktrees in this step, and how many it holds back.
fn would(r: &Report, kind: StepKind) -> Option<String> {
    let count = |f: fn(&Outcome) -> bool| {
        r.worktrees
            .iter()
            .filter(|w| w.outcome.as_ref().is_some_and(f))
            .count()
    };
    let held = count(|o| matches!(o, Outcome::Snoozed { .. } | Outcome::SnoozeFailed { .. }));
    let text = match kind {
        StepKind::Worktrees => format!(
            "would remove {}",
            count(|o| matches!(o, Outcome::WouldRemove))
        ),
        StepKind::Lighten => format!(
            "would lighten {}",
            count(|o| matches!(o, Outcome::WouldLighten { .. }))
        ),
        _ => return None,
    };
    // Held rows belong to the worktree step: Delete verdicts are not lightened.
    Some(match (kind, held) {
        (StepKind::Worktrees, 1..) => format!("{text}, {held} held"),
        _ => text,
    })
}

fn step_line(out: &mut String, r: &Report, s: &StepResult) {
    if let Some(e) = &s.entry {
        entry_line(out, s, e);
        return;
    }
    let status = match (&s.skipped, would(r, s.kind)) {
        (Some(Skip::DryRun), _) if !s.paths.is_empty() => {
            format!("would remove {} folders", s.paths.len())
        }
        (Some(Skip::DryRun), Some(text)) => text,
        (Some(skip), _) => format!("skipped ({})", skip_text(skip)),
        (None, _) => freed(s.freed_measured),
    };
    let _ = writeln!(out, "{}: {status}", step_name(s.kind));
    for p in &s.paths {
        let _ = writeln!(out, "  {p}");
    }
}

/// One path of a `Remove` run.
fn entry_line(out: &mut String, s: &StepResult, e: &CategoryEntry) {
    let about = e
        .size
        .map(|n| format!(", about {}", size(n)))
        .unwrap_or_default();
    let _ = match &s.skipped {
        None => writeln!(
            out,
            "removed {} ({}{about}, {})",
            e.label,
            e.path,
            freed(s.freed_measured)
        ),
        Some(skip) => writeln!(out, "skipped {} ({}): {}", e.label, e.path, skip_text(skip)),
    };
    if !s.detail.is_empty() {
        let _ = writeln!(out, "  error: {}", s.detail);
    }
}

fn days_left(until_ms: i64, now_ms: i64) -> i64 {
    (until_ms.saturating_sub(now_ms).max(0)).saturating_add(DAY_MS - 1) / DAY_MS
}

fn row_line(out: &mut String, row: &WorktreeRow, r: &Report) {
    let Some(outcome) = &row.outcome else {
        return;
    };
    let now_ms = r.finished_ms;
    let p = &row.path;
    let clicked = r.kind == RunKind::Act;
    let _ = match outcome {
        Outcome::Removed {
            archive,
            freed_measured,
        } => writeln!(
            out,
            "removed {p} ({})\narchive {archive}",
            freed(*freed_measured)
        ),
        Outcome::WouldRemove => writeln!(
            out,
            "would remove {p} (repo {}, about {}): {}",
            row.repo,
            size(row.size_estimate),
            reasons(&row.reasons)
        ),
        Outcome::Lightened {
            folders,
            errors,
            freed_measured,
        } => {
            let _ = writeln!(
                out,
                "lightened {p}: {} ({})",
                folders.join(", "),
                freed(*freed_measured)
            );
            errors
                .iter()
                .try_for_each(|e| writeln!(out, "  error: {e}"))
        }
        Outcome::WouldLighten { folders } => {
            writeln!(out, "would lighten {p}: {}", folders.join(", "))
        }
        Outcome::Refused {
            verdict,
            reasons: rs,
        } => writeln!(
            out,
            "refused {p}: now {} ({})",
            verdict_name(*verdict),
            reasons(rs)
        ),
        Outcome::ArchiveFailed { error } => {
            writeln!(out, "not removed {p}: archive failed: {error}")
        }
        Outcome::RemoveFailed { error } => writeln!(out, "remove failed {p}: {error}"),
        Outcome::ChangedWhileArchiving { archive } => writeln!(
            out,
            "not removed {p}: it changed while archiving (archive {archive})"
        ),
        Outcome::SnoozeFailed { error } if clicked => writeln!(out, "keep failed {p}: {error}"),
        Outcome::SnoozeFailed { error } => writeln!(out, "held {p}: {error}"),
        Outcome::Snoozed { until_ms } if clicked => {
            writeln!(out, "kept {p} for {} days", days_left(*until_ms, now_ms))
        }
        Outcome::Snoozed { until_ms } => writeln!(
            out,
            "held {p}: kept by hand for {} more days",
            days_left(*until_ms, now_ms)
        ),
    };
}

fn category_name(c: &Category) -> String {
    let name = match c.kind {
        CategoryKind::Worktrees => "worktrees",
        CategoryKind::PnpmStore => "pnpm store",
        CategoryKind::NpmCache => "npm cache",
        CategoryKind::Docker => "docker",
        CategoryKind::DerivedData => "Xcode DerivedData",
        CategoryKind::LibraryCaches => "Library/Caches",
        CategoryKind::BuildOutput => "build output",
        CategoryKind::UvCache => "uv cache",
        CategoryKind::PlaywrightBrowsers => "Playwright browsers",
        CategoryKind::StremioCache => "Stremio cache",
    };
    match &c.label {
        Some(label) => format!("{name} {label}"),
        None => name.into(),
    }
}

fn scan_summary(out: &mut String, r: &Report) {
    let count = |v| r.worktrees.iter().filter(|w| w.verdict == v).count();
    let _ = writeln!(
        out,
        "worktrees: {} delete, {} decide, {} lighten, {} keep",
        count(Verdict::Delete),
        count(Verdict::Decide),
        count(Verdict::Lighten),
        count(Verdict::Keep)
    );
    for c in &r.categories {
        let size = match (&c.skipped, c.size_estimate) {
            (Some(skip), _) => format!("skipped ({})", skip_text(skip)),
            (None, Some(n)) => format!("about {}", size(n)),
            (None, None) => "not measured".into(),
        };
        let _ = writeln!(out, "{}: {size}", category_name(c));
    }
}

/// Decide items the user has not snoozed.
fn decide_count(r: &Report) -> usize {
    r.worktrees
        .iter()
        .filter(|w| w.verdict == Verdict::Decide)
        .filter(|w| w.snoozed_until_ms.is_none_or(|t| t <= r.finished_ms))
        .count()
}

pub fn render(r: &Report) -> String {
    let mut out = header(r);
    if r.kind == RunKind::Scan {
        scan_summary(&mut out, r);
    }
    for s in &r.steps {
        step_line(&mut out, r, s);
    }
    for row in &r.worktrees {
        row_line(&mut out, row, r);
    }
    for note in &r.log {
        let _ = writeln!(out, "note: {note}");
    }
    if !matches!(r.kind, RunKind::Act | RunKind::Remove) {
        let _ = writeln!(out, "decide: {} worktrees need a decision", decide_count(r));
    }
    out
}

/// An on-click action did what it was asked.
pub fn act_succeeded(r: &Report) -> bool {
    r.worktrees.iter().any(|w| {
        matches!(
            w.outcome,
            Some(Outcome::Removed { .. } | Outcome::Lightened { .. } | Outcome::Snoozed { .. })
        )
    })
}
