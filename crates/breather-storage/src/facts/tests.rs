use super::*;
use crate::spawn::SpawnLocked;
use std::process::Command;

const REBUILDABLE: [&str; 19] = [
    "node_modules",
    ".next",
    "dist",
    "build",
    "coverage",
    ".turbo",
    "target",
    ".cache",
    ".nuxt",
    ".output",
    "test-results",
    "playwright-report",
    ".vite",
    ".svelte-kit",
    ".eslintcache",
    ".vercel",
    "storybook-static",
    ".parcel-cache",
    ".husky/_",
];
const REBUILDABLE_FILES: [&str; 6] = [
    "app.tsbuildinfo",
    "debug.log",
    ".DS_Store",
    "auto-imports.d.ts",
    "components.d.ts",
    "typed-router.d.ts",
];

/// A bare origin and a main checkout pushed to it, isolated from the user's git config.
pub(crate) struct Fixture {
    _tmp: tempfile::TempDir,
    pub(crate) root: PathBuf,
    pub(crate) main: PathBuf,
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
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
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

const JAN_2021_MS: i64 = 1_609_459_200_000;

fn touch_old(path: &Path) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_577_836_800))
        .unwrap();
}

/// Moves a folder's birth time `secs` back: macOS lowers it to an older mtime.
pub(crate) fn backdate(dir: &Path, secs: u64) {
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
    std::fs::File::open(dir)
        .unwrap()
        .set_modified(then)
        .unwrap();
    let born = std::fs::metadata(dir).unwrap().created().unwrap();
    assert!(born <= then, "birth time of {} did not move", dir.display());
}

pub(crate) fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

pub(crate) fn fixture(gitignore: &str) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    git(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
    let main = root.join("acme");
    git(&root, &["init", "-q", "-b", "main", "acme"]);
    write(&main.join("README.md"), "hello\n");
    write(&main.join(".gitignore"), gitignore);
    git(&main, &["add", "README.md", ".gitignore"]);
    git(&main, &["commit", "-q", "-m", "init"]);
    let origin = root.join("origin.git");
    git(
        &main,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&main, &["push", "-q", "-u", "origin", "main"]);
    git(&main, &["remote", "set-head", "origin", "main"]);
    Fixture {
        _tmp: tmp,
        root,
        main,
    }
}

impl Fixture {
    pub(crate) fn worktree(&self, rel: &str, args: &[&str]) -> PathBuf {
        let wt = self.root.join(rel);
        std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
        // `args` ends with the commit; the path goes right before it.
        let (commit, flags) = args.split_last().unwrap();
        let mut all = vec!["worktree", "add", "-q"];
        all.extend_from_slice(flags);
        all.extend([wt.to_str().unwrap(), commit]);
        git(&self.main, &all);
        wt
    }

    /// An agent worktree made two hours ago, past the just-created hold.
    pub(crate) fn agent(&self, name: &str) -> PathBuf {
        let wt = self.fresh_agent(name);
        backdate(&wt, 2 * 3_600);
        wt
    }

    pub(crate) fn fresh_agent(&self, name: &str) -> PathBuf {
        self.worktree(
            &format!("acme/.claude/worktrees/{name}"),
            &["--detach", "origin/main"],
        )
    }

    pub(crate) fn facts(&self, wt: &Path) -> Facts {
        self.facts_with(wt, ProcessCwds::from_paths(vec![]))
    }

    fn facts_with(&self, wt: &Path, procs: ProcessCwds) -> Facts {
        collect_with(
            &self.main,
            wt,
            &SessionIndex::default(),
            &Tools::resolve(),
            &self.main,
            &procs,
        )
    }
}

#[test]
fn merged_clean_worktree_facts() {
    let fx = fixture("");
    let wt = fx.agent("done");
    let f = fx.facts(&wt);
    assert_eq!(f.kind, Kind::Agent);
    assert_eq!(f.path, wt);
    assert_eq!(f.repo, fx.main);
    assert!(f.detached);
    assert_eq!(f.branch, None);
    assert_eq!(f.head.len(), 40);
    assert_eq!(f.base.as_deref(), Some("refs/remotes/origin/main"));
    assert!(f.in_base);
    assert_eq!(f.unmerged, 0);
    assert!(f.on_remote);
    assert_eq!(f.uncommitted, 0);
    assert!(f.blocking_ignored.is_empty());
    assert!(!f.process_inside);
    assert!(f.last_commit_ms.is_some());
    assert!(f.newest_mtime_ms.is_some());
    assert!(f.size_estimate > 0);
    assert!(f.unknown.is_empty(), "{:?}", f.unknown);
}

