//! The list journal: one line per list load and per load the policy held for a reason the owner
//! may ask about (the engine's [`JournalLine`]), and one when the exit could not write the lists
//! to disk in time. "It did not refresh" becomes answerable afterwards, without anyone watching.
//!
//! The last [`KEPT`] lines stay in memory ([`super::Lists::journal`]); every line also goes to the
//! file (`AppPaths::list_journal_file`) through the journal's own writer thread, one batch after
//! the other in the order written, so the UI thread never waits for the disk and no runtime worker
//! blocks on it. The exit gives the last lines [`EXIT_WAIT`] to reach the file. The thread is no
//! background task: `Background::running` does not count it. The file moves aside before it would
//! pass [`ROTATE_AT`]; the one before it goes.
//!
//! A line holds the wall time, the connection's name, the unit's label, the request class, the
//! outcome or the reason it was held, the row count and the duration:
//!
//! ```text
//! 2026-12-02T10:00:00Z GitHub Review_requested visible loaded rows=12 took_ms=340
//! 2026-12-02T10:00:05Z GitHub acme/app visible held:waiting-for-host
//! ```
//!
//! A line never holds a token, a header or a URL: a failure is written as its kind only, and a
//! name or label is cut at a `?`, a web address in it keeps its host only (no scheme, sign-in or
//! path), and its spaces are replaced, so one line stays one record.

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use cv_runtime::lists::{JournalLine, Logged, Reason, Refusal};
use review_core::WallTime;
use review_core::http::Class;
use review_core::listing::ErrorKind;
use time::format_description::well_known::Rfc3339;

/// Lines kept in memory: our number.
pub(crate) const KEPT: usize = 500;
/// The file moves aside before it passes this size: our number.
const ROTATE_AT: u64 = 1024 * 1024;
/// How long the exit waits for the last lines to reach the file: our number. Appending a few
/// lines takes well under it.
const EXIT_WAIT: Duration = Duration::from_millis(200);

pub(crate) struct Journal {
    lines: VecDeque<String>,
    /// To the writer thread; `None` when it could not start (memory keeps the lines).
    writer: Option<Sender<Job>>,
}

/// What the writer thread does, in the order sent.
enum Job {
    Append(Vec<String>),
    /// Answers once every line sent before is written.
    Flush(Sender<()>),
}

impl Journal {
    /// Starts the writer thread for `path`; it ends when the journal is dropped.
    pub(crate) fn new(path: PathBuf) -> Self {
        let file = JournalFile { path, rotate_at: ROTATE_AT };
        let (writer, jobs) = mpsc::channel::<Job>();
        let started = std::thread::Builder::new().name("list-journal".into()).spawn(move || {
            while let Ok(job) = jobs.recv() {
                match job {
                    Job::Append(lines) => {
                        // A full disk or a locked file loses these lines; memory keeps them.
                        let _lost_lines = file.append(&lines);
                    }
                    Job::Flush(done) => {
                        let _waiter_gone = done.send(());
                    }
                }
            }
        });
        Self { lines: VecDeque::new(), writer: started.ok().map(|_| writer) }
    }

    /// Keeps `lines` in memory and hands them to the writer thread, which appends them in order.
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
        if let Some(writer) = &self.writer {
            // Fails only when the thread ended: memory keeps the lines.
            let _lines_kept_in_memory = writer.send(Job::Append(lines));
        }
    }

    /// Waits up to `limit` until the lines written before reached the file; false when the time
    /// ran out first.
    pub(crate) fn flush_within(&self, limit: Duration) -> bool {
        let Some(writer) = &self.writer else {
            return true;
        };
        let (done, flushed) = mpsc::channel();
        if writer.send(Job::Flush(done)).is_err() {
            return true;
        }
        !matches!(flushed.recv_timeout(limit), Err(RecvTimeoutError::Timeout))
    }

    /// The lines in memory, oldest first.
    pub(crate) fn lines(&self) -> impl Iterator<Item = &str> + '_ {
        self.lines.iter().map(String::as_str)
    }
}

impl Drop for Journal {
    /// The app exits: the last lines get [`EXIT_WAIT`] to reach the file; the thread ends with the
    /// channel.
    fn drop(&mut self) {
        let _past_the_wait = self.flush_within(EXIT_WAIT);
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

/// `text` up to a `?`, each web address in it cut to its host, its words joined by `_` (module
/// doc); `-` when nothing is left.
fn clean(text: &str) -> String {
    let kept = text.split('?').next().unwrap_or_default();
    let words: Vec<&str> = kept
        .split_whitespace()
        .map(|word| match word.split_once("://") {
            Some((_, address)) => {
                let authority = address.split('/').next().unwrap_or_default();
                authority.rsplit('@').next().unwrap_or_default()
            }
            None => word,
        })
        .filter(|word| !word.is_empty())
        .collect();
    if words.is_empty() {
        return "-".to_owned();
    }
    words.join("_")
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
        Reason::Held => "held",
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
