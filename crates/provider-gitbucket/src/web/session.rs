//! The web session of one connection, made through GitBucket's own sign-in form with the
//! connection's password ([`super`], which also sends the CSRF token GitBucket after 4.48.0 asks
//! for). Images only a signed-in browser may see need it ([`crate::images`]), and so do the pages
//! and forms that do what the API cannot ([`WebSession::send`]: line comments, the draft toggle,
//! the merge guide).
//!
//! - The signed-in session is the visit's cookies (the session id, on master also the CSRF token);
//!   nothing rotates them later.
//! - An expired or signed-out session answers like none at all: 401 with an empty `text/html` body.
//! - Kept in memory only, never saved: one cookie header per connection (about 100 bytes idle) and
//!   whether the saved password was refused. The provider is rebuilt when the connection's settings
//!   change, so a new password starts afresh.
//! - One sign-in at a time: images that need the session wait for the one in flight and take its
//!   cookie. An image refused with a cookie asks again only when its cookie is still the current
//!   one ([`Cookie::generation`]), so twenty refused images make one new sign-in.
//! - A refused password, or an answer that is no sign-in at all, is remembered until the
//!   credentials change: the form is never asked again with them. Only a sign-in that did not reach
//!   the host is tried again by the next image.
//! - A page or form ([`WebSession::send`]) goes with the current session, a read without one when
//!   there is none. GitBucket answers a missing or expired session (measured on 4.48.0, the prefix
//!   instance and master): 401 for a private page and for every comment form; on master 403 "no
//!   valid CSRF token" for a form; 404 for `update_draft`, whose route hides itself from those who
//!   may not use it. Such an answer signs in once (or takes the sign-in another request made
//!   meanwhile) and asks again; the second answer is final. A form never goes without a session:
//!   it signs in first. A public page read without a session needs no password.

use std::sync::atomic::{AtomicBool, Ordering};

use review_core::http::image::WebAnswer;
use review_core::{ProviderError, Result};
use tokio::sync::Mutex;

use super::Visit;
use crate::client::GitBucketClient;

/// The path a refused password's error names; [`crate::setup::explain`] turns it into the
/// password's problem.
pub(crate) const SIGN_IN_PATH: &str = "/signin";

/// What a page or form that needs the password says without one.
const NEEDS_PASSWORD: &str =
    "This needs your GitBucket password: add it in the connection's sign-in step.";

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
    /// GitBucket refused the password, or did not answer as a sign-in does; remembered, with
    /// whether its sign-in page offers single sign-on.
    Refused {
        offers_single_sign_on: bool,
    },
}

#[derive(Default)]
struct State {
    cookie: Option<Cookie>,
    signed_in: u64,
    /// The password was refused; whether the sign-in page offered single sign-on.
    refused: Option<bool>,
}

/// The session of one connection (module doc).
#[derive(Default)]
pub(crate) struct WebSession {
    state: Mutex<State>,
    /// The password was refused on a server that offers single sign-on (for [`refused_problem`]
    /// where no lock may wait).
    refused_single_sign_on: AtomicBool,
}

