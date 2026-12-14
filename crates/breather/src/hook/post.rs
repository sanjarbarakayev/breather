//! PostToolUse and PostToolUseFailure: hand the session the notices breatherd kept for it (frozen,
//! flagged, finished) and end the call's reservation if no job took it.

use serde_json::{Map, Value};

use super::{Env, Event, output};

pub(super) fn post(event: Event, input: &Value, env: &Env) -> Option<Value> {
    // Only Bash calls hold reservations; other tools leave the notices for the next Bash call.
    if input.get("tool_name").and_then(Value::as_str) != Some("Bash") {
        return None;
    }
    let tool_use_id = input
        .get("tool_use_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(String::from);
    output(event, Map::new(), &env.notices(input, tool_use_id))
}
