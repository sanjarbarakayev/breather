mod common;

use std::path::Path;
use std::process::Command;

use common::{Daemon, GREEN};

fn breather(home: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_breather"))
        .args(args)
        .env("BREATHER_HOME", home)
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn hide_and_unhide_a_repo_round_trip() {
    let d = Daemon::start(GREEN);
    let home = d.home();
    let (code, out, _) = breather(home, &["inbox"]);
    assert_eq!(code, Some(0));
    assert!(!out.contains("hidden repos"), "{out}");

    let (code, out, err) = breather(home, &["inbox", "hide", "Acme/Shop"]);
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(out, "Acme/Shop: hidden from the Inbox\n");
    breather(home, &["inbox", "hide", "o/r"]);
    let (_, out, _) = breather(home, &["inbox"]);
    assert!(out.ends_with("hidden repos: Acme/Shop, o/r\n"), "{out}");

    let (code, out, _) = breather(home, &["inbox", "unhide", "acme/shop"]);
    assert_eq!(code, Some(0));
    assert_eq!(out, "acme/shop: shown in the Inbox again\n");
    let (_, out, _) = breather(home, &["inbox"]);
    assert!(out.ends_with("hidden repos: o/r\n"), "{out}");

    let (code, _, err) = breather(home, &["inbox", "hide", "not-a-repo"]);
    assert_ne!(code, Some(0));
    assert!(err.contains("owner/name"), "{err}");
    let (code, _, _) = breather(home, &["inbox", "hide"]);
    assert_eq!(code, Some(2));
}
