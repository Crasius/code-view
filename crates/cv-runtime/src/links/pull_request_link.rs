//! Turns a pull request's web URL (as copied from the browser) into a route on a saved connection,
//! and back: the web URL of a pull request, for "Open on GitHub" when the API gave none. Issue and
//! work item URLs resolve the same way, for the overview's linked items.

// RS-DONT-04: parses pasted URLs, so indexing, string slicing and narrowing casts are checked here.
#![warn(clippy::string_slice, clippy::indexing_slicing, clippy::cast_possible_truncation)]

use review_core::http::image::secure_address;
use review_core::{Connection, ItemKind, ItemRef, ProviderKind};

use crate::intents::AddRequest;
use crate::route::PullRequestKey;

/// Finds the connection whose host serves `url` and the pull request it names.
/// Connections with a token win over anonymous ones on the same host.
pub fn resolve(url: &str, connections: &[Connection]) -> Option<PullRequestKey> {
    resolve_item(url, connections).filter(|(_, item)| item.kind == ItemKind::PullRequest).map(
        |(connection_id, item)| PullRequestKey {
            connection_id,
            repository_key: item.repository_key,
            number: item.number,
        },
    )
}

/// For a URL no saved connection resolved: a pull request on a platform's cloud host (github.com,
/// gitlab.com, dev.azure.com and `{org}.visualstudio.com`, bitbucket.org), as the connection setup that starts
/// with its platform and, for Azure DevOps, its organization. Other hosts give `None`: their
/// platform is unknown without a connection, and GitBucket has no cloud host at all.
pub fn unconnected_cloud_link(url: &str) -> Option<AddRequest> {
    ProviderKind::ALL.into_iter().find_map(|kind| {
        let cloud = Connection {
            id: String::new(),
            name: String::new(),
            kind,
            base_url: kind.default_base_url()?.to_owned(),
            organizations: Vec::new(),
            token: None,
            password: None,
        };
        let key = resolve(url, std::slice::from_ref(&cloud))?;
        let organization = (kind == ProviderKind::AzureDevOps)
            .then_some(key.repository_key.as_str())
            .and_then(|repository_key| repository_key.split('/').next())
            .map(str::to_owned);
        Some(AddRequest { kind, organization })
    })
}

/// The connection and item a pull request, issue or work item URL names, like [`resolve`].
pub(crate) fn resolve_item(url: &str, connections: &[Connection]) -> Option<(String, ItemRef)> {
    // A connection to another machine is https only (`secure_address`), so a link copied from
    // its plain http page names it as well.
    let address = secure_address(address(url));
    candidates(connections).into_iter().find_map(|connection| {
        let path = web_path(&address, connection)?;
        let item = match parse_path(connection.kind, &path) {
            Some((repository_key, number)) => {
                ItemRef { kind: ItemKind::PullRequest, repository_key, number }
            }
            None => parse_item_path(connection.kind, &path)?,
        };
        Some((connection.id.clone(), item))
    })
}

/// The item's page on its platform, the inverse of `resolve_item`.
pub fn item_web_url(connection: &Connection, item: &ItemRef) -> String {
    let base = connection.base_url();
    let encoded = |key: &str| encode_path(key.split('/'));
    match (item.kind, connection.kind) {
        (ItemKind::PullRequest, _) => web_url(connection, &item.repository_key, item.number),
        (ItemKind::WorkItem, _) => {
            format!("{base}/{}/_workitems/edit/{}", encoded(&item.repository_key), item.number)
        }
        (_, ProviderKind::GitLab) => {
            format!("{base}/{}/-/issues/{}", encoded(&item.repository_key), item.number)
        }
        // GitHub and GitBucket send `/issues/{n}` of a pull request on to `/pull/{n}`.
        _ => format!("{base}/{}/issues/{}", encoded(&item.repository_key), item.number),
    }
}

