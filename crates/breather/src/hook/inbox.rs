//! Every hook reports its call to breatherd for the Inbox: the event, the few fields breatherd needs and
//! the input's top-level field names. The session's cwd is the only path sent; never prompt
//! text, tool input or the transcript path.

use breather_proto::Request;
use breather_proto::inbox::{HookEvent, InboxEvent};
use breather_rules::{LiveSession, live_sessions};
use serde_json::Value;

use super::{Env, Event};

fn hook_event(event: Event) -> HookEvent {
    match event {
        Event::SessionStart => HookEvent::SessionStart,
        Event::PermissionRequest => HookEvent::PermissionRequest,
        Event::Notification => HookEvent::Notification,
        Event::UserPromptSubmit => HookEvent::UserPromptSubmit,
        Event::PreToolUse => HookEvent::PreToolUse,
        Event::PostToolUse => HookEvent::PostToolUse,
        Event::PostToolUseFailure => HookEvent::PostToolUseFailure,
        Event::Stop => HookEvent::Stop,
        Event::SessionEnd => HookEvent::SessionEnd,
    }
}

fn text(input: &Value, key: &str) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// `None` for calls without a session and for headless sessions, subagent calls included.
pub(super) fn event_of(
    event: Event,
    input: &Value,
    live: &[LiveSession],
    parent_pid: i32,
) -> Option<InboxEvent> {
    let session_id = text(input, "session_id")?;
    let session = live.iter().find(|s| s.session_id == session_id);
    // Unlike `context_of`, a subagent of a `claude -p` run is headless too.
    if session
        .and_then(|s| s.entrypoint.as_deref())
        .is_some_and(|e| e.starts_with("sdk"))
    {
        return None;
    }
    let mut keys: Vec<String> = input.as_object()?.keys().cloned().collect();
    keys.sort();
    Some(InboxEvent {
        event: hook_event(event),
        session_id,
        cwd: text(input, "cwd").unwrap_or_default(),
        agent_id: text(input, "agent_id"),
        notification_type: text(input, "notification_type"),
        tool_name: text(input, "tool_name"),
        pid: session.map(|s| s.pid),
        parent_pid: Some(parent_pid),
        keys,
    })
}

/// One short ask; the reply does not matter to the hook.
pub(super) fn report(env: &Env, ev: &InboxEvent) {
    let _ = env.ask(&Request::InboxReport(ev.clone()));
}

