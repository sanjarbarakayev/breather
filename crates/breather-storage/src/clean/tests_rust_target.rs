//! The Rust `target/` trim: what goes, what stays, and when the whole folder is left alone.

use std::fs;
use std::path::{Path, PathBuf};

use super::tests::{GB, Lab, age, lab};
use super::*;
use crate::facts::tests::{git, write};
use crate::report::{Skip, StepKind, Unit};

const NEW: &str = "cccccccccccccccc";
const OLD: &str = "aaaaaaaaaaaaaaaa";
const OTHER_FEATURES: &str = "bbbbbbbbbbbbbbbb";

fn repo_ignoring_target(lab: &Lab) {
    let main = &lab.fx.main;
    write(&main.join(".gitignore"), "node_modules/\n.env\ntarget/\n");
    git(main, &["commit", "-q", "-am", "ignore target"]);
}

/// One build unit of cargo's `build/<crate>/<hash>` layout.
fn unit(profile: &Path, hash: &str, features: &str) -> PathBuf {
    let dir = profile.join("build/foo").join(hash);
    let json = format!(
        "{{\"target\":1,\"path\":2,\"profile\":3,\"features\":\"{features}\",\"compile_kind\":0,\"rustflags\":[],\"rustc\":4}}"
    );
    write(&dir.join("fingerprint/lib-foo.json"), &json);
    write(&dir.join("out/libfoo.rlib"), "built");
    dir
}

fn signed(target: &Path) {
    write(
        &target.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n",
    );
}

/// `native/target`: an old and a new incremental folder, an old and a new build of one
/// crate, and a top-level binary. Everything but the `new` ones is years old.
fn target(lab: &Lab) -> PathBuf {
    repo_ignoring_target(lab);
    let target = lab.fx.main.join("native/target");
    signed(&target);
    let debug = target.join("debug");
    write(&debug.join(".cargo-lock"), "");
    write(&debug.join("breather"), "binary");
    write(&debug.join("incremental/old-1/s/dep"), "old");
    unit(&debug, OLD, "[]");
    unit(&debug, OTHER_FEATURES, "[\\\"extra\\\"]");
    age(&debug);
    unit(&debug, NEW, "[]");
    write(&debug.join("incremental/new-1/s/dep"), "new");
    target
}

fn trimming_env(lab: &Lab) -> Env {
    let mut env = unapproved_env(lab);
    approve(&mut env);
    env
}

/// What a dry run lists now.
fn listed(env: &Env) -> Vec<Unit> {
    clean(env, true)
        .steps
        .into_iter()
        .filter(|s| s.kind == StepKind::RustTrim)
        .flat_map(|s| s.units)
        .collect()
}

/// Approves what a dry run lists now.
fn approve(env: &mut Env) {
    env.rust_approved = listed(env).into_iter().collect();
}

fn unapproved_env(lab: &Lab) -> Env {
    lab.fake("pgrep", "exit 1");
    let mut env = lab.env();
    env.rust_cap_live = true;
    env.rust_trim_above = 0;
    env.running_cwds = Box::new(|| Some(Vec::new()));
    env
}

/// What the trim step said, if it ran at all.
fn trim_step(env: &Env) -> Option<Option<Skip>> {
    let r = clean(env, false);
    r.steps
        .iter()
        .find(|s| s.kind == StepKind::RustTrim)
        .map(|s| s.skipped.clone())
}

fn untouched_target(target: &Path) -> bool {
    target.join("debug/incremental/old-1").exists()
        && target.join("debug/build/foo").join(OLD).exists()
}

#[test]
fn trims_a_checkout_under_any_configured_root() {
    let lab = lab();
    let target = target(&lab);
    let other = lab.fx.root.join("other-root");
    fs::create_dir_all(&other).unwrap();
    let mut env = unapproved_env(&lab);
    env.dev_roots = vec![other, lab.fx.root.clone()];
    approve(&mut env);

    assert_eq!(trim_step(&env), Some(None));
    assert!(!untouched_target(&target));
}

