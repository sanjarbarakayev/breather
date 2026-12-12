use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use crate::HeavyRules;
use crate::launch::launched;
use crate::lexer::lex;
use crate::scripts::{PackageCache, find_script_in};
use crate::shell::{read_script, script_path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineError {
    /// The line ended inside a quote, substitution or subshell; holds the missing closer.
    Unclosed(char),
    /// Subshells or substitutions nest deeper than the lexer follows.
    TooDeep,
}

impl std::fmt::Display for LineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unclosed(c) => write!(f, "unclosed {c}"),
            Self::TooDeep => write!(f, "nested too deep"),
        }
    }
}

impl std::error::Error for LineError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineMatch {
    pub kind: String,
    pub release: bool,
    pub argv: Vec<String>,
}

/// The argv of each simple command, without leading assignments or wrappers (`env`, `time`...).
pub fn split_line(line: &str) -> Result<Vec<Vec<String>>, LineError> {
    Ok(lex(line)?
        .into_iter()
        .map(|argv| argv[skip_prefix(&argv)..].to_vec())
        .filter(|argv| !argv.is_empty())
        .collect())
}

const SCRIPT_DEPTH: u32 = 3;
/// Launcher hops (`npx`, `pnpm exec`...) followed per command; each one copies the argv.
const MAX_HOPS: u32 = 8;
/// Script files read plus package scripts expanded per line; past it nothing more is
/// followed, so a script graph that fans out cannot stall the hook.
const MAX_EXPANSIONS: usize = 16;

/// The first heavy command a line runs, following `cd`, package scripts and shell scripts;
/// inside a script the heaviest command by cost decides. Fails open.
pub fn classify_line(rules: &HeavyRules, line: &str, cwd: &Path) -> Option<LineMatch> {
    let mut walk = Walk {
        rules,
        seen: HashSet::new(),
        spent: 0,
        packages: PackageCache::new(),
        memo: HashMap::new(),
    };
    walk.commands(&split_line(line).ok()?, cwd, SCRIPT_DEPTH, Pick::First)
}

/// True when every command of the line (besides `cd`) already goes through `breather run`.
pub fn is_wrapped(line: &str) -> bool {
    let Ok(commands) = split_line(line) else {
        return false;
    };
    let mut rest = commands.iter().filter(|argv| argv[0] != "cd").peekable();
    rest.peek().is_some()
        && rest.all(|argv| {
            argv[0].rsplit('/').next() == Some("breather")
                && argv.get(1).is_some_and(|a| a == "run")
        })
}

/// The directories a line's shell is in while it runs: `cwd`, then each `cd` target in order.
pub fn line_dirs(line: &str, cwd: &Path) -> Vec<PathBuf> {
    let commands = split_line(line).unwrap_or_default();
    let mut dirs = vec![cwd.to_path_buf()];
    for argv in commands.iter().filter(|argv| argv[0] == "cd") {
        let next = change_dir(dirs.last().map_or(cwd, PathBuf::as_path), argv);
        if !dirs.contains(&next) {
            dirs.push(next);
        }
    }
    dirs
}

/// Which heavy command speaks for a list: the line's first, or a script's costliest.
#[derive(Clone, Copy)]
enum Pick {
    First,
    Heaviest,
}

struct Walk<'r> {
    rules: &'r HeavyRules,
    /// Script files already read for this line; a loop or a repeat is not read again.
    seen: HashSet<PathBuf>,
    /// Script files read and package scripts expanded so far, against `MAX_EXPANSIONS`.
    spent: usize,
    packages: PackageCache,
    /// Package script results by (package dir, name, depth left); `None` while in progress.
    memo: HashMap<(PathBuf, String, u32), Option<LineMatch>>,
}

