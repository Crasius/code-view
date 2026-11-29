# Claude Code shapes written from the docs

These files are not recordings. Each is hand-written after the documented stream-json shapes; the envelope of every line (the `init` line, the `result` line's other fields) comes from the recorded `../turn-text.jsonl` and `../not-signed-in.jsonl`, and only the documented fields differ. Session ids, message ids and texts are invented.

| File | Shape | Source |
|---|---|---|
| `turn-usage-limit.jsonl` | `rate_limit_event` with `rate_limit_info.status` `rejected` and `resets_at`; `assistant` with `error` `rate_limit` | `RateLimitEvent`: https://code.claude.com/docs/en/agent-sdk/python; `SDKAssistantMessage.error`: https://code.claude.com/docs/en/agent-sdk/typescript |
| `turn-model-not-found.jsonl` | `assistant` with `error` `model_not_found` | https://code.claude.com/docs/en/agent-sdk/typescript |
| `turn-context-full.jsonl` | `result` with `terminal_reason` `prompt_too_long` | `SDKResultMessage.terminal_reason`: https://code.claude.com/docs/en/agent-sdk/typescript |
| `turn-unknown-error.jsonl` | `assistant` with an `error` value this version does not map (`server_error`) | https://code.claude.com/docs/en/agent-sdk/typescript |
| `turn-api-retry.jsonl` | `system` with subtype `api_retry` (`attempt`, `max_retries`, `retry_delay_ms`, `error`) | https://code.claude.com/docs/en/headless#handle-api-retries |
| `control-cancel.jsonl` | a `can_use_tool` request, then a `control_cancel_request` with its `request_id`: the CLI withdraws the request. Not recorded | https://code.claude.com/docs/en/agent-sdk/user-input |
| `control-other.jsonl` | a `control_request` of another subtype than `can_use_tool` (`hook_callback`), which Code View does not answer. Not recorded | https://code.claude.com/docs/en/agent-sdk/typescript |

The question to the user (`AskUserQuestion`) is not here: recording J holds it, so it lives in `../asks/` (`../asks/README.md`).

The wire casing of `resets_at` is not documented; the reader also takes `resetsAt`. When a recording of one of these shapes exists, it replaces the file here.
