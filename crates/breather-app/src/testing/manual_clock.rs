use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::inbox::source::Ask;
use crate::machine::source::{Action, Clock};

/// How often a waiting `recv` looks at the action channel; real time, test-only.
const POLL: Duration = Duration::from_millis(2);

#[derive(Default)]
struct State {
    now_ms: i64,
    // Last time a caller read `now_ms`: a sleep counts from there, so an
    // `advance` between a read and the sleep is not lost.
    observed_ms: i64,
    closed: bool,
    /// Every wait a caller asked for, oldest first.
    waits: Vec<Duration>,
}

/// A clock that only moves when a test calls `advance`; `recv` waits until then or until an
/// action arrives.
#[derive(Default)]
pub struct ManualClock {
    state: Mutex<State>,
    moved: Condvar,
}

impl ManualClock {
    pub fn new(start_ms: i64) -> ManualClock {
        ManualClock {
            state: Mutex::new(State {
                now_ms: start_ms,
                observed_ms: start_ms,
                closed: false,
                waits: Vec::new(),
            }),
            moved: Condvar::new(),
        }
    }

    pub fn advance(&self, d: Duration) {
        let mut s = self.lock();
        s.now_ms += d.as_millis() as i64;
        self.moved.notify_all();
    }

    /// Wakes every sleeper for good; they return at once from now on.
    pub fn close(&self) {
        self.lock().closed = true;
        self.moved.notify_all();
    }

    pub fn waits(&self) -> Vec<Duration> {
        self.lock().waits.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        let mut s = self.lock();
        s.observed_ms = s.now_ms;
        s.now_ms
    }

    fn recv(&self, actions: &Receiver<Action>, d: Duration) -> Result<Action, RecvTimeoutError> {
        self.wait_on(actions, d)
    }

    fn recv_inbox(&self, asks: &Receiver<Ask>, d: Duration) -> Result<Ask, RecvTimeoutError> {
        self.wait_on(asks, d)
    }
}

impl ManualClock {
    fn wait_on<T>(&self, actions: &Receiver<T>, d: Duration) -> Result<T, RecvTimeoutError> {
        let mut s = self.lock();
        s.waits.push(d);
        let deadline = s.observed_ms + d.as_millis() as i64;
        loop {
            match actions.try_recv() {
                Ok(action) => return Ok(action),
                Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                Err(TryRecvError::Empty) => {}
            }
            if s.now_ms >= deadline || s.closed {
                return Err(RecvTimeoutError::Timeout);
            }
            s = self
                .moved
                .wait_timeout(s, POLL)
                .map(|(g, _)| g)
                .unwrap_or_else(|p| p.into_inner().0);
        }
    }
}
