//! Mailboxes for asking another page to open something: the connection setup at a token step or
//! for a new cloud connection ([`request_fix`], `request_add`), Settings at a section or at the
//! keyboard shortcuts ([`request_settings_section`], [`request_shortcuts`]), and the title bar's
//! search ([`open_search`]), and the form that opens a pull request ([`request_new_pull_request`]).
//!
//! Each request is one [`mailbox`] value, left by whoever asks and taken at most once by the page
//! that answers, after the current frame. They live here, low in the crate graph, so that toasts,
//! the window chrome, lists and pull request pages can ask without depending on the onboarding
//! wizard, Settings or the title bar that answer.

use cv_base::mailbox;
use egui::Id;
use review_core::{Credential, ProviderKind};

const FIX_REQUEST_ID: &str = "review.onboarding.fix_request";
const ADD_REQUEST_ID: &str = "review.onboarding.add_request";
const SHORTCUTS_REQUEST_ID: &str = "settings_shortcuts_request";
const SECTION_REQUEST_ID: &str = "settings_section_request";
const SEARCH_REQUEST_ID: &str = "title_bar_jump_open_request";
const NEW_PULL_REQUEST_ID: &str = "new_pull_request_request";

/// The repository a new pull request starts on: the list or page it was asked from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryRef {
    pub connection_id: String,
    pub repository_key: String,
}

/// A request for the form that opens a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPullRequestAsk {
    /// The repository the asking page shows; `None` keeps the one the form had.
    pub repository: Option<RepositoryRef>,
}

/// Asks the app to show the form that opens a pull request, on `repository` when the asking page
/// names one. Takes effect after the current frame.
pub fn request_new_pull_request(ctx: &egui::Context, repository: Option<RepositoryRef>) {
    mailbox::post(ctx, Id::unique(NEW_PULL_REQUEST_ID), NewPullRequestAsk { repository });
}

/// The pending [`request_new_pull_request`], at most once.
pub fn take_new_pull_request(ctx: &egui::Context) -> Option<NewPullRequestAsk> {
    mailbox::take(ctx, Id::unique(NEW_PULL_REQUEST_ID))
}

/// A request to fix a connection's sign-in: which connection, and which of its credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixRequest {
    pub connection_id: String,
    /// The token, or GitBucket's web password, which the sign-in step brings into view.
    pub credential: Credential,
}

/// Asks the app to open the setup wizard for `connection_id` at the token step. Takes effect
/// after the current frame; the app switches to Settings.
pub fn request_fix(ctx: &egui::Context, connection_id: &str) {
    request_credential_fix(ctx, connection_id, Credential::Token);
}

/// [`request_fix`] for `credential`: the sign-in step opens at the password field for
/// [`Credential::Password`].
pub fn request_credential_fix(ctx: &egui::Context, connection_id: &str, credential: Credential) {
    let request = FixRequest { connection_id: connection_id.to_owned(), credential };
    mailbox::post(ctx, Id::unique(FIX_REQUEST_ID), request);
}

/// The pending [`request_fix`] or [`request_credential_fix`], at most once.
pub fn take_fix_request(ctx: &egui::Context) -> Option<FixRequest> {
    mailbox::take(ctx, Id::unique(FIX_REQUEST_ID))
}

/// A connection setup to start on a platform's cloud host: the platform and, for Azure DevOps,
/// the organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddRequest {
    pub kind: ProviderKind,
    pub organization: Option<String>,
}

/// Asks the app to open the setup wizard for a new connection to `request`'s cloud host, at the
/// sign-in step. Takes effect after the current frame; the app switches to Settings.
pub(crate) fn request_add(ctx: &egui::Context, request: AddRequest) {
    mailbox::post(ctx, Id::unique(ADD_REQUEST_ID), request);
}

/// The pending `request_add`, at most once.
pub fn take_add_request(ctx: &egui::Context) -> Option<AddRequest> {
    mailbox::take(ctx, Id::unique(ADD_REQUEST_ID))
}

/// Asks Settings to open at Keyboard and mouse, at the shortcuts of the page shown: what `?` does,
/// for the rail's keyboard button.
pub fn request_shortcuts(ctx: &egui::Context) {
    mailbox::post(ctx, Id::unique(SHORTCUTS_REQUEST_ID), true);
}

/// Whether [`request_shortcuts`] asked since the last call; true once per request.
pub fn take_shortcuts_request(ctx: &egui::Context) -> bool {
    mailbox::take::<bool>(ctx, Id::unique(SHORTCUTS_REQUEST_ID)).is_some()
}

/// A section of Settings other pages lead to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    /// Assistant, where the coding agents are set up.
    Assistant,
    /// Local checkouts.
    LocalCheckouts,
}

/// Asks Settings to open at `section`. Takes effect after the current frame.
pub fn request_settings_section(ctx: &egui::Context, section: SettingsSection) {
    mailbox::post(ctx, Id::unique(SECTION_REQUEST_ID), section);
}

/// The pending [`request_settings_section`], at most once.
pub fn take_settings_section(ctx: &egui::Context) -> Option<SettingsSection> {
    mailbox::take(ctx, Id::unique(SECTION_REQUEST_ID))
}

/// Opens the title bar's search from elsewhere (a page's search button); it takes focus on the
/// next frame, also where the bar had no room to show the box until then.
pub fn open_search(ctx: &egui::Context) {
    mailbox::post(ctx, Id::unique(SEARCH_REQUEST_ID), true);
}

/// Whether [`open_search`] asked since the last call; true once per request.
pub fn take_search_request(ctx: &egui::Context) -> bool {
    mailbox::take::<bool>(ctx, Id::unique(SEARCH_REQUEST_ID)).is_some()
}
