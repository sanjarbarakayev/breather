use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::*;
use crate::facts::tests::{Fixture, fixture, git, write};
use crate::report::{Outcome, Skip, StepKind, StepResult, WorktreeRow};
use crate::tools::Tool;
use crate::verdict::{Reason, Verdict};

pub(super) const GB: u64 = 1 << 30;

/// A fixture repo plus a temp HOME, fake tools on their own dir, a disk gauge
/// read from a file and process cwds read from a file.
pub(super) struct Lab {
    pub(super) fx: Fixture,
    pub(super) home: PathBuf,
    pub(super) bin: PathBuf,
    pub(super) marks: PathBuf,
    free: PathBuf,
    procs: PathBuf,
}

pub(super) fn lab() -> Lab {
    let fx = fixture("node_modules/\n.env\n");
    let home = fx.root.join("home");
    let bin = fx.root.join("bin");
    let marks = fx.root.join("marks");
    for d in [&home, &bin, &marks] {
        std::fs::create_dir_all(d).unwrap();
    }
    let real = crate::tools::Tools::resolve();
    for tool in [Tool::Git, Tool::Du, Tool::Tar] {
        let target = real.path(tool).unwrap();
        std::os::unix::fs::symlink(target, bin.join(tool.name())).unwrap();
    }
    let lab = Lab {
        free: fx.root.join("free"),
        procs: fx.root.join("procs"),
        fx,
        home,
        bin,
        marks,
    };
    lab.set_free(10 * GB);
    lab.set_procs(&[]);
    lab.fake("lsof", &format!("cat '{}'", lab.procs.display()));
    lab.fake(
        "pnpm",
        &format!(
            "case \"$1 $2\" in\n  'store path') echo '{}' ;;\n  'store prune') touch '{}/pnpm' ;;\nesac",
            lab.home.join("pnpm-store").display(),
            lab.marks.display()
        ),
    );
    lab.fake("npm", &format!("touch '{}/npm'", lab.marks.display()));
    lab
}

impl Lab {
    pub(super) fn fake(&self, name: &str, body: &str) {
        let path = self.bin.join(name);
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    pub(super) fn unfake(&self, name: &str) {
        std::fs::remove_file(self.bin.join(name)).unwrap();
    }

    pub(super) fn set_free_unreadable(&self) {
        std::fs::write(&self.free, "statvfs failed").unwrap();
    }

    pub(super) fn set_free(&self, bytes: u64) {
        std::fs::write(&self.free, bytes.to_string()).unwrap();
    }

    /// A script line that sets the gauge, for fake tools that "free" space.
    pub(super) fn frees_to(&self, bytes: u64) -> String {
        format!("echo {bytes} > '{}'", self.free.display())
    }

    pub(super) fn set_procs(&self, cwds: &[&Path]) {
        let mut text = String::from("p1\nn/nonexistent-cwd\n");
        for c in cwds {
            text.push_str(&format!("p2\nn{}\n", c.display()));
        }
        std::fs::write(&self.procs, text).unwrap();
    }

    pub(super) fn archive_root(&self) -> PathBuf {
        self.home.join(".breather/storage/archive")
    }

    pub(super) fn env(&self) -> Env {
        let free = self.free.clone();
        let mut env = Env::for_home(&self.home);
        env.dev_roots = vec![self.fx.root.clone()];
        env.extra_roots = vec![];
        env.tools = crate::tools::Tools::resolve_in(std::slice::from_ref(&self.bin));
        env.free_space = Box::new(move || {
            std::fs::read_to_string(&free)
                .ok()
                .and_then(|s| s.trim().parse().ok())
        });
        env.step_timeout = Duration::from_secs(20);
        env
    }

    /// A merged, clean agent worktree.
    pub(super) fn done(&self, name: &str) -> PathBuf {
        self.fx.agent(name)
    }

    pub(super) fn marked(&self, tool: &str) -> bool {
        self.marks.join(tool).exists()
    }
}

pub(super) fn step(r: &Report, kind: StepKind) -> &StepResult {
    r.steps
        .iter()
        .find(|s| s.kind == kind)
        .unwrap_or_else(|| panic!("no {kind:?} step in {:#?}", r.steps))
}

pub(super) fn row<'a>(r: &'a Report, path: &Path) -> &'a WorktreeRow {
    let path = path.to_string_lossy();
    r.worktrees
        .iter()
        .find(|w| w.path == path)
        .unwrap_or_else(|| panic!("no row for {path} in {:#?}", r.worktrees))
}

