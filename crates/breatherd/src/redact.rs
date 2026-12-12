const SENSITIVE: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "key",
    "auth",
    "credential",
];
const MASK: &str = "***";

fn is_sensitive(name: &str) -> bool {
    let name = name.trim_start_matches('-').to_ascii_lowercase();
    !name.is_empty() && SENSITIVE.iter().any(|word| name.contains(word))
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// `NAME=value` with a sensitive name keeps the name; nested `--arg=NAME=value` too.
fn redact_assignment(arg: &str) -> String {
    match arg.split_once('=') {
        Some((name, _)) if is_name(name) && is_sensitive(name) => format!("{name}={MASK}"),
        Some((name, value)) if is_name(name) => format!("{name}={}", redact_assignment(value)),
        _ => arg.to_string(),
    }
}

/// `scheme://user:pass@host` -> `scheme://***@host`, for every URL in the argument.
fn redact_userinfo(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len());
    let mut rest = arg;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let authority_end = tail.find(['/', '?', '#', ' ']).unwrap_or(tail.len());
        match tail[..authority_end].rfind('@') {
            Some(user_end) => {
                out.push_str(MASK);
                rest = &tail[user_end..];
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

/// Masks likely secrets so argv can be stored and served.
pub fn redact_argv(argv: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(argv.len());
    let mut mask_next = false;
    for arg in argv {
        if mask_next && !arg.starts_with('-') {
            out.push(MASK.to_string());
            mask_next = false;
            continue;
        }
        mask_next = arg.starts_with('-') && !arg.contains('=') && is_sensitive(arg);
        out.push(redact_userinfo(&redact_assignment(arg)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redact(items: &[&str]) -> Vec<String> {
        redact_argv(&items.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn flag_with_equals() {
        assert_eq!(
            redact(&["cargo", "publish", "--token=abc"]),
            ["cargo", "publish", "--token=***"]
        );
    }

    #[test]
    fn flag_with_separate_value() {
        assert_eq!(
            redact(&["mysql", "--password", "hunter2", "db"]),
            ["mysql", "--password", "***", "db"]
        );
        assert_eq!(
            redact(&["x", "--auth-token", "--verbose"]),
            ["x", "--auth-token", "--verbose"]
        );
    }

    #[test]
    fn env_style_assignments() {
        assert_eq!(
            redact(&["docker", "build", "--build-arg", "NPM_TOKEN=ghp_x", "."]),
            ["docker", "build", "--build-arg", "NPM_TOKEN=***", "."]
        );
        assert_eq!(redact(&["API_KEY=x", "node"]), ["API_KEY=***", "node"]);
        assert_eq!(
            redact(&["--build-arg=GH_SECRET=y"]),
            ["--build-arg=GH_SECRET=***"]
        );
        assert_eq!(
            redact(&["DB_Passwd=1", "MY_CREDENTIALS=2", "BASIC_AUTH=3"]),
            ["DB_Passwd=***", "MY_CREDENTIALS=***", "BASIC_AUTH=***"]
        );
    }

    #[test]
    fn url_userinfo() {
        assert_eq!(
            redact(&["git", "clone", "https://user:pass@github.com/a/b.git"]),
            ["git", "clone", "https://***@github.com/a/b.git"]
        );
        assert_eq!(
            redact(&["--registry=https://tok@npm.pkg.github.com/"]),
            ["--registry=https://***@npm.pkg.github.com/"]
        );
    }

    #[test]
    fn ordinary_arguments_untouched() {
        let argv = [
            "node",
            "/x/node_modules/vitest/vitest.mjs",
            "run",
            "--reporter=dot",
            "https://example.com/a@b",
            "a=b",
        ];
        assert_eq!(redact(&argv), argv);
    }
}
