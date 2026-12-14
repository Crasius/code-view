use cv_runtime::cache::page_cache::pull_request_part;
use cv_runtime::lists::WrittenPart;
use cv_runtime::route::PullRequestKey;
use cv_testkit::{ScratchDir, samples};
use review_core::{
    AutoComplete, Label, MergeStrategy, PullRequestDetail, PullRequestEdit, PullRequestState,
    PullRequestSummary, ReviewThread, ReviewVote, Reviewer, ThreadStatus, UserIdentity,
};

use super::change::Outcome;
use super::{Added, Answer, Effect, Writes, Written, record};
use crate::{Services, person};

const CONNECTION: &str = "gh";

fn key(number: u64) -> PullRequestKey {
    PullRequestKey { connection_id: CONNECTION.into(), repository_key: "acme/app".into(), number }
}

fn me() -> UserIdentity {
    person("1", "ada")
}

fn reviewer(identity: UserIdentity, vote: ReviewVote) -> Reviewer {
    Reviewer { identity, vote, is_required: false, is_group: false }
}

fn label(name: &str) -> Label {
    Label { name: name.into(), color: None, description: None }
}

fn row(number: u64) -> PullRequestSummary {
    PullRequestSummary {
        author: person("2", "ana"),
        labels: vec![label("bug")],
        reviewers: vec![reviewer(person("3", "bea"), ReviewVote::Approved)],
        ..samples::summary("acme/app", number)
    }
}

fn detail(number: u64) -> PullRequestDetail {
    PullRequestDetail { summary: row(number), ..samples::detail("acme/app", number) }
}

fn thread(id: &str) -> ReviewThread {
    samples::thread(id, ThreadStatus::Active, None, Vec::new())
}

/// A host answer asked for at `asked_at`.
fn host(asked_at: f64) -> Answer {
    Answer::Host { asked_at }
}

fn logged(writes: &mut Writes, number: u64, effect: Effect, at: f64) {
    assert!(writes.logged_for_test(&key(number), effect, Some(me()), at), "logged");
}

/// The write `writes` logged last, as `record` hands it to the lists.
fn last(writes: &Writes) -> &Written {
    writes.log.last().expect("a write is logged")
}

#[test]
fn a_merge_changes_the_remembered_detail_at_once() {
    let dir = ScratchDir::new("writes-merge-cache");
    let paths = dir.app_paths();
    let mut services =
        Services::new(egui::Context::default(), paths, cv_providers::create_provider);
    let storage_key = key(7).storage_key();
    let part = |name: &str| pull_request_part(&storage_key, name);
    services.cache.put(&part("detail"), detail(7), 0.0);
    services.cache.put(&part("threads"), vec![thread("t1")], 0.0);

    assert!(record(&mut services, &key(7), Effect::State(PullRequestState::Merged), None));

    let cache = &mut services.cache;
    let shown: PullRequestDetail = cache.get(&part("detail")).unwrap();
    assert_eq!(shown.summary.state, PullRequestState::Merged);
    assert!(cache.is_stale(&part("detail"), 0.0), "a reopened page asks the host again");

    // A detail asked for before the merge cannot show it and stays out.
    cache.put(&part("detail"), detail(7), -1.0);
    let shown: PullRequestDetail = cache.get(&part("detail")).unwrap();
    assert_eq!(shown.summary.state, PullRequestState::Merged);
}

#[test]
fn a_detail_that_lags_gets_the_merge_until_one_confirms_it() {
    let mut writes = Writes::default();
    logged(&mut writes, 7, Effect::State(PullRequestState::Merged), 10.0);

    let mut stale = detail(7);
    assert!(writes.settle_detail(&key(7), &mut stale, host(11.0), 11.0));
    assert_eq!(stale.summary.state, PullRequestState::Merged, "the host has not caught up");
    let mut other = detail(8);
    assert!(!writes.settle_detail(&key(8), &mut other, host(11.0), 11.0), "another pull request");

    let mut confirmed = detail(7);
    confirmed.summary.state = PullRequestState::Merged;
    assert!(!writes.settle_detail(&key(7), &mut confirmed, host(12.0), 12.0));
    let mut later = detail(7);
    assert!(!writes.settle_detail(&key(7), &mut later, host(13.0), 13.0), "retired once confirmed");
    assert_eq!(later.summary.state, PullRequestState::Open);
}

#[test]
fn a_reload_by_hand_takes_the_hosts_word_for_the_page() {
    let mut writes = Writes::default();
    logged(&mut writes, 7, Effect::Draft(true), 10.0);
    writes.reloaded_by_hand(&key(7));
    let mut answer = detail(7);
    assert!(!writes.settle_detail(&key(7), &mut answer, host(11.0), 11.0));
    assert!(!answer.summary.is_draft);
}

