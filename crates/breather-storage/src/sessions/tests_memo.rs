use std::os::unix::fs::PermissionsExt;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

const WT: &str = "/Users/dev/acme/.claude/worktrees";

fn roots(dir: &Path) -> SessionRoots {
    SessionRoots {
        desktop_sessions: dir.join("desktop"),
        projects: dir.join("projects"),
        live_sessions: dir.join("sessions"),
        registry: dir.join("git-worktrees.json"),
        cache: None,
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn load(roots: &SessionRoots, memo: &DesktopMemo) -> SessionIndex {
    SessionIndex::load_memo(
        roots,
        &Probe {
            now_ms: now_ms(),
            pid_alive: &|_| false,
        },
        memo,
    )
}

/// Desktop record `id` whose cwd is worktree `wt`.
fn record(roots: &SessionRoots, wt: &str, id: &str, title: &str) -> PathBuf {
    let org = roots.desktop_sessions.join("acct").join("org");
    fs::create_dir_all(&org).unwrap();
    let file = org.join(format!("{id}.json"));
    let v = serde_json::json!({
        "sessionId": id,
        "cwd": Path::new(WT).join(wt),
        "title": title,
        "isArchived": true,
        "lastActivityAt": 1_700_000_000_000i64,
    });
    fs::write(&file, v.to_string()).unwrap();
    file
}

fn titles(index: &SessionIndex, wt: &str) -> Vec<String> {
    index
        .sessions_for(&Path::new(WT).join(wt))
        .into_iter()
        .filter_map(|r| r.title)
        .collect()
}

#[test]
fn reload_reads_no_unchanged_desktop_record() {
    let dir = tempfile::tempdir().unwrap();
    let roots = roots(dir.path());
    record(&roots, "alpha", "local_a", "Alpha");
    let beta = record(&roots, "beta", "local_b", "Beta");
    let gamma = record(&roots, "gamma", "local_g", "Gamma");
    let memo = DesktopMemo::default();

    load(&roots, &memo);
    assert_eq!(memo.reads(), 3);
    let again = load(&roots, &memo);
    assert_eq!(memo.reads(), 3, "an unchanged record was read again");
    assert_eq!(titles(&again, "alpha"), vec!["Alpha"]);

    // A changed record and a new one are read; a removed one is gone.
    record(&roots, "beta", "local_b", "Beta renamed");
    let _ = beta;
    record(&roots, "delta", "local_d", "Delta");
    fs::remove_file(&gamma).unwrap();
    let third = load(&roots, &memo);
    assert_eq!(memo.reads(), 5);
    assert_eq!(titles(&third, "beta"), vec!["Beta renamed"]);
    assert_eq!(titles(&third, "delta"), vec!["Delta"]);
    assert!(titles(&third, "gamma").is_empty());
}

#[test]
fn unreadable_desktop_record_still_taints_with_the_memo() {
    let dir = tempfile::tempdir().unwrap();
    let roots = roots(dir.path());
    let file = record(&roots, "alpha", "local_a", "Alpha");
    let alpha = Path::new(WT).join("alpha");
    let memo = DesktopMemo::default();
    load(&roots, &memo);

    // Unreadable now, same size and mtime: marked again, never served from the memo.
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    let index = load(&roots, &memo);
    assert_eq!(index.unreadable().len(), 1);
    assert_eq!(index.unreadable()[0].kind, StoreKind::Desktop);
    assert!(index.taints(&alpha, true));
    assert!(titles(&index, "alpha").is_empty());

    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let index = load(&roots, &memo);
    assert!(index.unreadable().is_empty());
    assert_eq!(titles(&index, "alpha"), vec!["Alpha"]);
}

#[test]
fn a_same_size_rewrite_with_its_mtime_put_back_is_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let roots = roots(dir.path());
    let file = record(&roots, "alpha", "local_a", "Alpha");
    let memo = DesktopMemo::default();
    load(&roots, &memo);
    let mtime = fs::metadata(&file).unwrap().modified().unwrap();

    record(&roots, "alpha", "local_a", "Omega");
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(mtime)
        .unwrap();

    let index = load(&roots, &memo);
    assert_eq!(
        memo.reads(),
        2,
        "ctime changed, so the record is read again"
    );
    assert_eq!(titles(&index, "alpha"), vec!["Omega"]);
}

#[test]
fn recheck_reads_the_records_tied_to_the_worktree_again() {
    let dir = tempfile::tempdir().unwrap();
    let roots = roots(dir.path());
    record(&roots, "alpha", "local_a", "Alpha");
    record(&roots, "beta", "local_b", "Beta");
    let memo = DesktopMemo::default();
    load(&roots, &memo);

    let probe = Probe {
        now_ms: now_ms(),
        pid_alive: &|_| false,
    };
    let alpha = Path::new(WT).join("alpha");
    SessionIndex::load_fresh_for(&roots, &probe, &memo, &alpha);
    assert_eq!(memo.reads(), 3, "only alpha's record is read again");
}
