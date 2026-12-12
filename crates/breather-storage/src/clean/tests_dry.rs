use std::cell::Cell;
use std::path::Path;

use super::tests::{GB, lab, row};
use super::*;
use crate::facts::tests::{git, write};
use crate::report::{Action, Outcome, StepKind};

const DAY: i64 = 86_400_000;

fn commit(wt: &Path, file: &str) {
    write(&wt.join(file), file);
    git(wt, &["add", file]);
    git(wt, &["commit", "-q", "-m", file]);
}

#[test]
fn dry_run_keeps_no_freed_figure() {
    let lab = lab();
    let done = lab.done("done");
    let kept = lab.done("kept");
    let mut env = lab.env();
    let until = crate::facts::now_ms() + 30 * DAY;
    act(&env, &kept, Action::Keep { until_ms: until });
    // Other writers move the disk while the dry run reads it.
    let reads = Cell::new(0u64);
    env.free_space = Box::new(move || {
        reads.set(reads.get() + 1);
        Some(10 * GB + reads.get() * GB)
    });

    let r = clean(&env, true);

    assert_eq!(r.free_before, None);
    assert!(r.free_after.is_some());
    for s in &r.steps {
        assert_eq!(s.freed_measured, None, "{:?}", s.kind);
    }
    assert_eq!(row(&r, &done).outcome, Some(Outcome::WouldRemove));
    assert_eq!(
        row(&r, &kept).outcome,
        Some(Outcome::Snoozed { until_ms: until })
    );
}

#[test]
fn lighten_lists_only_worktrees_with_something_to_remove() {
    let lab = lab();
    let bare = lab.done("bare");
    commit(&bare, "a.txt");
    let heavy = lab.done("heavy");
    commit(&heavy, "b.txt");
    write(&heavy.join("node_modules/pkg/index.js"), "x");
    let mut env = lab.env();
    // Three weeks on, both unmerged worktrees are Decide and get lightened.
    let later = crate::facts::now_ms() + 21 * DAY;
    env.clock = Box::new(move || later);

    let dry = clean(&env, true);
    assert_eq!(row(&dry, &bare).outcome, None);
    let lighten = dry.steps.iter().find(|s| s.kind == StepKind::Lighten);
    assert_eq!(
        lighten.map(|s| s.detail.as_str()),
        Some("1 of 1 worktrees handled")
    );
    assert_eq!(
        row(&dry, &heavy).outcome,
        Some(Outcome::WouldLighten {
            folders: vec!["node_modules".into()]
        })
    );

    let real = clean(&env, false);
    assert_eq!(row(&real, &bare).outcome, None);
    assert!(
        matches!(&row(&real, &heavy).outcome, Some(Outcome::Lightened { folders, .. }) if folders == &["node_modules"]),
        "{:#?}",
        real.worktrees
    );
    assert!(!heavy.join("node_modules").exists());
}
