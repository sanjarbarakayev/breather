use std::io::Cursor;

use breather_proto::{
    AdmitReason, CostRow, EnqueueMode, EnqueueReq, FinishedRun, Job, JobRef, Origin, Preview,
    QueueEntry, QueueView, Request, Response, RunContext, RunEvent, RunSummary, read_frame,
    write_frame,
};
use serde::{Serialize, de::DeserializeOwned};

fn roundtrip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(value: T) {
    let mut buf = Vec::new();
    write_frame(&mut buf, &value).unwrap();
    let back: T = read_frame(&mut Cursor::new(buf)).unwrap();
    assert_eq!(back, value);
}

fn entry(id: u64) -> QueueEntry {
    QueueEntry {
        id,
        kind: "next_build".into(),
        project: Some("breather".into()),
        command: "pnpm build".into(),
        session: Some("s1".into()),
        context: RunContext::Subagent,
        enqueued_ms: 1_000,
        started_ms: None,
        cost: 3 << 30,
        footprint: 0,
        peak: 0,
        position: Some(1),
        eta_ms: Some(60_000),
        admitted: None,
        stalled: None,
    }
}

fn summary() -> RunSummary {
    RunSummary {
        id: 7,
        session: Some("s1".into()),
        waited_ms: 5_000,
        ran_ms: 90_000,
        peak: 2 << 30,
        exit_code: Some(0),
        stopped: false,
        started_by_timeout: true,
        hint: Some("tsc first".into()),
        stalled_ms: 0,
    }
}

#[test]
fn roundtrip_every_new_request() {
    let reqs = vec![
        Request::Enqueue(EnqueueReq {
            argv: vec!["pnpm".into(), "build".into()],
            cwd: "/p".into(),
            session: Some("s1".into()),
            context: RunContext::Headless,
            max_wait_ms: Some(480_000),
            client_pid: 4242,
            mode: EnqueueMode::Reserve,
            tool_use_id: None,
        }),
        Request::Started {
            id: 1,
            child_pid: 99,
            child_started_ms: 123,
        },
        Request::Finished {
            id: 1,
            exit_code: 0,
        },
        Request::Queue,
        Request::Preview {
            line: "pnpm build".into(),
            cwd: "/p".into(),
            context: RunContext::Interactive,
        },
        Request::Stop {
            target: JobRef::Queue(3),
        },
        Request::Stop {
            target: JobRef::Pid(4242),
        },
        Request::Allow { id: 5 },
        Request::Resume { target: None },
        Request::Resume {
            target: Some(JobRef::Pid(8)),
        },
        Request::Freeze { enabled: None },
        Request::Freeze {
            enabled: Some(true),
        },
        Request::Notices {
            session: "s1".into(),
            tool_use_id: None,
        },
    ];
    for r in reqs {
        roundtrip(r);
    }
}

#[test]
fn roundtrip_every_new_response() {
    let job = Job {
        pid: 1,
        kind: "tsc".into(),
        project: None,
        cwd: "/p".into(),
        argv: vec!["tsc".into()],
        origin: Origin::Claude,
        started_ms: 1,
        footprint: 2,
        peak: 3,
        queue_id: Some(4),
        session: Some("s".into()),
        frozen: true,
        flagged: true,
    };
    let view = QueueView {
        running: vec![entry(1)],
        waiting: vec![entry(2)],
    };
    let resps = vec![
        Response::Event(RunEvent::Queued {
            id: 3,
            position: 2,
            ahead: Some(entry(1)),
            eta_ms: Some(1),
        }),
        Response::Event(RunEvent::Queued {
            id: 4,
            position: 1,
            ahead: None,
            eta_ms: None,
        }),
        Response::Event(RunEvent::Admitted {
            id: 2,
            reason: AdmitReason::Timeout,
        }),
        Response::Event(RunEvent::Tick),
        Response::Event(RunEvent::Stopped),
        Response::Event(RunEvent::Summary(summary())),
        Response::Queue(view.clone()),
        Response::Preview(Some(Preview {
            kind: "next_build".into(),
            project: Some("breather".into()),
            cost: 3 << 30,
            position: 0,
            ahead: Some(entry(1)),
            eta_ms: None,
        })),
        Response::Preview(None),
        Response::Done("stopped".into()),
        Response::Freeze {
            enabled: true,
            frozen: vec![job],
        },
        Response::Notices(vec!["note".into()]),
        Response::Status {
            sample: None,
            jobs: vec![],
            queue: view,
            inbox: Default::default(),
        },
    ];
    for r in resps {
        roundtrip(r);
    }
}

#[test]
fn phase1_job_json_still_parses() {
    let json = r#"{"pid":1,"kind":"tsc","project":null,"cwd":"/p","argv":["tsc"],
        "origin":"claude","started_ms":1,"footprint":2,"peak":3}"#;
    let job: Job = serde_json::from_str(json).unwrap();
    assert_eq!(job.queue_id, None);
    assert_eq!(job.session, None);
    assert!(!job.frozen);
    assert!(!job.flagged);
}

