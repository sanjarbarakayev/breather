//! Every UI label, in English. Technical terms (worktree, branch, commit) stay as they are.

pub const FOLDER_MAC: &str = "Mac";
pub const OVERVIEW: &str = "Overview";
pub const SEC_RUNNING: &str = "Running";
pub const SEC_WAITING: &str = "Queued";
pub const SEC_OUTSIDE: &str = "Outside the queue";
pub const SEC_RECENT: &str = "Recently finished";
pub const STOP: &str = "Stop";
pub const ALLOW: &str = "Allow";
pub const RESUME: &str = "Resume";
pub const FROZEN: &str = "frozen";
pub const STALLED: &str = "Stalled";
pub const STALLED_FOR: &str = "{state}: no progress for {n} min";
pub const FLAGGED: &str = "flagged";
pub const FREEZE_ON: &str = "Freeze: on";
pub const FREEZE_OFF: &str = "Freeze: off";
pub const BREATHERD_DOWN: &str = "breatherd is not responding";
pub const OPEN_BREATHER: &str = "Open Breather";
pub const QUIT: &str = "Quit";
pub const CONFIRM_STOP: &str = "Stop the running job?";
pub const CONFIRM_FREEZE: &str = "Turn on freeze?";
pub const ZONE_GREEN: &str = "Green zone";
pub const ZONE_YELLOW: &str = "Yellow zone";
pub const ZONE_RED: &str = "Red zone";
pub const NO_MODULES: &str = "No modules connected";
pub const UNIT_MIN: &str = "min";
pub const ORIGIN_CLAUDE: &str = "Claude";
pub const ORIGIN_EDITOR: &str = "Editor";
pub const ORIGIN_GIT_HOOK: &str = "Git hook";
pub const ORIGIN_TERMINAL: &str = "Terminal";
pub const ORIGIN_OTHER: &str = "Other";
pub const CONFIRM: &str = "Confirm";
pub const CANCEL: &str = "Cancel";
pub const FREEZE: &str = "Auto-freeze";
pub const FREEZE_HINT: &str = "heavy jobs pause in the red zone";
pub const FROZEN_COUNT: &str = "frozen";
pub const AGO: &str = "ago";
pub const PRESSURE: &str = "pressure";
pub const PRESSURE_NORMAL: &str = "normal";
pub const PRESSURE_WARN: &str = "warning";
pub const PRESSURE_CRITICAL: &str = "critical";
pub const FACT_DISK: &str = "Disk free";
pub const ZONE_NOTE_YELLOW: &str = "new heavy jobs wait in the queue";
pub const ZONE_NOTE_RED: &str = "new jobs wait in the queue";
pub const CHART_MEMORY: &str = "Memory";
pub const CHART_SWAPIN: &str = "Swap reads";
pub const IN_SWAP: &str = "in swap";
pub const REASON_CRITICAL: &str = "macOS memory pressure is critical";
pub const REASON_SWAPINS: &str = "reading a lot from swap";
pub const REASON_AVAILABLE_RED: &str = "under 1.5 GB free";
pub const REASON_AVAILABLE_YELLOW: &str = "under 3 GB free";
pub const CHART_CPU: &str = "CPU";
pub const CHART_LOAD: &str = "Load, 1 min";
pub const AXIS_NOW: &str = "now";
pub const RULE_YELLOW: &str = "yellow";
pub const RULE_RED: &str = "red";
pub const CPU_P: &str = "P";
pub const CPU_E: &str = "E";
pub const TIMES: &str = "runs";
pub const LAST: &str = "last";
pub const FAILED: &str = "exit";
pub const D_COMMAND: &str = "Command";
pub const D_FOLDER: &str = "Folder";
pub const D_ORIGIN: &str = "Source";
pub const D_SESSION: &str = "Session";
pub const D_QUEUE_ID: &str = "Queue ID";
pub const D_STARTED: &str = "Started";
pub const D_STALL_REASON: &str = "Reason";
pub const D_STALL_QUIET: &str = "Quiet for";
pub const D_WAITED: &str = "Waited";
pub const D_RAN: &str = "Ran for";
pub const D_PEAK_P90: &str = "Peak memory, p90";
pub const D_DURATION_P50: &str = "Duration, p50";
pub const D_LAST_RUNS: &str = "Recent runs";
pub const D_NO_RUNS: &str = "No history";
pub const PALETTE_HINT: &str = "Command, folder or row";
pub const PALETTE_EMPTY: &str = "Nothing found";
pub const FREEZE_CMD_ON: &str = "Turn freeze on";
pub const FREEZE_CMD_OFF: &str = "Turn freeze off";
pub const MORE_JOBS: &str = "more";

