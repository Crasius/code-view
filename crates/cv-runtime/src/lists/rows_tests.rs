//! The merge guard and the overlays, through the store a page reads.

use std::sync::Arc;
use std::time::Duration;

use cv_testkit::clock::ManualClock;
use review_core::listing::{ListedStatus, Reports, ReviewerReport, UnitRows};
use review_core::{
    Check, CheckState, DiffStat, Label, PullRequestState, PullRequestSummary, ReviewVote, Reviewer,
    RowStatus, RunStatus, StateFilter, Timestamp, UserIdentity,
};

use super::{Incoming, Rows};
use crate::lists::DetailBy;
use crate::lists::fixture::{
    at, full, key, planned, planned_reporting, pr, row, shown, store, unit_key, updated,
};
use crate::lists::{
    Checks, HeldStatus, ListStore, Observation, Overlay, Source, StatusPart, Under, Via, Want,
    WrittenPart, columns,
};

/// What a write asks of the units that list its row.
const AFTER_WRITE: Want = Want { by_user: false, class: 1 };

/// A source that reports everything (GitHub's full search node).
const FULL: Reports = Reports {
    checks: true,
    line_counts: true,
    reviewers: ReviewerReport::WithVotes,
    author_name: true,
};

/// A source that names every reviewer without votes and nothing else (GitLab's listings).
const ASKED: Reports = Reports { reviewers: ReviewerReport::Asked, ..Reports::NOTHING };

/// GitHub's REST listing: it names the pending review requests and nothing else.
const REST: Reports = Reports { reviewers: ReviewerReport::Requested, ..Reports::NOTHING };

/// GitHub's slim owner node: checks and line counts, no reviewers.
const SLIM: Reports = Reports { reviewers: ReviewerReport::Unreported, ..FULL };

/// A source that names every reviewer with their vote and no checks (Azure DevOps).
const VOTES: Reports = Reports { reviewers: ReviewerReport::WithVotes, ..Reports::NOTHING };

/// A status a request for the rows on screen asked, under no listing.
const REQUESTED: Via = Via::Request { mark: 0, listed_at: None };

fn merged(row: PullRequestSummary) -> PullRequestSummary {
    PullRequestSummary { state: PullRequestState::Merged, ..row }
}

/// An overlay that merges pull request `number`, written at `written` for two minutes.
fn merge_written(number: u64, written: u64) -> Overlay {
    Overlay {
        row: pr(number),
        apply: Arc::new(|row: &mut PullRequestSummary| {
            let is_changed = row.state != PullRequestState::Merged;
            row.state = PullRequestState::Merged;
            is_changed
        }),
        part: WrittenPart::Row,
        written: at(written),
        expires: at(written + 120),
    }
}

/// The pull request page saw the merge (host time 10 min). The search index, asked later, still
/// lists the pull request open with its earlier host time: the open list does not show it again.
#[test]
fn a_lagging_answer_does_not_reopen_a_merged_row() {
    let (store, clock) = store();
    // Every detail below is asked before now: a later one is refused (`ListStore::learn_row`).
    clock.advance(Duration::from_secs(60));
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![updated(row(1), 5), row(2)]));
    assert_eq!(shown(&store, &open), [1, 2]);

    store.learn_row(&pr(1), merged(updated(row(1), 10)), DetailBy::Page, at(20));
    assert_eq!(shown(&store, &open), [2], "the merge leaves the open list without a request");

    store.merge_answer(&unit_key("search"), at(30), full(vec![updated(row(1), 5), row(2)]));
    assert_eq!(shown(&store, &open), [2], "the lagging index does not reopen it");
    assert_eq!(
        store.observation(&pr(1)),
        Some(Observation { asked: at(20), source: Source::Detail(DetailBy::Page) }),
        "the page's copy is held"
    );
}

/// Two units list the same pull request. The answer asked for earlier lands last: by the host's
/// time and, at the same host time, by the ask, the later copy stays.
#[test]
fn an_older_observation_never_replaces_a_newer_one() {
    let (store, clock) = store();
    // Every ask lies in the past: an ask after now is one from before the clock was set back.
    clock.advance(Duration::from_secs(30));
    let open = key(StateFilter::Open);
    planned(&store, &open, &["overview", "repository"]);
    let renamed = PullRequestSummary { title: "Renamed".into(), ..updated(row(1), 5) };
    store.merge_answer(&unit_key("overview"), at(20), full(vec![renamed]));

    store.merge_answer(&unit_key("repository"), at(15), full(vec![updated(row(1), 5)]));
    assert_eq!(store.row(&pr(1)).unwrap().title, "Renamed", "same host time, asked earlier");
    store.merge_answer(&unit_key("repository"), at(25), full(vec![updated(row(1), 2)]));
    assert_eq!(store.row(&pr(1)).unwrap().title, "Renamed", "an older host time, asked later");

    let newer = PullRequestSummary { title: "Newer".into(), ..updated(row(1), 9) };
    store.merge_answer(&unit_key("repository"), at(26), full(vec![newer]));
    assert_eq!(store.row(&pr(1)).unwrap().title, "Newer", "a newer host time wins");
}

/// A merge of the user's at 15; the list's answer, asked at 12, cannot show it. The merge stays and
/// keeps the row out of the open list, the answer's other rows come in. A later answer that still
/// lags keeps the overlay, and so does one that shows the merge: only an answer asked at or after
/// its expiry ends it.
#[test]
fn an_answer_asked_before_a_write_keeps_the_write() {
    let (store, clock) = store();
    let (open, all) = (key(StateFilter::Open), key(StateFilter::All));
    planned(&store, &open, &["search"]);
    planned(&store, &all, &["search"]);
    store.merge_answer(&unit_key("search"), at(10), full(vec![row(1)]));
    store.overlay(merge_written(1, 15), AFTER_WRITE);

    store.merge_answer(&unit_key("search"), at(12), full(vec![row(1), row(2)]));
    assert_eq!(shown(&store, &open), [2], "the merged row stays out, the new one comes in");
    assert_eq!(store.row(&pr(1)).unwrap().state, PullRequestState::Merged);

    clock.advance(Duration::from_secs(30));
    store.merge_answer(&unit_key("search"), at(30), full(vec![row(1), row(2)]));
    assert_eq!(store.row(&pr(1)).unwrap().state, PullRequestState::Merged, "the index lags");

    store.merge_answer(&unit_key("search"), at(40), full(vec![merged(row(1)), row(2)]));
    store.merge_answer(&unit_key("search"), at(50), full(vec![row(1), row(2)]));
    assert_eq!(
        store.row(&pr(1)).unwrap().state,
        PullRequestState::Merged,
        "the answer at 40 showed the merge; the overlay still outlasts the lagging one at 50"
    );
    assert_eq!(shown(&store, &open), [2]);

    clock.advance(Duration::from_secs(105));
    assert_eq!(store.row(&pr(1)).unwrap().state, PullRequestState::Merged, "past 135 it waits");
    store.merge_answer(&unit_key("search"), at(135), full(vec![row(1), row(2)]));
    assert_eq!(store.row(&pr(1)).unwrap().state, PullRequestState::Open, "asked at 135");
    assert_eq!(shown(&store, &all), [1, 2]);
}

/// A source that does not report checks and line counts (a REST listing) leaves them out: they
/// stay while the head is the same and go with a new head.
#[test]
fn a_source_that_does_not_report_checks_keeps_them_while_the_head_is_the_same() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL), ("rest", REST)]);
    let head = |sha: &str, row: PullRequestSummary| PullRequestSummary {
        head_sha: Some(sha.into()),
        ..row
    };
    let full_node = PullRequestSummary {
        checks: Some(RunStatus::Succeeded),
        diff_stat: DiffStat::new(3, 1, 2),
        ..head("a", updated(row(1), 1))
    };
    store.merge_answer(&unit_key("search"), at(10), full(vec![full_node]));

    store.merge_answer(&unit_key("rest"), at(20), full(vec![updated(row(1), 2)]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.diff_stat), (Some(RunStatus::Succeeded), DiffStat::new(3, 1, 2)));
    assert_eq!(held.head_sha.as_deref(), Some("a"), "a node without a head keeps the known one");
    assert_eq!(held.updated_at, updated(row(1), 2).updated_at);

    store.merge_answer(&unit_key("rest"), at(30), full(vec![head("b", updated(row(1), 3))]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.diff_stat), (None, DiffStat::default()), "a new head");
}

/// Regression (prl-feeds fix round 3, review finding 2): a GitHub search row names no head, so
/// after a push to a commit that starts no workflow the search's row without a rollup kept the old
/// commit's result for good. A source that reports checks and line counts is the answer, a
/// missing value included.
#[test]
fn a_source_that_reports_checks_clears_them_when_it_brings_none() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL)]);
    let checked = PullRequestSummary {
        checks: Some(RunStatus::Succeeded),
        diff_stat: DiffStat::new(3, 1, 2),
        ..updated(row(1), 1)
    };
    store.merge_answer(&unit_key("search"), at(10), full(vec![checked]));

    store.merge_answer(&unit_key("search"), at(20), full(vec![updated(row(1), 2)]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.diff_stat), (None, DiffStat::default()), "the source's answer");
}

/// `row` with the head commit `sha`.
fn at_head(sha: &str, row: PullRequestSummary) -> PullRequestSummary {
    PullRequestSummary { head_sha: Some(sha.into()), ..row }
}

/// A search row and a REST row of head a (minute 1), then a push: the search brings the new
/// commit's checks and line counts at minute 2 and names no head, so the held head a stays.
fn pushed_while_the_rest_listing_held_head_a() -> crate::lists::ListStore {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL), ("rest", REST)]);
    let old = PullRequestSummary {
        checks: Some(RunStatus::Succeeded),
        diff_stat: DiffStat::new(3, 1, 2),
        ..updated(row(1), 1)
    };
    store.merge_answer(&unit_key("search"), at(10), full(vec![old]));
    store.merge_answer(&unit_key("rest"), at(20), full(vec![at_head("a", updated(row(1), 1))]));
    let pushed = PullRequestSummary {
        checks: Some(RunStatus::Running),
        diff_stat: DiffStat::new(10, 2, 4),
        ..updated(row(1), 2)
    };
    store.merge_answer(&unit_key("search"), at(30), full(vec![pushed]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.head_sha.as_deref()), (Some(RunStatus::Running), Some("a")));
    store
}

/// Regression (second review of prl-row-reports, entry 3): a REST answer with the update time a
/// search already brought and the new head b met the head a the search row kept, read that as
/// another commit and dropped the current commit's checks and line counts until the next search
/// answer. Another commit is proven only as a detail proves it: both name a head, they differ, and
/// the held copy is older.
#[test]
fn a_rest_answer_at_the_search_time_keeps_the_search_checks_after_a_push() {
    let store = pushed_while_the_rest_listing_held_head_a();

    store.merge_answer(&unit_key("rest"), at(40), full(vec![at_head("b", updated(row(1), 2))]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.diff_stat), (Some(RunStatus::Running), DiffStat::new(10, 2, 4)));
    assert_eq!(held.head_sha.as_deref(), Some("b"), "the REST row's head");
}

/// A REST answer with another head and a newer update time than the held copy proves another
/// commit: the old commit's checks and line counts go.
#[test]
fn a_newer_rest_answer_with_another_head_drops_the_old_checks() {
    let store = pushed_while_the_rest_listing_held_head_a();

    store.merge_answer(&unit_key("rest"), at(40), full(vec![at_head("b", updated(row(1), 3))]));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!((held.checks, held.diff_stat), (None, DiffStat::default()), "another commit");
}

/// `login` as a reviewer with `vote`.
fn reviewer(login: &str, vote: ReviewVote) -> Reviewer {
    let identity =
        UserIdentity { id: login.into(), login: Some(login.into()), ..UserIdentity::default() };
    Reviewer { identity, vote, is_required: false, is_group: false }
}

