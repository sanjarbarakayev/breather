#![cfg(target_os = "macos")]

mod common;

use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use breather::client;
use breather_proto::{JobRef, Request, Response, RunContext, read_frame};
use common::{Daemon, GREEN, RED, eventually};
use serde_json::{Value, json};

const MAIN_SESSION: &str = "2b4bf5ce-6cc7-463d-a154-0b0f1c9a24ac";
const AUTO_SESSION: &str = "30ebd6e7-cf8d-463b-bf33-b570bd860b74";
/// Short, so a reservation no job fills is gone before the next step of a test.
const ATTACH_WITHIN: Duration = Duration::from_millis(300);

// The daemon's own rules: no cargo rule, so the `cargo test` running this file is never a job.
const DAEMON_RULES: &str = r#"
[[rule]]
kind = "gate"
default_cost_mb = 3072
tokens = ["pnpm", "gate"]

[[rule]]
kind = "test"
default_cost_mb = 2048
tokens = ["vitest"]
once = ["run", "--run"]

[[rule]]
kind = "custom"
tokens = ["mytool", "heavy"]
"#;
const NO_RULES: &str = r#"
[[rule]]
kind = "never"
tokens = ["breather-hook-test-never-matches"]
"#;

fn daemon(memory: &str) -> Daemon {
    Daemon::with_rules(memory, DAEMON_RULES, ATTACH_WITHIN)
}

/// What a hook process sees: its own HOME, the daemon home and the Claude sessions dir.
struct Env {
    home: tempfile::TempDir,
    breatherd_home: PathBuf,
    sessions: PathBuf,
    record: Option<PathBuf>,
}

impl Env {
    fn new(breatherd_home: &Path) -> Self {
        let home = tempfile::tempdir().unwrap();
        let sessions = home.path().join("sessions");
        std::fs::create_dir(&sessions).unwrap();
        Self {
            home,
            breatherd_home: breatherd_home.to_path_buf(),
            sessions,
            record: None,
        }
    }

    fn command(&self, event: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_breather"));
        cmd.args(["hook", event])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.home.path())
            .env("BREATHER_HOME", &self.breatherd_home)
            .env("BREATHER_CLAUDE_SESSIONS", &self.sessions)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &self.record {
            cmd.env("BREATHER_HOOK_RECORD", dir);
        }
        cmd
    }

    /// A running hook with its input written, for tests that watch it wait.
    fn spawn(&self, event: &str, stdin: &str) -> Child {
        let mut child = self.command(event).spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        child
    }

    fn hook(&self, event: &str, stdin: &str) -> (Output, Duration) {
        let started = Instant::now();
        let out = self.spawn(event, stdin).wait_with_output().unwrap();
        (out, started.elapsed())
    }

    fn pre(&self, input: &Value) -> Value {
        run_json(self.hook("pre-tool-use", &input.to_string()).0)
    }
}

