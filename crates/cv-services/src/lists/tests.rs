//! The lists service on scripted providers and a manual clock, through `Services` as the app
//! builds it: the tick in `end_frame`, the providers' units, writes, details, holds, the disk at
//! exit and at start, and the journal.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cv_runtime::lists::policy::{KEPT, SHOWN};
use cv_runtime::lists::{
    ConnectionStamp, DetailBy, Fetcher, Lease, ListKey, ListState, Want, WrittenPart,
};
use cv_runtime::route::PullRequestKey;
use cv_testkit::ScratchDir;
use cv_testkit::clock::ManualClock;
use cv_testkit::provider::{Hold, Script, Scripted, UnitAnswers, unit};
use cv_testkit::samples;
use review_core::listing::{Keep, ListUnit, Listed, UnitRequest, UnitRows};
use review_core::{
    Clock, Connection, Provider, ProviderError, ProviderKind, PullRequestScope, PullRequestState,
    PullRequestSummary, StateFilter, WallTime,
};

use super::SavedBy;
use super::fetch::{Host, Hosts};
use super::journal::JournalFile;
use crate::Services;
use crate::writes::SETTLE_WINDOW;

#[path = "status_tests.rs"]
mod status;

const START: WallTime = WallTime::from_unix_millis(1_700_000_000_000);
const TOKEN: &str = "tok-secret-123";

/// A scripted host: answers per unit, every unit it was asked noted.
#[derive(Clone, Default)]
struct Units {
    answers: Arc<Mutex<UnitAnswers>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Units {
    fn new(answers: UnitAnswers) -> Self {
        Self { answers: Arc::new(Mutex::new(answers)), asked: Arc::default() }
    }

    /// From now on the host answers `answers`.
    fn answer_with(&self, answers: UnitAnswers) {
        *self.answers.lock().unwrap_or_else(PoisonError::into_inner) = answers;
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

#[async_trait::async_trait]
impl Script for Units {
    async fn load_unit(&self, request: &UnitRequest) -> review_core::Result<UnitRows> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner).push(request.unit.id.to_string());
        let answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner).clone();
        answers.answer(request).await
    }
}

/// `Services` on `dir` with one connection per script, on a manual clock at [`START`].
struct Rig {
    services: Services,
    clock: ManualClock,
    ctx: egui::Context,
    /// The lease sets [`Self::show`] set, renewed each frame as a shown page renews its own.
    leases: HashMap<String, Vec<Lease>>,
}

impl Rig {
    /// A started app: the saved units are read and in (none on a fresh folder), so the next frame
    /// decides.
    fn new(dir: &ScratchDir, hosts: &[(&str, &Units)]) -> Self {
        let mut rig = Self::at(dir, hosts, START);
        rig.idle();
        rig.frame();
        rig
    }

    /// An app just built at `now`: its saved units may still be on their way.
    fn at(dir: &ScratchDir, hosts: &[(&str, &Units)], now: WallTime) -> Self {
        let ctx = egui::Context::default();
        let mut services = services(dir, hosts, &ctx);
        for (id, _) in hosts {
            services.connections.upsert(connection(id)).expect("the test profile keeps tokens");
        }
        let clock = ManualClock::new(now);
        services.set_clock(Arc::new(clock.clone()));
        Self { services, clock, ctx, leases: HashMap::new() }
    }

    /// The open list of every pull request of connection `id`.
    fn key(&self, id: &str) -> ListKey {
        let connection = self.services.lists.stamp(id).expect("a stored connection");
        ListKey {
            connection,
            scope: PullRequestScope::Visible,
            state: StateFilter::Open,
            repository: None,
        }
    }

    /// Plans `units` for `key` and leases it as a shown card, in this frame and every later one.
    fn show(&mut self, key: &ListKey, units: Vec<ListUnit>) {
        let lists = &mut self.services.lists;
        lists.set_recipe(key, Listed { units, keep: Keep::All, awaits: Vec::new() });
        let lease = Lease { key: key.clone(), class: SHOWN, repositories: Vec::new() };
        let holder = format!("page {}", key.connection.id);
        lists.set_leases(&holder, vec![lease.clone()]);
        self.leases.insert(holder, vec![lease]);
    }

    /// One frame: the shown lists renew their leases, then the frame ends.
    fn frame(&mut self) {
        for (holder, leases) in &self.leases {
            self.services.lists.set_leases(holder, leases.clone());
        }
        self.services.end_frame(&self.ctx);
    }

    /// Waits until no list load flies and the background is idle, then ends a frame: the loads
    /// that ended are journalled, the saved units adopted.
    fn settle(&mut self) {
        cv_testkit::poll_until("the loads to land", || self.services.lists.quiet());
        self.idle();
        self.frame();
        self.idle();
    }

    /// One egui pass with `events`, as a drawn frame takes the owner's input; its frame does not end
    /// here ([`Self::frame`]).
    fn pass(&self, events: Vec<egui::Event>) {
        let input = egui::RawInput { events, ..Default::default() };
        self.ctx.run_ui(input, |_| {}).drop_without_applying_deltas();
    }

    fn idle(&self) {
        cv_testkit::poll_until("the background to settle", || {
            self.services.background.running() == 0
        });
    }

    fn journal(&self) -> Vec<String> {
        self.services.lists.journal().map(str::to_owned).collect()
    }

    /// The journal file's lines once the writer thread wrote every line written before.
    fn journal_file(&self, dir: &ScratchDir) -> Vec<String> {
        let journal = &self.services.lists.journal;
        assert!(journal.flush_within(Duration::from_secs(30)), "the journal's writer is stuck");
        journal_file(dir)
    }
}

/// `Services` on `dir` as the app builds them, each stored connection answered by its script.
fn services(dir: &ScratchDir, hosts: &[(&str, &Units)], ctx: &egui::Context) -> Services {
    let providers: HashMap<String, Arc<dyn Provider>> = hosts
        .iter()
        .map(|(id, units)| {
            let provider: Arc<dyn Provider> = Arc::new(Scripted((*units).clone()));
            ((*id).to_owned(), provider)
        })
        .collect();
    let factory = move |connection: Connection, _| providers[&connection.id].clone();
    Services::new(ctx.clone(), dir.app_paths(), factory)
}

fn connection(id: &str) -> Connection {
    Connection {
        id: id.to_owned(),
        name: format!("Host {id}"),
        kind: ProviderKind::GitHub,
        // Nothing listens on the discard port: the scripted providers answer.
        base_url: "http://127.0.0.1:9".to_owned(),
        organizations: Vec::new(),
        token: Some(TOKEN.to_owned()),
        password: None,
    }
}

fn row(number: u64) -> PullRequestSummary {
    samples::summary("acme/app", number)
}

fn pr(connection: &str, number: u64) -> PullRequestKey {
    PullRequestKey { connection_id: connection.into(), repository_key: "acme/app".into(), number }
}

fn not_found() -> ProviderError {
    ProviderError::Status { status: 404, path: "/x".into(), body: String::new() }
}

fn journal_file(dir: &ScratchDir) -> Vec<String> {
    let text = std::fs::read_to_string(dir.app_paths().list_journal_file()).unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}

