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
//!     who voted or commented returns with the full answer. The row status names its reviewers
//!     (a fetched one, and the one a full search row brought), and a listing without votes never
//!     overrules it.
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
//! - **A detail** (a read of the pull request's page: the page the user has open, or the list's
//!   read-ahead around a resting pointer, [`DetailBy`]) changes only what a detail owns
//!   ([`take_shared`] and the commits): state, title, draft flag, update time, target branch, and
//!   the head and target commits it names. Every other field stays as the listings brought it:
//!   a host's detail reads some of them otherwise than its listing, so a detail would swap them
//!   back and forth with every read, and the next listing would mark the row changed. \[observed\]
//!   in GitHub's mappings: the REST detail names the author by login where the search names them
//!   (`identity::optional_user`), and carries no checks; the page strips its line counts before
//!   it feeds the row ([`detail_row`]). The labels and reviewers it does carry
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
//!   direct call of [`Rows::observe`] makes one) names no time. Both readers merge alike; the
//!   record keeps who read it, since only the open page's read counts as seen by the user
//!   ([`Rows::observation`], `Lists::is_from_page`). A page that opens over a fresh read-ahead
//!   detail asks none, and tells the table its row was shown there ([`Rows::seen_on_page`]).
//!
//! An overlay is a write of the user's that succeeded: it is applied to every observation until it
//! ends (`overlays.rs`).
//!
//! Beside its copies a record holds the row's status, its checks and votes as the app last read
//! them (`status.rs`), with the ask times of the last takeovers that reported the checks and the
//! votes. A status asked earlier never replaces one asked later (rule 3's ask rule); a requested
//! status of another head than the row's goes, at its answer or at the takeover that names the new
//! head, and a listed one with a copy that proves another commit; a status of a row the table does
//! not hold is not kept, and a row that leaves takes its status with it. A status a listing
//! brought travels in its row's copy ([`Incoming::Listed`]) and is learned with it under the
//! unit's ask time (`status.rs`); the record's status and its listing times are a sub-type of
//! their own there (`StatusRecord`). The overlays lie on the status's reviewers as they lie on the
//! copy's. A status is held in memory only, and a unit's bytes take it in at the unit's next own
//! answer, so they can lag the statuses until then.

use std::collections::HashMap;
use std::sync::Arc;

use review_core::listing::{Reports, ReviewerReport};
use review_core::{PullRequestSummary, Timestamp, WallTime};

pub(crate) use self::merge::is_shared_moved;
use self::merge::{detail_over, guard, listing_over};
pub use self::merge::{detail_row, take_shared};
pub use self::overlays::{Apply, Overlay, WrittenPart};
pub(crate) use self::overlays::{AskAgain, OVERLAY_BOUND};
use self::overlays::{Laid, Overlays, Takeover};
pub(crate) use self::status::Brought;
pub use self::status::{AskUnder, Checks, Columns, HeldStatus, StatusPart, Under, Via, columns};
use self::status::{ListedOver, RequestedOver, StatusRecord, with_reviewers};
use super::units::Want;
use crate::route::PullRequestKey;

mod merge;
mod overlays;
mod status;

/// Where an observation of a row came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A unit's answer, with what the unit's rows report.
    Listing(Reports),
    /// A detail, with who read it.
    Detail(DetailBy),
    /// A unit file's copy, adopted at a start.
    Saved,
}

/// Who read a detail (module doc).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailBy {
    /// The pull request page the user has open.
    Page,
    /// The list's read-ahead around a resting pointer: nobody saw it.
    ReadAhead,
}

/// A copy of a row as it reaches the table, with where it came from.
pub(crate) enum Incoming {
    /// A unit's live answer, with what the unit's rows report and the status the answer brought
    /// for the row (`UnitRows::statuses`).
    Listed(PullRequestSummary, Reports, Option<Brought>),
    /// A detail's row ([`detail_row`]), with who read it.
    Detail(PullRequestSummary, DetailBy),
    /// A unit file's copy.
    Saved(Saved),
}

