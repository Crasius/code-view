//! A host on loopback for the gate's tests that holds its answers until the test releases them, and
//! can break off or hold a body half sent: what wiremock cannot script. Plain threads and blocking
//! sockets, so it needs no runtime of its own; every wait ends when the host drops.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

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
    received: watch::Sender<usize>,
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

    /// Waits until `done` holds.
    fn wait(&self, done: impl Fn(&State) -> bool) {
        let state = self.state();
        let _done = self
            .changed
            .wait_while(state, |state| !done(state))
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
        *self.shared.received.borrow()
    }

    /// Waits until the heads of `count` requests reached the host.
    pub(super) async fn received_by(&self, count: usize) {
        let mut received = self.shared.received.subscribe();
        // The sender lives in the host, so the wait ends only by the count.
        let _reached = received.wait_for(|received| *received >= count).await;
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
    let mut head = Vec::new();
    let mut buffer = [0; 1024];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => head.extend_from_slice(buffer.get(..read).unwrap_or_default()),
        }
    }
    shared.received.send_modify(|received| *received += 1);
    shared.wait(|state| state.is_released || state.is_closed);
    if stream.write_all(answer.as_bytes()).and_then(|()| stream.flush()).is_err() {
        return;
    }
    if let Then::Hold = then {
        shared.wait(|state| state.is_closed);
    }
}