/// The menubar line for jobs past the menu cap, such as `+59 more`.
pub fn more_jobs(n: u32) -> String {
    format!("+{n} {MORE_JOBS}")
}

pub const ALIAS_STOP: &str = "stop";
pub const ALIAS_ALLOW: &str = "allow";
pub const ALIAS_FREEZE: &str = "freeze";
pub const NOTE_RED_TITLE: &str = "Mac is in the red zone";
pub const NOTE_RED_BODY: &str = "Memory is low: new jobs wait in the queue";
pub const NOTE_WAIT_TITLE: &str = "A job has been waiting a long time";
pub const NOTE_WAIT_BODY: &str = "{kind}: queued for more than 10 minutes";
pub const NOTE_STALL_TITLE: &str = "A job has stalled";
pub const NOTE_STALL_BODY: &str = "{kind}: {reason}";
pub const NOTE_DISK_TITLE: &str = "Low disk space";
pub const NOTE_DISK_BODY: &str = "Free space dropped below 20 GB";

// ---- Inbox --------------------------------------------------------------------

pub const FOLDER_INBOX: &str = "Inbox";
pub const SEC_PERMISSION: &str = "Waiting for permission";
pub const SEC_ASKS: &str = "Asking a question";
pub const SEC_GITHUB: &str = "GitHub";
pub const SEEN: &str = "Seen";
pub const SEC_SEEN: &str = "Seen";
pub const SEEN_MARK: &str = "Mark as seen";
pub const SEEN_NOTE: &str = "A row moves back up when its state changes";
pub const SUB_PERMISSION: &str = "Permission for {tool}";
pub const SUB_PERMISSION_ANY: &str = "Asking for permission";
pub const MENU_INBOX: &str = "Inbox: {n}";
pub const NOTE_PERMISSION_TITLE: &str = "Waiting for permission";
pub const NOTE_PERMISSION_BODY: &str = "{title}: {tool}";
pub const SUB_ASKS: &str = "Waiting for an answer";
pub const PR_REVIEW: &str = "Review requested";
pub const PR_CHANGES: &str = "Changes requested";
pub const OPEN_PR: &str = "Open PR";
pub const HIDE_REPO: &str = "Hide repo";
pub const HIDDEN_REPOS: &str = "Hidden repos";
pub const HIDDEN_NOTE: &str =
    "PRs from these repos are not shown in the Inbox. Nothing changes on GitHub";
pub const UNHIDE_REPO: &str = "Restore";
pub const GITHUB_OFF: &str = "GitHub not connected";
pub const GITHUB_OFF_SUB: &str = "gh not found or not signed in";
pub const INBOX_EMPTY: &str = "Nothing is waiting for you right now";
pub const D_PROJECT: &str = "Project";
pub const D_SINCE: &str = "Since";
pub const UNIT_HOUR: &str = "h";

// ---- Disk ---------------------------------------------------------------------

pub const FOLDER_DISK: &str = "Disk";
pub const SEC_DECIDE: &str = "Needs your decision";
pub const SEC_CACHES: &str = "Caches";
pub const SEC_HISTORY: &str = "Cleanup history";
pub const FREE: &str = "free";
pub const FREE_OF: &str = "free of {total}";
pub const NEXT_CLEAN: &str =
    "Next automatic cleanup: at 13:00, or when free space drops below 30 GB";
