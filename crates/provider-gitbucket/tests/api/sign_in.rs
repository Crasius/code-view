//! The one-step sign-in: a token made with a username and password on GitBucket's own pages, as
//! `setup::create_token` describes it. Pages recorded from GitBucket 4.48.0 and master (which asks
//! for a CSRF token), behind the mock's prefix `/gitbucket`; the generated token is replaced.

use review_core::{Provider, SignInFailure};
use wiremock::matchers::{body_string, header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::support::{self, API};

/// The account of the recorded pages and the password typed for it.
const USER: &str = "root";
const PASSWORD: &str = "s3cret pass";
/// `root:s3cret pass` as Basic auth sends it.
const BASIC: &str = "Basic cm9vdDpzM2NyZXQgcGFzcw==";
/// The token the recorded Applications page shows, replaced.
const TOKEN: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c";

/// The cookies and CSRF tokens of one recorded visit; `None` tokens for 4.48.0, which has none.
struct Visit {
    version: &'static str,
    page_session: &'static str,
    page_csrf: Option<&'static str>,
    session: &'static str,
    csrf: Option<&'static str>,
}

const V448: Visit = Visit {
    version: "4.48.0",
    page_session: "JSESSIONID=node01evcp1ogelhyg1gpo1rp17mi5f564.node0",
    page_csrf: None,
    // 4.48.0 signs the sign-in page's session in.
    session: "JSESSIONID=node01evcp1ogelhyg1gpo1rp17mi5f564.node0",
    csrf: None,
};

const MASTER: Visit = Visit {
    version: "master",
    page_session: "JSESSIONID=node018ybez8usmfu5gbtoheout1xv0.node0",
    page_csrf: Some("205af2039753f5d484ce06f7f0119b25f78b6d0a"),
    session: "JSESSIONID=node0y2uze4yj43ks12t1kltxafuj41.node0",
    csrf: Some("a10939cefdcb38fc3d0844e65c447c93313f7cab"),
};

impl Visit {
    /// The `Cookie` header after the sign-in.
    fn cookie(&self) -> String {
        match self.csrf {
            Some(csrf) => format!("{}; XSRF-TOKEN={csrf}", self.session),
            None => self.session.to_owned(),
        }
    }

    fn page_cookie(&self) -> String {
        match self.page_csrf {
            Some(csrf) => format!("{}; XSRF-TOKEN={csrf}", self.page_session),
            None => self.page_session.to_owned(),
        }
    }
}

fn html(body: String) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body, "text/html;charset=utf-8")
}

fn redirect(server: &MockServer, to: &str) -> ResponseTemplate {
    ResponseTemplate::new(302).insert_header("Location", format!("{}/gitbucket{to}", server.uri()))
}

/// What master answers a form posted without the session's CSRF token.
fn forged() -> ResponseTemplate {
    ResponseTemplate::new(403).set_body_raw(
        "The request has no valid CSRF token. Reload the page and try again.",
        "text/html;charset=utf-8",
    )
}

/// `GET /user` with Basic auth: the account for the right password, else `Bad credentials`.
async fn basic_user(server: &MockServer) {
    let mut user = support::fixture("user");
    user["login"] = USER.into();
    Mock::given(method("GET"))
        .and(path(format!("{API}/user")))
        .and(header("authorization", BASIC))
        .respond_with(support::ok_json(user))
        .with_priority(1)
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{API}/user")))
        .respond_with(
            ResponseTemplate::new(401).set_body_raw(
                r#"{ "message": "Bad credentials" }"#,
                "application/json; charset=utf-8",
            ),
        )
        .mount(server)
        .await;
}

/// The sign-in page of `visit` with `body`, setting its cookies.
async fn sign_in_page(server: &MockServer, visit: &Visit, body: String) {
    let mut page = html(body)
        .append_header("Set-Cookie", format!("{}; Path=/gitbucket; HttpOnly", visit.page_session));
    if let Some(csrf) = visit.page_csrf {
        page = page.append_header("Set-Cookie", format!("XSRF-TOKEN={csrf}; Path=/gitbucket"));
    }
    Mock::given(method("GET"))
        .and(path("/gitbucket/signin"))
        .respond_with(page)
        .mount(server)
        .await;
}

/// A form POST to `at` as `visit` sends it: its cookies and, where the server set one, its CSRF
/// token; master refuses every other POST there.
fn post(at: &str, cookie: &str, csrf: Option<&str>) -> wiremock::MockBuilder {
    let mut mock = Mock::given(method("POST"))
        .and(path(format!("/gitbucket{at}")))
        .and(header("cookie", cookie));
    if let Some(csrf) = csrf {
        mock = mock.and(header("x-xsrf-token", csrf));
    }
    mock
}

