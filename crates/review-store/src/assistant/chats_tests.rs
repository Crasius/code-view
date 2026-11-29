//! The conversations on disk: they survive a restart, load what this version can read and keep
//! the rest unchanged, and writes landing out of order leave the latest state.

use review_core::{AccessMode, AgentKind, ModelChoice};

use super::chats::{
    AssistantChats, Chat, ChatQuote, ChatTurn, ChatUsage, MAX_STARTED_PROMPT_BYTES, StartedPrompt,
    TurnEnd, TurnKind, chat_file,
};
use super::settings::InstructionsKind;
use super::steps::{AskOutcome, ChatStep, ChatStepKind};
use crate::stable_hash;
use crate::test_support::TestDir;

fn chat(agent: AgentKind) -> Chat {
    Chat {
        agent,
        model: ModelChoice::Named("claude-haiku-5-5".into()),
        effort: None,
        session_id: Some("s-1".into()),
        head: Some("a".repeat(40)),
        state_seen: None,
        turns: vec![ChatTurn {
            kind: TurnKind::Question,
            question: "What changed?".into(),
            prompt: "About src/a.rs …

What changed?"
                .into(),
            quote: Some(ChatQuote {
                path: "src/a.rs".into(),
                start: 3,
                end: 4,
                is_old_side: false,
                text: "let a = 1;\nlet b = 2;".into(),
            }),
            answer: "See `src/a.rs:3`.".into(),
            steps: vec![ChatStep {
                tool: "Read".into(),
                detail: "src/a.rs".into(),
                kind: Some(ChatStepKind::Read),
                duration_ms: Some(1_250),
                is_failed: true,
                ..ChatStep::default()
            }],
            usage: Some(ChatUsage { input: 10, output: 5, cache_read: 900, cache_write: 0 }),
            end: TurnEnd::Failed("rate limited".into()),
            stall: None,
        }],
        access_seen: None,
        started_with: None,
    }
}

#[test]
fn conversations_survive_a_restart_per_agent() {
    let temp = TestDir::new("assistant-chats");
    let mut chats = AssistantChats::load(temp.path(), "gh|acme/widgets|7").unwrap();
    assert_eq!(chats.current(), None, "a missing file means no conversation");
    chats.put(chat(AgentKind::Codex));
    chats.put(chat(AgentKind::Claude));
    chats.snapshot().write().unwrap();

    let mut loaded = AssistantChats::load(temp.path(), "gh|acme/widgets|7").unwrap();
    assert_eq!(loaded.current(), Some(AgentKind::Claude), "the agent put last shows");
    assert_eq!(loaded.chat(AgentKind::Claude), Some(&chat(AgentKind::Claude)));
    assert_eq!(loaded.chat(AgentKind::Codex), Some(&chat(AgentKind::Codex)));
    loaded.remove(AgentKind::Codex);
    assert_eq!(loaded.chat(AgentKind::Codex), None);
    let other = AssistantChats::load(temp.path(), "gh|acme/widgets|8").unwrap();
    assert_eq!(other.current(), None, "each pull request has its own file");
}

#[test]
fn a_corrupt_file_is_an_error_and_fields_added_later_default() {
    let temp = TestDir::new("assistant-chats-corrupt");
    let key = "gh|acme/widgets|7";
    let file = temp.path().join(format!("{}.json", stable_hash(key)));
    std::fs::write(&file, b"{ not json").unwrap();
    assert!(AssistantChats::load(temp.path(), key).is_err());
    let older = br#"{"chats":[{"agent":"Codex","turns":[
        {"question":"Why?","steps":[{"tool":"Read","detail":"src/a.rs"}]}]}]}"#;
    std::fs::write(&file, older).unwrap();
    let loaded = AssistantChats::load(temp.path(), key).unwrap();
    let chat = loaded.chat(AgentKind::Codex).unwrap();
    assert_eq!(chat.model, ModelChoice::Fastest);
    assert_eq!(chat.turns[0].end, TurnEnd::Running);
    let step = ChatStep { tool: "Read".into(), detail: "src/a.rs".into(), ..ChatStep::default() };
    assert_eq!(chat.turns[0].steps, [step], "a step without kind, duration or outcome");

    let thought = ChatStep {
        kind: Some(ChatStepKind::Thinking),
        duration_ms: Some(6_000),
        thinking: "The parser branches on the first byte.".into(),
        ..ChatStep::default()
    };
    let saved = serde_json::to_string(&thought).unwrap();
    assert_eq!(saved, r#"{"tool":"","detail":"","kind":"thinking","duration_ms":6000}"#);
}