/// `row` naming `reviewers`.
fn reviewed(row: PullRequestSummary, reviewers: &[Reviewer]) -> PullRequestSummary {
    PullRequestSummary { reviewers: reviewers.to_vec(), ..row }
}

/// The reviewers the row of `number` shows, with their votes.
fn reviewers_of(store: &crate::lists::ListStore, number: u64) -> Vec<(String, ReviewVote)> {
    let row = store.row(&pr(number)).unwrap();
    row.reviewers.iter().map(|it| (it.identity.id.clone(), it.vote)).collect()
}

/// Regression (second review of the Azure DevOps units, "A pull request stays in Review requested
/// after the user was removed as its only reviewer"): an empty reviewer list read as "not
/// reported", so the removed reviewer stayed. A source that names every reviewer with their vote
/// answers an empty list as no reviewer.
#[test]
fn a_source_with_votes_and_no_reviewer_names_none() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("org", VOTES)]);
    let asked = reviewed(updated(row(1), 1), &[reviewer("ann", ReviewVote::None)]);
    store.merge_answer(&unit_key("org"), at(10), full(vec![asked]));
    assert_eq!(reviewers_of(&store, 1), [("ann".to_owned(), ReviewVote::None)]);

    store.merge_answer(&unit_key("org"), at(20), full(vec![updated(row(1), 2)]));
    assert_eq!(reviewers_of(&store, 1), [], "the last reviewer was removed");
}

/// ann approved and cy, who commented without a vote: the full row's reviewers.
fn ann_and_cy() -> [Reviewer; 2] {
    [reviewer("ann", ReviewVote::Approved), reviewer("cy", ReviewVote::None)]
}

/// [`ann_and_cy`] as [`reviewers_of`] reads them.
fn ann_and_cy_read() -> [(String, ReviewVote); 2] {
    [("ann".to_owned(), ReviewVote::Approved), ("cy".to_owned(), ReviewVote::None)]
}

/// The full search row of pull request 1 at minute 1, with [`ann_and_cy`], its checks and its line
/// counts; a slim owner row of it carries the same checks and line counts and no reviewers.
fn full_row() -> PullRequestSummary {
    let row = PullRequestSummary {
        checks: Some(RunStatus::Succeeded),
        diff_stat: DiffStat::new(3, 1, 2),
        ..updated(row(1), 1)
    };
    reviewed(row, &ann_and_cy())
}

/// Who brings a copy of pull request 1 in the sequences below.
#[derive(Debug, Clone, Copy)]
enum By {
    /// GitHub's full search node: every reviewer with their vote.
    Full,
    /// GitHub's slim owner node: no reviewers.
    Slim,
    /// GitHub's REST repository listing: the pending requests only.
    Rest,
    /// The pull request page's detail, without reviewers and commits.
    Detail,
}

/// The row table of pull request 1, at a time after every ask.
#[derive(Default)]
struct Table(Rows);

impl Table {
    /// `by` brings `row`, asked at `asked`; true when the shown row changed.
    fn take(&mut self, by: By, row: PullRequestSummary, asked: u64) -> bool {
        let incoming = match by {
            By::Full => Incoming::Listed(row, FULL, None),
            By::Slim => Incoming::Listed(reviewed(row, &[]), SLIM, None),
            By::Rest => Incoming::Listed(row, REST, None),
            By::Detail => Incoming::Detail(
                PullRequestSummary {
                    reviewers: Vec::new(),
                    head_sha: None,
                    target_sha: None,
                    ..detail_of(row)
                },
                DetailBy::Page,
            ),
        };
        self.0.observe(&pr(1), incoming, at(asked), 100, at(1_000)).is_shown
    }

    fn reviewers(&self) -> Vec<(String, ReviewVote)> {
        let row = self.0.shown(&pr(1)).expect("the row");
        row.reviewers.iter().map(|it| (it.identity.id.clone(), it.vote)).collect()
    }

    fn named_for(&self) -> Option<Timestamp> {
        self.0.saved(&pr(1)).and_then(|saved| saved.named_for())
    }

    fn shown(&self) -> Arc<PullRequestSummary> {
        Arc::clone(self.0.shown(&pr(1)).expect("the row"))
    }
}

/// Pull request 1 at `minutes`, naming `reviewers`.
fn naming(minutes: u64, reviewers: &[Reviewer]) -> PullRequestSummary {
    reviewed(updated(row(1), minutes), reviewers)
}

/// The update time of pull request 1 at `minutes`.
fn minute(minutes: u64) -> Option<Timestamp> {
    updated(row(1), minutes).updated_at
}

/// `login`, asked without a vote, as [`Table::reviewers`] reads them.
fn requested_read(logins: &[&str]) -> Vec<(String, ReviewVote)> {
    logins.iter().map(|login| ((*login).to_owned(), ReviewVote::None)).collect()
}

/// `login` asked for a review.
fn requested(login: &str) -> Reviewer {
    reviewer(login, ReviewVote::None)
}

/// Regression (fix round of prl-row-reports, blocking finding, and the final review, entries 1 and
/// 7): GitHub's full row names reviewers who are not asked and carry no vote (a commenter), and its
/// REST listing names only the pending requests, mapped otherwise for a bot or past the full
/// node's twenty requests. At the update time a full source named the reviewers for nothing changed
/// on the host: they stay, so the turns of the sources change nothing, with a slim answer and a
/// detail at that time in between.
#[test]
fn a_requests_listing_at_the_time_a_full_source_named_keeps_the_reviewers() {
    let mut table = Table::default();
    assert!(table.take(By::Full, full_row(), 10), "the first copy");
    let first = table.shown();

    for (step, by, asked, row) in [
        ("REST naming dee", By::Rest, 20, naming(1, &[requested("dee")])),
        ("the full answer again", By::Full, 30, full_row()),
        ("a slim answer", By::Slim, 40, full_row()),
        ("a detail", By::Detail, 50, full_row()),
        ("REST naming dee again", By::Rest, 60, naming(1, &[requested("dee")])),
    ] {
        assert!(!table.take(by, row, asked), "{step}: no change reported");
        let shown = table.shown();
        assert!(Arc::ptr_eq(&first, &shown), "{step}: the same row: {shown:?}");
        assert_eq!(table.named_for(), minute(1), "{step}");
        let observation = table.0.observation(&pr(1)).map(|it| it.asked);
        assert_eq!(observation, Some(at(asked)), "{step}: taken");
    }
}

/// Regression (review of the third round of prl-row-reports, blocking entry): a slim answer brings
/// a row first, without reviewers, and the rule compared a REST answer's update time with the held
/// row's, so the repository listing's requests never showed. No full source named the reviewers:
/// the requests stand, and the row changes once.
#[test]
fn a_requests_listing_names_its_requests_on_a_row_a_slim_answer_brought() {
    let mut table = Table::default();
    assert!(table.take(By::Slim, naming(1, &[]), 10), "the slim answer brings the row");
    assert!(table.take(By::Rest, naming(1, &[requested("dee")]), 20), "the requests show");
    assert_eq!(table.reviewers(), requested_read(&["dee"]));
    assert_eq!(table.named_for(), None, "no full source named them");
    let completed = table.shown();

    for (step, by, asked) in [("REST again", By::Rest, 30), ("the slim answer again", By::Slim, 40)]
    {
        assert!(!table.take(by, naming(1, &[requested("dee")]), asked), "{step}");
        assert!(Arc::ptr_eq(&completed, &table.shown()), "{step}: the same row");
    }
}

/// The full answer at minute 1 (ann approved), then `between` at minute 2, then REST at minute 2
/// naming bob, the full answer at minute 2 with ann and bob, and the sources again at minute 2; the
/// other order (REST first, then `between`) ends in the same row. Asserts the reviewers and the
/// time they were named for after each step.
fn a_requests_listing_after(between: &[By]) {
    let ann = || reviewer("ann", ReviewVote::Approved);
    let both = || naming(2, &[ann(), requested("bob")]);
    let mut table = Table::default();
    table.take(By::Full, naming(1, &[ann()]), 10);
    for (step, by) in (20..).zip(between) {
        table.take(*by, naming(2, &[]), step);
        assert_eq!(table.reviewers(), [("ann".to_owned(), ReviewVote::Approved)], "{by:?}");
        assert_eq!(table.named_for(), minute(1), "{by:?}: named for minute 1, the row at 2");
    }
    assert!(table.take(By::Rest, naming(2, &[requested("bob")]), 30), "REST at minute 2");
    assert_eq!(
        (table.reviewers(), table.named_for()),
        (requested_read(&["bob"]), None),
        "bob alone"
    );
    assert!(table.take(By::Full, both(), 40), "the full answer at minute 2");
    let full = table.shown();
    assert_eq!(table.named_for(), minute(2));
    for (step, by, asked) in
        [("REST", By::Rest, 50), ("slim", By::Slim, 60), ("detail", By::Detail, 70)]
    {
        assert!(!table.take(by, naming(2, &[requested("bob")]), asked), "{step} again: no change");
        assert!(Arc::ptr_eq(&full, &table.shown()), "{step} again: the same row");
        assert_eq!(table.named_for(), minute(2), "{step} again");
    }

    let mut other = Table::default();
    other.take(By::Full, naming(1, &[ann()]), 10);
    other.take(By::Rest, naming(2, &[requested("bob")]), 20);
    for (step, by) in (30..).zip(between) {
        other.take(*by, naming(2, &[]), step);
    }
    assert_eq!(
        (other.reviewers(), other.named_for()),
        (requested_read(&["bob"]), None),
        "other order"
    );
}

/// Regression (review of the third round of prl-row-reports, blocking entry): a detail at a newer
/// update time moved the held row's time and kept its reviewers, so a REST answer at that time kept
/// reviewers named for the older state.
#[test]
fn a_requests_listing_after_a_detail_at_a_newer_time_names_its_requests() {
    a_requests_listing_after(&[By::Detail]);
    a_requests_listing_after(&[By::Detail, By::Slim]);
}

/// The same after a slim answer at the newer update time.
#[test]
fn a_requests_listing_after_a_slim_answer_at_a_newer_time_names_its_requests() {
    a_requests_listing_after(&[By::Slim]);
}

/// Regression (review of the third round of prl-row-reports): on a row no full source named,
/// REST's requests stand whatever the update time, also after a detail moved it.
#[test]
fn a_requests_listing_stands_on_a_row_only_it_names() {
    let mut table = Table::default();
    table.take(By::Rest, naming(1, &[requested("ann")]), 10);
    assert!(table.take(By::Rest, naming(1, &[requested("bob")]), 20), "bob at the same time");
    assert_eq!(table.reviewers(), requested_read(&["bob"]));
    table.take(By::Detail, naming(2, &[]), 30);
    assert_eq!(table.reviewers(), requested_read(&["bob"]), "the detail keeps them");
    table.take(By::Rest, naming(2, &[requested("cy")]), 40);
    assert_eq!(table.reviewers(), requested_read(&["cy"]));
    table.take(By::Rest, naming(2, &[]), 50);
    assert_eq!((table.reviewers(), table.named_for()), (Vec::new(), None), "no request pending");
}

