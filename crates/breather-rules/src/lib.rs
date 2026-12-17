mod approval;
mod heavy;
mod launch;
mod lexer;
mod line;
mod quote;
mod scripts;
mod sessions;
mod shell;

pub use approval::{approves_deletion, approves_deletion_in_code};
pub use heavy::{HeavyRules, UNKNOWN_COST};
pub use line::{LineError, LineMatch, classify_line, is_wrapped, line_dirs, split_line};
pub use quote::sh_quote;
pub use scripts::script_body;
pub use sessions::{LiveSession, live_sessions};

/// How long a foreground `breather run` (subagent, headless) waits for a slot before starting anyway.
pub const FOREGROUND_MAX_WAIT_MS: u64 = 480_000;
/// How long a backgrounded `breather run` from an interactive session waits before starting anyway.
pub const INTERACTIVE_MAX_WAIT_MS: u64 = 1_200_000;

/// The file's text, or `None` when it is unreadable or longer than `max` bytes.
fn read_capped(path: &std::path::Path, max: u64) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(max + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= max).then_some(text)
}
