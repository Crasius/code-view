use std::future::Future;

use review_core::ProviderError;
use tokio::sync::mpsc;

use super::background::{Background, TASK_LOST, Task, TaskPoll};

/// The state of one asynchronous value a view shows.
#[derive(Default)]
pub enum Load<T> {
    #[default]
    Idle,
    Loading(Task<Result<T, ProviderError>>),
    Ready(T),
    Failed(String),
}

impl<T: Send + 'static> Load<T> {
    /// Test builds name the caller as the task's spawn place (the tasks in flight a hung test
    /// lists, [`crate::background`]), not this line; so do [`Live::start`] and
    /// [`Live::start_streaming`].
    #[cfg_attr(any(test, feature = "test-support"), track_caller)]
    pub fn start<F>(&mut self, background: &Background, future: F)
    where
        F: Future<Output = Result<T, ProviderError>> + Send + 'static,
    {
        *self = Load::Loading(background.spawn(future));
    }

    /// Moves a finished task into `Ready`/`Failed`. Returns true when the state changed this frame.
    pub fn poll(&mut self) -> bool {
        let Some(result) = self.finished() else {
            return false;
        };
        *self = match result {
            Ok(value) => Load::Ready(value),
            Err(message) => Load::Failed(message),
        };
        true
    }
}

impl<T> Load<T> {
    /// Polls; when the load finished this call, takes its result and leaves `Idle`.
    pub fn take_finished(&mut self) -> Option<Result<T, String>> {
        let result = self.finished()?;
        *self = Load::Idle;
        Some(result)
    }

    /// The result of a running task that finished, with the error as the text a view shows.
    fn finished(&mut self) -> Option<Result<T, String>> {
        let Load::Loading(task) = self else {
            return None;
        };
        match task.poll() {
            TaskPoll::Pending => None,
            TaskPoll::Done(result) => Some(result.map_err(|error| error.to_string())),
            TaskPoll::Lost => Some(Err(TASK_LOST.to_owned())),
        }
    }

    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(value) => Some(value),
            _ => None,
        }
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, Load::Loading(_))
    }

    pub fn is_idle(&self) -> bool {
        matches!(self, Load::Idle)
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Load::Failed(message) => Some(message),
            _ => None,
        }
    }
}

/// Stale-while-revalidate: a value that stays on screen while a newer copy loads. Views show
/// skeletons only before the first value arrived (or was seeded from the page cache); later loads
/// swap the new value in once it is there. Shares `ready`/`error`/`is_loading` with [`Load`].
///
/// A load started with [`Self::start_streaming`] also hands over values on the way to its
/// result: each replaces the shown one while the load still runs.
pub struct Live<T> {
    current: Option<T>,
    next: Load<T>,
    /// The values on the way from a load started with [`Self::start_streaming`].
    partial: Option<mpsc::UnboundedReceiver<T>>,
    error: Option<String>,
    /// Bumped with every value that arrived, so pollers can tell a fresh answer from the old one.
    version: u64,
}

impl<T> Default for Live<T> {
    fn default() -> Self {
        Self { current: None, next: Load::Idle, partial: None, error: None, version: 0 }
    }
}

impl<T: Send + 'static> Live<T> {
    #[cfg_attr(any(test, feature = "test-support"), track_caller)]
    pub fn start<F>(&mut self, background: &Background, future: F)
    where
        F: Future<Output = Result<T, ProviderError>> + Send + 'static,
    {
        self.partial = None;
        self.next.start(background, future);
    }

    /// [`Self::start`] for a load that hands over values on the way to its result through the
    /// [`Publisher`] `load` gets.
    #[cfg_attr(any(test, feature = "test-support"), track_caller)]
    pub fn start_streaming<F>(
        &mut self,
        background: &Background,
        load: impl FnOnce(Publisher<T>) -> F,
    ) where
        F: Future<Output = Result<T, ProviderError>> + Send + 'static,
    {
        let (sender, receiver) = mpsc::unbounded_channel();
        let future = load(Publisher { sender, ctx: background.ctx() });
        self.next.start(background, future);
        self.partial = Some(receiver);
    }

    /// Returns true when a new value arrived this frame: the result, or the latest value on the
    /// way to it.
    pub fn poll(&mut self) -> bool {
        if !self.next.poll() {
            return self.poll_partial();
        }
        self.partial = None;
        match std::mem::take(&mut self.next) {
            Load::Ready(value) => {
                self.current = Some(value);
                self.error = None;
                self.version += 1;
                true
            }
            Load::Failed(message) => {
                self.error = Some(message);
                false
            }
            Load::Idle | Load::Loading(_) => false,
        }
    }

    /// Shows the latest value the running load handed over since the last frame.
    fn poll_partial(&mut self) -> bool {
        let Some(receiver) = &mut self.partial else {
            return false;
        };
        let mut latest = None;
        while let Ok(value) = receiver.try_recv() {
            latest = Some(value);
        }
        let Some(value) = latest else {
            return false;
        };
        self.current = Some(value);
        self.error = None;
        self.version += 1;
        true
    }
}

/// Hands a running load's values on the way to its result to its [`Live`]
/// ([`Live::start_streaming`]), each with one repaint.
pub struct Publisher<T> {
    sender: mpsc::UnboundedSender<T>,
    ctx: egui::Context,
}

impl<T> Publisher<T> {
    pub fn publish(&self, value: T) {
        // Fails only when the Live dropped the load (another one replaced it); then nobody shows
        // the value any more.
        if self.sender.send(value).is_ok() {
            self.ctx.request_repaint();
        }
    }
}

