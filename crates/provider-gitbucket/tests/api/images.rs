//! Images: repository files through the API with the token, attachments and avatars through a web
//! session the provider signs in for with the connection's password. Answers recorded from
//! GitBucket 4.48.0 and master (its CSRF token), as the provider's `images`, `session` and `web`
//! modules describe them.

use std::time::Duration;

use review_core::Provider;
use review_core::http::image::{Body, Validators};
use wiremock::matchers::{body_string, header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::support::{self, API, LOGIN, REPO, TOKEN, user};

const ATTACHMENT: &str = "179741190734233a55d3pUq";
const PASSWORD: &str = "s3cret pass";
const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 13, 10, 26, 10];

fn png() -> ResponseTemplate {
    ResponseTemplate::new(200).insert_header("Content-Type", "image/png").set_body_bytes(PNG)
}

/// What GitBucket answers a web route without a (valid) session: 401, an empty `text/html` body.
fn refused() -> ResponseTemplate {
    ResponseTemplate::new(401).set_body_raw("", "text/html;charset=utf-8")
}

/// GitBucket's answer to a sign-in that opened the session `id`, as recorded behind a prefix.
fn signed_in(server: &MockServer, id: &str) -> ResponseTemplate {
    ResponseTemplate::new(302)
        .insert_header("Location", format!("{}/gitbucket/;jsessionid={id}", server.uri()))
        .insert_header("Set-Cookie", format!("JSESSIONID={id}; Path=/gitbucket; HttpOnly"))
}

/// The session cookie GitBucket 4.48.0's sign-in page sets, as recorded behind a prefix.
const PAGE_SESSION: &str = "JSESSIONID=node0page.node0";

/// GitBucket 4.48.0's sign-in page: a new session and the form, no CSRF token.
async fn sign_in_page(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/gitbucket/signin"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Set-Cookie", format!("{PAGE_SESSION}; Path=/gitbucket; HttpOnly"))
                .set_body_raw(support::page("signin_4.48.0"), "text/html;charset=utf-8"),
        )
        .mount(server)
        .await;
}

/// The form GitBucket's sign-in page posts, for [`LOGIN`] and [`PASSWORD`], with the page's
/// session.
fn sign_in() -> wiremock::MockBuilder {
    Mock::given(method("POST"))
        .and(path("/gitbucket/signin"))
        .and(header("cookie", PAGE_SESSION))
        .and(header("content-type", "application/x-www-form-urlencoded"))
        .and(body_string(format!("userName={LOGIN}&password=s3cret+pass")))
}

fn attachment_path() -> String {
    format!("/gitbucket/{REPO}/_attached/{ATTACHMENT}")
}

fn attachment_url(server: &MockServer) -> String {
    format!("{}{}", server.uri(), attachment_path())
}

async fn fetch(provider: &impl Provider, url: &str) -> Body {
    provider.fetch_image(REPO, url, 1024, &Validators::NONE).await.expect("an answer")
}

fn is_png(body: &Body) -> bool {
    matches!(body, Body::Image(image) if image.bytes[..] == PNG)
}

async fn requests(server: &MockServer, verb: &str, at: &str) -> Vec<Request> {
    let all = server.received_requests().await.expect("recorded");
    all.into_iter()
        .filter(|request| request.method.as_str() == verb && request.url.path() == at)
        .collect()
}

/// A web `raw` or `blob` address of a repository file loads through the API with the token.
#[tokio::test]
async fn repository_files_load_through_the_api_with_the_token() {
    let server = MockServer::start().await;
    let provider = support::with_password(&server, None);
    Mock::given(method("GET"))
        .and(path(format!("{API}/repos/{REPO}/raw/feature/x/docs/a.png")))
        .and(header("authorization", format!("token {TOKEN}").as_str()))
        .respond_with(png())
        .expect(2)
        .mount(&server)
        .await;
    let raw = format!("{}/gitbucket/{REPO}/raw/feature/x/docs/a.png", server.uri());
    assert!(is_png(&fetch(&provider, &raw).await));
    let blob = format!("{}/gitbucket/{REPO}/blob/feature/x/docs/a.png?raw=true", server.uri());
    assert!(is_png(&fetch(&provider, &blob).await));

    // A file the API does not know falls back to the web address.
    Mock::given(method("GET"))
        .and(path(format!("/gitbucket/{REPO}/raw/main/b.png")))
        .respond_with(png())
        .expect(1)
        .mount(&server)
        .await;
    let missing = format!("{}/gitbucket/{REPO}/raw/main/b.png", server.uri());
    assert!(is_png(&fetch(&provider, &missing).await));
    let web = requests(&server, "GET", &format!("/gitbucket/{REPO}/raw/main/b.png")).await;
    assert!(web.iter().all(|request| !request.headers.contains_key("authorization")));
}

