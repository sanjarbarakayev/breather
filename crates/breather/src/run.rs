//! `breather run`: waits for a slot in breatherd's queue, then runs the command in its own process group.
//! A daemon problem never blocks the command: without a slot it runs anyway.

use std::io::{self, Write};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use breather_proto::{
    AdmitReason, EnqueueMode, EnqueueReq, Request, RunContext, RunEvent, RunSummary,
};

use crate::client::{self, RunMsg, RunStream};
use crate::job::{Job, Spawned, started_ms};
use crate::render;
use crate::signals;

/// Pauses before each retry of a daemon that answered `busy` or `queue full`.
const RETRY_AFTER: [Duration; 3] = [
    Duration::from_millis(100),
    Duration::from_millis(250),
    Duration::from_millis(500),
];
const POLL: Duration = Duration::from_millis(50);
/// Exit code of a job the user stopped while it waited.
const STOPPED_EXIT: u8 = 143;

pub struct RunArgs {
    pub session: Option<String>,
    pub context: RunContext,
    pub max_wait_secs: Option<u64>,
    pub argv: Vec<String>,
}

/// A closed stderr must not panic `breather run`: that would end the command with it.
fn say(line: &str) {
    let _ = writeln!(io::stderr().lock(), "breather: {line}");
}

fn signal_exit(sig: i32) -> u8 {
    u8::try_from(128 + sig).unwrap_or(u8::MAX)
}

enum Slot {
    Admitted {
        stream: RunStream,
        id: u64,
        reason: AdmitReason,
    },
    Without(&'static str),
    Exit(u8),
}

pub fn run(args: RunArgs) -> u8 {
    signals::install();
    let enqueued = Instant::now();
    match wait_for_slot(&args) {
        Slot::Admitted { stream, id, reason } => {
            // Without --max-wait a timeout start can only come from a daemon-side limit;
            // the time actually waited is the best figure then.
            let max_wait_ms = args
                .max_wait_secs
                .map_or(enqueued.elapsed().as_millis() as u64, |s| {
                    s.saturating_mul(1000)
                });
            say(&render::starting(reason, render::wait_minutes(max_wait_ms)));
            run_queued(stream, id, &args.argv)
        }
        Slot::Without(why) => {
            say(why);
            run_plain(&args.argv)
        }
        Slot::Exit(code) => code,
    }
}

fn enqueue_req(args: &RunArgs) -> EnqueueReq {
    EnqueueReq {
        argv: args.argv.clone(),
        cwd: std::env::current_dir()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "/".into()),
        session: args.session.clone(),
        context: args.context,
        max_wait_ms: args.max_wait_secs.map(|s| s.saturating_mul(1000)),
        client_pid: std::process::id() as i32,
        mode: EnqueueMode::Run,
        tool_use_id: None,
    }
}

/// Next message, or the signal that arrived first.
fn next(stream: &mut RunStream) -> Result<RunMsg, i32> {
    loop {
        if let Some(sig) = signals::take() {
            return Err(sig);
        }
        if let Some(msg) = stream.recv(POLL) {
            return Ok(msg);
        }
    }
}

/// The stream and its first message; `busy`, `queue full` and an early close are retried, and so
/// is a failed connect after one of those (a busy daemon may refuse the next connect too).
fn connect(args: &RunArgs) -> Result<Option<(RunStream, RunMsg)>, i32> {
    let Ok(sock) = client::socket_path() else {
        return Ok(None);
    };
    let req = enqueue_req(args);
    let mut pauses = RETRY_AFTER.iter();
    let mut answered = false;
    loop {
        let retry = match client::open_run(&sock, req.clone()) {
            Ok(mut stream) => {
                let first = next(&mut stream)?;
                let retry = match &first {
                    RunMsg::Error(m) => m == "busy" || m == "queue full",
                    RunMsg::Closed => true,
                    RunMsg::Event(_) | RunMsg::Silent => false,
                };
                if !retry {
                    return Ok(Some((stream, first)));
                }
                answered = true;
                true
            }
            // Nothing ever answered: no daemon, so no retry.
            Err(_) => answered,
        };
        if !retry {
            return Ok(None);
        }
        let Some(pause) = pauses.next() else {
            return Ok(None);
        };
        thread::sleep(*pause);
    }
}

