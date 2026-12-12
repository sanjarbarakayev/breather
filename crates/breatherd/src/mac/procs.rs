use std::collections::HashSet;
use std::ffi::CStr;
use std::mem::size_of;
use std::sync::OnceLock;

use crate::jobs::Proc;
use crate::proc_cache::{COMM_LEN, Entry, ProcCache, Resolved};

const CTL_KERN: i32 = 1;
const KERN_PROC: i32 = 14;
const KERN_PROC_ALL: i32 = 0;
const KERN_PROCARGS2: i32 = 49;
const PROC_PIDTBSDINFO: i32 = 3;
const PROC_PIDVNODEPATHINFO: i32 = 9;
const PROC_FLAG_CONTROLT: u32 = 0x2;
const RUSAGE_INFO_V4: i32 = 4;
const PROCARGS_BUF: usize = 1 << 20;
const PATH_BUF: usize = 4096;

// Hardcoded layout of the 648-byte arm64/x86_64 kinfo_proc.
const KINFO_SIZE: usize = 648;
const KINFO_START_SEC: usize = 0;
const KINFO_START_USEC: usize = 8;
const KINFO_PID: usize = 40;
const KINFO_COMM: usize = 243;
const KINFO_PPID: usize = 560;

/// Result of the first kinfo_proc self-check, kept for the process lifetime.
static LAYOUT_OK: OnceLock<bool> = OnceLock::new();

struct Listed {
    ppid: i32,
    name: String,
    started_ms: i64,
    comm: [u8; COMM_LEN],
    has_tty: bool,
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

fn rd<const N: usize>(buf: &[u8], at: usize) -> [u8; N] {
    let mut out = [0u8; N];
    out.copy_from_slice(&buf[at..at + N]);
    out
}

fn cstr_to_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn list_pids() -> Vec<i32> {
    // SAFETY: a null buffer asks for the pid count only.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return Vec::new();
    }
    // Headroom for processes spawned between the two calls.
    let mut pids = vec![0i32; n as usize + 64];
    // SAFETY: the buffer holds `pids.len()` ints and the size passed is in bytes.
    let got = unsafe {
        libc::proc_listallpids(
            pids.as_mut_ptr().cast(),
            (pids.len() * size_of::<i32>()) as i32,
        )
    };
    pids.truncate(got.max(0) as usize);
    pids.retain(|&p| p > 0);
    pids
}

fn kinfo_sysctl(buf: &mut [u8]) -> Result<usize, i32> {
    let mut mib = [CTL_KERN, KERN_PROC, KERN_PROC_ALL];
    let mut len = buf.len();
    let ptr = if buf.is_empty() {
        std::ptr::null_mut()
    } else {
        buf.as_mut_ptr().cast()
    };
    // SAFETY: `ptr` is null (size query) or `buf`, which is `len` bytes long.
    let rc = unsafe { libc::sysctl(mib.as_mut_ptr(), 3, ptr, &mut len, std::ptr::null_mut(), 0) };
    if rc == 0 { Ok(len) } else { Err(errno()) }
}

/// Every process with ppid, comm and start time, readable by any user. `buf` is kept
/// across scans and grown only when the table outgrows it.
fn read_kinfo(buf: &mut Vec<u8>) -> Option<Vec<Entry>> {
    if LAYOUT_OK.get() == Some(&false) {
        return None;
    }
    let mut result = if buf.is_empty() {
        Err(libc::ENOMEM)
    } else {
        kinfo_sysctl(buf)
    };
    if result == Err(libc::ENOMEM) {
        let need = kinfo_sysctl(&mut []).ok().filter(|&n| n > 0)?;
        // Headroom for processes spawned before the second call.
        buf.resize(need + need / 8 + KINFO_SIZE * 8, 0);
        result = kinfo_sysctl(buf);
    }
    let len = result.ok()?;
    if !len.is_multiple_of(KINFO_SIZE) {
        return None;
    }
    let entries = parse_kinfo(&buf[..len]);
    let ok = *LAYOUT_OK.get_or_init(|| {
        let ok = kinfo_layout_ok(&entries);
        if !ok {
            eprintln!(
                "breatherd: kinfo_proc layout self-check failed; reading processes one by one"
            );
        }
        ok
    });
    ok.then_some(entries)
}

/// Our own entry must decode to our own pid and ppid, else the offsets are wrong.
fn kinfo_layout_ok(entries: &[Entry]) -> bool {
    // SAFETY: getpid and getppid have no preconditions.
    let (pid, ppid) = unsafe { (libc::getpid(), libc::getppid()) };
    entries.iter().any(|e| e.pid == pid && e.ppid == ppid)
}

