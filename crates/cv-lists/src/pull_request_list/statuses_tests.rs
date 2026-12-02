//! Tests of the row statuses: when a row asks again, and what its indicators show meanwhile.

use cv_runtime::background::Task;
use review_core::http::Api;
use review_core::{Check, ProviderKind, RunStatus};

use super::super::queries::ConnectionResult;
use super::*;

fn row(kind: ProviderKind, has_token: bool) -> StatusRow {
    StatusRow {
        connection_id: "c".into(),
        kind,
        has_token,
        repository_key: "group/app".into(),
        number: 7,
        storage_key: "c|group/app|7".into(),
        listed_at: Some(at(10)),
        rollup: None,
        waits_for_listing: false,
        fingerprint: 1,
    }
}

/// `seconds` after the epoch.
fn at(seconds: i64) -> WallTime {
    WallTime::from_unix_millis(seconds * 1000)
}

/// [`RowStatuses::is_due`] with the wall clock past every time the tests list or ask at.
fn due(statuses: &RowStatuses, row: &StatusRow) -> bool {
    statuses.is_due(row, at(50))
}

fn status(state: CheckState) -> RowStatus {
    RowStatus { checks: vec![Check::new("build", state)], ..RowStatus::default() }
}

fn reviewer(id: &str, vote: ReviewVote) -> Reviewer {
    let identity = review_core::UserIdentity {
        id: id.into(),
        display_name: id.into(),
        login: None,
        avatar_url: None,
    };
    Reviewer { identity, vote, is_required: false, is_group: false }
}

/// A card of `kind` showing pull request 7, answered `seconds` after the epoch; `is_saved`: in an
/// earlier run.
fn card(kind: ProviderKind, seconds: i64, is_saved: bool) -> ConnectionResult {
    let rows = vec![cv_testkit::samples::summary("group/app", 7)];
    ConnectionResult::loaded_for_test("c", kind, rows).answered_at_for_test(at(seconds), is_saved)
}

/// The row of pull request 7 as `card` shows it.
fn row_of(card: &ConnectionResult) -> StatusRow {
    StatusRow::new(card, "c|group/app|7".into(), &cv_testkit::samples::summary("group/app", 7))
}

#[test]
fn a_settled_row_asks_again_only_when_the_listing_shows_it_changed() {
    let mut statuses = RowStatuses::default();
    let listed = row(ProviderKind::AzureDevOps, true);
    assert!(due(&statuses, &listed), "never asked");
    statuses.answered_for_test(&listed, status(CheckState::Passed));
    assert!(!due(&statuses, &listed));
    let relisted = StatusRow { listed_at: Some(at(30)), ..listed.clone() };
    assert!(!due(&statuses, &relisted), "listed again, unchanged and passed");
    let pushed = StatusRow { fingerprint: 2, ..relisted };
    assert!(due(&statuses, &pushed), "a push, an update, a vote or a new rollup");
    assert!(
        !due(&statuses, &StatusRow { listed_at: Some(at(10)), ..pushed }),
        "the listing has not answered since the request"
    );
    let no_checks = StatusRow { storage_key: "c|group/app|8".into(), number: 8, ..listed };
    statuses.answered_for_test(&no_checks, RowStatus::default());
    let relisted = StatusRow { listed_at: Some(at(30)), ..no_checks };
    assert!(!due(&statuses, &relisted), "no checks, no verdict to follow");
}

/// A vote may leave the listing as it was where it does not list them (GitLab, GitHub): their
/// rows ask again with every relist. Azure DevOps lists the votes, so a passed row does not.
#[test]
fn a_relist_renews_the_votes_the_listing_cannot_show() {
    for (kind, asks_again) in [
        (ProviderKind::GitLab, true),
        (ProviderKind::GitHub, true),
        (ProviderKind::AzureDevOps, false),
    ] {
        let mut statuses = RowStatuses::default();
        let listed = row(kind, true);
        statuses.answered_for_test(&listed, status(CheckState::Passed));
        assert!(!due(&statuses, &listed), "{kind:?}: the listing has not answered since");
        let relisted = StatusRow { listed_at: Some(at(30)), ..listed.clone() };
        assert_eq!(due(&statuses, &relisted), asks_again, "{kind:?}");
    }
}

