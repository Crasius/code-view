//! "Add me as reviewer": the signed-in user puts themself on a pull request's reviewers in one
//! click, from the Overview's Reviewers card (also Alt+R there) or a list row's context menu. No
//! vote is cast: the pull request then shows them as a reviewer whose feedback is pending
//! ([`ReviewVote::None`]).
//!
//! Who "me" is comes from [`Provider::current_user`], read once per client, again after a save or
//! a failed read's wait (type doc of [`Identities`]), held by [`Services::identities`] for every
//! view. The request itself
//! is [`add_me`]: it reads the user (the platform answers from its own cache where it has one),
//! reads the pull request, and asks [`Provider::add_reviewer`] with the user's login only when
//! they are not a reviewer yet, so a vote already cast is never reset (an Azure DevOps reviewer
//! entry written with vote 0 would reset it). The platforms resolve the login their usual way:
//! GitHub requests it as a user login, GitLab looks the username up, Azure DevOps uses the
//! signed-in identity of the organization directly.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use egui::{Id, Key, KeyboardShortcut, Modifiers};
use review_core::listing::ErrorKind;
use review_core::{
    Provider, ProviderError, ProviderKind, PullRequestSummary, ReviewVote, UserIdentity,
};

use cv_base::platform::shortcut;
use cv_base::theme::{self, icons};
use cv_runtime::intents;
use cv_runtime::load::Load;
use cv_runtime::route::PullRequestKey;
use cv_runtime::toasts::{self, ProviderFailure, ToastAction, WaysOut};
use cv_widgets::{badges, buttons};

use crate::Services;

pub const LABEL: &str = "Add me as reviewer";
pub const PENDING_LABEL: &str = "Review pending";
/// The toast after a request: true both when it added the user and when they were a reviewer already.
pub const DONE: &str = "You are a reviewer now.";
pub const KEY: KeyboardShortcut = KeyboardShortcut::new(Modifiers::ALT, Key::R);
pub const TOOLTIP: &str = concat!(
    "Adds you to the reviewers without a vote, so your feedback shows as pending (",
    shortcut!(alt "R"),
    ")"
);
const MENU_TOOLTIP: &str =
    "Adds you to the reviewers without a vote, so your feedback shows as pending.";
const PENDING_TOOLTIP: &str = "You are a reviewer of this pull request and have not voted yet.";
pub const NO_TOKEN_TOOLTIP: &str = "This connection has no token, so it cannot change reviewers. Add one with write access in \
     Settings, under the connection.";

/// What the pull request page calls the people on a pull request's [`PullRequestSummary::reviewers`]
/// and the ways to change them: reviewers, or assignees where the platform's reviewers are its
/// assignees ([`ProviderKind::reviewers_are_assignees`], GitBucket), which names no review there.
pub struct People {
    /// The card's title.
    pub title: &'static str,
    /// The card's add button and the add field's hint.
    pub add: &'static str,
    /// The add field's tooltip.
    pub add_hint: &'static str,
    pub none: &'static str,
    /// A row's remove button.
    pub remove: &'static str,
    /// A row's accessible name before the person's name.
    pub one: &'static str,
    /// The skeleton row of an add on its way.
    pub adding: &'static str,
    pub added: &'static str,
    pub removed: &'static str,
    /// The write's name in "`<name>` failed: `<reason>`".
    pub add_write: &'static str,
    /// The signed-in user's own add ([`LABEL`]), its tooltip, its toast and its failure.
    pub add_me: &'static str,
    pub add_me_tooltip: &'static str,
    pub add_me_done: &'static str,
    pub add_me_failed: &'static str,
    pub no_token: &'static str,
}

const REVIEWERS: People = People {
    title: "Reviewers",
    add: "Add reviewer",
    add_hint: "A login or an e-mail address; Enter adds the reviewer.",
    none: "No reviewers.",
    remove: "Remove reviewer",
    one: "Reviewer",
    adding: "Adding reviewer",
    added: "Reviewer added.",
    removed: "Reviewer removed.",
    add_write: "Adding the reviewer",
    add_me: LABEL,
    add_me_tooltip: TOOLTIP,
    add_me_done: DONE,
    add_me_failed: "Could not add you as a reviewer",
    no_token: NO_TOKEN_TOOLTIP,
};

const ASSIGNEES: People = People {
    title: "Assignees",
    add: "Add assignee",
    add_hint: "A login; Enter assigns the pull request to them.",
    none: "No assignees.",
    remove: "Remove assignee",
    one: "Assignee",
    adding: "Adding assignee",
    added: "Assignee added.",
    removed: "Assignee removed.",
    add_write: "Assigning",
    add_me: "Assign me",
    add_me_tooltip: concat!("Assigns the pull request to you (", shortcut!(alt "R"), ")"),
    add_me_done: "The pull request is assigned to you now.",
    add_me_failed: "Could not assign you",
    no_token: "This connection has no token, so it cannot change assignees. Add one with write \
               access in Settings, under the connection.",
};

/// [`People`] as the platform `kind` names them.
pub fn people(kind: ProviderKind) -> &'static People {
    if kind.reviewers_are_assignees() { &ASSIGNEES } else { &REVIEWERS }
}