/// A copy the merge guard refuses changes neither the reviewers nor the time they were named for,
/// a full one included: a full answer asked earlier than a REST answer at one update time, a
/// lagging full answer, and a full answer asked before a slim one.
#[test]
fn a_refused_copy_changes_neither_the_reviewers_nor_their_time() {
    let ann = || naming(1, &[reviewer("ann", ReviewVote::Approved)]);
    let mut table = Table::default();
    table.take(By::Slim, naming(1, &[]), 10);
    table.take(By::Rest, naming(1, &[requested("dee")]), 20);
    assert!(!table.take(By::Full, ann(), 15), "asked before the REST answer: refused");
    assert_eq!((table.reviewers(), table.named_for()), (requested_read(&["dee"]), None));
    table.take(By::Rest, naming(1, &[requested("bob")]), 30);
    assert_eq!(table.reviewers(), requested_read(&["bob"]), "REST still corrects itself");

    let mut lagging = Table::default();
    lagging.take(By::Full, ann(), 10);
    lagging.take(By::Rest, naming(2, &[requested("dee")]), 20);
    assert!(!lagging.take(By::Full, ann(), 30), "a lagging search: refused");
    assert_eq!((lagging.reviewers(), lagging.named_for()), (requested_read(&["dee"]), None));
    lagging.take(By::Rest, naming(2, &[requested("bob")]), 40);
    assert_eq!(lagging.reviewers(), requested_read(&["bob"]), "the dismissed approval stays gone");

    let mut slim_first = Table::default();
    slim_first.take(By::Full, ann(), 10);
    slim_first.take(By::Slim, naming(2, &[]), 31);
    let both = naming(2, &[reviewer("ann", ReviewVote::Approved), requested("bob")]);
    assert!(!slim_first.take(By::Full, both.clone(), 30), "asked before the slim answer");
    assert_eq!(slim_first.named_for(), minute(1));
    slim_first.take(By::Rest, naming(2, &[requested("dee")]), 32);
    assert_eq!(slim_first.reviewers(), requested_read(&["dee"]), "dee alone");

    let mut rest_first = Table::default();
    rest_first.take(By::Rest, naming(2, &[requested("ann"), requested("bot")]), 100);
    assert!(!rest_first.take(By::Full, both.clone(), 90), "asked before the REST answer");
    assert_eq!(rest_first.named_for(), None, "the requests stay");
    assert!(rest_first.take(By::Full, both, 130), "the next full answer");
    assert_eq!(rest_first.named_for(), minute(2));
}

/// A full source that names no reviewer named that for its update time: a REST answer at that
/// time naming a request it drops (a bot's) changes nothing, and the two sources never change the
/// row back and forth; at a newer time REST's request shows until the full answer at that time.
#[test]
fn an_empty_list_a_full_source_named_is_kept_by_a_requests_listing_at_its_time() {
    let mut table = Table::default();
    table.take(By::Full, naming(1, &[]), 10);
    assert_eq!(table.named_for(), minute(1), "an empty list a full source named");
    let empty = table.shown();
    for (step, by, asked) in
        [("REST", By::Rest, 20), ("full", By::Full, 30), ("REST", By::Rest, 40)]
    {
        let row =
            if matches!(by, By::Rest) { naming(1, &[requested("bot")]) } else { naming(1, &[]) };
        assert!(!table.take(by, row, asked), "{step} at {asked}: no change");
        assert!(Arc::ptr_eq(&empty, &table.shown()), "{step} at {asked}: nobody");
    }
    assert!(table.take(By::Rest, naming(2, &[requested("bot")]), 50), "a newer time");
    assert_eq!(table.reviewers(), requested_read(&["bot"]));
    assert!(table.take(By::Full, naming(2, &[]), 60), "the full answer at it");
    assert!(!table.take(By::Rest, naming(2, &[requested("bot")]), 70), "REST at that time again");
    assert_eq!((table.reviewers(), table.named_for()), (Vec::new(), minute(2)));
}

/// A slim answer without an update time keeps the reviewers and the time they were named for, so
/// a REST answer at that time keeps them: the held row's update time is not read.
#[test]
fn a_requests_listing_at_the_named_time_keeps_the_reviewers_over_a_copy_without_one() {
    let mut table = Table::default();
    table.take(By::Full, full_row(), 10);
    table.take(By::Slim, row(1), 20);
    assert_eq!((table.0.shown(&pr(1)).unwrap().updated_at, table.named_for()), (None, minute(1)));
    table.take(By::Rest, naming(1, &[requested("dee")]), 30);
    assert_eq!(table.reviewers(), ann_and_cy_read(), "named for minute 1");
}

/// Known and stated (module doc): rows without an update time take each full and each REST answer
/// as it comes; a full answer then names no time.
#[test]
fn rows_without_an_update_time_take_each_reviewer_report_as_it_comes() {
    let mut table = Table::default();
    let full = || reviewed(row(1), &ann_and_cy());
    table.take(By::Full, full(), 10);
    assert_eq!(table.named_for(), None, "no update time to name them for");
    assert!(table.take(By::Rest, reviewed(row(1), &[requested("dee")]), 20), "REST stands");
    assert!(table.take(By::Full, full(), 30), "the full answer stands");
    assert_eq!(table.reviewers(), ann_and_cy_read());
}

/// Regression (final review of prl-row-reports, entries 1 and 3): the REST listing kept held votes
/// and requests while a unit with votes held the row, or kept the votes for good once none did.
/// At a newer update time the pull request changed and this source cannot say what the votes are
/// now: its requests are the reviewers, none included.
#[test]
fn a_requests_listing_at_a_newer_update_time_names_the_requests() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL), ("rest", REST)]);
    let held = [reviewer("ann", ReviewVote::Approved), reviewer("me", ReviewVote::None)];
    let searched = reviewed(updated(row(1), 1), &held);
    store.merge_answer(&unit_key("search"), at(10), full(vec![searched]));

    store.merge_answer(&unit_key("rest"), at(20), full(vec![updated(row(1), 2)]));
    assert_eq!(reviewers_of(&store, 1), [], "no request is pending; the approval may be gone");
    let bob = reviewed(updated(row(1), 3), &[reviewer("bob", ReviewVote::None)]);
    store.merge_answer(&unit_key("rest"), at(30), full(vec![bob]));
    assert_eq!(reviewers_of(&store, 1), [("bob".to_owned(), ReviewVote::None)], "bob alone");
}

/// A REST row without an update time cannot show that nothing changed: its requests stand, over a
/// held copy with an update time and over one without.
#[test]
fn a_requests_listing_without_an_update_time_stands() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL), ("rest", REST)]);
    store.merge_answer(&unit_key("search"), at(10), full(vec![full_row()]));

    let dee = reviewed(row(1), &[reviewer("dee", ReviewVote::None)]);
    store.merge_answer(&unit_key("rest"), at(20), full(vec![dee]));
    assert_eq!(reviewers_of(&store, 1), [("dee".to_owned(), ReviewVote::None)], "over a time");
    store.merge_answer(&unit_key("rest"), at(30), full(vec![row(1)]));
    assert_eq!(reviewers_of(&store, 1), [], "over a copy without one");
}

/// GitLab's listings name every reviewer without votes: each answer stands, an empty list
/// included, at the held update time too and whichever unit of that kind answers.
#[test]
fn a_listing_of_every_reviewer_stands() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("mine", ASKED), ("project", ASKED)]);
    let naming = |login: &str| reviewed(updated(row(1), 1), &[reviewer(login, ReviewVote::None)]);
    store.merge_answer(&unit_key("mine"), at(10), full(vec![naming("ann")]));
    assert_eq!(reviewers_of(&store, 1), [("ann".to_owned(), ReviewVote::None)]);

    store.merge_answer(&unit_key("project"), at(20), full(vec![naming("bob")]));
    assert_eq!(reviewers_of(&store, 1), [("bob".to_owned(), ReviewVote::None)], "another unit");
    store.merge_answer(&unit_key("mine"), at(30), full(vec![updated(row(1), 1)]));
    assert_eq!(reviewers_of(&store, 1), [], "the last reviewer was removed");
}

/// Second review of prl-row-reports, entry 9: a slim owner answer between a full and a REST answer
/// leaves the row as the full answer had it, and so does the REST answer after it.
#[test]
fn a_slim_answer_between_a_full_and_a_rest_answer_keeps_the_row() {
    let (store, _clock) = store();
    let units = [("search", FULL), ("owner", SLIM), ("rest", REST)];
    planned_reporting(&store, &key(StateFilter::Open), &units);
    store.merge_answer(&unit_key("search"), at(10), full(vec![full_row()]));
    let first = store.row(&pr(1)).unwrap();
    let slim = PullRequestSummary { reviewers: Vec::new(), ..full_row() };

    for (step, unit, asked, row) in [
        ("the slim answer", "owner", 20, slim),
        ("REST naming nobody", "rest", 30, updated(row(1), 1)),
        ("the full answer again", "search", 40, full_row()),
    ] {
        store.merge_answer(&unit_key(unit), at(asked), full(vec![row]));
        assert_eq!(reviewers_of(&store, 1), ann_and_cy_read(), "{step}");
        assert!(Arc::ptr_eq(&first, &store.row(&pr(1)).unwrap()), "{step}: the row stays the same");
    }
}

/// Second review of prl-row-reports, entry 9: the page's detail between a full and a REST answer
/// keeps the full answer's reviewers, and so does the REST answer after it.
#[test]
fn a_detail_between_a_full_and_a_rest_answer_keeps_the_row() {
    let (store, clock) = store();
    // A detail asked after now is refused: every ask of the test lies before the clock.
    clock.advance(Duration::from_secs(60));
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL), ("rest", REST)]);
    store.merge_answer(&unit_key("search"), at(10), full(vec![full_row()]));
    let detail = PullRequestSummary { reviewers: Vec::new(), ..detail_of(full_row()) };
    store.learn_row(&pr(1), detail, DetailBy::Page, at(20));
    let source = store.observation(&pr(1)).map(|seen| seen.source);
    assert_eq!(source, Some(Source::Detail(DetailBy::Page)), "the detail landed");
    assert_eq!(reviewers_of(&store, 1), ann_and_cy_read(), "the detail");
    let read = store.row(&pr(1)).unwrap();

    for (step, unit, asked, row) in [
        ("REST naming nobody", "rest", 30, updated(row(1), 1)),
        ("the full answer again", "search", 40, full_row()),
    ] {
        store.merge_answer(&unit_key(unit), at(asked), full(vec![row]));
        assert_eq!(reviewers_of(&store, 1), ann_and_cy_read(), "{step}");
        assert!(Arc::ptr_eq(&read, &store.row(&pr(1)).unwrap()), "{step}: the row stays the same");
    }
}

/// A source that does not report reviewers (GitHub's slim owner node) names none: the held list
/// stays.
#[test]
fn a_source_that_reports_no_reviewers_keeps_them() {
    let (store, _clock) = store();
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL), ("owner", SLIM)]);
    let searched = reviewed(updated(row(1), 1), &[reviewer("ann", ReviewVote::Approved)]);
    store.merge_answer(&unit_key("search"), at(10), full(vec![searched]));

    store.merge_answer(&unit_key("owner"), at(20), full(vec![updated(row(1), 2)]));
    assert_eq!(reviewers_of(&store, 1), [("ann".to_owned(), ReviewVote::Approved)]);
}

/// Regression (review of the built lane, entry 2): the second half of the arm without a reviewer
/// report had no test. Such a unit (a scripted test unit reports nothing) takes the reviewers its
/// row does name, with no time: they replace the ones a full source named, and the requests of a
/// REST answer at that update time then stand, since no full source named the reviewers for it.
#[test]
fn a_source_that_reports_no_reviewers_takes_the_reviewers_it_names() {
    let (store, _clock) = store();
    let units = [("search", FULL), ("login", Reports::NOTHING), ("rest", REST)];
    planned_reporting(&store, &key(StateFilter::Open), &units);
    let ann = reviewer("ann", ReviewVote::Approved);
    store.merge_answer(&unit_key("search"), at(10), full(vec![naming(1, &[ann])]));
    assert_eq!(store.named_for(&pr(1)), minute(1));

    store.merge_answer(&unit_key("login"), at(20), full(vec![naming(1, &[requested("bob")])]));
    assert_eq!(reviewers_of(&store, 1), requested_read(&["bob"]), "the names it brings");
    assert_eq!(store.named_for(&pr(1)), None, "named for no update time");
    store.merge_answer(&unit_key("rest"), at(30), full(vec![naming(1, &[requested("dee")])]));
    assert_eq!(reviewers_of(&store, 1), requested_read(&["dee"]), "no full source named bob");

    store.merge_answer(&unit_key("login"), at(40), full(vec![naming(2, &[])]));
    assert_eq!(reviewers_of(&store, 1), requested_read(&["dee"]), "naming none keeps them");
    store.merge_answer(&unit_key("login"), at(50), full(vec![naming(2, &[requested("ann")])]));
    assert_eq!(reviewers_of(&store, 1), requested_read(&["ann"]), "naming one takes it");
}

