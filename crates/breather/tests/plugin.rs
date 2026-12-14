//! The plugin files Claude Code loads: hook wiring, manifests, the skill.

use std::fs;
use std::path::PathBuf;

use serde_json::Value;

fn plugin_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../claude-plugin")
}

fn json(path: &str) -> Value {
    let text = fs::read_to_string(plugin_dir().join(path)).expect("plugin file exists");
    serde_json::from_str(&text).expect("valid JSON")
}

/// (event, matcher, breather hook argument, timeout in seconds). No matcher: every tool reports to
/// the Inbox, and the Bash-only work filters by tool itself.
const WIRING: [(&str, Option<&str>, &str, u64); 9] = [
    ("SessionStart", None, "session-start", 5),
    ("PreToolUse", None, "pre-tool-use", 1260),
    ("PostToolUse", None, "post-tool-use", 5),
    ("PostToolUseFailure", None, "post-tool-use-failure", 5),
    ("PermissionRequest", None, "permission-request", 2),
    ("Notification", None, "notification", 2),
    ("UserPromptSubmit", None, "user-prompt-submit", 2),
    ("Stop", None, "stop", 2),
    ("SessionEnd", None, "session-end", 2),
];

#[test]
fn hooks_wire_exactly_the_events_breather_accepts() {
    let hooks = json("breather/hooks/hooks.json");
    let events = hooks["hooks"].as_object().expect("hooks object");
    assert_eq!(events.len(), WIRING.len(), "unexpected event in hooks.json");
    for (event, matcher, arg, timeout) in WIRING {
        let groups = events[event].as_array().expect("event has groups");
        assert_eq!(groups.len(), 1, "{event}");
        let group = &groups[0];
        match matcher {
            Some(m) => assert_eq!(group["matcher"], m, "{event}"),
            None => assert!(group.get("matcher").is_none(), "{event} takes no matcher"),
        }
        let commands = group["hooks"].as_array().expect("hooks list");
        assert_eq!(commands.len(), 1, "{event}");
        assert_eq!(commands[0]["type"], "command", "{event}");
        assert_eq!(
            commands[0]["command"],
            format!("\"$HOME/.breather/bin/breather\" hook {arg}"),
            "{event}"
        );
        assert_eq!(commands[0]["timeout"], timeout, "{event}");
        assert!(
            breather::hook::accepts(arg),
            "`breather hook {arg}` is not an event"
        );
    }
}

#[test]
fn pre_tool_use_timeout_exceeds_the_longest_wait() {
    let longest_secs = breather_rules::INTERACTIVE_MAX_WAIT_MS / 1000;
    let timeout = WIRING[1].3;
    assert!(
        timeout > longest_secs,
        "{timeout} s must exceed {longest_secs} s"
    );
}

#[test]
fn manifests_parse() {
    let marketplace = json(".claude-plugin/marketplace.json");
    assert_eq!(marketplace["name"], "breather-local");
    assert_eq!(marketplace["plugins"][0]["name"], "breather");
    assert_eq!(marketplace["plugins"][0]["source"], "./breather");
    let plugin = json("breather/.claude-plugin/plugin.json");
    assert_eq!(plugin["name"], "breather");
    assert_eq!(plugin["version"], "0.2.0");
}

#[test]
fn skill_frontmatter_and_length() {
    let text = fs::read_to_string(plugin_dir().join("breather/skills/breather/SKILL.md")).unwrap();
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("---"));
    let front: Vec<&str> = lines.by_ref().take_while(|l| *l != "---").collect();
    assert!(front.contains(&"name: breather"));
    assert!(front.iter().any(|l| l.starts_with("description: ")));
    assert!(lines.count() < 120, "skill body must stay under 120 lines");
    for stale in ["breather run", "run_in_background", "output file"] {
        assert!(!text.contains(stale), "stale guidance: {stale}");
    }
}
