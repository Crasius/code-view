//! The row table: one record per pull request, whatever listed it, and the user's writes on top.
//!
//! A record holds the copy last taken in (the observation), when the request that carried it was
//! sent and where it came from, and the copy every list shows: the observation with the active
//! write overlays applied. An observation takes over the record by the merge guard:
//!
//! 1. An unknown pull request a listing brings is inserted.
//! 2. Where both copies carry the host's update time and the incoming one is older, its source
//!    lags (GitHub's search index trails its REST API): the held copy stays. The sighting still
//!    counts for membership; that is the unit's business, not the row's.
//! 3. Where both carry the same update time, or one carries none (Azure DevOps lists carry none),
//!    the copy asked for later wins. A held copy asked after now was asked before the wall clock
//!    was set back (D22): the incoming one wins, as its unit takes the answer.
//! 4. A newer update time wins.
//!
//! What a copy that wins takes from the held one depends on where it came from:
//!
//! - **A listing** takes what its unit says its rows report ([`Reports`]) and keeps from the held
//!   copy what they do not:
//!   - Checks and line counts a unit reports stand as answered, a missing value included (a
//!     GitHub search row without a rollup after a push to a commit that starts no workflow).
//!     Those it does not report (a REST listing) stay while the head is the same.
//!   - Reviewers with their votes (Azure DevOps, GitHub's full search node) stand, an empty list
//!     included: a removed reviewer leaves.
//!   - Every reviewer without votes (GitLab's listings): the held reviewers whose vote is in stay,
//!     the held ones without a vote give way to the answer's. A reviewer asked again keeps the
//!     vote, as GitHub's full row shows them.
//!   - Only the pending requests (GitHub's REST listing): over reviewers an answer with votes
//!     brought, every held reviewer stays and the requests it does not name are added, since a
//!     reviewer the requests leave out may be one by a review or comment (the full row names
//!     commenters, dismissed reviewers and bots without a vote); a request taken back leaves with
//!     the next answer with votes. Over reviewers no such answer brought (a row only the REST
//!     listing names), the rule above: the held votes stay and the requests stand.
//!     Who brought the held reviewers is the record's (`RowRecord::has_votes`), so a row stays the
//!     same while a full and a REST answer take turns.
//!   - No reviewers (GitHub's slim owner node): the held list stays when the row names none.
//!   - The head and target commits a row does not name stay.
//!
//!   A unit that reports nothing ([`Reports::NOTHING`], also a unit saved before units said what
//!   they report) keeps the held reviewers when it names none and the held checks and line counts
//!   while the head is the same, and takes what it does name.
//! - **A detail** (the pull request page's read) changes only what a detail owns
//!   ([`take_shared`] and the commits): state, title, draft flag, update time, target branch, and
//!   the head and target commits it names. Every other field stays as the listings brought it:
//!   a host's detail reads some of them otherwise than its listing, so a detail would swap them
//!   back and forth with every read, and the next listing would mark the row changed. \[observed\]
//!   in GitHub's mappings: the REST detail names the author by login where the search names them
//!   (`identity::optional_user`), and carries no checks; the page strips its line counts before
//!   it feeds the row (`learned_row` in `cv-pr-session`). The labels and reviewers it does carry
//!   are kept from the listing by decision: one source per field, so a read never flips them. The
//!   checks and line counts go only when the detail proves another commit: its head differs from
//!   the held one and the held copy is older (its update time is earlier, or one of the two
//!   carries none, as on Azure DevOps). A held copy that names no head (a GitHub search row) keeps
//!   them; a comment or review moves the update time without a commit, and the next listing
//!   brings the current ones. A held copy with the detail's update time keeps them too: a GitHub
//!   search listing names no head, so the held head may be one an earlier detail left while the
//!   listing already brought the current commit's checks and line counts for that time.
//!   A detail changes only rows the table holds, which are the rows a unit names and the rows a
//!   write of the user's still waits on (`Rows::retain`): the store does not take in a detail of
//!   any other pull request (`ListStore::learn_row`), since the next answer of any unit would drop
//!   it again (`state.rs`); the page keeps its own detail.
//!
//! An overlay is a write of the user's that succeeded: it is applied to every observation. No
//! observation inside its window retires it, not even one that shows the write: lists come from
//! endpoints that lag apart, and a later answer of another source that still lags would win by
//! rule 3 (rows without an update time) and put the old state back inside the window. Its expiry
//! (the time the caller gave) does not drop it on the clock alone, since the answer asked right
//! after the write may still lag and nothing asks again before the next interval: at the expiry
//! the units that list its row are asked once more, and the overlay ends when one of them takes an
//! answer asked at or after the expiry, at a reload by hand, or at [`OVERLAY_BOUND`] past the
//! expiry.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use review_core::listing::{Reports, ReviewerReport};
use review_core::{DiffStat, PullRequestSummary, ReviewVote, Reviewer, WallTime};

