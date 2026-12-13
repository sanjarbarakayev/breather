//! Storage reports: what `breather storage` found and did, shared by breatherd and Breather.app.
//!
//! Every reason and skip is a code; the CLI and Breather.app render the text.

use serde::{Deserialize, Serialize};

mod bound;

pub use bound::ReportSummary;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Agent,
    GitButler,
    Other,
    Main,
}

/// A fact that could not be read. Its field holds a placeholder that must not be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unknown {
    Head,
    Base,
    Merge,
    Status,
    Ignored,
    Processes,
    Sessions,
    LastCommit,
    /// The newest-file walk hit an unreadable folder or its entry limit.
    Activity,
    /// `git ls-files` failed: hidden changes and submodules are unknown.
    Index,
    Reflog,
    /// The path is not the top of a worktree its repo lists (a half-removed
    /// worktree or a subfolder): git would describe the enclosing checkout.
    Worktree,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    /// Removed automatically, after its summary is archived.
    Delete,
    /// Unmerged or dirty and inactive: the user decides; rebuildable folders may be lightened.
    Decide,
    /// Only rebuildable folders may go (a parked Desktop pool slot).
    Lighten,
    Keep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reason {
    MergedClean,
    ParkedSlot,
    NotAgent,
    MainCheckout,
    Unmerged {
        commits: u32,
        on_remote: bool,
    },
    Uncommitted {
        files: u32,
    },
    LocalFiles {
        names: Vec<String>,
        /// Names left out of a bounded report.
        #[serde(default)]
        more: u32,
    },
    LiveSession,
    ProcessInside,
    Recent,
    /// `git worktree lock`ed by its owner.
    Locked,
    /// Facts that could not be read: never acted on.
    Unknown {
        facts: Vec<Unknown>,
    },
    /// Assume-unchanged or skip-worktree files whose changes `git status` hides.
    HiddenChanges {
        files: u32,
    },
    /// Commits only the worktree's HEAD reflog still reaches.
    ReflogOnly {
        commits: u32,
    },
    /// Submodule history lives in the worktree's admin dir.
    Submodules {
        count: u32,
    },
    /// Leased in Claude Desktop's worktree registry.
    Leased,
    /// A non-archived Desktop session worked here in the last 14 days.
    DesktopSession {
        title: Option<String>,
    },
    /// A non-archived Desktop session, idle over 14 days: the user decides.
    IdleDesktopSession {
        title: Option<String>,
    },
    /// An agent worktree made under an hour ago: its session may not be registered yet.
    JustCreated,
}

