//! The repository page's "Reviewed by" filter (`ListAsk::reviewed_by`): the person's
//! `reviewed-by:` search beside the repository's REST listing, and nothing more for any other
//! filter.

use review_core::listing::{ListAsk, ReviewedBy};
use review_core::{Provider, PullRequestScope, ReviewVote, StateFilter};
use serde_json::json;
use wiremock::MockServer;

use super::{TOKEN, answer, graphql, ids, in_repository, offline, provider, query, results, unit};

/// The repository page of `acme/app` in `state`, filtered to `reviewed_by`.
fn page(state: StateFilter, reviewed_by: Option<ReviewedBy>) -> ListAsk {
    ListAsk { state, reviewed_by, ..in_repository("acme/app", PullRequestScope::Repository) }
}

/// Regression (owner's report: "Reviewed by" on a GitHub repository page missed most reviews):
/// the page's plan named the REST listing alone, whose rows name only the pending requests, so a
/// pull request whose review was in matched only while some search had named it. Under "Reviewed
/// by" the plan adds the person's search; the user is `@me`, in every state.
#[test]
fn reviewed_by_adds_the_persons_search_to_the_repository_page() {
    let provider = offline(Some(TOKEN), &[]);
    let ada = Some(ReviewedBy::Login("ada".to_owned()));
    let listed = provider.list_units(&page(StateFilter::Open, ada));
    assert_eq!(ids(&listed.units), ["repo:acme/app:open", "repo:acme/app:reviewed-by:ada:open"]);
    let search = &listed.units[1];
    assert_eq!(search.repository.as_deref(), Some("acme/app"));
    assert_eq!(search.reports.reviewers, review_core::listing::ReviewerReport::WithVotes);
    assert_eq!(search.rank, listed.units[0].rank, "one rank for the page's units");
    for state in [StateFilter::Merged, StateFilter::Closed, StateFilter::All] {
        let listed = provider.list_units(&page(state, Some(ReviewedBy::Me)));
        let mine = format!("repo:acme/app:reviewed-by:@me:{}", state.name());
        assert_eq!(ids(&listed.units)[1], mine);
    }
}

/// "Created by" and "Anyone" ask no person, a role list of a star reads no reviewer, and without a
/// token the search is closed: each plan is the one before the filter existed.
#[test]
fn other_filters_plan_the_repository_page_as_before() {
    let ada = Some(ReviewedBy::Login("ada".to_owned()));
    for token in [Some(TOKEN), None] {
        let provider = offline(token, &[]);
        let anyone = provider.list_units(&page(StateFilter::Open, None));
        assert_eq!(ids(&anyone.units), ["repo:acme/app:open"], "{token:?}");
        let star = ListAsk {
            repositories: vec!["acme/app".to_owned()],
            reviewed_by: ada.clone(),
            ..query(PullRequestScope::Visible)
        };
        assert_eq!(ids(&provider.list_units(&star).units), ["repo:acme/app:open"], "{token:?}");
    }
    let without_token = offline(None, &[]).list_units(&page(StateFilter::Open, ada));
    assert_eq!(ids(&without_token.units), ["repo:acme/app:open"]);
}

/// The person's unit searches `reviewed-by:{login}` in the repository with the full node: its rows
/// name the reviewer whose review is in, with the vote, though no request is pending.
#[tokio::test]
async fn the_reviewed_by_unit_searches_the_persons_reviews() {
    let server = MockServer::start().await;
    let mut reviewed = super::node("acme/app", 7, "2026-10-01T10:00:00Z", None);
    reviewed["latestOpinionatedReviews"] = json!({ "nodes": [
        { "state": "APPROVED", "author": { "login": "ada", "databaseId": 5, "name": "Ada" } }
    ] });
    graphql(r#""q":"is:pr is:open reviewed-by:ada repo:acme/app sort:updated""#)
        .respond_with(results(&[reviewed]))
        .expect(1)
        .mount(&server)
        .await;
    let provider = provider(&server, &[], Some(TOKEN));
    let ask = page(StateFilter::Open, Some(ReviewedBy::Login("ada".to_owned())));
    let search = unit(&provider, &ask, "repo:acme/app:reviewed-by:ada:open");
    let rows = answer(&provider, review_core::listing::UnitRequest::full(search))
        .await
        .expect("the search answers")
        .rows;
    let [row] = rows.as_slice() else {
        panic!("one row: {rows:?}");
    };
    let reviewer = row.reviewers.first().expect("the reviewer whose review is in");
    assert_eq!(reviewer.identity.login.as_deref(), Some("ada"));
    assert_eq!((reviewer.identity.id.as_str(), reviewer.vote), ("5", ReviewVote::Approved));
}
