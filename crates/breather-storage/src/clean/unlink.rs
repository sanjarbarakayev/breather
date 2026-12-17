//! Deleting a folder through directory handles: the path to it is opened one component at
//! a time with `O_NOFOLLOW`, and nothing inside is reached through a symlink, another
//! volume, or past `MAX_DEPTH` levels.

use std::ffi::{CStr, CString, OsStr};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Removal {
    Done,
    /// `stop` said so between two entries; what was deleted so far stays deleted.
    Stopped,
}

const DIR_FLAGS: libc::c_int =
    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

/// Folders nested deeper than this are not walked: each level holds an fd open.
pub(super) const MAX_DEPTH: usize = 128;

/// Volume and inode: which folder was checked, whatever its name points at later.
pub(super) type Identity = (libc::dev_t, libc::ino_t);

pub(super) fn identity(path: &Path) -> io::Result<Identity> {
    let m = std::fs::symlink_metadata(path)?;
    Ok((m.dev() as libc::dev_t, m.ino() as libc::ino_t))
}

/// Removes the directory `path`. A symlink in any component of `path`, or `path` itself
/// being a symlink, or no longer being `checked`, fails before anything is deleted. An error
/// inside names the path, relative to `path`, where it happened.
pub(super) fn remove_tree(
    path: &Path,
    checked: Identity,
    stop: &dyn Fn() -> bool,
) -> io::Result<Removal> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "not an absolute folder path");
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(invalid());
    };
    let parent = open_path(parent)?;
    let name = c_name(name)?;
    let dir = open_at(parent.as_raw_fd(), &name)?;
    let st = fstat(dir.as_raw_fd())?;
    if (st.st_dev, st.st_ino) != checked {
        return Err(io::Error::other("replaced since it was checked"));
    }
    let dev = st.st_dev;
    // A volume mounted at the folder itself is not the folder's to remove.
    same_volume(fstat(parent.as_raw_fd())?.st_dev, dev)?;
    let walk = Walk { stop, dev };
    if empty(dir, &walk, &mut Vec::new())? == Removal::Stopped {
        return Ok(Removal::Stopped);
    }
    unlink_at(parent.as_raw_fd(), &name, libc::AT_REMOVEDIR)?;
    Ok(Removal::Done)
}

/// Removes the single file `path`, under the same rules as `remove_tree`. A symlink at
/// `path` is removed itself, never what it points to.
pub(super) fn remove_file(path: &Path, checked: Identity) -> io::Result<()> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a file path",
        ));
    };
    let parent = open_path(parent)?;
    let name = c_name(name)?;
    let st = stat_at(parent.as_raw_fd(), &name)?;
    if (st.st_dev, st.st_ino) != checked {
        return Err(io::Error::other("replaced since it was checked"));
    }
    unlink_at(parent.as_raw_fd(), &name, 0)
}

/// What every level of one delete shares.
struct Walk<'a> {
    stop: &'a dyn Fn() -> bool,
    /// The volume of the removed folder; another one mounted inside is left alone.
    dev: libc::dev_t,
}

/// Opens an absolute folder from `/` down, refusing a symlink at every step.
fn open_path(dir: &Path) -> io::Result<OwnedFd> {
    let mut fd = open_at(libc::AT_FDCWD, c"/")?;
    for c in dir.components() {
        match c {
            Component::RootDir => {}
            Component::Normal(name) => fd = open_at(fd.as_raw_fd(), &c_name(name)?)?,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the path has `.` or `..` in it",
                ));
            }
        }
    }
    Ok(fd)
}

fn c_name(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
}

