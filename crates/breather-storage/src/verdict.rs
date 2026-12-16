//! What to do with a worktree, from its facts alone.
//!
//! Reasons are data; the CLI and Breather.app render the text.

use crate::facts::{Facts, Kind, Unknown};
use crate::sessions::SessionRef;

pub use breather_proto::storage::{Reason, Verdict};

pub const DECIDE_AFTER_MS: i64 = 14 * 86_400_000;
/// A younger agent worktree is kept: Claude Code may not have registered its session yet.
pub const JUST_CREATED_MS: i64 = 3_600_000;

/// Order matters: the main checkout and anything unreadable or in use are kept
/// before work is weighed.
pub fn judge(f: &Facts, now_ms: i64) -> (Verdict, Vec<Reason>) {
    if f.kind == Kind::Main {
        return (Verdict::Keep, vec![Reason::MainCheckout]);
    }
    let mut in_use = Vec::new();
    let mut unknown = f.unknown.clone();
    if f.head.is_empty() && !unknown.contains(&Unknown::Head) {
        unknown.push(Unknown::Head);
    }
    if !unknown.is_empty() {
        in_use.push(Reason::Unknown { facts: unknown });
    }
    if f.locked {
        in_use.push(Reason::Locked);
    }
    if f.sessions.iter().any(|s| s.live) {
        in_use.push(Reason::LiveSession);
    }
    if f.process_inside {
        in_use.push(Reason::ProcessInside);
    }
    let work = work_reasons(f);

    if f.kind != Kind::Agent {
        // Shown with its state; any action is the user's click.
        let reasons = [vec![Reason::NotAgent], in_use, work].concat();
        return (Verdict::Keep, reasons);
    }
    // Desktop's lease, or a non-archived Desktop session, holds it.
    if f.registry.as_ref().is_some_and(|r| r.leased_by.is_some()) {
        in_use.push(Reason::Leased);
    }
    let desktop: Vec<&SessionRef> = f
        .sessions
        .iter()
        .filter(|s| s.desktop && s.archived != Some(true))
        .collect();
    let idle = |s: &&SessionRef| {
        s.last_activity_ms
            .is_some_and(|t| now_ms - t > DECIDE_AFTER_MS)
    };
    if let Some(s) = desktop.iter().find(|s| !idle(s)) {
        in_use.push(Reason::DesktopSession {
            title: s.title.clone(),
        });
    }
    if !in_use.is_empty() {
        return (Verdict::Keep, [in_use, work].concat());
    }
    // An unknown birth time is held like a new one.
    if f.created_ms.is_none_or(|t| now_ms - t < JUST_CREATED_MS) {
        return (Verdict::Keep, [vec![Reason::JustCreated], work].concat());
    }
    let parked = f
        .registry
        .as_ref()
        .is_some_and(|r| r.pooled && r.leased_by.is_none());
    if parked {
        return (Verdict::Lighten, [vec![Reason::ParkedSlot], work].concat());
    }
    let sessions: Vec<Reason> = desktop
        .iter()
        .map(|s| Reason::IdleDesktopSession {
            title: s.title.clone(),
        })
        .collect();
    if work.is_empty() {
        if sessions.is_empty() {
            return (Verdict::Delete, vec![Reason::MergedClean]);
        }
        return (Verdict::Decide, sessions);
    }
    let inactive = last_active_ms(f).is_some_and(|t| now_ms - t > DECIDE_AFTER_MS);
    if inactive {
        (Verdict::Decide, [work, sessions].concat())
    } else {
        (Verdict::Keep, [work, vec![Reason::Recent]].concat())
    }
}

/// Work that would be lost with the worktree: unmerged or reflog-only commits,
/// uncommitted or hidden changes, unrebuildable ignored files, submodule history.
fn work_reasons(f: &Facts) -> Vec<Reason> {
    let mut out = Vec::new();
    if !f.in_base {
        out.push(Reason::Unmerged {
            commits: f.unmerged,
            on_remote: f.on_remote,
        });
    }
    if f.uncommitted > 0 {
        out.push(Reason::Uncommitted {
            files: f.uncommitted,
        });
    }
    if !f.blocking_ignored.is_empty() {
        out.push(Reason::LocalFiles {
            names: f.blocking_ignored.clone(),
            more: 0,
        });
    }
    if f.hidden > 0 {
        out.push(Reason::HiddenChanges { files: f.hidden });
    }
    if f.reflog_only > 0 {
        out.push(Reason::ReflogOnly {
            commits: f.reflog_only,
        });
    }
    if f.submodules > 0 {
        out.push(Reason::Submodules {
            count: f.submodules,
        });
    }
    out
}

