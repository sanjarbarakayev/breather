//! The Inbox: Claude sessions that wait on the user, reported by `breather hook`.

pub mod github;
pub mod hidden;
pub mod procs;
mod session;
mod shapes;
pub mod worker;

use std::collections::HashMap;

use breather_proto::inbox::{
    GithubStatus, HookEvent, InboxEvent, InboxList, InboxRow, InboxSummary, PermissionWait, PrRow,
    SessionOrigin, SessionRow, SessionState,
};

pub use session::{MAX_FIELD, MAX_ID, Session};
pub use shapes::{RECORD_SETTING, SHAPES_CAP, SHAPES_FILE, record_shape, recording, set_recording};

/// Sessions with no event for this long are dropped by `prune`.
pub const STALE_MS: i64 = 24 * 60 * 60 * 1000;
/// Registry cap; the session with the oldest event is evicted first.
pub const MAX_SESSIONS: usize = 256;
const MAX_TITLE: usize = 120;

/// What the caller must write to the store after a change.
#[derive(Clone, Debug, PartialEq)]
pub enum Persist {
    Save(Box<Session>),
    Delete(String),
}

#[derive(Default)]
pub struct Inbox {
    sessions: HashMap<String, Session>,
    prs: Vec<PrRow>,
    github: GithubStatus,
    /// Row key -> version at the moment it was marked seen.
    seen: HashMap<String, String>,
    /// Hidden repos as the user wrote them; matched case-insensitively, in display order.
    hidden: Vec<String>,
}

impl Inbox {
    /// Returns what to store: the event's own change plus a Delete per evicted session.
    pub fn report(&mut self, ev: &InboxEvent, now_ms: i64) -> Vec<Persist> {
        if !session::fits(ev) {
            return Vec::new();
        }
        if ev.event == HookEvent::SessionEnd {
            // A subagent ending says nothing about the session itself.
            if ev.agent_id.is_some() {
                return Vec::new();
            }
            let gone = self.sessions.remove(&ev.session_id).is_some();
            self.drop_stale_marks();
            return if gone {
                vec![Persist::Delete(ev.session_id.clone())]
            } else {
                Vec::new()
            };
        }
        let mut persist = Vec::new();
        match self.sessions.get_mut(&ev.session_id) {
            Some(s) => {
                let pid = s.pid;
                let changed = s.apply(ev, now_ms);
                // A new process (`claude --resume`): its start time and tree origin are unknown again.
                if ev.pid.is_some() && ev.pid != s.pid {
                    s.pid_started_ms = None;
                    if s.title.is_none() {
                        s.origin = None;
                    }
                }
                s.pid = ev.pid.or(s.pid);
                s.parent_pid = ev.parent_pid.or(s.parent_pid);
                s.last_event_ms = now_ms;
                // A parent pid alone is not saved: it can change on every hook call.
                if changed || pid != s.pid {
                    persist.push(Persist::Save(Box::new(s.clone())));
                }
            }
            None => {
                let mut s = Session::new(ev, now_ms);
                s.apply(ev, now_ms);
                persist.push(Persist::Save(Box::new(s.clone())));
                self.sessions.insert(s.id.clone(), s);
                persist.extend(self.evict_over_cap(&ev.session_id));
            }
        }
        self.drop_stale_marks();
        persist
    }

    pub fn list(&self, _now_ms: i64) -> InboxList {
        let (rows, seen): (Vec<_>, Vec<_>) = self
            .rows()
            .into_iter()
            .partition(|(row, version)| self.seen.get(row.key()) != Some(version));
        InboxList {
            rows: rows.into_iter().map(|(r, _)| r).collect(),
            seen: seen.into_iter().map(|(r, _)| r).collect(),
            github: self.github.clone(),
            hidden_repos: self.hidden.clone(),
        }
    }

    pub fn summary(&self) -> InboxSummary {
        let mut summary = InboxSummary::default();
        for (row, version) in self.rows() {
            if self.seen.get(row.key()) == Some(&version) || !row.needs_action() {
                continue;
            }
            summary.action += 1;
            if let InboxRow::Session(s) = row
                && s.state == SessionState::NeedsPermission
            {
                summary.permissions.push(PermissionWait {
                    key: s.key,
                    since_ms: s.since_ms,
                    title: s.title,
                    tool: s.tool,
                });
            }
        }
        summary
    }

