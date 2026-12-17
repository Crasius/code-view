//! Connection setup: where a GitBucket token is made, what it can do, which owners it reaches and
//! what a refusal means.
//!
//! A GitBucket personal access token has no scopes: it acts with every right of its owner. So a
//! check proves the sign-in and reads what the platform itself lacks (votes, line comments, CI
//! jobs) as limits, never as a missing permission of the token; writes stay unverified, since only
//! a write could prove the account may write to a repository.
//!
//! GitBucket answers a wrong token with 401 `Bad credentials`, and a signed-in account that may not
//! do something with 401 `Requires authentication` too (its `Unauthorized()` for "not editable",
//! "issues not readable"), so the body tells a rejected token from a refused account.

use reqwest::Url;
use review_core::http::image;
use review_core::setup::{
    Access, AccessProblem, AccessReport, Feature, FeatureCheck, ProblemAction, ScopeCandidate,
    ScopeKind, ServerWarning, SignInFailure, TokenGuide, TokenRecipe, TokenSetting, generic_denial,
};
use review_core::{ProviderError, Result, UserIdentity};

use crate::client::GitBucketClient;
use crate::web::session::{SIGN_IN_PATH, refused_problem};
use crate::{repositories, web};

/// Where to make a token on the host at `base_url`: the account's Applications page when the login
/// is known, else the host (the page's address names the login).
pub fn token_guide(base_url: &str, login: Option<&str>) -> TokenGuide {
    let base = base_url.trim_end_matches('/');
    let create_url = match login {
        Some(login) => applications_page(base, login),
        None => base.to_owned(),
    };
    TokenGuide {
        recommended: TokenRecipe {
            title: "Personal access token".to_owned(),
            create_url,
            is_prefilled: false,
            summary: "A GitBucket token acts with all of your account's rights: pull requests, \
                      comments, labels, merging, commit statuses and git."
                .to_owned(),
            settings: vec![TokenSetting::new(
                "Account settings > Applications > Generate new token",
                "GitBucket tokens have no scopes; give the token a name and copy it once shown.",
            )],
            caveats: Vec::new(),
        },
        alternative: None,
    }
}

fn applications_page(base: &str, login: &str) -> String {
    format!("{base}/{}/_application", urlencoding::encode(login))
}

/// Signs in with `GET /user` and reports what GitBucket offers; only reads. GitBucket has no
/// votes, so the report leaves them out, and its checks are commit statuses.
pub(crate) async fn inspect(client: &GitBucketClient) -> Result<AccessReport> {
    let user = client.me().await?;
    let write = "Needs write access to the repository; only a write could prove it.";
    let comment = if client.connection().password().is_some() {
        FeatureCheck::new(
            Feature::Comment,
            Access::Unverified,
            "General comments, and comments on diff lines through GitBucket's pages with your \
             password.",
        )
    } else {
        FeatureCheck::new(
            Feature::Comment,
            Access::Limited,
            "General comments only: comments on diff lines need your GitBucket password.",
        )
    };
    let checks = vec![
        FeatureCheck::new(Feature::ReadPullRequests, Access::Granted, "Signed in."),
        comment,
        FeatureCheck::new(Feature::Labels, Access::Unverified, write),
        FeatureCheck::new(Feature::Merge, Access::Unverified, write),
        FeatureCheck::new(
            Feature::Pipelines,
            Access::Granted,
            "The commit statuses your CI reports to GitBucket.",
        ),
        FeatureCheck::new(
            Feature::GitClone,
            Access::Granted,
            "Git takes your login and the token.",
        ),
    ];
    Ok(AccessReport {
        user,
        token_kind: "Personal access token".to_owned(),
        scopes: Vec::new(),
        expires_at: None,
        checks,
        notes: Vec::new(),
    })
}

/// The oldest GitBucket Code View supports: our own bound, the release the provider was measured
/// on (with master after it).
const OLDEST_SUPPORTED: &str = "4.48.0";

/// Where GitBucket's releases and their notes are, the way on from a version warning.
const RELEASES_URL: &str = "https://github.com/gitbucket/gitbucket/releases";

/// Whether the server is older than [`OLDEST_SUPPORTED`], read from the account `GET /user` named.
///
/// No request a token or an anonymous caller may send names GitBucket's version (measured
/// 2026-12-17 on 4.48.0, the prefix install and master 519ae6a): no response header, not the
/// `GET /api/v3` root (only `rate_limit_url`), not `GET /api/v3/gitbucket/plugins` (the bundled
/// plugins' own versions), not the pages (assets carry the boot date, `?{hashQuery}`). Only the
/// administrators' system page `/admin/system` shows it, through a web session. What tells the
/// versions apart is the account id: 4.48.0 added the real one (`ACCOUNT_ID`, auto-incremented
/// from 1, "Add numeric user/account id to GitHub compatibility api"); every release before it
/// answers the hard-coded `"id":0` (source of 4.30.0 and 4.47.1; measured on a 4.38.4 container:
/// `"id":0`, on 4.48.0, prefix and master: `"id":1` for root). So the check costs no request of
/// its own (the access check's `GET /user` is kept), and it tells "older than 4.48.0" only: no
/// request tells a newer major version, so none is warned of.
fn is_older_than_supported(user: &UserIdentity) -> bool {
    user.id == "0"
}