#[test]
fn squash_merged_counts_in_base() {
    let fx = fixture("");
    let wt = fx.worktree("acme/.claude/worktrees/sq", &["-b", "feat", "origin/main"]);
    write(&wt.join("feature.txt"), "feature\n");
    git(&wt, &["add", "feature.txt"]);
    git(&wt, &["commit", "-q", "-m", "feature"]);
    git(&fx.main, &["merge", "-q", "--squash", "feat"]);
    git(&fx.main, &["commit", "-q", "-m", "feature (squashed)"]);
    git(&fx.main, &["push", "-q", "origin", "main"]);

    let f = fx.facts(&wt);
    assert!(!f.detached);
    assert_eq!(f.branch.as_deref(), Some("feat"));
    assert!(f.in_base);
    assert_eq!(f.unmerged, 0);
    assert!(f.unknown.is_empty(), "{:?}", f.unknown);
}

#[test]
fn detached_unmerged_counts_commits() {
    let fx = fixture("");
    let wt = fx.agent("wip");
    for n in ["one", "two"] {
        write(&wt.join(n), n);
        git(&wt, &["add", n]);
        git(&wt, &["commit", "-q", "-m", n]);
    }
    let f = fx.facts(&wt);
    assert!(f.detached);
    assert!(!f.in_base);
    assert_eq!(f.unmerged, 2);
    assert!(!f.on_remote);

    // Pushed to a feature branch: still not in base, but a remote holds it.
    git(&wt, &["push", "-q", "origin", "HEAD:refs/heads/wip"]);
    let f = fx.facts(&wt);
    assert!(!f.in_base);
    assert_eq!(f.unmerged, 2);
    assert!(f.on_remote);
}

#[test]
fn uncommitted_files_are_counted() {
    let fx = fixture("");
    let wt = fx.agent("dirty");
    write(&wt.join("README.md"), "changed\n");
    write(&wt.join("new.txt"), "new\n");
    assert_eq!(fx.facts(&wt).uncommitted, 2);
}

#[test]
fn identical_env_does_not_block() {
    let fx = fixture(".env\n");
    write(&fx.main.join(".env"), "TOKEN=same\n");
    let wt = fx.agent("env");
    write(&wt.join(".env"), "TOKEN=same\n");
    assert!(fx.facts(&wt).blocking_ignored.is_empty());
}

#[test]
fn differing_env_blocks() {
    let fx = fixture(".env\n.env.local\n");
    write(&fx.main.join(".env"), "TOKEN=main\n");
    let wt = fx.agent("env");
    write(&wt.join(".env"), "TOKEN=changed\n");
    // No copy in the main checkout at all: also the only copy.
    write(&wt.join(".env.local"), "ONLY=here\n");
    assert_eq!(fx.facts(&wt).blocking_ignored, vec![".env", ".env.local"]);
}

#[test]
fn ignored_folder_blocks_only_when_a_file_differs() {
    let fx = fixture(".claude/\n");
    write(&fx.main.join(".claude/settings.local.json"), "{}\n");
    let wt = fx.agent("cfg");
    write(&wt.join(".claude/settings.local.json"), "{}\n");
    write(&wt.join(".claude/cache/x.log"), "rebuildable\n");
    write(&wt.join(".claude/node_modules/a.js"), "x");
    assert!(fx.facts(&wt).blocking_ignored.is_empty());

    write(&wt.join(".claude/notes.md"), "only here\n");
    assert_eq!(fx.facts(&wt).blocking_ignored, vec![".claude"]);
}

#[test]
fn dangling_origin_head_falls_back_to_origin_main() {
    let fx = fixture("");
    git(
        &fx.main,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/gone",
        ],
    );
    let wt = fx.agent("fallback");
    let f = fx.facts(&wt);
    assert_eq!(f.base.as_deref(), Some("refs/remotes/origin/main"));
    assert!(f.in_base);
    assert!(f.unknown.is_empty(), "{:?}", f.unknown);
}