impl Walk<'_> {
    fn commands(
        &mut self,
        commands: &[Vec<String>],
        cwd: &Path,
        depth: u32,
        pick: Pick,
    ) -> Option<LineMatch> {
        let mut dir = cwd.to_path_buf();
        let mut found: Option<LineMatch> = None;
        for argv in commands {
            if argv[0] == "cd" {
                dir = change_dir(&dir, argv);
                continue;
            }
            if let Some(m) = self.command(argv, &dir, depth, MAX_HOPS) {
                let release = m.release || found.as_ref().is_some_and(|f| f.release);
                let keep = match (found, pick) {
                    (Some(f), Pick::First) => f,
                    (Some(f), Pick::Heaviest) if self.cost(&f) >= self.cost(&m) => f,
                    _ => m,
                };
                found = Some(LineMatch { release, ..keep });
            }
        }
        found
    }

    fn cost(&self, m: &LineMatch) -> u64 {
        self.rules.default_cost(&m.kind)
    }

    fn command(&mut self, argv: &[String], dir: &Path, depth: u32, hops: u32) -> Option<LineMatch> {
        if let Some(kind) = self.rules.classify(argv, false) {
            return Some(LineMatch {
                kind: kind.to_string(),
                release: kind == "release",
                argv: argv.to_vec(),
            });
        }
        if let Some(found) = find_script_in(dir, argv, &mut self.packages) {
            let key = (found.package, found.name, depth);
            if let Some(done) = self.memo.get(&key) {
                return done.clone();
            }
            if self.spent >= MAX_EXPANSIONS {
                return None;
            }
            self.spent += 1;
            self.memo.insert(key.clone(), None);
            let result = self.script(&found.body, &key.0, depth);
            self.memo.insert(key, result.clone());
            return result;
        }
        // A launcher by path (`/opt/homebrew/bin/pnpm exec`) is followed, not read as a script.
        if let Some(hops) = hops.checked_sub(1)
            && let Some((dir, tool)) = launched(dir, argv)
        {
            return self.command(&tool, &dir, depth, hops);
        }
        let (path, needs_shebang) = script_path(dir, argv)?;
        if self.spent >= MAX_EXPANSIONS || !self.seen.insert(path.clone()) {
            return None;
        }
        self.spent += 1;
        // A script file runs in the caller's directory, unlike a package script.
        self.script(&read_script(&path, needs_shebang)?, dir, depth)
    }

    fn script(&mut self, body: &str, dir: &Path, depth: u32) -> Option<LineMatch> {
        let depth = depth.checked_sub(1)?;
        self.commands(&split_line(body).ok()?, dir, depth, Pick::Heaviest)
    }
}

/// Lexical: `..` drops the last component, so the package search walks the right parents.
/// Variables (`cd "$DIR"`) are not expanded; the lookup then fails open.
fn change_dir(dir: &Path, argv: &[String]) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let target = argv[1..]
        .iter()
        .find(|a| !a.starts_with('-') || a.as_str() == "-");
    let joined = match target.map(String::as_str) {
        None | Some("~") => home,
        Some("-") => None,
        Some(t) => match t.strip_prefix("~/") {
            Some(rest) => home.map(|h| h.join(rest)),
            None => Some(dir.join(t)),
        },
    };
    let Some(joined) = joined else {
        return dir.to_path_buf();
    };
    joined.components().fold(PathBuf::new(), |mut path, part| {
        match part {
            Component::ParentDir => {
                path.pop();
            }
            Component::CurDir => {}
            part => path.push(part),
        }
        path
    })
}

/// How many leading words are assignments or wrapper commands with their own options.
fn skip_prefix(argv: &[String]) -> usize {
    let mut at = 0;
    loop {
        let rest = &argv[at..];
        let skip = match rest.first().map(String::as_str) {
            Some(w) if is_assignment(w) => 1,
            Some("if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!") => 1,
            Some("timeout" | "gtimeout") => {
                2 + options(&rest[1..], &["-s", "--signal", "-k", "--kill-after"], false)
            }
            Some("env") => 1 + options(&rest[1..], &["-u", "-C", "-S"], true),
            Some("time") => 1 + options(&rest[1..], &[], false),
            Some("nohup") => 1,
            Some("command") => 1 + usize::from(rest.get(1).is_some_and(|a| a == "-p")),
            Some("exec") => 1 + options(&rest[1..], &["-a"], false),
            Some("nice") => 1 + options(&rest[1..], &["-n"], false),
            Some("caffeinate") => 1 + options(&rest[1..], &["-t", "-w"], false),
            _ => return at.min(argv.len()),
        };
        at = (at + skip).min(argv.len());
    }
}