/// Every kind name a chat file holds loads, and a save writes it back unchanged; an empty, an
/// unknown or a missing kind loads as none and is left out of the file.
#[test]
fn step_kinds_load_and_save_under_their_stored_names() {
    use ChatStepKind::{Agent, Edit, Other, Read, Run, Search, Thinking};
    let temp = TestDir::new("assistant-chats-kinds");
    let key = "gh|acme/widgets|7";
    let file = temp.path().join(format!("{}.json", stable_hash(key)));
    let named = ["thinking", "read", "search", "run", "edit", "other", "agent"];
    let steps: Vec<String> = named
        .iter()
        .map(|name| format!(r#"{{"tool":"","detail":"","kind":"{name}"}}"#))
        .chain([
            r#"{"tool":"","detail":"","kind":""}"#.to_owned(),
            r#"{"tool":"","detail":"","kind":"teleport"}"#.to_owned(),
            r#"{"tool":"","detail":""}"#.to_owned(),
        ])
        .collect();
    let json = format!(
        r#"{{"chats":[{{"agent":"Claude","turns":[{{"steps":[{}]}}]}}]}}"#,
        steps.join(",")
    );
    std::fs::write(&file, json).unwrap();

    let loaded = AssistantChats::load(temp.path(), key).unwrap();
    let kinds: Vec<Option<ChatStepKind>> = loaded.chat(AgentKind::Claude).unwrap().turns[0]
        .steps
        .iter()
        .map(|step| step.kind)
        .collect();
    let known = [Thinking, Read, Search, Run, Edit, Other, Agent].map(Some);
    assert_eq!(kinds, [known.as_slice(), &[None, None, None]].concat());

    loaded.snapshot().write().unwrap();
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let written: Vec<Option<&str>> = saved["chats"][0]["turns"][0]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step.get("kind").map(|kind| kind.as_str().unwrap()))
        .collect();
    let expected: Vec<Option<&str>> =
        named.iter().copied().map(Some).chain([None, None, None]).collect();
    assert_eq!(written, expected);
}

/// Comment drafts of earlier versions neither show nor stay in the file.
#[test]
fn old_comment_drafts_are_dropped_on_load() {
    let temp = TestDir::new("assistant-chats-drafts");
    let key = "gh|acme/widgets|7";
    let file = temp.path().join(format!("{}.json", stable_hash(key)));
    let turns = r#"[
        {"kind":"Question","question":"Why?","answer":"Because."},
        {"kind":"Draft","question":"Draft a review comment from this answer","answer":"Nit."},
        {"kind":"Question","question":"And then?","answer":"Done."}
    ]"#;
    let json = format!(r#"{{"chats":[{{"agent":"Claude","turns":{turns}}}]}}"#);
    std::fs::write(&file, json).unwrap();
    let loaded = AssistantChats::load(temp.path(), key).unwrap();
    let questions: Vec<&str> = loaded
        .chat(AgentKind::Claude)
        .unwrap()
        .turns
        .iter()
        .map(|turn| turn.question.as_str())
        .collect();
    assert_eq!(questions, ["Why?", "And then?"]);
    loaded.snapshot().write().unwrap();
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(!saved.contains("Draft"), "{saved}");
}

fn answers(chats: &AssistantChats) -> Vec<&str> {
    let chat = chats.chat(AgentKind::Claude).unwrap();
    chat.turns.iter().map(|turn| turn.answer.as_str()).collect()
}

/// Writes landing out of order, also a closing page's last one landing after the next page's
/// first, leave the file at the snapshot taken last.
#[test]
fn a_snapshot_never_replaces_a_later_one_on_disk() {
    let temp = TestDir::new("assistant-chats-order");
    let key = "gh|acme/widgets|7";
    let mut closing = AssistantChats::load(temp.path(), key).unwrap();
    let mut conversation = chat(AgentKind::Claude);
    conversation.turns[0].answer = "Partial".into();
    closing.put(conversation.clone());
    let partial = closing.snapshot();
    conversation.turns[0].answer = "Whole".into();
    closing.put(conversation.clone());
    let whole = closing.snapshot();
    let last_of_closing = closing.snapshot();
    let mut next = AssistantChats::load(temp.path(), key).unwrap();
    conversation.turns[0].answer = "Next page".into();
    next.put(conversation);
    let next_page = next.snapshot();

    whole.write().unwrap();
    partial.write().unwrap();
    let loaded = AssistantChats::load(temp.path(), key).unwrap();
    assert_eq!(answers(&loaded), ["Whole"], "the earlier snapshot landed last");
    next_page.write().unwrap();
    last_of_closing.write().unwrap();
    let loaded = AssistantChats::load(temp.path(), key).unwrap();
    assert_eq!(answers(&loaded), ["Next page"], "the closed page's write landed last");
}

/// The file as saved, as a JSON value.
fn saved(file: &std::path::Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
}

/// A chat file exactly as 0.1.5 wrote it: a Codex chat after an update, the Claude chat of
/// [`chat`], and Claude shown last.
const FILE_OF_0_1_5: &str = r#"{"current":"Claude","chats":[
    {"agent":"Codex","model":"Fastest","session_id":null,"head":null,"turns":[
        {"kind":"Update","question":"","prompt":"The branch moved.","answer":"Noted.",
         "steps":[],"end":"Done"}]},
    {"agent":"Claude","model":{"Named":"claude-haiku-5-5"},"session_id":"s-1",
     "head":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","turns":[
        {"kind":"Question","question":"What changed?","prompt":"About src/a.rs …\n\nWhat changed?",
         "quote":{"path":"src/a.rs","start":3,"end":4,"is_old_side":false,
                  "text":"let a = 1;\nlet b = 2;"},
         "answer":"See `src/a.rs:3`.",
         "steps":[{"tool":"Read","detail":"src/a.rs","kind":"read","duration_ms":1250,
                   "is_failed":true}],
         "usage":{"input":10,"output":5,"cache_read":900,"cache_write":0},
         "end":{"Failed":"rate limited"}}]}]}"#;

