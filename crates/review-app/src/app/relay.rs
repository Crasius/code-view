//! A loopback relay in front of a walkthrough's mock server, on threads of its own: bytes pass
//! unchanged both ways, but a [`Hold`] can keep the answer to a request until it lets it go.
//! wiremock answers each request at once on one thread per server and can only hold an answer for
//! a fixed time, so a hold that waits for something else to happen lives here, where blocking a
//! thread stops nothing else.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

/// Bytes of one line a [`Hold`] sees at most: request and header lines are short, and a longer
/// line never holds an answer.
const MAX_LINE: usize = 1024;

/// What decides which answers a [`Relay`] holds, and until when.
pub(super) trait Hold: Send + Sync + 'static {
    /// Sees each line of a request's head (the request line, then the header lines), without the
    /// line end, before its bytes go on to the server. True: the answer to this request waits for
    /// [`Self::release`].
    fn holds(&self, line: &[u8]) -> bool;

    /// Blocks the relay's thread until a held answer may go out.
    fn release(&self);
}

/// Holds, while it is closed, the answers to the requests whose path (without the query) `picks`
/// names: a slow host for as long as the test looks. It starts open.
pub(super) struct PathHold {
    picks: fn(&str) -> bool,
    is_closed: Mutex<bool>,
    opened: Condvar,
}

impl PathHold {
    pub(super) fn new(picks: fn(&str) -> bool) -> Arc<Self> {
        Arc::new(Self { picks, is_closed: Mutex::new(false), opened: Condvar::new() })
    }

    /// From now on the answers wait for [`Self::open`].
    pub(super) fn close(&self) {
        *self.is_closed.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }

    /// Lets the held answers go out, and the later ones at once.
    pub(super) fn open(&self) {
        *self.is_closed.lock().unwrap_or_else(PoisonError::into_inner) = false;
        self.opened.notify_all();
    }
}