use super::units::Want;
use crate::route::PullRequestKey;

/// How long an overlay past its expiry waits at most for an answer asked after it: our number.
/// Ten minutes leave a focused window several retries of a unit that fails, and keep a unit that
/// keeps failing, or a row no unit lists any more, from holding the write on its row for good.
pub(crate) const OVERLAY_BOUND: Duration = Duration::from_secs(600);

/// Where an observation of a row came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A unit's answer, with what the unit's rows report.
    Listing(Reports),
    /// The pull request page's own detail.
    Detail,
}

/// What a row record knows about its observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    /// When the request that carried the copy was sent; for a unit asked again alone, when its
    /// batch was sent (`engine/task.rs`).
    pub asked: WallTime,
    pub source: Source,
}

/// Applies a write to a row; true when it changed the row, false when the row shows it already.
pub type Apply = Arc<dyn Fn(&mut PullRequestSummary) -> bool + Send + Sync>;

/// A write of the user's on one row, applied on top of every observation of it.
#[derive(Clone)]
pub struct Overlay {
    pub row: PullRequestKey,
    pub apply: Apply,
    /// When the write succeeded.
    pub written: WallTime,
    /// When it stops being applied (`cv_services::writes::SETTLE_WINDOW` after `written`).
    pub expires: WallTime,
}

impl fmt::Debug for Overlay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Overlay")
            .field("row", &self.row)
            .field("written", &self.written)
            .field("expires", &self.expires)
            .finish_non_exhaustive()
    }
}

struct RowRecord {
    observed: Arc<PullRequestSummary>,
    shown: Arc<PullRequestSummary>,
    observation: Observation,
    /// The bytes of the observed copy, weighed by the caller before the lock.
    weight: usize,
    /// The held reviewers stand on an answer that named every reviewer with their vote, with the
    /// requests a [`ReviewerReport::Requested`] answer added since: they stay until the next
    /// such answer (module doc).
    has_votes: bool,
}

/// An overlay as the row table holds it.
struct Laid {
    overlay: Overlay,
    /// What asks for the units that list its row, again at its expiry.
    want: Want,
    /// The expiry passed and its units were asked once more.
    is_asked_again: bool,
}

/// A row whose overlay reached its expiry: its units are asked once more with `want`, for a load
/// sent at or after `at`.
pub(crate) struct AskAgain {
    pub(crate) row: PullRequestKey,
    pub(crate) want: Want,
    pub(crate) at: WallTime,
}

/// Every row the store holds, and the overlays on them.
#[derive(Default)]
pub(crate) struct Rows {
    records: HashMap<PullRequestKey, RowRecord>,
    overlays: Vec<Laid>,
}