/// Nothing leased: the tick starts no task and asks no host, however often it runs.
#[test]
fn a_tick_without_leases_sends_nothing() {
    let dir = ScratchDir::new("lists-no-lease");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    let listed = Listed { units: vec![unit("mine:open")], keep: Keep::All, awaits: Vec::new() };
    rig.services.lists.set_recipe(&key, listed);
    rig.idle();

    for _ in 0..3 {
        rig.frame();
        assert_eq!(rig.services.background.running(), 0, "the tick started a task");
    }
    assert!(rig.services.lists.quiet());
    assert_eq!(units.asked(), Vec::<String>::new());
    assert_eq!(rig.journal(), Vec::<String>::new());
}

/// Every load gives a line, and so does a load held for a reason the owner may ask about; the
/// file holds the same lines as memory.
#[test]
fn every_load_and_every_skipped_load_writes_a_line() {
    let dir = ScratchDir::new("lists-journal-lines");
    let answers =
        UnitAnswers::default().rows("mine:ok", vec![row(1)]).failing("mine:gone", not_found());
    let units = Units::new(answers);
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:ok"), unit("mine:gone")]);

    rig.frame();
    rig.settle();

    let lines = rig.journal();
    let line_of = |unit: &str, outcome: &str| {
        lines
            .iter()
            .filter(|line| line.contains(&format!(" {unit} ")) && line.contains(outcome))
            .count()
    };
    assert_eq!(line_of("mine:ok", "visible loaded rows=1 took_ms="), 1, "{lines:#?}");
    assert_eq!(line_of("mine:gone", "visible failed:not-found took_ms="), 1, "{lines:#?}");
    assert_eq!(line_of("mine:gone", "visible held:not-retried:not-found"), 1, "{lines:#?}");
    assert_eq!(lines.len(), 3, "{lines:#?}");
    assert!(
        lines.iter().all(|line| line.contains(" Host_gh ")),
        "the connection's name: {lines:#?}"
    );
    assert_eq!(rig.journal_file(&dir), lines);
}

/// The file moves aside before a write would carry it past its bound, once: the one before goes.
#[test]
fn the_journal_file_stays_under_its_size() {
    let dir = ScratchDir::new("lists-journal-size");
    let file = JournalFile { path: dir.path().join("logs").join("lists.log"), rotate_at: 1_000 };
    let line = |index: usize| {
        format!("2026-12-02T10:00:00Z Host_gh mine:open visible loaded rows={index}")
    };
    let size = |path: &std::path::Path| std::fs::metadata(path).map_or(0, |meta| meta.len());

    let mut written = 0;
    for index in 0..200 {
        file.append(&[line(index), line(index + 1)]).expect("the lines are written");
        written += 2;
        assert!(
            size(&file.path) <= file.rotate_at,
            "{} bytes after {written} lines",
            size(&file.path)
        );
        assert!(size(&file.previous()) <= file.rotate_at);
    }

    assert_eq!(file.previous().file_name().and_then(|name| name.to_str()), Some("lists.1.log"));
    let kept = std::fs::read_to_string(file.previous()).expect("the previous file");
    let current = std::fs::read_to_string(&file.path).expect("the journal");
    assert!(kept.lines().count() + current.lines().count() < written, "older files went");
    assert_eq!(current.lines().last(), Some(line(200).as_str()), "the newest line is kept");
    let files = std::fs::read_dir(dir.path().join("logs")).expect("the folder").count();
    assert_eq!(files, 2, "one rotation");
}

/// Neither the token nor a URL query reaches a line: not through a failure's text, nor through a
/// label a provider gave.
#[test]
fn a_journal_line_never_carries_a_token_or_a_query() {
    let dir = ScratchDir::new("lists-journal-secrets");
    let leaky = ProviderError::Status {
        status: 500,
        path: format!("/search?q=is:pr&access_token={TOKEN}"),
        body: format!("token {TOKEN} refused"),
    };
    let answers =
        UnitAnswers::default().failing("mine:fails", leaky).rows("mine:rows", vec![row(1)]);
    let units = Units::new(answers);
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let named = Connection {
        name: format!("Work https://me:{TOKEN}@gitlab.example.com/group/app?private_token={TOKEN}"),
        ..connection("gh")
    };
    rig.services.connections.upsert(named).expect("stored");
    let key = rig.key("gh");
    let labelled =
        ListUnit { label: format!("Mine ?per_page=100&token={TOKEN}"), ..unit("mine:rows") };
    rig.show(&key, vec![unit("mine:fails"), labelled]);

    rig.frame();
    rig.settle();

    let (memory, file) = (rig.journal(), rig.journal_file(&dir));
    assert_eq!(memory.len(), 2, "{memory:#?}");
    assert_eq!(file, memory);
    for line in &memory {
        assert!(!line.contains("tok-secret") && !line.contains('?'), "{line}");
        assert!(
            !line.contains("http") && !line.contains("me:") && !line.contains("/group"),
            "{line}"
        );
        assert!(line.contains(" Work_gitlab.example.com "), "the host stays: {line}");
    }
    assert!(memory.iter().any(|line| line.contains(" Mine visible loaded rows=1 ")), "{memory:#?}");
}

/// An answer landed, the app ended and started again: the list shows the saved rows with the
/// answer's own time, not the time of the restart.
#[test]
fn an_answer_landed_before_exit_is_restored_with_its_time() {
    let dir = ScratchDir::new("lists-restore-time");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1), row(2)]));
    let mut first = Rig::new(&dir, &[("gh", &units)]);
    let key = first.key("gh");
    first.show(&key, vec![unit("mine:open")]);
    first.frame();
    first.settle();
    assert_eq!(first.services.lists.view(&key).expect("planned").age, Some(START));
    drop(first);

    let later = START.plus(Duration::from_mins(10));
    let mut second = Rig::at(&dir, &[("gh", &units)], later);
    second.idle();
    second.frame();

    let view = second.services.lists.view(&key).expect("the list came back from disk");
    assert_eq!(view.rows.iter().map(|row| row.number).collect::<Vec<_>>(), [1, 2]);
    assert_eq!((view.age, view.state), (Some(START), ListState::Saved));
    assert_eq!(units.asked(), ["mine:open"], "the restart asked no host");
}

