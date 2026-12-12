//! English text of a storage report: one line per step and per worktree that was acted on.

use std::fmt::Write;

use breather_proto::storage::{
    Category, CategoryKind, Outcome, Reason, Report, RunKind, Skip, StepKind, StepResult, Verdict,
    WorktreeRow,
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
        StepKind::Docker => "docker",
        StepKind::DerivedData => "Xcode DerivedData",
        StepKind::Lighten => "lighten",
        StepKind::Delete => "delete",
        StepKind::Keep => "keep",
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
    };
    let free = match (r.free_before, r.free_after) {
        (Some(b), Some(a)) => {
            let delta = i64::try_from(a).unwrap_or(i64::MAX) - i64::try_from(b).unwrap_or(0);
            format!("free {} -> {} ({})", size(b), size(a), freed(Some(delta)))
        }
        _ => "free space: not measured".into(),
    };
    format!("{kind}: {free}\n")
}

fn step_line(out: &mut String, s: &StepResult) {
    let status = match &s.skipped {
        Some(Skip::DryRun) if !s.paths.is_empty() => {
            format!("would remove {} folders", s.paths.len())
        }
        Some(skip) => format!("skipped ({})", skip_text(skip)),
        None => freed(s.freed_measured),
    };
    let _ = writeln!(out, "{}: {status}", step_name(s.kind));
    for p in &s.paths {
        let _ = writeln!(out, "  {p}");
    }
}

fn row_line(out: &mut String, row: &WorktreeRow, now_ms: i64) {
    let Some(outcome) = &row.outcome else {
        return;
    };
    let p = &row.path;
    let _ = match outcome {
        Outcome::Removed {
            archive,
            freed_measured,
        } => writeln!(
            out,
            "removed {p} ({})\narchive {archive}",
            freed(*freed_measured)
        ),
        Outcome::WouldRemove => writeln!(out, "would remove {p}"),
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
        Outcome::SnoozeFailed { error } => writeln!(out, "keep failed {p}: {error}"),
        Outcome::Snoozed { until_ms } => writeln!(
            out,
            "kept {p} for {} days",
            ((until_ms - now_ms).max(0) + DAY_MS - 1) / DAY_MS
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
        step_line(&mut out, s);
    }
    for row in &r.worktrees {
        row_line(&mut out, row, r.finished_ms);
    }
    for note in &r.log {
        let _ = writeln!(out, "note: {note}");
    }
    if r.kind != RunKind::Act {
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
