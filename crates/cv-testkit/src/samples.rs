//! Model values for tests, one constructor per type: a test sets the fields its assertions read by
//! struct update (`PullRequestSummary { title: "…".into(), ..samples::summary("acme/app", 7) }`)
//! and leaves the rest here, so a new field of a model type edits this file instead of every test
//! that builds one.
//!
//! No `person`: the crates' person helpers differ in their login rules on purpose, and
//! `UserIdentity` derives `Default`.
//!
//! The generators ([`owners`], [`repositories`], [`pull_requests`]) build a large account for the
//! scripted hosts: owners × repositories × pull requests with stable keys, numbers, authors and
//! update times, so a test can name "the 3 newest of repository 17" without reading them back.

use std::time::Duration;

use review_core::{
    Connection, DiffStat, MergeStatus, ProviderKind, PullRequestDetail, PullRequestState,
    PullRequestSummary, ReviewThread, ThreadAnchor, ThreadComment, ThreadStatus, UserIdentity,
    WallTime,
};

/// Open, not a draft, by [`author`], `feature/{number}` into `main`, created 2026-10-16 09:30 UTC,
/// titled "Change {number}"; `repository_name` is the key's last segment; everything else empty or `None`.
pub fn summary(repository_key: &str, number: u64) -> PullRequestSummary {
    PullRequestSummary {
        repository_key: repository_key.to_owned(),
        repository_name: repository_key.rsplit('/').next().unwrap_or(repository_key).to_owned(),
        number,
        title: format!("Change {number}"),
        author: author(),
        state: PullRequestState::Open,
        is_draft: false,
        source_branch: format!("feature/{number}"),
        target_branch: "main".to_owned(),
        created_at: time::macros::datetime!(2026-10-16 09:30 UTC),
        updated_at: None,
        web_url: String::new(),
        labels: Vec::new(),
        reviewers: Vec::new(),
        checks: None,
        diff_stat: DiffStat::default(),
        head_sha: None,
        target_sha: None,
    }
}

/// [`summary`] as a detail: head "a" x 40, target "b" x 40, mergeable, no description, no fetch refs.
pub fn detail(repository_key: &str, number: u64) -> PullRequestDetail {
    PullRequestDetail {
        summary: summary(repository_key, number),
        description: String::new(),
        target_sha: "b".repeat(40),
        head_sha: "a".repeat(40),
        merge_status: MergeStatus::Mergeable,
        git_fetch_refs: Vec::new(),
        closed_at: None,
        auto_complete: None,
    }
}

/// A connection named after its id, without organizations or token.
pub fn connection(id: &str, kind: ProviderKind, base_url: &str) -> Connection {
    Connection {
        id: id.to_owned(),
        name: id.to_owned(),
        kind,
        base_url: base_url.to_owned(),
        organizations: Vec::new(),
        token: None,
        password: None,
    }
}

/// A thread a user wrote, current, with no origin, that the user may reply to and resolve.
pub fn thread(
    id: &str,
    status: ThreadStatus,
    anchor: Option<ThreadAnchor>,
    comments: Vec<ThreadComment>,
) -> ReviewThread {
    ReviewThread {
        id: id.to_owned(),
        status,
        anchor,
        is_outdated: false,
        origin: None,
        is_system: false,
        can_reply: true,
        can_resolve: true,
        comments,
    }
}

/// Ada Lovelace (id "1", login "ada"): the author of every sample, and the user a
/// [`Script`](crate::provider::Script) signs in.
pub fn author() -> UserIdentity {
    UserIdentity {
        id: "1".to_owned(),
        display_name: "Ada Lovelace".to_owned(),
        login: Some("ada".to_owned()),
        avatar_url: None,
    }
}

/// The logins and names [`pull_requests`] gives its authors in turn, [`author`] first: the login
/// at index `i` has the id `i + 1`.
pub const AUTHORS: [(&str, &str); 4] = [
    ("ada", "Ada Lovelace"),
    ("grace", "Grace Hopper"),
    ("alan", "Alan Turing"),
    ("edsger", "Edsger Dijkstra"),
];

/// How much older each next pull request of [`pull_requests`] is.
pub const PULL_REQUEST_SPACING: Duration = Duration::from_hours(6);

/// How long before its update [`pull_requests`] creates a pull request.
const OPEN_FOR: Duration = Duration::from_hours(48);

/// `count` owners, `org-01` to `org-{count}`: invented names, in that order.
pub fn owners(count: usize) -> Vec<String> {
    (1..=count).map(|index| format!("org-{index:02}")).collect()
}

/// `count` repository keys of `owner`, `{owner}/repo-01` to `{owner}/repo-{count}`, in that order.
pub fn repositories(owner: &str, count: usize) -> Vec<String> {
    (1..=count).map(|index| format!("{owner}/repo-{index:02}")).collect()
}

/// `count` open pull requests of `repository`, newest first: the first was updated at `newest`,
/// each next one [`PULL_REQUEST_SPACING`] earlier, each created two days before its update. The
/// numbers count down from `count`, so the newest has the highest; "Change {number} of
/// {repository}" by the [`AUTHORS`] in turn (number 1 by Ada); [`summary`] for everything else.
pub fn pull_requests(repository: &str, count: usize, newest: WallTime) -> Vec<PullRequestSummary> {
    let spacing = i64::try_from(PULL_REQUEST_SPACING.as_millis()).expect("hours fit");
    let open_for = i64::try_from(OPEN_FOR.as_millis()).expect("days fit");
    (0..count)
        .map(|age| {
            let number = u64::try_from(count - age).expect("a count fits u64");
            let older = i64::try_from(age).expect("a count fits i64") * spacing;
            let updated = WallTime::from_unix_millis(newest.unix_millis() - older);
            let created = WallTime::from_unix_millis(updated.unix_millis() - open_for);
            PullRequestSummary {
                title: format!("Change {number} of {repository}"),
                author: author_of(number),
                created_at: created.to_date_time().expect("a time in range"),
                updated_at: updated.to_date_time(),
                ..summary(repository, number)
            }
        })
        .collect()
}

/// The [`AUTHORS`] entry pull request `number` takes, as an identity.
fn author_of(number: u64) -> UserIdentity {
    let count = u64::try_from(AUTHORS.len()).expect("a few authors");
    let index = usize::try_from((number - 1) % count).expect("below the author count");
    let (login, name) = AUTHORS[index];
    UserIdentity {
        id: (index + 1).to_string(),
        display_name: name.to_owned(),
        login: Some(login.to_owned()),
        avatar_url: None,
    }
}