/// The whole recorded visit of `visit`: sign-in, the Applications page before and after the token
/// form, sign-out.
async fn gitbucket(server: &MockServer, visit: &Visit) {
    basic_user(server).await;
    sign_in_page(server, visit, support::page(&format!("signin_{}", visit.version))).await;
    let mut signed_in = redirect(server, "/");
    if visit.csrf.is_some() {
        signed_in = signed_in
            .append_header("Set-Cookie", format!("{}; Path=/gitbucket; HttpOnly", visit.session))
            .append_header(
                "Set-Cookie",
                format!("XSRF-TOKEN={}; Path=/gitbucket", visit.csrf.unwrap_or_default()),
            );
    }
    post("/signin", &visit.page_cookie(), visit.page_csrf)
        .and(body_string("userName=root&password=s3cret+pass"))
        .respond_with(signed_in)
        .with_priority(1)
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/gitbucket/root/_application"))
        .and(header("cookie", visit.cookie().as_str()))
        .respond_with(html(support::page(&format!("application_{}", visit.version))))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(server)
        .await;
    post("/root/_personalToken", &visit.cookie(), visit.csrf)
        .and(body_string("note=Code+View"))
        .respond_with(redirect(server, "/root/_application"))
        .with_priority(1)
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/gitbucket/root/_application"))
        .and(header("cookie", visit.cookie().as_str()))
        .respond_with(html(support::page(&format!("application_generated_{}", visit.version))))
        .with_priority(2)
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/gitbucket/signout"))
        .respond_with(redirect(server, "/"))
        .mount(server)
        .await;
    Mock::given(method("POST")).respond_with(forged()).with_priority(5).mount(server).await;
}

async fn create(server: &MockServer, user: &str, password: &str) -> Result<String, SignInFailure> {
    let provider = support::start_on(support::connection(&support::web_root(server), None, None));
    provider.create_token(user, password).await
}

async fn requests(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.expect("recorded")
}

/// How many requests `verb` sent to `at` (below the prefix).
async fn count(server: &MockServer, verb: &str, at: &str) -> usize {
    let at = format!("/gitbucket{at}");
    requests(server)
        .await
        .iter()
        .filter(|request| request.method.as_str() == verb && request.url.path() == at)
        .count()
}

/// One sign-in, one token, one sign-out.
async fn assert_one_visit(server: &MockServer) {
    assert_eq!(count(server, "POST", "/signin").await, 1);
    assert_eq!(count(server, "POST", "/root/_personalToken").await, 1);
    assert_eq!(count(server, "GET", "/signout").await, 1);
}

/// The password goes to the Basic check and the sign-in form, nowhere else.
async fn assert_password_only_where_needed(server: &MockServer) {
    for request in requests(server).await {
        let body = String::from_utf8_lossy(&request.body);
        let carries = body.contains("s3cret") || request.url.as_str().contains("s3cret");
        let is_sign_in =
            request.method.as_str() == "POST" && request.url.path() == "/gitbucket/signin";
        assert!(!carries || is_sign_in, "the password went to {}", request.url.path());
        let is_basic = request.headers.get("authorization").is_some_and(|value| value == BASIC);
        assert!(!is_basic || request.url.path() == format!("{API}/user"));
    }
}

#[tokio::test]
async fn makes_a_token_on_gitbucket_4_48_0() {
    let server = MockServer::start().await;
    gitbucket(&server, &V448).await;
    assert_eq!(create(&server, USER, PASSWORD).await.as_deref(), Ok(TOKEN));
    assert_one_visit(&server).await;
    let posts: Vec<Request> = requests(&server)
        .await
        .into_iter()
        .filter(|request| request.method.as_str() == "POST")
        .collect();
    assert!(posts.iter().all(|request| !request.headers.contains_key("x-xsrf-token")));
    assert_password_only_where_needed(&server).await;
}

/// Master's CSRF token: read from the sign-in page's cookie for the sign-in, from the sign-in's
/// answer for the token form; both posts are refused without it ([`forged`]).
#[tokio::test]
async fn makes_a_token_on_gitbucket_master_with_its_csrf_token() {
    let server = MockServer::start().await;
    gitbucket(&server, &MASTER).await;
    assert_eq!(create(&server, USER, PASSWORD).await.as_deref(), Ok(TOKEN));
    assert_one_visit(&server).await;
    assert_password_only_where_needed(&server).await;
}

