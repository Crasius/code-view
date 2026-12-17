//! GitBucket's one-step sign-in in the connection wizard, like a user: the real app and GitBucket
//! provider against a mock GitBucket that answers as master does (the CSRF token as the cookie
//! `XSRF-TOKEN`, refused without it), no network, no real account. Username and password make a
//! token on GitBucket's own pages, the wizard checks it and goes on to the access step, and the
//! saved connection holds that token and the password only when "Keep the password" stayed on. A
//! wrong password fails once, before any web form, with the account's token page as the way on,
//! and is never saved.
//!
//! Single sign-on (measured on 4.48.0 and master with Keycloak and a TOTP second factor): an
//! account made by it has no GitBucket password unless its owner set one, and GitBucket refuses
//! the identity provider's password like a wrong one. With the sign-in page's recorded `OpenID`
//! Connect form, the refusal leads with the token page. Opened for the password alone (an image's
//! "Add password"), a typed password is checked before it is kept: a refused one leads with the
//! browser and is not saved, an accepted one is.
//!
//! A server older than 4.48.0 (its `GET /user` answers the account id `0`, as 4.38.4 measured)
//! gets the access step's warning with GitBucket's releases as the way on; going on stays open.
//! `cargo test -p review-app --bin CodeView app::gitbucket_sign_in_walkthrough`

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::{Connection, Credential, ProviderKind};
use review_store::ConnectionStore;
use wiremock::{Request, ResponseTemplate};

use super::ReviewApp;
use super::mock_host::MockHost;
use super::walkthrough::{app, has, press, press_button, type_into, wait_until};
use cv_testkit::{Clicks, ScratchDir};

const USER: &str = "ada";
const PASSWORD: &str = "correct horse";
/// `ada:correct horse` as Basic auth sends it.
const BASIC: &str = "Basic YWRhOmNvcnJlY3QgaG9yc2U=";
/// The token the mock's Applications page shows once; it only ever reaches the mock.
const MADE_TOKEN: &str = "made-by-sign-in";
const PAGE_CSRF: &str = "page-csrf";
const SESSION_CSRF: &str = "session-csrf";
const SIGN_IN: &str = "Sign in and create token";
const PASSWORD_HINT: &str = "Your GitBucket password";
const KEEP: &str = "Keep the password for images in private repositories";

#[test]
fn signing_in_makes_a_token_and_keeps_the_password() {
    let scratch = ScratchDir::new("gitbucket-sign-in-keep");
    let host = GitBucket::start();
    let mut harness = app(&scratch, &[]);
    to_sign_in_step(&mut harness, &host.uri());
    sign_in(&mut harness, PASSWORD);
    wait_until(&mut harness, "the access step with the made token", |harness| {
        harness.query_by_label("What this token can do").is_some()
    });
    assert_eq!(host.tokens_made(), 1);
    save(&mut harness);
    let store = ConnectionStore::open(&scratch.app_paths()).expect("saved store");
    let saved = store.all().first().expect("one connection");
    assert_eq!(saved.kind, ProviderKind::GitBucket);
    assert_eq!(saved.token(), Some(MADE_TOKEN));
    assert_eq!(saved.password(), Some(PASSWORD), "kept for images, as ticked");
}

#[test]
fn signing_in_without_keeping_the_password_saves_none() {
    let scratch = ScratchDir::new("gitbucket-sign-in-drop");
    let host = GitBucket::start();
    let mut harness = app(&scratch, &[]);
    to_sign_in_step(&mut harness, &host.uri());
    untick_keep(&mut harness);
    sign_in(&mut harness, PASSWORD);
    wait_until(&mut harness, "the access step with the made token", |harness| {
        harness.query_by_label("What this token can do").is_some()
    });
    save(&mut harness);
    let store = ConnectionStore::open(&scratch.app_paths()).expect("saved store");
    let saved = store.all().first().expect("one connection");
    assert_eq!(saved.token(), Some(MADE_TOKEN));
    assert_eq!(saved.password(), None, "nothing of the password is stored");
}

/// A wrong password: one Basic check, no web form, one clear line with the account's token page.
#[test]
fn a_wrong_password_fails_once_with_the_token_page() {
    let scratch = ScratchDir::new("gitbucket-sign-in-wrong");
    let host = GitBucket::start();
    let mut harness = app(&scratch, &[]);
    to_sign_in_step(&mut harness, &host.uri());
    sign_in(&mut harness, "wrong");
    wait_until(&mut harness, "the refusal", |harness| {
        harness.query_by_label("GitBucket refused this username or password.").is_some()
    });
    let page = harness.get_by_role_and_label(Role::Button, "Open token page");
    assert!(page.rect().is_positive());
    assert_eq!(host.password_checks(), 1, "asked once");
    assert_eq!(host.sign_ins(), 0, "no web form saw the wrong password");
    assert_eq!(host.tokens_made(), 0);
    assert!(
        harness.query_by_label("What this token can do").is_none(),
        "the wizard stays on the sign-in step"
    );
}