    /// Marks the row's current state as seen; false when no such row is listed.
    pub fn mark_seen(&mut self, key: &str) -> bool {
        let version = self
            .rows()
            .into_iter()
            .find(|(row, _)| row.key() == key)
            .map(|(_, v)| v);
        match version {
            Some(v) => {
                self.seen.insert(key.to_string(), v);
                true
            }
            None => false,
        }
    }

    /// Drops sessions with a dead pid or no event for a day. Callers resolve against the same
    /// process list first and take `now_ms` before reading it: a pid with no start time is then
    /// absent from the list, which means dead unless its last event came after the read.
    pub fn prune(&mut self, now_ms: i64, alive: &dyn Fn(i32, i64) -> bool) -> Vec<Persist> {
        let mut gone: Vec<String> = self
            .sessions
            .values()
            .filter(|s| {
                now_ms - s.last_event_ms > STALE_MS
                    || match (s.pid, s.pid_started_ms) {
                        (Some(p), Some(t)) => !alive(p, t),
                        (Some(_), None) => s.last_event_ms < now_ms,
                        (None, _) => false,
                    }
            })
            .map(|s| s.id.clone())
            .collect();
        gone.sort();
        for id in &gone {
            self.sessions.remove(id);
        }
        self.drop_stale_marks();
        gone.into_iter().map(Persist::Delete).collect()
    }

    pub fn set_prs(&mut self, prs: Vec<PrRow>, github: GithubStatus) {
        self.prs = prs;
        self.github = github;
        self.drop_stale_marks();
    }

    /// Replaces the hidden repos (at start, from the store); duplicates by case are dropped.
    pub fn set_hidden(&mut self, repos: Vec<String>) {
        self.hidden = repos.iter().fold(Vec::new(), |list, r| {
            hidden::with(&list, r, true).unwrap_or(list)
        });
        self.drop_stale_marks();
    }

    /// Hides or shows a repo's PR rows at once, the held ones included; true when that changed.
    pub fn hide(&mut self, repo: &str, hidden: bool) -> bool {
        match hidden::with(&self.hidden, repo, hidden) {
            Some(next) => {
                self.hidden = next;
                self.drop_stale_marks();
                true
            }
            None => false,
        }
    }

    pub fn hidden_repos(&self) -> Vec<String> {
        self.hidden.clone()
    }

    pub fn sessions(&self) -> impl Iterator<Item = &Session> {
        self.sessions.values()
    }

    /// Runs `f` on every session; a Save for each one it reports as changed.
    pub fn update(&mut self, mut f: impl FnMut(&mut Session) -> bool) -> Vec<Persist> {
        let mut saves: Vec<Persist> = self
            .sessions
            .values_mut()
            .filter_map(|s| f(s).then(|| Persist::Save(Box::new(s.clone()))))
            .collect();
        saves.sort_by(|a, b| persist_id(a).cmp(persist_id(b)));
        saves
    }

    /// Ids of sessions that can be rows: waiting on a permission or an answer.
    pub fn row_sessions(&self) -> Vec<String> {
        self.sessions
            .values()
            .filter(|s| matches!(s.state, SessionState::NeedsPermission | SessionState::Asks))
            .map(|s| s.id.clone())
            .collect()
    }

    /// A Desktop title proves the session runs in Claude Desktop.
    pub fn set_desktop_title(&mut self, id: &str, title: &str) -> Option<Persist> {
        let s = self.sessions.get_mut(id)?;
        let title: String = title.chars().take(MAX_TITLE).collect();
        if s.title.as_deref() == Some(title.as_str()) && s.origin == Some(SessionOrigin::Desktop) {
            return None;
        }
        s.title = Some(title);
        s.origin = Some(SessionOrigin::Desktop);
        Some(Persist::Save(Box::new(s.clone())))
    }

    /// Loads stored sessions; returns a Delete for each one over the cap.
    pub fn restore(&mut self, sessions: Vec<Session>) -> Vec<Persist> {
        self.sessions = sessions.into_iter().map(|s| (s.id.clone(), s)).collect();
        let evicted = self.evict_over_cap("");
        self.drop_stale_marks();
        evicted
    }