fn listing(root: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let e = e.unwrap();
            let meta = std::fs::symlink_metadata(e.path()).unwrap();
            out.push((e.path().to_string_lossy().into_owned(), meta.len()));
            if meta.is_dir() {
                stack.push(e.path());
            }
        }
    }
    out.sort();
    out
}

pub(super) fn age(dir: &Path) {
    let old = std::time::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                std::fs::File::options()
                    .write(true)
                    .open(&p)
                    .unwrap()
                    .set_modified(old)
                    .unwrap();
            }
        }
    }
}

#[test]
fn dry_run_changes_nothing() {
    let lab = lab();
    let done = lab.done("done");
    let cache = lab.fx.main.join(".next/cache");
    write(&cache.join("webpack/old.pack"), "x");
    age(&cache);
    let before = listing(&lab.fx.root);

    let r = clean(&lab.env(), true);

    assert_eq!(listing(&lab.fx.root), before);
    assert_eq!(r.kind, RunKind::DryRun);
    assert!(!lab.archive_root().exists());
    assert_eq!(row(&r, &done).outcome, Some(Outcome::WouldRemove));
    for kind in [StepKind::PnpmStorePrune, StepKind::NpmCacheClean] {
        assert_eq!(step(&r, kind).skipped, Some(Skip::DryRun));
    }
    let caches = step(&r, StepKind::BuildCaches);
    assert_eq!(caches.paths, vec![cache.to_string_lossy().into_owned()]);
    assert_eq!(caches.skipped, Some(Skip::DryRun));
}

#[test]
fn clean_removes_only_delete_verdicts() {
    let lab = lab();
    let done = lab.done("done");
    let dirty = lab.done("dirty");
    write(&dirty.join("notes.txt"), "mine");
    let other = lab
        .fx
        .worktree("elsewhere/side", &["--detach", "origin/main"]);

    let r = clean(&lab.env(), false);

    assert!(!done.exists());
    assert!(dirty.exists() && other.exists() && lab.fx.main.exists());
    let Some(Outcome::Removed { archive, .. }) = &row(&r, &done).outcome else {
        panic!("{:#?}", row(&r, &done));
    };
    assert!(Path::new(archive).join("summary.json").is_file());
    assert_eq!(row(&r, &dirty).outcome, None);
    assert_eq!(row(&r, &other).verdict, Verdict::Keep);
    assert_eq!(row(&r, &other).outcome, None);
    let listed = git(&lab.fx.main, &["worktree", "list", "--porcelain"]);
    assert!(!listed.contains(done.to_str().unwrap()));
    assert!(lab.marked("pnpm") && lab.marked("npm"));
}

