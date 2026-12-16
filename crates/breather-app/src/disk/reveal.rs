//! "Show in Finder": `/usr/bin/open -R <path>`, the path a separate argument, never
//! through a shell. A path that is gone opens its nearest existing parent instead.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

const OPEN: &str = "/usr/bin/open";

/// What to run: the program, its arguments, and whether the path itself was gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reveal {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub gone: bool,
}

/// `-R` selects the path in its folder; a gone path opens the nearest folder that exists.
pub fn plan(path: &Path, exists: impl Fn(&Path) -> bool) -> Option<Reveal> {
    // A relative path could start with `-` and be read by `open` as an option.
    if !path.is_absolute() {
        return None;
    }
    if exists(path) {
        return Some(Reveal {
            program: OPEN.into(),
            args: vec!["-R".into(), path.as_os_str().to_owned()],
            gone: false,
        });
    }
    let parent = path.ancestors().skip(1).find(|p| exists(p))?;
    // `-R` here too: plain `open` would launch a parent that is an app bundle.
    Some(Reveal {
        program: OPEN.into(),
        args: vec!["-R".into(), parent.as_os_str().to_owned()],
        gone: true,
    })
}

/// Runs it on its own thread, so Finder's start never holds the window.
#[cfg(not(test))]
pub fn run(r: Reveal) {
    std::thread::spawn(move || {
        if let Err(e) = std::process::Command::new(&r.program)
            .args(&r.args)
            .status()
        {
            eprintln!("breather-app: revealing in Finder failed: {e}");
        }
    });
}

#[cfg(test)]
thread_local! {
    static RAN: std::cell::RefCell<Vec<Reveal>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Tests never start Finder: the plan is recorded instead.
#[cfg(test)]
pub fn run(r: Reveal) {
    RAN.with(|ran| ran.borrow_mut().push(r));
}

#[cfg(test)]
pub fn ran() -> Vec<Reveal> {
    RAN.with(|ran| ran.borrow().clone())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::plan;

    #[test]
    fn an_existing_path_is_selected_and_passed_as_its_own_argument() {
        let path = Path::new("/Users/me/dev/my app; rm -rf ~/node_modules");
        let r = plan(path, |_| true).expect("a plan");
        assert_eq!(r.program, Path::new("/usr/bin/open"));
        assert_eq!(r.args, ["-R".into(), path.as_os_str().to_owned()]);
        assert!(!r.gone);
    }

    #[test]
    fn a_gone_path_opens_its_nearest_existing_parent() {
        let path = Path::new("/Users/me/dev/web-ui/node_modules");
        let r = plan(path, |p| p == Path::new("/Users/me/dev")).expect("a plan");
        assert_eq!(
            r.args,
            [
                "-R".into(),
                Path::new("/Users/me/dev").as_os_str().to_owned()
            ]
        );
        assert!(r.gone);
        assert_eq!(plan(Path::new("relative/x"), |_| false), None);
    }

    #[test]
    fn a_relative_path_is_never_revealed() {
        assert_eq!(plan(Path::new("-a"), |_| true), None);
        assert_eq!(plan(Path::new("x/y"), |_| true), None);
    }
}
