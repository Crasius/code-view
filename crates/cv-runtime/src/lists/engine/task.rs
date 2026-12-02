//! One load: a batch of units asked in one request, its answers merged into the store from the
//! task itself, and the failed units of a batch that did not fail as a whole, or that failed as a
//! whole once the retry steps were used up, asked again unit by unit (module doc of [`super`]).
//! A unit asked again alone lands with the batch's ask time, not with its own: the units of the
//! batch come due together and share a request again, whatever the failure was.

use std::collections::HashMap;
use std::time::Duration;

use review_core::http::{self, Api, Class};
use review_core::listing::{ErrorKind, Mode, UnitAnswer, UnitId, UnitKind, UnitRequest, UnitRows};
use review_core::{ProviderError, WallTime};

use super::{JournalLine, Logged, Shared};
use crate::lists::entry::{ConnectionStamp, UnitKey};
use crate::lists::policy;
use crate::lists::store::UnitFacts;

/// Due units of one connection, kind and API, asked together.
pub(super) struct Batch {
    connection: ConnectionStamp,
    kind: UnitKind,
    api: Api,
    /// The most urgent class of its units.
    class: Class,
    units: Vec<(UnitKey, UnitRequest)>,
    /// Every unit holds a network or server failure and used up its retry steps
    /// (`policy::is_past_the_steps`): a retry at the interval. After undecodable answers, the
    /// first whole network failure is asked again as one request at the first step. A limit or a
    /// refusal held between two network failures past the steps costs one shared round before
    /// the units are asked alone again.
    is_past_the_steps: bool,
}

impl Batch {
    pub(super) fn keys(&self) -> impl Iterator<Item = UnitKey> + '_ {
        self.units.iter().map(|(key, _)| key.clone())
    }

    /// The connection and kind its request counts against in the in-flight bound.
    pub(super) fn request(&self) -> (ConnectionStamp, UnitKind) {
        (self.connection.clone(), self.kind)
    }
}

/// The loads in start order, grouped into batches of at most `ListUnit.batch` units of one
/// connection, kind and API. Each request carries the decided mode, the widest window the lists
/// that name the unit ask for (`UnitFacts::ask_window`) and its learned page size.
pub(super) fn batches(loads: Vec<(&UnitFacts, Class, Mode)>) -> Vec<Batch> {
    let mut batches: Vec<Batch> = Vec::new();
    for (facts, class, mode) in loads {
        let request = UnitRequest {
            unit: facts.unit.clone(),
            mode,
            window: facts.ask_window,
            page_size: facts.page_size,
        };
        let (connection, kind, api) = (&facts.key.connection, facts.unit.kind, facts.unit.api);
        let room = facts.unit.batch.max(1);
        let is_past_the_steps = facts
            .error
            .as_ref()
            .is_some_and(|error| matches!(error.kind, ErrorKind::Network | ErrorKind::Server))
            && policy::is_past_the_steps(facts.failures);
        let open = batches.iter_mut().find(|batch| {
            batch.connection == *connection
                && batch.kind == kind
                && batch.api == api
                && batch.units.len() < room
        });
        match open {
            Some(batch) => {
                batch.class = batch.class.max(class);
                batch.is_past_the_steps &= is_past_the_steps;
                batch.units.push((facts.key.clone(), request));
            }
            None => batches.push(Batch {
                connection: connection.clone(),
                kind,
                api,
                class,
                units: vec![(facts.key.clone(), request)],
                is_past_the_steps,
            }),
        }
    }
    batches
}