/// The full search row of pull request 1 at minute 1: the author by profile name, checks, line
/// counts and the reviewers.
fn searched_by_name() -> PullRequestSummary {
    let author = UserIdentity {
        id: "1".into(),
        display_name: "Ann Lee".into(),
        login: Some("ann".into()),
        avatar_url: Some("https://avatars.example/u/1?s=40".into()),
    };
    PullRequestSummary { author, ..full_row() }
}

/// The REST listing's row of the same state: the author by login with the listing's avatar
/// address, the pending request of cy, no checks, no line counts, both commits.
fn listed_by_login() -> PullRequestSummary {
    let author = UserIdentity {
        display_name: "ann".into(),
        avatar_url: Some("https://avatars.example/u/1?v=4".into()),
        ..searched_by_name().author
    };
    PullRequestSummary {
        author,
        reviewers: vec![requested("cy")],
        checks: None,
        diff_stat: DiffStat::default(),
        head_sha: Some("a".into()),
        target_sha: Some("base".into()),
        ..updated(row(1), 1)
    }
}

/// Regression (review of the built lane, entry 5): one pull request in one state was two rows.
/// GitHub's REST listing names the author by login and the searches by profile name, and the
/// listing merge took the author as answered, so a row both list swapped its author's name, its
/// shown copy and its unit file at every other answer. After the first copies (the REST answer
/// brings the commits the search names none of), the full, slim and REST answers at one update
/// time change nothing and save nothing; an author of another account stands.
#[test]
fn the_rest_listing_keeps_the_searches_author_of_the_same_account() {
    let mut rows = Rows::default();
    let take = |rows: &mut Rows, row: PullRequestSummary, reports: Reports, asked: u64| {
        rows.observe(&pr(1), Incoming::Listed(row, reports, None), at(asked), 100, at(1_000))
    };
    take(&mut rows, searched_by_name(), FULL, 10);
    assert!(take(&mut rows, listed_by_login(), REST, 20).is_saved, "the commits come in");
    let first = Arc::clone(rows.shown(&pr(1)).expect("the row"));
    assert_eq!(first.author.display_name, "Ann Lee");

    let slim = PullRequestSummary { reviewers: Vec::new(), ..searched_by_name() };
    let turns = [
        ("the full answer", searched_by_name(), FULL),
        ("the REST answer", listed_by_login(), REST),
        ("the slim answer", slim.clone(), SLIM),
        ("the REST answer after the slim one", listed_by_login(), REST),
        ("the slim answer after the REST one", slim, SLIM),
        ("the full answer again", searched_by_name(), FULL),
    ];
    for (asked, (step, row, reports)) in (30..).step_by(10).zip(turns) {
        let taken = take(&mut rows, row, reports, asked);
        let unchanged =
            super::Taken { guard: super::Guard::Took, is_shown: false, is_saved: false };
        assert_eq!(taken, unchanged, "{step}: no change shown or saved");
        let shown = rows.shown(&pr(1)).expect("the row");
        assert!(Arc::ptr_eq(&first, shown), "{step}: the same row: {shown:?}");
    }

    let other = UserIdentity { id: "2".into(), ..listed_by_login().author };
    let handed = PullRequestSummary { author: other.clone(), ..listed_by_login() };
    assert!(take(&mut rows, handed, REST, 200).is_shown, "another account");
    assert_eq!(rows.shown(&pr(1)).expect("the row").author, other);
}

/// Regression (closing review of the row reports, entry 2): only the REST half of the author keep
/// was pinned. A unit that reports the author's name replaces a held author of the same account:
/// after the REST listing brought the row first (its copy taken as it is, the login for the name),
/// a full or slim search names the profile name, and a renamed profile shows.
#[test]
fn a_reporting_listing_replaces_the_held_author_of_the_same_account() {
    let slim = || PullRequestSummary { reviewers: Vec::new(), ..searched_by_name() };
    for (name, reports, searched) in [("full", FULL, searched_by_name()), ("slim", SLIM, slim())] {
        let mut rows = Rows::default();
        let mut take = |row: PullRequestSummary, by: Reports, asked: u64| {
            rows.observe(&pr(1), Incoming::Listed(row, by, None), at(asked), 100, at(1_000));
            PullRequestSummary::clone(rows.shown(&pr(1)).expect("the row"))
        };
        let first = take(listed_by_login(), REST, 10);
        assert_eq!(first.author, listed_by_login().author, "{name}: the first copy as it is");

        let author = take(searched.clone(), reports, 20).author;
        assert_eq!(author, searched_by_name().author, "{name}: the profile name stands");

        let renamed = UserIdentity { display_name: "Ann Q. Lee".into(), ..searched.author.clone() };
        let row = PullRequestSummary { author: renamed.clone(), ..searched };
        assert_eq!(take(row, reports, 30).author, renamed, "{name}: the rename shows");
    }
}

/// The row a GitHub search lists: checks and line counts, the author's name, a label, no commits.
fn searched() -> PullRequestSummary {
    PullRequestSummary {
        author: UserIdentity {
            login: Some("jdoe".into()),
            display_name: "Jane Doe".into(),
            ..UserIdentity::default()
        },
        labels: vec![Label { name: "Urgent".into(), color: None, description: None }],
        checks: Some(RunStatus::Succeeded),
        diff_stat: DiffStat::new(3, 1, 2),
        ..updated(row(1), 5)
    }
}

/// The row the page learns from GitHub's REST detail of `searched`: the login for the name, its
/// own reading of the labels (here with a description the search row lacks, so the test tells
/// the two apart), no checks, no line counts (`detail_row` strips them), both commits.
fn detail_of(row: PullRequestSummary) -> PullRequestSummary {
    let label = Label { name: "Urgent".into(), color: None, description: Some("detail".into()) };
    PullRequestSummary {
        author: UserIdentity { display_name: "jdoe".into(), ..row.author.clone() },
        labels: vec![label],
        checks: None,
        diff_stat: DiffStat::default(),
        head_sha: Some("a".into()),
        target_sha: Some("base".into()),
        ..row
    }
}

/// Regression (prl-feeds re-check, entries 1, 2, 6 and 7): the page's detail replaced the whole
/// row, so a GitHub row lost its checks and line counts and swapped the author's name for the
/// login, and the next listing marked it changed. A detail changes only what a detail owns.
#[test]
fn a_detail_changes_only_what_a_detail_owns() {
    let (store, clock) = store();
    // Every detail below is asked before now: a later one is refused (`ListStore::learn_row`).
    clock.advance(Duration::from_secs(60));
    planned(&store, &key(StateFilter::Open), &["search"]);
    store.merge_answer(&unit_key("search"), at(10), full(vec![searched()]));

    let renamed = PullRequestSummary { title: "Renamed".into(), ..searched() };
    store.learn_row(&pr(1), detail_of(renamed), DetailBy::Page, at(20));
    let held = store.row(&pr(1)).unwrap();
    assert_eq!(held.title, "Renamed", "the detail's title");
    assert_eq!((held.head_sha.as_deref(), held.target_sha.as_deref()), (Some("a"), Some("base")));
    assert_eq!((held.checks, held.diff_stat), (Some(RunStatus::Succeeded), DiffStat::new(3, 1, 2)));
    assert_eq!(held.author.display_name, "Jane Doe", "the listing's author");
    assert_eq!(held.labels, searched().labels, "the listing's labels");
    assert_eq!(store.search("jane", 5).len(), 1, "found by the author's name");

    let listed = PullRequestSummary { title: "Renamed".into(), ..searched() };
    store.merge_answer(&unit_key("search"), at(30), full(vec![listed]));
    let after = store.row(&pr(1)).unwrap();
    assert!(Arc::ptr_eq(&held, &after), "the next listing changes nothing: {after:?}");

    // The record's weight: a detail over a held row keeps the held copy's.
    let mut rows = Rows::default();
    rows.observe(&pr(1), Incoming::Listed(searched(), FULL, None), at(10), 500, at(10));
    rows.observe(
        &pr(1),
        Incoming::Detail(detail_of(updated(searched(), 6)), DetailBy::Page),
        at(20),
        100,
        at(20),
    );
    assert_eq!(rows.weight(&pr(1)), Some(500), "the held copy's, not the stripped detail's");
}

/// A merge of the user's masks the state on the shown copy. An answer that brings only the merge
/// changes nothing the lists show, but it changes the observed copy a unit file saves: it is a
/// change to save.
#[test]
fn an_answer_an_overlay_masks_is_still_saved() {
    let mut rows = Rows::default();
    rows.observe(&pr(1), Incoming::Listed(row(1), FULL, None), at(10), 100, at(10));
    rows.add_overlay(merge_written(1, 15), AFTER_WRITE);

    let taken =
        rows.observe(&pr(1), Incoming::Listed(merged(row(1)), FULL, None), at(20), 100, at(20));

    assert!(!taken.is_shown, "the overlay shows the merge already");
    assert!(taken.is_saved, "the observed copy the file saves changed");
    let saved = rows.saved(&pr(1)).expect("the row");
    assert_eq!(saved.row().state, PullRequestState::Merged, "the file saves the answer's copy");
}

/// Regression (prl-feeds fix round 2, review blocking 1): a detail whose update time moved (a
/// comment, a review) over a GitHub search row, which names no head, dropped the checks and line
/// counts; the next listing brought them back and the card marked the row the user had just read.
/// Only a detail that names another head than the held one drops them.
#[test]
fn only_a_detail_of_another_head_drops_the_checks_and_line_counts() {
    let (store, clock) = store();
    // Every detail below is asked before now: a later one is refused (`ListStore::learn_row`).
    clock.advance(Duration::from_secs(60));
    planned(&store, &key(StateFilter::Open), &["search"]);
    let counted = |row: &PullRequestSummary| (row.checks, row.diff_stat);
    let known = (Some(RunStatus::Succeeded), DiffStat::new(3, 1, 2));

    store.merge_answer(&unit_key("search"), at(10), full(vec![searched()]));
    store.learn_row(&pr(1), detail_of(updated(searched(), 6)), DetailBy::Page, at(20));
    let read = store.row(&pr(1)).unwrap();
    assert_eq!(counted(&read), known, "no head held: the detail proves no other commit");

    store.merge_answer(&unit_key("search"), at(30), full(vec![updated(searched(), 6)]));
    let after = store.row(&pr(1)).unwrap();
    assert!(Arc::ptr_eq(&read, &after), "the next listing changes nothing: {after:?}");
    store.learn_row(&pr(1), detail_of(updated(searched(), 6)), DetailBy::Page, at(40));
    assert_eq!(counted(&store.row(&pr(1)).unwrap()), known, "the same head");
    let other = PullRequestSummary { head_sha: Some("b".into()), ..detail_of(searched()) };
    store.learn_row(&pr(1), updated(other, 7), DetailBy::Page, at(50));
    let pushed = counted(&store.row(&pr(1)).unwrap());
    assert_eq!(pushed, (None, DiffStat::default()), "another head, newer than the held copy");
}