/// What a list row's menu knows about its pull request's connection and request.
#[derive(Clone, Copy)]
pub struct RowAsk<'a> {
    pub connection_id: &'a str,
    pub has_token: bool,
    pub is_running: bool,
    /// Why the row's last request failed.
    pub failure: Option<&'a str>,
    /// The signed-in user of the connection, once known.
    pub me: Option<&'a UserIdentity>,
    /// Where the menu asks for the user while `me` is not known.
    pub identities: &'a Identities,
}

/// The row menu's entry: "Add me as reviewer", off with its reason where it cannot work, "Review
/// pending" once the user is a reviewer without a vote, nothing for the author or a voter. True
/// when it was clicked. Opening the menu asks who the user is; [`Identities::start_asked`] loads it.
pub fn menu_entry(ui: &mut egui::Ui, summary: &PullRequestSummary, row: &RowAsk<'_>) -> bool {
    if row.has_token {
        row.identities.ask(row.connection_id);
    }
    let is_checking = is_checking(row);
    match standing(summary, row.me) {
        Standing::Reviewer(ReviewVote::None) => {
            let palette = theme::palette(ui.ctx());
            let (icon, _) = badges::vote_icon(ReviewVote::None, &palette);
            ui.add_enabled_ui(false, |ui| buttons::menu_item(ui, icon, PENDING_LABEL, None, None))
                .response
                .on_disabled_hover_text(PENDING_TOOLTIP);
            return false;
        }
        Standing::Author | Standing::Reviewer(_) => return false,
        Standing::Unknown | Standing::Outside => {}
    }
    let label = if row.is_running { "Adding you as a reviewer…" } else { LABEL };
    let can_click = row.has_token && !row.is_running && !is_checking;
    let response = ui
        .add_enabled_ui(can_click, |ui| buttons::menu_item(ui, icons::USER_PLUS, label, None, None))
        .inner;
    let reason = if !row.has_token {
        NO_TOKEN_TOOLTIP
    } else if is_checking {
        "Checking which account this connection signs in with…"
    } else {
        "Your request is on its way."
    };
    let tooltip = match row.failure {
        Some(message) => format!("{message}\nClick to try again."),
        None => MENU_TOOLTIP.to_owned(),
    };
    let clicked = response.on_hover_text(tooltip).on_disabled_hover_text(reason).clicked();
    // The way out of the off state, as the Reviewers card offers it.
    if !row.has_token
        && buttons::menu_item(ui, icons::KEY, "Add a token to review", None, None).clicked()
    {
        intents::request_fix(ui.ctx(), row.connection_id);
        ui.close();
    }
    clicked
}

/// The row menu's entry is off while the first read of the user runs. A user known before a save
/// answers while the new read runs, and a retry of a failed read keeps [`Me::Failed`]: nothing is
/// checked then.
fn is_checking(row: &RowAsk<'_>) -> bool {
    row.has_token
        && row.me.is_none()
        && matches!(row.identities.state(row.connection_id), Some(Me::Asked | Me::Loading))
}

/// Where the signed-in user stands on one pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Who "me" is is not known yet.
    Unknown,
    Author,
    Reviewer(ReviewVote),
    /// Neither: "Add me as reviewer" is offered.
    Outside,
}

/// `me`'s part in `summary`; reviewer groups (teams) never count as the user.
pub fn standing(summary: &PullRequestSummary, me: Option<&UserIdentity>) -> Standing {
    let Some(me) = me else {
        return Standing::Unknown;
    };
    if is_same_person(&summary.author, me) {
        return Standing::Author;
    }
    summary
        .reviewers
        .iter()
        .find(|reviewer| !reviewer.is_group && is_same_person(&reviewer.identity, me))
        .map_or(Standing::Outside, |reviewer| Standing::Reviewer(reviewer.vote))
}

/// Same id, or the same login ignoring case: Azure DevOps identity ids differ per organization,
/// while the account name stays.
pub fn is_same_person(identity: &UserIdentity, me: &UserIdentity) -> bool {
    let same_id = !me.id.is_empty() && identity.id == me.id;
    let same_login = match (identity.login.as_deref(), me.login.as_deref()) {
        (Some(login), Some(mine)) => !mine.is_empty() && login.eq_ignore_ascii_case(mine),
        _ => false,
    };
    same_id || same_login
}

/// What the platform should resolve to the user: the login, else the id.
fn handle(me: &UserIdentity) -> &str {
    me.login.as_deref().filter(|login| !login.is_empty()).unwrap_or(&me.id)
}

/// Adds the signed-in user of `connection_id` to the reviewers of `number` in `repository`, unless
/// they are one already or its author, and returns who they are. Remembers the user through
/// `reading`, taken with `provider`: a request of the client before a save writes nothing.
pub async fn add_me(
    provider: Arc<dyn Provider>,
    reading: Reading,
    repository: String,
    number: u64,
) -> Result<UserIdentity, ProviderError> {
    let me = provider.current_user().await?;
    reading.learned(me.clone());
    let detail = provider.pull_request(&repository, number).await?;
    match standing(&detail.summary, Some(&me)) {
        Standing::Reviewer(_) => Ok(me),
        Standing::Author => Err(ProviderError::Local(
            "You are the author of this pull request, so you cannot be its reviewer.".to_owned(),
        )),
        Standing::Unknown | Standing::Outside => {
            provider.add_reviewer(&repository, number, handle(&me)).await?;
            Ok(me)
        }
    }
}

/// How long a read of the user that failed without a denial waits before a view's ask reads it
/// again: our own number. A host that stays out of reach costs one read per wait and connection,
/// never one per frame.
pub const READ_AGAIN_AFTER: Duration = Duration::from_secs(60);

