//! The command `breather run` starts: its own process group, and in a terminal the foreground job,
//! with stops and resumes handled as a shell does.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;

use crate::signals;

/// The terminal on stdin, when `breather run` is its foreground job.
struct Terminal {
    breather_group: libc::pid_t,
}

impl Terminal {
    fn foreground() -> Option<Self> {
        // SAFETY: isatty, tcgetpgrp and getpgrp only read process and tty state.
        unsafe {
            let group = libc::getpgrp();
            (libc::isatty(0) == 1 && libc::tcgetpgrp(0) == group).then_some(Self {
                breather_group: group,
            })
        }
    }

    fn owner(&self) -> libc::pid_t {
        // SAFETY: reads the tty's foreground group.
        unsafe { libc::tcgetpgrp(0) }
    }

    /// SIGTTOU is ignored so a background caller can still set the group.
    fn give(&self, group: libc::pid_t) {
        // SAFETY: signal and tcsetpgrp have no memory effects; the old disposition is restored.
        unsafe {
            let old = libc::signal(libc::SIGTTOU, libc::SIG_IGN);
            libc::tcsetpgrp(0, group);
            libc::signal(libc::SIGTTOU, old);
        }
    }
}

pub struct Job {
    pid: libc::pid_t,
    terminal: Option<Terminal>,
}

pub enum Spawned {
    Running(Job),
    /// A signal arrived before the command started; it was not run.
    Signalled(i32),
}

impl Job {
    pub fn spawn(argv: &[String], job_id: Option<u64>) -> io::Result<Spawned> {
        if let Some(sig) = signals::take() {
            return Ok(Spawned::Signalled(sig));
        }
        let terminal = Terminal::foreground();
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]).process_group(0);
        if let Some(id) = job_id {
            cmd.env("BREATHER_JOB_ID", id.to_string());
        }
        if terminal.is_some() {
            // The child takes the terminal before exec, so it cannot read it while still in the
            // background; the parent does the same below for its own view.
            // SAFETY: only async-signal-safe calls between fork and exec.
            unsafe {
                cmd.pre_exec(|| {
                    libc::setpgid(0, 0);
                    let old = libc::signal(libc::SIGTTOU, libc::SIG_IGN);
                    libc::tcsetpgrp(0, libc::getpid());
                    libc::signal(libc::SIGTTOU, old);
                    Ok(())
                });
            }
        }
        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                if let Some(t) = &terminal {
                    t.give(t.breather_group);
                }
                return Err(e);
            }
        };
        let job = Job {
            pid: child.id() as libc::pid_t,
            terminal,
        };
        if let Some(t) = &job.terminal {
            t.give(job.pid);
        }
        signals::forward_to(job.pid);
        // A signal between the check above and forward_to was recorded, not forwarded.
        if let Some(sig) = signals::take() {
            job.signal(sig);
        }
        Ok(Spawned::Running(job))
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    fn signal(&self, sig: i32) {
        // SAFETY: killpg has no memory effects; the group is our unreaped child's.
        unsafe { libc::killpg(self.pid, sig) };
    }

    /// The exit code once the child has ended (128 + signal if a signal ended it).
    /// A child stopped from the terminal stops `breather run` too, and resumes with it.
    pub fn poll(&mut self) -> Option<i32> {
        let mut status = 0;
        // SAFETY: waits only for our own child; status is a valid out pointer.
        let rc = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG | libc::WUNTRACED) };
        if rc == 0 {
            return None;
        }
        if rc < 0 {
            return (io::Error::last_os_error().kind() != io::ErrorKind::Interrupted).then_some(1);
        }
        if libc::WIFEXITED(status) {
            return Some(libc::WEXITSTATUS(status));
        }
        if libc::WIFSIGNALED(status) {
            return Some(128 + libc::WTERMSIG(status));
        }
        if libc::WIFSTOPPED(status) {
            self.stopped();
        }
        None
    }

    fn stopped(&self) {
        let Some(t) = &self.terminal else {
            return;
        };
        if t.owner() == self.pid {
            t.give(t.breather_group);
        }
        // SAFETY: raise only signals this process; SIGTSTP stops it until the shell resumes it.
        unsafe { libc::raise(libc::SIGTSTP) };
        // Resumed: `fg` gave the terminal back to breather's group, `bg` did not.
        if t.owner() == t.breather_group {
            t.give(self.pid);
        }
        self.signal(libc::SIGCONT);
    }
}

impl Drop for Job {
    /// Every way out returns the terminal to breather's group and stops forwarding.
    fn drop(&mut self) {
        signals::forward_to(0);
        if let Some(t) = &self.terminal
            && t.owner() == self.pid
        {
            t.give(t.breather_group);
        }
    }
}

/// Start time of `pid` in ms, read the same way as the daemon reads it; `None` once it is gone.
#[cfg(target_os = "macos")]
pub fn started_ms(pid: i32) -> Option<i64> {
    use std::mem::size_of;
    const PROC_PIDTBSDINFO: i32 = 3;
    // SAFETY: proc_bsdinfo is plain-old-data, zero is valid.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is a live proc_bsdinfo and its size is passed.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size_of::<libc::proc_bsdinfo>() as i32,
        )
    };
    (n == size_of::<libc::proc_bsdinfo>() as i32)
        .then(|| info.pbi_start_tvsec as i64 * 1000 + info.pbi_start_tvusec as i64 / 1000)
}

#[cfg(not(target_os = "macos"))]
pub fn started_ms(_: i32) -> Option<i64> {
    None
}
