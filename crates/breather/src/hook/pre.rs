//! PreToolUse: a heavy Bash command waits here for a queue slot, then runs unchanged in Claude's
//! own shell. The hook never changes the input and never allows anything: Claude's permission
//! checks see the original command. Only the user's stop of a waiting command denies it.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use breather_proto::{EnqueueMode, EnqueueReq, RunEvent};
use breather_rules::{
    FOREGROUND_MAX_WAIT_MS, INTERACTIVE_MAX_WAIT_MS, classify_line, is_wrapped, live_sessions,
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

pub(super) fn pre(input: &Value, env: &Env) -> Option<Value> {
    let c = candidate(input, env)?;
    let started = Instant::now();
    match wait_for_slot(env, request(&c, input, env))? {
        Outcome::Admitted(notices) => {
            let waited = text::waited(started.elapsed());
            let context: Vec<String> = waited.into_iter().chain(notices).collect();
            output(Event::PreToolUse, Map::new(), &context)
        }
        // Deny only tightens Claude's own decision, so it is the one decision the hook makes.
        Outcome::Stopped(id) => {
            let mut fields = Map::new();
            fields.insert("permissionDecision".into(), json!("deny"));
            fields.insert("permissionDecisionReason".into(), json!(text::stopped(id)));
            output(Event::PreToolUse, fields, &[])
        }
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