#[test]
fn rebuildable_dirs_ignored() {
    let mut ignore: Vec<String> = REBUILDABLE.iter().map(|d| format!("{d}/")).collect();
    ignore.extend(["*.tsbuildinfo", "*.log", ".DS_Store", "*.d.ts", ".data/"].map(String::from));
    let fx = fixture(&ignore.join("\n"));
    let wt = fx.agent("built");
    for dir in REBUILDABLE {
        write(&wt.join(dir).join("artifact.js"), "x");
        // `.husky/_/` has an inner slash, so the pattern is anchored at the root.
        if !dir.contains('/') {
            write(&wt.join("packages/web").join(dir).join("artifact.js"), "x");
        }
    }
    for file in REBUILDABLE_FILES {
        write(&wt.join(file), "x");
    }
    write(&wt.join(".data/db.sqlite"), "rows");
    // Only the newest file outside rebuildable dirs counts as activity.
    for old in ["README.md", ".gitignore", ".data/db.sqlite"] {
        touch_old(&wt.join(old));
    }

    let f = fx.facts(&wt);
    assert_eq!(f.blocking_ignored, vec![".data"]);
    assert_eq!(f.uncommitted, 0);
    assert!(f.newest_mtime_ms.unwrap() < JAN_2021_MS);
}

#[test]
fn gitbutler_path_is_gitbutler_kind() {
    let fx = fixture("");
    let wt = fx.worktree(".gitbutler-worktrees/lane", &["--detach", "origin/main"]);
    assert_eq!(fx.facts(&wt).kind, Kind::GitButler);
}

#[test]
fn codex_path_is_agent_kind() {
    let fx = fixture("");
    let wt = fx.worktree(".codex/worktrees/ab12/acme", &["--detach", "origin/main"]);
    assert_eq!(fx.facts(&wt).kind, Kind::Agent);
}

#[test]
fn other_and_main_kinds() {
    let fx = fixture("");
    let wt = fx.worktree("elsewhere/acme-2", &["--detach", "origin/main"]);
    assert_eq!(fx.facts(&wt).kind, Kind::Other);
    assert_eq!(fx.facts(&fx.main).kind, Kind::Main);
}

#[test]
fn process_inside_is_detected_by_path_prefix() {
    let fx = fixture("");
    let wt = fx.agent("busy");
    let inside = ProcessCwds::from_paths(vec![wt.join("src")]);
    assert!(fx.facts_with(&wt, inside).process_inside);
    let sibling = ProcessCwds::from_paths(vec![PathBuf::from(format!("{}-2", wt.display()))]);
    assert!(!fx.facts_with(&wt, sibling).process_inside);
    let f = fx.facts_with(&wt, ProcessCwds::unknown());
    assert!(f.process_inside);
    assert_eq!(f.unknown, vec![Unknown::Processes]);
}

#[test]
fn lsof_output_is_parsed() {
    let out = b"p101\nfcwd\nn/Users/dev/acme/.claude/worktrees/a\np202\nfcwd\nn/\n";
    assert_eq!(
        ProcessCwds::parse(out),
        vec![
            b"/Users/dev/acme/.claude/worktrees/a".to_vec(),
            b"/".to_vec()
        ]
    );
}

fn listing(lsof: &[u8]) -> ProcessCwds {
    ProcessCwds::from_lsof(lsof)
}

#[test]
fn folders_are_matched_in_lsof_escaped_form() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    // As lsof prints them without a locale: UTF-8 as \xNN, controls as \t and ^B.
    let out = b"p1\nn/dev/r\\xc3\\xa9 p\\xc3\\xa9/.next/x\nn/w/a^B\\xc3\\xb6/src\nn/t/a\\tb\n";
    let l = listing(out);
    let path = |b: &[u8]| Path::new(OsStr::from_bytes(b)).to_path_buf();
    assert_eq!(l.any_inside(&[Path::new("/dev/ré pé")]), Some(true));
    assert_eq!(l.any_inside(&[&path(b"/w/a\x02\xc3\xb6")]), Some(true));
    assert_eq!(l.any_inside(&[&path(b"/t/a\tb")]), Some(true));
    // A component boundary: `/dev/ré` is not inside `/dev/r`.
    assert_eq!(l.any_inside(&[Path::new("/dev/r")]), Some(false));
    assert_eq!(l.any_inside(&[&path(b"/w/a\x02")]), Some(false));
    assert_eq!(l.any_inside(&[Path::new("/")]), Some(true));
}

#[test]
fn a_stray_backslash_name_blocks_nothing_else() {
    let l = listing(b"p1\nn/tmp/a\\q\nn/x/^Z\n");
    assert_eq!(l.any_inside(&[Path::new("/tmp/a\\q")]), Some(true));
    assert_eq!(l.any_inside(&[Path::new("/caches/app")]), Some(false));
    assert_eq!(ProcessCwds::unknown().any_inside(&[Path::new("/x")]), None);
}

