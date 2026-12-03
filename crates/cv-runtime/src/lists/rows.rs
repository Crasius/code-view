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
//!     Those it does not report (GitHub's REST listing) stay unless the row proves another
//!     commit, by the proof a detail uses (below): both name a head, the heads differ, and the
//!     held copy is older. A GitHub search row names no head, so the held head stays beside the
//!     search's new checks; a REST row with the new head and the search's update time keeps them.
//!   - The reviewers (`merge.rs`, `reviewers_over`). Every copy carries, beside its reviewers, the update
//!     time a full reviewer report named them for (`named_for`): one fact on the record, moved
//!     together with the reviewers and saved with the row (`persist.rs`). No other unit and no
//!     lease decide the reviewers, so an answer cannot be shielded by a unit that never answers
//!     again. A live answer's copy names that time when its unit reports every reviewer, with
//!     votes (GitHub's full search node and its repository-role search, Azure DevOps) or without
//!     (GitLab's listings): the row's own update time as answered, whatever the list holds, an
//!     empty one included; none where the row carries no update time (Azure DevOps). A copy of a
//!     unit that reports the pending requests only (GitHub's REST repository listing) or no
//!     reviewers (GitHub's slim owner node, a unit that reports nothing) names none. When such a
//!     copy takes over:
//!     - Every reviewer, with or without votes: the answer and its time stand, an empty list
//!       included; votes come with the row statuses where the list carries none.
//!     - The pending requests only: when the row names an update time and the held `named_for`
//!       is that time, the held reviewers and their time stay. A full source named them for this
//!       very state and may have named more (who voted, who commented, a request this listing
//!       maps otherwise), so the two sources cannot change the row back and forth. Otherwise the
//!       requests stand with no time: votes a full source named for another state go, because no
//!       source at hand can say what they are now, and a kept vote the host withdrew would
//!       overrule the row status at every relist (`has_other_votes` in `rows/status.rs`). The
//!       held row's update time is not read: a detail and a slim answer move
//!       it and keep the reviewers, and a slim answer can bring a row first, with none.
//!     - No reviewer report: when the row names none, the held reviewers and their time stay;
//!       reviewers it does name stand, with no time.
//!   - The author: a unit that does not report the author's profile name (GitHub's REST
//!     repository listing names the account by login only) keeps the held author while the row
//!     names the same account (the same id), so a row both a search and the REST listing list does
//!     not swap its author's name at every other answer; an author of another id stands. A first
//!     copy is taken as it is.
//!   - The head and target commits a row does not name stay.
//!
//!   A unit that reports nothing ([`Reports::NOTHING`]) keeps the held reviewers when it names
//!   none, the held author of the same account, and the held checks and line counts unless the
//!   row proves another commit, and takes what it does name.
//!
//!   Known and not built:
//!   - A row that only a unit without a reviewer report lists keeps the reviewers it held.
//!   - GitHub's full node names at most its page of requests and drops a bot's and a mannequin's,
//!     so a request of the owner's own can be missing from a row with more than that page of
//!     requests, while the role search still lists the pull request.
//!   - After a push, a listing that names no head brings the new commit's checks while the held
//!     head stays the old one, and a later listing that names the new head at a newer update time
//!     then drops those checks and line counts until the first source answers again; the store
//!     did so before units said what they report.
//!   - At one update time a copy asked earlier does not take over from one asked later, whatever
//!     each reports; the store did so before units said what they report.
//!   - Between a REST answer at a new update time and the next full answer at that time the row
//!     names the pending requests only, so one change on the host can change the row twice, and
//!     who voted or commented returns with the full answer. Where the row status carries
//!     reviewers (a fetched status), a listing without votes never overrules it; where it carries
//!     none (the status a full search row brought), the row shows the requests alone until then.
//!   - The rule for the pending requests rests on both of GitHub's APIs naming one update time
//!     for one state of a pull request, which the scripted hosts do and nobody observed on the
//!     host. GitHub writes the update time to the second, so two changes inside one second share
//!     it, and a full answer read between them is kept by the REST listing until a full source
//!     answers again or the time moves \[untested on the host\].
//!   - A GitHub row without an update time (the field is optional, the host sends it) takes each
//!     full and each REST answer as it comes.
//!   - GitHub's searches ask a pull request's first 20 labels, its REST listing names all of them
//!     (both mappings sort them by name, so the order the APIs give decides nothing): a pull
//!     request with more than 20 labels changes its labels at every other answer of the two kinds.
//!     An author the search's actor fragment names without a database id (a mannequin) carries
//!     its login as its id there and the account's number in the REST listing, so the REST
//!     listing's copy of that author stands.
//! - **A saved copy** (a unit file's, at adoption) stands whole when it takes over: the row as
//!   saved and its `named_for`, nothing kept from the held copy, neither reviewers nor checks, line
//!   counts or commits. A unit file holds the table's merged copy of its time, not the unit's own
//!   answer, so the copy the guard prefers is the table's later word; merging it once more by its
//!   unit's report would bring back what the live table had dropped (a withdrawn request under a
//!   slim unit's empty saved list, checks a commit proof had cleared).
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
//!   it again (`state.rs`); the page keeps its own detail. The reviewers and their `named_for`
//!   stay, as every field a detail does not own; a detail that is a row's first copy (only a
//!   direct call of [`Rows::observe`] makes one) names no time.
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
//!
//! Beside its copies a record holds the row's status, its checks and votes as the app last read
//! them (`status.rs`), with the ask times of the last takeovers that reported the checks and the
//! votes. A status asked earlier never replaces one asked later (rule 3's ask rule); a status of
//! another head than the row's goes, at its answer or at the takeover that names the new head; a
//! status of a row the table does not hold is not kept, and a row that leaves takes its status
//! with it. The overlays lie on the status's reviewers as they lie on the copy's. A status is held
//! in memory only, and a unit's bytes take it in at the unit's next own answer, so they can lag
//! the statuses until then.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use review_core::listing::{Reports, ReviewerReport};
use review_core::{PullRequestSummary, Timestamp, WallTime};