impl Rows {
    /// Takes `row`, asked for at `asked` and weighing `weight` bytes, in by the merge guard at
    /// `now`; true when the copy lists show changed.
    pub(crate) fn observe(
        &mut self,
        key: &PullRequestKey,
        row: PullRequestSummary,
        observation: Observation,
        weight: usize,
        now: WallTime,
    ) -> bool {
        let Some(held) = self.records.get(key) else {
            let has_votes = matches!(
                observation.source,
                Source::Listing(Reports { reviewers: ReviewerReport::WithVotes, .. })
            );
            let shown = Arc::new(self.overlaid(key, &row));
            let observed = Arc::new(row);
            let record = RowRecord { observed, shown, observation, weight, has_votes };
            self.records.insert(key.clone(), record);
            return true;
        };
        let held_asked = held.observation.asked;
        let (row, has_votes) = match observation.source {
            Source::Listing(reports) => {
                let has_votes = has_votes_after(reports.reviewers, &row, held.has_votes);
                (listing_over(row, &held.observed, held.has_votes, reports), has_votes)
            }
            Source::Detail => (detail_over(&row, &held.observed), held.has_votes),
        };
        if !takes_over(&row, observation.asked, &held.observed, held_asked, now) {
            return false;
        }
        let shown = self.overlaid(key, &row);
        let Some(held) = self.records.get_mut(key) else {
            return false;
        };
        held.observed = Arc::new(row);
        // A detail's copy is the held one with a few fields changed: it weighs what the held copy
        // weighed, not what the caller weighed of the detail's stripped row.
        if observation.source != Source::Detail {
            held.weight = weight;
        }
        held.observation = observation;
        held.has_votes = has_votes;
        replace_if_changed(&mut held.shown, shown)
    }

    /// Lays `overlay` on its row from now on; `want` asks its units again at its expiry. True when
    /// the shown copy changed.
    pub(crate) fn add_overlay(&mut self, overlay: Overlay, want: Want) -> bool {
        let key = overlay.row.clone();
        self.overlays.push(Laid { overlay, want, is_asked_again: false });
        self.reshow(&key)
    }

    /// Drops every overlay (a reload by hand: the rows take the host's word); true when a shown
    /// copy changed.
    pub(crate) fn retire_overlays(&mut self) -> bool {
        let keys: Vec<PullRequestKey> =
            self.overlays.drain(..).map(|laid| laid.overlay.row).collect();
        keys.iter().fold(false, |is_changed, key| self.reshow(key) | is_changed)
    }

    /// At `now`: the overlays that reached their expiry ask their units once more (returned), and
    /// those past [`OVERLAY_BOUND`] after it are dropped; true when a shown copy changed.
    pub(crate) fn expire(&mut self, now: WallTime) -> (bool, Vec<AskAgain>) {
        let mut asks = Vec::new();
        for laid in self.overlays.iter_mut().filter(|laid| laid.overlay.expires <= now) {
            if !laid.is_asked_again {
                laid.is_asked_again = true;
                let at = laid.overlay.expires;
                asks.push(AskAgain { row: laid.overlay.row.clone(), want: laid.want, at });
            }
        }
        let is_over = |laid: &Laid| laid.overlay.expires.plus(OVERLAY_BOUND) <= now;
        (self.drop_overlays(is_over), asks)
    }

    /// A unit's answer asked at `asked` listed the rows `listed` names, or did before: the overlays
    /// on them that expired at or before `asked` end. True when a shown copy changed.
    pub(crate) fn settle(
        &mut self,
        asked: WallTime,
        listed: impl Fn(&PullRequestKey) -> bool,
    ) -> bool {
        self.drop_overlays(|laid| laid.overlay.expires <= asked && listed(&laid.overlay.row))
    }

    /// Drops the overlays `ends` picks; true when a shown copy changed.
    fn drop_overlays(&mut self, ends: impl Fn(&Laid) -> bool) -> bool {
        if !self.overlays.iter().any(&ends) {
            return false;
        }
        let (ended, active): (Vec<Laid>, Vec<Laid>) = self.overlays.drain(..).partition(ends);
        self.overlays = active;
        ended.iter().fold(false, |is_changed, laid| self.reshow(&laid.overlay.row) | is_changed)
    }

    /// The copy lists show.
    pub(crate) fn shown(&self, key: &PullRequestKey) -> Option<&Arc<PullRequestSummary>> {
        self.records.get(key).map(|record| &record.shown)
    }

    /// The copy as its last observation had it, without overlays: what is saved to disk.
    pub(crate) fn observed(&self, key: &PullRequestKey) -> Option<&Arc<PullRequestSummary>> {
        self.records.get(key).map(|record| &record.observed)
    }

    pub(crate) fn observation(&self, key: &PullRequestKey) -> Option<Observation> {
        self.records.get(key).map(|record| record.observation)
    }

    /// The bytes of the copy held for `key`.
    pub(crate) fn weight(&self, key: &PullRequestKey) -> Option<usize> {
        self.records.get(key).map(|record| record.weight)
    }