/// Leading options of a wrapper; `valued` flags take the next word. `env` also takes assignments.
pub(crate) fn options(args: &[String], valued: &[&str], assignments: bool) -> usize {
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        if arg == "--" {
            return at + 1;
        }
        if !(arg.starts_with('-') || (assignments && is_assignment(arg))) {
            break;
        }
        at += if valued.contains(&arg.as_str()) { 2 } else { 1 };
    }
    at.min(args.len())
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(commands: &[&[&str]]) -> Vec<Vec<String>> {
        commands
            .iter()
            .map(|c| c.iter().map(|s| s.to_string()).collect())
            .collect()
    }

    fn kind_in(line: &str, cwd: &Path) -> Option<String> {
        classify_line(&HeavyRules::builtin(), line, cwd).map(|m| m.kind)
    }

    fn kind(line: &str) -> Option<String> {
        kind_in(line, Path::new("/nonexistent"))
    }

    #[test]
    fn split_compound() {
        assert_eq!(
            split_line("cd web && pnpm build").unwrap(),
            words(&[&["cd", "web"], &["pnpm", "build"]])
        );
        assert_eq!(
            split_line("a || b; c | d & e\nf").unwrap(),
            words(&[&["a"], &["b"], &["c"], &["d"], &["e"], &["f"]])
        );
        assert_eq!(
            split_line("{ a; } 2>&1 | tail -n 5").unwrap(),
            words(&[&["a"], &["2>&1"], &["tail", "-n", "5"]])
        );
    }

    #[test]
    fn quotes_kept() {
        assert_eq!(
            split_line(r#"echo "pnpm gate"; ls"#).unwrap(),
            words(&[&["echo", "pnpm gate"], &["ls"]])
        );
        assert_eq!(kind(r#"echo "pnpm gate"; ls"#), None);
        assert_eq!(kind(r#"git commit -m "pnpm build""#), None);
        assert_eq!(
            split_line(r#"a 'b c' "d \"e\" \$f" g\ h ''"#).unwrap(),
            words(&[&["a", "b c", "d \"e\" $f", "g h", ""]])
        );
    }

    #[test]
    fn env_prefix_and_wrappers() {
        assert_eq!(
            kind("NODE_OPTIONS=--max-old-space-size=8192 time pnpm gate").as_deref(),
            Some("gate")
        );
        assert_eq!(
            kind("env CI=1 nice -n 10 pnpm build").as_deref(),
            Some("build")
        );
        assert_eq!(
            split_line("A=1 B=2 nohup command exec caffeinate -dims -t 60 next build").unwrap(),
            words(&[&["next", "build"]])
        );
        assert_eq!(split_line("A=1").unwrap(), words(&[]));
    }

    #[test]
    fn subshell_and_substitution() {
        assert_eq!(kind("(cd x && pnpm build)").as_deref(), Some("build"));
        assert_eq!(kind("echo $(tsc -p .)").as_deref(), Some("typecheck"));
        assert_eq!(kind("echo `tsc -p .`").as_deref(), Some("typecheck"));
        assert_eq!(kind(r#"echo "$(tsc -p .)""#).as_deref(), Some("typecheck"));
        assert_eq!(
            split_line("echo $(a $(b)) c").unwrap(),
            words(&[&["echo", "", "c"], &["a", ""], &["b"]])
        );
    }

    #[test]
    fn heredoc_body_is_not_commands() {
        let line = "git commit -m \"$(cat <<'EOF'\nfix: run pnpm build\n\nEOF\n)\" && ls";
        assert_eq!(
            split_line(line).unwrap(),
            words(&[&["git", "commit", "-m", ""], &["cat"], &["ls"]])
        );
        assert_eq!(kind(line), None);
        assert_eq!(
            kind("cat <<-EOF\n\tpnpm build\n\tEOF\npnpm gate").as_deref(),
            Some("gate")
        );
        assert_eq!(kind("cat <<< 'pnpm build'"), None);
    }

    #[test]
    fn comments_are_skipped() {
        assert_eq!(kind("ls # pnpm build"), None);
        assert_eq!(split_line("echo a#b").unwrap(), words(&[&["echo", "a#b"]]));
    }

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("package.json"),
            r#"{"scripts":{"test:run":"vitest run","typecheck":"tsc --noEmit","dev":"next dev","a":"pnpm a","ship":"pnpm gate && pnpm release"}}"#,
        )
        .unwrap();
        dir
    }

    #[test]
    fn pnpm_script_resolved() {
        let dir = project();
        let at = |line: &str| kind_in(line, dir.path());
        assert_eq!(at("pnpm test:run").as_deref(), Some("test"));
        assert_eq!(at("pnpm typecheck").as_deref(), Some("typecheck"));
        assert_eq!(at("pnpm dev"), None);
        assert_eq!(at("pnpm install"), None);
        assert_eq!(at("pnpm a"), None);
        assert_eq!(
            classify_line(&HeavyRules::builtin(), "pnpm test:run", dir.path())
                .unwrap()
                .argv,
            vec!["vitest", "run"]
        );

        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(
            sub.join("package.json"),
            r#"{"scripts":{"test:run":"playwright test"}}"#,
        )
        .unwrap();
        assert_eq!(at("cd sub && pnpm test:run").as_deref(), Some("e2e"));
        assert_eq!(at("pnpm test:run").as_deref(), Some("test"));
        let abs = format!("cd {} && pnpm test:run", sub.display());
        assert_eq!(kind(&abs).as_deref(), Some("e2e"));
    }

    #[test]
    fn release_flag() {
        let m = classify_line(
            &HeavyRules::builtin(),
            "pnpm release abc123",
            Path::new("/nonexistent"),
        )
        .unwrap();
        assert_eq!(m.kind, "release");
        assert!(m.release);
        assert_eq!(m.argv, vec!["pnpm", "release", "abc123"]);

        let dir = project();
        let m = classify_line(&HeavyRules::builtin(), "pnpm ship", dir.path()).unwrap();
        assert_eq!(m.kind, "gate");
        assert!(m.release);

        let m = classify_line(&HeavyRules::builtin(), "pnpm gate", dir.path()).unwrap();
        assert!(!m.release);
    }

    #[test]
    fn unclosed_quote_fails_open() {
        assert_eq!(split_line("echo 'x"), Err(LineError::Unclosed('\'')));
        assert_eq!(split_line("echo \"x"), Err(LineError::Unclosed('"')));
        assert_eq!(split_line("echo $(x"), Err(LineError::Unclosed(')')));
        assert_eq!(kind("pnpm build 'x"), None);
    }

    #[test]
    fn is_wrapped_detects_breather_run() {
        assert!(is_wrapped("breather run -- x"));
        assert!(is_wrapped(
            "'/Users/x/.breather/bin/breather' run --session s -- /bin/zsh -c 'x'"
        ));
        assert!(!is_wrapped("echo breather run"));
        assert!(!is_wrapped("breather status"));
        assert!(!is_wrapped("echo 'x"));
        assert!(is_wrapped("cd web && breather run -- pnpm build"));
        assert!(!is_wrapped("breather run -- x && pnpm build"));
        assert!(!is_wrapped("pnpm test; breather run -- x"));
        assert!(!is_wrapped("cd web"));
    }

    #[test]
    fn line_dirs_follow_cd() {
        let dirs = line_dirs(
            "cd web && pnpm build; cd ../api && pnpm test",
            Path::new("/r"),
        );
        assert_eq!(
            dirs,
            [Path::new("/r"), Path::new("/r/web"), Path::new("/r/api")]
        );
        assert_eq!(
            line_dirs("pnpm build 'x", Path::new("/r")),
            [Path::new("/r")]
        );
    }

    #[test]
    fn deep_nesting_fails_open() {
        for line in [
            "(".repeat(100_000),
            "$(".repeat(100_000),
            "\"$(".repeat(100_000),
        ] {
            assert_eq!(split_line(&line), Err(LineError::TooDeep));
            assert_eq!(kind(&line), None);
        }
        let ok = format!("{}pnpm build{}", "(".repeat(60), ")".repeat(60));
        assert_eq!(kind(&ok).as_deref(), Some("build"));
    }

    #[test]
    fn reserved_words_are_skipped() {
        assert_eq!(
            kind("for d in a b; do pnpm build; done").as_deref(),
            Some("build")
        );
        assert_eq!(
            kind("if pnpm build; then echo ok; fi").as_deref(),
            Some("build")
        );
        assert_eq!(
            kind("if true; then pnpm build; fi").as_deref(),
            Some("build")
        );
        assert_eq!(
            kind("if false; then :; else pnpm build; fi").as_deref(),
            Some("build")
        );
        assert_eq!(
            kind("if false; then :; elif pnpm build; then :; fi").as_deref(),
            Some("build")
        );
        assert_eq!(
            kind("while pnpm build; do sleep 1; done").as_deref(),
            Some("build")
        );
        assert_eq!(
            kind("until pnpm build; do sleep 1; done").as_deref(),
            Some("build")
        );
        assert_eq!(
            kind_in("! pnpm typecheck", project().path()).as_deref(),
            Some("typecheck")
        );
        assert_eq!(kind("! tsc --noEmit").as_deref(), Some("typecheck"));
        assert_eq!(kind("while true; do ls; done"), None);
    }

    #[test]
    fn timeout_prefix() {
        assert_eq!(kind("timeout 600 pnpm build").as_deref(), Some("build"));
        assert_eq!(
            kind("timeout -s KILL -k 5 10m tsc").as_deref(),
            Some("typecheck")
        );
        assert_eq!(
            kind("nice timeout 60 npx tsc").as_deref(),
            Some("typecheck")
        );
    }

    #[test]
    fn launcher_forms() {
        let dir = project();
        let at = |line: &str| kind_in(line, dir.path());
        assert_eq!(at("pnpm exec tsc --noEmit").as_deref(), Some("typecheck"));
        assert_eq!(at("pnpm exec -- vitest run").as_deref(), Some("test"));
        assert_eq!(at("pnpm tsc --noEmit").as_deref(), Some("typecheck"));
        assert_eq!(at("pnpm vitest run").as_deref(), Some("test"));
        assert_eq!(at("npx tsc").as_deref(), Some("typecheck"));
        assert_eq!(at("npx -y vitest run").as_deref(), Some("test"));
        assert_eq!(
            at("npx --package typescript tsc").as_deref(),
            Some("typecheck")
        );
        assert_eq!(at("pnpm install"), None);
        assert_eq!(at("pnpm add x"), None);
        assert_eq!(at("pnpm add vitest"), None);
        assert_eq!(at("pnpm dev"), None);
        assert_eq!(at("pnpm lint"), None);
        assert_eq!(at("npx eslint ."), None);
        assert_eq!(
            classify_line(&HeavyRules::builtin(), "pnpm vitest run", dir.path())
                .unwrap()
                .argv,
            vec!["vitest", "run"]
        );
    }

    #[test]
    fn pnpm_dir_and_filter() {
        let dir = project();
        std::fs::write(
            dir.path().join("pnpm-workspace.yaml"),
            "packages: [apps/*]\n",
        )
        .unwrap();
        let web = dir.path().join("apps/web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(
            web.join("package.json"),
            r#"{"name":"@acme/web","scripts":{"check":"vue-tsc --noEmit","dev":"vite"}}"#,
        )
        .unwrap();
        let at = |line: &str| kind_in(line, dir.path());
        assert_eq!(at("pnpm -C apps/web check").as_deref(), Some("typecheck"));
        assert_eq!(
            at("pnpm --dir apps/web run check").as_deref(),
            Some("typecheck")
        );
        assert_eq!(
            at("pnpm --filter ./apps/web check").as_deref(),
            Some("typecheck")
        );
        assert_eq!(
            at("pnpm --filter @acme/web check").as_deref(),
            Some("typecheck")
        );
        assert_eq!(
            at("pnpm -F @acme/web exec tsc").as_deref(),
            Some("typecheck")
        );
        assert_eq!(
            at("pnpm --filter=@acme/web check").as_deref(),
            Some("typecheck")
        );
        assert_eq!(at("pnpm -C apps/web dev"), None);
        assert_eq!(at("pnpm --filter @acme/web install"), None);
        assert_eq!(at("pnpm --filter nope check"), None);
        assert_eq!(
            kind_in("pnpm --filter @acme/web check", &web.join("src")).as_deref(),
            Some("typecheck")
        );
    }

    #[test]
    fn launcher_hops_are_bounded() {
        assert_eq!(kind("npx npx pnpm exec tsc").as_deref(), Some("typecheck"));
        assert_eq!(
            kind(&format!("{}tsc", "npx ".repeat(8))).as_deref(),
            Some("typecheck")
        );
        assert_eq!(kind(&format!("{}tsc", "npx ".repeat(9))), None);
        let started = std::time::Instant::now();
        for word in ["npx ", "pnpm ", "pnpm exec "] {
            assert_eq!(
                kind(&format!("{}tsc", word.repeat(100_000))),
                None,
                "{word}"
            );
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn arithmetic_is_not_a_heredoc() {
        assert_eq!(kind("x=$((1<<2))\npnpm build").as_deref(), Some("build"));
        assert_eq!(
            kind("echo \"$((1 << (2 + 1)))\" && pnpm gate").as_deref(),
            Some("gate")
        );
        assert_eq!(
            split_line("echo $((1<<2)) a").unwrap(),
            words(&[&["echo", "$((1<<2))", "a"]])
        );
        assert_eq!(split_line("echo $((1"), Err(LineError::Unclosed(')')));
    }

    fn write_scripts(dir: &Path, scripts: &[(String, String)]) {
        let body: Vec<String> = scripts
            .iter()
            .map(|(name, cmd)| format!("{name:?}:{cmd:?}"))
            .collect();
        std::fs::write(
            dir.join("package.json"),
            format!(r#"{{"scripts":{{{}}}}}"#, body.join(",")),
        )
        .unwrap();
    }

    /// Classifies off-thread so a regression fails by timeout instead of hanging the suite.
    fn kind_guarded(dir: &Path, line: &str) -> (Option<String>, std::time::Duration) {
        let (dir, line) = (dir.to_path_buf(), line.to_string());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let found = kind_in(&line, &dir);
            let _ = tx.send((found, started.elapsed()));
        });
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("classification did not terminate")
    }

    #[test]
    fn script_fan_out_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let scripts: Vec<(String, String)> = (0..20)
            .map(|i| {
                let calls: Vec<String> = (1..=3).map(|n| format!("pnpm s{}", i + n)).collect();
                (format!("s{i}"), calls.join(" && "))
            })
            .collect();
        write_scripts(dir.path(), &scripts);
        let (found, took) = kind_guarded(dir.path(), "pnpm s0");
        assert_eq!(found, None);
        assert!(took < std::time::Duration::from_millis(100), "{took:?}");
    }

    #[test]
    fn expansions_share_one_budget() {
        let dir = tempfile::tempdir().unwrap();
        let mut scripts: Vec<(String, String)> = (0..20)
            .map(|i| (format!("w{i}"), "echo".to_string()))
            .collect();
        scripts[19].1 = "tsc --noEmit".to_string();
        scripts[3].1 = "tsc --noEmit".to_string();
        let calls: Vec<String> = (0..20).map(|i| format!("pnpm w{i}")).collect();
        scripts.push(("top".to_string(), calls.join(" && ")));
        write_scripts(dir.path(), &scripts);
        assert_eq!(
            kind_guarded(dir.path(), "pnpm top").0.as_deref(),
            Some("typecheck")
        );

        scripts[3].1 = "echo".to_string();
        write_scripts(dir.path(), &scripts);
        assert_eq!(kind_guarded(dir.path(), "pnpm top").0, None);
    }

    #[test]
    fn a_repeated_script_is_expanded_once() {
        let dir = tempfile::tempdir().unwrap();
        let repeats = vec!["pnpm x"; 30].join(" && ");
        write_scripts(
            dir.path(),
            &[
                ("top".to_string(), format!("{repeats} && pnpm y")),
                ("x".to_string(), "echo".to_string()),
                ("y".to_string(), "tsc --noEmit".to_string()),
            ],
        );
        assert_eq!(
            kind_guarded(dir.path(), "pnpm top").0.as_deref(),
            Some("typecheck")
        );
    }
}