/// Regression (review of prl-service): the engine ticked while the saved units were still being
/// read, so a list shown on the first frames was decided without its saved answer. The ticks wait
/// for the restore. A saved copy then loads once when its lease appears (switch plan S7), as the
/// pages always loaded one, and the list shows the saved rows until that answer lands.
#[test]
fn a_list_shown_before_the_restore_landed_waits_for_its_saved_answer() {
    let dir = ScratchDir::new("lists-restore-race");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1), row(2)]));
    let mut first = Rig::new(&dir, &[("gh", &units)]);
    let key = first.key("gh");
    first.show(&key, vec![unit("mine:open")]);
    first.frame();
    first.settle();
    drop(first);

    let hold = Hold::default();
    let restarted = Units::new(
        UnitAnswers::default().rows("mine:open", vec![row(1), row(2)]).held("mine:open", &hold),
    );
    let mut second = Rig::at(&dir, &[("gh", &restarted)], START.plus(Duration::from_secs(10)));
    second.show(&key, vec![unit("mine:open")]);
    cv_testkit::poll_until("the saved copy to be asked", || {
        second.frame();
        second.services.lists.is_loading(&key)
    });

    let view = second.services.lists.view(&key).expect("planned");
    assert_eq!(view.rows.iter().map(|row| row.number).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(
        (view.age, view.state),
        (Some(START), ListState::Saved),
        "decided after the restore"
    );
    hold.release();
    second.settle();
    assert_eq!(restarted.asked(), ["mine:open"], "the saved copy is checked once");
    let view = second.services.lists.view(&key).expect("planned");
    assert_eq!(
        (view.age, view.state),
        (Some(START.plus(Duration::from_secs(10))), ListState::Checked)
    );
}

/// The disk tier's writer is busy past the exit's wait: the exit goes on and says so.
#[test]
fn a_skipped_flush_is_journalled() {
    let dir = ScratchDir::new("lists-skipped-flush");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    // The exit waits a few milliseconds here instead of `EXIT_FLUSH`: the writer stays blocked.
    rig.services.lists.exit_flush = Duration::from_millis(5);
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    rig.services.cold.write("test-blocker", 1, "busy".to_owned(), move || {
        let _released = blocked.recv();
        None
    });
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();

    drop(rig);
    release.send(()).expect("the writer waits");

    // The exit gives the journal's thread `EXIT_WAIT` and goes on: the thread writes what it was
    // handed before it ends, so the line may reach the file after the drop returned.
    cv_testkit::poll_until("the skipped flush's line in the journal file", || {
        journal_file(&dir).iter().any(|line| line.contains("flush skipped at exit"))
    });
    let lines = journal_file(&dir);
    let skipped: Vec<&String> =
        lines.iter().filter(|line| line.contains("flush skipped at exit")).collect();
    assert_eq!(skipped.len(), 1, "{lines:#?}");
    assert!(skipped[0].ends_with("flush skipped at exit: 1 units unwritten"), "{lines:#?}");
}

/// The constructor reads no saved unit; a background task does, and the rows appear at the frame
/// after it settled.
#[test]
fn saved_units_are_restored_off_the_ui_thread() {
    let dir = ScratchDir::new("lists-restore-background");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let mut first = Rig::new(&dir, &[("gh", &units)]);
    let key = first.key("gh");
    first.show(&key, vec![unit("mine:open")]);
    first.frame();
    first.settle();
    drop(first);

    let mut second = Rig::at(&dir, &[("gh", &units)], START);
    assert!(second.services.lists.view(&key).is_none(), "the constructor restored nothing");
    second.idle();
    assert!(second.services.lists.view(&key).is_none(), "nothing lands outside a frame");
    second.frame();
    let view = second.services.lists.view(&key).expect("restored at the frame");
    assert_eq!((view.rows.len(), view.state), (1, ListState::Saved));
}

/// An own write shows at once on its row, in every list, and falls back to the host's word once
/// an answer asked after the settle window landed: the window's end asks the unit again.
#[test]
fn a_write_shows_at_once_and_ends_with_an_answer_after_the_settle_window() {
    let dir = ScratchDir::new("lists-write-overlay");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();
    let title = |rig: &Rig| rig.services.lists.row(&pr("gh", 1)).expect("listed").title.clone();
    let shown = |rig: &Rig| rig.services.lists.view(&key).expect("planned").rows[0].title.clone();

    let rename = Arc::new(|row: &mut PullRequestSummary| {
        let is_changed = row.title != "Renamed";
        row.title = "Renamed".to_owned();
        is_changed
    });
    rig.services.lists.apply_write(pr("gh", 1), START, WrittenPart::Row, rename);
    assert_eq!((title(&rig), shown(&rig)), ("Renamed".to_owned(), "Renamed".to_owned()));

    rig.clock.advance(SETTLE_WINDOW.saturating_sub(Duration::from_secs(1)));
    assert_eq!(title(&rig), "Renamed");
    rig.clock.advance(Duration::from_secs(1));
    assert_eq!(title(&rig), "Renamed", "the window's end waits for an answer asked after it");
    rig.frame();
    rig.settle();
    assert_eq!((title(&rig), shown(&rig)), ("Change 1".to_owned(), "Change 1".to_owned()));
    assert_eq!(units.asked().len(), 2, "the window's end asked the unit once more");
}

/// A merge the pull request page saw leaves the open list at once, without a request.
#[test]
fn a_detail_seen_on_the_page_reaches_the_view() {
    let dir = ScratchDir::new("lists-detail");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1), row(2)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();

    rig.clock.advance(Duration::from_secs(5));
    let merged = PullRequestSummary { state: PullRequestState::Merged, ..row(1) };
    rig.services.lists.learn_detail(&pr("gh", 1), merged, DetailBy::Page, rig.clock.wall());

    let view = rig.services.lists.view(&key).expect("planned");
    assert_eq!(view.rows.iter().map(|row| row.number).collect::<Vec<_>>(), [2]);
    let row = rig.services.lists.row(&pr("gh", 1)).expect("the row stays known");
    assert_eq!(row.state, PullRequestState::Merged);
    assert_eq!(units.asked(), ["mine:open"], "no request");
}

/// Regression (prl-row-status round b): a read nobody saw must not count as seen. Only the open
/// page's detail is from the page; the read-ahead's is a detail too, but not the page's, and the
/// next listing's copy ends either.
#[test]
fn only_the_open_pages_read_counts_as_seen() {
    let dir = ScratchDir::new("lists-detail-reader");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1), row(2)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();

    rig.clock.advance(Duration::from_secs(5));
    let renamed = |number| PullRequestSummary { title: "Renamed".into(), ..row(number) };
    let lists = &rig.services.lists;
    lists.learn_detail(&pr("gh", 1), renamed(1), DetailBy::ReadAhead, rig.clock.wall());
    lists.learn_detail(&pr("gh", 2), renamed(2), DetailBy::Page, rig.clock.wall());
    assert_eq!(lists.detail_reader(&pr("gh", 1)), Some(DetailBy::ReadAhead));
    assert!(!lists.is_from_page(&pr("gh", 1)), "read ahead: nobody saw it");
    assert!(lists.is_from_page(&pr("gh", 2)), "the open page's read");
    assert_eq!(lists.row(&pr("gh", 1)).expect("held").title, "Renamed", "both merge alike");
}