#[test]
fn leaves_a_checkout_that_is_itself_the_root_or_holds_home() {
    let lab = lab();
    let target = target(&lab);
    let main = lab.fx.main.clone();

    let mut env = trimming_env(&lab);
    env.dev_roots = vec![main.clone()];
    assert_eq!(trim_step(&env), None);

    for home in [main.clone(), main.join("sub")] {
        fs::create_dir_all(&home).unwrap();
        let mut env = trimming_env(&lab);
        env.home = home;
        assert_eq!(trim_step(&env), None);
    }
    assert!(untouched_target(&target));
}

#[test]
fn trims_old_incremental_folders() {
    let lab = lab();
    let target = target(&lab);

    assert_eq!(trim_step(&trimming_env(&lab)), Some(None));
    let incremental = target.join("debug/incremental");
    assert!(!incremental.join("old-1").exists());
    assert!(incremental.join("new-1/s/dep").exists());
}

#[test]
fn keeps_the_newest_build_of_each_crate_and_the_binaries() {
    let lab = lab();
    let target = target(&lab);

    trim_step(&trimming_env(&lab));

    let foo = target.join("debug/build/foo");
    assert!(!foo.join(OLD).exists());
    assert!(foo.join(NEW).exists());
    // The same crate built with other features is not superseded.
    assert!(foo.join(OTHER_FEATURES).exists());
    assert!(target.join("debug/breather").exists());
}

#[test]
fn trims_the_older_cargo_layout_too() {
    let lab = lab();
    let target = target(&lab);
    let release = target.join("release");
    write(&release.join(".cargo-lock"), "");
    let json = "{\"target\":1,\"path\":2,\"profile\":3,\"features\":\"[]\",\"compile_kind\":0,\"rustflags\":[]}";
    for hash in [OLD, NEW] {
        write(
            &release.join(format!(".fingerprint/my-foo-{hash}/lib-my_foo.json")),
            json,
        );
        write(
            &release.join(format!("deps/libmy_foo-{hash}.rlib")),
            "built",
        );
        write(&release.join(format!("deps/my_foo-{hash}.d")), "deps");
        write(
            &release.join(format!("build/my-foo-{hash}/output")),
            "script",
        );
        if hash == OLD {
            age(&release);
        }
    }

    trim_step(&trimming_env(&lab));

    for name in [
        format!(".fingerprint/my-foo-{OLD}"),
        format!("deps/libmy_foo-{OLD}.rlib"),
        format!("deps/my_foo-{OLD}.d"),
        format!("build/my-foo-{OLD}"),
    ] {
        assert!(!release.join(&name).exists(), "{name}");
    }
    assert!(release.join(format!("deps/libmy_foo-{NEW}.rlib")).exists());
    assert!(release.join(format!(".fingerprint/my-foo-{NEW}")).exists());
}

#[test]
fn a_held_cargo_lock_skips_the_folder() {
    for lock in [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"] {
        let lab = lab();
        let target = target(&lab);
        let path = target.join("debug").join(lock);
        let held = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .unwrap();
        held.try_lock().unwrap();

        assert_eq!(
            trim_step(&trimming_env(&lab)),
            Some(Some(Skip::BuildRunning)),
            "{lock}"
        );
        assert!(untouched_target(&target));
    }
}

#[test]
fn a_job_running_in_the_repo_skips_the_folder() {
    let lab = lab();
    let target = target(&lab);
    let mut env = trimming_env(&lab);
    let inside = lab.fx.main.join("native");
    env.running_cwds = Box::new(move || Some(vec![inside.clone()]));

    assert_eq!(trim_step(&env), Some(Some(Skip::JobRunning)));
    assert!(untouched_target(&target));

    env.running_cwds = Box::new(|| None);
    assert_eq!(trim_step(&env), Some(Some(Skip::JobsUnreadable)));
    assert!(untouched_target(&target));
}

#[test]
fn a_folder_under_the_threshold_is_not_trimmed() {
    let lab = lab();
    let target = target(&lab);
    let mut env = trimming_env(&lab);
    env.rust_trim_above = RUST_TRIM_ABOVE;

    assert_eq!(trim_step(&env), None);
    assert!(untouched_target(&target));
}