/// Runs batch `number` to its end; it and its units leave the flight however the task ends.
pub(super) async fn run(batch: Batch, number: u64, shared: Shared) {
    let Batch { connection, class, units, is_past_the_steps, .. } = batch;
    let keys = units.iter().map(|(key, _)| key.clone()).collect();
    let mut landing = Landing { shared: shared.clone(), number, keys, lines: Vec::new() };
    let requests: Vec<UnitRequest> = units.iter().map(|(_, request)| request.clone()).collect();
    let (asked, answers, took) = ask(&shared, &connection, class, &requests).await;
    let mut outcomes = by_unit(answers);
    // A whole failure is asked again unit by unit only at the interval: a host that is down costs
    // single requests once per interval, and one unit that fails the shared request (a search
    // the host answers with 502) lets the others load at that rate.
    let asks_alone = units.len() > 1 && (is_past_the_steps || !failed_whole(&units, &outcomes));
    for (key, request) in &units {
        let outcome = take(&mut outcomes, request);
        let is_asked_again = asks_alone
            && outcome.as_ref().is_err_and(|error| ErrorKind::of(error) != ErrorKind::RateLimited);
        if !is_asked_again {
            landing.land(key, request, (asked, took), outcome, class);
            continue;
        }
        // It lands with the batch's ask time: the units of the batch come due together and share
        // a request again, however long the single asks before it took. Its answer, dated no
        // later than a neighbour's failure in this round, does not wake that neighbour: it waits
        // its retry step (`policy/retry.rs`).
        let (_, answers, took) =
            ask(&shared, &connection, class, std::slice::from_ref(request)).await;
        let outcome = take(&mut by_unit(answers), request);
        landing.land(key, request, (asked, took), outcome, class);
    }
}

/// Every unit of the batch failed with a network or server error: the host or the way to it
/// failed, not one listing, and asking each unit alone would only multiply the requests.
fn failed_whole(units: &[(UnitKey, UnitRequest)], outcomes: &HashMap<UnitId, Outcome>) -> bool {
    units.iter().all(|(_, request)| {
        outcomes.get(&request.unit.id).is_some_and(|outcome| {
            outcome.as_ref().is_err_and(|error| {
                matches!(ErrorKind::of(error), ErrorKind::Network | ErrorKind::Server)
            })
        })
    })
}

/// Sends `requests` in `class`, failing at once at a paused host: when it was asked, the
/// answers, and how long they took.
async fn ask(
    shared: &Shared,
    connection: &ConnectionStamp,
    class: Class,
    requests: &[UnitRequest],
) -> (WallTime, Vec<UnitAnswer>, Duration) {
    let asked = shared.clock.wall();
    let started = shared.clock.mono();
    let answers = shared.fetcher.load(connection, requests);
    let answers = http::in_class(class, http::without_waiting(answers)).await;
    (asked, answers, shared.clock.mono().saturating_sub(started))
}

type Outcome = Result<UnitRows, ProviderError>;

fn by_unit(answers: Vec<UnitAnswer>) -> HashMap<UnitId, Outcome> {
    answers.into_iter().map(|answer| (answer.unit, answer.outcome)).collect()
}

/// The outcome of `request`'s unit; an answer that left the unit out failed it.
fn take(outcomes: &mut HashMap<UnitId, Outcome>, request: &UnitRequest) -> Outcome {
    outcomes.remove(&request.unit.id).unwrap_or_else(|| {
        Err(ProviderError::Decode(format!("The answer left out {}.", request.unit.label)))
    })
}

/// The units of a running batch and the journal lines their landings wrote. Its drop takes the
/// units out of the flight, also when the task ends early (cancelled, or a panic).
struct Landing {
    shared: Shared,
    /// The batch's number in the flight.
    number: u64,
    keys: Vec<UnitKey>,
    lines: Vec<JournalLine>,
}

impl Landing {
    /// Merges `outcome` into the store as the answer to the fetch sent at `asked`.
    fn land(
        &mut self,
        key: &UnitKey,
        request: &UnitRequest,
        (asked, took): (WallTime, Duration),
        outcome: Outcome,
        class: Class,
    ) {
        let shared = &self.shared;
        let logged = match outcome {
            Ok(rows) => {
                let count = rows.rows.len();
                shared.store.merge_answer(key, asked, rows);
                Logged::Loaded { rows: count, took }
            }
            Err(error) => {
                let kind = ErrorKind::of(&error);
                shared.store.fail_unit(key, asked, error);
                Logged::Failed { kind, took }
            }
        };
        self.lines.push(JournalLine {
            at: shared.clock.wall(),
            connection: key.connection.id.clone(),
            unit: key.unit.clone(),
            label: request.unit.label.clone(),
            class: Some(class),
            logged,
        });
    }
}

impl Drop for Landing {
    fn drop(&mut self) {
        let lines = std::mem::take(&mut self.lines);
        self.shared.flight().end(self.number, &self.keys, lines);
    }
}
