use std::path::Path;

use breather_proto::RunContext;
use breather_rules::{HeavyRules, UNKNOWN_COST, classify_line, sh_quote, split_line};

use crate::queue::NewJob;
use crate::redact::redact_argv;
use crate::state::State;

pub const OTHER: &str = "other";
const SHELLS: [&str; 5] = ["sh", "bash", "zsh", "dash", "ksh"];

pub struct Classified {
    pub kind: String,
    pub release: bool,
    pub argv: Vec<String>,
    pub command: String,
}

pub fn command_text(argv: &[String]) -> String {
    redact_argv(argv).join(" ")
}

/// `[<shell>, "-c", line]` is classified by its line, any other argv by its quoted words.
pub fn classify(rules: &HeavyRules, argv: &[String], cwd: &str) -> Classified {
    let shell_line = match argv {
        [shell, flag, line]
            if flag == "-c" && SHELLS.contains(&shell.rsplit('/').next().unwrap_or("")) =>
        {
            Some(line.clone())
        }
        _ => None,
    };
    let line = shell_line.clone().unwrap_or_else(|| {
        argv.iter()
            .map(|a| sh_quote(a))
            .collect::<Vec<_>>()
            .join(" ")
    });
    match classify_line(rules, &line, Path::new(cwd)) {
        Some(m) => Classified {
            command: command_text(&m.argv),
            kind: m.kind,
            release: m.release,
            argv: m.argv,
        },
        None => {
            let words = shell_line
                .and_then(|l| split_line(&l).ok())
                .map(|cmds| cmds.concat())
                .unwrap_or_else(|| argv.to_vec());
            Classified {
                kind: OTHER.into(),
                release: false,
                command: command_text(&words),
                argv: argv.to_vec(),
            }
        }
    }
}

pub fn new_job(
    st: &State,
    rules: &HeavyRules,
    c: Classified,
    project: Option<String>,
    req: Placing,
) -> NewJob {
    let cost = if c.kind == OTHER {
        UNKNOWN_COST
    } else {
        st.cost_of(rules, &c.kind, project.as_deref())
    };
    NewJob {
        kind: c.kind,
        project,
        command: c.command,
        argv: c.argv,
        cwd: req.cwd,
        session: req.session,
        context: req.context,
        release: c.release,
        cost,
        max_wait_ms: req.max_wait_ms,
    }
}

/// What the caller adds to a classified command to make a queue job.
pub struct Placing {
    pub cwd: String,
    pub session: Option<String>,
    pub context: RunContext,
    pub max_wait_ms: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| (*p).to_owned()).collect()
    }

    #[test]
    fn shell_line_is_classified_by_its_line() {
        let rules = HeavyRules::builtin();
        let c = classify(&rules, &argv(&["/bin/zsh", "-c", "npx tsc --noEmit"]), "/");
        assert_eq!(c.kind, "typecheck");
        assert_eq!(c.argv, argv(&["tsc", "--noEmit"]));
    }

    #[test]
    fn plain_argv_is_quoted_then_classified() {
        let rules = HeavyRules::builtin();
        let c = classify(&rules, &argv(&["npx", "tsc", "--noEmit"]), "/");
        assert_eq!(c.kind, "typecheck");
    }

    #[test]
    fn no_match_is_other_with_a_redacted_command() {
        let rules = HeavyRules::builtin();
        let c = classify(
            &rules,
            &argv(&["/bin/sh", "-c", "curl --token s3cret x"]),
            "/",
        );
        assert_eq!(c.kind, OTHER);
        assert!(!c.command.contains("s3cret"), "{}", c.command);
        let st = State::new();
        let placing = Placing {
            cwd: "/".into(),
            session: None,
            context: RunContext::Terminal,
            max_wait_ms: None,
        };
        assert_eq!(new_job(&st, &rules, c, None, placing).cost, UNKNOWN_COST);
    }
}
