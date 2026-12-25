//! The background runtime: network and git work off the UI thread.
//!
//! Test builds (`test` and the `test-support` feature) also note where each task in
//! flight was spawned (`Background::in_flight`), so the test watchdog and the walkthrough waits
//! name the work a hung test waits on; the shipped build has neither the note nor its cost. They
//! give the test signal (`cv_testkit::signal`) when a task starts or ends, so a waiting test looks
//! again exactly then. They also bound the runtime's shutdown (`SHUTDOWN_WAIT`): a task blocked on
//! a thread would hold a test's drop, and with it the test binary, forever.

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;
#[cfg(any(test, feature = "test-support"))]
use std::{collections::BTreeMap, panic::Location};

use tokio::sync::oneshot;

/// A small tokio runtime for network and git work. Finished tasks wake the UI with one repaint;
/// nothing polls in between, so an idle app does no work at all.
///
/// Dropping it cancels what still runs, except the tasks started with [`Spawner::spawn_kept`]
/// (the last write of a closing page): the drop waits up to `EXIT_WAIT` for those.
pub struct Background {
    /// Taken only by the drop, which shuts it down.
    runtime: Option<tokio::runtime::Runtime>,
    handle: tokio::runtime::Handle,
    ctx: egui::Context,
    running: Arc<Tally>,
    kept: Kept,
    #[cfg(any(test, feature = "test-support"))]
    shutdown_wait: Duration,
    #[cfg(test)]
    release_on_wait: Option<std::sync::mpsc::Sender<()>>,
}

const WORKER_THREADS: usize = 2;

/// How long the app's exit waits for the kept tasks; our own budget, a write takes milliseconds.
pub(crate) const EXIT_WAIT: Duration = Duration::from_secs(2);

/// How long a test build's drop waits for the runtime's threads after the kept tasks; our own
/// budget. Tokio's drop waits for every blocked thread without a bound (a `spawn_blocking` that
/// never returns, a task stuck in a call that never yields), and a test that hung there hung its
/// binary until the watchdog stopped it. Past this the threads are left to the process.
#[cfg(any(test, feature = "test-support"))]
pub(crate) const SHUTDOWN_WAIT: Duration = Duration::from_secs(3);

/// The kept tasks not ended yet, and the signal each one gives when it ends.
type Kept = Arc<(Mutex<usize>, Condvar)>;

/// The tasks started and not ended yet.
#[derive(Default)]
struct Tally {
    count: AtomicUsize,
    /// Test builds: each of them by its number, so in the order they started.
    #[cfg(any(test, feature = "test-support"))]
    spawns: Mutex<Spawns>,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct Spawns {
    next: u64,
    open: BTreeMap<u64, &'static Location<'static>>,
}

#[cfg(any(test, feature = "test-support"))]
impl Tally {
    fn spawns(&self) -> std::sync::MutexGuard<'_, Spawns> {
        self.spawns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn note_start(&self, place: &'static Location<'static>) -> u64 {
        let mut spawns = self.spawns();
        let id = spawns.next;
        spawns.next += 1;
        spawns.open.insert(id, place);
        id
    }

    fn note_end(&self, id: u64) {
        self.spawns().open.remove(&id);
    }
}

impl Background {
    pub fn new(ctx: egui::Context) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(WORKER_THREADS)
            .thread_name("review-io")
            .enable_all()
            .build()
            .expect("tokio runtime must start");
        let handle = runtime.handle().clone();
        #[cfg(any(test, feature = "test-support"))]
        cv_testkit::signal::watch(&ctx);
        Self {
            runtime: Some(runtime),
            handle,
            ctx,
            running: Arc::default(),
            kept: Kept::default(),
            #[cfg(any(test, feature = "test-support"))]
            shutdown_wait: SHUTDOWN_WAIT,
            #[cfg(test)]
            release_on_wait: None,
        }
    }

    #[cfg_attr(any(test, feature = "test-support"), track_caller)]
    pub fn spawn<T, F>(&self, future: F) -> Task<T>
    where
        T: Send + 'static,
        F: Future<Output = T> + Send + 'static,
    {
        let (sender, receiver) = oneshot::channel();
        let running = Running::start(&self.running, &self.ctx);
        self.handle.spawn(async move {
            let _running = running;
            let value = future.await;
            // Fails only when the task's owner (a page that closed) dropped its receiver; then
            // nobody waits for the value any more.
            let _owner_gone = sender.send(value);
        });
        Task { receiver }
    }

    /// For tasks that report progress and need to wake the UI before they finish.
    pub fn ctx(&self) -> egui::Context {
        self.ctx.clone()
    }

