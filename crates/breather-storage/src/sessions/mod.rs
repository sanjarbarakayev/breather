//! Which Claude sessions used a worktree.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;

mod cache;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_cache;
#[cfg(test)]
mod tests_memo;
mod transcript;

use cache::Cache;
pub use transcript::iso_ms;
use transcript::{Transcript, scan_transcript};

/// One Claude session tied to a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionRef {
    pub id: String,
    pub title: Option<String>,
    pub archived: Option<bool>,
    pub last_activity_ms: Option<i64>,
    pub pr_urls: Vec<String>,
    pub live: bool,
    /// A Claude Desktop record (not a CLI transcript or a bare live entry).
    pub desktop: bool,
}

/// A worktree in Desktop's `git-worktrees.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RegistryEntry {
    pub path: PathBuf,
    pub leased_by: Option<String>,
    pub pooled: bool,
}

/// Where the session stores live; every path is injectable for tests.
#[derive(Debug, Clone)]
pub struct SessionRoots {
    pub desktop_sessions: PathBuf,
    pub projects: PathBuf,
    pub live_sessions: PathBuf,
    pub registry: PathBuf,
    /// Per-transcript results kept between runs (`<breatherd home>/storage/session-index.json`);
    /// `None` reads every transcript each time.
    pub cache: Option<PathBuf>,
}

/// The clock and pid check used while loading.
pub struct Probe<'a> {
    pub now_ms: i64,
    pub pid_alive: &'a dyn Fn(i32) -> bool,
}

impl SessionRoots {
    pub fn for_home(home: &Path) -> SessionRoots {
        let desktop = home.join("Library/Application Support/Claude");
        SessionRoots {
            desktop_sessions: desktop.join("claude-code-sessions"),
            projects: home.join(".claude/projects"),
            live_sessions: home.join(".claude/sessions"),
            registry: desktop.join("git-worktrees.json"),
            cache: None,
        }
    }
}

const DAY_MS: i64 = 86_400_000;
const MAX_JSON_FILE: u64 = 4 * 1024 * 1024;
const RETRY_DELAY: Duration = Duration::from_millis(100);

#[derive(Debug, Clone)]
struct Desktop {
    /// The record file, so a re-check can read it again.
    file: PathBuf,
    id: String,
    paths: Vec<PathBuf>,
    title: Option<String>,
    archived: Option<bool>,
    last_activity_ms: Option<i64>,
    cli_ids: Vec<String>,
    pr_urls: Vec<String>,
}

/// Size, mtime ns, inode and ctime ns: ctime cannot be set back from user space,
/// so a rewrite that restores size and mtime still shows.
type MemoStamp = (u64, u64, u64, i64);

/// A parsed record and the stamp it was read at.
type Stamped = (MemoStamp, Desktop);

fn memo_stamp(meta: &fs::Metadata) -> Option<MemoStamp> {
    use std::os::unix::fs::MetadataExt;
    let (size, mtime_ns) = cache::stamp(meta)?;
    let ctime_ns = meta
        .ctime()
        .checked_mul(1_000_000_000)?
        .checked_add(meta.ctime_nsec())?;
    Some((size, mtime_ns, meta.ino(), ctime_ns))
}

/// Desktop records parsed during one run, by path, with the (size, mtime) they
/// were read at: a re-check reads only records that changed since. Unreadable
/// files are never kept, so they are tried (and marked) on every load.
#[derive(Debug, Default)]
pub struct DesktopMemo {
    files: RefCell<BTreeMap<PathBuf, Stamped>>,
    reads: Cell<usize>,
}

impl DesktopMemo {
    /// Desktop records read and parsed from disk so far.
    pub fn reads(&self) -> usize {
        self.reads.get()
    }
}

/// A `~/.claude/sessions/<pid>.json` whose pid was alive at load time.
#[derive(Debug)]
struct Live {
    session_id: Option<String>,
    host_session_id: Option<String>,
    cwd: Option<PathBuf>,
    updated_ms: Option<i64>,
}

/// Which store a file that could not be read belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum StoreKind {
    Desktop,
    Transcript,
    Live,
    Registry,
    /// A store directory that exists but could not be listed.
    Dir,
}

/// A session file that exists but could not be read or parsed (after one retry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unreadable {
    pub kind: StoreKind,
    pub path: PathBuf,
    pub mtime_ms: Option<i64>,
    /// The transcript's project dir name (`encode(cwd)`), for transcripts.
    pub dir: Option<String>,
}