/// Stdout parsed as JSON, `Null` when empty; the hook must always exit 0 with a clean stderr.
fn run_json(out: Output) -> Value {
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(
        out.stderr.is_empty(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    if out.stdout.is_empty() {
        return Value::Null;
    }
    serde_json::from_slice(&out.stdout).unwrap()
}

fn fixture(name: &str, cwd: &Path) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hook")
        .join(name);
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    v["cwd"] = json!(cwd.to_string_lossy());
    v
}

fn with_command(mut input: Value, command: &str) -> Value {
    input["tool_input"]["command"] = json!(command);
    input
}

fn context(v: &Value) -> String {
    v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// A directory named `breather` with a `.git`, so the daemon calls its project `breather`.
fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("breather");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    (dir, root)
}

/// The reservation a hook left behind, if any; it lasts `ATTACH_WITHIN` without a job.
fn reserved(d: &Daemon) -> Option<(String, Option<String>, RunContext)> {
    d.queue()
        .running
        .first()
        .map(|e| (e.kind.clone(), e.session.clone(), e.context))
}

fn released(d: &Daemon) -> bool {
    eventually(Duration::from_secs(3), || {
        let v = d.queue();
        v.running.is_empty() && v.waiting.is_empty()
    })
}

/// A socket that accepts and never answers; tells what was sent to it.
struct Silent {
    listener: UnixListener,
}

impl Silent {
    fn bind(dir: &Path) -> Self {
        let listener = UnixListener::bind(dir.join("breatherd.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        Self { listener }
    }

    /// Every request sent so far; the hooks wrote them before giving up on an answer.
    fn requests(&self) -> Vec<Request> {
        let mut out = Vec::new();
        loop {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    // The hook has exited, so the frame is buffered and EOF follows it. A read
                    // timeout cannot be set here: macOS refuses it on a socket whose peer closed.
                    stream.set_nonblocking(false).unwrap();
                    out.push(read_frame(&mut stream).unwrap());
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return out,
                Err(e) => panic!("{e}"),
            }
        }
    }
}

fn exit_within(child: &mut Child, within: Duration) -> bool {
    eventually(within, || child.try_wait().unwrap().is_some())
}

#[test]
fn heavy_command_is_never_rewritten_or_allowed_in_any_mode() {
    let d = daemon(GREEN);
    let (_p, cwd) = project();
    let env = Env::new(d.home());
    for mode in [
        "default",
        "auto",
        "dontAsk",
        "acceptEdits",
        "bypassPermissions",
    ] {
        let mut input = fixture("pre-description.json", &cwd);
        input["permission_mode"] = json!(mode);
        // A slot at once and nothing to say: no output at all, so Claude decides as usual.
        assert_eq!(env.pre(&input), Value::Null, "{mode}");
        assert_eq!(
            reserved(&d),
            Some((
                "gate".to_owned(),
                Some(MAIN_SESSION.to_owned()),
                RunContext::Interactive
            )),
            "{mode}"
        );
        assert!(released(&d), "{mode}");
    }
}

#[test]
fn notices_ride_on_the_reservation() {
    let d = daemon(GREEN);
    let (_p, cwd) = project();
    d.push_notice(AUTO_SESSION, "breather: froze `tsc`.");
    let out = Env::new(d.home()).pre(&fixture("pre-auto.json", &cwd));
    assert_eq!(
        out,
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "additionalContext": "breather: froze `tsc`."
        }})
    );
}

#[test]
fn hook_waits_until_a_slot_frees() {
    let d = daemon(RED);
    let (_p, cwd) = project();
    let env = Env::new(d.home());
    let mut hook = env.spawn("pre-tool-use", &fixture("pre-auto.json", &cwd).to_string());
    d.waiting_id();
    thread::sleep(Duration::from_millis(1500));
    assert!(
        hook.try_wait().unwrap().is_none(),
        "returned without a slot"
    );
    d.set_memory(GREEN);
    assert!(exit_within(&mut hook, Duration::from_secs(5)));
    let out = run_json(hook.wait_with_output().unwrap());
    let text = context(&out);
    assert!(
        text.starts_with("breather machine: waited ")
            && text.ends_with(" s for memory; running now."),
        "{text}"
    );
    assert_eq!(
        out,
        json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "additionalContext": text}})
    );
    assert_eq!(d.running_len(), 1, "the slot is held for the command");
}

#[test]
fn stop_while_waiting_denies() {
    let d = daemon(RED);
    let (_p, cwd) = project();
    let hook =
        Env::new(d.home()).spawn("pre-tool-use", &fixture("pre-main.json", &cwd).to_string());
    let id = d.waiting_id();
    assert!(matches!(
        client::request(
            &d.sock(),
            &Request::Stop {
                target: JobRef::Queue(id)
            }
        ),
        Ok(Response::Done(_))
    ));
    let out = run_json(hook.wait_with_output().unwrap());
    assert_eq!(
        out,
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": format!("breather stop {id}: the user cancelled this queued command")
        }})
    );
}

#[test]
fn hook_killed_while_waiting_drops_its_entry() {
    let d = daemon(RED);
    let (_p, cwd) = project();
    let mut hook =
        Env::new(d.home()).spawn("pre-tool-use", &fixture("pre-main.json", &cwd).to_string());
    d.waiting_id();
    hook.kill().unwrap();
    hook.wait().unwrap();
    assert!(released(&d));
    d.set_memory(GREEN);
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(d.running_len(), 0, "nothing starts for a hook that is gone");
}

