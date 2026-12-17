use breather_proto::storage::{
    Category, CategoryEntry, CategoryKind, ENTRIES_MAX, Report, ReportSummary, RunKind, Skip,
    StepKind, StepResult,
};
use breather_proto::{Request, StorageVerb};

fn entry(path: &str, size: u64) -> CategoryEntry {
    CategoryEntry {
        path: path.into(),
        label: path.trim_start_matches('/').into(),
        size: Some(size),
        touched_ms: Some(1),
        removable: true,
        blocked: None,
    }
}

fn category(kind: CategoryKind, entries: Vec<CategoryEntry>) -> Category {
    Category {
        kind,
        label: None,
        size_estimate: Some(entries.iter().filter_map(|e| e.size).sum()),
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

fn removed(path: &str, size: u64, skipped: Option<Skip>) -> StepResult {
    StepResult {
        kind: StepKind::Remove,
        freed_measured: skipped.is_none().then_some(size as i64),
        detail: String::new(),
        skipped,
        paths: vec![],
        entry: Some(entry(path, size)),
        units: Vec::new(),
    }
}

#[test]
fn reports_round_trip_with_entries() {
    let mut r = report(
        RunKind::Scan,
        10,
        vec![category(
            CategoryKind::LibraryCaches,
            vec![CategoryEntry {
                blocked: Some(Skip::InUse),
                removable: false,
                ..entry("/c/a", 5)
            }],
        )],
    );
    r.steps = vec![removed("/c/b", 3, None)];
    let json = serde_json::to_string(&r).unwrap();
    assert_eq!(serde_json::from_str::<Report>(&json).unwrap(), r);
}

#[test]
fn old_reports_without_entries_still_load() {
    let old = r#"{"kind":"Clean","started_ms":1,"finished_ms":2,"free_before":3,
        "free_after":4,"steps":[{"kind":"BuildCaches","freed_measured":5,"detail":"",
        "skipped":null}],"worktrees":[],"categories":[{"kind":"BuildOutput","label":null,
        "size_estimate":6,"skipped":null}]}"#;
    let r: Report = serde_json::from_str(old).unwrap();
    assert!(r.categories[0].entries.is_empty());
    assert_eq!(r.categories[0].entries_more, 0);
    assert_eq!(r.steps[0].entry, None);
    assert_eq!(r.steps[0].freed_measured, Some(5));
}

#[test]
fn remove_verb_round_trips() {
    let req = Request::StorageRun {
        verb: StorageVerb::Remove {
            kind: CategoryKind::BuildOutput,
            paths: vec!["/dev/web-ui/node_modules".into()],
            bulk: true,
        },
    };
    let json = serde_json::to_string(&req).unwrap();
    assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), req);
}

/// An older client sends no `bulk`: it reads as a hand-picked removal.
#[test]
fn a_remove_without_the_bulk_flag_is_not_bulk() {
    let old = r#"{"remove":{"kind":"BuildOutput","paths":["/a"]}}"#;
    let verb: StorageVerb = serde_json::from_str(old).unwrap();
    assert!(matches!(verb, StorageVerb::Remove { bulk: false, .. }));
}

#[test]
fn bounded_keeps_the_largest_entries_and_counts_the_rest() {
    let many: Vec<CategoryEntry> = (0..ENTRIES_MAX as u64 + 12)
        .rev()
        .map(|i| CategoryEntry {
            label: "x".repeat(300),
            ..entry(&format!("/c/{i}"), i)
        })
        .collect();
    let mut c = category(CategoryKind::LibraryCaches, many);
    c.entries_more = 3;
    let b = report(RunKind::Scan, 5, vec![c]).bounded();
    let c = &b.categories[0];
    assert_eq!(c.entries.len(), ENTRIES_MAX);
    assert_eq!(c.entries_more, 15);
    assert_eq!(c.entries[0].size, Some(ENTRIES_MAX as u64 + 11));
    assert!(c.entries[0].label.chars().count() <= 123);
}