/// Every session store read once; lookups per worktree are in memory.
#[derive(Debug, Default)]
pub struct SessionIndex {
    now_ms: i64,
    desktop: Vec<Desktop>,
    transcripts: Vec<Transcript>,
    live: Vec<Live>,
    registry: Vec<RegistryEntry>,
    unreadable: Vec<Unreadable>,
    /// Transcripts read from disk this load (cache misses).
    transcript_reads: usize,
}

impl SessionIndex {
    pub fn load(roots: &SessionRoots) -> SessionIndex {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        SessionIndex::load_with(
            roots,
            &Probe {
                now_ms,
                pid_alive: &pid_alive,
            },
        )
    }

    /// `load` reusing the Desktop records `memo` holds from earlier in this run.
    pub fn load_in(roots: &SessionRoots, memo: &DesktopMemo) -> SessionIndex {
        SessionIndex::load_memo(
            roots,
            &Probe {
                now_ms: crate::facts::now_ms(),
                pid_alive: &pid_alive,
            },
            memo,
        )
    }

    pub fn load_with(roots: &SessionRoots, probe: &Probe) -> SessionIndex {
        SessionIndex::load_memo(roots, probe, &DesktopMemo::default())
    }

    pub fn load_memo(roots: &SessionRoots, probe: &Probe, memo: &DesktopMemo) -> SessionIndex {
        let mut index = SessionIndex {
            now_ms: probe.now_ms,
            ..SessionIndex::default()
        };
        index.load_desktop(&roots.desktop_sessions, memo);
        index.load_transcripts(&roots.projects, roots.cache.as_deref());
        index.load_live(&roots.live_sessions, probe.pid_alive);
        index.load_registry(&roots.registry);
        index
    }

    /// `load_memo`, then the Desktop records tied to `worktree` read again from
    /// disk: a re-check before removal never trusts the memo for them.
    pub fn load_fresh_for(
        roots: &SessionRoots,
        probe: &Probe,
        memo: &DesktopMemo,
        worktree: &Path,
    ) -> SessionIndex {
        let mut index = SessionIndex::load_memo(roots, probe, memo);
        let tied: BTreeSet<String> = index
            .sessions_for(worktree)
            .into_iter()
            .filter(|r| r.desktop)
            .map(|r| r.id)
            .collect();
        let files: Vec<PathBuf> = index
            .desktop
            .iter()
            .filter(|d| tied.contains(&d.id))
            .map(|d| d.file.clone())
            .collect();
        for file in files {
            memo.files.borrow_mut().remove(&file);
            index.desktop.retain(|d| d.file != file);
            let stamp = fs::File::open(&file)
                .and_then(|f| f.metadata())
                .ok()
                .and_then(|m| memo_stamp(&m));
            match read_desktop(&file, memo) {
                Some(d) => {
                    if let Some(st) = stamp {
                        memo.files.borrow_mut().insert(file, (st, d.clone()));
                    }
                    index.desktop.push(d);
                }
                None => index.mark(StoreKind::Desktop, file, None),
            }
        }
        index
    }

