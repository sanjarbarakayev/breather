//! Picks the few keys Breather needs out of a Claude Code transcript.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::PathBuf;

/// Version of what `scan_transcript` picks out and how. Bump it whenever the keys, the
/// line handling or the matching rules that use them change: cached results of an
/// older version are then dropped and every transcript is read again.
pub(super) const SCANNER_VERSION: u32 = 2;

/// Lines up to this size are searched whole; longer ones (tool output) only at both ends.
const FULL_LINE: usize = 64 * 1024;
const LINE_EDGE: usize = 4 * 1024;

#[derive(Debug, Default)]
pub(super) struct Transcript {
    pub(super) id: String,
    pub(super) dir: String,
    pub(super) cwds: BTreeSet<PathBuf>,
    pub(super) relocated: BTreeSet<PathBuf>,
    pub(super) title: Option<String>,
    pub(super) last_ms: Option<i64>,
}

/// Reads a transcript line by line without parsing message bodies: only the
/// `cwd`, `relocatedCwd`, `customTitle` and `timestamp` keys are picked out.
pub(super) fn scan_transcript(file: fs::File) -> io::Result<Transcript> {
    let mut reader = BufReader::with_capacity(1 << 20, file);
    let mut t = Transcript::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let regions: [&[u8]; 2] = if line.len() <= FULL_LINE {
            [&line, &[]]
        } else {
            [&line[..LINE_EDGE], &line[line.len() - LINE_EDGE..]]
        };
        for region in regions {
            // `str::find` is far faster than a byte scan; lossy only where an edge cut splits a char.
            let region = String::from_utf8_lossy(region);
            if let Some(c) = json_str(&region, "\"cwd\":") {
                t.cwds.insert(PathBuf::from(c));
            }
            if let Some(c) = json_str(&region, "\"relocatedCwd\":") {
                t.relocated.insert(PathBuf::from(c));
            }
            if let Some(title) = json_str(&region, "\"customTitle\":") {
                t.title = Some(title);
            }
            if let Some(ms) = json_str(&region, "\"timestamp\":").and_then(|s| iso_ms(&s)) {
                t.last_ms = Some(t.last_ms.map_or(ms, |m| m.max(ms)));
            }
        }
    }
    Ok(t)
}

/// The string value after the first unescaped `key` in raw JSON. A key
/// quoted inside a string value is escaped (`\"cwd\":`), so it never matches.
fn json_str(hay: &str, key: &str) -> Option<String> {
    let rest = &hay.as_bytes()[hay.find(key)? + key.len()..];
    let open = rest.iter().position(|b| !b.is_ascii_whitespace())?;
    if rest[open] != b'"' {
        return None;
    }
    let mut i = open + 1;
    while i < rest.len() {
        match rest[i] {
            b'\\' => i += 2,
            b'"' => return serde_json::from_slice(&rest[open..=i]).ok(),
            _ => i += 1,
        }
    }
    None
}

/// Epoch ms of an RFC 3339 timestamp (`2026-12-01T10:00:00.000Z` or with `+05:00`).
pub(crate) fn iso_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> { s.get(r)?.parse().ok() };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let mut i = 19;
    let mut frac_ms = 0;
    if b.get(i) == Some(&b'.') {
        let start = i + 1;
        i = start;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        let digits = s.get(start..i)?;
        let padded: String = digits.chars().chain("000".chars()).take(3).collect();
        frac_ms = padded.parse().ok()?;
    }
    let offset_min = match b.get(i)? {
        b'Z' | b'z' if i + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if b.len() == i + 6 && b[i + 3] == b':' => {
            let m = num(i + 1..i + 3)? * 60 + num(i + 4..i + 6)?;
            if *sign == b'+' { m } else { -m }
        }
        _ => return None,
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let days = days_from_civil(y, mo, d);
    let secs = days * 86_400 + h * 3600 + mi * 60 + sec - offset_min * 60;
    Some(secs * 1000 + frac_ms)
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
