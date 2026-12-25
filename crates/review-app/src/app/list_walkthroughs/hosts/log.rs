//! The ordered request log of a scripted host: every request in the order the host saw it, with
//! the phase the test had entered, so a walkthrough asks "which requests, in which order, in which
//! phase" and a failing assertion prints the whole log.
//!
//! A request's target is its path, and for a GraphQL request `path#unit` (`/api/graphql#search`):
//! GraphQL sends every unit to one path, so the host names the unit from the document. A pattern
//! (here and in the script's rules, [`matches`]) is the target with `*` for any run of characters;
//! a pattern without `#` names the path whatever the unit.

use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::super::super::recording::template;

/// The phase a host's log starts in.
pub(crate) const START: &str = "start";

/// One request as the host saw it.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    /// Its place in the log, from 0.
    pub seq: usize,
    pub phase: String,
    pub method: String,
    /// The path below the host's origin, as sent.
    pub path: String,
    /// [`Self::path`] with ids and project paths as placeholders (`/projects/:project/...`).
    pub template: String,
    /// The URL's query, or a GraphQL request's search string (`q`) or variables.
    pub query: String,
    /// The GraphQL unit the host named (`search`, `statuses`); empty for REST.
    pub unit: String,
}

impl Entry {
    /// Whether `pattern` names this request ([`matches`]).
    pub(crate) fn is(&self, pattern: &str) -> bool {
        matches(pattern, &self.path, &self.unit)
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let unit = if self.unit.is_empty() { String::new() } else { format!("#{}", self.unit) };
        write!(
            formatter,
            "{:>4} [{}] {} {}{unit} {}",
            self.seq, self.phase, self.method, self.template, self.query
        )
    }
}

/// The requests of one host, in order, each under the phase entered last. The phase and the
/// entries share one lock, so a request's place and its phase agree: no request filed under a new
/// phase comes before one filed under the phase before.
pub(crate) struct RequestLog {
    state: Mutex<State>,
}

struct State {
    phase: String,
    entries: Vec<Entry>,
}

impl Default for RequestLog {
    fn default() -> Self {
        Self { state: Mutex::new(State { phase: START.to_owned(), entries: Vec::new() }) }
    }
}

impl RequestLog {
    /// Files the requests from now on under `phase`.
    pub(crate) fn enter(&self, phase: &str) {
        phase.clone_into(&mut self.state().phase);
    }

    /// Adds a request at the end, under the current phase.
    pub(super) fn record(&self, method: &str, path: &str, query: String, unit: &str) {
        let mut state = self.state();
        let entry = Entry {
            seq: state.entries.len(),
            phase: state.phase.clone(),
            method: method.to_owned(),
            path: path.to_owned(),
            template: template(path),
            query,
            unit: unit.to_owned(),
        };
        state.entries.push(entry);
        cv_testkit::signal::notify();
    }

    /// Every request so far, in order.
    pub(crate) fn entries(&self) -> Vec<Entry> {
        self.state().entries.clone()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The requests of `phase`, in order.
    pub(crate) fn in_phase(&self, phase: &str) -> Vec<Entry> {
        self.entries().into_iter().filter(|entry| entry.phase == phase).collect()
    }

    /// The places ([`Entry::seq`]) of the requests `pattern` names, in order.
    pub(crate) fn order_of(&self, pattern: &str) -> Vec<usize> {
        self.entries().iter().filter(|entry| entry.is(pattern)).map(|entry| entry.seq).collect()
    }

    /// How many requests of `phase` `pattern` names.
    pub(crate) fn count(&self, phase: &str, pattern: &str) -> usize {
        self.in_phase(phase).iter().filter(|entry| entry.is(pattern)).count()
    }

    /// The requests of `phase` that one of `patterns` names, in order: a kind of request that
    /// spans several targets (every list request of a host), without the others of the phase.
    pub(crate) fn of_kinds(&self, phase: &str, patterns: &[&str]) -> Vec<Entry> {
        let entries = self.in_phase(phase).into_iter();
        entries.filter(|entry| patterns.iter().any(|pattern| entry.is(pattern))).collect()
    }

    /// The requests `pattern` names whose query holds `text`, in order: requests to one target
    /// that differ only by their query (GitHub's owner, role and repository searches, a GitLab
    /// listing's scope).
    pub(crate) fn with_query(&self, pattern: &str, text: &str) -> Vec<Entry> {
        let entries = self.entries().into_iter();
        entries.filter(|entry| entry.is(pattern) && entry.query.contains(text)).collect()
    }

    /// The first request `later` names that came after the first one `earlier` names; `None`
    /// when `earlier` never came or nothing `later` names followed it.
    pub(crate) fn first_after(&self, earlier: &str, later: &str) -> Option<Entry> {
        let entries = self.entries();
        let start = entries.iter().position(|entry| entry.is(earlier))?;
        entries.into_iter().skip(start + 1).find(|entry| entry.is(later))
    }
}

/// One line per request, for a failing assertion's message.
impl fmt::Display for RequestLog {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for entry in self.entries() {
            writeln!(formatter, "{entry}")?;
        }
        Ok(())
    }
}

/// Whether `pattern` names the request to `path` of `unit` (empty for REST): the pattern is
/// matched against `path#unit` when it holds a `#`, else against `path`; `*` stands for any run of
/// characters, `/` included.
pub(crate) fn matches(pattern: &str, path: &str, unit: &str) -> bool {
    if pattern.contains('#') {
        glob(pattern.as_bytes(), format!("{path}#{unit}").as_bytes())
    } else {
        glob(pattern.as_bytes(), path.as_bytes())
    }
}

/// `pattern` with `*` as any run of bytes against the whole of `text`; the last `*` seen takes
/// over on a mismatch, so the walk stays linear in practice.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    let (mut at, mut from) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while from < text.len() {
        match pattern.get(at) {
            Some(b'*') => {
                star = Some((at, from));
                at += 1;
            }
            Some(&byte) if byte == text[from] => {
                at += 1;
                from += 1;
            }
            _ => {
                let Some((star_at, star_from)) = star else {
                    return false;
                };
                star = Some((star_at, star_from + 1));
                at = star_at + 1;
                from = star_from + 1;
            }
        }
    }
    pattern[at..].iter().all(|&byte| byte == b'*')
}
