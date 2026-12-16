use std::path::Path;
use std::sync::OnceLock;

use serde::Deserialize;

#[derive(Deserialize)]
struct Rule {
    kind: String,
    tokens: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    once: Vec<String>,
    default_cost_mb: Option<u64>,
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    rule: Vec<Rule>,
}

// argv[1] is the program only when argv[0] runs a script (pnpm shims exec `node <pkg>/cli.js`).
const INTERPRETERS: &[&str] = &["node", "bun", "deno", "sh", "bash", "zsh"];
const SCRIPT_EXTENSIONS: &[&str] = &[".js", ".mjs", ".cjs"];

fn basename(arg: &str) -> &str {
    arg.rsplit('/').next().unwrap_or(arg)
}

fn stem(arg: &str) -> &str {
    let base = basename(arg);
    SCRIPT_EXTENSIONS
        .iter()
        .find_map(|ext| base.strip_suffix(ext))
        .unwrap_or(base)
}

/// The innermost package a path lies in, as (scope, name): `@playwright/test` -> (playwright, test).
fn package(arg: &str) -> Option<(Option<&str>, &str)> {
    let (_, rest) = arg.rsplit_once("/node_modules/")?;
    let mut parts = rest.split('/');
    let first = parts.next()?;
    match first.strip_prefix('@') {
        Some(scope) => Some((Some(scope), parts.next()?)),
        None => Some((None, first)),
    }
}

fn names_program(arg: &str, token: &str) -> bool {
    stem(arg) == token
        || package(arg).is_some_and(|(scope, name)| name == token || scope == Some(token))
}

const VALUE_FLAGS: &[&str] = &["-r", "--require", "--import", "--loader"];
const NO_SCRIPT_FLAGS: &[&str] = &["-e", "--eval", "-p", "--print"];

/// Index of the script an interpreter runs: the first argument that is not a flag or a flag's value.
fn script_position(argv: &[String]) -> Option<usize> {
    let mut at = 1;
    while let Some(arg) = argv.get(at) {
        if NO_SCRIPT_FLAGS.contains(&arg.as_str()) {
            return None;
        }
        if !arg.starts_with('-') {
            return Some(at);
        }
        at += if VALUE_FLAGS.contains(&arg.as_str()) {
            2
        } else {
            1
        };
    }
    None
}

/// Indexes of argv that can name the running program.
fn program_positions(argv: &[String]) -> impl Iterator<Item = usize> {
    let script = argv
        .first()
        .filter(|a| INTERPRETERS.contains(&stem(a)))
        .and_then(|_| script_position(argv));
    std::iter::once(0)
        .filter(|_| !argv.is_empty())
        .chain(script)
}

/// Cost of a kind no rule prices, in bytes.
pub const UNKNOWN_COST: u64 = 1 << 30;

pub struct HeavyRules {
    rules: Vec<Rule>,
}

impl HeavyRules {
    pub fn parse(toml: &str) -> anyhow::Result<Self> {
        let file: File = toml::from_str(toml)?;
        Ok(Self { rules: file.rule })
    }

    pub fn builtin() -> Self {
        Self::parse(include_str!("heavy_default.toml")).expect("built-in heavy rules are valid")
    }

    pub fn load(path: &Path) -> Self {
        let mut log = Vec::new();
        let rules = Self::load_with_log(path, &mut log);
        for line in &log {
            eprintln!("{line}");
        }
        rules
    }