    fn evict_over_cap(&mut self, keep: &str) -> Vec<Persist> {
        let mut evicted = Vec::new();
        while self.sessions.len() > MAX_SESSIONS {
            let oldest = self
                .sessions
                .values()
                .filter(|s| s.id != keep)
                .min_by_key(|s| (s.last_event_ms, s.id.clone()))
                .map(|s| s.id.clone());
            match oldest {
                Some(id) => {
                    self.sessions.remove(&id);
                    evicted.push(Persist::Delete(id));
                }
                None => break,
            }
        }
        evicted
    }

    /// Every listed row with its version, in display order.
    fn rows(&self) -> Vec<(InboxRow, String)> {
        let mut rows: Vec<(u8, i64, InboxRow, String)> = Vec::new();
        for s in self.sessions.values() {
            // Claude Desktop lists its own waiting sessions; only a resolved Terminal origin shows here.
            if s.origin != Some(SessionOrigin::Terminal) {
                continue;
            }
            let rank = match s.state {
                SessionState::NeedsPermission => 0,
                SessionState::Asks => 1,
                SessionState::YourTurn | SessionState::Working => continue,
            };
            let version = format!("{:?}@{}", s.state, s.since_ms);
            rows.push((rank, s.since_ms, InboxRow::Session(session_row(s)), version));
        }
        for p in github::visible(&self.prs, &|repo| self.is_hidden(repo)) {
            let version = format!("{:?}@{}", p.reason, p.since_ms);
            rows.push((2, p.since_ms, InboxRow::Pr(p.clone()), version));
        }
        rows.sort_by(|a, b| (a.0, a.1, a.2.key()).cmp(&(b.0, b.1, b.2.key())));
        rows.into_iter().map(|(_, _, r, v)| (r, v)).collect()
    }

    fn is_hidden(&self, repo: &str) -> bool {
        self.hidden.iter().any(|r| r.eq_ignore_ascii_case(repo))
    }

    fn drop_stale_marks(&mut self) {
        let live: HashMap<String, String> = self
            .rows()
            .into_iter()
            .map(|(r, v)| (r.key().to_string(), v))
            .collect();
        self.seen.retain(|k, v| live.get(k) == Some(v));
    }
}

fn persist_id(p: &Persist) -> &str {
    match p {
        Persist::Save(s) => &s.id,
        Persist::Delete(id) => id,
    }
}

fn session_row(s: &Session) -> SessionRow {
    SessionRow {
        key: format!("s:{}", s.id),
        session_id: s.id.clone(),
        state: s.state,
        since_ms: s.since_ms,
        title: title(s),
        project: s.project.clone(),
        cwd: s.cwd.clone(),
        origin: s.origin,
        tool: s.tool.clone(),
    }
}

