use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::*;
use crate::facts::tests::{Fixture, fixture, git, write};
use crate::sessions::SessionRef;

pub(super) fn commit(wt: &Path, file: &str, msg: &str) -> String {
    write(&wt.join(file), msg);
    git(wt, &["add", file]);
    git(wt, &["commit", "-q", "-m", msg]);
    git(wt, &["rev-parse", "HEAD"]).trim().to_owned()
}

pub(super) fn files_in(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .map(|it| {
            it.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

pub(super) fn archive_root(fx: &Fixture) -> PathBuf {
    fx.root.join("archive")
}

pub(super) fn slot(fx: &Fixture, f: &Facts) -> ArchiveDir {
    ArchiveDir::create(&archive_root(fx), f).unwrap()
}

#[test]
fn summary_has_last_commits_and_sessions() {
    let fx = fixture("");
    let wt = fx.agent("work");
    for i in 1..=6 {
        commit(&wt, &format!("f{i}.txt"), &format!("step {i}"));
    }
    let mut f = fx.facts(&wt);
    f.sessions = vec![SessionRef {
        id: "local_1".into(),
        title: Some("Add login".into()),
        archived: Some(true),
        last_activity_ms: Some(1_700_000_000_000),
        pr_urls: vec!["https://github.com/acme/acme/pull/7".into()],
        live: false,
        desktop: true,
    }];
    let dir = slot(&fx, &f);
    let path = write_summary(&dir, &f, "merged-clean", &Tools::resolve()).unwrap();

    assert_eq!(path, dir.path().join("summary.json"));
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(v["path"], wt.to_str().unwrap());
    assert_eq!(v["repo"], fx.main.to_str().unwrap());
    assert_eq!(v["head"], f.head);
    assert_eq!(v["base"], "refs/remotes/origin/main");
    assert_eq!(v["reason"], "merged-clean");
    let commits = v["last_commits"].as_array().unwrap();
    assert_eq!(commits.len(), 5);
    assert_eq!(commits[0]["subject"], "step 6");
    assert_eq!(commits[0]["hash"], f.head);
    assert!(commits[0]["date_ms"].as_i64().unwrap() > 0);
    assert_eq!(commits[4]["subject"], "step 2");
    assert!(
        v["diff_stat"].as_str().unwrap().contains("6 files changed"),
        "{v}"
    );
    assert_eq!(v["sessions"][0]["title"], "Add login");
    assert_eq!(v["sessions"][0]["last_activity_ms"], 1_700_000_000_000_i64);
    assert_eq!(v["pr_urls"][0], "https://github.com/acme/acme/pull/7");
    assert_eq!(v["removed_at_ms"], dir.removed_at_ms());
    assert!(v.get("size_estimate").is_some());
}

#[test]
fn archive_dir_names_repo_and_worktree() {
    let fx = fixture("");
    let wt = fx.agent("work");
    let f = fx.facts(&wt);
    let dir = slot(&fx, &f);
    let repo_dir = dir.path().parent().unwrap();
    let repo_name = repo_dir.file_name().unwrap().to_str().unwrap();
    let hash = repo_name.strip_prefix("acme-").unwrap();
    assert!(hash.len() == 8 && hash.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(repo_dir.parent().unwrap(), archive_root(&fx));
    let name = dir.path().file_name().unwrap().to_str().unwrap();
    let prefix = format!("work-{}-{}-", &f.head[..12], dir.removed_at_ms());
    let rand = name.strip_prefix(&prefix).unwrap();
    assert!(rand.len() == 4 && rand.chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn same_named_repos_get_separate_dirs() {
    let (a, b) = (fixture(""), fixture(""));
    let root = a.root.join("archive");
    let fa = a.facts(&a.agent("work"));
    let fb = b.facts(&b.agent("work"));
    let da = ArchiveDir::create(&root, &fa).unwrap();
    let db = ArchiveDir::create(&root, &fb).unwrap();
    assert_ne!(da.path().parent(), db.path().parent());
}

#[test]
fn summary_fails_without_git() {
    let fx = fixture("");
    let wt = fx.agent("work");
    let f = fx.facts(&wt);
    let dir = slot(&fx, &f);
    assert!(write_summary(&dir, &f, "merged-clean", &Tools::default()).is_err());
    assert!(files_in(dir.path()).is_empty());
}

#[test]
fn summary_refuses_unknown_head() {
    let fx = fixture("");
    let wt = fx.agent("work");
    let mut f = fx.facts(&wt);
    f.head = String::new();
    assert!(ArchiveDir::create(&archive_root(&fx), &f).is_err());
}

#[test]
fn summary_without_merge_base_has_no_diff_stat() {
    let fx = fixture("");
    let wt = fx.agent("work");
    let tree = git(&fx.main, &["rev-parse", "HEAD^{tree}"]);
    let lonely = git(&fx.main, &["commit-tree", tree.trim(), "-m", "unrelated"]);
    git(
        &fx.main,
        &["update-ref", "refs/heads/unrelated", lonely.trim()],
    );
    let mut f = fx.facts(&wt);
    f.base = Some("refs/heads/unrelated".into());
    let dir = slot(&fx, &f);
    let path = write_summary(&dir, &f, "x", &Tools::resolve()).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(v["diff_stat"].is_null(), "{v}");
}

#[test]
fn archives_never_overwrite() {
    let fx = fixture("");
    let wt = fx.agent("work");
    commit(&wt, "a.txt", "local");
    let f = fx.facts(&wt);
    let tools = Tools::resolve();

    // The same worktree archived twice at the same HEAD: two folders, both kept.
    let first = slot(&fx, &f);
    let second = slot(&fx, &f);
    assert_ne!(first.path(), second.path());
    let p1 = write_summary(&first, &f, "first", &tools).unwrap();
    let p2 = write_summary(&second, &f, "second", &tools).unwrap();
    let reason = |p: &Path| {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
        v["reason"].as_str().unwrap().to_owned()
    };
    assert_eq!(
        (reason(&p1), reason(&p2)),
        ("first".into(), "second".into())
    );

    // A name that is taken is an error, and the file there stays as it was.
    assert!(write_summary(&first, &f, "third", &tools).is_err());
    assert_eq!(reason(&p1), "first");
    assert!(write_new(first.path(), "summary.json", b"{}").is_err());
    assert_eq!(reason(&p1), "first");
}

#[test]
fn archive_write_is_atomic() {
    let fx = fixture("");
    let wt = fx.agent("work");
    commit(&wt, "a.txt", "local");
    let f = fx.facts(&wt);
    let tools = Tools::resolve();

    let dir = slot(&fx, &f);
    write_summary(&dir, &f, "first", &tools).unwrap();
    write_bundle(&dir, &f, &tools).unwrap().unwrap();
    // Only the finished files: no temp file or scratch repo is left behind.
    assert_eq!(files_in(dir.path()), vec!["head.bundle", "summary.json"]);

    // A folder that cannot be written: an error, and nothing half-written.
    let other = slot(&fx, &f);
    std::fs::set_permissions(other.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    assert!(write_summary(&other, &f, "x", &tools).is_err());
    assert!(write_bundle(&other, &f, &tools).is_err());
    std::fs::set_permissions(other.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(files_in(other.path()).is_empty());
    assert_eq!(files_in(dir.path()), vec!["head.bundle", "summary.json"]);
}
