//! A repository list's person filter: "Created by" or "Reviewed by" ("Assigned to" where the
//! platform's reviewers are its assignees, GitBucket), and whom. It narrows the
//! rows already loaded instead of asking the host again: a repository's listing is one request
//! per state tab, so another request per person would cost a round trip for every pick, and the
//! loaded rows already name their author and their reviewers.
//!
//! The rows hold the row table's merged copy (`PullRequestSummary::reviewers`), not one listing's
//! answer. Azure DevOps lists every reviewer with their vote, GitLab the assigned reviewers.
//! GitHub's repository listing names only the reviewers still asked for, with or without a token;
//! everyone whose review is in comes from a search that lists the pull request, and stays on the
//! row while the repository listing names the update time the search named them for
//! (`cv_runtime::lists`, `rows/merge.rs`). So while "Reviewed by" names a person, the page's ask
//! names them too ([`reviewed_by`], `ListAsk::reviewed_by`): GitHub plans that person's
//! `reviewed-by:` search beside the repository's listing, and the pull requests they reviewed
//! arrive with every reviewer and vote (`provider-github`, `units.rs`). Without a token GitHub
//! cannot search, and "Reviewed by" finds the pending requests and the reviewers some other search
//! brought. The votes of a row's status (the approvals column) are not read here. The listings
//! reach as far as the host's limits, so the filter narrows those rows, not the repository's whole
//! history. "Created by" asks nothing more: every listing names the author.
//!
//! The choice lives in the settings (`ListFilters::repository_role` and `repository_person`), the
//! same in every repository, like the state tab. "Me" is the signed-in user of each repository's
//! own connection, so it follows the user across platforms.
//!
//! One control sets both (`picker`): a header button that names the filter and opens the role, a
//! search field and the people at once, so role and person are set in one visit. Which entries a
//! search keeps and where the keys move the highlight is plain logic in `choices`. The open list's
//! blocks share one column and one set of slots (`column`); its rows are `line`.

mod choices;
mod column;
mod line;
mod picker;
#[cfg(test)]
mod picker_tests;

use cv_base::theme::style;
use cv_services::self_review::is_same_person;
use cv_widgets::tabs::Segment;
use review_core::listing::ReviewedBy;
use review_core::{ProviderKind, PullRequestSummary, UserIdentity};
use review_store::{ListFilters, ListPerson, PersonRole};

/// The roles, in the open list's segment and in the button's text, as the platform `kind` names
/// them: its reviewers are its assignees on GitBucket, which has no reviews.
fn roles(kind: ProviderKind) -> [Segment<'static, PersonRole>; 2] {
    let reviewed = if kind.reviewers_are_assignees() { "Assigned to" } else { "Reviewed by" };
    [
        Segment::new(PersonRole::CreatedBy, "Created by"),
        Segment::new(PersonRole::ReviewedBy, reviewed),
    ]
}
/// The choice that filters nothing.
const ANYONE: &str = "Anyone";
/// The choice for the signed-in user.
const ME: &str = "Me";

/// The width [`show`] takes after the state tabs.
pub(crate) const WIDTH: f32 = style::SPACE_M + picker::BUTTON_WIDTH;

/// The person filter's button and, while open, its list: "Anyone", "Me" (`me`, the connection's
/// user, when known) and the `known` people, built only while the list is open, in the words of
/// the repository's platform `kind`. True when the user changed the role or the person.
pub(crate) fn show(
    ui: &mut egui::Ui,
    filters: &mut ListFilters,
    me: Option<&UserIdentity>,
    known: impl FnOnce() -> Vec<UserIdentity>,
    kind: ProviderKind,
) -> bool {
    ui.add_space(style::SPACE_M);
    picker::show(ui, filters, me, known, kind)
}

fn role_label(role: PersonRole, kind: ProviderKind) -> &'static str {
    let roles = roles(kind);
    roles
        .iter()
        .find(|segment| segment.value == role)
        .map_or(roles[0].label, |segment| segment.label)
}

fn person_label(person: Option<&ListPerson>) -> &str {
    match person {
        None => ANYONE,
        Some(ListPerson::Me) => ME,
        Some(ListPerson::Someone { display_name, .. }) => display_name,
    }
}