#[test]
fn real_lsof_names_a_non_ascii_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp
        .path()
        .canonicalize()
        .unwrap()
        .join("ré pé\ttab a\u{2}é");
    std::fs::create_dir(&dir).unwrap();
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .current_dir(&dir)
        .locked_spawn()
        .unwrap();
    let tools = crate::tools::Tools::resolve();
    let seen = ProcessCwds::scan(&tools).any_inside(&[&dir]);
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(seen, Some(true));
}

#[test]
fn missing_git_leaves_facts_unknown() {
    let fx = fixture("");
    let wt = fx.agent("nogit");
    let f = collect_with(
        &fx.main,
        &wt,
        &SessionIndex::default(),
        &Tools::default(),
        &fx.main,
        &ProcessCwds::from_paths(vec![]),
    );
    assert!(!f.in_base);
    for u in [
        Unknown::Head,
        Unknown::Base,
        Unknown::Merge,
        Unknown::Status,
        Unknown::Ignored,
        Unknown::LastCommit,
    ] {
        assert!(f.unknown.contains(&u), "{u:?} in {:?}", f.unknown);
    }
}

#[test]
fn discover_lists_repos_and_their_worktrees() {
    let fx = fixture("");
    let agent = fx.agent("found");
    let codex = fx.worktree(".codex/worktrees/ab12/acme", &["--detach", "origin/main"]);
    // A plain directory and a too-deep repo are not reported.
    std::fs::create_dir_all(fx.root.join("notes")).unwrap();
    let deep = fx.root.join("a/b/c/deep");
    std::fs::create_dir_all(&deep).unwrap();
    git(&deep, &["init", "-q", "-b", "main"]);

    let found = discover(
        std::slice::from_ref(&fx.root),
        &[fx.root.join(".codex/worktrees")],
        &Tools::resolve(),
    );
    assert_eq!(
        found,
        vec![
            (fx.main.clone(), fx.main.clone()),
            (fx.main.clone(), codex),
            (fx.main.clone(), agent),
        ]
    );
}