/// What is known about the signed-in user of one connection.
#[derive(Clone)]
pub enum Me {
    /// Asked for, not started yet: the next [`Identities::start_asked`] loads it.
    Asked,
    /// The read after the start or a save runs.
    Loading,
    Known(UserIdentity),
    /// The platform did not say. After a denial (401 or 403: no token, a refused one) it is asked
    /// again once the connection is saved ([`Identities::saved`]); after any other failure (a
    /// timeout, a 5xx, no network after a wake) once a view asks after [`READ_AGAIN_AFTER`], the
    /// first read of a run too. That read keeps this state while it runs, so no view shows it as
    /// a check. "Add me as reviewer" asks on its own.
    Failed,
}

/// The signed-in user per connection id, shared by every view through [`Services::identities`]
/// and filled by background tasks. The provider client reads the user once and keeps it as long
/// as the client lives, with its token: "Add me as reviewer" answers from that copy. A saved
/// connection (a fixed token, a token of another account, a renewal) builds a new client, which
/// reads the user again ([`Identities::saved`]): the next view that asks reads it from the new
/// client. Until that read lands, [`Identities::known`] answers the user known before the save, so
/// a renewal of the same account changes nothing a view shows, in no frame, and another account
/// swaps once; a read that fails without a denial keeps it too, a denial drops it. A read started
/// before the save (by the old client) writes nothing when it lands: each save and each removal
/// moves the connection's generation, and a read, "Add me as reviewer"'s included, writes only
/// under the generation it started in ([`Reading`]).
#[derive(Clone, Default)]
pub struct Identities {
    known: Arc<Mutex<Known>>,
}

/// What [`Identities`] guards: per connection what is known of its user, and how often it was
/// saved or removed.
#[derive(Default)]
struct Known {
    by_connection: HashMap<String, Held>,
    generations: HashMap<String, u64>,
}

/// What [`Known`] holds of one connection's user.
#[derive(Default)]
struct Held {
    /// `None` until a view asks after the start or the last save.
    me: Option<Me>,
    /// The user known before the connection was saved: it answers until the new read lands.
    before: Option<UserIdentity>,
    /// After a failure without a denial: from when (the services' monotonic clock) a view's ask
    /// reads again.
    again_at: Option<Duration>,
    /// A view asked since the last [`Identities::start_asked`].
    is_asked: bool,
    /// A read [`Identities::start_asked`] started has not landed: [`Me::Loading`], or a retry of
    /// [`Me::Failed`].
    is_reading: bool,
}

impl Known {
    fn generation(&self, connection_id: &str) -> u64 {
        self.generations.get(connection_id).copied().unwrap_or(0)
    }

    fn next_generation(&mut self, connection_id: &str) {
        *self.generations.entry(connection_id.to_owned()).or_default() += 1;
    }
}

/// A read of one connection's user, taken where its provider is taken: what it learns is written
/// only while the connection's generation is the one it started in (type doc of [`Identities`]).
#[derive(Clone)]
pub struct Reading {
    identities: Identities,
    connection_id: String,
    generation: u64,
}

impl Reading {
    /// The user the read named: known from now on, unless the connection was saved or removed
    /// since the read started.
    pub fn learned(&self, me: UserIdentity) {
        self.write(|held| {
            *held = Held { me: Some(Me::Known(me)), ..Held::default() };
        });
    }

    /// What a read [`Identities::start_asked`] started brought, landed at `now` on the services'
    /// monotonic clock; written only while that read is still the one running.
    fn landed(&self, answer: review_core::Result<UserIdentity>, now: Duration) {
        self.write(|held| {
            if !held.is_reading {
                return;
            }
            *held = match answer {
                Ok(me) => Held { me: Some(Me::Known(me)), ..Held::default() },
                Err(error) if ErrorKind::of(&error) == ErrorKind::Access => {
                    Held { me: Some(Me::Failed), ..Held::default() }
                }
                Err(_) => Held {
                    me: Some(Me::Failed),
                    before: held.before.take(),
                    again_at: Some(now + READ_AGAIN_AFTER),
                    ..Held::default()
                },
            };
        });
    }

    fn write(&self, change: impl FnOnce(&mut Held)) {
        let mut known = self.identities.lock();
        if known.generation(&self.connection_id) != self.generation {
            return;
        }
        change(known.by_connection.entry(self.connection_id.clone()).or_default());
    }
}

impl Identities {
    /// The user of `connection_id` once known; until a read after a save landed (or while that
    /// read failed without a denial), the user known before the save.
    pub fn known(&self, connection_id: &str) -> Option<UserIdentity> {
        let known = self.lock();
        let held = known.by_connection.get(connection_id)?;
        match &held.me {
            Some(Me::Known(me)) => Some(me.clone()),
            _ => held.before.clone(),
        }
    }

    pub fn state(&self, connection_id: &str) -> Option<Me> {
        self.lock().by_connection.get(connection_id).and_then(|held| held.me.clone())
    }

    /// Marks the user of `connection_id` as wanted; widgets without the services call this. A
    /// failure without a denial is read again by the next [`Self::start_asked`] once its wait
    /// passed ([`READ_AGAIN_AFTER`]).
    pub fn ask(&self, connection_id: &str) {
        let mut known = self.lock();
        let held = known.by_connection.entry(connection_id.to_owned()).or_default();
        match held.me {
            None => held.me = Some(Me::Asked),
            Some(Me::Failed) => held.is_asked = true,
            Some(Me::Asked | Me::Loading | Me::Known(_)) => {}
        }
    }

