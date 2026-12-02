//! A scripted [`Fetcher`] and [`Gates`] for the engine's tests: answers from a function of the
//! requests, every call noted, and a hold the test releases.

use std::sync::{Arc, Mutex, PoisonError};

use review_core::ProviderKind;
use review_core::http::{self, Api};
use review_core::listing::{UnitAnswer, UnitRequest};
use tokio::sync::Semaphore;

use super::{Answers, Fetcher, Gates};
use crate::lists::ConnectionStamp;
use crate::lists::policy::ConnectionFacts;

type Answer = dyn Fn(&[UnitRequest]) -> Vec<UnitAnswer> + Send + Sync;

pub(super) struct Scripted {
    answer: Box<Answer>,
    /// The unit ids of every call, in the order they were made.
    calls: Mutex<Vec<Vec<String>>>,
    /// Every answer waits for a permit; a closed semaphore lets all through.
    hold: Arc<Semaphore>,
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
        Arc::new(Self {
            answer: Box::new(answer),
            calls: Mutex::default(),
            hold: Arc::new(Semaphore::new(0)),
        })
    }

    pub(super) fn release(&self) {
        self.hold.close();
    }

    pub(super) fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Fetcher for Scripted {
    fn load(&self, _connection: &ConnectionStamp, requests: &[UnitRequest]) -> Answers {
        let ids = requests.iter().map(|request| request.unit.id.to_string()).collect();
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(ids);
        let answers = (self.answer)(requests);
        let hold = self.hold.clone();
        Box::pin(async move {
            // A closed semaphore is the release; a permit is never handed out.
            let _released = hold.acquire().await;
            answers
        })
    }
}

/// A host with a token, whose REST gate the test may pause.
#[derive(Default)]
pub(super) struct Host {
    pause: Mutex<Option<http::Pause>>,
}

impl Host {
    pub(super) fn set_pause(&self, pause: Option<http::Pause>) {
        *self.pause.lock().unwrap_or_else(PoisonError::into_inner) = pause;
    }
}

impl Gates for Host {
    fn connection(&self, _connection: &ConnectionStamp) -> ConnectionFacts {
        ConnectionFacts { has_token: true, provider: ProviderKind::GitHub }
    }

    fn pause(&self, _connection: &ConnectionStamp, api: Api) -> Option<http::Pause> {
        let pause = *self.pause.lock().unwrap_or_else(PoisonError::into_inner);
        pause.filter(|_| api == Api::Rest)
    }

    fn quota(&self, _connection: &ConnectionStamp, _api: Api) -> Option<http::QuotaReading> {
        None
    }
}