/// The lane comes from the context: a waiting entry shows it.
fn waiting_context(env: &Env, d: &Daemon, input: &Value) -> RunContext {
    let mut hook = env.spawn("pre-tool-use", &input.to_string());
    d.waiting_id();
    let context = d.queue().waiting[0].context;
    hook.kill().unwrap();
    hook.wait().unwrap();
    assert!(released(d));
    context
}

#[test]
fn contexts_reach_the_queue() {
    let d = daemon(RED);
    let (_p, cwd) = project();
    let env = Env::new(d.home());
    assert_eq!(
        waiting_context(&env, &d, &fixture("pre-main.json", &cwd)),
        RunContext::Interactive
    );
    assert_eq!(
        waiting_context(&env, &d, &fixture("pre-subagent.json", &cwd)),
        RunContext::Subagent
    );
    std::fs::write(
        env.sessions.join("1.json"),
        format!(r#"{{"pid":1,"sessionId":"{MAIN_SESSION}","entrypoint":"sdk-cli"}}"#),
    )
    .unwrap();
    assert_eq!(
        waiting_context(&env, &d, &fixture("pre-main.json", &cwd)),
        RunContext::Headless
    );
}

#[test]
fn plan_light_wrapped_and_other_tools_only_report() {
    let dir = tempfile::tempdir().unwrap();
    let silent = Silent::bind(dir.path());
    let (_p, cwd) = project();
    let env = Env::new(dir.path());
    let mut other_tool = fixture("pre-main.json", &cwd);
    other_tool["tool_name"] = json!("Monitor");
    let mut no_session = fixture("pre-main.json", &cwd);
    no_session.as_object_mut().unwrap().remove("session_id");
    for input in [
        fixture("pre-plan.json", &cwd),
        fixture("pre-light.json", &cwd),
        fixture("pre-wrapped.json", &cwd),
        other_tool,
        no_session,
    ] {
        let reports = input.get("session_id").map_or(0, |_| 1);
        assert_eq!(env.pre(&input), Value::Null, "{input}");
        let sent = silent.requests();
        assert_eq!(sent.len(), reports, "{input}");
        assert!(
            sent.iter().all(|r| matches!(r, Request::InboxReport(_))),
            "{input}"
        );
    }
}

#[test]
fn script_command_reserves_its_kind() {
    let d = daemon(GREEN);
    let (_p, cwd) = project();
    std::fs::write(
        cwd.join("package.json"),
        r#"{"scripts":{"test:run":"vitest run"}}"#,
    )
    .unwrap();
    assert_eq!(
        Env::new(d.home()).pre(&fixture("pre-script.json", &cwd)),
        Value::Null
    );
    assert_eq!(reserved(&d).map(|r| r.0), Some("test".to_owned()));
}

#[test]
fn user_heavy_rules_are_loaded() {
    let d = daemon(GREEN);
    let (_p, cwd) = project();
    let env = Env::new(d.home());
    let input = with_command(fixture("pre-main.json", &cwd), "mytool heavy");
    env.pre(&input);
    assert_eq!(reserved(&d), None, "built-ins do not know mytool");
    let config = env.home.path().join(".config/breather");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("heavy.toml"),
        "[[rule]]\nkind = \"custom\"\ntokens = [\"mytool\", \"heavy\"]\n",
    )
    .unwrap();
    env.pre(&input);
    assert_eq!(reserved(&d).map(|r| r.0), Some("custom".to_owned()));
}

#[test]
fn broken_heavy_rules_fall_back_silently() {
    let d = daemon(GREEN);
    let (_p, cwd) = project();
    let env = Env::new(d.home());
    let config = env.home.path().join(".config/breather");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("heavy.toml"), "[[rule]\nnot toml").unwrap();
    assert_eq!(env.pre(&fixture("pre-main.json", &cwd)), Value::Null);
    assert_eq!(reserved(&d).map(|r| r.0), Some("gate".to_owned()));
}

#[test]
fn daemon_down_lets_the_command_through_silently() {
    let empty = tempfile::tempdir().unwrap();
    let (_p, cwd) = project();
    let (out, took) =
        Env::new(empty.path()).hook("pre-tool-use", &fixture("pre-main.json", &cwd).to_string());
    assert!(took < Duration::from_secs(1), "{took:?}");
    assert_eq!(run_json(out), Value::Null);
}