    /// A read of the user of `connection_id` starting now ([`Reading`]).
    pub fn reading(&self, connection_id: &str) -> Reading {
        let generation = self.lock().generation(connection_id);
        Reading { identities: self.clone(), connection_id: connection_id.to_owned(), generation }
    }

    /// Loads every asked user of [`Services::identities`] in the background, and each failed one
    /// a view asked for since the last call once its wait passed; each wakes the UI once when it
    /// arrives. A failed one asked before its wait passed wakes the UI when it passes, so an idle
    /// window reads it then. A read whose connection was saved since it started writes nothing
    /// (type doc).
    pub fn start_asked(services: &mut Services) {
        let identities = services.identities.clone();
        let now = services.clock.mono();
        let mut wake: Option<Duration> = None;
        let due: Vec<String> = identities
            .lock()
            .by_connection
            .iter_mut()
            .filter_map(|(id, held)| {
                let is_due = match (&held.me, held.again_at) {
                    (Some(Me::Asked), _) => true,
                    (Some(Me::Failed), Some(again_at)) if held.is_asked => {
                        let left = again_at.saturating_sub(now);
                        if !left.is_zero() {
                            wake = Some(wake.map_or(left, |wake| wake.min(left)));
                        }
                        left.is_zero()
                    }
                    _ => false,
                };
                held.is_asked = false;
                is_due.then(|| id.clone())
            })
            .collect();
        if let Some(left) = wake {
            services.background.ctx().request_repaint_after(left);
        }
        for connection_id in due {
            let Some(provider) = services.provider(&connection_id) else {
                continue;
            };
            let reading = identities.reading(&connection_id);
            reading.write(|held| {
                // A retry keeps `Failed`: the views show no check while it runs.
                if matches!(held.me, Some(Me::Asked)) {
                    held.me = Some(Me::Loading);
                }
                held.is_reading = true;
                held.again_at = None;
            });
            let clock = services.clock.clone();
            services.background.spawner().spawn(async move {
                let answer = provider.current_user().await;
                reading.landed(answer, clock.mono());
            });
        }
    }

    /// The user `me` of `connection_id`, as a test sets it: a [`Reading`] that starts and lands
    /// now.
    #[cfg(any(test, feature = "test-support"))]
    pub fn learned(&self, connection_id: &str, me: UserIdentity) {
        self.reading(connection_id).learned(me);
    }

    /// The connection `connection_id` was saved: the user known so far is kept and answers until
    /// the new read lands, which runs when a view next asks; a read started before writes nothing
    /// (type doc).
    pub fn saved(&self, connection_id: &str) {
        let mut known = self.lock();
        let held = known.by_connection.entry(connection_id.to_owned()).or_default();
        let before = match held.me.take() {
            Some(Me::Known(me)) => Some(me),
            _ => held.before.take(),
        };
        *held = Held { before, ..Held::default() };
        known.next_generation(connection_id);
    }

