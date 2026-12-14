use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use breather::client::{self, ClientError};
use breather::render;
use breather::run::{self, RunArgs};
use breather::storage::{self, Cmd as StorageCmd};
use breather_proto::storage::Action;
use breather_proto::{JobRef, QueueView, Request, Response, RunContext};
use breather_storage::clean::Env;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(name = "breather", about = "Client for the breatherd machine observer")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Memory, CPU, disk, running jobs and the queue
    Status,
    /// The queue, jobs outside it and the last 20 finished runs
    Jobs,
    /// Per-kind, per-project cost of past runs
    Costs,
    /// Minutes per zone and the reasons, per local day
    Zones {
        #[arg(long, default_value_t = 7, value_parser = clap::value_parser!(u32).range(1..=90))]
        days: u32,
    },
    /// Run a command once breatherd gives it a slot
    Run {
        #[arg(long)]
        session: Option<String>,
        #[arg(long, value_enum, default_value_t = Context::Terminal)]
        context: Context,
        /// Start anyway after this many seconds without a slot
        #[arg(long, value_name = "SECS")]
        max_wait: Option<u64>,
        #[arg(last = true, required = true, num_args = 1..)]
        argv: Vec<String>,
    },
    /// Stop a queue job (`12`) or a process (`pid:4242`)
    Stop { target: JobRef },
    /// Start a waiting queue job now, whatever the memory
    Allow { id: u64 },
    /// Resume a frozen outside job (`pid:4242`) or, with --all, everything frozen
    Resume {
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        target: Option<JobRef>,
        #[arg(long)]
        all: bool,
    },
    /// Show freezing, or switch it on or off (off flags only)
    Freeze {
        #[arg(value_enum)]
        state: Option<Switch>,
    },
    /// Claude Code hook entry point, one argument per hook event (pre-tool-use, stop, ...)
    Hook { event: String },
    /// Disk upkeep: with no verb, the last report breatherd holds
    Storage {
        #[command(subcommand)]
        verb: Option<StorageVerb>,
    },
    /// The Inbox of Claude sessions and PRs: with no verb, what waits on you
    Inbox {
        #[command(subcommand)]
        verb: Option<InboxVerb>,
    },
}

#[derive(Subcommand)]
enum InboxVerb {
    /// Show the hook shape recorder, or switch it on or off (field names only, off by default)
    Record {
        #[arg(value_enum)]
        state: Option<Switch>,
    },
    /// Leave a GitHub repo's PRs out of the Inbox; nothing changes on GitHub
    Hide {
        /// owner/name
        repo: String,
    },
    /// Show a hidden repo's PRs in the Inbox again
    Unhide {
        /// owner/name
        repo: String,
    },
}

