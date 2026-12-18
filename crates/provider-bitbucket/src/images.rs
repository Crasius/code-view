//! Images in descriptions and comments. How Bitbucket serves an attachment, and whether its web
//! host takes the API token, is not documented, so the token goes to Bitbucket's own hosts only
//! (`bitbucket.org` and `api.bitbucket.org`, or a test's mock host) and to no avatar there; every
//! other host (avatars on Atlassian's content network, a CDN, object storage behind a redirect) is
//! asked without it. The redirects are followed by hand and authorized anew per hop
//! ([`image::fetch`]), so a redirect off these hosts drops the token.

use reqwest::header::AUTHORIZATION;
use reqwest::{RequestBuilder, Url};
use review_core::http::image::{self, Authorize, Body, Validators};
use review_core::{ProviderError, Result};

use crate::client::BitbucketClient;

/// The connection's own hosts and its token.
struct OwnHosts {
    hosts: Vec<Url>,
    token: Option<String>,
}

impl Authorize for OwnHosts {
    fn is_own(&self, url: &Url) -> bool {
        self.hosts.iter().any(|host| image::is_same_origin(url, host))
    }

    fn authorize(&self, url: &Url, request: RequestBuilder) -> RequestBuilder {
        let is_avatar = url.path().contains("/avatar");
        match &self.token {
            Some(token) if self.is_own(url) && !is_avatar => {
                request.header(AUTHORIZATION, format!("Bearer {token}"))
            }
            _ => request,
        }
    }
}

pub(crate) async fn fetch(
    client: &BitbucketClient,
    url: &str,
    limit: u64,
    known: &Validators,
) -> Result<Body> {
    let parse = |address: &str| {
        Url::parse(address).map_err(|error| {
            ProviderError::Local(format!("'{address}' is not a valid address: {error}"))
        })
    };
    let hosts = vec![parse(client.web_root())?, parse(client.api_root())?];
    let own = OwnHosts { hosts, token: client.connection().token().map(str::to_owned) };
    image::fetch(url, image::IMAGE_ACCEPT, limit, known, &own).await
}
