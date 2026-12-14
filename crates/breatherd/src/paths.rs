use std::path::PathBuf;

use anyhow::{Result, bail};

pub struct Paths {
    pub home: PathBuf,
    pub sock: PathBuf,
    pub db: PathBuf,
    pub heavy: PathBuf,
    pub sessions: PathBuf,
    /// Claude Desktop's session records, where inbox titles come from.
    pub desktop_sessions: PathBuf,
}

impl Paths {
    /// `BREATHER_HOME` overrides the daemon home (tests); otherwise `~/.breather`.
    pub fn from_env() -> Result<Self> {
        let Some(user_home) = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        else {
            bail!("HOME is unset or not absolute");
        };
        let home = std::env::var_os("BREATHER_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| user_home.join(".breather"));
        Ok(Self {
            sock: home.join("breatherd.sock"),
            db: home.join("breatherd.db"),
            sessions: std::env::var_os("BREATHER_CLAUDE_SESSIONS")
                .map(PathBuf::from)
                .unwrap_or_else(|| user_home.join(".claude/sessions")),
            desktop_sessions: std::env::var_os("BREATHER_DESKTOP_SESSIONS")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    user_home.join("Library/Application Support/Claude/claude-code-sessions")
                }),
            heavy: user_home.join(".config/breather/heavy.toml"),
            home,
        })
    }
}