#[test]
fn a_folder_named_target_that_is_not_cargos_is_left_alone() {
    let lab = lab();
    let target = target(&lab);
    write(
        &target.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    );

    assert_eq!(trim_step(&trimming_env(&lab)), None);
    assert!(untouched_target(&target));
}

#[test]
fn a_target_git_does_not_ignore_is_left_alone() {
    let lab = lab();
    let target = target(&lab);
    git(&lab.fx.main, &["add", "-f", "native/target/debug/breather"]);

    assert_eq!(trim_step(&trimming_env(&lab)), None);
    assert!(untouched_target(&target));
}

#[test]
fn a_dry_run_lists_the_folder_and_removes_nothing() {
    let lab = lab();
    let target = target(&lab);

    let r = clean(&trimming_env(&lab), true);

    let step = super::tests::step(&r, StepKind::RustTrim);
    assert_eq!(step.skipped, Some(Skip::DryRun));
    let would = |p: &str| target.join(p).to_string_lossy().into_owned();
    assert!(
        step.paths.contains(&would("debug/incremental/old-1")),
        "{step:?}"
    );
    assert!(
        step.paths
            .contains(&would(&format!("debug/build/foo/{OLD}")))
    );
    assert_eq!(step.paths.len(), 2);
    assert!(untouched_target(&target));
}

/// The clock moved two hours on: nothing in the target was written within the idle window.
fn two_hours_later(env: &mut Env) {
    let now = crate::facts::now_ms() + 2 * 3_600_000;
    env.clock = Box::new(move || now);
}

fn cap_step(env: &Env) -> Option<Option<Skip>> {
    let r = clean(env, false);
    r.steps
        .iter()
        .find(|s| s.kind == StepKind::RustCap)
        .map(|s| s.skipped.clone())
}

#[test]
fn over_the_cap_and_idle_the_largest_profile_goes() {
    let lab = lab();
    let target = target(&lab);
    write(&target.join("release/.cargo-lock"), "");
    write(&target.join("release/small"), "x");
    write(&target.join("debug/big"), &"b".repeat(4_000_000));
    let mut env = trimming_env(&lab);
    env.rust_cap_above = 0;
    two_hours_later(&mut env);

    assert_eq!(cap_step(&env), Some(None));
    let debug = target.join("debug");
    assert!(!debug.join("big").exists() && !debug.join("build").exists());
    // The folder and its lock stay, so a waiting cargo keeps the same lock.
    assert!(debug.join(".cargo-lock").exists());
    assert!(target.join("release/small").exists() && target.join("CACHEDIR.TAG").exists());
}

#[test]
fn over_the_cap_but_recently_built_is_left() {
    let lab = lab();
    let target = target(&lab);
    let mut env = trimming_env(&lab);
    env.rust_cap_above = 0;

    assert_eq!(cap_step(&env), Some(Some(Skip::RecentlyBuilt)));
    assert!(target.join("debug/breather").exists());
}

#[test]
fn under_the_cap_every_profile_stays() {
    let lab = lab();
    let target = target(&lab);
    let mut env = trimming_env(&lab);
    env.rust_cap_above = RUST_CAP_ABOVE;
    two_hours_later(&mut env);

    assert_eq!(cap_step(&env), None);
    assert!(target.join("debug/breather").exists());
}

#[test]
fn a_rust_analyzer_in_or_above_the_repo_skips_the_folder() {
    for above in [false, true] {
        let lab = lab();
        let target = target(&lab);
        let env = trimming_env(&lab);
        lab.fake("pgrep", "echo 123");
        let cwd = if above {
            lab.fx.root.clone()
        } else {
            lab.fx.main.join("native")
        };
        lab.set_procs(&[&cwd]);

        let app = "rust-analyzer".into();
        assert_eq!(
            trim_step(&env),
            Some(Some(Skip::AppRunning { app })),
            "{above}"
        );
        assert!(untouched_target(&target));
    }
}

