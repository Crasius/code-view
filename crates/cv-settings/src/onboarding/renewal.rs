//! Azure CLI sign-ins are Microsoft Entra tokens that last at most an hour. Connections the user
//! set up with "Use my Azure CLI sign-in" (their stored token is a JWT) are renewed from the Azure
//! CLI when the app starts and then periodically, so they keep working without another click.
//!
//! The one timer that keeps running while the window is inactive, hidden included: it only starts
//! the local Azure CLI (no request to a review host), and a token that lapsed while the app sat in
//! the background would make the catch-up refreshes on focus and the lists' loads fail with 401
//! and a misleading "Fix token" banner. It times itself on the services' monotonic clock, not on
//! egui's input time, which stands while the window is hidden, and runs in the hidden window's
//! pass as well (`SettingsPage::renew_sign_ins`, `App::logic`).
//! A renewal is due when its timer ran out, or when a renewable connection's stored sign-in no
//! longer outlasts `TRUST_MARGIN` by the wall clock: the monotonic timer stands while Linux or
//! macOS sleep, and the Azure CLI may hand out a sign-in with less than the timer left. Such a
//! renewal starts no sooner than a floor after the last start, whatever started that one (the
//! timer or a lapse), so a failing Azure CLI is not started in every pass. The floor is
//! `LAPSE_FLOOR` and moves once per round, the renewals one pass started, when the last of them
//! ended: it doubles, up to `RENEW_EVERY`, when none of them brought a sign-in, and is set back
//! when any did (our own numbers). One sign-in proves the Azure CLI works, so a connection that
//! got none is asked again soon; the floor is one for all connections, as the Azure CLI is one
//! program. A signed-out or offline Azure CLI is not started, nor a minimized window woken for
//! it, every minute without end. A renewal brings a sign-in only when, its answer saved, the
//! stored sign-in outlasts `TRUST_MARGIN` or its expiry cannot be read: one that failed, was lost,
//! handed back the stored sign-in that is about to lapse (a clock running ahead of the host's),
//! or gave a new one that could not be saved or lapses as soon, ends without one. An expiry that
//! cannot be read is due only with the timer.
//! A renewal makes its own connection wait only when the stored sign-in cannot be trusted to
//! outlast it: its expiry (the JWT's `exp`, `provider_azure::setup::token_expiry`) is unreadable
//! or no more than `TRUST_MARGIN` away. Then the scheduled refreshes of that connection
//! (`RefreshScheduler::hold`) and its list loads (`Lists::hold`) wait for the new token, since
//! loading with an expired one fails with 401 and a misleading "Fix token" banner. A still valid
//! token needs no wait: the connection goes on loading with it while the Azure CLI is asked, and
//! the new token is saved when it lands. One rule for every renewal: the one on the first frame
//! holds when the stored sign-in expired while the app was closed (usual after an hour), a timed
//! one only when the token the Azure CLI gave last is near its end. Every other connection
//! goes on at its interval. A hold ends when its renewal left `running`, saved or lost, and the
//! connection resumes on the next frame; a renewal that took no hold releases nothing. The
//! renewal's own timer is never held: it names no connection and keeps running.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use cv_runtime::background::{Task, TaskPoll};
use cv_runtime::toasts::ToastAction;
use cv_services::Services;
use provider_azure::setup::token_expiry;
use review_core::{AccessProblem, Connection, ProviderKind, WallTime};

use super::cli::{CliLogin, CliTools};

/// Entra tokens are valid for at least five and at most sixty minutes after they are issued.
const RENEW_EVERY: Duration = Duration::from_mins(40);
/// A stored sign-in that expires within this margin is not trusted to outlast its renewal (ours):
/// the Azure CLI answers in seconds, at most its 45 s timeout, and a load sent just before the
/// expiry must still reach the host in time.
const TRUST_MARGIN: Duration = Duration::from_mins(2);
/// The least time from one renewal's start to that of one for a sign-in that no longer outlasts
/// `TRUST_MARGIN` (ours), while the renewals succeed: an Azure CLI that keeps failing is not
/// started in every pass. A round of renewals that ends without a sign-in doubles it, once, up to
/// `RENEW_EVERY`.
const LAPSE_FLOOR: Duration = Duration::from_mins(1);

/// One ask of the Azure CLI for a sign-in: the tool itself, or a test's script.
pub(crate) type AskCli =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>> + Send + Sync>;

pub(crate) struct CliRenewal {
    /// When the last renewal started, on the services' monotonic clock; `None` before the first.
    last_started: Option<Duration>,
    /// How long after `last_started` a renewal for a lapsing sign-in may start: `LAPSE_FLOOR`,
    /// doubled once per round since the last round that brought a sign-in (module doc).
    floor: Duration,
    /// Whether a renewal of the round in flight brought a sign-in so far.
    round_brought: bool,
    /// The renewals in flight: one round, the ones a single pass started.
    running: Vec<Running>,
    ask: AskCli,
}

/// One renewal in flight and whether it holds its connection.
struct Running {
    connection_id: String,
    is_holding: bool,
    task: Task<Result<String, String>>,
}

impl Default for CliRenewal {
    fn default() -> Self {
        Self::asking(Arc::new(|| Box::pin(CliLogin::Azure.fetch_token())))
    }
}

impl CliRenewal {
    /// Renewals that ask `ask` for a sign-in: the Azure CLI itself ([`Default`]), or a test's
    /// script (`SettingsPage::script_azure_cli`).
    pub(crate) fn asking(ask: AskCli) -> Self {
        Self {
            last_started: None,
            floor: LAPSE_FLOOR,
            round_brought: false,
            running: Vec::new(),
            ask,
        }
    }

