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
case $mr_event in
  commit)
    if [ -f "$hooks_dir/../../.gitlab-ci.yml" ] || [ -d "$hooks_dir/../../.github" ]; then
      context='For a PR/MR, read .agents/skills/git-mr-description/SKILL.md. Which decisions need explanation and which changes need real screenshots?'
    fi ;;
  push|publish)
    if [ "$mr_event" = push ]; then
      context='If the push succeeds and the branch has an open PR/MR (even a draft), check it now.'
    else
      context='If the PR/MR edit or creation succeeds, verify the published result.'
    fi
    context="$context Compare the live title, description and screenshots with the full branch diff. What would a reviewer miss? If the scope changed, reframe the title and give each decision room. Show changed workflows with real captures. Update only what needs it. See .agents/skills/git-mr-description/SKILL.md." ;;
esac

[ -z "$context" ] || printf '{"hookSpecificOutput":{"hookEventName":"PreToolUse","additionalContext":"%s"}}\n' "$context"
exit 0