#[test]
fn a_superseded_build_younger_than_two_days_stays() {
    let lab = lab();
    let target = target(&lab);
    let young = unit(&target.join("debug"), "dddddddddddddddd", "[]");

    trim_step(&trimming_env(&lab));

    assert!(young.exists() && target.join("debug/build/foo").join(NEW).exists());
}

#[test]
fn a_fingerprint_of_an_unknown_shape_keeps_its_build() {
    let lab = lab();
    let target = target(&lab);
    let print = target
        .join("debug/build/foo")
        .join(OLD)
        .join("fingerprint/lib-foo.json");
    write(&print, "{\"target\":1,\"path\":2,\"profile\":3}");
    age(&target.join("debug/build/foo").join(OLD));

    trim_step(&trimming_env(&lab));

    assert!(target.join("debug/build/foo").join(OLD).exists());
}

#[test]
fn a_build_with_a_file_in_use_stays() {
    let lab = lab();
    let target = target(&lab);
    let env = trimming_env(&lab);
    let old = target.join("debug/build/foo").join(OLD);
    // A test binary still running from the older build.
    lab.set_procs(&[&old.join("out/libfoo.rlib")]);

    trim_step(&env);

    assert!(old.exists());
    assert!(!target.join("debug/incremental/old-1").exists());
}

#[test]
fn a_job_whose_folder_is_unknown_skips_the_folder() {
    let lab = lab();
    let target = target(&lab);
    let mut env = trimming_env(&lab);
    env.running_cwds = Box::new(|| Some(vec![PathBuf::new()]));

    assert_eq!(trim_step(&env), Some(Some(Skip::JobsUnreadable)));
    assert!(untouched_target(&target));
}

#[test]
fn a_symlinked_incremental_folder_is_not_followed() {
    let lab = lab();
    let target = target(&lab);
    let outside = lab.home.join("Documents");
    write(&outside.join("thesis"), "mine");
    age(&outside);
    std::os::unix::fs::symlink(&outside, target.join("debug/incremental/link")).unwrap();

    trim_step(&trimming_env(&lab));

    assert!(outside.join("thesis").exists());
}

#[test]
fn a_cross_compiled_profile_is_trimmed_too() {
    let lab = lab();
    let target = target(&lab);
    let cross = target.join("aarch64-apple-ios/debug");
    write(&cross.join(".cargo-lock"), "");
    write(&cross.join("incremental/old-2/s/dep"), "old");
    age(&cross);

    trim_step(&trimming_env(&lab));

    assert!(!cross.join("incremental/old-2").exists());
}

#[test]
fn the_cap_is_off_until_approved() {
    let env = Env::for_home(Path::new("/nonexistent"));
    assert_eq!(env.rust_cap_above, u64::MAX);
    assert_eq!(env.rust_trim_above, RUST_TRIM_ABOVE);
}

/// Over the cap and idle.
fn capping_env(lab: &Lab) -> Env {
    let mut env = trimming_env(lab);
    env.rust_cap_above = 0;
    two_hours_later(&mut env);
    env
}

#[test]
fn a_dry_run_only_names_the_profile_the_cap_would_take() {
    let lab = lab();
    let target = target(&lab);

    let r = clean(&capping_env(&lab), true);

    let step = super::tests::step(&r, StepKind::RustCap);
    assert_eq!(step.skipped, Some(Skip::DryRun));
    assert!(target.join("debug/breather").exists());
}

#[test]
fn the_cap_leaves_a_profile_in_use_or_unlisted() {
    let lab = lab();
    let target = target(&lab);
    let env = capping_env(&lab);
    lab.set_procs(&[&target.join("debug/breather")]);
    assert_eq!(cap_step(&env), Some(Some(Skip::InUse)));

    // lsof answers the trim, then nothing.
    lab.set_procs(&[]);
    let calls = lab.fx.root.join("lsof-calls");
    lab.fake(
        "lsof",
        &format!(
            "echo x >>'{0}'; [ $(wc -l <'{0}') -gt 1 ] || printf 'p1\\nn/elsewhere\\n'",
            calls.display()
        ),
    );
    assert_eq!(cap_step(&env), Some(Some(Skip::ProcessesUnreadable)));
    assert!(target.join("debug/breather").exists());
}

