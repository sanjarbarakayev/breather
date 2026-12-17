use std::path::{Path, PathBuf};

use super::tests::{GB, Lab, lab};
use super::tests_entries::with_app;
use super::*;
use crate::facts::tests::{git, write};
use crate::report::{CategoryKind, Skip, StepKind};
use crate::tools::Tool;

fn run(env: &Env, kind: CategoryKind, paths: &[&Path]) -> Report {
    let paths: Vec<PathBuf> = paths.iter().map(|p| p.to_path_buf()).collect();
    remove(env, kind, &paths, false).expect("a remove report")
}

const DAY_MS: i64 = 86_400_000;

/// The clock is moved 30 days ahead, so everything already on disk counts as old.
fn in_30_days(env: &mut Env) -> i64 {
    let now = crate::facts::now_ms() + 30 * DAY_MS;
    env.clock = Box::new(move || now);
    now
}

/// Writes `path` as of the day before `now`.
fn touch_at(path: &Path, now: i64) {
    write(path, "new");
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis((now - DAY_MS) as u64);
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(at).unwrap();
}

fn bulk(env: &Env, kind: CategoryKind, path: &Path) -> Option<Skip> {
    let r = remove(env, kind, &[path.to_path_buf()], true).unwrap();
    r.steps[0].skipped.clone()
}

#[test]
fn a_bulk_removal_skips_a_cache_touched_since_the_scan() {
    let lab = lab();
    let mut env = lab.env();
    let used = cache(&env, "used");
    let idle = cache(&env, "idle");
    let now = in_30_days(&mut env);
    touch_at(&used.join("blob"), now);

    assert_eq!(
        bulk(&env, CategoryKind::LibraryCaches, &used),
        Some(Skip::Recent)
    );
    assert!(used.join("blob").exists());
    assert_eq!(bulk(&env, CategoryKind::LibraryCaches, &idle), None);
    assert!(!idle.exists());
    // One folder picked by hand goes whatever its age.
    assert_eq!(
        run(&env, CategoryKind::LibraryCaches, &[&used]).steps[0].skipped,
        None
    );
}

#[test]
fn a_bulk_removal_skips_build_output_of_a_repo_touched_since_the_scan() {
    let lab = lab();
    let mut env = lab.env();
    let modules = lab.fx.main.join("node_modules");
    write(&modules.join("a.js"), "x");
    let now = in_30_days(&mut env);
    touch_at(&lab.fx.main.join("notes.txt"), now);

    assert_eq!(
        bulk(&env, CategoryKind::BuildOutput, &modules),
        Some(Skip::Recent)
    );
    assert!(modules.exists());

    std::fs::remove_file(lab.fx.main.join("notes.txt")).unwrap();
    assert_eq!(bulk(&env, CategoryKind::BuildOutput, &modules), None);
    assert!(!modules.exists());
}

/// A git that runs `hook` when the age check reads the last commit.
fn git_hooked_on_the_age_check(lab: &Lab, hook: &str) {
    let real = crate::tools::Tools::resolve();
    let real = real.path(Tool::Git).unwrap().display().to_string();
    lab.fake(
        "git",
        &format!("case \" $* \" in *' log -1 '*) {hook} ;; esac\nexec '{real}' \"$@\""),
    );
}

/// `node_modules` of a repo nothing touched for 30 days.
fn idle_modules(lab: &Lab) -> (Env, PathBuf) {
    let mut env = lab.env();
    let modules = lab.fx.main.join("node_modules");
    write(&modules.join("a.js"), "x");
    in_30_days(&mut env);
    (env, modules)
}

#[test]
fn a_process_that_starts_during_the_age_check_keeps_the_folder() {
    let lab = lab();
    let procs = lab.fx.root.join("procs");
    let busy = lab.fx.root.join("procs-busy");
    lab.set_procs(&[&lab.fx.main]);
    std::fs::copy(&procs, &busy).unwrap();
    lab.set_procs(&[]);
    // Starts during the final check's age read: the second one.
    let seen = lab.fx.root.join("age-reads");
    git_hooked_on_the_age_check(
        &lab,
        &format!(
            "echo x >>'{seen}'; [ $(wc -l <'{seen}') -eq 2 ] && cp '{}' '{}'",
            busy.display(),
            procs.display(),
            seen = seen.display()
        ),
    );
    let (env, modules) = idle_modules(&lab);

    assert_eq!(
        bulk(&env, CategoryKind::BuildOutput, &modules),
        Some(Skip::InUse)
    );
    assert!(modules.exists());
}

