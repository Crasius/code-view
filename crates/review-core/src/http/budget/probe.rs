//! The probe on its way through a paused gate: the ticket that names it, what a request carries
//! until its answer decides the pause ([`Probing`]), and the decision a GraphQL answer carries to
//! whoever reads its body ([`ProbeAnswer`]). The probe's life is in `gate.rs`.

use std::sync::{Arc, Mutex, PoisonError};

use reqwest::Response;

use super::Api;
use super::gate::Gate;
use crate::error::{ProviderError, Result};

/// One probe on its way: its gate and its number, which every verdict names (`gate.rs`, the
/// probe's life).
pub(super) struct Ticket {
    pub(super) gate: Arc<Gate>,
    pub(super) number: u64,
}

/// The probe a request carries through a paused gate, until its answer decides the pause. Dropped
/// undecided (the request went away), it is armed again for the next request.
pub(super) struct Probing(pub(super) Option<Ticket>);

impl Probing {
    /// Answered with a success status. GraphQL reports a spent quota in the body of such an
    /// answer (GitHub's `RATE_LIMITED` (documented)), so there the response carries the decision to
    /// whoever reads the body ([`ProbeAnswer`]); elsewhere the success ends the pause now.
    pub(super) fn succeeded(&mut self, response: &mut Response, api: Api) {
        let Some(ticket) = self.0.take() else {
            return;
        };
        match api {
            Api::GraphQl => {
                response
                    .extensions_mut()
                    .insert(ProbeAnswer(Arc::new(Verdict(Mutex::new(Some(ticket))))));
            }
            Api::Rest => ticket.gate.probe_succeeded(ticket.number),
        }
    }

    /// Answered with a limit: the pause stays, with no probe.
    pub(super) fn limited(&mut self) {
        if let Some(ticket) = self.0.take() {
            ticket.gate.spend_probe(ticket.number);
        }
    }

    /// Answered with no limit and no success, or not at all: the pause stays, without a probe.
    pub(super) fn unanswered(&mut self) {
        if let Some(ticket) = self.0.take() {
            ticket.gate.end_probe(ticket.number, false);
        }
    }
}

impl Drop for Probing {
    fn drop(&mut self) {
        if let Some(ticket) = self.0.take() {
            ticket.gate.end_probe(ticket.number, true);
        }
    }
}

/// A GraphQL probe answered with a success status, kept in the response's extensions until its
/// body is read: only the body decides it. The reader takes it out first and settles it
/// ([`super::super::read_checked`] by what its reader made of the body, [`super::super::Fetched`] once the body
/// is in, for GitLab, whose limits come as statuses). Dropped undecided (the body read failed,
/// the read was cancelled, or nobody read the body), it arms the probe again: the pause stays.
#[derive(Clone)]
pub(crate) struct ProbeAnswer(Arc<Verdict>);

/// The probe a [`ProbeAnswer`] still has to decide; shared by its clones.
struct Verdict(Mutex<Option<Ticket>>);

impl ProbeAnswer {
    /// The probe answer `response` carries, if any.
    pub(crate) fn take(response: &mut Response) -> Option<Self> {
        response.extensions_mut().remove::<Self>()
    }

    /// Settles the probe by what the body said: no limit ends the pause, a limit spends the
    /// probe, and a body that did not decode decides nothing (the probe is armed again). An error
    /// the host reported in a readable body is an answer without a limit.
    pub(crate) fn settle<T>(&self, answer: &Result<T>) {
        match answer {
            Ok(_) | Err(ProviderError::Status { .. }) => {
                if let Some(ticket) = self.decide() {
                    ticket.gate.probe_succeeded(ticket.number);
                }
            }
            Err(ProviderError::RateLimited { .. }) => {
                if let Some(ticket) = self.decide() {
                    ticket.gate.spend_probe(ticket.number);
                }
            }
            Err(_) => {}
        }
    }

    fn decide(&self) -> Option<Ticket> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl Drop for Verdict {
    fn drop(&mut self) {
        let ticket = self.0.get_mut().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(ticket) = ticket {
            ticket.gate.end_probe(ticket.number, true);
        }
    }
}
