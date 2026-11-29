//! The pull request assistant's conversations: one per pull request and agent, kept across
//! restarts so the transcript shows again and the next question continues the CLI's own session.
//! The CLI keeps the conversation itself; this file keeps what the app shows and the session id
//! that resumes it. One file per pull request, under the cache folder: losing it costs the
//! transcript, not the CLI's session. Comment drafts, which earlier versions asked for, are
//! dropped on load: they never show, and the next save leaves them out of the file.
//!
//! The file is read so that a later version's file still loads. A field whose value this version
//! does not know (a turn's end or kind, a chat's model, the agent shown last) takes its default.
//! A conversation this version cannot read at all, one with an agent it does not know or with a
//! shape it cannot read, stays unread: it never shows, the other conversations load, and every
//! save writes it back as it was, so going back to the later version finds it again. It goes only
//! when a conversation with the same agent name is saved or removed in its place. A file that is
//! not JSON, or whose conversations are not a list, is still an error.
//!
//! Each file ages from its last open or save; retention deletes it after
//! [`CHAT_LIMITS`](crate::retention::CHAT_LIMITS) (see `retention`).
//!
//! The app writes a [`ChatsSnapshot`] away from the UI thread, often while an answer streams in.
//! Snapshots are numbered as they are taken, and a write never replaces a later snapshot of the
//! same file: writes that land out of order, or a closing page's last write racing the next
//! page's first, leave the file at the latest state.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use review_core::{AccessMode, AgentKind, ModelChoice};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use super::settings::InstructionsKind;
use super::steps::ChatStep;
use crate::settings::or_default;
use crate::{AppPaths, atomic_file, stable_hash};

/// Numbers the snapshots in the order they are taken, across every store of the process.
static NEXT_SNAPSHOT: AtomicU64 = AtomicU64::new(1);

/// The number of the snapshot each file holds. Held while a file is written, so the check and
/// the write go together; only the background writes take it, never the UI thread.
static WRITTEN: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());

/// Where the conversations live, one file per pull request.
pub fn chats_dir(paths: &AppPaths) -> PathBuf {
    paths.cache_dir().join("assistant")
}

/// Where the detached checkouts the agents read live, one folder per pull request.
pub fn agent_checkouts_dir(paths: &AppPaths) -> PathBuf {
    paths.cache_dir().join("agent-checkouts")
}

/// The conversations of one pull request.
pub struct AssistantChats {
    /// `None` for a store that is never written.
    file: Option<PathBuf>,
    stored: StoredChats,
}

/// The conversations of one pull request as they were when taken, to write on another thread.
pub struct ChatsSnapshot {
    file: Option<PathBuf>,
    stored: StoredChats,
    number: u64,
}

/// The file of a pull request's conversations: `<stable_hash(key)>.json` in `dir`.
pub(crate) fn chat_file(dir: &Path, pull_request_key: &str) -> PathBuf {
    dir.join(format!("{}.json", stable_hash(pull_request_key)))
}

/// The conversations of one file. It stores one `chats` list: the readable conversations, then
/// the unread ones as they were read.
#[derive(Debug, Clone, Default)]
struct StoredChats {
    /// The agent the panel showed last.
    current: Option<AgentKind>,
    chats: Vec<Chat>,
    /// The conversations this version cannot read (see the module doc); never shown.
    unread: Vec<serde_json::Value>,
}

/// The file as it is read: the conversations one value at a time.
#[derive(Default, Deserialize)]
#[serde(default)]
struct StoredFile {
    #[serde(deserialize_with = "or_default")]
    current: Option<AgentKind>,
    chats: Vec<serde_json::Value>,
}

impl StoredChats {
    /// Drops the unread conversations stored under `agent`'s name.
    fn drop_unread(&mut self, agent: AgentKind) {
        let Ok(name) = serde_json::to_value(agent) else { return };
        self.unread.retain(|value| value.get("agent") != Some(&name));
    }
}

impl<'de> Deserialize<'de> for StoredChats {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let file = StoredFile::deserialize(deserializer)?;
        let mut stored = Self { current: file.current, ..Self::default() };
        for value in file.chats {
            match Chat::deserialize(&value) {
                Ok(chat) => stored.chats.push(chat),
                Err(_) => stored.unread.push(value),
            }
        }
        Ok(stored)
    }
}