#[test]
fn phase1_finished_run_and_cost_row_still_parse() {
    let run = r#"{"kind":"tsc","project":null,"origin":"claude","argv":[],"cwd":"/p",
        "started_ms":1,"ended_ms":2,"peak":3}"#;
    let run: FinishedRun = serde_json::from_str(run).unwrap();
    assert_eq!(run.queued, None);
    assert_eq!(run.session, None);
    let row = r#"{"kind":"tsc","project":null,"runs":1,"p90_peak":2}"#;
    let row: CostRow = serde_json::from_str(row).unwrap();
    assert_eq!(row.p50_ms, 0);
}

#[test]
fn phase1_status_response_without_queue_parses() {
    let json = r#"{"type":"status","data":{"sample":null,"jobs":[]}}"#;
    let resp: Response = serde_json::from_str(json).unwrap();
    assert_eq!(
        resp,
        Response::Status {
            sample: None,
            jobs: vec![],
            queue: QueueView::default(),
            inbox: Default::default(),
        }
    );
}

#[test]
fn jobref_parse() {
    assert_eq!("12".parse::<JobRef>().unwrap(), JobRef::Queue(12));
    assert_eq!("pid:4242".parse::<JobRef>().unwrap(), JobRef::Pid(4242));
    assert!("pid:".parse::<JobRef>().is_err());
    assert!("x".parse::<JobRef>().is_err());
}

/// The wire shape `breather run` reads; a rename here breaks clients built from another commit.
fn assert_wire(json: &str, resp: Response) {
    let want: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(serde_json::to_value(&resp).unwrap(), want);
    assert_eq!(serde_json::from_str::<Response>(json).unwrap(), resp);
}

#[test]
fn queued_and_admitted_wire_shape() {
    assert_wire(
        r#"{"type":"event","data":{"type":"queued",
            "data":{"id":3,"position":1,"ahead":null,"eta_ms":null}}}"#,
        Response::Event(RunEvent::Queued {
            id: 3,
            position: 1,
            ahead: None,
            eta_ms: None,
        }),
    );
    assert_wire(
        r#"{"type":"event","data":{"type":"admitted","data":{"id":3,"reason":"timeout"}}}"#,
        Response::Event(RunEvent::Admitted {
            id: 3,
            reason: AdmitReason::Timeout,
        }),
    );
}

#[test]
fn tick_and_stopped_wire_shape() {
    assert_wire(
        r#"{"type":"event","data":{"type":"tick"}}"#,
        Response::Event(RunEvent::Tick),
    );
    assert_wire(
        r#"{"type":"event","data":{"type":"stopped"}}"#,
        Response::Event(RunEvent::Stopped),
    );
    assert_wire(
        r#"{"type":"error","data":"busy"}"#,
        Response::Error("busy".into()),
    );
}

#[test]
fn summary_wire_shape() {
    assert_wire(
        r#"{"type":"event","data":{"type":"summary","data":{"id":7,"session":"s1",
            "waited_ms":5000,"ran_ms":90000,"peak":2147483648,"exit_code":0,"stopped":false,
            "started_by_timeout":true,"hint":"tsc first","stalled_ms":0}}}"#,
        Response::Event(RunEvent::Summary(summary())),
    );
}

#[test]
fn notices_event_wire_shape() {
    assert_wire(
        r#"{"type":"event","data":{"type":"notices","data":["a","b"]}}"#,
        Response::Event(RunEvent::Notices(vec!["a".into(), "b".into()])),
    );
}

#[test]
fn enqueue_without_mode_is_run() {
    let req: Request = serde_json::from_str(
        r#"{"type":"enqueue","argv":["pnpm","gate"],"cwd":"/p","session":null,
            "context":"terminal","max_wait_ms":null,"client_pid":1}"#,
    )
    .unwrap();
    let Request::Enqueue(req) = req else {
        panic!("not an enqueue: {req:?}");
    };
    assert_eq!(req.mode, EnqueueMode::Run);
    let reserve: Request = serde_json::from_str(
        r#"{"type":"enqueue","argv":[],"cwd":"/p","session":"s","context":"subagent",
            "max_wait_ms":480000,"client_pid":1,"mode":"reserve"}"#,
    )
    .unwrap();
    assert!(matches!(reserve, Request::Enqueue(r) if r.mode == EnqueueMode::Reserve));
}

#[test]
fn old_queue_entry_and_summary_json_still_parse() {
    let mut e = serde_json::to_value(entry(1)).unwrap();
    e.as_object_mut().unwrap().remove("stalled");
    let e: QueueEntry = serde_json::from_value(e).unwrap();
    assert_eq!(e.stalled, None);
    let mut s = serde_json::to_value(summary()).unwrap();
    s.as_object_mut().unwrap().remove("stalled_ms");
    let s: RunSummary = serde_json::from_value(s).unwrap();
    assert_eq!(s.stalled_ms, 0);
}
