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

#[test]
fn recheck_reads_no_unchanged_desktop_record() {
    let lab = lab();
    let worktrees = [lab.done("one"), lab.done("two"), lab.done("three")];
    let env = lab.env();
    let org = env.sessions.desktop_sessions.join("acct/org");
    std::fs::create_dir_all(&org).unwrap();
    for (i, wt) in worktrees.iter().enumerate() {
        let v = serde_json::json!({
            "sessionId": format!("local_{i}"),
            "cwd": wt,
            "isArchived": true,
            "lastActivityAt": 1_700_000_000_000i64,
        });
        std::fs::write(org.join(format!("local_{i}.json")), v.to_string()).unwrap();
    }

    let scanned = scan(&env);
    assert_eq!(env.desktop_memo.reads(), 3);
    let r = clean_after(&env, &scanned, true);

    for wt in &worktrees {
        assert_eq!(row(&r, wt).outcome, Some(Outcome::WouldRemove));
    }
    // Each re-check reads only its own worktree's record again, never the others.
    assert_eq!(env.desktop_memo.reads(), 3 + worktrees.len());
}

/// A Desktop record for `wt`, padded so archived and resumed versions are the same size.
fn desktop_record(wt: &Path, archived: bool, at_ms: i64) -> String {
    let flag = if archived { "true " } else { "false" };
    format!(
        "{{\"sessionId\":\"local_r\",\"cwd\":{},\"isArchived\":{flag},\"lastActivityAt\":{at_ms}}}",
        serde_json::to_string(wt).unwrap()
    )
}

#[test]
fn a_session_resumed_after_the_scan_blocks_the_delete() {
    let lab = lab();
    let done = lab.done("done");
    let env = lab.env();
    let org = env.sessions.desktop_sessions.join("acct/org");
    std::fs::create_dir_all(&org).unwrap();
    let file = org.join("local_r.json");
    std::fs::write(&file, desktop_record(&done, true, 1_700_000_000_000)).unwrap();
    let scanned = scan(&env);
    assert_eq!(
        row(&scanned, &done).verdict,
        crate::verdict::Verdict::Delete
    );

    // Resumed: same size, and its mtime put back (a restore or `touch -r`).
    let mtime = std::fs::metadata(&file).unwrap().modified().unwrap();
    let resumed = desktop_record(&done, false, crate::facts::now_ms());
    assert_eq!(
        resumed.len(),
        std::fs::metadata(&file).unwrap().len() as usize
    );
    std::fs::write(&file, resumed).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(mtime)
        .unwrap();

    let r = clean_after(&env, &scanned, false);

    assert!(done.exists(), "removed a worktree with a live session");
    assert!(
        matches!(row(&r, &done).outcome, Some(Outcome::Refused { .. })),
        "{:?}",
        row(&r, &done).outcome
    );
}
