//! External tools by absolute path, each run with a timeout.
//!
//! breatherd's launchd environment has no Homebrew or mise on PATH, so nothing here uses PATH.

use std::ffi::OsStr;
use std::fmt;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tool {
    Git,
    Pnpm,
    Npm,
    Docker,
    But,
    Du,
    Lsof,
    Taskpolicy,
    Tar,
    Uv,
    Pgrep,
    /// Reads app bundle ids from Info.plist.
    Plutil,
}

impl Tool {
    pub const ALL: [Tool; 12] = [
        Tool::Git,
        Tool::Pnpm,
        Tool::Npm,
        Tool::Docker,
        Tool::But,
        Tool::Du,
        Tool::Lsof,
        Tool::Taskpolicy,
        Tool::Tar,
        Tool::Uv,
        Tool::Pgrep,
        Tool::Plutil,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Git => "git",
            Tool::Pnpm => "pnpm",
            Tool::Npm => "npm",
            Tool::Docker => "docker",
            Tool::But => "but",
            Tool::Du => "du",
            Tool::Lsof => "lsof",
            Tool::Taskpolicy => "taskpolicy",
            Tool::Tar => "tar",
            Tool::Uv => "uv",
            Tool::Pgrep => "pgrep",
            Tool::Plutil => "plutil",
        }
    }
}

/// Set from a signal handler: running and later tools are killed and fail at once.
/// Tools run in their own process group, so a signal to the caller's group misses them.
static CANCEL: AtomicBool = AtomicBool::new(false);
const CANCEL_POLL: Duration = Duration::from_millis(250);

/// Async-signal-safe: one atomic store.
pub fn cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

pub fn cancelled() -> bool {
    CANCEL.load(Ordering::SeqCst)
}

/// Search order; `~` is the user's home.
pub const SEARCH_DIRS: [&str; 10] = [
    "/opt/homebrew/bin",
    "~/.local/share/mise/shims",
    "~/.volta/bin",
    "~/.orbstack/bin",
    "~/.docker/bin",
    "/Applications/Docker.app/Contents/Resources/bin",
    "/usr/bin",
    "/usr/local/bin",
    "/bin",
    "/usr/sbin",
];

/// Absolute path of each tool, `None` when it is not installed.
#[derive(Debug, Clone, Default)]
pub struct Tools {
    pub git: Option<PathBuf>,
    pub pnpm: Option<PathBuf>,
    pub npm: Option<PathBuf>,
    pub docker: Option<PathBuf>,
    pub but: Option<PathBuf>,
    pub du: Option<PathBuf>,
    pub lsof: Option<PathBuf>,
    pub taskpolicy: Option<PathBuf>,
    pub tar: Option<PathBuf>,
    pub uv: Option<PathBuf>,
    pub pgrep: Option<PathBuf>,
    pub plutil: Option<PathBuf>,
}

#[derive(Debug)]
pub enum ToolError {
    Missing(Tool),
    Spawn(Tool, io::Error),
    Timeout(Tool),
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ToolError::Missing(t) => write!(f, "{} is not installed", t.name()),
            ToolError::Spawn(t, e) => write!(f, "{} could not run: {e}", t.name()),
            ToolError::Timeout(t) => write!(f, "{} timed out", t.name()),
        }
    }
}

impl std::error::Error for ToolError {}

impl Tools {
    pub fn resolve() -> Tools {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let dirs: Vec<PathBuf> = SEARCH_DIRS
            .iter()
            .filter_map(|d| match d.strip_prefix("~/") {
                Some(rest) => home.as_ref().map(|h| h.join(rest)),
                None => Some(PathBuf::from(d)),
            })
            .collect();
        Tools::resolve_in(&dirs)
    }

    pub fn resolve_in(dirs: &[PathBuf]) -> Tools {
        let find = |t: Tool| {
            dirs.iter()
                .map(|d| d.join(t.name()))
                .find(|p| is_executable(p))
        };
        Tools {
            git: find(Tool::Git),
            pnpm: find(Tool::Pnpm),
            npm: find(Tool::Npm),
            docker: find(Tool::Docker),
            but: find(Tool::But),
            du: find(Tool::Du),
            lsof: find(Tool::Lsof),
            taskpolicy: find(Tool::Taskpolicy),
            tar: find(Tool::Tar),
            uv: find(Tool::Uv),
            pgrep: find(Tool::Pgrep),
            plutil: find(Tool::Plutil),
        }
    }

