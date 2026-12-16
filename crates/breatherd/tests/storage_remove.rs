//! A `Remove` run through breatherd: spawned through the queue like `Act`, shown in `StorageNow`,
//! and its report taking the removed entries out of the report Breather.app shows.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use breather_proto::storage::{
    Category, CategoryEntry, CategoryKind, Report, RunKind, StepKind, StepResult,
};
use breather_proto::{Request, Response, StorageVerb};
use breather_rules::HeavyRules;
use breatherd::hub::{Hub, now_ms};
use breatherd::server::{Ctx, bind, serve};
use breatherd::state::State;
use breatherd::storage::Storage;
use breatherd::store::Store;
use common::ask;

/// A daemon whose storage runs spawn a fake `breather` that records its arguments.
fn daemon(dir: &Path) -> (PathBuf, PathBuf) {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let calls = dir.join("calls");
    let breather = bin.join("breather");
    let body = format!("#!/bin/sh\necho \"$@\" >> '{}'\nsleep 1\n", calls.display());
    std::fs::write(&breather, body).unwrap();
    std::fs::set_permissions(&breather, std::fs::Permissions::from_mode(0o755)).unwrap();
    let sock = dir.join("breatherd.sock");
    let listener = bind(&sock).unwrap();
    let store = Store::open(&dir.join("breatherd.db")).unwrap();
    let mut ctx = Ctx::new(
        Arc::new(Hub::new(State::new())),
        Arc::new(store),
        Arc::new(HeavyRules::builtin()),
        Duration::from_secs(10),
    );
    ctx.storage = Storage::on(bin, dir.join("logs/storage.log"), &ctx.store);
    let ctx = Arc::new(ctx);
    thread::spawn(move || serve(listener, ctx));
    (sock, calls)
}

fn entry(path: &str, size: u64) -> CategoryEntry {
    CategoryEntry {
        path: path.into(),
        label: path.rsplit('/').next().unwrap().into(),
        size: Some(size),
        touched_ms: None,
        removable: true,
        blocked: None,
    }
}

fn caches(entries: Vec<CategoryEntry>, size: u64) -> Category {
    Category {
        kind: CategoryKind::LibraryCaches,
        label: None,
        size_estimate: Some(size),
        skipped: None,
        entries,
        entries_more: 0,
    }
}

fn report(kind: RunKind, finished_ms: i64, categories: Vec<Category>) -> Report {
    Report {
        kind,
        started_ms: finished_ms - 1,
        finished_ms,
        free_before: Some(1),
        free_after: Some(2),
        steps: vec![],
        worktrees: vec![],
        categories,
        log: vec![],
    }
}

fn eventually(mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < deadline, "timed out");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn remove_runs_through_the_queue_and_updates_the_report() {
    let dir = tempfile::tempdir().unwrap();
    let (sock, calls) = daemon(dir.path());
    let now = now_ms();
    let scan = report(
        RunKind::Scan,
        now - 60_000,
        vec![caches(
            vec![entry("/c/app one", 70), entry("/c/b", 30)],
            100,
        )],
    );
    assert!(matches!(
        ask(&sock, &Request::StorageWrite(scan)),
        Response::Done(_)
    ));

    let verb = StorageVerb::Remove {
        kind: CategoryKind::LibraryCaches,
        paths: vec!["/c/app one".into()],
        bulk: false,
    };
    let run = |verb: &StorageVerb| ask(&sock, &Request::StorageRun { verb: verb.clone() });
    assert!(matches!(run(&verb), Response::Done(_)));
    match ask(&sock, &Request::StorageNow) {
        Response::StorageNow(Some(cur)) => assert_eq!(cur.verb, verb),
        other => panic!("{other:?}"),
    }
    let busy = run(&StorageVerb::Scan);
    assert!(
        matches!(&busy, Response::Error(m) if m.contains("already")),
        "{busy:?}"
    );
    eventually(|| std::fs::read_to_string(&calls).is_ok_and(|t| !t.is_empty()));
    let line = std::fs::read_to_string(&calls).unwrap();
    assert!(
        line.trim_end()
            .ends_with("storage remove --kind library-caches -- /c/app one"),
        "{line}"
    );

    // What `breather storage remove` writes back when it is done.
    let mut done = report(RunKind::Remove, now_ms(), vec![caches(vec![], 0)]);
    done.steps = vec![StepResult {
        kind: StepKind::Remove,
        freed_measured: Some(68),
        detail: String::new(),
        skipped: None,
        paths: vec![],
        entry: Some(entry("/c/app one", 69)),
    }];
    assert!(matches!(
        ask(&sock, &Request::StorageWrite(done)),
        Response::Done(_)
    ));
    eventually(|| ask(&sock, &Request::StorageNow) == Response::StorageNow(None));

    let Response::StorageReport(Some(shown)) = ask(&sock, &Request::StorageReport) else {
        panic!("no report");
    };
    assert_eq!(shown.kind, RunKind::Scan);
    assert_eq!(shown.categories, vec![caches(vec![entry("/c/b", 30)], 30)]);
    let Response::StorageLog(log) = ask(&sock, &Request::StorageLog { limit: 1 }) else {
        panic!("no log");
    };
    assert_eq!(log[0].kind, RunKind::Remove);
    assert_eq!(log[0].steps[0].entry.as_ref().unwrap().label, "app one");
    assert_eq!(log[0].steps[0].freed_measured, Some(68));
}

#[test]
fn remove_requests_out_of_shape_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (sock, calls) = daemon(dir.path());
    let remove = |kind, paths: Vec<String>| Request::StorageRun {
        verb: StorageVerb::Remove {
            kind,
            paths,
            bulk: false,
        },
    };
    for bad in [
        remove(CategoryKind::LibraryCaches, vec!["/c/a".into(); 101]),
        remove(CategoryKind::LibraryCaches, vec!["c/a".into()]),
        remove(CategoryKind::Docker, vec!["/d".into()]),
    ] {
        let resp = ask(&sock, &bad);
        assert!(matches!(resp, Response::Error(_)), "{resp:?}");
    }
    assert_eq!(ask(&sock, &Request::StorageNow), Response::StorageNow(None));
    thread::sleep(Duration::from_millis(300));
    assert!(!calls.exists());
}