/// F5, a revisit, a warm, a beat and a catch-up all move the card's answer time, which the row
/// takes from its card ([`StatusRow::new`]): that alone renews the row.
#[test]
fn a_revisit_renews_row_statuses() {
    for kind in [ProviderKind::GitLab, ProviderKind::GitHub] {
        let mut statuses = RowStatuses::default();
        let listed = row_of(&card(kind, 10, false));
        assert!(due(&statuses, &listed), "{kind:?}: never asked");
        statuses.answered_for_test(&listed, status(CheckState::Passed));
        assert!(!due(&statuses, &listed), "{kind:?}: the card has not answered since");
        let revisited = row_of(&card(kind, 30, false));
        assert!(due(&statuses, &revisited), "{kind:?}: settled, unchanged, answered again");
    }
}

/// Rows of a saved copy wait for their card's own listing, which brings the rollup and renews
/// them anyway; after it failed they ask.
#[test]
fn rows_of_a_saved_card_wait_for_its_listing() {
    let statuses = RowStatuses::default();
    let saved = row_of(&card(ProviderKind::GitLab, 10, true));
    assert!(saved.waits_for_listing);
    assert!(!due(&statuses, &saved), "asked now, it would ask again once the listing lands");
    assert!(due(&statuses, &row_of(&card(ProviderKind::GitLab, 30, false))), "listed");
    let mut failed = card(ProviderKind::GitLab, 10, true);
    failed.failed_for_test("502 Bad Gateway");
    assert!(due(&statuses, &row_of(&failed)), "the listing failed: nothing else renews the row");
}

/// The wall clock was set back after the request: the next listing is stamped before it, and
/// still renews the row.
#[test]
fn a_relist_after_the_clock_was_set_back_renews_the_row() {
    let mut statuses = RowStatuses::default();
    let listed = StatusRow { listed_at: Some(at(100)), ..row(ProviderKind::GitLab, true) };
    statuses.answered_for_test(&listed, status(CheckState::Passed));
    assert!(!statuses.is_due(&listed, at(20)), "no listing since the request");
    let relisted = StatusRow { listed_at: Some(at(15)), ..listed };
    assert!(statuses.is_due(&relisted, at(20)), "listed since, stamped before the request");
}

#[test]
fn a_failed_row_with_a_running_check_is_asked_again() {
    for kind in [ProviderKind::AzureDevOps, ProviderKind::GitLab, ProviderKind::GitHub] {
        let mut statuses = RowStatuses::default();
        let listed = row(kind, true);
        let checks =
            vec![Check::new("lint", CheckState::Failed), Check::new("build", CheckState::Pending)];
        let failed = RowStatus { checks, ..RowStatus::default() };
        assert_eq!(failed.verdict(), Some(CheckState::Failed), "failed outranks running");
        statuses.answered_for_test(&listed, failed);
        let relisted = StatusRow { listed_at: Some(at(30)), ..listed };
        assert!(due(&statuses, &relisted), "{kind:?}: the running check may still pass");
    }
}

#[test]
fn an_azure_row_not_passed_is_asked_again_on_relist() {
    for state in [CheckState::Failed, CheckState::Pending, CheckState::Neutral] {
        let mut statuses = RowStatuses::default();
        let listed = row(ProviderKind::AzureDevOps, true);
        statuses.answered_for_test(&listed, status(state));
        assert!(!due(&statuses, &listed), "{state:?}: not relisted");
        let relisted = StatusRow { listed_at: Some(at(30)), ..listed };
        assert!(due(&statuses, &relisted), "{state:?}: a re-queued policy may pass now");
    }
    let mut summary = cv_testkit::samples::summary("group/app", 7);
    let before = fingerprint(&summary);
    summary.checks = Some(RunStatus::Succeeded);
    assert_ne!(fingerprint(&summary), before, "the listing's rollup changes the fingerprint");
}

#[test]
fn a_row_with_a_request_in_flight_is_not_asked_twice() {
    for kind in [ProviderKind::AzureDevOps, ProviderKind::GitLab, ProviderKind::GitHub] {
        let mut statuses = RowStatuses::default();
        let listed = row(kind, true);
        statuses.running_for_test(&listed);
        let relisted = StatusRow { listed_at: Some(at(30)), fingerprint: 2, ..listed };
        assert!(!due(&statuses, &relisted), "{kind:?}: relisted and changed, but on its way");
    }
}