    pub fn path(&self, tool: Tool) -> Option<&Path> {
        match tool {
            Tool::Git => self.git.as_deref(),
            Tool::Pnpm => self.pnpm.as_deref(),
            Tool::Npm => self.npm.as_deref(),
            Tool::Docker => self.docker.as_deref(),
            Tool::But => self.but.as_deref(),
            Tool::Du => self.du.as_deref(),
            Tool::Lsof => self.lsof.as_deref(),
            Tool::Taskpolicy => self.taskpolicy.as_deref(),
            Tool::Tar => self.tar.as_deref(),
            Tool::Uv => self.uv.as_deref(),
            Tool::Pgrep => self.pgrep.as_deref(),
            Tool::Plutil => self.plutil.as_deref(),
        }
    }

    /// Runs `tool` with stdin closed. On timeout the whole process group is
    /// killed, so a grandchild holding the pipes cannot hang the caller.
    pub fn run<I, S>(
        &self,
        tool: Tool,
        args: I,
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> Result<Output, ToolError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run_with(tool, args, cwd, timeout, None)
    }

    /// Like `run`, with `input` written to stdin from a separate thread.
    pub fn run_input<I, S>(
        &self,
        tool: Tool,
        args: I,
        cwd: Option<&Path>,
        timeout: Duration,
        input: Vec<u8>,
    ) -> Result<Output, ToolError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run_with(tool, args, cwd, timeout, Some(input))
    }

    fn run_with<I, S>(
        &self,
        tool: Tool,
        args: I,
        cwd: Option<&Path>,
        timeout: Duration,
        input: Option<Vec<u8>>,
    ) -> Result<Output, ToolError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let path = self.path(tool).ok_or(ToolError::Missing(tool))?;
        let args: Vec<std::ffi::OsString> =
            args.into_iter().map(|a| a.as_ref().to_owned()).collect();
        let started = Instant::now();
        let result = self.spawn_wait(tool, path, &args, cwd, timeout, input);
        if crate::trace::enabled() {
            crate::trace::add(&trace_label(tool, &args), started.elapsed());
        }
        result
    }

    fn spawn_wait(
        &self,
        tool: Tool,
        path: &Path,
        args: &[std::ffi::OsString],
        cwd: Option<&Path>,
        timeout: Duration,
        input: Option<Vec<u8>>,
    ) -> Result<Output, ToolError> {
        let mut cmd = Command::new(path);
        let stdin = if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        };
        cmd.args(args)
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if tool == Tool::Lsof {
            // The same escaping under launchd (no locale) and in a shell: `ProcessCwds::parse` decodes it.
            cmd.env("LC_ALL", "C");
        }
        if tool == Tool::Git {
            // Read-only git calls must not take index.lock from a session working in the tree.
            cmd.env("GIT_OPTIONAL_LOCKS", "0");
            // A git hook exports these; inherited, they would point `-C <worktree>` at the hook's repo.
            for var in [
                "GIT_DIR",
                "GIT_WORK_TREE",
                "GIT_INDEX_FILE",
                "GIT_OBJECT_DIRECTORY",
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                "GIT_COMMON_DIR",
                "GIT_CEILING_DIRECTORIES",
            ] {
                cmd.env_remove(var);
            }
            // Facts must not depend on the user's or the system's git config; repo config still
            // applies. The XDG `git/ignore` and `git/attributes` are read even without a global config.
            cmd.env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_COUNT", "2")
                .env("GIT_CONFIG_KEY_0", "core.excludesFile")
                .env("GIT_CONFIG_VALUE_0", "/dev/null")
                .env("GIT_CONFIG_KEY_1", "core.attributesFile")
                .env("GIT_CONFIG_VALUE_1", "/dev/null");
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let mut child = crate::spawn::spawn(&mut cmd).map_err(|e| ToolError::Spawn(tool, e))?;
        if let (Some(mut pipe), Some(bytes)) = (child.stdin.take(), input) {
            // A child that exits early closes the pipe; the write error is not ours to report.
            thread::spawn(move || {
                let _ = pipe.write_all(&bytes);
            });
        }
        let deadline = Instant::now() + timeout;
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let pgid = child.id();

        // A blocking wait on its own thread: under background QoS macOS coalesces
        // short sleeps to ~100 ms, so polling made every tool run cost that much.
        let (done_tx, done_rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = done_tx.send(child.wait());
        });
        let status = loop {
            // The wait returns as soon as the child ends; the slices only let `cancel` in.
            let left = deadline.saturating_duration_since(Instant::now());
            match done_rx.recv_timeout(left.min(CANCEL_POLL)) {
                Err(RecvTimeoutError::Timeout) if cancelled() => {
                    kill_group(pgid);
                    let _ = done_rx.recv();
                    let why = io::Error::new(io::ErrorKind::Interrupted, "cancelled");
                    return Err(ToolError::Spawn(tool, why));
                }
                Err(RecvTimeoutError::Timeout) if left > CANCEL_POLL => continue,
                other => break other,
            }
        };
        let status = match status {
            Ok(Ok(status)) => status,
            Ok(Err(e)) => {
                kill_group(pgid);
                return Err(ToolError::Spawn(tool, e));
            }
            Err(RecvTimeoutError::Timeout) => {
                kill_group(pgid);
                // The waiter reaps the killed child.
                let _ = done_rx.recv();
                return Err(ToolError::Timeout(tool));
            }
            Err(RecvTimeoutError::Disconnected) => {
                kill_group(pgid);
                return Err(ToolError::Spawn(tool, io::Error::other("wait thread lost")));
            }
        };
        collect(tool, status, stdout, stderr, deadline, pgid)
    }
}

