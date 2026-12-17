//! The review's cases: nested repos, use by the repo or an app, look-alike paths, Stop.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::tests::{Lab, lab};
use super::tests_entries::{category, entry, with_app};
use super::*;
use crate::facts::tests::{git, write};
use crate::report::{CategoryKind, Skip};

fn skips(env: &Env, kind: CategoryKind, paths: &[&Path]) -> Vec<Option<Skip>> {
    let paths: Vec<PathBuf> = paths.iter().map(|p| p.to_path_buf()).collect();
    let r = remove(env, kind, &paths, false).unwrap();
    r.steps.iter().map(|s| s.skipped.clone()).collect()
}

/// `dist/` ignored too, committed, so build folders other than node_modules qualify.
fn ignore_dist(lab: &Lab) {
    let main = &lab.fx.main;
    write(&main.join(".gitignore"), "node_modules/\n.env\ndist/\n");
    git(main, &["commit", "-q", "-am", "ignore dist"]);
}

fn scanned_block(env: &Env, kind: CategoryKind, path: &Path) -> Option<Skip> {
    entry(category(&scan(env), kind), path).blocked.clone()
}

#[test]
fn a_worktree_inside_an_ignored_build_folder_is_kept() {
    let lab = lab();
    ignore_dist(&lab);
    let main = &lab.fx.main;
    git(main, &["worktree", "add", "-q", "-b", "gh-pages", "dist"]);
    write(&main.join("dist/wip.txt"), "uncommitted");
    let env = lab.env();
    let dist = main.join("dist");

    assert_eq!(
        scanned_block(&env, CategoryKind::BuildOutput, &dist),
        Some(Skip::NestedRepo)
    );
    assert_eq!(
        skips(&env, CategoryKind::BuildOutput, &[&dist]),
        [Some(Skip::NestedRepo)]
    );
    assert!(dist.join("wip.txt").exists());
}

#[test]
fn a_nested_repo_anywhere_near_the_top_is_kept() {
    let lab = lab();
    ignore_dist(&lab);
    let main = &lab.fx.main;
    let inner = main.join("dist/site/docs");
    std::fs::create_dir_all(&inner).unwrap();
    git(&inner, &["init", "-q"]);
    let env = lab.env();
    let cache = env.library_caches.join("cloned");
    std::fs::create_dir_all(cache.join("repo/.git")).unwrap();

    assert_eq!(
        skips(&env, CategoryKind::BuildOutput, &[&main.join("dist")]),
        [Some(Skip::NestedRepo)]
    );
    assert_eq!(
        skips(&env, CategoryKind::LibraryCaches, &[&cache]),
        [Some(Skip::NestedRepo)]
    );
    assert!(inner.join(".git").exists() && cache.exists());
}

#[test]
fn a_process_in_the_repo_holds_its_build_folders() {
    let lab = lab();
    let main = &lab.fx.main;
    let modules = main.join("node_modules");
    write(&modules.join("a.js"), "x");
    lab.set_procs(&[main]);
    let env = lab.env();

    assert_eq!(
        scanned_block(&env, CategoryKind::BuildOutput, &modules),
        Some(Skip::InUse)
    );
    assert_eq!(
        skips(&env, CategoryKind::BuildOutput, &[&modules]),
        [Some(Skip::InUse)]
    );
    assert!(modules.exists());
}

#[test]
fn an_open_file_or_a_running_app_holds_its_cache() {
    let lab = lab();
    let apps = with_app(&lab, "com.example.notes", "Notes");
    let mut env = lab.env();
    env.app_dirs = vec![apps.clone()];
    let open = env.library_caches.join("open");
    write(&open.join("db/file"), "x");
    let notes = env.library_caches.join("com.example.notes");
    write(&notes.join("blob"), "x");
    let derived = env.derived_data.join("App-abc");
    write(&derived.join("Build/x"), "x");
    let binary = apps.join("Notes.app/Contents/MacOS/Notes");
    lab.set_procs(&[&open.join("db/file"), &binary, &derived.join("Build/x")]);

    let running = Some(Skip::AppRunning {
        app: "Notes".into(),
    });
    assert_eq!(
        scanned_block(&env, CategoryKind::LibraryCaches, &notes),
        running
    );
    assert_eq!(
        skips(&env, CategoryKind::LibraryCaches, &[&open, &notes]),
        [Some(Skip::InUse), running]
    );
    assert_eq!(
        skips(&env, CategoryKind::DerivedData, &[&derived]),
        [Some(Skip::InUse)]
    );
    assert!(open.exists() && notes.exists() && derived.exists());
}

#[test]
fn look_alike_paths_are_refused() {
    let lab = lab();
    let env = lab.env();
    let evil = lab.home.join("Library/CachesEvil/app");
    write(&evil.join("f"), "x");
    let real = env.library_caches.join("app");
    write(&real.join("f"), "x");
    // A case variant of the root: the same folder on APFS, not the canonical spelling.
    let variant = lab.home.join("Library/caches/app");

    for path in [&evil, &variant] {
        let got = skips(&env, CategoryKind::LibraryCaches, &[path]);
        assert!(
            matches!(got[..], [Some(Skip::NotAllowed | Skip::Gone)]),
            "{path:?}: {got:?}"
        );
    }
    assert!(evil.join("f").exists() && real.join("f").exists());
}