/// The warning for a server [`is_older_than_supported`], `None` for any other or when the account
/// cannot be read (the access check reports that itself).
pub(crate) async fn server_warning(client: &GitBucketClient) -> Option<ServerWarning> {
    let user = client.me().await.ok()?;
    is_older_than_supported(&user).then(|| ServerWarning {
        title: format!(
            "This GitBucket is older than {OLDEST_SUPPORTED}, the oldest version Code View supports."
        ),
        detail: "Some features may not work with it. Ask your GitBucket administrator to update \
                 the server."
            .to_owned(),
        actions: vec![ProblemAction {
            label: "GitBucket releases".to_owned(),
            url: RELEASES_URL.to_owned(),
            organization: None,
        }],
    })
}

/// The user's own account, every organization the host lists (`GET /organizations`, the groups
/// the user sees in GitBucket), then every other user whose private repositories the user reaches
/// (collaborations, found by [`repositories::walk`]), each kind by name.
pub(crate) async fn discover(client: &GitBucketClient) -> Result<Vec<ScopeCandidate>> {
    let repositories::Walk { repositories: reached, login, mut groups, .. } =
        repositories::walk(client).await?;
    groups.sort_by_key(|group| group.login.to_lowercase());
    let mut collaborations: Vec<String> = Vec::new();
    for repository in reached.iter().filter(|repository| repository.private) {
        let owner = repositories::owner_of(repository);
        let is_known = owner.eq_ignore_ascii_case(&login)
            || groups.iter().any(|group| group.login.eq_ignore_ascii_case(owner))
            || collaborations.iter().any(|known| known.eq_ignore_ascii_case(owner));
        if !is_known {
            collaborations.push(owner.to_owned());
        }
    }
    collaborations.sort_by_key(|owner| owner.to_lowercase());
    let account =
        ScopeCandidate { key: login.clone(), display_name: login, kind: ScopeKind::Account };
    let organizations = groups.into_iter().map(|group| ScopeCandidate {
        display_name: group
            .description
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| group.login.clone()),
        key: group.login,
        kind: ScopeKind::Organization,
    });
    let users = collaborations.into_iter().map(|owner| ScopeCandidate {
        display_name: owner.clone(),
        key: owner,
        kind: ScopeKind::User,
    });
    Ok(std::iter::once(account).chain(organizations).chain(users).collect())
}

/// What GitBucket shows beside a token made by the one-step sign-in, on the Applications page.
pub const TOKEN_NOTE: &str = "Code View";

/// A personal access token made with `user_name` and `password` the way a browser makes one, since
/// GitBucket's API makes none (measured on 4.48.0 and master):
///
/// 1. `GET /user` with Basic auth checks the password and names the account (an LDAP login may
///    differ from it); a refusal ends here, before any web form saw the password.
/// 2. GitBucket's sign-in form opens a session ([`web::Visit::sign_in`], with the CSRF token where
///    the server asks for it).
/// 3. `GET /{login}/_application` must show the form that posts to `/{login}/_personalToken`;
///    another page makes no token.
/// 4. That form, with the note [`TOKEN_NOTE`], makes the token and redirects back to the page,
///    which shows it once: in the `value` of the `<input id="generated-token">` and nowhere else
///    in a form field. Only that element is read; without it the token is not guessed.
/// 5. `GET /signout` ends the session; the visit's cookies go with it.
///
/// Each failure is one line with the token page as the way on. Nothing is retried: a refused
/// password is asked once.
pub(crate) async fn create_token(
    client: &GitBucketClient,
    user_name: &str,
    password: &str,
) -> std::result::Result<String, SignInFailure> {
    let web_root = client.web_root();
    let user_name = user_name.trim();
    let may_send = Url::parse(web_root).is_ok_and(|url| image::may_carry_credentials(&url));
    if !may_send {
        return Err(failure(
            web_root,
            user_name,
            "Code View sends passwords over https only, or to this computer.",
            "Create a token on GitBucket's token page and paste it below.",
        ));
    }
    let login = match client.user_with_password(user_name, password).await {
        Ok(user) => user.login.unwrap_or_else(|| user_name.to_owned()),
        Err(ProviderError::Status { status: 401, .. }) => {
            return Err(refused(web_root, user_name).await);
        }
        Err(error @ ProviderError::Status { .. }) => {
            return Err(failed(web_root, user_name, &error));
        }
        Err(error) => return Err(unreachable(web_root, user_name, &error)),
    };
    let mut visit = web::Visit::new(web_root);
    let made = match visit.sign_in(user_name, password).await {
        Ok(sign_in) if sign_in.is_signed_in => make_token(&mut visit, &login).await,
        Ok(sign_in) => Err(refused_by_form(web_root, &login, sign_in.offers_single_sign_on)),
        Err(error) => Err(failed(web_root, &login, &error)),
    };
    let signed_out = visit.get("/signout").await;
    // A sign-out that failed changes nothing for the token: the session's cookies go with the
    // visit, were never stored, and GitBucket ends the session at its own timeout.
    drop(signed_out);
    made
}

