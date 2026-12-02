//! A host on loopback for the gate's tests that holds its answers until the test releases them, and
//! can break off or hold a body half sent: what wiremock cannot script. Plain threads and blocking
//! sockets, so it needs no runtime of its own; every wait is bounded by [`BOUND`] (ours), so a test
//! that fails never leaves a thread waiting for good.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// The longest any wait here lasts (ours).
const BOUND: Duration = Duration::from_secs(20);

/// What the host does after it wrote its answer.
#[derive(Clone, Copy)]
pub(super) enum Then {
    /// Closes the connection.
    Close,
    /// Keeps the connection open, sending nothing more, until the host drops.
    Hold,
}

pub(super) struct TestHost {
    pub(super) origin: String,
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    received: AtomicUsize,
}

#[derive(Default)]
struct State {
    is_released: bool,
    is_closed: bool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits, bounded, until `done` holds.
    fn wait(&self, done: impl Fn(&State) -> bool) {
        let state = self.state();
        let _bounded = self
            .changed
            .wait_timeout_while(state, BOUND, |state| !done(state))
            .unwrap_or_else(PoisonError::into_inner);
    }
}

impl TestHost {
    /// Answers every request with `answer` (raw HTTP/1.1 bytes) once [`Self::release`] ran.
    pub(super) fn start(answer: &'static str, then: Then) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let origin = format!("http://{}", listener.local_addr().expect("its address"));
        let shared = Arc::new(Shared::default());
        let accepting = shared.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if accepting.state().is_closed {
                    return;
                }
                let Ok(stream) = stream else {
                    return;
                };
                let shared = accepting.clone();
                std::thread::spawn(move || serve(stream, &shared, answer, then));
            }
        });
        Self { origin, shared }
    }

    /// Lets every answer go out, the held ones and the later ones.
    pub(super) fn release(&self) {
        self.shared.state().is_released = true;
        self.shared.changed.notify_all();
    }

    /// Requests whose head reached the host.
    pub(super) fn received(&self) -> usize {
        self.shared.received.load(Ordering::SeqCst)
    }
}

impl Drop for TestHost {
    fn drop(&mut self) {
        self.shared.state().is_closed = true;
        self.shared.changed.notify_all();
        // Wakes the accepting thread, which then sees the host closed.
        if let Ok(wake) = TcpStream::connect(self.origin.trim_start_matches("http://")) {
            drop(wake);
        }
    }
}

fn serve(mut stream: TcpStream, shared: &Shared, answer: &str, then: Then) {
    if stream.set_read_timeout(Some(BOUND)).is_err() {
        return;
    }
    let mut head = Vec::new();
    let mut buffer = [0; 1024];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => head.extend_from_slice(buffer.get(..read).unwrap_or_default()),
        }
    }
    shared.received.fetch_add(1, Ordering::SeqCst);
    shared.wait(|state| state.is_released || state.is_closed);
    if stream.write_all(answer.as_bytes()).and_then(|()| stream.flush()).is_err() {
        return;
    }
    if let Then::Hold = then {
        shared.wait(|state| state.is_closed);
    }
}