/// `tool.git.status`: the tool and its first word that is not an option or an option's value.
fn trace_label(tool: Tool, args: &[std::ffi::OsString]) -> String {
    let mut words = args.iter().map(|a| a.to_string_lossy());
    let mut sub = None;
    while let Some(w) = words.next() {
        if w == "-c" || w == "-C" {
            words.next();
        } else if !w.starts_with('-') {
            sub = Some(w.into_owned());
            break;
        }
    }
    match sub {
        Some(s) if tool == Tool::Git => format!("tool.git.{s}"),
        _ => format!("tool.{}", tool.name()),
    }
}

fn collect(
    tool: Tool,
    status: ExitStatus,
    stdout: mpsc::Receiver<Vec<u8>>,
    stderr: mpsc::Receiver<Vec<u8>>,
    deadline: Instant,
    pgid: u32,
) -> Result<Output, ToolError> {
    let recv = |rx: mpsc::Receiver<Vec<u8>>| {
        let left = deadline.saturating_duration_since(Instant::now());
        rx.recv_timeout(left).map_err(|_| {
            kill_group(pgid);
            ToolError::Timeout(tool)
        })
    };
    let stdout = recv(stdout)?;
    let stderr = recv(stderr)?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut buf);
        }
        let _ = tx.send(buf);
    });
    rx
}

fn kill_group(pgid: u32) {
    let Ok(pgid) = i32::try_from(pgid) else {
        return;
    };
    // Never 0 or 1: kill(0) and kill(-1) would reach far more than our child.
    if pgid > 1 {
        // SAFETY: the group was created for this child by `process_group(0)`.
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
    }
}

