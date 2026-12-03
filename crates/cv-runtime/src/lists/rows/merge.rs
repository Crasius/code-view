//! The merge guard, by which an observation takes a row record over:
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
//!   - The reviewers (`reviewers_over`). Every copy carries, beside its reviewers, the update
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
//!       overrule the row status at every relist (`has_other_votes` in `rows/columns.rs`). The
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
//! - **A detail** (a read of the pull request's detail: the page the user has open, or one nobody
//!   saw: the read-ahead, a line count, a link's check; [`DetailBy`]) changes only what it owns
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
//!   direct call of `Rows::observe` makes one) names no time. Both readers merge alike; the
//!   record keeps who read it, since only the open page's read counts as seen by the user
//!   (`Rows::observation`, `Lists::is_from_page`). A page that opens over a fresh read-ahead
//!   detail asks none, and tells the table its row was shown there (`Rows::seen_on_page`).

use std::sync::Arc;

use review_core::listing::{Reports, ReviewerReport};
use review_core::{DiffStat, PullRequestDetail, PullRequestSummary, Reviewer, Timestamp, WallTime};

use super::status::Brought;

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
    /// A read nobody saw: the list's read-ahead around a resting pointer, a line count's prepared
    /// detail, a copied link's access check.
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
    pub(super) fn into_parts(
        self,
    ) -> (PullRequestSummary, Option<Timestamp>, Source, Option<Brought>) {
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
/// report named its reviewers for, read together under one lock (`Rows::saved`) or decoded
/// together from one entry of the file, so a copy never travels with another copy's time.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Saved {
    pub(super) row: Arc<PullRequestSummary>,
    pub(super) named_for: Option<Timestamp>,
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
    /// What a unit file saves of the row (`Rows::saved`): the observed copy, a change an overlay
    /// masks included, or the time its reviewers were named for alone (a full answer that names
    /// the same reviewers for a moved update time).
    pub(crate) is_saved: bool,
}

