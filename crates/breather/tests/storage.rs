mod common;

use breather_storage::spawn::SpawnLocked;
use std::path::{Path, PathBuf};
use std::process::Command;

use breather::storage::{Cmd, approve, approved_units, execute};
use breather_proto::storage::{Action, RunKind};
use breather_proto::{Request, Response};
use breather_storage::clean::Env;
use breather_storage::tools::{Tool, Tools};

use common::{Daemon, GREEN};

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../testing/fake_script.rs"
));

const GB: u64 = 1 << 30;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .locked_output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A temp HOME with one repo under `dev/` and a merged, clean agent worktree; tools are fakes
/// except git, du and tar, so nothing outside the temp dir is read or changed.
struct Lab {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    bin: PathBuf,
    worktree: PathBuf,
}

fn lab() -> Lab {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = root.join("home");
    let dev = home.join("dev");
    let bin = root.join("bin");
    std::fs::create_dir_all(&dev).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    let main = dev.join("acme");
    git(&dev, &["init", "-q", "-b", "main", "acme"]);
    std::fs::write(main.join("README.md"), "hello\n").unwrap();
    git(&main, &["add", "README.md"]);
    git(&main, &["commit", "-q", "-m", "init"]);
    git(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
    let origin = root.join("origin.git");
    git(
        &main,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&main, &["push", "-q", "-u", "origin", "main"]);
    git(&main, &["remote", "set-head", "origin", "main"]);
    let worktree = main.join(".claude/worktrees/done");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            worktree.to_str().unwrap(),
            "main",
        ],
    );
    // Past the one-hour hold on new agent worktrees: macOS lowers the birth time to an older mtime.
    let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(7_200);
    std::fs::File::open(&worktree)
        .unwrap()
        .set_modified(two_hours_ago)
        .unwrap();
    let real = Tools::resolve();
    for tool in [Tool::Git, Tool::Du, Tool::Tar] {
        std::os::unix::fs::symlink(real.path(tool).unwrap(), bin.join(tool.name())).unwrap();
    }
    let lsof = bin.join("lsof");
    fake_script(&lsof, "printf 'p1\\nn/nonexistent-cwd\\n'");
    Lab {
        _tmp: tmp,
        home,
        bin,
        worktree,
    }
}

impl Lab {
    fn env(&self) -> Env {
        let mut env = Env::for_home(&self.home);
        env.extra_roots = vec![];
        env.tools = Tools::resolve_in(std::slice::from_ref(&self.bin));
        env.free_space = Box::new(|| Some(10 * GB));
        env
    }
}

fn no_daemon() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("breatherd.sock");
    (dir, sock)
}

#[test]
fn cli_dry_run_prints_plan() {
    let lab = lab();
    let (_dir, sock) = no_daemon();
    let done = execute(Cmd::Clean { dry_run: true }, &lab.env(), &sock);
    assert_eq!(done.code, 0, "{}", done.out);
    let wt = lab.worktree.display().to_string();
    assert!(
        done.out.contains(&format!("would remove {wt}")),
        "{}",
        done.out
    );
    assert!(
        done.out.contains("pnpm store prune: skipped"),
        "{}",
        done.out
    );
    assert!(done.out.contains("decide: 0"), "{}", done.out);
    // Nothing changed, and breatherd being down is only a warning.
    assert!(lab.worktree.exists());
    assert!(
        done.warn
            .as_deref()
            .is_some_and(|w| w.contains("not running")),
        "{:?}",
        done.warn
    );
}

#[test]
fn dry_run_lists_each_removal_and_never_a_freed_figure() {
    let lab = lab();
    let (_dir, sock) = no_daemon();
    let done = execute(Cmd::Clean { dry_run: true }, &lab.env(), &sock);
    let out = &done.out;
    let wt = lab.worktree.display().to_string();
    let repo = lab.home.join("dev/acme").display().to_string();
    assert!(out.starts_with("dry run: free now 10.7 GB\n"), "{out}");
    assert!(!out.contains("freed"), "{out}");
    assert!(out.contains("worktrees: would remove 1\n"), "{out}");
    let line = out
        .lines()
        .find(|l| l.starts_with(&format!("would remove {wt} ")))
        .unwrap_or_else(|| panic!("{out}"));
    assert!(line.contains(&format!("repo {repo}")), "{line}");
    assert!(line.contains("about "), "{line}");
    assert!(line.ends_with(": merged and clean"), "{line}");

    // A snoozed worktree is skipped, and the line says why.
    let keep = Cmd::Act {
        path: lab.worktree.clone(),
        action: Action::Keep {
            until_ms: i64::MAX / 2,
        },
    };
    assert_eq!(execute(keep, &lab.env(), &sock).code, 0);
    let out = execute(Cmd::Clean { dry_run: true }, &lab.env(), &sock).out;
    assert!(out.contains("worktrees: would remove 0, 1 held\n"), "{out}");
    assert!(
        out.lines()
            .any(|l| l.starts_with(&format!("held {wt}: kept by hand for "))),
        "{out}"
    );
}

