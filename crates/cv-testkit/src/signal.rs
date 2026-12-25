//! The signal a waiting test blocks on instead of looking at a clock: whatever moves the state a
//! test waits for gives it ([`notify`]), and [`poll_until`](crate::poll_until) checks its condition
//! again only then.
//!
//! It is one count for the test binary. A test binary under nextest holds one test, and in
//! `review-app`'s, whose walkthroughs share a process, a neighbour's signal costs one more check of
//! a condition. The frames of a walkthrough's wait follow its own context instead ([`landings`]).
//!
//! Who gives it: every repaint request on a watched context ([`watch`]; a finished background task,
//! a decoded image and a colored block all ask for one), the background runtime when a task starts
//! or ends (`cv_runtime::background`), and the scripted hosts when a request reaches them.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::ThreadId;

static GIVEN: Mutex<u64> = Mutex::new(0);
static CHANGED: Condvar = Condvar::new();

/// Says that something a test may wait for has changed. Call it after the change, never before.
pub fn notify() {
    *GIVEN.lock().unwrap_or_else(PoisonError::into_inner) += 1;
    CHANGED.notify_all();
}

/// How often the signal was given so far. Read it before the condition it guards: a change between
/// the two is then never missed.
pub fn given() -> u64 {
    *GIVEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Blocks until the signal was given after `seen` was read. Unbounded: a change that never comes is
/// the hang the runner's limit and the [`Watchdog`](crate::Watchdog) end.
pub fn wait_past(seen: u64) {
    let given = GIVEN.lock().unwrap_or_else(PoisonError::into_inner);
    let _given =
        CHANGED.wait_while(given, |given| *given == seen).unwrap_or_else(PoisonError::into_inner);
}

/// The repaint requests that reached a watched context from other threads.
#[derive(Clone)]
struct Landings(Arc<AtomicU64>);

/// Makes `ctx` give the signal on every repaint request egui passes on (between two frames only the
/// first, or an earlier one: a wait on several runs frames), and counts the requests other threads
/// make ([`landings`]); a second call changes nothing. The context's test calls it on its own
/// thread, or `Background::new` does.
pub fn watch(ctx: &egui::Context) {
    let id = egui::Id::unique("cv-testkit landings");
    if ctx.data(|data| data.get_temp::<Landings>(id)).is_some() {
        return;
    }
    let landings = Landings(Arc::new(AtomicU64::new(0)));
    let (count, frames): (_, ThreadId) = (landings.0.clone(), std::thread::current().id());
    ctx.data_mut(|data| data.insert_temp(id, landings));
    ctx.set_repaint_observer(move |_| {
        if std::thread::current().id() != frames {
            count.fetch_add(1, Ordering::SeqCst);
        }
        notify();
    });
}

/// How many repaint requests threads other than the one that runs `ctx`'s frames have made: what
/// landed from outside, as against a spinner that asks for its own next frame. Zero while nobody
/// watches the context.
pub fn landings(ctx: &egui::Context) -> u64 {
    let id = egui::Id::unique("cv-testkit landings");
    let landings = ctx.data(|data| data.get_temp::<Landings>(id));
    landings.map_or(0, |landings| landings.0.load(Ordering::SeqCst))
}

/// Paces the frames of a wait by what lands from other threads ([`landings`]), not by real time.
/// Frames that only a spinner asks for would otherwise run simulated minutes past an answer the
/// machine is slow to give.
pub struct Pace {
    landed: u64,
    frames_left: usize,
    per_landing: usize,
}

impl Pace {
    /// `first` frames before the wait blocks, then `per_landing` for each landing.
    pub fn new(ctx: &egui::Context, first: usize, per_landing: usize) -> Self {
        Self { landed: landings(ctx), frames_left: first, per_landing }
    }

    /// Call after each frame of a wait. Returns at once while the wait has frames left or nothing
    /// is in flight (`is_busy`); otherwise blocks until something landed for the next frame to take
    /// in, or until `find`, looked at again at every signal (a request that reached a mock host),
    /// finds something.
    pub fn after_frame<T>(
        &mut self,
        ctx: &egui::Context,
        is_busy: impl Fn() -> bool,
        mut find: impl FnMut() -> Option<T>,
    ) -> Option<T> {
        self.frames_left = self.frames_left.saturating_sub(1);
        if self.frames_left > 0 {
            return None;
        }
        let found = crate::poll_for("something to land", || {
            if landings(ctx) != self.landed || !is_busy() {
                return Some(None);
            }
            find().map(Some)
        });
        self.landed = landings(ctx);
        self.frames_left = self.per_landing;
        found
    }
}

#[cfg(test)]
mod tests {
    use super::{given, landings, notify, wait_past, watch};

    /// A signal given between the look at the condition and the wait is not lost.
    #[test]
    fn a_signal_given_before_the_wait_ends_it() {
        let seen = given();
        notify();
        wait_past(seen);
        assert!(given() > seen);
    }

    #[test]
    fn a_context_counts_only_what_other_threads_ask_for() {
        let ctx = egui::Context::default();
        watch(&ctx);
        let seen = given();
        ctx.request_repaint();
        assert!(given() > seen, "every request gives the signal");
        assert_eq!(landings(&ctx), 0, "the frames' own thread lands nothing");

        watch(&ctx);
        let worker = ctx.clone();
        std::thread::spawn(move || worker.request_repaint()).join().unwrap();
        assert_eq!(landings(&ctx), 1, "another thread's request landed");
    }
}
