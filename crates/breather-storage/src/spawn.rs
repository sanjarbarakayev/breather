//! macOS makes a pipe and marks it close-on-exec in two steps, so a spawn on another thread can
//! inherit it and keep it open for its whole life: the reader then waits on the wrong process.
//! Spawns that share a process with piped children go through this lock, tests included.

use std::io;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

static SPAWN: Mutex<()> = Mutex::new(());

/// Held around a hand-made pipe and the spawn that uses it.
pub fn lock() -> MutexGuard<'static, ()> {
    SPAWN.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn spawn(cmd: &mut Command) -> io::Result<Child> {
    let _guard = lock();
    cmd.spawn()
}

/// `Command`'s `spawn` and `output` behind the lock.
pub trait SpawnLocked {
    fn locked_spawn(&mut self) -> io::Result<Child>;
    /// Like `Command::output`, with no stdin.
    fn locked_output(&mut self) -> io::Result<Output>;
}

impl SpawnLocked for Command {
    fn locked_spawn(&mut self) -> io::Result<Child> {
        spawn(self)
    }

    fn locked_output(&mut self) -> io::Result<Output> {
        self.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        spawn(self)?.wait_with_output()
    }
}