/// Regression (prl-feeds fix round 3, finding 1): a GitHub search row names no head, so a listing
/// kept the head of an earlier page read while it took the new commit's checks and line counts.
/// The next detail read that stale head as proof of another commit and blanked the current ones,
/// and the listing after it marked the row. At equal update times the held copy already carries a
/// listing's values for the detail's state: they stay.
#[test]
fn a_detail_keeps_the_checks_a_listing_brought_for_its_update_time() {
    let (store, clock) = store();
    // Every detail below is asked before now: a later one is refused (`ListStore::learn_row`).
    clock.advance(Duration::from_secs(60));
    planned(&store, &key(StateFilter::Open), &["search"]);
    let counted = |row: &PullRequestSummary| (row.checks, row.diff_stat);
    let detail = |head: &str, row: PullRequestSummary| PullRequestSummary {
        head_sha: Some(head.into()),
        ..detail_of(row)
    };

    store.merge_answer(&unit_key("search"), at(10), full(vec![searched()]));
    store.learn_row(&pr(1), detail("a", searched()), DetailBy::Page, at(20));
    let pushed = PullRequestSummary {
        checks: Some(RunStatus::Failed),
        diff_stat: DiffStat::new(9, 4, 5),
        ..updated(searched(), 6)
    };
    store.merge_answer(&unit_key("search"), at(30), full(vec![pushed.clone()]));
    store.learn_row(&pr(1), detail("b", updated(searched(), 6)), DetailBy::Page, at(40));
    let read = store.row(&pr(1)).unwrap();
    let current = (Some(RunStatus::Failed), DiffStat::new(9, 4, 5));
    assert_eq!(counted(&read), current, "the listing's values for the detail's update time");
    assert_eq!(read.head_sha.as_deref(), Some("b"), "the detail's head");

    store.merge_answer(&unit_key("search"), at(50), full(vec![pushed]));
    let after = store.row(&pr(1)).unwrap();
    assert!(Arc::ptr_eq(&read, &after), "the next listing changes nothing: {after:?}");
}

/// A write is applied past the time the caller gave, until an answer asked at or after it; then
/// the host's copy shows again.
#[test]
fn an_overlay_ends_with_an_answer_asked_after_its_expiry() {
    let (store, clock) = store();
    let open = key(StateFilter::Open);
    planned(&store, &open, &["search"]);
    store.merge_answer(&unit_key("search"), at(0), full(vec![row(1)]));
    store.overlay(merge_written(1, 0), AFTER_WRITE);
    assert_eq!(shown(&store, &open), Vec::<u64>::new());

    clock.advance(Duration::from_secs(120));
    assert_eq!(shown(&store, &open), Vec::<u64>::new(), "still applied at its expiry");
    let version = store.version(&open);
    store.merge_answer(&unit_key("search"), at(120), full(vec![row(1)]));
    let state = store.row(&pr(1)).map(|row| row.state);
    assert_eq!(state, Some(PullRequestState::Open), "the page's header, no list read first");
    let found = store.search("#1", 1);
    assert_eq!(found[0].1.state, PullRequestState::Open, "the title bar's search");
    assert_eq!(shown(&store, &open), [1], "expired: the host's copy is open");
    assert_ne!(store.version(&open), version);

    store.overlay(merge_written(1, 120), AFTER_WRITE);
    store.retire_overlays();
    assert_eq!(shown(&store, &open), [1], "a reload by hand retires it at once");
}

/// Azure DevOps rows carry no update time: the copy asked for later wins, whichever lands last.
#[test]
fn rows_without_an_update_time_follow_the_later_ask() {
    let (store, clock) = store();
    // Every ask lies in the past (see `an_older_observation_never_replaces_a_newer_one`).
    clock.advance(Duration::from_secs(30));
    planned(&store, &key(StateFilter::Open), &["overview", "repository"]);
    let titled = |title: &str, number| PullRequestSummary { title: title.into(), ..row(number) };
    store.merge_answer(
        &unit_key("repository"),
        at(10),
        full(vec![titled("old", 1), titled("old", 2)]),
    );
    store.merge_answer(&unit_key("overview"), at(20), full(vec![titled("by the overview", 1)]));

    let answer = vec![titled("old", 1), titled("renamed on the host", 2)];
    store.merge_answer(&unit_key("repository"), at(15), full(answer));
    assert_eq!(store.row(&pr(1)).unwrap().title, "by the overview", "asked later");
    assert_eq!(store.row(&pr(2)).unwrap().title, "renamed on the host");
}

// The row status beside the row (`rows/status.rs`, `rows/columns.rs`): what a list shows of it and
// of the listing.

/// A status that passed its one check, with `reviewers` where it names them.
fn passed(reviewers: Option<Vec<Reviewer>>) -> RowStatus {
    let checks = vec![Check::new("build", CheckState::Passed)];
    RowStatus { checks, reviewers, ..RowStatus::default() }
}

/// A status that failed its one check, without reviewers.
fn failed() -> RowStatus {
    RowStatus { checks: vec![Check::new("build", CheckState::Failed)], ..RowStatus::default() }
}

/// `status` asked at `asked` seconds under the row's `head` and the listed `rollup`.
fn part(
    status: RowStatus,
    asked: u64,
    head: Option<&str>,
    rollup: Option<CheckState>,
) -> StatusPart {
    let under = Under { head: head.map(str::to_owned), rollup, via: REQUESTED };
    StatusPart { status: Some(status), asked: at(asked), under }
}

/// The status the store holds for pull request `number`.
fn held(store: &ListStore, number: u64) -> Option<HeldStatus> {
    store.statuses(&[pr(number)]).1.remove(0)
}

/// What the row of pull request `number` shows: its checks column in words, its reviewers with
/// their votes, and whether the listing overrules the status.
fn shown_columns(store: &ListStore, number: u64) -> (String, Vec<String>, bool) {
    let row = store.row(&pr(number)).expect("a held row");
    let held = held(store, number);
    let columns = columns(&row, held.as_ref());
    let checks = match columns.checks {
        Checks::Listed(rollup) => format!("listed {rollup:?}"),
        Checks::Unreported => "unreported".to_owned(),
        Checks::Known(status) => format!("known {:?}", status.verdict()),
    };
    let vote = |reviewer: &Reviewer| format!("{}:{:?}", reviewer.identity.id, reviewer.vote);
    (checks, columns.reviewers.iter().map(vote).collect(), columns.is_overruled)
}

fn ann(vote: ReviewVote) -> Reviewer {
    let identity = UserIdentity {
        id: "ann".into(),
        display_name: "Ann".into(),
        login: None,
        avatar_url: None,
    };
    Reviewer { identity, vote, is_required: false, is_group: false }
}

/// `row` with the listing's combined checks `checks`.
fn rolled(row: PullRequestSummary, checks: RunStatus) -> PullRequestSummary {
    PullRequestSummary { checks: Some(checks), ..row }
}

/// A store at 100 s, past every ask of the tests below, with a unit `search` that reports
/// everything, `rest` that reports nothing and `slim` that reports no reviewers.
fn status_store() -> ListStore {
    let (store, clock) = store();
    clock.advance(Duration::from_secs(100));
    let units = [("search", FULL), ("rest", Reports::NOTHING), ("slim", SLIM)];
    planned_reporting(&store, &key(StateFilter::Open), &units);
    store
}

/// Lists `rows` through the unit `unit`, asked at `asked` seconds.
fn list(store: &ListStore, unit: &str, asked: u64, rows: Vec<PullRequestSummary>) {
    store.merge_answer(&unit_key(unit), at(asked), full(rows));
}

#[test]
fn a_row_status_newer_than_a_listing_wins() {
    let store = status_store();
    list(&store, "search", 0, vec![rolled(row(1), RunStatus::Failed)]);
    store.learn_status(vec![(pr(1), part(passed(None), 10, None, None))]);
    let (checks, _, is_overruled) = shown_columns(&store, 1);
    assert_eq!(checks, "known Some(Passed)", "the listing was sent before the status");
    assert!(!is_overruled);
}

/// A listing sent after the status's request wins where its rollup differs from the verdict and
/// from the rollup the request went out under, and where its votes differ; a newer status wins
/// again.
#[test]
fn a_listing_newer_than_a_row_status_wins() {
    let store = status_store();
    let listed = PullRequestSummary { reviewers: vec![ann(ReviewVote::None)], ..row(1) };
    list(&store, "search", 0, vec![rolled(listed.clone(), RunStatus::Failed)]);
    let answered = RowStatus { reviewers: Some(vec![ann(ReviewVote::None)]), ..failed() };
    let failed_rollup = Some(CheckState::Failed);
    store.learn_status(vec![(pr(1), part(answered.clone(), 10, None, failed_rollup))]);
    assert_eq!(shown_columns(&store, 1).0, "known Some(Failed)");

    // Later, and other reviewers than the status's, but none with a vote: the same rollup leaves
    // the checks to the status, and a listing without votes leaves the reviewers to it.
    let unvoted = vec![ann(ReviewVote::None), reviewer("bo", ReviewVote::None)];
    let requested = PullRequestSummary { reviewers: unvoted, ..listed.clone() };
    list(&store, "search", 15, vec![rolled(requested, RunStatus::Failed)]);
    let shown = shown_columns(&store, 1);
    let kept = ("known Some(Failed)".to_owned(), vec!["ann:None".to_owned()], false);
    assert_eq!(shown, kept, "a listing without votes keeps the status's reviewers");

    let approved = PullRequestSummary { reviewers: vec![ann(ReviewVote::Approved)], ..listed };
    list(&store, "search", 20, vec![rolled(approved.clone(), RunStatus::Succeeded)]);
    let (checks, votes, is_overruled) = shown_columns(&store, 1);
    assert_eq!(checks, "listed Some(Passed)");
    assert_eq!(votes, ["ann:Approved"], "the newer listing's votes");
    assert!(is_overruled);

    list(&store, "search", 30, vec![rolled(approved.clone(), RunStatus::Failed)]);
    let (checks, ..) = shown_columns(&store, 1);
    assert_eq!(checks, "known Some(Failed)", "the rollup the request went out under");
    list(&store, "search", 40, vec![approved]);
    assert_eq!(shown_columns(&store, 1).0, "known Some(Failed)", "no rollup");

    store.learn_status(vec![(pr(1), part(answered, 50, None, None))]);
    let (checks, votes, is_overruled) = shown_columns(&store, 1);
    assert_eq!(checks, "known Some(Failed)", "a newer status lifts the overrule");
    assert_eq!(votes, ["ann:None"]);
    assert!(!is_overruled);
}

/// GitHub's rollup counts optional checks, the verdict only required ones: a failed optional check
/// shows in the rollup the request went out under and in every listing after it, and leaves the
/// status standing.
#[test]
fn a_rollup_that_did_not_change_since_the_request_leaves_the_answer() {
    let store = status_store();
    list(&store, "search", 0, vec![rolled(row(1), RunStatus::Failed)]);
    let failed_rollup = Some(CheckState::Failed);
    store.learn_status(vec![(pr(1), part(passed(None), 10, None, failed_rollup))]);
    list(&store, "search", 20, vec![rolled(row(1), RunStatus::Failed)]);
    assert_eq!(shown_columns(&store, 1).0, "known Some(Passed)");
    list(&store, "search", 30, vec![rolled(row(1), RunStatus::Running)]);
    let (checks, ..) = shown_columns(&store, 1);
    assert_eq!(checks, "listed Some(Pending)", "a rollup that changed since wins");
}

/// A unit that does not report the checks keeps the held rollup: it is no newer word on them.
#[test]
fn a_listing_that_reports_no_checks_is_no_newer_listing() {
    let store = status_store();
    list(&store, "search", 0, vec![rolled(row(1), RunStatus::Failed)]);
    store.learn_status(vec![(pr(1), part(passed(None), 10, None, None))]);
    list(&store, "rest", 20, vec![row(1)]);
    let rollup = store.row(&pr(1)).and_then(|row| row.checks);
    assert_eq!(rollup, Some(RunStatus::Failed), "kept");
    assert_eq!(shown_columns(&store, 1).0, "known Some(Passed)");
}