/// A held connection loads nothing while the others load, and its held unit is one journal line;
/// released, it loads what is due at the next frame.
#[test]
fn a_held_connection_loads_nothing_and_the_others_do() {
    let dir = ScratchDir::new("lists-hold");
    let held = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let other = Units::new(UnitAnswers::default().rows("mine:open", vec![row(2)]));
    let mut rig = Rig::new(&dir, &[("held", &held), ("other", &other)]);
    let (held_key, other_key) = (rig.key("held"), rig.key("other"));
    rig.show(&held_key, vec![unit("mine:open")]);
    rig.show(&other_key, vec![unit("mine:open")]);

    rig.services.lists.hold("held");
    rig.frame();
    rig.settle();
    rig.frame();
    assert_eq!((held.asked().len(), other.asked().len()), (0, 1));
    let lines = rig.journal();
    let held_lines: Vec<&String> =
        lines.iter().filter(|line| line.ends_with(" held:held")).collect();
    assert_eq!(held_lines.len(), 1, "{lines:#?}");
    assert!(held_lines[0].contains(" Host_held mine:open visible "), "{lines:#?}");

    rig.services.lists.release("held");
    rig.frame();
    rig.settle();
    assert_eq!(held.asked(), ["mine:open"]);
    let view = rig.services.lists.view(&held_key).expect("planned");
    assert_eq!(view.rows.iter().map(|row| row.number).collect::<Vec<_>>(), [1]);
}

/// Regression (review of prl-service): a hold took the connection's leases away, so its units
/// could be evicted while held and every unit older than 20 s loaded again at the release, as if
/// its list had just appeared. The leases stay: a fresh list is not loaded at the release.
#[test]
fn a_release_loads_no_list_that_is_still_fresh() {
    let dir = ScratchDir::new("lists-hold-fresh");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();

    rig.services.lists.hold("gh");
    rig.frame();
    rig.settle();
    rig.clock.advance(Duration::from_secs(30));
    rig.services.lists.release("gh");
    rig.frame();
    rig.settle();

    assert_eq!(units.asked(), ["mine:open"], "fresh within its interval");
    let lines = rig.journal();
    assert_eq!(lines.iter().filter(|line| line.ends_with(" held:held")).count(), 1, "{lines:#?}");
}

/// Regression (review of prl-service): the connection's stamp hashed the token's value, so a
/// renewed token made a new connection whose lists started over and whose saved files were never
/// read again. Only a token added or removed changes the stamp.
#[test]
fn a_renewed_token_keeps_the_connections_lists() {
    let dir = ScratchDir::new("lists-token-renewed");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();

    let renewed = Connection { token: Some("tok-renewed-456".to_owned()), ..connection("gh") };
    rig.services.connections.upsert(renewed).expect("the test profile keeps tokens");
    rig.frame();

    assert_eq!(rig.services.lists.stamp("gh"), Some(key.connection.clone()));
    let view = rig.services.lists.view(&key).expect("the list stays");
    assert_eq!(view.rows.iter().map(|row| row.number).collect::<Vec<_>>(), [1]);
    let anonymous = Connection { token: None, ..connection("gh") };
    rig.services.connections.upsert(anonymous).expect("stored");
    rig.frame();
    assert_ne!(rig.services.lists.stamp("gh"), Some(key.connection), "a token removed");
}

/// Regression (review of prl-switch, finding 12): a list refused with a 401 kept saying so after
/// its token was fixed or renewed, until the owner pressed Retry: a new token keeps the stamp, so
/// the units kept the refusal, which waits for the owner. Saving the connection again lets the
/// refused units load once more, without the owner's want.
#[test]
fn a_fixed_token_reloads_a_refused_list() {
    let dir = ScratchDir::new("lists-token-fixed");
    let refused = ProviderError::Status { status: 401, path: "/x".into(), body: String::new() };
    let units = Units::new(UnitAnswers::default().failing("mine:open", refused));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();
    assert_eq!(rig.services.lists.view(&key).expect("planned").state, ListState::SignIn);
    rig.clock.advance(Duration::from_mins(5));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked(), ["mine:open"], "a refusal waits for the owner");

    units.answer_with(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let fixed = Connection { token: Some("tok-fixed-456".to_owned()), ..connection("gh") };
    rig.services.connections.upsert(fixed).expect("the test profile keeps tokens");
    rig.services.connection_saved("gh", SavedBy::Owner);
    let saved = rig.services.lists.view(&key).expect("planned").state;
    assert_ne!(saved, ListState::SignIn, "the refusal is gone");
    let pending = rig.services.lists.store.facts().into_iter().find_map(|facts| facts.pending);
    assert_eq!(pending.map(|pending| pending.want.by_user), Some(false), "not the owner's want");
    rig.frame();
    rig.settle();

    assert_eq!(units.asked(), ["mine:open", "mine:open"], "asked once more, without a press");
    let view = rig.services.lists.view(&key).expect("planned");
    assert_eq!((view.rows.len(), view.state), (1, ListState::Checked));
}

/// Regression (review of prl-switch, finding 7): the owner's refresh could not start (the
/// connection was held) and its lease ended; the want stayed the owner's, so another list of the
/// same unit said "Checking" and loaded it in the user's class. A want no lease reaches any more is
/// no longer the owner's.
#[test]
fn an_owners_refresh_that_could_not_start_does_not_outlive_its_lease() {
    let dir = ScratchDir::new("lists-refresh-outlives-lease");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let first = rig.key("gh");
    let second = ListKey { scope: PullRequestScope::CreatedByMe, ..first.clone() };
    rig.show(&first, vec![unit("mine:open")]);
    let listed = Listed { units: vec![unit("mine:open")], keep: Keep::All, awaits: Vec::new() };
    rig.services.lists.set_recipe(&second, listed);
    rig.frame();
    rig.settle();

    rig.services.lists.hold("gh");
    rig.clock.advance(Duration::from_secs(10));
    rig.services.lists.refresh(std::slice::from_ref(&first), Want { by_user: true, class: 0 });
    rig.frame();
    assert_eq!(units.asked().len(), 1, "held: the refresh cannot start");
    rig.leases.clear();
    rig.frame();
    rig.services.lists.release("gh");

    let hold = Hold::default();
    units.answer_with(
        UnitAnswers::default().rows("mine:open", vec![row(1)]).held("mine:open", &hold),
    );
    let lease = Lease { key: second.clone(), class: SHOWN, repositories: Vec::new() };
    rig.leases.insert("other page".to_owned(), vec![lease]);
    rig.frame();
    cv_testkit::poll_until("the other list's load", || units.asked().len() == 2);
    let view = rig.services.lists.view(&second).expect("planned");
    assert!(view.units.iter().all(|note| !note.is_checking), "no Checking on the other list");
    hold.release();
    rig.settle();
    let journal = rig.journal();
    let loads: Vec<&String> = journal.iter().filter(|line| line.contains(" loaded")).collect();
    assert!(
        !loads.iter().any(|line| line.contains(" user ")),
        "not in the user's class: {loads:#?}"
    );
}

