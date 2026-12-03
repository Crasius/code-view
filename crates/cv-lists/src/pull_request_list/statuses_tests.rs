//! Tests of the row statuses a page keeps: when a row asks again, and what its checks indicator
//! shows meanwhile. What a row shows of a status and its listing is `cv_runtime::lists::columns`'
//! (tested there), the user's writes on a status's reviewers the lists service's.

use std::sync::Arc;
use std::time::Duration;

use cv_runtime::background::Task;
use cv_runtime::lists::{HeldStatus, Under, Via};
use review_core::http::Api;
use review_core::{Check, ProviderError, ProviderKind, PullRequestSummary, RunStatus};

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
        votes: Votes::NotRelisted,
        fingerprint: 1,
        held: None,
        is_overruled: false,
        awaits: None,
        landed: None,
        now: NOW,
    }
}

/// The wall clock of the rows the tests build: past every time they list or ask at.
const NOW: WallTime = WallTime::from_unix_millis(50_000);

/// `seconds` after the epoch.
fn at(seconds: i64) -> WallTime {
    WallTime::from_unix_millis(seconds * 1000)
}

/// Whether `row` asks for its status, by the wall clock the rows carry (`NOW`).
fn due(statuses: &RowStatuses, row: &StatusRow) -> bool {
    statuses.is_due(row)
}

fn status(state: CheckState) -> RowStatus {
    RowStatus { checks: vec![Check::new("build", state)], ..RowStatus::default() }
}

/// `row` with the lists holding `status` for it (`None`: the host left it out), asked when its
/// listing answered, under that listing.
fn answered(row: StatusRow, status: Option<RowStatus>) -> StatusRow {
    let asked = row.listed_at.unwrap_or(at(0));
    asked_at(row, status, asked)
}

/// `row` with the lists holding `status` for it, asked at `asked`, under the row's listing.
fn asked_at(row: StatusRow, status: Option<RowStatus>, asked: WallTime) -> StatusRow {
    let via = Via::Request { mark: row.fingerprint, listed_at: row.listed_at };
    let under = Under { head: None, rollup: row.rollup, via };
    let held = Some(Arc::new(StatusPart { status, asked, under }));
    StatusRow { held, ..row }
}

/// A card of `kind` showing pull request 7, answered `seconds` after the epoch; `is_saved`: in an
/// earlier run.
fn card(kind: ProviderKind, seconds: i64, is_saved: bool) -> ConnectionResult {
    let rows = vec![cv_testkit::samples::summary("group/app", 7)];
    ConnectionResult::loaded_for_test("c", kind, rows).answered_at_for_test(at(seconds), is_saved)
}

/// The row of pull request 7 as `card` shows it, without a status, while no pause holds a request.
fn row_of(card: &ConnectionResult) -> StatusRow {
    row_under(card, &Pauses::default())
}

/// The row of pull request 7 as `card` shows it, without a status, while `pauses` hold requests.
fn row_under(card: &ConnectionResult, pauses: &Pauses) -> StatusRow {
    let summary = cv_testkit::samples::summary("group/app", 7);
    let columns = cv_runtime::lists::columns(&summary, None);
    StatusRow::new(card, "c|group/app|7".into(), &summary, None, &columns, pauses, NOW)
}

#[test]
fn a_settled_row_asks_again_only_when_the_listing_shows_it_changed() {
    let statuses = RowStatuses::default();
    let listed = row(ProviderKind::AzureDevOps, true);
    assert!(due(&statuses, &listed), "never asked");
    let listed = answered(listed, Some(status(CheckState::Passed)));
    assert!(!due(&statuses, &listed));
    // The relist reported every vote after the request.
    let relisted = StatusRow { listed_at: Some(at(30)), votes: Votes::Relisted, ..listed.clone() };
    assert!(!due(&statuses, &relisted), "listed again, unchanged and passed");
    let pushed = StatusRow { fingerprint: 2, ..relisted };
    assert!(due(&statuses, &pushed), "a push, an update, a vote or a new rollup");
    assert!(
        !due(&statuses, &StatusRow { listed_at: Some(at(10)), ..pushed }),
        "the listing has not answered since the request"
    );
    let other = StatusRow { storage_key: "c|group/app|8".into(), number: 8, held: None, ..listed };
    let no_checks = answered(other, Some(RowStatus::default()));
    let relisted = StatusRow { listed_at: Some(at(30)), votes: Votes::Relisted, ..no_checks };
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
        let statuses = RowStatuses::default();
        let listed = answered(row(kind, true), Some(status(CheckState::Passed)));
        assert!(!due(&statuses, &listed), "{kind:?}: the listing has not answered since");
        // Only Azure DevOps' listing reports every vote.
        let votes =
            if kind == ProviderKind::AzureDevOps { Votes::Relisted } else { Votes::NotRelisted };
        let relisted = StatusRow { listed_at: Some(at(30)), votes, ..listed };
        assert_eq!(due(&statuses, &relisted), asks_again, "{kind:?}");
    }
}