/// A unit that does not report the reviewers keeps the held votes: a vote the status dropped does
/// not come back over it.
#[test]
fn kept_votes_do_not_overrule_a_newer_status() {
    let store = status_store();
    let voted = PullRequestSummary { reviewers: vec![ann(ReviewVote::Approved)], ..row(1) };
    list(&store, "search", 0, vec![voted]);
    store.learn_status(vec![(pr(1), part(passed(Some(Vec::new())), 10, None, None))]);
    list(&store, "slim", 20, vec![row(1)]);
    let (_, votes, is_overruled) = shown_columns(&store, 1);
    assert_eq!(votes, Vec::<String>::new(), "the status's word on the votes");
    assert!(!is_overruled);
}

/// A copy the merge guard refuses moves no listing time.
#[test]
fn a_refused_listing_is_no_newer_listing() {
    let store = status_store();
    list(&store, "search", 0, vec![rolled(updated(row(1), 10), RunStatus::Failed)]);
    store.learn_status(vec![(pr(1), part(passed(None), 10, None, None))]);
    list(&store, "search", 20, vec![rolled(updated(row(1), 5), RunStatus::Running)]);
    let (checks, ..) = shown_columns(&store, 1);
    assert_eq!(checks, "known Some(Passed)", "the lagging copy was refused");
}

/// A detail keeps the listings' checks and reviewers: it is no newer listing of them.
#[test]
fn a_detail_is_no_newer_listing() {
    let store = status_store();
    list(&store, "search", 0, vec![rolled(row(1), RunStatus::Failed)]);
    store.learn_status(vec![(pr(1), part(passed(None), 10, None, None))]);
    store.learn_row(&pr(1), row(1), DetailBy::Page, at(20));
    assert_eq!(shown_columns(&store, 1).0, "known Some(Passed)");
}

/// A status that names its reviewers shows them, none included; one that names none shows the
/// listing's.
#[test]
fn a_status_with_an_empty_reviewer_list_shows_no_reviewers() {
    let store = status_store();
    let asked = PullRequestSummary { reviewers: vec![ann(ReviewVote::None)], ..row(1) };
    let second = PullRequestSummary { number: 2, ..asked.clone() };
    list(&store, "search", 0, vec![asked, second]);
    store.learn_status(vec![
        (pr(1), part(passed(Some(Vec::new())), 10, None, None)),
        (pr(2), part(passed(None), 10, None, None)),
    ]);
    assert_eq!(shown_columns(&store, 1).1, Vec::<String>::new(), "the status's empty list");
    assert_eq!(shown_columns(&store, 2).1, ["ann:None"], "the listing's");
}

/// The host answered and left the pull request out: the row says so, with the listing's
/// reviewers.
#[test]
fn a_status_the_host_left_out_says_unreported() {
    let store = status_store();
    let listed = PullRequestSummary { reviewers: vec![ann(ReviewVote::Approved)], ..row(1) };
    list(&store, "search", 0, vec![rolled(listed, RunStatus::Failed)]);
    let under = Under { head: None, rollup: None, via: REQUESTED };
    store.learn_status(vec![(pr(1), StatusPart { status: None, asked: at(10), under })]);
    let (checks, votes, _) = shown_columns(&store, 1);
    assert_eq!(checks, "unreported");
    assert_eq!(votes, ["ann:Approved"], "the listing's reviewers");
}

/// An answer asked earlier never replaces one asked later; with the clock set back before the
/// held ask, the incoming one wins, as a listing's does.
#[test]
fn an_older_status_never_replaces_a_newer_one() {
    let (store, clock) = store();
    clock.advance(Duration::from_secs(100));
    planned_reporting(&store, &key(StateFilter::Open), &[("search", FULL)]);
    list(&store, "search", 0, vec![row(1)]);
    store.learn_status(vec![(pr(1), part(passed(None), 20, None, None))]);
    store.learn_status(vec![(pr(1), part(failed(), 10, None, None))]);
    assert_eq!(shown_columns(&store, 1).0, "known Some(Passed)", "the later ask stays");

    clock.jump_wall(-95_000);
    store.learn_status(vec![(pr(1), part(failed(), 6, None, None))]);
    let (checks, ..) = shown_columns(&store, 1);
    assert_eq!(checks, "known Some(Failed)", "the held ask lies after now");
}

/// A status of another head than its row's is not kept, and a takeover that names another head
/// drops the held one; a row that names no head keeps it.
#[test]
fn a_status_for_another_head_is_dropped() {
    let store = status_store();
    let headed = |head: &str| PullRequestSummary { head_sha: Some(head.into()), ..row(1) };
    list(&store, "search", 0, vec![headed("a"), row(2)]);
    store.learn_status(vec![
        (pr(1), part(passed(None), 10, Some("b"), None)),
        (pr(2), part(passed(None), 10, Some("x"), None)),
    ]);
    assert_eq!(held(&store, 1), None, "asked under another head");
    assert!(held(&store, 2).is_some(), "the row names no head");

    store.learn_status(vec![(pr(1), part(passed(None), 20, Some("a"), None))]);
    assert!(held(&store, 1).is_some());
    list(&store, "search", 30, vec![headed("a"), row(2)]);
    assert!(held(&store, 1).is_some(), "the same head");
    list(&store, "search", 40, vec![headed("c"), row(2)]);
    assert_eq!(held(&store, 1), None, "a push");
    assert!(held(&store, 2).is_some(), "the other row keeps its own");
}

/// "Add me as reviewer" for Ann, as `writes.rs` lays it, written at `written` seconds.
fn add_ann(written: u64) -> Overlay {
    Overlay {
        row: pr(1),
        apply: Arc::new(|row: &mut PullRequestSummary| {
            let is_new = row.reviewers.iter().all(|reviewer| reviewer.identity.id != "ann");
            if is_new {
                row.reviewers.push(ann(ReviewVote::None));
            }
            is_new
        }),
        part: WrittenPart::Reviewers,
        written: at(written),
        expires: at(written + 120),
    }
}

#[test]
fn a_write_shows_on_a_status_learned_before_it() {
    let store = status_store();
    list(&store, "search", 0, vec![row(1)]);
    store.learn_status(vec![(pr(1), part(passed(Some(Vec::new())), 10, None, None))]);
    store.overlay(add_ann(20), AFTER_WRITE);
    assert_eq!(shown_columns(&store, 1).1, ["ann:None"]);
    store.retire_overlays();
    assert_eq!(shown_columns(&store, 1).1, Vec::<String>::new(), "a reload by hand");
}

#[test]
fn a_write_shows_on_a_status_learned_after_it() {
    let store = status_store();
    list(&store, "search", 0, vec![row(1)]);
    store.overlay(add_ann(5), AFTER_WRITE);
    store.learn_status(vec![(pr(1), part(passed(Some(Vec::new())), 10, None, None))]);
    assert_eq!(shown_columns(&store, 1).1, ["ann:None"]);
}

// What ends a write past its expiry (`rows/overlays.rs`, rules 1 to 3).

/// Ann's vote on pull request `number`, written at `written` seconds, as `writes.rs` lays it.
fn vote_on(number: u64, written: u64) -> Overlay {
    Overlay {
        row: pr(number),
        apply: Arc::new(|row: &mut PullRequestSummary| {
            let is_new = row.reviewers.iter().all(|reviewer| reviewer.vote != ReviewVote::Approved);
            if is_new {
                row.reviewers.retain(|reviewer| reviewer.identity.id != "ann");
                row.reviewers.push(ann(ReviewVote::Approved));
            }
            is_new
        }),
        part: WrittenPart::Vote,
        written: at(written),
        expires: at(written + 120),
    }
}

/// A store at 300 s, past every ask of the tests below, with a unit `search` that reports
/// everything, `rest` that reports nothing and `requests` that names the pending requests only.
fn overlay_store() -> ListStore {
    let (store, clock) = store();
    clock.advance(Duration::from_secs(300));
    let units = [("search", FULL), ("rest", Reports::NOTHING), ("requests", REST)];
    planned_reporting(&store, &key(StateFilter::Open), &units);
    store
}

/// The reviewers the row of pull request `number` shows, with their votes.
fn votes(store: &ListStore, number: u64) -> Vec<String> {
    let row = store.row(&pr(number)).expect("a held row");
    let vote = |reviewer: &Reviewer| format!("{}:{:?}", reviewer.identity.id, reviewer.vote);
    row.reviewers.iter().map(vote).collect()
}

fn state(store: &ListStore, number: u64) -> PullRequestState {
    store.row(&pr(number)).expect("a held row").state
}

/// Regression (prl-row-status round b, correction c): a write's overlay ended with any answer asked
/// after its expiry, also one that cannot show it, so the row fell back to the old vote until a
/// later answer. A vote ends only by a listing that reports votes.
#[test]
fn a_vote_outlasts_a_listing_that_reports_no_votes() {
    let store = overlay_store();
    search_bringing(&store, 0, vec![row(1)]);
    store.overlay(vote_on(1, 10), AFTER_WRITE);
    assert_eq!(votes(&store, 1), ["ann:Approved"]);

    list(&store, "rest", 140, vec![row(1)]);
    assert_eq!(votes(&store, 1), ["ann:Approved"], "a listing without reviewers cannot show it");
    list(&store, "requests", 150, vec![row(1)]);
    assert_eq!(votes(&store, 1), ["ann:Approved"], "the pending requests name no vote");
    search_bringing(&store, 160, vec![row(1)]);
    assert_eq!(votes(&store, 1), Vec::<String>::new(), "a listing with votes: the host's word");
}

/// `rows` through the full unit `search`, asked at `asked` seconds, each with the status that
/// names its reviewers (none), as GitHub's full search node brings it.
fn search_bringing(store: &ListStore, asked: u64, rows: Vec<PullRequestSummary>) {
    let brought = rows.iter().map(|row| (row.number, passed(Some(Vec::new())))).collect();
    list_bringing(store, "search", asked, rows, brought);
}

/// Regression (review of prl-row-status round b, blocking finding): rule 1 read the status the row
/// held before the answer, asked before the expiry, while the full search answer brought one asked
/// after it, so the first full answer after the expiry ended no vote.
#[test]
fn a_full_answer_that_brings_the_reviewers_ends_a_vote() {
    let store = overlay_store();
    search_bringing(&store, 0, vec![row(1)]);
    store.overlay(vote_on(1, 10), AFTER_WRITE);

    search_bringing(&store, 160, vec![row(1)]);
    assert_eq!(votes(&store, 1), Vec::<String>::new(), "the answer's own status names the votes");
}

/// A copy the merge guard refuses shows nothing new and ends no write: neither one asked before
/// the held copy at its update time, nor one behind the held copy's update time.
#[test]
fn a_refused_copy_ends_no_overlay() {
    let store = overlay_store();
    search_bringing(&store, 0, vec![row(1), updated(row(2), 5)]);
    store.overlay(vote_on(1, 10), AFTER_WRITE);
    store.overlay(vote_on(2, 10), AFTER_WRITE);
    // Taken over by a listing that cannot show a vote, after the expiry.
    list(&store, "rest", 150, vec![row(1), updated(row(2), 8)]);

    // Without statuses: one the refused copy brought would end the vote by rule 2.
    list(&store, "search", 145, vec![row(1), updated(row(2), 7)]);
    assert_eq!(votes(&store, 1), ["ann:Approved"], "asked before the held copy");
    assert_eq!(votes(&store, 2), ["ann:Approved"], "behind the held copy's update time");

    search_bringing(&store, 160, vec![row(1), updated(row(2), 8)]);
    assert_eq!(votes(&store, 1), Vec::<String>::new());
    assert_eq!(votes(&store, 2), Vec::<String>::new());
}

/// A search index that still answers the state before a merge takes the record over by its ask
/// order at the same update time: it does not end the merge. A copy with a later update time does.
#[test]
fn a_copy_at_the_update_time_before_the_write_ends_no_overlay() {
    let store = overlay_store();
    list(&store, "search", 0, vec![updated(row(1), 5)]);
    store.overlay(merge_written(1, 10), AFTER_WRITE);

    list(&store, "search", 140, vec![updated(row(1), 5)]);
    assert_eq!(state(&store, 1), PullRequestState::Merged, "the index lags at the old time");
    list(&store, "search", 150, vec![merged(updated(row(1), 6))]);
    list(&store, "rest", 170, vec![updated(row(1), 6)]);
    assert_eq!(state(&store, 1), PullRequestState::Open, "ended at 150: the host's word");
}