#[test]
fn cli_sends_report_to_breatherd() {
    let lab = lab();
    let d = Daemon::start(GREEN);
    let done = execute(Cmd::Clean { dry_run: true }, &lab.env(), &d.sock());
    assert_eq!(done.code, 0, "{}", done.out);
    assert_eq!(done.warn, None);
    let Ok(Response::StorageReport(Some(report))) =
        breather::client::request(&d.sock(), &Request::StorageReport)
    else {
        panic!("no report stored");
    };
    assert_eq!(report.kind, RunKind::DryRun);
    assert!(
        report
            .worktrees
            .iter()
            .any(|r| Path::new(&r.path) == lab.worktree)
    );

    // `breather storage` prints that stored report.
    let shown = execute(Cmd::Show, &lab.env(), &d.sock());
    assert_eq!(shown.code, 0);
    assert!(shown.out.starts_with("dry run"), "{}", shown.out);
}

#[test]
fn show_without_breatherd_exits_2() {
    let lab = lab();
    let (_dir, sock) = no_daemon();
    let done = execute(Cmd::Show, &lab.env(), &sock);
    assert_eq!(done.code, 2);
}

#[test]
fn act_requires_existing_worktree() {
    let lab = lab();
    let (_dir, sock) = no_daemon();
    let missing = lab.home.join("dev/acme/.claude/worktrees/gone");
    let plain = lab.home.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    // git walks up from a folder inside a repo; that must not make it a worktree.
    let inside = lab.home.join("dev/acme/src");
    std::fs::create_dir_all(&inside).unwrap();
    for path in [missing, plain, inside] {
        let done = execute(
            Cmd::Act {
                path: path.clone(),
                action: Action::Lighten,
            },
            &lab.env(),
            &sock,
        );
        assert_eq!(done.code, 1, "{}", done.out);
        assert!(done.out.contains("worktree"), "{}", done.out);
    }
}

#[test]
fn act_delete_prints_the_archive_folder() {
    let lab = lab();
    let (_dir, sock) = no_daemon();
    let done = execute(
        Cmd::Act {
            path: lab.worktree.clone(),
            action: Action::Delete,
        },
        &lab.env(),
        &sock,
    );
    assert_eq!(done.code, 0, "{}", done.out);
    assert!(!lab.worktree.exists());
    let archive_root = lab.home.join(".breather/storage/archive");
    let line = done
        .out
        .lines()
        .find(|l| l.starts_with("archive "))
        .unwrap_or_else(|| panic!("{}", done.out));
    let archive = Path::new(line.trim_start_matches("archive "));
    assert!(archive.starts_with(&archive_root), "{line}");
    assert!(archive.join("summary.json").is_file(), "{line}");
}

#[test]
fn binary_wires_storage_subcommands() {
    let dir = tempfile::tempdir().unwrap();
    let breather = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_breather"))
            .args(args)
            .env("HOME", dir.path())
            .env("BREATHER_HOME", dir.path())
            .locked_output()
            .unwrap()
    };
    let shown = breather(&["storage"]);
    assert_eq!(shown.status.code(), Some(2), "{shown:?}");
    let gone = dir.path().join("gone");
    let act = breather(&["storage", "act", gone.to_str().unwrap(), "delete"]);
    assert_eq!(act.status.code(), Some(1), "{act:?}");
    assert!(String::from_utf8_lossy(&act.stderr).contains("no such worktree"));
    let bad = breather(&["storage", "act", gone.to_str().unwrap(), "explode"]);
    assert_eq!(bad.status.code(), Some(2), "{bad:?}");
    // No breatherd in the temp home: the verb is wired, the daemon is missing.
    let reviewed = breather(&["storage", "reviewed"]);
    assert_eq!(reviewed.status.code(), Some(2), "{reviewed:?}");
}

