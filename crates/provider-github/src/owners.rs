//! Connection owners are organizations or users; the kind decides REST paths and search qualifiers.
//!
//! The reach of a connection that shows everything: the signed-in user and the organizations
//! `GET /user/orgs` lists, looked up at most once per [`REACH_TTL`]. That listing needs the
//! `read:org` or `user` scope of a classic or OAuth token (documented: "this API requires at least user
//! or read:org scope for OAuth app tokens and personal access tokens (classic)", "Requests with
//! insufficient scope will receive a 403 Forbidden response") and lists nothing for a fine-grained
//! token (documented: "Requests using a fine-grained access token will receive a 200 Success response
//! with an empty list", REST "List organizations for the authenticated user"). Both leave the
//! organizations unknown, not empty: the reach lists the own account and says why the others are
//! missing, with the way out ([`Reach::problem`]).

use std::time::Duration;

use reqwest::Method;
use reqwest::header::LINK;
use review_core::{AccessProblem, ProblemAction, ProviderError, Result, http};
use serde::Deserialize;
use urlencoding::encode;

use crate::client::{GitHubClient, PER_PAGE};
use crate::dto::user::UserDto;
use crate::sso::{self, Blocked};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnerKind {
    Organization,
    User,
}

#[derive(Debug, Deserialize)]
struct OwnerDto {
    #[serde(rename = "type")]
    kind: String,
}

impl OwnerKind {
    fn from_type(kind: &str) -> Self {
        if kind.eq_ignore_ascii_case("Organization") {
            OwnerKind::Organization
        } else {
            OwnerKind::User
        }
    }

    /// `org:` or `user:` qualifier for issue search.
    pub(crate) fn search_qualifier(self, owner: &str) -> String {
        match self {
            OwnerKind::Organization => format!("org:{owner}"),
            OwnerKind::User => format!("user:{owner}"),
        }
    }

    pub(crate) fn repositories_path(self, owner: &str) -> String {
        match self {
            OwnerKind::Organization => format!("/orgs/{}/repos", encode(owner)),
            OwnerKind::User => format!("/users/{}/repos", encode(owner)),
        }
    }
}

/// Looks the owner up once per connection: `GET /users/{owner}` answers for organizations too
/// (not tested here; the release before the list units looked owners up the same way). Loads
/// that ask at the same time share one lookup; a failed one is asked again by the next load.
pub(crate) async fn owner_kind(client: &GitHubClient, owner: &str) -> Result<OwnerKind> {
    let cell = client.owner_kind_cell(owner);
    let kind = cell
        .get_or_try_init(|| async {
            let dto: OwnerDto = client.get_json(&format!("/users/{}", encode(owner))).await?;
            Ok::<_, ProviderError>(OwnerKind::from_type(&dto.kind))
        })
        .await?;
    Ok(*kind)
}

/// The signed-in user and the organizations the token sees: the owners of a connection that shows
/// everything ("Everything this token can see" leaves [`review_core::Connection::organizations`] empty).
#[derive(Debug, Clone)]
pub(crate) struct Reach {
    pub login: String,
    pub organizations: Vec<String>,
    /// Organizations GitHub left out of `/user/orgs` because the token lacks their SAML SSO.
    pub blocked: Vec<Blocked>,
    /// Why `/user/orgs` could not list the organizations; `None` when it did.
    pub unlisted: Option<Unlisted>,
}

/// Why the token's organizations are unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unlisted {
    /// A classic or OAuth token without `read:org` or `user`: 403.
    MissingScope,
    /// A fine-grained token: an empty list whatever it can see.
    FineGrained,
}

impl Reach {
    /// What the reach could not see: organizations it could not list, else those single sign-on
    /// hid without a name of their own (a named one has its own unit, which says it).
    pub(crate) fn problem(&self, client: &GitHubClient) -> Option<AccessProblem> {
        let connection = client.connection();
        let web = connection.base_url().trim_end_matches('/');
        let no_scope = "Your organizations can't be listed: the token lacks the read:org scope.";
        match self.unlisted {
            // A GitHub CLI token is not changed on the token page (`sso.rs`): `gh` adds the scope.
            Some(Unlisted::MissingScope) if sso::is_oauth_token(connection) => Some(AccessProblem {
                status: 403,
                credential: review_core::Credential::Token,
                title: no_scope.to_owned(),
                fix: "Run gh auth refresh -s read:org in a terminal, then choose Fix token and Use \
                      my GitHub CLI sign-in again, or name the organizations in the connection's \
                      owners."
                    .to_owned(),
                actions: Vec::new(),
            }),
            Some(Unlisted::MissingScope) => Some(AccessProblem {
                status: 403,
                credential: review_core::Credential::Token,
                title: no_scope.to_owned(),
                fix: "Add the read:org scope to the token on its page, or name the organizations \
                      in the connection's owners."
                    .to_owned(),
                actions: vec![ProblemAction {
                    label: "Add read:org".to_owned(),
                    url: format!("{web}/settings/tokens"),
                    organization: None,
                }],
            }),
            Some(Unlisted::FineGrained) => Some(AccessProblem {
                status: 403,
                credential: review_core::Credential::Token,
                title: "A fine-grained token can't list your organizations.".to_owned(),
                fix: "Name the token's organization in the connection's owners with Fix.".to_owned(),
                actions: Vec::new(),
            }),
            None => {
                let unnamed: Vec<Blocked> =
                    self.blocked.iter().filter(|blocked| blocked.login.is_none()).cloned().collect();
                sso::problem(connection, &unnamed)
            }
        }
    }
}