pub const AUTO_OFF: &str = "Automatic cleanup: off";
pub const CLEAN_NOW: &str = "Clean now";
/// Until the user has reviewed a dry run, the clean button runs one instead.
pub const REVIEW_RUN: &str = "Dry run first";
pub const REVIEW_STARTED: &str = "Dry run started: nothing will be deleted";
pub const CONFIRM_CLEAN: &str =
    "Clean up? Merged agent worktrees are archived and deleted, caches are cleared.";
pub const NO_REPORT: &str = "No report yet: the first scan is running or has not started";
pub const WOULD_REMOVE_TITLE: &str = "Worktrees a cleanup would remove";
pub const WOULD_REMOVE_NOTE: &str = "latest dry run, nothing deleted yet";
pub const HELD_TITLE: &str = "Kept, cleanup leaves these alone";
pub const HELD_SUB: &str = "kept by hand";
pub const REST_NOTE: &str = "The remaining ~{rest} is system, apps and documents.";
pub const WORKTREE_NOTE: &str =
    "Worktree sizes are approximate: their node_modules share space with the pnpm store.";
pub const HISTORY_TITLE: &str = "Space freed in the last 7 days";
pub const HISTORY_NOTE: &str = "measured, not estimated";
pub const HISTORY_EMPTY: &str = "Nothing cleaned this week yet";
pub const UNMEASURED: &str = "not measured";
pub const ABOUT: &str = "about";
pub const MORE_ITEMS: &str = "+{n} more";
pub const MORE_TOTAL: &str = "about {size} in total";
pub const MORE_PAGE: &str = "Other worktrees waiting for a decision";
pub const UNTOUCHED: &str = "untouched";
pub const WORKTREE: &str = "worktree";
pub const DELETE: &str = "Delete with backup";
pub const LIGHTEN: &str = "Lighten";
pub const KEEP: &str = "Keep";
pub const CONFIRM_DELETE: &str =
    "Delete it? A short summary, local files and a bundle are saved first.";
pub const ARCHIVE_NOTE: &str = "On delete, a short summary, a copy of the local files and a bundle of unmerged commits are saved to ~/.breather/storage/archive.";
pub const F_SIZE: &str = "Size";
pub const F_UNTOUCHED: &str = "Untouched";
pub const F_COMMITS: &str = "Commits";
pub const F_LOCAL: &str = "Local files";
pub const F_BRANCH: &str = "Branch";
pub const F_PATH: &str = "Location";
pub const COMMITS_UNKNOWN: &str = "unknown";
pub const F_HIDDEN: &str = "Hidden changes";
pub const HIDDEN_VALUE: &str = "{n} file{s} not shown by git status";
pub const F_SUBMODULES: &str = "Submodules";
pub const SUBMODULES_VALUE: &str = "{n}, history stored inside the worktree";
pub const SHOW_LESS: &str = "Show less";
pub const COMMITS_MERGED: &str = "all merged";
pub const COMMITS_UNMERGED: &str = "{n} commit{s} not merged";
pub const ON_REMOTE: &str = "on the remote";
pub const ONLY_HERE: &str = "only here";
pub const FILES_CHANGED: &str = "but {n} file{s} changed";
pub const NONE: &str = "none";
pub const NO_SESSION: &str = "no session found";
pub const DETACHED: &str = "detached HEAD";
pub const TODAY: &str = "today";
pub const YESTERDAY: &str = "yesterday";
pub const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "1 day", "49 days".
pub fn days(n: impl std::fmt::Display) -> String {
    let n = n.to_string();
    let unit = if n == "1" { "day" } else { "days" };
    format!("{n} {unit}")
}

