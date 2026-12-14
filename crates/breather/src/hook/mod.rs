//! `breather hook <event>`: Claude Code hooks. They must never get in Claude's way: any problem
//! (bad input, daemon down, a panic) ends in exit 0 with no output, and the command runs as is.

mod context;
mod inbox;
mod post;
mod pre;
mod session_start;
mod text;

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use breather_proto::{Request, Response};
use serde_json::{Map, Value, json};

use crate::client;

pub use context::{HookContext, context_of};

/// Whether `breather hook <arg>` handles this event; the plugin's hooks.json is checked against it.
pub fn accepts(arg: &str) -> bool {
    Event::parse(arg).is_some()
}

const MAX_INPUT: u64 = 1 << 20;
const DAEMON_TIMEOUT: Duration = Duration::from_millis(300);

#[derive(Clone, Copy)]
enum Event {
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    SessionStart,
    PermissionRequest,
    Notification,
    UserPromptSubmit,
    Stop,
    SessionEnd,
}

impl Event {
    fn parse(arg: &str) -> Option<Self> {
        match arg {
            "pre-tool-use" => Some(Self::PreToolUse),
            "post-tool-use" => Some(Self::PostToolUse),
            "post-tool-use-failure" => Some(Self::PostToolUseFailure),
            "session-start" => Some(Self::SessionStart),
            "permission-request" => Some(Self::PermissionRequest),
            "notification" => Some(Self::Notification),
            "user-prompt-submit" => Some(Self::UserPromptSubmit),
            "stop" => Some(Self::Stop),
            "session-end" => Some(Self::SessionEnd),
            _ => None,
        }
    }

    fn arg(self) -> &'static str {
        match self {
            Self::PreToolUse => "pre-tool-use",
            Self::PostToolUse => "post-tool-use",
            Self::PostToolUseFailure => "post-tool-use-failure",
            Self::SessionStart => "session-start",
            Self::PermissionRequest => "permission-request",
            Self::Notification => "notification",
            Self::UserPromptSubmit => "user-prompt-submit",
            Self::Stop => "stop",
            Self::SessionEnd => "session-end",
        }
    }

    fn hook_name(self) -> &'static str {
        match self {
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::PostToolUseFailure => "PostToolUseFailure",
            Self::SessionStart => "SessionStart",
            Self::PermissionRequest => "PermissionRequest",
            Self::Notification => "Notification",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::Stop => "Stop",
            Self::SessionEnd => "SessionEnd",
        }
    }
}

/// Where the hook finds the daemon, the user's rules and Claude's sessions.
pub(crate) struct Env {
    sock: Option<PathBuf>,
    home: Option<PathBuf>,
    sessions: Option<PathBuf>,
}