/// Regression: a password GitBucket refused stayed in its field and was saved with a token pasted
/// afterwards, so every image sign-in would have posted it again.
#[test]
fn a_refused_password_is_not_saved_with_a_pasted_token() {
    let scratch = ScratchDir::new("gitbucket-sign-in-refused-kept");
    let host = GitBucket::start();
    let mut harness = app(&scratch, &[]);
    to_sign_in_step(&mut harness, &host.uri());
    sign_in(&mut harness, "wrong");
    wait_until(&mut harness, "the refusal", |harness| {
        harness.query_by_label("GitBucket refused this username or password.").is_some()
    });
    paste_token(&mut harness);
    wait_until(&mut harness, "the access step with the pasted token", |harness| {
        harness.query_by_label("What this token can do").is_some()
    });
    assert!(harness.query_by_label(OLDER_WARNING).is_none(), "master is no older server");
    save(&mut harness);
    let store = ConnectionStore::open(&scratch.app_paths()).expect("saved store");
    let saved = store.all().first().expect("one connection");
    assert_eq!(saved.token(), Some(MADE_TOKEN));
    assert_eq!(saved.password(), None, "the refused password is not kept");
}

/// An account made by single sign-on, signing in with its identity provider's password: refused
/// once by the Basic check, before any web form, and the one sentence leads with the token page,
/// since the server's sign-in page offers single sign-on.
#[test]
fn a_single_sign_on_account_is_led_to_the_token_page() {
    let scratch = ScratchDir::new("gitbucket-sign-in-sso");
    let host = GitBucket::start_with_single_sign_on();
    let mut harness = app(&scratch, &[]);
    to_sign_in_step(&mut harness, &host.uri());
    sign_in(&mut harness, IDENTITY_PROVIDER_PASSWORD);
    wait_until(&mut harness, "the refusal", |harness| {
        harness.query_by_label("GitBucket refused this username or password.").is_some()
    });
    assert!(has(&harness, SSO_SIGN_IN_FIX), "the single sign-on sentence");
    let page = harness.get_by_role_and_label(Role::Button, "Open token page");
    assert!(page.rect().is_positive());
    assert_eq!(host.password_checks(), 1, "asked once");
    assert_eq!(host.sign_ins(), 0, "no web form saw the password");
    assert_eq!(host.tokens_made(), 0);
}

/// Regression: opened for the password alone (an image's "Add password"), a typed password was
/// saved unchecked, so the identity provider's password of a single sign-on account was saved,
/// refused at every image and asked for again ("Fix password"), round after round. Now "Check
/// password" asks GitBucket first: the refusal leads with the browser, says what a GitBucket
/// password would cost, and nothing is saved.
#[test]
fn a_refused_password_for_images_is_not_saved() {
    let scratch = ScratchDir::new("gitbucket-password-refused");
    let host = GitBucket::start_with_single_sign_on();
    let connection = saved(&host);
    let mut harness = app(&scratch, std::slice::from_ref(&connection));
    to_password_field(&mut harness, &connection);
    type_password(&mut harness, IDENTITY_PROVIDER_PASSWORD);
    press_button(&mut harness, CHECK_PASSWORD);
    wait_until(&mut harness, "the refusal", |harness| {
        harness.query_by_label("GitBucket refused this password.").is_some()
    });
    assert!(has(&harness, SSO_IMAGES_FIX), "leads with the browser");
    assert!(has(&harness, "without your identity provider's second factor"), "names the cost");
    assert!(
        harness.query_by_role_and_label(Role::Button, "Sign in on GitBucket").is_some(),
        "GitBucket's sign-in page is a way on"
    );
    assert!(harness.query_by_label("What this token can do").is_none(), "stays at the password");
    assert_eq!((host.password_checks(), host.sign_ins(), host.tokens_made()), (1, 0, 0));
    let store = ConnectionStore::open(&scratch.app_paths()).expect("saved store");
    assert_eq!(store.all().first().expect("one connection").password(), None, "nothing saved");
}

