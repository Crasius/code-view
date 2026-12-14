use super::history::Step;

/// Identifies one pull request across connections.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PullRequestKey {
    pub connection_id: String,
    pub repository_key: String,
    pub number: u64,
}

impl PullRequestKey {
    /// Stable key for local state (viewed files) that survives restarts.
    pub fn storage_key(&self) -> String {
        format!("{}|{}|{}", self.connection_id, self.repository_key, self.number)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    MyPullRequests,
    Repositories,
    /// The repositories of one connection.
    Connection {
        connection_id: String,
    },
    RepositoryPullRequests {
        connection_id: String,
        repository_key: String,
    },
    PullRequest(PullRequestKey),
    /// The form that opens a pull request; the repository it starts on comes with the request
    /// ([`crate::intents::request_new_pull_request`]).
    NewPullRequest,
    Settings,
}

impl Route {
    /// The connection whose page this is; `None` for the pages of all connections.
    pub fn connection_id(&self) -> Option<&str> {
        match self {
            Route::Connection { connection_id }
            | Route::RepositoryPullRequests { connection_id, .. } => Some(connection_id),
            Route::PullRequest(key) => Some(&key.connection_id),
            Route::MyPullRequests
            | Route::Repositories
            | Route::NewPullRequest
            | Route::Settings => None,
        }
    }

    pub fn section(&self) -> Section {
        match self {
            Route::MyPullRequests | Route::PullRequest(_) | Route::NewPullRequest => {
                Section::PullRequests
            }
            Route::Repositories
            | Route::Connection { .. }
            | Route::RepositoryPullRequests { .. } => Section::Repositories,
            Route::Settings => Section::Settings,
        }
    }
}

/// Top-level areas in the navigation rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    PullRequests,
    Repositories,
    Settings,
}

/// Where a pull request opens: on the tab it showed last (Overview the first time), or on Files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Landing {
    #[default]
    Default,
    Files,
}

/// How a route was asked for: from the page shown, whose trail it then continues, or from
/// outside it (a link from another app, the search) or the rail, with a trail of its own
/// structure ([`super::trail`]). Only the rail's entry of the page shown, clicked again, refreshes
/// that page: the same route asked for any other way changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Page,
    Outside,
    Rail,
}

/// A route asked for, where it lands and how it was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub route: Route,
    pub landing: Landing,
    pub origin: Origin,
}

/// Views ask for navigation through this; the app applies it before the page runs (the rail, the
/// title bar) or after the frame's UI (the page itself). Back and forward come from Alt+Left/Right,
/// the mouse's side buttons and the title bar's arrows ([`super::history`]); the breadcrumb bar
/// links every level above.
#[derive(Default)]
pub struct Navigator {
    requested: Option<Request>,
    step: Option<Step>,
}

impl Navigator {
    /// Goes to `route` from the page shown: the breadcrumb trail shows the way.
    pub fn go(&mut self, route: Route) {
        self.ask(route, Landing::Default, Origin::Page);
    }

    /// Goes to `route` from outside the page shown (a link from another app, the search): the
    /// trail is the route's structure.
    pub fn jump(&mut self, route: Route) {
        self.ask(route, Landing::Default, Origin::Outside);
    }

    /// A click on the rail's entry of `route`: as [`Self::jump`], and the page shown when it is
    /// `route` refreshes (the owner's Refresh).
    pub fn enter_from_rail(&mut self, route: Route) {
        self.ask(route, Landing::Default, Origin::Rail);
    }

    /// Opens a pull request straight on its Files tab; history and breadcrumb as for [`Self::go`].
    pub fn open_files(&mut self, key: PullRequestKey) {
        self.ask(Route::PullRequest(key), Landing::Files, Origin::Page);
    }

    pub fn back(&mut self) {
        self.step = Some(Step::Back);
    }

    pub fn forward(&mut self) {
        self.step = Some(Step::Forward);
    }

    /// What was asked for since the last call: a step through the history wins over a route.
    pub fn take(&mut self) -> (Option<Request>, Option<Step>) {
        (self.requested.take(), self.step.take())
    }

    fn ask(&mut self, route: Route, landing: Landing, origin: Origin) {
        self.requested = Some(Request { route, landing, origin });
    }
}
