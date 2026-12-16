//! Timing for `BREATHER_STORAGE_TRACE=1`: step and per-worktree durations on stderr,
//! then totals per label. Off by default; the report never depends on it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static TOTALS: Mutex<BTreeMap<String, (Duration, u32)>> = Mutex::new(BTreeMap::new());

pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("BREATHER_STORAGE_TRACE").is_some_and(|v| !v.is_empty() && v != "0")
    })
}

/// Runs `f`, adding its duration to `label`'s total and printing it.
pub(crate) fn time<T>(label: &str, f: impl FnOnce() -> T) -> T {
    if !enabled() {
        return f();
    }
    let start = Instant::now();
    let out = f();
    let took = start.elapsed();
    add(label, took);
    eprintln!("[trace] {label} {}", ms(took));
    out
}

/// Adds to `label`'s total without printing.
pub(crate) fn add(label: &str, took: Duration) {
    if !enabled() {
        return;
    }
    let mut totals = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
    let slot = totals.entry(label.to_owned()).or_default();
    slot.0 += took;
    slot.1 += 1;
}

/// The steps of one unit of work (a worktree), printed as one line.
pub(crate) struct Steps {
    prefix: &'static str,
    start: Instant,
    parts: Vec<(&'static str, Duration)>,
}

impl Steps {
    pub(crate) fn new(prefix: &'static str) -> Steps {
        Steps {
            prefix,
            start: Instant::now(),
            parts: Vec::new(),
        }
    }

    pub(crate) fn step<T>(&mut self, name: &'static str, f: impl FnOnce() -> T) -> T {
        if !enabled() {
            return f();
        }
        let start = Instant::now();
        let out = f();
        let took = start.elapsed();
        add(&format!("{}.{name}", self.prefix), took);
        self.parts.push((name, took));
        out
    }

    pub(crate) fn finish(self, what: &std::path::Path) {
        if !enabled() {
            return;
        }
        let total = self.start.elapsed();
        add(&format!("{}.total", self.prefix), total);
        let mut line = format!(
            "[trace] {} {} total={}",
            self.prefix,
            what.display(),
            ms(total)
        );
        for (name, took) in &self.parts {
            let _ = write!(line, " {name}={}", ms(*took));
        }
        eprintln!("{line}");
    }
}

/// Prints every label's total, largest first, and clears them.
pub fn summary() {
    if !enabled() {
        return;
    }
    let totals = std::mem::take(&mut *TOTALS.lock().unwrap_or_else(|e| e.into_inner()));
    let mut rows: Vec<_> = totals.into_iter().collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.1.0));
    eprintln!("[trace] totals (label, sum, calls):");
    for (label, (sum, calls)) in rows {
        eprintln!("[trace]   {label} {} x{calls}", ms(sum));
    }
}

fn ms(d: Duration) -> String {
    format!("{}ms", d.as_millis())
}