impl<T> Live<T> {
    /// A remembered value (page cache) shown until the first answer replaces it.
    pub fn seeded(value: Option<T>) -> Self {
        Self { current: value, ..Self::default() }
    }

    pub fn ready(&self) -> Option<&T> {
        self.current.as_ref()
    }

    /// The failure to show in place of the value; `None` while a value is on screen.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref().filter(|_| self.current.is_none())
    }

    /// A refresh failed while the older value stayed on screen.
    pub fn refresh_error(&self) -> Option<&str> {
        self.error.as_deref().filter(|_| self.current.is_some())
    }

    pub fn is_loading(&self) -> bool {
        self.next.is_loading()
    }

    /// A newer copy is loading behind the value on screen.
    pub fn is_refreshing(&self) -> bool {
        self.current.is_some() && self.next.is_loading()
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// Drops the value, the load and the error. The version stays: versions only grow, so a
    /// watcher that saw one before the clear never takes a later value for the one it saw.
    pub fn clear(&mut self) {
        *self = Self { version: self.version, ..Self::default() };
    }

    /// A value that arrived another way (a live update read it ahead) replaces the shown one.
    pub fn set(&mut self, value: T) {
        self.current = Some(value);
        self.error = None;
        self.version += 1;
    }

    /// A value changed by something other than the load's own answer (another list's answer, a
    /// write of the user's) replaces the shown one. Unlike [`Self::set`] it leaves the error: the
    /// load's own last try still failed, and the view keeps saying so.
    pub fn patch(&mut self, value: T) {
        self.current = Some(value);
        self.version += 1;
    }
}

#[cfg(test)]
mod tests {
    use cv_testkit::poll_until;
    use review_core::ProviderError;

    use super::{Live, Load};
    use crate::background::{Background, Task};

    #[test]
    fn a_pending_load_gives_nothing_and_keeps_loading() {
        let background = Background::new(egui::Context::default());
        let (_release, released) = tokio::sync::oneshot::channel::<()>();
        let mut load = Load::default();
        load.start(&background, async move {
            let _released_or_test_gone = released.await;
            Ok(3)
        });
        assert!(load.take_finished().is_none());
        assert!(load.is_loading());
    }

    /// A hung test names the code that started a load, not the line in here that spawns for it:
    /// the three ways to start one hand their caller on.
    #[test]
    fn a_load_in_flight_is_named_by_the_code_that_started_it() {
        let background = Background::new(egui::Context::default());
        let (_release, released) = tokio::sync::watch::channel(());
        let held = |mut released: tokio::sync::watch::Receiver<()>| async move {
            let _released_or_test_gone = released.changed().await;
            Ok(3)
        };
        let mut load = Load::default();
        let (mut live, mut streaming) = (Live::default(), Live::default());
        let first = line!() + 1;
        load.start(&background, held(released.clone()));
        live.start(&background, held(released.clone()));
        streaming.start_streaming(&background, |_publisher| held(released));

        let mut places: Vec<(&str, u32)> = background
            .in_flight()
            .iter()
            .map(|(place, _started)| (place.file(), place.line()))
            .collect();
        places.sort_unstable();
        let here = |line| (file!(), line);
        assert_eq!(places, [here(first), here(first + 1), here(first + 2)]);
    }

    #[test]
    fn a_finished_load_gives_its_value_once_and_is_idle_after() {
        let mut load = Load::Loading(Task::ready(Ok(3)));
        assert_eq!(load.take_finished(), Some(Ok(3)));
        assert!(load.is_idle());
        assert_eq!(load.take_finished(), None);
    }

    #[test]
    fn a_failed_load_gives_its_error_text() {
        let mut load =
            Load::<u32>::Loading(Task::ready(Err(ProviderError::Local("no repo".into()))));
        assert_eq!(load.take_finished(), Some(Err("no repo".to_owned())));
        assert!(load.is_idle());
    }

    #[test]
    fn a_value_on_the_way_shows_until_the_result_replaces_it() {
        let background = Background::new(egui::Context::default());
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let mut live = Live::default();
        live.start_streaming(&background, move |publisher| async move {
            publisher.publish(1);
            let _released_or_test_gone = released.await;
            Ok(3)
        });
        poll_until("the value on the way arrives", || live.poll());
        assert_eq!((live.ready(), live.is_loading(), live.version()), (Some(&1), true, 1));
        release.send(()).expect("the load waits");
        poll_until("the result arrives", || live.poll());
        assert_eq!((live.ready(), live.is_loading(), live.version()), (Some(&3), false, 2));
    }

    /// Another list's rows patched into a failed card show, and the card still says its own load
    /// failed; a value of its own load clears the failure.
    #[test]
    fn a_patch_keeps_the_error() {
        let failed = Task::ready(Err(ProviderError::Local("offline".into())));
        let mut live = Live { next: Load::Loading(failed), ..Live::seeded(Some(1)) };
        assert!(!live.poll(), "a failure brings no value");
        let seen = live.version();

        live.patch(2);
        assert_eq!((live.ready(), live.refresh_error()), (Some(&2), Some("offline")));
        assert!(live.version() > seen, "pollers see the patched value");

        live.set(3);
        assert_eq!((live.ready(), live.refresh_error()), (Some(&3), None));
    }

    /// A watcher that saw a version before the clear still sees the values after it, however
    /// many arrive between two of its frames.
    #[test]
    fn versions_keep_growing_across_a_clear() {
        let mut live = Live::default();
        live.set(1);
        live.set(2);
        let seen = live.version();

        live.clear();
        live.set(3);
        live.set(4);

        assert!(live.version() > seen, "the watcher sees a newer version");
        assert_eq!(live.version(), 4, "the clear kept the version");
    }
}