/// Stores a dry run that listed `path`.
fn store_dry_run(sock: &Path, path: &str) {
    use breather_proto::storage::{Report, RunKind, Skip, StepKind, StepResult, Unit};
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let report = Report {
        kind: RunKind::DryRun,
        started_ms: at - 1,
        finished_ms: at,
        free_before: None,
        free_after: None,
        steps: vec![StepResult {
            kind: StepKind::RustTrim,
            freed_measured: None,
            detail: String::new(),
            skipped: Some(Skip::DryRun),
            paths: vec![path.into()],
            entry: None,
            units: vec![Unit {
                path: path.into(),
                dev: 1,
                ino: 2,
            }],
        }],
        worktrees: vec![],
        categories: vec![],
        log: vec![],
    };
    breather::client::request(sock, &Request::StorageWrite(report)).unwrap();
}

/// What `reviewed on` answers to `typed`, and what it printed before asking.
fn confirm(sock: &Path, at_terminal: bool, typed: &str) -> (u8, String) {
    let mut shown = Vec::new();
    let done = approve(sock, at_terminal, &mut typed.as_bytes(), &mut shown);
    (done.code, String::from_utf8(shown).unwrap() + &done.out)
}

fn approved(sock: &Path) -> Vec<String> {
    approved_units(sock).into_iter().map(|u| u.path).collect()
}

#[test]
fn approving_needs_a_terminal_and_a_typed_yes() {
    let d = Daemon::start(GREEN);
    let sock = d.sock();
    store_dry_run(&sock, "/r/target/debug/incremental/a");

    let (code, out) = confirm(&sock, false, "yes\n");
    assert_eq!(code, 1);
    assert!(out.contains("terminal"), "{out}");
    for typed in ["no\n", "y\n", "", "YES please\n"] {
        assert_eq!(confirm(&sock, true, typed).0, 1, "{typed:?}");
    }
    assert!(approved(&sock).is_empty());

    let (code, out) = confirm(&sock, true, "yes\n");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("/r/target/debug/incremental/a"), "{out}");
    assert!(out.contains("automatic cleans"), "{out}");
    assert_eq!(approved(&sock), ["/r/target/debug/incremental/a"]);
}

#[test]
fn a_bare_reviewed_only_shows_the_state() {
    let lab = lab();
    let d = Daemon::start(GREEN);
    let sock = d.sock();
    store_dry_run(&sock, "/r/a");
    let shown = execute(Cmd::Reviewed { reviewed: None }, &lab.env(), &sock);
    assert_eq!(shown.code, 0, "{}", shown.out);
    assert!(shown.out.contains("dry run reviewed: no"), "{}", shown.out);
    assert!(
        shown.out.contains("waiting for approval: 1"),
        "{}",
        shown.out
    );
    assert!(approved(&sock).is_empty());

    confirm(&sock, true, "yes\n");
    let off = execute(
        Cmd::Reviewed {
            reviewed: Some(false),
        },
        &lab.env(),
        &sock,
    );
    assert!(off.out.contains("dry run reviewed: no"), "{}", off.out);
    assert!(approved(&sock).is_empty());
}

#[test]
fn reviewed_on_from_a_pipe_is_refused_by_the_binary() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_breather"))
        .args(["storage", "reviewed", "on"])
        .env("HOME", dir.path())
        .env("BREATHER_HOME", dir.path())
        .stdin(std::process::Stdio::piped())
        .locked_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("terminal"),
        "{out:?}"
    );
}

/// Holds `<breatherd home>/storage/run.lock` the way a running `breather storage` does.
fn hold_lock(breatherd_home: &Path) -> breather::storage::lock::RunLock {
    breather::storage::lock::RunLock::take(&breatherd_home.join("storage/run.lock"))
        .unwrap()
        .expect("lock free")
}

#[test]
fn second_run_refused_while_one_holds_the_lock() {
    let lab = lab();
    let (dir, sock) = no_daemon();
    let _held = hold_lock(dir.path());
    for cmd in [
        Cmd::Scan,
        Cmd::Clean { dry_run: true },
        Cmd::Clean { dry_run: false },
        Cmd::Act {
            path: lab.worktree.clone(),
            action: Action::Delete,
        },
    ] {
        let done = execute(cmd, &lab.env(), &sock);
        assert_eq!(done.code, 3, "{}", done.out);
        assert!(done.out.contains("another storage run"), "{}", done.out);
    }
    assert!(lab.worktree.exists());
    assert!(!lab.home.join(".breather/storage/archive").exists());
    // The report command needs no lock.
    assert_eq!(execute(Cmd::Show, &lab.env(), &sock).code, 2);
}