/// A fine-grained personal access token: (documented) "About authentication to GitHub", GitHub's token
/// formats, `github_pat_`.
fn is_fine_grained(client: &GitHubClient) -> bool {
    client.connection().token().is_some_and(|token| token.starts_with("github_pat_"))
}

#[derive(Deserialize)]
struct OrganizationDto {
    login: String,
}

/// How long a [`reach`] lookup is reused: our own number. Also while an organization is blocked by
/// SSO, so a blocked organization costs no lookup on each refresh; an authorization shows within
/// this time.
pub(crate) const REACH_TTL: Duration = Duration::from_secs(600);

/// [`Reach`], looked up at most once per [`REACH_TTL`] and provider (`GET /user`, every page of
/// `GET /user/orgs`, `GET /organizations/{id}` for a blocked one). The client's first lookup takes
/// the user the client remembers (the `login` unit or the current user read it), and sends no
/// `GET /user`; a refresh of an expired reach reads it again, so the remembered user stays fresh.
pub(crate) async fn reach(client: &GitHubClient) -> Result<Reach> {
    let mut cached = client.reach_cache().lock().await;
    if let Some((_, reach)) = cached
        .as_ref()
        .filter(|(at, _)| review_core::clock::now().saturating_duration_since(*at) < REACH_TTL)
    {
        return Ok(reach.clone());
    }
    let known = cached.is_none().then(|| client.login()).flatten();
    let fresh = look_up_reach(client, known).await?;
    *cached = Some((review_core::clock::now(), fresh.clone()));
    Ok(fresh)
}

/// The signed-in user's login: known from an earlier answer, else `GET /user`.
pub(crate) async fn login(client: &GitHubClient) -> Result<String> {
    if let Some(login) = client.login() {
        return Ok(login);
    }
    read_login(client).await
}

/// `GET /user`: the signed-in user's login, remembered with the user (`remember_user`).
async fn read_login(client: &GitHubClient) -> Result<String> {
    let user: UserDto = client.get_json("/user").await?;
    client.remember_user(&user);
    Ok(user.login)
}

/// The reach, with the login `known` from the client's memory or else read.
async fn look_up_reach(client: &GitHubClient, known: Option<String>) -> Result<Reach> {
    let login = match known {
        Some(login) => login,
        None => read_login(client).await?,
    };
    let (organizations, blocked_ids, unlisted) = match organizations(client).await {
        Ok((found, _)) if found.is_empty() && is_fine_grained(client) => {
            (found, Vec::new(), Some(Unlisted::FineGrained))
        }
        Ok((found, blocked)) => (found, blocked, None),
        // A classic token without `read:org` or `user` is refused (module doc): the account alone
        // still lists, and the reach says why the organizations are missing.
        Err(ProviderError::Status { status: 403, .. }) => {
            (Vec::new(), Vec::new(), Some(Unlisted::MissingScope))
        }
        Err(error) => return Err(error),
    };
    for organization in &organizations {
        client.remember_owner_kind(organization, OwnerKind::Organization);
    }
    let blocked = sso::name_organizations(client, &blocked_ids).await;
    for name in blocked.iter().filter_map(|blocked| blocked.login.as_deref()) {
        client.remember_owner_kind(name, OwnerKind::Organization);
    }
    Ok(Reach { login, organizations, blocked, unlisted })
}

/// Pages of `GET /user/orgs` read at most: our own bound (5,000 organizations), so a host that
/// keeps naming a next page cannot hold the lookup forever.
const MAX_ORGANIZATION_PAGES: usize = 50;

/// Every page of `GET /user/orgs` (`per_page` 100, the documented maximum, then `rel="next"`), up
/// to [`MAX_ORGANIZATION_PAGES`]: the organizations' logins and the ids `x-github-sso` names as
/// left out.
async fn organizations(client: &GitHubClient) -> Result<(Vec<String>, Vec<u64>)> {
    let mut logins = Vec::new();
    let mut blocked_ids: Vec<u64> = Vec::new();
    let mut request = client.rest(Method::GET, "/user/orgs").query(&[("per_page", PER_PAGE)]);
    for _ in 0..MAX_ORGANIZATION_PAGES {
        let response = http::send(request).await?;
        for id in sso::left_out_organizations(response.headers()) {
            if !blocked_ids.contains(&id) {
                blocked_ids.push(id);
            }
        }
        let next = response
            .headers()
            .get(LINK)
            .and_then(|value| value.to_str().ok())
            .and_then(http::parse_next_link);
        let bytes = response.bytes().await?;
        let page: Vec<OrganizationDto> = serde_json::from_slice(&bytes)?;
        logins.extend(page.into_iter().map(|organization| organization.login));
        let Some(next) = next else {
            return Ok((logins, blocked_ids));
        };
        request = client.request(Method::GET, client.same_origin(&next)?);
    }
    Ok((logins, blocked_ids))
}

#[cfg(test)]
mod tests {
    use super::OwnerKind;

    #[test]
    fn owner_type_picks_the_repository_listing_endpoint() {
        assert_eq!(OwnerKind::from_type("Organization"), OwnerKind::Organization);
        assert_eq!(OwnerKind::from_type("organization"), OwnerKind::Organization);
        assert_eq!(OwnerKind::from_type("User"), OwnerKind::User);
        assert_eq!(OwnerKind::from_type("Bot"), OwnerKind::User, "unknown types list as a user");
        assert_eq!(OwnerKind::Organization.repositories_path("contoso"), "/orgs/contoso/repos");
        assert_eq!(OwnerKind::User.repositories_path("octo cat"), "/users/octo%20cat/repos");
    }
}
