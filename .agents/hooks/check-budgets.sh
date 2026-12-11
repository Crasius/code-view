#!/bin/sh
# check-budgets: size, folder and folder-map budgets as a gate. Prints one line per finding.
# Exit 0 = clean, 1 = findings. `check-budgets.sh --debt` prints a debt list of today's tree instead (adoption).
# Rows of .agents/budgets.txt (our own design budgets, not research; `#` starts a comment):
#   lines <glob> <n>    a file of the first matching row has at most n lines
#   groups <glob> <n>   per folder, the matching files form at most n file groups (name before the first dot)
#   skip <glob>         matching files count nowhere (generated code)
#   top                 docs/repo-structure.md names every top-level folder
#   project <glob>      docs/repo-structure.md names the folder of every matching file
# Globs: `**/` any folders, `*` and `?` inside one folder, `{a,b}` either. A folder over a groups limit stays only
# with a `.folder-budget` file whose first line says why the files belong together.
# .agents/budgets.debt.txt holds adopted debt: `<path> <lines>` or `<folder>/ <groups>`. An entry may not grow and
# leaves when its file is within the limit. Against the base it is never new or higher.
# Scope: repo-check.sh exports REPO_CHECK_FILES (a list of changed paths, deleted ones too) and REPO_CHECK_BASE. A
# file counts when it changed, a folder when a file directly in it changed. Without a list the whole tree counts.
# One awk process reads every file it needs; git lists the files. POSIX sh and POSIX awk.

root=$(git rev-parse --show-toplevel 2>/dev/null) || {
  echo "check-budgets: not inside a git work tree"
  exit 1
}
cd "$root" || exit 1
[ -f .agents/budgets.txt ] || exit 0
mode=check
[ "${1:-}" = "--debt" ] && mode=debt
files=${REPO_CHECK_FILES:-}
[ "$mode" = debt ] && files=
base=${REPO_CHECK_BASE:-}
case $base in *[!0-9A-Za-z_./~^-]*) base= ;; esac

