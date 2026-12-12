use breather_proto::RunContext;
use breather_rules::LiveSession;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookContext {
    Interactive,
    Subagent,
    Headless,
}

impl HookContext {
    pub fn run_context(self) -> RunContext {
        match self {
            Self::Interactive => RunContext::Interactive,
            Self::Subagent => RunContext::Subagent,
            Self::Headless => RunContext::Headless,
        }
    }
}

pub fn is_subagent(input: &Value) -> bool {
    input.get("agent_id").is_some_and(|id| !id.is_null())
}

/// The hook input cannot tell `claude -p` from an interactive session; the session's
/// own file in `~/.claude/sessions` can, through its `entrypoint`.
pub fn context_of(input: &Value, live: &[LiveSession]) -> HookContext {
    if is_subagent(input) {
        return HookContext::Subagent;
    }
    let session = input.get("session_id").and_then(Value::as_str);
    let headless = live.iter().any(|s| {
        Some(s.session_id.as_str()) == session
            && s.entrypoint
                .as_deref()
                .is_some_and(|e| e.starts_with("sdk"))
    });
    if headless {
        HookContext::Headless
    } else {
        HookContext::Interactive
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn live(id: &str, entrypoint: Option<&str>) -> LiveSession {
        LiveSession {
            pid: 1,
            session_id: id.into(),
            entrypoint: entrypoint.map(Into::into),
        }
    }

    #[test]
    fn contexts() {
        let main = json!({"session_id": "s1"});
        assert_eq!(context_of(&main, &[]), HookContext::Interactive);
        assert_eq!(
            context_of(&main, &[live("s1", Some("sdk-cli"))]),
            HookContext::Headless
        );
        assert_eq!(
            context_of(
                &main,
                &[live("s1", Some("cli")), live("s2", Some("sdk-ts"))]
            ),
            HookContext::Interactive
        );
        assert_eq!(
            context_of(&main, &[live("s1", None)]),
            HookContext::Interactive
        );
        let sub = json!({"session_id": "s1", "agent_id": "a1"});
        assert_eq!(
            context_of(&sub, &[live("s1", Some("sdk-cli"))]),
            HookContext::Subagent
        );
        let null_agent = json!({"session_id": "s1", "agent_id": null});
        assert_eq!(context_of(&null_agent, &[]), HookContext::Interactive);
    }
}
