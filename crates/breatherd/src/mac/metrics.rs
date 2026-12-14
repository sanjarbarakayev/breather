use std::ffi::CString;
use std::mem::size_of;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use breather_proto::{Pressure, Sample};

use crate::zone::{Rates, reasons, zone_of};

const HOST_VM_INFO64: i32 = 4;
const PROCESSOR_CPU_LOAD_INFO: i32 = 2;
const CPU_STATE_MAX: usize = 4;
const DISK_EVERY: Duration = Duration::from_secs(60);

// Own mirror of the C header order: libc's vm_statistics64 differs in layout and fields.
#[repr(C)]
#[derive(Default)]
struct VmStatistics64 {
    free_count: u32,
    active_count: u32,
    inactive_count: u32,
    wire_count: u32,
    zero_fill_count: u64,
    reactivations: u64,
    pageins: u64,
    pageouts: u64,
    faults: u64,
    cow_faults: u64,
    lookups: u64,
    hits: u64,
    purges: u64,
    purgeable_count: u32,
    speculative_count: u32,
    decompressions: u64,
    compressions: u64,
    swapins: u64,
    swapouts: u64,
    compressor_page_count: u32,
    throttled_count: u32,
    external_page_count: u32,
    internal_page_count: u32,
    total_uncompressed_pages_in_compressor: u64,
}

unsafe extern "C" {
    static mach_task_self_: u32;
    fn mach_host_self() -> u32;
    fn host_statistics64(host: u32, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
    fn host_processor_info(
        host: u32,
        flavor: i32,
        cpu_count: *mut u32,
        info: *mut *mut i32,
        info_count: *mut u32,
    ) -> i32;
    fn vm_deallocate(task: u32, address: usize, size: usize) -> i32;
}

/// Per-CPU cumulative ticks (user, system, idle, nice) from the previous sample.
pub struct CpuTicks {
    cpus: Vec<[u32; CPU_STATE_MAX]>,
}

fn host() -> u32 {
    static HOST: OnceLock<u32> = OnceLock::new();
    // SAFETY: mach_host_self has no preconditions; cached so the send right is taken once.
    *HOST.get_or_init(|| unsafe { mach_host_self() })
}

fn sysctl_by_name<T: Default>(name: &str) -> Option<T> {
    let name = CString::new(name).ok()?;
    let mut value = T::default();
    let mut len = size_of::<T>();
    // SAFETY: `value` is a live T and `len` is its exact size.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            (&mut value as *mut T).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (rc == 0 && len == size_of::<T>()).then_some(value)
}

fn pressure() -> Pressure {
    match sysctl_by_name::<u32>("kern.memorystatus_vm_pressure_level") {
        Some(2) => Pressure::Warn,
        Some(4) => Pressure::Critical,
        _ => Pressure::Normal,
    }
}

fn vm_stats() -> Result<VmStatistics64> {
    let mut stats = VmStatistics64::default();
    let mut count = (size_of::<VmStatistics64>() / 4) as u32;
    // SAFETY: `stats` is a repr(C) mirror of vm_statistics64 and `count` is its size in words.
    let rc = unsafe {
        host_statistics64(
            host(),
            HOST_VM_INFO64,
            (&mut stats as *mut VmStatistics64).cast(),
            &mut count,
        )
    };
    if rc != 0 {
        bail!("host_statistics64 failed: {rc}");
    }
    Ok(stats)
}

fn swap_used() -> u64 {
    sysctl_by_name::<libc::xsw_usage>("vm.swapusage").map_or(0, |s| s.xsu_used)
}

fn read_cpu_ticks() -> Result<Vec<[u32; CPU_STATE_MAX]>> {
    let mut cpu_count = 0u32;
    let mut info: *mut i32 = std::ptr::null_mut();
    let mut info_count = 0u32;
    // SAFETY: all out-pointers are live locals; Mach allocates `info`.
    let rc = unsafe {
        host_processor_info(
            host(),
            PROCESSOR_CPU_LOAD_INFO,
            &mut cpu_count,
            &mut info,
            &mut info_count,
        )
    };
    if rc != 0 || info.is_null() {
        bail!("host_processor_info failed: {rc}");
    }
    // SAFETY: Mach returned `info_count` i32 values at `info`.
    let raw = unsafe { std::slice::from_raw_parts(info, info_count as usize) };
    let cpus = raw
        .as_chunks::<CPU_STATE_MAX>()
        .0
        .iter()
        .map(|c| [c[0] as u32, c[1] as u32, c[2] as u32, c[3] as u32])
        .collect();
    // SAFETY: frees the Mach-allocated array exactly once, after the copy above.
    unsafe {
        vm_deallocate(
            mach_task_self_,
            info as usize,
            info_count as usize * size_of::<i32>(),
        );
    }
    Ok(cpus)
}

/// Busy percent over `range` of CPU indexes between two tick snapshots.
fn busy_percent(prev: &[[u32; 4]], cur: &[[u32; 4]], range: std::ops::Range<usize>) -> f32 {
    let (mut busy, mut total) = (0u64, 0u64);
    for i in range {
        let (Some(p), Some(c)) = (prev.get(i), cur.get(i)) else {
            continue;
        };
        let d = |k: usize| u64::from(c[k].wrapping_sub(p[k]));
        // States are user, system, idle, nice.
        busy += d(0) + d(1) + d(3);
        total += d(0) + d(1) + d(2) + d(3);
    }
    if total == 0 {
        0.0
    } else {
        (busy as f64 / total as f64 * 100.0) as f32
    }
}

/// The value in `slot` while it is younger than `ttl`, else a fresh `read`.
fn cached_for<T: Copy>(
    slot: &Mutex<Option<(Instant, T)>>,
    now: Instant,
    ttl: Duration,
    read: impl FnOnce() -> T,
) -> T {
    let mut slot = slot.lock().unwrap_or_else(|p| p.into_inner());
    match *slot {
        Some((at, value)) if now.saturating_duration_since(at) < ttl => value,
        _ => {
            let value = read();
            *slot = Some((now, value));
            value
        }
    }
}

fn disk_free() -> u64 {
    static DISK: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    cached_for(&DISK, Instant::now(), DISK_EVERY, read_disk_free)
}

fn read_disk_free() -> u64 {
    let path = c"/System/Volumes/Data";
    // SAFETY: statfs is plain-old-data, zero is a valid initial value.
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is NUL-terminated and `st` is a live statfs.
    let rc = unsafe { libc::statfs(path.as_ptr(), &mut st) };
    if rc != 0 {
        return 0;
    }
    st.f_bavail as u64 * u64::from(st.f_bsize)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Milliseconds since the first call; `Instant` on macOS does not advance during sleep.
fn uptime_ms() -> i64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_millis() as i64
}

/// Values fixed for the life of the boot, read once.
struct Constants {
    mem_total: u64,
    page: u64,
    e_count: usize,
    p_count: usize,
}

fn read_constants() -> Constants {
    // SAFETY: sysconf has no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
    // E cores take the lowest indexes, P cores follow.
    let e = sysctl_by_name::<i32>("hw.perflevel1.logicalcpu");
    let p = sysctl_by_name::<i32>("hw.perflevel0.logicalcpu");
    if e.is_none() || p.is_none() {
        eprintln!("breatherd: hw.perflevel sysctls unavailable; P/E CPU split reads 0");
    }
    Constants {
        mem_total: sysctl_by_name::<u64>("hw.memsize").unwrap_or(0),
        page,
        e_count: e.unwrap_or(0).max(0) as usize,
        p_count: p.unwrap_or(0).max(0) as usize,
    }
}

/// Cached once hw.memsize has been read; a failed read is retried next sample.
fn constants() -> Option<&'static Constants> {
    static CONSTANTS: OnceLock<Constants> = OnceLock::new();
    if let Some(c) = CONSTANTS.get() {
        return Some(c);
    }
    let c = read_constants();
    if c.mem_total == 0 {
        return None;
    }
    Some(CONSTANTS.get_or_init(|| c))
}

