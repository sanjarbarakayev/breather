//! Screenshot harness: the real shell against a fake breatherd with a realistic hour of data.
//! Driven by `shots.sh` through gpui-kit's driver (debug builds only).
//!
//! `BREATHER_SHOTS_DATA=hour` (default): 60 minutes of 1 Hz samples with one 3-minute gap.
//! `BREATHER_SHOTS_DATA=3min`: only the last 3 minutes, as right after an breatherd restart.
//! `BREATHER_SHOTS_DATA=stalled`: the hour, plus a running job that went quiet 12 minutes ago.
//! `BREATHER_SHOTS_DATA=disk-run`: the hour, with a storage clean 80 s in on the Disk page.
//! `BREATHER_SHOTS_DATA=disk-result`: the hour, with a clean that finished two minutes ago.
//! `BREATHER_SHOTS_DATA=disk-approval`: the hour, with build folders waiting for approval.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::*;
#[path = "shots_data/disk.rs"]
mod disk_data;

use std::sync::Arc;

use breather_app::{
    disk::{model::Space, module::DiskModule},
    machine::{module::MachineModule, source::RealClock},
    shell::Shell,
    testing::fake_breatherd::FakeBreatherd,
};
use breather_proto::{
    CostRow, FinishedRun, Job, Origin, Pressure, QueueEntry, QueueView, Request, Response,
    RunContext, RunSummary, Sample, Stall, Zone, ZoneReason,
};

