#![cfg(target_os = "macos")]

mod common;

use std::path::Path;
use std::time::Duration;

use breather_proto::{JobRef, Request, Response};
use breatherd::daemon::{DaemonOpts, run_with, stop_for_exit};
use breatherd::freeze::Action;
use breatherd::freeze::apply::{apply, release_all, resume_leftovers};
use breatherd::log::RateLimitedLog;
use breatherd::paths::Paths;
use breatherd::store::{FrozenPid, Store};
use common::{Kid, Server, ask, outside_job, row, start};

fn freeze_kid(srv: &Server, kid: &Kid) {
    srv.hub.lock().freeze_enabled = true;
    let action = Action::Freeze {
        root: kid.pid(),
        pids: vec![(kid.pid(), kid.started())],
        session: Some("s1".into()),
        text: "frozen".into(),
    };
    apply(&srv.ctx, vec![action], &mut RateLimitedLog::new());
}

#[test]
fn leftover_frozen_resumed_on_start() {
    let kid = Kid::spawn("sleep", &["30"]);
    kid.signal(libc::SIGSTOP);
    assert!(kid.stopped());
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths {
        home: dir.path().to_path_buf(),
        sock: dir.path().join("breatherd.sock"),
        db: dir.path().join("breatherd.db"),
        heavy: dir.path().join("heavy.toml"),
        sessions: dir.path().join("sessions"),
        desktop_sessions: dir.path().join("desktop"),
    };
    {
        let store = Store::open(&paths.db).unwrap();
        store
            .add_frozen(&[row(kid.pid(), kid.started(), kid.pid())])
            .unwrap();
    }
    let db = paths.db.clone();
    let handle = run_with(paths, DaemonOpts::default()).unwrap();
    assert!(!kid.stopped(), "the daemon must resume it before serving");
    assert!(Store::open(&db).unwrap().frozen().unwrap().is_empty());
    handle.shutdown();
}

#[test]
fn stale_frozen_row_not_signalled() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
    let me = std::process::id() as i32;
    store.add_frozen(&[row(me, 1, me)]).unwrap();
    assert_eq!(resume_leftovers(&store).unwrap(), 0);
    assert!(store.frozen().unwrap().is_empty());
}

#[test]
fn freeze_then_resume_on_green() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    freeze_kid(&srv, &kid);
    assert!(kid.stopped());
    assert_eq!(
        srv.store.frozen().unwrap(),
        [FrozenPid {
            since_ms: srv.store.frozen().unwrap()[0].since_ms,
            ..row(kid.pid(), kid.started(), kid.pid())
        }]
    );
    assert!(srv.hub.lock().frozen.holds(kid.pid(), kid.started()));
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Notices {
                session: "s1".into(),
                tool_use_id: None,
            }
        ),
        Response::Notices(vec!["frozen".into()])
    );
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Notices {
                session: "s1".into(),
                tool_use_id: None,
            }
        ),
        Response::Notices(vec![])
    );

    apply(
        &srv.ctx,
        vec![Action::ResumeAll],
        &mut RateLimitedLog::new(),
    );
    assert!(!kid.stopped());
    assert!(srv.store.frozen().unwrap().is_empty());
    assert!(srv.hub.lock().frozen.rows().is_empty());
}

#[test]
fn freeze_of_an_ended_root_stops_nothing() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    let action = Action::Freeze {
        root: kid.pid(),
        pids: vec![(kid.pid(), 1)],
        session: Some("s1".into()),
        text: "frozen".into(),
    };
    srv.hub.lock().freeze_enabled = true;
    apply(&srv.ctx, vec![action], &mut RateLimitedLog::new());
    assert!(!kid.stopped());
    assert!(srv.store.frozen().unwrap().is_empty());
    assert!(srv.hub.lock().frozen.rows().is_empty());
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Notices {
                session: "s1".into(),
                tool_use_id: None,
            }
        ),
        Response::Notices(vec![])
    );
}

#[test]
fn freeze_setting_is_persisted_and_answered() {
    let srv = start(Duration::from_secs(1));
    let off = Response::Freeze {
        enabled: false,
        frozen: vec![],
    };
    assert_eq!(ask(&srv.sock, &Request::Freeze { enabled: None }), off);
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Freeze {
                enabled: Some(true)
            }
        ),
        Response::Freeze {
            enabled: true,
            frozen: vec![]
        }
    );
    assert_eq!(
        srv.store.setting("freeze_enabled").unwrap().as_deref(),
        Some("true")
    );
    assert!(srv.hub.lock().freeze_enabled);
}