#[test]
fn a_file_of_0_1_5_reads_as_before_and_writes_back_the_same_json() {
    let temp = TestDir::new("assistant-chats-0-1-5");
    let key = "gh|acme/widgets|7";
    let file = chat_file(temp.path(), key);
    std::fs::write(&file, FILE_OF_0_1_5).unwrap();

    let loaded = AssistantChats::load(temp.path(), key).unwrap();
    assert_eq!(loaded.current(), Some(AgentKind::Claude));
    let update = ChatTurn {
        kind: TurnKind::Update,
        prompt: "The branch moved.".into(),
        answer: "Noted.".into(),
        end: TurnEnd::Done,
        ..ChatTurn::default()
    };
    let codex = Chat { agent: AgentKind::Codex, turns: vec![update], ..Chat::default() };
    assert_eq!(loaded.chat(AgentKind::Codex), Some(&codex));
    assert_eq!(loaded.chat(AgentKind::Claude), Some(&chat(AgentKind::Claude)));

    loaded.snapshot().write().unwrap();
    let expected: serde_json::Value = serde_json::from_str(FILE_OF_0_1_5).unwrap();
    assert_eq!(saved(&file), expected);
}

/// A conversation without an effort and a seen state (0.1.5 and the build before them) reads
/// with neither; one with both keeps them through a save.
#[test]
fn the_effort_and_the_state_seen_default_and_survive_a_save() {
    let temp = TestDir::new("assistant-chats-effort");
    let key = "gh|acme/widgets|7";
    std::fs::write(chat_file(temp.path(), key), FILE_OF_0_1_5).unwrap();
    let mut loaded = AssistantChats::load(temp.path(), key).unwrap();
    let claude = loaded.chat(AgentKind::Claude).unwrap().clone();
    assert_eq!((claude.effort.as_deref(), claude.state_seen.as_deref()), (None, None));

    let seen = "Draft: no. Merge status: mergeable.";
    let chosen = Chat { effort: Some("high".into()), state_seen: Some(seen.into()), ..claude };
    loaded.put(chosen.clone());
    loaded.snapshot().write().unwrap();
    let file = saved(&chat_file(temp.path(), key));
    let stored = file["chats"].as_array().unwrap().iter().find(|chat| chat["agent"] == "Claude");
    let stored = stored.unwrap();
    assert_eq!(
        (stored["effort"].as_str(), stored["state_seen"].as_str()),
        (Some("high"), Some(seen))
    );
    let reloaded = AssistantChats::load(temp.path(), key).unwrap();
    assert_eq!(reloaded.chat(AgentKind::Claude), Some(&chosen));
}

