use std::io;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use breather_proto::{Request, Response, read_frame, write_frame};
use tempfile::TempDir;

type Answer = Arc<dyn Fn(&Request) -> Option<Response> + Send + Sync>;

#[derive(Default)]
struct Shared {
    answer: Mutex<Option<Answer>>,
    requests: Mutex<Vec<Request>>,
}

/// A stand-in for breatherd: one request per connection, answered by a closure.
/// `None` from the closure closes the connection without a reply.
pub struct FakeBreatherd {
    _dir: TempDir,
    path: PathBuf,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeBreatherd {
    pub fn start() -> FakeBreatherd {
        let dir = tempfile::Builder::new()
            .prefix("fk")
            .tempdir()
            .expect("temp dir for the fake breatherd");
        let mut fake = FakeBreatherd {
            path: dir.path().join("breatherd.sock"),
            _dir: dir,
            shared: Arc::new(Shared::default()),
            stop: Arc::new(AtomicBool::new(false)),
            handle: None,
        };
        fake.listen();
        fake
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn answer(&self, f: impl Fn(&Request) -> Option<Response> + Send + Sync + 'static) {
        *lock(&self.shared.answer) = Some(Arc::new(f));
    }

    pub fn requests(&self) -> Vec<Request> {
        lock(&self.shared.requests).clone()
    }

    /// Closes the listener and removes the socket file.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }

    /// Listens again on the same path; the answer closure and request log are kept.
    pub fn restart(&mut self) {
        self.stop();
        self.listen();
    }

    fn listen(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let listener = UnixListener::bind(&self.path).expect("bind the fake breatherd socket");
        listener
            .set_nonblocking(true)
            .expect("non-blocking fake breatherd listener");
        let stop = Arc::new(AtomicBool::new(false));
        self.stop = stop.clone();
        let shared = self.shared.clone();
        self.handle = Some(thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = serve(stream, &shared);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        }));
    }
}

impl Drop for FakeBreatherd {
    fn drop(&mut self) {
        self.stop();
    }
}

fn serve(mut stream: UnixStream, shared: &Shared) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    let req: Request = read_frame(&mut stream)?;
    lock(&shared.requests).push(req.clone());
    let answer = lock(&shared.answer).clone();
    if let Some(resp) = answer.and_then(|f| f(&req)) {
        write_frame(&mut stream, &resp)?;
    }
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use breather::client::{ClientError, request_with_timeout};
    use breather_proto::{QueueView, Request, Response};

    use super::FakeBreatherd;

    #[test]
    fn fake_answers_and_records() {
        let mut fake = FakeBreatherd::start();
        let status = Response::Status {
            sample: None,
            jobs: Vec::new(),
            queue: QueueView::default(),
            inbox: Default::default(),
        };
        let reply = status.clone();
        fake.answer(move |req| matches!(req, Request::Status).then(|| reply.clone()));
        let wait = Duration::from_millis(300);

        let got = request_with_timeout(fake.path(), &Request::Status, wait).expect("answered");
        assert_eq!(got, status);
        assert_eq!(fake.requests(), vec![Request::Status]);

        fake.stop();
        let err = request_with_timeout(fake.path(), &Request::Status, wait).expect_err("stopped");
        assert!(matches!(err, ClientError::NotRunning), "{err:?}");

        fake.restart();
        let again = request_with_timeout(fake.path(), &Request::Status, wait).expect("restarted");
        assert_eq!(again, status);
    }
}
