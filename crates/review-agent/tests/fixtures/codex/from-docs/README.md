# Codex shapes written from the protocol source

These files are not recordings. Each is hand-written on the envelope of the recorded `../turn-not-signed-in.jsonl` (the `turn/start` answer, `turn/started`, the user message, the `error` notification and `turn/completed`); only `error.message` and `error.codexErrorInfo` differ. Thread ids, turn ids and texts are invented.

| File | Shape |
|---|---|
| `turn-usage-limit.jsonl` | `turn/completed` with `status` `failed` and `codexErrorInfo` `usageLimitExceeded`, after an `error` notification with `willRetry` false |
| `turn-context-full.jsonl` | `turn/completed` with `status` `failed` and `codexErrorInfo` `contextWindowExceeded` |

Source of the value names: the `CodexErrorInfo` enum, camelCase, in https://raw.githubusercontent.com/openai/codex/main/codex-rs/app-server-protocol/src/protocol/v2/shared.rs (`main`, read on 2026-11-28); the `error` notification and its `willRetry` in https://raw.githubusercontent.com/openai/codex/main/codex-rs/app-server-protocol/src/protocol/v2/notification.rs. The message texts are invented. Which Codex version first sent each value is not checked yet. When a recording of one of these shapes exists, it replaces the file here.