pub use self::merge::take_shared;
use self::merge::{detail_over, is_newer_ask, listing_over, takes_over};
pub use self::status::{AskUnder, Checks, Columns, HeldStatus, StatusPart, Under, columns};
use self::status::{Status, is_other_head, listed_parts, with_reviewers};
use super::units::Want;
use crate::route::PullRequestKey;

mod merge;
mod status;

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
    /// A unit file's copy, adopted at a start.
    Saved,
}

/// A copy of a row as it reaches the table, with where it came from.
pub(crate) enum Incoming {
    /// A unit's live answer, with what the unit's rows report.
    Listed(PullRequestSummary, Reports),
    /// The pull request page's own detail.
    Detail(PullRequestSummary),
    /// A unit file's copy.
    Saved(Saved),
}

impl Incoming {
    /// The row, the update time a full reviewer report named its reviewers for (module doc) and
    /// where it came from: a live answer's time follows from its unit's report and its row, a
    /// saved copy brings its own, a detail names none.
    fn into_parts(self) -> (PullRequestSummary, Option<Timestamp>, Source) {
        match self {
            Incoming::Listed(row, reports) => {
                let is_every_reviewer =
                    matches!(reports.reviewers, ReviewerReport::WithVotes | ReviewerReport::Asked);
                let named_for = if is_every_reviewer { row.updated_at } else { None };
                (row, named_for, Source::Listing(reports))
            }
            Incoming::Detail(row) => (row, None, Source::Detail),
            Incoming::Saved(Saved { row, named_for }) => {
                (Arc::unwrap_or_clone(row), named_for, Source::Saved)
            }
        }
    }
}

/// A row as a unit file holds it: the table's merged copy and the update time a full reviewer
/// report named its reviewers for, read together under one lock ([`Rows::saved`]) or decoded
/// together from one entry of the file, so a copy never travels with another copy's time.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Saved {
    row: Arc<PullRequestSummary>,
    named_for: Option<Timestamp>,
}

impl Saved {
    /// One entry of a unit file, as the disk form decoded it.
    pub(crate) fn decoded(row: PullRequestSummary, named_for: Option<Timestamp>) -> Self {
        Self { row: Arc::new(row), named_for }
    }

    pub(crate) fn row(&self) -> &PullRequestSummary {
        &self.row
    }