/// The approvals column reads a status that names reviewers (`columns`, rule 4): a listing must
/// not end a reviewer write over a status asked before the expiry, or the write would vanish from
/// the column until a new status came.
#[test]
fn a_listing_ends_no_reviewers_overlay_over_a_status_asked_before_it() {
    let store = overlay_store();
    list(&store, "search", 0, vec![row(1)]);
    store.learn_status(vec![(pr(1), part(passed(Some(Vec::new())), 20, None, None))]);
    store.overlay(add_ann(30), AFTER_WRITE);

    list(&store, "search", 160, vec![row(1)]);
    assert_eq!(shown_columns(&store, 1).1, ["ann:None"], "the status's reviewers keep the write");
}

/// A requested status that names reviewers, asked at or after the expiry, ends the vote and
/// reviewer writes of its row, and lists see the row change; one asked before does not, and a
/// state write stays for a listing.
#[test]
fn a_status_that_names_the_reviewers_ends_a_votes_overlay() {
    let store = overlay_store();
    list(&store, "search", 0, vec![row(1)]);
    store.overlay(vote_on(1, 10), AFTER_WRITE);
    store.overlay(merge_written(1, 10), AFTER_WRITE);

    store.learn_status(vec![(pr(1), part(passed(Some(Vec::new())), 100, None, None))]);
    assert_eq!(votes(&store, 1), ["ann:Approved"], "asked before the expiry");
    let before = store.changes();
    store.learn_status(vec![(pr(1), part(passed(Some(Vec::new())), 140, None, None))]);
    assert_eq!(votes(&store, 1), Vec::<String>::new(), "the status's word on the votes");
    assert_eq!(state(&store, 1), PullRequestState::Merged, "a status shows no state");
    assert_ne!(store.changes(), before, "the row lists show changed");
}

/// Regression (review of prl-row-status round b2, entry 1): a full copy asked after the expiry,
/// refused by its ask order because a slim copy asked later landed first, stored the status it
/// brought, which names the votes, and returned before any end path: the vote stayed on the row and
/// on that status, and no status request followed, since the held status was asked after the
/// expiry.
#[test]
fn a_full_copy_refused_by_ask_order_ends_the_vote_its_status_shows() {
    let store = overlay_store();
    search_bringing(&store, 0, vec![row(1)]);
    store.overlay(vote_on(1, 10), AFTER_WRITE);
    list(&store, "rest", 150, vec![row(1)]);
    assert_eq!(votes(&store, 1), ["ann:Approved"], "a listing without reviewers cannot show it");

    search_bringing(&store, 145, vec![row(1)]);
    let observed = store.observation(&pr(1)).map(|seen| seen.asked);
    assert_eq!(observed, Some(at(150)), "the slim copy stays: the full one was asked earlier");
    assert_eq!(votes(&store, 1), Vec::<String>::new(), "its status shows the host's votes");
    let held = held(&store, 1).expect("the brought status");
    assert_eq!(held.part.asked, at(145));
    assert_eq!(held.awaits, None, "no write waits for a status any more");
}

/// Review of prl-row-status round b fix 2: a full copy refused by its ask order at the update time
/// the vote was laid over comes from an index node that still lags, and its status names the old
/// reviewers. It ends the vote no more than the same copy taking the record over would (rule 1),
/// whichever copy landed first.
#[test]
fn a_refused_full_copy_at_the_update_time_before_the_write_ends_no_vote() {
    let store = overlay_store();
    search_bringing(&store, 0, vec![updated(row(1), 5)]);
    store.overlay(vote_on(1, 10), AFTER_WRITE);
    list(&store, "rest", 150, vec![updated(row(1), 5)]);

    search_bringing(&store, 145, vec![updated(row(1), 5)]);
    assert_eq!(votes(&store, 1), ["ann:Approved"], "the index lags at the old time");
    search_bringing(&store, 146, vec![updated(row(1), 6)]);
    assert_eq!(votes(&store, 1), Vec::<String>::new(), "a later copy: the host's word");
}

/// The status asked at `asked` seconds that names Ann's approval, as the host shows the vote.
fn approved_by_ann(asked: u64) -> StatusPart {
    part(passed(Some(vec![ann(ReviewVote::Approved)])), asked, None, None)
}

/// Regression (closing review of prl-row-status round b, entries 3 and 4): a requested status
/// asked after the expiry, refused by its ask order because a lagging full copy at the update time
/// the vote was laid over brought a status asked later still, ended the vote under that status: the
/// approvals column fell back to the lagging node's reviewers. A requested status ends a write
/// over a listed one only once the row's copy passed that update time (`overlays.rs`, rule 2).
#[test]
fn a_requested_status_under_a_lagging_listed_one_keeps_the_vote() {
    let store = overlay_store();
    search_bringing(&store, 0, vec![updated(row(1), 5)]);
    store.overlay(vote_on(1, 10), AFTER_WRITE);
    search_bringing(&store, 145, vec![updated(row(1), 5)]);
    assert_eq!(votes(&store, 1), ["ann:Approved"], "the copy is no later than the write's");

    store.learn_status(vec![(pr(1), approved_by_ann(140))]);
    let held = held(&store, 1).expect("the listed status");
    assert_eq!(held.part.asked, at(145), "the later ask stays");
    assert_eq!(votes(&store, 1), ["ann:Approved"], "the lagging copy passed no update time");
    assert_eq!(shown_columns(&store, 1).1, ["ann:Approved"], "the column shows the write");
    assert!(held.awaits.is_some_and(|awaits| awaits <= held.part.asked), "asked after it");
}

/// The twin of the test above in the other landing order: the requested status lands first, over
/// the listed status of the copy the vote was laid over, then the lagging full copy. Neither ends
/// the vote.
#[test]
fn a_requested_status_before_a_lagging_listed_one_keeps_the_vote() {
    let store = overlay_store();
    search_bringing(&store, 0, vec![updated(row(1), 5)]);
    store.overlay(vote_on(1, 10), AFTER_WRITE);

    store.learn_status(vec![(pr(1), approved_by_ann(140))]);
    assert_eq!(held(&store, 1).map(|held| held.part.asked), Some(at(140)), "stored");
    assert_eq!(votes(&store, 1), ["ann:Approved"], "the row's copy passed no update time");
    search_bringing(&store, 145, vec![updated(row(1), 5)]);
    assert_eq!(held(&store, 1).map(|held| held.part.asked), Some(at(145)), "asked later");
    assert_eq!(votes(&store, 1), ["ann:Approved"], "the index lags at the old time");
    assert_eq!(shown_columns(&store, 1).1, ["ann:Approved"], "the column shows the write");
}

/// A row a listing that reports no votes moved past the update time the vote was laid over: a
/// requested status over the listed one of the old copy ends the vote.
#[test]
fn a_requested_status_ends_the_vote_once_the_row_passed_its_update_time() {
    let store = overlay_store();
    search_bringing(&store, 0, vec![updated(row(1), 5)]);
    store.overlay(vote_on(1, 10), AFTER_WRITE);
    list(&store, "rest", 150, vec![updated(row(1), 6)]);
    assert_eq!(votes(&store, 1), ["ann:Approved"], "a listing without reviewers cannot show it");

    store.learn_status(vec![(pr(1), part(passed(Some(Vec::new())), 140, None, None))]);
    assert_eq!(votes(&store, 1), Vec::<String>::new(), "past the write's update time");
}

/// Where the held status was requested (no listing brings one: GitLab, Azure DevOps, REST and slim
/// rows), a requested status asked after the expiry ends the vote as it comes, also at the update
/// time the write was laid over.
#[test]
fn a_requested_status_over_a_requested_one_ends_the_vote() {
    let store = overlay_store();
    list(&store, "search", 0, vec![updated(row(1), 5)]);
    store.overlay(vote_on(1, 10), AFTER_WRITE);
    store.learn_status(vec![(pr(1), part(passed(Some(Vec::new())), 20, None, None))]);
    assert_eq!(votes(&store, 1), ["ann:Approved"], "asked before the expiry");

    store.learn_status(vec![(pr(1), part(passed(Some(Vec::new())), 140, None, None))]);
    assert_eq!(votes(&store, 1), Vec::<String>::new(), "asked after the expiry: the host's word");
}

/// Regression (review of prl-row-status round b2, entry 3): rule 1 compares a taking copy's update
/// time with the held copy's only where the held copy was asked before the write; nothing pinned
/// that clause. A copy asked after the write may show it already, so its time proves nothing: a
/// later copy at the same update time still ends the write.
#[test]
fn a_copy_asked_after_the_write_is_no_state_before_it() {
    let store = overlay_store();
    list(&store, "search", 20, vec![merged(updated(row(1), 6))]);
    store.overlay(merge_written(1, 10), AFTER_WRITE);

    list(&store, "search", 140, vec![updated(row(1), 6)]);
    assert_eq!(state(&store, 1), PullRequestState::Open, "the host's word after the expiry");
}

/// Regression (review of prl-row-status round b2, entry 11): a listing that cannot show a vote
/// ended it on a row without a status that names reviewers; the test of rule 1 had one, whose ask
/// before the expiry kept the vote by another clause.
#[test]
fn a_vote_outlasts_a_listing_without_votes_on_a_row_without_a_reviewers_status() {
    let store = overlay_store();
    list(&store, "search", 0, vec![row(1)]);
    store.overlay(vote_on(1, 10), AFTER_WRITE);

    list(&store, "rest", 140, vec![row(1)]);
    assert_eq!(votes(&store, 1), ["ann:Approved"], "a listing without reviewers cannot show it");
    list(&store, "requests", 150, vec![row(1)]);
    assert_eq!(votes(&store, 1), ["ann:Approved"], "the pending requests name no vote");
}

/// Regression (review of prl-row-status round b2, entry 12): which listing ends which written part
/// (`rows/overlays.rs`, the table) had no test of its own: every row of the table, each in a store
/// of its own, by a copy asked after the expiry at a later update time.
#[test]
fn each_written_part_ends_by_the_answers_that_carry_it() {
    type Written = fn(u64, u64) -> Overlay;
    let ended = |part: WrittenPart, store: &ListStore| match part {
        WrittenPart::Row => state(store, 1) == PullRequestState::Open,
        WrittenPart::Vote | WrittenPart::Reviewers => votes(store, 1).is_empty(),
    };
    let add_ann_to = |_: u64, written: u64| add_ann(written);
    let writes: [(WrittenPart, Written); 3] = [
        (WrittenPart::Row, merge_written),
        (WrittenPart::Vote, vote_on),
        (WrittenPart::Reviewers, add_ann_to),
    ];
    let units = [
        ("full", FULL),
        ("votes", VOTES),
        ("requests", REST),
        ("asked", ASKED),
        ("slim", SLIM),
        ("nothing", Reports::NOTHING),
    ];
    // part, then per unit as above: whether its copy ends the write.
    let table = [
        (WrittenPart::Row, [true, true, true, true, true, true]),
        (WrittenPart::Vote, [true, true, false, false, false, false]),
        (WrittenPart::Reviewers, [true, true, true, true, false, false]),
    ];
    for ((part, write), (_, ends)) in writes.into_iter().zip(table) {
        for ((unit, _), is_ended) in units.iter().zip(ends) {
            let (store, clock) = store();
            clock.advance(Duration::from_secs(300));
            planned_reporting(&store, &key(StateFilter::Open), &units);
            list(&store, unit, 0, vec![updated(row(1), 5)]);
            store.overlay(write(1, 10), AFTER_WRITE);
            assert!(!ended(part, &store), "{part:?} by {unit}: laid");

            list(&store, unit, 140, vec![updated(row(1), 6)]);
            assert_eq!(ended(part, &store), is_ended, "{part:?} by {unit}");
        }
    }
}

