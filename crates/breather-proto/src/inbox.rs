//! The Inbox: Claude sessions and GitHub PRs that wait on the user.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    SessionStart,
    PermissionRequest,
    Notification,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    Stop,
    SessionEnd,
}

/// One hook call reported by `breather hook`; carries no prompt text or tool input.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct InboxEvent {
    pub event: HookEvent,
    pub session_id: String,
    pub cwd: String,
    pub agent_id: Option<String>,
    pub notification_type: Option<String>,
    pub tool_name: Option<String>,
    pub pid: Option<i32>,
    pub parent_pid: Option<i32>,
    /// Sorted top-level field names of the raw hook input, for the shape recorder.
    #[serde(default)]
    pub keys: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Working,
    NeedsPermission,
    Asks,
    YourTurn,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionOrigin {
    Desktop,
    Terminal,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct SessionRow {
    /// `s:<session_id>`.
    pub key: String,
    pub session_id: String,
    pub state: SessionState,
    pub since_ms: i64,
    pub title: String,
    pub project: Option<String>,
    pub cwd: String,
    pub origin: Option<SessionOrigin>,
    pub tool: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PrReason {
    ReviewRequested,
    ChangesRequested,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PrRow {
    /// `pr:<owner>/<repo>#<number>`.
    pub key: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub reason: PrReason,
    pub since_ms: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum InboxRow {
    Session(SessionRow),
    Pr(PrRow),
}

impl InboxRow {
    pub fn key(&self) -> &str {
        match self {
            InboxRow::Session(s) => &s.key,
            InboxRow::Pr(p) => &p.key,
        }
    }

    /// "Your turn" rows are listed but never counted.
    pub fn needs_action(&self) -> bool {
        !matches!(
            self,
            InboxRow::Session(SessionRow {
                state: SessionState::YourTurn,
                ..
            })
        )
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum GithubStatus {
    #[default]
    Off,
    NotConnected,
    Ok {
        fetched_ms: i64,
    },
    Failing {
        since_ms: i64,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct InboxList {
    pub rows: Vec<InboxRow>,
    pub seen: Vec<InboxRow>,
    pub github: GithubStatus,
    /// Repos (`owner/name`) whose PRs the user hid; their rows are left out of `rows` and `seen`.
    #[serde(default)]
    pub hidden_repos: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PermissionWait {
    pub key: String,
    pub since_ms: i64,
    pub title: String,
    pub tool: Option<String>,
}

/// The slice of the inbox `Status` carries: the badge count and open permission waits.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct InboxSummary {
    pub action: u32,
    pub permissions: Vec<PermissionWait>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(state: SessionState) -> InboxRow {
        InboxRow::Session(SessionRow {
            key: "s:abc".into(),
            session_id: "abc".into(),
            state,
            since_ms: 1,
            title: "t".into(),
            project: None,
            cwd: "/x".into(),
            origin: Some(SessionOrigin::Desktop),
            tool: None,
        })
    }

    #[test]
    fn event_without_keys_parses() {
        let json = r#"{"event":"stop","session_id":"a","cwd":"/x","agent_id":null,
            "notification_type":null,"tool_name":null,"pid":null,"parent_pid":null}"#;
        let e: InboxEvent = serde_json::from_str(json).unwrap();
        assert_eq!(e.event, HookEvent::Stop);
        assert!(e.keys.is_empty());
    }

    #[test]
    fn list_without_hidden_repos_parses() {
        let json = r#"{"rows":[],"seen":[],"github":"off"}"#;
        let l: InboxList = serde_json::from_str(json).unwrap();
        assert!(l.hidden_repos.is_empty());
    }

    #[test]
    fn only_your_turn_needs_no_action() {
        assert!(session(SessionState::Working).needs_action());
        assert!(session(SessionState::NeedsPermission).needs_action());
        assert!(session(SessionState::Asks).needs_action());
        assert!(!session(SessionState::YourTurn).needs_action());
        let pr = InboxRow::Pr(PrRow {
            key: "pr:o/r#1".into(),
            repo: "o/r".into(),
            number: 1,
            title: "t".into(),
            url: "u".into(),
            reason: PrReason::ReviewRequested,
            since_ms: 1,
        });
        assert!(pr.needs_action());
        assert_eq!(pr.key(), "pr:o/r#1");
    }
}