#[test]
fn recheck_refuses_dirty_after_scan() {
    let lab = lab();
    let done = lab.done("done");
    let env = lab.env();
    let scanned = scan(&env);
    assert_eq!(row(&scanned, &done).verdict, Verdict::Delete);

    write(&done.join("late.txt"), "written after the scan");
    let r = clean_after(&env, &scanned, false);

    assert!(done.join("late.txt").exists());
    assert!(!lab.archive_root().exists());
    match &row(&r, &done).outcome {
        Some(Outcome::Refused { reasons, .. }) => {
            assert!(
                reasons.contains(&Reason::Uncommitted { files: 1 }),
                "{reasons:?}"
            )
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn recheck_refuses_process_inside() {
    let lab = lab();
    let done = lab.done("done");
    let env = lab.env();
    let scanned = scan(&env);
    assert_eq!(row(&scanned, &done).verdict, Verdict::Delete);

    lab.set_procs(&[&done.join("src")]);
    let r = clean_after(&env, &scanned, false);

    assert!(done.exists());
    match &row(&r, &done).outcome {
        Some(Outcome::Refused { reasons, .. }) => {
            assert!(reasons.contains(&Reason::ProcessInside), "{reasons:?}")
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn archive_failure_blocks_removal() {
    let lab = lab();
    let done = lab.done("done");
    let mut env = lab.env();
    // A file where the archive folder should be: every archive write fails.
    let blocker = lab.home.join("archive-is-a-file");
    std::fs::write(&blocker, "").unwrap();
    env.archive_root = blocker;

    let r = clean(&env, false);

    assert!(done.exists());
    assert!(matches!(
        row(&r, &done).outcome,
        Some(Outcome::ArchiveFailed { .. })
    ));
    let listed = git(&lab.fx.main, &["worktree", "list", "--porcelain"]);
    assert!(listed.contains(done.to_str().unwrap()));
}

#[test]
fn missing_tool_skips_step() {
    let lab = lab();
    lab.unfake("pnpm");

    let r = clean(&lab.env(), false);

    assert_eq!(
        step(&r, StepKind::PnpmStorePrune).skipped,
        Some(Skip::MissingTool {
            tool: "pnpm".into()
        })
    );
    assert_eq!(step(&r, StepKind::NpmCacheClean).skipped, None);
    assert!(lab.marked("npm"));
    assert_eq!(
        step(&r, StepKind::Docker).skipped,
        Some(Skip::MissingTool {
            tool: "docker".into()
        })
    );
}

#[test]
fn timeout_skips_step() {
    let lab = lab();
    lab.fake("pnpm", "sleep 30");
    lab.fake("docker", "case \"$1\" in info) exit 1 ;; esac");
    let mut env = lab.env();
    env.step_timeout = Duration::from_secs(5);

    let scanned = scan(&env);
    let start = Instant::now();
    let r = clean_after(&env, &scanned, false);

    assert!(start.elapsed() < Duration::from_secs(25));
    assert_eq!(
        step(&r, StepKind::PnpmStorePrune).skipped,
        Some(Skip::Timeout {
            tool: "pnpm".into()
        })
    );
    assert!(lab.marked("npm"), "{:?}", step(&r, StepKind::NpmCacheClean));
    assert_eq!(
        step(&r, StepKind::Docker).skipped,
        Some(Skip::DockerNotRunning)
    );
}

#[test]
fn stops_when_free_above_40gb() {
    let lab = lab();
    let done = lab.done("done");
    let cache = lab.fx.main.join(".next/cache");
    write(&cache.join("old.pack"), "x");
    age(&cache);
    lab.set_free(39 * GB);
    lab.fake(
        "pnpm",
        &format!(
            "case \"$1 $2\" in 'store prune') touch '{}/pnpm'; {} ;; esac",
            lab.marks.display(),
            lab.frees_to(41 * GB)
        ),
    );

    let r = clean(&lab.env(), false);

    assert!(lab.marked("pnpm"));
    assert!(!lab.marked("npm"));
    // Safe worktrees go on every clean, whatever the free space.
    assert!(!done.exists());
    assert!(matches!(
        row(&r, &done).outcome,
        Some(Outcome::Removed { .. })
    ));
    assert_eq!(step(&r, StepKind::Worktrees).skipped, None);
    assert!(cache.exists());
    for kind in [
        StepKind::NpmCacheClean,
        StepKind::BuildCaches,
        StepKind::Docker,
        StepKind::DerivedData,
        StepKind::Lighten,
    ] {
        assert_eq!(step(&r, kind).skipped, Some(Skip::EnoughFree), "{kind:?}");
    }
    assert_eq!(r.free_before, Some(39 * GB));
    assert_eq!(r.free_after, Some(41 * GB));
}

#[test]
fn unreadable_disk_is_unmeasured_and_below_the_stop() {
    let lab = lab();
    let done = lab.done("done");
    let cache = lab.fx.main.join(".next/cache");
    write(&cache.join("old.pack"), "x");
    age(&cache);
    lab.set_free_unreadable();

    let r = clean(&lab.env(), false);

    assert_eq!(r.free_before, None);
    assert_eq!(step(&r, StepKind::PnpmStorePrune).freed_measured, None);
    assert_eq!(step(&r, StepKind::PnpmStorePrune).skipped, None);
    assert!(matches!(
        row(&r, &done).outcome,
        Some(Outcome::Removed {
            freed_measured: None,
            ..
        })
    ));
    assert_eq!(step(&r, StepKind::Worktrees).freed_measured, None);
    // Unknown free space counts as below 40 GB: the caches still go.
    assert!(!cache.exists());
    assert_eq!(step(&r, StepKind::BuildCaches).freed_measured, None);
}

#[test]
fn worktree_step_freed_is_the_sum_of_its_rows() {
    let lab = lab();
    let a = lab.done("a");
    let b = lab.done("b");
    let mut env = lab.env();
    let scanned = scan(&env);
    // Every reading reports 1 KiB more: gaps between rows would show in a step-wide delta.
    let ticks = std::cell::Cell::new(10 * GB);
    env.free_space = Box::new(move || {
        ticks.set(ticks.get() + 1024);
        Some(ticks.get())
    });

    let r = clean_after(&env, &scanned, false);

    let freed = |p: &Path| match &row(&r, p).outcome {
        Some(Outcome::Removed { freed_measured, .. }) => freed_measured.unwrap(),
        other => panic!("{other:?}"),
    };
    assert_eq!(
        step(&r, StepKind::Worktrees).freed_measured,
        Some(freed(&a) + freed(&b))
    );
}

#[test]
fn freed_is_measured_not_du() {
    let lab = lab();
    let done = lab.done("done");
    write(
        &done.join("node_modules/pkg/index.js"),
        &"x".repeat(64 * 1024),
    );
    lab.fake(
        "pnpm",
        &format!(
            "case \"$1 $2\" in 'store prune') {} ;; esac",
            lab.frees_to(12 * GB)
        ),
    );

    let r = clean(&lab.env(), false);

    assert_eq!(
        step(&r, StepKind::PnpmStorePrune).freed_measured,
        Some(2 * GB as i64)
    );
    let wt = row(&r, &done);
    assert!(wt.size_estimate > 0);
    assert!(matches!(
        wt.outcome,
        Some(Outcome::Removed {
            freed_measured: Some(0),
            ..
        })
    ));
    assert_eq!(step(&r, StepKind::Worktrees).freed_measured, Some(0));
    assert_eq!(r.free_before, Some(10 * GB));
    assert_eq!(r.free_after, Some(12 * GB));
}

#[test]
fn automatic_remove_refuses_a_commit_made_after_the_recheck() {
    let lab = lab();
    let done = lab.done("done");
    let real_git = crate::tools::Tools::resolve().git.unwrap();
    let once = lab.marks.join("git-once");
    // The summary's `merge-base <base> <head>` runs after the recheck: commit on the detached HEAD there.
    lab.fake(
        "git",
        &format!(
            "'{git}' \"$@\"; s=$?\ncase \" $* \" in *' merge-base '*) case \" $* \" in *--is-ancestor*) ;; *) [ -e '{once}' ] || {{ touch '{once}'; GIT_AUTHOR_NAME=T GIT_AUTHOR_EMAIL=t@example.invalid GIT_COMMITTER_NAME=T GIT_COMMITTER_EMAIL=t@example.invalid '{git}' -C '{wt}' commit -q --allow-empty -m late; }} ;; esac ;; esac\nexit $s",
            git = real_git.display(),
            once = once.display(),
            wt = done.display(),
        ),
    );

    let r = clean(&lab.env(), false);

    assert!(
        lab.marks.join("git-once").exists(),
        "the late commit never ran"
    );
    assert!(done.exists(), "{:#?}", row(&r, &done).outcome);
    assert!(
        matches!(
            row(&r, &done).outcome,
            Some(Outcome::ChangedWhileArchiving { .. })
        ),
        "{:#?}",
        row(&r, &done).outcome
    );
}

#[test]
fn automatic_remove_bundles_a_squash_merged_head() {
    let lab = lab();
    let wt = lab.done("squashed");
    write(&wt.join("feature.txt"), "feature\n");
    git(&wt, &["add", "feature.txt"]);
    git(&wt, &["commit", "-q", "-m", "feature"]);
    let head = git(&wt, &["rev-parse", "HEAD"]).trim().to_owned();
    // The same patch lands on main as another commit: `git cherry` says `-`, HEAD is no ancestor.
    git(&lab.fx.main, &["cherry-pick", "-x", &head]);
    let ancestor = std::process::Command::new("git")
        .args([
            "-C",
            lab.fx.main.to_str().unwrap(),
            "merge-base",
            "--is-ancestor",
            &head,
            "main",
        ])
        .status()
        .unwrap();
    assert!(!ancestor.success(), "the fixture needs a non-ancestor HEAD");
    git(&lab.fx.main, &["push", "-q", "origin", "main"]);

    let r = clean(&lab.env(), false);

    let Some(Outcome::Removed { archive, .. }) = &row(&r, &wt).outcome else {
        panic!("{:#?}", row(&r, &wt));
    };
    let bundle = Path::new(archive).join("head.bundle");
    assert!(bundle.is_file(), "no bundle for a non-ancestor HEAD");
    let heads = git(
        &lab.fx.main,
        &["bundle", "list-heads", bundle.to_str().unwrap()],
    );
    assert!(heads.contains(&head), "{heads}");
}