pub const LAST_CLEANED: &str = "last cleaned: {when}";
pub const DOCKER_SUB: &str = "images and build cache";
pub const BUILD_SUB: &str = "node_modules, target, .next";
pub const CAT_WORKTREES: &str = "Worktrees";
pub const CAT_PNPM: &str = "pnpm store";
pub const CAT_NPM: &str = "npm cache";
pub const CAT_DOCKER: &str = "Docker";
pub const CAT_DERIVED: &str = "Xcode DerivedData";
pub const CAT_LIBRARY: &str = "App caches";
pub const CAT_BUILD: &str = "Build folders";
pub const STEP_PNPM: &str = "pnpm store prune";
pub const STEP_BUILD: &str = "build folders";
pub const CAT_UV: &str = "uv cache";
pub const CAT_PLAYWRIGHT: &str = "Playwright browsers";
pub const CAT_STREMIO: &str = "Stremio cache";
pub const WT_REMOVED: &str = "{n} worktree{s} removed";
pub const WT_LIGHTENED: &str = "{n} worktree{s} lightened";
pub const ONE_REMOVED: &str = "{name} removed";
pub const ONE_LIGHTENED: &str = "{name} lightened";
pub const ONE_FAILED: &str = "{name}: failed";
pub const AUTO: &str = "automatic cleanup";
pub const MANUAL: &str = "manual, with your approval";
pub const CLEAN_STARTED: &str = "Cleanup started";
pub const DELETE_STARTED: &str = "Delete started";
pub const LIGHTEN_STARTED: &str = "Lighten started";
pub const KEEP_STARTED: &str = "Kept for 30 days";
pub const RUN_BUSY: &str = "Another cleanup is still running, try again later";
pub const RUN_BUSY_NAMED: &str = "Waiting for {job} to finish: {state}";
pub const RUN_QUEUED: &str = "#{n} in the queue";
pub const RUN_STARTING: &str = "starting";
pub const RUN_RUNNING: &str = "running";
pub const RUN_ARCHIVING: &str = "writing the archive";
pub const RUN_STOPPED: &str = "Stopped";
pub const JOB_CLEAN: &str = "cleanup";
pub const JOB_SCAN: &str = "scan";
pub const JOB_DRY_RUN: &str = "dry run";
pub const JOB_DELETE: &str = "deleting {name}";
pub const JOB_LIGHTEN: &str = "lightening {name}";
pub const JOB_KEEP: &str = "keeping {name}";
pub const REFUSED: &str = "breatherd refused: {msg}";
// Reasons.
pub const R_MERGED_CLEAN: &str = "merged and clean";
pub const R_PARKED: &str = "idle Desktop slot";
pub const R_NOT_AGENT: &str = "not an agent worktree";
pub const R_MAIN: &str = "main checkout";
pub const R_UNCOMMITTED: &str = "{n} uncommitted change{s}";
pub const R_LOCAL_FILES: &str = "has local files";
pub const R_LIVE_SESSION: &str = "session still open";
pub const R_PROCESS: &str = "a process is running inside";
pub const R_RECENT: &str = "used recently";
pub const R_LOCKED: &str = "locked with git worktree lock";
pub const R_UNKNOWN: &str = "could not read: {facts}";
pub const R_HIDDEN: &str = "{n} hidden change{s}";
pub const R_REFLOG: &str = "{n} commit{s} only in the reflog";
pub const R_SUBMODULES: &str = "{n} submodule{s}";
pub const R_LEASED: &str = "held by Claude Desktop";
pub const R_DESKTOP_SESSION: &str = "Desktop session active recently: {title}";
pub const R_IDLE_SESSION: &str = "Desktop session idle for 14 days: {title}";
pub const R_JUST_CREATED: &str = "created under an hour ago";
pub const UNTITLED: &str = "untitled";
// Facts that could not be read.
pub const U_HEAD: &str = "HEAD";
pub const U_BASE: &str = "base branch";
pub const U_MERGE: &str = "merge state";
pub const U_STATUS: &str = "git status";
pub const U_IGNORED: &str = "ignored files";
pub const U_PROCESSES: &str = "processes";
pub const U_SESSIONS: &str = "sessions";
pub const U_LAST_COMMIT: &str = "last commit";
pub const U_ACTIVITY: &str = "last activity";
pub const U_INDEX: &str = "git index";
pub const U_REFLOG: &str = "reflog";
pub const U_WORKTREE: &str = "worktree root";
// Skips.
pub const S_MISSING: &str = "{tool} not found";
pub const S_TIMEOUT: &str = "{tool} timed out";
pub const S_FAILED: &str = "{tool} failed";
pub const S_DOCKER_DOWN: &str = "Docker is not running";
pub const S_ENOUGH: &str = "enough free space, not needed";
pub const S_DRY_RUN: &str = "dry run, nothing deleted";
pub const S_NOT_WORKTREE: &str = "not a worktree";
pub const S_SNOOZES: &str = "could not read snoozes.json, automatic delete paused";
pub const S_APP_RUNNING: &str = "{app} is open";
pub const S_PW_LINKS: &str = "could not read which projects use Playwright";