#[test]
fn a_bulk_removal_keeps_a_folder_whose_age_cannot_be_read() {
    let lab = lab();
    git_hooked_on_the_age_check(&lab, "exit 1");
    let (env, modules) = idle_modules(&lab);

    assert_eq!(
        bulk(&env, CategoryKind::BuildOutput, &modules),
        Some(Skip::Recent)
    );
    assert!(modules.exists());
}

#[test]
fn a_folder_swapped_during_the_final_check_is_left_alone() {
    let lab = lab();
    let mut env = lab.env();
    let dir = cache(&env, "swapped");
    let (checked, moved) = (dir.clone(), lab.fx.root.join("moved"));
    // Each check asks `stopped` twice: the fourth call ends the final one.
    let calls = std::cell::Cell::new(0);
    env.stopped = Box::new(move || {
        calls.set(calls.get() + 1);
        if calls.get() == 4 {
            std::fs::rename(&checked, &moved).unwrap();
            write(&checked.join("keep"), "mine");
        }
        false
    });

    let r = run(&env, CategoryKind::LibraryCaches, &[&dir]);
    assert_eq!(r.steps[0].skipped, Some(Skip::RemoveFailed));
    assert!(dir.join("keep").exists());
}

/// The one step's skip; the path is left in place whenever it is refused.
fn refused(env: &Env, kind: CategoryKind, path: &Path) -> Option<Skip> {
    let r = run(env, kind, &[path]);
    assert_eq!(r.kind, RunKind::Remove);
    assert_eq!(r.steps.len(), 1);
    let s = &r.steps[0];
    assert_eq!(s.kind, StepKind::Remove);
    assert_eq!(s.freed_measured, None, "{s:?}");
    s.skipped.clone()
}

fn cache(env: &Env, name: &str) -> PathBuf {
    let dir = env.library_caches.join(name);
    write(&dir.join("blob"), &"c".repeat(50_000));
    dir
}

#[test]
fn removes_an_allowed_cache_and_measures_it() {
    let lab = lab();
    let apps = with_app(&lab, "com.example.notes", "Notes");
    let mut env = lab.env();
    env.app_dirs = vec![apps];
    let dir = cache(&env, "com.example.notes");
    lab.set_free(7 * GB);

    let r = run(&env, CategoryKind::LibraryCaches, &[&dir]);

    assert!(!dir.exists());
    let s = &r.steps[0];
    assert_eq!(s.skipped, None, "{s:?}");
    // The gauge did not move: the measured figure is 0, never the du estimate.
    assert_eq!(s.freed_measured, Some(0));
    let e = s.entry.as_ref().expect("the removed entry");
    assert_eq!(e.label, "Notes");
    assert!(e.size.is_some_and(|b| b >= 50_000), "{e:?}");
    assert!(e.removable);
    assert_eq!((r.free_before, r.free_after), (Some(7 * GB), Some(7 * GB)));
    assert_eq!(r.categories[0].kind, CategoryKind::LibraryCaches);
}

#[test]
fn removes_an_ignored_build_folder_and_derived_data() {
    let lab = lab();
    let env = lab.env();
    let modules = lab.fx.main.join("node_modules");
    write(&modules.join("a/index.js"), "module");
    let project = env.derived_data.join("MyApp-abc");
    write(&project.join("Build/x"), "built");

    let build = run(&env, CategoryKind::BuildOutput, &[&modules]);
    assert_eq!(build.steps[0].skipped, None, "{:?}", build.steps);
    assert_eq!(
        build.steps[0].entry.as_ref().unwrap().label,
        "acme/node_modules"
    );
    assert!(!modules.exists());

    let derived = run(&env, CategoryKind::DerivedData, &[&project]);
    assert_eq!(derived.steps[0].skipped, None);
    assert_eq!(derived.steps[0].entry.as_ref().unwrap().label, "MyApp");
    assert!(!project.exists());
}

#[test]
fn refuses_a_symlink() {
    let lab = lab();
    let env = lab.env();
    let target = cache(&env, "real");
    let link = env.library_caches.join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    assert_eq!(
        refused(&env, CategoryKind::LibraryCaches, &link),
        Some(Skip::NotADirectory)
    );
    assert!(target.join("blob").exists());
}

