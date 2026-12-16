//! The web session that images only a signed-in browser may see need ([`crate::images`]), made
//! through GitBucket's own sign-in form with the connection's password.
//!
//! - Sign-in (`IndexController`, measured on 4.48.0): `POST {base}/signin` with the form fields
//!   `userName` (the token's login, from `GET /user`) and `password`, sent without a cookie and not
//!   followed. GitBucket answers 302 either way and sets a fresh `JSESSIONID` cookie (`Path` is the
//!   web root's path, `/gitbucket` behind a prefix); that cookie is the signed-in session, nothing
//!   rotates it later. The `Location` tells the outcome: `{base}/signin;jsessionid=…` for a refused
//!   password, the web root (or the `redirect` target) for a session. Its host is the server's
//!   configured base URL, which may differ from the connection's, so only its path is compared.
//! - An expired or signed-out session answers like none at all: 401 with an empty `text/html` body.
//! - Kept in memory only, never saved: one cookie per connection (about 60 bytes idle) and whether
//!   the saved password was refused. The provider is rebuilt when the connection's settings change,
//!   so a new password starts afresh.
//! - One sign-in at a time: images that need the session wait for the one in flight and take its
//!   cookie. An image refused with a cookie asks again only when its cookie is still the current
//!   one ([`Cookie::generation`]), so twenty refused images make one new sign-in.
//! - A refused password, or an answer that is no sign-in at all, is remembered until the
//!   credentials change: the form is never asked again with them. Only a sign-in that did not reach
//!   the host is tried again by the next image.

use reqwest::Url;
use review_core::Result;
use review_core::http::image::{self, FormAnswer};
use tokio::sync::Mutex;

use crate::client::GitBucketClient;

/// The session cookie as the `Cookie` header carries it, and which sign-in made it.
#[derive(Clone)]
pub(crate) struct Cookie {
    pub header: String,
    /// Counts the sign-ins of this connection: a refusal of an older cookie needs no new one.
    pub generation: u64,
}

/// What asking for a session brought.
pub(crate) enum Session {
    SignedIn(Cookie),
    /// The connection has no password to sign in with.
    NoPassword,
    /// GitBucket refused the password, or did not answer as a sign-in does; remembered.
    Refused,
}

#[derive(Default)]
struct State {
    cookie: Option<Cookie>,
    signed_in: u64,
    refused: bool,
}

/// The session of one connection (module doc).
#[derive(Default)]
pub(crate) struct WebSession {
    state: Mutex<State>,
}

impl WebSession {
    /// The cookie of the current session, when there is one.
    pub(crate) async fn current(&self) -> Option<Cookie> {
        self.state.lock().await.cookie.clone()
    }

    /// A session for an image that the host refused with `failed` (`None`: asked without one): the
    /// current one when another image signed in meanwhile, else a new sign-in.
    pub(crate) async fn renew(
        &self,
        client: &GitBucketClient,
        failed: Option<&Cookie>,
    ) -> Result<Session> {
        let mut state = self.state.lock().await;
        if state.refused {
            return Ok(Session::Refused);
        }
        if let Some(cookie) = &state.cookie
            && failed.is_none_or(|failed| failed.generation != cookie.generation)
        {
            return Ok(Session::SignedIn(cookie.clone()));
        }
        state.cookie = None;
        let Some(password) = client.connection().password() else {
            return Ok(Session::NoPassword);
        };
        let login = client.login().await?;
        let form = [("userName", login.as_str()), ("password", password)];
        let answer = image::post_sign_in(&format!("{}/signin", client.web_root()), &form).await?;
        if let Some(header) = signed_in(&answer, client.web_root()) {
            state.signed_in += 1;
            let cookie = Cookie { header, generation: state.signed_in };
            state.cookie = Some(cookie.clone());
            Ok(Session::SignedIn(cookie))
        } else {
            state.refused = true;
            Ok(Session::Refused)
        }
    }
}

/// The `Cookie` header of the session `answer` opened, `None` when it opened none: a redirect to
/// anywhere but the sign-in page, with at least one cookie (module doc).
fn signed_in(answer: &FormAnswer, web_root: &str) -> Option<String> {
    if !(300..400).contains(&answer.status) {
        return None;
    }
    let web = Url::parse(&format!("{web_root}/")).ok()?;
    let target = web.join(answer.location.as_deref()?).ok()?;
    let path = target.path().split(';').next().unwrap_or_default();
    let sign_in = format!("{}signin", web.path());
    if path.trim_end_matches('/') == sign_in {
        return None;
    }
    let pairs: Vec<&str> = answer
        .set_cookies
        .iter()
        .filter_map(|cookie| cookie.split(';').next())
        .map(str::trim)
        .filter(|pair| pair.contains('='))
        .collect();
    (!pairs.is_empty()).then(|| pairs.join("; "))
}

/// Why the saved password opened no session, for the image's card and the access banner, with
/// GitBucket's sign-in page on `web_root` to try the password in the browser.
pub(crate) fn refused_problem(web_root: &str) -> review_core::AccessProblem {
    review_core::AccessProblem {
        status: 401,
        credential: review_core::Credential::Password,
        title: "GitBucket refused the password saved for this connection.".to_owned(),
        fix: "Enter your current GitBucket password in the connection's sign-in step: images \
              attached in private repositories need it. Accounts that sign in through single \
              sign-on have no GitBucket password; open such images in the browser."
            .to_owned(),
        actions: vec![review_core::ProblemAction {
            label: "Sign in on GitBucket".to_owned(),
            url: format!("{web_root}/signin"),
            organization: None,
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(status: u16, location: &str, cookies: &[&str]) -> FormAnswer {
        FormAnswer {
            status,
            location: Some(location.to_owned()),
            set_cookies: cookies.iter().map(|cookie| (*cookie).to_owned()).collect(),
        }
    }

    /// Recorded from GitBucket 4.48.0, at the root and behind the prefix `/gitbucket`.
    #[test]
    fn reads_the_outcome_from_the_location_path() {
        let cookie = "JSESSIONID=node0abc.node0; Path=/; HttpOnly";
        let root = "http://localhost:18081";
        let opened = answer(302, "http://localhost:18081/;jsessionid=node0abc.node0", &[cookie]);
        assert_eq!(signed_in(&opened, root).as_deref(), Some("JSESSIONID=node0abc.node0"));
        let refused =
            answer(302, "http://localhost:18081/signin;jsessionid=node0x.node0", &[cookie]);
        assert_eq!(signed_in(&refused, root), None);

        let prefix = "http://localhost:18082/gitbucket";
        let cookie = "JSESSIONID=node0p.node0; Path=/gitbucket; HttpOnly";
        let opened =
            answer(302, "http://localhost:18082/gitbucket/;jsessionid=node0p.node0", &[cookie]);
        assert_eq!(signed_in(&opened, prefix).as_deref(), Some("JSESSIONID=node0p.node0"));
        let refused =
            answer(302, "http://localhost:18082/gitbucket/signin;jsessionid=n.node0", &[cookie]);
        assert_eq!(signed_in(&refused, prefix), None);
        let other_base = answer(302, "https://git.example.com/gitbucket/signin", &[cookie]);
        assert_eq!(signed_in(&other_base, prefix), None, "the server's own base URL in Location");

        assert_eq!(signed_in(&answer(200, "", &[cookie]), root), None, "no redirect, no session");
        assert_eq!(signed_in(&answer(302, "/", &[]), root), None, "no cookie, no session");
    }
}