/// A public attachment or avatar loads without a session and without a sign-in.
#[tokio::test]
async fn public_images_load_without_signing_in() {
    let server = MockServer::start().await;
    let provider = support::with_password(&server, Some(PASSWORD));
    Mock::given(method("GET"))
        .and(path("/gitbucket/octo/_avatar"))
        .respond_with(png())
        .mount(&server)
        .await;
    sign_in().respond_with(signed_in(&server, "unused")).expect(0).mount(&server).await;
    let avatar = format!("{}/gitbucket/octo/_avatar", server.uri());
    assert!(is_png(&fetch(&provider, &avatar).await));
}

/// A private attachment: refused without a session, one sign-in with the password (posted with
/// the sign-in page's cookie, its 302 not followed), then the image with the session's cookie.
/// Twenty images at once share that one sign-in.
#[tokio::test]
async fn a_private_attachment_signs_in_once_and_loads_with_the_session() {
    let server = MockServer::start().await;
    user(&server).await;
    let provider = support::with_password(&server, Some(PASSWORD));
    sign_in_page(&server).await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .and(header("cookie", "JSESSIONID=node0first.node0"))
        .respond_with(png())
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .respond_with(refused())
        .mount(&server)
        .await;
    sign_in()
        .respond_with(signed_in(&server, "node0first.node0").set_delay(Duration::from_millis(100)))
        .expect(1)
        .mount(&server)
        .await;

    let url = attachment_url(&server);
    let bodies = futures_util::future::join_all((0..20).map(|_| fetch(&provider, &url))).await;
    assert!(bodies.iter().all(is_png), "{bodies:?}");
    assert_eq!(requests(&server, "GET", "/gitbucket/signin").await.len(), 1);
    let posts = requests(&server, "POST", "/gitbucket/signin").await;
    assert!(
        !posts[0].headers.contains_key("x-xsrf-token"),
        "4.48.0 sets no CSRF token, so none is sent"
    );
    assert!(
        requests(&server, "GET", "/gitbucket/").await.is_empty(),
        "the sign-in's redirect is not followed"
    );
}

/// A session that expired (GitBucket answers as for none) signs in once more and asks once more;
/// one still refused then is private, without a third sign-in.
#[tokio::test]
async fn an_expired_session_signs_in_once_more() {
    let server = MockServer::start().await;
    user(&server).await;
    let provider = support::with_password(&server, Some(PASSWORD));
    sign_in_page(&server).await;
    sign_in()
        .respond_with(signed_in(&server, "node0a.node0"))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    sign_in().respond_with(signed_in(&server, "node0b.node0")).mount(&server).await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .and(header("cookie", "JSESSIONID=node0a.node0"))
        .respond_with(png())
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .and(header("cookie", "JSESSIONID=node0b.node0"))
        .respond_with(png())
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .respond_with(refused())
        .mount(&server)
        .await;

    let url = attachment_url(&server);
    assert!(is_png(&fetch(&provider, &url).await), "signed in with session a");
    assert!(is_png(&fetch(&provider, &url).await), "a expired: signed in with session b");
    assert_eq!(requests(&server, "POST", "/gitbucket/signin").await.len(), 2);
    let gone = fetch(&provider, &url).await;
    assert!(matches!(gone, Body::Private), "{gone:?}");
    assert_eq!(
        requests(&server, "POST", "/gitbucket/signin").await.len(),
        3,
        "b expired: one more sign-in, whose session is refused too, and no further one"
    );
}

/// A refused password comes back as such, and the form is never asked again with it.
#[tokio::test]
async fn a_wrong_password_is_reported_and_never_tried_again() {
    let server = MockServer::start().await;
    user(&server).await;
    let provider = support::with_password(&server, Some(PASSWORD));
    sign_in_page(&server).await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .respond_with(refused())
        .mount(&server)
        .await;
    sign_in()
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header(
                    "Location",
                    format!("{}/gitbucket/signin;jsessionid=node0x.node0", server.uri()),
                )
                .insert_header("Set-Cookie", "JSESSIONID=node0x.node0; Path=/gitbucket; HttpOnly"),
        )
        .expect(1)
        .mount(&server)
        .await;

    let url = attachment_url(&server);
    for _ in 0..3 {
        let Body::NeedsPassword { refused: Some(problem) } = fetch(&provider, &url).await else {
            panic!("a refused password");
        };
        assert!(problem.title.contains("refused the password"), "{problem:?}");
    }
}