/// What `handle` runs before any event's own work.
pub(super) fn report_call(event: Event, input: &Value, env: &Env) {
    let live = env
        .sessions
        .as_deref()
        .map(live_sessions)
        .unwrap_or_default();
    // SAFETY: getppid has no preconditions and cannot fail.
    let parent_pid = unsafe { libc::getppid() };
    if let Some(ev) = event_of(event, input, &live, parent_pid) {
        report(env, &ev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ALL: [Event; 9] = [
        Event::SessionStart,
        Event::PermissionRequest,
        Event::Notification,
        Event::UserPromptSubmit,
        Event::PreToolUse,
        Event::PostToolUse,
        Event::PostToolUseFailure,
        Event::Stop,
        Event::SessionEnd,
    ];

    fn live(id: &str, pid: i32, entrypoint: Option<&str>) -> LiveSession {
        LiveSession {
            pid,
            session_id: id.into(),
            entrypoint: entrypoint.map(Into::into),
        }
    }

    // Shapes from the Claude Code hooks documentation.
    fn base(event: &str) -> Value {
        json!({
            "session_id": "s1",
            "transcript_path": "/Users/x/.claude/projects/p/s1.jsonl",
            "cwd": "/Users/x/dev/breather",
            "hook_event_name": event,
            "permission_mode": "default",
        })
    }

    #[test]
    fn notification_carries_its_type() {
        let mut input = base("Notification");
        input["notification_type"] = json!("permission_prompt");
        input["message"] = json!("Claude needs your permission to use Bash");
        let ev = event_of(Event::Notification, &input, &[], 7).unwrap();
        assert_eq!(ev.event, HookEvent::Notification);
        assert_eq!(ev.notification_type.as_deref(), Some("permission_prompt"));
        assert_eq!(ev.session_id, "s1");
        assert_eq!(ev.cwd, "/Users/x/dev/breather");
        assert_eq!(ev.tool_name, None);
        assert_eq!(ev.agent_id, None);
        assert_eq!(ev.parent_pid, Some(7));
    }

    #[test]
    fn permission_request_carries_the_tool() {
        let mut input = base("PermissionRequest");
        input["tool_name"] = json!("Bash");
        input["tool_input"] = json!({"command": "rm -rf build"});
        let ev = event_of(Event::PermissionRequest, &input, &[], 7).unwrap();
        assert_eq!(ev.event, HookEvent::PermissionRequest);
        assert_eq!(ev.tool_name.as_deref(), Some("Bash"));
        assert_eq!(ev.notification_type, None);
    }

    #[test]
    fn subagent_event_keeps_agent_id() {
        let mut input = base("Stop");
        input["stop_hook_active"] = json!(false);
        input["agent_id"] = json!("a1");
        input["agent_type"] = json!("general-purpose");
        let ev = event_of(Event::Stop, &input, &[live("s1", 10, Some("cli"))], 7).unwrap();
        assert_eq!(ev.event, HookEvent::Stop);
        assert_eq!(ev.agent_id.as_deref(), Some("a1"));
        let mut null_agent = base("Stop");
        null_agent["agent_id"] = json!(null);
        assert_eq!(
            event_of(Event::Stop, &null_agent, &[], 7).unwrap().agent_id,
            None
        );
    }

    #[test]
    fn headless_session_is_never_reported() {
        let headless = [live("s1", 10, Some("sdk-cli"))];
        for event in ALL {
            let input = base("Any");
            assert_eq!(event_of(event, &input, &headless, 7), None);
            let mut sub = base("Any");
            sub["agent_id"] = json!("a1");
            assert_eq!(event_of(event, &sub, &headless, 7), None);
            assert!(event_of(event, &input, &[live("s2", 11, Some("sdk-ts"))], 7).is_some());
        }
        let mut no_session = base("Stop");
        no_session.as_object_mut().unwrap().remove("session_id");
        assert_eq!(event_of(Event::Stop, &no_session, &[], 7), None);
        let mut empty = base("Stop");
        empty["session_id"] = json!("");
        assert_eq!(event_of(Event::Stop, &empty, &[], 7), None);
    }

    #[test]
    fn pid_comes_from_the_live_session_file() {
        let input = base("UserPromptSubmit");
        let sessions = [live("s0", 9, Some("cli")), live("s1", 4242, Some("cli"))];
        let ev = event_of(Event::UserPromptSubmit, &input, &sessions, 7).unwrap();
        assert_eq!(ev.event, HookEvent::UserPromptSubmit);
        assert_eq!(ev.pid, Some(4242));
        assert_eq!(ev.parent_pid, Some(7));
        assert_eq!(
            event_of(Event::SessionEnd, &input, &[], 7).unwrap().pid,
            None
        );
    }

    #[test]
    fn keys_are_sorted_top_level_names() {
        let mut input = base("UserPromptSubmit");
        input["prompt"] = json!("secret plan");
        let ev = event_of(Event::UserPromptSubmit, &input, &[], 7).unwrap();
        assert_eq!(
            ev.keys,
            [
                "cwd",
                "hook_event_name",
                "permission_mode",
                "prompt",
                "session_id",
                "transcript_path"
            ]
        );
    }

    #[test]
    fn every_event_maps_to_its_hook_event() {
        let names: Vec<HookEvent> = ALL.iter().map(|e| hook_event(*e)).collect();
        assert_eq!(
            names,
            [
                HookEvent::SessionStart,
                HookEvent::PermissionRequest,
                HookEvent::Notification,
                HookEvent::UserPromptSubmit,
                HookEvent::PreToolUse,
                HookEvent::PostToolUse,
                HookEvent::PostToolUseFailure,
                HookEvent::Stop,
                HookEvent::SessionEnd,
            ]
        );
    }
}
