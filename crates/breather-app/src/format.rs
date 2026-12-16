//! Number and text formatting for the UI. Memory is binary GiB labelled "GB", disk is decimal.

const GIB: f64 = 1_073_741_824.0;
const GB: f64 = 1_000_000_000.0;

pub fn gb(bytes: u64) -> String {
    format!("{} GB", gb_num(bytes))
}

/// The number of `gb` without its unit, for "11.5 / 16.0 GB".
pub fn gb_num(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / GIB)
}

pub fn disk_gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GB)
}

/// Disk sizes the way the Disk pages read them: "9.8 GB", "29 GB", "640 MB".
pub fn size(bytes: u64) -> String {
    let gb = bytes as f64 / GB;
    if gb >= 10.0 {
        format!("{gb:.0} GB")
    } else if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{:.0} MB", bytes as f64 / 1_000_000.0)
    }
}

/// A measured change in free space: "+14 GB", "-640 MB".
pub fn signed_size(bytes: i64) -> String {
    let sign = if bytes < 0 { "-" } else { "+" };
    format!("{sign}{}", size(bytes.unsigned_abs()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalStamp {
    pub year: i32,
    /// 0..=11.
    pub month: usize,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

/// `ms` in the Mac's time zone; `None` if the C library cannot convert it.
pub fn local(ms: i64) -> Option<LocalStamp> {
    let secs: libc::time_t = ms.div_euclid(1000);
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: both pointers are valid for the call; localtime_r is the thread-safe variant.
    if unsafe { libc::localtime_r(&secs, tm.as_mut_ptr()) }.is_null() {
        return None;
    }
    // SAFETY: localtime_r returned non-null, so it filled the struct.
    let tm = unsafe { tm.assume_init() };
    Some(LocalStamp {
        year: tm.tm_year + 1900,
        month: usize::try_from(tm.tm_mon).ok()?.min(11),
        day: u32::try_from(tm.tm_mday).ok()?,
        hour: u32::try_from(tm.tm_hour).ok()?,
        minute: u32::try_from(tm.tm_min).ok()?,
        second: u32::try_from(tm.tm_sec).ok()?,
    })
}

/// Local wall-clock time of `ms`, "14:32:30"; empty if it cannot be converted.
pub fn clock(ms: i64) -> String {
    local(ms).map_or_else(String::new, |t| {
        format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second)
    })
}

/// "today 10:40", "yesterday 09:05", "Dec 11 13:00".
pub fn when(ms: i64, now_ms: i64) -> String {
    let (Some(t), Some(today), Some(yday)) = (local(ms), local(now_ms), local(now_ms - 86_400_000))
    else {
        return String::new();
    };
    let same = |a: LocalStamp| (a.year, a.month, a.day) == (t.year, t.month, t.day);
    let day = if same(today) {
        crate::strings::TODAY().to_string()
    } else if same(yday) {
        crate::strings::YESTERDAY().to_string()
    } else {
        let month = crate::strings::MONTHS()[t.month];
        match crate::strings::language() {
            crate::settings::Language::English => format!("{month} {}", t.day),
            crate::settings::Language::Uzbek => format!("{}-{month}", t.day),
        }
    };
    format!("{day} {:02}:{:02}", t.hour, t.minute)
}

pub fn duration(ms: u64) -> String {
    let secs = ms / 1000;
    if secs < 60 {
        return format!("{secs} s");
    }
    use crate::strings::{UNIT_HOUR, UNIT_MIN};
    let mins = secs / 60;
    if mins < 60 {
        return format!("{mins} {}", UNIT_MIN());
    }
    match mins % 60 {
        0 => format!("{} {}", mins / 60, UNIT_HOUR()),
        m => format!("{} {} {m} {}", mins / 60, UNIT_HOUR(), UNIT_MIN()),
    }
}

/// Cuts on character boundaries; the result has at most `max_chars` characters.
pub fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    out.push('…');
    out
}

/// `path` with `home` shown as `~`, only at a folder boundary (`/Users/a2` is not under `/Users/a`).
pub fn under_home(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match path.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => path.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        clock, disk_gb, duration, gb, local, signed_size, size, truncate, under_home, when,
    };

    #[test]
    fn disk_sizes() {
        assert_eq!(size(29_000_000_000), "29 GB");
        assert_eq!(size(9_800_000_000), "9.8 GB");
        assert_eq!(size(640_000_000), "640 MB");
        assert_eq!(signed_size(14_000_000_000), "+14 GB");
        assert_eq!(signed_size(-640_000_000), "-640 MB");
    }

    #[test]
    fn when_names_today_and_yesterday() {
        let now = 1_765_000_000_000;
        assert!(when(now, now).starts_with("today "));
        assert!(when(now - 86_400_000, now).starts_with("yesterday "));
        let old = when(now - 10 * 86_400_000, now);
        assert!(
            crate::strings::MONTHS().iter().any(|m| old.starts_with(m)),
            "{old}"
        );
    }

    #[test]
    fn clock_shows_the_local_time_to_the_second() {
        let ms = 1_765_000_045_678;
        let t = local(ms).unwrap();
        let want = format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second);
        assert_eq!(clock(ms), want);
        assert_eq!(i64::from(t.second), (ms / 1000) % 60);
    }

    #[test]
    fn duration_formats() {
        assert_eq!(duration(45_000), "45 s");
        assert_eq!(duration(240_000), "4 min");
        assert_eq!(duration(3_900_000), "1 h 5 min");
        assert_eq!(duration(7_200_000), "2 h");
    }

    #[test]
    fn truncate_is_char_safe() {
        assert_eq!(truncate("naïve café ü", 5), "naïv…");
        assert_eq!(truncate("é ü", 5), "é ü");
        assert_eq!(truncate("abc", 0), "…");
    }

    #[test]
    fn memory_is_binary_disk_is_decimal() {
        assert_eq!(gb(12_348_030_976), "11.5 GB");
        assert_eq!(disk_gb(20_000_000_000), "20.0 GB");
    }

    #[test]
    fn home_is_shortened_only_at_a_folder_boundary() {
        assert_eq!(
            under_home("/Users/a/dev/breather", "/Users/a"),
            "~/dev/breather"
        );
        assert_eq!(under_home("/Users/a", "/Users/a"), "~");
        assert_eq!(under_home("/Users/a/x", "/Users/a/"), "~/x");
        assert_eq!(under_home("/Users/a2/dev", "/Users/a"), "/Users/a2/dev");
        assert_eq!(under_home("/w/app", ""), "/w/app");
        assert_eq!(under_home("/w/app", "/"), "/w/app");
    }
}