fn parse_kinfo(buf: &[u8]) -> Vec<Entry> {
    buf.as_chunks::<KINFO_SIZE>()
        .0
        .iter()
        .map(|rec| {
            let sec = i64::from_ne_bytes(rd(rec, KINFO_START_SEC));
            let usec = i32::from_ne_bytes(rd(rec, KINFO_START_USEC));
            Entry {
                pid: i32::from_ne_bytes(rd(rec, KINFO_PID)),
                ppid: i32::from_ne_bytes(rd(rec, KINFO_PPID)),
                started_ms: sec * 1000 + i64::from(usec) / 1000,
                comm: rd(rec, KINFO_COMM),
            }
        })
        .filter(|e| e.pid > 0)
        .collect()
}

fn pid_path_name(pid: i32) -> Option<String> {
    let mut buf = vec![0u8; PATH_BUF];
    // SAFETY: `buf` is PATH_BUF bytes long.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), PATH_BUF as u32) };
    if n <= 0 {
        return None;
    }
    let path = cstr_to_string(&buf[..n as usize]);
    path.rsplit('/')
        .next()
        .map(str::to_owned)
        .filter(|s| !s.is_empty())
}

enum Bsd {
    Info(Listed),
    Gone,
    Denied,
}

fn bsd_info(pid: i32) -> Bsd {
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
    if n != size_of::<libc::proc_bsdinfo>() as i32 {
        return if errno() == libc::ESRCH {
            Bsd::Gone
        } else {
            Bsd::Denied
        };
    }
    let raw_name = if info.pbi_name[0] != 0 {
        &info.pbi_name[..]
    } else {
        &info.pbi_comm[..]
    };
    let bytes: Vec<u8> = raw_name.iter().map(|&c| c as u8).collect();
    Bsd::Info(Listed {
        ppid: info.pbi_ppid as i32,
        name: cstr_to_string(&bytes),
        comm: info.pbi_comm.map(|c| c as u8),
        started_ms: info.pbi_start_tvsec as i64 * 1000 + info.pbi_start_tvusec as i64 / 1000,
        has_tty: info.pbi_flags & PROC_FLAG_CONTROLT != 0,
    })
}

fn cwd(pid: i32) -> Option<String> {
    // SAFETY: proc_vnodepathinfo is plain-old-data, zero is valid.
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is a live proc_vnodepathinfo and its size is passed.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            PROC_PIDVNODEPATHINFO,
            0,
            (&mut info as *mut libc::proc_vnodepathinfo).cast(),
            size_of::<libc::proc_vnodepathinfo>() as i32,
        )
    };
    if n != size_of::<libc::proc_vnodepathinfo>() as i32 {
        return None;
    }
    let bytes: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .iter()
        .flatten()
        .map(|&c| c as u8)
        .collect();
    let s = CStr::from_bytes_until_nul(&bytes)
        .ok()?
        .to_string_lossy()
        .into_owned();
    (!s.is_empty()).then_some(s)
}

fn footprint(pid: i32) -> u64 {
    // SAFETY: rusage_info_v4 is plain-old-data, zero is valid.
    let mut ru: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    // SAFETY: the out-pointer is a live rusage_info_v4, matching flavor V4.
    let rc = unsafe {
        libc::proc_pid_rusage(
            pid,
            RUSAGE_INFO_V4,
            (&mut ru as *mut libc::rusage_info_v4).cast(),
        )
    };
    if rc == 0 { ru.ri_phys_footprint } else { 0 }
}

/// argv only; the environment that follows in the buffer is never read.
fn argv(pid: i32, buf: &mut [u8]) -> Vec<String> {
    let mut mib = [CTL_KERN, KERN_PROCARGS2, pid];
    let mut len = buf.len();
    // SAFETY: `buf` is `len` bytes long.
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || len < size_of::<i32>() {
        return Vec::new();
    }
    parse_procargs(&buf[..len])
}

