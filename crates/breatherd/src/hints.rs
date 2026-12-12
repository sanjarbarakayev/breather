const GIB: f64 = (1u64 << 30) as f64;
const MINUTE_MS: f64 = 60_000.0;

const TARGET_EXTENSIONS: [&str; 5] = [".ts", ".tsx", ".js", ".mjs", ".vue"];

fn gb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / GIB)
}

fn minutes(ms: u64) -> u64 {
    ((ms as f64 / MINUTE_MS).round() as u64).max(1)
}

/// True when the command already names a file, a path or a test name.
fn has_target(argv: &[String]) -> bool {
    argv.iter().skip(1).any(|arg| {
        if arg == "-t" || arg == "--testNamePattern" || arg.starts_with("--testNamePattern=") {
            return true;
        }
        !arg.starts_with('-')
            && (arg.contains('/')
                || arg.ends_with(".spec")
                || TARGET_EXTENSIONS.iter().any(|ext| arg.ends_with(ext)))
    })
}

/// A short tip for a finished run, only when the run's own numbers back it.
pub fn hint(kind: &str, argv: &[String], ran_ms: u64, peak: u64) -> Option<String> {
    match kind {
        "test" if ran_ms >= 180_000 && !has_target(argv) => Some(format!(
            "full vitest took {} GB and {} min; `vitest run <file>` covers a scoped change",
            gb(peak),
            minutes(ran_ms)
        )),
        "e2e" if ran_ms >= 300_000 && !has_target(argv) => Some(format!(
            "full playwright run took {} min; `playwright test <spec>` runs one file",
            minutes(ran_ms)
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv<const N: usize>(parts: [&str; N]) -> Vec<String> {
        parts.iter().map(|p| (*p).to_owned()).collect()
    }

    #[test]
    fn full_vitest_run_gets_a_hint() {
        assert_eq!(
            hint("test", &argv(["vitest", "run"]), 360_000, 2_254_857_830),
            Some(
                "full vitest took 2.1 GB and 6 min; `vitest run <file>` covers a scoped change"
                    .to_owned()
            )
        );
    }

    #[test]
    fn scoped_or_short_test_runs_get_none() {
        let scoped = argv(["vitest", "run", "src/a.test.ts"]);
        assert_eq!(hint("test", &scoped, 360_000, 1 << 30), None);
        let short = argv(["vitest", "run"]);
        assert_eq!(hint("test", &short, 179_999, 1 << 30), None);
        let by_name = argv(["vitest", "-t", "login"]);
        assert_eq!(hint("test", &by_name, 360_000, 1 << 30), None);
    }

    #[test]
    fn full_e2e_run_gets_a_hint() {
        assert_eq!(
            hint("e2e", &argv(["playwright", "test"]), 300_000, 0),
            Some("full playwright run took 5 min; `playwright test <spec>` runs one file".into())
        );
        let scoped = argv(["playwright", "test", "e2e/login.spec"]);
        assert_eq!(hint("e2e", &scoped, 600_000, 0), None);
        assert_eq!(hint("e2e", &argv(["playwright", "test"]), 299_999, 0), None);
    }

    #[test]
    fn hint_never_echoes_argv() {
        let a = argv(["vitest", "run", "--token=s3cret"]);
        let text = hint("test", &a, 360_000, 1 << 30).unwrap();
        assert!(!text.contains("s3cret"));
    }
}
