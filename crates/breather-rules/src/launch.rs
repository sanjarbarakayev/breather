use std::path::{Path, PathBuf};

use crate::line::options;
use crate::scripts::{MAX_LEVELS, read_package};

/// pnpm's own commands: a subcommand outside this list that is not a script runs a package bin.
const PNPM_COMMANDS: &[&str] = &[
    "add",
    "audit",
    "bin",
    "config",
    "create",
    "dedupe",
    "deploy",
    "dlx",
    "doctor",
    "env",
    "exec",
    "fetch",
    "i",
    "import",
    "init",
    "install",
    "licenses",
    "link",
    "list",
    "ls",
    "outdated",
    "pack",
    "patch",
    "prune",
    "publish",
    "rb",
    "rebuild",
    "remove",
    "rm",
    "root",
    "run",
    "server",
    "setup",
    "start",
    "store",
    "test",
    "un",
    "uninstall",
    "unlink",
    "up",
    "update",
    "why",
];

/// The command a launcher (`npx`, `pnpm exec`, `pnpm <bin>`, `pnpm -C/--filter`) hands over to,
/// with the directory it runs in. Every step drops at least one word, so following it terminates.
pub(crate) fn launched(dir: &Path, argv: &[String]) -> Option<(PathBuf, Vec<String>)> {
    match argv.first()?.rsplit('/').next()? {
        "npx" => {
            let rest = &argv[1..];
            let tool = &rest[options(rest, &["-p", "--package"], false)..];
            (!tool.is_empty()).then(|| (dir.to_path_buf(), tool.to_vec()))
        }
        "pnpm" => pnpm(dir, argv),
        _ => None,
    }
}

fn pnpm(dir: &Path, argv: &[String]) -> Option<(PathBuf, Vec<String>)> {
    let (target, rest) = pnpm_options(dir, &argv[1..])?;
    if rest.len() < argv.len() - 1 {
        let again = std::iter::once(argv[0].clone()).chain(rest.iter().cloned());
        return Some((target, again.collect()));
    }
    let name = rest.first()?;
    if name == "exec" {
        let tool = &rest[1..];
        let tool = &tool[options(tool, &[], false)..];
        return (!tool.is_empty()).then(|| (target, tool.to_vec()));
    }
    let is_bin = !name.starts_with('-') && !PNPM_COMMANDS.contains(&name.as_str());
    is_bin.then(|| (target, rest.to_vec()))
}

/// Leading `-C`/`--dir` and `-F`/`--filter` move the directory; other leading flags are skipped.
fn pnpm_options<'a>(dir: &Path, args: &'a [String]) -> Option<(PathBuf, &'a [String])> {
    let mut dir = dir.to_path_buf();
    let mut at = 0;
    while let Some(arg) = args.get(at).filter(|a| a.starts_with('-')) {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (arg.as_str(), None),
        };
        let takes_value = matches!(flag, "-C" | "--dir" | "-F" | "--filter");
        let value = match (takes_value, inline) {
            (false, _) => None,
            (true, Some(value)) => Some(value),
            (true, None) => {
                at += 1;
                Some(args.get(at)?.as_str())
            }
        };
        match (flag, value) {
            ("-C" | "--dir", Some(value)) => dir = dir.join(value),
            ("-F" | "--filter", Some(value)) => dir = filter_dir(&dir, value)?,
            _ => {}
        }
        at += 1;
    }
    Some((dir, &args[at..]))
}

/// A filter names a directory (`./apps/web`) or a workspace package by name (`@acme/web`).
fn filter_dir(dir: &Path, filter: &str) -> Option<PathBuf> {
    let filter = filter.trim_matches(['{', '}']);
    let filter = filter.strip_suffix("...").unwrap_or(filter);
    let filter = filter.strip_prefix("...").unwrap_or(filter);
    let path = dir.join(filter);
    if path.join("package.json").is_file() {
        return Some(path);
    }
    let root = dir
        .ancestors()
        .take(MAX_LEVELS)
        .find(|d| d.join("pnpm-workspace.yaml").is_file())?;
    packages(root).find(|package| {
        read_package(&package.join("package.json"))
            .is_some_and(|json| json.get("name").and_then(|n| n.as_str()) == Some(filter))
    })
}

/// Package directories one and two levels below the workspace root (`web`, `apps/web`).
fn packages(root: &Path) -> impl Iterator<Item = PathBuf> {
    let children = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                !name.starts_with('.') && name != "node_modules"
            })
            .map(|e| e.path())
            .collect()
    };
    let first = children(root);
    let second: Vec<PathBuf> = first.iter().flat_map(|d| children(d)).collect();
    first
        .into_iter()
        .chain(second)
        .filter(|d| d.join("package.json").is_file())
}
