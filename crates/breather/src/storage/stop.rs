//! Stop for `breather storage remove`: breatherd sends SIGTERM to the run's group and SIGKILL 10 s
//! later. The handler only flags it; the run then abandons its path, kills its tools and
//! writes the report with what it did, well inside that grace.

const SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

extern "C" fn on_signal(_: libc::c_int) {
    breather_storage::tools::cancel();
}

/// From here on the signals above set the flag `requested` reads.
pub fn install() {
    for sig in SIGNALS {
        // SAFETY: a zeroed sigaction is valid; the handler only stores an atomic.
        unsafe {
            let mut act: libc::sigaction = std::mem::zeroed();
            act.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
            act.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut act.sa_mask);
            libc::sigaction(sig, &act, std::ptr::null_mut());
        }
    }
}

pub fn requested() -> bool {
    breather_storage::tools::cancelled()
}
