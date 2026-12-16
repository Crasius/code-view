//! GitBucket's own web pages and forms, visited as a browser visits them: the sign-in that opens
//! the session ([`session`]) for images and for what GitBucket's API cannot do (line comments in
//! [`crate::line_comments`], the draft toggle and the merge guide in
//! [`crate::pull_requests::web`]), and the Applications page where the one-step sign-in makes a
//! token ([`crate::setup::create_token`]). The pages are read as a tree ([`html`]), a comment's
//! rendered body as Markdown ([`markdown`]).
//!
//! - A visit keeps its cookies like a browser: by name, a later `Set-Cookie` replacing an earlier
//!   one, all sent back to the web root (GitBucket sets every cookie on its context path, `/` or
//!   the prefix). Kept for the visit only; the image session keeps the jar's `Cookie` header.
//! - Sign-in (`IndexController`, measured on 4.48.0 and on master after 4.48.0): `GET
//!   {base}/signin` first, then `POST {base}/signin` with the form fields `userName` and
//!   `password` and that page's cookies, not followed. GitBucket answers 302 either way; the
//!   `Location` tells the outcome: `{base}/signin` (plus `;jsessionid=…` when the request had no
//!   cookie) for a refused password, the web root (or the `redirect` target) for a session. Its
//!   host is the server's configured base URL, which may differ from the connection's, so only its
//!   path is compared. 4.48.0 signs the page's session in and sets no cookie; master gives the
//!   session a new id and sets it.
//! - CSRF (master, `doc/csrf.md`): a POST that carries cookies needs the session's token, and a
//!   sign-in needs cookies and the token in any case; without them GitBucket answers 403 "The
//!   request has no valid CSRF token". Every page that has a token sets it as the cookie
//!   `XSRF-TOKEN`, and the header `X-XSRF-TOKEN` takes it back; the token changes at sign-in, and
//!   the sign-in's answer sets the new one. 4.48.0 sets no such cookie, so no header goes out.
//! - Every sign-in is a new visit: GitBucket fills a refused password into the next sign-in page of
//!   the same session, and a new visit asks for that page without cookies.

pub(crate) mod conversation;
pub(crate) mod html;
pub(crate) mod markdown;
pub(crate) mod session;

use reqwest::Url;
use review_core::Result;
use review_core::http::image::{self, WebAnswer, WebAsk};

/// The cookie that carries GitBucket's CSRF token, and the header that takes it back.
const CSRF_COOKIE: &str = "XSRF-TOKEN";
const CSRF_HEADER: &str = "X-XSRF-TOKEN";

/// One visit of the web root: its cookies (module doc).
pub(crate) struct Visit {
    web_root: String,
    cookies: Vec<(String, String)>,
}

impl Visit {
    /// A visit of `web_root` (no trailing slash), without cookies yet.
    pub(crate) fn new(web_root: &str) -> Self {
        Self { web_root: web_root.trim_end_matches('/').to_owned(), cookies: Vec::new() }
    }

    /// The web root without a trailing slash.
    pub(crate) fn web_root(&self) -> &str {
        &self.web_root
    }

    /// `GET {web_root}{path}` with the visit's cookies.
    pub(crate) async fn get(&mut self, path: &str) -> Result<WebAnswer> {
        self.send(path, None).await
    }

    /// Posts `form` to `{web_root}{path}` with the visit's cookies and CSRF token.
    pub(crate) async fn post(&mut self, path: &str, form: &[(&str, &str)]) -> Result<WebAnswer> {
        self.send(path, Some(form)).await
    }

    async fn send(&mut self, path: &str, form: Option<&[(&str, &str)]>) -> Result<WebAnswer> {
        let cookie = self.cookie_header();
        let answer = ask(&self.web_root, path, cookie.as_deref(), form).await?;
        self.keep(&answer.set_cookies);
        Ok(answer)
    }

    /// The `Cookie` header of the visit, `None` before any page set a cookie.
    pub(crate) fn cookie_header(&self) -> Option<String> {
        (!self.cookies.is_empty()).then(|| {
            self.cookies
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join("; ")
        })
    }

    #[cfg(test)]
    fn cookie(&self, name: &str) -> Option<&str> {
        self.cookies.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
    }

    fn keep(&mut self, set_cookies: &[String]) {
        for set_cookie in set_cookies {
            let Some((name, value)) =
                set_cookie.split(';').next().and_then(|pair| pair.split_once('='))
            else {
                continue;
            };
            let (name, value) = (name.trim(), value.trim());
            if name.is_empty() {
                continue;
            }
            self.cookies.retain(|(known, _)| known != name);
            self.cookies.push((name.to_owned(), value.to_owned()));
        }
    }

    /// Whether the sign-in page, asked for without cookies, offers single sign-on; false when it
    /// did not answer.
    pub(crate) async fn offers_single_sign_on(&mut self) -> bool {
        self.get("/signin").await.is_ok_and(|page| offers_single_sign_on(&page.body))
    }

