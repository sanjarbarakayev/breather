//! One `breather storage` run at a time, whoever started it (breatherd, a terminal, the app).

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// Paths this process holds. A POSIX record lock never conflicts within its own process.
static HELD: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

fn held() -> MutexGuard<'static, Option<HashSet<PathBuf>>> {
    HELD.lock().unwrap_or_else(|p| p.into_inner())
}

/// An exclusive `fcntl` record lock, held until drop or process exit. Not `flock`: a child
/// forked by any thread copies the descriptor and would hold a `flock` until its exec,
/// while a record lock belongs to this process only.
pub struct RunLock {
    file: Option<File>,
    path: PathBuf,
}

impl RunLock {
    /// `Ok(None)` when another process, or this one, holds it.
    pub fn take(path: &Path) -> io::Result<Option<RunLock>> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let path = fs::canonicalize(path.parent().unwrap_or(Path::new("/")))?
            .join(path.file_name().unwrap_or_default());
        let mut held = held();
        let set = held.get_or_insert_with(HashSet::new);
        if set.contains(&path) {
            return Ok(None);
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)?;
        // SAFETY: a zeroed flock is valid; the fields set below describe the whole file.
        let mut lk: libc::flock = unsafe { std::mem::zeroed() };
        lk.l_type = libc::F_WRLCK as libc::c_short;
        lk.l_whence = libc::SEEK_SET as libc::c_short;
        // SAFETY: fcntl on a descriptor `file` owns, with a valid flock struct.
        let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &lk) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(libc::EAGAIN | libc::EACCES) => Ok(None),
                _ => Err(err),
            };
        }
        set.insert(path.clone());
        Ok(Some(RunLock {
            file: Some(file),
            path,
        }))
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        // Close before forgetting the path: closing any descriptor of the file drops every
        // record lock this process has on it, a newer holder's included.
        let mut held = held();
        drop(self.file.take());
        if let Some(set) = held.as_mut() {
            set.remove(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RunLock;

    #[test]
    fn a_second_take_in_the_same_process_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("storage/run.lock");
        let held = RunLock::take(&path).unwrap();
        assert!(held.is_some());
        assert!(RunLock::take(&path).unwrap().is_none());
        drop(held);
        assert!(RunLock::take(&path).unwrap().is_some());
    }

    #[test]
    fn a_child_mid_spawn_never_keeps_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.lock");
        let held = RunLock::take(&path).unwrap().unwrap();
        // Any spawn from any thread forks first, copying every descriptor, this one too.
        // SAFETY: the child only sleeps and exits, both async-signal-safe.
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            unsafe {
                libc::sleep(5);
                libc::_exit(0);
            }
        }
        assert!(pid > 0);
        drop(held);
        let again = RunLock::take(&path).unwrap();
        // SAFETY: `pid` is our own child.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
            libc::waitpid(pid, std::ptr::null_mut(), 0);
        }
        assert!(again.is_some(), "the forked child still held the lock");
    }
}