#[test]
fn hung_daemon_lets_the_command_through_after_five_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let _silent = Silent::bind(dir.path());
    let (_p, cwd) = project();
    let (out, took) =
        Env::new(dir.path()).hook("pre-tool-use", &fixture("pre-main.json", &cwd).to_string());
    // A daemon slow under swap pressure gets 5 s to answer before the hook fails open.
    assert!(took >= Duration::from_secs(5), "{took:?}");
    assert!(took < Duration::from_secs(7), "{took:?}");
    assert_eq!(run_json(out), Value::Null);
}

#[test]
fn malformed_stdin_exits_zero_silently() {
    let empty = tempfile::tempdir().unwrap();
    let env = Env::new(empty.path());
    for (event, stdin) in [
        ("pre-tool-use", "{"),
        ("post-tool-use", "not json"),
        ("session-start", ""),
        ("pre-tool-use", "[1, 2]"),
        ("no-such-event", "{}"),
    ] {
        assert_eq!(
            run_json(env.hook(event, stdin).0),
            Value::Null,
            "{event} {stdin}"
        );
    }
    let out = Command::new(env!("CARGO_BIN_EXE_breather"))
        .arg("hook")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(run_json(out), Value::Null);
}

#[test]
fn oversized_stdin_is_ignored() {
    let d = daemon(GREEN);
    let (_p, cwd) = project();
    let mut input = fixture("pre-main.json", &cwd);
    input["pad"] = json!("x".repeat(1 << 20));
    assert_eq!(Env::new(d.home()).pre(&input), Value::Null);
    assert_eq!(reserved(&d), None);
}

#[test]
fn post_delivers_notices_once() {
    let d = daemon(GREEN);
    let (_p, cwd) = project();
    d.push_notice(MAIN_SESSION, "first notice");
    d.push_notice(MAIN_SESSION, "second notice");
    d.push_notice("someone-else", "not yours");
    let env = Env::new(d.home());
    let input = fixture("post.json", &cwd).to_string();
    let first = run_json(env.hook("post-tool-use", &input).0);
    assert_eq!(
        first,
        json!({"hookSpecificOutput": {
            "hookEventName": "PostToolUse",
            "additionalContext": "first notice\nsecond notice"
        }})
    );
    assert_eq!(run_json(env.hook("post-tool-use", &input).0), Value::Null);
    assert!(matches!(
        client::request(&d.sock(), &Request::Notices { session: "someone-else".into(),     tool_use_id: None, }),
        Ok(Response::Notices(n)) if n == vec!["not yours".to_owned()]
    ));
}

#[test]
fn post_and_post_failure_end_the_calls_reservation() {
    // A long attach window: only the Post hook can end the reservation in time.
    let d = Daemon::with_rules(GREEN, DAEMON_RULES, Duration::from_secs(30));
    let (_p, cwd) = project();
    let env = Env::new(d.home());
    for event in ["post-tool-use", "post-tool-use-failure"] {
        let pre = fixture("pre-main.json", &cwd);
        assert_eq!(env.pre(&pre), Value::Null);
        assert!(reserved(&d).is_some(), "{event}");
        let mut post = fixture("post.json", &cwd);
        post["tool_use_id"] = json!("toolu_other");
        assert_eq!(run_json(env.hook(event, &post.to_string()).0), Value::Null);
        assert!(
            reserved(&d).is_some(),
            "another call's Post keeps it: {event}"
        );
        post["tool_use_id"] = pre["tool_use_id"].clone();
        assert_eq!(run_json(env.hook(event, &post.to_string()).0), Value::Null);
        assert!(
            eventually(Duration::from_millis(800), || reserved(&d).is_none()),
            "{event}"
        );
    }
}

#[test]
fn notices_are_capped() {
    let d = daemon(GREEN);
    let (_p, cwd) = project();
    for i in 0..10 {
        d.push_notice(MAIN_SESSION, &format!("{i}{}", "n".repeat(299)));
    }
    let out = run_json(
        Env::new(d.home())
            .hook("post-tool-use", &fixture("post.json", &cwd).to_string())
            .0,
    );
    let text = context(&out);
    assert!(text.chars().count() <= 1500, "{}", text.len());
    assert!(text.starts_with('0'));
}

