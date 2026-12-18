//! Turns what the user types or pastes for a host (an organization name, a browser URL, a server
//! address) into the connection's web root and, for Azure DevOps, its organization or collection.

use review_core::ProviderKind;
use review_core::http::image::secure_address;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hosting {
    Cloud,
    SelfHosted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedHost {
    pub base_url: String,
    /// Azure DevOps organization (Services) or collection (Server); `None` for the others.
    pub organization: Option<String>,
}

impl ResolvedHost {
    /// `github.com`, `gitlab.example.com`, `dev.azure.com/contoso`, for headlines and buttons.
    pub(crate) fn display(&self) -> String {
        let host = self.base_url.split_once("://").map_or(self.base_url.as_str(), |(_, rest)| rest);
        match &self.organization {
            Some(organization) => format!("{host}/{organization}"),
            None => host.to_owned(),
        }
    }

    /// The place a button to `page` names: this host, or the page's own host when the platform
    /// makes tokens elsewhere (Bitbucket Cloud's on id.atlassian.com).
    pub(crate) fn page_label(&self, page: &str) -> String {
        let rest = page.split_once("://").map_or(page, |(_, rest)| rest);
        let page_host = rest.split('/').next().unwrap_or(rest);
        if page_host.eq_ignore_ascii_case(self.host_name()) {
            self.display()
        } else {
            page_host.to_owned()
        }
    }

    /// The bare host name, as `gh auth token --hostname` expects it.
    pub(crate) fn host_name(&self) -> &str {
        let rest = self.base_url.split_once("://").map_or(self.base_url.as_str(), |(_, rest)| rest);
        rest.split('/').next().unwrap_or(rest)
    }
}

/// The hostings the host step offers for `kind`, each with its title and detail; `None` for a
/// platform with one hosting only: self-hosted (GitBucket), whose host step asks only for the
/// server, or cloud (Bitbucket), which skips the host step.
pub(crate) fn hostings(kind: ProviderKind) -> Option<[(Hosting, &'static str, &'static str); 2]> {
    let (cloud, cloud_detail, server, server_detail) = match kind {
        ProviderKind::GitHub => (
            "GitHub.com",
            "github.com, including GitHub Enterprise Cloud organizations",
            "GitHub Enterprise Server",
            "Your company's own GitHub server",
        ),
        ProviderKind::GitLab => {
            ("GitLab.com", "gitlab.com", "Self-managed GitLab", "Your company's own GitLab server")
        }
        ProviderKind::AzureDevOps => (
            "Azure DevOps Services",
            "dev.azure.com and *.visualstudio.com organizations",
            "Azure DevOps Server",
            "On-premises Azure DevOps Server or Team Foundation Server",
        ),
        ProviderKind::GitBucket | ProviderKind::Bitbucket => return None,
    };
    Some([(Hosting::Cloud, cloud, cloud_detail), (Hosting::SelfHosted, server, server_detail)])
}

/// Where `connection` is hosted: the cloud when its web root is the platform's public host.
pub(crate) fn hosting_of(connection: &review_core::Connection) -> Hosting {
    let cloud = connection.kind.default_base_url();
    let is_cloud = cloud.is_some_and(|cloud| connection.base_url().eq_ignore_ascii_case(cloud));
    if is_cloud { Hosting::Cloud } else { Hosting::SelfHosted }
}

/// The hosting a newly picked `kind` starts on: self-hosted for a platform without a cloud, the
/// cloud for one without servers.
pub(crate) fn first_hosting(kind: ProviderKind, current: Hosting) -> Hosting {
    match (hostings(kind), kind.default_base_url()) {
        (Some(_), _) => current,
        (None, Some(_)) => Hosting::Cloud,
        (None, None) => Hosting::SelfHosted,
    }
}

/// False for a platform with one host only (Bitbucket Cloud): its host step has nothing to ask.
pub(crate) fn has_host_step(kind: ProviderKind) -> bool {
    kind != ProviderKind::Bitbucket
}

/// Label and example of the one field the host step asks for.
pub(crate) fn field(kind: ProviderKind, hosting: Hosting) -> (&'static str, &'static str) {
    match (kind, hosting) {
        (ProviderKind::AzureDevOps, Hosting::Cloud) => {
            ("Organization", "contoso, or paste https://dev.azure.com/contoso")
        }
        (ProviderKind::AzureDevOps, Hosting::SelfHosted) => {
            ("Collection URL", "https://tfs.example.com/tfs/DefaultCollection")
        }
        (ProviderKind::GitHub, _) => ("Server URL", "https://github.example.com"),
        (ProviderKind::GitLab, _) => ("Server URL", "https://gitlab.example.com"),
        (ProviderKind::GitBucket, _) => ("Server URL", "https://git.example.com/gitbucket"),
        // Never asked ([`needs_input`]).
        (ProviderKind::Bitbucket, _) => ("Server URL", "https://bitbucket.org"),
    }
}

/// The host step needs no input for GitHub.com, GitLab.com and Bitbucket.
pub(crate) fn needs_input(kind: ProviderKind, hosting: Hosting) -> bool {
    match kind {
        ProviderKind::AzureDevOps | ProviderKind::GitBucket => true,
        ProviderKind::Bitbucket => false,
        ProviderKind::GitHub | ProviderKind::GitLab => hosting == Hosting::SelfHosted,
    }
}

pub(crate) fn resolve(
    kind: ProviderKind,
    hosting: Hosting,
    input: &str,
) -> Result<ResolvedHost, String> {
    let input = input.trim();
    let cloud = kind.default_base_url().filter(|_| hosting == Hosting::Cloud);
    match (kind, cloud) {
        (ProviderKind::GitHub | ProviderKind::GitLab, Some(cloud)) => {
            Ok(ResolvedHost { base_url: cloud.to_owned(), organization: None })
        }
        // Bitbucket Cloud only, whatever was typed: Bitbucket Data Center has another API.
        (ProviderKind::Bitbucket, _) => Ok(ResolvedHost {
            base_url: kind.default_base_url().unwrap_or("https://bitbucket.org").to_owned(),
            organization: None,
        }),
        // GitBucket has no cloud host: its server's web root, path prefix included
        // (`https://host/gitbucket`).
        (ProviderKind::GitHub | ProviderKind::GitLab | ProviderKind::GitBucket, _) => {
            let url = web_root(input)?;
            let url = ["/api/v3", "/api/v4", "/api/graphql", "/api"]
                .iter()
                .find_map(|suffix| url.strip_suffix(suffix))
                .map_or(url.clone(), str::to_owned);
            Ok(ResolvedHost { base_url: url, organization: None })
        }
        (ProviderKind::AzureDevOps, Some(cloud)) => Ok(ResolvedHost {
            base_url: cloud.to_owned(),
            organization: Some(services_organization(input)?),
        }),
        (ProviderKind::AzureDevOps, None) => {
            let url = web_root(input)?;
            let (scheme, rest) = url.split_once("://").unwrap_or(("https", &url));
            let Some((server, collection)) = rest.rsplit_once('/') else {
                return Err("Add the collection to the URL, for example https://tfs.example.com/tfs/DefaultCollection."
                    .to_owned());
            };
            Ok(ResolvedHost {
                base_url: format!("{scheme}://{server}"),
                organization: Some(decode(collection)),
            })
        }
    }
}

/// `contoso`, `https://dev.azure.com/contoso/Project/...` or `https://contoso.visualstudio.com/...` → `contoso`.
fn services_organization(input: &str) -> Result<String, String> {
    if input.is_empty() {
        return Err("Enter your organization name.".to_owned());
    }
    let without_scheme = input.split_once("://").map_or(input, |(_, rest)| rest);
    let mut parts = without_scheme.split('/');
    let first = parts.next().unwrap_or_default().to_ascii_lowercase();
    let organization = if first == "dev.azure.com" {
        parts.next().unwrap_or_default().to_owned()
    } else if let Some(name) = first.strip_suffix(".visualstudio.com") {
        name.to_owned()
    } else if without_scheme.contains('/') || without_scheme.contains('.') {
        return Err("Use the organization name or a dev.azure.com address.".to_owned());
    } else {
        without_scheme.to_owned()
    };
    let organization = decode(organization.trim());
    if organization.is_empty() {
        return Err("The address has no organization after dev.azure.com/.".to_owned());
    }
    if organization.contains(char::is_whitespace) {
        return Err("Organization names have no spaces.".to_owned());
    }
    Ok(organization)
}

/// `input` with a typed `http://` turned into `https://` where tokens may not travel over plain
/// http (another machine), for the field to show what the connection uses; `None` when it stays.
pub(crate) fn secured_input(input: &str) -> Option<String> {
    let input = input.trim();
    let secured = secure_address(input);
    (secured != input).then_some(secured)
}

/// Adds `https://` when missing (a scheme in any case reads as lowercase), turns plain http to
/// another machine into https ([`secure_address`]: tokens travel over https only) and drops
/// trailing slashes, query and fragment.
fn web_root(input: &str) -> Result<String, String> {
    if input.is_empty() {
        return Err("Enter the server address.".to_owned());
    }
    let address = input.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let with_scheme = ["https://", "http://"].into_iter().find_map(|scheme| {
        let start = address.get(..scheme.len())?;
        let rest = address.get(scheme.len()..)?;
        start.eq_ignore_ascii_case(scheme).then(|| format!("{scheme}{rest}"))
    });
    let url = secure_address(&with_scheme.unwrap_or_else(|| format!("https://{address}")));
    let host = url
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or_default())
        .unwrap_or_default();
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err("That doesn't look like a server address.".to_owned());
    }
    Ok(url)
}

