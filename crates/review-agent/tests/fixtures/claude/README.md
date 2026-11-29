# Claude Code recordings

The files listed here are recorded streams of Claude Code 2.1.332 (`claude -p --output-format stream-json --verbose --include-partial-messages`, `--model haiku`, `--permission-mode auto`), copied from the sanitized live probes: paths point into `C:/work/repo`, ids are renumbered (`toolu-1`, `uuid-3`, `msg-2`), hook output and skill bodies are redacted. The older files beside them (`turn-*.jsonl`, `initialize.jsonl`, `not-signed-in.jsonl`) are trimmed recordings of Claude Code 2.1.304; `from-docs/` holds shapes written after the documentation (`from-docs/README.md`).

| File | Recording | What it shows |
|---|---|---|
| `auto-tools.jsonl` | B | Bash, Glob, Write and Read calls with their results (`stdout`, `filenames`, a created file, `file` lines) |
| `auto-push.jsonl` | H | `git push` run through Bash in Auto, with its output |
| `refusals.jsonl` | G | a Write and a Bash call refused locally: `system/permission_denied` with `message`, then an `is_error` result with `permission_decision.decision` `reject` |
| `sub-agent.jsonl` | D | an `Agent` call, the sub-agent's own Glob and Read calls (`parent_tool_use_id`), its `SubagentHandback` call and the report in the `Agent` result's `handbackReport` |

Cut from every copy, the rest kept line for line:

- every `stream_event` line (these files do not test streaming);
- every `system/commands_changed` line (it lists the recording user's own skills and commands);
- in the `system/init` line: `tools` down to Claude Code's built-in tools (`Task`, `Bash`, `Edit`, `Glob`, `Grep`, `NotebookEdit`, `PowerShell`, `Read`, `SendMessage`, `TaskStop`, `ToolSearch`, `WebFetch`, `WebSearch`, `Write`), `agents` down to `general-purpose`, `Explore` and `Plan`, and `mcp_servers`, `slash_commands`, `skills`, `plugins` and `memory_paths` emptied.

Each copy was searched for the recording user's folder name, the project folder names, e-mail addresses, `mcp__` tool names, every name cut from the init lists and the keys `organization`, `account`, `email` and `token`; none is left (the only `token` hits are token counts).