/// Steps 3 and 4 of [`create_token`] in the signed-in `visit`.
async fn make_token(
    visit: &mut web::Visit,
    login: &str,
) -> std::result::Result<String, SignInFailure> {
    let web_root = visit.web_root().to_owned();
    let account = format!("/{}", urlencoding::encode(login));
    let page = format!("{account}/_application");
    let form = format!("{account}/_personalToken");
    let before = visit.get(&page).await.map_err(|error| failed(&web_root, login, &error))?;
    if before.status != 200 || !before.body.contains(&format!("{form}\"")) {
        return Err(unrecognized(&web_root, login, false));
    }
    let posted = visit
        .post(&form, &[("note", TOKEN_NOTE)])
        .await
        .map_err(|error| failed(&web_root, login, &error))?;
    if !(300..400).contains(&posted.status) {
        return Err(unrecognized(&web_root, login, false));
    }
    let after = visit.get(&page).await.map_err(|error| failed(&web_root, login, &error))?;
    generated_token(&after.body).ok_or_else(|| unrecognized(&web_root, login, true))
}

/// The `value` of the one `<input>` with `id="generated-token"`: the token GitBucket shows once.
/// `None` unless there is exactly one such element and its value looks like a token (letters,
/// digits, `-` and `_`; GitBucket's are 40 hex digits).
fn generated_token(page: &str) -> Option<String> {
    let mut found = page.match_indices("<input").filter_map(|(start, _)| {
        let tag = &page[start..start + page[start..].find('>')?];
        tag.contains("id=\"generated-token\"").then_some(tag)
    });
    let tag = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let value_start = tag.find(" value=\"")? + " value=\"".len();
    let value = &tag[value_start..value_start + tag[value_start..].find('"')?];
    let is_token = !value.is_empty()
        && value.chars().all(|char| char.is_ascii_alphanumeric() || char == '-' || char == '_');
    is_token.then(|| value.to_owned())
}

fn failure(web_root: &str, login: &str, title: &str, fix: &str) -> SignInFailure {
    let url =
        if login.is_empty() { web_root.to_owned() } else { applications_page(web_root, login) };
    SignInFailure {
        title: title.to_owned(),
        fix: fix.to_owned(),
        actions: vec![ProblemAction {
            label: "Open token page".to_owned(),
            url,
            organization: None,
        }],
    }
}

/// A wrong password or an unknown user (GitBucket tells them apart nowhere). A server that offers
/// single sign-on leads with the token page: an account made by it has no GitBucket password
/// unless its owner set one, and the token page signs it in through single sign-on first (a
/// browser without a session is sent to the sign-in page and back). The sign-in page is asked for
/// without cookies, so it shows no refused password.
async fn refused(web_root: &str, user_name: &str) -> SignInFailure {
    let offers_single_sign_on = web::Visit::new(web_root).offers_single_sign_on().await;
    refused_by_form(web_root, user_name, offers_single_sign_on)
}

fn refused_by_form(web_root: &str, user_name: &str, offers_single_sign_on: bool) -> SignInFailure {
    let fix = if offers_single_sign_on {
        "If you sign in to GitBucket through single sign-on, open the token page, sign in there \
         and paste the token you create below; otherwise check both and sign in again."
    } else {
        "Check both and sign in again, or create a token on the token page and paste it below."
    };
    failure(web_root, user_name, "GitBucket refused this username or password.", fix)
}

