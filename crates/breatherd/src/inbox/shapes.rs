//! The shape recorder: while on, one line per hook call with the input's field names, so a
//! changed Claude Code payload shows up without keeping any prompt, path or tool input.

use std::fs::{DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use breather_proto::inbox::InboxEvent;
use serde_json::json;

use crate::hub::now_ms;
use crate::store::Store;

pub const RECORD_SETTING: &str = "inbox_record";
pub const SHAPES_FILE: &str = "inbox-shapes.jsonl";
/// Past this size the recorder stops appending; it is a diagnostic, not a log to keep.
pub const SHAPES_CAP: u64 = 1 << 20;

/// Off when unset or unreadable.
pub fn recording(store: &Store) -> bool {
    matches!(store.setting(RECORD_SETTING), Ok(Some(v)) if v == "on")
}

pub fn set_recording(store: &Store, on: bool) -> anyhow::Result<()> {
    store.set_setting(RECORD_SETTING, if on { "on" } else { "off" })
}

/// Appends the call's shape to `<logs>/inbox-shapes.jsonl` while recording is on.
pub fn record_shape(on: bool, logs: &Path, ev: &InboxEvent) {
    if !on {
        return;
    }
    let line = json!({
        "ts_ms": now_ms(),
        "event": ev.event,
        "keys": ev.keys,
        "notification_type": ev.notification_type,
        "tool_name": ev.tool_name,
        "subagent": ev.agent_id.is_some(),
    });
    // A failed write only loses a diagnostic line; the hook's report still succeeds.
    let _ = append(logs, &format!("{line}\n"));
}

fn append(logs: &Path, line: &str) -> std::io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(logs)?;
    let path = logs.join(SHAPES_FILE);
    let len = std::fs::metadata(&path).map_or(0, |m| m.len());
    if len + line.len() as u64 > SHAPES_CAP {
        return Ok(());
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?
        .write_all(line.as_bytes())
}
