//! PreToolUse: a heavy Bash command waits here for a queue slot, then runs unchanged in Claude's
//! own shell. The hook never changes the input and never allows anything: Claude's permission
//! checks see the original command. It denies two things: a waiting command the user stopped,
//! and turning deletion approval on.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use breather_proto::{EnqueueMode, EnqueueReq, RunEvent};
use breather_rules::{
    FOREGROUND_MAX_WAIT_MS, INTERACTIVE_MAX_WAIT_MS, approves_deletion, approves_deletion_in_code,
    classify_line, is_wrapped, live_sessions,
};
use serde_json::{Map, Value, json};

use super::context::{HookContext, context_of, is_subagent};
use super::{Env, Event, output, text};
use crate::client::{self, RunMsg};

/// The daemon admits by timeout at the wait limit; past this margin the hook stops waiting.
const PAST_LIMIT: Duration = Duration::from_secs(20);
const RECV_EVERY: Duration = Duration::from_millis(200);
/// The daemon answers an enqueue at once (queued, admitted or busy); silence means it is stuck.
const FIRST_FRAME_WITHIN: Duration = Duration::from_secs(5);

struct Candidate<'a> {
    command: &'a str,
    session: &'a str,
    cwd: PathBuf,
}

/// A Bash call worth a slot: heavy by the user's rules, not already under `breather run`, from a
/// session, and not in plan mode.
fn candidate<'a>(input: &'a Value, env: &Env) -> Option<Candidate<'a>> {
    if input.get("tool_name")?.as_str()? != "Bash" {
        return None;
    }
    if input.get("permission_mode").and_then(Value::as_str) == Some("plan") {
        return None;
    }
    let command = input.get("tool_input")?.get("command")?.as_str()?;
    let session = input
        .get("session_id")?
        .as_str()
        .filter(|s| !s.is_empty())?;
    let cwd = match input.get("cwd").and_then(Value::as_str) {
        Some(cwd) => PathBuf::from(cwd),
        None => std::env::current_dir().ok()?,
    };
    if is_wrapped(command) || classify_line(&env.heavy_rules(), command, &cwd).is_none() {
        return None;
    }
    Some(Candidate {
        command,
        session,
        cwd,
    })
}

