//! The list journal: one line per list load and per load the policy held for a reason the owner
//! may ask about (the engine's [`JournalLine`]), and one when the exit could not write the lists
//! to disk in time. "It did not refresh" becomes answerable afterwards, without anyone watching.
//!
//! The last [`KEPT`] lines stay in memory ([`super::Lists::journal`]); every line also goes to the
//! file (`AppPaths::list_journal_file`) through a kept background task, so a line written at exit
//! still reaches the disk. The file moves aside before it would pass [`ROTATE_AT`]; the one before
//! it goes. A line holds the wall time, the connection's name, the unit's label, the request
//! class, the outcome or the reason it was held, the row count and the duration:
//!
//! ```text
//! 2026-12-02T10:00:00Z GitHub Review_requested visible loaded rows=12 took_ms=340
//! 2026-12-02T10:00:05Z GitHub acme/app visible held:waiting-for-host
//! ```
//!
//! A line never holds a token, a header or a URL: a failure is written as its kind only, and a
//! name or label is cut at a `?` and has its spaces replaced, so one line stays one record.

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use cv_runtime::background::Spawner;
use cv_runtime::lists::{JournalLine, Logged, Reason, Refusal};
use review_core::WallTime;
use review_core::http::Class;
use review_core::listing::ErrorKind;
use time::format_description::well_known::Rfc3339;

/// Lines kept in memory: our number.
pub(crate) const KEPT: usize = 500;
/// The file moves aside before it passes this size: our number.
const ROTATE_AT: u64 = 1024 * 1024;

pub(crate) struct Journal {
    lines: VecDeque<String>,
    /// Shared by the write tasks, which take turns.
    file: Arc<Mutex<JournalFile>>,
    spawner: Spawner,
}

impl Journal {
    pub(crate) fn new(path: PathBuf, spawner: Spawner) -> Self {
        let file = JournalFile { path, rotate_at: ROTATE_AT };
        Self { lines: VecDeque::new(), file: Arc::new(Mutex::new(file)), spawner }
    }

    /// Keeps `lines` in memory and appends them to the file off the UI thread.
    pub(crate) fn write(&mut self, lines: Vec<String>) {
        if lines.is_empty() {
            return;
        }
        for line in &lines {
            if self.lines.len() == KEPT {
                self.lines.pop_front();
            }
            self.lines.push_back(line.clone());
        }
        let file = self.file.clone();
        self.spawner.spawn_kept(async move {
            let file = file.lock().unwrap_or_else(PoisonError::into_inner);
            // A full disk or a locked file loses these lines; memory keeps them.
            let _lost_lines = file.append(&lines);
        });
    }

    /// The lines in memory, oldest first.
    pub(crate) fn lines(&self) -> impl Iterator<Item = &str> + '_ {
        self.lines.iter().map(String::as_str)
    }
}

/// The journal file and its bound.
pub(crate) struct JournalFile {
    pub(crate) path: PathBuf,
    pub(crate) rotate_at: u64,
}

impl JournalFile {
    /// Appends `lines`; a file they would carry past its bound first moves aside to
    /// [`Self::previous`].
    pub(crate) fn append(&self, lines: &[String]) -> io::Result<()> {
        let text: String = lines.iter().flat_map(|line| [line.as_str(), "\n"]).collect();
        let held = fs::metadata(&self.path).map_or(0, |meta| meta.len());
        let added = u64::try_from(text.len()).unwrap_or(u64::MAX);
        if held > 0 && held.saturating_add(added) > self.rotate_at {
            fs::rename(&self.path, self.previous())?;
        }
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(&self.path)?;
        file.write_all(text.as_bytes())
    }

    /// `lists.log` → `lists.1.log`.
    pub(crate) fn previous(&self) -> PathBuf {
        let stem = self.path.file_stem().unwrap_or_default().to_string_lossy();
        self.path.with_file_name(format!("{stem}.1.log"))
    }
}

/// The text of `line`; `connection` is the connection's name, or its id once it is gone.
pub(crate) fn text(line: &JournalLine, connection: &str) -> String {
    let class = line.class.map_or("-", class_text);
    let outcome = match &line.logged {
        Logged::Loaded { rows, took } => format!("loaded rows={rows} took_ms={}", took.as_millis()),
        Logged::Failed { kind, took } => {
            format!("failed:{} took_ms={}", kind_text(*kind), took.as_millis())
        }
        Logged::Held(reason) => format!("held:{}", reason_text(*reason)),
    };
    format!("{} {} {} {class} {outcome}", time_text(line.at), clean(connection), clean(&line.label))
}

/// The line the exit writes when the lists did not reach the disk within its wait.
pub(crate) fn skipped_flush(at: WallTime, unwritten: usize) -> String {
    format!("{} flush skipped at exit: {unwritten} units unwritten", time_text(at))
}

/// RFC 3339 in whole seconds; `-` for a time outside the calendar.
fn time_text(at: WallTime) -> String {
    at.to_date_time()
        .map(|time| time.replace_nanosecond(0).unwrap_or(time))
        .and_then(|time| time.format(&Rfc3339).ok())
        .unwrap_or_else(|| "-".to_owned())
}

/// `text` up to a `?`, with spaces replaced (module doc); `-` when nothing is left.
fn clean(text: &str) -> String {
    let kept = text.split('?').next().unwrap_or_default().trim();
    if kept.is_empty() {
        return "-".to_owned();
    }
    kept.chars().map(|char| if char.is_whitespace() { '_' } else { char }).collect()
}

fn class_text(class: Class) -> &'static str {
    match class {
        Class::User => "user",
        Class::Visible => "visible",
        Class::Soon => "soon",
        Class::Background => "background",
    }
}

fn kind_text(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::RateLimited => "rate-limited",
        ErrorKind::Network => "network",
        ErrorKind::Server => "server",
        ErrorKind::Access => "access",
        ErrorKind::NotFound => "not-found",
        ErrorKind::Unsupported => "unsupported",
        ErrorKind::Decode => "decode",
    }
}

fn reason_text(reason: Reason) -> &'static str {
    match reason {
        Reason::NotLeased => "not-leased",
        Reason::Fresh => "fresh",
        Reason::NotVisible => "not-visible",
        Reason::WaitingForHost => "waiting-for-host",
        Reason::Slowed => "slowed",
        Reason::RetryAt => "retry-at",
        Reason::InFlight => "in-flight",
        Reason::BoundReached => "bound-reached",
        Reason::Staggered => "staggered",
        Reason::NotRetried(Refusal::SignIn) => "not-retried:sign-in",
        Reason::NotRetried(Refusal::NotFound) => "not-retried:not-found",
        Reason::NotRetried(Refusal::Unsupported) => "not-retried:unsupported",
    }
}