const GIB: f64 = 1_073_741_824.0;
const TOTAL: u64 = 16 << 30;
const MIN: i64 = 60_000;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Deterministic noise in -1..1 for a whole second.
fn noise(sec: i64, salt: u64) -> f64 {
    let mut x = (sec as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ salt;
    x ^= x >> 33;
    x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    x ^= x >> 33;
    (x % 2_000) as f64 / 1_000.0 - 1.0
}

/// 0..1 while a build runs: one every 4 minutes, 43 s long, with a ramp.
fn build(sec: i64) -> f64 {
    let at = sec.rem_euclid(240);
    if at >= 43 {
        return 0.0;
    }
    let t = at as f64 / 43.0;
    (t * 3.0).min(1.0) * (1.0 - (t - 0.85).max(0.0) * 6.0).max(0.0)
}

/// Swap-ins a second: about 9 at rest, and one burst over the red line in the last 75 s,
/// so the chart shows it settled and the zone line is red at shot time.
fn swapins(ts_ms: i64, start_ms: i64) -> f32 {
    let sec = ts_ms / 1_000;
    let burst = ts_ms - start_ms >= 60 * MIN - 75_000;
    let base = if burst { 880.0 } else { 9.0 };
    (base * (1.0 + 0.2 * noise(sec, 6))) as f32
}

/// The zone as breatherd's zone.rs decides it, the deciding reason first.
fn zone_reasons(available: u64, swapin_rate: f32) -> Vec<ZoneReason> {
    let swapins = (swapin_rate >= 640.0).then_some(ZoneReason::Swapins);
    let memory = if available < (3 * GIB as u64) / 2 {
        Some(ZoneReason::AvailableRed)
    } else if available < 3 * GIB as u64 {
        Some(ZoneReason::AvailableYellow)
    } else {
        None
    };
    swapins.into_iter().chain(memory).collect()
}

fn sample(ts_ms: i64, start_ms: i64) -> Sample {
    let sec = ts_ms / 1_000;
    let age = (ts_ms - start_ms) as f64 / 3_600_000.0;
    let b = build(sec);
    let used_gib = 9.2 + 1.6 * age + 2.6 * b + 0.12 * noise(sec, 1);
    let used = (used_gib * GIB) as u64;
    let available = TOTAL.saturating_sub(used);
    let swapin_rate = swapins(ts_ms, start_ms);
    let zone_reasons = zone_reasons(available, swapin_rate);
    let zone = match zone_reasons.first() {
        Some(ZoneReason::AvailableYellow) => Zone::Yellow,
        Some(_) => Zone::Red,
        None => Zone::Green,
    };
    let wave = ((sec as f64) / 300.0).sin();
    Sample {
        ts_ms,
        mem_total: TOTAL,
        mem_used: used,
        mem_available: available,
        mem_compressed: (1.4 * GIB) as u64,
        swap_used: ((0.6 + 0.9 * age + 0.05 * noise(sec, 2)) * GIB) as u64,
        // The kernel's level on its own clock: warn only at a build's peak, whatever the zone.
        pressure: if b > 0.8 {
            Pressure::Warn
        } else {
            Pressure::Normal
        },
        cpu_p: (14.0 + 70.0 * b + 6.0 * noise(sec, 3) + 4.0 * wave).clamp(0.0, 100.0) as f32,
        cpu_e: (32.0 + 14.0 * wave + 8.0 * noise(sec, 4) + 10.0 * b).clamp(0.0, 100.0) as f32,
        load1: (2.4 + 6.5 * b + 0.6 * wave + 0.3 * noise(sec, 5)).max(0.0) as f32,
        disk_free: 212_400_000_000,
        swapin_rate: Some(swapin_rate),
        decompression_rate: None,
        swapin_avg: None,
        zone_reasons,
        zone,
    }
}

struct Data {
    start_ms: i64,
    first_ms: i64,
    gap: Option<(i64, i64)>,
    /// Adds a running queue job that went quiet 12 minutes ago.
    stalled: bool,
    /// A storage clean in flight on the Disk page.
    disk_run: bool,
    /// A storage clean finished two minutes ago.
    disk_result: bool,
    /// The automatic cleanup asks to delete Rust build folders.
    disk_approval: bool,
}

impl Data {
    fn samples(&self, since_ms: i64, now: i64) -> Vec<Sample> {
        let from = since_ms.max(self.first_ms) / 1_000;
        (from..=now / 1_000)
            .map(|s| s * 1_000)
            .filter(|ts| !self.gap.is_some_and(|(a, b)| *ts >= a && *ts < b))
            .map(|ts| sample(ts, self.start_ms))
            .collect()
    }
}

fn entry(id: u64, kind: &str, started: Option<i64>, now: i64, position: Option<u32>) -> QueueEntry {
    QueueEntry {
        id,
        kind: kind.to_string(),
        project: Some("breather".to_string()),
        command: format!("cargo {kind} --workspace"),
        session: Some("claude-7f3a".to_string()),
        context: RunContext::Interactive,
        enqueued_ms: now - 95_000,
        started_ms: started,
        cost: 3 << 30,
        footprint: if started.is_some() { 2_684_354_560 } else { 0 },
        peak: 0,
        position,
        eta_ms: position.map(|p| u64::from(p) * 45_000),
        admitted: None,
        stalled: None,
    }
}

fn job(pid: i32, kind: &str, queue_id: Option<u64>, now: i64, flagged: bool) -> Job {
    Job {
        pid,
        kind: kind.to_string(),
        project: Some("breather".to_string()),
        cwd: "/Users/dev/breather/native".to_string(),
        argv: vec!["cargo".into(), kind.into(), "--workspace".into()],
        origin: if queue_id.is_some() {
            Origin::Claude
        } else {
            Origin::Terminal
        },
        started_ms: now - 38_000,
        footprint: 2_684_354_560,
        peak: 3_100_000_000,
        queue_id,
        session: None,
        frozen: false,
        flagged,
    }
}

fn finished(kind: &str, ended_ms: i64, ran_ms: i64, exit: Option<i32>) -> FinishedRun {
    FinishedRun {
        kind: kind.to_string(),
        project: Some("breather".to_string()),
        origin: Origin::Claude,
        argv: vec!["cargo".into(), kind.into()],
        cwd: "/Users/dev/breather/native".to_string(),
        started_ms: ended_ms - ran_ms,
        ended_ms,
        peak: 2_900_000_000,
        session: None,
        queued: exit.map(|code| RunSummary {
            id: 40,
            session: None,
            waited_ms: 12_000,
            ran_ms: ran_ms as u64,
            peak: 2_900_000_000,
            exit_code: Some(code),
            stopped: false,
            started_by_timeout: false,
            hint: None,
            stalled_ms: 0,
        }),
    }
}

fn recent(now: i64) -> Vec<FinishedRun> {
    let mut runs: Vec<FinishedRun> = (0..16)
        .map(|i| finished("cargo-build", now - 180_000 - i * 240_000, 43_000, Some(0)))
        .collect();
    runs.insert(2, finished("vitest", now - 600_000, 21_000, Some(1)));
    runs.insert(5, finished("tsc", now - 1_300_000, 9_000, None));
    runs
}

fn answer(req: &Request, data: &Data) -> Option<Response> {
    let now = now_ms();
    Some(match req {
        Request::Status => Response::Status {
            sample: Some(sample(now, data.start_ms)),
            jobs: vec![
                job(4242, "cargo-build", Some(1), now, false),
                job(5150, "next-dev", None, now, true),
                Job {
                    frozen: true,
                    ..job(5151, "tsc", None, now, false)
                },
            ],
            queue: QueueView {
                running: {
                    let ran = 38_000;
                    let mut running = vec![entry(1, "cargo-build", Some(now - ran), now, None)];
                    if data.stalled {
                        let mut e = entry(4, "docker-pull", Some(now - 15 * MIN), now, None);
                        e.stalled = Some(Stall {
                            since_ms: now - 12 * MIN,
                            reason: "docker pull node:24".to_string(),
                        });
                        running.push(e);
                    }
                    running
                },
                waiting: vec![
                    entry(2, "vitest", None, now, Some(1)),
                    entry(3, "playwright", None, now, Some(2)),
                ],
            },
        },
        Request::Samples { since_ms } => Response::Samples(data.samples(*since_ms, now)),
        Request::Jobs => Response::Jobs {
            running: Vec::new(),
            recent: recent(now),
        },
        Request::Costs => Response::Costs(vec![CostRow {
            kind: "cargo-build".to_string(),
            project: Some("breather".to_string()),
            runs: 16,
            p90_peak: 3_200_000_000,
            p50_ms: 43_000,
        }]),
        Request::Freeze { .. } => Response::Freeze {
            enabled: false,
            frozen: Vec::new(),
        },
        Request::Runs { .. } => Response::Runs(recent(now).into_iter().skip(3).take(6).collect()),
        Request::StorageReport => Response::StorageReport(
            disk_data::log(now)
                .into_iter()
                .find(|r| r.kind != breather_proto::storage::RunKind::Act),
        ),
        // The approved Disk prototype shows the schedule line.
        Request::StorageAuto { .. } => Response::StorageAuto { enabled: true },
        // ... and the reviewed state's "Clean now" button.
        Request::StorageReviewed { .. } => Response::StorageReviewed {
            reviewed: true,
            approved: vec![],
            pending: data.disk_approval.then(|| disk_data::pending(now)),
        },
        Request::StorageLog { .. } => Response::StorageLog(
            data.disk_result
                .then(|| disk_data::just_cleaned(now))
                .iter()
                .chain(disk_data::log(now).iter())
                .map(breather_proto::storage::ReportSummary::of)
                .collect(),
        ),
        Request::StorageNow => Response::StorageNow(data.disk_run.then(|| disk_data::running(now))),
        _ => Response::Done(String::new()),
    })
}

fn main() {
    let now = now_ms();
    let data = match std::env::var("BREATHER_SHOTS_DATA").as_deref() {
        Ok("3min") => Data {
            start_ms: now - 60 * MIN,
            first_ms: now - 3 * MIN,
            gap: None,
            stalled: false,
            disk_run: false,
            disk_result: false,
            disk_approval: false,
        },
        Ok("stalled") => Data {
            start_ms: now - 60 * MIN,
            first_ms: now - 60 * MIN,
            gap: None,
            stalled: true,
            disk_run: false,
            disk_result: false,
            disk_approval: false,
        },
        mode => Data {
            start_ms: now - 60 * MIN,
            first_ms: now - 60 * MIN,
            gap: Some((now - 41 * MIN, now - 38 * MIN)),
            stalled: false,
            disk_run: mode == Ok("disk-run"),
            disk_result: mode == Ok("disk-result"),
            disk_approval: mode == Ok("disk-approval"),
        },
    };
    let fake = FakeBreatherd::start();
    fake.answer(move |req| answer(req, &data));
    let sock = fake.path().to_path_buf();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            breather_app::theme::active::init(cx);
            breather_app::settings::init(cx);
            breather_app::shell::init(cx);
            let machine = MachineModule::start(sock.clone(), cx);
            let space = Box::new(|| {
                Some(Space {
                    free: 46_000_000_000,
                    total: 460_000_000_000,
                })
            });
            // The driver keeps the app in the background, where other windows can cover it
            // and the shell then never reports it shown; the shots need the page regardless.
            let disk = DiskModule::start_with(sock, Arc::new(RealClock), space, cx);
            breather_app::module::Module::shown(&disk, true, cx);
            let modules = breather_app::registry::modules(machine, disk);
            let options = WindowOptions {
                titlebar: Some(breather_app::shell::titlebar("Breather shots")),
                window_background: WindowBackgroundAppearance::Blurred,
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Shell::new(modules)))
                .detach_and_log_err(cx);
        });
    drop(fake);
}