/// An on-click action on one worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    /// Archive (summary, bundle, local files) first, then remove; may force.
    Delete,
    /// Remove rebuildable folders; code stays.
    Lighten,
    /// Leave it out of the decide list until `until_ms`.
    Keep { until_ms: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunKind {
    Scan,
    Clean,
    DryRun,
    Act,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepKind {
    PnpmStorePrune,
    NpmCacheClean,
    Worktrees,
    BuildCaches,
    Docker,
    DerivedData,
    /// `uv cache prune`.
    UvCachePrune,
    /// Playwright browser revisions no live project uses.
    PlaywrightBrowsers,
    /// Stremio's stream cache entries untouched 14 days.
    StremioCache,
    Lighten,
    /// On-click steps.
    Delete,
    Keep,
}

/// Why a step or item did not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Skip {
    MissingTool {
        tool: String,
    },
    Timeout {
        tool: String,
    },
    /// The tool ran and exited non-zero; its stderr is in `detail`.
    Failed {
        tool: String,
    },
    DockerNotRunning,
    /// Disk free is already above the stop line.
    EnoughFree,
    DryRun,
    /// The path is not a worktree of a readable repo.
    NotAWorktree,
    /// `snoozes.json` exists but cannot be read: no automatic action that run.
    SnoozesUnreadable,
    /// The app that owns the cache is running.
    AppRunning {
        app: String,
    },
    /// Playwright's `.links` (which projects use which browsers) could not be read.
    PlaywrightLinksUnreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepResult {
    pub kind: StepKind,
    /// Disk free after minus before (statvfs), never a `du` figure; `None` when a
    /// reading failed. For the worktree and lighten steps it is the sum of their
    /// rows' figures, so rows are a breakdown of their step and never added to it.
    /// Other writers on the disk move these figures too; the run's own total is
    /// `Report::free_after - Report::free_before`.
    pub freed_measured: Option<i64>,
    /// Technical detail for logs: tool output tail, counts, an error.
    pub detail: String,
    pub skipped: Option<Skip>,
    /// Folders a cache step removed, or would remove on a dry run.
    #[serde(default)]
    pub paths: Vec<String>,
}

/// What happened to one worktree in this run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Removed {
        archive: String,
        /// Part of its step's figure; see `StepResult::freed_measured`.
        freed_measured: Option<i64>,
    },
    WouldRemove,
    Lightened {
        folders: Vec<String>,
        /// Folders that could not be removed, with the error.
        errors: Vec<String>,
        freed_measured: Option<i64>,
    },
    WouldLighten {
        folders: Vec<String>,
    },
    /// The on-the-spot re-check no longer allows the action.
    Refused {
        verdict: Verdict,
        reasons: Vec<Reason>,
    },
    /// Nothing was removed: the archive could not be written.
    ArchiveFailed {
        error: String,
    },
    RemoveFailed {
        error: String,
    },
    /// The worktree changed while its archive was written; nothing was removed.
    ChangedWhileArchiving {
        archive: String,
    },
    SnoozeFailed {
        error: String,
    },
    Snoozed {
        until_ms: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRow {
    pub path: String,
    /// The repo's main checkout.
    pub repo: String,
    pub kind: Kind,
    pub branch: Option<String>,
    pub head: String,
    pub verdict: Verdict,
    pub reasons: Vec<Reason>,
    /// `du` bytes: an estimate (APFS clones), shown as "about".
    pub size_estimate: u64,
    pub last_active_ms: Option<i64>,
    pub session_titles: Vec<String>,
    pub snoozed_until_ms: Option<i64>,
    pub outcome: Option<Outcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CategoryKind {
    /// Linked worktrees of one repo (`Category::label` is the repo).
    Worktrees,
    PnpmStore,
    NpmCache,
    Docker,
    DerivedData,
    LibraryCaches,
    /// `node_modules`, `.next`, `dist`, `.turbo`, `target` of main checkouts.
    BuildOutput,
    UvCache,
    PlaywrightBrowsers,
    StremioCache,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    pub kind: CategoryKind,
    pub label: Option<String>,
    /// `du` bytes, `None` when it could not be measured.
    pub size_estimate: Option<u64>,
    pub skipped: Option<Skip>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub kind: RunKind,
    pub started_ms: i64,
    pub finished_ms: i64,
    /// statvfs readings; `None` when one failed. A dry run has no `free_before`:
    /// its one reading is `free_after` ("free now"), so it never shows a freed figure.
    pub free_before: Option<u64>,
    pub free_after: Option<u64>,
    pub steps: Vec<StepResult>,
    pub worktrees: Vec<WorktreeRow>,
    pub categories: Vec<Category>,
    /// Problems that did not stop the run (a corrupt snooze file).
    #[serde(default)]
    pub log: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_round_trips() {
        let report = Report {
            kind: RunKind::Clean,
            started_ms: 1,
            finished_ms: 2,
            free_before: Some(3),
            free_after: None,
            steps: vec![StepResult {
                kind: StepKind::PnpmStorePrune,
                freed_measured: Some(-5),
                detail: "ok".into(),
                skipped: Some(Skip::MissingTool {
                    tool: "pnpm".into(),
                }),
                paths: vec![],
            }],
            worktrees: vec![WorktreeRow {
                path: "/w".into(),
                repo: "/r".into(),
                kind: Kind::Agent,
                branch: None,
                head: "a".repeat(40),
                verdict: Verdict::Keep,
                reasons: vec![Reason::Unknown {
                    facts: vec![Unknown::Head],
                }],
                size_estimate: 6,
                last_active_ms: None,
                session_titles: vec![],
                snoozed_until_ms: Some(7),
                outcome: Some(Outcome::Refused {
                    verdict: Verdict::Keep,
                    reasons: vec![Reason::ProcessInside],
                }),
            }],
            categories: vec![Category {
                kind: CategoryKind::Docker,
                label: None,
                size_estimate: None,
                skipped: Some(Skip::DockerNotRunning),
            }],
            log: vec!["snoozes.json was corrupt".into()],
        };
        let json = serde_json::to_string(&report).unwrap();
        assert_eq!(serde_json::from_str::<Report>(&json).unwrap(), report);
        let keep = Action::Keep { until_ms: 9 };
        let json = serde_json::to_string(&keep).unwrap();
        assert_eq!(serde_json::from_str::<Action>(&json).unwrap(), keep);
    }
}