/// What the button says while a person is chosen: "Created by Ada Lovelace", "Reviewed by Me".
fn summary(filters: &ListFilters, kind: ProviderKind) -> Option<String> {
    let person = filters.repository_person.as_ref()?;
    let role = role_label(filters.repository_role, kind);
    Some(format!("{role} {}", person_label(Some(person))))
}

fn someone(identity: UserIdentity) -> ListPerson {
    let UserIdentity { id, display_name, login, .. } = identity;
    ListPerson::Someone { id, login, display_name }
}

/// The people `rows` name, authors and reviewers (not reviewer groups), each once and without
/// `me`, by display name.
pub(crate) fn known<'a>(
    rows: impl IntoIterator<Item = &'a PullRequestSummary>,
    me: Option<&UserIdentity>,
) -> Vec<UserIdentity> {
    let mut people: Vec<UserIdentity> = Vec::new();
    for row in rows {
        let reviewers = row.reviewers.iter().filter(|reviewer| !reviewer.is_group);
        for identity in
            std::iter::once(&row.author).chain(reviewers.map(|reviewer| &reviewer.identity))
        {
            let is_me = me.is_some_and(|me| is_same_person(identity, me));
            let is_known = people.iter().any(|person| is_same_person(identity, person));
            if !is_me && !is_known && !identity.display_name.is_empty() {
                people.push(identity.clone());
            }
        }
    }
    people.sort_by_cached_key(|person| (person.display_name.to_lowercase(), person.id.clone()));
    people
}

/// The person the repository pages' ask names (`ListAsk::reviewed_by`): the filter's person while
/// the role is "Reviewed by", by login or as the signed-in user; `None` for "Created by", for
/// anyone, and for a person the host knows by no login (an id alone cannot be searched).
pub(crate) fn reviewed_by(filters: &ListFilters) -> Option<ReviewedBy> {
    if filters.repository_role != PersonRole::ReviewedBy {
        return None;
    }
    match filters.repository_person.as_ref()? {
        ListPerson::Me => Some(ReviewedBy::Me),
        ListPerson::Someone { login, .. } => {
            login.clone().filter(|login| !login.is_empty()).map(ReviewedBy::Login)
        }
    }
}

/// The saved person filter of one repository list, with "Me" resolved for its connection.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PersonMatch {
    role: PersonRole,
    /// `None` while "Me" is not known on the connection: no row matches then.
    person: Option<UserIdentity>,
}

impl PersonMatch {
    /// The filter of `filters`, `None` while it shows anyone; `me` is the connection's user.
    pub(crate) fn of(filters: &ListFilters, me: Option<UserIdentity>) -> Option<Self> {
        let person = match filters.repository_person.as_ref()? {
            ListPerson::Me => me,
            ListPerson::Someone { id, login, display_name } => Some(UserIdentity {
                id: id.clone(),
                display_name: display_name.clone(),
                login: login.clone(),
                avatar_url: None,
            }),
        };
        Some(Self { role: filters.repository_role, person })
    }

    pub(crate) fn matches(&self, pull_request: &PullRequestSummary) -> bool {
        let Some(person) = &self.person else {
            return false;
        };
        match self.role {
            PersonRole::CreatedBy => is_same_person(&pull_request.author, person),
            PersonRole::ReviewedBy => pull_request
                .reviewers
                .iter()
                .any(|reviewer| !reviewer.is_group && is_same_person(&reviewer.identity, person)),
        }
    }

    /// Why a list that has rows shows none of them.
    pub(crate) fn empty_note(&self) -> String {
        let Some(person) = &self.person else {
            return "Not known yet who you are on this connection.".to_owned();
        };
        let role = match self.role {
            PersonRole::CreatedBy => "created",
            PersonRole::ReviewedBy => "reviewed",
        };
        format!("No pull requests {role} by {} here.", person.display_name)
    }
}

#[cfg(test)]
mod tests {
    use cv_testkit::samples;
    use review_core::listing::ReviewedBy;
    use review_core::{ReviewVote, Reviewer, UserIdentity};
    use review_store::{ListFilters, ListPerson, PersonRole};

    use super::{PersonMatch, known, reviewed_by};
    use crate::pull_request_list::list_rows::tests::row;