fn wait_for_slot(args: &RunArgs) -> Slot {
    let (mut stream, first) = match connect(args) {
        Ok(Some(found)) => found,
        Ok(None) => return Slot::Without(render::NOT_RUNNING),
        Err(sig) => return Slot::Exit(signal_exit(sig)),
    };
    let mut msg = first;
    let mut shown_id = false;
    loop {
        match msg {
            RunMsg::Event(RunEvent::Queued {
                id,
                position,
                ahead,
                eta_ms,
            }) => {
                say(&render::queued(position, ahead.as_ref(), eta_ms));
                if !shown_id {
                    say(&render::queue_id(id));
                    shown_id = true;
                }
            }
            RunMsg::Event(RunEvent::Admitted { id, reason }) => {
                return Slot::Admitted { stream, id, reason };
            }
            RunMsg::Event(RunEvent::Stopped) => {
                say(render::STOPPED);
                return Slot::Exit(STOPPED_EXIT);
            }
            RunMsg::Event(
                RunEvent::Tick
                | RunEvent::Summary(_)
                | RunEvent::Notices(_)
                | RunEvent::Stalled { .. }
                | RunEvent::Resumed,
            ) => {}
            RunMsg::Error(_) | RunMsg::Closed | RunMsg::Silent => {
                return Slot::Without(if shown_id {
                    render::LOST_WAITING
                } else {
                    render::NOT_RUNNING
                });
            }
        }
        msg = match next(&mut stream) {
            Ok(m) => m,
            Err(sig) => return Slot::Exit(signal_exit(sig)),
        };
    }
}

/// 127 when the command does not exist, 126 when it cannot be run, as a shell reports them.
fn spawn_failed(argv0: &str, e: &io::Error) -> u8 {
    say(&format!("cannot run {argv0}: {e}"));
    if e.kind() == io::ErrorKind::NotFound {
        127
    } else {
        126
    }
}

fn start(argv: &[String], job_id: Option<u64>) -> Result<Job, u8> {
    match Job::spawn(argv, job_id) {
        Ok(Spawned::Running(job)) => Ok(job),
        Ok(Spawned::Signalled(sig)) => Err(signal_exit(sig)),
        Err(e) => Err(spawn_failed(&argv[0], &e)),
    }
}

fn run_plain(argv: &[String]) -> u8 {
    let mut job = match start(argv, None) {
        Ok(job) => job,
        Err(code) => return code,
    };
    loop {
        if let Some(code) = job.poll() {
            return code as u8;
        }
        thread::sleep(POLL);
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn run_queued(mut stream: RunStream, id: u64, argv: &[String]) -> u8 {
    // Dropping the stream before `Started` gives the slot back unrecorded.
    let mut job = match start(argv, Some(id)) {
        Ok(job) => job,
        Err(code) => return code,
    };
    let started = Request::Started {
        id,
        child_pid: job.pid(),
        child_started_ms: started_ms(job.pid()).unwrap_or(0),
    };
    let mut live = stream.send(&started).is_ok();
    if !live {
        say(render::LOST_RUNNING);
    }
    let code = loop {
        if let Some(code) = job.poll() {
            break code;
        }
        if !live {
            thread::sleep(POLL);
            continue;
        }
        match stream.recv(POLL) {
            None => {}
            Some(RunMsg::Event(RunEvent::Stalled { since_ms, reason })) => {
                let minutes = u64::try_from(render::minutes(since_ms, now_ms())).unwrap_or(0);
                say(&render::stalled(minutes, &reason, id));
            }
            Some(RunMsg::Event(RunEvent::Resumed)) => say(render::RESUMED),
            Some(RunMsg::Event(_)) => {}
            Some(RunMsg::Error(_) | RunMsg::Closed | RunMsg::Silent) => {
                say(render::LOST_RUNNING);
                live = false;
            }
        }
    };
    // From here a signal is recorded, not forwarded, and ends the summary wait.
    drop(job);
    let finished = Request::Finished {
        id,
        exit_code: code,
    };
    if live
        && stream.send(&finished).is_ok()
        && let Some(s) = summary(&mut stream)
    {
        report(code, &s);
    }
    code as u8
}

/// Waits for the daemon's summary; a signal or a lost daemon ends the wait without one.
fn summary(stream: &mut RunStream) -> Option<RunSummary> {
    loop {
        match next(stream) {
            Ok(RunMsg::Event(RunEvent::Summary(s))) => return Some(s),
            Ok(RunMsg::Event(_)) => {}
            Ok(RunMsg::Error(_) | RunMsg::Closed | RunMsg::Silent) | Err(_) => return None,
        }
    }
}

fn report(code: i32, s: &RunSummary) {
    if s.stopped {
        say(render::STOPPED);
    }
    say(&render::summary(code, s));
    if let Some(hint) = &s.hint {
        say(&format!("hint: {hint}"));
    }
}
