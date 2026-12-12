use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The body of the package script `argv` runs, looked up in the nearest `package.json`.
pub fn script_body(dir: &Path, argv: &[String]) -> Option<String> {
    find_script(dir, argv).map(|(_, body)| body)
}

/// The script body with the package directory it runs in.
pub(crate) fn find_script(dir: &Path, argv: &[String]) -> Option<(PathBuf, String)> {
    let found = find_script_in(dir, argv, &mut PackageCache::new())?;
    Some((found.package, found.body))
}

/// Parsed `package.json` files by path, so one line reads each at most once.
pub(crate) type PackageCache = HashMap<PathBuf, Option<serde_json::Value>>;

pub(crate) struct FoundScript {
    pub package: PathBuf,
    pub name: String,
    pub body: String,
}

pub(crate) fn find_script_in(
    dir: &Path,
    argv: &[String],
    cache: &mut PackageCache,
) -> Option<FoundScript> {
    let name = script_name(argv)?;
    // The nearest package decides; an oversized or broken one is not searched past.
    let package = dir
        .ancestors()
        .take(MAX_LEVELS)
        .find(|d| d.join("package.json").is_file())?;
    let json = cache
        .entry(package.to_path_buf())
        .or_insert_with(|| read_package(&package.join("package.json")))
        .as_ref()?;
    let body = json.get("scripts")?.get(name)?.as_str()?;
    Some(FoundScript {
        package: package.to_path_buf(),
        name: name.to_string(),
        body: body.to_string(),
    })
}

pub(crate) const MAX_LEVELS: usize = 8;
const MAX_PACKAGE: u64 = 1 << 20;
const PNPM_BUILTINS: &[&str] = &[
    "install", "i", "add", "remove", "update", "exec", "dlx", "store", "why", "list", "outdated",
];

/// The script a runner invocation names; flags before the name (`--filter`) are not followed.
fn script_name(argv: &[String]) -> Option<&str> {
    let runner = argv.first()?.rsplit('/').next()?;
    let arg = |at: usize| argv.get(at).map(String::as_str);
    let name = match (runner, arg(1)?) {
        ("pnpm" | "npm" | "yarn" | "bun", "run") => arg(2)?,
        ("pnpm" | "yarn", name) if !PNPM_BUILTINS.contains(&name) => name,
        _ => return None,
    };
    (!name.starts_with('-')).then_some(name)
}

pub(crate) fn read_package(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&crate::read_capped(path, MAX_PACKAGE)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn package(dir: &Path, scripts: &str) {
        std::fs::write(
            dir.join("package.json"),
            format!(r#"{{"name":"x","scripts":{scripts}}}"#),
        )
        .unwrap();
    }

    #[test]
    fn runner_forms() {
        let dir = tempfile::tempdir().unwrap();
        package(dir.path(), r#"{"build":"next build","install":"echo hi"}"#);
        let body = |items: &[&str]| script_body(dir.path(), &argv(items));
        for form in [
            &["pnpm", "build"][..],
            &["pnpm", "run", "build"],
            &["npm", "run", "build"],
            &["yarn", "build"],
            &["bun", "run", "build"],
            &["/opt/homebrew/bin/pnpm", "build", "--debug"],
        ] {
            assert_eq!(body(form).as_deref(), Some("next build"), "{form:?}");
        }
        assert_eq!(body(&["npm", "build"]), None);
        assert_eq!(body(&["bun", "build"]), None);
        assert_eq!(body(&["pnpm", "missing"]), None);
        assert_eq!(body(&["pnpm", "--filter", "web", "build"]), None);
        assert_eq!(body(&["node", "build"]), None);
    }

    #[test]
    fn pnpm_builtins_are_not_scripts() {
        let dir = tempfile::tempdir().unwrap();
        package(dir.path(), r#"{"install":"echo hi","exec":"echo hi"}"#);
        assert_eq!(script_body(dir.path(), &argv(&["pnpm", "install"])), None);
        assert_eq!(script_body(dir.path(), &argv(&["pnpm", "exec"])), None);
        assert_eq!(
            script_body(dir.path(), &argv(&["pnpm", "run", "install"])).as_deref(),
            Some("echo hi")
        );
    }

    #[test]
    fn nearest_package_wins() {
        let dir = tempfile::tempdir().unwrap();
        package(dir.path(), r#"{"build":"next build","lint":"eslint ."}"#);
        let sub = dir.path().join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(
            find_script(&sub, &argv(&["pnpm", "build"])),
            Some((dir.path().to_path_buf(), "next build".to_string()))
        );
        package(&dir.path().join("a"), r#"{"build":"vite build"}"#);
        assert_eq!(
            script_body(&sub, &argv(&["pnpm", "build"])).as_deref(),
            Some("vite build")
        );
        assert_eq!(script_body(&sub, &argv(&["pnpm", "lint"])), None);
    }

    #[test]
    fn search_stops_after_eight_levels() {
        let dir = tempfile::tempdir().unwrap();
        package(dir.path(), r#"{"build":"next build"}"#);
        let seven = dir.path().join("1/2/3/4/5/6/7");
        let eight = seven.join("8");
        std::fs::create_dir_all(&eight).unwrap();
        let build = argv(&["pnpm", "build"]);
        assert!(script_body(&seven, &build).is_some());
        assert_eq!(script_body(&eight, &build), None);
    }

    #[test]
    fn oversized_package_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let pad = "x".repeat(1 << 20);
        package(
            dir.path(),
            &format!(r#"{{"build":"next build","pad":"{pad}"}}"#),
        );
        assert_eq!(script_body(dir.path(), &argv(&["pnpm", "build"])), None);
    }
}
