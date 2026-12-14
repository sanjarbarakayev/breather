//! The inbox's own thread: Claude Desktop titles for rows, read off the hub lock.

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use breather_proto::inbox::{GithubStatus, PrRow};
use breather_storage::sessions::{DesktopMemo, desktop_titles};

use super::github::{self, GhError, Outcome, Schedule};
use crate::hub::now_ms;
use crate::server::Ctx;

/// Titles are refreshed every this many ticks (10 s at the real tick).
const TITLE_TICKS: u64 = 2;
const STOP_CHECK: Duration = Duration::from_secs(1);

/// Ticks every `ctx.inbox_tick` until breatherd stops. `github` is the list of `gh` paths PR rows will use.
pub fn run(ctx: Arc<Ctx>, desktop_root: PathBuf, github: Option<Vec<PathBuf>>) {
    let tick = ctx.inbox_tick;
    let memo = DesktopMemo::default();
    let mut prs = github.map(Prs::new);
    let start = Instant::now();
    let mut n: u64 = 0;
    while sleep_until(&ctx, start + tick.saturating_mul((n + 1) as u32)) {
        n += 1;
        if n % TITLE_TICKS == 1 {
            refresh_titles(&ctx, &desktop_root, &memo);
        }
        if let Some(p) = prs.as_mut() {
            p.poll(&ctx, now_ms());
        }
    }
}

/// The GitHub poll: due-time on the wall clock, so a sleeping Mac makes no calls and polls once on wake.
struct Prs {
    candidates: Vec<PathBuf>,
    schedule: Schedule,
    due_ms: i64,
    rows: Vec<PrRow>,
    failing_since: Option<i64>,
}

impl Prs {
    fn new(candidates: Vec<PathBuf>) -> Self {
        Prs {
            candidates,
            schedule: Schedule::default(),
            due_ms: 0,
            rows: Vec::new(),
            failing_since: None,
        }
    }

    /// `gh` runs here, off the hub lock; only `set_prs` takes it.
    fn poll(&mut self, ctx: &Ctx, now: i64) {
        if now < self.due_ms {
            return;
        }
        let result = match github::find_gh(&self.candidates) {
            Some(gh) => github::fetch_until(&gh, github::FETCH_TIMEOUT, &|| ctx.stopping()),
            None => Err(GhError::NotConnected),
        };
        if ctx.stopping() {
            return;
        }
        let now = now_ms();
        let (outcome, status) = match result {
            Ok(rows) => {
                self.rows = rows;
                self.failing_since = None;
                (Outcome::Success, GithubStatus::Ok { fetched_ms: now })
            }
            Err(GhError::NotConnected) => {
                self.rows = Vec::new();
                self.failing_since = None;
                (Outcome::NotConnected, GithubStatus::NotConnected)
            }
            Err(GhError::Failed(_)) => {
                let since_ms = *self.failing_since.get_or_insert(now);
                (Outcome::Failed, GithubStatus::Failing { since_ms })
            }
        };
        self.due_ms = self.schedule.next_after(now, outcome);
        ctx.hub.lock().inbox.set_prs(self.rows.clone(), status);
    }
}

/// Reads Desktop records only while some session is a row, and outside the hub lock.
pub fn refresh_titles(ctx: &Ctx, desktop_root: &std::path::Path, memo: &DesktopMemo) {
    if ctx.hub.lock().inbox.row_sessions().is_empty() {
        return;
    }
    let titles = desktop_titles(desktop_root, memo);
    if titles.is_empty() {
        return;
    }
    let mut st = ctx.hub.lock();
    let persist: Vec<_> = st
        .inbox
        .row_sessions()
        .into_iter()
        .filter_map(|id| {
            let title = titles.get(&id)?;
            st.inbox.set_desktop_title(&id, title)
        })
        .collect();
    ctx.inbox_writer.queue(persist);
}

/// False once breatherd is stopping.
fn sleep_until(ctx: &Ctx, due: Instant) -> bool {
    loop {
        if ctx.stopping() {
            return false;
        }
        let now = Instant::now();
        if now >= due {
            return true;
        }
        thread::sleep((due - now).min(STOP_CHECK));
    }
}