pub fn read_sample(prev: &mut Option<CpuTicks>, rates: &mut Rates) -> Result<Sample> {
    let Some(&Constants {
        mem_total,
        page,
        e_count,
        p_count,
    }) = constants()
    else {
        bail!("hw.memsize unavailable");
    };
    let vm = vm_stats()?;

    let app = u64::from(vm.internal_page_count.saturating_sub(vm.purgeable_count));
    let used_pages = app + u64::from(vm.wire_count) + u64::from(vm.compressor_page_count);
    let mem_available = mem_total.saturating_sub(used_pages * page);
    let mem_compressed = u64::from(vm.compressor_page_count) * page;

    let cpus = read_cpu_ticks()?;
    let (cpu_p, cpu_e) = match prev.as_ref() {
        Some(p) => (
            busy_percent(&p.cpus, &cpus, e_count..e_count + p_count),
            busy_percent(&p.cpus, &cpus, 0..e_count),
        ),
        None => (0.0, 0.0),
    };
    *prev = Some(CpuTicks { cpus });

    let mut load = [0f64; 1];
    // SAFETY: `load` holds the one value requested.
    let loads = unsafe { libc::getloadavg(load.as_mut_ptr(), 1) };
    let load1 = if loads == 1 { load[0] as f32 } else { 0.0 };

    let pressure = pressure();
    let ts_ms = now_ms();
    let reading = rates.observe(uptime_ms(), vm.swapins, vm.decompressions);
    let zone_reasons = reasons(mem_available, pressure, reading.swapin_avg);
    Ok(Sample {
        ts_ms,
        mem_total,
        mem_used: mem_total - mem_available,
        mem_available,
        mem_compressed,
        swap_used: swap_used(),
        pressure,
        cpu_p,
        cpu_e,
        load1,
        disk_free: disk_free(),
        zone: zone_of(&zone_reasons),
        swapin_rate: reading.swapin_rate,
        decompression_rate: reading.decompression_rate,
        swapin_avg: reading.swapin_avg,
        zone_reasons,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_for_rereads_after_ttl() {
        let slot = Mutex::new(None);
        let t0 = Instant::now();
        let ttl = Duration::from_secs(60);
        assert_eq!(cached_for(&slot, t0, ttl, || 1), 1);
        assert_eq!(
            cached_for(&slot, t0 + Duration::from_secs(59), ttl, || 2),
            1
        );
        assert_eq!(cached_for(&slot, t0 + ttl, ttl, || 3), 3);
        assert_eq!(cached_for(&slot, t0 + ttl, ttl, || 4), 3);
    }
}