    /// Starts tasks from where the [`Background`] is out of reach (widgets drawing images): they
    /// run on this runtime, count as [`Self::running`] and wake the UI when done.
    pub fn spawner(&self) -> Spawner {
        Spawner {
            handle: self.handle.clone(),
            ctx: self.ctx.clone(),
            running: self.running.clone(),
            kept: self.kept.clone(),
        }
    }

    /// Tasks started and not finished yet (network and git work in flight).
    pub fn running(&self) -> usize {
        self.running.count.load(Ordering::SeqCst)
    }

    /// Test builds: the tasks of [`Self::running`], where each was spawned, oldest first.
    #[cfg(any(test, feature = "test-support"))]
    pub fn in_flight(&self) -> Vec<&'static Location<'static>> {
        self.running.spawns().open.values().copied().collect()
    }
}

/// Fire-and-forget access to the [`Background`] runtime; the task reports through shared state.
#[derive(Clone)]
pub struct Spawner {
    handle: tokio::runtime::Handle,
    ctx: egui::Context,
    running: Arc<Tally>,
    kept: Kept,
}

impl Spawner {
    #[cfg_attr(any(test, feature = "test-support"), track_caller)]
    pub fn spawn<F>(&self, future: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let running = Running::start(&self.running, &self.ctx);
        self.handle.spawn(async move {
            let _running = running;
            future.await;
        });
    }

    /// Like [`Self::spawn`], for work that must end even when the app exits right after: the
    /// [`Background`]'s drop waits for it.
    #[cfg_attr(any(test, feature = "test-support"), track_caller)]
    pub fn spawn_kept<F>(&self, future: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let open = Open::start(&self.kept);
        self.spawn(async move {
            let _open = open;
            future.await;
        });
    }
}

/// One task in [`Background::running`]. Counts it out when dropped, so a task that panics (tests
/// and debug builds unwind) or is cancelled leaves the count like one that ended.
struct Running {
    tally: Arc<Tally>,
    ctx: egui::Context,
    /// Test builds: its number in `Tally::spawns`.
    #[cfg(any(test, feature = "test-support"))]
    id: u64,
}

impl Running {
    /// Test builds note the place of the `spawn` call that led here (every caller up to it tracks
    /// its caller).
    #[cfg_attr(any(test, feature = "test-support"), track_caller)]
    fn start(tally: &Arc<Tally>, ctx: &egui::Context) -> Self {
        tally.count.fetch_add(1, Ordering::SeqCst);
        let running = Self {
            tally: tally.clone(),
            ctx: ctx.clone(),
            #[cfg(any(test, feature = "test-support"))]
            id: tally.note_start(Location::caller()),
        };
        #[cfg(any(test, feature = "test-support"))]
        cv_testkit::signal::notify();
        running
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        #[cfg(any(test, feature = "test-support"))]
        self.tally.note_end(self.id);
        self.tally.count.fetch_sub(1, Ordering::SeqCst);
        // Also what a waiting test looks again on: its context gives the test signal.
        self.ctx.request_repaint();
    }
}

/// One kept task not ended yet. Counts it out and wakes the exit wait when dropped, also when the
/// task panicked, so the exit never waits for a task that is gone.
struct Open(Kept);

impl Open {
    fn start(kept: &Kept) -> Self {
        *kept.0.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        Self(kept.clone())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let (open, ended) = &*self.0;
        *open.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        ended.notify_all();
    }
}

impl Drop for Background {
    /// The app exits: the kept tasks end first, up to `EXIT_WAIT` in all; then the runtime shuts
    /// down, in a test build for `SHUTDOWN_WAIT` at most.
    fn drop(&mut self) {
        let (open, ended) = &*self.kept;
        let open = open.lock().unwrap_or_else(PoisonError::into_inner);
        // The runtime still runs here.
        let _past_the_wait = ended
            .wait_timeout_while(open, EXIT_WAIT, |open| {
                #[cfg(test)]
                drop(self.release_on_wait.take());
                *open > 0
            })
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(runtime) = self.runtime.take() {
            #[cfg(any(test, feature = "test-support"))]
            runtime.shutdown_timeout(self.shutdown_wait);
            #[cfg(not(any(test, feature = "test-support")))]
            drop(runtime);
        }
    }
}

pub struct Task<T> {
    receiver: oneshot::Receiver<T>,
}

pub enum TaskPoll<T> {
    Pending,
    Done(T),
    /// The task panicked or was dropped.
    Lost,
}

/// The message a view shows for a [`TaskPoll::Lost`] task.
pub const TASK_LOST: &str = "The background task stopped unexpectedly.";

