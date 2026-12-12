//! "Keep until": a small JSON map under the archive root, canonical path -> until_ms.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

pub const SNOOZE_FILE: &str = "snoozes.json";

pub type Snoozes = BTreeMap<String, i64>;

/// Every stored snooze, expired ones included; empty when the file is missing.
/// `Err` describes a file that exists but cannot be read or parsed: callers
/// must fail closed, never read it as "no snoozes".
pub fn snoozes(archive_root: &Path) -> Result<Snoozes, String> {
    let path = archive_root.join(SNOOZE_FILE);
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| format!("{} is corrupt: {e}", path.display())),
        // No file can exist there: none, or a non-folder where the archive root should be.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(Snoozes::new())
        }
        Err(e) => Err(format!("{} is unreadable: {e}", path.display())),
    }
}

/// The active snooze of `path` at `now_ms`.
pub(super) fn active(map: &Snoozes, path: &str, now_ms: i64) -> Option<i64> {
    map.get(path).copied().filter(|u| *u > now_ms)
}

/// Stores `path -> until_ms`, dropping entries that expired before `now_ms`.
/// A broken file is left in place and the call fails: a fresh file would
/// silently end every other snooze it holds.
pub(super) fn set(archive_root: &Path, path: &Path, until_ms: i64, now_ms: i64) -> io::Result<()> {
    fs::create_dir_all(archive_root)?;
    let file = archive_root.join(SNOOZE_FILE);
    let mut map = snoozes(archive_root)
        .map_err(|problem| io::Error::other(format!("{problem}; repair or remove it first")))?;
    map.retain(|_, until| *until > now_ms);
    map.insert(path.to_string_lossy().into_owned(), until_ms);
    let json = serde_json::to_vec_pretty(&map).map_err(io::Error::other)?;
    // Written whole then renamed, so a reader never sees half a file.
    let tmp = archive_root.join(format!(".{SNOOZE_FILE}.tmp-{}", std::process::id()));
    fs::write(&tmp, json)?;
    fs::rename(&tmp, &file).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    Ok(())
}