    /// The connection `connection_id` was removed: everything known of its user goes, and a read
    /// started before writes nothing.
    pub fn remove(&self, connection_id: &str) {
        let mut known = self.lock();
        known.by_connection.remove(connection_id);
        known.next_generation(connection_id);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// "Add me as reviewer" requests started from list rows, by pull request, and the last failure
/// of each. The list has no per-page write queue, so rows run their own, one per pull request.
#[derive(Default)]
pub struct RowRequests {
    running: HashMap<PullRequestKey, Load<Result<UserIdentity, ProviderFailure>>>,
    failed: HashMap<PullRequestKey, String>,
}

impl RowRequests {
    pub fn start(&mut self, services: &mut Services, key: PullRequestKey) {
        if self.is_running(&key) {
            return;
        }
        let Some(provider) = services.provider(&key.connection_id) else {
            return;
        };
        let reading = services.identities.reading(&key.connection_id);
        self.failed.remove(&key);
        let future = add_me(provider, reading, key.repository_key.clone(), key.number);
        let mut load = Load::Idle;
        load.start(
            &services.background,
            async move { Ok(future.await.map_err(ProviderFailure::from)) },
        );
        self.running.insert(key, load);
    }

    fn is_running(&self, key: &PullRequestKey) -> bool {
        self.running.get(key).is_some_and(Load::is_loading)
    }

    /// Whether a row's request runs, and why its last one failed; a scan of the few requests, so
    /// painting a row builds no key.
    pub fn state_of(
        &self,
        connection_id: &str,
        repository_key: &str,
        number: u64,
    ) -> (bool, Option<&str>) {
        let is_row = |key: &PullRequestKey| {
            key.number == number
                && key.connection_id == connection_id
                && key.repository_key == repository_key
        };
        let is_running = self.running.iter().any(|(key, load)| is_row(key) && load.is_loading());
        let failure =
            self.failed.iter().find(|(key, _)| is_row(key)).map(|(_, message)| message.as_str());
        (is_running, failure)
    }

    /// Starts the requests a failure toast's Retry asked for, moves finished requests out, toasts
    /// their outcome and returns the ones that worked with the user they added, so the page can
    /// show them as pending reviewers at once.
    pub fn poll(&mut self, services: &mut Services) -> Vec<(PullRequestKey, UserIdentity)> {
        let ctx = services.background.ctx();
        let retried: Vec<PullRequestKey> = self
            .failed
            .keys()
            .filter(|key| toasts::take_retry(&ctx, retry_id(key)))
            .cloned()
            .collect();
        for key in retried {
            self.start(services, key);
        }
        let finished: Vec<PullRequestKey> = self
            .running
            .iter_mut()
            .filter_map(|(key, load)| load.poll().then(|| key.clone()))
            .collect();
        let mut added = Vec::new();
        for key in finished {
            match self.running.remove(&key) {
                Some(Load::Ready(Ok(me))) => {
                    services.toasts.success(DONE);
                    added.push((key, me));
                }
                Some(Load::Ready(Err(failure))) => self.failed_with(services, key, failure),
                Some(Load::Failed(message)) => {
                    self.failed_with(services, key, ProviderFailure::local(message));
                }
                Some(Load::Idle | Load::Loading(_)) | None => {}
            }
        }
        added
    }

    /// Keeps why the request for `key` failed and toasts it with Retry (this request once more),
    /// "Fix token" when the platform refused the token and the pull request on its platform.
    fn failed_with(
        &mut self,
        services: &mut Services,
        key: PullRequestKey,
        failure: ProviderFailure,
    ) {
        let page =
            ToastAction::open_pull_request(services.connection(&key.connection_id), &key, None);
        let retry = ToastAction::retry(retry_id(&key));
        let ways_out =
            WaysOut::new(retry).and_some(failure.fix_token(&key.connection_id)).and_some(page);
        let text = format!("Could not add you as a reviewer: {}", failure.message);
        services.toasts.error(text, ways_out);
        self.failed.insert(key, failure.message);
    }
}

/// Where a failure toast's Retry asks for the request about `key` once more.
fn retry_id(key: &PullRequestKey) -> Id {
    Id::unique(("self_review.retry", key))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    use cv_runtime::route::PullRequestKey;
    use cv_testkit::clock::ManualClock;
    use cv_testkit::provider::{Script, Scripted};
    use cv_testkit::{ScratchDir, samples};
    use review_core::{
        Connection, Provider, ProviderError, ProviderKind, PullRequestSummary, ReviewVote,
        Reviewer, UserIdentity, WallTime,
    };
    use tokio::sync::Notify;

    use super::{
        Identities, Me, READ_AGAIN_AFTER, RowAsk, Standing, add_me, is_checking, standing,
    };
    use crate::writes::{self, Answer, Effect};
    use crate::{SavedBy, Services, person};

    fn summary(author: UserIdentity, reviewers: Vec<Reviewer>) -> PullRequestSummary {
        PullRequestSummary { author, reviewers, ..samples::summary("cli/cli", 7) }
    }

    /// GitBucket has no reviews: every word for its assignees names neither a review nor a vote,
    /// and every other platform keeps its reviewers.
    #[test]
    fn assignee_platforms_never_name_a_review() {
        for kind in ProviderKind::ALL {
            let words = super::people(kind);
            let texts = [
                words.title,
                words.add,
                words.add_hint,
                words.none,
                words.remove,
                words.one,
                words.adding,
                words.added,
                words.removed,
                words.add_write,
                words.add_me,
                words.add_me_tooltip,
                words.add_me_done,
                words.add_me_failed,
                words.no_token,
            ];
            let names_review = texts.iter().any(|text| text.to_lowercase().contains("review"));
            assert_eq!(names_review, !kind.reviewers_are_assignees(), "{kind:?}: {texts:?}");
            let names_vote = texts.iter().any(|text| text.to_lowercase().contains("vote"));
            assert!(!kind.reviewers_are_assignees() || !names_vote, "{kind:?}: {texts:?}");
        }
    }

    fn reviewer(identity: UserIdentity, vote: ReviewVote, is_group: bool) -> Reviewer {
        Reviewer { identity, vote, is_required: false, is_group }
    }

    #[test]
    fn tells_author_reviewer_and_outsider_apart() {
        let me = person("1", "Ada@Example.com");
        let ana = person("2", "ana");
        assert_eq!(standing(&summary(ana.clone(), Vec::new()), None), Standing::Unknown);
        assert_eq!(standing(&summary(me.clone(), Vec::new()), Some(&me)), Standing::Author);
        assert_eq!(standing(&summary(ana.clone(), Vec::new()), Some(&me)), Standing::Outside);
        // Azure DevOps: another organization's id, the same account name in other case.
        let elsewhere = person("other-org-id", "ada@example.com");
        let voted = summary(ana.clone(), vec![reviewer(elsewhere, ReviewVote::Approved, false)]);
        assert_eq!(standing(&voted, Some(&me)), Standing::Reviewer(ReviewVote::Approved));
        // A team named like the user is not the user.
        let team = summary(ana, vec![reviewer(person("1", "x"), ReviewVote::None, true)]);
        assert_eq!(standing(&team, Some(&me)), Standing::Outside);
    }

    /// Whether an approval of `key` that lands now is logged, which takes a known "me".
    fn approval_is_logged(services: &mut Services, key: &PullRequestKey) -> bool {
        services.writes.flights.start(key, &Effect::Vote(ReviewVote::Approved)).land(true);
        assert!(writes::land(services), "the approval landed");
        let mut detail = samples::detail(&key.repository_key, key.number);
        let now = services.now();
        services.writes.settle_detail(key, &mut detail, Answer::Host { asked_at: now - 1.0 }, now)
    }

    #[test]
    fn a_user_learned_by_a_write_task_is_known_to_the_next_landing_without_a_frame() {
        let dir = ScratchDir::new("self-review-identities");
        let mut services =
            Services::new(egui::Context::default(), dir.app_paths(), cv_providers::create_provider);
        let key = PullRequestKey {
            connection_id: "gh".into(),
            repository_key: "cli/cli".into(),
            number: 7,
        };
        assert!(!approval_is_logged(&mut services, &key), "not logged while the user is unknown");

        // What `add_me`'s task holds: a handle of the services' identities.
        let task_side = services.identities.clone();
        task_side.learned("gh", person("1", "ada"));
        assert!(approval_is_logged(&mut services, &key), "logged with the learned user");
    }

    /// A host whose user reads answer `answers` in turn, the last one again once they ran out (an
    /// `Err` is that status); a read [`Reads::hold`] names waits for its gate.
    #[derive(Clone, Default)]
    struct Reads {
        started: Arc<AtomicUsize>,
        answers: Arc<Mutex<Vec<Result<UserIdentity, u16>>>>,
        gates: Arc<Mutex<HashMap<usize, Arc<Notify>>>>,
    }

    impl Reads {
        fn new(answers: Vec<Result<UserIdentity, u16>>) -> Self {
            Self { answers: Arc::new(Mutex::new(answers)), ..Self::default() }
        }

        /// The gate read number `read` (from 1) waits for.
        fn hold(&self, read: usize) -> Arc<Notify> {
            let gate = Arc::new(Notify::new());
            self.gates.lock().unwrap_or_else(PoisonError::into_inner).insert(read, gate.clone());
            gate
        }

        fn count(&self) -> usize {
            self.started.load(Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl Script for Reads {
        async fn current_user(&self) -> review_core::Result<UserIdentity> {
            let read = self.started.fetch_add(1, Ordering::SeqCst) + 1;
            cv_testkit::signal::notify();
            let gate =
                self.gates.lock().unwrap_or_else(PoisonError::into_inner).get(&read).cloned();
            if let Some(gate) = gate {
                gate.notified().await;
            }
            let answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner);
            let answer =
                answers.get(read - 1).or_else(|| answers.last()).cloned().expect("an answer");
            answer.map_err(|status| ProviderError::Status {
                status,
                path: "/user".to_owned(),
                body: String::new(),
            })
        }
    }

    /// `Services` whose connection "gh" is answered by `host`, on a manual clock.
    fn services_on(dir: &ScratchDir, host: &Reads) -> (Services, ManualClock) {
        let host = host.clone();
        let factory = move |_: Connection, _| {
            let provider: Arc<dyn Provider> = Arc::new(Scripted(host.clone()));
            provider
        };
        let mut services = Services::new(egui::Context::default(), dir.app_paths(), factory);
        let connection = samples::connection("gh", ProviderKind::GitHub, "https://api.github.com");
        let connection = Connection { token: Some("token".into()), ..connection };
        services.connections.upsert(connection).expect("the test profile keeps tokens");
        let clock = ManualClock::new(WallTime::from_unix_millis(1_700_000_000_000));
        services.set_clock(Arc::new(clock.clone()));
        (services, clock)
    }

    /// Asks for the user of "gh" as a view does and waits for a read it started to land.
    fn read_user(services: &mut Services) {
        services.identities.ask("gh");
        Identities::start_asked(services);
        idle(services);
    }

    fn idle(services: &Services) {
        cv_testkit::poll_until("the user read", || services.background.running() == 0);
    }

    fn is_known(services: &Services) -> bool {
        matches!(services.identities.state("gh"), Some(Me::Known(_)))
    }

    /// Regression (review of prl-units-tidy, entry 5): a failed read of the signed-in user stayed
    /// failed for the run, also after the token was fixed, so a repository page filtered by "Me"
    /// stayed empty. A denial is read again once the connection is saved, not after a wait, and
    /// drops the user known before.
    #[test]
    fn a_denial_waits_for_the_save_and_drops_the_user_known_before() {
        let dir = ScratchDir::new("self-review-denial");
        let host = Reads::new(vec![Err(401), Ok(person("1", "ada")), Err(401)]);
        let (mut services, clock) = services_on(&dir, &host);
        read_user(&mut services);
        assert!(matches!(services.identities.state("gh"), Some(Me::Failed)), "the read failed");
        clock.advance(READ_AGAIN_AFTER * 2);
        read_user(&mut services);
        assert_eq!(host.count(), 1, "a denial is not read again before the save");

        services.connection_saved("gh", SavedBy::Owner);
        read_user(&mut services);
        assert_eq!(host.count(), 2, "read again after the save");
        assert_eq!(services.identities.known("gh"), Some(person("1", "ada")), "and known");

        services.connection_saved("gh", SavedBy::Renewal);
        read_user(&mut services);
        assert_eq!(host.count(), 3);
        assert_eq!(services.identities.known("gh"), None, "a denial drops the user known before");
    }

    /// Regression (closing review of prl-units-tidy, entry 3): a saved connection forgot its user
    /// before the new client's read answered, so every Azure CLI renewal emptied a repository page
    /// filtered by "Me" and took the own vote from the header for a moment. The user known before
    /// answers while the new read is asked and loads; the new account replaces it when it lands.
    #[test]
    fn a_saved_connection_keeps_its_known_user_until_the_new_read_answers() {
        let dir = ScratchDir::new("self-review-keeps-user");
        let host = Reads::new(vec![Ok(person("1", "ann")), Ok(person("2", "bob"))]);
        let gate = host.hold(2);
        let (mut services, _clock) = services_on(&dir, &host);
        read_user(&mut services);
        let ann = Some(person("1", "ann"));
        assert_eq!(services.identities.known("gh"), ann);

        services.connection_saved("gh", SavedBy::Renewal);
        assert_eq!(services.identities.known("gh"), ann, "kept after the save");
        services.identities.ask("gh");
        assert!(matches!(services.identities.state("gh"), Some(Me::Asked)));
        assert_eq!(services.identities.known("gh"), ann, "kept while asked");
        Identities::start_asked(&mut services);
        cv_testkit::poll_until("the new read started", || host.count() == 2);
        assert!(matches!(services.identities.state("gh"), Some(Me::Loading)));
        assert_eq!(services.identities.known("gh"), ann, "kept while the new read loads");

        gate.notify_one();
        idle(&services);
        assert_eq!(services.identities.known("gh"), Some(person("2", "bob")), "replaced");
    }

    /// Regression (closing review of prl-units-tidy, entry 4): a read after a save that failed
    /// without a denial (a timeout, a 5xx) stayed failed until the next save, and nothing read it
    /// again. The user known before keeps answering, and a view's ask reads it again once our wait
    /// passed, not before: one read per wait.
    #[test]
    fn a_transient_failure_after_a_save_is_read_again_after_the_wait() {
        let dir = ScratchDir::new("self-review-transient");
        let ada = person("1", "ada");
        let host = Reads::new(vec![Ok(ada.clone()), Err(503), Ok(ada.clone())]);
        let (mut services, clock) = services_on(&dir, &host);
        read_user(&mut services);
        services.connection_saved("gh", SavedBy::Renewal);
        read_user(&mut services);
        assert_eq!(host.count(), 2, "the read after the save");
        assert!(matches!(services.identities.state("gh"), Some(Me::Failed)), "failed");
        assert_eq!(services.identities.known("gh"), Some(ada), "the user known before");

        read_user(&mut services);
        clock.advance(READ_AGAIN_AFTER.saturating_sub(Duration::from_secs(1)));
        read_user(&mut services);
        assert_eq!(host.count(), 2, "not read again before the wait");
        clock.advance(Duration::from_secs(1));
        read_user(&mut services);
        assert_eq!(host.count(), 3, "read again once the wait passed");
        assert!(is_known(&services), "and known");
        read_user(&mut services);
        assert_eq!(host.count(), 3, "once");
    }

    /// Regression (closing review of prl-units-tidy, entry 4): a first read of a run that failed
    /// without a denial (a start without network) left "Me" unknown for the whole run. It is read
    /// again once a view asks after the wait; a view that does not ask reads nothing. A view that
    /// asks before the wait passed wakes the window when it passes (review of
    /// prl-units-tidy-fix4: nothing woke an idle window, so the retry waited for the next input).
    #[test]
    fn a_failed_first_read_of_a_run_is_read_again_after_the_wait() {
        let dir = ScratchDir::new("self-review-first-read");
        let host = Reads::new(vec![Err(503), Ok(person("1", "ada"))]);
        let (mut services, clock) = services_on(&dir, &host);
        let delays = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&delays);
        services.background.ctx().set_repaint_observer(move |info| {
            seen.lock().unwrap_or_else(PoisonError::into_inner).push(info.delay);
            cv_testkit::signal::notify();
        });
        let waits = || -> Vec<Duration> {
            let taken = std::mem::take(&mut *delays.lock().unwrap_or_else(PoisonError::into_inner));
            taken.into_iter().filter(|delay| !delay.is_zero()).collect()
        };
        read_user(&mut services);
        assert_eq!(services.identities.known("gh"), None);
        drop(waits());
        // An idle window paints no frame: the view's ask before the wait passed wakes it then.
        read_user(&mut services);
        assert_eq!(waits(), [READ_AGAIN_AFTER], "the window wakes when the wait passes");
        let rest = READ_AGAIN_AFTER.saturating_sub(READ_AGAIN_AFTER / 3);
        clock.advance(READ_AGAIN_AFTER / 3);
        read_user(&mut services);
        assert_eq!(waits(), [rest], "at the same time");
        Identities::start_asked(&mut services);
        assert!(waits().is_empty(), "no view asked: nothing wakes");
        assert_eq!(host.count(), 1, "not read again before the wait");
        clock.advance(rest);
        Identities::start_asked(&mut services);
        idle(&services);
        assert_eq!(host.count(), 1, "nobody asked");
        read_user(&mut services);
        assert_eq!(host.count(), 2, "a view asked after the wait");
        assert_eq!(services.identities.known("gh"), Some(person("1", "ada")));
    }

    /// Regression (review of prl-units-tidy-fix4): a retry of a failed read showed as a check
    /// ([`Me::Loading`]), so the reviewers card hid "Add me as reviewer" and the row menu disabled
    /// it once per wait while a host stayed out of reach. The retry keeps [`Me::Failed`].
    #[test]
    fn a_retry_keeps_the_failed_state_while_it_reads() {
        let dir = ScratchDir::new("self-review-retry-state");
        let host = Reads::new(vec![Err(503), Ok(person("1", "ada"))]);
        let gate = host.hold(2);
        let (mut services, clock) = services_on(&dir, &host);
        read_user(&mut services);
        clock.advance(READ_AGAIN_AFTER);
        services.identities.ask("gh");
        Identities::start_asked(&mut services);
        cv_testkit::poll_until("the retry started", || host.count() == 2);
        assert!(
            matches!(services.identities.state("gh"), Some(Me::Failed)),
            "the retry is no check"
        );

        gate.notify_one();
        idle(&services);
        assert_eq!(services.identities.known("gh"), Some(person("1", "ada")), "the retry landed");
    }

    /// The row menu's entry is off as a check only while no user answers: a user known before a
    /// save keeps it on through the new read, asked or loading (review of prl-units-tidy-fix4).
    #[test]
    fn the_row_menu_checks_only_while_no_user_answers() {
        fn row<'a>(identities: &'a Identities, me: Option<&'a UserIdentity>) -> RowAsk<'a> {
            RowAsk {
                connection_id: "gh",
                has_token: true,
                is_running: false,
                failure: None,
                me,
                identities,
            }
        }
        let dir = ScratchDir::new("self-review-menu-check");
        let host = Reads::new(vec![Ok(person("1", "ada"))]);
        let gate = host.hold(1);
        let (mut services, _clock) = services_on(&dir, &host);
        let ada = person("1", "ada");
        services.identities.ask("gh");
        assert!(matches!(services.identities.state("gh"), Some(Me::Asked)));
        assert!(is_checking(&row(&services.identities, None)), "asked, nobody answers");
        assert!(!is_checking(&row(&services.identities, Some(&ada))), "asked, a user answers");
        Identities::start_asked(&mut services);
        assert!(matches!(services.identities.state("gh"), Some(Me::Loading)));
        assert!(is_checking(&row(&services.identities, None)), "loading, nobody answers");
        assert!(!is_checking(&row(&services.identities, Some(&ada))), "loading, a user answers");
        gate.notify_one();
        idle(&services);
    }

    /// Regression (review of prl-units-tidy-fix3, and entry 5 of its closing review): a read the
    /// old client still ran when the connection was saved wrote its user when it landed, also
    /// while the new client's read, which a view asked in the next frame, was loading; that one
    /// then wrote nothing, so the old account stayed known for the run. A read started before the
    /// save writes nothing.
    #[test]
    fn a_read_started_before_the_save_does_not_write_the_old_user() {
        let dir = ScratchDir::new("self-review-late-read");
        let host = Reads::new(vec![Ok(person("1", "ann")), Ok(person("2", "bob"))]);
        let (old, new) = (host.hold(1), host.hold(2));
        let (mut services, _clock) = services_on(&dir, &host);
        services.identities.ask("gh");
        Identities::start_asked(&mut services);
        cv_testkit::poll_until("the old read started", || host.count() == 1);

        services.connection_saved("gh", SavedBy::Owner);
        // The page's next frame asks again: the new client's read loads.
        services.identities.ask("gh");
        Identities::start_asked(&mut services);
        cv_testkit::poll_until("the new read started", || host.count() == 2);
        old.notify_one();
        cv_testkit::poll_until("the old read landed", || services.background.running() == 1);
        assert!(
            matches!(services.identities.state("gh"), Some(Me::Loading)),
            "the old account's read wrote nothing"
        );

        new.notify_one();
        idle(&services);
        assert_eq!(services.identities.known("gh"), Some(person("2", "bob")));
    }

    /// Regression (handed on by prl-units-tidy-fix3): "Add me as reviewer" wrote the user it read
    /// whenever it landed, so a request of the old client that landed after a save made the old
    /// account known again. It writes only under the generation it started in.
    #[test]
    fn a_late_add_me_of_the_old_client_writes_nothing() {
        let dir = ScratchDir::new("self-review-late-add-me");
        let host = Reads::new(vec![Ok(person("1", "ann")), Ok(person("2", "bob"))]);
        let old = host.hold(1);
        let (mut services, _clock) = services_on(&dir, &host);
        let provider = services.provider("gh").expect("a stored connection");
        let reading = services.identities.reading("gh");
        let request = add_me(provider, reading, "cli/cli".into(), 7);
        services.background.spawner().spawn(async move {
            drop(request.await);
        });
        cv_testkit::poll_until("the old request read the user", || host.count() == 1);

        services.connection_saved("gh", SavedBy::Owner);
        old.notify_one();
        idle(&services);
        assert_eq!(services.identities.known("gh"), None, "the old request wrote nothing");
        read_user(&mut services);
        assert_eq!(services.identities.known("gh"), Some(person("2", "bob")));
    }

    /// Regression (handed on by prl-units-tidy-fix3): removing a connection in Settings kept what
    /// was known of its user. The removal forgets it.
    #[test]
    fn a_removed_connection_forgets_its_user() {
        let dir = ScratchDir::new("self-review-removed");
        let host = Reads::new(vec![Ok(person("1", "ada"))]);
        let (mut services, _clock) = services_on(&dir, &host);
        read_user(&mut services);
        assert!(is_known(&services));
        services.connection_removed("gh");
        assert_eq!(services.identities.known("gh"), None);
        assert!(services.identities.state("gh").is_none(), "nothing kept");
    }
}
