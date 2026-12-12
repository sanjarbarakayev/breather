use std::os::unix::fs::PermissionsExt;

use super::*;

const WT: &str = "/Users/dev/acme/.claude/worktrees";

fn roots(dir: &Path) -> SessionRoots {
    SessionRoots {
        desktop_sessions: dir.join("desktop"),
        projects: dir.join("projects"),
        live_sessions: dir.join("sessions"),
        registry: dir.join("git-worktrees.json"),
        cache: Some(dir.join("breatherd/storage/session-index.json")),
    }
}

fn load(roots: &SessionRoots) -> SessionIndex {
    SessionIndex::load_with(
        roots,
        &Probe {
            now_ms: 1_797_033_600_000,
            pid_alive: &|_| false,
        },
    )
}

/// Transcript `id` of a session that ran in worktree `wt`.
fn transcript(roots: &SessionRoots, wt: &str, id: &str) -> PathBuf {
    let path = Path::new(WT).join(wt);
    let dir = roots.projects.join(encode_cwd(&path));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{id}.jsonl"));
    let line = format!(
        "{{\"cwd\":\"{}\",\"timestamp\":\"2026-12-01T10:00:00.000Z\"}}\n",
        path.display()
    );
    fs::write(&file, line).unwrap();
    file
}

fn ids(index: &SessionIndex, wt: &str) -> Vec<String> {
    index
        .sessions_for(&Path::new(WT).join(wt))
        .into_iter()
        .map(|r| r.id)
        .collect()
}

#[test]
fn second_load_reads_no_unchanged_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let roots = roots(dir.path());
    transcript(&roots, "alpha", "cli-a");
    let beta = transcript(&roots, "beta", "cli-b");

    let first = load(&roots);
    assert_eq!(first.transcript_reads(), 2);
    let second = load(&roots);
    assert_eq!(second.transcript_reads(), 0);
    assert_eq!(ids(&second, "alpha"), vec!["cli-a"]);
    assert_eq!(ids(&second, "beta"), vec!["cli-b"]);

    // A changed file and a new one are read; the others still come from the cache.
    fs::write(&beta, "{\"customTitle\":\"Beta\",\"cwd\":\"/elsewhere\"}\n").unwrap();
    transcript(&roots, "gamma", "cli-g");
    let third = load(&roots);
    assert_eq!(third.transcript_reads(), 2);
    let beta_refs = third.sessions_for(&Path::new(WT).join("beta"));
    assert_eq!(beta_refs[0].title.as_deref(), Some("Beta"));
    assert_eq!(ids(&third, "gamma"), vec!["cli-g"]);
    assert_eq!(load(&roots).transcript_reads(), 0);
}

#[test]
fn corrupt_cache_is_ignored_and_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let roots = roots(dir.path());
    transcript(&roots, "alpha", "cli-a");
    let cache = roots.cache.clone().unwrap();
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    fs::write(&cache, "{\"version\":1,\"files\":").unwrap();

    let index = load(&roots);
    assert_eq!(index.transcript_reads(), 1);
    assert_eq!(ids(&index, "alpha"), vec!["cli-a"]);
    assert_eq!(load(&roots).transcript_reads(), 0);
}

#[test]
fn unreadable_transcript_taints_with_the_cache() {
    let dir = tempfile::tempdir().unwrap();
    let roots = roots(dir.path());
    let file = transcript(&roots, "alpha", "cli-a");
    let alpha = Path::new(WT).join("alpha");
    load(&roots);

    // Unreadable now, same size and mtime: still marked, never served from the cache.
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    let index = load(&roots);
    assert_eq!(index.unreadable().len(), 1);
    assert_eq!(index.unreadable()[0].kind, StoreKind::Transcript);
    assert!(index.taints(&alpha, true));
    assert!(ids(&index, "alpha").is_empty());

    // Dropped from the cache while unreadable: readable again (mtime unchanged), it is read.
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let index = load(&roots);
    assert_eq!(index.transcript_reads(), 1);
    assert!(index.unreadable().is_empty());
    assert!(!index.taints(&alpha, true));
}

#[test]
fn a_cache_from_an_older_scanner_is_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let roots = roots(dir.path());
    let file = transcript(&roots, "alpha", "cli-a");
    let (size, mtime_ns) = cache::stamp(&fs::metadata(&file).unwrap()).unwrap();
    // Written by scanner version 1: same stamp, but its rules found nothing here.
    let key = canon(&file).to_string_lossy().into_owned();
    let old = serde_json::json!({
        "version": 1,
        "files": {key: {"size": size, "mtime_ns": mtime_ns, "cwds": [], "relocated": [],
            "title": null, "last_ms": null}}
    });
    let cache = roots.cache.clone().unwrap();
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    fs::write(&cache, old.to_string()).unwrap();

    let index = load(&roots);
    assert_eq!(index.transcript_reads(), 1);
    assert_eq!(ids(&index, "alpha"), vec!["cli-a"]);
}