fn is_executable(p: &Path) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(tool_path: &str) -> Tools {
        Tools {
            git: Some(PathBuf::from(tool_path)),
            ..Tools::default()
        }
    }

    #[test]
    fn resolves_only_from_the_given_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let git = dir.path().join("git");
        std::fs::write(&git, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.path().join("pnpm"), "not executable").unwrap();
        let tools = Tools::resolve_in(&[dir.path().to_path_buf()]);
        assert_eq!(tools.git.as_deref(), Some(git.as_path()));
        assert_eq!(tools.pnpm, None);
        assert_eq!(tools.du, None);
    }

    #[test]
    fn missing_tool_is_an_error() {
        let err = Tools::default()
            .run(Tool::Docker, ["ps"], None, Duration::from_secs(1))
            .unwrap_err();
        assert!(matches!(err, ToolError::Missing(Tool::Docker)));
    }

    #[test]
    fn output_and_cwd_are_passed() {
        let dir = tempfile::tempdir().unwrap();
        let out = with("/bin/sh")
            .run(
                Tool::Git,
                ["-c", "pwd; echo err >&2"],
                Some(dir.path()),
                Duration::from_secs(5),
            )
            .unwrap();
        assert!(out.status.success());
        let pwd = String::from_utf8(out.stdout).unwrap();
        assert_eq!(
            Path::new(pwd.trim()).canonicalize().unwrap(),
            dir.path().canonicalize().unwrap()
        );
        assert_eq!(out.stderr, b"err\n");
    }

    #[test]
    fn git_runs_without_system_or_user_config() {
        let out = with("/bin/sh")
            .run(
                Tool::Git,
                [
                    "-c",
                    "echo $GIT_CONFIG_NOSYSTEM:$GIT_CONFIG_GLOBAL:$GIT_CONFIG_KEY_0=$GIT_CONFIG_VALUE_0:$GIT_CONFIG_KEY_1=$GIT_CONFIG_VALUE_1",
                ],
                None,
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(
            out.stdout,
            b"1:/dev/null:core.excludesFile=/dev/null:core.attributesFile=/dev/null\n"
        );
    }

    /// Runs inside a child test process started with repo-location variables set.
    #[test]
    #[ignore = "run by git_ignores_inherited_repo_location"]
    fn child_git_env_probe() {
        let out = with("/bin/sh")
            .run(
                Tool::Git,
                [
                    "-c",
                    "echo ${GIT_DIR-unset}:${GIT_INDEX_FILE-unset}:${GIT_WORK_TREE-unset}",
                ],
                None,
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(out.stdout, b"unset:unset:unset\n");
    }

    #[test]
    fn git_ignores_inherited_repo_location() {
        // A git hook exports these; a scan started from one must still read the worktree it names.
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tools::tests::child_git_env_probe",
                "--ignored",
                "--quiet",
            ])
            .env("GIT_DIR", "/nonexistent/.git")
            .env("GIT_INDEX_FILE", "/nonexistent/index")
            .env("GIT_WORK_TREE", "/nonexistent")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn git_runs_without_optional_locks() {
        let out = with("/bin/sh")
            .run(
                Tool::Git,
                ["-c", "echo $GIT_OPTIONAL_LOCKS"],
                None,
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(out.stdout, b"0\n");
    }

    #[test]
    fn input_reaches_stdin() {
        let out = with("/bin/cat")
            .run_input(
                Tool::Git,
                [] as [&str; 0],
                None,
                Duration::from_secs(5),
                b"hi\n".to_vec(),
            )
            .unwrap();
        assert_eq!(out.stdout, b"hi\n");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quick_tool_stays_quick_at_background_priority() {
        // Background QoS stretches a 5 ms sleep to ~100 ms; a run must not wait on one.
        let fastest = thread::spawn(|| {
            // SAFETY: changes only this thread's scheduling class.
            unsafe { libc::setpriority(libc::PRIO_DARWIN_THREAD, 0, libc::PRIO_DARWIN_BG) };
            let tools = with("/usr/bin/true");
            (0..20)
                .map(|_| {
                    let start = Instant::now();
                    tools
                        .run(Tool::Git, [] as [&str; 0], None, Duration::from_secs(30))
                        .unwrap();
                    start.elapsed()
                })
                .min()
                .unwrap()
        })
        .join()
        .unwrap();
        // The fastest run: a polled wait slows every one, a busy machine only some.
        assert!(
            fastest < Duration::from_millis(60),
            "fastest of 20 runs took {fastest:?}"
        );
    }

    #[test]
    fn hanging_tool_times_out() {
        let start = Instant::now();
        let err = with("/bin/sleep")
            .run(Tool::Git, ["30"], None, Duration::from_millis(200))
            .unwrap_err();
        assert!(matches!(err, ToolError::Timeout(Tool::Git)));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn grandchild_holding_the_pipe_times_out() {
        let start = Instant::now();
        let err = with("/bin/sh")
            .run(
                Tool::Git,
                ["-c", "sleep 30 & echo started"],
                None,
                Duration::from_millis(300),
            )
            .unwrap_err();
        assert!(matches!(err, ToolError::Timeout(Tool::Git)));
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
