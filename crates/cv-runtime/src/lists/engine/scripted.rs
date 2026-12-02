//! A scripted [`Fetcher`] and [`Gates`] for the engine's tests: answers from a function of the
//! requests, every call noted, a hold the test releases, and a request through the real gate.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use review_core::ProviderKind;
use review_core::http::{self, Api};
use review_core::listing::{UnitAnswer, UnitRequest, Window};
use tokio::sync::Semaphore;

use super::{Answers, Fetcher, Gates};
use crate::lists::ConnectionStamp;
use crate::lists::policy::ConnectionFacts;

type Answer = dyn Fn(&[UnitRequest]) -> Vec<UnitAnswer> + Send + Sync;

pub(super) struct Scripted {
    answer: Box<Answer>,
    /// The unit ids of every call, in the order they were made.
    calls: Mutex<Vec<Vec<String>>>,
    /// The window of every request, in the order they were made.
    windows: Mutex<Vec<Option<Window>>>,
    /// Every answer waits for a permit; a closed semaphore lets all through.
    hold: Arc<Semaphore>,
    /// Sent through `review_core::http` before each answer; its error fails every unit asked.
    through: Option<String>,
}

impl Scripted {
    /// Answers at once.
    pub(super) fn new(
        answer: impl Fn(&[UnitRequest]) -> Vec<UnitAnswer> + Send + Sync + 'static,
    ) -> Arc<Self> {
        let scripted = Self::held(answer);
        scripted.release();
        scripted
    }

    /// Answers once [`Self::release`] was called.
    pub(super) fn held(
        answer: impl Fn(&[UnitRequest]) -> Vec<UnitAnswer> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::build(Box::new(answer), None)
    }

    /// Answers at once, after a GET of `url` through the app's request gate: a load meets that
    /// host's pause where a provider would.
    pub(super) fn through(
        url: String,
        answer: impl Fn(&[UnitRequest]) -> Vec<UnitAnswer> + Send + Sync + 'static,
    ) -> Arc<Self> {
        let scripted = Self::build(Box::new(answer), Some(url));
        scripted.release();
        scripted
    }

    fn build(answer: Box<Answer>, through: Option<String>) -> Arc<Self> {
        let hold = Arc::new(Semaphore::new(0));
        Arc::new(Self { answer, calls: Mutex::default(), windows: Mutex::default(), hold, through })
    }

    pub(super) fn release(&self) {
        self.hold.close();
    }

    pub(super) fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(super) fn windows(&self) -> Vec<Option<Window>> {
        self.windows.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Fetcher for Scripted {
    fn load(&self, _connection: &ConnectionStamp, requests: &[UnitRequest]) -> Answers {
        let ids = requests.iter().map(|request| request.unit.id.to_string()).collect();
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(ids);
        let windows = requests.iter().map(|request| request.window);
        self.windows.lock().unwrap_or_else(PoisonError::into_inner).extend(windows);
        let answers = (self.answer)(requests);
        let units: Vec<_> = requests.iter().map(|request| request.unit.id.clone()).collect();
        let (hold, through) = (self.hold.clone(), self.through.clone());
        Box::pin(async move {
            // A closed semaphore is the release; a permit is never handed out.
            let _released = hold.acquire().await;
            if let Some(url) = through
                && let Err(error) = http::send(cv_testkit::http_client().get(url)).await
            {
                let failed = |unit| UnitAnswer { unit, outcome: Err(error.clone()) };
                return units.into_iter().map(failed).collect();
            }
            answers
        })
    }
}

/// A host with a token, whose REST gate the test may pause and whose quota it may report.
#[derive(Default)]
pub(super) struct Host {
    pause: Mutex<Option<http::Pause>>,
    quota: Mutex<Option<http::QuotaReading>>,
    /// How often the engine read a connection: once per connection each time it decides.
    reads: AtomicUsize,
}

impl Host {
    pub(super) fn set_pause(&self, pause: Option<http::Pause>) {
        *self.pause.lock().unwrap_or_else(PoisonError::into_inner) = pause;
    }

    pub(super) fn set_quota(&self, quota: Option<http::QuotaReading>) {
        *self.quota.lock().unwrap_or_else(PoisonError::into_inner) = quota;
    }

    pub(super) fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl Gates for Host {
    fn connection(&self, _connection: &ConnectionStamp) -> ConnectionFacts {
        self.reads.fetch_add(1, Ordering::SeqCst);
        ConnectionFacts { has_token: true, provider: ProviderKind::GitHub, is_held: false }
    }

    fn pause(&self, _connection: &ConnectionStamp, api: Api) -> Option<http::Pause> {
        let pause = *self.pause.lock().unwrap_or_else(PoisonError::into_inner);
        pause.filter(|_| api == Api::Rest)
    }

    fn quota(&self, _connection: &ConnectionStamp, api: Api) -> Option<http::QuotaReading> {
        let quota = *self.quota.lock().unwrap_or_else(PoisonError::into_inner);
        quota.filter(|_| api == Api::Rest)
    }
}