impl Incoming {
    /// The row, the update time a full reviewer report named its reviewers for (module doc),
    /// where it came from and the status it brought: a live answer's time follows from its unit's
    /// report and its row, a saved copy brings its own, a detail names none.
    fn into_parts(self) -> (PullRequestSummary, Option<Timestamp>, Source, Option<Brought>) {
        match self {
            Incoming::Listed(row, reports, brought) => {
                let is_every_reviewer =
                    matches!(reports.reviewers, ReviewerReport::WithVotes | ReviewerReport::Asked);
                let named_for = if is_every_reviewer { row.updated_at } else { None };
                (row, named_for, Source::Listing(reports), brought)
            }
            Incoming::Detail(row, by) => (row, None, Source::Detail(by), None),
            Incoming::Saved(Saved { row, named_for }) => {
                (Arc::unwrap_or_clone(row), named_for, Source::Saved, None)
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

/// The merge guard's verdict on a copy (module doc, rules 1 to 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Guard {
    /// The copy took the record over (rules 1, 3 and 4), whether or not it changed it.
    Took,
    /// Refused by rule 3: the same update time, or one of the two names none, and the held copy
    /// was asked later.
    AskedEarlier,
    /// Refused by rule 2: the copy's update time is older than the held one's; its source lags.
    Behind,
}

/// What taking a copy in changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Taken {
    /// The guard's verdict.
    pub(crate) guard: Guard,
    /// The copy lists show.
    pub(crate) is_shown: bool,
    /// What a unit file saves of the row ([`Rows::saved`]): the observed copy, a change an overlay
    /// masks included, or the time its reviewers were named for alone (a full answer that names
    /// the same reviewers for a moved update time).
    pub(crate) is_saved: bool,
}

impl Taken {
    /// A copy the guard refused: it changed nothing.
    fn refused(guard: Guard) -> Self {
        Self { guard, is_shown: false, is_saved: false }
    }
}

/// What a row record knows about its observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    /// When the request that carried the copy was sent; for a unit asked again alone, when its
    /// batch was sent (`engine/task.rs`).
    pub asked: WallTime,
    pub source: Source,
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
    /// The row's checks and votes as the app last read them, with the ask times of the takeovers
    /// that reported them (module doc).
    status: StatusRecord,
}

/// Every row the store holds, and the overlays on them.
#[derive(Default)]
pub(crate) struct Rows {
    records: HashMap<PullRequestKey, RowRecord>,
    overlays: Overlays,
    /// Moves with every status stored or confirmed ([`Self::learn_status`], `learn_listed`).
    status_rev: u64,
}

impl Rows {
    /// Takes `incoming`, asked for at `asked` and weighing `weight` bytes, in by the merge guard
    /// at `now`, and then the status a listing's copy brought (`rows/status.rs`). A copy the guard
    /// refuses changes nothing, its reviewers' time included; one it finds behind the held copy
    /// brings no status, one refused by its ask order alone still does.
    pub(crate) fn observe(
        &mut self,
        key: &PullRequestKey,
        incoming: Incoming,
        asked: WallTime,
        weight: usize,
        now: WallTime,
    ) -> Taken {
        let (row, named_for, source, brought) = incoming.into_parts();
        let observation = Observation { asked, source };
        let Some(held) = self.records.get(key) else {
            let shown = Arc::new(self.overlaid(key, &row));
            let observed = Arc::new(row);
            let mut status = StatusRecord::default();
            status.took(source, asked);
            let record = RowRecord { observed, shown, observation, named_for, weight, status };
            self.records.insert(key.clone(), record);
            self.learn_listed(key, brought, now);
            return Taken { guard: Guard::Took, is_shown: true, is_saved: true };
        };
        let held_asked = held.observation.asked;
        let (row, named_for) = match source {
            Source::Listing(reports) => {
                listing_over(row, named_for, &held.observed, held.named_for, reports)
            }
            Source::Detail(_) => (detail_over(&row, &held.observed), held.named_for),
            // The table's own merged copy of its time stands whole (module doc).
            Source::Saved => (row, named_for),
        };
        let verdict = guard(&row, asked, &held.observed, held_asked, now);
        if verdict != Guard::Took {
            // A copy refused by its ask order alone still brings its status; one that names the
            // reviewers is what the approvals column reads from now on, asked with the copy, so it
            // ends the vote and reviewer writes that expired by then (`overlays.rs`, rule 2).
            if verdict == Guard::AskedEarlier && self.learn_listed(key, brought, now) {
                let is_shown = self.overlays.end_by_status(key, asked) && self.reshow(key);
                return Taken { guard: verdict, is_shown, is_saved: false };
            }
            return Taken::refused(verdict);
        }
        // Only a copy that took the record over can show a write (`overlays.rs`, rule 1). The
        // approvals column reads the status that names reviewers after this answer: the one it
        // brought, where that names them, otherwise the held one.
        let is_ended = match source {
            Source::Listing(reports) => {
                let brought_asked = brought.as_ref().filter(|b| b.names_reviewers()).map(|_| asked);
                let reviewers_asked = brought_asked.or_else(|| held.status.reviewers_asked());
                let updated_at = row.updated_at;
                let copy = Takeover { asked, reports, updated_at, reviewers_asked };
                self.overlays.end_by_copy(key, &copy)
            }
            Source::Detail(_) | Source::Saved => false,
        };
        let shown = self.overlaid(key, &row);
        let Some(held) = self.records.get_mut(key) else {
            return Taken::refused(verdict);
        };
        // A status leaves with another commit (`rows/status.rs`); read before the copy moves.
        held.status.leave_with_commit(&row, &held.observed);
        // The file saves the observed copy: a change an overlay masks is still one to save.
        let is_observed_moved = *held.observed != row;
        held.observed = Arc::new(row);
        let is_named_moved = held.named_for != named_for;
        held.named_for = named_for;
        // A detail's copy is the held one with a few fields changed: it weighs what the held copy
        // weighed, not what the caller weighed of the detail's stripped row.
        if !matches!(source, Source::Detail(_)) {
            held.weight = weight;
        }
        held.observation = observation;
        held.status.took(source, asked);
        let is_shown = replace_if_changed(&mut held.shown, shown);
        self.learn_listed(key, brought, now);
        // An ended write leaves the status's reviewers too.
        let is_shown = (is_ended && self.reshow(key)) | is_shown;
        let is_saved = is_observed_moved || is_named_moved;
        Taken { guard: Guard::Took, is_shown, is_saved }
    }