#[test]
fn a_later_write_of_the_same_thing_replaces_the_earlier_one() {
    let mut writes = Writes::default();
    logged(&mut writes, 7, Effect::State(PullRequestState::Closed), 10.0);
    logged(&mut writes, 7, Effect::State(PullRequestState::Open), 11.0);
    logged(&mut writes, 7, Effect::Draft(true), 12.0);
    let mut answer = detail(7);
    answer.summary.state = PullRequestState::Closed;
    writes.settle_detail(&key(7), &mut answer, host(13.0), 13.0);
    assert_eq!(answer.summary.state, PullRequestState::Open, "reopened after the close");
    assert!(answer.summary.is_draft, "a draft is no state: both apply");
}

#[test]
fn an_edit_shows_until_the_host_confirms_every_part_it_changed() {
    let mut writes = Writes::default();
    let edit = PullRequestEdit {
        title: Some("New title".into()),
        description: Some("New body".into()),
        target_branch: Some("release".into()),
    };
    logged(&mut writes, 7, Effect::Edited(edit), 10.0);

    let mut stale = detail(7);
    assert!(writes.settle_detail(&key(7), &mut stale, host(11.0), 11.0));
    assert_eq!(
        (stale.summary.title.as_str(), stale.description.as_str()),
        ("New title", "New body"),
        "the host has not caught up"
    );
    assert_eq!(stale.summary.target_branch, "release");

    let mut partly = detail(7);
    partly.summary.title = "New title".into();
    assert!(writes.settle_detail(&key(7), &mut partly, host(12.0), 12.0), "target still lags");
    assert_eq!(partly.summary.target_branch, "release");

    let mut confirmed = detail(7);
    confirmed.summary.title = "New title".into();
    confirmed.description = "New body".into();
    confirmed.summary.target_branch = "release".into();
    assert!(!writes.settle_detail(&key(7), &mut confirmed, host(13.0), 13.0));
}

#[test]
fn a_later_edit_keeps_the_parts_an_earlier_one_set_alone() {
    let mut writes = Writes::default();
    let target = PullRequestEdit { target_branch: Some("release".into()), ..Default::default() };
    let title = PullRequestEdit { title: Some("Second".into()), ..Default::default() };
    logged(&mut writes, 7, Effect::Edited(target), 10.0);
    logged(&mut writes, 7, Effect::Edited(title), 11.0);
    let mut answer = detail(7);
    writes.settle_detail(&key(7), &mut answer, host(12.0), 12.0);
    assert_eq!(answer.summary.title, "Second");
    assert_eq!(answer.summary.target_branch, "release", "the first edit still applies");
}

#[test]
fn my_vote_shows_as_my_reviewer_entry_and_needs_to_know_me() {
    let mut writes = Writes::default();
    let vote = Effect::Vote(ReviewVote::Approved);
    assert!(!writes.logged_for_test(&key(7), vote.clone(), None, 10.0), "who is me is unknown");
    logged(&mut writes, 7, vote, 10.0);

    let mut answer = detail(7);
    assert!(writes.settle_detail(&key(7), &mut answer, host(11.0), 11.0));
    let mine: Vec<(&str, ReviewVote)> = answer
        .summary
        .reviewers
        .iter()
        .map(|reviewer| (reviewer.identity.id.as_str(), reviewer.vote))
        .collect();
    assert_eq!(mine, [("3", ReviewVote::Approved), ("1", ReviewVote::Approved)], "voting adds me");

    logged(&mut writes, 7, Effect::Vote(ReviewVote::ChangesRequested), 12.0);
    let mut listed = row(7);
    listed.reviewers.push(reviewer(person("other-org", "ADA"), ReviewVote::Approved));
    let written = last(&writes);
    assert!(written.is_for_lists(13.0), "lists take it");
    assert_eq!(written.change.apply_summary(&mut listed), Outcome::Changed);
    assert_eq!(listed.reviewers.len(), 2, "the same person by login, not a second entry");
    assert_eq!(listed.reviewers[1].vote, ReviewVote::ChangesRequested, "the newer vote");

    logged(&mut writes, 8, Effect::Vote(ReviewVote::None), 14.0);
    let mut unvoted = detail(8);
    assert!(!writes.settle_detail(&key(8), &mut unvoted, host(15.0), 15.0), "nothing to reset");
}

#[test]
fn labels_apply_as_a_set_and_confirm_in_any_order() {
    let mut writes = Writes::default();
    logged(&mut writes, 7, Effect::Labels(vec![label("ui"), label("bug")]), 10.0);
    let mut stale = detail(7);
    assert!(writes.settle_detail(&key(7), &mut stale, host(11.0), 11.0));
    let names: Vec<&str> = stale.summary.labels.iter().map(|label| label.name.as_str()).collect();
    assert_eq!(names, ["ui", "bug"]);

    let mut confirmed = detail(7);
    confirmed.summary.labels = vec![label("bug"), label("ui")];
    assert!(!writes.settle_detail(&key(7), &mut confirmed, host(12.0), 12.0), "the host's order");
    let mut later = detail(7);
    assert!(!writes.settle_detail(&key(7), &mut later, host(13.0), 13.0), "retired");
}