/// The listing answered after the answer's request: its rollup and its votes win where they
/// differ, also while the next request runs; the answer wins again once it is newer.
#[test]
fn a_listing_newer_than_a_row_status_wins() {
    let mut statuses = RowStatuses::default();
    let failed = Some(CheckState::Failed);
    let listed = StatusRow { rollup: failed, ..row(ProviderKind::GitHub, true) };
    let ann_pending = vec![reviewer("ann", ReviewVote::None)];
    let answer = RowStatus { reviewers: Some(ann_pending.clone()), ..status(CheckState::Failed) };
    statuses.answered_for_test(&listed, answer.clone());
    let passed = Some(CheckState::Passed);
    let ann_approved = vec![reviewer("ann", ReviewVote::Approved)];
    let unlisted = StatusRow { rollup: passed, ..listed.clone() };
    assert_eq!(statuses.checks(&unlisted), ChecksShown::Known(&answer), "not newer");
    assert_eq!(statuses.reviewers(&listed, &ann_approved), ann_pending.as_slice());

    let relisted = StatusRow { listed_at: Some(at(30)), rollup: passed, ..listed.clone() };
    assert_eq!(statuses.checks(&relisted), ChecksShown::Rollup(CheckState::Passed));
    let same = StatusRow { rollup: failed, ..relisted.clone() };
    assert_eq!(statuses.checks(&same), ChecksShown::Known(&answer), "the same");
    let without = StatusRow { rollup: None, ..relisted.clone() };
    assert_eq!(statuses.checks(&without), ChecksShown::Known(&answer), "no rollup");
    assert_eq!(statuses.reviewers(&relisted, &ann_approved), ann_approved.as_slice());
    let asked_only = [reviewer("ann", ReviewVote::None), reviewer("bo", ReviewVote::None)];
    assert_eq!(
        statuses.reviewers(&relisted, &asked_only),
        ann_pending.as_slice(),
        "a listing without votes keeps the answer's"
    );

    // The next answer, through the request a relist sends and the poll that lands it.
    let next = Load::Loading(Task::ready(Ok(vec![(7, answer.clone())])));
    statuses.start(&[&relisted], at(40), next);
    assert_eq!(
        statuses.checks(&relisted),
        ChecksShown::Rollup(CheckState::Passed),
        "the old answer stays overruled while the next one loads"
    );
    statuses.poll(&Writes::default(), 1.0);
    assert!(!statuses.is_running(&relisted), "landed");
    assert_eq!(statuses.checks(&relisted), ChecksShown::Known(&answer), "newer now");
}

/// GitHub's rollup counts optional checks, the verdict only required ones: a failed optional check
/// shows in the rollup listed with the answer's request and in every relist after it, and leaves
/// the answer standing.
#[test]
fn a_rollup_that_did_not_change_since_the_request_leaves_the_answer() {
    let mut statuses = RowStatuses::default();
    let failed = Some(CheckState::Failed);
    let listed = StatusRow { rollup: failed, ..row(ProviderKind::GitHub, true) };
    let required_passed = status(CheckState::Passed);
    statuses.answered_for_test(&listed, required_passed.clone());
    let relisted = StatusRow { listed_at: Some(at(30)), ..listed };
    assert_eq!(statuses.checks(&relisted), ChecksShown::Known(&required_passed));
    let pending = StatusRow { rollup: Some(CheckState::Pending), ..relisted };
    assert_eq!(
        statuses.checks(&pending),
        ChecksShown::Rollup(CheckState::Pending),
        "a rollup that changed since wins"
    );
}

#[test]
fn running_checks_and_failures_ask_again_with_the_next_listing() {
    let mut statuses = RowStatuses::default();
    let listed = row(ProviderKind::GitLab, true);
    statuses.answered_for_test(&listed, status(CheckState::Pending));
    assert!(!due(&statuses, &listed));
    let relisted = StatusRow { listed_at: Some(at(30)), ..listed.clone() };
    assert!(due(&statuses, &relisted), "a running check shows its outcome after a refresh");
    statuses.failed_for_test(&listed, "403 Forbidden");
    assert_eq!(statuses.checks(&listed), ChecksShown::Unknown("403 Forbidden"));
    assert!(due(&statuses, &relisted), "a failure is tried again with the next listing");
}