    /// The pull request page opened over the detail the read-ahead read last of `key` and asked
    /// none of its own (module doc): the row's last copy becomes the page's, so lists count it as
    /// seen. True when it did; a row whose last copy came from elsewhere stays as it is, also one a
    /// listing took over since the read-ahead, so its mark stays although the page showed it.
    pub(crate) fn seen_on_page(&mut self, key: &PullRequestKey) -> bool {
        let Some(record) = self.records.get_mut(key) else {
            return false;
        };
        if record.observation.source != Source::Detail(DetailBy::ReadAhead) {
            return false;
        }
        record.observation.source = Source::Detail(DetailBy::Page);
        true
    }

    /// Takes in the requested status `part`, weighing `weight` bytes, for the row of `key` at `now`
    /// (module doc): nothing for a row the table does not hold, for a status asked under another
    /// head than the row's, or over a held status asked later. Touches neither copy nor the
    /// observation. One that names reviewers ends the vote and reviewer writes on the row that
    /// expired by its ask (`overlays.rs`, rule 2), also when it is refused by its ask order alone
    /// and the held status, asked later still, names reviewers too: that one is what the approvals
    /// column reads. True when the copy lists show changed by that.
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
        let names_reviewers = part.status.as_ref().is_some_and(|status| status.reviewers.is_some());
        match record.status.requested_over(&part, record.observed.head_sha.as_deref(), now) {
            RequestedOver::Replaces => {}
            RequestedOver::OtherHead => return false,
            RequestedOver::AskedEarlier => {
                let is_held_shown = record.status.reviewers_asked().is_some();
                let is_ended = names_reviewers
                    && is_held_shown
                    && self.overlays.end_by_status(key, part.asked);
                return is_ended && self.reshow(key);
            }
        }
        let is_ended = names_reviewers && self.overlays.end_by_status(key, part.asked);
        let Some(record) = self.records.get(key) else {
            return false;
        };
        let shown = self.status_shown(key, &record.observed, &part);
        let Some(record) = self.records.get_mut(key) else {
            return false;
        };
        record.status.store(part, shown, weight, None);
        self.status_rev += 1;
        is_ended && self.reshow(key)
    }

