#!/bin/sh
# repo-check: repository hygiene gate. Prints one line per finding.
# Exit 0 = clean, 1 = findings.
#   1. Untracked, not-ignored junk files outside tmp/ and runtime/ (screenshots, logs, merge leftovers).
#      Why: they get swept into a commit or hide in the tree. Keep captures in tmp/.
#   2. Tracked files with secret-like names. Why: a committed secret stays in history.
#   3. Tracked files over 20 MB. Why: a large file in history bloats every clone for good.
#   4. Every .agents/hooks/check-*.sh (0 = ok, 1 = finding), such as check-budgets.sh.
# Options: --files <list> (changed paths, one per line) and --base <rev> reach the checks as REPO_CHECK_FILES and
# REPO_CHECK_BASE, so a check can scope itself to the change. Without --files a check covers the whole tree.
# Time budget (our own numbers): the whole run 20 s, one check 10 s, since it runs as the `repo` step of check.sh,
# the gate in land included. The run prints its duration; a run or a check over budget prints a BUDGET line. A BUDGET
# line does not change the exit code, but it is a defect (rule change-loop): scope that check to the changed files or
# move it to CI.
# POSIX sh; works from any directory inside the repository.

root=$(git rev-parse --show-toplevel 2>/dev/null) || {
  echo "repo-check: not inside a git work tree"
  exit 1
}
cd "$root" || exit 1
while [ $# -gt 0 ]; do
  case $1 in
    --files) REPO_CHECK_FILES=$2 ;;
    --base) REPO_CHECK_BASE=$2 ;;
    *) echo "usage: repo-check.sh [--files <list>] [--base <rev>]"; exit 1 ;;
  esac
  shift 2 || exit 1
done
export REPO_CHECK_FILES REPO_CHECK_BASE
found=0
budget=20
share=10
# CLOCK: a time in whole seconds, for differences only. bash counts them in SECONDS; another shell starts date.
clock() { if [ -n "${BASH_VERSION:-}" ]; then CLOCK=$SECONDS; else CLOCK=$(date +%s); fi; }
clock; start=$CLOCK

# Git pathspecs select the files, so no shell loop reads every path. ':(glob)' keeps '*' inside one path segment.
junk=$(git -c core.quotepath=off ls-files --others --exclude-standard -- \
    ':(glob)**/*.png' ':(glob)**/*.jpg' ':(glob)**/*.webm' ':(glob)**/*.stackdump' ':(glob)**/*.log' \
    ':(glob)**/*.orig' ':(glob)**/*.rej' ':(glob)**/nul' ':(exclude)tmp/' ':(exclude)runtime/' |
  awk '{ printf "repo-check: untracked junk file %s. Move it to tmp/, delete it, or git add it when it belongs to the project.\n", $0 }')
if [ -n "$junk" ]; then
  printf '%s\n' "$junk"
  found=1
fi

# An *.example or *.example.* name is a template, except under .secrets/.
secrets=$(git -c core.quotepath=off ls-files -- \
    ':(glob)**/.secrets/**' ':(glob)**/.env' ':(glob)**/.env.*' ':(glob)**/*.key' ':(glob)**/*.pfx' \
    ':(glob)**/*.p12' ':(glob)**/*-key.txt' ':(glob)**/credentials*.json' ':(glob)**/token.json' \
    ':(glob)**/*-token.json' ':(glob)**/*_token.json' |
  awk '{ name = $0; sub(/.*\//, "", name) }
    $0 !~ /(^|\/)\.secrets\// && name ~ /\.example(\.|$)/ { next }
    { printf "repo-check: tracked secret-like file %s. Run git rm --cached on it, keep it ignored, and tell the owner to rotate the secret.\n", $0 }')
if [ -n "$secrets" ]; then
  printf '%s\n' "$secrets"
  found=1
fi

# One `git cat-file --batch-check` prints the size of every tracked blob, so the check starts three processes.
# A submodule entry (mode 160000) names a commit of another repository; cat-file reports it as missing, so skip it.
limit=20971520
large=$(git -c core.quotepath=off ls-files -s | awk -F '\t' '{ split($1, entry, " "); if (entry[1] != "160000") print entry[2] " " $2 }' |
  git cat-file --batch-check='%(objectsize) %(rest)' 2>/dev/null |
  awk -v limit="$limit" '$1 > limit {
    path = $0; sub(/^[0-9]+ /, "", path)
    printf "repo-check: tracked file %s is %.1f MB, over the 20 MB limit. Run git rm --cached on it and keep it outside the repository.\n", path, $1 / 1048576
  }')
if [ -n "$large" ]; then
  printf '%s\n' "$large"
  found=1
fi

for check in .agents/hooks/check-*.sh; do
  [ -f "$check" ] || continue
  clock; began=$CLOCK
  if ! sh "$check"; then
    echo "repo-check: $check reported findings"
    found=1
  fi
  clock; took=$((CLOCK - began))
  if [ "$took" -gt "$share" ]; then
    echo "BUDGET repo-check: $check took ${took} s, over its ${share} s share. Scope it to the changed files or move it to CI (rule change-loop)."
  fi
done

clock; took=$((CLOCK - start))
if [ "$took" -gt "$budget" ]; then
  echo "BUDGET repo-check: the run took ${took} s, over its ${budget} s budget (rule change-loop)."
fi
echo "repo-check: done in ${took} s"
exit "$found"