#[test]
fn adding_me_as_reviewer_shows_me_where_the_answer_brought_the_reviewers() {
    use review_core::UserIdentity;

    use cv_runtime::route::PullRequestKey;
    use cv_services::writes::{Added, Effect};

    let me = UserIdentity {
        id: "1".into(),
        display_name: "Ada".into(),
        login: Some("ada".into()),
        avatar_url: None,
    };
    let key = |number| PullRequestKey {
        connection_id: "c".into(),
        repository_key: "group/app".into(),
        number,
    };
    let mut statuses = RowStatuses::default();
    let mut writes = Writes::default();
    let listed = row(ProviderKind::GitLab, true);
    let with_votes = RowStatus { reviewers: Some(Vec::new()), ..status(CheckState::Passed) };
    statuses.answered_for_test(&listed, with_votes);
    let added = Effect::ReviewerAdded(Added::Me);
    assert!(writes.logged_for_test(&key(7), added.clone(), Some(me.clone()), 1.0));
    statuses.poll(&writes, 1.0);
    statuses.poll(&writes, 1.0);
    let shown = statuses.reviewers(&listed, &[]);
    assert_eq!(shown.len(), 1, "listed once: {shown:?}");
    assert_eq!(shown[0].identity, me);
    assert_eq!(shown[0].vote, ReviewVote::None, "pending, no vote");

    // An answer without reviewers keeps showing the listing's, which the page updates itself.
    let other = StatusRow { storage_key: "c|group/app|8".into(), number: 8, ..listed };
    statuses.answered_for_test(&other, status(CheckState::Passed));
    assert!(writes.logged_for_test(&key(8), added, Some(me), 2.0));
    statuses.poll(&writes, 2.0);
    assert_eq!(statuses.reviewers(&other, &[]), []);
}

/// A pause holds a row's request back only where it pauses the kind the request goes out with:
/// GraphQL for the batched platforms, REST for Azure DevOps' policy evaluations.
#[test]
fn a_running_request_is_held_by_the_pause_of_its_kind_only() {
    for (kind, held_by, goes_on_under) in [
        (ProviderKind::GitLab, Api::GraphQl, Api::Rest),
        (ProviderKind::GitHub, Api::GraphQl, Api::Rest),
        (ProviderKind::AzureDevOps, Api::Rest, Api::GraphQl),
    ] {
        let mut statuses = RowStatuses::default();
        let listed = row(kind, true);
        assert!(!statuses.is_held(&listed, &Pauses::of_test("c", held_by)), "{kind:?}: idle");
        statuses.running_for_test(&listed);
        assert!(statuses.is_held(&listed, &Pauses::of_test("c", held_by)), "{kind:?}");
        assert!(!statuses.is_held(&listed, &Pauses::of_test("c", goes_on_under)), "{kind:?}");
        assert!(
            !statuses.is_held(&listed, &Pauses::of_test("other", held_by)),
            "{kind:?}: another connection's pause"
        );
    }
}

#[test]
fn rows_without_a_token_show_why_and_keep_the_listings_rollup() {
    let statuses = RowStatuses::default();
    for kind in [ProviderKind::AzureDevOps, ProviderKind::GitHub, ProviderKind::GitLab] {
        let anonymous = row(kind, false);
        assert!(matches!(plan(&anonymous), Plan::NotOffered(_)), "{kind:?}");
        assert!(
            matches!(statuses.checks(&anonymous), ChecksShown::Unknown(why) if why.contains("token")),
            "{kind:?}"
        );
    }
    let failed = Some(CheckState::Failed);
    let with_rollup =
        statuses.checks(&StatusRow { rollup: failed, ..row(ProviderKind::GitHub, false) });
    assert_eq!(with_rollup, ChecksShown::Rollup(CheckState::Failed));
    let running =
        StatusRow { rollup: Some(CheckState::Pending), ..row(ProviderKind::GitHub, true) };
    assert_eq!(
        statuses.checks(&running),
        ChecksShown::Rollup(CheckState::Pending),
        "the listing's state shows until the checks arrive"
    );
    assert_eq!(statuses.checks(&row(ProviderKind::GitLab, true)), ChecksShown::Loading);
}