/// A password GitBucket accepts (one the account's owner set) is checked, then saved with the
/// connection; no token is made for it.
#[test]
fn an_accepted_password_for_images_is_saved() {
    let scratch = ScratchDir::new("gitbucket-password-accepted");
    let host = GitBucket::start_with_single_sign_on();
    let connection = saved(&host);
    let mut harness = app(&scratch, std::slice::from_ref(&connection));
    to_password_field(&mut harness, &connection);
    type_password(&mut harness, PASSWORD);
    press_button(&mut harness, CHECK_PASSWORD);
    wait_until(&mut harness, "the access step", |harness| {
        harness.query_by_label("What this token can do").is_some()
    });
    save(&mut harness);
    let store = ConnectionStore::open(&scratch.app_paths()).expect("saved store");
    let saved = store.all().first().expect("one connection");
    assert_eq!(saved.password(), Some(PASSWORD));
    assert_eq!(saved.token(), Some(MADE_TOKEN), "the token stays");
    assert_eq!((host.password_checks(), host.sign_ins(), host.tokens_made()), (1, 0, 0));
}

/// A token pasted for a server older than 4.48.0: the access step warns with GitBucket's releases
/// and still lets the user go on; 4.48.0 and later (every other test here) show no warning.
#[test]
fn an_older_server_is_warned_of_on_the_access_step() {
    let scratch = ScratchDir::new("gitbucket-older-server");
    let host = GitBucket::start_older();
    let mut harness = app(&scratch, &[]);
    to_sign_in_step(&mut harness, &host.uri());
    paste_token(&mut harness);
    wait_until(&mut harness, "the access step with the warning", |harness| {
        harness.query_by_label(OLDER_WARNING).is_some()
    });
    let releases = harness.get_by_role_and_label(Role::Button, "GitBucket releases");
    assert!(releases.rect().is_positive(), "the releases page is a way on");
    save(&mut harness);
    let store = ConnectionStore::open(&scratch.app_paths()).expect("saved store");
    assert_eq!(store.all().first().expect("one connection").token(), Some(MADE_TOKEN));
}

const OLDER_WARNING: &str =
    "This GitBucket is older than 4.48.0, the oldest version Code View supports.";

/// The password of the image card's "Add password" for a single sign-on account: the
/// identity provider's, which GitBucket refuses.
const IDENTITY_PROVIDER_PASSWORD: &str = "identity provider pass";
const CHECK_PASSWORD: &str = "Check password";
const SSO_SIGN_IN_FIX: &str = "If you sign in to GitBucket through single sign-on, open the token \
                               page, sign in there and paste the token you create below";
const SSO_IMAGES_FIX: &str =
    "If you sign in through single sign-on, open these images in the browser";

/// A GitBucket connection on `host` with a working token and no password.
fn saved(host: &GitBucket) -> Connection {
    Connection {
        id: "gitbucket-1".to_owned(),
        name: "Team GitBucket".to_owned(),
        kind: ProviderKind::GitBucket,
        base_url: host.uri(),
        organizations: Vec::new(),
        token: Some(MADE_TOKEN.to_owned()),
        password: None,
    }
}

/// The sign-in step of `connection`, opened for its password as an image's "Add password" opens
/// it.
fn to_password_field(harness: &mut Harness<'_, ReviewApp>, connection: &Connection) {
    cv_runtime::intents::request_credential_fix(&harness.ctx, &connection.id, Credential::Password);
    wait_until(harness, "the password field", |harness| {
        harness.query_by(|node| node.placeholder() == Some(PASSWORD_HINT)).is_some()
    });
}

/// From the welcome screen through GitBucket's host step (the mock's address) to its sign-in step.
fn to_sign_in_step(harness: &mut Harness<'_, ReviewApp>, uri: &str) {
    wait_until(harness, "the welcome screen", |harness| {
        harness.query_by_label_contains("Your own GitBucket server").is_some()
    });
    assert!(
        harness.query_by_label_contains("GitBucket (Experimental)").is_some(),
        "GitBucket's row says its support is experimental"
    );
    harness.click_at(harness.get_by_label_contains("Your own GitBucket server").rect());
    type_into(harness, "https://git.example.com/gitbucket", uri);
    press_button(harness, "Continue");
    wait_until(harness, "the sign-in step", |harness| {
        harness.query_by_role_and_label(Role::Button, SIGN_IN).is_some()
    });
}

/// Types the username and `password`, then signs in.
fn sign_in(harness: &mut Harness<'_, ReviewApp>, password: &str) {
    type_into(harness, "Your GitBucket username", USER);
    type_password(harness, password);
    press_button(harness, SIGN_IN);
}