impl Hold for PathHold {
    fn holds(&self, line: &[u8]) -> bool {
        let line = String::from_utf8_lossy(line);
        let mut parts = line.split(' ');
        let (Some(_method), Some(target), Some("HTTP/1.1")) =
            (parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        let path = target.split_once('?').map_or(target, |(path, _)| path);
        (self.picks)(path) && *self.is_closed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn release(&self) {
        let is_closed = self.is_closed.lock().unwrap_or_else(PoisonError::into_inner);
        let _opened = self
            .opened
            .wait_while(is_closed, |is_closed| *is_closed)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

/// The relay; requests sent to [`Self::uri`] reach the server.
pub(super) struct Relay {
    uri: String,
    address: SocketAddr,
    is_stopped: Arc<AtomicBool>,
}

impl Relay {
    /// Relays to `server` from a port of its own, whose origin starts without an earlier test's
    /// rate-limit pause ([`cv_testkit::fresh_origin`]).
    pub(super) fn start(server: SocketAddr, hold: Arc<dyn Hold>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a relay port");
        let address = listener.local_addr().expect("the relay's address");
        let uri = format!("http://{address}");
        cv_testkit::fresh_origin(&uri);
        let is_stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&is_stopped);
        std::thread::spawn(move || {
            for client in listener.incoming() {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let client = client.expect("an accepted connection");
                let upstream = TcpStream::connect(server).expect("the mock server answers");
                relay_connection(client, upstream, Arc::clone(&hold));
            }
        });
        Self { uri, address, is_stopped }
    }

    pub(super) fn uri(&self) -> &str {
        &self.uri
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.is_stopped.store(true, Ordering::Release);
        // Wakes the accepting thread so it sees the stop; a refused connection means it is gone.
        let _gone = TcpStream::connect(self.address);
    }
}

/// Copies `client` to `upstream` and back, each way on its own thread. A request whose head
/// `hold` holds marks the connection before its bytes go on, so no byte of its answer passes
/// before the check; the way back then waits for `hold` once, before the answer's first bytes.
/// A client sends its next request on a connection only after the whole answer to the one before
/// came back, so the first bytes after a mark are the held request's answer.
fn relay_connection(client: TcpStream, upstream: TcpStream, hold: Arc<dyn Hold>) {
    let is_held = Arc::new(AtomicBool::new(false));
    let mut from_client = client.try_clone().expect("a second handle of the client");
    let mut to_upstream = upstream.try_clone().expect("a second handle of the server");
    let marks = Arc::clone(&is_held);
    let sees = Arc::clone(&hold);
    std::thread::spawn(move || {
        let mut buffer = [0; 16 * 1024];
        let mut requests = Requests::default();
        while let Ok(read @ 1..) = from_client.read(&mut buffer) {
            let bytes = &buffer[..read];
            if requests.feed(bytes, |line| sees.holds(line)) {
                marks.store(true, Ordering::Release);
            }
            if to_upstream.write_all(bytes).is_err() {
                break;
            }
        }
        // The server may have closed already; then there is nothing left to end.
        let _closed = to_upstream.shutdown(Shutdown::Write);
    });
    std::thread::spawn(move || {
        let (mut from_upstream, mut to_client) = (upstream, client);
        let mut buffer = [0; 16 * 1024];
        while let Ok(read @ 1..) = from_upstream.read(&mut buffer) {
            if is_held.swap(false, Ordering::AcqRel) {
                hold.release();
            }
            if to_client.write_all(&buffer[..read]).is_err() {
                break;
            }
        }
        // The client may have closed already; then there is nothing left to end.
        let _closed = to_client.shutdown(Shutdown::Write);
    });
}

/// The requests a client sends on one connection, read across reads as HTTP/1.1 frames them: the
/// lines of each head go to the hold, and the body after it (by `Content-Length` or in chunks) is
/// skipped. A body ends without a line end, so read as lines it would run into the next request
/// line and hide it.
#[derive(Default)]
struct Requests {
    line: Vec<u8>,
    /// The line outgrew [`MAX_LINE`]; it is skipped up to its end.
    is_long: bool,
    part: Part,
}

/// Where in a request the next byte belongs.
#[derive(Default, Clone, Copy)]
enum Part {
    /// The request line and the headers up to the empty line, with what they said of the body.
    #[default]
    Head,
    HeadOf {
        length: usize,
        is_chunked: bool,
    },
    /// Body bytes still to come.
    Body(usize),
    /// The line with the next chunk's size.
    ChunkSize,
    /// Chunk bytes still to come, the line end after them included.
    Chunk(usize),
    /// The lines after the last chunk, up to the empty line.
    Trailer,
}

impl Requests {
    /// Reads `bytes` on; true when `holds` held one of the head lines among them.
    fn feed(&mut self, bytes: &[u8], mut holds: impl FnMut(&[u8]) -> bool) -> bool {
        let mut is_held = false;
        for &byte in bytes {
            match self.part {
                Part::Body(left) => {
                    self.part = if left > 1 { Part::Body(left - 1) } else { Part::Head };
                }
                Part::Chunk(left) => {
                    self.part = if left > 1 { Part::Chunk(left - 1) } else { Part::ChunkSize };
                }
                _ if byte == b'\n' => is_held |= self.end_line(&mut holds),
                _ if self.line.len() < MAX_LINE => self.line.push(byte),
                _ => self.is_long = true,
            }
        }
        is_held
    }

    /// Moves on past the line that just ended; true when `holds` held it.
    fn end_line(&mut self, holds: &mut impl FnMut(&[u8]) -> bool) -> bool {
        let ended = std::mem::take(&mut self.line);
        let line = ended.strip_suffix(b"\r").unwrap_or(&ended);
        let is_long = std::mem::take(&mut self.is_long);
        let mut is_held = false;
        self.part = match self.part {
            Part::Head | Part::HeadOf { .. } if line.is_empty() => body(self.part),
            Part::Head | Part::HeadOf { .. } => {
                is_held = !is_long && holds(line);
                header(self.part, line)
            }
            Part::ChunkSize => {
                let size = String::from_utf8_lossy(line);
                let size = size.split(';').next().unwrap_or_default().trim();
                match usize::from_str_radix(size, 16) {
                    Ok(0) | Err(_) => Part::Trailer,
                    Ok(size) => Part::Chunk(size + 2),
                }
            }
            Part::Trailer if line.is_empty() => Part::Head,
            Part::Trailer | Part::Body(_) | Part::Chunk(_) => self.part,
        };
        is_held
    }
}

/// What follows the head that ended in `head`.
fn body(head: Part) -> Part {
    match head {
        Part::HeadOf { is_chunked: true, .. } => Part::ChunkSize,
        Part::HeadOf { length, .. } if length > 0 => Part::Body(length),
        _ => Part::Head,
    }
}

/// `head` with what the header `line` says of the body.
fn header(head: Part, line: &[u8]) -> Part {
    let (length, is_chunked) = match head {
        Part::HeadOf { length, is_chunked } => (length, is_chunked),
        _ => (0, false),
    };
    let line = String::from_utf8_lossy(line).to_ascii_lowercase();
    let value = |name: &str| line.strip_prefix(name).map(str::trim);
    Part::HeadOf {
        length: value("content-length:").and_then(|value| value.parse().ok()).unwrap_or(length),
        is_chunked: is_chunked
            || value("transfer-encoding:").is_some_and(|value| value.contains("chunked")),
    }
}

#[cfg(test)]
mod tests {
    use super::Requests;

    /// The head lines of every request reach the hold whole, split across reads or not, the
    /// request line right after a body (`Content-Length` or chunked) among them, which follows
    /// the body without a line end between; body bytes and an overlong line never do.
    #[test]
    fn head_lines_reach_the_hold_and_bodies_do_not() {
        let mut seen = Vec::new();
        let mut requests = Requests::default();
        let mut feed = |bytes: &[u8]| {
            requests.feed(bytes, |line| {
                seen.push(String::from_utf8_lossy(line).into_owned());
                line == b"GET /held HTTP/1.1"
            })
        };
        assert!(!feed(b"POST /graphql HTTP/1.1\r\nContent-Length: 8\r\n\r\n{\"a\":\n1}"));
        assert!(!feed(b"GET /he"));
        assert!(feed(b"ld HTTP/1.1\r\n\r\n"), "held by the read that ends its line");
        let long = vec![b'x'; super::MAX_LINE + 1];
        let chunked = [
            &b"POST /upload HTTP/1.1\r\nTransfer-Encoding: chunked\r\n"[..],
            &long,
            b"\r\n\r\n5\r\nab\ncd\r\n0\r\n\r\nGET /next HTTP/1.1\r\n\r\n",
        ]
        .concat();
        assert!(!feed(&chunked));
        assert_eq!(
            seen,
            [
                "POST /graphql HTTP/1.1",
                "Content-Length: 8",
                "GET /held HTTP/1.1",
                "POST /upload HTTP/1.1",
                "Transfer-Encoding: chunked",
                "GET /next HTTP/1.1",
            ]
        );
    }
}