    /// Signs in with GitBucket's form (module doc), on a new visit only.
    pub(crate) async fn sign_in(&mut self, user_name: &str, password: &str) -> Result<SignIn> {
        let page = self.get("/signin").await?;
        let offers_single_sign_on = offers_single_sign_on(&page.body);
        let form = [("userName", user_name), ("password", password)];
        let answer = self.post("/signin", &form).await?;
        let is_signed_in = opened_session(&answer, &self.web_root);
        Ok(SignIn { is_signed_in, offers_single_sign_on })
    }
}

/// `GET` (or, with `form`, `POST`) `{web_root}{path}` with the `Cookie` header `cookie` and, when
/// it carries GitBucket's CSRF token, that token as its header too.
pub(crate) async fn ask(
    web_root: &str,
    path: &str,
    cookie: Option<&str>,
    form: Option<&[(&str, &str)]>,
) -> Result<WebAnswer> {
    let csrf = cookie.and_then(|cookie| {
        cookie.split(';').find_map(|pair| {
            let (name, value) = pair.split_once('=')?;
            (name.trim() == CSRF_COOKIE).then(|| value.trim().to_owned())
        })
    });
    let headers: Vec<(&'static str, &str)> =
        csrf.as_deref().map(|token| (CSRF_HEADER, token)).into_iter().collect();
    let ask = WebAsk { cookie, headers: &headers, form };
    image::web_page(&format!("{web_root}{path}"), &ask).await
}

/// What a sign-in brought.
pub(crate) struct SignIn {
    pub is_signed_in: bool,
    /// The sign-in page offers single sign-on (an `OpenID` Connect button): accounts made that
    /// way have no GitBucket password.
    pub offers_single_sign_on: bool,
}

/// Whether the sign-in page offers single sign-on: GitBucket's `OpenID` Connect button, whose
/// form posts to `{path}/signin/oidc` (recorded on 4.48.0 and master with Keycloak).
pub(crate) fn offers_single_sign_on(page: &str) -> bool {
    page.contains("/signin/oidc\"")
}

/// Why a password may not open the images of an account on a server that offers single sign-on,
/// leading with the browser: an account made by single sign-on has no GitBucket password unless
/// its owner set one, and such a password skips the identity provider's second factor, so Code
/// View never suggests setting one (measured on 4.48.0 and master with Keycloak).
pub(crate) const SINGLE_SIGN_ON_IMAGES: &str = "If you sign in through single sign-on, open these \
     images in the browser: such accounts have no GitBucket password unless one was set under \
     Account settings, and that one signs in without your identity provider's second factor.";

/// Whether the sign-in `answer` opened a session: a redirect to anywhere but the sign-in page
/// (module doc).
fn opened_session(answer: &WebAnswer, web_root: &str) -> bool {
    if !(300..400).contains(&answer.status) {
        return false;
    }
    let Ok(web) = Url::parse(&format!("{web_root}/")) else {
        return false;
    };
    let Some(target) = answer.location.as_deref().and_then(|location| web.join(location).ok())
    else {
        return false;
    };
    let path = target.path().split(';').next().unwrap_or_default();
    path.trim_end_matches('/') != format!("{}signin", web.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(status: u16, location: &str) -> WebAnswer {
        WebAnswer {
            status,
            location: Some(location.to_owned()),
            set_cookies: Vec::new(),
            body: String::new(),
        }
    }

    /// Recorded from GitBucket 4.48.0 and master, at the root and behind the prefix `/gitbucket`.
    #[test]
    fn reads_the_outcome_from_the_location_path() {
        let root = "http://localhost:18081";
        assert!(opened_session(&answer(302, "http://localhost:18081/"), root));
        assert!(opened_session(&answer(302, "http://localhost:18081/;jsessionid=n0.node0"), root));
        assert!(!opened_session(&answer(302, "http://localhost:18081/signin;jsessionid=x"), root));
        assert!(!opened_session(&answer(302, "http://localhost:18081/signin"), root));

        let prefix = "http://localhost:18082/gitbucket";
        assert!(opened_session(&answer(302, "http://localhost:18082/gitbucket/"), prefix));
        assert!(!opened_session(&answer(302, "http://localhost:18082/gitbucket/signin"), prefix));
        let other_base = answer(302, "https://git.example.com/gitbucket/signin");
        assert!(!opened_session(&other_base, prefix), "the server's own base URL in Location");

        assert!(!opened_session(&answer(200, ""), root), "no redirect, no session");
    }

    /// Later cookies replace earlier ones of the same name, as master's sign-in replaces the
    /// session id and the CSRF token of the sign-in page.
    #[test]
    fn keeps_cookies_by_name() {
        let mut visit = Visit::new("http://localhost:18083/");
        assert_eq!(visit.cookie_header(), None);
        visit.keep(&[
            "JSESSIONID=node0a.node0; Path=/; HttpOnly; SameSite=Lax".to_owned(),
            "XSRF-TOKEN=205a; Path=/; SameSite=Lax".to_owned(),
        ]);
        visit.keep(&["JSESSIONID=node0b.node0; Path=/; HttpOnly".to_owned(), "junk".to_owned()]);
        assert_eq!(
            visit.cookie_header().as_deref(),
            Some("XSRF-TOKEN=205a; JSESSIONID=node0b.node0")
        );
        assert_eq!(visit.cookie(CSRF_COOKIE), Some("205a"));
    }
}
