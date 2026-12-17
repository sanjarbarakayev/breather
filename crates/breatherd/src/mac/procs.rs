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
const PROC_PIDFDVNODEPATHINFO: i32 = 2;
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

#[derive(Default)]
struct Usage {
    footprint: u64,
    cpu_ns: u64,
    disk_written: u64,
}

/// One proc_pid_rusage call; `ri_*_time` are mach absolute ticks, converted to nanoseconds.
fn usage(pid: i32) -> Usage {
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
    if rc != 0 {
        return Usage::default();
    }
    Usage {
        footprint: ru.ri_phys_footprint,
        cpu_ns: mach_to_ns(ru.ri_user_time.saturating_add(ru.ri_system_time)),
        disk_written: ru.ri_diskio_byteswritten,
    }
}

#[repr(C)]
struct TimebaseInfo {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    // The libc crate deprecates its own binding in favour of mach2; one call is not worth a dependency.
    fn mach_timebase_info(info: *mut TimebaseInfo) -> i32;
}

fn mach_to_ns(ticks: u64) -> u64 {
    static TIMEBASE: OnceLock<(u32, u32)> = OnceLock::new();
    let (numer, denom) = *TIMEBASE.get_or_init(|| {
        let mut info = TimebaseInfo { numer: 0, denom: 0 };
        // SAFETY: the out-pointer is a live TimebaseInfo, matching mach_timebase_info_data_t.
        let rc = unsafe { mach_timebase_info(&mut info) };
        if rc == 0 && info.denom != 0 {
            (info.numer, info.denom)
        } else {
            (1, 1)
        }
    });
    (u128::from(ticks) * u128::from(numer) / u128::from(denom)).min(u128::from(u64::MAX)) as u64
}

#[repr(C)]
struct ProcFileInfo {
    fi_openflags: u32,
    fi_status: u32,
    fi_offset: i64,
    fi_type: i32,
    fi_guardflags: u32,
}

/// `struct vnode_fdinfowithpath` from <sys/proc_info.h>.
#[repr(C)]
struct VnodeFdInfoWithPath {
    pfi: ProcFileInfo,
    pvip: libc::vnode_info_path,
}

/// `(dev, ino, size)` of a regular file open on `fd`; None for pipes, ttys, sockets or a closed fd.
fn fd_file(pid: i32, fd: i32) -> Option<(u32, u64, u64)> {
    // SAFETY: plain-old-data, zero is valid.
    let mut info: VnodeFdInfoWithPath = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is a live VnodeFdInfoWithPath and its size is passed.
    let n = unsafe {
        libc::proc_pidfdinfo(
            pid,
            fd,
            PROC_PIDFDVNODEPATHINFO,
            (&mut info as *mut VnodeFdInfoWithPath).cast(),
            size_of::<VnodeFdInfoWithPath>() as i32,
        )
    };
    if n != size_of::<VnodeFdInfoWithPath>() as i32 {
        return None;
    }
    let st = &info.pvip.vip_vi.vi_stat;
    (u32::from(st.vst_mode) & libc::S_IFMT as u32 == libc::S_IFREG as u32).then_some((
        st.vst_dev,
        st.vst_ino,
        st.vst_size.max(0) as u64,
    ))
}

/// Combined size of the regular files behind stdout and stderr, counted once when they are the same file.
fn out_bytes(pid: i32) -> Option<u64> {
    let (out, err) = (fd_file(pid, 1), fd_file(pid, 2));
    match (out, err) {
        (Some(a), Some(b)) if a.0 == b.0 && a.1 == b.1 => Some(a.2),
        (Some(a), Some(b)) => Some(a.2.saturating_add(b.2)),
        (Some(a), None) | (None, Some(a)) => Some(a.2),
        (None, None) => None,
    }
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

/// Fills cwd, footprint, CPU, disk and output size for `pids`; the rest stay unknown.
pub fn with_details(procs: Vec<Proc>, pids: &HashSet<i32>) -> Vec<Proc> {
    procs
        .into_iter()
        .map(|p| {
            if pids.contains(&p.pid) {
                let usage = usage(p.pid);
                Proc {
                    cwd: cwd(p.pid),
                    footprint: usage.footprint,
                    cpu_ns: usage.cpu_ns,
                    disk_written: usage.disk_written,
                    out_bytes: out_bytes(p.pid),
                    ..p
                }
            } else {
                p
            }
        })
        .collect()
}

/// Bytes written to disk by the Docker Desktop VM, where container I/O ends up.
pub fn docker_vm_written(procs: &[Proc]) -> Option<u64> {
    procs
        .iter()
        .filter(|p| is_docker_vm(&p.name))
        .map(|p| usage(p.pid).disk_written)
        .max()
}

// Docker Desktop 4.x on this Mac runs the VM as the Virtualization.framework XPC service; `ps`
// shows com.apple.Virtualization.VirtualMachine, the kernel name is cut to 31 bytes.
fn is_docker_vm(name: &str) -> bool {
    name.starts_with("com.apple.Virtualization.Virtu") || name.starts_with("qemu-system")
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
    use breather_storage::spawn::SpawnLocked;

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
    fn docker_vm_is_matched_by_its_truncated_name() {
        assert!(is_docker_vm("com.apple.Virtualization.Virtua"));
        assert!(is_docker_vm("com.apple.Virtualization.VirtualMachine"));
        assert!(is_docker_vm("qemu-system-aarch64"));
        assert!(!is_docker_vm("com.docker.backend"));
        assert!(!is_docker_vm("docker"));
    }

    #[test]
    fn reads_cpu_and_stdout_size_of_a_child() {
        use std::process::{Command, Stdio};
        let path = std::env::temp_dir().join(format!("breatherd-out-{}.txt", std::process::id()));
        let file = std::fs::File::create(&path).unwrap();
        let mut child = Command::new("sh")
            .args(["-c", "echo hi; sleep 2"])
            .stdout(file)
            .stderr(Stdio::null())
            .locked_spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let pids = HashSet::from([child.id() as i32]);
        let procs = with_details(snapshot(0), &pids);
        let me = procs.iter().find(|p| p.pid == child.id() as i32).unwrap();
        let (out, cpu) = (me.out_bytes, me.cpu_ns);
        child.kill().unwrap();
        child.wait().unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(out, Some(3));
        assert!(cpu > 0);
    }

    #[test]
    fn truncated_buffer_yields_what_it_has() {
        let mut buf = 5i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/x\0\0\0\0\0\0echo\0a\0");
        assert_eq!(parse_procargs(&buf), ["echo", "a"]);
        assert!(parse_procargs(&[1, 0]).is_empty());
    }
}