fn parse_procargs(buf: &[u8]) -> Vec<String> {
    let Some(head) = buf.get(..4) else {
        return Vec::new();
    };
    let argc = i32::from_ne_bytes([head[0], head[1], head[2], head[3]]).max(0) as usize;
    let body = &buf[4..];
    let Some(path_len) = body.iter().position(|&b| b == 0) else {
        return Vec::new();
    };
    // The kernel pads exec path + NUL to 8 bytes; an empty argv[0] must not be mistaken for padding.
    let start = (path_len + 1).next_multiple_of(8);
    let Some(mut rest) = body.get(start..) else {
        return Vec::new();
    };
    if body[path_len..start].iter().any(|&b| b != 0) {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(argc);
    for _ in 0..argc {
        let Some(end) = rest.iter().position(|&b| b == 0) else {
            break;
        };
        out.push(String::from_utf8_lossy(&rest[..end]).into_owned());
        rest = &rest[end + 1..];
    }
    out
}

/// Slow path for when the kinfo_proc layout check fails: own processes only.
fn bsd_entries() -> Vec<Entry> {
    list_pids()
        .into_iter()
        .filter_map(|pid| match bsd_info(pid) {
            Bsd::Info(l) => Some(Entry {
                pid,
                ppid: l.ppid,
                started_ms: l.started_ms,
                comm: l.comm,
            }),
            Bsd::Gone | Bsd::Denied => None,
        })
        .collect()
}

/// Name and argv of a process the cache has not seen. Other users' processes get a
/// name only; an own process whose argv cannot be read yet is tried again next scan.
fn resolve(entry: &Entry, args_buf: &mut [u8]) -> Resolved {
    match bsd_info(entry.pid) {
        Bsd::Gone => Resolved::Gone,
        Bsd::Info(l) => {
            let argv = argv(entry.pid, args_buf);
            let cache = !argv.is_empty();
            Resolved::Found {
                name: l.name,
                argv,
                has_tty: l.has_tty,
                cache,
            }
        }
        Bsd::Denied => Resolved::Found {
            name: pid_path_name(entry.pid).unwrap_or_else(|| cstr_to_string(&entry.comm)),
            argv: Vec::new(),
            has_tty: false,
            cache: true,
        },
    }
}

/// Lists processes every scan while reading each one's name and argv only once.
pub struct ProcReader {
    cache: ProcCache,
    kinfo_buf: Vec<u8>,
    args_buf: Vec<u8>,
}

impl Default for ProcReader {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcReader {
    pub fn new() -> Self {
        Self {
            cache: ProcCache::new(),
            kinfo_buf: Vec::new(),
            args_buf: vec![0u8; PROCARGS_BUF],
        }
    }

    /// Every process visible to the kernel, without cwd and footprint (see `with_details`).
    /// Pids that exit mid-pass are dropped.
    pub fn list(&mut self) -> Vec<Proc> {
        let entries = read_kinfo(&mut self.kinfo_buf).unwrap_or_else(bsd_entries);
        let args_buf = &mut self.args_buf;
        self.cache.refresh(entries, |e| resolve(e, args_buf))
    }
}

/// Fills cwd and footprint for `pids`; the rest stay unknown.
pub fn with_details(procs: Vec<Proc>, pids: &HashSet<i32>) -> Vec<Proc> {
    procs
        .into_iter()
        .map(|p| {
            if pids.contains(&p.pid) {
                Proc {
                    cwd: cwd(p.pid),
                    footprint: footprint(p.pid),
                    ..p
                }
            } else {
                p
            }
        })
        .collect()
}

/// `(pid, ppid, started_ms)` of every process, without names or details: enough to walk a tree.
pub fn tree() -> Vec<(i32, i32, i64)> {
    read_kinfo(&mut Vec::new())
        .unwrap_or_else(bsd_entries)
        .into_iter()
        .map(|e| (e.pid, e.ppid, e.started_ms))
        .collect()
}

/// One full pass with every detail, for callers that scan once.
pub fn snapshot(_now_ms: i64) -> Vec<Proc> {
    let procs = ProcReader::new().list();
    let all = procs.iter().map(|p| p.pid).collect();
    with_details(procs, &all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_argv_and_ignores_environment() {
        let mut buf = 3i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/bin/echo\0\0\0\0\0\0\0");
        buf.extend_from_slice(b"echo\0a\0b c\0SECRET=1\0");
        assert_eq!(parse_procargs(&buf), ["echo", "a", "b c"]);
    }

    #[test]
    fn empty_argv0_does_not_leak_environment() {
        let mut buf = 2i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/bin/echo\0\0\0\0\0\0\0");
        buf.extend_from_slice(b"\0hi\0SECRET=1\0");
        let args = parse_procargs(&buf);
        assert_eq!(args, ["", "hi"]);
        assert!(!args.iter().any(|a| a.contains("SECRET")));
    }

    #[test]
    fn truncated_buffer_yields_what_it_has() {
        let mut buf = 5i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/x\0\0\0\0\0\0echo\0a\0");
        assert_eq!(parse_procargs(&buf), ["echo", "a"]);
        assert!(parse_procargs(&[1, 0]).is_empty());
    }
}