/// Newest of the last commit, the newest file and any tied session's activity.
/// `None` when none is known; the caller then treats the worktree as recent.
pub fn last_active_ms(f: &Facts) -> Option<i64> {
    newest_ms(f.last_commit_ms, f.newest_mtime_ms, &f.sessions)
}

pub(crate) fn newest_ms(
    commit_ms: Option<i64>,
    mtime_ms: Option<i64>,
    sessions: &[SessionRef],
) -> Option<i64> {
    let sessions = sessions.iter().filter_map(|s| s.last_activity_ms);
    [commit_ms, mtime_ms]
        .into_iter()
        .flatten()
        .chain(sessions)
        .max()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::sessions::RegistryEntry;

    const NOW: i64 = 1_800_000_000_000;
    const DAY: i64 = 86_400_000;

    /// A merged, clean agent worktree last touched a day ago.
    fn agent() -> Facts {
        Facts {
            repo: PathBuf::from("/dev/acme"),
            path: PathBuf::from("/dev/acme/.claude/worktrees/done"),
            kind: Kind::Agent,
            head: "a".repeat(40),
            branch: None,
            detached: true,
            base: Some("refs/remotes/origin/main".into()),
            in_base: true,
            unmerged: 0,
            on_remote: true,
            uncommitted: 0,
            blocking_ignored: vec![],
            last_commit_ms: Some(NOW - DAY),
            newest_mtime_ms: Some(NOW - DAY),
            process_inside: false,
            sessions: vec![],
            registry: None,
            size_estimate: 0,
            locked: false,
            hidden: 0,
            submodules: 0,
            reflog_only: 0,
            created_ms: Some(NOW - DAY),
            unknown: vec![],
        }
    }

    fn idle(mut f: Facts, days: i64) -> Facts {
        f.last_commit_ms = Some(NOW - days * DAY);
        f.newest_mtime_ms = Some(NOW - days * DAY);
        f
    }

    fn unmerged(mut f: Facts) -> Facts {
        f.in_base = false;
        f.unmerged = 2;
        f.on_remote = false;
        f
    }

    fn session(live: bool, last_ms: i64) -> SessionRef {
        SessionRef {
            id: "s1".into(),
            title: Some("Fix login".into()),
            archived: Some(false),
            last_activity_ms: Some(last_ms),
            pr_urls: vec![],
            live,
            desktop: true,
        }
    }

    #[test]
    fn merged_clean_agent_is_delete() {
        // Committed a minute ago: no age wait for merged, clean work.
        let mut f = agent();
        f.last_commit_ms = Some(NOW - 60_000);
        f.newest_mtime_ms = Some(NOW - 60_000);
        assert_eq!(judge(&f, NOW), (Verdict::Delete, vec![Reason::MergedClean]));
    }

    #[test]
    fn agent_worktree_made_under_an_hour_ago_is_keep() {
        // Claude Code may not have registered its session yet.
        let mut f = agent();
        f.created_ms = Some(NOW - 59 * 60_000);
        assert_eq!(judge(&f, NOW), (Verdict::Keep, vec![Reason::JustCreated]));
        f.created_ms = None;
        assert_eq!(judge(&f, NOW), (Verdict::Keep, vec![Reason::JustCreated]));
        f.created_ms = Some(NOW - 61 * 60_000);
        assert_eq!(judge(&f, NOW).0, Verdict::Delete);
        // Not an agent worktree: shown as it is, the age does not matter.
        f.kind = Kind::Other;
        f.created_ms = Some(NOW - 60_000);
        assert_eq!(judge(&f, NOW), (Verdict::Keep, vec![Reason::NotAgent]));
    }

    #[test]
    fn parked_slot_is_lighten() {
        let mut f = agent();
        f.registry = Some(RegistryEntry {
            path: f.path.clone(),
            leased_by: None,
            pooled: true,
        });
        assert_eq!(judge(&f, NOW), (Verdict::Lighten, vec![Reason::ParkedSlot]));
        let f = unmerged(idle(f, 30));
        assert_eq!(judge(&f, NOW).0, Verdict::Lighten);
    }

    #[test]
    fn leased_slot_is_keep() {
        // Removing it would break Desktop's own bookkeeping.
        let mut f = idle(agent(), 60);
        f.registry = Some(RegistryEntry {
            path: f.path.clone(),
            leased_by: Some("session-1".into()),
            pooled: true,
        });
        assert_eq!(judge(&f, NOW), (Verdict::Keep, vec![Reason::Leased]));
    }

    #[test]
    fn desktop_session_active_within_14_days_is_keep() {
        let mut f = idle(agent(), 30);
        f.sessions = vec![session(false, NOW - 13 * DAY)];
        assert_eq!(
            judge(&f, NOW),
            (
                Verdict::Keep,
                vec![Reason::DesktopSession {
                    title: Some("Fix login".into())
                }]
            )
        );
        let mut unknown_age = session(false, 0);
        unknown_age.last_activity_ms = None;
        f.sessions = vec![unknown_age];
        assert_eq!(judge(&f, NOW).0, Verdict::Keep);
    }

    #[test]
    fn idle_desktop_session_on_merged_worktree_is_decide() {
        let mut f = idle(agent(), 30);
        f.sessions = vec![session(false, NOW - 20 * DAY)];
        assert_eq!(
            judge(&f, NOW),
            (
                Verdict::Decide,
                vec![Reason::IdleDesktopSession {
                    title: Some("Fix login".into())
                }]
            )
        );
    }

    #[test]
    fn archived_or_cli_sessions_do_not_hold_a_merged_worktree() {
        let mut f = idle(agent(), 30);
        let mut archived = session(false, NOW - 2 * DAY);
        archived.archived = Some(true);
        let mut cli = session(false, NOW - 20 * DAY);
        cli.desktop = false;
        cli.archived = None;
        f.sessions = vec![archived, cli];
        assert_eq!(judge(&f, NOW), (Verdict::Delete, vec![Reason::MergedClean]));
    }

    #[test]
    fn gitbutler_is_keep_even_if_merged() {
        let mut f = idle(agent(), 60);
        f.kind = Kind::GitButler;
        assert_eq!(judge(&f, NOW), (Verdict::Keep, vec![Reason::NotAgent]));
        f.kind = Kind::Other;
        assert_eq!(judge(&f, NOW), (Verdict::Keep, vec![Reason::NotAgent]));
    }

    #[test]
    fn main_checkout_is_keep() {
        let mut f = idle(agent(), 60);
        f.kind = Kind::Main;
        assert_eq!(judge(&f, NOW), (Verdict::Keep, vec![Reason::MainCheckout]));
    }

    #[test]
    fn detached_unmerged_is_decide() {
        let f = unmerged(idle(agent(), 20));
        assert_eq!(
            judge(&f, NOW),
            (
                Verdict::Decide,
                vec![Reason::Unmerged {
                    commits: 2,
                    on_remote: false
                }]
            )
        );
    }

    #[test]
    fn detached_unmerged_recent_is_keep() {
        let f = unmerged(idle(agent(), 13));
        let (verdict, reasons) = judge(&f, NOW);
        assert_eq!(verdict, Verdict::Keep);
        assert!(reasons.contains(&Reason::Recent));
    }

    #[test]
    fn session_activity_counts_as_activity() {
        // Old commits and files, but a session worked in it 3 days ago.
        let mut f = unmerged(idle(agent(), 40));
        f.sessions = vec![session(false, NOW - 3 * DAY)];
        assert_eq!(judge(&f, NOW).0, Verdict::Keep);
    }

    #[test]
    fn unknown_activity_is_recent() {
        let mut f = unmerged(agent());
        f.last_commit_ms = None;
        f.newest_mtime_ms = None;
        assert_eq!(judge(&f, NOW).0, Verdict::Keep);
    }

    #[test]
    fn data_dir_blocks() {
        let mut f = agent();
        f.blocking_ignored = vec![".data".into()];
        let (verdict, reasons) = judge(&f, NOW);
        assert_eq!(verdict, Verdict::Keep);
        assert!(reasons.contains(&Reason::LocalFiles {
            names: vec![".data".into()],
            more: 0,
        }));
        assert_eq!(judge(&idle(f, 20), NOW).0, Verdict::Decide);
    }

    #[test]
    fn differing_env_blocks() {
        let mut f = idle(agent(), 20);
        f.blocking_ignored = vec![".env".into()];
        assert_eq!(
            judge(&f, NOW),
            (
                Verdict::Decide,
                vec![Reason::LocalFiles {
                    names: vec![".env".into()],
                    more: 0,
                }]
            )
        );
    }

    #[test]
    fn uncommitted_blocks() {
        let mut f = idle(agent(), 20);
        f.uncommitted = 3;
        assert_eq!(
            judge(&f, NOW),
            (Verdict::Decide, vec![Reason::Uncommitted { files: 3 }])
        );
    }

    #[test]
    fn live_session_is_keep() {
        let mut f = agent();
        f.sessions = vec![session(true, NOW - 60_000)];
        let (verdict, reasons) = judge(&f, NOW);
        assert_eq!(verdict, Verdict::Keep);
        assert!(reasons.contains(&Reason::LiveSession));
        // Live wins over decide too, whatever the dates say.
        let mut f = unmerged(idle(agent(), 30));
        f.sessions = vec![session(true, NOW - 30 * DAY)];
        assert_eq!(judge(&f, NOW).0, Verdict::Keep);
    }

    #[test]
    fn process_inside_is_keep() {
        let mut f = agent();
        f.process_inside = true;
        assert_eq!(judge(&f, NOW), (Verdict::Keep, vec![Reason::ProcessInside]));
        let mut f = unmerged(idle(agent(), 30));
        f.process_inside = true;
        assert_eq!(judge(&f, NOW).0, Verdict::Keep);
    }

    #[test]
    fn parked_slot_with_process_is_keep() {
        let mut f = agent();
        f.process_inside = true;
        f.registry = Some(RegistryEntry {
            path: f.path.clone(),
            leased_by: None,
            pooled: true,
        });
        assert_eq!(judge(&f, NOW).0, Verdict::Keep);
    }

    #[test]
    fn codex_worktree_follows_agent_rules() {
        let mut f = agent();
        f.path = PathBuf::from("/Users/x/.codex/worktrees/ab12/acme");
        assert_eq!(judge(&f, NOW).0, Verdict::Delete);
        assert_eq!(
            judge(&unmerged(idle(f.clone(), 20)), NOW).0,
            Verdict::Decide
        );
        assert_eq!(judge(&unmerged(f), NOW).0, Verdict::Keep);
    }

    #[test]
    fn unknown_fact_is_keep() {
        let mut f = idle(agent(), 60);
        f.unknown = vec![Unknown::Processes];
        assert_eq!(
            judge(&f, NOW),
            (
                Verdict::Keep,
                vec![Reason::Unknown {
                    facts: vec![Unknown::Processes]
                }]
            )
        );
        // Never decide or lighten on facts that could not be read.
        let mut f = unmerged(idle(agent(), 60));
        f.unknown = vec![Unknown::Sessions];
        f.registry = Some(RegistryEntry {
            path: f.path.clone(),
            leased_by: None,
            pooled: true,
        });
        assert_eq!(judge(&f, NOW).0, Verdict::Keep);
    }

    #[test]
    fn empty_head_is_keep() {
        let mut f = agent();
        f.head = String::new();
        assert_eq!(judge(&f, NOW).0, Verdict::Keep);
    }

    #[test]
    fn locked_worktree_is_keep() {
        let mut f = idle(agent(), 60);
        f.locked = true;
        assert_eq!(judge(&f, NOW), (Verdict::Keep, vec![Reason::Locked]));
    }

    #[test]
    fn hidden_changes_block() {
        let mut f = agent();
        f.hidden = 1;
        assert_eq!(
            judge(&f, NOW),
            (
                Verdict::Keep,
                vec![Reason::HiddenChanges { files: 1 }, Reason::Recent]
            )
        );
        assert_eq!(judge(&idle(f, 20), NOW).0, Verdict::Decide);
    }

    #[test]
    fn reflog_only_commits_block() {
        let mut f = idle(agent(), 20);
        f.reflog_only = 3;
        assert_eq!(
            judge(&f, NOW),
            (Verdict::Decide, vec![Reason::ReflogOnly { commits: 3 }])
        );
        assert_eq!(judge(&idle(f, 1), NOW).0, Verdict::Keep);
    }

    #[test]
    fn submodules_block() {
        let mut f = agent();
        f.submodules = 2;
        assert_eq!(
            judge(&f, NOW),
            (
                Verdict::Keep,
                vec![Reason::Submodules { count: 2 }, Reason::Recent]
            )
        );
        assert_eq!(judge(&idle(f, 20), NOW).0, Verdict::Decide);
    }

    #[test]
    fn reasons_serialize_as_data() {
        let json = serde_json::to_string(&Reason::Unmerged {
            commits: 2,
            on_remote: true,
        })
        .unwrap();
        assert_eq!(json, r#"{"Unmerged":{"commits":2,"on_remote":true}}"#);
    }
}