/// The 401 of a fetch sent with the old token lands after the connection was saved again: the unit
/// is asked once more and the list ends checked, without the owner's press.
#[test]
fn a_refusal_that_lands_after_the_save_is_asked_again() {
    let dir = ScratchDir::new("lists-refusal-after-save");
    let refused = ProviderError::Status { status: 401, path: "/x".into(), body: String::new() };
    let hold = Hold::default();
    let units =
        Units::new(UnitAnswers::default().failing("mine:open", refused).held("mine:open", &hold));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    cv_testkit::poll_until("the fetch with the old token", || units.asked().len() == 1);

    units.answer_with(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    rig.clock.advance(Duration::from_secs(1));
    rig.services.connection_saved("gh", SavedBy::Renewal);
    hold.release();
    rig.settle();
    rig.frame();
    rig.settle();

    assert_eq!(units.asked(), ["mine:open", "mine:open"], "asked once more after the late 401");
    let view = rig.services.lists.view(&key).expect("planned");
    assert_eq!((view.rows.len(), view.state), (1, ListState::Checked));
}

/// Regression (closing review of prl-units-tidy, entry 1): after the owner saved a token of
/// another account, a list whose units held a fresh answer of the old account kept it until the
/// unit's interval. A renewal asks no unit with a current answer, only the one a waiting plan
/// awaits (the login); the owner's save asks every unit of the connection once.
#[test]
fn a_renewal_asks_only_the_awaited_unit_and_the_owners_save_every_unit() {
    let dir = ScratchDir::new("lists-saved-by");
    let answers = UnitAnswers::default()
        .rows("mine:open", vec![row(1)])
        .rows("early", vec![row(2)])
        .rows("login", Vec::new());
    let units = Units::new(answers);
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let shown = rig.key("gh");
    let waiting = ListKey { scope: PullRequestScope::CreatedByMe, ..shown.clone() };
    let lists = &mut rig.services.lists;
    let final_plan = Listed { units: vec![unit("mine:open")], keep: Keep::All, awaits: Vec::new() };
    lists.set_recipe(&shown, final_plan);
    let units_of_wait = vec![unit("early"), unit("login")];
    let wait = Listed { units: units_of_wait, keep: Keep::All, awaits: vec![unit("login").id] };
    lists.set_recipe(&waiting, wait);
    let lease = |key: &ListKey| Lease { key: key.clone(), class: SHOWN, repositories: Vec::new() };
    rig.leases.insert("page".to_owned(), vec![lease(&shown), lease(&waiting)]);
    rig.frame();
    rig.settle();
    let mut first = units.asked();
    first.sort();
    assert_eq!(first, ["early", "login", "mine:open"], "the first load");

    rig.clock.advance(Duration::from_secs(1));
    rig.services.connection_saved("gh", SavedBy::Renewal);
    rig.frame();
    rig.settle();
    assert_eq!(units.asked()[3..], ["login"], "a renewal asks the awaited login alone");

    rig.clock.advance(Duration::from_secs(1));
    rig.services.connection_saved("gh", SavedBy::Owner);
    rig.frame();
    rig.settle();
    let mut after = units.asked()[4..].to_vec();
    after.sort();
    assert_eq!(after, ["early", "login", "mine:open"], "the owner's save asks every unit once");
}

/// The request gate keeps a host's pause and quota under the origin its API answers from; the
/// lists read them there (a copy of `provider-github`'s `ApiRoots` for GitHub, whose public site
/// answers from another host).
#[test]
fn the_gate_is_read_at_the_origin_of_the_connections_api() {
    let origin = |kind, base_url: &str| {
        let connection = Connection { kind, base_url: base_url.to_owned(), ..connection("gh") };
        super::fetch::api_origin(&connection)
    };
    let api = Some("https://api.github.com".to_owned());
    assert_eq!(origin(ProviderKind::GitHub, "https://github.com"), api);
    assert_eq!(origin(ProviderKind::GitHub, "https://www.github.com/"), api);
    assert_eq!(origin(ProviderKind::GitHub, "https://GitHub.com"), api);
    let enterprise = origin(ProviderKind::GitHub, "https://git.example.com:8443/");
    assert_eq!(enterprise.as_deref(), Some("https://git.example.com:8443"));
    let gitlab = origin(ProviderKind::GitLab, "https://gitlab.com");
    assert_eq!(gitlab.as_deref(), Some("https://gitlab.com"));
    let azure = origin(ProviderKind::AzureDevOps, "https://dev.azure.com/org");
    assert_eq!(azure.as_deref(), Some("https://dev.azure.com"));
    assert_eq!(origin(ProviderKind::GitLab, "not an address"), None);
}

/// Regression: the quota guard read one quota per host and API, whichever connection's answer
/// came last, so one token's low quota held another connection's kept list (or a connection
/// that ran low was not held). Two connections on one host: only the low one's kept list waits.
#[test]
fn a_low_quota_of_one_connection_does_not_hold_anothers_kept_list() {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers};
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    for low_last in [true, false] {
        let dir = ScratchDir::new("lists-quota-per-connection");
        let answers = || Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
        let (low, high) = (answers(), answers());
        let mut rig = Rig::new(&dir, &[("low", &low), ("high", &high)]);
        let server = runtime.block_on(MockServer::start());
        let reset = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_secs()
            + 3_000;
        for (path, limit, remaining) in [("/low", 60, 10), ("/high", 5_000, 4_900)] {
            let answer = ResponseTemplate::new(200)
                .insert_header("x-ratelimit-limit", limit.to_string())
                .insert_header("x-ratelimit-remaining", remaining.to_string())
                .insert_header("x-ratelimit-reset", reset.to_string())
                .insert_header("x-ratelimit-resource", "core");
            runtime.block_on(Mock::given(matchers::path(path)).respond_with(answer).mount(&server));
        }
        for id in ["low", "high"] {
            let on_host = Connection { base_url: server.uri(), ..connection(id) };
            rig.services.connections.upsert(on_host).expect("the test profile keeps tokens");
        }
        rig.frame();
        let order = if low_last { ["high", "low"] } else { ["low", "high"] };
        for id in order {
            let request = reqwest::Client::new().get(format!("{}/{id}", server.uri()));
            let sent = review_core::http::for_connection(id, review_core::http::send(request));
            runtime.block_on(sent).expect("answered");
        }
        rig.services.lists.engine.set_schedule(cv_runtime::lists::Schedule::unseen());
        for id in ["low", "high"] {
            let key = rig.key(id);
            let listed =
                Listed { units: vec![unit("mine:open")], keep: Keep::All, awaits: Vec::new() };
            rig.services.lists.set_recipe(&key, listed);
            let lease = Lease { key, class: KEPT, repositories: Vec::new() };
            rig.leases.insert(format!("kept {id}"), vec![lease]);
        }

        rig.frame();
        rig.settle();

        assert_eq!(low.asked(), Vec::<String>::new(), "low last: {low_last}");
        assert_eq!(high.asked(), ["mine:open"], "low last: {low_last}");
        let slowed = |id: &str| {
            let host = format!(" Host_{id} ");
            rig.journal().iter().any(|line| line.contains(&host) && line.contains("held:slowed"))
        };
        assert!(slowed("low") && !slowed("high"), "{:#?}", rig.journal());
    }
}