    /// Every row with its key, in no particular order.
    pub(crate) fn iter(
        &self,
    ) -> impl Iterator<Item = (&PullRequestKey, &Arc<PullRequestSummary>)> + '_ {
        self.records.iter().map(|(key, record)| (key, &record.shown))
    }

    /// Keeps the rows `keep` names and those an overlay is still waiting for.
    pub(crate) fn retain(&mut self, keep: impl Fn(&PullRequestKey) -> bool) {
        let overlays = &self.overlays;
        self.records
            .retain(|key, _| keep(key) || overlays.iter().any(|laid| laid.overlay.row == *key));
    }

    fn overlaid(&self, key: &PullRequestKey, row: &PullRequestSummary) -> PullRequestSummary {
        let mut row = row.clone();
        for laid in self.overlays.iter().filter(|laid| laid.overlay.row == *key) {
            // A write that is already shown changes nothing; its answer is not needed here.
            let _shown_already = (laid.overlay.apply)(&mut row);
        }
        row
    }

    fn reshow(&mut self, key: &PullRequestKey) -> bool {
        let Some(observed) = self.records.get(key).map(|record| record.observed.clone()) else {
            return false;
        };
        let shown = self.overlaid(key, &observed);
        self.records.get_mut(key).is_some_and(|held| replace_if_changed(&mut held.shown, shown))
    }
}

/// Rules 2 to 4 of the module doc: whether `row`, asked for at `asked`, takes over from `held`
/// at `now`. A held copy asked after `now` was asked before the wall clock was set back: the
/// incoming one is the newer.
fn takes_over(
    row: &PullRequestSummary,
    asked: WallTime,
    held: &PullRequestSummary,
    held_asked: WallTime,
    now: WallTime,
) -> bool {
    match (row.updated_at, held.updated_at) {
        (Some(incoming), Some(kept)) if incoming != kept => incoming > kept,
        _ => asked >= held_asked || held_asked > now,
    }
}

/// A listing's `row` over `held` by what its unit `reports` (module doc): what it reports stands,
/// what it does not keeps the held value (the reviewers when it names none, the checks and line
/// counts while the head is the same), and the commits it does not name stay. `has_votes`: the
/// held reviewers stand on an answer with votes ([`RowRecord::has_votes`]).
fn listing_over(
    mut row: PullRequestSummary,
    held: &PullRequestSummary,
    has_votes: bool,
    reports: Reports,
) -> PullRequestSummary {
    match reports.reviewers {
        ReviewerReport::Requested if has_votes => {
            row.reviewers = requested_over(row.reviewers, &held.reviewers);
        }
        ReviewerReport::Asked | ReviewerReport::Requested => {
            row.reviewers = asked_over(row.reviewers, &held.reviewers);
        }
        ReviewerReport::Unreported if row.reviewers.is_empty() => {
            row.reviewers.clone_from(&held.reviewers);
        }
        // The answer stands: every reviewer with their vote, or the names an unreporting row
        // still brought.
        ReviewerReport::WithVotes | ReviewerReport::Unreported => {}
    }
    let head = row.head_sha.as_ref().or(held.head_sha.as_ref());
    if head == held.head_sha.as_ref() {
        if !reports.checks {
            row.checks = row.checks.or(held.checks);
        }
        if !reports.line_counts {
            row.diff_stat = row.diff_stat.or(held.diff_stat);
        }
    }
    if row.head_sha.is_none() {
        row.head_sha.clone_from(&held.head_sha);
    }
    if row.target_sha.is_none() {
        row.target_sha.clone_from(&held.target_sha);
    }
    row
}

/// Whether the reviewers after a listing whose rows report `report` and name `row`'s stand on an
/// answer with votes, when the held ones did by `has_votes` ([`RowRecord::has_votes`]).
fn has_votes_after(report: ReviewerReport, row: &PullRequestSummary, has_votes: bool) -> bool {
    match report {
        ReviewerReport::WithVotes => true,
        ReviewerReport::Requested => has_votes,
        ReviewerReport::Unreported if row.reviewers.is_empty() => has_votes,
        ReviewerReport::Asked | ReviewerReport::Unreported => false,
    }
}

