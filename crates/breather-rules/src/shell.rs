use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const SHELLS: &[&str] = &["sh", "bash", "zsh"];
const MAX_SCRIPT: u64 = 64 << 10;

/// The script file a shell runs: `bash|sh|zsh [flags] <file>`, or `./file` with a shell shebang.
/// Holds the canonical path and whether the shebang still has to be checked.
pub(crate) fn script_path(dir: &Path, argv: &[String]) -> Option<(PathBuf, bool)> {
    let first = argv.first()?;
    let (file, needs_shebang) = if SHELLS.contains(&base(first)) {
        (script_arg(&argv[1..])?, false)
    } else if first.contains('/') {
        (first.as_str(), true)
    } else {
        return None;
    };
    // Canonical first: the checks below then see the symlink's target, never a device or pipe.
    let path = dir.join(file).canonicalize().ok()?;
    if path.starts_with("/dev") || path.starts_with("/proc") {
        return None;
    }
    let meta = std::fs::metadata(&path).ok()?;
    let runnable = !needs_shebang || meta.permissions().mode() & 0o111 != 0;
    (meta.is_file() && meta.len() <= MAX_SCRIPT && runnable).then_some((path, needs_shebang))
}

/// The script's text, at most 64 KiB; a direct call also needs a sh, bash or zsh shebang.
pub(crate) fn read_script(path: &Path, needs_shebang: bool) -> Option<String> {
    let body = crate::read_capped(path, MAX_SCRIPT)?;
    (!needs_shebang || shell_shebang(&body)).then_some(body)
}

/// The file operand after the shell's own options; `-c` and `-s` read no file.
fn script_arg(args: &[String]) -> Option<&str> {
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        if arg == "--" {
            return args.get(at + 1).map(String::as_str);
        }
        let Some(flags) = arg.strip_prefix(['-', '+']) else {
            return Some(arg);
        };
        let long = flags.starts_with('-');
        if !long && flags.contains(['c', 's']) {
            return None;
        }
        let valued = if long {
            matches!(flags, "-rcfile" | "-init-file")
        } else {
            flags.ends_with(['o', 'O'])
        };
        at += if valued { 2 } else { 1 };
    }
    None
}

