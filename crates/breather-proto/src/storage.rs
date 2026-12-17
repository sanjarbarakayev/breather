//! Storage reports: what `breather storage` found and did, shared by breatherd and Breather.app.
//!
//! Every reason and skip is a code; the CLI and Breather.app render the text.

use serde::{Deserialize, Serialize};

mod bound;
mod removal;

pub use bound::{ENTRIES_MAX, ReportSummary};

/// The most paths one `Remove` run takes; a longer list is refused whole.
pub const REMOVE_MAX: usize = 100;

/// Days without a touch before a folder counts as stale: the cleanup and the bulk removal.
pub const STALE_DAYS: i64 = 14;

/// How long a dry run can still be approved.
pub const APPROVAL_MAX_AGE_MS: i64 = 7 * 86_400_000;

/// One path a gated step would remove, as the dry run saw it: an approval covers this
/// folder or file, not whatever later has its name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Unit {
    pub path: String,
    pub dev: u64,
    pub ino: u64,
}

/// The newest dry run that can still be approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub dry_run_ms: i64,
    pub units: Vec<Unit>,
}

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

/// Who started a run: breatherd's own schedule, or a request (Breather.app, `breather storage` by hand).
/// Runs stored before this was recorded read as `Auto`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunOrigin {
    #[default]
    Auto,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunKind {
    Scan,
    Clean,
    DryRun,
    Act,
    /// Category entries removed on request, one step per path.
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepKind {
    PnpmStorePrune,
    NpmCacheClean,
    Worktrees,
    BuildCaches,
    /// Superseded builds and old incremental data in a large cargo `target/`.
    RustTrim,
    /// A whole cargo profile removed: the trim left `target/` over the cap.
    RustCap,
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
    /// One path of a `Remove` run; its `StepResult::entry` names it.
    Remove,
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
    /// Not the exact shape its category allows: outside its root, not canonical, `ms-playwright`,
    /// or a build folder whose parent is not a main checkout under the dev root.
    NotAllowed,
    /// The path no longer exists.
    Gone,
    /// A symlink or a file, not a real directory.
    NotADirectory,
    /// git does not report the folder ignored, or tracks files inside it.
    Tracked,
    /// git could not tell whether the folder is ignored.
    GitUnreadable,
    /// A running process has its working directory inside.
    InUse,
    /// Running processes could not be listed, so use is unknown.
    ProcessesUnreadable,
    /// Removing failed part-way; the error is in the step's `detail`.
    RemoveFailed,
    /// A git repo or worktree lives inside: its own `.git`, or a worktree its repo lists.
    NestedRepo,
    /// Its contents could not all be read, or were too many to search for a nested repo.
    Unreadable,
    /// A bulk removal met a folder touched within `STALE_DAYS`, or could not tell.
    Recent,
    /// cargo holds a lock of this `target/`.
    BuildRunning,
    /// A job breatherd sees runs inside the checkout.
    JobRunning,
    /// breatherd could not say which jobs run.
    JobsUnreadable,
    /// Something in the `target/` was written within the last hour.
    RecentlyBuilt,
    /// A gated step: the user has not approved these units.
    AwaitingApproval,
    /// The run was stopped before this path was done; part of it may be gone.
    Stopped,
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
    /// The entry a `Remove` step handled; its size is `du` before removal.
    #[serde(default)]
    pub entry: Option<CategoryEntry>,
    /// What a gated step would remove, or leaves waiting for approval.
    #[serde(default)]
    pub units: Vec<Unit>,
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
    /// Largest first; only BuildOutput, LibraryCaches and DerivedData have entries.
    #[serde(default)]
    pub entries: Vec<CategoryEntry>,
    /// Entries left out of a bounded report.
    #[serde(default)]
    pub entries_more: u32,
}

/// One folder of a category, removable one by one through `StorageVerb::Remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryEntry {
    /// Canonical path; what `Remove` takes.
    pub path: String,
    /// `repo/dir`, the app's name, or the Xcode project name.
    pub label: String,
    /// `du` bytes, `None` when it could not be measured.
    pub size: Option<u64>,
    pub touched_ms: Option<i64>,
    /// Whether a `Remove` would be tried; re-checked at run time either way.
    pub removable: bool,
    /// Why it is not removable, when known at scan time.
    #[serde(default)]
    pub blocked: Option<Skip>,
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
                entry: None,
                units: Vec::new(),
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
                entries: vec![],
                entries_more: 0,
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