/// The reviewers after a listing that names every reviewer without votes (`asked`; also a
/// listing of requests over reviewers no answer with votes brought): the `held` reviewers whose
/// vote is in stay, as they were, then everyone asked who is not among them. A held reviewer
/// without a vote is asked or gone by the answer. A reviewer asked again keeps the vote, as
/// GitHub's full row shows one (its reviews come first and a request of the same person adds
/// nothing).
fn asked_over(asked: Vec<Reviewer>, held: &[Reviewer]) -> Vec<Reviewer> {
    let kept = held.iter().filter(|reviewer| reviewer.vote != ReviewVote::None).cloned().collect();
    with_new(kept, asked)
}

/// The reviewers after a listing of the pending `requested` reviews over `held` reviewers an
/// answer with votes brought: every held reviewer stays, as they were, since one the requests do
/// not name may be one by a review or comment (GitHub's full row names commenters, dismissed
/// reviewers and bots without a vote); then every requested one who is not among them. The next
/// answer with votes drops a request that was taken back.
fn requested_over(requested: Vec<Reviewer>, held: &[Reviewer]) -> Vec<Reviewer> {
    with_new(held.to_vec(), requested)
}

/// `kept`, then each of `named` who is not among them.
fn with_new(mut kept: Vec<Reviewer>, named: Vec<Reviewer>) -> Vec<Reviewer> {
    for reviewer in named {
        if !kept.iter().any(|it| is_same_reviewer(it, &reviewer)) {
            kept.push(reviewer);
        }
    }
    kept
}

/// The same person, or the same team: both persons or both teams (a team's login is its slug,
/// and users and teams name themselves apart), with the same id or the same login (any case)
/// where both name one.
fn is_same_reviewer(one: &Reviewer, other: &Reviewer) -> bool {
    let (one_id, other_id) = (&one.identity, &other.identity);
    one.is_group == other.is_group
        && (one_id.id == other_id.id
            || matches!(
                (&one_id.login, &other_id.login),
                (Some(one), Some(other)) if one.eq_ignore_ascii_case(other)
            ))
}

/// The held observed copy with what a `detail` owns (module doc): the shared fields
/// ([`take_shared`]) and the commits it names. The checks and line counts go only when the detail
/// proves another commit: both name a head, they differ, and the held copy is older than the
/// detail (its update time is earlier, or one of the two carries none).
fn detail_over(detail: &PullRequestSummary, held: &PullRequestSummary) -> PullRequestSummary {
    let is_other_head = matches!(
        (&detail.head_sha, &held.head_sha),
        (Some(head), Some(held_head)) if head != held_head
    );
    let is_held_older = match (detail.updated_at, held.updated_at) {
        (Some(incoming), Some(kept)) => kept < incoming,
        _ => true,
    };
    let is_other_commit = is_other_head && is_held_older;
    let mut row = held.clone();
    take_shared(&mut row, detail);
    if detail.head_sha.is_some() {
        row.head_sha.clone_from(&detail.head_sha);
    }
    if detail.target_sha.is_some() {
        row.target_sha.clone_from(&detail.target_sha);
    }
    if is_other_commit {
        row.checks = None;
        row.diff_stat = DiffStat::default();
    }
    row
}

/// Copies from `from` the fields a listing and a detail of every host read alike: state, title,
/// draft flag, update time and target branch. The one list of them: a detail's row takes these
/// over the held copy (module doc), and a pull request page opened over a cached detail paints a
/// newer listed row's.
pub fn take_shared(to: &mut PullRequestSummary, from: &PullRequestSummary) {
    to.state = from.state;
    to.title.clone_from(&from.title);
    to.is_draft = from.is_draft;
    to.updated_at = from.updated_at;
    to.target_branch.clone_from(&from.target_branch);
}

/// Swaps `shown` for `row` when they differ, so a row that did not change keeps its `Arc` and
/// every view that holds it stays the same; true when it changed.
fn replace_if_changed(shown: &mut Arc<PullRequestSummary>, row: PullRequestSummary) -> bool {
    if **shown == row {
        return false;
    }
    *shown = Arc::new(row);
    true
}

#[cfg(test)]
#[path = "rows_tests.rs"]
mod tests;