impl Env {
    fn from_process() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute());
        let sessions = std::env::var_os("BREATHER_CLAUDE_SESSIONS")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join(".claude/sessions")));
        Self {
            sock: client::socket_path().ok(),
            home,
            sessions,
        }
    }

    /// Same file the daemon reads; a missing or broken one means the built-in rules.
    fn heavy_rules(&self) -> breather_rules::HeavyRules {
        match &self.home {
            Some(home) => breather_rules::HeavyRules::load_with_log(
                &home.join(".config/breather/heavy.toml"),
                &mut Vec::new(),
            ),
            None => breather_rules::HeavyRules::builtin(),
        }
    }

    /// One short request; `None` when the daemon is down, slow or answers garbage.
    fn ask(&self, req: &Request) -> Option<Response> {
        client::request_with_timeout(self.sock.as_ref()?, req, DAEMON_TIMEOUT).ok()
    }

    /// Notices waiting for the session, drained by the daemon so each is said once. With
    /// `tool_use_id`, the call has ended, so its reservation ends too unless a job took it.
    fn notices(&self, input: &Value, tool_use_id: Option<String>) -> Vec<String> {
        let Some(session) = input.get("session_id").and_then(Value::as_str) else {
            return Vec::new();
        };
        match self.ask(&Request::Notices {
            session: session.to_owned(),
            tool_use_id,
        }) {
            Some(Response::Notices(texts)) => texts,
            _ => Vec::new(),
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// `{"hookSpecificOutput": {...}}`, or nothing when there is nothing to say.
fn output(event: Event, fields: Map<String, Value>, context: &[String]) -> Option<Value> {
    let mut fields = fields;
    if let Some(text) = text::fit(context) {
        fields.insert("additionalContext".into(), json!(text));
    }
    if fields.is_empty() {
        return None;
    }
    fields.insert("hookEventName".into(), json!(event.hook_name()));
    Some(json!({ "hookSpecificOutput": fields }))
}

fn read_input() -> Option<Value> {
    let mut raw = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_INPUT + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 > MAX_INPUT {
        return None;
    }
    let value: Value = serde_json::from_slice(&raw).ok()?;
    value.is_object().then_some(value)
}

/// The only fields a recorded fixture keeps; anything else, including keys Claude Code adds
/// later, is dropped. `cwd` is the one path kept.
const RECORDED: [&str; 13] = [
    "session_id",
    "cwd",
    "hook_event_name",
    "permission_mode",
    "tool_name",
    "tool_use_id",
    "notification_type",
    "agent_id",
    "agent_type",
    "source",
    "reason",
    "stop_hook_active",
    "is_interrupt",
];

/// The input as a fixture keeps it: the allowed top-level fields only.
fn recordable(input: &Value) -> Value {
    match input.as_object() {
        Some(map) => Value::Object(
            map.iter()
                .filter(|(k, _)| RECORDED.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        None => Value::Object(serde_json::Map::new()),
    }
}

/// `BREATHER_HOOK_RECORD=<dir>` keeps each input for fixtures, only its `RECORDED` fields.
fn record(event: Event, input: &Value) {
    use std::os::unix::fs::OpenOptionsExt;
    let Some(dir) = std::env::var_os("BREATHER_HOOK_RECORD") else {
        return;
    };
    let kept = recordable(input);
    let path = PathBuf::from(dir).join(format!("{}-{}.json", event.arg(), now_ms()));
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        let _ = file.write_all(kept.to_string().as_bytes());
    }
}

fn handle(event: Option<&str>) {
    let Some(event) = event.and_then(Event::parse) else {
        return;
    };
    let Some(input) = read_input() else {
        return;
    };
    record(event, &input);
    let env = Env::from_process();
    inbox::report_call(event, &input, &env);
    let out = match event {
        Event::PreToolUse => pre::pre(&input, &env),
        Event::PostToolUse | Event::PostToolUseFailure => post::post(event, &input, &env),
        Event::SessionStart => session_start::session_start(&env),
        // Observe only: PermissionRequest output could be read as a decision.
        Event::PermissionRequest
        | Event::Notification
        | Event::UserPromptSubmit
        | Event::Stop
        | Event::SessionEnd => None,
    };
    if let Some(out) = out {
        let _ = writeln!(io::stdout().lock(), "{out}");
    }
}

/// Always returns: a panic is swallowed silently, so Claude never sees a failing hook.
pub fn main(event: Option<&str>) {
    std::panic::set_hook(Box::new(|_| {}));
    let _ = std::panic::catch_unwind(|| handle(event));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_input_drops_transcript_path_and_private_text() {
        let input = serde_json::json!({
            "session_id": "s1",
            "hook_event_name": "PermissionRequest",
            "tool_name": "Bash",
            "transcript_path": "/u/t.jsonl",
            "prompt": "secret prompt",
            "message": "secret message",
            "tool_input": {"command": "cat .env"},
            "tool_response": {"stdout": "TOKEN=x"},
        });
        let kept = recordable(&input);
        assert_eq!(
            kept,
            serde_json::json!({
                "session_id": "s1",
                "hook_event_name": "PermissionRequest",
                "tool_name": "Bash",
            })
        );
    }

    #[test]
    fn recorded_input_keeps_only_allowed_keys() {
        let input = serde_json::json!({
            "session_id": "s1",
            "cwd": "/w/app",
            "hook_event_name": "PostToolUseFailure",
            "permission_mode": "default",
            "tool_name": "Bash",
            "tool_use_id": "t1",
            "notification_type": "permission_prompt",
            "agent_id": "a1",
            "agent_type": "Explore",
            "source": "startup",
            "reason": "exit",
            "stop_hook_active": false,
            "is_interrupt": true,
            "permission_suggestions": [{"type": "addRules", "rules": [{"ruleContent": "rm -rf x"}]}],
            "error": "cat: .env: secret",
            "some_future_key": "anything",
        });
        let mut want = input.clone();
        let map = want.as_object_mut().unwrap();
        for key in ["permission_suggestions", "error", "some_future_key"] {
            map.remove(key);
        }
        assert_eq!(recordable(&input), want);
    }
}