/// F5, a revisit, a warm, a beat and a catch-up all move the card's answer time, which the row
/// takes from its card ([`StatusRow::new`]): that alone renews the row.
#[test]
fn a_revisit_renews_row_statuses() {
    for kind in [ProviderKind::GitLab, ProviderKind::GitHub] {
        let statuses = RowStatuses::default();
        let listed = row_of(&card(kind, 10, false));
        assert!(due(&statuses, &listed), "{kind:?}: never asked");
        let held = answered(listed, Some(status(CheckState::Passed))).held;
        assert!(!due(
            &statuses,
            &StatusRow { held: held.clone(), ..row_of(&card(kind, 10, false)) }
        ));
        let revisited = StatusRow { held, ..row_of(&card(kind, 30, false)) };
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
    let statuses = RowStatuses::default();
    let listed = StatusRow { listed_at: Some(at(100)), ..row(ProviderKind::GitLab, true) };
    let listed = StatusRow { now: at(20), ..answered(listed, Some(status(CheckState::Passed))) };
    assert!(!due(&statuses, &listed), "no listing since the request");
    let relisted = StatusRow { listed_at: Some(at(15)), ..listed };
    assert!(due(&statuses, &relisted), "listed since, stamped before the request");
}

/// Regression (review of prl-row-status, entry 4): a failure after the clock was set back below a
/// held status's ask time counted as outdated by that status, so it never showed and the row asked
/// again at every frame after each failure. A held status asked later than now does not outdate it:
/// the failure shows and the row waits for the next listing.
#[test]
fn a_failure_after_the_clock_was_set_back_waits_for_the_next_listing() {
    let mut statuses = RowStatuses::default();
    let held = StatusRow { listed_at: Some(at(99)), ..row(ProviderKind::GitLab, true) };
    let held = asked_at(held, Some(status(CheckState::Passed)), at(100));
    // Set back: relisted at 20, asked at 20, failed.
    let relisted = StatusRow { listed_at: Some(at(20)), now: at(20), ..held };
    assert!(due(&statuses, &relisted), "renewed by the set-back relist");
    statuses.failed_for_test(&relisted, "403");
    let later = StatusRow { now: at(21), ..relisted };
    statuses.forget_stale(std::slice::from_ref(&later));
    assert_eq!(statuses.failure(&later), Some("403"), "the failure shows");
    assert!(!due(&statuses, &later), "not asked again before the next listing");
    let next = StatusRow { listed_at: Some(at(25)), now: at(26), ..later };
    assert!(due(&statuses, &next), "the next listing asks again");
}

#[test]
fn a_failed_row_with_a_running_check_is_asked_again() {
    for kind in [ProviderKind::AzureDevOps, ProviderKind::GitLab, ProviderKind::GitHub] {
        let statuses = RowStatuses::default();
        let checks =
            vec![Check::new("lint", CheckState::Failed), Check::new("build", CheckState::Pending)];
        let failed = RowStatus { checks, ..RowStatus::default() };
        assert_eq!(failed.verdict(), Some(CheckState::Failed), "failed outranks running");
        let listed = answered(row(kind, true), Some(failed));
        let relisted = StatusRow { listed_at: Some(at(30)), ..listed };
        assert!(due(&statuses, &relisted), "{kind:?}: the running check may still pass");
    }
}

#[test]
fn an_azure_row_not_passed_is_asked_again_on_relist() {
    for state in [CheckState::Failed, CheckState::Pending, CheckState::Neutral] {
        let statuses = RowStatuses::default();
        let listed = answered(row(ProviderKind::AzureDevOps, true), Some(status(state)));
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

/// A row whose listing overrules its status shows the listing's rollup, and a held status shows
/// its checks, while this page's next request runs: a running request changes neither.
#[test]
fn an_overruled_answer_stays_overruled_while_the_next_request_runs() {
    let mut statuses = RowStatuses::default();
    let passed = Some(CheckState::Passed);
    let listed = StatusRow { rollup: passed, ..row(ProviderKind::GitHub, true) };
    let answer = status(CheckState::Failed);
    statuses.running_for_test(&listed);
    assert!(statuses.is_running(&listed));
    let shown = statuses.checks(&listed, Checks::Listed(passed));
    assert_eq!(shown, ChecksShown::Rollup(CheckState::Passed), "overruled, still");
    let shown = statuses.checks(&listed, Checks::Known(&answer));
    assert_eq!(shown, ChecksShown::Known(&answer), "the held answer, still");
}

/// A list that opens over rows with a status asked after its listing asks nothing for them: the
/// lists hold one state for every list.
#[test]
fn a_current_status_in_the_store_is_not_asked_again() {
    let statuses = RowStatuses::default();
    for kind in [ProviderKind::GitLab, ProviderKind::GitHub, ProviderKind::AzureDevOps] {
        let listed = row(kind, true);
        assert!(due(&statuses, &listed), "{kind:?}: no status held");
        let held = asked_at(listed, Some(status(CheckState::Failed)), at(20));
        assert!(!due(&statuses, &held), "{kind:?}: asked after the listing by another list");
    }
}

/// A unit that is not the card's oldest brought a rollup that overrules the status, while the
/// card's age stood: the row asks once, on Azure DevOps too (the changed listing unsettles it).
#[test]
fn a_row_the_listing_overrules_asks_once() {
    for kind in [ProviderKind::GitHub, ProviderKind::AzureDevOps] {
        let mut statuses = RowStatuses::default();
        let held = answered(row(kind, true), Some(status(CheckState::Passed)));
        assert!(!due(&statuses, &held), "{kind:?}: not relisted");
        let overruled = StatusRow { is_overruled: true, fingerprint: 2, ..held };
        assert!(due(&statuses, &overruled), "{kind:?}");
        statuses.running_for_test(&overruled);
        assert!(!due(&statuses, &overruled), "{kind:?}: asked");
    }
}

/// A status asked under the overruling listing that is still overruled (the wall clock was set
/// back, so the listing's ask time stays later than the request's) asks no more: else each answer
/// would ask again until the next listing.
#[test]
fn an_overrule_the_status_was_asked_under_asks_nothing() {
    let statuses = RowStatuses::default();
    let held = answered(row(ProviderKind::GitHub, true), Some(status(CheckState::Failed)));
    let overruled = StatusRow { is_overruled: true, ..held };
    assert!(!due(&statuses, &overruled), "asked under this listing's mark");
}

/// The host answered and left the pull request out: the row says so and asks again only with the
/// next listing.
#[test]
fn a_row_the_host_left_out_says_so_and_is_not_asked_again() {
    let statuses = RowStatuses::default();
    let left_out = answered(row(ProviderKind::GitLab, true), None);
    let shown = statuses.checks(&left_out, Checks::Unreported);
    assert!(matches!(shown, ChecksShown::Unknown(why) if why.contains("did not report")));
    assert!(!due(&statuses, &left_out), "answered");
    assert!(due(&statuses, &StatusRow { listed_at: Some(at(30)), ..left_out }), "relisted");
}

/// A failure of this page's shows until a status asked after it is in the lists; then it shows
/// nothing, makes nothing due, and leaves: a status dropped later does not bring it back.
#[test]
fn a_failure_older_than_the_held_status_is_forgotten() {
    let mut statuses = RowStatuses::default();
    let listed = row(ProviderKind::GitLab, true);
    statuses.failed_for_test(&listed, "403 Forbidden");
    assert_eq!(statuses.failure(&listed), Some("403 Forbidden"));
    // Relisted after the failure: the failure alone would ask again.
    let relisted = StatusRow { listed_at: Some(at(15)), ..listed };
    let answer = status(CheckState::Passed);
    let newer = asked_at(relisted, Some(answer.clone()), at(20));
    assert_eq!(statuses.failure(&newer), None, "another list's answer is newer");
    assert_eq!(statuses.checks(&newer, Checks::Known(&answer)), ChecksShown::Known(&answer));
    assert!(!due(&statuses, &newer), "the newer status is current");

    statuses.forget_stale(std::slice::from_ref(&newer));
    let dropped = StatusRow { held: None, ..newer };
    assert_eq!(statuses.failure(&dropped), None, "the failure left with the newer status");
}

/// Regression (review of prl-row-status, entry 2): a failure counted as current by ask times alone,
/// so once the status that outdated it was dropped (a new head, read while the page was not shown)
/// it showed again and kept the row from asking until the next listing. A failure belongs to the
/// row as it was listed: under another listed state it neither shows nor blocks the ask.
#[test]
fn a_failure_under_another_head_neither_shows_nor_blocks_the_ask() {
    let mut statuses = RowStatuses::default();
    let listed = row(ProviderKind::GitLab, true);
    statuses.failed_for_test(&listed, "boom");
    assert_eq!(statuses.failure(&listed), Some("boom"), "current under its own listing");
    assert!(!due(&statuses, &listed), "it waits for the next listing");

    let moved = StatusRow { fingerprint: 2, ..listed };
    assert_eq!(statuses.failure(&moved), None, "left under another listed state");
    assert_eq!(statuses.checks(&moved, Checks::Listed(None)), ChecksShown::Loading);
    assert!(due(&statuses, &moved), "the row asks once under its new state");
}

/// Rows another page's request holds wait for it: they run, ask nothing, and are free once its
/// flight ended.
#[test]
fn a_row_another_request_holds_waits_for_it() {
    let mut statuses = RowStatuses::default();
    let listed = row(ProviderKind::GitLab, true);
    let flight = Flight::default();
    statuses.start(&[&listed], at(10), Asker::Other(flight.clone()));
    assert!(statuses.is_running(&listed));
    assert!(!due(&statuses, &StatusRow { listed_at: Some(at(30)), ..listed.clone() }));
    statuses.poll(|_| true);
    assert!(statuses.is_running(&listed), "the flight runs");
    flight.end_for_test();
    statuses.poll(|_| true);
    assert!(!statuses.is_running(&listed), "free");
    assert!(due(&statuses, &listed), "it asks itself where the other request brought nothing");
}

/// A failure is kept only for rows a card of the page still lists.
#[test]
fn failures_of_rows_no_card_lists_leave() {
    let mut statuses = RowStatuses::default();
    let seven = row(ProviderKind::GitLab, true);
    let eight = StatusRow { storage_key: "c|group/app|8".into(), number: 8, ..seven.clone() };
    let failed = Load::Loading(Task::ready(Err(ProviderError::Network("offline".into()))));
    statuses.start(&[&seven, &eight], at(10), Asker::Own(failed));
    statuses.poll(|key| key == seven.storage_key);
    assert!(statuses.failure(&seven).is_some_and(|why| why.contains("offline")));
    assert_eq!(statuses.failure(&eight), None, "no card lists it");
}

#[test]
fn running_checks_and_failures_ask_again_with_the_next_listing() {
    let mut statuses = RowStatuses::default();
    let pending = status(CheckState::Pending);
    let listed = answered(row(ProviderKind::GitLab, true), Some(pending.clone()));
    assert!(!due(&statuses, &listed));
    let relisted = StatusRow { listed_at: Some(at(30)), ..listed.clone() };
    assert!(due(&statuses, &relisted), "a running check shows its outcome after a refresh");
    // The failure at the listing's time, when the held status was asked too: not later than it.
    statuses.failed_for_test(&listed, "403");
    let shown = statuses.checks(&listed, Checks::Known(&pending));
    assert_eq!(shown, ChecksShown::Known(&pending), "a status asked at the failure's time");
    assert!(!due(&statuses, &listed), "not before the next listing");
    // A renewal of the held status that failed later, under the next listing: it is shown and
    // asks again only with the listing after it.
    let failed = StatusRow { listed_at: Some(at(20)), ..listed.clone() };
    statuses.failed_for_test(&failed, "403");
    let shown = statuses.checks(&failed, Checks::Known(&pending));
    assert_eq!(shown, ChecksShown::Unknown("403"), "a failure later than the held status");
    assert!(!due(&statuses, &failed), "not before the next listing");
    assert!(due(&statuses, &relisted), "a failure is tried again with the next listing");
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
            matches!(statuses.checks(&anonymous, Checks::Listed(None)), ChecksShown::Unknown(why) if why.contains("token")),
            "{kind:?}"
        );
    }
    let failed = Some(CheckState::Failed);
    let anonymous = StatusRow { rollup: failed, ..row(ProviderKind::GitHub, false) };
    let with_rollup = statuses.checks(&anonymous, Checks::Listed(failed));
    assert_eq!(with_rollup, ChecksShown::Rollup(CheckState::Failed));
    let pending = Some(CheckState::Pending);
    let running = StatusRow { rollup: pending, ..row(ProviderKind::GitHub, true) };
    assert_eq!(
        statuses.checks(&running, Checks::Listed(pending)),
        ChecksShown::Rollup(CheckState::Pending),
        "the listing's state shows until the checks arrive"
    );
    let shown = statuses.checks(&row(ProviderKind::GitLab, true), Checks::Listed(None));
    assert_eq!(shown, ChecksShown::Loading);
}

/// Regression (prl-row-status round b, correction c): a vote on a row whose card has several units
/// waited until every unit answered again. Past the write's expiry the row asks its status once.
#[test]
fn a_vote_past_its_window_asks_the_status_once() {
    let statuses = RowStatuses::default();
    let listed = answered(row(ProviderKind::GitLab, true), Some(status(CheckState::Passed)));
    let waiting = StatusRow { awaits: Some(at(40)), now: at(30), ..listed };
    assert!(!due(&statuses, &waiting), "before the expiry");
    let expired = StatusRow { now: at(40), ..waiting };
    assert!(due(&statuses, &expired), "at the expiry");
    let renewed = asked_at(expired, Some(status(CheckState::Passed)), at(41));
    assert!(!due(&statuses, &renewed), "not twice");
}

/// `row` with a status its card's listing brought (asked at 10 s), brought or confirmed last at
/// `landed` seconds.
fn brought(row: StatusRow, landed: i64) -> StatusRow {
    let under = Under { head: None, rollup: row.rollup, via: Via::Listing };
    let part = StatusPart { status: Some(status(CheckState::Passed)), asked: at(10), under };
    StatusRow { held: Some(Arc::new(part)), landed: Some(at(landed)), ..row }
}

/// Regression (prl-row-status round b, correction a): a status a full search brought was asked
/// before the card's listing answered (the unit's ask time), so the listing that brought it would
/// count as a relist since it. A listed status is renewed by the listing alone.
#[test]
fn a_status_its_listing_brought_is_not_asked_again_by_that_listing() {
    let statuses = RowStatuses::default();
    let row = StatusRow { listed_at: Some(at(20)), ..row(ProviderKind::GitHub, true) };
    assert!(!due(&statuses, &brought(row, 20)), "the card answered when the status landed");
}

/// Regression (prl-row-status round b, correction a): a card whose own listing answered after a
/// listed status last landed (a starred repository's card, which brings none) asks once; the
/// requested status it gets then is not due again until the card answers again.
#[test]
fn a_list_whose_own_listing_answered_after_a_listed_status_asks_once() {
    let statuses = RowStatuses::default();
    let row = StatusRow { listed_at: Some(at(30)), ..row(ProviderKind::GitHub, true) };
    assert!(due(&statuses, &brought(row.clone(), 20)), "the card answered since it landed");
    let requested = asked_at(row, Some(status(CheckState::Passed)), at(31));
    assert!(!due(&statuses, &requested), "asked once");
}

/// Regression (prl-row-status round b, correction a): a slim answer at a new update time lands a
/// moment before the full ones and overrules a listed status; the full answer brings the new one,
/// so the overrule asks nothing until the card relists.
#[test]
fn a_listing_that_overrules_a_listed_status_asks_nothing_before_the_cards_relist() {
    let statuses = RowStatuses::default();
    let overruled = StatusRow {
        listed_at: Some(at(20)),
        is_overruled: true,
        fingerprint: 2,
        ..row(ProviderKind::GitHub, true)
    };
    assert!(!due(&statuses, &brought(overruled, 20)));
}

/// Regression (prl-row-status round b, correction a): with the set-back clause of a requested
/// status, a card that brings its rows' statuses would be due at every frame while the wall clock
/// stood below its listing's time. A listed status has no such clause.
#[test]
fn a_clock_set_back_below_a_listed_status_asks_nothing() {
    let statuses = RowStatuses::default();
    let set_back =
        StatusRow { listed_at: Some(at(20)), now: at(5), ..row(ProviderKind::GitHub, true) };
    assert!(!due(&statuses, &brought(set_back, 20)));
}

/// Regression (prl-row-status round b, correction a): the provider's cache answered the status
/// request a slim answer's rows sent before the full ones landed; without it they sent a real one.
/// Rows wait while a unit of their card has neither answered nor failed in this run.
#[test]
fn rows_wait_while_a_unit_of_their_card_is_on_its_first_load() {
    let statuses = RowStatuses::default();
    let first_load = card(ProviderKind::GitHub, 10, false).unanswered_for_test();
    let waiting = row_of(&first_load);
    assert!(waiting.waits_for_listing);
    assert!(!due(&statuses, &waiting), "a unit of the card is on its first load");
    assert!(due(&statuses, &row_of(&card(ProviderKind::GitHub, 10, false))), "all answered");
}

/// Regression (review of prl-row-status round b2, entry 6): a unit that failed lifted the wait of
/// every row of its card, also while another unit was still on its first load, so the slim rows
/// asked for the statuses the full unit was about to bring. A failure lifts only the wait for a
/// saved copy's refresh.
#[test]
fn rows_wait_for_a_unit_on_its_first_load_beside_a_failed_one() {
    let statuses = RowStatuses::default();
    let mut first_load = card(ProviderKind::GitHub, 10, false).unanswered_for_test();
    first_load.failed_for_test("502 Bad Gateway");
    let waiting = row_of(&first_load);
    assert!(waiting.waits_for_listing, "another unit's failure lifts nothing");
    assert!(!due(&statuses, &waiting));

    let mut saved = card(ProviderKind::GitHub, 10, true);
    assert!(row_of(&saved).waits_for_listing, "a saved copy waits for its refresh");
    saved.failed_for_test("502 Bad Gateway");
    assert!(!row_of(&saved).waits_for_listing, "the refresh failed");
}

/// Regression (review of prl-row-status round b2, entry 8): a repository page that previews rows
/// other lists brought is not on its first load by the card's notes, so its rows asked at once and
/// again when its own listing landed. They wait while a unit of the card's own list has neither
/// answered nor failed.
#[test]
fn rows_of_a_card_previewing_known_rows_wait_for_its_own_listing() {
    let statuses = RowStatuses::default();
    let preview = card(ProviderKind::GitHub, 10, false).known_for_test();
    assert!(!row_of(&preview).waits_for_listing, "no source of its own is on its way");
    let previewing = preview.own_unit_on_first_load_for_test();
    assert!(!previewing.is_unanswered(), "the card's notes see no first load");
    let waiting = row_of(&previewing);
    assert!(waiting.waits_for_listing, "its own unit is on its first load");
    assert!(!due(&statuses, &waiting));
}

/// Review of prl-row-status round b2, entry 8, second case: a unit whose first load a host's rate
/// limit stopped is no longer on its first load, so the rows of a card previewing known rows do
/// not wait for it. The source is read from the store's own note, so the rule that makes it
/// answered is the one the page runs.
#[test]
fn rows_of_a_card_previewing_known_rows_do_not_wait_for_a_rate_limited_unit() {
    use review_core::listing::ErrorKind;

    let limited = ProviderError::RateLimited { host: "github.com".into(), retry_after_secs: 60 };
    let note = own_note(Api::GraphQl, Some(limited));
    let kind = note.error.as_ref().map(|error| error.kind);
    assert_eq!((note.origin, kind), (None, Some(ErrorKind::RateLimited)), "never answered");

    let preview = card(ProviderKind::GitHub, 10, false).known_for_test().own_unit_for_test(&note);
    let row = row_of(&preview);
    assert!(!row.waits_for_listing, "the limit ended its first load");
}

/// Regression (closing review of prl-row-status round b, entry 2): a unit a host's pause keeps
/// from being sent has neither an answer nor an error, so the rows of a repository page opened
/// during a REST pause waited for the whole pause, although their statuses go out over GraphQL.
/// An unanswered unit holds the rows only while no pause holds its API for the card's connection.
#[test]
fn rows_of_a_card_previewing_known_rows_do_not_wait_for_a_unit_its_paused_api_holds() {
    let statuses = RowStatuses::default();
    let note = own_note(Api::Rest, None);
    assert_eq!((note.origin, note.error.is_none()), (None, true), "never sent");
    let preview = card(ProviderKind::GitHub, 10, false).known_for_test().own_unit_for_test(&note);

    let paused = row_under(&preview, &Pauses::of_test("c", Api::Rest));
    assert!(!paused.waits_for_listing, "the listing's API is paused");
    assert!(due(&statuses, &paused), "its status goes out over GraphQL");

    let free = row_under(&preview, &Pauses::default());
    assert!(free.waits_for_listing, "no pause: the unit's load follows");
    assert!(!due(&statuses, &free));

    let other_api = row_under(&preview, &Pauses::of_test("c", Api::GraphQl));
    assert!(other_api.waits_for_listing, "only the status's API is paused");
    let other_connection = row_under(&preview, &Pauses::of_test("other", Api::Rest));
    assert!(other_connection.waits_for_listing, "another connection's pause");
}

/// Review of prl-row-status round b, fix 4: where the pause that holds the unit holds the status's
/// API too, a status request would only wait at the gate and go out just before the unit lands,
/// so the rows keep waiting: a GitHub search unit (GraphQL, as the statuses) and any Azure DevOps
/// unit (REST, as the policies).
#[test]
fn rows_wait_for_a_paused_unit_when_the_pause_holds_their_status_too() {
    let statuses = RowStatuses::default();
    for (kind, api) in
        [(ProviderKind::GitHub, Api::GraphQl), (ProviderKind::AzureDevOps, Api::Rest)]
    {
        let note = own_note(api, None);
        let preview = card(kind, 10, false).known_for_test().own_unit_for_test(&note);
        let paused = row_under(&preview, &Pauses::of_test("c", api));
        assert!(paused.waits_for_listing, "{kind:?}: the status's API is paused as well");
        assert!(!due(&statuses, &paused), "{kind:?}");
    }
}

/// Review of prl-row-status round b, fix 4: a card showing a saved copy of an earlier run waited
/// for its refresh for the whole of a pause that kept the refresh from going out, with no error
/// recorded to end the wait. It waits only while a refresh can go out or the pause holds the
/// status's own API.
#[test]
fn rows_of_a_saved_copy_do_not_wait_for_a_refresh_a_pause_holds() {
    let statuses = RowStatuses::default();
    let saved = card(ProviderKind::GitHub, 10, true).with_apis_for_test(vec![Api::Rest]);

    let paused = row_under(&saved, &Pauses::of_test("c", Api::Rest));
    assert!(!paused.waits_for_listing, "no refresh can go out");
    assert!(due(&statuses, &paused), "its status goes out over GraphQL");

    let free = row_under(&saved, &Pauses::default());
    assert!(free.waits_for_listing, "no pause: the refresh follows");
    assert!(!due(&statuses, &free));
    let status_api = row_under(&saved, &Pauses::of_test("c", Api::GraphQl));
    assert!(status_api.waits_for_listing, "only the status's API is paused");

    let mixed =
        card(ProviderKind::GitHub, 10, true).with_apis_for_test(vec![Api::Rest, Api::GraphQl]);
    let partly = row_under(&mixed, &Pauses::of_test("c", Api::Rest));
    assert!(partly.waits_for_listing, "the GraphQL unit's refresh still goes out");
}

/// The note of the one unit, loading through `api`, of a list the store planned for connection
/// `c`, after its load failed with `failure` (`None`: never sent). Read from the store, so the
/// rule that makes a unit answered is the one the page runs.
fn own_note(api: Api, failure: Option<ProviderError>) -> cv_runtime::lists::UnitNote {
    use cv_runtime::lists::{ConnectionStamp, ListKey, ListStore, UnitKey};
    use review_core::listing::{Keep, ListUnit, Listed, Rank, Reports, UnitId, UnitKind};
    use review_core::{PullRequestScope, StateFilter};

    let clock = cv_testkit::clock::ManualClock::new(at(0));
    let store = ListStore::new(Arc::new(clock));
    let connection = ConnectionStamp::new("c", "00ff");
    let key = ListKey {
        connection: connection.clone(),
        scope: PullRequestScope::Visible,
        state: StateFilter::Open,
        repository: None,
    };
    let unit = ListUnit {
        id: UnitId::new("own"),
        label: "own".into(),
        rank: Rank::Rest,
        api,
        kind: UnitKind::Repository,
        repository: None,
        batch: 1,
        reports: Reports::NOTHING,
    };
    store.set_recipe(&key, Listed { units: vec![unit], keep: Keep::All, awaits: Vec::new() });
    if let Some(failure) = failure {
        store.fail_unit(&UnitKey { connection, unit: UnitId::new("own") }, at(0), failure);
    }
    let view = store.view(&key).expect("planned");
    view.units[0].clone()
}

/// Regression (review of prl-row-status round b2, entry 7): a full answer asked before another
/// card's status request landed after it: its status was kept out, and the card of the full unit
/// asked again for the rows it brings. Such an answer confirms the requested status: a card whose
/// listing answered no later than that asks nothing.
#[test]
fn a_requested_status_a_later_full_answer_confirmed_is_not_asked_again_by_its_card() {
    let statuses = RowStatuses::default();
    // Asked at 20 by another card, under that card's listing of 15.
    let other = StatusRow { listed_at: Some(at(15)), ..row(ProviderKind::GitHub, true) };
    let requested = asked_at(other, Some(status(CheckState::Passed)), at(20));
    // The full answer, asked before 20, landed at 30 and confirmed it; the card answered then.
    let confirmed = StatusRow { listed_at: Some(at(30)), landed: Some(at(30)), ..requested };
    assert!(!due(&statuses, &confirmed), "the card's listing confirmed it");
    let relisted = StatusRow { listed_at: Some(at(40)), ..confirmed };
    assert!(due(&statuses, &relisted), "a later listing of the card renews it");
}

/// Regression (prl-row-status round b, point 8): a row was settled by its host's kind, so a GitHub
/// or GitLab row never was, and an Azure DevOps row was before any listing of its votes followed
/// the status. A row is settled only when a live listing of every vote took it over after the
/// status was asked, whatever its kind.
#[test]
fn a_row_whose_listing_reports_no_votes_is_never_settled() {
    let summary = cv_testkit::samples::summary("group/app", 7);
    let columns = cv_runtime::lists::columns(&summary, None);
    for kind in [ProviderKind::GitHub, ProviderKind::GitLab, ProviderKind::AzureDevOps] {
        let statuses = RowStatuses::default();
        let asked = answered(row(kind, true), Some(status(CheckState::Passed)));
        let part = asked.held.clone().expect("a status");
        let held = |votes_listed| HeldStatus {
            part: Arc::clone(&part),
            checks_listed: None,
            votes_listed,
            awaits: None,
            landed: None,
        };
        let relisted = |held: &HeldStatus| {
            let card = card(kind, 30, false);
            let (key, pauses) = ("c|group/app|7".into(), Pauses::default());
            let row = StatusRow::new(&card, key, &summary, Some(held), &columns, &pauses, NOW);
            StatusRow { fingerprint: asked.fingerprint, ..row }
        };
        let without_votes = relisted(&held(None));
        assert_eq!(without_votes.votes, Votes::NotRelisted, "{kind:?}");
        assert!(due(&statuses, &without_votes), "{kind:?}: no listing of the votes since");
        let with_votes = relisted(&held(Some(at(30))));
        assert_eq!(with_votes.votes, Votes::Relisted, "{kind:?}");
        assert!(!due(&statuses, &with_votes), "{kind:?}: the votes were listed since");
    }
}

/// Regression (prl-row-status round b, point 5): a card's listing stamped before the wall clock was
/// set back stands after every status asked since, so a row asked again after each answer while
/// the clock stood below that listing's time. A status asked under the card's listing is not due
/// again by that listing.
#[test]
fn a_status_asked_under_a_listing_stamped_later_is_not_asked_again() {
    let statuses = RowStatuses::default();
    let listed =
        StatusRow { listed_at: Some(at(100)), now: at(25), ..row(ProviderKind::GitLab, true) };
    // Asked at 20 under the listing of 100, after the clock was set back.
    let held = asked_at(listed, Some(status(CheckState::Passed)), at(20));
    assert!(!due(&statuses, &held), "the answer landed under the same listing");
    let relisted = StatusRow { listed_at: Some(at(110)), ..held };
    assert!(due(&statuses, &relisted), "a later listing still renews it");
}

/// Pull request 7 as listed `seconds` after its creation where `updated` (else without an update
/// time, as Azure DevOps lists it) with the head `head`, and the row of it whose status failed or
/// is held under that listing.
fn listed_with(kind: ProviderKind, updated: Option<u64>, head: Option<&str>) -> StatusRow {
    let summary = cv_testkit::samples::summary("group/app", 7);
    let updated_at = updated.map(|seconds| summary.created_at + Duration::from_secs(seconds));
    let summary = PullRequestSummary { updated_at, head_sha: head.map(str::to_owned), ..summary };
    StatusRow { fingerprint: fingerprint(&summary), ..row(kind, true) }
}

/// Regression (review of prl-row-status round b, entry 4): a head the read-ahead's detail planted
/// on a GitHub search row (an update time, no head) moved the row's mark, so a failed status
/// request asked again at once and its failure went, without any relist.
#[test]
fn a_head_a_detail_plants_on_a_failed_row_asks_nothing() {
    let mut statuses = RowStatuses::default();
    let listed = listed_with(ProviderKind::GitHub, Some(60), None);
    statuses.failed_for_test(&listed, "502");
    let planted = listed_with(ProviderKind::GitHub, Some(60), Some("abc"));
    assert_eq!(statuses.failure(&planted), Some("502"), "the failure stays current");
    assert!(!due(&statuses, &planted), "no request for a head nobody pushed");
}

/// Regression (review of prl-row-status round b, entry 4): a requested status asked under the
/// listing that overrules it asks nothing; a head a detail planted on the row moved its mark, so
/// it asked a second time.
#[test]
fn a_head_a_detail_plants_under_an_overrule_asks_nothing() {
    let statuses = RowStatuses::default();
    let listed = listed_with(ProviderKind::GitHub, Some(60), None);
    let overruled = StatusRow { is_overruled: true, ..listed };
    let held = answered(overruled, Some(status(CheckState::Failed)));
    assert!(!due(&statuses, &held), "asked under the overruling listing");
    let mark = listed_with(ProviderKind::GitHub, Some(60), Some("abc")).fingerprint;
    let planted = StatusRow { fingerprint: mark, ..held };
    assert!(!due(&statuses, &planted), "no second request for a head nobody pushed");
}

/// A push still asks at once, on a row with an update time (the push moves it) and on one without
/// (Azure DevOps: the head moves): the failure under the old listing leaves and the row asks.
#[test]
fn a_push_asks_at_once_with_and_without_an_update_time() {
    for (kind, before, after) in [
        (ProviderKind::GitHub, Some(60), Some(120)),
        (ProviderKind::GitLab, Some(60), Some(120)),
        (ProviderKind::AzureDevOps, None, None),
    ] {
        let mut statuses = RowStatuses::default();
        let listed = listed_with(kind, before, Some("old"));
        statuses.failed_for_test(&listed, "502");
        assert!(!due(&statuses, &listed), "{kind:?}: waits for the next listing");
        let pushed = listed_with(kind, after, Some("new"));
        assert_eq!(statuses.failure(&pushed), None, "{kind:?}: left under the old listing");
        assert!(due(&statuses, &pushed), "{kind:?}: the push asks at once");
    }
}