/// A turn's end or kind, or a chat's model, of a later version takes its default alone; the rest
/// of the turn stays. An agent shown last that this version does not know means none.
#[test]
fn values_this_version_does_not_know_default_one_field_at_a_time() {
    let temp = TestDir::new("assistant-chats-unknown-values");
    let key = "gh|acme/widgets|7";
    let json = r#"{"current":"Gemini","chats":[{"agent":"Claude","model":{"Local":{"path":"m"}},
        "session_id":"s-1","turns":[
            {"kind":"Summary","question":"A?","answer":"A.","end":"Done"},
            {"kind":"Update","question":"B?","answer":"B.","end":{"Paused":{"until":5}}}]}]}"#;
    std::fs::write(chat_file(temp.path(), key), json).unwrap();

    let loaded = AssistantChats::load(temp.path(), key).unwrap();
    assert_eq!(loaded.current(), None, "an unknown agent shown last");
    let chat = loaded.chat(AgentKind::Claude).unwrap();
    assert_eq!(chat.model, ModelChoice::Fastest, "an unknown model shape");
    assert_eq!(chat.session_id.as_deref(), Some("s-1"));
    let unknown_kind = ChatTurn {
        kind: TurnKind::Question,
        question: "A?".into(),
        answer: "A.".into(),
        end: TurnEnd::Done,
        ..ChatTurn::default()
    };
    let unknown_end = ChatTurn {
        kind: TurnKind::Update,
        question: "B?".into(),
        answer: "B.".into(),
        end: TurnEnd::Running,
        ..ChatTurn::default()
    };
    assert_eq!(chat.turns, [unknown_kind, unknown_end]);
}

