//! Signals of `breather run`: the handler forwards the signal to the child's group, or records it
//! while there is none; both async-signal-safe.

use std::sync::atomic::{AtomicI32, Ordering};

pub const FORWARDED: [i32; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT];

static PENDING: AtomicI32 = AtomicI32::new(0);
static CHILD_GROUP: AtomicI32 = AtomicI32::new(0);

extern "C" fn on_signal(sig: libc::c_int) {
    let saved = errno();
    // Either forwarded or recorded, never both, so the child gets each signal once.
    let pgid = CHILD_GROUP.load(Ordering::SeqCst);
    if pgid > 0 {
        // SAFETY: killpg is async-signal-safe and has no memory effects.
        unsafe { libc::killpg(pgid, sig) };
    } else {
        PENDING.store(sig, Ordering::SeqCst);
    }
    set_errno(saved);
}

#[cfg(target_os = "macos")]
fn errno_ptr() -> *mut libc::c_int {
    // SAFETY: returns the calling thread's errno slot.
    unsafe { libc::__error() }
}

#[cfg(not(target_os = "macos"))]
fn errno_ptr() -> *mut libc::c_int {
    // SAFETY: returns the calling thread's errno slot.
    unsafe { libc::__errno_location() }
}

fn errno() -> libc::c_int {
    // SAFETY: the pointer is the thread's own errno.
    unsafe { *errno_ptr() }
}

fn set_errno(v: libc::c_int) {
    // SAFETY: the pointer is the thread's own errno.
    unsafe { *errno_ptr() = v }
}

/// Installs the handler for every forwarded signal; exec resets it in the child.
pub fn install() {
    for sig in FORWARDED {
        // SAFETY: a zeroed sigaction is valid; the handler only touches atomics and killpg.
        unsafe {
            let mut act: libc::sigaction = std::mem::zeroed();
            act.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
            act.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut act.sa_mask);
            libc::sigaction(sig, &act, std::ptr::null_mut());
        }
    }
}

/// The last signal recorded (not forwarded) since the previous call, if any.
pub fn take() -> Option<i32> {
    match PENDING.swap(0, Ordering::SeqCst) {
        0 => None,
        sig => Some(sig),
    }
}

/// From here on signals go to group `pgid` too; 0 stops forwarding.
pub fn forward_to(pgid: i32) {
    CHILD_GROUP.store(pgid, Ordering::SeqCst);
}
