# What would catch a regression here?

Use the project rules for the changed stack, the actual dependency graph and the pipeline as evidence. Run the relevant tools directly or use a project runner where it saves work. A documentation fix and a shared build change need different evidence.

Check the public history with `sh .agents/hooks/check-publish.sh` after committing. Exercise changes to that check with `sh .agents/hooks/publish-selftest.sh`. See [GitHub contributions](../rules/git-flow.md) and [Rust scope](../rules/rust-build.md).

## Find the affected inputs

- For branch coverage, compare from the merge base of the actual target. `git diff --name-only --no-renames <base>...HEAD` includes both sides of moves. Include staged and unstaged work and new files locally. A missing base, failed diff or unexplained empty selection proves nothing.
- During iteration, reuse a green result only for unchanged inputs and configuration. Failed, skipped and unselected checks remain unproven. Include affected dependents before integration. Shared build files, lockfiles, toolchains and check changes can widen the scope to an entire stack.
- Use the machine's resource guard for heavy jobs where configured. For a trusted `CHECK_WRAPPER` command prefix in a POSIX login shell, `$CHECK_WRAPPER <program> <args>` runs that program under the guard. Preserve the exit code and logs. A pause can invalidate a timing run. Retry only when the interruption explains the result.
- Collect independent failures together. Verify the intended tests actually ran and the expected artifacts came from this build. Show changed behavior in the environment where it matters. A slow check merits narrower scope or better reuse.

## Repository evidence

| Question | Available evidence |
|---|---|
| Did the change pick up junk, oversized files or budget and adapter violations? | `sh .agents/hooks/repo-check.sh` covers the tree. For a focused pass add `--files <list> --base <rev>` with one repo-relative path per line, deletions included. |
| Did a credential enter the index or branch? | `gitleaks git --staged --redact` for staged changes, `gitleaks git --redact --log-opts="<base>..HEAD" .` for committed work. A missing scanner leaves this open until CI or equivalent evidence covers it. |
| Does the hook itself work? | Pipe `{"tool_input":{"command":"git push origin topic"}}` into `sh .agents/hooks/pre-shell.sh`. Expect one advisory JSON object, exit 0. Substitute `git commit --amend` to probe rejection, exit 2 with no context. These are input strings only. |

Use [execution guidance](../rules/execution.md) for logs and shared machine limits. For a pipeline-only failure compare environment, scope and inputs against [CI](../rules/ci.md).
