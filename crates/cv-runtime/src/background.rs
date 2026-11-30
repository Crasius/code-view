//! The background runtime: network and git work off the UI thread.
//!
//! Test builds (`test` and the `test-support` feature) also note where and when each task in
//! flight was spawned (`Background::in_flight`), so the test watchdog and the walkthrough waits
//! name the work a hung test waits on; the shipped build has neither the note nor its cost. They
//! also bound the runtime's shutdown (`SHUTDOWN_WAIT`): a task blocked on a thread would hold a
//! test's drop, and with it the test binary, forever.

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;
#[cfg(any(test, feature = "test-support"))]
use std::{collections::BTreeMap, panic::Location, time::Instant};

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

/// Where a task was spawned and when, as [`Background::in_flight`] lists it.
#[cfg(any(test, feature = "test-support"))]
pub type Spawned = (&'static Location<'static>, Instant);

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
    open: BTreeMap<u64, Spawned>,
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
        spawns.open.insert(id, (place, Instant::now()));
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
        Self { runtime: Some(runtime), handle, ctx, running: Arc::default(), kept: Kept::default() }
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

    /// Test builds: the tasks of [`Self::running`], where and when each was spawned, oldest first.
    #[cfg(any(test, feature = "test-support"))]
    pub fn in_flight(&self) -> Vec<Spawned> {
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
        Self {
            tally: tally.clone(),
            ctx: ctx.clone(),
            #[cfg(any(test, feature = "test-support"))]
            id: tally.note_start(Location::caller()),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        #[cfg(any(test, feature = "test-support"))]
        self.tally.note_end(self.id);
        self.tally.count.fetch_sub(1, Ordering::SeqCst);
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
            .wait_timeout_while(open, EXIT_WAIT, |open| *open > 0)
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(runtime) = self.runtime.take() {
            #[cfg(any(test, feature = "test-support"))]
            runtime.shutdown_timeout(SHUTDOWN_WAIT);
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
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::{Duration, Instant};

    use super::{Background, EXIT_WAIT, SHUTDOWN_WAIT, Task, TaskPoll};

    #[test]
    fn a_ready_task_is_done_at_the_first_poll() {
        assert!(matches!(Task::ready(7).poll(), TaskPoll::Done(7)));
    }

    /// A task that panics counts out like one that ends, whichever way it started; a kept one
    /// no longer holds the app's exit for the whole [`EXIT_WAIT`].
    #[test]
    fn a_panicking_task_leaves_the_running_count() {
        let background = Background::new(egui::Context::default());
        let mut task = background.spawn::<(), _>(async { panic!("the task fails") });
        let spawner = background.spawner();
        spawner.spawn(async { panic!("the task fails") });
        spawner.spawn_kept(async { panic!("the task fails") });

        cv_testkit::poll_until("the panicked tasks count out", || background.running() == 0);
        assert!(matches!(task.poll(), TaskPoll::Lost), "the owner sees the task lost");

        let took = run_time_of(|| drop(background));
        assert!(took < EXIT_WAIT / 2, "the exit waited {took:?} for a kept task that panicked");
    }

    /// How long `work` takes in time this process ran, counted by a thread that ticks beside it.
    /// Each tick counts for at most `STEP_CAP`, so seconds in which the machine holds the process
    /// suspended count as one step, and a paused test cannot look slow.
    fn run_time_of(work: impl FnOnce()) -> Duration {
        const TICK: Duration = Duration::from_millis(10);
        const STEP_CAP: Duration = Duration::from_millis(50);
        let (done, finished) = std::sync::mpsc::channel::<()>();
        let ticker = std::thread::spawn(move || {
            let mut counted = Duration::ZERO;
            let mut last = Instant::now();
            loop {
                let is_done =
                    !matches!(finished.recv_timeout(TICK), Err(RecvTimeoutError::Timeout));
                let now = Instant::now();
                counted += (now - last).min(STEP_CAP);
                last = now;
                if is_done {
                    return counted;
                }
            }
        });
        work();
        let _ticker_gone = done.send(());
        ticker.join().expect("the ticker ends")
    }

    /// A kept task that has not even started when the app exits still runs to its end.
    #[test]
    fn dropping_the_runtime_waits_for_a_kept_task() {
        let background = Background::new(egui::Context::default());
        let ended = Arc::new(AtomicBool::new(false));
        let done = ended.clone();
        background.spawner().spawn_kept(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            done.store(true, Ordering::SeqCst);
        });

        drop(background);

        assert!(ended.load(Ordering::SeqCst), "the kept task ended before the drop returned");
    }

    /// The text the watchdog and the walkthrough waits give: a task held open shows with the
    /// place it was spawned and its age, a finished one does not, and past ten the rest are
    /// counted.
    #[test]
    fn the_tasks_in_flight_name_where_they_were_spawned() {
        let background = Background::new(egui::Context::default());
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let held_line = line!() + 1;
        let _held = background.spawn(async move { held.await.is_ok() });
        let finished_line = line!() + 1;
        let _finished = background.spawn(async {});
        cv_testkit::poll_until("the finished task to count out", || background.running() == 1);

        let text = cv_testkit::in_flight_text(&background.in_flight(), Instant::now());
        assert!(text.starts_with("1 background tasks in flight, oldest first:"), "{text}");
        assert!(text.contains(&format!("\n  - {}:{held_line} (for ", file!())), "{text}");
        assert!(text.ends_with(" s)"), "the age in seconds: {text}");
        assert!(!text.contains(&format!(":{finished_line} ")), "the finished task: {text}");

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
        let text = cv_testkit::in_flight_text(&background.in_flight(), Instant::now());
        assert!(text.starts_with("11 background tasks in flight"), "{text}");
        let named = format!("{}:{spawn_line} (for ", file!());
        assert_eq!(text.matches(&named).count(), 10, "ten named: {text}");
        assert!(text.ends_with("\n  - and 1 more"), "{text}");
    }

    /// Regression: tokio's drop waited without a bound for a thread that never returned, so a
    /// test whose background work hung hung in its drop until the watchdog stopped the binary.
    #[test]
    fn dropping_the_runtime_leaves_a_blocked_thread_behind() {
        let limit = SHUTDOWN_WAIT + EXIT_WAIT;
        let background = Background::new(egui::Context::default());
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let started = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicBool::new(false));
        let (is_started, has_ended) = (started.clone(), ended.clone());
        background.spawner().spawn(async move {
            let _ended = tokio::task::spawn_blocking(move || {
                is_started.store(true, Ordering::SeqCst);
                let released = blocked.recv();
                has_ended.store(true, Ordering::SeqCst);
                released
            })
            .await;
        });
        cv_testkit::poll_until("the blocking thread to start", || started.load(Ordering::SeqCst));
        // The thread stays blocked until the drop returned. Should the drop wait for it, this
        // frees it after the limit, so the test fails below instead of hanging. The limit is
        // counted in ticks of this thread, not on the wall clock: a process the machine suspends
        // ticks no further, so a pause cannot free the thread while the drop is still running.
        let (dropped, drop_returned) = std::sync::mpsc::channel::<()>();
        let freeing = std::thread::spawn(move || {
            const TICK: Duration = Duration::from_millis(10);
            let ticks = limit.as_millis() / TICK.as_millis();
            for _ in 0..ticks {
                if !matches!(drop_returned.recv_timeout(TICK), Err(RecvTimeoutError::Timeout)) {
                    break;
                }
            }
            let _thread_gone = release.send(());
        });

        drop(background);
        // Judged by the outcome, not by how long the drop took: the thread is still blocked.
        let is_left_behind = !ended.load(Ordering::SeqCst);

        let _freeing_gone = dropped.send(());
        freeing.join().expect("the freeing thread ends");
        assert!(is_left_behind, "the drop waited until the blocked thread ended");
    }
}