#[test]
fn unreadable_sessions_taint_only_their_worktrees() {
    use crate::sessions::{Probe, SessionRoots, encode_cwd};
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture("");
    let ours = fx.agent("ours");
    let other = fx.agent("other");
    let stores = fx.root.join("stores");
    let roots = SessionRoots {
        desktop_sessions: stores.join("desktop"),
        projects: stores.join("projects"),
        live_sessions: stores.join("sessions"),
        registry: stores.join("git-worktrees.json"),
        cache: None,
    };
    let tdir = roots.projects.join(encode_cwd(&ours));
    std::fs::create_dir_all(&tdir).unwrap();
    std::fs::write(tdir.join("cli-x.jsonl"), "{}\n").unwrap();
    std::fs::set_permissions(
        tdir.join("cli-x.jsonl"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let index = SessionIndex::load_with(
        &roots,
        &Probe {
            now_ms: 0,
            pid_alive: &|_| false,
        },
    );
    let facts = |wt: &Path| {
        collect_with(
            &fx.main,
            wt,
            &index,
            &Tools::resolve(),
            &fx.main,
            &ProcessCwds::from_paths(vec![]),
        )
    };
    assert_eq!(facts(&ours).unknown, vec![Unknown::Sessions]);
    assert!(facts(&other).unknown.is_empty());
}

#[test]
fn uncommitted_ignores_status_config() {
    let fx = fixture("");
    git(&fx.main, &["config", "status.showUntrackedFiles", "no"]);
    git(&fx.main, &["config", "diff.ignoreSubmodules", "all"]);
    let wt = fx.agent("hidden");
    write(&wt.join("untracked/new.txt"), "new\n");
    assert_eq!(fx.facts(&wt).uncommitted, 1);

    // A submodule with local changes, hidden from a plain `git status` by config.
    let fx = fixture("");
    git(&fx.main, &["config", "diff.ignoreSubmodules", "all"]);
    let lib = fx.root.join("lib");
    git(&fx.root, &["init", "-q", "-b", "main", "lib"]);
    write(&lib.join("a.txt"), "a\n");
    git(&lib, &["add", "a.txt"]);
    git(&lib, &["commit", "-q", "-m", "lib"]);
    git(
        &fx.main,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            lib.to_str().unwrap(),
            "lib",
        ],
    );
    git(&fx.main, &["commit", "-q", "-m", "add lib"]);
    git(&fx.main, &["config", "submodule.lib.ignore", "all"]);
    write(&fx.main.join("lib/a.txt"), "changed\n");
    assert_eq!(fx.facts(&fx.main).uncommitted, 1);
}

#[test]
fn ignored_file_in_a_tracked_bin_folder_blocks() {
    let fx = fixture(".env\n");
    write(&fx.main.join("bin/run.sh"), "echo run\n");
    git(&fx.main, &["add", "bin/run.sh"]);
    git(&fx.main, &["commit", "-q", "-m", "bin"]);
    git(&fx.main, &["push", "-q", "origin", "main"]);
    let wt = fx.agent("bin");
    write(&wt.join("bin/.env"), "SECRET=1\n");
    for old in ["README.md", ".gitignore", "bin/.env"] {
        touch_old(&wt.join(old));
    }
    let f = fx.facts(&wt);
    assert_eq!(f.blocking_ignored, vec!["bin/.env"]);
    // The tracked `bin/run.sh` is source, so it counts as activity.
    assert!(f.newest_mtime_ms.unwrap() > JAN_2021_MS);
}

#[test]
fn symlinked_worktree_path_is_resolved() {
    let fx = fixture("");
    let wt = fx.agent("linked");
    let link = fx.root.join("link");
    std::os::unix::fs::symlink(fx.main.join(".claude"), &link).unwrap();
    let via_link = link.join("worktrees/linked");
    let main_link = fx.root.join("main-link");
    std::os::unix::fs::symlink(&fx.main, &main_link).unwrap();

    let f = collect_with(
        &main_link,
        &via_link,
        &SessionIndex::default(),
        &Tools::resolve(),
        &main_link,
        &ProcessCwds::from_paths(vec![wt.join("src")]),
    );
    assert_eq!(f.kind, Kind::Agent);
    assert!(f.process_inside);
    assert!(f.in_base);
    assert!(f.unknown.is_empty(), "{:?}", f.unknown);
    assert_eq!(fx.facts(&main_link).kind, Kind::Main);
}

#[test]
fn claude_worktrees_of_another_repo_are_other() {
    let fx = fixture("");
    let wt = fx.worktree(
        "elsewhere/.claude/worktrees/x",
        &["--detach", "origin/main"],
    );
    assert_eq!(fx.facts(&wt).kind, Kind::Other);
}

#[test]
fn locked_worktree_is_reported() {
    let fx = fixture("");
    let wt = fx.agent("locked");
    assert!(!fx.facts(&wt).locked);
    git(&fx.main, &["worktree", "lock", wt.to_str().unwrap()]);
    assert!(fx.facts(&wt).locked);
}

#[test]
fn unreadable_activity_is_unknown() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture("");
    let wt = fx.agent("sealed");
    let sealed = wt.join("sealed");
    std::fs::create_dir(&sealed).unwrap();
    std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o000)).unwrap();
    let f = fx.facts(&wt);
    std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(f.unknown.contains(&Unknown::Activity), "{:?}", f.unknown);
}

#[test]
fn ignored_output_folder_inside_a_tracked_bin_is_rebuildable() {
    // .NET style: `bin/` is tracked, `bin/Release/` is ignored as a whole; husky ignores files one by one.
    let fx = fixture("[Rr]elease/\n.husky/_/*\n");
    write(&fx.main.join("bin/run.sh"), "echo run\n");
    write(&fx.main.join("App.csproj"), "<Project />\n");
    git(&fx.main, &["add", "bin/run.sh", "App.csproj"]);
    git(&fx.main, &["commit", "-q", "-m", "bin"]);
    git(&fx.main, &["push", "-q", "origin", "main"]);
    let wt = fx.agent("dotnet");
    write(&wt.join("bin/Release/app.dll"), "x");
    write(&wt.join(".husky/_/pre-commit"), "x");
    assert!(fx.facts(&wt).blocking_ignored.is_empty());
}

#[test]
fn untracked_rebuildable_or_identical_files_are_not_uncommitted() {
    // Without the user's global excludes these show as untracked, not ignored.
    let fx = fixture("");
    write(&fx.main.join(".claude/settings.local.json"), "{}\n");
    let wt = fx.agent("untracked");
    write(&wt.join(".DS_Store"), "x");
    write(&wt.join(".claude/settings.local.json"), "{}\n");
    assert_eq!(fx.facts(&wt).uncommitted, 0);
    write(
        &wt.join(".claude/settings.local.json"),
        "{\"changed\":true}\n",
    );
    assert_eq!(fx.facts(&wt).uncommitted, 1);
}