#[test]
fn session_start_text() {
    let d = Daemon::with_rules(GREEN, NO_RULES, ATTACH_WITHIN);
    let (_p, cwd) = project();
    let out = run_json(
        Env::new(d.home())
            .hook(
                "session-start",
                &fixture("session-start.json", &cwd).to_string(),
            )
            .0,
    );
    assert_eq!(out["hookSpecificOutput"]["hookEventName"], "SessionStart");
    let text = context(&out);
    assert!(text.chars().count() < 1500);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 8, "{text}");
    assert!(
        lines[0].starts_with("breather machine: green zone, 16.0 GB of "),
        "{}",
        lines[0]
    );
    assert!(
        lines[0].contains(" GB memory available, disk "),
        "{}",
        lines[0]
    );
    assert!(lines[0].ends_with(" GB free."), "{}", lines[0]);
    assert_eq!(
        lines[1..].join("\n"),
        "Running: nothing heavy.\n\
         Queued: 0.\n\
         How this Mac runs heavy work:\n\
         - Builds, full test suites, tsc and similar commands wait in breather's queue for a memory slot, then run as usual.\n\
         - Run heavy commands with the Bash tool so they queue; run through MCP tools or other routes, they are not queued and are only flagged.\n\
         - Prefer targeted runs (one test file, one package) and run full suites once at the end.\n\
         - Before planning several heavy steps, check `breather jobs`; the breather skill explains the queue."
    );
}

#[test]
fn session_start_daemon_down() {
    let empty = tempfile::tempdir().unwrap();
    let (_p, cwd) = project();
    let out = run_json(
        Env::new(empty.path())
            .hook(
                "session-start",
                &fixture("session-start.json", &cwd).to_string(),
            )
            .0,
    );
    assert_eq!(
        out,
        json!({"hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": "breather machine: breatherd is not running, so heavy commands run without a slot."
        }})
    );
}

#[test]
fn record_writes_input_without_transcript_or_tool_input() {
    let empty = tempfile::tempdir().unwrap();
    let record = tempfile::tempdir().unwrap();
    let (_p, cwd) = project();
    let mut env = Env::new(empty.path());
    env.record = Some(record.path().to_path_buf());
    env.hook("pre-tool-use", &fixture("pre-light.json", &cwd).to_string());
    let files: Vec<PathBuf> = std::fs::read_dir(record.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    let name = files[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("pre-tool-use-") && name.ends_with(".json"),
        "{name}"
    );
    let mode = std::fs::metadata(&files[0]).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&files[0]).unwrap()).unwrap();
    assert!(saved.get("transcript_path").is_none());
    assert!(saved.get("tool_input").is_none());
    assert_eq!(saved["tool_name"], "Bash");
}

/// (fixture, `breather hook` argument): doc-shaped inputs, one per event and notification type.
const INBOX_FIXTURES: [(&str, &str); 13] = [
    ("inbox-session-start.json", "session-start"),
    ("inbox-permission-request.json", "permission-request"),
    ("inbox-notification-permission-prompt.json", "notification"),
    ("inbox-notification-idle-prompt.json", "notification"),
    ("inbox-notification-elicitation-dialog.json", "notification"),
    ("inbox-notification-auth-success.json", "notification"),
    ("inbox-user-prompt-submit.json", "user-prompt-submit"),
    ("inbox-pre-tool-use.json", "pre-tool-use"),
    ("inbox-pre-tool-use-subagent.json", "pre-tool-use"),
    ("inbox-post-tool-use.json", "post-tool-use"),
    ("inbox-post-tool-use-failure.json", "post-tool-use-failure"),
    ("inbox-stop.json", "stop"),
    ("inbox-session-end.json", "session-end"),
];
const NEW_EVENTS: [&str; 5] = [
    "permission-request",
    "notification",
    "user-prompt-submit",
    "stop",
    "session-end",
];

/// Exit 0, nothing on stdout or stderr: PermissionRequest output could read as a decision.
fn assert_silent(out: &Output, took: Duration, what: &str) {
    assert_eq!(out.status.code(), Some(0), "{what}: {out:?}");
    assert!(out.stdout.is_empty(), "{what}: {out:?}");
    assert!(out.stderr.is_empty(), "{what}: {out:?}");
    assert!(took < Duration::from_secs(1), "{what}: {took:?}");
}