fn title(s: &Session) -> String {
    let folder = s
        .cwd
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|f| !f.is_empty());
    let text = match (&s.title, &s.project, folder) {
        (Some(t), _, _) => t.clone(),
        (None, Some(p), Some(f)) if p != f => format!("{p} ({f})"),
        (None, Some(p), _) => p.clone(),
        (None, None, Some(f)) => f.to_string(),
        (None, None, None) => "Claude".to_string(),
    };
    text.chars().take(MAX_TITLE).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use breather_proto::inbox::{HookEvent, PrReason};

    fn ev(event: HookEvent, id: &str) -> InboxEvent {
        InboxEvent {
            event,
            session_id: id.into(),
            cwd: "/w/app".into(),
            agent_id: None,
            notification_type: None,
            tool_name: None,
            pid: None,
            parent_pid: None,
            keys: vec![],
        }
    }

    fn perm(id: &str) -> InboxEvent {
        InboxEvent {
            tool_name: Some("Bash".into()),
            ..ev(HookEvent::PermissionRequest, id)
        }
    }

    fn pr(n: u64, since: i64) -> PrRow {
        PrRow {
            key: format!("pr:o/r#{n}"),
            repo: "o/r".into(),
            number: n,
            title: "t".into(),
            url: "u".into(),
            reason: PrReason::ReviewRequested,
            since_ms: since,
        }
    }

    /// Resolves the session's origin the way the process-tree scan does.
    fn origin(i: &mut Inbox, id: &str, origin: SessionOrigin) {
        i.update(|s| {
            let hit = s.id == id;
            if hit {
                s.origin = Some(origin);
            }
            hit
        });
    }

    fn terminal(i: &mut Inbox, id: &str) {
        origin(i, id, SessionOrigin::Terminal);
    }

    fn keys(rows: &[InboxRow]) -> Vec<String> {
        rows.iter().map(|r| r.key().to_string()).collect()
    }

    #[test]
    fn unknown_session_is_registered_on_first_event_but_not_listed() {
        let mut i = Inbox::default();
        assert!(matches!(
            i.report(&perm("a"), 5).as_slice(),
            [Persist::Save(_)]
        ));
        assert_eq!(i.sessions().count(), 1);
        assert!(i.list(5).rows.is_empty());
    }

    #[test]
    fn only_a_resolved_terminal_origin_is_listed_and_counted() {
        let mut i = Inbox::default();
        i.report(&perm("unknown"), 1);
        i.report(&perm("desktop"), 2);
        i.report(&perm("term"), 3);
        origin(&mut i, "desktop", SessionOrigin::Desktop);
        assert!(i.list(9).rows.is_empty());
        assert_eq!(i.summary(), InboxSummary::default());
        // Resolving the unknown one to Terminal lists it; the Desktop one stays out.
        terminal(&mut i, "term");
        let l = i.list(9);
        assert_eq!(keys(&l.rows), vec!["s:term"]);
        assert_eq!(i.summary().action, 1);
        assert_eq!(i.summary().permissions.len(), 1);
        assert_eq!(i.summary().permissions[0].key, "s:term");
        terminal(&mut i, "unknown");
        assert_eq!(i.summary().permissions.len(), 2);
        // Tracking is unchanged: all three are still kept.
        assert_eq!(i.sessions().count(), 3);
    }

    #[test]
    fn your_turn_is_never_listed() {
        let mut i = Inbox::default();
        i.report(&ev(HookEvent::Stop, "turn"), 1);
        terminal(&mut i, "turn");
        assert!(i.list(2).rows.is_empty());
        assert_eq!(i.summary(), InboxSummary::default());
        assert_eq!(i.sessions().count(), 1);
    }

    #[test]
    fn session_end_removes_and_persists_delete() {
        let mut i = Inbox::default();
        i.report(&perm("a"), 1);
        assert_eq!(
            i.report(&ev(HookEvent::SessionEnd, "a"), 2),
            vec![Persist::Delete("a".into())]
        );
        assert!(i.list(2).rows.is_empty());
        assert!(i.report(&ev(HookEvent::SessionEnd, "a"), 3).is_empty());
    }

    #[test]
    fn rows_order_by_urgency_then_age() {
        let mut i = Inbox::default();
        i.report(&perm("p-new"), 50);
        i.report(&perm("p-old"), 10);
        i.report(
            &InboxEvent {
                notification_type: Some("agent_needs_input".into()),
                ..ev(HookEvent::Notification, "asks")
            },
            5,
        );
        for id in ["p-new", "p-old", "asks"] {
            terminal(&mut i, id);
        }
        i.set_prs(
            vec![pr(2, 30), pr(1, 20)],
            GithubStatus::Ok { fetched_ms: 1 },
        );
        assert_eq!(
            keys(&i.list(60).rows),
            vec!["s:p-old", "s:p-new", "s:asks", "pr:o/r#1", "pr:o/r#2"]
        );
    }

    #[test]
    fn summary_counts_terminal_rows_and_prs_with_permissions_only_from_terminal() {
        let mut i = Inbox::default();
        i.report(&ev(HookEvent::Stop, "turn"), 1);
        i.report(&perm("p"), 2);
        i.report(&perm("desk"), 2);
        terminal(&mut i, "turn");
        terminal(&mut i, "p");
        origin(&mut i, "desk", SessionOrigin::Desktop);
        i.set_prs(vec![pr(1, 3)], GithubStatus::Off);
        assert_eq!(i.list(9).rows.len(), 2);
        let s = i.summary();
        assert_eq!(s.action, 2);
        assert_eq!(s.permissions.len(), 1);
        assert_eq!(s.permissions[0].key, "s:p");
        assert_eq!(s.permissions[0].tool.as_deref(), Some("Bash"));
    }

    fn pr_in(repo: &str, n: u64) -> PrRow {
        PrRow {
            key: format!("pr:{repo}#{n}"),
            repo: repo.into(),
            ..pr(n, n as i64)
        }
    }

    #[test]
    fn hidden_repo_drops_held_and_later_rows_case_insensitively() {
        let mut i = Inbox::default();
        i.set_prs(
            vec![
                pr_in("Acme/Shop", 1),
                pr_in("o/r", 2),
                pr_in("acme/shop", 3),
            ],
            GithubStatus::Ok { fetched_ms: 1 },
        );
        assert!(i.mark_seen("pr:acme/shop#3"));
        assert!(i.hide("ACME/shop", true));
        // Hiding twice, in any case, changes nothing.
        assert!(!i.hide("acme/SHOP", true));
        let l = i.list(9);
        assert_eq!(keys(&l.rows), vec!["pr:o/r#2"]);
        assert!(l.seen.is_empty());
        assert_eq!(l.hidden_repos, vec!["ACME/shop"]);
        assert_eq!(i.summary().action, 1);
        // A later fetch (either GitHub list) brings the repo back, still hidden.
        i.set_prs(
            vec![pr_in("acme/shop", 4), pr_in("o/r", 2)],
            GithubStatus::Ok { fetched_ms: 2 },
        );
        assert_eq!(keys(&i.list(9).rows), vec!["pr:o/r#2"]);
        assert!(!i.mark_seen("pr:acme/shop#4"));
    }

    #[test]
    fn a_hidden_repo_full_of_review_requests_leaves_room_for_visible_ones() {
        let mut i = Inbox::default();
        let mut prs: Vec<PrRow> = (1..=50).map(|n| pr_in("acme/noise", n)).collect();
        prs.push(pr_in("acme/web", 51));
        i.set_prs(prs, GithubStatus::Ok { fetched_ms: 1 });
        assert!(i.hide("acme/noise", true));
        assert_eq!(keys(&i.list(9).rows), vec!["pr:acme/web#51"]);
        assert_eq!(i.summary().action, 1);
    }

    #[test]
    fn unhidden_repo_comes_back_and_sessions_are_never_hidden() {
        let mut i = Inbox::default();
        i.report(&perm("a"), 1);
        terminal(&mut i, "a");
        i.set_hidden(vec!["o/r".into(), "x/y".into(), "O/R".into()]);
        assert_eq!(i.hidden_repos(), vec!["o/r", "x/y"]);
        i.set_prs(vec![pr_in("o/r", 5)], GithubStatus::Ok { fetched_ms: 1 });
        assert_eq!(keys(&i.list(9).rows), vec!["s:a"]);
        assert!(i.hide("O/r", false));
        assert!(!i.hide("o/r", false));
        assert_eq!(i.hidden_repos(), vec!["x/y"]);
        i.set_prs(vec![pr_in("o/r", 5)], GithubStatus::Ok { fetched_ms: 2 });
        assert_eq!(keys(&i.list(9).rows), vec!["s:a", "pr:o/r#5"]);
    }

    #[test]
    fn seen_row_moves_to_seen_until_its_state_changes() {
        let mut i = Inbox::default();
        i.report(&perm("a"), 1);
        terminal(&mut i, "a");
        assert!(i.mark_seen("s:a"));
        assert!(!i.mark_seen("s:missing"));
        let l = i.list(2);
        assert!(l.rows.is_empty());
        assert_eq!(keys(&l.seen), vec!["s:a"]);
        assert_eq!(i.summary().action, 0);
        assert!(i.summary().permissions.is_empty());
        // Back to working and into a new wait: a new version, so unseen again.
        i.report(&ev(HookEvent::PostToolUse, "a"), 3);
        i.report(&perm("a"), 4);
        let l = i.list(5);
        assert_eq!(keys(&l.rows), vec!["s:a"]);
        assert!(l.seen.is_empty());
        assert!(i.seen.is_empty());
    }

    #[test]
    fn seen_mark_follows_the_oldest_of_parallel_subagent_waits() {
        let sub_ev = |event, agent: &str| InboxEvent {
            agent_id: Some(agent.into()),
            ..ev(event, "a")
        };
        let mut i = Inbox::default();
        i.report(&sub_ev(HookEvent::PermissionRequest, "a1"), 1);
        terminal(&mut i, "a");
        assert!(i.mark_seen("s:a"));
        // A second dialog keeps the oldest start, so the mark stays.
        i.report(&sub_ev(HookEvent::PermissionRequest, "a2"), 2);
        assert_eq!(keys(&i.list(3).seen), vec!["s:a"]);
        // The first one clears: the row now dates from the second, a new version.
        i.report(&sub_ev(HookEvent::PostToolUse, "a1"), 4);
        let l = i.list(5);
        assert_eq!(keys(&l.rows), vec!["s:a"]);
        assert!(l.seen.is_empty());
        assert_eq!(i.summary().permissions[0].since_ms, 2);
    }

    #[test]
    fn prune_drops_dead_pids_and_day_old_sessions() {
        let now = STALE_MS + 10;
        let mut i = Inbox::default();
        for id in ["dead", "alive", "no-start", "day-old", "after-list"] {
            let at = match id {
                "day-old" => 0,
                "after-list" => now,
                _ => now - 5,
            };
            i.report(&perm(id), at);
        }
        let mut stored: Vec<Session> = i.sessions().cloned().collect();
        for s in &mut stored {
            match s.id.as_str() {
                "dead" => (s.pid, s.pid_started_ms) = (Some(8), Some(80)),
                "alive" => (s.pid, s.pid_started_ms) = (Some(7), Some(70)),
                // Resolve found no such pid in this scan's list: the process is gone.
                "no-start" => (s.pid, s.pid_started_ms) = (Some(8), None),
                // Reported after the list was read: its process may simply be newer.
                "after-list" => (s.pid, s.pid_started_ms) = (Some(9), None),
                _ => {}
            }
        }
        i.restore(stored);
        let gone = i.prune(now, &|pid, _| pid == 7);
        let mut ids: Vec<String> = gone
            .into_iter()
            .map(|p| match p {
                Persist::Delete(id) => id,
                Persist::Save(_) => panic!("prune only deletes"),
            })
            .collect();
        ids.sort();
        assert_eq!(ids, vec!["day-old", "dead", "no-start"]);
        let mut left: Vec<&str> = i.sessions().map(|s| s.id.as_str()).collect();
        left.sort();
        assert_eq!(left, vec!["after-list", "alive"]);
    }

    #[test]
    fn a_new_pid_resets_start_and_tree_origin() {
        let mut i = Inbox::default();
        let with_pid = |id: &str, pid| InboxEvent {
            pid: Some(pid),
            ..ev(HookEvent::PreToolUse, id)
        };
        i.report(&with_pid("t", 10), 1);
        i.report(&with_pid("d", 20), 1);
        i.update(|s| {
            s.pid_started_ms = Some(100);
            s.origin = Some(SessionOrigin::Terminal);
            true
        });
        i.set_desktop_title("d", "Fix login");
        // `claude --resume` runs the session in a new process.
        let out = i.report(&with_pid("t", 11), 2);
        assert_eq!(out.len(), 1);
        let t = i.sessions().find(|s| s.id == "t").unwrap();
        assert_eq!((t.pid, t.pid_started_ms, t.origin), (Some(11), None, None));
        i.report(&with_pid("d", 21), 2);
        let d = i.sessions().find(|s| s.id == "d").unwrap();
        assert_eq!(d.pid_started_ms, None);
        // A Desktop origin proven by a title survives the new process.
        assert_eq!(d.origin, Some(SessionOrigin::Desktop));
        // The same pid again changes nothing, nor does a new parent (it can move every call).
        assert!(i.report(&with_pid("t", 11), 3).is_empty());
        let reparented = InboxEvent {
            parent_pid: Some(99),
            ..with_pid("t", 11)
        };
        assert!(i.report(&reparented, 4).is_empty());
        let t = i.sessions().find(|s| s.id == "t").unwrap();
        assert_eq!(t.parent_pid, Some(99));
    }

    #[test]
    fn oversized_fields_are_ignored() {
        let mut i = Inbox::default();
        let long = InboxEvent {
            session_id: "x".repeat(MAX_ID + 1),
            ..perm("a")
        };
        assert!(i.report(&long, 1).is_empty());
        let long_cwd = InboxEvent {
            cwd: "x".repeat(MAX_FIELD + 1),
            ..perm("a")
        };
        assert!(i.report(&long_cwd, 1).is_empty());
        assert_eq!(i.sessions().count(), 0);
    }

    #[test]
    fn last_event_alone_is_not_persisted() {
        let mut i = Inbox::default();
        assert_eq!(i.report(&ev(HookEvent::PreToolUse, "a"), 1).len(), 1);
        assert!(i.report(&ev(HookEvent::PostToolUse, "a"), 99).is_empty());
        assert_eq!(i.sessions().next().unwrap().last_event_ms, 99);
    }

    #[test]
    fn registry_is_capped_by_oldest_event() {
        let mut i = Inbox::default();
        let mut evicted = Vec::new();
        for n in 0..=MAX_SESSIONS {
            evicted.extend(i.report(&perm(&format!("s{n}")), n as i64));
        }
        assert_eq!(i.sessions().count(), MAX_SESSIONS);
        assert!(i.sessions().all(|s| s.id != "s0"));
        let deletes: Vec<_> = evicted
            .iter()
            .filter(|p| matches!(p, Persist::Delete(_)))
            .collect();
        assert_eq!(deletes, vec![&Persist::Delete("s0".into())]);
    }

    #[test]
    fn restore_over_the_cap_returns_a_delete_for_the_oldest() {
        let mut probe = Inbox::default();
        let sessions: Vec<Session> = (0..=MAX_SESSIONS)
            .map(|n| {
                probe.report(&perm(&format!("r{n}")), n as i64);
                probe
                    .sessions()
                    .find(|s| s.id == format!("r{n}"))
                    .unwrap()
                    .clone()
            })
            .collect();
        let mut i = Inbox::default();
        assert_eq!(sessions.len(), MAX_SESSIONS + 1);
        let out = i.restore(sessions);
        assert_eq!(out, vec![Persist::Delete("r0".into())]);
        assert_eq!(i.sessions().count(), MAX_SESSIONS);
    }

    #[test]
    fn subagent_session_end_is_ignored() {
        let mut i = Inbox::default();
        i.report(&perm("a"), 1);
        let end = InboxEvent {
            agent_id: Some("a1".into()),
            ..ev(HookEvent::SessionEnd, "a")
        };
        assert!(i.report(&end, 2).is_empty());
        assert_eq!(i.sessions().count(), 1);
        assert!(
            i.report(
                &InboxEvent {
                    session_id: "new".into(),
                    ..end
                },
                3
            )
            .is_empty()
        );
        assert_eq!(i.sessions().count(), 1);
    }

    #[test]
    fn desktop_title_sets_origin_once_and_rows_skip_working() {
        let mut i = Inbox::default();
        i.report(&perm("a"), 1);
        i.report(&ev(HookEvent::PreToolUse, "busy"), 1);
        assert_eq!(i.row_sessions(), vec!["a".to_string()]);
        let saved = i.set_desktop_title("a", "Fix login");
        assert!(
            matches!(&saved, Some(Persist::Save(s)) if s.origin == Some(SessionOrigin::Desktop))
        );
        assert_eq!(i.set_desktop_title("a", "Fix login"), None);
        assert_eq!(i.set_desktop_title("missing", "x"), None);
        // A title proves Desktop, so the session leaves the list.
        assert!(i.list(2).rows.is_empty());
        let changed = i.update(|s| {
            s.pid_started_ms = Some(5);
            s.id == "busy"
        });
        assert!(matches!(changed.as_slice(), [Persist::Save(s)] if s.id == "busy"));
    }

    #[test]
    fn title_prefers_desktop_title_then_project_and_folder() {
        let mut i = Inbox::default();
        i.report(&perm("a"), 1);
        terminal(&mut i, "a");
        let mut s: Vec<Session> = i.sessions().cloned().collect();
        let title = |s: &Session| {
            let mut i = Inbox::default();
            i.restore(vec![s.clone()]);
            match &i.list(1).rows[0] {
                InboxRow::Session(r) => r.title.clone(),
                _ => unreachable!(),
            }
        };
        assert_eq!(title(&s[0]), "app");
        s[0].project = Some("Breather".into());
        assert_eq!(title(&s[0]), "Breather (app)");
        s[0].project = Some("app".into());
        assert_eq!(title(&s[0]), "app");
        s[0].title = Some("Fix login".into());
        assert_eq!(title(&s[0]), "Fix login");
        s[0].title = Some("t".repeat(300));
        assert_eq!(title(&s[0]).chars().count(), 120);
    }
}