    pub(crate) fn update(&mut self, ctx: &egui::Context, services: &mut Services, tools: CliTools) {
        self.collect(services);
        if !tools.azure || !self.running.is_empty() {
            return;
        }
        let renewable: Vec<String> = services
            .connections
            .all()
            .iter()
            .filter(|connection| uses_azure_cli(connection))
            .map(|connection| connection.id.clone())
            .collect();
        if renewable.is_empty() {
            return;
        }
        let (started, now) = (services.clock.mono(), services.wall_now());
        let left = |since: Option<Duration>, every: Duration| {
            since.and_then(|last| {
                every.checked_sub(started.saturating_sub(last)).filter(|left| !left.is_zero())
            })
        };
        let timer = left(self.last_started, RENEW_EVERY);
        // The earliest readable expiry of a renewable sign-in, on the wall clock.
        let expiry = renewable
            .iter()
            .filter_map(|id| services.connection(id)?.token().and_then(token_expiry))
            .min();
        let lapse = expiry.map(|expiry| expiry.since(now.plus(TRUST_MARGIN)));
        let is_lapsing = lapse.is_some_and(|until| until.is_zero());
        let floor = left(self.last_started, self.floor);
        let is_due = timer.is_none() || (is_lapsing && floor.is_none());
        if !is_due {
            // The pass of the due time, drawn or not (`App::logic` runs for it too): the timer's,
            // or a lapsing sign-in's at the floor or at its expiry less the margin, whichever
            // comes first.
            let next = if is_lapsing {
                floor
            } else {
                lapse.map(|until| floor.map_or(until, |floor| until.max(floor)))
            };
            ctx.request_repaint_after(timer.into_iter().chain(next).min().unwrap_or(RENEW_EVERY));
            return;
        }
        self.last_started = Some(started);
        ctx.request_repaint_after(RENEW_EVERY);
        for connection_id in renewable {
            let is_holding = !services
                .connection(&connection_id)
                .is_some_and(|connection| outlasts_renewal(connection, now));
            if is_holding {
                services.refresh.hold(&connection_id);
                services.lists.hold(&connection_id);
            }
            let task = services.background.spawn((self.ask)());
            self.running.push(Running { connection_id, is_holding, task });
        }
    }

    /// Lands the renewals that ended and releases the connections they hold: a done one after its
    /// token was saved, a lost one (the task panicked) as it is. When the round's last renewal
    /// ended, the floor moves once: back to `LAPSE_FLOOR` when any renewal of the round brought a
    /// sign-in, otherwise doubled, up to `RENEW_EVERY` (module doc). The answers of one round may
    /// land in different passes.
    fn collect(&mut self, services: &mut Services) {
        let mut ended = Vec::new();
        self.running.retain_mut(|running| {
            let result = match running.task.poll() {
                TaskPoll::Pending => return true,
                TaskPoll::Done(result) => Some(result),
                TaskPoll::Lost => None,
            };
            ended.push((running.connection_id.clone(), running.is_holding, result));
            false
        });
        if ended.is_empty() {
            return;
        }
        let mut answered = Vec::new();
        for (connection_id, is_holding, result) in ended {
            if let Some(result) = result {
                if result.is_ok() {
                    answered.push(connection_id.clone());
                }
                apply(services, &connection_id, result);
            }
            if is_holding {
                services.refresh.release(&connection_id);
                services.lists.release(&connection_id);
            }
        }
        // Read after the answers were saved: what the connections hold now.
        let now = services.wall_now();
        self.round_brought |= answered.iter().any(|connection_id| {
            services
                .connection(connection_id)
                .is_some_and(|connection| holds_a_sign_in(connection, now))
        });
        if self.running.is_empty() {
            self.floor = if self.round_brought {
                LAPSE_FLOOR
            } else {
                self.floor.saturating_mul(2).min(RENEW_EVERY)
            };
            self.round_brought = false;
        }
    }
}

/// The stored sign-in of `connection` stays valid past `now` plus `TRUST_MARGIN`, so its loads
/// need not wait for the renewal (module doc). An unreadable expiry is not trusted.
fn outlasts_renewal(connection: &Connection, now: WallTime) -> bool {
    connection.token().and_then(token_expiry).is_some_and(|expiry| expiry > now.plus(TRUST_MARGIN))
}

/// Whether a renewal of `connection` brought a sign-in, read after its answer was saved (module
/// doc): the stored sign-in outlasts `TRUST_MARGIN`, or its expiry cannot be read (due only with
/// the timer), or the connection no longer signs in with the Azure CLI (the user saved another
/// token meanwhile).
fn holds_a_sign_in(connection: &Connection, now: WallTime) -> bool {
    !uses_azure_cli(connection)
        || connection
            .token()
            .and_then(token_expiry)
            .is_none_or(|expiry| expiry > now.plus(TRUST_MARGIN))
}

/// Only the Azure CLI option stores JWTs; personal access tokens never look like one.
pub(crate) fn uses_azure_cli(connection: &Connection) -> bool {
    connection.kind == ProviderKind::AzureDevOps
        && ProviderKind::AzureDevOps
            .default_base_url()
            .is_some_and(|services| connection.base_url().eq_ignore_ascii_case(services))
        && connection
            .token()
            .is_some_and(|token| token.starts_with("eyJ") && token.split('.').count() == 3)
}