/// `#!/bin/bash`, `#!/usr/bin/env zsh`, `#!/usr/bin/env -S bash -e`...
fn shell_shebang(body: &str) -> bool {
    let Some(line) = body.lines().next().and_then(|l| l.strip_prefix("#!")) else {
        return false;
    };
    let mut words = line.split_whitespace();
    let interpreter = match words.next().map(base) {
        Some("env") => words.find(|w| !w.starts_with('-')).map(base),
        other => other,
    };
    interpreter.is_some_and(|i| SHELLS.contains(&i))
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use crate::{HeavyRules, classify_line};

    fn kind_in(line: &str, cwd: &Path) -> Option<String> {
        classify_line(&HeavyRules::builtin(), line, cwd).map(|m| m.kind)
    }

    use super::*;

    fn script(dir: &Path, name: &str, body: &str, executable: bool) -> PathBuf {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, body).unwrap();
        let mode = if executable { 0o755 } else { 0o644 };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    const CHECK_SH: &str = "#!/usr/bin/env bash\nset -euo pipefail\ncd \"$(dirname \"${BASH_SOURCE[0]}\")\"\ncargo fmt --check\ncargo clippy --all-targets -- -D warnings\ncargo test\n";

    #[test]
    fn shell_runs_a_script_file() {
        let dir = tempfile::tempdir().unwrap();
        script(dir.path(), "native/check.sh", CHECK_SH, false);
        let at = |line: &str| kind_in(line, dir.path());
        for line in [
            "bash native/check.sh",
            "sh native/check.sh",
            "zsh native/check.sh",
            "/bin/bash -eu native/check.sh --fast",
            "bash -o pipefail -- native/check.sh",
            "cd native && bash check.sh",
            "time bash native/check.sh 2>&1 | tail -n 20",
        ] {
            assert_eq!(at(line).as_deref(), Some("cargo-build"), "{line}");
        }
        let m = classify_line(&HeavyRules::builtin(), "bash native/check.sh", dir.path()).unwrap();
        assert_eq!(m.argv, vec!["cargo", "test"]);
        assert_eq!(at("bash native/missing.sh"), None);
        assert_eq!(at("bash -c 'echo native/check.sh'"), None);
        assert_eq!(at("cat native/check.sh"), None);
    }

    #[test]
    fn executable_with_shell_shebang() {
        let dir = tempfile::tempdir().unwrap();
        let at = |line: &str| kind_in(line, dir.path());
        script(dir.path(), "x.sh", "#!/bin/bash\ncargo build\n", true);
        script(
            dir.path(),
            "env.sh",
            "#!/usr/bin/env -S zsh -f\nvitest run\n",
            true,
        );
        script(dir.path(), "plain.sh", "#!/bin/sh\ncargo build\n", false);
        script(dir.path(), "none.sh", "cargo build\n", true);
        script(
            dir.path(),
            "py",
            "#!/usr/bin/env python3\ncargo build\n",
            true,
        );
        assert_eq!(at("./x.sh").as_deref(), Some("cargo-build"));
        assert_eq!(at("./env.sh").as_deref(), Some("test"));
        let abs = format!("{}/x.sh --flag", dir.path().display());
        assert_eq!(at(&abs).as_deref(), Some("cargo-build"));
        assert_eq!(at("./plain.sh"), None);
        assert_eq!(at("./none.sh"), None);
        assert_eq!(at("./py"), None);
        assert_eq!(at("x.sh"), None);
        // A launcher that is itself a shell script is still followed as a launcher.
        script(
            dir.path(),
            "bin/pnpm",
            "#!/bin/sh\nexec node pnpm.cjs \"$@\"\n",
            true,
        );
        assert_eq!(at("./bin/pnpm exec tsc").as_deref(), Some("typecheck"));
    }

    #[test]
    fn package_script_takes_heaviest_kind() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("package.json"),
            r#"{"scripts":{"check":"tsc --noEmit && vitest run","verify":"bash scripts/v.sh"}}"#,
        )
        .unwrap();
        script(dir.path(), "scripts/v.sh", "pnpm check\n", false);
        let rules = HeavyRules::builtin();
        for line in [
            "pnpm check",
            "pnpm run check",
            "npm run check",
            "yarn check",
        ] {
            let m = classify_line(&rules, line, dir.path()).unwrap();
            assert_eq!(m.kind, "test", "{line}");
            assert_eq!(m.argv, vec!["vitest", "run"]);
        }
        assert_eq!(kind_in("pnpm verify", dir.path()).as_deref(), Some("test"));
        // The line itself keeps its first heavy command.
        assert_eq!(
            kind_in("tsc --noEmit && vitest run", dir.path()).as_deref(),
            Some("typecheck")
        );
    }

    #[test]
    fn any_inner_line_counts_and_the_heaviest_wins() {
        let dir = tempfile::tempdir().unwrap();
        let at = |line: &str| kind_in(line, dir.path());
        script(
            dir.path(),
            "late.sh",
            "echo start\nls -la\ngit status\ncargo test\n",
            false,
        );
        script(
            dir.path(),
            "mix.sh",
            "tsc --noEmit\nnext build\nvitest run\n",
            false,
        );
        script(
            dir.path(),
            "echo.sh",
            "echo cargo test\nprintf 'pnpm build'\n",
            false,
        );
        script(
            dir.path(),
            "comment.sh",
            "# cargo test\n  # pnpm gate\nls\n",
            false,
        );
        script(
            dir.path(),
            "heredoc.sh",
            "cat <<EOF\ncargo test\nEOF\nls\n",
            false,
        );
        assert_eq!(at("bash late.sh").as_deref(), Some("cargo-build"));
        assert_eq!(at("bash mix.sh").as_deref(), Some("build"));
        assert_eq!(at("bash echo.sh"), None);
        assert_eq!(at("bash comment.sh"), None);
        assert_eq!(at("bash heredoc.sh"), None);
    }

    fn chain(dir: &Path, levels: usize) {
        for at in 1..levels {
            script(
                dir,
                &format!("s{at}.sh"),
                &format!("echo {at}\nbash s{}.sh\n", at + 1),
                false,
            );
        }
        script(dir, &format!("s{levels}.sh"), "cargo test\n", false);
    }

    #[test]
    fn nesting_is_capped_at_three_scripts() {
        for (levels, heavy) in [(2, true), (3, true), (4, false)] {
            let dir = tempfile::tempdir().unwrap();
            chain(dir.path(), levels);
            assert_eq!(
                kind_in("bash s1.sh", dir.path()).is_some(),
                heavy,
                "{levels} levels"
            );
        }
    }

    #[test]
    fn loops_terminate() {
        let dir = tempfile::tempdir().unwrap();
        let at = |line: &str| kind_in(line, dir.path());
        script(dir.path(), "a.sh", "bash b.sh\n", false);
        script(dir.path(), "b.sh", "bash a.sh\n./b.sh\n", true);
        script(
            dir.path(),
            "self.sh",
            "#!/bin/sh\n./self.sh\nbash self.sh\ncargo build\n",
            true,
        );
        assert_eq!(at("bash a.sh"), None);
        assert_eq!(at("./self.sh").as_deref(), Some("cargo-build"));
        let wide = "bash a.sh\n".repeat(5_000);
        script(dir.path(), "wide.sh", &wide, false);
        let started = std::time::Instant::now();
        assert_eq!(at("bash wide.sh"), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn each_script_file_is_read_once_per_line() {
        let dir = tempfile::tempdir().unwrap();
        script(dir.path(), "a.sh", &"bash b.sh\n".repeat(500), false);
        script(dir.path(), "b.sh", &"bash c.sh\n".repeat(500), false);
        script(dir.path(), "c.sh", &"ls -la\n".repeat(500), false);
        let started = std::time::Instant::now();
        assert_eq!(
            kind_in("bash a.sh && cargo test", dir.path()).as_deref(),
            Some("cargo-build")
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn large_and_special_files_are_not_inspected() {
        let dir = tempfile::tempdir().unwrap();
        let at = |line: &str| kind_in(line, dir.path());
        let pad = format!("# {}\n", "x".repeat(100 << 10));
        script(dir.path(), "big.sh", &format!("cargo test\n{pad}"), false);
        script(
            dir.path(),
            "edge.sh",
            &format!("cargo test\n{}", "#".repeat((64 << 10) - 11)),
            false,
        );
        assert_eq!(at("bash big.sh"), None);
        assert_eq!(at("bash edge.sh").as_deref(), Some("cargo-build"));
        std::fs::create_dir(dir.path().join("d")).unwrap();
        assert_eq!(at("bash d"), None);
        assert_eq!(at("bash /dev/stdin"), None);
        assert_eq!(at("bash /dev/null"), None);
        let fifo = dir.path().join("fifo");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        assert_eq!(at("bash fifo"), None);
        std::os::unix::fs::symlink(dir.path().join("late.sh"), dir.path().join("dangling"))
            .unwrap();
        assert_eq!(at("bash dangling"), None);
        script(dir.path(), "real.sh", "cargo test\n", false);
        std::os::unix::fs::symlink(dir.path().join("real.sh"), dir.path().join("link.sh")).unwrap();
        assert_eq!(at("bash link.sh").as_deref(), Some("cargo-build"));
    }

    #[test]
    fn unparsable_script_fails_open() {
        let dir = tempfile::tempdir().unwrap();
        script(dir.path(), "bad.sh", "echo 'unclosed\ncargo test\n", false);
        assert_eq!(kind_in("bash bad.sh", dir.path()), None);
    }
}