/// An account made by single sign-on with the identity provider's password saved (recorded on
/// 4.48.0 and master with Keycloak): GitBucket refuses it like a wrong one, and since its sign-in
/// page offers single sign-on, the refusal leads with the browser and names what a GitBucket
/// password costs (it skips the second factor) instead of only asking for it again. A server
/// without single sign-on keeps asking for the current password and names no single sign-on.
#[tokio::test]
async fn a_refusal_on_a_single_sign_on_server_leads_with_the_browser() {
    for (page, offers_single_sign_on) in
        [("signin_4.48.0", false), ("signin_sso_4.48.0", true), ("signin_sso_master", true)]
    {
        let server = MockServer::start().await;
        user(&server).await;
        let provider = support::with_password(&server, Some(PASSWORD));
        Mock::given(method("GET"))
            .and(path("/gitbucket/signin"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header(
                        "Set-Cookie",
                        format!("{PAGE_SESSION}; Path=/gitbucket; HttpOnly"),
                    )
                    .set_body_raw(support::page(page), "text/html;charset=utf-8"),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(attachment_path()))
            .respond_with(refused())
            .mount(&server)
            .await;
        sign_in()
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("Location", format!("{}/gitbucket/signin", server.uri())),
            )
            .expect(1)
            .mount(&server)
            .await;
        let url = attachment_url(&server);
        for _ in 0..2 {
            let Body::NeedsPassword { refused: Some(problem) } = fetch(&provider, &url).await
            else {
                panic!("a refused password");
            };
            assert_eq!(problem.title, "GitBucket refused the password saved for this connection.");
            if offers_single_sign_on {
                assert!(
                    problem.fix.starts_with(
                        "If you sign in through single sign-on, open these images in the browser"
                    ),
                    "{page}: {}",
                    problem.fix
                );
                assert!(problem.fix.contains("without your identity provider's second factor"));
            } else {
                assert!(!problem.fix.contains("single sign-on"), "{page}: {}", problem.fix);
            }
            assert_eq!(problem.actions[0].url, format!("{}/gitbucket/signin", server.uri()));
        }
    }
}

/// GitBucket 4.48.0 signs the sign-in page's session in and sets no new cookie: the image goes
/// with the page's session.
#[tokio::test]
async fn a_sign_in_without_a_new_cookie_keeps_the_pages_session() {
    let server = MockServer::start().await;
    user(&server).await;
    let provider = support::with_password(&server, Some(PASSWORD));
    sign_in_page(&server).await;
    sign_in()
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", format!("{}/gitbucket/", server.uri())),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .and(header("cookie", PAGE_SESSION))
        .respond_with(png())
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .respond_with(refused())
        .mount(&server)
        .await;
    assert!(is_png(&fetch(&provider, &attachment_url(&server)).await));
}

