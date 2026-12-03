//! A list row as the statuses see it: what its listing tells about its checks and votes, when that
//! listing answered, and the status the lists hold for it (the parent module's doc).

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use cv_runtime::lists::{Columns, HeldStatus, StatusPart};
use review_core::http::Api;
use review_core::{CheckState, ProviderKind, PullRequestSummary, WallTime};

use super::super::pauses::Pauses;
use super::super::queries::ConnectionResult;
use super::plan::plan;

/// A list row, as far as its checks and votes go.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StatusRow {
    pub connection_id: String,
    pub kind: ProviderKind,
    pub has_token: bool,
    pub repository_key: String,
    pub number: u64,
    /// The pull request's storage key: the page's requests and failures are kept by it.
    pub storage_key: String,
    /// When the listing that shows the row last answered, its own answer or another page's it
    /// caught up with, a unit whose last load failed aside (`ConnectionResult::listed_wall`);
    /// `None` before any.
    pub listed_at: Option<WallTime>,
    /// The listing's combined checks state, where it carries one.
    pub rollup: Option<CheckState>,
    /// The row waits for its card's own listing ([`waits_for_listing`]).
    pub waits_for_listing: bool,
    /// Whether a live listing that reports every vote took the row over after its status was
    /// asked.
    pub votes: Votes,
    /// What the listing tells about the pull request ([`fingerprint`]).
    pub fingerprint: u64,
    /// The status the lists hold for the row, as its card last read it.
    pub held: Option<Arc<StatusPart>>,
    /// A listing sent after the held status overrules it (`cv_runtime::lists::columns`).
    pub is_overruled: bool,
    /// The earliest expiry of a vote or reviewer write of the user's still laid on the row
    /// (`HeldStatus::awaits`): past it the row asks once for a status asked after it.
    pub awaits: Option<WallTime>,
    /// When a listing last brought or confirmed the held status; `None` for a requested one no
    /// listing confirmed: one asked before the request confirms it whether it landed before or
    /// after the request's answer.
    pub landed: Option<WallTime>,
    /// The wall clock of the frame that reads the row: its renewal and its failure are decided
    /// against it (the parent module's doc).
    pub now: WallTime,
}

impl StatusRow {
    /// `summary`, stored under `storage_key`, as `card` shows it at `now` with the status `held`,
    /// whose `columns` say whether its listing overrules it, while the frame's `pauses` hold
    /// requests back.
    pub(crate) fn new(
        card: &ConnectionResult,
        storage_key: String,
        summary: &PullRequestSummary,
        held: Option<&HeldStatus>,
        columns: &Columns<'_>,
        pauses: &Pauses,
        now: WallTime,
    ) -> Self {
        let mut row = Self {
            connection_id: card.connection_id.clone(),
            kind: card.kind,
            has_token: card.has_token(),
            repository_key: summary.repository_key.clone(),
            number: summary.number,
            storage_key,
            listed_at: card.listed_wall(),
            rollup: summary.checks.map(CheckState::from),
            waits_for_listing: false,
            votes: Votes::of(held),
            fingerprint: fingerprint(summary),
            held: held.map(|held| Arc::clone(&held.part)),
            is_overruled: columns.is_overruled,
            awaits: held.and_then(|held| held.awaits),
            landed: held.and_then(|held| held.landed),
            now,
        };
        row.waits_for_listing = waits_for_listing(card, pauses, plan(&row).api());
        row
    }
}

/// Whether the rows of `card` wait for its own listing (the parent module's doc), the one home of
/// the rule:
/// - while a unit of the card's own list has neither answered nor failed in this run, whatever
///   another unit did and whether or not the card previews rows other lists brought: asked before
///   that unit lands, a row would ask again right after, and a GitHub search row would ask for the
///   status the full unit brings;
/// - while the card shows a saved copy of an earlier run, until the refresh fails;
/// - neither while `pauses` keep the unit or the refresh from going out and leave the status's own
///   API free (below).
///
/// A unit stops being unanswered when it answers, when its load fails with any error (a rate
/// limit's included), and when its saved copy of an earlier run is restored (then the second
/// clause holds the rows); it is unanswered again when its rows are evicted or a failure of a unit
/// that never answered is forgotten. A unit the store holds no record of counts as unanswered: the
/// card plans every unit of its recipe, so its load follows.
///
/// A host's rate-limit pause sends a unit no load and records no error until the pause ends or
/// "Retry now" sends its probe. Where the pause leaves the API of the rows' status (`status_api`,
/// the plan's) free, it lifts both clauses: an unanswered unit whose API it holds no longer counts,
/// and a saved copy stops waiting once every API of the card's units is held, so no refresh can
/// go out (`ConnectionResult::is_wholly_held`). The rows then ask now, through their own API
/// (GitHub and GitLab list repositories over REST and ask statuses over GraphQL), and once more
/// when the unit or the refresh has answered after the pause. Where the pause holds the status's
/// API as well (a GitHub search unit, any Azure DevOps unit), both clauses stay: the request would
/// only wait at the gate beside the unit and go out just before it lands.
fn waits_for_listing(card: &ConnectionResult, pauses: &Pauses, status_api: Option<Api>) -> bool {
    let holds = |api: Api| pauses.holds(&card.connection_id, api);
    let lifts = !status_api.is_some_and(holds);
    let is_first_load = card
        .sources()
        .iter()
        .any(|source| source.is_unanswered && !(lifts && source.api.is_some_and(holds)));
    let is_refreshing = card.is_saved()
        && card.refresh_error().is_none()
        && !(lifts && card.is_wholly_held(pauses));
    is_first_load || is_refreshing
}

/// Whether the row's votes were listed since its status was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Votes {
    /// A live listing that reports every vote took the row over after the status was asked
    /// (`HeldStatus::has_votes_listed_since`): a vote since then would have changed the row.
    Relisted,
    /// No such listing: a vote since the status need not show in the row.
    NotRelisted,
}

impl Votes {
    fn of(held: Option<&HeldStatus>) -> Self {
        if held.is_some_and(HeldStatus::has_votes_listed_since) {
            Self::Relisted
        } else {
            Self::NotRelisted
        }
    }
}

/// What the listing tells about a pull request, as one number: two rows with the same one show
/// the same update time, state, draft flag, votes and combined checks, and, where the row carries
/// no update time (Azure DevOps), the same head. Where it carries one, a push moves it, and a head
/// a detail planted on a row that named none (a GitHub search row) proves no change: the same
/// split as the changed marks' (`changes.rs`, `host_state`).
pub(super) fn fingerprint(summary: &PullRequestSummary) -> u64 {
    let mut hasher = DefaultHasher::new();
    if summary.updated_at.is_none() {
        summary.head_sha.hash(&mut hasher);
    }
    summary.updated_at.hash(&mut hasher);
    summary.state.hash(&mut hasher);
    summary.is_draft.hash(&mut hasher);
    summary.checks.hash(&mut hasher);
    for reviewer in &summary.reviewers {
        reviewer.identity.id.hash(&mut hasher);
        reviewer.vote.hash(&mut hasher);
    }
    hasher.finish()
}
