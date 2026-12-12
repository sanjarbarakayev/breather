use std::fs;
use std::path::{Component, Path, PathBuf};

/// Name of the repository holding `cwd`. A linked worktree (its `.git` is a file)
/// resolves to its main repository, so every worktree of a repo shares one name.
pub fn project_of(cwd: &str) -> Option<String> {
    let dir = Path::new(cwd)
        .ancestors()
        .find(|dir| dir.join(".git").exists())?;
    let git = dir.join(".git");
    let repo = if git.is_file() {
        main_repo_dir(dir, &git)
    } else {
        None
    };
    repo.as_deref()
        .unwrap_or(dir)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
}

fn main_repo_dir(dir: &Path, git_file: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(git_file).ok()?;
    let gitdir = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    let gitdir = normalize(&dir.join(gitdir));
    let common = match fs::read_to_string(gitdir.join("commondir")) {
        Ok(rel) => normalize(&gitdir.join(rel.trim())),
        // `<repo>/.git/worktrees/<name>` without a commondir file.
        Err(_) => {
            let worktrees = gitdir.parent()?;
            (worktrees.file_name()? == "worktrees")
                .then(|| worktrees.parent())??
                .to_path_buf()
        }
    };
    if common.file_name()? == ".git" {
        return common.parent().map(Path::to_path_buf);
    }
    // A bare repository such as `breather.git`.
    let name = common.file_name()?.to_str()?;
    name.strip_suffix(".git")
        .filter(|s| !s.is_empty())
        .map(|stripped| common.with_file_name(stripped))
}

/// Resolves `.` and `..` without touching the filesystem.
fn normalize(path: &Path) -> PathBuf {
    path.components().fold(PathBuf::new(), |mut out, c| {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// `<root>/<repo>` with a `.git` dir and a registered worktree named `name`.
    fn repo_with_worktree(root: &Path, repo: &str, name: &str, wt: &Path) -> PathBuf {
        let main = root.join(repo);
        let meta = main.join(".git/worktrees").join(name);
        write(&meta.join("commondir"), "../..\n");
        write(&meta.join("HEAD"), "ref: refs/heads/x\n");
        write(&wt.join(".git"), &format!("gitdir: {}\n", meta.display()));
        main
    }

    fn name(path: &Path) -> Option<String> {
        project_of(path.to_str().unwrap())
    }

    #[test]
    fn plain_repo_and_subdirectory() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("breather");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(repo.join("src/app")).unwrap();
        assert_eq!(name(&repo).as_deref(), Some("breather"));
        assert_eq!(name(&repo.join("src/app")).as_deref(), Some("breather"));
    }

    #[test]
    fn no_repo_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(name(tmp.path()), None);
    }

    #[test]
    fn claude_worktree_inside_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp
            .path()
            .join("breather/.claude/worktrees/sad-fermat-a19705");
        repo_with_worktree(tmp.path(), "breather", "sad-fermat-a19705", &wt);
        assert_eq!(name(&wt).as_deref(), Some("breather"));
        fs::create_dir_all(wt.join("native")).unwrap();
        assert_eq!(name(&wt.join("native")).as_deref(), Some("breather"));
    }

    #[test]
    fn gitbutler_worktree_outside_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join(".gitbutler-worktrees/web-app/feature-x");
        repo_with_worktree(&tmp.path().join("dev"), "web-app", "feature-x", &wt);
        assert_eq!(name(&wt).as_deref(), Some("web-app"));
    }

    #[test]
    fn relative_gitdir_without_commondir() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("app/.git/worktrees/wt")).unwrap();
        write(
            &tmp.path().join("wt/.git"),
            "gitdir: ../app/.git/worktrees/wt\n",
        );
        assert_eq!(name(&tmp.path().join("wt")).as_deref(), Some("app"));
    }

    #[test]
    fn worktree_of_bare_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let meta = tmp.path().join("breather.git/worktrees/main");
        write(&meta.join("commondir"), "../..\n");
        write(
            &tmp.path().join("main/.git"),
            &format!("gitdir: {}\n", meta.display()),
        );
        assert_eq!(name(&tmp.path().join("main")).as_deref(), Some("breather"));
    }

    #[test]
    fn unreadable_git_file_falls_back_to_its_directory() {
        let tmp = tempfile::tempdir().unwrap();
        write(&tmp.path().join("sub/.git"), "not a gitdir line\n");
        assert_eq!(name(&tmp.path().join("sub")).as_deref(), Some("sub"));
    }
}