/// GitBucket after 4.48.0 (master, recorded; the values shortened so that the secret scan reads
/// no token in them): the sign-in page sets the CSRF token as the cookie `XSRF-TOKEN`, a sign-in
/// without it in `X-XSRF-TOKEN` is refused with 403, and the sign-in replaces session and token;
/// the image goes with the new session.
#[tokio::test]
async fn a_sign_in_sends_the_csrf_token_the_server_set() {
    let server = MockServer::start().await;
    user(&server).await;
    let provider = support::with_password(&server, Some(PASSWORD));
    let page_session = "JSESSIONID=node0page.node0";
    let page_token = "page-csrf";
    Mock::given(method("GET"))
        .and(path("/gitbucket/signin"))
        .respond_with(
            ResponseTemplate::new(200)
                .append_header(
                    "Set-Cookie",
                    format!("{page_session}; Path=/gitbucket; HttpOnly; SameSite=Lax"),
                )
                .append_header(
                    "Set-Cookie",
                    format!("XSRF-TOKEN={page_token}; Path=/gitbucket; SameSite=Lax"),
                )
                .set_body_raw(support::page("signin_master"), "text/html;charset=utf-8"),
        )
        .mount(&server)
        .await;
    let session = "JSESSIONID=node0session.node0";
    let token = "session-csrf";
    Mock::given(method("POST"))
        .and(path("/gitbucket/signin"))
        .and(header("cookie", format!("{page_session}; XSRF-TOKEN={page_token}").as_str()))
        .and(header("x-xsrf-token", page_token))
        .and(body_string(format!("userName={LOGIN}&password=s3cret+pass")))
        .respond_with(
            ResponseTemplate::new(302)
                .append_header(
                    "Set-Cookie",
                    format!("{session}; Path=/gitbucket; HttpOnly; SameSite=Lax"),
                )
                .append_header("Set-Cookie", format!("XSRF-TOKEN={token}; Path=/gitbucket"))
                .insert_header("Location", format!("{}/gitbucket/", server.uri())),
        )
        .expect(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/gitbucket/signin"))
        .respond_with(ResponseTemplate::new(403).set_body_raw(
            "The request has no valid CSRF token. Reload the page and try again.",
            "text/html;charset=utf-8",
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .and(header("cookie", format!("{session}; XSRF-TOKEN={token}").as_str()))
        .respond_with(png())
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .respond_with(refused())
        .mount(&server)
        .await;
    assert!(is_png(&fetch(&provider, &attachment_url(&server)).await));
}

/// A sign-in GitBucket refuses as a form (master's 403 without a CSRF token) is remembered like
/// a refused password: images never post it again.
#[tokio::test]
async fn a_refused_sign_in_form_is_not_posted_again() {
    let server = MockServer::start().await;
    user(&server).await;
    let provider = support::with_password(&server, Some(PASSWORD));
    sign_in_page(&server).await;
    sign_in()
        .respond_with(ResponseTemplate::new(403).set_body_raw(
            "The request has no valid CSRF token. Reload the page and try again.",
            "text/html;charset=utf-8",
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .respond_with(refused())
        .mount(&server)
        .await;
    for _ in 0..2 {
        let body = fetch(&provider, &attachment_url(&server)).await;
        assert!(matches!(body, Body::NeedsPassword { refused: Some(_) }), "{body:?}");
    }
}

/// Without a password the image says so, and nothing is posted.
#[tokio::test]
async fn without_a_password_the_image_asks_for_one() {
    let server = MockServer::start().await;
    user(&server).await;
    let provider = support::with_password(&server, None);
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .respond_with(refused())
        .mount(&server)
        .await;
    sign_in().respond_with(signed_in(&server, "unused")).expect(0).mount(&server).await;
    let body = fetch(&provider, &attachment_url(&server)).await;
    assert!(matches!(body, Body::NeedsPassword { refused: None }), "{body:?}");
}

/// Neither the cookie nor the token reach another host: not an image there, not a redirect there.
#[tokio::test]
async fn credentials_never_reach_another_host() {
    let server = MockServer::start().await;
    let other = MockServer::start().await;
    user(&server).await;
    let provider = support::with_password(&server, Some(PASSWORD));
    sign_in_page(&server).await;
    sign_in().respond_with(signed_in(&server, "node0s.node0")).mount(&server).await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .and(header("cookie", "JSESSIONID=node0s.node0"))
        .respond_with(png())
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .respond_with(refused())
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/gitbucket/octo/_avatar"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", format!("{}/avatar.png", other.uri())),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET")).respond_with(png()).mount(&other).await;

    assert!(is_png(&fetch(&provider, &attachment_url(&server)).await), "the session is open");
    let avatar = format!("{}/gitbucket/octo/_avatar", server.uri());
    assert!(is_png(&fetch(&provider, &avatar).await), "redirected to the other host");
    let elsewhere = format!("{}/gitbucket/{REPO}/raw/main/a.png", other.uri());
    assert!(is_png(&fetch(&provider, &elsewhere).await));

    let received = other.received_requests().await.expect("recorded");
    assert_eq!(received.len(), 2);
    for request in received {
        assert!(
            !request.headers.contains_key("cookie")
                && !request.headers.contains_key("authorization"),
            "{request:?}"
        );
    }
    let redirected = requests(&server, "GET", "/gitbucket/octo/_avatar").await;
    assert!(redirected.iter().all(|request| !request.headers.contains_key("authorization")));
}

/// An attachment GitBucket's editor wrote with the server's configured base URL, another than the
/// connection's, loads from the connection's host.
#[tokio::test]
async fn an_attachment_written_with_another_base_url_loads_from_the_connection() {
    let server = MockServer::start().await;
    let provider = support::with_password(&server, None);
    Mock::given(method("GET"))
        .and(path(attachment_path()))
        .respond_with(png())
        .expect(1)
        .mount(&server)
        .await;
    // Nothing listens on the discard port: only the connection's host can answer.
    let written = format!("http://127.0.0.1:9/{REPO}/_attached/{ATTACHMENT}");
    assert!(is_png(&fetch(&provider, &written).await));
}