#[test]
fn freeze_off_resumes_everything_frozen() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    freeze_kid(&srv, &kid);
    let job = outside_job(kid.pid(), kid.started());
    srv.hub.lock().jobs = vec![job.clone(), outside_job(4343, 8)];
    assert_eq!(
        ask(&srv.sock, &Request::Freeze { enabled: None }),
        Response::Freeze {
            enabled: true,
            frozen: vec![job]
        }
    );
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Freeze {
                enabled: Some(false)
            }
        ),
        off_with_nothing_frozen()
    );
    assert!(!kid.stopped());
    assert!(srv.store.frozen().unwrap().is_empty());
    assert!(
        srv.hub
            .lock()
            .released
            .contains(&(kid.pid(), kid.started()))
    );
    assert_eq!(
        srv.store.setting("freeze_enabled").unwrap().as_deref(),
        Some("false")
    );
}

fn off_with_nothing_frozen() -> Response {
    Response::Freeze {
        enabled: false,
        frozen: vec![],
    }
}

#[test]
fn no_freeze_lands_once_freezing_is_off() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    // `decide` ran while freezing was on; `breather freeze off` was answered before the action applies.
    let action = Action::Freeze {
        root: kid.pid(),
        pids: vec![(kid.pid(), kid.started())],
        session: Some("s1".into()),
        text: "frozen".into(),
    };
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Freeze {
                enabled: Some(false)
            }
        ),
        off_with_nothing_frozen()
    );
    apply(&srv.ctx, vec![action], &mut RateLimitedLog::new());
    assert!(!kid.stopped());
    assert!(srv.store.frozen().unwrap().is_empty());
    assert!(srv.hub.lock().frozen.rows().is_empty());
}

#[test]
fn freezing_setting_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let paths = |d: &Path| Paths {
        home: d.to_path_buf(),
        sock: d.join("breatherd.sock"),
        db: d.join("breatherd.db"),
        heavy: d.join("heavy.toml"),
        sessions: d.join("sessions"),
        desktop_sessions: d.join("desktop"),
    };
    Store::open(&dir.path().join("breatherd.db"))
        .unwrap()
        .set_setting("freeze_enabled", "true")
        .unwrap();
    let sock = dir.path().join("breatherd.sock");
    let handle = run_with(paths(dir.path()), DaemonOpts::default()).unwrap();
    assert!(matches!(
        ask(&sock, &Request::Freeze { enabled: None }),
        Response::Freeze { enabled: true, .. }
    ));
    handle.shutdown();
}

#[test]
fn resume_by_pid_releases_the_job() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    freeze_kid(&srv, &kid);
    assert!(kid.stopped());
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Resume {
                target: Some(JobRef::Pid(kid.pid() + 100_000))
            }
        ),
        Response::Error(format!("pid:{} is not frozen", kid.pid() + 100_000))
    );
    assert!(matches!(
        ask(
            &srv.sock,
            &Request::Resume {
                target: Some(JobRef::Queue(3))
            }
        ),
        Response::Error(_)
    ));
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Resume {
                target: Some(JobRef::Pid(kid.pid()))
            }
        ),
        Response::Done("resumed 1 of 1 processes".into())
    );
    assert!(!kid.stopped());
    assert!(srv.store.frozen().unwrap().is_empty());
    assert!(
        srv.hub
            .lock()
            .released
            .contains(&(kid.pid(), kid.started()))
    );
    assert_eq!(
        ask(&srv.sock, &Request::Resume { target: None }),
        Response::Done("nothing is frozen".into())
    );
}

#[test]
fn resume_all_request() {
    let srv = start(Duration::from_secs(1));
    let a = Kid::spawn("sleep", &["30"]);
    let b = Kid::spawn("sleep", &["30"]);
    freeze_kid(&srv, &a);
    freeze_kid(&srv, &b);
    assert!(a.stopped() && b.stopped());
    assert_eq!(
        ask(&srv.sock, &Request::Resume { target: None }),
        Response::Done("resumed 2 of 2 processes".into())
    );
    assert!(!a.stopped() && !b.stopped());
    assert!(srv.store.frozen().unwrap().is_empty());
}