    pub(crate) fn named_for(&self) -> Option<Timestamp> {
        self.named_for
    }
}

/// What taking a copy in changed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Taken {
    /// The copy lists show.
    pub(crate) is_shown: bool,
    /// What a unit file saves of the row ([`Rows::saved`]): the observed copy, a change an overlay
    /// masks included, or the time its reviewers were named for alone (a full answer that names
    /// the same reviewers for a moved update time).
    pub(crate) is_saved: bool,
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
    /// The update time a full reviewer report named the observed copy's reviewers for (module
    /// doc); `None` while no such report named them for any.
    named_for: Option<Timestamp>,
    /// The bytes of the observed copy, weighed by the caller before the lock.
    weight: usize,
    /// The row's checks and votes as the app last read them (module doc).
    status: Option<Status>,
    /// The ask time of the last takeover that reported the checks.
    checks_listed: Option<WallTime>,
    /// The ask time of the last takeover that reported votes.
    votes_listed: Option<WallTime>,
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
    /// Moves with every status stored ([`Self::learn_status`]).
    status_rev: u64,
}

impl Rows {
    /// Takes `incoming`, asked for at `asked` and weighing `weight` bytes, in by the merge guard
    /// at `now`. A copy the guard refuses changes nothing, its reviewers' time included.
    pub(crate) fn observe(
        &mut self,
        key: &PullRequestKey,
        incoming: Incoming,
        asked: WallTime,
        weight: usize,
        now: WallTime,
    ) -> Taken {
        let (row, named_for, source) = incoming.into_parts();
        let observation = Observation { asked, source };
        let (reports_checks, reports_votes) = listed_parts(source);
        let Some(held) = self.records.get(key) else {
            let shown = Arc::new(self.overlaid(key, &row));
            let observed = Arc::new(row);
            let record = RowRecord {
                observed,
                shown,
                observation,
                named_for,
                weight,
                status: None,
                checks_listed: reports_checks.then_some(asked),
                votes_listed: reports_votes.then_some(asked),
            };
            self.records.insert(key.clone(), record);
            return Taken { is_shown: true, is_saved: true };
        };
        let held_asked = held.observation.asked;
        let (row, named_for) = match source {
            Source::Listing(reports) => {
                listing_over(row, named_for, &held.observed, held.named_for, reports)
            }
            Source::Detail => (detail_over(&row, &held.observed), held.named_for),
            // The table's own merged copy of its time stands whole (module doc).
            Source::Saved => (row, named_for),
        };
        if !takes_over(&row, asked, &held.observed, held_asked, now) {
            return Taken::default();
        }
        let shown = self.overlaid(key, &row);
        let Some(held) = self.records.get_mut(key) else {
            return Taken::default();
        };
        // The file saves the observed copy: a change an overlay masks is still one to save.
        let is_observed_moved = *held.observed != row;
        held.observed = Arc::new(row);
        let is_named_moved = held.named_for != named_for;
        held.named_for = named_for;
        // A detail's copy is the held one with a few fields changed: it weighs what the held copy
        // weighed, not what the caller weighed of the detail's stripped row.
        if source != Source::Detail {
            held.weight = weight;
        }
        held.observation = observation;
        if reports_checks {
            held.checks_listed = Some(asked);
        }
        if reports_votes {
            held.votes_listed = Some(asked);
        }
        let status_head =
            held.status.as_ref().and_then(|status| status.answered.under.head.as_deref());
        if is_other_head(status_head, held.observed.head_sha.as_deref()) {
            held.status = None;
        }
        let is_shown = replace_if_changed(&mut held.shown, shown);
        Taken { is_shown, is_saved: is_observed_moved || is_named_moved }
    }