impl Serialize for StoredChats {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut file = serializer.serialize_struct("StoredChats", 2)?;
        file.serialize_field("current", &self.current)?;
        file.serialize_field("chats", &AllChats(self))?;
        file.end()
    }
}

/// The readable conversations, then the unread ones, as one list.
struct AllChats<'a>(&'a StoredChats);

impl Serialize for AllChats<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let readable = self.0.chats.iter().map(StoredChat::Readable);
        serializer.collect_seq(readable.chain(self.0.unread.iter().map(StoredChat::Unread)))
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum StoredChat<'a> {
    Readable(&'a Chat),
    Unread(&'a serde_json::Value),
}

/// One conversation with one agent.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Chat {
    pub agent: AgentKind,
    /// The default for a model of a shape this version does not know.
    #[serde(deserialize_with = "or_default")]
    pub model: ModelChoice,
    /// The reasoning effort from the next start on, as the CLI names it; `None` is the model's
    /// own. Left out of the file while `None`.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "or_default")]
    pub effort: Option<String>,
    /// The CLI's session id, to continue the conversation.
    pub session_id: Option<String>,
    /// The head commit the agent's checkout is at.
    pub head: Option<String>,
    /// The line of the pull request's review state the agent saw last (in its brief or in a note
    /// before a prompt); `None` in conversations of earlier versions. Left out while `None`.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "or_default")]
    pub state_seen: Option<String>,
    #[serde(deserialize_with = "without_old_drafts")]
    pub turns: Vec<ChatTurn>,
    /// The access mode the agent was last told; `None` is Read only, as in earlier versions.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "or_default")]
    pub access_seen: Option<AccessMode>,
    /// The prompt the conversation started with; `None` in conversations of earlier versions.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "or_default")]
    pub started_with: Option<StartedPrompt>,
}

/// The longest started prompt a chat file keeps, in bytes: our own bound. The instructions part
/// is kept whole beside it (at most [`MAX_INSTRUCTIONS_CHARS`](super::settings::MAX_INSTRUCTIONS_CHARS)).
pub const MAX_STARTED_PROMPT_BYTES: usize = 64 * 1024;

/// The prompt a conversation started with: the whole text for the view, and its instruction part
/// for a resume, which is told the same instructions.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StartedPrompt {
    /// The whole prompt as sent, cut at [`MAX_STARTED_PROMPT_BYTES`].
    #[serde(deserialize_with = "or_default")]
    pub text: String,
    /// The instructions part as sent.
    #[serde(deserialize_with = "or_default")]
    pub instructions: String,
    #[serde(deserialize_with = "or_default")]
    pub access: AccessMode,
    #[serde(deserialize_with = "or_default")]
    pub kind: InstructionsKind,
    /// When it was sent, in Unix milliseconds.
    #[serde(deserialize_with = "or_default")]
    pub at_ms: u64,
}

impl StartedPrompt {
    /// The prompt `text` as sent; past [`MAX_STARTED_PROMPT_BYTES`] it is cut on a char boundary
    /// and ends with a line that says how many characters were left out.
    pub fn new(
        text: &str,
        instructions: &str,
        access: AccessMode,
        kind: InstructionsKind,
        at_ms: u64,
    ) -> Self {
        let mut end = MAX_STARTED_PROMPT_BYTES.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let (kept, rest) = text.split_at(end);
        let text = if rest.is_empty() {
            kept.to_owned()
        } else {
            format!("{kept}\n(cut here: {} more characters were sent)", rest.chars().count())
        };
        Self { text, instructions: instructions.to_owned(), access, kind, at_ms }
    }
}

/// What started a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TurnKind {
    /// The user's question.
    #[default]
    Question,
    /// The checkout moved to new commits and the agent was told.
    Update,
}

/// The stored turns without the comment drafts of earlier versions.
fn without_old_drafts<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ChatTurn>, D::Error> {
    Vec::<serde_json::Value>::deserialize(deserializer)?
        .into_iter()
        .filter(|turn| turn.get("kind").and_then(serde_json::Value::as_str) != Some("Draft"))
        .map(|turn| ChatTurn::deserialize(turn).map_err(de::Error::custom))
        .collect()
}