budgets() {
LC_ALL=C awk -v mode="$mode" -v files="$files" -v base="$base" '
function trim(s) { sub(/\r$/, "", s); sub(/#.*/, "", s); gsub(/^[ \t]+|[ \t]+$/, "", s); return s }
function dir_of(p) { return (index(p, "/") ? substr(p, 1, match(p, /\/[^\/]*$/) - 1) : ".") }
function group_of(p,    name) { name = p; sub(/.*\//, "", name); sub(/\..*/, "", name); return name }
function glob_re(g,    i, c, out, n, brace) {
  out = ""; n = length(g); brace = 0
  for (i = 1; i <= n; i++) {
    c = substr(g, i, 1)
    if (c == "*" && substr(g, i + 1, 2) == "*/") { out = out "(.*/)?"; i += 2 }
    else if (c == "*" && substr(g, i + 1, 1) == "*") { out = out ".*"; i++ }
    else if (c == "*") out = out "[^/]*"
    else if (c == "?") out = out "[^/]"
    else if (c == "{") { out = out "("; brace = 1 }
    else if (c == "}" && brace) { out = out ")"; brace = 0 }
    else if (c == "," && brace) out = out "|"
    else if (index(".+()|$", c)) out = out "[" c "]"
    else out = out c
  }
  return "^" out "$"
}
function say(msg) { print "check-budgets: " msg; found = 1 }
function count_lines(p,    n, line) { n = 0; while ((getline line < p) > 0) n++; close(p); return n }
function read_debt(source, is_command, into, report,    line, n, f) {
  n = 0
  while ((is_command ? (source | getline line) : (getline line < source)) > 0) {
    n++; line = trim(line)
    if (line == "") continue
    if (split(line, f, /[ 	]+/) != 2 || f[2] !~ /^[0-9]+$/) { if (report) say(debt ":" n ": expected <path> <count>, got: " line); continue }
    if (report && (f[1] in into)) say(debt ":" n ": " f[1] " is listed twice")
    into[f[1]] = f[2] + 0
  }
  close(source)
  return n
}
function in_scope(p) { return !scoped || (p in changed) || debt_changed && (p in debts) }
function folder_in_scope(d) { return !scoped || (d in changed_dir) || debt_changed && ((d "/") in debts) }
function ratchet(p, n, lim, what, fix,    e) {
  if (!(p in debts)) { if (n > lim) say(p ": " n " " what ", over the limit of " lim " (.agents/budgets.txt). " fix); return }
  e = debts[p]; settled[p] = 1
  if (n <= lim) say(p ": " n " " what ", within the limit of " lim ". Remove its line from " debt ".")
  else if (n > e) say(p ": grew to " n " " what "; " debt " caps it at " e ". " fix " Never raise the entry.")
  else if (n < e) say(p ": shrank to " n " " what ". Lower its entry in " debt " from " e " to " n ".")
}
BEGIN {
  budgets = ".agents/budgets.txt"; debt = ".agents/budgets.debt.txt"; doc = "docs/repo-structure.md"
  header = "# Adopted debt of .agents/hooks/check-budgets.sh: <path> <lines> or <folder>/ <file groups>.\n# An entry never grows and leaves when its file is within the limit. New code gets no entry."
  while ((getline line < budgets) > 0) {
    row++; line = trim(line)
    if (line == "") continue
    k = split(line, f, /[ \t]+/)
    if (f[1] == "lines" && k == 3 && f[3] ~ /^[0-9]+$/) { nl++; lre[nl] = glob_re(f[2]); lglob[nl] = f[2]; llim[nl] = f[3] + 0 }
    else if (f[1] == "groups" && k == 3 && f[3] ~ /^[0-9]+$/) { ng++; gre[ng] = glob_re(f[2]); gglob[ng] = f[2]; glim[ng] = f[3] + 0 }
    else if (f[1] == "skip" && k == 2) { ns++; sre[ns] = glob_re(f[2]) }
    else if (f[1] == "top" && k == 1) want_top = 1
    else if (f[1] == "project" && k == 2) { np++; pre[np] = glob_re(f[2]) }
    else say(budgets ":" row ": unknown row: " line)
  }
  close(budgets)
  if (mode == "check") read_debt(debt, 0, debts, 1)
  if (mode == "check" && base != "") has_base = read_debt("git show " base ":" debt " 2>/dev/null", 1, base_debts, 0)
  if (files != "") {
    scoped = 1
    while ((getline line < files) > 0) {
      sub(/\r$/, "", line)
      if (line == "") continue
      changed[line] = 1; changed_dir[dir_of(line)] = 1
      if (line == budgets) scoped = 0
      if (line == debt) debt_changed = 1
      if (line == doc) doc_changed = 1
      top = line; sub(/\/.*/, "", top); if (index(line, "/")) changed_top[top] = 1
    }
    close(files)
  }
  list = "git -c core.quotepath=off ls-files --deleted"
  while ((list | getline p) > 0) gone[p] = 1
  close(list)
  list = "git -c core.quotepath=off ls-files --cached --others --exclude-standard"
  while ((list | getline p) > 0) {
    if ((p in gone) || (p in seen)) continue
    seen[p] = 1; d = dir_of(p)
    if (index(p, "/")) { top = p; sub(/\/.*/, "", top); tops[top] = 1 }
    name = p; sub(/.*\//, "", name)
    if (name == ".folder-budget") { reason = ""; getline reason < p; close(p); sub(/\r$/, "", reason); gsub(/[ \t]/, "", reason); budget_file[d] = (reason != "") }
    for (i = 1; i <= np; i++) if (p ~ pre[i]) projects[d] = 1
    skipped = 0
    for (i = 1; i <= ns; i++) if (p ~ sre[i]) skipped = 1
    if (skipped) continue
    for (i = 1; i <= nl; i++) if (p ~ lre[i]) { line_row[p] = i; break }
    for (i = 1; i <= ng; i++) if (p ~ gre[i]) {
      key = d SUBSEP i; g = key SUBSEP group_of(p)
      if (!(g in grouped)) { grouped[g] = 1; groups[key]++ }
      folders[d] = 1
    }
  }
  close(list)

  if (mode == "debt") print header
  for (p in line_row) {
    if (mode == "check" && !in_scope(p)) continue
    n = count_lines(p); i = line_row[p]
    if (mode == "debt") { if (n > llim[i]) print p " " n; continue }
    ratchet(p, n, llim[i], "lines", "Split it by topic.")
  }
  for (d in folders) {
    worst = 0
    for (i = 1; i <= ng; i++) if (((d, i) in groups) && (worst == 0 || groups[d, i] - glim[i] > groups[d, worst] - glim[worst])) worst = i
    n = groups[d, worst]; lim = glim[worst]
    if (mode == "debt") { if (n > lim && !(d in budget_file)) print d "/ " n; continue }
    if (!folder_in_scope(d)) continue
    if (d in budget_file) {
      if (n <= lim) say(d "/.folder-budget: the folder holds " n " file groups, within the limit of " lim ". Delete the budget file.")
      else if (!budget_file[d]) say(d "/.folder-budget: the first line must say why the files stay in one folder.")
      continue
    }
    ratchet(d "/", n, lim, "file groups of " gglob[worst], "Split it into sub-folders by topic, or add .folder-budget whose first line says why the files belong together.")
  }
  if (mode == "debt") exit 0
  for (d in budget_file) if (!(d in folders) && folder_in_scope(d)) say(d "/.folder-budget: no file of a groups row is in the folder. Delete the budget file.")
  for (p in debts) {
    if (p in settled) continue
    folder = (p ~ /\/$/) ? substr(p, 1, length(p) - 1) : ""
    if (scoped && !debt_changed && !(p in changed) && !(folder != "" && (folder in changed_dir))) continue
    say(p ": the entry in " debt " names nothing over a limit. Remove its line.")
  }
  if (has_base && (!scoped || debt_changed)) for (p in debts) {
    if (!(p in base_debts)) say(debt ": " p " is a new entry. The debt list only shrinks: split the file instead.")
    else if (debts[p] > base_debts[p]) say(debt ": " p " was raised from " base_debts[p] " to " debts[p] ". The debt list only shrinks.")
  }
  if (want_top || np) {
    while ((getline line < doc) > 0) text = text "\n" line
    close(doc)
    if (text == "") say(doc " is missing; it names every top-level folder.")
  }
  if (want_top && text != "") for (t in tops) {
    if (scoped && !doc_changed && !(t in changed_top)) continue
    if (!index(text, "`" t "/`") && !index(text, "`" t "`")) say(t "/: top-level folder without a line in " doc ". Add one line that says what it holds.")
  }
  if (text != "") for (d in projects) {
    if (scoped && !doc_changed && !(d in changed_dir)) continue
    if (!index(text, "`" d "/`") && !index(text, "`" d "`")) say(d "/: project folder without a line in " doc ". Add one line that says what it holds.")
  }
  exit found
}'
}
if [ "$mode" = debt ]; then
  budgets | LC_ALL=C sort
else
  budgets
fi
