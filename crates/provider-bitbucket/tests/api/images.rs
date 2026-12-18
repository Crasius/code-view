//! Images in descriptions and comments: the token goes to Bitbucket's own hosts only, never to an
//! avatar there or to any other host.

use review_core::Provider;
use review_core::http::image::{Body, Validators};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::support::{REPO, start};

const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 13, 10, 26, 10];

async fn serve_png(server: &MockServer, at: &str) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "image/png")
                .set_body_bytes(PNG),
        )
        .mount(server)
        .await;
}

fn has_token(request: &Request) -> bool {
    request.headers.get("authorization").is_some_and(|value| value == "Bearer test-token")
}

async fn asked(server: &MockServer, at: &str) -> Vec<Request> {
    let all = server.received_requests().await.unwrap_or_default();
    all.into_iter().filter(|request| request.url.path() == at).collect()
}

#[tokio::test]
async fn the_token_goes_to_own_images_only() {
    let (server, provider) = start().await;
    let elsewhere = MockServer::start().await;
    let own = "/acme/app/images/diagram.png";
    let avatar = "/account/octo/avatar/32";
    serve_png(&server, own).await;
    serve_png(&server, avatar).await;
    serve_png(&elsewhere, "/cdn/diagram.png").await;
    // A redirect off the own host drops the token.
    Mock::given(method("GET"))
        .and(path("/acme/app/images/moved.png"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", format!("{}/cdn/diagram.png", elsewhere.uri())),
        )
        .mount(&server)
        .await;

    for url in [
        format!("{}{own}", server.uri()),
        format!("{}{avatar}", server.uri()),
        format!("{}/cdn/diagram.png", elsewhere.uri()),
        format!("{}/acme/app/images/moved.png", server.uri()),
    ] {
        let body =
            provider.fetch_image(REPO, &url, 1024, &Validators::NONE).await.expect("an answer");
        assert!(matches!(&body, Body::Image(image) if image.bytes[..] == PNG), "{url}");
    }

    assert!(asked(&server, own).await.iter().all(has_token));
    assert!(asked(&server, "/acme/app/images/moved.png").await.iter().all(has_token));
    assert!(!asked(&server, avatar).await.iter().any(has_token));
    let foreign = asked(&elsewhere, "/cdn/diagram.png").await;
    assert_eq!(foreign.len(), 2);
    assert!(!foreign.iter().any(|request| request.headers.contains_key("authorization")));
}