#[test]
fn stop_abandons_the_current_path_and_skips_the_rest() {
    let lab = lab();
    let mut env = lab.env();
    let first = env.library_caches.join("first");
    for n in 0..6 {
        write(&first.join(format!("d{n}/f")), "x");
    }
    let second = env.library_caches.join("second");
    write(&second.join("f"), "x");
    // Two checks pass, then the delete stops after a few entries.
    let calls = Rc::new(AtomicUsize::new(0));
    let seen = Rc::clone(&calls);
    env.stopped = Box::new(move || seen.fetch_add(1, Ordering::SeqCst) >= 4);

    let r = remove(
        &env,
        CategoryKind::LibraryCaches,
        &[first.clone(), second.clone()],
        false,
    )
    .unwrap();
    assert_eq!(r.steps[0].skipped, Some(Skip::Stopped));
    assert!(r.steps[0].freed_measured.is_some());
    assert_eq!(r.steps[1].skipped, Some(Skip::Stopped));
    assert!(first.exists() && second.exists());
    assert!(calls.load(Ordering::SeqCst) > 4);
}

#[test]
fn swiftpm_checkouts_do_not_hold_derived_data() {
    let lab = lab();
    let env = lab.env();
    let project = env.derived_data.join("App-abc");
    std::fs::create_dir_all(project.join("SourcePackages/checkouts/swift-log/.git")).unwrap();
    let other = env.derived_data.join("Other-def");
    std::fs::create_dir_all(other.join("Build/vendored/.git")).unwrap();
    // The same layout in a cache is still a nested repo.
    let cache = env.library_caches.join("tool");
    std::fs::create_dir_all(cache.join("SourcePackages/checkouts/x/.git")).unwrap();

    assert_eq!(
        scanned_block(&env, CategoryKind::DerivedData, &project),
        None
    );
    assert_eq!(
        skips(&env, CategoryKind::DerivedData, &[&project, &other]),
        [None, Some(Skip::NestedRepo)]
    );
    assert_eq!(
        skips(&env, CategoryKind::LibraryCaches, &[&cache]),
        [Some(Skip::NestedRepo)]
    );
    assert!(!project.exists() && other.exists() && cache.exists());
}

#[test]
fn a_stop_while_lsof_runs_is_recorded_as_stopped() {
    let lab = lab();
    let mark = lab.marks.join("lsof");
    // Killed by the stop: no output, a failed run.
    lab.fake("lsof", &format!("touch '{}'\nexit 1", mark.display()));
    let mut env = lab.env();
    env.stopped = Box::new(move || mark.exists());
    let cache = env.library_caches.join("app");
    write(&cache.join("f"), "x");

    assert_eq!(
        skips(&env, CategoryKind::LibraryCaches, &[&cache]),
        [Some(Skip::Stopped)]
    );
    assert!(cache.exists());
}

fn node_modules(lab: &Lab) -> PathBuf {
    let modules = lab.fx.main.join("node_modules");
    write(&modules.join("a.js"), "x");
    modules
}

#[test]
fn a_checkout_at_or_above_home_keeps_its_build_folders() {
    let lab = lab();
    let modules = node_modules(&lab);
    for home in [lab.fx.main.clone(), lab.fx.main.join("sub")] {
        std::fs::create_dir_all(&home).unwrap();
        let mut env = lab.env();
        env.home = home;
        assert_eq!(
            skips(&env, CategoryKind::BuildOutput, &[&modules]),
            [Some(Skip::NotAllowed)]
        );
        assert!(modules.exists());
    }
}

#[test]
fn an_unreadable_home_keeps_build_folders_and_caches() {
    let lab = lab();
    let modules = node_modules(&lab);
    let cache = lab.fx.main.join("node_modules/.vite");
    write(&cache.join("deps/a.js"), "x");
    super::tests::age(&cache);
    let mut env = lab.env();
    env.home = lab.fx.root.join("no-such-home");

    assert_eq!(
        skips(&env, CategoryKind::BuildOutput, &[&modules]),
        [Some(Skip::NotAllowed)]
    );
    clean(&env, false);
    assert!(cache.exists() && modules.exists());
}

#[test]
fn a_checkout_at_home_keeps_its_build_caches() {
    let lab = lab();
    let cache = lab.fx.main.join("node_modules/.vite");
    write(&cache.join("deps/a.js"), "x");
    super::tests::age(&cache);
    let mut env = lab.env();
    env.home = lab.fx.main.clone();

    clean(&env, false);
    assert!(cache.exists());
}

#[test]
fn a_folder_directly_in_a_root_is_not_removable() {
    let lab = lab();
    let modules = node_modules(&lab);
    let mut env = lab.env();
    env.dev_roots = vec![lab.fx.main.clone()];

    assert_eq!(
        skips(&env, CategoryKind::BuildOutput, &[&modules]),
        [Some(Skip::NotAllowed)]
    );
    assert!(modules.exists());
}

#[test]
fn a_second_configured_root_works() {
    let lab = lab();
    let modules = node_modules(&lab);
    let other = lab.fx.root.join("other-root");
    std::fs::create_dir_all(&other).unwrap();
    let mut env = lab.env();
    env.dev_roots = vec![other, lab.fx.root.clone()];

    assert_eq!(skips(&env, CategoryKind::BuildOutput, &[&modules]), [None]);
    assert!(!modules.exists());
}

#[test]
fn nested_roots_work() {
    let lab = lab();
    let modules = node_modules(&lab);
    let mut env = lab.env();
    env.dev_roots = vec![lab.fx.root.clone(), lab.fx.main.clone()];

    assert_eq!(skips(&env, CategoryKind::BuildOutput, &[&modules]), [None]);
    assert!(!modules.exists());
}
