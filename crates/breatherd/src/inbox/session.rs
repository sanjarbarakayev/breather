//! One Claude session's wait state, driven by hook events.

use breather_proto::inbox::{HookEvent, InboxEvent, SessionOrigin, SessionState};
use serde::{Deserialize, Serialize};

/// Longest cwd accepted; longer input is ignored, not truncated.
pub const MAX_FIELD: usize = 4096;
/// Longest session id, agent id, tool name or notification type accepted.
pub const MAX_ID: usize = 128;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Session {
    pub id: String,
    pub cwd: String,
    pub project: Option<String>,
    pub title: Option<String>,
    pub origin: Option<SessionOrigin>,
    pub pid: Option<i32>,
    pub pid_started_ms: Option<i64>,
    pub parent_pid: Option<i32>,
    pub state: SessionState,
    /// For a permission wait, the oldest pending one's start.
    pub since_ms: i64,
    /// The oldest pending permission's tool, when known.
    pub tool: Option<String>,
    /// Pending permission dialogs, one per agent (`None` is the main agent), oldest first.
    #[serde(default)]
    pub waits: Vec<Wait>,
    /// The owner of a wait stored before `waits` existed; read once, never written.
    #[serde(default, rename = "agent", skip_serializing)]
    legacy_agent: Option<String>,
    pub started_ms: i64,
    pub last_event_ms: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Wait {
    pub agent: Option<String>,
    pub tool: Option<String>,
    pub since_ms: i64,
}

/// False when any field is over its cap; such events are dropped whole.
pub fn fits(ev: &InboxEvent) -> bool {
    let opt_fits = |v: &Option<String>| v.as_ref().is_none_or(|s| s.len() <= MAX_ID);
    !ev.session_id.is_empty()
        && ev.session_id.len() <= MAX_ID
        && ev.cwd.len() <= MAX_FIELD
        && opt_fits(&ev.agent_id)
        && opt_fits(&ev.tool_name)
        && opt_fits(&ev.notification_type)
}

impl Session {
    pub fn new(ev: &InboxEvent, now_ms: i64) -> Session {
        Session {
            id: ev.session_id.clone(),
            cwd: ev.cwd.clone(),
            project: None,
            title: None,
            origin: None,
            pid: ev.pid,
            pid_started_ms: None,
            parent_pid: ev.parent_pid,
            state: SessionState::Working,
            since_ms: now_ms,
            tool: None,
            waits: Vec::new(),
            legacy_agent: None,
            started_ms: now_ms,
            last_event_ms: now_ms,
        }
    }

    /// Applies one hook event; true when state, since, tool or the pending waits changed.
    pub fn apply(&mut self, ev: &InboxEvent, now_ms: i64) -> bool {
        self.adopt_legacy_wait();
        let before = (
            self.state,
            self.since_ms,
            self.tool.clone(),
            self.waits.clone(),
        );
        match &ev.agent_id {
            None => self.apply_main(ev, now_ms),
            Some(agent) => self.apply_sub(ev, agent, now_ms),
        }
        before
            != (
                self.state,
                self.since_ms,
                self.tool.clone(),
                self.waits.clone(),
            )
    }

    fn apply_main(&mut self, ev: &InboxEvent, now: i64) {
        match ev.event {
            HookEvent::UserPromptSubmit
            | HookEvent::PreToolUse
            | HookEvent::PostToolUse
            | HookEvent::PostToolUseFailure
            | HookEvent::SessionStart => self.enter(SessionState::Working, now),
            HookEvent::Stop => self.enter(SessionState::YourTurn, now),
            HookEvent::PermissionRequest => self.add_wait(None, ev.tool_name.clone(), now),
            HookEvent::Notification => match ev.notification_type.as_deref() {
                Some("permission_prompt") if self.state == SessionState::NeedsPermission => {}
                Some("permission_prompt") => self.add_wait(None, None, now),
                Some("elicitation_dialog" | "elicitation_url_dialog" | "agent_needs_input") => {
                    self.enter(SessionState::Asks, now)
                }
                Some("idle_prompt") if self.state == SessionState::Working => {
                    self.enter(SessionState::YourTurn, now)
                }
                _ => {}
            },
            HookEvent::SessionEnd => {}
        }
    }

    fn apply_sub(&mut self, ev: &InboxEvent, agent: &str, now: i64) {
        match ev.event {
            HookEvent::PermissionRequest if self.state != SessionState::Asks => {
                let tool = ev.tool_name.clone();
                // A wait known only from a notification (no tool, no owner) was this subagent's.
                match self
                    .waits
                    .iter_mut()
                    .find(|w| w.agent.is_none() && w.tool.is_none())
                {
                    Some(w) => {
                        w.agent = Some(agent.to_string());
                        w.tool = tool;
                        self.sync(now);
                    }
                    None => self.add_wait(Some(agent.to_string()), tool, now),
                }
            }
            HookEvent::PreToolUse | HookEvent::PostToolUse | HookEvent::PostToolUseFailure => {
                let count = self.waits.len();
                self.waits.retain(|w| w.agent.as_deref() != Some(agent));
                if self.waits.len() != count {
                    self.sync(now);
                }
            }
            _ => {}
        }
    }

    /// Records a pending dialog; a repeat keeps its start and only fills a missing tool.
    fn add_wait(&mut self, agent: Option<String>, tool: Option<String>, now: i64) {
        match self.waits.iter_mut().find(|w| w.agent == agent) {
            Some(w) => w.tool = w.tool.take().or(tool),
            None => self.waits.push(Wait {
                agent,
                tool,
                since_ms: now,
            }),
        }
        self.sync(now);
    }

    /// Derives state, since and tool from the pending waits.
    fn sync(&mut self, now: i64) {
        match self.waits.iter().min_by_key(|w| w.since_ms) {
            Some(oldest) => {
                self.state = SessionState::NeedsPermission;
                self.since_ms = oldest.since_ms;
                self.tool = oldest.tool.clone();
            }
            None => self.enter(SessionState::Working, now),
        }
    }

    /// Moves to a state that holds no permission wait, dropping every pending one.
    fn enter(&mut self, state: SessionState, now: i64) {
        if self.state != state {
            self.since_ms = now;
        }
        self.state = state;
        self.waits.clear();
        self.tool = None;
    }

    /// A row stored with a single `agent` owner becomes one pending wait.
    fn adopt_legacy_wait(&mut self) {
        let agent = self.legacy_agent.take();
        if self.state == SessionState::NeedsPermission && self.waits.is_empty() {
            self.waits.push(Wait {
                agent,
                tool: self.tool.clone(),
                since_ms: self.since_ms,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use breather_proto::inbox::HookEvent;

    fn ev(event: HookEvent) -> InboxEvent {
        InboxEvent {
            event,
            session_id: "s1".into(),
            cwd: "/w/app".into(),
            agent_id: None,
            notification_type: None,
            tool_name: None,
            pid: None,
            parent_pid: None,
            keys: vec![],
        }
    }

    fn perm(tool: &str) -> InboxEvent {
        InboxEvent {
            tool_name: Some(tool.into()),
            ..ev(HookEvent::PermissionRequest)
        }
    }

    fn note(kind: &str) -> InboxEvent {
        InboxEvent {
            notification_type: Some(kind.into()),
            ..ev(HookEvent::Notification)
        }
    }

    fn sub(event: HookEvent, agent: &str) -> InboxEvent {
        InboxEvent {
            agent_id: Some(agent.into()),
            ..ev(event)
        }
    }

    fn sub_perm(agent: &str, tool: &str) -> InboxEvent {
        InboxEvent {
            tool_name: Some(tool.into()),
            ..sub(HookEvent::PermissionRequest, agent)
        }
    }

    fn working() -> Session {
        Session::new(&ev(HookEvent::UserPromptSubmit), 0)
    }

    fn owners(s: &Session) -> Vec<Option<&str>> {
        s.waits.iter().map(|w| w.agent.as_deref()).collect()
    }

    #[test]
    fn permission_then_tool_event_returns_to_working() {
        let mut s = working();
        assert!(s.apply(&perm("Bash"), 10));
        assert_eq!(s.state, SessionState::NeedsPermission);
        assert_eq!(s.tool.as_deref(), Some("Bash"));
        assert_eq!(s.since_ms, 10);
        assert!(s.apply(&ev(HookEvent::PostToolUse), 20));
        assert_eq!(s.state, SessionState::Working);
        assert_eq!(s.tool, None);
        assert_eq!(s.since_ms, 20);
    }

    #[test]
    fn second_permission_signal_keeps_since() {
        let mut s = working();
        s.apply(&perm("Bash"), 1000);
        assert!(!s.apply(&note("permission_prompt"), 7000));
        assert_eq!(s.since_ms, 1000);
        assert_eq!(s.tool.as_deref(), Some("Bash"));
        assert_eq!(s.state, SessionState::NeedsPermission);
    }

    #[test]
    fn denied_permission_clears_on_next_prompt_or_stop() {
        let mut s = working();
        s.apply(&perm("Bash"), 1);
        assert!(s.apply(&ev(HookEvent::UserPromptSubmit), 2));
        assert_eq!(s.state, SessionState::Working);
        s.apply(&perm("Bash"), 3);
        assert!(s.apply(&ev(HookEvent::Stop), 4));
        assert_eq!(s.state, SessionState::YourTurn);
        assert_eq!(s.tool, None);
    }

    #[test]
    fn idle_prompt_never_overrides_a_permission_or_question() {
        let mut s = working();
        s.apply(&perm("Bash"), 1);
        assert!(!s.apply(&note("idle_prompt"), 2));
        assert_eq!(s.state, SessionState::NeedsPermission);
        s.apply(&note("elicitation_dialog"), 3);
        assert_eq!(s.state, SessionState::Asks);
        assert!(!s.apply(&note("idle_prompt"), 4));
        assert_eq!(s.state, SessionState::Asks);
        let mut w = working();
        assert!(w.apply(&note("idle_prompt"), 5));
        assert_eq!(w.state, SessionState::YourTurn);
        assert!(!w.apply(&note("something_new"), 6));
    }

    #[test]
    fn subagent_events_never_clear_the_main_wait() {
        let mut s = working();
        s.apply(&perm("Bash"), 1);
        assert!(!s.apply(&sub(HookEvent::PostToolUse, "a1"), 2));
        assert!(!s.apply(&sub(HookEvent::Stop, "a1"), 3));
        assert!(s.apply(&sub(HookEvent::PermissionRequest, "a1"), 4));
        assert!(s.apply(&sub(HookEvent::PostToolUse, "a1"), 5));
        assert_eq!(s.state, SessionState::NeedsPermission);
        assert_eq!(owners(&s), vec![None]);
        assert_eq!(s.tool.as_deref(), Some("Bash"));
        assert_eq!(s.since_ms, 1);
    }

    #[test]
    fn main_event_clears_a_subagent_wait() {
        let mut s = working();
        assert!(s.apply(&sub(HookEvent::PermissionRequest, "a1"), 1));
        assert_eq!(s.state, SessionState::NeedsPermission);
        assert_eq!(owners(&s), vec![Some("a1")]);
        assert!(!s.apply(&sub(HookEvent::PostToolUse, "other"), 2));
        assert!(s.apply(&sub(HookEvent::PostToolUse, "a1"), 3));
        assert_eq!(s.state, SessionState::Working);
        assert!(s.waits.is_empty());
        s.apply(&sub(HookEvent::PermissionRequest, "a1"), 4);
        assert!(s.apply(&ev(HookEvent::PreToolUse), 5));
        assert_eq!(s.state, SessionState::Working);
        assert!(s.waits.is_empty());
    }

    #[test]
    fn permission_request_fills_a_tool_missing_from_the_notification() {
        let mut s = working();
        s.apply(&note("permission_prompt"), 1000);
        assert_eq!(s.tool, None);
        assert!(s.apply(&perm("Bash"), 7000));
        assert_eq!(s.tool.as_deref(), Some("Bash"));
        assert_eq!(s.since_ms, 1000);
        assert!(!s.apply(&perm("Edit"), 8000));
        assert_eq!(s.tool.as_deref(), Some("Bash"));
    }

    #[test]
    fn subagent_takes_over_a_wait_known_only_from_a_notification() {
        let mut s = working();
        s.apply(&note("permission_prompt"), 1000);
        assert!(s.apply(&sub_perm("a1", "Bash"), 2000));
        assert_eq!(owners(&s), vec![Some("a1")]);
        assert_eq!(s.tool.as_deref(), Some("Bash"));
        assert_eq!(s.since_ms, 1000);
        assert!(s.apply(&sub(HookEvent::PostToolUse, "a1"), 3000));
        assert_eq!(s.state, SessionState::Working);
    }

    #[test]
    fn parallel_subagent_waits_outlive_each_other() {
        let mut s = working();
        assert!(s.apply(&sub_perm("a1", "Bash"), 10));
        assert!(s.apply(&sub_perm("a2", "Edit"), 20));
        assert_eq!(s.since_ms, 10);
        assert_eq!(s.tool.as_deref(), Some("Bash"));
        assert!(s.apply(&sub(HookEvent::PostToolUse, "a1"), 30));
        assert_eq!(s.state, SessionState::NeedsPermission);
        assert_eq!(s.tool.as_deref(), Some("Edit"));
        assert_eq!(s.since_ms, 20);
        assert!(s.apply(&sub(HookEvent::PostToolUseFailure, "a2"), 40));
        assert_eq!(s.state, SessionState::Working);
        assert_eq!(s.tool, None);
        assert_eq!(s.since_ms, 40);
    }

    #[test]
    fn main_event_clears_main_and_background_subagent_waits() {
        let mut s = working();
        s.apply(&perm("Bash"), 10);
        assert!(s.apply(&sub_perm("bg", "Edit"), 20));
        assert_eq!(s.since_ms, 10);
        assert_eq!(s.tool.as_deref(), Some("Bash"));
        assert!(s.apply(&ev(HookEvent::PostToolUse), 30));
        assert_eq!(s.state, SessionState::Working);
        assert_eq!(s.tool, None);
        assert!(!s.apply(&sub(HookEvent::PostToolUse, "bg"), 40));
        assert_eq!(s.state, SessionState::Working);
    }

    #[test]
    fn subagent_clear_keeps_the_main_wait() {
        let mut s = working();
        s.apply(&perm("Bash"), 10);
        s.apply(&sub_perm("bg", "Edit"), 20);
        assert!(s.apply(&sub(HookEvent::PostToolUse, "bg"), 30));
        assert_eq!(s.state, SessionState::NeedsPermission);
        assert_eq!(s.tool.as_deref(), Some("Bash"));
        assert_eq!(s.since_ms, 10);
    }

    #[test]
    fn rows_stored_before_per_agent_waits_still_load() {
        let old = r#"{"id":"s1","cwd":"/w","project":null,"title":null,"origin":null,
            "pid":null,"pid_started_ms":null,"parent_pid":null,"state":"needs_permission",
            "since_ms":5,"agent":"a1","tool":"Bash","started_ms":1,"last_event_ms":5}"#;
        let mut s: Session = serde_json::from_str(old).unwrap();
        assert_eq!(s.state, SessionState::NeedsPermission);
        assert!(!s.apply(&sub(HookEvent::PostToolUse, "other"), 6));
        assert!(s.apply(&sub(HookEvent::PostToolUse, "a1"), 7));
        assert_eq!(s.state, SessionState::Working);
    }

    #[test]
    fn oversized_fields_are_detected() {
        assert!(fits(&ev(HookEvent::Stop)));
        let long_id = InboxEvent {
            session_id: "x".repeat(MAX_ID + 1),
            ..ev(HookEvent::Stop)
        };
        assert!(!fits(&long_id));
        let long_cwd = InboxEvent {
            cwd: "x".repeat(MAX_FIELD + 1),
            ..ev(HookEvent::Stop)
        };
        assert!(!fits(&long_cwd));
        assert!(!fits(&perm(&"t".repeat(MAX_ID + 1))));
        assert!(!fits(&sub(HookEvent::Stop, &"a".repeat(MAX_ID + 1))));
    }
}
