use std::path::{Path, PathBuf};

use super::tests::{Lab, lab};
use super::*;
use crate::facts::tests::{git, write};
use crate::report::{Category, CategoryEntry, CategoryKind, Skip};
use crate::tools::Tool;

/// The real plutil beside the lab's fake tools, and one installed app.
pub(super) fn with_app(lab: &Lab, id: &str, name: &str) -> PathBuf {
    let real = crate::tools::Tools::resolve();
    let plutil = real.path(Tool::Plutil).expect("plutil on macOS");
    let _ = std::os::unix::fs::symlink(plutil, lab.bin.join("plutil"));
    let apps = lab.fx.root.join("apps");
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
         <key>CFBundleIdentifier</key><string>{id}</string>\
         <key>CFBundleName</key><string>{name}</string></dict></plist>\n"
    );
    write(
        &apps.join(format!("{name}.app/Contents/Info.plist")),
        &plist,
    );
    apps
}

pub(super) fn category(r: &Report, kind: CategoryKind) -> &Category {
    r.categories
        .iter()
        .find(|c| c.kind == kind)
        .unwrap_or_else(|| panic!("no {kind:?} in {:#?}", r.categories))
}

pub(super) fn entry<'a>(c: &'a Category, path: &Path) -> &'a CategoryEntry {
    let path = path.to_string_lossy();
    c.entries
        .iter()
        .find(|e| e.path == path)
        .unwrap_or_else(|| panic!("no entry {path} in {:#?}", c.entries))
}

fn sum(c: &Category) -> u64 {
    c.entries.iter().filter_map(|e| e.size).sum()
}

#[test]
fn build_output_entries_follow_git() {
    let lab = lab();
    let main = &lab.fx.main;
    write(&main.join("node_modules/a/index.js"), &"x".repeat(9000));
    // Tracked, not ignored.
    write(&main.join("dist/app.js"), "built");
    git(main, &["add", "dist/app.js"]);
    git(main, &["commit", "-q", "-m", "dist"]);

    let r = scan(&lab.env());
    let c = category(&r, CategoryKind::BuildOutput);
    let modules = entry(c, &main.join("node_modules"));
    assert_eq!(modules.label, "acme/node_modules");
    assert!(modules.removable, "{modules:?}");
    assert_eq!(modules.blocked, None);
    assert!(modules.size.is_some_and(|s| s > 0));
    // The repo's activity, from the main checkout's row.
    let main_row = super::tests::row(&r, main);
    assert_eq!(modules.touched_ms, main_row.last_active_ms);
    let dist = entry(c, &main.join("dist"));
    assert!(!dist.removable);
    assert_eq!(dist.blocked, Some(Skip::Tracked));
    assert_eq!(c.size_estimate, Some(sum(c)));
}

#[test]
fn force_added_files_make_an_ignored_folder_tracked() {
    let lab = lab();
    let main = &lab.fx.main;
    write(&main.join("node_modules/patched.js"), "kept on purpose");
    git(main, &["add", "-f", "node_modules/patched.js"]);
    git(main, &["commit", "-q", "-m", "patch"]);

    let r = scan(&lab.env());
    let e = entry(
        category(&r, CategoryKind::BuildOutput),
        &main.join("node_modules"),
    );
    assert_eq!(e.blocked, Some(Skip::Tracked));
}

#[test]
fn library_cache_entries_name_their_app() {
    let lab = lab();
    let apps = with_app(&lab, "com.Example.Notes", "Notes");
    let mut env = lab.env();
    env.app_dirs = vec![apps];
    let caches = &env.library_caches;
    write(&caches.join("com.example.notes/db"), &"n".repeat(20_000));
    write(&caches.join("plain/blob"), "p");
    write(&caches.join("ms-playwright/chromium-1/chrome"), "browser");
    write(&caches.join(".DS_Store"), "f");

    let r = scan(&env);
    let c = category(&r, CategoryKind::LibraryCaches);
    let notes = entry(c, &caches.join("com.example.notes"));
    assert_eq!(notes.label, "Notes");
    assert!(notes.removable);
    assert!(notes.touched_ms.is_some());
    assert_eq!(entry(c, &caches.join("plain")).label, "plain");
    let file = entry(c, &caches.join(".DS_Store"));
    assert_eq!(file.blocked, Some(Skip::NotADirectory));
    assert!(c.entries.iter().all(|e| !e.path.contains("ms-playwright")));
    // Largest first, and the total is the entries' sum.
    assert_eq!(c.entries[0].path, notes.path);
    assert_eq!(c.size_estimate, Some(sum(c)));
}

#[test]
fn derived_data_entries_are_named_by_project() {
    let lab = lab();
    let env = lab.env();
    let project = env.derived_data.join("MyApp-abcdefghijkl");
    write(&project.join("Build/Products/app"), "binary");
    write(&env.derived_data.join("ModuleCache.noindex/x"), "m");

    let r = scan(&env);
    let c = category(&r, CategoryKind::DerivedData);
    let e = entry(c, &project);
    assert_eq!(e.label, "MyApp");
    assert!(e.removable);
    assert_eq!(
        entry(c, &env.derived_data.join("ModuleCache.noindex")).label,
        "ModuleCache.noindex"
    );
    assert_eq!(c.size_estimate, Some(sum(c)));
}

#[test]
fn an_entry_in_use_is_not_removable() {
    let lab = lab();
    let env = lab.env();
    let busy = env.library_caches.join("busy");
    write(&busy.join("sub/file"), "x");
    lab.set_procs(&[&busy.join("sub")]);

    let r = scan(&env);
    let e = entry(category(&r, CategoryKind::LibraryCaches), &busy);
    assert_eq!(e.blocked, Some(Skip::InUse));
    assert!(!e.removable);
}

#[test]
fn other_categories_have_no_entries() {
    let lab = lab();
    let r = scan(&lab.env());
    for c in &r.categories {
        let listed = matches!(
            c.kind,
            CategoryKind::BuildOutput | CategoryKind::LibraryCaches | CategoryKind::DerivedData
        );
        assert!(listed || c.entries.is_empty(), "{c:?}");
    }
}

#[test]
fn derived_labels_drop_the_hash() {
    assert_eq!(entries::derived_label("My-App-abc123"), "My-App");
    assert_eq!(entries::derived_label("Plain"), "Plain");
    assert_eq!(entries::derived_label("-x"), "-x");
}