fn decode(segment: &str) -> String {
    urlencoding::decode(segment).map_or_else(|_| segment.to_owned(), std::borrow::Cow::into_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(kind: ProviderKind, hosting: Hosting, input: &str) -> (String, Option<String>) {
        let host = resolve(kind, hosting, input).unwrap_or_else(|error| panic!("{input}: {error}"));
        (host.base_url, host.organization)
    }

    #[test]
    fn accepts_azure_organization_names_and_urls() {
        for input in [
            "contoso",
            "https://dev.azure.com/contoso",
            "dev.azure.com/contoso/Web/_git/site/pullrequest/5",
            "https://contoso.visualstudio.com/Web",
        ] {
            assert_eq!(
                resolved(ProviderKind::AzureDevOps, Hosting::Cloud, input),
                ("https://dev.azure.com".to_owned(), Some("contoso".to_owned())),
                "{input}"
            );
        }
        assert!(resolve(ProviderKind::AzureDevOps, Hosting::Cloud, "").is_err());
        assert!(
            resolve(ProviderKind::AzureDevOps, Hosting::Cloud, "https://dev.azure.com/").is_err()
        );
    }

    #[test]
    fn splits_azure_server_collection_urls() {
        assert_eq!(
            resolved(
                ProviderKind::AzureDevOps,
                Hosting::SelfHosted,
                "tfs.example.com/tfs/DefaultCollection/"
            ),
            ("https://tfs.example.com/tfs".to_owned(), Some("DefaultCollection".to_owned()))
        );
        assert!(
            resolve(ProviderKind::AzureDevOps, Hosting::SelfHosted, "https://tfs.example.com")
                .is_err()
        );
    }

    #[test]
    fn normalizes_self_hosted_servers() {
        assert_eq!(
            resolved(ProviderKind::GitHub, Hosting::SelfHosted, "github.example.com/api/v3/"),
            ("https://github.example.com".to_owned(), None)
        );
        assert_eq!(
            resolved(ProviderKind::GitLab, Hosting::SelfHosted, "http://localhost:8080/"),
            ("http://localhost:8080".to_owned(), None)
        );
        assert_eq!(
            resolved(ProviderKind::GitLab, Hosting::Cloud, "ignored").0,
            "https://gitlab.com"
        );
        assert!(resolve(ProviderKind::GitHub, Hosting::SelfHosted, " ").is_err());
    }

    #[test]
    fn gitbucket_needs_its_server_and_keeps_a_path_prefix() {
        for hosting in [Hosting::Cloud, Hosting::SelfHosted] {
            assert_eq!(
                resolved(ProviderKind::GitBucket, hosting, "git.example.com/gitbucket/api/v3/"),
                ("https://git.example.com/gitbucket".to_owned(), None)
            );
            assert!(
                resolve(ProviderKind::GitBucket, hosting, "").is_err(),
                "no cloud to fall back to"
            );
        }
        assert!(needs_input(ProviderKind::GitBucket, Hosting::Cloud));
        assert!(hostings(ProviderKind::GitBucket).is_none(), "no choice between hostings");
    }

    #[test]
    fn bitbucket_is_its_cloud_host_without_input() {
        for hosting in [Hosting::Cloud, Hosting::SelfHosted] {
            for input in ["", "https://bitbucket.example.com"] {
                assert_eq!(
                    resolved(ProviderKind::Bitbucket, hosting, input),
                    ("https://bitbucket.org".to_owned(), None),
                    "{input}"
                );
            }
            assert!(!needs_input(ProviderKind::Bitbucket, hosting));
        }
        assert!(hostings(ProviderKind::Bitbucket).is_none(), "no choice between hostings");
        assert!(!has_host_step(ProviderKind::Bitbucket));
        assert_eq!(first_hosting(ProviderKind::Bitbucket, Hosting::SelfHosted), Hosting::Cloud);
        assert_eq!(first_hosting(ProviderKind::GitBucket, Hosting::Cloud), Hosting::SelfHosted);
        let connection = cv_testkit::samples::connection(
            "bb-1",
            ProviderKind::Bitbucket,
            "https://bitbucket.org",
        );
        assert_eq!(hosting_of(&connection), Hosting::Cloud);
    }

    #[test]
    fn reads_a_scheme_in_capitals_as_the_scheme() {
        assert_eq!(
            resolved(ProviderKind::GitLab, Hosting::SelfHosted, "HTTPS://GitLab.Example.com/"),
            ("https://GitLab.Example.com".to_owned(), None)
        );
        assert_eq!(
            resolved(ProviderKind::GitHub, Hosting::SelfHosted, "Http://127.0.0.1:8080/api/v3"),
            ("http://127.0.0.1:8080".to_owned(), None)
        );
        assert_eq!(
            resolved(
                ProviderKind::AzureDevOps,
                Hosting::SelfHosted,
                "HTTPS://tfs.example.com/tfs/DefaultCollection"
            ),
            ("https://tfs.example.com/tfs".to_owned(), Some("DefaultCollection".to_owned()))
        );
    }

    /// Tokens travel over https only: a typed `http://` to another machine connects over https,
    /// with port and path as typed; on this computer it stays http.
    #[test]
    fn plain_http_to_another_machine_connects_over_https() {
        for (kind, typed, base_url) in [
            (ProviderKind::GitLab, "http://gitlab.local:8080/", "https://gitlab.local:8080"),
            (
                ProviderKind::GitBucket,
                "http://git.example.com/gitbucket",
                "https://git.example.com/gitbucket",
            ),
            (ProviderKind::GitHub, "HTTP://ghe.example.com/api/v3", "https://ghe.example.com"),
            (
                ProviderKind::GitBucket,
                "http://localhost:8080/gitbucket",
                "http://localhost:8080/gitbucket",
            ),
            (ProviderKind::GitLab, "http://[::1]:8080", "http://[::1]:8080"),
        ] {
            assert_eq!(resolved(kind, Hosting::SelfHosted, typed).0, base_url, "{typed}");
        }
        assert_eq!(
            resolved(
                ProviderKind::AzureDevOps,
                Hosting::SelfHosted,
                "http://tfs.example.com/tfs/Main"
            ),
            ("https://tfs.example.com/tfs".to_owned(), Some("Main".to_owned()))
        );
        assert_eq!(
            secured_input(" http://git.example.com:8080/gitbucket ").as_deref(),
            Some("https://git.example.com:8080/gitbucket")
        );
        assert_eq!(secured_input("http://127.0.0.1:8080"), None);
        assert_eq!(secured_input("git.example.com"), None);
    }

    #[test]
    fn token_pages_on_another_host_are_named_by_it() {
        let azure = resolve(ProviderKind::AzureDevOps, Hosting::Cloud, "contoso").unwrap();
        let page = "https://dev.azure.com/contoso/_usersSettings/tokens";
        assert_eq!(azure.page_label(page), "dev.azure.com/contoso");
        let bitbucket = resolve(ProviderKind::Bitbucket, Hosting::Cloud, "").unwrap();
        let page = provider_bitbucket::setup::TOKEN_PAGE;
        assert_eq!(bitbucket.page_label(page), "id.atlassian.com");
    }

    #[test]
    fn displays_host_and_organization() {
        let host = resolve(ProviderKind::AzureDevOps, Hosting::Cloud, "contoso").unwrap();
        assert_eq!(host.display(), "dev.azure.com/contoso");
        let server =
            resolve(ProviderKind::GitHub, Hosting::SelfHosted, "https://git.corp.example/")
                .unwrap();
        assert_eq!(server.host_name(), "git.corp.example");
    }
}
