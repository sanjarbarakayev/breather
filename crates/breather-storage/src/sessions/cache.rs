//! Transcript results kept between runs, keyed by canonical path: a transcript is
//! read again only when its size or mtime changed. A missing or corrupt cache is
//! an empty one; files that could not be read are never stored.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use super::transcript::{SCANNER_VERSION, Transcript};

/// A cache written by another scanner (or `Entry` layout) is rebuilt; bump
/// `SCANNER_VERSION` for either.
const VERSION: u32 = SCANNER_VERSION;

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Cache {
    version: u32,
    pub(super) files: BTreeMap<String, Entry>,
}

/// The raw keys of one transcript (paths not yet canonicalized: that depends on
/// the disk at load time) and the stamp they were read at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Entry {
    size: u64,
    mtime_ns: u64,
    cwds: BTreeSet<PathBuf>,
    relocated: BTreeSet<PathBuf>,
    title: Option<String>,
    last_ms: Option<i64>,
}

/// Size and mtime (ns) of a file; `None` when either cannot be read.
pub(super) fn stamp(meta: &fs::Metadata) -> Option<(u64, u64)> {
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((meta.len(), u64::try_from(mtime.as_nanos()).ok()?))
}

impl Cache {
    pub(super) fn load(path: Option<&Path>) -> Cache {
        let parsed = path
            .and_then(|p| fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice::<Cache>(&bytes).ok());
        match parsed {
            Some(c) if c.version == VERSION => c,
            _ => Cache::default(),
        }
    }

    /// The cached result when `stamp` matches the one it was read at.
    pub(super) fn hit(&self, key: &str, stamp: (u64, u64)) -> Option<Transcript> {
        let e = self.files.get(key)?;
        ((e.size, e.mtime_ns) == stamp).then(|| Transcript {
            cwds: e.cwds.clone(),
            relocated: e.relocated.clone(),
            title: e.title.clone(),
            last_ms: e.last_ms,
            ..Transcript::default()
        })
    }

    pub(super) fn entry(t: &Transcript, stamp: (u64, u64)) -> Entry {
        Entry {
            size: stamp.0,
            mtime_ns: stamp.1,
            cwds: t.cwds.clone(),
            relocated: t.relocated.clone(),
            title: t.title.clone(),
            last_ms: t.last_ms,
        }
    }

    /// Writes `files` whole then renames, so a reader never sees half a file.
    pub(super) fn save(path: &Path, files: BTreeMap<String, Entry>) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let cache = Cache {
            version: VERSION,
            files,
        };
        let json = serde_json::to_vec(&cache).map_err(io::Error::other)?;
        let name = path.file_name().map_or_else(
            || "session-index.json".into(),
            |n| n.to_string_lossy().into_owned(),
        );
        let tmp = path.with_file_name(format!(".{name}.tmp-{}", std::process::id()));
        fs::write(&tmp, json)?;
        fs::rename(&tmp, path).inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })
    }
}