/// `{n}`, `{size}`, `{name}`... in a Disk string replaced by `value`. For `n`, `{s}` becomes
/// the English plural ending.
pub fn fill(template: &str, key: &str, value: impl std::fmt::Display) -> String {
    let value = value.to_string();
    let mut out = template.replace(&format!("{{{key}}}"), &value);
    if key == "n" {
        out = out.replace("{s}", if value == "1" { "" } else { "s" });
    }
    out
}

pub fn reason(r: &breather_proto::storage::Reason) -> String {
    use breather_proto::storage::Reason as R;
    match r {
        R::MergedClean => R_MERGED_CLEAN.to_string(),
        R::ParkedSlot => R_PARKED.to_string(),
        R::NotAgent => R_NOT_AGENT.to_string(),
        R::MainCheckout => R_MAIN.to_string(),
        R::Unmerged { commits, on_remote } => format!(
            "{}, {}",
            fill(COMMITS_UNMERGED, "n", commits),
            if *on_remote { ON_REMOTE } else { ONLY_HERE }
        ),
        R::Uncommitted { files } => fill(R_UNCOMMITTED, "n", files),
        R::LocalFiles { .. } => R_LOCAL_FILES.to_string(),
        R::LiveSession => R_LIVE_SESSION.to_string(),
        R::ProcessInside => R_PROCESS.to_string(),
        R::Recent => R_RECENT.to_string(),
        R::Locked => R_LOCKED.to_string(),
        R::Unknown { facts } => {
            let names: Vec<&str> = facts.iter().map(|f| unknown(*f)).collect();
            fill(R_UNKNOWN, "facts", names.join(", "))
        }
        R::HiddenChanges { files } => fill(R_HIDDEN, "n", files),
        R::ReflogOnly { commits } => fill(R_REFLOG, "n", commits),
        R::Submodules { count } => fill(R_SUBMODULES, "n", count),
        R::Leased => R_LEASED.to_string(),
        R::DesktopSession { title } => fill(
            R_DESKTOP_SESSION,
            "title",
            title.as_deref().unwrap_or(UNTITLED),
        ),
        R::IdleDesktopSession { title } => fill(
            R_IDLE_SESSION,
            "title",
            title.as_deref().unwrap_or(UNTITLED),
        ),
        R::JustCreated => R_JUST_CREATED.to_string(),
    }
}

pub fn unknown(u: breather_proto::storage::Unknown) -> &'static str {
    use breather_proto::storage::Unknown as U;
    match u {
        U::Head => U_HEAD,
        U::Base => U_BASE,
        U::Merge => U_MERGE,
        U::Status => U_STATUS,
        U::Ignored => U_IGNORED,
        U::Processes => U_PROCESSES,
        U::Sessions => U_SESSIONS,
        U::LastCommit => U_LAST_COMMIT,
        U::Activity => U_ACTIVITY,
        U::Index => U_INDEX,
        U::Reflog => U_REFLOG,
        U::Worktree => U_WORKTREE,
    }
}

