//! Live read against bitbucket.org, for what only the real host answers: the access check, a
//! repository's list, how long the pull request's commit ids are, the shape of a pipeline's own
//! commit status (key and url against the pipeline's uuid and build number, `pipelines.rs`) and
//! whether steps carry a `name` (`dto.rs`). Reads only; ignored by default. Provider crates depend
//! on review-core alone, so the token comes from the environment, never from the app's store, and
//! is never printed:
//! `BITBUCKET_LIVE_TOKEN=… BITBUCKET_LIVE_REPO=workspace/repo cargo test -p provider-bitbucket --test api live -- --ignored --nocapture`
//!
//! It calls no `allow_real_network`: this crate's tests build their client with
//! `http::build_client()`, not through `cv_testkit`, so there is no hermetic guard to lift.

use provider_bitbucket::BitbucketProvider;
use review_core::listing::{ListAsk, UnitRequest};
use review_core::{Connection, Provider, ProviderKind, PullRequestScope, StateFilter, http};

#[tokio::test]
#[ignore = "reads bitbucket.org with a token from the environment; run with --ignored"]
async fn a_repository_lists_and_its_pull_request_reads() {
    let (Ok(token), Ok(repo)) =
        (std::env::var("BITBUCKET_LIVE_TOKEN"), std::env::var("BITBUCKET_LIVE_REPO"))
    else {
        println!("BITBUCKET_LIVE_TOKEN and BITBUCKET_LIVE_REPO name the token and the repository");
        return;
    };
    let connection = Connection {
        id: "bitbucket-live".to_owned(),
        name: "bitbucket.org".to_owned(),
        kind: ProviderKind::Bitbucket,
        base_url: "https://bitbucket.org".to_owned(),
        organizations: Vec::new(),
        token: Some(token),
        password: None,
    };
    let provider = BitbucketProvider::new(connection, http::build_client());

    let report = provider.inspect_access().await.expect("the access check");
    for check in &report.checks {
        println!("{:?}: {:?} ({})", check.feature, check.access, check.detail);
    }

    let ask = ListAsk {
        scope: PullRequestScope::Repository,
        state: StateFilter::All,
        repository: Some(repo.clone()),
        repositories: Vec::new(),
        reviewed_by: None,
    };
    let units = provider.list_units(&ask).units;
    let answers =
        provider.load_units(&units.into_iter().map(UnitRequest::full).collect::<Vec<_>>()).await;
    let rows = answers[0].outcome.as_ref().expect("the repository lists");
    println!("{} rows, truncated {:?}", rows.rows.len(), rows.truncated);
    let Some(row) = rows.rows.first() else {
        return;
    };

    let detail = provider.pull_request(&repo, row.number).await.expect("the detail");
    println!(
        "#{}: head id {} characters, merge state {:?}, refs {:?}",
        row.number,
        detail.head_sha.len(),
        detail.merge_status,
        detail.git_fetch_refs
    );
    let threads = provider.threads(&repo, row.number).await.expect("the threads");
    println!("{} threads", threads.len());
    let runs = provider.pipeline_runs(&repo, row.number).await.expect("the runs");
    for run in &runs {
        println!("run {} '{}' {:?} {:?}", run.id, run.name, run.status, run.web_url);
    }
    if let Some(pipeline) = runs.iter().find(|run| run.has_jobs) {
        let jobs = provider.pipeline_jobs(&repo, row.number, &pipeline.id).await.expect("jobs");
        for job in &jobs {
            println!("step '{}' {:?}", job.name, job.status);
        }
    }
}