/// Types `password` into the password field, which shows it masked.
fn type_password(harness: &mut Harness<'_, ReviewApp>, password: &str) {
    let is_field =
        |node: &egui_kittest::kittest::AccessKitNode<'_>| node.placeholder() == Some(PASSWORD_HINT);
    harness.get_by(is_field).focus();
    harness.step();
    harness.get_by(is_field).type_text(password);
    let id = harness.get_by(is_field).accesskit_node().id();
    wait_until(harness, "the typed password, masked", |harness| {
        harness.query_by(|node| node.id() == id).is_some_and(|field| {
            field.value().is_some_and(|shown| shown.chars().count() == password.chars().count())
        })
    });
}

/// Pastes the token the mock accepts into the sign-in step's token field.
fn paste_token(harness: &mut Harness<'_, ReviewApp>) {
    let is_token_field = |node: &egui_kittest::kittest::AccessKitNode<'_>| {
        node.placeholder() == Some("Paste the token here; it is checked right away")
    };
    harness.get_by(is_token_field).focus();
    harness.step();
    harness.get_by(is_token_field).type_text(MADE_TOKEN);
}

/// Unticks "Keep the password".
fn untick_keep(harness: &mut Harness<'_, ReviewApp>) {
    press(harness, KEEP);
    wait_until(harness, "the unticked box", |harness| {
        harness.query_by_label(KEEP).is_some_and(|node| {
            node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::False)
        })
    });
}

/// From the access step through the groups step to the saved connection.
fn save(harness: &mut Harness<'_, ReviewApp>) {
    press_button(harness, "Continue");
    press_button(harness, "Save connection");
    wait_until(harness, "the saved confirmation", |harness| {
        harness.query_by_label_contains("is connected").is_some()
    });
}

/// The account id 4.48.0 and later answer for [`USER`].
const ACCOUNT_ID: u64 = 2;

/// GitBucket as master answers the one-step sign-in and the access check, with counters for what
/// was asked.
struct GitBucket {
    host: MockHost,
    counts: Arc<Counts>,
}

#[derive(Default)]
struct Counts {
    password_checks: AtomicUsize,
    sign_ins: AtomicUsize,
    tokens_made: AtomicUsize,
    /// The token form answered: the Applications page shows the token once.
    shows_token: AtomicBool,
}

impl GitBucket {
    fn start() -> Self {
        Self::start_on(SIGN_IN_PAGE, ACCOUNT_ID)
    }

    /// A server whose sign-in page also offers single sign-on.
    fn start_with_single_sign_on() -> Self {
        Self::start_on(SIGN_IN_PAGE_SSO, ACCOUNT_ID)
    }

    /// A server older than 4.48.0, whose `GET /user` answers the hard-coded account id `0`.
    fn start_older() -> Self {
        Self::start_on(SIGN_IN_PAGE, 0)
    }

    fn start_on(sign_in_page: &'static str, account_id: u64) -> Self {
        let counts = Arc::new(Counts::default());
        let answers = counts.clone();
        let host = MockHost::start(move |origin| {
            let origin = origin.to_owned();
            move |request: &Request| answer(&origin, &answers, (sign_in_page, account_id), request)
        });
        Self { host, counts }
    }

    fn uri(&self) -> String {
        self.host.uri()
    }

    fn password_checks(&self) -> usize {
        self.counts.password_checks.load(Ordering::SeqCst)
    }

    fn sign_ins(&self) -> usize {
        self.counts.sign_ins.load(Ordering::SeqCst)
    }

    fn tokens_made(&self) -> usize {
        self.counts.tokens_made.load(Ordering::SeqCst)
    }
}

fn header<'r>(request: &'r Request, name: &str) -> &'r str {
    request.headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default()
}

fn html(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body.to_owned(), "text/html;charset=utf-8")
}

fn redirect(origin: &str, to: &str) -> ResponseTemplate {
    ResponseTemplate::new(302).insert_header("Location", format!("{origin}{to}"))
}

fn json(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body.to_owned(), "application/json")
}

