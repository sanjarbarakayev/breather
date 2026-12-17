//! Trims a large cargo `target/` that stays in daily use: incremental data nothing wrote
//! for `STALE_MS`, and builds of a crate older than a newer one of the same features and
//! profile. Cargo does not rewrite a build it reuses, so an older one may still be current
//! for another command, which then builds it again. The trim keeps top-level binaries and
//! the folder itself; only the cap takes a whole profile. Until `Env::rust_trim_live` it
//! only lists. Skipping is always safe, so every doubt skips.

use std::collections::HashMap;
use std::fs::{self, File};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::caches::{is_real_dir, mtime_ms};
use super::entries::du_each;
use super::guard::{git_blocks, holds_home, nested_git};
use super::unlink::{Identity, Removal, identity, remove_file, remove_tree};
use super::{Env, Run, delta};
use crate::facts::{Kind, ProcessCwds};
use crate::report::{Skip, StepKind, StepResult, Unit};
use crate::sessions::{canon, inside};
use crate::tools::Tool;

/// A cargo `target/` larger than this is trimmed.
pub const RUST_TRIM_ABOVE: u64 = 10 * 1_000_000_000;
/// A `target/` still larger than this after the trim loses its largest profile. Off until
/// the user allows removing a build folder unasked: `Env::for_home` does not use it yet.
pub const RUST_CAP_ABOVE: u64 = 25 * 1_000_000_000;
const STALE_MS: i64 = 2 * 86_400_000;
/// Nothing written for this long before a whole profile may go.
const RUST_IDLE_MS: i64 = 3_600_000;
const PGREP_TIMEOUT: Duration = Duration::from_secs(10);
/// Folders between a checkout and its `target/` (`native/target` is one).
const TARGET_DEPTH: usize = 2;
const DU_TIMEOUT: Duration = Duration::from_secs(600);
const SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";
/// Cargo holds these while it works; which ones exist depends on its version.
const LOCKS: [&str; 3] = [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"];

pub(super) fn trim(run: &mut Run) {
    // The 40 GB line every cache step has; a dry run still lists what there is to review.
    if !run.dry_run && !run.gate(StepKind::RustTrim, None) {
        return;
    }
    let roots: Vec<PathBuf> = run.env.dev_roots.iter().map(|r| canon(r)).collect();
    let checkouts: Vec<PathBuf> = run
        .rows
        .iter()
        .filter(|r| r.kind == Kind::Main)
        .map(|r| PathBuf::from(&r.path))
        .filter(|c| {
            roots.iter().any(|root| c != root && inside(c, root)) && !holds_home(c, &run.env.home)
        })
        .collect();
    for checkout in checkouts {
        let mut targets = Vec::new();
        find_targets(&checkout, TARGET_DEPTH, &mut targets);
        for target in targets {
            if (run.env.stopped)() {
                return;
            }
            one(run, &checkout, &target);
        }
    }
}

/// Folders named `target`, at most `depth` folders below `dir`; no symlinks.
fn find_targets(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    for child in children(dir) {
        if !is_real_dir(&child) {
            continue;
        }
        let name = child.file_name().unwrap_or_default().to_string_lossy();
        if name == "target" {
            out.push(child);
        } else if depth > 0 && !name.starts_with('.') && name != "node_modules" {
            find_targets(&child, depth - 1, out);
        }
    }
}

fn children(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    out.sort();
    out
}

/// Cargo's own tag, and a `debug/` or `release/` beside it.
fn is_cargo_target(target: &Path) -> bool {
    let tagged = fs::read_to_string(target.join("CACHEDIR.TAG"))
        .is_ok_and(|t| t.starts_with(SIGNATURE) && t.contains("created by cargo"));
    tagged
        && ["debug", "release"]
            .iter()
            .any(|p| is_real_dir(&target.join(p)))
}

/// `target/<profile>` and `target/<triple>/<profile>`.
fn profiles(target: &Path) -> Vec<PathBuf> {
    let locked = |p: &Path| is_real_dir(p) && p.join(".cargo-lock").exists();
    children(target)
        .into_iter()
        .filter(|d| is_real_dir(d))
        .flat_map(|d| {
            if locked(&d) {
                vec![d]
            } else {
                children(&d).into_iter().filter(|p| locked(p)).collect()
            }
        })
        .collect()
}

/// Every cargo lock of `profiles`, held until dropped; `None` when one is taken or unclear.
fn lock(profiles: &[PathBuf]) -> Option<Vec<File>> {
    let mut held = Vec::new();
    for path in profiles.iter().flat_map(|p| LOCKS.map(|l| p.join(l))) {
        let open = File::options()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path);
        match open {
            Ok(file) => {
                file.try_lock().ok()?;
                held.push(file);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    Some(held)
}

/// Why the folder may not be touched now.
fn busy(env: &Env, checkout: &Path) -> Option<Skip> {
    let Some(cwds) = (env.running_cwds)() else {
        return Some(Skip::JobsUnreadable);
    };
    // breatherd reports a folder it could not read as empty.
    if cwds.iter().any(|cwd| !cwd.is_absolute()) {
        return Some(Skip::JobsUnreadable);
    }
    if cwds.iter().any(|cwd| inside(&canon(cwd), checkout)) {
        return Some(Skip::JobRunning);
    }
    analyzer(env, checkout)
}

/// rust-analyzer builds into the same `target/`. Its workspace is not visible, so a working
/// folder inside the checkout or above it counts.
fn analyzer(env: &Env, checkout: &Path) -> Option<Skip> {
    let found = env
        .tools
        .run(Tool::Pgrep, ["-x", "rust-analyzer"], None, PGREP_TIMEOUT);
    let out = match found {
        Ok(out) if out.status.code() == Some(1) => return None,
        Ok(out) if out.status.success() => out,
        _ => return Some(Skip::ProcessesUnreadable),
    };
    let pids = String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(",");
    match ProcessCwds::of_pids(&env.tools, &pids).overlaps(checkout) {
        Some(false) => None,
        Some(true) => Some(Skip::AppRunning {
            app: "rust-analyzer".into(),
        }),
        None => Some(Skip::ProcessesUnreadable),
    }
}

fn one(run: &mut Run, checkout: &Path, target: &Path) {
    let env = run.env;
    let ours = fs::canonicalize(target).is_ok_and(|real| real == target)
        && is_cargo_target(target)
        && git_blocks(&env.tools, checkout, target).is_none();
    if !ours {
        return;
    }
    let mut step = StepResult {
        kind: StepKind::RustTrim,
        freed_measured: None,
        detail: String::new(),
        skipped: None,
        paths: vec![target.to_string_lossy().into_owned()],
        entry: None,
        units: Vec::new(),
    };
    match du_each(&env.tools, &[&target.to_path_buf()], DU_TIMEOUT) {
        Ok((Some(size), _)) if size <= env.rust_trim_above => return,
        Ok((Some(_), _)) => {}
        Ok((None, _)) => step.skipped = Some(Skip::Unreadable),
        Err(skip) => step.skipped = Some(skip),
    }
    let profiles = profiles(target);
    // Held across the whole trim, so no build starts in the middle of it. A step that only
    // lists deletes nothing and leaves cargo alone.
    let deletes = !run.dry_run && (!env.rust_approved.is_empty() || env.rust_cap_live);
    let locks = if deletes {
        lock(&profiles)
    } else {
        Some(Vec::new())
    };
    // Read before the trim, which rewrites the folder times.
    let idle = last_write(target).is_some_and(|t| env.now() - t >= RUST_IDLE_MS);
    step.skipped = step
        .skipped
        .or_else(|| locks.is_none().then_some(Skip::BuildRunning))
        .or_else(|| busy(env, checkout));
    let waiting = match step.skipped {
        None => trim_units(run, &profiles, &mut step),
        _ => None,
    };
    let trimmed = matches!(
        step.skipped,
        None | Some(Skip::DryRun | Skip::AwaitingApproval)
    );
    run.steps.push(step);
    run.steps.extend(waiting);
    if trimmed {
        cap(run, checkout, target, &profiles, idle);
    }
    drop(locks);
}

/// Removes the stale units of `profiles`, or lists them on a dry run. A unit with a file
/// open or a program running from it stays: cargo holds no lock while a test binary runs.
fn trim_units(run: &mut Run, profiles: &[PathBuf], step: &mut StepResult) -> Option<StepResult> {
    let env = run.env;
    let mut doomed = Vec::new();
    for unit in profiles.iter().flat_map(|p| stale(p, env.now())) {
        // Identities are read now, when the unit is chosen.
        if let Some(found) = identified(&unit) {
            doomed.push(found);
        }
    }
    let open = ProcessCwds::open_files(&env.tools);
    let mut unknown = false;
    doomed.retain(|unit| {
        let paths: Vec<&Path> = unit.iter().map(|(p, _)| p.as_path()).collect();
        let used = open.any_inside(&paths);
        unknown |= used.is_none();
        used == Some(false) && paths.iter().all(|p| !holds_git(p))
    });
    if unknown {
        step.skipped = Some(Skip::ProcessesUnreadable);
        return None;
    }
    if run.dry_run {
        step.skipped = Some(Skip::DryRun);
        list(step, &doomed);
        return None;
    }
    let (go, held): (Vec<_>, Vec<_>) = doomed
        .into_iter()
        .partition(|unit| outermost(unit).all(|u| env.rust_approved.contains(&u)));
    // What is not approved is listed and waits for the next approval.
    let waiting = (!held.is_empty()).then(|| {
        let mut waiting = step.clone();
        waiting.skipped = Some(Skip::AwaitingApproval);
        list(&mut waiting, &held);
        waiting
    });
    if go.is_empty() && waiting.is_some() {
        *step = waiting?;
        return None;
    }
    let before = env.free();
    let (mut removed, mut errors) = (0usize, Vec::new());
    for unit in &go {
        match delete(env, unit) {
            Ok(Removal::Done) => removed += 1,
            Ok(Removal::Stopped) => {
                step.skipped = Some(Skip::Stopped);
                break;
            }
            Err(e) => errors.push(format!("{}: {e}", unit[0].0.display())),
        }
    }
    step.freed_measured = if removed == 0 && errors.is_empty() {
        Some(0)
    } else {
        delta(before, env.free())
    };
    errors.truncate(5);
    errors.insert(0, format!("{removed} stale builds removed"));
    step.detail = errors.join("\n");
    waiting
}

/// The paths of a unit that are not inside another of its paths, with what they are now.
fn outermost(unit: &[(PathBuf, Identity)]) -> impl Iterator<Item = Unit> {
    unit.iter()
        .filter(|(p, _)| !unit.iter().any(|(q, _)| p != q && p.starts_with(q)))
        .map(|(p, (dev, ino))| Unit {
            path: p.to_string_lossy().into_owned(),
            dev: *dev as u64,
            ino: *ino,
        })
}

fn list(step: &mut StepResult, doomed: &[Vec<(PathBuf, Identity)>]) {
    step.units = doomed.iter().flat_map(|u| outermost(u)).collect();
    step.paths = step.units.iter().map(|u| u.path.clone()).collect();
}

/// A `.git` at or inside `path`: a clone or worktree someone put there. Unreadable counts.
fn holds_git(path: &Path) -> bool {
    path.file_name() == Some(".git".as_ref())
        || (is_real_dir(path) && nested_git(path, &[]) != Ok(false))
}

/// The folders of `profile` searched for one before the cap: unit by unit, so a large
/// `build/` does not pass the search limit.
fn profile_holds_git(profile: &Path) -> bool {
    children(profile)
        .iter()
        .any(|entry| match entry.file_name().and_then(|n| n.to_str()) {
            Some("build") => children(entry)
                .iter()
                .any(|c| children(c).iter().any(|unit| holds_git(unit))),
            Some("incremental") => children(entry).iter().any(|s| holds_git(s)),
            _ => holds_git(entry),
        })
}

fn identified(paths: &[PathBuf]) -> Option<Vec<(PathBuf, Identity)>> {
    paths
        .iter()
        .map(|p| Some((p.clone(), identity(p).ok()?)))
        .collect()
}

/// The trim alone does not bound growth: over the cap and idle, the largest profile goes.
/// Its folder and lock files stay, so a cargo waiting on a lock keeps waiting on the same one.
fn cap(run: &mut Run, checkout: &Path, target: &Path, profiles: &[PathBuf], idle: bool) {
    let env = run.env;
    if env.rust_cap_above == u64::MAX {
        return;
    }
    let over = du_each(&env.tools, &[&target.to_path_buf()], DU_TIMEOUT)
        .is_ok_and(|(size, _)| size.is_some_and(|s| s > env.rust_cap_above));
    if !over {
        return;
    }
    let all: Vec<&PathBuf> = profiles.iter().collect();
    let Ok((_, sizes)) = du_each(&env.tools, &all, DU_TIMEOUT) else {
        return;
    };
    let Some((_, profile)) = sizes.iter().zip(profiles).max_by_key(|(size, _)| **size) else {
        return;
    };
    let mut step = StepResult {
        kind: StepKind::RustCap,
        freed_measured: None,
        detail: String::new(),
        skipped: (!idle).then_some(Skip::RecentlyBuilt),
        paths: vec![profile.to_string_lossy().into_owned()],
        entry: None,
        units: Vec::new(),
    };
    let doomed = fingerprints_first(profile);
    step.skipped = step
        .skipped
        .or_else(|| busy(env, checkout))
        .or_else(|| profile_holds_git(profile).then_some(Skip::NestedRepo))
        .or_else(|| {
            // Our own lock files are open here, so each entry is asked for, not the folder.
            let paths: Vec<&Path> = doomed.iter().map(PathBuf::as_path).collect();
            match ProcessCwds::open_files(&env.tools).any_inside(&paths) {
                Some(false) => None,
                Some(true) => Some(Skip::InUse),
                None => Some(Skip::ProcessesUnreadable),
            }
        })
        .or_else(|| (run.dry_run || !env.rust_cap_live).then_some(Skip::DryRun));
    if step.skipped.is_none() {
        let before = env.free();
        let mut errors = Vec::new();
        for path in &doomed {
            let done = identity(path).and_then(|id| delete(env, &[(path.clone(), id)]));
            match done {
                Ok(Removal::Done) => {}
                Ok(Removal::Stopped) => {
                    step.skipped = Some(Skip::Stopped);
                    break;
                }
                // Already gone with an earlier entry.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => errors.push(format!("{}: {e}", path.display())),
            }
        }
        errors.truncate(5);
        step.detail = errors.join("\n");
        step.freed_measured = delta(before, env.free());
    }
    run.steps.push(step);
}

/// Everything in `profile` but its lock files. Fingerprints go first: a build without one is
/// built again, while one that outlives its outputs can pass for fresh.
fn fingerprints_first(profile: &Path) -> Vec<PathBuf> {
    let mut out = vec![profile.join(".fingerprint")];
    out.extend(
        children(&profile.join("build"))
            .into_iter()
            .flat_map(|c| children(&c))
            .map(|u| u.join("fingerprint")),
    );
    out.retain(|p| is_real_dir(p));
    let rest = children(profile).into_iter().filter(|e| {
        e.file_name() != Some(".fingerprint".as_ref())
            && !LOCKS.iter().any(|l| e.file_name() == Some(l.as_ref()))
    });
    out.extend(rest);
    out
}

/// Newest file write anywhere in `dir`; `None` when any of it cannot be read.
fn last_write(dir: &Path) -> Option<i64> {
    let mut newest = 0;
    for entry in fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let path = entry.path();
        newest = newest.max(if entry.file_type().ok()?.is_dir() {
            last_write(&path)?
        } else {
            mtime_ms(&path)?
        });
    }
    Some(newest)
}

/// The paths of one unit, deleted in order.
fn delete(env: &Env, unit: &[(PathBuf, Identity)]) -> std::io::Result<Removal> {
    for (path, checked) in unit {
        if (env.stopped)() {
            return Ok(Removal::Stopped);
        }
        if is_real_dir(path) {
            if remove_tree(path, *checked, &*env.stopped)? == Removal::Stopped {
                return Ok(Removal::Stopped);
            }
        } else {
            remove_file(path, *checked)?;
        }
    }
    Ok(Removal::Done)
}

/// Newest write inside `path`, itself included; `None` when any of it cannot be read.
fn newest(path: &Path) -> Option<i64> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_dir() {
        return mtime_ms(path);
    }
    let mut files = None;
    for entry in fs::read_dir(path).ok()? {
        files = files.max(Some(newest(&entry.ok()?.path())?));
    }
    files.or_else(|| mtime_ms(path))
}

/// A build of one crate: what it was built from and as, and where it lives.
struct Build {
    key: String,
    newest: i64,
    paths: Vec<PathBuf>,
}

/// What this profile can lose now.
fn stale(profile: &Path, now: i64) -> Vec<Vec<PathBuf>> {
    let old = |t: i64| now - t > STALE_MS;
    let mut out: Vec<Vec<PathBuf>> = children(&profile.join("incremental"))
        .into_iter()
        .filter(|d| is_real_dir(d) && newest(d).is_some_and(old))
        .map(|d| vec![d])
        .collect();
    let mut groups: HashMap<String, Vec<Build>> = HashMap::new();
    for unit in units(profile).into_iter().chain(old_layout_units(profile)) {
        groups.entry(unit.key.clone()).or_default().push(unit);
    }
    for mut group in groups.into_values() {
        group.sort_by_key(|u| std::cmp::Reverse(u.newest));
        out.extend(
            group
                .into_iter()
                .skip(1)
                .filter(|u| old(u.newest))
                .map(|u| u.paths),
        );
    }
    out
}

/// Cargo's `build/<crate>/<hash>/{fingerprint,out}` layout.
fn units(profile: &Path) -> Vec<Build> {
    children(&profile.join("build"))
        .into_iter()
        .filter(|c| is_real_dir(c))
        .flat_map(|c| children(&c))
        .filter(|u| is_real_dir(u))
        .filter_map(|dir| {
            let name = dir.parent()?.file_name()?.to_string_lossy().into_owned();
            Some(Build {
                key: format!("{name} {}", identity_of(&dir.join("fingerprint"))?),
                newest: newest(&dir)?,
                paths: vec![dir.join("fingerprint"), dir],
            })
        })
        .collect()
}

/// The older layout: `.fingerprint/<name>-<hash>`, `deps/*-<hash>.*`, `build/<name>-<hash>`.
fn old_layout_units(profile: &Path) -> Vec<Build> {
    let deps = children(&profile.join("deps"));
    children(&profile.join(".fingerprint"))
        .into_iter()
        .filter(|d| is_real_dir(d))
        .filter_map(|print| {
            let dir_name = print.file_name()?.to_str()?.to_owned();
            let (name, hash) = dir_name.rsplit_once('-')?;
            if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let suffix = format!("-{hash}");
            let mut paths: Vec<PathBuf> = deps
                .iter()
                .filter(|p| {
                    let file = p.file_name().unwrap_or_default().to_string_lossy();
                    file.split('.').next().is_some_and(|s| s.ends_with(&suffix))
                })
                .cloned()
                .collect();
            let script = profile.join("build").join(&dir_name);
            if is_real_dir(&script) {
                paths.push(script);
            }
            let key = format!("{name} {}", identity_of(&print)?);
            // The fingerprint goes first: without it cargo builds the unit again.
            paths.insert(0, print);
            let newest = paths
                .iter()
                .map(|p| newest(p))
                .collect::<Option<Vec<_>>>()?;
            Some(Build {
                key,
                newest: newest.into_iter().max()?,
                paths,
            })
        })
        .collect()
}

/// What makes two fingerprints builds of the same thing. The compiler and the dependency
/// hashes are left out: a change in them is what supersedes a build. A build-script run
/// records no source path, features or profile, so nothing tells two of them apart.
fn identity_of(fingerprint: &Path) -> Option<String> {
    let files: Vec<PathBuf> = children(fingerprint)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(files.first()?).ok()?).ok()?;
    let names: Vec<_> = files.iter().filter_map(|f| f.file_name()).collect();
    let fields = [
        "target",
        "path",
        "profile",
        "features",
        "compile_kind",
        "rustflags",
    ];
    let mut key = format!("{names:?}");
    for field in fields {
        // A shape this code does not know is never grouped: cargo may have renamed it.
        key.push_str(&format!(" {}", json.get(field)?));
    }
    if json["path"].as_u64().unwrap_or(0) == 0 {
        return None;
    }
    Some(key)
}
