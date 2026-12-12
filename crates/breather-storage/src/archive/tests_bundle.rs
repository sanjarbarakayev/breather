use super::tests::{commit, files_in, slot};
use super::*;
use crate::facts::tests::{fixture, git, with_submodule};
use crate::verdict::{Reason, Verdict, judge};

#[test]
fn bundle_restores_unmerged_commits() {
    let fx = fixture("");
    let wt = fx.agent("work");
    commit(&wt, "a.txt", "local only 1");
    let head = commit(&wt, "b.txt", "local only 2");
    let f = fx.facts(&wt);
    assert!(f.detached);
    let dir = slot(&fx, &f);
    let bundle = write_bundle(&dir, &f, &Tools::resolve())
        .unwrap()
        .expect("unmerged commits are bundled");
    assert_eq!(bundle, dir.path().join("head.bundle"));

    // The bundle holds only what base lacks, so restore on top of a fresh clone.
    git(
        &fx.root,
        &[
            "clone",
            "-q",
            fx.root.join("origin.git").to_str().unwrap(),
            "restore",
        ],
    );
    let restore = fx.root.join("restore");
    git(&restore, &["fetch", "-q", bundle.to_str().unwrap(), "HEAD"]);
    assert_eq!(git(&restore, &["rev-parse", "FETCH_HEAD"]).trim(), head);
    assert_eq!(
        git(&restore, &["log", "-1", "--format=%s", &head]).trim(),
        "local only 2"
    );
}

#[test]
fn bundle_keeps_branch_ref() {
    let fx = fixture("");
    let wt = fx.worktree(
        "acme/.claude/worktrees/feat",
        &["-b", "feature/x", "origin/main"],
    );
    let head = commit(&wt, "a.txt", "on a branch");
    let f = fx.facts(&wt);
    let bundle = write_bundle(&slot(&fx, &f), &f, &Tools::resolve())
        .unwrap()
        .unwrap();
    let heads = git(
        &fx.main,
        &["bundle", "list-heads", bundle.to_str().unwrap()],
    );
    assert!(
        heads.contains(&format!("{head} refs/heads/feature/x")),
        "{heads}"
    );
}

#[test]
fn bundle_none_when_nothing_unmerged() {
    let fx = fixture("");
    let wt = fx.agent("done");
    let f = fx.facts(&wt);
    let dir = slot(&fx, &f);
    assert!(write_bundle(&dir, &f, &Tools::resolve()).unwrap().is_none());
    assert!(files_in(dir.path()).is_empty());
}

#[test]
fn bundle_refuses_moved_head() {
    let fx = fixture("");
    let wt = fx.agent("work");
    commit(&wt, "a.txt", "seen by the scan");
    let f = fx.facts(&wt);
    commit(&wt, "b.txt", "made after the scan");
    let dir = slot(&fx, &f);
    assert!(write_bundle(&dir, &f, &Tools::resolve()).is_err());
    assert!(files_in(dir.path()).is_empty());
}

#[test]
fn bundle_includes_reflog_only_commits() {
    let fx = fixture("");
    let wt = fx.agent("reset");
    let lost = commit(&wt, "a.txt", "only in the reflog");
    git(&wt, &["reset", "-q", "--hard", "HEAD~1"]);
    let f = fx.facts(&wt);
    assert!(f.in_base);
    let (verdict, reasons) = judge(&f, crate::facts::now_ms());
    assert_ne!(verdict, Verdict::Delete);
    assert!(reasons.contains(&Reason::ReflogOnly { commits: 1 }));

    let bundle = write_bundle(&slot(&fx, &f), &f, &Tools::resolve())
        .unwrap()
        .expect("reflog-only commits are bundled");
    let heads = git(
        &fx.main,
        &["bundle", "list-heads", bundle.to_str().unwrap()],
    );
    assert!(heads.contains(&lost), "{heads}");
    git(
        &fx.main,
        &["bundle", "verify", "-q", bundle.to_str().unwrap()],
    );
}

#[test]
fn bundle_writes_nothing_into_the_repo() {
    let fx = fixture("");
    let wt = fx.agent("work");
    commit(&wt, "a.txt", "local");
    let before = git(&fx.main, &["for-each-ref"]);
    let f = fx.facts(&wt);
    write_bundle(&slot(&fx, &f), &f, &Tools::resolve())
        .unwrap()
        .unwrap();
    assert_eq!(git(&fx.main, &["for-each-ref"]), before);
}

#[test]
fn submodule_with_unpushed_commits_refuses() {
    let fx = fixture("");
    with_submodule(&fx);
    let wt = fx.agent("sub");
    git(
        &wt,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "-q",
            "--init",
        ],
    );
    let f = fx.facts(&wt);
    assert!(
        judge(&f, crate::facts::now_ms())
            .1
            .contains(&Reason::Submodules { count: 1 })
    );
    let tools = Tools::resolve();
    // Checked out at a commit its remote has: nothing to lose.
    assert!(check_submodules(&f, &tools).is_ok());

    commit(&wt.join("lib"), "new.txt", "only in the submodule");
    assert!(check_submodules(&f, &tools).is_err());
    let dir = slot(&fx, &f);
    assert!(write_bundle(&dir, &f, &tools).is_err());
    assert!(files_in(dir.path()).is_empty());
}

#[test]
fn bundle_skips_amended_away_commits() {
    let fx = fixture("");
    let wt = fx.agent("amend");
    commit(&wt, "a.txt", "work");
    git(&wt, &["commit", "-q", "--amend", "-m", "work, reworded"]);
    let f = fx.facts(&wt);
    assert_eq!(f.reflog_only, 0);
    let bundle = write_bundle(&slot(&fx, &f), &f, &Tools::resolve())
        .unwrap()
        .unwrap();
    let heads = git(
        &fx.main,
        &["bundle", "list-heads", bundle.to_str().unwrap()],
    );
    assert!(heads.contains(&f.head), "{heads}");
    assert!(!heads.contains("refs/breather-archive/reflog"), "{heads}");
}