#[test]
fn inbox_hooks_are_silent_and_fast_when_breatherd_is_down_or_stuck() {
    let (_p, cwd) = project();
    let inputs: Vec<(String, &str)> = INBOX_FIXTURES
        .iter()
        .filter(|(_, arg)| NEW_EVENTS.contains(arg))
        .map(|(name, arg)| (fixture(name, &cwd).to_string(), *arg))
        .collect();
    let empty = tempfile::tempdir().unwrap();
    let down = Env::new(empty.path());
    for (input, arg) in &inputs {
        let (out, took) = down.hook(arg, input);
        assert_silent(&out, took, &format!("down {arg}"));
    }
    let dir = tempfile::tempdir().unwrap();
    let silent = Silent::bind(dir.path());
    let stuck = Env::new(dir.path());
    for (input, arg) in &inputs {
        let (out, took) = stuck.hook(arg, input);
        assert_silent(&out, took, &format!("stuck {arg}"));
        assert!(
            matches!(silent.requests().as_slice(), [Request::InboxReport(_)]),
            "{arg}"
        );
    }
    for (input, arg) in [
        ("{", "stop"),
        ("[1]", "permission-request"),
        ("", "notification"),
    ] {
        let (out, took) = stuck.hook(arg, input);
        assert_silent(&out, took, &format!("malformed {arg}"));
    }
}

/// `PostToolUseFailure` -> `post_tool_use_failure`, as breather-proto names the event.
fn snake(name: &str) -> String {
    name.chars().fold(String::new(), |mut acc, c| {
        if c.is_uppercase() && !acc.is_empty() {
            acc.push('_');
        }
        acc.push(c.to_ascii_lowercase());
        acc
    })
}

fn shapes(d: &Daemon) -> Vec<Value> {
    std::fs::read_to_string(d.home().join("logs/inbox-shapes.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn inbox_hooks_report_to_breatherd() {
    let d = daemon(GREEN);
    let (_p, cwd) = project();
    let env = Env::new(d.home());
    assert_eq!(
        client::request(
            &d.sock(),
            &Request::InboxRecord {
                enabled: Some(true)
            }
        )
        .unwrap(),
        Response::InboxRecord { enabled: true }
    );
    for (i, (name, arg)) in INBOX_FIXTURES.iter().enumerate() {
        let input = fixture(name, &cwd);
        let (out, took) = env.hook(arg, &input.to_string());
        if NEW_EVENTS.contains(arg) {
            assert_silent(&out, took, name);
        } else {
            assert_eq!(out.status.code(), Some(0), "{name}");
        }
        let lines = shapes(&d);
        assert_eq!(lines.len(), i + 1, "{name}");
        let line = &lines[i];
        assert_eq!(
            line["event"],
            snake(input["hook_event_name"].as_str().unwrap()),
            "{name}"
        );
        let mut keys: Vec<String> = input.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(line["keys"], json!(keys), "{name}");
        assert_eq!(
            line["notification_type"], input["notification_type"],
            "{name}"
        );
        assert_eq!(line["tool_name"], input["tool_name"], "{name}");
        assert_eq!(
            line["subagent"],
            json!(input.get("agent_id").is_some()),
            "{name}"
        );
    }
    assert_eq!(reserved(&d), None, "no tool here is a heavy Bash call");
}

#[test]
fn non_bash_post_asks_no_notices() {
    let d = daemon(GREEN);
    let (_p, cwd) = project();
    d.push_notice(MAIN_SESSION, "for the next Bash call");
    let env = Env::new(d.home());
    for (name, event) in [
        ("inbox-post-tool-use.json", "post-tool-use"),
        ("inbox-post-tool-use-failure.json", "post-tool-use-failure"),
    ] {
        let input = fixture(name, &cwd).to_string();
        assert_eq!(run_json(env.hook(event, &input).0), Value::Null, "{name}");
    }
    let bash = fixture("post.json", &cwd).to_string();
    assert_eq!(
        context(&run_json(env.hook("post-tool-use", &bash).0)),
        "for the next Bash call"
    );
}
