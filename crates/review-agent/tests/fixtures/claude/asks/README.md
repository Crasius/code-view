# Claude Code's requests to the host, recorded

Copies of two sanitized live recordings of Claude Code 2.1.332 with `--permission-prompt-tool stdio`. Each `*.jsonl` holds the CLI's stdout; each `*.control.jsonl` holds, per request, the request (`request`) and the answer the recording's host wrote to the CLI's stdin (`answer`).

| File | Recording | What it holds |
|---|---|---|
| `approvals.jsonl`, `approvals.control.jsonl` | I | A turn that asks to write a new file (`Write`, allowed) and to run `git tag` (`Bash`, denied with "Not now."), each a `can_use_tool` request with `permission_suggestions` (`setMode`, `addRules`) |
| `question.jsonl`, `question.control.jsonl` | J (with `--permission-mode auto --setting-sources user`) | The `AskUserQuestion` request and its accepted answer (`updatedInput` with `questions` and `answers`) |

## Edits against the recordings

- The sanitizer numbered ids per file, so the stream's requests and the control file's carried different ids for the same tool call. In each control file the `request_id` of every request and answer is set to the stream's id of the same call: `uuid-1` became `uuid-55` (Write) and `uuid-2` became `uuid-84` (Bash) in recording I, `uuid-1` became `uuid-65` in recording J. A test can then compare whole lines.
- Every `stream_event` line is cut from the streams.
- The `system/init` line's `tools` list keeps only the built-in tools; `mcp_servers`, `slash_commands`, `terminal_slash_commands`, `skills`, `agents` and `plugins` are empty lists, and `memory_paths` is gone: they named the recording user's own setup.
- `question.jsonl` keeps only the request line of recording J; the rest of that turn is the same shape as `approvals.jsonl`.
- In recording I the init line reports `permissionMode` `default` (it ran without `--permission-mode auto`); the copy keeps it.

Both copies were checked for the user's folder name, the project's folder names, e-mail addresses, `mcp__` and every name cut from the init lists, and the keys `organization`, `account`, `email` and `token`: no hit.