#[test]
fn second_process_exits_3_while_the_lock_is_held() {
    let dir = tempfile::tempdir().unwrap();
    let _held = hold_lock(dir.path());
    let out = Command::new(env!("CARGO_BIN_EXE_breather"))
        .args(["storage", "clean", "--dry-run"])
        .env("HOME", dir.path())
        .env("BREATHER_HOME", dir.path())
        .locked_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("another storage run"));
}

#[test]
fn lock_is_released_when_the_run_ends() {
    let lab = lab();
    let (_dir, sock) = no_daemon();
    for _ in 0..2 {
        let done = execute(Cmd::Clean { dry_run: true }, &lab.env(), &sock);
        assert_eq!(done.code, 0, "{}", done.out);
    }
}

#[test]
fn auto_switch_and_show_print_the_state() {
    let lab = lab();
    let d = Daemon::start(GREEN);
    let shown = execute(Cmd::Show, &lab.env(), &d.sock());
    assert_eq!(shown.code, 0);
    assert!(shown.out.contains("automatic runs: off"), "{}", shown.out);

    let on = execute(Cmd::Auto { enabled: true }, &lab.env(), &d.sock());
    assert_eq!(on.code, 0, "{}", on.out);
    assert!(on.out.contains("automatic runs: on"), "{}", on.out);
    let shown = execute(Cmd::Show, &lab.env(), &d.sock());
    assert!(shown.out.contains("automatic runs: on"), "{}", shown.out);

    let off = execute(Cmd::Auto { enabled: false }, &lab.env(), &d.sock());
    assert!(off.out.contains("automatic runs: off"), "{}", off.out);
}

#[test]
fn auto_without_breatherd_exits_2() {
    let lab = lab();
    let (_dir, sock) = no_daemon();
    let done = execute(Cmd::Auto { enabled: true }, &lab.env(), &sock);
    assert_eq!(done.code, 2);
}

#[test]
fn cli_remove_reports_each_path() {
    use breather_proto::storage::CategoryKind;
    let lab = lab();
    let (_dir, sock) = no_daemon();
    let mut env = lab.env();
    env.app_dirs = vec![];
    let cache = lab.home.join("Library/Caches/com.example.app");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("blob"), "x".repeat(10_000)).unwrap();
    let outside = lab.home.join("dev/acme");
    let remove = |paths: Vec<PathBuf>| Cmd::Remove {
        kind: CategoryKind::LibraryCaches,
        paths,
        bulk: false,
    };

    let done = execute(remove(vec![cache.clone(), outside.clone()]), &env, &sock);
    assert_eq!(done.code, 1, "one path was refused: {}", done.out);
    assert!(done.out.contains("removed com.example.app"), "{}", done.out);
    assert!(done.out.contains("skipped acme"), "{}", done.out);
    assert!(!cache.exists() && outside.exists());

    let many = remove(vec![outside.clone(); 101]);
    let done = execute(many, &env, &sock);
    assert_eq!(done.code, 1);
    assert!(done.out.starts_with("nothing was removed"), "{}", done.out);
}

#[test]
fn several_paths_on_the_command_line_are_a_bulk_removal() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let caches: Vec<PathBuf> = ["a", "b", "c"]
        .iter()
        .map(|name| {
            let cache = home.join("Library/Caches").join(name);
            std::fs::create_dir_all(&cache).unwrap();
            std::fs::write(cache.join("blob"), "x").unwrap();
            cache
        })
        .collect();
    let remove = |extra: &[&str], paths: &[PathBuf]| {
        Command::new(env!("CARGO_BIN_EXE_breather"))
            .args(["storage", "remove", "--kind", "library-caches"])
            .args(extra)
            .args(paths)
            .env("HOME", &home)
            .env("BREATHER_HOME", &home)
            .locked_output()
            .unwrap()
    };

    // All three were written just now: a bulk removal leaves them.
    assert_eq!(remove(&[], &caches[..2]).status.code(), Some(1));
    assert_eq!(remove(&["--bulk"], &caches[2..]).status.code(), Some(1));
    assert!(caches.iter().all(|c| c.exists()));
    // One path picked by hand goes whatever its age.
    remove(&[], &caches[..1]);
    assert!(!caches[0].exists() && caches[1].exists());
}
