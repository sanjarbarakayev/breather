use std::fmt;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use breather_proto::{EnqueueReq, Request, Response, RunEvent, read_frame, write_frame};

const TIMEOUT: Duration = Duration::from_secs(2);
/// The daemon ticks every 2 s on a run stream; this long without any frame means it is gone.
pub const LOST_AFTER: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub enum ClientError {
    NotRunning,
    NoHome,
    Daemon(String),
    Io(io::Error),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => write!(f, "breatherd is not running"),
            Self::NoHome => write!(f, "HOME is not set"),
            Self::Daemon(msg) => write!(f, "{msg}"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<io::Error> for ClientError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Same rule as the daemon: `$BREATHER_HOME/breatherd.sock`, else `$HOME/.breather/breatherd.sock`.
pub fn socket_path() -> Result<PathBuf, ClientError> {
    let home = match std::env::var_os("BREATHER_HOME") {
        Some(h) => PathBuf::from(h),
        None => {
            let h = std::env::var_os("HOME").ok_or(ClientError::NoHome)?;
            PathBuf::from(h).join(".breather")
        }
    };
    Ok(home.join("breatherd.sock"))
}

fn connect(sock: &Path) -> Result<UnixStream, ClientError> {
    UnixStream::connect(sock).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => ClientError::NotRunning,
        _ => ClientError::Io(e),
    })
}

pub fn request(sock: &Path, req: &Request) -> Result<Response, ClientError> {
    request_with_timeout(sock, req, TIMEOUT)
}

pub fn request_with_timeout(
    sock: &Path,
    req: &Request,
    timeout: Duration,
) -> Result<Response, ClientError> {
    let mut stream = connect(sock)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write_frame(&mut stream, req)?;
    Ok(read_frame(&mut stream)?)
}

/// What a run stream delivers.
// One message at a time on a stream, so the size gap between variants costs nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum RunMsg {
    Event(RunEvent),
    /// The daemon refused or failed; it closes the stream after this.
    Error(String),
    /// The daemon closed the stream.
    Closed,
    /// No frame for `LOST_AFTER`.
    Silent,
}

/// One `breather run`'s connection: frames are read on a thread and handed over a channel,
/// so the caller can wait on the stream, its child and signals at once.
pub struct RunStream {
    stream: UnixStream,
    rx: Receiver<RunMsg>,
    last_frame: Instant,
}

fn read_run(mut stream: UnixStream, tx: mpsc::Sender<RunMsg>) {
    loop {
        let msg = match read_frame::<_, Response>(&mut stream) {
            Ok(Response::Event(e)) => RunMsg::Event(e),
            Ok(Response::Error(m)) => RunMsg::Error(m),
            Ok(_) => continue,
            Err(_) => RunMsg::Closed,
        };
        let end = !matches!(msg, RunMsg::Event(_));
        if tx.send(msg).is_err() || end {
            return;
        }
    }
}

/// Connects and enqueues. A failed write is not an error here: a daemon over its cap
/// answers `busy` and closes, and that answer is still read.
pub fn open_run(sock: &Path, req: EnqueueReq) -> Result<RunStream, ClientError> {
    let mut stream = connect(sock)?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let reader = stream.try_clone()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || read_run(reader, tx));
    let _ = write_frame(&mut stream, &Request::Enqueue(req));
    Ok(RunStream {
        stream,
        rx,
        last_frame: Instant::now(),
    })
}

impl RunStream {
    /// The next message within `wait`, or `None` if nothing arrived and the daemon is not yet lost.
    pub fn recv(&mut self, wait: Duration) -> Option<RunMsg> {
        match self.rx.recv_timeout(wait) {
            Ok(msg) => {
                self.last_frame = Instant::now();
                Some(msg)
            }
            Err(RecvTimeoutError::Disconnected) => Some(RunMsg::Closed),
            Err(RecvTimeoutError::Timeout) => {
                (self.last_frame.elapsed() >= LOST_AFTER).then_some(RunMsg::Silent)
            }
        }
    }

    pub fn send(&mut self, req: &Request) -> Result<(), ClientError> {
        Ok(write_frame(&mut self.stream, req)?)
    }
}

impl Drop for RunStream {
    /// Wakes the reader thread, which holds a clone of the socket.
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}