    /// Takes in the status `part`, weighing `weight` bytes, for the row of `key` at `now` (module
    /// doc): nothing for a row the table does not hold, for a status asked under another head than
    /// the row's, or over a held status asked later. Touches neither copy nor the observation. True
    /// when it was stored.
    pub(crate) fn learn_status(
        &mut self,
        key: &PullRequestKey,
        part: Arc<StatusPart>,
        weight: usize,
        now: WallTime,
    ) -> bool {
        let Some(record) = self.records.get(key) else {
            return false;
        };
        if is_other_head(part.under.head.as_deref(), record.observed.head_sha.as_deref()) {
            return false;
        }
        if let Some(held) = &record.status
            && !is_newer_ask(part.asked, held.answered.asked, now)
        {
            return false;
        }
        let shown = self.status_shown(key, &record.observed, &part);
        let Some(record) = self.records.get_mut(key) else {
            return false;
        };
        record.status = Some(Status { answered: part, shown, weight });
        self.status_rev += 1;
        true
    }

    /// The status of `key` as lists show it, with the ask times of the takeovers that reported the
    /// checks and the votes.
    pub(crate) fn status(&self, key: &PullRequestKey) -> Option<HeldStatus> {
        let record = self.records.get(key)?;
        let status = record.status.as_ref()?;
        Some(HeldStatus {
            part: Arc::clone(&status.shown),
            checks_listed: record.checks_listed,
            votes_listed: record.votes_listed,
        })
    }

    /// What a status request for `key` leaves under; `None` for a row the table does not hold.
    pub(crate) fn status_ask(&self, key: &PullRequestKey) -> Option<AskUnder> {
        let record = self.records.get(key)?;
        let held_asked = record.status.as_ref().map(|status| status.answered.asked);
        Some(AskUnder { held_asked, head: record.observed.head_sha.clone() })
    }

    /// A count that moves with every status stored.
    pub(crate) fn status_rev(&self) -> u64 {
        self.status_rev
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

    /// The copy as its last observation had it, without overlays.
    pub(crate) fn observed(&self, key: &PullRequestKey) -> Option<&Arc<PullRequestSummary>> {
        self.records.get(key).map(|record| &record.observed)
    }

    /// What a unit file saves of the row: the observed copy (shared, not copied) with the time its
    /// reviewers were named for.
    pub(crate) fn saved(&self, key: &PullRequestKey) -> Option<Saved> {
        let record = self.records.get(key)?;
        Some(Saved { row: Arc::clone(&record.observed), named_for: record.named_for })
    }

    pub(crate) fn observation(&self, key: &PullRequestKey) -> Option<Observation> {
        self.records.get(key).map(|record| record.observation)
    }

    /// The bytes of the copy held for `key`, its status included.
    pub(crate) fn weight(&self, key: &PullRequestKey) -> Option<usize> {
        self.records
            .get(key)
            .map(|record| record.weight + record.status.as_ref().map_or(0, |status| status.weight))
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

    /// `answered`'s reviewers with the overlays of `key` on them, `observed` the row's copy they
    /// apply to: the same `Arc` when the row has no overlay, the status names no reviewers, or the
    /// overlays change nothing.
    fn status_shown(
        &self,
        key: &PullRequestKey,
        observed: &PullRequestSummary,
        answered: &Arc<StatusPart>,
    ) -> Arc<StatusPart> {
        let reviewers = answered.status.as_ref().and_then(|status| status.reviewers.as_ref());
        let is_overlaid = self.overlays.iter().any(|laid| laid.overlay.row == *key);
        let Some(reviewers) = reviewers.filter(|_| is_overlaid) else {
            return Arc::clone(answered);
        };
        let row = PullRequestSummary { reviewers: reviewers.clone(), ..observed.clone() };
        with_reviewers(answered, self.overlaid(key, &row).reviewers)
    }

    /// Lays the overlays of `key` on its copy and its status again; true when what lists show
    /// changed.
    fn reshow(&mut self, key: &PullRequestKey) -> bool {
        let Some(record) = self.records.get(key) else {
            return false;
        };
        let observed = Arc::clone(&record.observed);
        let status = record.status.as_ref().map(|status| Arc::clone(&status.answered));
        let shown = self.overlaid(key, &observed);
        let status_shown = status.map(|answered| self.status_shown(key, &observed, &answered));
        let Some(held) = self.records.get_mut(key) else {
            return false;
        };
        let is_status_moved = match (&mut held.status, status_shown) {
            (Some(status), Some(shown)) if *status.shown != *shown => {
                status.shown = shown;
                true
            }
            _ => false,
        };
        replace_if_changed(&mut held.shown, shown) | is_status_moved
    }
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