/// A unit whose `out/` cannot be emptied, so its delete fails part-way.
fn stuck_out(target: &Path, hash: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let out = target.join("debug/build/foo").join(hash).join("out");
    fs::set_permissions(out, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn a_delete_that_fails_part_way_has_already_dropped_the_fingerprint() {
    for capped in [false, true] {
        let lab = lab();
        let target = target(&lab);
        let env = if capped {
            capping_env(&lab)
        } else {
            trimming_env(&lab)
        };
        // The trim takes the old build; the cap meets the new one too.
        let hash = if capped { NEW } else { OLD };
        stuck_out(&target, hash, 0o555);

        clean(&env, false);
        stuck_out(&target, hash, 0o755);

        let unit = target.join("debug/build/foo").join(hash);
        assert!(unit.join("out/libfoo.rlib").exists(), "{capped}");
        assert!(!unit.join("fingerprint").exists(), "{capped}");
    }
}

#[test]
fn until_approved_a_clean_only_lists_what_it_would_remove() {
    let fresh = Env::for_home(Path::new("/nonexistent"));
    assert!(fresh.rust_approved.is_empty() && !fresh.rust_cap_live);
    let lab = lab();
    let target = target(&lab);

    let r = clean(&unapproved_env(&lab), false);

    let step = super::tests::step(&r, StepKind::RustTrim);
    assert_eq!(step.skipped, Some(Skip::AwaitingApproval));
    assert_eq!(step.units.len(), 2, "{step:?}");
    assert!(untouched_target(&target));
}

#[test]
fn only_the_approved_units_go_and_new_ones_wait() {
    let lab = lab();
    let target = target(&lab);
    let env = trimming_env(&lab);
    let late = target.join("debug/incremental/old-2");
    write(&late.join("s/dep"), "old");
    age(&late);

    let r = clean(&env, false);

    assert!(!target.join("debug/incremental/old-1").exists());
    assert!(late.exists());
    let waiting = r
        .steps
        .iter()
        .find(|s| s.skipped == Some(Skip::AwaitingApproval))
        .expect("the new unit is listed");
    assert_eq!(waiting.paths, [late.to_string_lossy()]);
}

#[test]
fn an_approval_does_not_cover_another_folder_under_the_same_name() {
    let lab = lab();
    let target = target(&lab);
    let env = trimming_env(&lab);
    let old = target.join("debug/incremental/old-1");
    fs::rename(&old, lab.fx.root.join("moved")).unwrap();
    write(&old.join("s/dep"), "other");
    age(&old);

    let r = clean(&env, false);

    assert!(old.join("s/dep").exists());
    let held = |s: &&crate::report::StepResult| s.skipped == Some(Skip::AwaitingApproval);
    assert!(
        r.steps
            .iter()
            .find(held)
            .is_some_and(|s| s.paths.iter().any(|p| old == Path::new(p)))
    );
}

#[test]
fn above_the_free_line_nothing_is_trimmed() {
    let lab = lab();
    let target = target(&lab);
    lab.set_free(41 * GB);

    assert_eq!(trim_step(&trimming_env(&lab)), Some(Some(Skip::EnoughFree)));
    assert!(untouched_target(&target));
}

#[test]
fn build_script_runs_are_never_superseded() {
    let lab = lab();
    let target = target(&lab);
    let json = "{\"target\":0,\"path\":0,\"profile\":0,\"features\":\"\",\"compile_kind\":0,\"rustflags\":[],\"deps\":[[7]]}";
    let runs: Vec<PathBuf> = [OLD, NEW]
        .iter()
        .map(|hash| {
            let dir = target.join("debug/build/bar").join(hash);
            write(
                &dir.join("fingerprint/run-build-script-build-script-build.json"),
                json,
            );
            age(&dir);
            dir
        })
        .collect();

    trim_step(&trimming_env(&lab));

    assert!(runs.iter().all(|r| r.exists()));
}

#[test]
fn a_build_holding_a_git_repo_stays() {
    let lab = lab();
    let target = target(&lab);
    let old = target.join("debug/build/foo").join(OLD);
    let clone = target.join("debug/incremental/old-1/clone");
    write(&old.join("out/vendored/.git/HEAD"), "ref");
    write(&clone.join(".git"), "gitdir: elsewhere");
    age(&target.join("debug/incremental/old-1"));

    trim_step(&trimming_env(&lab));

    assert!(old.join("out/vendored/.git/HEAD").exists());
    assert!(clone.join(".git").exists());
}

#[test]
fn a_worktree_inside_the_target_leaves_it_alone() {
    let lab = lab();
    let target = target(&lab);
    let inside = target.join("wt");
    git(
        &lab.fx.main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "inside",
            inside.to_str().unwrap(),
        ],
    );

    assert_eq!(trim_step(&trimming_env(&lab)), None);
    assert!(untouched_target(&target));
}

#[test]
fn a_failing_pgrep_skips_the_folder() {
    let lab = lab();
    let target = target(&lab);
    let env = trimming_env(&lab);
    lab.fake("pgrep", "exit 2");

    assert_eq!(trim_step(&env), Some(Some(Skip::ProcessesUnreadable)));
    assert!(untouched_target(&target));
}

#[test]
fn a_dry_run_names_every_path_of_an_older_layout_unit() {
    let lab = lab();
    let target = target(&lab);
    let release = target.join("release");
    write(&release.join(".cargo-lock"), "");
    let json = "{\"target\":1,\"path\":2,\"profile\":3,\"features\":\"[]\",\"compile_kind\":0,\"rustflags\":[]}";
    for hash in [OLD, NEW] {
        write(
            &release.join(format!(".fingerprint/foo-{hash}/lib-foo.json")),
            json,
        );
        write(&release.join(format!("deps/libfoo-{hash}.rlib")), "built");
        if hash == OLD {
            age(&release);
        }
    }

    let r = clean(&trimming_env(&lab), true);

    let step = super::tests::step(&r, StepKind::RustTrim);
    for name in [
        format!(".fingerprint/foo-{OLD}"),
        format!("deps/libfoo-{OLD}.rlib"),
    ] {
        let path = release.join(name).to_string_lossy().into_owned();
        assert!(step.paths.contains(&path), "{path}: {:?}", step.paths);
    }
}

#[test]
fn a_step_that_only_lists_does_not_wait_for_cargo() {
    let lab = lab();
    let target = target(&lab);
    let held = fs::File::options()
        .write(true)
        .open(target.join("debug/.cargo-lock"))
        .unwrap();
    held.try_lock().unwrap();
    let mut env = unapproved_env(&lab);
    env.rust_cap_live = false;

    assert_eq!(trim_step(&env), Some(Some(Skip::AwaitingApproval)));
}

#[test]
fn a_unit_approved_only_in_part_stays() {
    let lab = lab();
    let target = target(&lab);
    let release = target.join("release");
    write(&release.join(".cargo-lock"), "");
    let json = "{\"target\":1,\"path\":2,\"profile\":3,\"features\":\"[]\",\"compile_kind\":0,\"rustflags\":[]}";
    for hash in [OLD, NEW] {
        write(
            &release.join(format!(".fingerprint/foo-{hash}/lib-foo.json")),
            json,
        );
        write(&release.join(format!("deps/libfoo-{hash}.rlib")), "built");
        if hash == OLD {
            age(&release);
        }
    }
    let mut env = trimming_env(&lab);
    let output = release.join(format!("deps/libfoo-{OLD}.rlib"));
    env.rust_approved.retain(|u| Path::new(&u.path) != output);

    trim_step(&env);

    assert!(output.exists());
    assert!(release.join(format!(".fingerprint/foo-{OLD}")).exists());
}