#[test]
fn hand_made_folder_under_a_tracked_build_folder_blocks() {
    let fx = fixture("certs/\n");
    write(&fx.main.join("build/x.js"), "x\n");
    git(&fx.main, &["add", "build/x.js"]);
    git(&fx.main, &["commit", "-q", "-m", "build"]);
    git(&fx.main, &["push", "-q", "origin", "main"]);
    let wt = fx.agent("certs");
    write(&wt.join("build/certs/key.pem"), "secret\n");
    assert_eq!(fx.facts(&wt).blocking_ignored, vec!["build/certs"]);
}

#[test]
fn untracked_components_d_ts_counts() {
    // Generator names only matter for ignored files; untracked ones are real work.
    let fx = fixture("");
    let wt = fx.agent("dts");
    write(&wt.join("src/types/components.d.ts"), "export {}\n");
    write(&wt.join("notes/decisions.log"), "why\n");
    write(&wt.join("src/.DS_Store"), "x");
    assert_eq!(fx.facts(&wt).uncommitted, 2);
}

#[test]
fn skip_worktree_and_assume_unchanged_are_hidden() {
    let fx = fixture("");
    let wt = fx.agent("hidden");
    let f = fx.facts(&wt);
    assert_eq!((f.hidden, f.uncommitted), (0, 0));

    write(&wt.join("README.md"), "changed behind status\n");
    git(&wt, &["update-index", "--skip-worktree", "README.md"]);
    let f = fx.facts(&wt);
    assert_eq!((f.hidden, f.uncommitted), (1, 0));

    git(&wt, &["update-index", "--no-skip-worktree", "README.md"]);
    git(&wt, &["update-index", "--assume-unchanged", "README.md"]);
    assert_eq!(fx.facts(&wt).hidden, 1);
}

#[test]
fn absent_skip_worktree_file_is_sparse_not_hidden() {
    let fx = fixture("");
    let wt = fx.agent("sparse");
    git(&wt, &["update-index", "--skip-worktree", "README.md"]);
    std::fs::remove_file(wt.join("README.md")).unwrap();
    assert_eq!(fx.facts(&wt).hidden, 0);
}

#[test]
fn reflog_only_commits_are_counted() {
    let fx = fixture("");
    let wt = fx.agent("reset");
    write(&wt.join("a.txt"), "a");
    git(&wt, &["add", "a.txt"]);
    git(&wt, &["commit", "-q", "-m", "one"]);
    write(&wt.join("b.txt"), "b");
    git(&wt, &["add", "b.txt"]);
    git(&wt, &["commit", "-q", "-m", "two"]);
    git(&wt, &["reset", "-q", "--hard", "HEAD~2"]);
    let f = fx.facts(&wt);
    assert!(f.in_base);
    assert_eq!(f.reflog_only, 2);
    assert!(f.unknown.is_empty(), "{:?}", f.unknown);
}

#[test]
fn reflog_commit_on_a_branch_is_not_lost() {
    let fx = fixture("");
    let wt = fx.agent("kept");
    write(&wt.join("a.txt"), "a");
    git(&wt, &["add", "a.txt"]);
    git(&wt, &["commit", "-q", "-m", "one"]);
    git(&wt, &["branch", "saved"]);
    git(&wt, &["reset", "-q", "--hard", "HEAD~1"]);
    assert_eq!(fx.facts(&wt).reflog_only, 0);
}

/// A repo `lib` next to the fixture, added to acme as submodule `lib`, pushed.
pub(crate) fn with_submodule(fx: &Fixture) {
    let lib = fx.root.join("lib");
    git(&fx.root, &["init", "-q", "-b", "main", "lib"]);
    write(&lib.join("l.txt"), "lib\n");
    git(&lib, &["add", "l.txt"]);
    git(&lib, &["commit", "-q", "-m", "lib"]);
    git(
        &fx.main,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            lib.to_str().unwrap(),
            "lib",
        ],
    );
    git(&fx.main, &["commit", "-q", "-m", "add lib"]);
    git(&fx.main, &["push", "-q", "origin", "main"]);
}

#[test]
fn submodules_are_counted() {
    let fx = fixture("");
    with_submodule(&fx);
    let wt = fx.agent("sub");
    let f = fx.facts(&wt);
    assert_eq!(f.submodules, 1);
    assert_eq!(fx.facts(&fx.main).submodules, 1);
}

