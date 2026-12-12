use std::path::Path;

use serde::Deserialize;

const MAX_FILE: u64 = 64 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    pid: i32,
    session_id: String,
    entrypoint: Option<String>,
}

/// A running Claude Code session, as it registers itself in `~/.claude/sessions/<pid>.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveSession {
    pub pid: i32,
    pub session_id: String,
    pub entrypoint: Option<String>,
}

/// Every readable session file in `dir`, ordered by pid; oversized or unparseable files are skipped.
pub fn live_sessions(dir: &Path) -> Vec<LiveSession> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut sessions: Vec<LiveSession> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter_map(|path| read(&path))
        .collect();
    sessions.sort_by_key(|s| s.pid);
    sessions
}

fn read(path: &Path) -> Option<LiveSession> {
    let file: File = serde_json::from_str(&crate::read_capped(path, MAX_FILE)?).ok()?;
    Some(LiveSession {
        pid: file.pid,
        session_id: file.session_id,
        entrypoint: file.entrypoint,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_sessions_skips_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("4242.json"),
            r#"{"pid":4242,"sessionId":"abc","cwd":"/x","entrypoint":"cli"}"#,
        )
        .unwrap();
        std::fs::write(dir.path().join("1.json"), "{not json").unwrap();
        let big = format!(
            r#"{{"pid":7,"sessionId":"big","pad":"{}"}}"#,
            "x".repeat(70 * 1024)
        );
        std::fs::write(dir.path().join("7.json"), big).unwrap();
        std::fs::write(dir.path().join("notes.txt"), r#"{"pid":1,"sessionId":"t"}"#).unwrap();

        assert_eq!(
            live_sessions(dir.path()),
            vec![LiveSession {
                pid: 4242,
                session_id: "abc".to_string(),
                entrypoint: Some("cli".to_string()),
            }]
        );
    }

    #[test]
    fn missing_dir_is_empty() {
        assert!(live_sessions(Path::new("/nonexistent/sessions")).is_empty());
    }
}
