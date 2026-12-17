use crate::spawn::SpawnLocked;
use std::path::Path;

use super::tests::{lab, row, step};
use super::*;
use crate::facts::tests::{git, write};
use crate::report::{Action, Outcome, StepKind};
use crate::verdict::{Reason, Verdict};

const DAY: i64 = 86_400_000;

fn commit(wt: &Path, file: &str) {
    write(&wt.join(file), file);
    git(wt, &["add", file]);
    git(wt, &["commit", "-q", "-m", file]);
}

#[test]
fn act_delete_unmerged_writes_bundle_then_removes() {
    let lab = lab();
    let wip = lab.done("wip");
    commit(&wip, "feature.txt");
    let head = git(&wip, &["rev-parse", "HEAD"]).trim().to_owned();
    write(&wip.join("draft.txt"), "uncommitted");
    write(&wip.join(".env"), "SECRET=local-only");
    let env = lab.env();
    assert_eq!(row(&scan(&env), &wip).verdict, Verdict::Keep);

    let r = act(&env, &wip, Action::Delete);

    assert!(!wip.exists());
    let Some(Outcome::Removed { archive, .. }) = &row(&r, &wip).outcome else {
        panic!("{:#?}", r.worktrees);
    };
    let archive = Path::new(archive);
    for name in ["summary.json", "head.bundle", "files.tar.gz"] {
        assert!(archive.join(name).is_file(), "{name} missing");
    }
    let heads = git(
        &lab.fx.main,
        &[
            "bundle",
            "list-heads",
            archive.join("head.bundle").to_str().unwrap(),
        ],
    );
    assert!(heads.contains(&head), "{heads}");
    let listed = git(&lab.fx.main, &["worktree", "list", "--porcelain"]);
    assert!(!listed.contains(wip.to_str().unwrap()));
    assert_eq!(step(&r, StepKind::Delete).skipped, None);
    assert_eq!(r.kind, RunKind::Act);
}

#[test]
fn act_keep_snoozes_decide() {
    let lab = lab();
    let wip = lab.done("wip");
    commit(&wip, "feature.txt");
    let mut env = lab.env();
    // Three weeks on: the unmerged worktree has gone quiet.
    let later = crate::facts::now_ms() + 21 * DAY;
    env.clock = Box::new(move || later);
    assert_eq!(row(&scan(&env), &wip).verdict, Verdict::Decide);

    let until = later + 30 * DAY;
    let r = act(&env, &wip, Action::Keep { until_ms: until });

    assert!(wip.exists());
    assert_eq!(
        row(&r, &wip).outcome,
        Some(Outcome::Snoozed { until_ms: until })
    );
    let again = scan(&env);
    assert_eq!(row(&again, &wip).snoozed_until_ms, Some(until));
    assert_eq!(row(&again, &wip).verdict, Verdict::Decide);
}

#[test]
fn act_delete_refuses_changes_made_while_archiving() {
    let lab = lab();
    let wip = lab.done("wip");
    commit(&wip, "feature.txt");
    write(&wip.join("draft.txt"), "uncommitted");
    // tar runs last in the archive: an edit right after it lands in the window before --force.
    let real_tar = crate::tools::Tools::resolve().tar.unwrap();
    std::fs::remove_file(lab.bin.join("tar")).unwrap();
    lab.fake(
        "tar",
        &format!(
            "'{}' \"$@\"; s=$?; echo late >> '{}'; exit $s",
            real_tar.display(),
            wip.join("draft.txt").display()
        ),
    );

    let r = act(&lab.env(), &wip, Action::Delete);

    assert!(wip.join("draft.txt").exists());
    assert!(
        matches!(
            row(&r, &wip).outcome,
            Some(Outcome::ChangedWhileArchiving { .. })
        ),
        "{:#?}",
        row(&r, &wip).outcome
    );
}