/// A later version's agent never shows, and every save writes its conversation back unchanged.
#[test]
fn a_chat_of_an_unknown_agent_stays_in_the_file_unchanged() {
    let temp = TestDir::new("assistant-chats-unknown-agent");
    let key = "gh|acme/widgets|7";
    let file = chat_file(temp.path(), key);
    let gemini = serde_json::json!({
        "agent": "Gemini",
        "model": "gemini-4",
        "turns": [{"question": "Hi", "future": {"nested": [1, 2.5, null]}}],
        "extra": true
    });
    let readable = serde_json::to_value(chat(AgentKind::Claude)).unwrap();
    let json = serde_json::json!({"current": "Claude", "chats": [gemini, readable]});
    std::fs::write(&file, json.to_string()).unwrap();

    let mut loaded = AssistantChats::load(temp.path(), key).unwrap();
    assert_eq!(loaded.chat(AgentKind::Claude), Some(&chat(AgentKind::Claude)));
    assert_eq!(loaded.chat(AgentKind::Codex), None);
    let mut answered = chat(AgentKind::Claude);
    answered.turns[0].answer = "Answered again.".into();
    loaded.put(answered.clone());
    loaded.snapshot().write().unwrap();

    let chats = saved(&file)["chats"].as_array().unwrap().clone();
    assert_eq!(chats, [serde_json::to_value(answered).unwrap(), gemini]);
}

/// A known agent's conversation in a shape this version cannot read stays unread and kept until
/// a conversation with that agent is saved or removed in its place.
#[test]
fn a_broken_chat_of_a_known_agent_stays_until_replaced_or_removed() {
    let temp = TestDir::new("assistant-chats-broken");
    let key = "gh|acme/widgets|7";
    let file = chat_file(temp.path(), key);
    let broken = serde_json::json!({"agent": "Codex", "turns": "not a list"});
    let readable = serde_json::to_value(chat(AgentKind::Claude)).unwrap();
    let json = serde_json::json!({"current": "Codex", "chats": [readable, broken]}).to_string();
    std::fs::write(&file, &json).unwrap();

    let mut loaded = AssistantChats::load(temp.path(), key).unwrap();
    assert_eq!(loaded.chat(AgentKind::Codex), None, "never shown");
    loaded.snapshot().write().unwrap();
    assert_eq!(saved(&file)["chats"][1], broken, "kept on a save");
    loaded.put(chat(AgentKind::Codex));
    loaded.snapshot().write().unwrap();
    let chats = saved(&file)["chats"].as_array().unwrap().clone();
    let codex = serde_json::to_value(chat(AgentKind::Codex)).unwrap();
    assert_eq!(chats, [readable.clone(), codex], "the new conversation replaces it");

    std::fs::write(&file, &json).unwrap();
    let mut loaded = AssistantChats::load(temp.path(), key).unwrap();
    loaded.remove(AgentKind::Codex);
    loaded.snapshot().write().unwrap();
    assert_eq!(saved(&file)["chats"].as_array().unwrap(), &[readable], "removed with it");
}

/// A conversation as the build before the access modes writes it: an effort, a seen state and a
/// failed step.
const FILE_OF_MAIN: &str = r#"{"current":"Claude","chats":[
    {"agent":"Claude","model":"Fastest","effort":"high","session_id":"s-1","head":null,
     "state_seen":"Draft: no.","turns":[
        {"kind":"Question","question":"Why?","prompt":"Why?","answer":"Because.",
         "steps":[{"tool":"Bash","detail":"git log","kind":"run","duration_ms":40,
                   "is_failed":true}],"end":"Done"}]}]}"#;

#[test]
fn a_file_without_the_new_fields_loads_them_at_their_defaults_and_writes_back_the_same_json() {
    let temp = TestDir::new("assistant-chats-main");
    let key = "gh|acme/widgets|7";
    let file = chat_file(temp.path(), key);
    for json in [FILE_OF_0_1_5, FILE_OF_MAIN] {
        std::fs::write(&file, json).unwrap();
        let loaded = AssistantChats::load(temp.path(), key).unwrap();
        let claude = loaded.chat(AgentKind::Claude).unwrap();
        assert_eq!((claude.access_seen, claude.started_with.as_ref()), (None, None));
        let step = &claude.turns[0].steps[0];
        let bare = ChatStep {
            tool: step.tool.clone(),
            detail: step.detail.clone(),
            kind: step.kind,
            duration_ms: step.duration_ms,
            is_failed: step.is_failed,
            ..ChatStep::default()
        };
        assert_eq!(step, &bare, "every new step field at its default");
        loaded.snapshot().write().unwrap();
        let expected: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(saved(&file), expected);
    }
}