#[test]
fn a_removed_reviewer_stays_removed_from_detail_and_rows() {
    let mut writes = Writes::default();
    logged(&mut writes, 7, Effect::ReviewerRemoved("3".into()), 10.0);
    let mut stale = detail(7);
    assert!(writes.settle_detail(&key(7), &mut stale, host(11.0), 11.0));
    assert_eq!(stale.summary.reviewers, [] as [Reviewer; 0]);
    let mut listed = row(7);
    let written = last(&writes);
    assert!(written.is_for_lists(11.0), "lists take it");
    assert_eq!(written.change.apply_summary(&mut listed), Outcome::Changed);
    assert!(listed.reviewers.is_empty(), "the row is kept, without the reviewer");
}

#[test]
fn a_thread_status_applies_to_threads_only() {
    let mut writes = Writes::default();
    let status = ThreadStatus::Resolved;
    logged(&mut writes, 7, Effect::ThreadStatus { thread_id: "t1".into(), status }, 10.0);
    let mut stale = vec![thread("t1"), thread("t2")];
    assert!(writes.settle_threads(&key(7), &mut stale, host(11.0), 11.0));
    let statuses: Vec<ThreadStatus> = stale.iter().map(|thread| thread.status).collect();
    assert_eq!(statuses, [ThreadStatus::Resolved, ThreadStatus::Active]);
    let mut answer = detail(7);
    assert!(!writes.settle_detail(&key(7), &mut answer, host(11.0), 11.0));

    // What is on screen catches up without confirming: the next stale answer still gets it.
    let mut shown = vec![thread("t1")];
    assert!(writes.settle_threads(&key(7), &mut shown, Answer::Shown, 11.0));
    assert!(writes.settle_threads(&key(7), &mut [thread("t1")], host(12.0), 12.0));
}

#[test]
fn a_typed_reviewer_shows_until_the_first_detail_asked_after_the_add() {
    let mut writes = Writes::default();
    logged(&mut writes, 7, Effect::ReviewerAdded(Added::Named("cy@example.com".into())), 10.0);
    let mut early = detail(7);
    assert!(writes.settle_detail(&key(7), &mut early, host(9.0), 11.0), "asked before the add");
    assert_eq!(early.summary.reviewers.len(), 2);

    let mut asked_after = detail(7);
    assert!(!writes.settle_detail(&key(7), &mut asked_after, host(10.5), 11.0));
    assert_eq!(asked_after.summary.reviewers.len(), 1, "the platform's own resolution");
    assert!(!last(&writes).is_for_lists(11.0), "rows skip it");
}

/// Auto-complete shows on the detail at once, named after the signed-in user, until a detail
/// shows it; a cancel takes it away again.
#[test]
fn an_auto_complete_shows_on_the_detail_as_mine_until_the_host_shows_it() {
    let mut writes = Writes::default();
    let squash = AutoComplete { set_by: None, strategy: Some(MergeStrategy::Squash) };
    logged(&mut writes, 7, Effect::AutoComplete(Some(squash)), 10.0);
    let mut stale = detail(7);
    assert!(writes.settle_detail(&key(7), &mut stale, host(11.0), 11.0));
    let shown = stale.auto_complete.expect("set at once");
    assert_eq!((shown.set_by, shown.strategy), (Some(me()), Some(MergeStrategy::Squash)));

    let mut confirmed = detail(7);
    confirmed.auto_complete = Some(AutoComplete {
        set_by: Some(person("9", "host")),
        strategy: Some(MergeStrategy::Squash),
    });
    assert!(!writes.settle_detail(&key(7), &mut confirmed, host(12.0), 12.0));
    assert!(!writes.settle_detail(&key(7), &mut detail(7), host(13.0), 13.0), "retired");

    logged(&mut writes, 7, Effect::AutoComplete(None), 14.0);
    let mut lagging = confirmed;
    assert!(writes.settle_detail(&key(7), &mut lagging, host(15.0), 15.0));
    assert_eq!(lagging.auto_complete, None, "cancelled");
}

/// Each write names what of a list row it changes, so the lists end its overlay only by an answer
/// that can show that part (`cv_runtime::lists`, `rows/overlays.rs`): a vote needs a listing with
/// votes, a reviewer a listing that names reviewers, the rest any listing.
#[test]
fn each_write_names_what_of_a_row_it_changes() {
    let thread = Effect::ThreadStatus { thread_id: "t1".into(), status: ThreadStatus::Resolved };
    let squash = AutoComplete { set_by: None, strategy: Some(MergeStrategy::Squash) };
    let cases = [
        (Effect::State(PullRequestState::Merged), WrittenPart::Row),
        (Effect::Draft(true), WrittenPart::Row),
        (Effect::Labels(vec![label("bug")]), WrittenPart::Row),
        (thread, WrittenPart::Row),
        (Effect::AutoComplete(Some(squash)), WrittenPart::Row),
        (Effect::Vote(ReviewVote::Approved), WrittenPart::Vote),
        (Effect::ReviewerAdded(Added::Me), WrittenPart::Reviewers),
        (Effect::ReviewerRemoved("3".into()), WrittenPart::Reviewers),
    ];
    for (effect, part) in cases {
        let mut writes = Writes::default();
        logged(&mut writes, 7, effect.clone(), 10.0);
        assert_eq!(last(&writes).change.part(), part, "{effect:?}");
    }
}