#[test]
fn lighten_keeps_folders_inside_kept_data() {
    let lab = lab();
    let wip = lab.done("wip");
    let exclude = lab.fx.main.join(".git/info/exclude");
    std::fs::write(&exclude, ".data/*\n").unwrap();
    write(&wip.join(".data/db.sqlite"), "only copy");
    write(&wip.join(".data/dist/report.html"), "kept");
    write(&wip.join("node_modules/pkg/index.js"), "x");

    let r = act(&lab.env(), &wip, Action::Lighten);

    assert!(!wip.join("node_modules").exists());
    assert!(wip.join(".data/dist/report.html").exists());
    match &row(&r, &wip).outcome {
        Some(Outcome::Lightened { folders, .. }) => {
            assert_eq!(folders, &vec!["node_modules".to_owned()])
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn lighten_records_errors() {
    use std::os::unix::fs::PermissionsExt;
    let lab = lab();
    let wip = lab.done("wip");
    let locked = wip.join("node_modules/locked");
    write(&locked.join("index.js"), "x");
    let mode = |m| std::fs::Permissions::from_mode(m);
    std::fs::set_permissions(&locked, mode(0o555)).unwrap();

    let r = act(&lab.env(), &wip, Action::Lighten);

    std::fs::set_permissions(&locked, mode(0o755)).unwrap();
    match &row(&r, &wip).outcome {
        Some(Outcome::Lightened {
            folders, errors, ..
        }) => {
            assert!(folders.is_empty(), "{folders:?}");
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(errors[0].contains("node_modules"), "{errors:?}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn snoozed_worktree_is_not_lightened_automatically() {
    let lab = lab();
    let wip = lab.done("wip");
    commit(&wip, "feature.txt");
    write(&wip.join("node_modules/pkg/index.js"), "x");
    let mut env = lab.env();
    let later = crate::facts::now_ms() + 21 * DAY;
    env.clock = Box::new(move || later);
    let until = later + 30 * DAY;
    act(&env, &wip, Action::Keep { until_ms: until });

    let r = clean(&env, false);

    assert!(wip.join("node_modules").exists());
    assert_eq!(
        row(&r, &wip).outcome,
        Some(Outcome::Snoozed { until_ms: until })
    );
    // An explicit click still lightens it.
    act(&env, &wip, Action::Lighten);
    assert!(!wip.join("node_modules").exists());
}

fn corrupt_snoozes(lab: &super::tests::Lab) -> std::path::PathBuf {
    let root = lab.archive_root();
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(SNOOZE_FILE), "{not json").unwrap();
    root
}

#[test]
fn keep_on_corrupt_snoozes_refuses_and_leaves_the_file() {
    let lab = lab();
    let wip = lab.done("wip");
    let env = lab.env();
    let root = corrupt_snoozes(&lab);

    let scanned = scan(&env);
    assert!(!scanned.log.is_empty());

    let r = act(&env, &wip, Action::Keep { until_ms: i64::MAX });

    // A fresh file would end every other snooze in the broken one.
    assert!(
        matches!(&row(&r, &wip).outcome, Some(Outcome::SnoozeFailed { error }) if error.contains("repair")),
        "{:#?}",
        r.worktrees
    );
    assert_eq!(
        std::fs::read_to_string(root.join(SNOOZE_FILE)).unwrap(),
        "{not json"
    );
    let names: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec![SNOOZE_FILE.to_owned()]);
}

#[test]
fn corrupt_snoozes_hold_off_automatic_delete_and_lighten() {
    let lab = lab();
    let done = lab.done("done");
    let wip = lab.done("wip");
    commit(&wip, "feature.txt");
    write(&wip.join("node_modules/pkg/index.js"), "x");
    let mut env = lab.env();
    let later = crate::facts::now_ms() + 21 * DAY;
    env.clock = Box::new(move || later);
    corrupt_snoozes(&lab);

    let r = clean(&env, false);

    assert!(done.exists());
    assert!(wip.join("node_modules").exists());
    for kind in [StepKind::Worktrees, StepKind::Lighten] {
        assert_eq!(
            step(&r, kind).skipped,
            Some(Skip::SnoozesUnreadable),
            "{kind:?}"
        );
    }
    assert_eq!(row(&r, &done).outcome, None);
    assert!(
        r.log.iter().any(|l| l.contains("snoozes.json")),
        "{:?}",
        r.log
    );
}

#[test]
fn unreadable_snoozes_hold_off_automatic_delete() {
    use std::os::unix::fs::PermissionsExt;
    let lab = lab();
    let done = lab.done("done");
    let env = lab.env();
    let root = lab.archive_root();
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join(SNOOZE_FILE);
    std::fs::write(&file, "{}").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();

    let r = clean(&env, false);

    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(done.exists());
    assert_eq!(
        step(&r, StepKind::Worktrees).skipped,
        Some(Skip::SnoozesUnreadable)
    );
}

#[test]
fn snoozed_merged_worktree_is_not_removed() {
    let lab = lab();
    let done = lab.done("done");
    let env = lab.env();
    let until = crate::facts::now_ms() + 30 * DAY;
    act(&env, &done, Action::Keep { until_ms: until });

    let r = clean(&env, false);

    assert!(done.exists());
    let wt = row(&r, &done);
    assert_eq!(wt.verdict, Verdict::Delete);
    assert_eq!(wt.snoozed_until_ms, Some(until));
    assert_eq!(wt.outcome, Some(Outcome::Snoozed { until_ms: until }));
}

#[test]
fn act_refuses_a_path_that_is_not_a_worktree_top() {
    let lab = lab();
    let env = lab.env();
    let sub = lab.fx.main.join("app");
    write(&sub.join("node_modules/pkg/index.js"), "x");
    let half = lab.done("half");
    write(&half.join("node_modules/pkg/index.js"), "x");
    std::fs::remove_file(half.join(".git")).unwrap();

    for path in [&sub, &half] {
        let r = act(&env, path, Action::Lighten);
        assert_eq!(
            step(&r, StepKind::Lighten).skipped,
            Some(Skip::NotAWorktree),
            "{path:?}"
        );
        assert!(r.worktrees.is_empty());
        assert!(path.join("node_modules/pkg/index.js").exists());
    }
}

#[test]
fn removal_leaves_other_stale_worktree_entries_alone() {
    let lab = lab();
    let done = lab.done("done");
    let moved = lab.done("moved");
    // Renamed by hand: git now calls its entry prunable, but its HEAD and reflog live there.
    std::fs::rename(&moved, lab.fx.root.join("renamed")).unwrap();
    let admin = lab.fx.main.join(".git/worktrees/moved");
    assert!(admin.is_dir());

    let r = clean(&lab.env(), false);

    assert!(!done.exists(), "{:#?}", r.worktrees);
    assert!(admin.is_dir(), "the other worktree's admin dir was pruned");
}

#[test]
fn click_delete_or_lighten_refuses_a_leased_worktree() {
    let lab = lab();
    let wip = lab.done("wip");
    write(&wip.join("node_modules/pkg/index.js"), "x");
    let env = lab.env();
    let registry = &env.sessions.registry;
    std::fs::create_dir_all(registry.parent().unwrap()).unwrap();
    let json = format!(
        r#"{{"worktrees":{{"a":{{"path":"{}","leasedBy":"local_1"}}}}}}"#,
        wip.display()
    );
    std::fs::write(registry, json).unwrap();

    for action in [Action::Delete, Action::Lighten] {
        let r = act(&env, &wip, action);
        assert!(
            matches!(
                &row(&r, &wip).outcome,
                Some(Outcome::Refused { reasons, .. }) if reasons.contains(&Reason::Leased)
            ),
            "{action:?}: {:#?}",
            r.worktrees
        );
    }
    assert!(wip.join("node_modules/pkg/index.js").exists());
}

#[test]
fn act_delete_saves_an_ignored_file_made_after_the_recheck() {
    let lab = lab();
    let wt = lab.done("late-env");
    // du is the recheck's last tool: an ignored `.env` lands before the first fingerprint.
    let real_du = crate::tools::Tools::resolve().du.unwrap();
    let once = lab.marks.join("du-once");
    lab.fake(
        "du",
        &format!(
            "'{}' \"$@\"; s=$?; [ -e '{once}' ] || {{ touch '{once}'; echo SECRET=late > '{env}'; }}; exit $s",
            real_du.display(),
            once = once.display(),
            env = wt.join(".env").display(),
        ),
    );

    let r = act(&lab.env(), &wt, Action::Delete);

    match &row(&r, &wt).outcome {
        Some(Outcome::Removed { archive, .. }) => {
            let tar = Path::new(archive).join("files.tar.gz");
            assert!(tar.is_file(), "the late .env was not archived");
            let out = std::process::Command::new("/usr/bin/tar")
                .args(["-tzf", tar.to_str().unwrap()])
                .locked_output()
                .unwrap();
            let listed = String::from_utf8(out.stdout).unwrap();
            assert!(listed.lines().any(|l| l == "./.env"), "{listed}");
        }
        other => assert!(wt.join(".env").exists(), "{other:#?}"),
    }
}