/// GitBucket master's answers (`setup::create_token` in the provider describes the steps).
fn answer(
    origin: &str,
    counts: &Counts,
    (sign_in_page, account_id): (&str, u64),
    request: &Request,
) -> ResponseTemplate {
    let user = format!(
        r#"{{"id":{account_id},"login":"{USER}","email":"ada@example.com","type":"User","site_admin":false,"created_at":"2026-12-16T08:12:55Z","url":"{origin}/api/v3/users/{USER}","html_url":"{origin}/{USER}","avatar_url":"{origin}/{USER}/_avatar"}}"#
    );
    let session = format!("JSESSIONID=node0session.node0; XSRF-TOKEN={SESSION_CSRF}");
    let is_signed_in = header(request, "cookie") == session;
    let path = request.url.path();
    match (request.method.as_str(), path) {
        ("GET", "/api/v3/user") => {
            let authorization = header(request, "authorization");
            if authorization.starts_with("Basic ") {
                counts.password_checks.fetch_add(1, Ordering::SeqCst);
            }
            if authorization == BASIC || authorization == format!("token {MADE_TOKEN}") {
                json(&user)
            } else {
                ResponseTemplate::new(401).set_body_raw(
                    r#"{ "message": "Bad credentials" }"#,
                    "application/json; charset=utf-8",
                )
            }
        }
        (
            "GET",
            "/api/v3/organizations"
            | "/api/v3/users"
            | "/api/v3/users/ada/orgs"
            | "/api/v3/users/ada/repos",
        ) => json("[]"),
        ("GET", "/signin") => html(sign_in_page)
            .append_header("Set-Cookie", "JSESSIONID=node0page.node0; Path=/; HttpOnly")
            .append_header("Set-Cookie", format!("XSRF-TOKEN={PAGE_CSRF}; Path=/")),
        ("POST", "/signin") => {
            let page = format!("JSESSIONID=node0page.node0; XSRF-TOKEN={PAGE_CSRF}");
            if header(request, "cookie") != page || header(request, "x-xsrf-token") != PAGE_CSRF {
                return forged();
            }
            counts.sign_ins.fetch_add(1, Ordering::SeqCst);
            let body = String::from_utf8_lossy(&request.body);
            if body != "userName=ada&password=correct+horse" {
                return redirect(origin, "/signin");
            }
            redirect(origin, "/")
                .append_header("Set-Cookie", "JSESSIONID=node0session.node0; Path=/; HttpOnly")
                .append_header("Set-Cookie", format!("XSRF-TOKEN={SESSION_CSRF}; Path=/"))
        }
        ("GET", "/ada/_application") if is_signed_in => {
            if counts.shows_token.swap(false, Ordering::SeqCst) {
                html(&format!(
                    "{APPLICATION_PAGE}<input type=\"text\" value=\"{MADE_TOKEN}\" \
                     class=\"form-control input-sm\" id=\"generated-token\" readonly>"
                ))
            } else {
                html(APPLICATION_PAGE)
            }
        }
        ("POST", "/ada/_personalToken") if is_signed_in => {
            if header(request, "x-xsrf-token") != SESSION_CSRF {
                return forged();
            }
            if String::from_utf8_lossy(&request.body) != "note=Code+View" {
                return ResponseTemplate::new(400);
            }
            counts.tokens_made.fetch_add(1, Ordering::SeqCst);
            counts.shows_token.store(true, Ordering::SeqCst);
            redirect(origin, "/ada/_application")
        }
        ("GET", "/signout") => redirect(origin, "/"),
        _ => ResponseTemplate::new(404),
    }
}

/// What master answers a form posted without the session's CSRF token.
fn forged() -> ResponseTemplate {
    ResponseTemplate::new(403).set_body_raw(
        "The request has no valid CSRF token. Reload the page and try again.",
        "text/html;charset=utf-8",
    )
}

/// The sign-in form of GitBucket's sign-in page, as master renders it.
const SIGN_IN_PAGE: &str = r#"<form action="/signin" method="POST" validate="true" autocomplete="off">
<input type="hidden" name="org.scalatra.CsrfTokenSupport.key" value="page-csrf"/>
<input type="text" name="userName" id="userName" class="form-control" autofocus value=""/>
<input type="password" name="password" id="password" class="form-control" value=""/>
</form>"#;

/// The sign-in forms of GitBucket's sign-in page with single sign-on (`OpenID` Connect) on, as
/// master rendered them against Keycloak: the single sign-on form above the password form.
const SIGN_IN_PAGE_SSO: &str = r#"<form action="/signin/oidc" method="POST">
<input type="hidden" name="org.scalatra.CsrfTokenSupport.key" value="page-csrf"/>
<input type="hidden" name="hash"/>
<input type="submit" class="btn btn-success" value="Sign in with OpenID Connect"
onClick="this.form.hash.value = window.location.hash;"/>
</form>
<form action="/signin" method="POST" validate="true" autocomplete="off">
<input type="hidden" name="org.scalatra.CsrfTokenSupport.key" value="page-csrf"/>
<input type="text" name="userName" id="userName" class="form-control" autofocus value=""/>
<input type="password" name="password" id="password" class="form-control" value=""/>
</form>"#;

/// The token form of GitBucket's Applications page, as master renders it.
const APPLICATION_PAGE: &str = r#"<form method="POST" action="/ada/_personalToken" validate="true" autocomplete="off">
<input type="text" name="note" id="note" class="form-control"/>
</form>"#;