/// A load for a connection that is gone, or changed since its load was decided, fails each unit
/// with "no longer exists"; removing a connection under its lists panics nowhere.
#[test]
fn a_removed_connection_fails_its_units_without_a_panic() {
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let hosts = Hosts::default();
    let provider: Arc<dyn Provider> = Arc::new(Scripted(units.clone()));
    let stored = Host::new(&connection("gh"), provider);
    let stamp = stored.stamp.clone();
    hosts.set(vec![stored]);
    let requests = [UnitRequest::full(unit("mine:open")), UnitRequest::full(unit("mine:other"))];
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
    let fails_each_unit = |asked: &ConnectionStamp| {
        let answers = runtime.block_on(hosts.load(asked, &requests));
        assert_eq!(answers.len(), 2);
        for answer in answers {
            let error = answer.outcome.expect_err("the connection is gone");
            assert!(error.to_string().contains("no longer exists"), "{error}");
        }
    };

    fails_each_unit(&ConnectionStamp::new("gh", "an older digest"));
    hosts.set(Vec::new());
    fails_each_unit(&stamp);
    assert_eq!(units.asked(), Vec::<String>::new());

    let dir = ScratchDir::new("lists-removed-connection");
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.services.connections.remove("gh").expect("removed");
    rig.frame();
    rig.settle();
    assert!(rig.services.lists.view(&key).is_none(), "its lists left");
    assert_eq!(units.asked(), Vec::<String>::new());
}

/// Regression (switch plan S1): a lease set lived until its holder replaced it, so a page that was
/// no longer shown, and so no longer called, kept its lists loading. A lease set lives for the
/// frame it was set in: a holder that does not renew it loses it at the next tick.
#[test]
fn a_lease_not_renewed_in_a_frame_ends_at_the_tick() {
    let dir = ScratchDir::new("lists-frame-lease");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    let listed = Listed { units: vec![unit("mine:open")], keep: Keep::All, awaits: Vec::new() };
    rig.services.lists.set_recipe(&key, listed);
    let lease = Lease { key: key.clone(), class: SHOWN, repositories: Vec::new() };
    rig.services.lists.set_leases("hidden page", vec![lease]);
    rig.frame();
    rig.settle();
    assert_eq!(units.asked(), ["mine:open"], "leased in the frame it was set");

    rig.clock.advance(Duration::from_mins(5));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked(), ["mine:open"], "not renewed: no lease, no load");

    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();
    rig.clock.advance(Duration::from_mins(5));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 3, "renewed each frame: due again after the interval");
}

/// Regression (switch plan S2): no page could tell a running load from a wanted one, which
/// "Loading" and "Checking now" need. A list says it loads only while a load of one of its units
/// runs: not while it is only planned or wanted, and not after the answer landed.
#[test]
fn a_list_says_loading_only_while_a_load_runs() {
    let dir = ScratchDir::new("lists-loading");
    let hold = Hold::default();
    let answers = UnitAnswers::default().rows("mine:open", vec![row(1)]).held("mine:open", &hold);
    let units = Units::new(answers);
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    let listed = Listed { units: vec![unit("mine:open")], keep: Keep::All, awaits: Vec::new() };
    rig.services.lists.set_recipe(&key, listed);
    rig.services.lists.refresh(std::slice::from_ref(&key), Want { by_user: true, class: 0 });
    rig.frame();
    assert!(!rig.services.lists.is_loading(&key), "wanted, but no lease reaches it");

    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    assert!(rig.services.lists.is_loading(&key), "its load runs");
    let other = ListKey { state: StateFilter::Merged, ..key.clone() };
    assert!(!rig.services.lists.is_loading(&other), "a list nobody planned");

    hold.release();
    rig.settle();
    assert!(!rig.services.lists.is_loading(&key), "the answer landed");
    assert_eq!(units.asked(), ["mine:open"]);
}

/// Regression (switch plan S8): the lists took the stored connections only at the first frame's
/// end, so the cards a page built in the first frame had no stamp, no key and no lease.
#[test]
fn the_lists_know_the_connections_before_the_first_frame() {
    let dir = ScratchDir::new("lists-connections-at-start");
    let units = Units::new(UnitAnswers::default());
    let stored = Rig::at(&dir, &[("gh", &units)], START);
    let stamp = stored.services.lists.stamp("gh").expect("synced by the clock's restart");
    drop(stored);

    let started = services(&dir, &[("gh", &units)], &egui::Context::default());
    assert_eq!(started.lists.stamp("gh"), Some(stamp), "known before any frame ended");
}

/// What a page's test waits for (switch plan S13): a list is settled once the saved units are in
/// and none of its units flies, waits for a want, or has neither an answer nor an error. A hold
/// is told per connection.
#[test]
fn a_list_is_settled_only_after_its_wanted_load_landed() {
    let dir = ScratchDir::new("lists-settled");
    let hold = Hold::default();
    let answers = UnitAnswers::default().rows("mine:open", vec![row(1)]).held("mine:open", &hold);
    let units = Units::new(answers);
    let mut rig = Rig::at(&dir, &[("gh", &units)], START);
    let key = rig.key("gh");
    let keys = std::slice::from_ref(&key);
    assert!(!rig.services.lists.is_settled(keys), "the saved units are not in");
    rig.idle();
    rig.frame();
    assert!(!rig.services.lists.is_settled(keys), "not planned yet");
    let listed = Listed { units: vec![unit("mine:open")], keep: Keep::All, awaits: Vec::new() };
    rig.services.lists.set_recipe(&key, listed);
    assert!(!rig.services.lists.is_settled(keys), "neither an answer nor an error");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    assert!(rig.services.lists.is_loading(&key));
    assert!(!rig.services.lists.is_settled(keys), "its load flies");

    hold.release();
    rig.settle();
    assert!(rig.services.lists.is_settled(keys), "the answer landed");
    rig.services.lists.refresh(keys, Want { by_user: true, class: 0 });
    assert!(!rig.services.lists.is_settled(keys), "a want waits");
    rig.frame();
    rig.settle();
    assert!(rig.services.lists.is_settled(keys));
    assert_eq!(units.asked().len(), 2);

    assert!(!rig.services.lists.is_held("gh"));
    rig.services.lists.hold("gh");
    assert!(rig.services.lists.is_held("gh"));
    rig.services.lists.release("gh");
    assert!(!rig.services.lists.is_held("gh"));
}