pub fn skip(s: &breather_proto::storage::Skip) -> String {
    use breather_proto::storage::Skip as S;
    match s {
        S::MissingTool { tool } => fill(S_MISSING, "tool", tool),
        S::Timeout { tool } => fill(S_TIMEOUT, "tool", tool),
        S::Failed { tool } => fill(S_FAILED, "tool", tool),
        S::DockerNotRunning => S_DOCKER_DOWN.to_string(),
        S::EnoughFree => S_ENOUGH.to_string(),
        S::DryRun => S_DRY_RUN.to_string(),
        S::NotAWorktree => S_NOT_WORKTREE.to_string(),
        S::SnoozesUnreadable => S_SNOOZES.to_string(),
        S::AppRunning { app } => fill(S_APP_RUNNING, "app", app),
        S::PlaywrightLinksUnreadable => S_PW_LINKS.to_string(),
    }
}

#[cfg(test)]
pub(crate) const ALL: &[&str] = &[
    FOLDER_MAC,
    OVERVIEW,
    SEC_RUNNING,
    SEC_WAITING,
    SEC_OUTSIDE,
    SEC_RECENT,
    STOP,
    ALLOW,
    RESUME,
    FROZEN,
    STALLED,
    STALLED_FOR,
    FLAGGED,
    FREEZE_ON,
    FREEZE_OFF,
    BREATHERD_DOWN,
    OPEN_BREATHER,
    QUIT,
    CONFIRM_STOP,
    CONFIRM_FREEZE,
    ZONE_GREEN,
    ZONE_YELLOW,
    ZONE_RED,
    NO_MODULES,
    CONFIRM,
    UNIT_MIN,
    ORIGIN_CLAUDE,
    ORIGIN_EDITOR,
    ORIGIN_GIT_HOOK,
    ORIGIN_TERMINAL,
    ORIGIN_OTHER,
    CANCEL,
    FREEZE,
    FREEZE_HINT,
    FROZEN_COUNT,
    AGO,
    PRESSURE,
    PRESSURE_NORMAL,
    PRESSURE_WARN,
    PRESSURE_CRITICAL,
    FACT_DISK,
    ZONE_NOTE_YELLOW,
    ZONE_NOTE_RED,
    CHART_MEMORY,
    CHART_SWAPIN,
    IN_SWAP,
    REASON_CRITICAL,
    REASON_SWAPINS,
    REASON_AVAILABLE_RED,
    REASON_AVAILABLE_YELLOW,
    CHART_CPU,
    CHART_LOAD,
    AXIS_NOW,
    RULE_YELLOW,
    RULE_RED,
    CPU_P,
    CPU_E,
    TIMES,
    LAST,
    FAILED,
    D_COMMAND,
    D_FOLDER,
    D_ORIGIN,
    D_SESSION,
    D_QUEUE_ID,
    D_STARTED,
    D_STALL_REASON,
    D_STALL_QUIET,
    D_WAITED,
    D_RAN,
    D_PEAK_P90,
    D_DURATION_P50,
    D_LAST_RUNS,
    D_NO_RUNS,
    PALETTE_HINT,
    PALETTE_EMPTY,
    FREEZE_CMD_ON,
    FREEZE_CMD_OFF,
    MORE_JOBS,
    ALIAS_STOP,
    ALIAS_ALLOW,
    ALIAS_FREEZE,
    NOTE_RED_TITLE,
    NOTE_RED_BODY,
    NOTE_WAIT_TITLE,
    NOTE_WAIT_BODY,
    NOTE_STALL_TITLE,
    NOTE_STALL_BODY,
    NOTE_DISK_TITLE,
    NOTE_DISK_BODY,
];

