#!/bin/sh
# pre-shell: the one PreToolUse hook for a shell call (Claude Code Bash and PowerShell, Codex Bash).
#
# It reads the payload once and runs each shell check as a function in this process. The toolkit ships one
# check, history-guard.sh. A project adds a check the same way: a file that defines a function and runs
# alone only when HOOKS_SOURCED is empty. Source the file below and call the function with the payload.
# Each check keeps its own fast path, rules and messages; it starts processes only when its fast path matches.
# Why: one registration per check costs at least one process start per check on every shell call, and every
# process start in Git Bash leaks kernel memory on Windows (git-for-windows#6471).
#
# Contract:
#   - POSIX sh only. The registration starts it with sh, or sources it in the checkout root.
#   - A deny wins: when one check denies (status 2), the exit is 2 with each deny message on stderr, also
#     when a later check fails. Otherwise emit at most one context object and exit 0.

set -u
case $0 in
  *pre-shell.sh) hooks_dir=${0%pre-shell.sh}; hooks_dir=${hooks_dir%[/\\]}; [ -n "$hooks_dir" ] || hooks_dir=. ;;
  *) hooks_dir=.agents/hooks ;;
esac
HOOKS_SOURCED=1
. "$hooks_dir/history-guard.sh"

payload=$(cat 2>/dev/null) || exit 0
denied=
trap '[ -z "$denied" ] || exit 2' EXIT
history_guard "$payload"
[ $? -ne 2 ] || denied=1
[ -z "$denied" ] || exit 2

# PreToolUse cannot know the result. Give the next turn a question about the live request
# without assuming the command succeeded, creating a request or choosing a client.
# Only fixed text goes into the reminder. No shell argument can become an instruction.
context=
# shell_events contains only parser constants, never input. The advice has no side effects.
for event in $shell_events; do
  case $event in
    start) hint='Is this an isolated checkout of the intended base? Check for overlapping work and reusable build output. See .agents/guides/workspace.md.' ;;
    check) hint='What changed since the last green result? Scope checks to affected consumers and shared inputs. Respect host limits and verify what actually ran. See .agents/guides/checks.md.' ;;
    commit)
      hint='Check the intended paths, secrets and evidence for the affected behavior. See .agents/guides/checks.md.'
      if [ -n "$protected" ]; then
        hint="$hint For a PR/MR, plan real captures and review decisions with .agents/skills/git-mr-description/SKILL.md."
      fi ;;
    push|publish)
      if [ "$event" = push ]; then
        hint='If the push succeeds and this branch has an open PR/MR, check it now, even a draft.'
      else
        hint='If publication succeeds, verify the published result.'
      fi
      hint="$hint Compare the live title, description and screenshots with the full branch diff. If scope changed, reframe the title, explain each decision and refresh real captures. Preserve human edits. See .agents/skills/git-mr-description/SKILL.md and .agents/guides/delivery.md." ;;
    integrate) hint='Check merge authority, holds, approvals and green CI for the exact head. After confirmed merge, refresh the owner checkout with its edits, release the preview and clean up task files, branch and redundant worktree. See .agents/guides/delivery.md.' ;;
    sync) hint='Recheck inputs affected by the new base. If the task merged into its target, verify delivery, refresh the owner checkout with its edits and clean up task files, branch and redundant worktree. See .agents/guides/delivery.md.' ;;
    tidy) hint='Is the exact tip integrated or explicitly abandoned? Check ignored files, junctions and active users. Remove disposable task data and avoid duplicate idle copies. See .agents/guides/workspace.md.' ;;
    *) continue ;;
  esac
  case $event in check) hint="$hint See .agents/rules/rust-build.md for local scope." ;; esac
  case $event in commit|push) hint="$hint Verify public history with .agents/hooks/check-publish.sh and review the diff for private details before mirroring." ;; esac
  context="${context:+$context\n}$hint"
done

[ -z "$context" ] || printf '{"hookSpecificOutput":{"hookEventName":"PreToolUse","additionalContext":"%s"}}\n' "$context"
exit 0