#[test]
fn a_later_removal_takes_its_entries_out_of_the_scan() {
    let scan = report(
        RunKind::Scan,
        10,
        vec![
            category(
                CategoryKind::LibraryCaches,
                vec![entry("/c/a", 100), entry("/c/b", 40), entry("/c/c", 7)],
            ),
            category(CategoryKind::DerivedData, vec![entry("/d/x", 9)]),
        ],
    );
    let mut removal = report(
        RunKind::Remove,
        20,
        vec![category(CategoryKind::LibraryCaches, vec![])],
    );
    removal.steps = vec![
        removed("/c/a", 90, None),
        removed("/c/b", 40, Some(Skip::InUse)),
        // Left out of the bounded scan: its size is unknown here, so nothing changes.
        removed("/c/unlisted", 5, None),
    ];
    let mut listed = scan.clone();
    listed.categories[0].entries_more = 1;
    listed.categories[0].size_estimate = Some(152);

    let after = listed.after_removal(&removal);
    let caches = &after.categories[0];
    let paths: Vec<&str> = caches.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["/c/b", "/c/c"]);
    // The scan's own figure for the listed entry, never the removal's du.
    assert_eq!(caches.size_estimate, Some(152 - 100));
    assert_eq!(caches.entries_more, 1);
    assert_eq!(after.categories[1], scan.categories[1]);
    assert_eq!(after.finished_ms, 10);

    // An older or a non-removal report changes nothing.
    let mut old = removal.clone();
    old.finished_ms = 5;
    assert_eq!(listed.after_removal(&old), listed);
    let mut clean = removal;
    clean.kind = RunKind::Clean;
    assert_eq!(listed.after_removal(&clean), listed);
}

#[test]
fn an_entry_found_already_gone_leaves_the_list() {
    let scan = report(
        RunKind::Scan,
        10,
        vec![category(
            CategoryKind::BuildOutput,
            vec![entry("/b/gone", 50), entry("/b/kept", 5)],
        )],
    );
    let mut removal = report(RunKind::Remove, 20, vec![]);
    removal.steps = vec![removed("/b/gone", 0, Some(Skip::Gone))];
    let after = scan.after_removal(&removal);
    assert_eq!(after.categories[0].entries, vec![entry("/b/kept", 5)]);
}

#[test]
fn summary_keeps_the_removed_entry() {
    let mut removal = report(RunKind::Remove, 20, vec![]);
    removal.steps = vec![removed("/c/a", 9, None)];
    let s = ReportSummary::of(&removal);
    assert_eq!(s.kind, RunKind::Remove);
    assert_eq!(s.steps[0].entry.as_ref().unwrap().label, "c/a");
    assert_eq!(s.steps[0].freed_measured, Some(9));
}

#[test]
fn an_unmeasured_entry_stays_unmeasured() {
    let unmeasured = CategoryEntry {
        size: None,
        ..entry("/c/n", 0)
    };
    let scan = report(
        RunKind::Scan,
        10,
        vec![category(
            CategoryKind::LibraryCaches,
            vec![unmeasured, entry("/c/m", 4)],
        )],
    );
    let json = serde_json::to_string(&scan.bounded()).unwrap();
    assert!(json.contains(r#""size":null"#), "{json}");
    let back: Report = serde_json::from_str(&json).unwrap();
    assert_eq!(back.categories[0].entries[0].size, None);
    // Removing it subtracts nothing: its size is not known to be 0.
    let mut removal = report(RunKind::Remove, 20, vec![]);
    removal.steps = vec![removed("/c/n", 9, None)];
    let after = scan.after_removal(&removal);
    assert_eq!(after.categories[0].size_estimate, Some(4));
    assert_eq!(after.categories[0].entries, vec![entry("/c/m", 4)]);
}

#[test]
fn a_bounded_report_caps_its_units_across_steps() {
    use breather_proto::storage::Unit;
    let units = |n: u64| {
        (0..n)
            .map(|i| Unit {
                path: format!("/r/target/{i}"),
                dev: 1,
                ino: i,
            })
            .collect::<Vec<_>>()
    };
    let mut full = report(RunKind::DryRun, 5, vec![]);
    let step = StepResult {
        units: units(1500),
        ..removed("/r", 1, None)
    };
    full.steps = vec![step.clone(), step];
    let kept: usize = full.bounded().steps.iter().map(|s| s.units.len()).sum();
    assert_eq!(kept, 2000);
}