#[test]
fn amended_commit_in_reflog_does_not_block() {
    let fx = fixture("");
    let wt = fx.agent("amend");
    write(&wt.join("a.txt"), "a");
    git(&wt, &["add", "a.txt"]);
    git(&wt, &["commit", "-q", "-m", "work"]);
    git(&wt, &["commit", "-q", "--amend", "-m", "work, reworded"]);
    git(&wt, &["push", "-q", "origin", "HEAD:main"]);
    git(&fx.main, &["fetch", "-q", "origin"]);
    let f = fx.facts(&wt);
    assert!(f.in_base);
    assert_eq!(f.reflog_only, 0);
    let (verdict, _) = crate::verdict::judge(&f, now_ms());
    assert_eq!(verdict, crate::verdict::Verdict::Delete);
}

#[test]
fn reset_away_commit_still_blocks() {
    let fx = fixture("");
    let wt = fx.agent("reset-away");
    write(&wt.join("a.txt"), "a");
    git(&wt, &["add", "a.txt"]);
    git(&wt, &["commit", "-q", "-m", "work"]);
    git(&wt, &["reset", "-q", "--hard", "HEAD~1"]);
    let f = fx.facts(&wt);
    assert_eq!(f.reflog_only, 1);
    let (verdict, _) = crate::verdict::judge(&f, now_ms());
    assert_ne!(verdict, crate::verdict::Verdict::Delete);
}

#[test]
fn unreadable_skip_worktree_path_is_hidden() {
    // Only a missing file is sparse; any other stat error could hide a change.
    let fx = fixture("");
    let wt = fx.agent("notdir");
    write(&wt.join("d/f.txt"), "f");
    git(&wt, &["add", "d/f.txt"]);
    git(&wt, &["commit", "-q", "-m", "d"]);
    git(&wt, &["update-index", "--skip-worktree", "d/f.txt"]);
    std::fs::remove_dir_all(wt.join("d")).unwrap();
    write(&wt.join("d"), "a file where the folder was");
    assert_eq!(fx.facts(&wt).hidden, 1);
}

#[test]
fn half_removed_worktree_is_unknown_not_its_enclosing_repo() {
    let fx = fixture("");
    let wt = fx.agent("half");
    // A killed `git worktree remove` can drop the `.git` file and leave the rest.
    std::fs::remove_file(wt.join(".git")).unwrap();
    let f = fx.facts(&wt);
    assert!(f.unknown.contains(&Unknown::Worktree), "{:?}", f.unknown);
    assert_eq!(
        crate::verdict::judge(&f, now_ms()).0,
        crate::verdict::Verdict::Keep
    );
}

#[test]
fn subfolder_of_a_checkout_is_not_a_worktree() {
    let fx = fixture("");
    let sub = fx.main.join("src");
    std::fs::create_dir_all(&sub).unwrap();
    let f = fx.facts(&sub);
    assert!(f.unknown.contains(&Unknown::Worktree), "{:?}", f.unknown);
}

#[test]
fn worktree_of_another_repo_is_unknown() {
    let fx = fixture("");
    let other = fixture("");
    let wt = other.agent("theirs");
    let f = fx.facts(&wt);
    assert!(f.unknown.contains(&Unknown::Worktree), "{:?}", f.unknown);
}

#[test]
fn hand_written_bin_and_tmp_folders_block() {
    // Generic names: without a .NET project beside it, `bin/` is scripts; `.tmp/` is notes.
    let fx = fixture("bin/\n.tmp/\n");
    let wt = fx.agent("generic");
    write(&wt.join("scripts/bin/tool.sh"), "echo tool\n");
    write(&wt.join(".tmp/notes.md"), "notes\n");
    let f = fx.facts(&wt);
    assert_eq!(f.blocking_ignored, vec![".tmp", "scripts/bin"]);
    let (verdict, reasons) = crate::verdict::judge(&f, now_ms());
    assert_ne!(verdict, crate::verdict::Verdict::Delete);
    assert!(
        reasons
            .iter()
            .any(|r| matches!(r, crate::verdict::Reason::LocalFiles { .. })),
        "{reasons:?}"
    );
}