/// Every new field of a conversation and of a step survives a save; the waiting state does not.
#[test]
fn the_new_fields_survive_a_save() {
    let temp = TestDir::new("assistant-chats-new-fields");
    let key = "gh|acme/widgets|7";
    let mut conversation = chat(AgentKind::Claude);
    conversation.access_seen = Some(AccessMode::Auto);
    conversation.started_with = Some(StartedPrompt::new(
        "Instructions.\n\n## This session",
        "Instructions.",
        AccessMode::Auto,
        InstructionsKind::Edited,
        1_795_010_400_000,
    ));
    let step = ChatStep {
        tool: "Bash".into(),
        detail: "cargo test".into(),
        kind: Some(ChatStepKind::Run),
        input: "cargo test -p review-store".into(),
        purpose: "Run the store's tests".into(),
        exit_code: Some(101),
        added: Some(3),
        removed: Some(1),
        parent: Some(0),
        refused: Some("Not in Read only.".into()),
        asked: Some(AskOutcome::Denied("Not now.".into())),
        is_notice: true,
        ..ChatStep::default()
    };
    conversation.turns[0].steps =
        vec![step.clone(), ChatStep { asked: Some(AskOutcome::Unanswered), ..step }];
    let mut chats = AssistantChats::load(temp.path(), key).unwrap();
    let mut waiting = conversation.clone();
    waiting.turns[0].steps[0].is_waiting = true;
    waiting.turns[0].steps[0].waiting_title = Some("Claude Code asks to run a command".into());
    chats.put(waiting);
    chats.snapshot().write().unwrap();
    let loaded = AssistantChats::load(temp.path(), key).unwrap();
    assert_eq!(loaded.chat(AgentKind::Claude), Some(&conversation));
    let stored = &saved(&chat_file(temp.path(), key))["chats"][0];
    assert_eq!(stored["access_seen"], "auto");
    assert_eq!(stored["started_with"]["kind"], "edited");
    assert_eq!(stored["turns"][0]["steps"][1]["asked"], "unanswered");
}

/// A started prompt of a type this version cannot read reads as none and keeps the conversation.
#[test]
fn a_started_prompt_of_the_wrong_type_keeps_the_conversation() {
    let temp = TestDir::new("assistant-chats-started-odd");
    let key = "gh|acme/widgets|7";
    let json = r#"{"chats":[{"agent":"Claude","session_id":"s-1","started_with":7,
        "access_seen":"full","turns":[{"question":"Why?","answer":"Because.","end":"Done"}]}]}"#;
    std::fs::write(chat_file(temp.path(), key), json).unwrap();
    let loaded = AssistantChats::load(temp.path(), key).unwrap();
    let claude = loaded.chat(AgentKind::Claude).expect("the conversation stays");
    assert_eq!((claude.started_with.as_ref(), claude.access_seen), (None, None));
    assert_eq!(claude.session_id.as_deref(), Some("s-1"));
    assert_eq!(claude.turns.len(), 1);
}

/// A started prompt over the bound is cut on a char boundary and says how much was left out.
#[test]
fn an_over_long_started_prompt_is_cut_with_a_marker() {
    let short = StartedPrompt::new("Short.", "", AccessMode::ReadOnly, InstructionsKind::Empty, 0);
    assert_eq!(short.text, "Short.");
    let long = format!("{}é{}", "a".repeat(MAX_STARTED_PROMPT_BYTES - 1), "b".repeat(9));
    let cut = StartedPrompt::new(&long, "", AccessMode::ReadOnly, InstructionsKind::Default, 0);
    let kept = "a".repeat(MAX_STARTED_PROMPT_BYTES - 1);
    assert_eq!(cut.text, format!("{kept}\n(cut here: 10 more characters were sent)"));
}
