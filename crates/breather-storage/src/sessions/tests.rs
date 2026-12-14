use super::transcript::iso_ms;
use super::*;

const NOW: i64 = 1_797_033_600_000;
const WT: &str = "/Users/dev/acme/.claude/worktrees";

fn fixture_roots() -> SessionRoots {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sessions");
    SessionRoots {
        desktop_sessions: base.join("desktop"),
        projects: base.join("projects"),
        live_sessions: base.join("sessions"),
        registry: base.join("git-worktrees.json"),
        cache: None,
    }
}

fn index_with(alive: &dyn Fn(i32) -> bool) -> SessionIndex {
    SessionIndex::load_with(
        &fixture_roots(),
        &Probe {
            now_ms: NOW,
            pid_alive: alive,
        },
    )
}

fn index() -> SessionIndex {
    index_with(&|_| false)
}

fn wt(name: &str) -> PathBuf {
    Path::new(WT).join(name)
}

fn ids(refs: &[SessionRef]) -> Vec<&str> {
    refs.iter().map(|r| r.id.as_str()).collect()
}

#[test]
fn matches_by_cwd() {
    assert_eq!(
        index().sessions_for(&wt("alpha")),
        vec![SessionRef {
            id: "local_a1".into(),
            title: Some("Alpha cleanup".into()),
            archived: Some(true),
            last_activity_ms: Some(1_796_169_600_000),
            pr_urls: vec!["https://github.com/acme/web/pull/11".into()],
            live: false,
            desktop: true,
        }]
    );
    // A sibling whose name only shares a prefix is not inside the worktree.
    assert!(index().sessions_for(&wt("alph")).is_empty());
}

#[test]
fn matches_by_worktree_path() {
    let refs = index().sessions_for(&wt("beta"));
    assert_eq!(ids(&refs), vec!["local_b1"]);
    assert_eq!(refs[0].pr_urls, vec!["https://github.com/acme/web/pull/12"]);
    assert_eq!(refs[0].title.as_deref(), Some("Beta review"));
}

#[test]
fn matches_relocated_transcript() {
    // The record's cwd is the repo root; only the old transcript's `relocated` line ties it.
    let refs = index().sessions_for(&wt("gamma"));
    assert_eq!(ids(&refs), vec!["local_g1"]);
    assert_eq!(refs[0].archived, Some(true));

    // A CLI-only transcript: title from the last custom-title, activity from timestamps.
    let refs = index().sessions_for(&wt("kappa"));
    assert_eq!(
        refs,
        vec![SessionRef {
            id: "cli-k1".into(),
            title: Some("Kappa title".into()),
            archived: None,
            last_activity_ms: Some(1_796_119_200_000),
            pr_urls: vec![],
            live: false,
            desktop: false,
        }]
    );
}

#[test]
fn registry_leased_and_pooled() {
    let index = index();
    assert_eq!(
        index.registry(&wt("delta")),
        Some(RegistryEntry {
            path: wt("delta"),
            leased_by: Some("local_d1".into()),
            pooled: false,
        })
    );
    assert_eq!(
        index.registry(&wt("epsilon")),
        Some(RegistryEntry {
            path: wt("epsilon"),
            leased_by: None,
            pooled: true,
        })
    );
    assert_eq!(index.registry(&wt("alpha")), None);
    // The lease ties the holding session to the worktree even though its cwd is elsewhere.
    assert_eq!(ids(&index.sessions_for(&wt("delta"))), vec!["local_d1"]);
}

#[test]
fn live_session_file_counts_only_if_pid_alive() {
    let index = index_with(&|pid| pid == 4242);
    let zeta = index.sessions_for(&wt("zeta"));
    assert_eq!(ids(&zeta), vec!["cli-z1"]);
    assert!(zeta[0].live);
    assert!(index.sessions_for(&wt("eta")).is_empty());

    let dead = index_with(&|_| false);
    assert!(dead.sessions_for(&wt("zeta")).is_empty());
}

#[test]
fn unarchived_record_is_live_only_within_a_day() {
    let index = index();
    assert!(index.sessions_for(&wt("theta"))[0].live);
    assert!(!index.sessions_for(&wt("iota"))[0].live);
    // Archived and old: not live.
    assert!(!index.sessions_for(&wt("alpha"))[0].live);
}