    /// Sessions tied to `worktree`, newest activity first.
    pub fn sessions_for(&self, given: &Path) -> Vec<SessionRef> {
        let worktree = canon(given);
        let worktree = worktree.as_path();
        let encoded = [encode_cwd(given), encode_cwd(worktree)];
        let transcripts: Vec<&Transcript> = self
            .transcripts
            .iter()
            .filter(|t| {
                encoded.contains(&t.dir)
                    || t.cwds.iter().any(|c| inside(c, worktree))
                    || t.relocated.iter().any(|c| inside(c, worktree))
            })
            .collect();
        let leases: Vec<&str> = self
            .registry
            .iter()
            .filter(|e| e.path == worktree)
            .filter_map(|e| e.leased_by.as_deref())
            .collect();

        let mut refs: Vec<SessionRef> = Vec::new();
        for d in &self.desktop {
            let via_transcript = transcripts.iter().any(|t| d.cli_ids.contains(&t.id));
            let matched = d.paths.iter().any(|p| inside(p, worktree))
                || via_transcript
                || leases.contains(&d.id.as_str());
            if !matched {
                continue;
            }
            let fallback_title = || {
                self.transcripts
                    .iter()
                    .filter(|t| d.cli_ids.contains(&t.id))
                    .find_map(|t| t.title.clone())
            };
            let recent = d.archived != Some(true)
                && d.last_activity_ms
                    .is_some_and(|at| self.now_ms - at < DAY_MS);
            refs.push(SessionRef {
                id: d.id.clone(),
                title: d.title.clone().or_else(fallback_title),
                archived: d.archived,
                last_activity_ms: d.last_activity_ms,
                pr_urls: d.pr_urls.clone(),
                live: recent || self.live_names(&d.id, &d.cli_ids),
                desktop: true,
            });
        }
        // A transcript joined to a desktop record is already listed through that record.
        for t in transcripts
            .iter()
            .filter(|t| !self.desktop.iter().any(|d| d.cli_ids.contains(&t.id)))
        {
            refs.push(SessionRef {
                id: t.id.clone(),
                title: t.title.clone(),
                archived: None,
                last_activity_ms: t.last_ms,
                pr_urls: Vec::new(),
                live: self.live_names("", std::slice::from_ref(&t.id)),
                desktop: false,
            });
        }
        // A running session whose cwd is inside counts even with no other record of it.
        for l in &self.live {
            if !l.cwd.as_deref().is_some_and(|c| inside(c, worktree)) {
                continue;
            }
            let known = refs.iter_mut().find(|r| {
                Some(r.id.as_str()) == l.host_session_id.as_deref()
                    || Some(r.id.as_str()) == l.session_id.as_deref()
                    || self.desktop.iter().any(|d| {
                        d.id == r.id && l.session_id.as_ref().is_some_and(|s| d.cli_ids.contains(s))
                    })
            });
            match known {
                Some(r) => r.live = true,
                None => refs.push(SessionRef {
                    id: l
                        .host_session_id
                        .clone()
                        .or_else(|| l.session_id.clone())
                        .unwrap_or_default(),
                    title: None,
                    archived: None,
                    last_activity_ms: l.updated_ms,
                    pr_urls: Vec::new(),
                    live: true,
                    desktop: false,
                }),
            }
        }
        refs.sort_by(|a, b| {
            b.last_activity_ms
                .cmp(&a.last_activity_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        refs
    }

    pub fn registry(&self, worktree: &Path) -> Option<RegistryEntry> {
        let worktree = canon(worktree);
        self.registry.iter().find(|e| e.path == worktree).cloned()
    }

    /// How many transcripts this load read from disk rather than the cache.
    pub fn transcript_reads(&self) -> usize {
        self.transcript_reads
    }

    /// Every file that could not be read, for the report.
    pub fn unreadable(&self) -> &[Unreadable] {
        &self.unreadable
    }

    /// Whether an unreadable file could hold a session of `worktree`, which then
    /// counts as unknown. `agent`: the worktree could be deleted automatically.
    /// - a transcript: only when its project dir is the worktree's (or a subdir's);
    /// - a desktop record or live file: only when written in the last 24 h (it
    ///   could be live), and then for every agent worktree;
    /// - the registry or an unlistable store dir: always, for every agent worktree,
    ///   since lease and parked-slot marks cannot be scoped.
    pub fn taints(&self, worktree: &Path, agent: bool) -> bool {
        let encoded = [encode_cwd(worktree), encode_cwd(&canon(worktree))];
        let ours = |dir: &str| {
            encoded.iter().any(|e| {
                dir == e
                    || dir
                        .strip_prefix(e.as_str())
                        .is_some_and(|r| r.starts_with('-'))
            })
        };
        self.unreadable.iter().any(|u| match u.kind {
            StoreKind::Transcript => u.dir.as_deref().is_some_and(ours),
            StoreKind::Desktop | StoreKind::Live => {
                agent && u.mtime_ms.is_none_or(|m| self.now_ms - m < DAY_MS)
            }
            StoreKind::Registry | StoreKind::Dir => agent,
        })
    }

    fn mark(&mut self, kind: StoreKind, path: PathBuf, dir: Option<String>) {
        let mtime_ms = fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64);
        self.unreadable.push(Unreadable {
            kind,
            path,
            mtime_ms,
            dir,
        });
    }

    /// Whether a live file names this desktop id or one of these CLI session ids.
    fn live_names(&self, desktop_id: &str, cli_ids: &[String]) -> bool {
        self.live.iter().any(|l| {
            (!desktop_id.is_empty() && l.host_session_id.as_deref() == Some(desktop_id))
                || l.session_id.as_ref().is_some_and(|s| cli_ids.contains(s))
        })
    }

    /// Every record is opened (so an unreadable one is marked as before), but read
    /// only when the memo has no result for its current size and mtime.
    fn load_desktop(&mut self, root: &Path, memo: &DesktopMemo) {
        let mut old = memo.files.take();
        let mut fresh = BTreeMap::new();
        for account in self.subdirs(root) {
            for org in self.subdirs(&account) {
                for path in self.files(&org) {
                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    if !(name.starts_with("local_") && name.ends_with(".json")) {
                        continue;
                    }
                    let stamp = fs::File::open(&path)
                        .and_then(|f| f.metadata())
                        .ok()
                        .and_then(|m| memo_stamp(&m));
                    let hit = old
                        .remove(&path)
                        .filter(|(st, _)| Some(*st) == stamp)
                        .map(|(_, d)| d);
                    let record = hit.or_else(|| read_desktop(&path, memo));
                    match (record, stamp) {
                        (Some(d), Some(st)) => {
                            fresh.insert(path, (st, d.clone()));
                            self.desktop.push(d);
                        }
                        (Some(d), None) => self.desktop.push(d),
                        (None, _) => self.mark(StoreKind::Desktop, path, None),
                    }
                }
            }
        }
        memo.files.replace(fresh);
    }

    /// Every transcript is opened (so an unreadable one is marked as before), but
    /// read only when the cache has no result for its current size and mtime.
    fn load_transcripts(&mut self, root: &Path, cache_path: Option<&Path>) {
        let old = Cache::load(cache_path);
        let mut fresh = BTreeMap::new();
        for dir in self.subdirs(root) {
            let dir_name = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            for path in self.files(&dir) {
                if path.extension().is_none_or(|e| e != "jsonl") {
                    continue;
                }
                let Some(id) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
                    continue;
                };
                let key = canon(&path).to_string_lossy().into_owned();
                let opened = fs::File::open(&path);
                let stamp = opened
                    .as_ref()
                    .ok()
                    .and_then(|f| f.metadata().ok())
                    .and_then(|m| cache::stamp(&m));
                let hit = stamp.and_then(|st| old.hit(&key, st));
                let read = match (hit, opened) {
                    (Some(t), _) => Ok(t),
                    (None, Ok(file)) => {
                        self.transcript_reads += 1;
                        scan_transcript(file)
                    }
                    (None, Err(e)) => Err(e),
                };
                let t = match read {
                    Ok(t) => t,
                    Err(_) => {
                        self.mark(StoreKind::Transcript, path, Some(dir_name.clone()));
                        continue;
                    }
                };
                if let Some(st) = stamp {
                    fresh.insert(key, Cache::entry(&t, st));
                }
                self.transcripts.push(Transcript {
                    id,
                    dir: dir_name.clone(),
                    cwds: t.cwds.iter().map(|c| canon(c)).collect(),
                    relocated: t.relocated.iter().map(|c| canon(c)).collect(),
                    ..t
                });
            }
        }
        // Unchanged: no write. A failed write only costs the next run its speed.
        if let Some(path) = cache_path
            && fresh != old.files
        {
            let _ = Cache::save(path, fresh);
        }
    }

    fn load_live(&mut self, root: &Path, pid_alive: &dyn Fn(i32) -> bool) {
        for path in self.files(root) {
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let Some(v) = read_json(&path) else {
                self.mark(StoreKind::Live, path, None);
                continue;
            };
            let pid = v
                .get("pid")
                .and_then(Value::as_i64)
                .and_then(|p| i32::try_from(p).ok())
                .or_else(|| path.file_stem()?.to_str()?.parse().ok());
            let Some(pid) = pid else {
                self.mark(StoreKind::Live, path, None);
                continue;
            };
            if !pid_alive(pid) {
                continue;
            }
            self.live.push(Live {
                session_id: str_field(&v, "sessionId"),
                host_session_id: str_field(&v, "hostSessionId"),
                cwd: str_field(&v, "cwd").map(|c| canon(Path::new(&c))),
                updated_ms: v.get("updatedAt").and_then(Value::as_i64),
            });
        }
    }

    fn load_registry(&mut self, path: &Path) {
        if !path.exists() {
            return;
        }
        let worktrees = read_json(path).and_then(|v| v.get("worktrees")?.as_object().cloned());
        let Some(worktrees) = worktrees else {
            self.mark(StoreKind::Registry, path.to_path_buf(), None);
            return;
        };
        for entry in worktrees.values() {
            let Some(p) = entry.get("path").and_then(Value::as_str) else {
                continue;
            };
            self.registry.push(RegistryEntry {
                path: canon(Path::new(p)),
                leased_by: str_field(entry, "leasedBy"),
                pooled: entry.get("pooledAt").is_some_and(|v| !v.is_null()),
            });
        }
    }

    /// Subdirectories of `dir`, sorted; an existing but unlistable dir is recorded as unreadable.
    fn subdirs(&mut self, dir: &Path) -> Vec<PathBuf> {
        self.entries(dir)
            .into_iter()
            .filter(|p| p.is_dir())
            .collect()
    }

    fn files(&mut self, dir: &Path) -> Vec<PathBuf> {
        self.entries(dir)
            .into_iter()
            .filter(|p| p.is_file())
            .collect()
    }

    fn entries(&mut self, dir: &Path) -> Vec<PathBuf> {
        match fs::read_dir(dir) {
            Ok(rd) => {
                let mut v: Vec<PathBuf> = rd.filter_map(Result::ok).map(|e| e.path()).collect();
                v.sort();
                v
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(_) => {
                self.mark(StoreKind::Dir, dir.to_path_buf(), None);
                Vec::new()
            }
        }
    }
}

/// CLI session id -> title of the Desktop record that ran it; archived and untitled
/// records are left out. Only records changed since `memo` last saw them are read.
pub fn desktop_titles(root: &Path, memo: &DesktopMemo) -> HashMap<String, String> {
    let mut index = SessionIndex::default();
    index.load_desktop(root, memo);
    let mut titles = HashMap::new();
    for d in index.desktop {
        let Some(title) = d.title.filter(|_| d.archived != Some(true)) else {
            continue;
        };
        for id in d.cli_ids {
            titles.insert(id, title.clone());
        }
    }
    titles
}

/// Whether the process exists (`kill(pid, 0)`); EPERM still means it exists.
pub fn pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 delivers nothing; it only checks that the pid exists.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// `p` is `dir` or below it (component-wise, so `alph` is not inside `alpha`).
pub(crate) fn inside(p: &Path, dir: &Path) -> bool {
    p.starts_with(dir)
}

/// The real path: symlinks resolved, trailing slashes and `.` dropped. For a path
/// that no longer exists, its nearest existing ancestor is resolved instead.
pub(crate) fn canon(p: &Path) -> PathBuf {
    if let Ok(real) = fs::canonicalize(p) {
        return real;
    }
    let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
    let mut cur = p;
    while let (Some(parent), Some(name)) = (cur.parent(), cur.file_name()) {
        tail.push(name);
        cur = parent;
        if let Ok(real) = fs::canonicalize(cur) {
            return tail.iter().rev().fold(real, |acc, n| acc.join(n));
        }
    }
    p.components().collect()
}

/// Claude Code's project dir name: every char outside `[A-Za-z0-9]` becomes `-`.
pub(crate) fn encode_cwd(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Parse once, retry once after a short delay: Desktop rewrites its files in place.
fn read_json(path: &Path) -> Option<Value> {
    let attempt = || -> Option<Value> {
        let mut text = String::new();
        fs::File::open(path)
            .ok()?
            .take(MAX_JSON_FILE + 1)
            .read_to_string(&mut text)
            .ok()?;
        if text.len() as u64 > MAX_JSON_FILE {
            return None;
        }
        serde_json::from_str(&text).ok()
    };
    attempt().or_else(|| {
        std::thread::sleep(RETRY_DELAY);
        attempt()
    })
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn read_desktop(path: &Path, memo: &DesktopMemo) -> Option<Desktop> {
    memo.reads.set(memo.reads.get() + 1);
    let mut d = read_json(path).as_ref().and_then(desktop_record)?;
    d.file = path.to_path_buf();
    Some(d)
}

/// Fields are read one by one so an unrelated key changing type does not drop the record.
fn desktop_record(v: &Value) -> Option<Desktop> {
    let id = str_field(v, "sessionId")?;
    let paths = ["cwd", "worktreePath"]
        .iter()
        .filter_map(|k| str_field(v, k))
        .map(|p| canon(Path::new(&p)))
        .collect();
    let mut cli_ids: Vec<String> = ["cliSessionId", "lastAssistantCliSessionId"]
        .iter()
        .filter_map(|k| str_field(v, k))
        .collect();
    if let Some(prior) = v.get("priorCliSessionIds").and_then(Value::as_array) {
        cli_ids.extend(prior.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    let mut pr_urls: Vec<String> = v
        .get("prs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|pr| str_field(pr, "url"))
        .collect();
    pr_urls.extend(str_field(v, "prUrl"));
    let mut seen = BTreeSet::new();
    pr_urls.retain(|u| seen.insert(u.clone()));
    Some(Desktop {
        file: PathBuf::new(),
        id,
        paths,
        title: str_field(v, "title"),
        archived: v.get("isArchived").and_then(Value::as_bool),
        last_activity_ms: v.get("lastActivityAt").and_then(Value::as_i64),
        cli_ids,
        pr_urls,
    })
}