/// The pull request's page on its platform, the inverse of [`resolve`].
pub fn web_url(connection: &Connection, repository_key: &str, number: u64) -> String {
    let base = connection.base_url();
    let segments: Vec<&str> = repository_key.split('/').collect();
    match (connection.kind, segments.as_slice()) {
        (ProviderKind::AzureDevOps, [organization, project, repository]) => {
            format!(
                "{base}/{}/_git/{}/pullrequest/{number}",
                encode_path([*organization, *project]),
                encode_path([*repository])
            )
        }
        (ProviderKind::GitLab, _) => {
            format!("{base}/{}/-/merge_requests/{number}", encode_path(segments))
        }
        (ProviderKind::Bitbucket, _) => {
            format!("{base}/{}/pull-requests/{number}", encode_path(segments))
        }
        _ => format!("{base}/{}/pull/{number}", encode_path(segments)),
    }
}

/// The repository's (GitLab: the project's) web root, from a pull request's web address.
pub fn repository_root(kind: ProviderKind, pull_request_url: &str) -> Option<String> {
    let page = address(pull_request_url);
    let (repository, _) = match kind {
        ProviderKind::GitHub | ProviderKind::GitBucket => page.rsplit_once("/pull/")?,
        ProviderKind::GitLab => page.rsplit_once("/-/merge_requests/")?,
        ProviderKind::AzureDevOps => page.rsplit_once("/pullrequest/")?,
        ProviderKind::Bitbucket => page.rsplit_once("/pull-requests/")?,
    };
    Some(repository.to_owned())
}

/// `url` without surrounding space, query, fragment and trailing slashes.
fn address(url: &str) -> &str {
    let url = url.trim();
    url.split_once(['?', '#']).map_or(url, |(address, _)| address).trim_end_matches('/')
}

/// The saved connections in the order they are tried: those with a token first.
fn candidates(connections: &[Connection]) -> Vec<&Connection> {
    let mut candidates: Vec<&Connection> = connections.iter().collect();
    candidates.sort_by_key(|connection| connection.token().is_none());
    candidates
}