/// One page or form [`WebSession::send`] asks for.
pub(crate) struct Ask<'a> {
    /// Below the web root, starting with `/`.
    pub path: &'a str,
    /// Fields posted url-encoded; `None` reads with `GET`.
    pub form: Option<&'a [(&'a str, &'a str)]>,
    /// The route answers 404 without a session (module doc).
    pub is_hidden_without_session: bool,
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
        if let Some(offers_single_sign_on) = state.refused {
            return Ok(Session::Refused { offers_single_sign_on });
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
        let mut visit = Visit::new(client.web_root());
        let (header, offers_single_sign_on) = match visit.sign_in(&login, password).await {
            Ok(sign_in) if sign_in.is_signed_in => (visit.cookie_header(), false),
            Ok(sign_in) => (None, sign_in.offers_single_sign_on),
            // A refusal of the form itself (master's 403 without a CSRF token) is no sign-in
            // either; only a sign-in that did not reach the host is tried again.
            Err(ProviderError::Status { status: 400..=499, .. }) => (None, false),
            Err(error) => return Err(error),
        };
        if let Some(header) = header {
            state.signed_in += 1;
            let cookie = Cookie { header, generation: state.signed_in };
            state.cookie = Some(cookie.clone());
            Ok(Session::SignedIn(cookie))
        } else {
            state.refused = Some(offers_single_sign_on);
            self.refused_single_sign_on.store(offers_single_sign_on, Ordering::Relaxed);
            Ok(Session::Refused { offers_single_sign_on })
        }
    }

    /// Whether the refused password's server offers single sign-on.
    pub(crate) fn refused_on_single_sign_on(&self) -> bool {
        self.refused_single_sign_on.load(Ordering::Relaxed)
    }

    /// `ask` with the session (module doc). Without a password, a form, and a page GitBucket shows
    /// only to a session, fail with [`needs_password`]; a refused password with the error
    /// [`crate::setup::explain`] reads as the password's problem.
    pub(crate) async fn send(&self, client: &GitBucketClient, ask: &Ask<'_>) -> Result<WebAnswer> {
        let mut cookie = self.current().await;
        if cookie.is_none() && ask.form.is_some() {
            cookie = Some(self.signed_in(client, None).await?);
        }
        let web_root = client.web_root();
        let header = cookie.as_ref().map(|cookie| cookie.header.as_str());
        match super::ask(web_root, ask.path, header, ask.form).await {
            Err(error) if is_without_session(&error, ask.is_hidden_without_session) => {
                let renewed = self.signed_in(client, cookie.as_ref()).await?;
                super::ask(web_root, ask.path, Some(&renewed.header), ask.form).await
            }
            other => other,
        }
    }

    async fn signed_in(&self, client: &GitBucketClient, failed: Option<&Cookie>) -> Result<Cookie> {
        match self.renew(client, failed).await? {
            Session::SignedIn(cookie) => Ok(cookie),
            Session::NoPassword => Err(ProviderError::Unsupported(NEEDS_PASSWORD.to_owned())),
            Session::Refused { .. } => Err(ProviderError::Status {
                status: 401,
                path: SIGN_IN_PATH.to_owned(),
                body: r#"{"message":"GitBucket refused the password saved for this connection."}"#
                    .to_owned(),
            }),
        }
    }
}

/// Refuses a form before any request when the connection keeps no password: forms need a
/// session, and only the password makes one.
pub(crate) fn require_password(client: &GitBucketClient) -> Result<()> {
    if client.connection().password().is_some() {
        Ok(())
    } else {
        Err(ProviderError::Unsupported(NEEDS_PASSWORD.to_owned()))
    }
}

/// Whether `error` failed for want of a password ([`WebSession::send`]).
pub(crate) fn needs_password(error: &ProviderError) -> bool {
    matches!(error, ProviderError::Unsupported(message) if message == NEEDS_PASSWORD)
}

/// GitBucket's answers to a missing or expired session (module doc).
fn is_without_session(error: &ProviderError, is_hidden: bool) -> bool {
    match error {
        ProviderError::Status { status: 401, .. } => true,
        ProviderError::Status { status: 403, body, .. } => body.contains("CSRF token"),
        ProviderError::Status { status: 404, .. } => is_hidden,
        _ => false,
    }
}

/// Why the saved password opened no session, for the image's card and the access banner, with
/// GitBucket's sign-in page on `web_root` to try the password in the browser. A server that offers
/// single sign-on leads with the browser ([`super::SINGLE_SIGN_ON_IMAGES`]).
pub(crate) fn refused_problem(
    web_root: &str,
    offers_single_sign_on: bool,
) -> review_core::AccessProblem {
    let fix = if offers_single_sign_on {
        format!(
            "{} Otherwise enter your current GitBucket password in the connection's sign-in step.",
            super::SINGLE_SIGN_ON_IMAGES
        )
    } else {
        "Enter your current GitBucket password in the connection's sign-in step: images attached \
         in private repositories need it."
            .to_owned()
    };
    review_core::AccessProblem {
        status: 401,
        credential: review_core::Credential::Password,
        title: "GitBucket refused the password saved for this connection.".to_owned(),
        fix,
        actions: vec![review_core::ProblemAction {
            label: "Sign in on GitBucket".to_owned(),
            url: format!("{web_root}/signin"),
            organization: None,
        }],
    }
}