fn open_at(dir: RawFd, name: &CStr) -> io::Result<OwnedFd> {
    // SAFETY: `name` is a valid C string; the returned fd is owned by the OwnedFd.
    let fd = unsafe { libc::openat(dir, name.as_ptr(), DIR_FLAGS) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a fresh fd nobody else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// A missing entry is not an error: something else removed it first.
fn unlink_at(dir: RawFd, name: &CStr, flags: libc::c_int) -> io::Result<()> {
    // SAFETY: `name` is a valid C string and `dir` an open directory fd.
    if unsafe { libc::unlinkat(dir, name.as_ptr(), flags) } == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    if e.kind() == io::ErrorKind::NotFound {
        Ok(())
    } else {
        Err(e)
    }
}

fn fstat(fd: RawFd) -> io::Result<libc::stat> {
    // SAFETY: a zeroed stat is valid plain data.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `st` is writable storage for one stat and `fd` is open.
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(st)
}

fn stat_at(dir: RawFd, name: &CStr) -> io::Result<libc::stat> {
    // SAFETY: a zeroed stat is valid plain data.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `st` is writable storage for one stat; `name` is a valid C string.
    if unsafe { libc::fstatat(dir, name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(st)
}

/// A folder on `dev`; another volume mounted inside is never walked into.
pub(super) fn same_volume(dev: libc::dev_t, found: libc::dev_t) -> io::Result<()> {
    if found == dev {
        Ok(())
    } else {
        Err(io::Error::other("another volume is mounted here"))
    }
}

/// `e` with the relative path it happened at; a locked file (`uchg`, `schg`) says so.
fn at(rel: &[CString], e: io::Error) -> io::Error {
    let names: Vec<String> = rel
        .iter()
        .map(|n| n.to_string_lossy().into_owned())
        .collect();
    let hint = match e.raw_os_error() {
        Some(libc::EPERM) => " (locked or protected: see chflags)",
        _ => "",
    };
    io::Error::new(e.kind(), format!("{}: {e}{hint}", names.join("/")))
}

/// Closes the stream, and with it the fd it took over.
struct Stream(*mut libc::DIR);

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: the stream came from fdopendir and is closed once.
        unsafe { libc::closedir(self.0) };
    }
}

/// Deletes everything inside the folder `dir`, which sits at `rel` below the removed one.
/// Each level's fd is owned by its `Stream`, so an early return closes every one of them.
fn empty(dir: OwnedFd, walk: &Walk, rel: &mut Vec<CString>) -> io::Result<Removal> {
    let raw = dir.into_raw_fd();
    // SAFETY: `raw` is an open directory fd; the stream takes it over.
    let stream = unsafe { libc::fdopendir(raw) };
    if stream.is_null() {
        let e = io::Error::last_os_error();
        // SAFETY: fdopendir failed, so the fd is still ours to close.
        unsafe { libc::close(raw) };
        return Err(at(rel, e));
    }
    let stream = Stream(stream);
    // SAFETY: the stream is open.
    let fd = unsafe { libc::dirfd(stream.0) };
    for name in names(&stream) {
        if (walk.stop)() {
            return Ok(Removal::Stopped);
        }
        rel.push(name);
        let done = one(fd, walk, rel)?;
        rel.pop();
        if done == Removal::Stopped {
            return Ok(Removal::Stopped);
        }
    }
    Ok(Removal::Done)
}

/// Deletes the last name of `rel`, inside the folder `fd`. Errors at this level get
/// `rel`; those from deeper levels already carry their own path.
fn one(fd: RawFd, walk: &Walk, rel: &mut Vec<CString>) -> io::Result<Removal> {
    let name = rel.last().cloned().unwrap_or_default();
    let st = match stat_at(fd, &name) {
        Ok(st) => st,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Removal::Done),
        Err(e) => return Err(at(rel, e)),
    };
    if st.st_mode & libc::S_IFMT != libc::S_IFDIR {
        unlink_at(fd, &name, 0).map_err(|e| at(rel, e))?;
        return Ok(Removal::Done);
    }
    if rel.len() > MAX_DEPTH {
        let deep = io::Error::other(format!("nested deeper than {MAX_DEPTH} folders"));
        return Err(at(rel, deep));
    }
    let child = open_at(fd, &name).map_err(|e| at(rel, e))?;
    // The opened folder itself: what was stat-ed by name may have been swapped since.
    let found = fstat(child.as_raw_fd()).map_err(|e| at(rel, e))?.st_dev;
    same_volume(walk.dev, found).map_err(|e| at(rel, e))?;
    if empty(child, walk, rel)? == Removal::Stopped {
        return Ok(Removal::Stopped);
    }
    unlink_at(fd, &name, libc::AT_REMOVEDIR).map_err(|e| at(rel, e))?;
    Ok(Removal::Done)
}

/// Every name in the folder but `.` and `..`, read before anything is deleted.
fn names(stream: &Stream) -> Vec<CString> {
    let mut out = Vec::new();
    loop {
        // SAFETY: the stream is open; the entry is read before the next readdir.
        let ent = unsafe { libc::readdir(stream.0) };
        if ent.is_null() {
            return out;
        }
        // SAFETY: d_name is a NUL-terminated name inside the entry.
        let name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) };
        if name != c"." && name != c".." {
            out.push(name.to_owned());
        }
    }
}
