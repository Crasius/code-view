#!/bin/sh
# One parser for destructive Git operations, protected checkouts and advisory shell events.
# Keep the owner checkout clean. On CI projects the server integrates the reviewed branch.
# A local project can fast-forward and push normally. No workflow tool has privileged access.
#
# Input: the harness hook JSON on stdin; the shell command is tool_input.command
# (a string or an array of words), the hook directory is cwd. Output: exit 2 with one line
# on stderr to deny, exit 0 to allow. Empty or unparsable input is allowed (exit 0).
# History rules: commit --amend; rebase (except --abort, --quit, --show-current-patch);
# pull --rebase; reset with --hard/--soft/--keep/--merge or a commit ref; push --force, -f,
# --force-with-lease or +<refspec>; filter-branch; filter-repo. Plain `git reset` and
# `git reset [<commit>] -- <path>` stay allowed. Escape for a sole writer whose HEAD is its
# own commit: the shell comment `# history-rewrite-ok: <reason>`.
# Discard rules: clean with -f/--force (without -n/--dry-run) unless limited to narrow paths;
# restore/checkout of whole-tree or directory pathspecs (., ./, .., :/, :, *, **, dir/) or via
# xargs (restore --staged/-S only and single-file checkout/restore stay allowed); checkout/switch
# with -f/--force/--discard-changes; worktree remove -f/--force; stash drop and stash clear.
# Escape markers are recognized only in real unquoted shell comments: `# discard-ok: <reason>`.
# Main rules, default branch in .agents/hooks/base-branch if different from main: push to
# the protected base (refspec main, <src>:main, refs/heads/main, --all, --mirror, or no refspec or HEAD while
# the checkout is on main; --tags is a refspec); on a checkout that is on main: commit,
# cherry-pick, revert, am (except --abort, --quit, --skip), merge and pull without --ff-only,
# --abort, --quit or --continue, and pull --rebase always. The checkout is the last cd, pushd or
# Set-Location of the command, else git -C, else cwd. The rules apply only when that checkout
# shares its git common dir with the hook cwd (or the hook cwd is no repository), so a scratch
# repository on main is free. One cached `git rev-parse` per checkout gives common dir and
# branch, run only for these subcommands. Escape: the shell comment `# main-ok: <owner's reason>`.
# git counts only as the command word of a segment (after X=y, shell keywords and
# wrappers such as sudo, env, time, xargs). Heredoc bodies are data and are skipped,
# unless a shell on that line reads them; `sh -c` and PowerShell `-Command` scripts are scanned. A backslash
# before a path character stays literal, so Windows paths resolve.
# POSIX sh and awk only, one process chain per call; works from any working directory.
# pre-shell.sh sources this file with HOOKS_SOURCED=1 and hooks_dir set, and calls history_guard with the payload.

history_guard() {
# $1: the hook payload. Status 2 with one line on stderr denies; status 0 allows.
# Only fixed event names leave the parser on success.
shell_events=
case $1 in
  *[gG][iI][tT]*|*[gG][hH]*pr*|*[gG][lL][aA][bB]*mr*) ;;
  *[cC]argo*|*[dD]otnet*|*npm*|*npx*|*bun*|*yarn*|*pytest*|*vitest*|*ruff*|*pyright*|*uv*run*|*gradle*|*make*|*msbuild*|*test*.sh*|*check*.sh*|*gate.mjs*) ;;
  *) return 0 ;;
esac

protected=
if [ -f "$hooks_dir/../../.gitlab-ci.yml" ] || [ -d "$hooks_dir/../../.github" ] ||
   [ -f "$hooks_dir/../skills/git-mr-review/SKILL.md" ]; then protected=1; fi
