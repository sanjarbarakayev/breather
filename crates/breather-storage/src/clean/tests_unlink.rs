use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use super::unlink::{self, MAX_DEPTH, Removal, identity, same_volume};

/// Deletes what is at `path` now, as if it had just been checked.
fn remove_tree(path: &Path, stop: &dyn Fn() -> bool) -> std::io::Result<Removal> {
    unlink::remove_tree(path, identity(path)?, stop)
}

#[test]
fn another_folder_at_the_checked_path_is_left_alone() {
    let (_tmp, root) = temp();
    let tree = root.join("tree");
    std::fs::create_dir(&tree).unwrap();
    let checked = identity(&tree).unwrap();
    // Swapped in after the checks, under the same name.
    std::fs::rename(&tree, root.join("moved")).unwrap();
    std::fs::create_dir(&tree).unwrap();
    std::fs::write(tree.join("keep"), "mine").unwrap();

    assert!(unlink::remove_tree(&tree, checked, &|| false).is_err());
    assert!(tree.join("keep").exists() && root.join("moved").exists());
}

fn temp() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    (tmp, root)
}

fn open_fds() -> usize {
    std::fs::read_dir("/dev/fd").unwrap().count()
}

#[test]
fn removes_a_tree_without_following_its_symlinks() {
    let (_tmp, root) = temp();
    let outside = root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), "mine").unwrap();
    let tree = root.join("tree");
    std::fs::create_dir_all(tree.join("a/b")).unwrap();
    std::fs::write(tree.join("a/b/f"), "x").unwrap();
    symlink(&outside, tree.join("a/link")).unwrap();
    symlink(outside.join("keep"), tree.join("file-link")).unwrap();

    assert_eq!(remove_tree(&tree, &|| false).unwrap(), Removal::Done);
    assert!(!tree.exists());
    assert_eq!(
        std::fs::read_to_string(outside.join("keep")).unwrap(),
        "mine"
    );
}

#[test]
fn a_symlinked_component_fails_before_anything_goes() {
    let (_tmp, root) = temp();
    let real = root.join("real");
    std::fs::create_dir_all(real.join("target/sub")).unwrap();
    // Swapped in after the checks: the same path now runs through a symlink.
    symlink(&real, root.join("swapped")).unwrap();
    for path in [root.join("swapped/target"), root.join("swapped/target/sub")] {
        assert!(remove_tree(&path, &|| false).is_err(), "{path:?}");
    }
    let link = root.join("link-to-target");
    symlink(real.join("target"), &link).unwrap();
    assert!(remove_tree(&link, &|| false).is_err());
    assert!(real.join("target/sub").exists());
}

#[test]
fn stops_between_entries() {
    let (_tmp, root) = temp();
    let tree = root.join("tree");
    for n in 0..5 {
        std::fs::create_dir_all(tree.join(format!("d{n}"))).unwrap();
    }
    let calls = std::cell::Cell::new(0);
    let stop = || {
        calls.set(calls.get() + 1);
        calls.get() > 2
    };
    assert_eq!(remove_tree(&tree, &stop).unwrap(), Removal::Stopped);
    assert!(tree.exists());
    assert_eq!(std::fs::read_dir(&tree).unwrap().count(), 3);
}

fn set_flags(path: &Path, flags: u32) {
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: `c` is a valid C string naming a file of this test.
    assert_eq!(unsafe { libc::chflags(c.as_ptr(), flags) }, 0);
}

#[test]
fn a_locked_file_is_named_by_its_relative_path() {
    let (_tmp, root) = temp();
    let tree = root.join("tree");
    let locked = tree.join("sub/locked.bin");
    std::fs::create_dir_all(locked.parent().unwrap()).unwrap();
    std::fs::write(&locked, "x").unwrap();
    set_flags(&locked, libc::UF_IMMUTABLE);

    let err = remove_tree(&tree, &|| false).unwrap_err().to_string();
    set_flags(&locked, 0);
    assert!(err.starts_with("sub/locked.bin: "), "{err}");
    assert!(err.contains("locked or protected"), "{err}");
    assert!(locked.exists());
}

/// The fd count is process-wide and other tests open files meanwhile, so this one runs alone
/// in a child of the test binary.
#[test]
fn folders_past_the_depth_cap_fail_without_leaking_fds() {
    const ALONE: &str = "BREATHER_FD_LEAK_CHILD";
    if std::env::var_os(ALONE).is_none() {
        let name = concat!(
            module_path!(),
            "::folders_past_the_depth_cap_fail_without_leaking_fds"
        );
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", name.split_once("::").unwrap().1])
            .env(ALONE, "1")
            .stdout(std::process::Stdio::piped());
        let out = crate::spawn::spawn(&mut cmd)
            .unwrap()
            .wait_with_output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{said}");
        assert!(said.contains("1 passed"), "{said}");
        return;
    }
    let (_tmp, root) = temp();
    let tree = root.join("tree");
    let deep: PathBuf = (0..=MAX_DEPTH).fold(tree.clone(), |p, _| p.join("d"));
    std::fs::create_dir_all(&deep).unwrap();
    let before = open_fds();

    let err = remove_tree(&tree, &|| false).unwrap_err().to_string();
    assert!(
        err.contains(&format!("nested deeper than {MAX_DEPTH}")),
        "{err}"
    );
    assert!(err.starts_with("d/d/d/"), "{err}");
    assert_eq!(open_fds(), before);
    assert!(deep.exists());

    let shallow = root.join("shallow");
    let ok: PathBuf = (0..MAX_DEPTH).fold(shallow.clone(), |p, _| p.join("d"));
    std::fs::create_dir_all(&ok).unwrap();
    assert_eq!(remove_tree(&shallow, &|| false).unwrap(), Removal::Done);
    assert_eq!(open_fds(), before);
}

#[test]
fn another_volume_is_never_entered() {
    assert!(same_volume(7, 7).is_ok());
    let err = same_volume(7, 8).unwrap_err().to_string();
    assert_eq!(err, "another volume is mounted here");
    // `/dev` is devfs, mounted on the root volume: refused before any entry is read.
    // `stop` would end the walk at the first entry even if it were not.
    let err = remove_tree(Path::new("/dev"), &|| true)
        .unwrap_err()
        .to_string();
    assert_eq!(err, "another volume is mounted here");
}