/// A wrong password (or an unknown user, which GitBucket answers alike) fails once, before any
/// web form saw it, with the token page of the typed user as the way on.
#[tokio::test]
async fn a_wrong_password_fails_once_before_the_sign_in_form() {
    let server = MockServer::start().await;
    gitbucket(&server, &V448).await;
    let failure = create(&server, USER, "wrong").await.expect_err("refused");
    assert_eq!(failure.title, "GitBucket refused this username or password.");
    assert!(!failure.fix.contains("single sign-on"), "{}", failure.fix);
    assert_eq!(failure.actions.len(), 1);
    assert_eq!(failure.actions[0].url, format!("{}/gitbucket/root/_application", server.uri()));
    let all = requests(&server).await;
    assert_eq!(all.iter().filter(|request| request.url.path() == format!("{API}/user")).count(), 1);
    assert!(all.iter().all(|request| request.method.as_str() == "GET"), "nothing was posted");
}

/// A server with single sign-on (its sign-in page posts to `/signin/oidc`, as master's
/// `signinform.scala.html` renders it with `OpenID` Connect on) says why a password may fail.
#[tokio::test]
async fn a_refusal_on_a_single_sign_on_server_says_why() {
    let server = MockServer::start().await;
    basic_user(&server).await;
    let page = support::page("signin_master").replacen(
        "<form action=\"/signin\"",
        "<form action=\"/signin/oidc\" method=\"POST\"><input type=\"submit\" value=\"Sign in \
         with OpenID Connect\"/></form>\n<form action=\"/signin\"",
        1,
    );
    sign_in_page(&server, &MASTER, page).await;
    let failure = create(&server, "ada", PASSWORD).await.expect_err("refused");
    assert!(failure.fix.contains("single sign-on"), "{}", failure.fix);
    assert_eq!(failure.actions[0].url, format!("{}/gitbucket/ada/_application", server.uri()));
}

/// The token form answered but the page shows no `generated-token` element: no token is guessed,
/// and the failure says one named "Code View" may exist.
#[tokio::test]
async fn an_unrecognized_token_page_reads_no_token() {
    let server = MockServer::start().await;
    gitbucket(&server, &V448).await;
    // The page after the form, without the token's element.
    Mock::given(method("GET"))
        .and(path("/gitbucket/root/_application"))
        .respond_with(html(support::page("application_4.48.0")))
        .with_priority(1)
        .mount(&server)
        .await;
    let failure = create(&server, USER, PASSWORD).await.expect_err("no token read");
    assert_eq!(
        failure.title,
        "GitBucket's pages did not look as Code View expects, so it read no token."
    );
    assert!(failure.fix.contains("\"Code View\""), "{}", failure.fix);
}

/// A page without the token form (another page under that address) makes no token at all.
#[tokio::test]
async fn a_page_without_the_token_form_makes_no_token() {
    let server = MockServer::start().await;
    // Mounted first, so it wins over the recorded pages of the same priority.
    Mock::given(method("GET"))
        .and(path("/gitbucket/root/_application"))
        .respond_with(html(support::page("signin_4.48.0")))
        .with_priority(1)
        .mount(&server)
        .await;
    gitbucket(&server, &V448).await;
    let failure = create(&server, USER, PASSWORD).await.expect_err("no form");
    assert!(!failure.fix.contains("\"Code View\""), "{}", failure.fix);
    assert_eq!(count(&server, "POST", "/root/_personalToken").await, 0, "no token form posted");
    assert_eq!(count(&server, "GET", "/signout").await, 1, "signed out all the same");
}

/// A server reached over plain http on another machine never gets the password.
#[tokio::test]
async fn a_password_never_goes_over_plain_http_to_another_machine() {
    let provider = support::start_on(support::connection("http://git.example.com", None, None));
    let failure = provider.create_token(USER, PASSWORD).await.expect_err("refused");
    assert!(failure.title.contains("https only"), "{}", failure.title);
    assert_eq!(failure.actions[0].url, "http://git.example.com/root/_application");
}

/// A server that does not answer says so, with the token page as the way on.
#[tokio::test]
async fn an_unreachable_server_says_so() {
    // Nothing listens on the discard port.
    let provider = support::start_on(support::connection("http://127.0.0.1:9", None, None));
    let failure = provider.create_token(USER, PASSWORD).await.expect_err("unreachable");
    assert!(failure.title.starts_with("GitBucket did not answer"), "{}", failure.title);
    assert!(!failure.title.contains("s3cret"));
}