#[test]
fn unreadable_files_are_skipped() {
    let index = index();
    let names: Vec<_> = index
        .unreadable()
        .iter()
        .filter_map(|u| u.path.file_name())
        .collect();
    assert_eq!(names, vec!["local_broken.json"]);
    assert_eq!(ids(&index.sessions_for(&wt("alpha"))), vec!["local_a1"]);

    let dir = tempfile::tempdir().unwrap();
    let roots = SessionRoots {
        desktop_sessions: dir.path().join("missing-desktop"),
        projects: dir.path().join("missing-projects"),
        live_sessions: dir.path().join("sessions"),
        registry: dir.path().join("git-worktrees.json"),
        cache: None,
    };
    std::fs::create_dir(&roots.live_sessions).unwrap();
    std::fs::write(roots.live_sessions.join("77.json"), "{\"pid\":").unwrap();
    std::fs::write(&roots.registry, "{\"worktrees\":").unwrap();
    let index = SessionIndex::load_with(
        &roots,
        &Probe {
            now_ms: NOW,
            pid_alive: &|_| true,
        },
    );
    assert_eq!(index.registry(&wt("delta")), None);
    let got: Vec<(StoreKind, &Path)> = index
        .unreadable()
        .iter()
        .map(|u| (u.kind, u.path.as_path()))
        .collect();
    assert_eq!(
        got,
        vec![
            (
                StoreKind::Live,
                roots.live_sessions.join("77.json").as_path()
            ),
            (StoreKind::Registry, roots.registry.as_path()),
        ]
    );
}

/// Empty stores in a temp dir, loaded at the real current time.
fn temp_roots(dir: &Path) -> SessionRoots {
    SessionRoots {
        desktop_sessions: dir.join("desktop"),
        projects: dir.join("projects"),
        live_sessions: dir.join("sessions"),
        registry: dir.join("git-worktrees.json"),
        cache: None,
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

fn load_now(roots: &SessionRoots) -> SessionIndex {
    SessionIndex::load_with(
        roots,
        &Probe {
            now_ms: now_ms(),
            pid_alive: &|_| false,
        },
    )
}

/// A broken desktop record last written `age` ago.
fn broken_record(roots: &SessionRoots, age: std::time::Duration) {
    let dir = roots.desktop_sessions.join("org/acct");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("local_bad.json");
    std::fs::write(&path, "{\"sessionId\":").unwrap();
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(std::time::SystemTime::now() - age)
        .unwrap();
}

#[test]
fn old_unreadable_record_taints_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let roots = temp_roots(dir.path());
    broken_record(&roots, std::time::Duration::from_secs(3 * 86_400));
    let index = load_now(&roots);
    assert_eq!(index.unreadable().len(), 1);
    assert_eq!(index.unreadable()[0].kind, StoreKind::Desktop);
    assert!(index.unreadable()[0].mtime_ms.is_some());
    assert!(!index.taints(&wt("alpha"), true));
}

#[test]
fn recent_unreadable_record_taints_agent_worktrees() {
    let dir = tempfile::tempdir().unwrap();
    let roots = temp_roots(dir.path());
    broken_record(&roots, std::time::Duration::from_secs(3600));
    let index = load_now(&roots);
    assert!(index.taints(&wt("alpha"), true));
    assert!(index.taints(&wt("beta"), true));
    // Non-agent worktrees are never deleted automatically, so nothing to protect.
    assert!(!index.taints(&wt("alpha"), false));
}

#[test]
fn unreadable_transcript_dir_taints_its_worktree_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let roots = temp_roots(dir.path());
    let tdir = roots.projects.join(encode_cwd(&wt("alpha")));
    std::fs::create_dir_all(&tdir).unwrap();
    let file = tdir.join("cli-x.jsonl");
    std::fs::write(&file, "{}\n").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    let index = load_now(&roots);
    assert_eq!(index.unreadable().len(), 1);
    assert_eq!(index.unreadable()[0].kind, StoreKind::Transcript);
    assert_eq!(
        index.unreadable()[0].dir.as_deref(),
        Some(encode_cwd(&wt("alpha")).as_str())
    );
    assert!(index.taints(&wt("alpha"), true));
    assert!(!index.taints(&wt("alph"), true));
    assert!(!index.taints(&wt("beta"), true));
}

#[test]
fn unreadable_registry_taints_every_agent_worktree() {
    // It holds the parked-slot marks; an old file is no less needed than a new one.
    let dir = tempfile::tempdir().unwrap();
    let roots = temp_roots(dir.path());
    std::fs::write(&roots.registry, "{\"worktrees\":").unwrap();
    let file = std::fs::File::options()
        .write(true)
        .open(&roots.registry)
        .unwrap();
    file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 86_400))
        .unwrap();
    let index = load_now(&roots);
    assert!(index.taints(&wt("alpha"), true));
    assert!(!index.taints(&wt("alpha"), false));
}

