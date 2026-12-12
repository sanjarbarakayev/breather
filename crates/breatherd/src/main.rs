#[cfg(target_os = "macos")]
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--resume-leftovers") {
        match breatherd::daemon::resume_leftovers_once() {
            Ok(n) => println!("breatherd: resumed {n} processes left frozen"),
            Err(e) => {
                eprintln!("breatherd: {e:#}");
                std::process::exit(1);
            }
        }
        return;
    }
    if let Err(e) = breatherd::daemon::run() {
        eprintln!("breatherd: {e:#}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("breatherd runs on macOS only");
    std::process::exit(1);
}