    /// Takes in the status a listing `brought` for the row of `key` at `now` (`rows/status.rs`,
    /// the module doc's four cases): stored over none or one asked earlier, with the held one's
    /// required flags; a held status asked later is confirmed. Called by [`Self::observe`] after
    /// the row's own copy was taken in, unless the guard found that copy behind the held one. True
    /// when it stored a status that names the row's reviewers.
    fn learn_listed(
        &mut self,
        key: &PullRequestKey,
        brought: Option<Brought>,
        now: WallTime,
    ) -> bool {
        let (Some(Brought { part, weight }), Some(record)) = (brought, self.records.get_mut(key))
        else {
            return false;
        };
        let part = match record.status.listed_over(part, now) {
            ListedOver::Replaces(part) => Arc::new(part),
            ListedOver::Confirmed => {
                self.status_rev += 1;
                return false;
            }
        };
        let names_reviewers = part.status.as_ref().is_some_and(|status| status.reviewers.is_some());
        let observed = Arc::clone(&record.observed);
        let shown = self.status_shown(key, &observed, &part);
        let Some(record) = self.records.get_mut(key) else {
            return false;
        };
        record.status.store(part, shown, weight, Some(now));
        self.status_rev += 1;
        names_reviewers
    }

    /// The status of `key` as lists show it, with the ask times of the takeovers that reported the
    /// checks and the votes.
    pub(crate) fn status(&self, key: &PullRequestKey) -> Option<HeldStatus> {
        self.records.get(key)?.status.held(|| self.overlays.awaits(key))
    }

    /// What a status request for `key` leaves under; `None` for a row the table does not hold.
    pub(crate) fn status_ask(&self, key: &PullRequestKey) -> Option<AskUnder> {
        let record = self.records.get(key)?;
        Some(AskUnder { held_asked: record.status.asked(), head: record.observed.head_sha.clone() })
    }

    /// A count that moves with every status stored or confirmed.
    pub(crate) fn status_rev(&self) -> u64 {
        self.status_rev
    }

    /// Lays `overlay` on its row from now on; `want` asks its units again at its expiry. True when
    /// the shown copy changed.
    pub(crate) fn add_overlay(&mut self, overlay: Overlay, want: Want) -> bool {
        let key = overlay.row.clone();
        // A copy asked after the write may show it already: its time proves nothing (rule 1).
        let before = self
            .records
            .get(&key)
            .filter(|record| record.observation.asked < overlay.written)
            .and_then(|record| record.observed.updated_at);
        self.overlays.push(overlay, want, before);
        self.reshow(&key)
    }

    /// Drops every overlay (a reload by hand: the rows take the host's word); true when a shown
    /// copy changed.
    pub(crate) fn retire_overlays(&mut self) -> bool {
        let keys = self.overlays.drain();
        keys.iter().fold(false, |is_changed, key| self.reshow(key) | is_changed)
    }

    /// At `now`: the overlays that reached their expiry ask their units once more (returned), and
    /// those past [`OVERLAY_BOUND`] after it are dropped; true when one was.
    pub(crate) fn expire(&mut self, now: WallTime) -> (bool, Vec<AskAgain>) {
        let asks = self.overlays.asks_at(now);
        let is_over = |laid: &Laid| laid.overlay.expires.plus(OVERLAY_BOUND) <= now;
        (self.drop_overlays(is_over), asks)
    }

    /// An overlay lies on a row past its expiry at `now`.
    pub(crate) fn has_expired(&self, now: WallTime) -> bool {
        self.overlays.has_expired(now)
    }

    /// The overlays past their expiry at `now` whose row no unit lists any more (`is_listed`) end
    /// (`overlays.rs`, rule 3). True when one did.
    pub(crate) fn end_unlisted(
        &mut self,
        now: WallTime,
        is_listed: impl Fn(&PullRequestKey) -> bool,
    ) -> bool {
        self.drop_overlays(|laid| laid.overlay.expires <= now && !is_listed(&laid.overlay.row))
    }

    /// Drops the overlays `ends` picks and reshows their rows; true when one was dropped.
    fn drop_overlays(&mut self, ends: impl Fn(&Laid) -> bool) -> bool {
        let ended = self.overlays.take(ends);
        for key in &ended {
            self.reshow(key);
        }
        !ended.is_empty()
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
        self.records.get(key).map(|record| record.weight + record.status.weight())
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
        self.records.retain(|key, _| keep(key) || overlays.is_on(key));
    }

    fn overlaid(&self, key: &PullRequestKey, row: &PullRequestSummary) -> PullRequestSummary {
        self.overlays.applied(key, row)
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
        let is_overlaid = self.overlays.is_on(key);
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
        let status = record.status.answered().map(Arc::clone);
        let shown = self.overlaid(key, &observed);
        let status_shown = status.map(|answered| self.status_shown(key, &observed, &answered));
        let Some(held) = self.records.get_mut(key) else {
            return false;
        };
        let is_status_moved = status_shown.is_some_and(|shown| held.status.reshow(shown));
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
