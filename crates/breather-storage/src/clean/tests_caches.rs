use std::path::Path;

use super::tests::{GB, Lab, age, lab, step};
use super::*;
use crate::facts::tests::write;
use crate::report::{CategoryKind, Skip, StepKind};

fn fake_uv(lab: &Lab, frees_to: u64) {
    let cache = lab.home.join(".cache/uv");
    write(&cache.join("wheels/a.whl"), "wheel");
    lab.fake(
        "uv",
        &format!(
            "case \"$1 $2\" in\n  'cache dir') echo '{}' ;;\n  'cache prune') touch '{}/uv'; {} ;;\nesac",
            cache.display(),
            lab.marks.display(),
            lab.frees_to(frees_to)
        ),
    );
}

/// Browser folders named like Playwright's: `<family>-<revision>`.
fn browsers(env: &Env, names: &[&str]) {
    for n in names {
        write(&env.playwright_browsers.join(n).join("chrome"), "binary");
    }
}

fn stremio_entry(env: &Env, name: &str, old: bool) -> std::path::PathBuf {
    let dir = env.stremio_cache.join(name);
    write(&dir.join("piece"), "data");
    if old {
        age(&dir);
    }
    dir
}

fn names(paths: &[String]) -> Vec<String> {
    let mut v: Vec<String> = paths
        .iter()
        .filter_map(|p| Path::new(p).file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn uv_cache_prune_is_measured() {
    let lab = lab();
    fake_uv(&lab, 12 * GB);

    let dry = clean(&lab.env(), true);
    assert_eq!(
        step(&dry, StepKind::UvCachePrune).skipped,
        Some(Skip::DryRun)
    );
    assert!(!lab.marked("uv"));

    let r = clean(&lab.env(), false);
    let s = step(&r, StepKind::UvCachePrune);
    assert!(lab.marked("uv"));
    assert_eq!(s.skipped, None);
    assert_eq!(s.freed_measured, Some(2 * GB as i64));
}

#[test]
fn uv_missing_skips_its_step() {
    let lab = lab();
    let r = clean(&lab.env(), false);
    assert_eq!(
        step(&r, StepKind::UvCachePrune).skipped,
        Some(Skip::MissingTool { tool: "uv".into() })
    );
}

/// A project whose installed playwright-core pins `browsers`, linked from `.links`.
fn project(lab: &Lab, env: &Env, name: &str, browsers: &[(&str, &str)]) -> std::path::PathBuf {
    let core = lab
        .home
        .join("dev")
        .join(name)
        .join("node_modules/playwright-core");
    let list: Vec<serde_json::Value> = browsers
        .iter()
        .map(|(n, r)| serde_json::json!({"name": n, "revision": r, "installByDefault": true}))
        .collect();
    write(
        &core.join("browsers.json"),
        &serde_json::json!({ "browsers": list }).to_string(),
    );
    write(
        &env.playwright_browsers.join(".links").join(name),
        &core.to_string_lossy(),
    );
    core
}

#[test]
fn playwright_keeps_every_revision_a_live_project_pins() {
    let lab = lab();
    let env = lab.env();
    browsers(
        &env,
        &[
            "chromium-1050",
            "chromium-1100",
            "chromium-1140",
            "chromium_headless_shell-1140",
            "firefox-1400",
            "ffmpeg-1010",
        ],
    );
    project(
        &lab,
        &env,
        "old-app",
        &[("chromium", "1100"), ("ffmpeg", "1010")],
    );
    project(
        &lab,
        &env,
        "new-app",
        &[("chromium", "1140"), ("chromium-headless-shell", "1140")],
    );
    // A project that is gone no longer holds its revision.
    let gone = project(&lab, &env, "gone-app", &[("chromium", "1050")]);
    std::fs::remove_dir_all(gone.parent().unwrap().parent().unwrap()).unwrap();

    let dry = clean(&env, true);
    let s = step(&dry, StepKind::PlaywrightBrowsers);
    assert_eq!(s.skipped, Some(Skip::DryRun));
    assert_eq!(names(&s.paths), vec!["chromium-1050", "firefox-1400"]);
    assert!(env.playwright_browsers.join("chromium-1050").exists());

    let r = clean(&env, false);
    let s = step(&r, StepKind::PlaywrightBrowsers);
    assert_eq!(names(&s.paths), vec!["chromium-1050", "firefox-1400"]);
    for kept in [
        "chromium-1100",
        "chromium-1140",
        "chromium_headless_shell-1140",
        "ffmpeg-1010",
        ".links",
    ] {
        assert!(env.playwright_browsers.join(kept).exists(), "{kept}");
    }
}

#[test]
fn playwright_is_skipped_when_a_live_link_cannot_be_read() {
    let lab = lab();
    let env = lab.env();
    browsers(&env, &["chromium-1050", "chromium-1140"]);
    let core = project(&lab, &env, "app", &[("chromium", "1140")]);
    write(&core.join("browsers.json"), "{ not json");

    let r = clean(&env, false);
    assert_eq!(
        step(&r, StepKind::PlaywrightBrowsers).skipped,
        Some(Skip::PlaywrightLinksUnreadable)
    );
    assert!(env.playwright_browsers.join("chromium-1050").exists());

    // No `.links` at all: nothing says what is in use, so nothing goes.
    std::fs::remove_dir_all(env.playwright_browsers.join(".links")).unwrap();
    let r = clean(&env, false);
    assert_eq!(
        step(&r, StepKind::PlaywrightBrowsers).skipped,
        Some(Skip::PlaywrightLinksUnreadable)
    );
    assert!(env.playwright_browsers.join("chromium-1050").exists());
}

#[test]
fn stremio_cache_drops_idle_entries_only_while_stremio_is_closed() {
    let lab = lab();
    lab.fake("pgrep", "echo 4242");
    let env = lab.env();
    let old = stremio_entry(&env, "aaaa", true);
    let fresh = stremio_entry(&env, "bbbb", false);

    let running = clean(&env, false);
    assert_eq!(
        step(&running, StepKind::StremioCache).skipped,
        Some(Skip::AppRunning {
            app: "Stremio".into()
        })
    );
    assert!(old.exists());

    lab.fake("pgrep", "exit 1");
    let env = lab.env();
    let dry = clean(&env, true);
    assert_eq!(
        names(&step(&dry, StepKind::StremioCache).paths),
        vec!["aaaa"]
    );
    assert!(old.exists());

    let r = clean(&env, false);
    assert_eq!(names(&step(&r, StepKind::StremioCache).paths), vec!["aaaa"]);
    assert!(!old.exists());
    assert!(fresh.exists());
}

#[test]
fn stremio_needs_pgrep_to_know_it_is_closed() {
    let lab = lab();
    let env = lab.env();
    let old = stremio_entry(&env, "aaaa", true);
    let r = clean(&env, false);
    assert_eq!(
        step(&r, StepKind::StremioCache).skipped,
        Some(Skip::MissingTool {
            tool: "pgrep".into()
        })
    );
    assert!(old.exists());
}

#[test]
fn new_cache_steps_obey_the_40gb_stop() {
    let lab = lab();
    fake_uv(&lab, 50 * GB);
    lab.fake("pgrep", "exit 1");
    let env = lab.env();
    browsers(&env, &["chromium-1100", "chromium-1140"]);
    let old = stremio_entry(&env, "aaaa", true);
    lab.set_free(50 * GB);

    let r = clean(&env, false);

    for kind in [
        StepKind::UvCachePrune,
        StepKind::PlaywrightBrowsers,
        StepKind::StremioCache,
    ] {
        assert_eq!(step(&r, kind).skipped, Some(Skip::EnoughFree), "{kind:?}");
    }
    assert!(!lab.marked("uv"));
    assert!(env.playwright_browsers.join("chromium-1100").exists());
    assert!(old.exists());
}

#[test]
fn scan_sizes_uv_playwright_and_stremio() {
    let lab = lab();
    fake_uv(&lab, 10 * GB);
    let env = lab.env();
    browsers(&env, &["chromium-1140"]);
    stremio_entry(&env, "aaaa", false);

    let r = scan(&env);

    for kind in [
        CategoryKind::UvCache,
        CategoryKind::PlaywrightBrowsers,
        CategoryKind::StremioCache,
    ] {
        let c = r
            .categories
            .iter()
            .find(|c| c.kind == kind)
            .unwrap_or_else(|| panic!("no {kind:?} in {:#?}", r.categories));
        assert_eq!(c.skipped, None, "{kind:?}");
        assert!(c.size_estimate.is_some_and(|s| s > 0), "{kind:?}: {c:?}");
    }
}

#[test]
fn playwright_is_not_counted_again_inside_library_caches() {
    let lab = lab();
    let env = lab.env();
    write(
        &env.playwright_browsers.join("chromium-1140/chrome"),
        &"x".repeat(400 * 1024),
    );
    write(&env.library_caches.join("other/app.cache"), "small");

    let r = scan(&env);
    let size = |kind| {
        r.categories
            .iter()
            .find(|c| c.kind == kind)
            .and_then(|c| c.size_estimate)
            .unwrap_or_else(|| panic!("{kind:?} unsized"))
    };
    assert!(size(CategoryKind::PlaywrightBrowsers) >= 400 * 1024);
    assert!(
        size(CategoryKind::LibraryCaches) < 100 * 1024,
        "{}",
        size(CategoryKind::LibraryCaches)
    );
}