/// The segments, each percent-encoded, joined by `/`.
fn encode_path<'a>(segments: impl IntoIterator<Item = &'a str>) -> String {
    segments
        .into_iter()
        .map(|segment| urlencoding::encode(segment).into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// The path below the connection's web root, with legacy `{org}.visualstudio.com` hosts
/// rewritten to the `dev.azure.com/{org}` form.
fn web_path(address: &str, connection: &Connection) -> Option<String> {
    let base = connection.base_url();
    if let Some(path) =
        strip_prefix_ignore_case(address, base).and_then(|rest| rest.strip_prefix('/'))
    {
        return Some(path.to_owned());
    }
    let is_services = connection.kind == ProviderKind::AzureDevOps
        && ProviderKind::AzureDevOps
            .default_base_url()
            .is_some_and(|services| base.eq_ignore_ascii_case(services));
    if !is_services {
        return None;
    }
    let rest = address.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    let organization = host.to_ascii_lowercase().strip_suffix(".visualstudio.com")?.to_owned();
    // Older links name the collection, which dev.azure.com folds into the organization.
    let path = strip_prefix_ignore_case(path, "DefaultCollection/").unwrap_or(path);
    Some(format!("{organization}/{path}"))
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let (head, rest) = text.split_at_checked(prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then_some(rest)
}

/// `(repository key, number)` from the platform's pull request path.
fn parse_path(kind: ProviderKind, path: &str) -> Option<(String, u64)> {
    let segments: Vec<String> = path.split('/').map(decode).collect::<Option<_>>()?;
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    match (kind, segments.as_slice()) {
        // {owner}/{repo}/pull/{n}[/files], below a GitBucket server's path prefix too
        (
            ProviderKind::GitHub | ProviderKind::GitBucket,
            [owner, repository, "pull", number, ..],
        ) => Some((format!("{owner}/{repository}"), number.parse().ok()?)),
        // {workspace}/{repo}/pull-requests/{n}[/overview, /diff, ...]
        (ProviderKind::Bitbucket, [workspace, repository, "pull-requests", number, ..]) => {
            Some((format!("{workspace}/{repository}"), number.parse().ok()?))
        }
        // {group/.../project}/-/merge_requests/{n}[/diffs]
        (ProviderKind::GitLab, _) => {
            let marker = segments.iter().position(|segment| *segment == "-")?;
            let Some(["merge_requests", number, ..]) = segments.get(marker + 1..) else {
                return None;
            };
            if marker == 0 {
                return None;
            }
            Some((segments.get(..marker)?.join("/"), number.parse().ok()?))
        }
        // {organization or collection}/{project}/_git/{repo}/pullrequest/{n}
        (
            ProviderKind::AzureDevOps,
            [organization, project, "_git", repository, "pullrequest", number, ..],
        ) => Some((format!("{organization}/{project}/{repository}"), number.parse().ok()?)),
        // {organization}/_git/{repo}/pullrequest/{n}: the repository named like its project
        (
            ProviderKind::AzureDevOps,
            [organization, "_git", repository, "pullrequest", number, ..],
        ) => Some((format!("{organization}/{repository}/{repository}"), number.parse().ok()?)),
        _ => None,
    }
}

/// Issues (GitHub, GitLab, GitBucket, Bitbucket) and work items (Azure DevOps) from their web paths.
fn parse_item_path(kind: ProviderKind, path: &str) -> Option<ItemRef> {
    let segments: Vec<String> = path.split('/').map(decode).collect::<Option<_>>()?;
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    let item = |kind: ItemKind, repository_key: String, number: &str| {
        Some(ItemRef { kind, repository_key, number: number.parse().ok()? })
    };
    match (kind, segments.as_slice()) {
        // {owner}/{repo}/issues/{n}
        (
            ProviderKind::GitHub | ProviderKind::GitBucket | ProviderKind::Bitbucket,
            [owner, repository, "issues", number, ..],
        ) => item(ItemKind::Issue, format!("{owner}/{repository}"), number),
        // {group/.../project}/-/issues/{n} or /-/work_items/{n}
        (ProviderKind::GitLab, _) => {
            let marker =
                segments.iter().position(|segment| *segment == "-").filter(|marker| *marker > 0)?;
            let Some(["issues" | "work_items", number, ..]) = segments.get(marker + 1..) else {
                return None;
            };
            item(ItemKind::Issue, segments.get(..marker)?.join("/"), number)
        }
        // {organization}/{project}/_workitems/edit/{n}
        (ProviderKind::AzureDevOps, [organization, project, "_workitems", "edit", number, ..]) => {
            item(ItemKind::WorkItem, format!("{organization}/{project}"), number)
        }
        _ => None,
    }
}

fn decode(segment: &str) -> Option<String> {
    urlencoding::decode(segment).ok().map(std::borrow::Cow::into_owned)
}

#[cfg(test)]
mod tests {
    use cv_testkit::samples::connection;
    use review_core::{Connection, ItemKind, ProviderKind};

    use super::{
        item_web_url, repository_root, resolve, resolve_item, unconnected_cloud_link, web_url,
    };
    use crate::intents::AddRequest;

    #[test]
    fn resolves_links_of_every_platform() {
        let connections = [
            connection("gh", ProviderKind::GitHub, "https://github.com"),
            connection("gl", ProviderKind::GitLab, "https://gitlab.example.com/"),
            connection("ado", ProviderKind::AzureDevOps, "https://dev.azure.com"),
            connection("server", ProviderKind::AzureDevOps, "https://tfs.example.com/tfs"),
            connection("gb", ProviderKind::GitBucket, "https://git.example.com/gitbucket"),
            connection("bb", ProviderKind::Bitbucket, "https://bitbucket.org"),
        ];
        let cases = [
            ("https://github.com/cli/cli/pull/14727/files", "gh", "cli/cli", 14727),
            ("https://bitbucket.org/acme/site/pull-requests/12", "bb", "acme/site", 12),
            ("https://bitbucket.org/acme/site/pull-requests/12/overview", "bb", "acme/site", 12),
            ("https://bitbucket.org/acme/site/pull-requests/12/diff", "bb", "acme/site", 12),
            (
                "https://bitbucket.org/acme/site/pull-requests/12/diff#comment-4071",
                "bb",
                "acme/site",
                12,
            ),
            (
                "https://bitbucket.org/acme/site/pull-requests/12#comment-4071",
                "bb",
                "acme/site",
                12,
            ),
            ("https://bitbucket.org/acme/site/pull-requests/12/", "bb", "acme/site", 12),
            ("https://Bitbucket.org/acme/site/pull-requests/12/commits?w=1", "bb", "acme/site", 12),
            ("https://git.example.com/gitbucket/acme/site/pull/3/files", "gb", "acme/site", 3),
            // A link from the server's plain http page: the connection is https only.
            ("http://git.example.com/gitbucket/acme/site/pull/4", "gb", "acme/site", 4),
            (
                "https://gitlab.example.com/group/sub/app/-/merge_requests/12/diffs?view=inline",
                "gl",
                "group/sub/app",
                12,
            ),
            (
                "https://dev.azure.com/Fabrikam-Platform/Fabrikam%20Services/_git/fabrikam-services/pullrequest/741?_a=files",
                "ado",
                "Fabrikam-Platform/Fabrikam Services/fabrikam-services",
                741,
            ),
            (
                "https://contoso.visualstudio.com/Web/_git/site/pullrequest/5",
                "ado",
                "contoso/Web/site",
                5,
            ),
            (
                "https://tfs.example.com/tfs/DefaultCollection/Web/_git/site/pullrequest/9",
                "server",
                "DefaultCollection/Web/site",
                9,
            ),
        ];
        for (url, connection_id, repository_key, number) in cases {
            let key = resolve(url, &connections).unwrap_or_else(|| panic!("{url}"));
            assert_eq!(
                (key.connection_id.as_str(), key.repository_key.as_str(), key.number),
                (connection_id, repository_key, number),
                "{url}"
            );
        }
    }

    /// Links Azure DevOps still serves: the collection of the `visualstudio.com` era, and the short
    /// form for a repository named like its project.
    #[test]
    fn resolves_legacy_and_short_azure_devops_links() {
        let connections = [
            connection("ado", ProviderKind::AzureDevOps, "https://dev.azure.com"),
            connection("server", ProviderKind::AzureDevOps, "https://tfs.example.com/tfs"),
        ];
        let cases = [
            (
                "https://contoso.visualstudio.com/DefaultCollection/Web/_git/site/pullrequest/5",
                "ado",
                "contoso/Web/site",
            ),
            ("https://dev.azure.com/contoso/_git/Web/pullrequest/5", "ado", "contoso/Web/Web"),
            ("https://contoso.visualstudio.com/_git/Web/pullrequest/5", "ado", "contoso/Web/Web"),
            ("https://tfs.example.com/tfs/Coll/_git/Web/pullrequest/5", "server", "Coll/Web/Web"),
        ];
        for (url, connection_id, repository_key) in cases {
            let key = resolve(url, &connections).unwrap_or_else(|| panic!("{url}"));
            assert_eq!(
                (key.connection_id.as_str(), key.repository_key.as_str(), key.number),
                (connection_id, repository_key, 5),
                "{url}"
            );
        }
    }

    #[test]
    fn builds_web_urls_that_resolve_back() {
        let connections = [
            connection("gh", ProviderKind::GitHub, "https://github.com"),
            connection("gl", ProviderKind::GitLab, "https://gitlab.example.com/"),
            connection("ado", ProviderKind::AzureDevOps, "https://dev.azure.com"),
            connection("gb", ProviderKind::GitBucket, "https://git.example.com/gitbucket/"),
            connection("bb", ProviderKind::Bitbucket, "https://bitbucket.org"),
        ];
        let cases = [
            ("gh", "cli/cli", "https://github.com/cli/cli/pull/7"),
            ("bb", "acme/site", "https://bitbucket.org/acme/site/pull-requests/7"),
            ("gb", "acme/site", "https://git.example.com/gitbucket/acme/site/pull/7"),
            ("gl", "group/sub/app", "https://gitlab.example.com/group/sub/app/-/merge_requests/7"),
            (
                "ado",
                "Org/My Project/repo",
                "https://dev.azure.com/Org/My%20Project/_git/repo/pullrequest/7",
            ),
        ];
        for (connection_id, repository_key, expected) in cases {
            let connection = connections
                .iter()
                .find(|connection| connection.id == connection_id)
                .expect("connection");
            let url = web_url(connection, repository_key, 7);
            assert_eq!(url, expected);
            let key = resolve(&url, &connections).expect("resolves back");
            assert_eq!((key.repository_key.as_str(), key.number), (repository_key, 7));
        }
    }

    #[test]
    fn finds_the_repository_root_of_a_pull_request_url() {
        assert_eq!(
            repository_root(ProviderKind::GitLab, "https://gitlab.com/g/p/-/merge_requests/7?x")
                .as_deref(),
            Some("https://gitlab.com/g/p")
        );
        assert_eq!(
            repository_root(ProviderKind::GitBucket, "https://git.example.com/gb/acme/site/pull/7")
                .as_deref(),
            Some("https://git.example.com/gb/acme/site")
        );
        assert_eq!(
            repository_root(
                ProviderKind::Bitbucket,
                "https://bitbucket.org/acme/site/pull-requests/7#comment-3"
            )
            .as_deref(),
            Some("https://bitbucket.org/acme/site")
        );
    }

    #[test]
    fn resolves_issue_and_work_item_links_on_several_hosts() {
        let connections = [
            connection("gh", ProviderKind::GitHub, "https://github.com"),
            connection("ghe", ProviderKind::GitHub, "https://git.example.com"),
            connection("gl", ProviderKind::GitLab, "https://gitlab.com"),
            connection("gl-self", ProviderKind::GitLab, "https://gitlab.example.com"),
            connection("ado", ProviderKind::AzureDevOps, "https://dev.azure.com"),
            connection("ado-server", ProviderKind::AzureDevOps, "https://tfs.example.com/tfs"),
            connection("gb", ProviderKind::GitBucket, "https://bucket.example.com/gitbucket"),
        ];
        let cases = [
            ("https://github.com/cli/cli/issues/5", "gh", ItemKind::Issue, "cli/cli", 5),
            (
                "https://bucket.example.com/gitbucket/acme/site/issues/9#comment-4",
                "gb",
                ItemKind::Issue,
                "acme/site",
                9,
            ),
            (
                "https://tfs.example.com/tfs/Coll/Proj/_git/repo/pullrequest/43",
                "ado-server",
                ItemKind::PullRequest,
                "Coll/Proj/repo",
                43,
            ),
            (
                "https://git.example.com/team/app/pull/8/files",
                "ghe",
                ItemKind::PullRequest,
                "team/app",
                8,
            ),
            ("https://gitlab.com/group/app/-/issues/4", "gl", ItemKind::Issue, "group/app", 4),
            (
                "https://gitlab.example.com/a/b/c/-/work_items/6",
                "gl-self",
                ItemKind::Issue,
                "a/b/c",
                6,
            ),
            (
                "https://gitlab.example.com/a/b/-/merge_requests/2",
                "gl-self",
                ItemKind::PullRequest,
                "a/b",
                2,
            ),
            (
                "https://dev.azure.com/org/My%20Project/_workitems/edit/77",
                "ado",
                ItemKind::WorkItem,
                "org/My Project",
                77,
            ),
            (
                "https://org.visualstudio.com/Web/_workitems/edit/3",
                "ado",
                ItemKind::WorkItem,
                "org/Web",
                3,
            ),
        ];
        for (url, connection_id, kind, repository_key, number) in cases {
            let (found, item) = resolve_item(url, &connections).unwrap_or_else(|| panic!("{url}"));
            assert_eq!(
                (found.as_str(), item.kind, item.repository_key.as_str(), item.number),
                (connection_id, kind, repository_key, number),
                "{url}"
            );
            let connection =
                connections.iter().find(|connection| connection.id == found).expect("connection");
            let back = item_web_url(connection, &item);
            assert_eq!(
                resolve_item(&back, &connections).map(|(_, again)| again),
                Some(item),
                "{back}"
            );
        }
        assert!(resolve_item("https://github.com/cli/cli/discussions/1", &connections).is_none());
        assert!(resolve_item("https://example.org/a/b/issues/1", &connections).is_none());
    }

    #[test]
    fn resolves_bitbucket_issue_links_with_their_title() {
        let connections = [connection("bb", ProviderKind::Bitbucket, "https://bitbucket.org")];
        let url = "https://bitbucket.org/acme/site/issues/6/a-title";
        let (found, item) = resolve_item(url, &connections).expect("an issue");
        assert_eq!(
            (found.as_str(), item.kind, item.repository_key.as_str(), item.number),
            ("bb", ItemKind::Issue, "acme/site", 6)
        );
        let back = item_web_url(&connections[0], &item);
        assert_eq!(resolve_item(&back, &connections).map(|(_, again)| again), Some(item), "{back}");
    }

    #[test]
    fn prefers_a_connection_with_token() {
        let connections = [
            connection("anonymous", ProviderKind::GitHub, "https://github.com"),
            Connection {
                token: Some("t".into()),
                ..connection("work", ProviderKind::GitHub, "https://github.com")
            },
        ];
        let key = resolve("https://github.com/a/b/pull/1", &connections).expect("resolves");
        assert_eq!(key.connection_id, "work");
    }

    #[test]
    fn names_the_cloud_platform_of_links_without_a_connection() {
        let cases = [
            ("https://github.com/cli/cli/pull/3/files", ProviderKind::GitHub, None),
            ("https://gitlab.com/group/app/-/merge_requests/4", ProviderKind::GitLab, None),
            (
                "https://dev.azure.com/Contoso/Web/_git/site/pullrequest/5",
                ProviderKind::AzureDevOps,
                Some("Contoso"),
            ),
            (
                "https://contoso.visualstudio.com/Web/_git/site/pullrequest/6",
                ProviderKind::AzureDevOps,
                Some("contoso"),
            ),
            ("https://bitbucket.org/acme/site/pull-requests/7/diff", ProviderKind::Bitbucket, None),
        ];
        for (url, kind, organization) in cases {
            assert_eq!(
                unconnected_cloud_link(url),
                Some(AddRequest { kind, organization: organization.map(str::to_owned) }),
                "{url}"
            );
        }
        // On an unknown host, or no pull request: nothing to set up.
        assert_eq!(unconnected_cloud_link("https://git.example.com/team/app/pull/8"), None);
        assert_eq!(unconnected_cloud_link("https://example.org/a/b/pull/1"), None);
        // GitBucket has no cloud host: its links need a connection to the user's server.
        assert_eq!(unconnected_cloud_link("https://git.example.com/gitbucket/a/b/pull/1"), None);
        assert_eq!(unconnected_cloud_link("https://github.com/cli/cli/issues/1"), None);
        assert_eq!(unconnected_cloud_link("https://bitbucket.org/acme/site/src/main"), None);
    }

    #[test]
    fn rejects_unknown_hosts_and_paths() {
        let connections = [connection("gh", ProviderKind::GitHub, "https://github.com")];
        assert!(resolve("https://example.com/a/b/pull/1", &connections).is_none());
        assert!(resolve("https://github.com/a/b/issues/1", &connections).is_none());
    }
}