/// Stores a renewed sign-in, or records why it failed; nothing when the connection was removed or
/// no longer signs in with the Azure CLI (the user saved another token while the renewal ran).
fn apply(services: &mut Services, connection_id: &str, result: Result<String, String>) {
    let Some(mut connection) =
        services.connection(connection_id).filter(|connection| uses_azure_cli(connection)).cloned()
    else {
        return;
    };
    match result {
        Ok(token) if connection.token() == Some(token.as_str()) => {}
        Ok(token) => {
            connection.token = Some(token);
            match services.connections.upsert(connection) {
                Ok(()) => services.connection_saved(connection_id, cv_services::SavedBy::Renewal),
                // The wizard saves the token again: "Use my Azure CLI sign-in" at its token step.
                Err(error) => services.toasts.error(
                    format!("Could not save the renewed Azure CLI sign-in: {error}"),
                    ToastAction::fix_token(connection_id),
                ),
            }
        }
        Err(message) => services.providers.issues().record(
            connection_id,
            AccessProblem {
                status: 401,
                credential: review_core::Credential::Token,
                title: format!("The Azure CLI sign-in could not be renewed. {message}"),
                fix: "Run az login in a terminal, then choose Fix token and Use my Azure CLI sign-in.".to_owned(),
                actions: Vec::new(),
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    use cv_runtime::lists::policy::SHOWN;
    use cv_runtime::lists::{Lease, ListKey};
    use cv_runtime::refresh::WhenInactive;
    use cv_services::Services;
    use cv_testkit::ScratchDir;
    use cv_testkit::clock::ManualClock;
    use cv_testkit::provider::{Script, Scripted, ask_unit};
    use review_core::listing::{Keep, ListAsk, Listed};
    use review_core::{
        Clock, Connection, Provider, ProviderKind, PullRequestScope, StateFilter, WallTime,
    };
    use tokio::sync::watch;

    use super::{CliRenewal, CliTools, RENEW_EVERY, apply};

    const SIGN_IN: &str = "eyJhead.payload.signature";
    /// Starts like a JWT and has its three parts, but `%` is no base64url character.
    const UNREADABLE: &str = "eyJhead.%payload%.signature";
    const RENEWED: &str = "eyJrenewed.payload.signature";
    const START: WallTime = WallTime::from_unix_millis(1_700_000_000_000);
    /// The lists' interval with a token (`Schedule::unseen`), given to the beats as well.
    const INTERVAL: Duration = Duration::from_secs(120);
    /// Past the interval and the lists' jitter of up to 10 % on it (`cv_runtime::lists::policy`).
    const PAST_INTERVAL: Duration = Duration::from_secs(133);

    fn services_with(dir: &ScratchDir, token: &str) -> Services {
        let mut services =
            Services::new(egui::Context::default(), dir.app_paths(), cv_providers::create_provider);
        let connection = Connection {
            id: "ado".into(),
            name: "Contoso".into(),
            kind: ProviderKind::AzureDevOps,
            base_url: azure_services(),
            organizations: vec!["contoso".into()],
            token: Some(token.into()),
            password: None,
        };
        services.connections.upsert(connection).expect("the test profile keeps tokens");
        services
    }

    #[test]
    fn a_renewal_keeps_a_token_saved_while_it_ran() {
        let dir = ScratchDir::new("renewal-replaced");
        // The user switched to a personal access token while the Azure CLI was asked.
        let mut services = services_with(&dir, "personal-access-token");
        apply(&mut services, "ado", Ok("eyJnew.payload.signature".into()));
        let token = services.connection("ado").and_then(Connection::token);
        assert_eq!(token, Some("personal-access-token"), "the saved token stays");
        apply(&mut services, "ado", Err("az: not signed in".into()));
        assert!(
            services.providers.issues().get("ado").is_none(),
            "no problem about a sign-in it no longer uses"
        );
    }

    #[test]
    fn a_renewal_replaces_the_azure_cli_sign_in() {
        let dir = ScratchDir::new("renewal-renewed");
        let mut services = services_with(&dir, SIGN_IN);
        apply(&mut services, "ado", Ok("eyJnew.payload.signature".into()));
        let token = services.connection("ado").and_then(Connection::token);
        assert_eq!(token, Some("eyJnew.payload.signature"));
        apply(&mut services, "ado", Err("az: not signed in".into()));
        let problem = services.providers.issues().get("ado").expect("a failed renewal says so");
        assert_eq!(problem.status, 401, "the banner offers Fix token");
        assert!(problem.title.contains("az: not signed in"), "{}", problem.title);
    }

    /// A made-up Azure CLI sign-in whose only claim, `exp`, lies `seconds` after `START` (before
    /// it when negative); header and signature are dummies.
    fn sign_in_expiring(seconds: i64) -> String {
        let claims = format!(r#"{{"exp":{}}}"#, START.unix_millis() / 1000 + seconds);
        format!("eyJhbGciOiJub25lIn0.{}.signature", base64_url(claims.as_bytes()))
    }

    /// Unpadded base64url, the encoding of a JWT's parts.
    fn base64_url(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut text = String::new();
        for chunk in bytes.chunks(3) {
            let bits = chunk
                .iter()
                .zip([16, 8, 0])
                .fold(0, |bits, (byte, shift)| bits | (usize::from(*byte) << shift));
            for shift in [18, 12, 6, 0].into_iter().take(chunk.len() + 1) {
                text.push(char::from(ALPHABET[(bits >> shift) & 63]));
            }
        }
        text
    }

    /// Lists nothing, at once: every unit loads and answers no rows.
    struct NoRows;

    impl Script for NoRows {}

    /// The answer the scripted Azure CLI gives; dropped, the CLI run ends without one (its task
    /// panics, as a lost task does).
    type CliAnswer = watch::Sender<Option<Result<String, String>>>;

    /// An Azure CLI connection `ado` that stores `sign_in` and a GitHub connection `gh` on scripted
    /// providers and a manual clock, each with one shown list and one scheduled beat, and the
    /// renewal asking a scripted Azure CLI that answers only when the test says so: every ask at
    /// once through `cli`, or one ask alone through its own answer in `alone`.
    struct Rig {
        services: Services,
        renewal: CliRenewal,
        cli: Option<CliAnswer>,
        /// Each ask's own answer, in the order of the asks.
        alone: Arc<Mutex<Vec<CliAnswer>>>,
        /// How often the scripted Azure CLI was asked.
        asks: Arc<AtomicUsize>,
        clock: ManualClock,
        ctx: egui::Context,
        /// The window has the focus in the frames that follow.
        focused: bool,
        keys: Vec<(&'static str, ListKey)>,
    }

    /// Azure DevOps Services, where the Azure CLI signs in.
    fn azure_services() -> String {
        ProviderKind::AzureDevOps.default_base_url().expect("a cloud platform").to_owned()
    }

    impl Rig {
        fn new(dir: &ScratchDir, sign_in: &str) -> Self {
            Self::with_azure(dir, &[sign_in])
        }

        /// One Azure CLI connection per sign-in, `ado` the first; only `ado` has a list.
        fn with_azure(dir: &ScratchDir, sign_ins: &[&str]) -> Self {
            let ctx = egui::Context::default();
            let factory = |_: Connection, _| -> Arc<dyn Provider> { Arc::new(Scripted(NoRows)) };
            let mut services = Services::new(ctx.clone(), dir.app_paths(), factory);
            let azure = sign_ins.iter().enumerate().map(|(index, sign_in)| {
                let (id, organization) = match index {
                    0 => ("ado".to_owned(), "contoso".to_owned()),
                    _ => (format!("ado{}", index + 1), format!("fabrikam{}", index + 1)),
                };
                Connection {
                    id,
                    name: "Contoso".into(),
                    kind: ProviderKind::AzureDevOps,
                    base_url: azure_services(),
                    organizations: vec![organization],
                    token: Some((*sign_in).into()),
                    password: None,
                }
            });
            let github = Connection {
                id: "gh".into(),
                name: "Work".into(),
                kind: ProviderKind::GitHub,
                // Nothing listens on the discard port: the scripted provider answers.
                base_url: "http://127.0.0.1:9".into(),
                organizations: Vec::new(),
                token: Some("personal-access-token".into()),
                password: None,
            };
            for connection in azure.chain([github]) {
                services.connections.upsert(connection).expect("the test profile keeps tokens");
            }
            let clock = ManualClock::new(START);
            services.set_clock(Arc::new(clock.clone()));
            let (answer, asked) = watch::channel(None);
            let alone = Arc::new(Mutex::new(Vec::new()));
            let answers = Arc::clone(&alone);
            let asks = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&asks);
            let renewal = CliRenewal::asking(Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                let (own, mut mine) = watch::channel(None);
                answers.lock().unwrap_or_else(PoisonError::into_inner).push(own);
                let mut asked = asked.clone();
                Box::pin(async move {
                    let answer = tokio::select! {
                        all = asked.wait_for(Option::is_some) => all.map(|answer| answer.clone()),
                        own = mine.wait_for(Option::is_some) => own.map(|answer| answer.clone()),
                    };
                    answer.ok().flatten().expect("the scripted Azure CLI answered or was dropped")
                })
            }));
            let mut rig = Self {
                services,
                renewal,
                cli: Some(answer),
                alone,
                asks,
                clock,
                ctx,
                focused: true,
                keys: Vec::new(),
            };
            // The saved units are read (none in a fresh folder), so the next frame decides.
            rig.idle();
            rig.services.end_frame(&rig.ctx);
            for id in ["ado", "gh"] {
                let connection = rig.services.lists.stamp(id).expect("a stored connection");
                let (scope, state) = (PullRequestScope::Visible, StateFilter::Open);
                let key = ListKey { connection, scope, state, repository: None };
                let ask = ListAsk {
                    scope,
                    state,
                    repository: None,
                    repositories: Vec::new(),
                    reviewed_by: None,
                };
                let listed =
                    Listed { units: vec![ask_unit(&ask)], keep: Keep::All, awaits: Vec::new() };
                rig.services.lists.set_recipe(&key, listed);
                rig.keys.push((id, key));
            }
            rig
        }

        /// One frame at the clock's time: the leases set again (a lease set may live for one
        /// frame), the renewal, both connections' beats, then the lists' tick. Returns the
        /// connections whose beat fired.
        fn frame(&mut self) -> Vec<&'static str> {
            for (id, key) in &self.keys {
                let lease = Lease { key: key.clone(), class: SHOWN, repositories: Vec::new() };
                self.services.lists.set_leases(&format!("page {id}"), vec![lease]);
            }
            let elapsed = self.clock.wall().since(START).as_secs_f64();
            let mut input = egui::RawInput { time: Some(elapsed), ..Default::default() };
            input.viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(self.focused);
            let tools = CliTools { github: false, azure: true };
            let mut fired = Vec::new();
            let Self { services, renewal, keys, ctx, .. } = self;
            ctx.run_ui(input, |ui| {
                renewal.update(ui.ctx(), services, tools);
                for (id, _) in keys.iter() {
                    let beat = format!("list|{id}");
                    if services.refresh.due(ui.ctx(), id, &beat, INTERVAL, WhenInactive::Pause) {
                        fired.push(*id);
                    }
                }
            })
            .drop_without_applying_deltas();
            services.end_frame(ctx);
            fired
        }

        /// A pass of a window that is not visible: eframe runs `App::logic` alone, egui's input
        /// time stands, and the renewal runs there before the lists tick (`App::logic`).
        fn hidden_frame(&mut self) {
            let mut input = egui::RawInput::default();
            let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            viewport.minimized = Some(true);
            viewport.focused = Some(false);
            let tools = CliTools { github: false, azure: true };
            let Self { services, renewal, ctx, .. } = self;
            let _output = ctx.run_logic(&input, |ctx| renewal.update(ctx, services, tools));
            services.end_frame(ctx);
        }

        /// Waits until the list loads landed, then ends a frame.
        fn settle(&mut self) {
            cv_testkit::poll_until("the list loads to land", || self.services.lists.quiet());
            self.frame();
        }

        fn idle(&self) {
            cv_testkit::poll_until("the background to settle", || {
                self.services.background.running() == 0
            });
        }

        /// When the list of connection `id` last answered.
        fn answered(&self, id: &str) -> Option<WallTime> {
            let (_, key) = self.keys.iter().find(|(listed, _)| *listed == id)?;
            self.services.lists.view(key).and_then(|view| view.age)
        }

        fn token(&self) -> Option<&str> {
            self.services.connection("ado").and_then(Connection::token)
        }

        /// Answers the `ask`th ask of the scripted Azure CLI alone, waits until its run ended and
        /// collects it in a hidden pass, while the renewals not answered yet keep running.
        fn answer_alone(&mut self, ask: usize, answer: Result<String, String>) {
            let alone = self.alone.lock().unwrap_or_else(PoisonError::into_inner);
            alone[ask].send_replace(Some(answer));
            drop(alone);
            let left = self.renewal.running.len() - 1;
            cv_testkit::poll_until("the answered renewal to end", || {
                self.services.background.running() == left
            });
            self.hidden_frame();
            assert_eq!(self.renewal.running.len(), left, "collected in a pass of its own");
        }
    }

    /// Regression (finding startup-unfocused-and-cli-hold): a renewal held every connection's
    /// beats. While the Azure CLI renews `ado`, only `ado` waits: `gh`'s list loads and its beat
    /// fires at its interval; once the renewal landed, `ado`'s beat fires and its list loads.
    #[test]
    fn a_cli_renewal_holds_only_its_connection() {
        let dir = ScratchDir::new("renewal-holds-its-connection");
        let mut rig = Rig::new(&dir, &sign_in_expiring(-60));

        rig.frame();
        rig.settle();
        assert_eq!(
            (rig.answered("ado"), rig.answered("gh")),
            (None, Some(START)),
            "the renewal on the first frame holds the first load of its connection only"
        );

        rig.clock.advance(PAST_INTERVAL);
        let later = rig.clock.wall();
        assert_eq!(rig.frame(), ["gh"], "only the other connection's beat");
        rig.settle();
        assert_eq!((rig.answered("ado"), rig.answered("gh")), (None, Some(later)));

        rig.cli.as_ref().expect("the CLI runs").send_replace(Some(Ok(RENEWED.into())));
        rig.idle();
        assert_eq!(rig.frame(), ["ado"], "the held beat fires on the frame the renewal landed");
        assert_eq!(rig.token(), Some(RENEWED), "the renewed sign-in is saved");
        rig.settle();
        assert_eq!(rig.answered("ado"), Some(later), "the held list loads after the renewal");
    }

    /// A renewal whose task was lost (it panicked) releases its connection as one that landed
    /// does; the saved sign-in stays. Regression (review of prl-schedule-followups, blocking 1):
    /// the floor counted only from renewals started by a lapse, so the timer's renewal of a lapsed
    /// sign-in that was lost started again in the next pass. It waits the floor from the timer's
    /// start too, doubled by the loss.
    #[test]
    fn a_renewal_that_is_lost_releases_its_connection() {
        let dir = ScratchDir::new("renewal-lost");
        let expired = sign_in_expiring(-60);
        let mut rig = Rig::new(&dir, &expired);
        rig.frame();
        rig.settle();
        assert_eq!(rig.answered("ado"), None, "held while the renewal runs");

        rig.cli = None;
        rig.idle();
        rig.frame();
        assert!(!rig.services.lists.is_held("ado"), "released on the frame the loss is seen");
        assert_eq!(rig.asks.load(Ordering::SeqCst), 1, "not started again in the next pass");
        rig.settle();
        assert_eq!(rig.answered("ado"), Some(START), "its list loads once released");
        assert_eq!(rig.token(), Some(expired.as_str()));

        rig.clock.advance(Duration::from_mins(1));
        rig.frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 1, "the loss doubled the floor");
        rig.clock.advance(Duration::from_mins(1));
        rig.frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 2, "the lapsed sign-in renews after it");
    }

    /// The renewal's own timer is never held or paused: with the window unfocused, where every
    /// paused beat waits, the next renewal starts once its interval passed.
    #[test]
    fn the_renewal_keeps_its_timer_while_the_window_is_inactive() {
        let dir = ScratchDir::new("renewal-keeps-its-timer");
        let mut rig = Rig::new(&dir, &sign_in_expiring(-60));
        rig.frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 1, "the first frame renews");
        rig.cli.as_ref().expect("the CLI runs").send_replace(Some(Ok(RENEWED.into())));
        rig.idle();
        rig.frame();
        assert_eq!(rig.token(), Some(RENEWED), "the first renewal landed");

        rig.focused = false;
        rig.clock.advance(RENEW_EVERY / 2);
        assert_eq!(rig.frame(), Vec::<&str>::new(), "the paused beats wait while unfocused");
        assert_eq!(rig.asks.load(Ordering::SeqCst), 1, "not due before its interval");
        rig.clock.advance(RENEW_EVERY / 2 + Duration::from_secs(1));
        assert_eq!(rig.frame(), Vec::<&str>::new(), "the paused beats still wait");
        assert_eq!(rig.asks.load(Ordering::SeqCst), 2, "the renewal starts while unfocused");
    }

    /// A stored sign-in that outlasts the renewal is used while the Azure CLI is asked: the
    /// connection's list loads on the first frame and again at its interval, and its beat fires;
    /// the new sign-in is saved when it lands.
    #[test]
    fn a_renewal_with_a_valid_token_holds_nothing() {
        let dir = ScratchDir::new("renewal-valid-token");
        let valid = sign_in_expiring(30 * 60);
        let expiry = START.plus(Duration::from_mins(30));
        assert_eq!(provider_azure::setup::token_expiry(&valid), Some(expiry), "a readable expiry");
        let mut rig = Rig::new(&dir, &valid);

        rig.frame();
        rig.settle();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 1, "the first frame renews");
        assert_eq!((rig.answered("ado"), rig.answered("gh")), (Some(START), Some(START)));

        rig.clock.advance(PAST_INTERVAL);
        let later = rig.clock.wall();
        assert_eq!(rig.frame(), ["ado", "gh"], "both beats fire while the Azure CLI is asked");
        rig.settle();
        // Loads due by age start staggered (`Reason::Staggered`, 200 ms, ours): one connection's
        // list now, the other's a stagger later, in the order their jitter makes them due.
        rig.clock.advance(Duration::from_millis(200));
        rig.frame();
        rig.settle();
        let reloaded = rig.answered("ado").is_some_and(|answered| answered >= later);
        assert!(reloaded, "reloaded at its interval: {:?}", rig.answered("ado"));
        assert_eq!(rig.token(), Some(valid.as_str()), "the stored sign-in until the answer");

        rig.cli.as_ref().expect("the CLI runs").send_replace(Some(Ok(RENEWED.into())));
        rig.idle();
        rig.frame();
        assert_eq!(rig.token(), Some(RENEWED), "the renewed sign-in is saved");
    }

    /// Inside the margin (`TRUST_MARGIN`, two minutes) the stored sign-in may lapse before the
    /// renewal lands: the connection waits as with an expired one and goes on once it landed.
    #[test]
    fn a_renewal_with_a_token_about_to_expire_holds_its_connection() {
        let dir = ScratchDir::new("renewal-token-about-to-expire");
        let mut rig = Rig::new(&dir, &sign_in_expiring(60));
        assert_held_until_the_renewal_lands(&mut rig);
    }

    /// A sign-in whose expiry cannot be read is not trusted to outlast the renewal.
    #[test]
    fn a_token_without_a_readable_expiry_is_held() {
        let dir = ScratchDir::new("renewal-unreadable-token");
        let mut rig = Rig::new(&dir, UNREADABLE);
        assert_held_until_the_renewal_lands(&mut rig);
    }

    /// `ado` loads nothing while the renewal runs, and loads on the frame after it landed.
    fn assert_held_until_the_renewal_lands(rig: &mut Rig) {
        rig.frame();
        rig.settle();
        assert_eq!((rig.answered("ado"), rig.answered("gh")), (None, Some(START)), "held");
        rig.cli.as_ref().expect("the CLI runs").send_replace(Some(Ok(RENEWED.into())));
        rig.idle();
        rig.frame();
        rig.settle();
        assert_eq!(rig.token(), Some(RENEWED), "the renewed sign-in is saved");
        assert_eq!(rig.answered("ado"), Some(START), "released when the renewal landed");
    }

    /// A renewal that took no hold releases none when it is lost: a hold on its connection that
    /// it did not take (here the test's own) stays, and the stored sign-in stays.
    #[test]
    fn a_lost_renewal_that_held_nothing_releases_nothing() {
        let dir = ScratchDir::new("renewal-lost-without-hold");
        let valid = sign_in_expiring(30 * 60);
        let mut rig = Rig::new(&dir, &valid);
        rig.frame();
        rig.settle();
        assert_eq!(rig.answered("ado"), Some(START), "not held");

        rig.services.refresh.hold("ado");
        rig.services.lists.hold("ado");
        rig.cli = None;
        rig.idle();
        rig.clock.advance(PAST_INTERVAL);
        assert_eq!(rig.frame(), ["gh"], "the other hold still stops the beat");
        assert!(rig.renewal.running.is_empty(), "the loss was collected");
        rig.settle();
        assert_eq!(rig.answered("ado"), Some(START), "the other hold still stops the loads");
        assert_eq!(rig.token(), Some(valid.as_str()));
    }

    /// Regression (review of prl-schedule, finding 14): the renewal ran only in drawn frames and
    /// timed itself on egui's input time, which stands while the window is not visible, so a
    /// minimized window's Azure CLI sign-in lapsed and its lists' loads went out with it and were
    /// refused. The renewal times itself on the services' clock and runs in the hidden pass too.
    #[test]
    fn the_renewal_runs_while_the_window_is_hidden() {
        let dir = ScratchDir::new("renewal-while-hidden");
        let mut rig = Rig::new(&dir, &sign_in_expiring(-60));
        rig.frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 1, "the first frame renews");
        rig.cli.as_ref().expect("the CLI runs").send_replace(Some(Ok(RENEWED.into())));
        rig.idle();
        rig.hidden_frame();
        assert_eq!(rig.token(), Some(RENEWED), "the renewal landed in a hidden pass");

        rig.clock.advance(RENEW_EVERY / 2);
        rig.hidden_frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 1, "not due before its interval");
        rig.clock.advance(RENEW_EVERY / 2 + Duration::from_secs(1));
        rig.hidden_frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 2, "renewed while the window is hidden");
    }

    /// Regression (review of prl-schedule's fix rounds, finding 7): the renewal was due only by its
    /// timer on the monotonic clock, which stands while Linux or macOS sleep, so a sign-in that
    /// lapsed in the sleep (or one the Azure CLI gave with less than the timer left) was used until
    /// the timer ran out, and the lists' loads were refused. A renewable sign-in that no longer
    /// outlasts the margin by the wall clock is renewed at once and its connection held; a renewal
    /// that fails is not started again before the floor, which each failure doubles. A hidden
    /// window asks for the pass at the sign-in's expiry less the margin, and for the pass at the
    /// floor after a failure (review of prl-schedule-followups: no test held that wake).
    #[test]
    fn a_sign_in_that_lapses_before_the_timer_renews_and_holds() {
        let dir = ScratchDir::new("renewal-lapsed-sign-in");
        let mut rig = Rig::new(&dir, &sign_in_expiring(30 * 60));
        rig.frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 1, "the first frame renews");
        let short = sign_in_expiring(10 * 60);
        let cli = rig.cli.take().expect("the CLI runs");
        cli.send_replace(Some(Ok(short.clone())));
        rig.idle();
        rig.frame();
        rig.settle();
        assert_eq!(rig.token(), Some(short.as_str()), "a sign-in with ten minutes left is saved");
        assert_eq!(rig.answered("ado"), Some(START), "not held: it outlasted the margin");
        cli.send_replace(None);
        let delays = observe_repaints(&rig.ctx);
        rig.hidden_frame();
        let asked = take(&delays);
        let lapse = Duration::from_mins(8);
        assert!(asked.contains(&lapse), "the pass at its expiry less the margin: {asked:?}");

        // A minute on, the machine sleeps 20 min: the wall clock passes the sign-in's expiry, the
        // monotonic one stands.
        rig.clock.advance(Duration::from_mins(1));
        rig.clock.jump_wall(20 * 60 * 1000);
        rig.hidden_frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 2, "the lapsed sign-in renews at once");
        assert!(rig.services.lists.is_held("ado"), "its lists wait for the renewal");
        rig.frame();
        rig.settle();
        assert_eq!(rig.answered("ado"), Some(START), "held while the renewal runs");
        assert_eq!(rig.answered("gh"), Some(rig.clock.wall()), "the other connection loads");

        cli.send_replace(Some(Err("az: the refresh token expired".into())));
        rig.idle();
        take(&delays);
        rig.hidden_frame();
        assert!(!rig.services.lists.is_held("ado"), "released once the renewal ended");
        let floor = Duration::from_mins(2);
        let asked = take(&delays);
        assert!(asked.contains(&floor), "the pass at the doubled floor: {asked:?}");
        rig.clock.advance(Duration::from_mins(1));
        rig.hidden_frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 2, "a failed renewal waits the floor");
        rig.clock.advance(Duration::from_mins(1));
        rig.hidden_frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 3, "then the lapsed sign-in renews again");

        // The Azure CLI still fails: the floor doubles again, to four minutes.
        rig.idle();
        rig.hidden_frame();
        rig.clock.advance(Duration::from_mins(2));
        rig.hidden_frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 3, "two failures wait four minutes");

        // Signed in again: the next renewal brings a sign-in with eight minutes left when it lands.
        // Regression (review of prl-schedule-followups' fix round, entry 2): no test failed when a
        // sign-in kept the doubled floor.
        let now = i64::try_from(rig.clock.wall().since(START).as_secs()).expect("minutes");
        let signed_in = sign_in_expiring(now + 10 * 60);
        cli.send_replace(Some(Ok(signed_in.clone())));
        rig.clock.advance(Duration::from_mins(2));
        rig.hidden_frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 4, "then it renews again");
        rig.idle();
        rig.hidden_frame();
        assert_eq!(rig.token(), Some(signed_in.as_str()), "the new sign-in is saved");
        // The machine sleeps nine minutes (the wall clock passes the new sign-in's expiry less the
        // margin), and a minute passes on the monotonic clock: a minute after the last start.
        rig.clock.jump_wall(9 * 60 * 1000);
        rig.clock.advance(Duration::from_mins(1));
        rig.hidden_frame();
        assert_eq!(rig.asks.load(Ordering::SeqCst), 5, "a sign-in set the floor back");
    }

    /// Regression (review of prl-schedule-followups' fix round, entry 1): any answer of the Azure
    /// CLI set the floor back, also the stored sign-in that is about to lapse (a wall clock that
    /// runs ahead of the host's), so the Azure CLI started every minute and held the connection
    /// each time. Such an answer brings no sign-in: the next renewal waits 2, then 4 minutes.
    #[test]
    fn a_renewal_that_answers_the_lapsing_sign_in_backs_off() {
        let lapsing = sign_in_expiring(60);
        assert_answers_back_off("renewal-answers-the-lapsing-sign-in", &lapsing, &lapsing);
    }

    /// A new sign-in that lapses as soon is saved and brings no sign-in either.
    #[test]
    fn a_renewal_that_answers_a_sign_in_as_short_backs_off() {
        let lapsing = sign_in_expiring(60);
        let as_short = sign_in_expiring(90);
        assert_answers_back_off("renewal-answers-a-short-sign-in", &lapsing, &as_short);
    }

    /// A stored sign-in inside the margin renews on the first pass; the scripted Azure CLI answers
    /// `answer` at once to every ask, which leaves a sign-in inside the margin: after the first
    /// answer the renewals start 2, then 4 minutes apart, not every minute.
    fn assert_answers_back_off(name: &str, stored: &str, answer: &str) {
        let dir = ScratchDir::new(name);
        let mut rig = Rig::new(&dir, stored);
        let asks = |rig: &Rig| rig.asks.load(Ordering::SeqCst);
        rig.hidden_frame();
        assert_eq!(asks(&rig), 1, "the lapsing sign-in renews at once");
        rig.cli.as_ref().expect("the CLI runs").send_replace(Some(Ok(answer.to_owned())));
        rig.idle();
        rig.hidden_frame();
        assert_eq!(rig.token(), Some(answer), "the answer is stored");
        for (floor, count) in [(2, 2), (4, 3)] {
            rig.clock.advance(Duration::from_mins(floor - 1));
            rig.hidden_frame();
            assert_eq!(asks(&rig), count - 1, "an answer inside the margin doubles the floor");
            rig.clock.advance(Duration::from_mins(1));
            rig.hidden_frame();
            assert_eq!(asks(&rig), count, "renewed after {floor} minutes");
            rig.idle();
            rig.hidden_frame();
        }
    }

    /// Regression (final review of prl-schedule-followups, entry 3): the floor was decided in every
    /// pass that collected an ended renewal, so two Azure CLI connections whose renewals failed and
    /// were collected in two passes doubled it twice, to four minutes. A round doubles it once.
    #[test]
    fn renewals_of_two_connections_ending_apart_double_the_floor_once() {
        let dir = ScratchDir::new("renewal-two-fail-apart");
        let lapsing = sign_in_expiring(60);
        let mut rig = Rig::with_azure(&dir, &[&lapsing, &lapsing]);
        let asks = |rig: &Rig| rig.asks.load(Ordering::SeqCst);
        rig.hidden_frame();
        assert_eq!(asks(&rig), 2, "both lapsing sign-ins renew at once");
        rig.answer_alone(0, Err("az: the refresh token expired".into()));
        rig.answer_alone(1, Err("az: the refresh token expired".into()));

        rig.clock.advance(Duration::from_mins(1));
        rig.hidden_frame();
        assert_eq!(asks(&rig), 2, "the failed round doubled the floor to two minutes");
        rig.clock.advance(Duration::from_mins(1));
        rig.hidden_frame();
        assert_eq!(asks(&rig), 4, "renewed after two minutes, not four");
    }

    /// The same review: a round in which one connection got a sign-in and the other did not was
    /// decided by the answer collected last. Any sign-in of the round sets the floor back, in
    /// either order: one sign-in proves the Azure CLI works.
    #[test]
    fn one_sign_in_of_a_round_sets_the_floor_back_in_either_order() {
        for signed_in_first in [true, false] {
            let dir = ScratchDir::new(&format!("renewal-sign-in-first-{signed_in_first}"));
            let lapsing = sign_in_expiring(60);
            let mut rig = Rig::with_azure(&dir, &[&lapsing, &lapsing]);
            rig.hidden_frame();
            let failed = Err("az: the refresh token expired".to_owned());
            let signed_in = Ok(sign_in_expiring(30 * 60));
            let (first, last) =
                if signed_in_first { (signed_in, failed) } else { (failed, signed_in) };
            rig.answer_alone(0, first);
            rig.answer_alone(1, last);

            rig.clock.advance(Duration::from_mins(1));
            rig.hidden_frame();
            let asks = rig.asks.load(Ordering::SeqCst);
            assert_eq!(asks, 4, "renewed after one minute, signed in first: {signed_in_first}");
        }
    }

    /// Records the delay of every repaint `ctx` is asked for.
    fn observe_repaints(ctx: &egui::Context) -> Arc<Mutex<Vec<Duration>>> {
        let delays = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&delays);
        ctx.set_repaint_observer(move |info| {
            seen.lock().unwrap_or_else(PoisonError::into_inner).push(info.delay);
            cv_testkit::signal::notify();
        });
        delays
    }

    /// The delays recorded since the last take.
    fn take(delays: &Mutex<Vec<Duration>>) -> Vec<Duration> {
        std::mem::take(&mut *delays.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Regression (review of prl-schedule's fix rounds, finding 9): no test failed when the renewal
    /// stopped asking egui for its next pass, the only wake a hidden window gets for it. A hidden
    /// pass asks for the pass at the renewal's due time.
    #[test]
    fn the_hidden_renewal_pass_asks_for_its_next_pass() {
        let dir = ScratchDir::new("renewal-asks-its-pass");
        let mut rig = Rig::new(&dir, &sign_in_expiring(-60));
        rig.frame();
        rig.cli.as_ref().expect("the CLI runs").send_replace(Some(Ok(RENEWED.into())));
        rig.idle();
        rig.hidden_frame();
        let delays = observe_repaints(&rig.ctx);
        rig.clock.advance(RENEW_EVERY / 4);
        rig.hidden_frame();
        let asked = take(&delays);
        assert!(asked.contains(&(RENEW_EVERY * 3 / 4)), "the pass of the due time: {asked:?}");
    }
}
