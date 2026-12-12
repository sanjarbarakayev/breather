use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;

use crate::state::State;
use crate::store::Store;

/// Daemon state plus a condvar that wakes run streams whenever the queue or a mailbox changes.
pub struct Hub {
    pub state: Mutex<State>,
    pub changed: Condvar,
}

pub type Shared = Arc<Hub>;

impl Hub {
    pub fn new(state: State) -> Self {
        Self {
            state: Mutex::new(state),
            changed: Condvar::new(),
        }
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Runs admission against the newest sample and wakes the run streams if anything started.
pub fn admit_now(hub: &Hub, now_ms: i64) {
    let mut st = hub.lock();
    let m = st.memory_now();
    if !st.queue.admit(now_ms, &m).is_empty() {
        hub.changed.notify_all();
    }
}

/// Reloads learned costs; the store is read before the lock is taken.
pub fn refresh_costs(hub: &Hub, store: &Store) -> Result<()> {
    let rows = store.costs()?;
    let costs: HashMap<_, _> = rows
        .into_iter()
        .map(|row| ((row.kind.clone(), row.project.clone()), row))
        .collect();
    hub.lock().costs = costs;
    Ok(())
}