#[test]
fn stop_pid_ends_a_frozen_outside_job() {
    let srv = start(Duration::from_secs(5));
    let mut kid = Kid::spawn("sleep", &["30"]);
    freeze_kid(&srv, &kid);
    srv.hub.lock().jobs = vec![outside_job(kid.pid(), kid.started())];
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Stop {
                target: JobRef::Pid(kid.pid())
            }
        ),
        Response::Done(format!("stopped pid:{}", kid.pid()))
    );
    // The TERM arrives with the CONT, well before the 5 s grace.
    assert!(kid.exits_within(Duration::from_secs(2)));
    assert!(srv.store.frozen().unwrap().is_empty());
    assert!(srv.hub.lock().frozen.rows().is_empty());
}

#[test]
fn stop_pid_kills_after_the_grace() {
    let srv = start(Duration::from_millis(300));
    let mut kid = Kid::spawn("perl", &["-e", "$SIG{TERM} = 'IGNORE'; sleep 1 while 1"]);
    srv.hub.lock().jobs = vec![outside_job(kid.pid(), kid.started())];
    assert!(matches!(
        ask(
            &srv.sock,
            &Request::Stop {
                target: JobRef::Pid(kid.pid())
            }
        ),
        Response::Done(_)
    ));
    assert!(!kid.exits_within(Duration::from_millis(150)));
    assert!(kid.exits_within(Duration::from_secs(3)));
}

#[test]
fn stop_pid_refuses_unknown_and_queue_jobs() {
    let srv = start(Duration::from_secs(1));
    let mut queued = outside_job(4242, 7);
    queued.queue_id = Some(9);
    srv.hub.lock().jobs = vec![queued];
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Stop {
                target: JobRef::Pid(4242)
            }
        ),
        Response::Error("pid:4242 is queue job 9; use breather stop 9".into())
    );
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Stop {
                target: JobRef::Pid(4343)
            }
        ),
        Response::Error("no job outside the queue with pid 4343".into())
    );
}

#[test]
fn stop_pid_with_a_reused_pid_signals_nothing() {
    let srv = start(Duration::from_millis(100));
    let mut kid = Kid::spawn("sleep", &["30"]);
    srv.hub.lock().jobs = vec![outside_job(kid.pid(), 1)];
    assert!(matches!(
        ask(
            &srv.sock,
            &Request::Stop {
                target: JobRef::Pid(kid.pid())
            }
        ),
        Response::Error(_)
    ));
    assert!(!kid.exits_within(Duration::from_millis(500)));
}

#[test]
fn freezing_is_refused_once_shutdown_began() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    srv.hub.lock().freeze_enabled = true;
    release_all(&srv.ctx).unwrap();
    assert_eq!(
        ask(
            &srv.sock,
            &Request::Freeze {
                enabled: Some(true)
            }
        ),
        Response::Error("breatherd is shutting down; freezing stays off".into())
    );
    assert!(!srv.hub.lock().freeze_enabled);
    // Even with the flag forced back on, a freeze during shutdown never signals.
    srv.hub.lock().freeze_enabled = true;
    let action = Action::Freeze {
        root: kid.pid(),
        pids: vec![(kid.pid(), kid.started())],
        session: Some("s1".into()),
        text: "frozen".into(),
    };
    apply(&srv.ctx, vec![action], &mut RateLimitedLog::new());
    assert!(!kid.stopped());
    assert!(srv.store.frozen().unwrap().is_empty());
    assert!(srv.hub.lock().frozen.rows().is_empty());
}

#[test]
fn exit_on_a_signal_stops_taking_work_and_resumes_frozen_processes() {
    let srv = start(Duration::from_secs(1));
    let kid = Kid::spawn("sleep", &["30"]);
    kid.signal(libc::SIGSTOP);
    srv.store
        .add_frozen(&[row(kid.pid(), kid.started(), kid.pid())])
        .unwrap();
    assert_eq!(stop_for_exit(&srv.ctx), 0);
    assert!(srv.ctx.stopping());
    assert!(!kid.stopped());
    assert!(srv.store.frozen().unwrap().is_empty());
}
