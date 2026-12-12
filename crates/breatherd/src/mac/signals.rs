use std::mem::size_of;

const PROC_PIDTBSDINFO: i32 = 3;

/// Start time of `pid` in ms, the same value the process scan reports; `None` once it is gone.
pub fn started_ms(pid: i32) -> Option<i64> {
    if pid <= 0 {
        return None;
    }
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

/// Signals the group led by `pgid` only while the leader is still the process started at `started_ms`.
pub fn signal_group(pgid: i32, leader_started_ms: i64, sig: i32) -> bool {
    if started_ms(pgid) != Some(leader_started_ms) {
        return false;
    }
    // SAFETY: killpg has no memory effects; the pid and start time were just checked.
    unsafe { libc::killpg(pgid, sig) == 0 }
}

/// Signals `pid` only while it is still the process started at `started`.
pub fn signal_pid(pid: i32, started: i64, sig: i32) -> bool {
    // SAFETY: kill has no memory effects; the pid and start time were just checked.
    started_ms(pid) == Some(started) && unsafe { libc::kill(pid, sig) == 0 }
}

/// Signals each pid whose start time still matches; returns how many were signalled.
pub fn signal_pids(pids: &[(i32, i64)], sig: i32) -> usize {
    pids.iter()
        .filter(|&&(pid, started)| signal_pid(pid, started, sig))
        .count()
}

/// SIGKILL to a group whose leader was verified when it got SIGTERM and that has had a live
/// member at every check since: XNU never reuses an id held by a live process group.
pub fn kill_verified_group(pgid: i32) -> bool {
    // SAFETY: killpg has no memory effects; the caller vouches for the group as above.
    pgid > 0 && unsafe { libc::killpg(pgid, libc::SIGKILL) == 0 }
}

/// True while any process is in group `pgid`.
pub fn group_alive(pgid: i32) -> bool {
    if pgid <= 0 {
        return false;
    }
    // SAFETY: signal 0 only checks that the group exists.
    let rc = unsafe { libc::killpg(pgid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}