#[test]
fn dotnet_output_beside_a_project_file_is_rebuildable() {
    let fx = fixture("bin/\nobj/\n");
    write(&fx.main.join("MyApp/MyApp.csproj"), "<Project />\n");
    git(&fx.main, &["add", "MyApp/MyApp.csproj"]);
    git(&fx.main, &["commit", "-q", "-m", "app"]);
    git(&fx.main, &["push", "-q", "origin", "main"]);
    let wt = fx.agent("dotnet-project");
    write(&wt.join("MyApp/bin/Debug/app.dll"), "x");
    write(&wt.join("MyApp/obj/project.assets.json"), "{}");
    write(&wt.join("tools/bin/run.sh"), "echo run\n");
    assert_eq!(fx.facts(&wt).blocking_ignored, vec!["tools/bin"]);
}

#[test]
fn just_created_agent_worktree_is_held() {
    let fx = fixture("");
    let wt = fx.fresh_agent("new");
    let f = fx.facts(&wt);
    let born = f.created_ms.expect("birth time");
    assert!((now_ms() - born).abs() < 600_000, "{born}");
    assert_eq!(
        crate::verdict::judge(&f, now_ms()),
        (
            crate::verdict::Verdict::Keep,
            vec![crate::verdict::Reason::JustCreated]
        )
    );
    // An hour on, the same merged, clean worktree goes.
    let later = now_ms() + 3_600_000 + 60_000;
    assert_eq!(
        crate::verdict::judge(&f, later).0,
        crate::verdict::Verdict::Delete
    );
}

#[test]
fn output_names_under_hand_written_bin_or_obj_block() {
    // A tracked `tools/obj/` and `scripts/bin/` with no .NET project: `sub/` and `Release/` are data.
    let fx = fixture("sub/\n[Rr]elease/\n");
    write(&fx.main.join("tools/obj/README.md"), "tools\n");
    write(&fx.main.join("scripts/bin/run.sh"), "echo run\n");
    git(
        &fx.main,
        &["add", "tools/obj/README.md", "scripts/bin/run.sh"],
    );
    git(&fx.main, &["commit", "-q", "-m", "tools"]);
    git(&fx.main, &["push", "-q", "origin", "main"]);
    let wt = fx.agent("no-project");
    write(&wt.join("tools/obj/sub/file.md"), "notes\n");
    write(&wt.join("scripts/bin/Release/x.sh"), "echo x\n");
    assert_eq!(
        fx.facts(&wt).blocking_ignored,
        vec!["scripts/bin/Release", "tools/obj/sub"]
    );
    // Inside an ignored hand-written `obj/`, a child folder is compared, not skipped.
    let fx = fixture("obj/\n");
    let wt = fx.agent("ignored-obj");
    write(&wt.join("tools/obj/notes/a.md"), "notes\n");
    assert_eq!(fx.facts(&wt).blocking_ignored, vec!["tools/obj"]);
}

#[test]
fn output_under_bin_or_obj_beside_a_project_stays_rebuildable() {
    let fx = fixture("[Rr]elease/\nsub/\n");
    write(&fx.main.join("MyApp/MyApp.csproj"), "<Project />\n");
    write(&fx.main.join("MyApp/bin/keep.txt"), "x\n");
    write(&fx.main.join("MyApp/obj/keep.txt"), "x\n");
    git(&fx.main, &["add", "MyApp"]);
    git(&fx.main, &["commit", "-q", "-m", "app"]);
    git(&fx.main, &["push", "-q", "origin", "main"]);
    let wt = fx.agent("with-project");
    write(&wt.join("MyApp/bin/Release/app.dll"), "x");
    write(&wt.join("MyApp/obj/sub/project.assets.json"), "{}");
    assert!(fx.facts(&wt).blocking_ignored.is_empty());
}

#[test]
fn main_checkout_activity_leaves_out_its_nested_worktrees() {
    let fx = fixture(".claude/\nnotes/\n");
    let wt = fx.agent("busy");
    write(&wt.join("new.txt"), "fresh work\n");
    for f in ["README.md", ".gitignore"] {
        touch_old(&fx.main.join(f));
    }
    let main = fx.facts(&fx.main);
    assert_eq!(main.kind, Kind::Main);
    assert!(main.newest_mtime_ms.unwrap() < JAN_2021_MS);
    // The nested worktree's own row still sees its work.
    assert!(fx.facts(&wt).newest_mtime_ms.unwrap() > JAN_2021_MS);
    // Any other ignored folder of the main checkout still counts.
    write(&fx.main.join("notes/todo.md"), "x\n");
    assert!(fx.facts(&fx.main).newest_mtime_ms.unwrap() > JAN_2021_MS);
}