#[test]
fn paths_match_through_symlinks_and_trailing_slashes() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().canonicalize().unwrap().join("real");
    let worktree = real.join("acme/.claude/worktrees/sym");
    std::fs::create_dir_all(&worktree).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let via_link = link.join("acme/.claude/worktrees/sym");

    let roots = temp_roots(dir.path());
    let records = roots.desktop_sessions.join("org/acct");
    std::fs::create_dir_all(&records).unwrap();
    std::fs::write(
        records.join("local_s1.json"),
        format!(
            r#"{{"sessionId":"local_s1","cwd":"{}/","isArchived":true,"lastActivityAt":1}}"#,
            via_link.display()
        ),
    )
    .unwrap();
    std::fs::write(
        &roots.registry,
        format!(
            r#"{{"worktrees":{{"sym":{{"path":"{}/","leasedBy":null,"pooledAt":1}}}}}}"#,
            via_link.display()
        ),
    )
    .unwrap();

    let index = load_now(&roots);
    for query in [&worktree, &via_link] {
        assert_eq!(
            ids(&index.sessions_for(query)),
            vec!["local_s1"],
            "{query:?}"
        );
        assert!(index.registry(query).is_some_and(|e| e.pooled), "{query:?}");
    }
}

#[test]
fn iso_timestamps_parse_to_epoch_ms() {
    assert_eq!(iso_ms("2026-12-01T10:00:00.000Z"), Some(1_796_119_200_000));
    assert_eq!(iso_ms("2026-12-01T15:00:00+05:00"), Some(1_796_119_200_000));
    assert_eq!(iso_ms("2026-12-01T09:59:58.5Z"), Some(1_796_119_198_500));
    assert_eq!(iso_ms("not a date"), None);
}

#[test]
fn encode_matches_claude_project_dirs() {
    assert_eq!(
        encode_cwd(&wt("kappa")),
        "-Users-dev-acme--claude-worktrees-kappa"
    );
}

fn desktop_record(root: &Path, file: &str, v: serde_json::Value) -> PathBuf {
    let org = root.join("acct").join("org");
    fs::create_dir_all(&org).unwrap();
    let path = org.join(file);
    fs::write(&path, v.to_string()).unwrap();
    path
}

#[test]
fn desktop_titles_map_cli_ids_and_skip_archived() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    desktop_record(
        root,
        "local_a.json",
        serde_json::json!({
            "sessionId": "local_a",
            "title": "Fix login",
            "cliSessionId": "cli-1",
            "lastAssistantCliSessionId": "cli-2",
            "priorCliSessionIds": ["cli-0"],
        }),
    );
    desktop_record(
        root,
        "local_b.json",
        serde_json::json!({
            "sessionId": "local_b",
            "title": "Old work",
            "isArchived": true,
            "cliSessionId": "cli-9",
        }),
    );
    desktop_record(
        root,
        "local_c.json",
        serde_json::json!({ "sessionId": "local_c", "cliSessionId": "cli-untitled" }),
    );
    desktop_record(
        root,
        "other.json",
        serde_json::json!({ "sessionId": "x", "title": "t", "cliSessionId": "cli-x" }),
    );
    let titles = desktop_titles(root, &DesktopMemo::default());
    let mut pairs: Vec<(&str, &str)> = titles
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    pairs.sort_unstable();
    assert_eq!(
        pairs,
        vec![
            ("cli-0", "Fix login"),
            ("cli-1", "Fix login"),
            ("cli-2", "Fix login"),
        ]
    );
    assert!(desktop_titles(&root.join("missing"), &DesktopMemo::default()).is_empty());
}

#[test]
fn desktop_titles_reread_only_changed_records() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let record = |file: &str, title: &str, cli: &str| {
        desktop_record(
            root,
            file,
            serde_json::json!({ "sessionId": file, "title": title, "cliSessionId": cli }),
        )
    };
    record("local_a.json", "A", "cli-a");
    record("local_b.json", "B", "cli-b");
    let memo = DesktopMemo::default();
    assert_eq!(desktop_titles(root, &memo).len(), 2);
    assert_eq!(memo.reads(), 2);
    assert_eq!(desktop_titles(root, &memo).len(), 2);
    assert_eq!(memo.reads(), 2);
    record("local_b.json", "B renamed", "cli-b");
    let titles = desktop_titles(root, &memo);
    assert_eq!(memo.reads(), 3);
    assert_eq!(titles.get("cli-b").map(String::as_str), Some("B renamed"));
    assert_eq!(titles.get("cli-a").map(String::as_str), Some("A"));
}
