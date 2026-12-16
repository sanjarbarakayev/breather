//! Where repos are looked for: `~/.breather/config.toml` or the usual folders.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

pub const CONFIG_FILE: &str = ".breather/config.toml";

/// Folders searched when the config names none, each used only if it exists.
pub const DEFAULT_ROOTS: [&str; 6] = [
    "~/dev",
    "~/code",
    "~/Projects",
    "~/src",
    "~/Developer",
    "~/work",
];

/// Scan roots plus the reason the config was not used, if any.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Roots {
    pub roots: Vec<PathBuf>,
    pub problem: Option<String>,
}

/// An unreadable or invalid config yields no roots, never the defaults: falling back
/// could scan folders the user meant to leave out, and a scan decides what gets deleted.
pub fn load(home: &Path) -> Roots {
    let path = home.join(CONFIG_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return defaults(home),
        Err(e) => return invalid(&path, &e.to_string()),
    };
    match parse(&text, home) {
        Ok(Some(roots)) => accepted(&path, existing(roots), home),
        Ok(None) => defaults(home),
        Err(why) => invalid(&path, &why),
    }
}

fn defaults(home: &Path) -> Roots {
    let roots = DEFAULT_ROOTS.iter().filter_map(|r| expand(r, home).ok());
    accepted(&home.join(CONFIG_FILE), existing(roots.collect()), home)
}

/// One root that holds the home folder refuses them all: a build folder found under it
/// could be the user's own `~/dist`.
fn accepted(config: &Path, roots: Vec<PathBuf>, home: &Path) -> Roots {
    match roots.iter().find(|r| holds_home(r, home)) {
        Some(r) => invalid(
            config,
            &format!("root `{}` is or contains the home folder", r.display()),
        ),
        None => Roots {
            roots,
            problem: None,
        },
    }
}

/// `dir` is `home` or an ancestor of it. Files are compared, not names: symlinks, `..`,
/// letter case and firmlinks all reach the same folder.
pub(super) fn holds_home(dir: &Path, home: &Path) -> bool {
    let id = |p: &Path| fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
    let Ok(dir) = fs::canonicalize(dir) else {
        return false;
    };
    let real = fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let Some(wanted) = id(&real) else {
        return false;
    };
    let parts: Vec<_> = real
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .collect();
    (0..=parts.len()).any(|from| {
        let mut at = dir.clone();
        at.extend(&parts[from..]);
        id(&at) == Some(wanted)
    })
}

fn invalid(path: &Path, why: &str) -> Roots {
    Roots {
        roots: Vec::new(),
        problem: Some(format!(
            "{} is not usable ({why}); no folders are scanned until it is fixed",
            path.display()
        )),
    }
}

/// `Ok(None)` when `[storage] roots` is absent.
fn parse(text: &str, home: &Path) -> Result<Option<Vec<PathBuf>>, String> {
    let doc: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| e.message().to_owned())?;
    let Some(storage) = doc.get("storage") else {
        return Ok(None);
    };
    let storage = storage.as_table().ok_or("[storage] is not a table")?;
    let Some(roots) = storage.get("roots") else {
        return Ok(None);
    };
    let roots = roots
        .as_array()
        .ok_or("storage.roots must be a list of paths")?;
    roots
        .iter()
        .map(|v| {
            let s = v.as_str().ok_or("storage.roots must hold only strings")?;
            expand(s, home)
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn expand(raw: &str, home: &Path) -> Result<PathBuf, String> {
    let path = if raw == "~" {
        home.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    };
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!("root `{raw}` must start with ~/ or /"))
    }
}

/// Missing roots are skipped silently; duplicates dropped, order kept.
fn existing(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for r in roots.into_iter().filter(|r| r.is_dir()) {
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home_with(dirs: &[&str]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for d in dirs {
            fs::create_dir_all(tmp.path().join(d)).unwrap();
        }
        tmp
    }

    fn write_config(home: &Path, text: &str) {
        fs::create_dir_all(home.join(".breather")).unwrap();
        fs::write(home.join(CONFIG_FILE), text).unwrap();
    }

    #[test]
    fn defaults_are_the_usual_folders_that_exist() {
        let tmp = home_with(&["dev", "Projects", "Documents"]);
        let got = load(tmp.path());
        assert_eq!(
            got.roots,
            vec![tmp.path().join("dev"), tmp.path().join("Projects")]
        );
        assert_eq!(got.problem, None);
    }

    #[test]
    fn configured_roots_replace_the_defaults() {
        let tmp = home_with(&["dev", "code", "elsewhere"]);
        write_config(
            tmp.path(),
            &format!(
                "[storage]\nroots = [\"~/code\", \"~/missing\", \"{}\"]\n",
                tmp.path().join("elsewhere").display()
            ),
        );
        let got = load(tmp.path());
        assert_eq!(
            got.roots,
            vec![tmp.path().join("code"), tmp.path().join("elsewhere")]
        );
        assert_eq!(got.problem, None);
    }

    #[test]
    fn config_without_the_key_keeps_the_defaults() {
        let tmp = home_with(&["dev"]);
        write_config(tmp.path(), "[other]\nx = 1\n");
        assert_eq!(load(tmp.path()).roots, vec![tmp.path().join("dev")]);
    }

    #[test]
    fn malformed_config_scans_nothing_and_says_why() {
        let tmp = home_with(&["dev", "code"]);
        for bad in [
            "[storage\nroots = ",
            "[storage]\nroots = \"~/code\"\n",
            "[storage]\nroots = [1]\n",
            "[storage]\nroots = [\"code\"]\n",
        ] {
            write_config(tmp.path(), bad);
            let got = load(tmp.path());
            assert!(got.roots.is_empty(), "{bad}");
            assert!(
                got.problem.is_some_and(|p| p.contains("config.toml")),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_root_that_holds_home_scans_nothing_and_says_why() {
        let tmp = home_with(&["users/me/dev"]);
        let base = tmp.path().canonicalize().unwrap();
        let home = base.join("users/me");
        std::os::unix::fs::symlink(&home, home.join("dev/back")).unwrap();
        let above = base.join("users");
        for bad in [
            "/",
            "~",
            "~/",
            "~/dev/..",
            "~/dev/back",
            above.to_str().unwrap(),
        ] {
            write_config(
                &home,
                &format!("[storage]\nroots = [\"~/dev\", \"{bad}\"]\n"),
            );
            let got = load(&home);
            assert!(got.roots.is_empty(), "{bad}: {:?}", got.roots);
            assert!(
                got.problem
                    .as_ref()
                    .is_some_and(|p| p.contains("home folder")),
                "{bad}: {:?}",
                got.problem
            );
        }
    }
}