#[cfg(test)]
pub(crate) const INBOX_ALL: &[&str] = &[
    FOLDER_INBOX,
    SEC_PERMISSION,
    SEC_ASKS,
    SEC_GITHUB,
    SEEN,
    SEC_SEEN,
    SEEN_MARK,
    SEEN_NOTE,
    SUB_PERMISSION,
    SUB_PERMISSION_ANY,
    MENU_INBOX,
    NOTE_PERMISSION_TITLE,
    NOTE_PERMISSION_BODY,
    SUB_ASKS,
    PR_REVIEW,
    PR_CHANGES,
    OPEN_PR,
    HIDE_REPO,
    HIDDEN_REPOS,
    HIDDEN_NOTE,
    UNHIDE_REPO,
    GITHUB_OFF,
    GITHUB_OFF_SUB,
    INBOX_EMPTY,
    D_PROJECT,
    D_SINCE,
    UNIT_HOUR,
];

#[cfg(test)]
pub(crate) const DISK_ALL: &[&str] = &[
    FOLDER_DISK,
    SEC_DECIDE,
    SEC_CACHES,
    SEC_HISTORY,
    FREE,
    FREE_OF,
    NEXT_CLEAN,
    CLEAN_NOW,
    REVIEW_RUN,
    REVIEW_STARTED,
    CONFIRM_CLEAN,
    NO_REPORT,
    WOULD_REMOVE_TITLE,
    WOULD_REMOVE_NOTE,
    HELD_TITLE,
    HELD_SUB,
    REST_NOTE,
    WORKTREE_NOTE,
    HISTORY_TITLE,
    HISTORY_NOTE,
    HISTORY_EMPTY,
    UNMEASURED,
    ABOUT,
    MORE_ITEMS,
    MORE_TOTAL,
    MORE_PAGE,
    UNTOUCHED,
    WORKTREE,
    DELETE,
    LIGHTEN,
    KEEP,
    CONFIRM_DELETE,
    ARCHIVE_NOTE,
    F_SIZE,
    F_UNTOUCHED,
    F_COMMITS,
    F_LOCAL,
    F_BRANCH,
    F_PATH,
    COMMITS_UNKNOWN,
    F_HIDDEN,
    HIDDEN_VALUE,
    F_SUBMODULES,
    SUBMODULES_VALUE,
    SHOW_LESS,
    COMMITS_MERGED,
    COMMITS_UNMERGED,
    ON_REMOTE,
    ONLY_HERE,
    FILES_CHANGED,
    NONE,
    NO_SESSION,
    DETACHED,
    TODAY,
    YESTERDAY,
    MONTHS[0],
    MONTHS[1],
    MONTHS[2],
    MONTHS[3],
    MONTHS[4],
    MONTHS[5],
    MONTHS[6],
    MONTHS[7],
    MONTHS[8],
    MONTHS[9],
    MONTHS[10],
    MONTHS[11],
    LAST_CLEANED,
    DOCKER_SUB,
    BUILD_SUB,
    CAT_WORKTREES,
    CAT_PNPM,
    CAT_NPM,
    CAT_DOCKER,
    CAT_DERIVED,
    CAT_LIBRARY,
    CAT_BUILD,
    STEP_PNPM,
    STEP_BUILD,
    CAT_UV,
    CAT_PLAYWRIGHT,
    CAT_STREMIO,
    WT_REMOVED,
    WT_LIGHTENED,
    ONE_REMOVED,
    ONE_LIGHTENED,
    ONE_FAILED,
    AUTO,
    AUTO_OFF,
    MANUAL,
    CLEAN_STARTED,
    DELETE_STARTED,
    LIGHTEN_STARTED,
    KEEP_STARTED,
    RUN_BUSY,
    RUN_BUSY_NAMED,
    RUN_QUEUED,
    RUN_STARTING,
    RUN_RUNNING,
    RUN_ARCHIVING,
    RUN_STOPPED,
    JOB_CLEAN,
    JOB_SCAN,
    JOB_DRY_RUN,
    JOB_DELETE,
    JOB_LIGHTEN,
    JOB_KEEP,
    REFUSED,
    R_MERGED_CLEAN,
    R_PARKED,
    R_NOT_AGENT,
    R_MAIN,
    R_UNCOMMITTED,
    R_LOCAL_FILES,
    R_LIVE_SESSION,
    R_PROCESS,
    R_RECENT,
    R_LOCKED,
    R_UNKNOWN,
    R_HIDDEN,
    R_REFLOG,
    R_SUBMODULES,
    R_LEASED,
    R_DESKTOP_SESSION,
    R_IDLE_SESSION,
    R_JUST_CREATED,
    UNTITLED,
    U_HEAD,
    U_BASE,
    U_MERGE,
    U_STATUS,
    U_IGNORED,
    U_PROCESSES,
    U_SESSIONS,
    U_LAST_COMMIT,
    U_ACTIVITY,
    U_INDEX,
    U_REFLOG,
    U_WORKTREE,
    S_MISSING,
    S_TIMEOUT,
    S_FAILED,
    S_DOCKER_DOWN,
    S_ENOUGH,
    S_DRY_RUN,
    S_NOT_WORKTREE,
    S_SNOOZES,
    S_APP_RUNNING,
    S_PW_LINKS,
];