/// One question and its answer.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatTurn {
    /// A question for a kind this version does not know.
    #[serde(deserialize_with = "or_default")]
    pub kind: TurnKind,
    /// What the user asked, as shown.
    pub question: String,
    /// What was sent: the question with its quoted lines, or the update request.
    pub prompt: String,
    /// Diff lines the question is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<ChatQuote>,
    /// Markdown, as the agent wrote it.
    pub answer: String,
    pub steps: Vec<ChatStep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<ChatUsage>,
    /// [`TurnEnd::Running`] for an end this version does not know, which a loaded chat shows as
    /// cut off by the app closing.
    #[serde(deserialize_with = "or_default")]
    pub end: TurnEnd,
    /// Why the running turn shows no progress; only while the turn runs.
    #[serde(skip)]
    pub stall: Option<Stall>,
}

/// Why the running turn shows no progress; only while the turn runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stall {
    /// The CLI retries its request: attempt `attempt` of `of`, the next in `delay_ms`, as far as
    /// the CLI says, for `reason` in its own words.
    Retrying { attempt: Option<u32>, of: Option<u32>, delay_ms: Option<u64>, reason: String },
    /// The CLI wrote nothing for `seconds`.
    Silent { seconds: u64 },
}

/// Lines of a file the user asked about.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ChatQuote {
    pub path: String,
    /// 1-based, inclusive.
    pub start: u32,
    pub end: u32,
    /// The lines are the base version's (deleted lines).
    pub is_old_side: bool,
    pub text: String,
}

/// Token counts of a turn as the CLI reported them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ChatUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TurnEnd {
    /// Still answering; a turn stored like this was cut off by the app closing.
    #[default]
    Running,
    Done,
    /// The user stopped it.
    Stopped,
    /// The CLI's own message.
    Failed(String),
}

impl AssistantChats {
    /// The conversations of `pull_request_key` (`connection|repository|number`); a missing file
    /// means none. Opening counts as use: the file ages from now.
    pub fn load(dir: &Path, pull_request_key: &str) -> io::Result<Self> {
        let file = chat_file(dir, pull_request_key);
        let stored = match atomic_file::read_json::<StoredChats>(&file)? {
            Some(stored) => {
                atomic_file::mark_used(&file);
                stored
            }
            None => StoredChats::default(),
        };
        Ok(Self { file: Some(file), stored })
    }

    /// A store that is never written, for when the file could not be read.
    pub fn in_memory() -> Self {
        Self { file: None, stored: StoredChats::default() }
    }

    /// The agent shown last, if any conversation was kept.
    pub fn current(&self) -> Option<AgentKind> {
        self.stored.current
    }

    pub fn chat(&self, agent: AgentKind) -> Option<&Chat> {
        self.stored.chats.iter().find(|chat| chat.agent == agent)
    }

    /// Keeps `chat` as its agent's conversation, which becomes the one shown; it replaces an
    /// unread conversation stored under the same agent name.
    pub fn put(&mut self, chat: Chat) {
        self.stored.drop_unread(chat.agent);
        self.stored.current = Some(chat.agent);
        match self.stored.chats.iter_mut().find(|kept| kept.agent == chat.agent) {
            Some(kept) => *kept = chat,
            None => self.stored.chats.push(chat),
        }
    }

    /// Forgets the conversation with `agent` ("New conversation"), also an unread one stored
    /// under its name.
    pub fn remove(&mut self, agent: AgentKind) {
        self.stored.drop_unread(agent);
        self.stored.chats.retain(|chat| chat.agent != agent);
    }

    /// The conversations as they are now, to write with [`ChatsSnapshot::write`].
    pub fn snapshot(&self) -> ChatsSnapshot {
        ChatsSnapshot {
            file: self.file.clone(),
            stored: self.stored.clone(),
            number: NEXT_SNAPSHOT.fetch_add(1, Ordering::Relaxed),
        }
    }
}

impl ChatsSnapshot {
    /// Writes the conversations, unless the file already holds a later snapshot; a snapshot of
    /// an in-memory store writes nothing. Blocks on disk: call it off the UI thread.
    pub fn write(self) -> io::Result<()> {
        let Some(file) = self.file else {
            return Ok(());
        };
        // A write that panicked left no number behind, so the map is still right.
        let mut written = WRITTEN.lock().unwrap_or_else(PoisonError::into_inner);
        if written.get(&file).is_some_and(|&held| held >= self.number) {
            return Ok(());
        }
        atomic_file::write_json(&file, &self.stored)?;
        written.insert(file, self.number);
        Ok(())
    }
}