fn request(c: &Candidate, input: &Value, env: &Env) -> EnqueueReq {
    let live = match (&env.sessions, is_subagent(input)) {
        (Some(dir), false) => live_sessions(dir),
        _ => Vec::new(),
    };
    let context = context_of(input, &live);
    // Nobody watches a subagent or `claude -p` wait: both get the short cap.
    let max_wait_ms = match context {
        HookContext::Interactive => INTERACTIVE_MAX_WAIT_MS,
        HookContext::Subagent | HookContext::Headless => FOREGROUND_MAX_WAIT_MS,
    };
    EnqueueReq {
        // The daemon classifies the whole line the same way the hook did.
        argv: vec!["/bin/zsh".into(), "-c".into(), c.command.to_owned()],
        cwd: c.cwd.to_string_lossy().into_owned(),
        session: Some(c.session.to_owned()),
        context: context.run_context(),
        max_wait_ms: Some(max_wait_ms),
        client_pid: std::process::id() as i32,
        mode: EnqueueMode::Reserve,
        tool_use_id: input
            .get("tool_use_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(String::from),
    }
}

enum Outcome {
    Admitted(Vec<String>),
    Stopped(Option<u64>),
}

/// Blocks until the daemon admits the reservation. `None` on any failure: the command then
/// runs without a slot, which is never worse than without breather.
fn wait_for_slot(env: &Env, req: EnqueueReq) -> Option<Outcome> {
    let limit = Duration::from_millis(req.max_wait_ms.unwrap_or(0)) + PAST_LIMIT;
    let started = Instant::now();
    let mut stream = client::open_run(env.sock.as_ref()?, req).ok()?;
    let mut id = None;
    let mut notices = Vec::new();
    let mut heard = false;
    while started.elapsed() < limit {
        let msg = stream.recv(RECV_EVERY);
        heard |= msg.is_some();
        match msg {
            None if !heard && started.elapsed() >= FIRST_FRAME_WITHIN => return None,
            None => {}
            Some(RunMsg::Event(RunEvent::Queued { id: queued, .. })) => id = Some(queued),
            Some(RunMsg::Event(RunEvent::Notices(texts))) => notices = texts,
            Some(RunMsg::Event(RunEvent::Admitted { .. })) => {
                return Some(Outcome::Admitted(notices));
            }
            Some(RunMsg::Event(RunEvent::Stopped)) => return Some(Outcome::Stopped(id)),
            Some(RunMsg::Event(
                RunEvent::Tick
                | RunEvent::Summary(_)
                | RunEvent::Stalled { .. }
                | RunEvent::Resumed,
            )) => {}
            Some(RunMsg::Error(_) | RunMsg::Closed | RunMsg::Silent) => return None,
        }
    }
    None
}

/// A command line in the tool's input: `command` (Bash, Monitor, terminals), `code` in a
/// shell or another language, `input` typed into a process, or `commands[]` of a batch.
/// `typed`: `input` is what gets typed into a process, not prose for a tool that stores it.
fn runs_approval(input: &Value, cwd: Option<&Path>, typed: bool) -> bool {
    match input {
        Value::Object(map) => {
            let shell = map
                .get("language")
                .and_then(Value::as_str)
                .is_none_or(|l| matches!(l, "shell" | "bash" | "sh" | "zsh"));
            map.iter().any(|(key, value)| {
                let runs = matches!(key.as_str(), "command" | "code" | "commands")
                    || (typed && key == "input");
                let line = match value {
                    Value::String(line) => Some(line.clone()),
                    // An argv, or a list of lines.
                    Value::Array(items) if items.iter().all(Value::is_string) => Some(
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(if key == "commands" { "\n" } else { " " }),
                    ),
                    _ => return runs_approval(value, cwd, typed),
                };
                runs && line.is_some_and(|line| {
                    if key == "code" && !shell {
                        approves_deletion_in_code(&line, cwd)
                    } else {
                        approves_deletion(&line, cwd)
                    }
                })
            })
        }
        Value::Array(items) => items.iter().any(|item| runs_approval(item, cwd, typed)),
        _ => false,
    }
}

fn deny(reason: String) -> Option<Value> {
    let mut fields = Map::new();
    fields.insert("permissionDecision".into(), json!("deny"));
    fields.insert("permissionDecisionReason".into(), json!(reason));
    output(Event::PreToolUse, fields, &[])
}

pub(super) fn pre(input: &Value, env: &Env) -> Option<Value> {
    // Before the queue: whatever the mode or the tool, only the user approves deletion.
    let cwd = input.get("cwd").and_then(Value::as_str).map(Path::new);
    let typed = input
        .get("tool_name")
        .and_then(Value::as_str)
        .is_some_and(|name| name.contains("interact"));
    if input
        .get("tool_input")
        .is_some_and(|t| runs_approval(t, cwd, typed))
    {
        return deny(text::APPROVAL.into());
    }
    let c = candidate(input, env)?;
    let started = Instant::now();
    match wait_for_slot(env, request(&c, input, env))? {
        Outcome::Admitted(notices) => {
            let waited = text::waited(started.elapsed());
            let context: Vec<String> = waited.into_iter().chain(notices).collect();
            output(Event::PreToolUse, Map::new(), &context)
        }
        // Deny only tightens Claude's own decision, so it is the one decision the hook makes.
        Outcome::Stopped(id) => deny(text::stopped(id)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use breather_proto::RunContext;

    fn env() -> Env {
        Env {
            sock: None,
            home: None,
            sessions: None,
        }
    }

    #[test]
    fn turning_deletion_approval_on_is_denied_in_any_tool_and_mode() {
        let denied = |input: Value| {
            pre(&input, &env()).is_some_and(|out| {
                let out = &out["hookSpecificOutput"];
                out["permissionDecision"] == "deny"
                    && out["permissionDecisionReason"]
                        .as_str()
                        .is_some_and(|r| r.contains("Only the user"))
            })
        };
        let on = "breather storage reviewed on";
        // No session, plan mode, another tool: the deny does not depend on the queue.
        assert!(denied(
            json!({"tool_name": "Bash", "permission_mode": "plan", "tool_input": {"command": on}})
        ));
        assert!(denied(
            json!({"tool_name": "Monitor", "tool_input": {"command": on}})
        ));
        assert!(denied(json!({"tool_name": "mcp__x__batch",
            "tool_input": {"commands": [{"label": "a", "command": on}]}})));
        assert!(denied(json!({"tool_name": "mcp__x__execute",
            "tool_input": {"language": "shell", "code": on}})));
        assert!(denied(
            json!({"tool_name": "mcp__x__interact", "tool_input": {"input": on}})
        ));
        assert!(denied(json!({"tool_name": "mcp__x__execute",
            "tool_input": {"language": "python", "code": "os.system('breather storage reviewed on')"}})));
        assert!(denied(json!({"tool_name": "mcp__x__batch",
            "tool_input": {"commands": [on]}})));
        assert!(denied(json!({"tool_name": "mcp__x__start",
            "tool_input": {"command": ["breather", "storage", "reviewed", "on"]}})));
        assert!(!denied(
            json!({"tool_name": "mcp__breather__mc_tasks_create",
            "tool_input": {"input": "Docs: the user runs breather storage reviewed on himself"}})
        ));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.sh"), on).unwrap();
        assert!(denied(json!({"tool_name": "Bash", "cwd": dir.path(),
            "tool_input": {"command": "bash a.sh"}})));
        assert!(!denied(
            json!({"tool_name": "Bash", "tool_input": {"command": "breather storage reviewed off"}})
        ));
        assert!(!denied(
            json!({"tool_name": "Write", "tool_input": {"content": on}})
        ));
    }

    #[test]
    fn longest_wait_fits_the_hook_timeout() {
        // hooks.json gives PreToolUse 1260 s; Claude kills a hook past it.
        let longest = Duration::from_millis(INTERACTIVE_MAX_WAIT_MS) + PAST_LIMIT;
        assert!(longest + FIRST_FRAME_WITHIN < Duration::from_secs(1260));
    }

    #[test]
    fn wrapper_script_is_a_candidate() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("native")).unwrap();
        std::fs::write(
            dir.path().join("native/check.sh"),
            "#!/usr/bin/env bash\ncargo clippy\ncargo test\n",
        )
        .unwrap();
        let input = |command: &str| {
            json!({"session_id": "s1", "tool_name": "Bash",
                "tool_input": {"command": command}, "cwd": dir.path()})
        };
        assert!(candidate(&input("bash native/check.sh"), &env()).is_some());
        assert!(candidate(&input("bash native/missing.sh"), &env()).is_none());
    }

    #[test]
    fn wait_limits_by_agent() {
        let main = json!({"session_id": "s1", "tool_name": "Bash",
            "tool_input": {"command": "pnpm gate && echo 'it''s'"}, "cwd": "/x"});
        let c = candidate(&main, &env()).unwrap();
        let req = request(&c, &main, &env());
        assert_eq!(req.max_wait_ms, Some(INTERACTIVE_MAX_WAIT_MS));
        assert_eq!(req.context, RunContext::Interactive);
        assert_eq!(req.mode, EnqueueMode::Reserve);
        assert_eq!(req.session.as_deref(), Some("s1"));
        assert_eq!(
            req.argv,
            vec!["/bin/zsh", "-c", "pnpm gate && echo 'it''s'"]
        );
        let mut sub = main.clone();
        sub["agent_id"] = json!("a1");
        let req = request(&c, &sub, &env());
        assert_eq!(req.max_wait_ms, Some(FOREGROUND_MAX_WAIT_MS));
        assert_eq!(req.context, RunContext::Subagent);
    }

    #[test]
    fn headless_gets_the_short_wait() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("4242.json"),
            r#"{"pid":4242,"sessionId":"s1","cwd":"/x","entrypoint":"sdk-cli"}"#,
        )
        .unwrap();
        let env = Env {
            sessions: Some(dir.path().to_path_buf()),
            ..env()
        };
        let input = json!({"session_id": "s1", "tool_name": "Bash",
            "tool_input": {"command": "pnpm gate"}, "cwd": "/x"});
        let c = candidate(&input, &env).unwrap();
        let req = request(&c, &input, &env);
        assert_eq!(req.context, RunContext::Headless);
        assert_eq!(req.max_wait_ms, Some(FOREGROUND_MAX_WAIT_MS));
    }
}