/// True when `s` is plain ASCII English: no leftover non-English letters or modifier marks.
#[cfg(test)]
pub(crate) fn plain_english(s: &str) -> bool {
    s.is_ascii()
}

#[cfg(test)]
mod tests {
    use super::{ALL, DISK_ALL, INBOX_ALL, more_jobs, plain_english};

    #[test]
    fn more_jobs_line() {
        assert_eq!(more_jobs(59), "+59 more");
    }

    #[test]
    fn strings_are_plain_english() {
        for s in ALL.iter().chain(DISK_ALL).chain(INBOX_ALL) {
            assert!(!s.is_empty());
            assert!(plain_english(s), "{s:?} has non-English characters");
        }
        assert!(DISK_ALL.contains(&super::NO_REPORT));
        assert!(DISK_ALL.contains(&super::REVIEW_RUN));
        assert!(DISK_ALL.contains(&super::CONFIRM_CLEAN));
    }

    #[test]
    fn every_reason_and_skip_has_english_text() {
        use breather_proto::storage::{Reason as R, Skip as S, Unknown as U};
        let reasons = [
            R::MergedClean,
            R::ParkedSlot,
            R::NotAgent,
            R::MainCheckout,
            R::Unmerged {
                commits: 3,
                on_remote: false,
            },
            R::Uncommitted { files: 6 },
            R::LocalFiles {
                names: vec![".env.local".into()],
                more: 0,
            },
            R::LiveSession,
            R::ProcessInside,
            R::Recent,
            R::Locked,
            R::Unknown {
                facts: vec![U::Head, U::Reflog, U::Worktree],
            },
            R::HiddenChanges { files: 1 },
            R::ReflogOnly { commits: 2 },
            R::Submodules { count: 1 },
            R::Leased,
            R::DesktopSession { title: None },
            R::IdleDesktopSession {
                title: Some("Fix login".into()),
            },
            R::JustCreated,
        ];
        let skips = [
            S::MissingTool {
                tool: "pnpm".into(),
            },
            S::Timeout { tool: "du".into() },
            S::Failed { tool: "npm".into() },
            S::DockerNotRunning,
            S::EnoughFree,
            S::DryRun,
            S::NotAWorktree,
            S::SnoozesUnreadable,
            S::AppRunning {
                app: "Stremio".into(),
            },
            S::PlaywrightLinksUnreadable,
        ];
        let texts = reasons
            .iter()
            .map(super::reason)
            .chain(skips.iter().map(super::skip));
        for t in texts {
            assert!(!t.contains('{'), "{t:?} has an unfilled slot");
            assert!(plain_english(&t), "{t:?} has non-English characters");
        }
        assert_eq!(
            super::reason(&R::Unmerged {
                commits: 3,
                on_remote: true
            }),
            "3 commits not merged, on the remote"
        );
        assert_eq!(
            super::reason(&R::Unmerged {
                commits: 1,
                on_remote: false
            }),
            "1 commit not merged, only here"
        );
        assert_eq!(super::days(1), "1 day");
        assert_eq!(super::days(49), "49 days");
    }
}