#[test]
fn refuses_paths_outside_the_category_root() {
    let lab = lab();
    let env = lab.env();
    let outside = lab.home.join("Documents/keep");
    write(&outside.join("thesis.md"), "mine");
    let nested = cache(&env, "app").join("deeper");
    std::fs::create_dir(&nested).unwrap();
    let dotted = env.library_caches.join("../../Documents/keep");
    let derived = cache(&env, "not-derived");

    for (kind, path) in [
        (CategoryKind::LibraryCaches, &outside),
        (CategoryKind::LibraryCaches, &nested),
        (CategoryKind::LibraryCaches, &dotted),
        (CategoryKind::DerivedData, &derived),
    ] {
        assert_eq!(
            refused(&env, kind, path),
            Some(Skip::NotAllowed),
            "{path:?}"
        );
    }
    assert!(outside.join("thesis.md").exists());
    assert!(nested.exists() && derived.exists());
}

#[test]
fn refuses_playwright_browsers() {
    let lab = lab();
    let env = lab.env();
    let pw = cache(&env, "ms-playwright");
    assert_eq!(
        refused(&env, CategoryKind::LibraryCaches, &pw),
        Some(Skip::NotAllowed)
    );
    assert!(pw.exists());
}

#[test]
fn refuses_tracked_or_misplaced_build_folders() {
    let lab = lab();
    let env = lab.env();
    let main = &lab.fx.main;
    let dist = main.join("dist");
    write(&dist.join("app.js"), "built");
    git(main, &["add", "dist/app.js"]);
    git(main, &["commit", "-q", "-m", "dist"]);
    let forced = main.join("node_modules");
    write(&forced.join("patched.js"), "kept");
    git(main, &["add", "-f", "node_modules/patched.js"]);
    git(main, &["commit", "-q", "-m", "patch"]);
    // Not a LIGHTEN_DIRS name, and a build folder of a linked worktree.
    let src = main.join("src");
    write(&src.join("main.rs"), "fn main() {}");
    let wt = lab.done("wt");
    let wt_modules = wt.join("node_modules");
    write(&wt_modules.join("x.js"), "x");

    for (path, skip) in [
        (&dist, Skip::Tracked),
        (&forced, Skip::Tracked),
        (&src, Skip::NotAllowed),
        (&wt_modules, Skip::NotAllowed),
    ] {
        assert_eq!(
            refused(&env, CategoryKind::BuildOutput, path),
            Some(skip),
            "{path:?}"
        );
        assert!(path.exists());
    }
}

#[test]
fn refuses_a_folder_in_use() {
    let lab = lab();
    let env = lab.env();
    let busy = cache(&env, "busy");
    lab.set_procs(&[&busy]);
    assert_eq!(
        refused(&env, CategoryKind::LibraryCaches, &busy),
        Some(Skip::InUse)
    );
    lab.unfake("lsof");
    assert_eq!(
        refused(&env, CategoryKind::LibraryCaches, &busy),
        Some(Skip::ProcessesUnreadable)
    );
    assert!(busy.join("blob").exists());
}

#[test]
fn gone_paths_are_skipped_and_the_rest_still_run() {
    let lab = lab();
    let env = lab.env();
    let gone = env.library_caches.join("gone");
    let real = cache(&env, "real");
    let r = run(&env, CategoryKind::LibraryCaches, &[&gone, &real]);
    assert_eq!(r.steps[0].skipped, Some(Skip::Gone));
    assert_eq!(r.steps[1].skipped, None);
    assert!(!real.exists());
}

#[test]
fn refuses_too_many_paths_and_other_kinds_whole() {
    let lab = lab();
    let env = lab.env();
    let keep = cache(&env, "keep");
    let many: Vec<PathBuf> = (0..=REMOVE_MAX).map(|_| keep.clone()).collect();
    assert_eq!(
        remove(&env, CategoryKind::LibraryCaches, &many, false).unwrap_err(),
        RemoveError::TooMany(REMOVE_MAX + 1)
    );
    assert_eq!(
        remove(
            &env,
            CategoryKind::PnpmStore,
            std::slice::from_ref(&keep),
            false
        )
        .unwrap_err(),
        RemoveError::Kind(CategoryKind::PnpmStore)
    );
    assert!(keep.exists());
}