/// An own merge reaches every list that shows the row, at once: the open list of its connection
/// drops it, the list of every state shows it merged, another connection's list keeps its own row.
/// A typed reviewer name, which the platform resolves its own way, changes no list.
#[test]
fn a_write_reaches_every_list_that_shows_the_row() {
    let dir = ScratchDir::new("lists-write-every-list");
    let answers = UnitAnswers::default()
        .rows("mine:open", vec![row(7), row(8)])
        .rows("mine:all", vec![row(7), row(8)]);
    let (gh, gl) = (Units::new(answers.clone()), Units::new(answers));
    let mut rig = Rig::new(&dir, &[("gh", &gh), ("gl", &gl)]);
    let open = rig.key("gh");
    let all = ListKey { state: StateFilter::All, ..open.clone() };
    let other = rig.key("gl");
    for (holder, key, unit_id) in
        [("open", &open, "mine:open"), ("all", &all, "mine:all"), ("other", &other, "mine:open")]
    {
        let listed = Listed { units: vec![unit(unit_id)], keep: Keep::All, awaits: Vec::new() };
        rig.services.lists.set_recipe(key, listed);
        let lease = Lease { key: key.clone(), class: SHOWN, repositories: Vec::new() };
        rig.leases.insert(holder.to_owned(), vec![lease]);
    }
    rig.frame();
    rig.settle();
    let shown = |rig: &Rig, key: &ListKey| -> Vec<(u64, PullRequestState)> {
        let view = rig.services.lists.view(key).expect("planned");
        view.rows.iter().map(|row| (row.number, row.state)).collect()
    };
    let open_rows = [(7, PullRequestState::Open), (8, PullRequestState::Open)];
    assert_eq!(shown(&rig, &open), open_rows);

    let merge = crate::writes::Effect::State(PullRequestState::Merged);
    assert!(crate::writes::record(&mut rig.services, &pr("gh", 7), merge, None));
    assert_eq!(shown(&rig, &open), [(8, PullRequestState::Open)], "dropped from the open list");
    assert_eq!(shown(&rig, &all), [(7, PullRequestState::Merged), (8, PullRequestState::Open)]);
    assert_eq!(shown(&rig, &other), open_rows, "another connection's row is its own");

    let version = |rig: &Rig, key: &ListKey| rig.services.lists.view(key).expect("planned").version;
    let before = [version(&rig, &open), version(&rig, &all)];
    let typed = crate::writes::Added::Named("cy@example.com".to_owned());
    let added = crate::writes::Effect::ReviewerAdded(typed);
    assert!(crate::writes::record(&mut rig.services, &pr("gh", 8), added, None));
    assert_eq!([version(&rig, &open), version(&rig, &all)], before, "a typed name stays out");
}

/// Regression (switch plan S9): no view said when a failed unit is tried next. A unit that failed
/// on the network names its planned retry, which moves on after the retry failed again; a unit
/// the host refused is not retried on its own and names none.
#[test]
fn a_failed_unit_names_its_next_try() {
    let dir = ScratchDir::new("lists-next-try");
    let offline = || ProviderError::Network("offline".into());
    let units = Units::new(UnitAnswers::default().failing("mine:open", offline()));
    let gone = Units::new(UnitAnswers::default().failing("mine:open", not_found()));
    let mut rig = Rig::new(&dir, &[("gh", &units), ("gl", &gone)]);
    let (key, refused) = (rig.key("gh"), rig.key("gl"));
    assert_eq!(rig.services.lists.activity(&key).next_try, None, "nothing planned before a recipe");
    rig.show(&key, vec![unit("mine:open")]);
    rig.show(&refused, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();

    let first = rig.services.lists.activity(&key).next_try.expect("a retry is planned");
    assert!(first > START && first <= START.plus(Duration::from_secs(60)), "{first:?}");
    assert_eq!(
        rig.services.lists.activity(&refused).next_try,
        None,
        "a refusal waits for the owner"
    );

    rig.clock.advance(first.since(START) + Duration::from_millis(1));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked(), ["mine:open", "mine:open"], "the retry went out");
    let second = rig.services.lists.activity(&key).next_try.expect("the next retry is planned");
    assert!(second > first, "{second:?} after {first:?}");
}

/// Review of prl-schedule (findings 11 and 20): a card read the units of its list three times a
/// frame, once each for its load, its retry and its slowed state. One read answers all three: a
/// list with one unit in flight and one that failed loads and names its retry, slowed by nothing.
#[test]
fn one_read_of_a_lists_units_answers_its_activity() {
    let dir = ScratchDir::new("lists-activity");
    let hold = Hold::default();
    let offline = ProviderError::Network("offline".into());
    let answers = UnitAnswers::default()
        .failing("mine:a", offline)
        .rows("mine:b", vec![row(1)])
        .held("mine:b", &hold);
    let units = Units::new(answers);
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:a"), unit("mine:b")]);
    rig.frame();
    cv_testkit::poll_until("the failure to land", || {
        rig.frame();
        rig.services.lists.activity(&key).next_try.is_some()
    });

    let reads = rig.services.lists.units_reads();
    let activity = rig.services.lists.activity(&key);
    assert_eq!(rig.services.lists.units_reads(), reads + 1, "one read of the units");
    assert!(activity.is_loading, "mine:b flies");
    assert!(activity.next_try.is_some_and(|at| at > START), "{activity:?}");
    assert_eq!(activity.slowed, None, "our quota guard holds nothing");
    hold.release();
    rig.settle();
    assert!(!rig.services.lists.activity(&key).is_loading, "the answer landed");
}

/// Regression (switch plan S10): a single source could not be retried, a want named whole lists.
/// The owner's retry of one unit asks that unit alone; the other unit of the same list stays.
#[test]
fn a_want_on_one_unit_leaves_the_others_alone() {
    let dir = ScratchDir::new("lists-want-one-unit");
    let answers = UnitAnswers::default().rows("mine:a", vec![row(1)]).rows("mine:b", vec![row(2)]);
    let units = Units::new(answers);
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:a"), unit("mine:b")]);
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 2);

    let one = cv_runtime::lists::UnitKey {
        connection: key.connection.clone(),
        unit: review_core::listing::UnitId::new("mine:a"),
    };
    rig.services.lists.refresh_units(&[one], Want { by_user: true, class: 0 });
    rig.frame();
    rig.settle();
    assert_eq!(units.asked()[2..], ["mine:a"], "only the retried source was asked");
}

/// A press of the primary button.
fn click() -> egui::Event {
    egui::Event::PointerButton {
        pos: egui::Pos2::ZERO,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    }
}

/// Regression (review of prl-schedule, blocking 2): while minimized eframe runs `App::logic` alone,
/// which sees the window state of the new input but the events of the last drawn pass. The service
/// read those again at every tick, so a click on the minimize button kept the owner present for as
/// long as the window stayed minimized, and the away steps never came. A pass's input counts once.
#[test]
fn a_passs_input_counts_once_while_the_window_stays_minimized() {
    let dir = ScratchDir::new("lists-input-once");
    let units = Units::new(UnitAnswers::default());
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    rig.clock.advance(Duration::from_mins(1));
    rig.pass(vec![click()]);
    let clicked = rig.clock.mono();
    assert_eq!(rig.services.lists.presence(&rig.ctx).last_input, clicked, "the click counts");

    let mut minimized = egui::RawInput::default();
    minimized.viewports.entry(egui::ViewportId::ROOT).or_default().minimized = Some(true);
    for _ in 0..3 {
        rig.clock.advance(Duration::from_mins(15));
        let _output = rig.ctx.run_logic(&minimized, |_| {});
        let presence = rig.services.lists.presence(&rig.ctx);
        assert!(!presence.visible, "minimized");
        assert_eq!(presence.last_input, clicked, "the click counted once");
    }
}

/// Regression (review of prl-schedule, blocking 4): no test saw the service note the owner's
/// input, so the away steps could stay on or off for good unnoticed. 30 min without input stretch a
/// shown unit's interval from 120 s to 300 s (ours); a key brings it back to 120 s.
#[test]
fn the_away_steps_follow_the_owners_input() {
    let dir = ScratchDir::new("lists-away-steps");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 1);

    rig.clock.advance(Duration::from_mins(31));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 2, "due after its interval");
    // Past 120 s and its jitter (up to 10 %, ours), short of 300 s.
    rig.clock.advance(Duration::from_secs(150));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 2, "away for 30 min: due at 300 s");

    let key_press = egui::Event::Key {
        key: egui::Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::default(),
    };
    rig.pass(vec![key_press]);
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 3, "back: due at 120 s again");
}

