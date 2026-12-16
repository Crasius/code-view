//! GitBucket's one-step sign-in in the connection wizard, like a user: the real app and GitBucket
//! provider against a mock GitBucket that answers as master does (the CSRF token as the cookie
//! `XSRF-TOKEN`, refused without it), no network, no real account. Username and password make a
//! token on GitBucket's own pages, the wizard checks it and goes on to the access step, and the
//! saved connection holds that token and the password only when "Keep the password" stayed on. A
//! wrong password fails once, before any web form, with the account's token page as the way on,
//! and is never saved.
//! `cargo test -p review-app --bin CodeView app::gitbucket_sign_in_walkthrough`

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use review_core::ProviderKind;
use review_store::ConnectionStore;
use wiremock::{Request, ResponseTemplate};

use super::ReviewApp;
use super::mock_host::MockHost;
use super::walkthrough::{app, press, press_button, type_into, wait_until};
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
    let is_token_field = |node: &egui_kittest::kittest::AccessKitNode<'_>| {
        node.placeholder() == Some("Paste the token here; it is checked right away")
    };
    harness.get_by(is_token_field).focus();
    harness.step();
    harness.get_by(is_token_field).type_text(MADE_TOKEN);
    wait_until(&mut harness, "the access step with the pasted token", |harness| {
        harness.query_by_label("What this token can do").is_some()
    });
    save(&mut harness);
    let store = ConnectionStore::open(&scratch.app_paths()).expect("saved store");
    let saved = store.all().first().expect("one connection");
    assert_eq!(saved.token(), Some(MADE_TOKEN));
    assert_eq!(saved.password(), None, "the refused password is not kept");
}

/// From the welcome screen through GitBucket's host step (the mock's address) to its sign-in step.
fn to_sign_in_step(harness: &mut Harness<'_, ReviewApp>, uri: &str) {
    wait_until(harness, "the welcome screen", |harness| {
        harness.query_by_label_contains("Your own GitBucket server").is_some()
    });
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
    press_button(harness, SIGN_IN);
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
        let counts = Arc::new(Counts::default());
        let answers = counts.clone();
        let host = MockHost::start(move |origin| {
            let origin = origin.to_owned();
            move |request: &Request| answer(&origin, &answers, request)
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
fn answer(origin: &str, counts: &Counts, request: &Request) -> ResponseTemplate {
    let user = format!(
        r#"{{"id":2,"login":"{USER}","email":"ada@example.com","type":"User","site_admin":false,"created_at":"2026-12-16T08:12:55Z","url":"{origin}/api/v3/users/{USER}","html_url":"{origin}/{USER}","avatar_url":"{origin}/{USER}/_avatar"}}"#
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
        ("GET", "/signin") => html(SIGN_IN_PAGE)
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

/// The token form of GitBucket's Applications page, as master renders it.
const APPLICATION_PAGE: &str = r#"<form method="POST" action="/ada/_personalToken" validate="true" autocomplete="off">
<input type="text" name="note" id="note" class="form-control"/>
</form>"#;