hg_reason=$(printf '%s\n' "$1" | HG_BASE="$hooks_dir/base-branch" HG_PROTECTED="$protected" LC_ALL=C awk '
function json_string(s, j,    out, n, c, u, rest, m) {
  # s[j..] follows an opening quote. Returns the decoded text; JEND = closing quote index, 0 if none.
  out = ""; n = length(s)
  while (j <= n) {
    rest = substr(s, j)
    m = match(rest, /["\\]/)
    if (m == 0) { JEND = 0; return "" }
    out = out substr(rest, 1, m - 1)
    j += m - 1
    c = substr(s, j, 1)
    if (c == "\"") { JEND = j; return out }
    c = substr(s, j + 1, 1)
    if (c == "n" || c == "r") out = out "\n"
    else if (c == "t") out = out "\t"
    else if (c == "b" || c == "f") out = out " "
    else if (c == "u") {
      u = tolower(substr(s, j + 2, 4))
      if (u == "0026") out = out "&"
      else if (u == "0027") out = out "\047"
      else if (u == "003c") out = out "<"
      else if (u == "003e") out = out ">"
      else out = out " "
      j += 4
    }
    else out = out c
    j += 2
  }
  JEND = 0
  return ""
}

function skip_space(s, j) {
  while (j <= length(s) && substr(s, j, 1) ~ /[ \t\r\n]/) j++
  return j
}

function command_of(text,    p, rest, j, c, out, item) {
  FOUND = 0
  p = index(text, "\"tool_input\"")
  rest = (p > 0) ? substr(text, p) : text
  p = index(rest, "\"command\"")
  if (p == 0) return ""
  rest = substr(rest, p + 9)
  j = skip_space(rest, 1)
  if (substr(rest, j, 1) != ":") return ""
  j = skip_space(rest, j + 1)
  c = substr(rest, j, 1)
  if (c == "\"") {
    out = json_string(rest, j + 1)
    if (JEND == 0) return ""
    FOUND = 1
    return out
  }
  if (c != "[") return ""
  out = ""
  j++
  while (j <= length(rest)) {
    j = skip_space(rest, j)
    c = substr(rest, j, 1)
    if (c == "]") { FOUND = 1; return out }
    if (c == ",") { j++; continue }
    if (c != "\"") return ""
    item = json_string(rest, j + 1)
    if (JEND == 0) return ""
    gsub(/\047/, "\047\\\\\047\047", item)
    out = out (out == "" ? "" : " ") "\047" item "\047"
    j = JEND + 1
  }
  return ""
}

function cwd_of(text,    p, rest, j) {
  p = index(text, "\"cwd\"")
  if (p == 0) return ""
  rest = substr(text, p + 5)
  j = skip_space(rest, 1)
  if (substr(rest, j, 1) != ":") return ""
  j = skip_space(rest, j + 1)
  if (substr(rest, j, 1) != "\"") return ""
  return json_string(rest, j + 1)
}

function quote(t) {
  gsub(/\047/, "\047\\\\\047\047", t)
  return "\047" t "\047"
}

function target(    cmd, k) {
  # git -C arguments of the checkout the git call works in: hook cwd, then every cd, then git -C.
  HOME = (HOOK_CWD != "") ? " -C " quote(HOOK_CWD) : ""
  cmd = HOME
  for (k = 1; k <= CDN; k++) cmd = cmd " -C " quote(CDV[k])
  for (k = 1; k <= GCN; k++) cmd = cmd " -C " quote(GCV[k])
  return cmd
}

function probe(cmd,    line, n, b, run) {
  # Common dir and branch of one checkout, one cached git process.
  if (cmd in COMMON) return
  run = "git" cmd " rev-parse --path-format=absolute --git-common-dir --symbolic-full-name HEAD 2>/dev/null"
  n = 0; b = ""; COMMON[cmd] = ""
  while ((run | getline line) > 0) { if (++n == 1) COMMON[cmd] = tolower(line); else if (n == 2) b = line }
  close(run)
  BRANCH[cmd] = (substr(b, 1, 11) == "refs/heads/") ? substr(b, 12) : ""
}

function same_repo(cmd) {
  # The main rules guard this repository only; a hook cwd outside any repository guards every checkout.
  probe(cmd)
  if (cmd == HOME) return 1
  probe(HOME)
  return COMMON[HOME] == "" || COMMON[HOME] == COMMON[cmd]
}

function on_main(    cmd) {
  cmd = target()
  probe(cmd)
  return BRANCH[cmd] == BASE && same_repo(cmd)
}

function is_rebase(x) {
  return x == "-r" || x ~ /^--rebase(=(true|merges|interactive|i|m|preserve|p))?$/
}

function main_rule(sub_, from,    a, x, n, d, refs, rb, protected) {
  if (sub_ == "push") {
    n = 0; refs = 0; protected = ENVIRON["HG_PROTECTED"]
    for (a = from; a <= NT; a++) {
      x = T[a]
      if ((x == "--all" || x == "--mirror") && same_repo(target())) return "main: push " x
      if (x == "--delete" || x ~ /^-[A-Za-z]*d[A-Za-z]*$/) protected = 1
      if (x == "--tags") { refs++; continue }
      if (substr(x, 1, 1) == "-") {
        if (x ~ /^(-o|--push-option|--repo|--receive-pack|--exec)$/) a++
        continue
      }
      if (++n == 1) continue
      refs++
      d = x
      if (index(d, ":") > 0) d = substr(d, index(d, ":") + 1)
      if ((d == BASE || d == "refs/heads/" BASE) && same_repo(target())) {
        if (protected || (x != BASE && x != "refs/heads/" BASE)) return "main: push to main"
      }
      if (protected && d == "HEAD" && on_main()) return "main: push HEAD from main"
    }
    if (protected && refs == 0 && on_main()) return "main: push from main"
    return ""
  }
  if (sub_ !~ /^(commit|cherry-pick|revert|am|merge|pull)$/) return ""
  rb = 0
  if (sub_ == "pull") for (a = from; a <= NT; a++) if (is_rebase(T[a])) rb = 1
  for (a = from; a <= NT; a++) {
    x = T[a]
    if (x ~ /^--(abort|quit)$/) return ""
    if (x == "--skip" && sub_ ~ /^(cherry-pick|revert|am)$/) return ""
    if (x ~ /^--(ff-only|continue)$/ && sub_ ~ /^(merge|pull)$/ && !rb) return ""
  }
  if (on_main()) return "main: " sub_ (rb ? " --rebase" : "") " on main"
  return ""
}

function base_name(t,    b) {
  b = t
  sub(/.*[\/\\]/, "", b)
  b = tolower(b)
  sub(/\.exe$/, "", b)
  return b
}

function is_known_ref(b,    cmd, line) {
  if (!REFS_LOADED) {
    REFS_LOADED = 1
    cmd = "git for-each-ref \047--format=%(refname:short)\047 refs/heads refs/tags refs/remotes 2>/dev/null"
    while ((cmd | getline line) > 0) REF[line] = 1
    close(cmd)
  }
  return (b in REF)
}

function is_commit_ref(x,    b) {
  if (x ~ /@\{/) return 1
  b = x
  sub(/[~^][0-9~^]*$/, "", b)
  if (b == "HEAD" || b == "@") return b != x
  if (b == "") return 0
  if (b ~ /^(ORIG_HEAD|FETCH_HEAD|MERGE_HEAD)$/) return 1
  if (b ~ /^[0-9a-fA-F]+$/ && length(b) >= 7 && length(b) <= 40) return 1
  if (b ~ /^(origin|upstream)\//) return 1
  return is_known_ref(b)
}

function is_broad_path(p) {
  gsub(/\\/, "/", p)
  if (p == "." || p == "./" || p == ".." || p == "../" || p == ":/" || p == ":") return 1
  if (p == "*" || p == "**" || p == "./*" || p == "./**" || p == ":/*" || p == ":/**") return 1
  if (p ~ /^\.\.(\/\.\.)*(\/(\*+)?)?$/) return 1
  if (p ~ /\/$/) return 1
  if (p ~ /^:\([^)]*\)(\.|\/|\*)*$/) return 1
  return 0
}

function has_short_flag(tok, flag, val_chars,    k, ch) {
  if (substr(tok, 1, 1) != "-" || substr(tok, 1, 2) == "--" || length(tok) < 2) return 0
  for (k = 2; k <= length(tok); k++) {
    ch = substr(tok, k, 1)
    if (ch == flag) return 1
    if (index(val_chars, ch) > 0) return 0
  }
  return 0
}

function short_needs_next(tok, val_chars,    k, ch) {
  if (substr(tok, 1, 1) != "-" || substr(tok, 1, 2) == "--" || length(tok) < 2) return 0
  for (k = 2; k <= length(tok); k++) {
    ch = substr(tok, k, 1)
    if (index(val_chars, ch) > 0) return (k == length(tok))
  }
  return 0
}

function discard_rule(sub_, from,    a, x, force, dry, staged, worktree, after_dd, broad, has_path, creating) {
  if (sub_ == "clean") {
    force = 0; dry = 0; after_dd = 0; has_path = 0; broad = ""
    for (a = from; a <= NT; a++) {
      x = T[a]
      if (!after_dd) {
        if (x == "--") { after_dd = 1; continue }
        if (x == "--exclude") { a++; continue }
        if (x == "--force" || has_short_flag(x, "f", "e")) force = 1
        if (x == "--dry-run" || has_short_flag(x, "n", "e")) dry = 1
        if (short_needs_next(x, "e")) { a++; continue }
        if (substr(x, 1, 1) == "-") continue
      }
      has_path = 1
      if (broad == "" && is_broad_path(x)) broad = x
    }
    if (force && !dry && (!has_path || broad != "")) return "discard: clean -f"
    return ""
  }
  if (sub_ == "restore") {
    staged = 0; worktree = 0; after_dd = 0; broad = ""
    for (a = from; a <= NT; a++) {
      x = T[a]
      if (!after_dd) {
        if (x == "--") { after_dd = 1; continue }
        if (x == "--staged" || has_short_flag(x, "S", "sU")) staged = 1
        if (x == "--worktree" || has_short_flag(x, "W", "sU")) worktree = 1
        if (x ~ /^(--source|--conflict|--unified|--pathspec-from-file)$/ || short_needs_next(x, "sU")) { a++; continue }
        if (substr(x, 1, 1) == "-") continue
      }
      if (broad == "" && is_broad_path(x)) broad = x
    }
    if (VIA_XARGS && (!staged || worktree)) return "discard: xargs restore"
    if (broad != "" && (!staged || worktree)) return "discard: restore " broad
    return ""
  }
  if (sub_ == "checkout") {
    force = 0; after_dd = 0; creating = 0; broad = ""
    for (a = from; a <= NT; a++) {
      x = T[a]
      if (!after_dd) {
        if (x == "--") { after_dd = 1; continue }
        if (x == "--force" || has_short_flag(x, "f", "bBU")) force = 1
        if (x ~ /^(--orphan)$/ || has_short_flag(x, "b", "BU") || has_short_flag(x, "B", "bU")) creating = 1
        if (x ~ /^(--orphan|--conflict|--pathspec-from-file)$/ || short_needs_next(x, "bBU")) { a++; continue }
        if (substr(x, 1, 1) == "-") continue
      }
      if (broad == "" && is_broad_path(x)) broad = x
    }
    if (force) return "discard: checkout --force"
    if (VIA_XARGS && !creating) return "discard: xargs checkout"
    if (broad != "") return "discard: checkout " broad
    return ""
  }
  if (sub_ == "switch") {
    for (a = from; a <= NT; a++) {
      x = T[a]
      if (x == "--") break
      if (x == "--discard-changes" || x == "--force" || has_short_flag(x, "f", "cC")) return "discard: switch " x
      if (x ~ /^(--create|--force-create|--orphan|--conflict)$/ || short_needs_next(x, "cC")) a++
    }
    return ""
  }
  if (sub_ == "worktree") {
    for (a = from; a <= NT; a++) {
      x = T[a]
      if (substr(x, 1, 1) == "-") continue
      if (x != "remove") return ""
      for (a = a + 1; a <= NT; a++) {
        x = T[a]
        if (x == "--") break
        if (x == "--force" || has_short_flag(x, "f", "")) return "discard: worktree remove --force"
      }
      return ""
    }
    return ""
  }
  if (sub_ == "stash") {
    for (a = from; a <= NT; a++) {
      x = T[a]
      if (x == "--") return ""
      if (x ~ /^(--message|--pathspec-from-file)$/ || short_needs_next(x, "m")) { a++; continue }
      if (substr(x, 1, 1) == "-") continue
      if (x == "drop" || x == "clear") return "discard: stash " x
      return ""
    }
    return ""
  }
  return ""
}

function rule(sub_, from,    a, x) {
  if (sub_ == "filter-branch" || sub_ == "filter-repo") return sub_
  if (sub_ == "commit") {
    for (a = from; a <= NT; a++) if (T[a] == "--amend") return "commit --amend"
    return ""
  }
  if (sub_ == "rebase") {
    for (a = from; a <= NT; a++) if (T[a] ~ /^--(abort|quit|show-current-patch)$/) return ""
    return "rebase"
  }
  if (sub_ == "pull") {
    for (a = from; a <= NT; a++) if (is_rebase(T[a])) return "pull --rebase"
    return ""
  }
  if (sub_ == "push") {
    for (a = from; a <= NT; a++) {
      x = T[a]
      if (x ~ /^--force(-with-lease)?(=.*)?$/ || x ~ /^-[A-Za-z]*f[A-Za-z]*$/) return "push --force"
      if (x ~ /^\+/) return "push +<refspec>"
    }
    return ""
  }
  if (sub_ == "reset") {
    # With `--` git resets index entries for paths only and never moves HEAD.
    for (a = from; a <= NT; a++) if (T[a] == "--") return ""
    for (a = from; a <= NT; a++) {
      x = T[a]
      if (x ~ /^--(hard|soft|keep|merge)$/) return "reset " x
      if (substr(x, 1, 1) == "-") continue
      if (is_commit_ref(x)) return "reset <commit>"
    }
    return ""
  }
  return ""
}

function command_start(    k, w) {
  # Index of the command word in T[1..NT]: skips X=y assignments, shell keywords
  # and wrappers with their options. 0 when the segment has no command word.
  VIA_XARGS = 0
  k = 1
  while (k <= NT) {
    if (T[k] ~ /^[A-Za-z_][A-Za-z0-9_]*=/) { k++; continue }
    w = base_name(T[k])
    if (T[k] == "$CHECK_WRAPPER" || T[k] == "${CHECK_WRAPPER}") { k++; continue }
    if (w == "sh" && k < NT && base_name(T[k+1]) == "resource-guard") { k++; continue }
    if (w == "resource-guard" && k < NT && T[k+1] == "run") {
      while (k <= NT && T[k] != "--") k++
      k++; continue
    }
    if (w !~ /^(!|\{|if|then|else|elif|do|while|until|time|command|exec|nohup|nice|sudo|env|xargs|timeout)$/) return k
    if (w == "xargs") VIA_XARGS = 1
    k++
    while (k <= NT && T[k] ~ /^-./) {
      if (w == "sudo" && T[k] ~ /^-[ugCDhpRrTt]$/) k++
      else if (w == "nice" && T[k] == "-n") k++
      else if (w == "env" && T[k] ~ /^-[uCS]$/) k++
      else if (w == "xargs" && T[k] ~ /^-[EdIiLlnPs]$/) k++
      else if (w == "timeout" && T[k] ~ /^-[ks]$/) k++
      k++
    }
    if (w == "timeout") k++
  }
  return 0
}

function note_action(action, start,    a, x, remote, tags, branch) {
  for (a = start; a <= NT; a++) {
    x = T[a]
    if (x == "--") break
    if (x ~ /^(-h|--help|--dry-run)$/ || (action == "tidy" && x == "-n")) return
    if (action == "sync" && x ~ /^--(abort|quit|no-commit)$/) return
    if (action == "commit") {
      if (x ~ /^--(short|porcelain|long)$/) return
      if (x ~ /^(-m|-F|--message|--file)$/) a++
    }
    if (action != "push") continue
    if (x == "--delete" || x ~ /^-[A-Za-z]*[nd][A-Za-z]*$/) return
    if (x ~ /^(-o|--push-option|--receive-pack|--exec)$/) { a++; continue }
    if (x == "--repo" || x ~ /^--repo=/) { remote = 1; if (x == "--repo") a++; continue }
    if (x == "--tags") { tags = 1; continue }
    if (x ~ /^-/) continue
    if (!remote) { remote = 1; continue }
    if (x == "tag") { tags = 1; a++; continue }
    if (x ~ /(^|:)refs\/tags\// || x ~ /^:/) { tags = 1; continue }
    branch = 1
  }
  if (tags && !branch) return
  EVENTS[action] = 1
}

function segment(    k, i, j, r, a, w, help) {
  if (NT == 0) return
  k = command_start()
  if (k == 0) return
  w = base_name(T[k])
  if (w == "pwsh" || w == "powershell") {
    # A host may pass argv with a single script argument. Never scan arguments to a file as code.
    for (a = k + 1; a < NT; a++) {
      if (tolower(T[a]) ~ /^-(f|file)$/) return
      if (tolower(T[a]) ~ /^-(c|command)$/) { Q[++QN] = T[a + 1]; return }
    }
    return
  }
  if (w ~ /^(sh|bash|dash|zsh|ksh|ash)$/) {
    # `sh -c <script>` runs the script; a bare shell reads heredoc or piped input.
    for (a=k+1; a<=NT; a++) {
      if (T[a] ~ /^-[A-Za-z]*c[A-Za-z]*$/ && a < NT) { Q[++QN] = T[a + 1]; return }
      if (T[a] ~ /^-/) continue
      if (base_name(T[a]) ~ /^(dotnet-tests|rust-check|check-rust)\.sh$/) note_action("check", a+1)
      return
    }
    LINE_SHELL = 1
    return
  }
  if (w ~ /^(cd|chdir|pushd|set-location|sl|push-location)$/) {
    for (a = k + 1; a <= NT; a++) {
      if (T[a] ~ /^-(path|literalpath)$/) continue
      if (substr(T[a], 1, 1) != "-") { CDV[++CDN] = T[a]; break }
    }
    return
  }
  if (w ~ /^(popd|pop-location)$/) { if (CDN > 0) CDN--; return }
  if ((w == "gh" && T[k+1] == "pr") || (w == "glab" && T[k+1] == "mr")) {
    if (k + 2 > NT) return
    if (T[k+2] == "merge") note_action("integrate", k+3)
    else if (T[k+2] ~ /^(create|edit|update)$/) note_action("publish", k+3)
    return
  }
  if (w ~ /^(dotnet|cargo|npm|pnpm|yarn|npx|uv|python|python3|node|bun)$/) {
    for (a=k+1; a<=NT; a++) {
      if (T[a] ~ /^(--dir|--prefix|-C|--manifest-path|--project|-w|--workspace)$/) { a++; continue }
      if (T[a] ~ /^(-h|--help|--version)$/) return
      if (w == "dotnet" && T[a] == "run") {
        for (i=a+1; i<=NT; i++) if (T[i] ~ /[Tt]ests?([\\\/.]|$)/) { note_action("check", a+1); break }
        return
      }
      if (T[a] ~ /^(-|\+)/ || T[a] ~ /^(run|exec)$/) continue
      if (T[a] ~ /^(build|test|check|lint|typecheck|clippy|vitest|pytest|ruff|pyright|msbuild|vstest|nextest|gate|publish|[[:alnum:]-]+:test|test:.+)$/ ||
          (w == "node" && base_name(T[a]) == "gate.mjs")) note_action("check", a+1)
      break
    }
    return
  }
  if (w ~ /^(dotnet-tests|rust-check|check-rust)\.sh$/) { note_action("check", k+1); return }
  if (w ~ /^(pytest|vitest|ruff|pyright|gradle|gradlew|make|cmake|msbuild)$/) { note_action("check", k+1); return }
  if (w != "git") return
  i = k + 1; GCN = 0
  while (i <= NT && substr(T[i], 1, 1) == "-") {
    if (T[i] ~ /^(-h|--help)$/) help = 1
    if (T[i] == "-C") GCV[++GCN] = T[i + 1]
    if (T[i] ~ /^(-C|-c|--git-dir|--work-tree|--namespace|--config-env|--super-prefix)$/) i += 2
    else i++
  }
  if (i > NT || help) return
  r = rule(T[i], i + 1)
  if (r != "" && HIT_REWRITE == "") HIT_REWRITE = r
  r = main_rule(T[i], i + 1)
  if (r != "" && HIT_MAIN == "") HIT_MAIN = r
  r = discard_rule(T[i], i + 1)
  if (r != "" && HIT_DISCARD == "") HIT_DISCARD = r
  if (T[i] ~ /^(commit|push)$/) note_action(T[i], i+1)
  if (T[i] == "worktree" && i < NT) {
    if (T[i+1] == "add") note_action("start", i+2)
    if (T[i+1] ~ /^(remove|prune)$/) note_action("tidy", i+2)
  }
  if (T[i] ~ /^(switch|checkout)$/ && i < NT) {
    j = i+1
    while (j <= NT && T[j] ~ /^(--no-track|--quiet|-q)$/) j++
    if (T[j] ~ /^(-[bcBC]|--create|--orphan)$/) note_action("start", j+1)
    if (T[j] == "--detach") note_action("tidy", j+1)
  }
  if (T[i] ~ /^(merge|pull)$/) note_action("sync", i+1)
  if (T[i] == "branch" && i < NT && T[i+1] ~ /^(-[dD]|--delete)$/) note_action("tidy", i+2)

}

function note_comment(cmt) {
  if (cmt ~ /#[ \t]*history-rewrite-ok:[ \t]*[^ \t\r\n]/) REWRITE_OK = 1
  if (cmt ~ /#[ \t]*main-ok:[ \t]*[^ \t\r\n]/) MAIN_OK = 1
  if (cmt ~ /#[ \t]*discard-ok:[ \t]*[^ \t\r\n]/) DISCARD_OK = 1
}

function heredoc_bodies(cmd, j,    n, h, e, line, body) {
  # cmd[j..] starts after a newline. Drops the pending heredoc bodies; queues
  # them as scripts when a shell on that line reads them. Returns the next index.
  n = length(cmd)
  for (h = 1; h <= HN; h++) {
    body = ""
    while (j <= n) {
      e = index(substr(cmd, j), "\n")
      line = (e > 0) ? substr(cmd, j, e - 1) : substr(cmd, j)
      j = (e > 0) ? j + e : n + 1
      sub(/\r$/, "", line)
      if (HS[h]) sub(/^\t+/, "", line)
      if (line == HW[h]) break
      body = body line "\n"
    }
    if (LINE_SHELL) Q[++QN] = body
  }
  HN = 0
  return j
}

function analyze(cmd,    n, j, c, q, tok, has, w, cs) {
  NT = 0; tok = ""; has = 0; q = ""; HN = 0; LINE_SHELL = 0
  n = length(cmd); j = 1
  while (j <= n) {
    c = substr(cmd, j, 1)
    if (q == "\047") {
      if (c == "\047") q = ""; else tok = tok c
      j++; continue
    }
    if (q == "\"") {
      # In double quotes a backslash escapes only $ ` " \ and newline; before anything else it stays.
      if (c == "\\" && j < n && index("$`\"\\\n", substr(cmd, j + 1, 1)) > 0) { tok = tok substr(cmd, j + 1, 1); j += 2; continue }
      if (c == "\"") q = ""; else tok = tok c
      j++; continue
    }
    if (c == "\\" && j < n) {
      # A backslash before a path character stays (C:\repo); before a newline it joins the lines.
      c = substr(cmd, j + 1, 1)
      if (c ~ /[A-Za-z0-9._~-]/) { tok = tok "\\"; has = 1; j++; continue }
      if (c != "\n") { tok = tok c; has = 1 }
      j += 2; continue
    }
    if (c == "\047" || c == "\"") { q = c; has = 1; j++; continue }
    if (c == "#" && !has) {
      cs = j
      while (j <= n && substr(cmd, j, 1) != "\n") j++
      note_comment(substr(cmd, cs, j - cs))
      continue
    }
    if (c == " " || c == "\t" || c == "\r") {
      if (has) { T[++NT] = tok; tok = ""; has = 0 }
      j++; continue
    }
    if (c == "<" && substr(cmd, j + 1, 1) == "<" && substr(cmd, j + 2, 1) != "<") {
      # Heredoc `<<[-]WORD`: remember WORD; its body starts after the next newline.
      if (has) { T[++NT] = tok; tok = ""; has = 0 }
      j += 2
      HS[HN + 1] = 0
      if (substr(cmd, j, 1) == "-") { HS[HN + 1] = 1; j++ }
      while (j <= n && substr(cmd, j, 1) ~ /[ \t]/) j++
      w = ""
      while (j <= n) {
        c = substr(cmd, j, 1)
        if (index(" \t\r\n;&|()<>", c) > 0) break
        if (c != "\047" && c != "\"" && c != "\\") w = w c
        j++
      }
      if (w ~ /^[A-Za-z_]/) HW[++HN] = w
      continue
    }
    if (index(";&|()`\n\r", c) > 0) {
      if (has) { T[++NT] = tok; tok = ""; has = 0 }
      segment(); NT = 0
      j++
      if (c == "\n") {
        if (HN > 0) j = heredoc_bodies(cmd, j)
        LINE_SHELL = 0
      }
      continue
    }
    tok = tok c; has = 1; j++
  }
  if (has) T[++NT] = tok
  segment(); NT = 0
}

{ text = (NR == 1) ? $0 : text "\n" $0 }

END {
  cmd = command_of(text)
  if (!FOUND) exit 0
  HOOK_CWD = cwd_of(text)
  base_file = ENVIRON["HG_BASE"]
  if ((getline BASE < base_file) <= 0 || BASE == "") BASE = "main"
  close(base_file)
  sub(/\r$/, "", BASE)
  QN = 1; Q[1] = cmd
  for (qi = 1; qi <= QN && qi <= 20; qi++) analyze(Q[qi])
  if (HIT_REWRITE != "" && !REWRITE_OK) HIT = HIT_REWRITE
  else if (HIT_MAIN != "" && !MAIN_OK) HIT = HIT_MAIN
  else if (HIT_DISCARD != "" && !DISCARD_OK) HIT = HIT_DISCARD
  if (HIT == "") {
    # For chained commands retain distinct risks, with one message per action.
    if (EVENTS["start"]) print "start"
    if (EVENTS["check"] && !EVENTS["commit"]) print "check"
    if (EVENTS["commit"] && !EVENTS["push"] && !EVENTS["publish"]) print "commit"
    if (EVENTS["publish"]) print "publish"
    else if (EVENTS["push"]) print "push"
    if (EVENTS["integrate"]) print "integrate"
    else if (EVENTS["sync"]) print "sync"
    if (EVENTS["tidy"]) print "tidy"
    exit 0
  }
  if (HIT ~ /^main: /) {
    printf "history-guard: denied (%s). Keep the default checkout clean. Use a task branch and follow .agents/rules/change-loop.md for delivery. Only an owner order allows it, with the shell comment `# main-ok: <reason the owner gave>`.", substr(HIT, 7)
    exit 3
  }
  if (HIT ~ /^discard: /) {
    printf "history-guard: denied (%s). It wipes uncommitted work or stashes shared across worktrees. Inspect git status and git stash list first, revert only specific files you own, or re-run with the shell comment `# discard-ok: <reason>`.", substr(HIT, 10)
    exit 3
  }
  printf "history-guard: denied (%s). It rewrites shared history, and another agent may have committed on top. Make a new commit, or undo with `git revert <sha>`. Only a sole writer whose HEAD is its own commit may re-run it with the shell comment `# history-rewrite-ok: <reason>`.", HIT
  exit 3
}
')
# awk exits 3 to deny; any other failure (including an awk error) allows the command.
hg_status=$?
case $hg_status:$hg_reason in
  0:*) shell_events=$hg_reason ;;
  3:history-guard:*)
    printf '%s\n' "$hg_reason" >&2
    return 2 ;;
esac
return 0
}

if [ -z "${HOOKS_SOURCED:-}" ]; then
  case $0 in
    */* | *\\*) hooks_dir=${0%[/\\]*} ;;
    *) hooks_dir=. ;;
  esac
  input=$(cat 2>/dev/null) || exit 0
  history_guard "$input"
  exit
fi