    /// A missing file is the normal case and stays silent; an unreadable or invalid one is logged.
    pub fn load_with_log(path: &Path, log: &mut Vec<String>) -> Self {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Self::builtin(),
            Err(err) => return Self::fallback(path, &err, log),
        };
        Self::parse(&text).unwrap_or_else(|err| Self::fallback(path, &err, log))
    }

    fn fallback(path: &Path, err: &dyn std::fmt::Display, log: &mut Vec<String>) -> Self {
        log.push(format!(
            "breatherd: heavy rules {} unusable ({err}); using built-ins",
            path.display()
        ));
        Self::builtin()
    }

    /// Expected peak footprint of a kind in bytes, before any runs of it are measured.
    /// A user rule file that prices nothing for a kind falls back to the built-in price.
    pub fn default_cost(&self, kind: &str) -> u64 {
        static BUILTIN: OnceLock<HeavyRules> = OnceLock::new();
        self.cost_mb(kind)
            .or_else(|| BUILTIN.get_or_init(Self::builtin).cost_mb(kind))
            .map_or(UNKNOWN_COST, |mb| mb.saturating_mul(1 << 20))
    }

    fn cost_mb(&self, kind: &str) -> Option<u64> {
        self.rules
            .iter()
            .filter(|rule| rule.kind == kind)
            .find_map(|rule| rule.default_cost_mb)
    }

    /// A rule matches when its first token names the program and the rest follow it verbatim.
    /// `exclude` tokens after the program veto it; `once` tokens are required when the process
    /// has a controlling terminal, where the tool would otherwise watch.
    pub fn classify(&self, argv: &[String], has_tty: bool) -> Option<&str> {
        self.rules
            .iter()
            .find(|rule| {
                let Some((first, rest)) = rule.tokens.split_first() else {
                    return false;
                };
                program_positions(argv).any(|at| {
                    let after = &argv[at + 1..];
                    let has_any = |tokens: &[String]| after.iter().any(|a| tokens.contains(a));
                    names_program(&argv[at], first)
                        && after.len() >= rest.len()
                        && after.iter().zip(rest).all(|(a, t)| a == t)
                        && !has_any(&rule.exclude)
                        && (!has_tty || rule.once.is_empty() || has_any(&rule.once))
                })
            })
            .map(|rule| rule.kind.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn classify(items: &[&str]) -> Option<String> {
        classify_with(items, false)
    }

    fn classify_with(items: &[&str], has_tty: bool) -> Option<String> {
        HeavyRules::builtin()
            .classify(&argv(items), has_tty)
            .map(str::to_string)
    }

    #[test]
    fn matches_basename_of_script_path() {
        assert_eq!(
            classify(&["node", "/x/node_modules/.bin/vitest", "run"]).as_deref(),
            Some("test")
        );
    }

    #[test]
    fn matches_absolute_binary_path() {
        assert_eq!(
            classify(&["/opt/homebrew/bin/pnpm", "gate"]).as_deref(),
            Some("gate")
        );
    }

    #[test]
    fn ignores_non_heavy_commands() {
        assert_eq!(classify(&["node", "/x/tsserver.js"]), None);
        assert_eq!(classify(&["tsc-watch"]), None);
        assert_eq!(classify(&["pnpm", "install"]), None);
    }

    #[test]
    fn matches_multi_token_sequences() {
        assert_eq!(
            classify(&["docker", "buildx", "build", "."]).as_deref(),
            Some("docker-build")
        );
        assert_eq!(classify(&["next", "build"]).as_deref(), Some("build"));
    }

    const PNPM: &str = "/Users/me/dev/breather/node_modules/.bin/../.pnpm";
    const NODE: &str = "/Users/me/.local/share/mise/installs/node/24/bin/node";

    #[test]
    fn matches_pnpm_launched_tools() {
        let vitest = format!("{PNPM}/vitest@4.1.1_x/node_modules/vitest/vitest.mjs");
        assert_eq!(classify(&[NODE, &vitest, "run"]).as_deref(), Some("test"));
        assert_eq!(classify(&["node", &vitest]).as_deref(), Some("test"));

        let vite = format!("{PNPM}/vite@8.0.3_x/node_modules/vite/bin/vite.js");
        assert_eq!(
            classify(&["node", &vite, "build"]).as_deref(),
            Some("build")
        );

        let playwright = format!("{PNPM}/playwright@1.58.2/node_modules/playwright/cli.js");
        assert_eq!(
            classify(&["node", &playwright, "test"]).as_deref(),
            Some("e2e")
        );

        let vue_tsc = format!("{PNPM}/vue-tsc@2.0.0/node_modules/vue-tsc/bin/vue-tsc.js");
        assert_eq!(
            classify(&["node", &vue_tsc, "--noEmit"]).as_deref(),
            Some("typecheck")
        );

        let tsc = format!("{PNPM}/typescript@5.9.3/node_modules/typescript/bin/tsc");
        assert_eq!(classify(&["node", &tsc]).as_deref(), Some("typecheck"));

        let next = format!("{PNPM}/next@16.3.7_x/node_modules/next/dist/bin/next");
        assert_eq!(
            classify(&["node", &next, "build"]).as_deref(),
            Some("build")
        );
    }

    #[test]
    fn matches_scoped_package_path() {
        let cli = format!("{PNPM}/@playwright+test@1.58.2/node_modules/@playwright/test/cli.js");
        assert_eq!(classify(&["node", &cli, "test"]).as_deref(), Some("e2e"));
    }

    #[test]
    fn matches_pnpm_shim_before_exec() {
        assert_eq!(
            classify(&["/bin/sh", "/x/node_modules/.bin/vitest", "run"]).as_deref(),
            Some("test")
        );
    }

    #[test]
    fn package_tools_not_running_heavy_commands() {
        let vite = format!("{PNPM}/vite@8.0.3_x/node_modules/vite/bin/vite.js");
        assert_eq!(classify(&["node", &vite]), None);
        let next_server = format!("{PNPM}/next@16_x/node_modules/next/dist/server/lib/start.js");
        assert_eq!(classify(&["node", &next_server]), None);
        let tsserver = format!("{PNPM}/typescript@5.9.3/node_modules/typescript/lib/tsserver.js");
        assert_eq!(classify(&["node", &tsserver]), None);
        let tsc_watch = format!("{PNPM}/tsc-watch@6/node_modules/tsc-watch/dist/lib/tsc-watch.js");
        assert_eq!(classify(&["node", &tsc_watch]), None);
    }

    #[test]
    fn tokens_past_the_program_do_not_match() {
        assert_eq!(classify(&["cat", "node_modules/.bin/tsc"]), None);
        assert_eq!(classify(&["vite", "src/build"]), None);
        assert_eq!(classify(&["echo", "pnpm", "gate"]), None);
        assert_eq!(classify(&["pnpm", "exec", "vitest"]), None);
        assert_eq!(classify(&["node", "--inspect", "/x/tsserver.js"]), None);
    }

    #[test]
    fn parse_rejects_invalid_toml() {
        assert!(HeavyRules::parse("not toml").is_err());
    }

    #[test]
    fn node_flags_before_script() {
        let tsc = "/x/node_modules/typescript/bin/tsc";
        let vitest = "/x/node_modules/vitest/vitest.mjs";
        assert_eq!(
            classify(&["node", "--max-old-space-size=8192", tsc, "--noEmit"]).as_deref(),
            Some("typecheck")
        );
        assert_eq!(
            classify(&["node", "--require", "/x/hook.js", vitest, "run"]).as_deref(),
            Some("test")
        );
        assert_eq!(classify(&["node", "-e", "require('tsc')"]), None);
        assert_eq!(classify(&["node", "--inspect", "/x/tsserver.js"]), None);
    }

    #[test]
    fn missing_rules_file_is_silent() {
        let mut log = Vec::new();
        HeavyRules::load_with_log(Path::new("/nonexistent/heavy.toml"), &mut log);
        assert!(log.is_empty());

        let dir = std::env::temp_dir().join(format!("breatherd-heavy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("heavy.toml");
        std::fs::write(&bad, "not toml").unwrap();
        HeavyRules::load_with_log(&bad, &mut log);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(log.len(), 1);
    }

    #[test]
    fn load_falls_back_to_builtin() {
        let rules = HeavyRules::load(Path::new("/nonexistent/heavy.toml"));
        assert_eq!(
            rules.classify(&argv(&["pnpm", "gate"]), false),
            Some("gate")
        );
    }

    const VITEST: &str = "/x/node_modules/.pnpm/vitest@4.1.1_x/node_modules/vitest/vitest.mjs";
    const TSC: &str = "/x/node_modules/.pnpm/typescript@5.9.3/node_modules/typescript/bin/tsc";

    #[test]
    fn tsc_watch_is_not_a_job() {
        for tty in [false, true] {
            assert_eq!(
                classify_with(&["node", TSC, "--noEmit"], tty).as_deref(),
                Some("typecheck")
            );
            assert_eq!(classify_with(&["node", TSC, "--watch"], tty), None);
            assert_eq!(classify_with(&["node", TSC, "-w", "--noEmit"], tty), None);
            assert_eq!(classify_with(&["vue-tsc", "--watch"], tty), None);
        }
    }

    #[test]
    fn vitest_run_is_a_job_with_or_without_tty() {
        for tty in [false, true] {
            assert_eq!(
                classify_with(&["node", VITEST, "run"], tty).as_deref(),
                Some("test")
            );
            assert_eq!(
                classify_with(&["node", VITEST, "--run"], tty).as_deref(),
                Some("test")
            );
        }
    }

    #[test]
    fn plain_vitest_is_a_job_only_without_tty() {
        assert_eq!(
            classify_with(&["node", VITEST], false).as_deref(),
            Some("test")
        );
        assert_eq!(classify_with(&["node", VITEST], true), None);
    }

    #[test]
    fn vitest_watch_ui_dev_are_never_jobs() {
        for tty in [false, true] {
            for flag in ["--watch", "-w", "watch", "--ui", "dev"] {
                assert_eq!(classify_with(&["node", VITEST, flag], tty), None, "{flag}");
            }
            assert_eq!(
                classify_with(&["node", VITEST, "run", "--watch"], tty),
                None
            );
        }
    }

    #[test]
    fn breather_storage_is_a_storage_job() {
        let rules = HeavyRules::builtin();
        for verb in ["scan", "clean"] {
            assert_eq!(
                classify(&["/Users/x/.breather/bin/breather", "storage", verb]).as_deref(),
                Some("storage")
            );
        }
        assert_eq!(
            classify(&["breather", "storage", "act", "/w", "delete"]).as_deref(),
            Some("storage")
        );
        assert_eq!(
            classify(&[
                "breather",
                "storage",
                "remove",
                "--kind",
                "build-output",
                "--",
                "/w"
            ])
            .as_deref(),
            Some("storage")
        );
        assert_eq!(rules.default_cost("storage"), 300 << 20);
        assert_eq!(classify(&["breather", "status"]), None);
        // Printing the last report is light.
        assert_eq!(classify(&["/x/breather", "storage"]), None);
    }

    #[test]
    fn default_costs() {
        let rules = HeavyRules::builtin();
        assert_eq!(rules.default_cost("test"), 2 << 30);
        assert_eq!(rules.default_cost("typecheck"), 1536 << 20);
        assert_eq!(rules.default_cost("nope"), 1 << 30);
        for (kind, mb) in [
            ("gate", 3072),
            ("release", 3072),
            ("build", 3072),
            ("test", 2048),
            ("e2e", 2048),
            ("typecheck", 1536),
            ("docker-build", 2048),
            ("cargo-build", 2048),
            ("xcodebuild", 3072),
        ] {
            assert_eq!(rules.default_cost(kind), mb << 20, "{kind}");
        }
    }

    #[test]
    fn user_rules_without_cost_use_builtin_cost() {
        let rules = HeavyRules::parse(
            "[[rule]]\nkind = \"test\"\ntokens = [\"jest\"]\n\n\
             [[rule]]\nkind = \"lint\"\ntokens = [\"eslint\"]\n\n\
             [[rule]]\nkind = \"build\"\ntokens = [\"make\"]\ndefault_cost_mb = 512\n",
        )
        .unwrap();
        assert_eq!(rules.default_cost("test"), 2048 << 20);
        assert_eq!(rules.default_cost("build"), 512 << 20);
        assert_eq!(rules.default_cost("lint"), UNKNOWN_COST);
    }

    #[test]
    fn rules_without_new_fields_still_parse() {
        let rules = HeavyRules::parse("[[rule]]\nkind = \"gate\"\ntokens = [\"pnpm\", \"gate\"]\n")
            .unwrap();
        assert_eq!(
            rules.classify(&argv(&["pnpm", "gate", "--watch"]), true),
            Some("gate")
        );
    }
}