    fn person(id: &str, name: &str) -> UserIdentity {
        UserIdentity {
            id: id.to_owned(),
            display_name: name.to_owned(),
            login: Some(name.to_lowercase()),
            avatar_url: None,
        }
    }

    fn reviewer(identity: UserIdentity, is_group: bool) -> Reviewer {
        Reviewer { identity, vote: ReviewVote::None, is_required: false, is_group }
    }

    fn filters(role: PersonRole, person: Option<ListPerson>) -> ListFilters {
        ListFilters { repository_role: role, repository_person: person, ..ListFilters::default() }
    }

    fn someone(identity: &UserIdentity) -> ListPerson {
        ListPerson::Someone {
            id: identity.id.clone(),
            login: identity.login.clone(),
            display_name: identity.display_name.clone(),
        }
    }

    #[test]
    fn known_people_are_authors_and_reviewers_once_by_name_without_me_or_groups() {
        let (ada, bob, me) = (person("1", "ada"), person("2", "Bob"), person("9", "Me Myself"));
        let mut first = row(1);
        first.author = bob;
        first.reviewers = vec![reviewer(ada.clone(), false), reviewer(person("7", "Team"), true)];
        let mut second = row(2);
        second.author = me.clone();
        // Another id with the same login: Azure DevOps ids differ per organization.
        second.reviewers = vec![reviewer(UserIdentity { id: "1b".into(), ..ada }, false)];
        let names: Vec<String> = known([&first, &second], Some(&me))
            .into_iter()
            .map(|person| person.display_name)
            .collect();
        assert_eq!(names, ["ada", "Bob"]);
    }

    #[test]
    fn the_filter_narrows_to_the_role_of_the_person() {
        let (ada, bob) = (person("1", "Ada"), person("2", "Bob"));
        let mut by_ada = row(1);
        by_ada.author = ada.clone();
        by_ada.reviewers = vec![reviewer(bob.clone(), false)];
        let mut by_bob = row(2);
        by_bob.author = bob.clone();
        let numbers = |filter: &PersonMatch| -> Vec<u64> {
            [&by_ada, &by_bob]
                .into_iter()
                .filter(|row| filter.matches(row))
                .map(|row| row.number)
                .collect()
        };
        let created = PersonMatch::of(&filters(PersonRole::CreatedBy, Some(someone(&bob))), None);
        assert_eq!(numbers(&created.expect("a person is chosen")), [2]);
        let reviewed = PersonMatch::of(&filters(PersonRole::ReviewedBy, Some(someone(&bob))), None);
        assert_eq!(numbers(&reviewed.expect("a person is chosen")), [1]);
        let me = PersonMatch::of(&filters(PersonRole::CreatedBy, Some(ListPerson::Me)), Some(ada));
        assert_eq!(numbers(&me.expect("a person is chosen")), [1], "me is the connection's user");
        assert_eq!(PersonMatch::of(&filters(PersonRole::ReviewedBy, None), None), None, "anyone");
    }

    #[test]
    fn the_ask_names_the_reviewer_only_under_reviewed_by() {
        let ada = someone(&person("1", "Ada"));
        let reviewed = |person| reviewed_by(&filters(PersonRole::ReviewedBy, person));
        assert_eq!(reviewed(Some(ada.clone())), Some(ReviewedBy::Login("ada".to_owned())));
        assert_eq!(reviewed(Some(ListPerson::Me)), Some(ReviewedBy::Me));
        assert_eq!(reviewed(None), None, "anyone");
        let by_id = ListPerson::Someone { id: "7".into(), login: None, display_name: "Bo".into() };
        assert_eq!(reviewed(Some(by_id)), None, "an id alone cannot be searched");
        assert_eq!(reviewed_by(&filters(PersonRole::CreatedBy, Some(ada))), None, "created by");
    }

    #[test]
    fn me_unknown_on_the_connection_matches_nothing() {
        let unknown = PersonMatch::of(&filters(PersonRole::CreatedBy, Some(ListPerson::Me)), None)
            .expect("a person is chosen");
        let mut mine = row(1);
        mine.author = samples::author();
        assert!(!unknown.matches(&mine));
    }
}