impl<T> Task<T> {
    /// A task that already finished with `value`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn ready(value: T) -> Self {
        let (sender, receiver) = oneshot::channel();
        // The receiver is alive right here, so the send cannot fail.
        let _receiver_alive = sender.send(value);
        Self { receiver }
    }

    pub fn poll(&mut self) -> TaskPoll<T> {
        match self.receiver.try_recv() {
            Ok(value) => TaskPoll::Done(value),
            Err(oneshot::error::TryRecvError::Empty) => TaskPoll::Pending,
            Err(oneshot::error::TryRecvError::Closed) => TaskPoll::Lost,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Barrier, Mutex};

    use super::{Background, Task, TaskPoll, WORKER_THREADS};

    #[test]
    fn a_ready_task_is_done_at_the_first_poll() {
        assert!(matches!(Task::ready(7).poll(), TaskPoll::Done(7)));
    }

    /// A task that panics counts out like one that ends, whichever way it started; a kept one
    /// leaves nothing for the app's exit to wait for.
    #[test]
    fn a_panicking_task_leaves_the_running_count() {
        let background = Background::new(egui::Context::default());
        let mut task = background.spawn::<(), _>(async { panic!("the task fails") });
        let spawner = background.spawner();
        spawner.spawn(async { panic!("the task fails") });
        spawner.spawn_kept(async { panic!("the task fails") });

        cv_testkit::poll_until("the panicked tasks count out", || background.running() == 0);
        assert!(matches!(task.poll(), TaskPoll::Lost), "the owner sees the task lost");

        cv_testkit::poll_until("the panicked kept task to let the exit go", || {
            *background.kept.0.lock().unwrap() == 0
        });
    }

    /// A kept task that has not even started when the app exits still runs to its end.
    #[test]
    fn dropping_the_runtime_waits_for_a_kept_task() {
        let mut background = Background::new(egui::Context::default());
        let occupied = Arc::new(Barrier::new(WORKER_THREADS + 1));
        // Every worker is taken, so the kept task cannot start before the exit begins.
        let (free, taken) = std::sync::mpsc::channel::<()>();
        let taken = Arc::new(Mutex::new(taken));
        for _ in 0..WORKER_THREADS {
            let taken = taken.clone();
            let occupied = occupied.clone();
            background.spawner().spawn(async move {
                occupied.wait();
                let _freed = taken.lock().unwrap().recv();
            });
        }
        occupied.wait();
        let ended = Arc::new(AtomicBool::new(false));
        let done = ended.clone();
        background.spawner().spawn_kept(async move {
            tokio::task::yield_now().await;
            done.store(true, Ordering::SeqCst);
        });
        assert!(!ended.load(Ordering::SeqCst), "no worker is free for it yet");

        // Disconnect only inside the kept-task wait, while drop holds the count lock.
        background.release_on_wait = Some(free);
        drop(background);

        assert!(ended.load(Ordering::SeqCst), "the kept task ended before the drop returned");
    }

    #[test]
    fn dropping_the_runtime_leaves_a_blocked_thread_behind() {
        let mut background = Background::new(egui::Context::default());
        background.shutdown_wait = std::time::Duration::ZERO;
        let gate = Arc::new(Barrier::new(2));
        let worker = gate.clone();
        let (done, ended) = std::sync::mpsc::channel();
        background.handle.spawn_blocking(move || {
            worker.wait();
            worker.wait();
            done.send(()).unwrap();
        });
        gate.wait();
        drop(background);
        gate.wait();
        ended.recv().unwrap();
    }

    /// The text the watchdog and the walkthrough waits give: a task held open shows with the
    /// place it was spawned, a finished one does not, and past ten the rest are counted.
    #[test]
    fn the_tasks_in_flight_name_where_they_were_spawned() {
        let background = Background::new(egui::Context::default());
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let held_line = line!() + 1;
        let _held = background.spawn(async move { held.await.is_ok() });
        let finished_line = line!() + 1;
        let _finished = background.spawn(async {});
        cv_testkit::poll_until("the finished task to count out", || background.running() == 1);

        let text = cv_testkit::in_flight_text(&background.in_flight());
        assert!(text.starts_with("1 background tasks in flight, oldest first:"), "{text}");
        assert!(text.ends_with(&format!("\n  - {}:{held_line}", file!())), "{text}");
        assert!(!text.contains(&format!(":{finished_line}")), "the finished task: {text}");

        release.send(()).expect("the held task waits");
        cv_testkit::poll_until("the held task to count out", || background.running() == 0);
        let spawner = background.spawner();
        let mut releases = Vec::new();
        let spawn_line = line!() + 4;
        for _ in 0..11 {
            let (release, held) = tokio::sync::oneshot::channel::<()>();
            releases.push(release);
            spawner.spawn(async move {
                let _released = held.await;
            });
        }
        let text = cv_testkit::in_flight_text(&background.in_flight());
        assert!(text.starts_with("11 background tasks in flight"), "{text}");
        let named = format!("{}:{spawn_line}\n", file!());
        assert_eq!(text.matches(&named).count(), 10, "ten named: {text}");
        assert!(text.ends_with("\n  - and 1 more"), "{text}");
    }
}