impl Taken {
    /// A copy the guard refused: it changed nothing.
    pub(super) fn refused(guard: Guard) -> Self {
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

/// Rules 2 to 4 of the module doc: whether `row`, asked for at `asked`, takes over from `held`
/// at `now`, and why not. A held copy asked after `now` was asked before the wall clock was set
/// back: the incoming one is the newer.
pub(super) fn guard(
    row: &PullRequestSummary,
    asked: WallTime,
    held: &PullRequestSummary,
    held_asked: WallTime,
    now: WallTime,
) -> Guard {
    let took = |takes: bool, refused: Guard| if takes { Guard::Took } else { refused };
    match (row.updated_at, held.updated_at) {
        (Some(incoming), Some(kept)) if incoming != kept => took(incoming > kept, Guard::Behind),
        _ => took(is_newer_ask(asked, held_asked, now), Guard::AskedEarlier),
    }
}

/// A copy asked at `asked` is the newer one over one asked at `held_asked`, at `now`: asked as late
/// or later, or the held one was asked after now, before the wall clock was set back. The rule of
/// rule 3 of the module doc, and of a row's status (`Rows::learn_status`).
pub(super) fn is_newer_ask(asked: WallTime, held_asked: WallTime, now: WallTime) -> bool {
    asked >= held_asked || held_asked > now
}

/// A live listing's `row`, whose reviewers were named for `named_for`, over the `held` copy, whose
/// reviewers were named for `held_named_for`, by what its unit `reports` (module doc): what it
/// reports stands, what it does not keeps the held value (the reviewers by [`reviewers_over`], the
/// author of the same account, the checks and line counts unless the row proves another commit),
/// and the commits it does not name stay. Returns the row and the time its reviewers were named
/// for.
pub(super) fn listing_over(
    mut row: PullRequestSummary,
    named_for: Option<Timestamp>,
    held: &PullRequestSummary,
    held_named_for: Option<Timestamp>,
    reports: Reports,
) -> (PullRequestSummary, Option<Timestamp>) {
    let reviewers = std::mem::take(&mut row.reviewers);
    let incoming = (reviewers, named_for, row.updated_at);
    let (reviewers, named_for) =
        reviewers_over(incoming, &held.reviewers, held_named_for, reports.reviewers);
    row.reviewers = reviewers;
    if !reports.author_name && row.author.id == held.author.id {
        row.author.clone_from(&held.author);
    }
    if !is_other_commit(&row, held) {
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
    (row, named_for)
}

/// The reviewers a live listing leaves on its row, with the update time a full reviewer report
/// named them for: they always move together (module doc). `incoming` is the answer's list, the
/// time it was named for and the row's update time; `held` and `held_named_for` are the record's.
fn reviewers_over(
    incoming: (Vec<Reviewer>, Option<Timestamp>, Option<Timestamp>),
    held: &[Reviewer],
    held_named_for: Option<Timestamp>,
    report: ReviewerReport,
) -> (Vec<Reviewer>, Option<Timestamp>) {
    let (reviewers, named_for, updated_at) = incoming;
    let keeps_held = match report {
        // Every reviewer, with or without votes: the answer stands, an empty list included.
        ReviewerReport::WithVotes | ReviewerReport::Asked => false,
        // A full source named the held reviewers for the very state this row names.
        ReviewerReport::Requested => updated_at.is_some() && held_named_for == updated_at,
        ReviewerReport::Unreported => reviewers.is_empty(),
    };
    if keeps_held { (held.to_vec(), held_named_for) } else { (reviewers, named_for) }
}

/// Whether `incoming` proves another commit than `held`, so the held checks and line counts are
/// not its own: both name a head, the heads differ, and the held copy is older (its update time
/// is earlier, or one of the two carries none). The one proof for a listing that reports neither
/// and for a detail (module doc).
pub(super) fn is_other_commit(incoming: &PullRequestSummary, held: &PullRequestSummary) -> bool {
    let is_other_head = matches!(
        (&incoming.head_sha, &held.head_sha),
        (Some(head), Some(held_head)) if head != held_head
    );
    let is_held_older = match (incoming.updated_at, held.updated_at) {
        (Some(incoming), Some(kept)) => kept < incoming,
        _ => true,
    };
    is_other_head && is_held_older
}

/// The held observed copy with what a `detail` owns (module doc): the shared fields
/// ([`take_shared`]) and the commits it names. The checks and line counts go only when the detail
/// proves another commit ([`is_other_commit`]).
pub(super) fn detail_over(
    detail: &PullRequestSummary,
    held: &PullRequestSummary,
) -> PullRequestSummary {
    let is_other_commit = is_other_commit(detail, held);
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

/// Whether `after` differs from `before` in a field a listing and a detail share ([`take_shared`]):
/// the change a unit file saves when a detail made it. The commits alone save nothing (the module
/// doc of `persist.rs`). One list of the fields: `before` takes `after`'s and is compared.
pub(crate) fn is_shared_moved(before: &PullRequestSummary, after: &PullRequestSummary) -> bool {
    let mut moved = before.clone();
    take_shared(&mut moved, after);
    moved != *before
}

/// The row the table learns from `detail`: its summary as the host answered it, with its head and
/// target commits, without checks, reviewers and line counts. Never the row the lists show (that
/// one carries the user's overlays, which must not become an observation). The table takes only
/// what a detail owns of it and keeps the rest from its own observed copy (module doc). The one stripping of a detail, for the page and the read-ahead alike.
pub fn detail_row(detail: &PullRequestDetail) -> PullRequestSummary {
    PullRequestSummary {
        checks: None,
        reviewers: Vec::new(),
        diff_stat: DiffStat::default(),
        head_sha: Some(detail.head_sha.clone()),
        target_sha: Some(detail.target_sha.clone()),
        ..detail.summary.clone()
    }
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
