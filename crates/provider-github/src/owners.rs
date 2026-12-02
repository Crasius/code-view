//! Connection owners are organizations or users; the kind decides REST paths and search qualifiers.

use std::time::{Duration, Instant};

use reqwest::Method;
use reqwest::header::{HeaderMap, LINK};
use review_core::{ProviderError, Result, http};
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

/// Looks the owner up once per connection (`GET /users/{owner}` answers for organizations too).
pub(crate) async fn owner_kind(client: &GitHubClient, owner: &str) -> Result<OwnerKind> {
    if let Some(kind) = client.cached_owner_kind(owner) {
        return Ok(kind);
    }
    let dto: OwnerDto = client.get_json(&format!("/users/{}", encode(owner))).await?;
    let kind = OwnerKind::from_type(&dto.kind);
    client.remember_owner_kind(owner, kind);
    Ok(kind)
}

/// The signed-in user and the organizations the token sees: the owners of a connection that shows
/// everything ("Everything this token can see" leaves [`review_core::Connection::organizations`] empty).
#[derive(Debug, Clone)]
pub(crate) struct Reach {
    pub login: String,
    pub organizations: Vec<String>,
    /// Organizations GitHub left out of `/user/orgs` because the token lacks their SAML SSO.
    pub blocked: Vec<Blocked>,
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
/// `GET /user/orgs`, `GET /organizations/{id}` for a blocked one).
pub(crate) async fn reach(client: &GitHubClient) -> Result<Reach> {
    let mut cached = client.reach_cache().lock().await;
    if let Some((_, reach)) = cached.as_ref().filter(|(at, _)| at.elapsed() < REACH_TTL) {
        return Ok(reach.clone());
    }
    let fresh = look_up_reach(client).await?;
    *cached = Some((Instant::now(), fresh.clone()));
    Ok(fresh)
}

/// The signed-in user's login: known from an earlier answer, else `GET /user`.
pub(crate) async fn login(client: &GitHubClient) -> Result<String> {
    if let Some(login) = client.login() {
        return Ok(login);
    }
    let user: UserDto = client.get_json("/user").await?;
    client.remember_owner_kind(&user.login, OwnerKind::User);
    client.remember_login(&user.login);
    Ok(user.login)
}

async fn look_up_reach(client: &GitHubClient) -> Result<Reach> {
    let user: UserDto = client.get_json("/user").await?;
    client.remember_owner_kind(&user.login, OwnerKind::User);
    client.remember_login(&user.login);
    let (organizations, blocked_ids) = match organizations(client).await {
        Ok(found) => found,
        // A classic token without `read:org` or `user` is refused (403, documented); the account
        // alone is still useful.
        Err(ProviderError::Status { status: 403, .. }) => (Vec::new(), Vec::new()),
        Err(error) => return Err(error),
    };
    for organization in &organizations {
        client.remember_owner_kind(organization, OwnerKind::Organization);
    }
    let blocked = sso::name_organizations(client, &blocked_ids).await;
    for login in blocked.iter().filter_map(|blocked| blocked.login.as_deref()) {
        client.remember_owner_kind(login, OwnerKind::Organization);
    }
    Ok(Reach { login: user.login, organizations, blocked })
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
        let next = next_page(response.headers());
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

/// The `rel="next"` target of a `Link` header (RFC 8288), as GitHub pages its lists. The same
/// reading as `review_core::http`'s, which keeps it private.
fn next_page(headers: &HeaderMap) -> Option<String> {
    let header = headers.get(LINK)?.to_str().ok()?;
    header.split(',').find_map(|part| {
        let (target, params) = part.split_once(';')?;
        let is_next = params.split(';').any(|param| param.trim() == "rel=\"next\"");
        is_next.then(|| target.trim().trim_start_matches('<').trim_end_matches('>').to_owned())
    })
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
