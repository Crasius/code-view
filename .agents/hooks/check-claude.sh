#!/bin/sh
# check-claude.sh: the Claude Code pointer stubs in .claude/ match their sources in .agents/.
# Every .agents/skills/*/SKILL.md and .agents/rules/*.md needs a stub with the same name, description and
# paths; a stub that points to a missing source is stray.
# Exit 0: all stubs match. Exit 1: one line per finding on stdout.
# One awk process reads every file. Why: repo-check runs this in the `repo` step of check.sh, and a few processes per
# file took 13 s for about 40 skills on Windows, over repo-check's 10 s share for one check.
set -u

root=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd) || exit 1
cd "$root" || exit 1

set --
for f in .agents/skills/*/SKILL.md .agents/rules/*.md .claude/skills/*/SKILL.md .claude/rules/*.md; do
  [ -f "$f" ] && set -- "$@" "$f"
done
[ $# -gt 0 ] || exit 0

awk '
function trim(s) { sub(/^[ \t]+/, "", s); sub(/[ \t]+$/, "", s); return s }
function unquote(s) {
  s = trim(s)
  if (length(s) >= 2 && substr(s, 1, 1) == "\"" && substr(s, length(s), 1) == "\"") {
    s = substr(s, 2, length(s) - 2); gsub(/\\"/, "\"", s); gsub(/\\\\/, "\\", s); return s
  }
  if (length(s) >= 2 && substr(s, 1, 1) == "\047" && substr(s, length(s), 1) == "\047") {
    s = substr(s, 2, length(s) - 2); gsub(/\047\047/, "\047", s); return s
  }
  return s
}
function addpath(f, p) { if (!((f, p) in haspath)) { haspath[f, p] = 1; npaths[f]++; pathlist[f, npaths[f]] = p } }
function flow(f, s,   i, c, item, quote, depth) {
  s = trim(s); sub(/^\[/, "", s); sub(/\][ \t]*$/, "", s)
  item = ""; quote = ""; depth = 0
  for (i = 1; i <= length(s); i++) {
    c = substr(s, i, 1)
    if (quote != "") { if (c == quote) quote = ""; item = item c; continue }
    if (c == "\"" || c == "\047") { quote = c; item = item c; continue }
    if (c == "{") depth++
    if (c == "}") depth--
    if (c == "," && depth == 0) { if (trim(item) != "") addpath(f, unquote(item)); item = ""; continue }
    item = item c
  }
  if (trim(item) != "") addpath(f, unquote(item))
}
function endblock() {
  if (block == "value") value[FILENAME, key] = acc
  else if (block == "flow") flow(FILENAME, acc)
  block = ""
}
FNR == 1 { seen[FILENAME] = 1; nfiles++; files[nfiles] = FILENAME; infm = 0; block = "" }
{ sub(/\r$/, "") }
FNR == 1 && /^---[ \t]*$/ { infm = 1; next }
infm && /^---[ \t]*$/ { endblock(); infm = 0; next }
infm && block == "value" { if ($0 ~ /^[ \t]+[^ \t]/) { acc = acc (acc == "" ? "" : " ") trim($0); next } endblock() }
infm && block == "list" {
  if ($0 ~ /^[ \t]*-[ \t]/) { line = $0; sub(/^[ \t]*-[ \t]*/, "", line); addpath(FILENAME, unquote(line)); next }
  if ($0 ~ /^[ \t]*$/) next
  block = ""
}
infm && block == "flow" { acc = acc " " trim($0); if ($0 ~ /\][ \t]*$/) endblock(); next }
infm && match($0, /^(name|description|paths):/) {
  key = substr($0, 1, RLENGTH - 1); rest = trim(substr($0, RLENGTH + 1))
  if ((FILENAME, key) in found) next
  found[FILENAME, key] = 1
  if (key != "paths") {
    if (rest ~ /^[>|][-+]?$/) { block = "value"; acc = "" } else value[FILENAME, key] = unquote(rest)
    next
  }
  if (rest == "") { block = "list"; next }
  if (substr(rest, 1, 1) == "[") { acc = rest; if (rest ~ /\][ \t]*$/) flow(FILENAME, acc); else block = "flow"; next }
  addpath(FILENAME, unquote(rest)); next
}
!infm && !(FILENAME in pointer) && /^Read and follow `\.agents\/[^`]*`/ {
  t = $0; sub(/^Read and follow `/, "", t); sub(/`.*/, "", t); pointer[FILENAME] = t
}
function finding(s) { print s; count++ }
function samepaths(a, b,   i) {
  if (npaths[a] + 0 != npaths[b] + 0) return 0
  for (i = 1; i <= npaths[a]; i++) if (!((b, pathlist[a, i]) in haspath)) return 0
  return 1
}
function check(src, stub, fields,   n, k, i) {
  if (!(stub in seen)) { finding("missing stub: " stub " for " src); return }
  if (!(stub in pointer) || pointer[stub] != src) {
    if (!hasline(stub, src)) finding(stub ": no pointer line \047Read and follow `" src "`\047")
  }
  n = split(fields, k, " ")
  for (i = 1; i <= n; i++) {
    if (k[i] == "paths") { if (!samepaths(src, stub)) finding(stub ": paths differ from " src) }
    else if (value[src, k[i]] != value[stub, k[i]]) finding(stub ": " k[i] " differs from " src)
  }
}
function hasline(stub, src,   line, ok) {
  ok = 0
  while ((getline line < stub) > 0) if (index(line, "Read and follow `" src "`")) { ok = 1; break }
  close(stub)
  return ok
}
END {
  for (i = 1; i <= nfiles; i++) {
    f = files[i]; base = f; sub(/.*\//, "", base)
    if (f ~ /^\.agents\/skills\//) { dir = f; sub(/\/SKILL\.md$/, "", dir); sub(/.*\//, "", dir); check(f, ".claude/skills/" dir "/SKILL.md", "name description") }
    else if (f ~ /^\.agents\/rules\//) check(f, ".claude/rules/" base, "paths")
    else if (f in pointer) {
      if (f ~ /^\.claude\/skills\//) { dir = f; sub(/\/SKILL\.md$/, "", dir); sub(/.*\//, "", dir); expected = ".agents/skills/" dir "/SKILL.md" }
      else expected = ".agents/rules/" base
      target = pointer[f]
      if (!(target in seen) && (getline line < target) <= 0) finding("stray stub: " f " points to missing " target)
      else if (target != expected) finding("stray stub: " f " points to " target ", expected " expected)
      close(target)
    }
  }
  if (count > 0) {
    printf "check-claude: %d finding(s). Regenerate the stubs from .agents/ (toolkit adapter claude).\n", count > "/dev/stderr"
    exit 1
  }
}
' "$@"