#[derive(Subcommand)]
enum StorageVerb {
    /// Judge every worktree and size the caches; changes nothing
    Scan {
        /// Accepted for symmetry: a scan never changes anything
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove rebuildable data and finished agent worktrees, archiving each first
    Clean {
        /// Show what would go; change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Delete (archive first), lighten or keep one worktree
    Act {
        path: PathBuf,
        #[arg(value_enum)]
        action: ActArg,
        /// With keep: until when, in ms since the epoch (default 30 days)
        #[arg(long, value_name = "MS")]
        until_ms: Option<i64>,
    },
    /// Turn breatherd's automatic runs (low disk, daily 13:00) on or off; off by default
    Auto {
        #[arg(value_enum)]
        state: Switch,
    },
    /// Confirm you read a dry run, so Breather.app offers a real clean (`off` takes it back)
    Reviewed {
        #[arg(value_enum)]
        state: Option<Switch>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ActArg {
    Delete,
    Lighten,
    Keep,
}

const KEEP_DAYS_MS: i64 = 30 * 86_400_000;

#[derive(Clone, Copy, ValueEnum)]
enum Switch {
    On,
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
enum Context {
    Interactive,
    Subagent,
    Headless,
    Terminal,
}

impl From<Context> for RunContext {
    fn from(c: Context) -> Self {
        match c {
            Context::Interactive => RunContext::Interactive,
            Context::Subagent => RunContext::Subagent,
            Context::Headless => RunContext::Headless,
            Context::Terminal => RunContext::Terminal,
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn unexpected(resp: Response) -> ClientError {
    match resp {
        Response::Error(msg) => ClientError::Daemon(msg),
        _ => ClientError::Io(std::io::Error::other("unexpected response")),
    }
}

fn hide_repo(sock: &std::path::Path, repo: String, hidden: bool) -> Result<String, ClientError> {
    let text = render::inbox_hide(&repo, hidden);
    match client::request(sock, &Request::InboxHideRepo { repo, hidden })? {
        Response::Done(_) => Ok(text),
        other => Err(unexpected(other)),
    }
}

fn queue(sock: &std::path::Path) -> Result<QueueView, ClientError> {
    match client::request(sock, &Request::Queue)? {
        Response::Queue(view) => Ok(view),
        other => Err(unexpected(other)),
    }
}

fn done(resp: Response) -> Result<String, ClientError> {
    match resp {
        Response::Done(text) => Ok(format!("{text}\n")),
        other => Err(unexpected(other)),
    }
}

fn query(cmd: Cmd) -> Result<String, ClientError> {
    let sock = client::socket_path()?;
    let now = now_ms();
    match cmd {
        Cmd::Status => match client::request(&sock, &Request::Status)? {
            Response::Status {
                sample: Some(s),
                jobs,
                queue,
                ..
            } => Ok(render::status(&s, &jobs, &queue, now)),
            Response::Status {
                sample: None,
                jobs,
                queue,
                ..
            } => Ok(render::no_sample(&jobs, &queue, now)),
            other => Err(unexpected(other)),
        },
        Cmd::Jobs => match client::request(&sock, &Request::Jobs)? {
            Response::Jobs { running, recent } => {
                Ok(render::jobs(&queue(&sock)?, &running, &recent, now))
            }
            other => Err(unexpected(other)),
        },
        Cmd::Zones { days } => match client::request(&sock, &Request::Zones { days })? {
            Response::Zones(rows) => Ok(render::zones(&rows)),
            other => Err(unexpected(other)),
        },
        Cmd::Costs => match client::request(&sock, &Request::Costs)? {
            Response::Costs(rows) => Ok(render::costs(&rows)),
            other => Err(unexpected(other)),
        },
        Cmd::Stop { target } => done(client::request(&sock, &Request::Stop { target })?),
        Cmd::Allow { id } => done(client::request(&sock, &Request::Allow { id })?),
        Cmd::Resume { target, all: _ } => {
            done(client::request(&sock, &Request::Resume { target })?)
        }
        Cmd::Freeze { state } => {
            let enabled = state.map(|s| matches!(s, Switch::On));
            match client::request(&sock, &Request::Freeze { enabled })? {
                Response::Freeze { enabled, frozen } => Ok(render::freeze(enabled, &frozen, now)),
                other => Err(unexpected(other)),
            }
        }
        Cmd::Inbox { verb: None } => match client::request(&sock, &Request::Inbox)? {
            Response::Inbox(list) => Ok(render::inbox(&list, now)),
            other => Err(unexpected(other)),
        },
        Cmd::Inbox {
            verb: Some(InboxVerb::Record { state }),
        } => {
            let enabled = state.map(|s| matches!(s, Switch::On));
            match client::request(&sock, &Request::InboxRecord { enabled })? {
                Response::InboxRecord { enabled } => Ok(render::inbox_record(enabled)),
                other => Err(unexpected(other)),
            }
        }
        Cmd::Inbox {
            verb: Some(InboxVerb::Hide { repo }),
        } => hide_repo(&sock, repo, true),
        Cmd::Inbox {
            verb: Some(InboxVerb::Unhide { repo }),
        } => hide_repo(&sock, repo, false),
        Cmd::Run { .. } | Cmd::Hook { .. } | Cmd::Storage { .. } => {
            unreachable!("handled in main")
        }
    }
}

/// A closed stdout or stderr must not panic breather.
fn err(line: &str) {
    let _ = writeln!(io::stderr().lock(), "{line}");
}

fn main() -> ExitCode {
    // Before clap: a clap error exits 2, which Claude Code reads as "block this tool call".
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == "hook") {
        let event = args.next().map(|e| e.to_string_lossy().into_owned());
        breather::hook::main(event.as_deref());
        return ExitCode::SUCCESS;
    }
    let cmd = Cli::parse().command;
    if let Cmd::Run {
        session,
        context,
        max_wait,
        argv,
    } = cmd
    {
        return ExitCode::from(run::run(RunArgs {
            session,
            context: context.into(),
            max_wait_secs: max_wait,
            argv,
        }));
    }
    if let Cmd::Storage { verb } = cmd {
        return storage_main(verb);
    }
    match query(cmd) {
        Ok(text) => {
            let _ = write!(io::stdout().lock(), "{text}");
            ExitCode::SUCCESS
        }
        Err(ClientError::NotRunning) => {
            err("breatherd is not running");
            ExitCode::from(2)
        }
        Err(ClientError::Daemon(msg)) => {
            err(&format!("breatherd: {msg}"));
            ExitCode::FAILURE
        }
        Err(e) => {
            err(&format!("breather: {e}"));
            ExitCode::FAILURE
        }
    }
}

fn storage_main(verb: Option<StorageVerb>) -> ExitCode {
    let cmd = match verb {
        None => StorageCmd::Show,
        Some(StorageVerb::Scan { dry_run: _ }) => StorageCmd::Scan,
        Some(StorageVerb::Clean { dry_run }) => StorageCmd::Clean { dry_run },
        Some(StorageVerb::Act {
            path,
            action,
            until_ms,
        }) => {
            let action = match action {
                ActArg::Delete => Action::Delete,
                ActArg::Lighten => Action::Lighten,
                ActArg::Keep => Action::Keep {
                    until_ms: until_ms.unwrap_or_else(|| now_ms().saturating_add(KEEP_DAYS_MS)),
                },
            };
            StorageCmd::Act { path, action }
        }
        Some(StorageVerb::Auto { state }) => StorageCmd::Auto {
            enabled: matches!(state, Switch::On),
        },
        Some(StorageVerb::Reviewed { state }) => StorageCmd::Reviewed {
            reviewed: !matches!(state, Some(Switch::Off)),
        },
    };
    let sock = match client::socket_path() {
        Ok(s) => s,
        Err(e) => {
            err(&format!("breather: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let Some(home) = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
    else {
        err("breather: HOME is unset or not absolute");
        return ExitCode::FAILURE;
    };
    if !matches!(
        cmd,
        StorageCmd::Show | StorageCmd::Auto { .. } | StorageCmd::Reviewed { .. }
    ) {
        storage::background();
    }
    let mut env = Env::for_home(&home);
    env.sessions.cache = storage::session_cache(&sock);
    let done = storage::execute(cmd, &env, &sock);
    if done.code == 0 {
        let _ = write!(io::stdout().lock(), "{}", done.out);
    } else {
        let _ = write!(io::stderr().lock(), "{}", done.out);
    }
    if let Some(warn) = &done.warn {
        err(&format!("breather: {warn}"));
    }
    ExitCode::from(done.code)
}
