use crate::spawn::SpawnLocked;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::tests::{files_in, slot};
use super::*;
use crate::facts::tests::{fixture, git, write};

fn tar_list(tar: &Path) -> Vec<String> {
    let out = Command::new("/usr/bin/tar")
        .args(["-tzf", tar.to_str().unwrap()])
        .locked_output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn names(paths: &[PathBuf]) -> Vec<String> {
    let mut out: Vec<String> = paths
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

/// Applies `staged.patch` to a fresh worktree's index at the same HEAD and
/// returns the index content of `file` there.
fn restored_index(fx: &crate::facts::tests::Fixture, dir: &Path, file: &str) -> Option<String> {
    let wt = fx.agent("restore");
    git(
        &wt,
        &[
            "apply",
            "--cached",
            dir.join("staged.patch").to_str().unwrap(),
        ],
    );
    let out = Command::new("git")
        .args(["show", &format!(":{file}")])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(&wt)
        .locked_output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).unwrap())
}

#[test]
fn tar_contains_blocking_files() {
    let fx = fixture(".env\n.data/\n");
    write(&fx.main.join(".env"), "TOKEN=main\n");
    let wt = fx.agent("work");
    write(&wt.join(".env"), "TOKEN=local\n");
    write(&wt.join(".data/db.sqlite"), "rows");
    write(&wt.join("notes/new.txt"), "draft");
    write(&wt.join("README.md"), "changed\n");
    std::fs::create_dir_all(wt.join("node_modules/x")).unwrap();
    let f = fx.facts(&wt);
    assert_eq!(f.blocking_ignored, vec![".data", ".env"]);

    let dir = slot(&fx, &f);
    let saved = write_local_files(&dir, &f, &Tools::resolve()).unwrap();
    assert_eq!(names(&saved), vec!["files.tar.gz", "worktree.patch"]);
    let list = tar_list(&dir.path().join("files.tar.gz"));
    for name in [
        "./.env",
        "./.data/db.sqlite",
        "./notes/new.txt",
        "./README.md",
    ] {
        assert!(list.iter().any(|l| l == name), "{name} missing in {list:?}");
    }
    assert!(!list.iter().any(|l| l.contains("node_modules")), "{list:?}");

    let x = fx.root.join("x");
    std::fs::create_dir_all(&x).unwrap();
    let st = Command::new("/usr/bin/tar")
        .args([
            "-xzf",
            dir.path().join("files.tar.gz").to_str().unwrap(),
            "-C",
            x.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(st.success());
    assert_eq!(
        std::fs::read_to_string(x.join(".env")).unwrap(),
        "TOKEN=local\n"
    );
}

#[test]
fn nothing_saved_when_clean() {
    let fx = fixture("");
    let wt = fx.agent("done");
    let f = fx.facts(&wt);
    let dir = slot(&fx, &f);
    assert!(
        write_local_files(&dir, &f, &Tools::resolve())
            .unwrap()
            .is_empty()
    );
    assert!(files_in(dir.path()).is_empty());
}

#[test]
fn reported_work_but_nothing_saved_is_an_error() {
    let fx = fixture("");
    let wt = fx.agent("done");
    let mut f = fx.facts(&wt);
    f.uncommitted = 1;
    assert!(write_local_files(&slot(&fx, &f), &f, &Tools::resolve()).is_err());
}

#[test]
fn staged_added_then_deleted_is_saved() {
    // AD: the content is only in the index.
    let fx = fixture("");
    let wt = fx.agent("ad");
    write(&wt.join("n.txt"), "only staged\n");
    git(&wt, &["add", "n.txt"]);
    std::fs::remove_file(wt.join("n.txt")).unwrap();
    let f = fx.facts(&wt);
    assert_eq!(f.uncommitted, 1);

    let dir = slot(&fx, &f);
    let saved = write_local_files(&dir, &f, &Tools::resolve()).unwrap();
    assert_eq!(names(&saved), vec!["staged.patch", "worktree.patch"]);
    assert_eq!(
        restored_index(&fx, dir.path(), "n.txt").as_deref(),
        Some("only staged\n")
    );
}

#[test]
fn staged_modified_then_deleted_is_saved() {
    // MD: the staged version is only in the index.
    let fx = fixture("");
    let wt = fx.agent("md");
    write(&wt.join("README.md"), "staged edit\n");
    git(&wt, &["add", "README.md"]);
    std::fs::remove_file(wt.join("README.md")).unwrap();
    let f = fx.facts(&wt);

    let dir = slot(&fx, &f);
    let saved = write_local_files(&dir, &f, &Tools::resolve()).unwrap();
    assert_eq!(names(&saved), vec!["staged.patch", "worktree.patch"]);
    assert_eq!(
        restored_index(&fx, dir.path(), "README.md").as_deref(),
        Some("staged edit\n")
    );
}

#[test]
fn staged_and_working_versions_are_both_saved() {
    // MM: one version in the index, another on disk.
    let fx = fixture("");
    let wt = fx.agent("mm");
    write(&wt.join("README.md"), "staged edit\n");
    git(&wt, &["add", "README.md"]);
    write(&wt.join("README.md"), "working edit\n");
    let f = fx.facts(&wt);

    let dir = slot(&fx, &f);
    let saved = write_local_files(&dir, &f, &Tools::resolve()).unwrap();
    assert_eq!(
        names(&saved),
        vec!["files.tar.gz", "staged.patch", "worktree.patch"]
    );
    assert_eq!(
        restored_index(&fx, dir.path(), "README.md").as_deref(),
        Some("staged edit\n")
    );
    let patch = std::fs::read_to_string(dir.path().join("worktree.patch")).unwrap();
    assert!(patch.contains("+working edit"), "{patch}");
    assert!(tar_list(&dir.path().join("files.tar.gz")).contains(&"./README.md".to_owned()));
}

#[test]
fn hidden_files_are_saved() {
    let fx = fixture("");
    let wt = fx.agent("hidden");
    write(&wt.join("README.md"), "behind skip-worktree\n");
    git(&wt, &["update-index", "--skip-worktree", "README.md"]);
    let f = fx.facts(&wt);
    assert_eq!((f.hidden, f.uncommitted), (1, 0));

    let dir = slot(&fx, &f);
    let saved = write_local_files(&dir, &f, &Tools::resolve()).unwrap();
    assert_eq!(names(&saved), vec!["files.tar.gz"]);
    assert_eq!(
        tar_list(&dir.path().join("files.tar.gz")),
        vec!["./README.md"]
    );
}

#[test]
fn tar_with_a_vanished_file_fails() {
    let fx = fixture(".env\n");
    let wt = fx.agent("work");
    write(&wt.join(".env"), "TOKEN=local\n");
    let mut f = fx.facts(&wt);
    f.blocking_ignored.push("gone.txt".into());
    let dir = slot(&fx, &f);
    assert!(write_local_files(&dir, &f, &Tools::resolve()).is_err());
    assert!(!dir.path().join("files.tar.gz").exists());
}

#[test]
fn tar_refuses_paths_outside_the_worktree() {
    let fx = fixture("");
    let wt = fx.agent("work");
    let mut f = fx.facts(&wt);
    f.blocking_ignored = vec!["../secret".into()];
    assert!(write_local_files(&slot(&fx, &f), &f, &Tools::resolve()).is_err());
}
