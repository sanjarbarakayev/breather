/// Puts a fake shell tool at `path` without creating a new executable. macOS assesses each new
/// one on its first run (~0.3 s, one at a time), which stalls tests under load for seconds.
pub fn fake_script(path: &std::path::Path, body: &str) {
    let mut side = path.as_os_str().to_owned();
    side.push(".body");
    std::fs::write(side, format!("{body}\n")).unwrap();
    let _ = std::fs::remove_file(path);
    let shared = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testing/fake-script.sh");
    std::os::unix::fs::symlink(shared, path).unwrap();
}