/// A pass with the window minimized or restored, and focused or not, and no input; its frame
/// does not end here ([`Rig::frame`]).
fn window_pass(rig: &Rig, minimized: bool, focused: bool) {
    let mut input = egui::RawInput::default();
    let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
    viewport.minimized = Some(minimized);
    viewport.focused = Some(focused);
    let _output = rig.ctx.run_logic(&input, |_| {});
}

/// Regression (review of prl-schedule, findings 2 and 15): a return to the window was no input, so
/// after two hours away a restore from the taskbar kept the away step's 900 s until the first
/// pointer move in the window. A window that becomes visible or focused again counts as the owner's
/// input: the away step ends in that tick and what is older than its normal interval loads, once.
#[test]
fn a_return_to_the_window_counts_as_the_owners_input() {
    let dir = ScratchDir::new("lists-return-is-input");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 1);

    window_pass(&rig, true, false);
    rig.clock.advance(Duration::from_mins(125));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 2, "due at the minimized window's interval");
    rig.clock.advance(Duration::from_secs(200));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 2, "away for 2 h: due at 900 s");

    window_pass(&rig, false, true);
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 3, "the return ends the away step: older than 120 s loads");
    assert_eq!(rig.services.lists.presence(&rig.ctx).last_input, rig.clock.mono());
    rig.clock.advance(Duration::from_secs(60));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 3, "the return loads once");
}

/// Regression (fix round of prl-schedule, blocking 1): the return by visibility read egui's
/// `ViewportInfo::visible`, which says visible only when `occluded` is known, and Windows and
/// Wayland never send it: a window restored without focus (Win+D twice) stayed on the away step.
/// Focus stays off here; only the restore counts.
#[test]
fn a_restore_without_focus_counts_as_the_owners_input() {
    let dir = ScratchDir::new("lists-restore-unfocused");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 1);

    window_pass(&rig, true, false);
    rig.clock.advance(Duration::from_mins(125));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 2, "due at the minimized window's interval");
    rig.clock.advance(Duration::from_secs(200));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 2, "away for 2 h: due at 900 s");

    window_pass(&rig, false, false);
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 3, "restored, unfocused: older than 120 s loads");
}

/// The return by focus alone (finding 2's second case): visible and unfocused for 40 min puts the
/// window on the first away step; focused again without an event, a unit asked 200 s before loads
/// in that tick.
#[test]
fn a_focus_without_events_counts_as_the_owners_input() {
    let dir = ScratchDir::new("lists-focus-is-input");
    let units = Units::new(UnitAnswers::default().rows("mine:open", vec![row(1)]));
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let key = rig.key("gh");
    rig.show(&key, vec![unit("mine:open")]);
    window_pass(&rig, false, false);
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 1);

    rig.clock.advance(Duration::from_mins(40));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 2, "due after its interval");
    rig.clock.advance(Duration::from_secs(200));
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 2, "away for 40 min: due at 300 s");

    window_pass(&rig, false, true);
    rig.frame();
    rig.settle();
    assert_eq!(units.asked().len(), 3, "focused again: older than 120 s loads");
}

/// The first reading of the window only records it, and an unknown state never counts as a
/// return: a start, or a system that does not say, is no input of the owner's.
#[test]
fn the_first_window_reading_is_no_return() {
    let dir = ScratchDir::new("lists-first-reading");
    let units = Units::new(UnitAnswers::default());
    let mut rig = Rig::new(&dir, &[("gh", &units)]);
    let started = rig.services.lists.presence(&rig.ctx).last_input;
    rig.clock.advance(Duration::from_mins(40));
    window_pass(&rig, false, true);
    assert_eq!(rig.services.lists.presence(&rig.ctx).last_input, started, "unknown, then known");
    rig.clock.advance(Duration::from_mins(1));
    let _output = rig.ctx.run_logic(&egui::RawInput::default(), |_| {});
    assert_eq!(rig.services.lists.presence(&rig.ctx).last_input, started, "unknown again");
}

/// Regression (one description per unit id): the repository page's recipe planned its
/// repository's unit `Named` and a star's recipe the same id `Favorite`, and the store let the
/// later recipe win: the unit's content moved, a save was queued, the rank flipped. With the real
/// providers' plans the second recipe changes nothing: the view's version and the save queue stay.
#[test]
fn two_recipes_that_name_one_unit_rewrite_nothing() {
    use cv_runtime::cache::cold::ColdTier;
    use cv_runtime::lists::ListStore;
    use review_core::listing::ListAsk;

    let cases = [
        (ProviderKind::GitHub, "acme/app", Vec::new()),
        (ProviderKind::GitLab, "acme/app", vec!["acme".to_owned()]),
        (ProviderKind::AzureDevOps, "north/Web/app", vec!["north".to_owned()]),
    ];
    for (kind, repository, organizations) in cases {
        let dir = ScratchDir::new(&format!("lists-one-description-{kind:?}"));
        let cold = ColdTier::new(&dir.app_paths());
        let connection = Connection { kind, organizations, ..connection("c") };
        let provider = cv_providers::create_provider(connection, cv_testkit::http_client());
        let clock = ManualClock::new(START);
        let store = ListStore::new(Arc::new(clock.clone()));
        let stamp = ConnectionStamp::new("c", "00ff");
        store.set_connections(std::slice::from_ref(&stamp));
        let ask = |scope, repository: Option<&str>| ListAsk {
            scope,
            state: StateFilter::Open,
            repository: repository.map(str::to_owned),
            repositories: Vec::new(),
            reviewed_by: None,
        };
        let page = ask(PullRequestScope::Repository, Some(repository));
        let star = ListAsk {
            repositories: vec![repository.to_owned()],
            ..ask(PullRequestScope::Visible, None)
        };
        let key = |scope| ListKey {
            connection: stamp.clone(),
            scope,
            state: StateFilter::Open,
            repository: Some(repository.to_owned()),
        };
        let (page_key, lane_key) =
            (key(PullRequestScope::Repository), key(PullRequestScope::Visible));

        let planned = provider.list_units(&page);
        let unit = planned.units[0].id.clone();
        store.set_recipe(&page_key, planned);
        let unit_key = cv_runtime::lists::UnitKey { connection: stamp.clone(), unit };
        let rows = UnitRows::full(vec![samples::summary(repository, 1)]);
        store.merge_answer(&unit_key, START, rows);
        store.save(&cold);
        cold.flush();
        let version = store.version(&page_key);

        store.set_recipe(&lane_key, provider.list_units(&star));
        assert_eq!(store.version(&page_key), version, "{kind:?}: the unit's content moved");
        store.save(&cold);
        assert_eq!(store.unwritten(), 0, "{kind:?}: a save was queued");
        cold.flush();
    }
}