/// Regression (review of prl-row-status round b2, entries 2 and 13): the time a row's status is
/// asked again for a write (`HeldStatus::awaits`) had no test that pins it: the earliest expiry of
/// the row's vote and reviewer writes; a state write waits for a listing, not for a status.
#[test]
fn a_reviewer_write_awaits_its_earliest_expiry_and_a_state_write_none() {
    let store = overlay_store();
    list(&store, "search", 0, vec![row(1)]);
    store.learn_status(vec![(pr(1), part(passed(Some(Vec::new())), 5, None, None))]);
    store.overlay(merge_written(1, 8), AFTER_WRITE);
    assert_eq!(held(&store, 1).and_then(|held| held.awaits), None, "a state write");

    store.overlay(vote_on(1, 20), AFTER_WRITE);
    store.overlay(add_ann(15), AFTER_WRITE);
    assert_eq!(held(&store, 1).and_then(|held| held.awaits), Some(at(135)), "the earliest");

    store.learn_status(vec![(pr(1), part(passed(Some(Vec::new())), 170, None, None))]);
    assert_eq!(held(&store, 1).and_then(|held| held.awaits), None, "the status ended both");
}

/// Regression (review of prl-row-status round b2, entry 7): a full answer asked before a status
/// request of another card landed after the requested status, which it confirms: without `landed`
/// the next frame's listing time made the request's card ask once more.
#[test]
fn a_listed_status_asked_before_a_requested_one_confirms_it() {
    let (store, clock) = bringing_store();
    list(&store, "rest", 0, vec![row(1)]);
    store.learn_status(vec![(pr(1), part(passed(None), 20, None, None))]);
    assert_eq!(held(&store, 1).and_then(|held| held.landed), None, "requested");

    clock.advance(Duration::from_secs(50));
    list_bringing(&store, "involved", 10, vec![row(1)], vec![(1, failed())]);
    let held = held(&store, 1).expect("the requested status");
    assert_eq!(held.part.asked, at(20), "the later ask stays");
    assert_eq!(held.landed, Some(at(150)), "the earlier listing confirms it");
}

/// Regression (closing review of prl-row-status round b, entry 1): the twin of the test above in
/// the other landing order. The full answer, asked before the request, landed while it flew; the
/// requested status replaced its status with `landed` gone, and the full unit's card asked again.
/// A listing that landed before the request left confirms nothing of it.
#[test]
fn a_listed_status_that_landed_while_a_request_flew_confirms_it() {
    let (store, clock) = bringing_store();
    list(&store, "rest", 0, vec![row(1), row(2)]);
    list_bringing(&store, "review", 5, vec![row(2)], vec![(2, failed())]);
    clock.advance(Duration::from_secs(50));
    list_bringing(&store, "involved", 10, vec![row(1)], vec![(1, failed())]);
    assert_eq!(held(&store, 1).and_then(|held| held.landed), Some(at(150)), "listed");

    let requested = |number| (pr(number), part(passed(None), 120, None, None));
    store.learn_status(vec![requested(1), requested(2)]);
    let held_of = |number| held(&store, number).expect("the requested status");
    assert_eq!(held_of(1).part.asked, at(120), "the later ask replaces it");
    assert_eq!(held_of(1).landed, Some(at(150)), "the listing landed while the request flew");
    assert_eq!(held_of(2).landed, None, "landed at 100, before the request left");
}

/// Regression (review of prl-row-status round b2, entry 15): a full answer that no longer lists a
/// row confirms nothing of the status it brought before: the row's card asks for it once its
/// listing answered after that.
#[test]
fn a_full_answer_without_a_row_leaves_its_listed_status_landed() {
    let (store, clock) = bringing_store();
    list(&store, "rest", 0, vec![row(1)]);
    list_bringing(&store, "involved", 10, vec![row(1)], vec![(1, passed(None))]);
    assert_eq!(held(&store, 1).and_then(|held| held.landed), Some(at(100)));

    clock.advance(Duration::from_secs(50));
    list_bringing(&store, "involved", 20, Vec::new(), Vec::new());
    assert_eq!(held(&store, 1).and_then(|held| held.landed), Some(at(100)), "nothing confirmed");
}

// A status a listing brought with its row (`rows/status.rs`, `Rows::learn_listed`).

/// Lists `rows` through `unit`, asked at `asked` seconds, with the statuses `brought` of their
/// numbers.
fn list_bringing(
    store: &ListStore,
    unit: &str,
    asked: u64,
    rows: Vec<PullRequestSummary>,
    brought: Vec<(u64, RowStatus)>,
) {
    let statuses = brought
        .into_iter()
        .map(|(number, status)| ListedStatus { repository_key: "acme/app".into(), number, status })
        .collect();
    store.merge_answer(&unit_key(unit), at(asked), UnitRows { statuses, ..full(rows) });
}

/// A store at 100 s whose open list has two full search units, `involved` and `review`, and a REST
/// listing `rest`.
fn bringing_store() -> (ListStore, ManualClock) {
    let (store, clock) = store();
    clock.advance(Duration::from_secs(100));
    let units = [("involved", FULL), ("review", FULL), ("rest", REST)];
    planned_reporting(&store, &key(StateFilter::Open), &units);
    (store, clock)
}

/// Regression (prl-row-status round b, correction a): two full units are separate loads with
/// their own ask times. When the one asked later answers first, the other's status is refused by
/// its ask order, and the held one is confirmed: without it a page of the second unit's card would
/// ask at every relist.
#[test]
fn a_listed_status_refused_by_its_ask_order_confirms_the_held_one() {
    let (store, clock) = bringing_store();
    list_bringing(&store, "involved", 20, vec![row(1)], vec![(1, passed(None))]);
    clock.advance(Duration::from_secs(50));
    list_bringing(&store, "review", 10, vec![row(1)], vec![(1, failed())]);

    let held = held(&store, 1).expect("the listed status");
    assert_eq!(held.part.asked, at(20), "the later ask stays");
    assert_eq!(held.part.status, Some(passed(None)));
    assert_eq!(held.landed, Some(at(150)), "the earlier ask's listing confirms it");
}

/// Regression (prl-row-status round b, correction a): the search cannot ask whether a check is
/// required, and the verdict counts required checks only, so the verdict flipped between the
/// listed and the fetched status. A listed status keeps the flags a request named.
#[test]
fn a_listed_status_keeps_the_required_flags_a_request_named() {
    let (store, _clock) = bringing_store();
    list_bringing(&store, "involved", 0, vec![row(1)], Vec::new());
    let fetched = RowStatus {
        checks: vec![
            Check { is_required: Some(true), ..Check::new("test", CheckState::Passed) },
            Check { is_required: Some(false), ..Check::new("lint", CheckState::Failed) },
        ],
        ..RowStatus::default()
    };
    store.learn_status(vec![(pr(1), part(fetched, 10, None, None))]);
    let listed = RowStatus {
        checks: vec![
            Check::new("lint", CheckState::Failed),
            Check::new("test", CheckState::Passed),
        ],
        ..RowStatus::default()
    };
    list_bringing(&store, "involved", 20, vec![row(1)], vec![(1, listed)]);

    let held = held(&store, 1).expect("the listed status");
    let status = held.part.status.as_ref().expect("an answer");
    let flags: Vec<(&str, Option<bool>)> =
        status.checks.iter().map(|check| (check.name.as_str(), check.is_required)).collect();
    assert_eq!(flags, [("test", Some(true)), ("lint", Some(false))], "required checks first");
    assert_eq!(status.verdict(), Some(CheckState::Passed), "the optional failure does not count");
}

/// Regression (review of prl-row-status round b, entry 9, blocking): a request named `lint`
/// optional, and the next full search listed it beside `build`, a name the request had not seen.
/// The carried flags left `build` unknown beside an optional `lint`, and the verdict counted only
/// `build`: passed, while `lint` failed and the rollup said failed.
#[test]
fn a_listed_check_the_request_did_not_name_does_not_hide_a_known_optional_failure() {
    let (store, _clock) = bringing_store();
    list_bringing(&store, "involved", 0, vec![row(1)], Vec::new());
    let fetched = RowStatus {
        checks: vec![Check { is_required: Some(false), ..Check::new("lint", CheckState::Failed) }],
        ..RowStatus::default()
    };
    store.learn_status(vec![(pr(1), part(fetched, 10, None, None))]);
    let listed = RowStatus {
        checks: vec![
            Check::new("lint", CheckState::Failed),
            Check::new("build", CheckState::Passed),
        ],
        ..RowStatus::default()
    };
    list_bringing(&store, "involved", 20, vec![row(1)], vec![(1, listed)]);

    let held = held(&store, 1).expect("the listed status");
    let status = held.part.status.as_ref().expect("an answer");
    assert_eq!(status.verdict(), Some(CheckState::Failed), "no check is known to be required");
}

/// Regression (prl-row-status round b, correction a): a listed status was asked under no head (a
/// search row names none). It leaves only with a copy that proves another commit: a detail that
/// names the new head at the update time the search listed keeps it; a REST row of another head at
/// a later update time drops it.
#[test]
fn a_listed_status_goes_only_with_a_copy_that_proves_another_commit() {
    let (store, _clock) = bringing_store();
    list_bringing(&store, "involved", 10, vec![updated(row(1), 1)], vec![(1, passed(None))]);

    store.learn_row(&pr(1), at_head("b", updated(row(1), 1)), DetailBy::Page, at(20));
    assert!(held(&store, 1).is_some(), "the detail names the head the search listed");
    let rest = at_head("c", updated(row(1), 2));
    store.merge_answer(&unit_key("rest"), at(30), full(vec![rest]));
    assert_eq!(held(&store, 1), None, "another commit at a later update time");
}

/// Regression (prl-row-status round b, correction a): the approvals column of a search row keeps
/// the reviewers its listed status names when a REST answer at a new update time names only the
/// pending requests (rule 4 of `columns`), as round a keeps a fetched status's.
#[test]
fn a_requests_listing_does_not_replace_the_reviewers_a_status_names() {
    let (store, _clock) = bringing_store();
    let approved = vec![ann(ReviewVote::Approved)];
    let search = naming(1, &approved);
    list_bringing(&store, "involved", 10, vec![search], vec![(1, passed(Some(approved)))]);

    let rest = reviewed(updated(row(1), 2), &[requested("cy")]);
    store.merge_answer(&unit_key("rest"), at(30), full(vec![rest]));
    let (_, reviewers, _) = shown_columns(&store, 1);
    assert_eq!(reviewers, ["ann:Approved"], "the status's reviewers");
}

/// Regression (prl-row-status round b, point 8): votes count as listed after a status only by a
/// live takeover that reports every vote and was sent after it; a saved copy adopted with an ask
/// after the status (a clock set back) is no such word.
#[test]
fn votes_count_as_listed_only_by_a_live_takeover_sent_after_the_status() {
    let mut rows = Rows::default();
    let now = at(1_000);
    rows.observe(&pr(1), Incoming::Listed(row(1), VOTES, None), at(10), 100, now);
    rows.learn_status(&pr(1), Arc::new(part(passed(None), 20, None, None)), 10, now);
    let since = |rows: &Rows| rows.status(&pr(1)).expect("held").has_votes_listed_since();
    assert!(!since(&rows), "the votes were listed before the status");

    let saved = super::Saved::decoded(row(1), None);
    rows.observe(&pr(1), Incoming::Saved(saved), at(30), 100, now);
    assert!(!since(&rows), "a saved copy is no live listing of the votes");
    rows.observe(&pr(1), Incoming::Listed(row(1), VOTES, None), at(40), 100, now);
    assert!(since(&rows), "a live listing of every vote sent after the status");
}