/// Proves `password` for the token's account before the connection keeps it for images: `GET
/// /user` with Basic auth as the login the token names, which GitBucket checks like its sign-in
/// form. Reads only. A refusal on a server that offers single sign-on leads with the browser
/// ([`web::SINGLE_SIGN_ON_IMAGES`]).
pub(crate) async fn check_password(
    client: &GitBucketClient,
    password: &str,
) -> std::result::Result<(), SignInFailure> {
    let web_root = client.web_root();
    let may_send = Url::parse(web_root).is_ok_and(|url| image::may_carry_credentials(&url));
    if !may_send {
        return Err(sign_in_page_failure(
            web_root,
            "Code View sends passwords over https only, or to this computer.",
            "Open such images in the browser.",
        ));
    }
    let login = match client.login().await {
        Ok(login) => login,
        Err(error) => return Err(password_check_failed(web_root, &error)),
    };
    match client.user_with_password(&login, password).await {
        Ok(_) => Ok(()),
        Err(ProviderError::Status { status: 401, .. }) => {
            let fix = if web::Visit::new(web_root).offers_single_sign_on().await {
                format!(
                    "{} Otherwise type your current GitBucket password.",
                    web::SINGLE_SIGN_ON_IMAGES
                )
            } else {
                "Type your current GitBucket password.".to_owned()
            };
            Err(sign_in_page_failure(web_root, "GitBucket refused this password.", &fix))
        }
        Err(error) => Err(password_check_failed(web_root, &error)),
    }
}

/// A failure of [`check_password`] with GitBucket's sign-in page as the way to try the password.
fn sign_in_page_failure(web_root: &str, title: &str, fix: &str) -> SignInFailure {
    SignInFailure {
        title: title.to_owned(),
        fix: fix.to_owned(),
        actions: vec![ProblemAction {
            label: "Sign in on GitBucket".to_owned(),
            url: format!("{web_root}/signin"),
            organization: None,
        }],
    }
}

/// [`check_password`] did not get GitBucket's answer to the password.
fn password_check_failed(web_root: &str, error: &ProviderError) -> SignInFailure {
    let title = match error {
        ProviderError::Network(_) => format!("GitBucket did not answer: {error}"),
        _ => format!("GitBucket could not check the password: {error}"),
    };
    sign_in_page_failure(web_root, &title, "Check the password again in a moment.")
}

/// A request of [`create_token`] after the password check that failed with `error`.
fn failed(web_root: &str, login: &str, error: &ProviderError) -> SignInFailure {
    match error {
        ProviderError::Status { status: 401 | 403, .. } => failure(
            web_root,
            login,
            "GitBucket did not let this account create a token.",
            "Create one on the token page yourself, or ask your GitBucket administrator.",
        ),
        ProviderError::Status { .. } | ProviderError::Decode(_) => {
            unrecognized(web_root, login, false)
        }
        _ => unreachable(web_root, login, error),
    }
}

/// The server did not answer (or the address is no web address).
fn unreachable(web_root: &str, login: &str, error: &ProviderError) -> SignInFailure {
    failure(
        web_root,
        login,
        &format!("GitBucket did not answer: {error}"),
        "Check the server address on the Host step and that the server runs, then sign in again.",
    )
}

/// GitBucket answered, but not as the steps of [`create_token`] expect; `was_made` when the form
/// that makes the token had already answered.
fn unrecognized(web_root: &str, login: &str, was_made: bool) -> SignInFailure {
    let fix = if was_made {
        format!(
            "Create a token on the token page yourself and paste it below; delete the one named \
             \"{TOKEN_NOTE}\" there."
        )
    } else {
        "Create a token on the token page yourself and paste it below.".to_owned()
    };
    failure(
        web_root,
        login,
        "GitBucket's pages did not look as Code View expects, so it read no token.",
        &fix,
    )
}

/// A 401 read by its body (module doc); a 403 as on every platform.
pub(crate) fn explain(client: &GitBucketClient, error: &ProviderError) -> Option<AccessProblem> {
    if let ProviderError::Status { path, .. } = error
        && path == SIGN_IN_PATH
    {
        let offers_single_sign_on = client.session().refused_on_single_sign_on();
        return Some(refused_problem(client.web_root(), offers_single_sign_on));
    }
    let ProviderError::Status { status: 401, body, .. } = error else {
        return generic_denial(error);
    };
    let page = client.known_login().map_or_else(
        || client.web_root().to_owned(),
        |login| applications_page(client.web_root(), &login),
    );
    let (title, fix) = if !client.has_token() {
        (
            "GitBucket asks to sign in for this.".to_owned(),
            format!("Create a personal access token on {page} and add it to this connection."),
        )
    } else if body.contains("Bad credentials") {
        (
            "The token was rejected. It may have been deleted.".to_owned(),
            format!("Create a new token on {page} and paste it into this connection."),
        )
    } else {
        (
            "GitBucket refused this for your account.".to_owned(),
            "Ask a repository owner for write access, or act on your own comments only.".to_owned(),
        )
    };
    Some(AccessProblem {
        status: 401,
        title,
        fix,
        actions: Vec::new(),
        credential: review_core::Credential::Token,
    })
}
