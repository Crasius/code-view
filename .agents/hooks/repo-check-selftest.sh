#!/bin/sh
# repo-check-selftest: the self-test of check 3 of repo-check.sh (what a push would publish).
#   sh .agents/hooks/repo-check-selftest.sh [<hook>]
# Builds one scratch repository, runs the hook (default: repo-check.sh beside this file) in it
# under an invented login and prints one line per case, "ok <case>" or "FAIL <case>: expected ...,
# got ...", then the count. Exit 0 = every case ok, 1 = a case failed.
# Hermetic: everything lives in a scratch folder that is removed on exit; git reads no system
# and no global config but a scratch file; the login variables name the invented login; no
# network. Invented names and example.com addresses only.
# A case holds only what every git from 2.39 strips and every awk (gawk, mawk, BSD awk) matches.
# Process starts are slow on Windows, so the commits that need a given author only come from
# git fast-import (one run, and one more for a message with control bytes), and most cases share
# one hook run; a real git commit is made where the case
# is about what git itself writes.
# scripts/check.sh runs it in step hygiene when the hook or this file changed.
# POSIX sh.

nl='
'
here=${0%/*}
[ "$here" = "$0" ] && here=.
hook=${1:-$here/repo-check.sh}
case $hook in
  /* | [A-Za-z]:[/\\]*) ;;
  *) hook=$PWD/$hook ;;
esac
[ -f "$hook" ] || {
  printf 'repo-check-selftest: no hook at %s\n' "$hook"
  exit 1
}

scratch=$(mktemp -d 2>/dev/null) || {
  scratch=${TMPDIR:-/tmp}/repo-check-selftest.$$
  mkdir "$scratch" || exit 1
}
trap 'rm -rf "$scratch"' EXIT
trap 'exit 1' HUP INT TERM

# The invented login. The leak test in findings() spells it as a case-insensitive pattern.
login=mariaschulz
mkdir "$scratch/$login" "$scratch/repo" || exit 1
HOME=$scratch/$login
USERPROFILE=$HOME
USERNAME=$login
USER=$login
LOGNAME=$login
GIT_CONFIG_GLOBAL=$scratch/gitconfig
GIT_CONFIG_NOSYSTEM=1
export HOME USERPROFILE USERNAME USER LOGNAME GIT_CONFIG_GLOBAL GIT_CONFIG_NOSYSTEM
unset CI EMAIL GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_AUTHOR_DATE GIT_COMMITTER_NAME \
  GIT_COMMITTER_EMAIL GIT_COMMITTER_DATE GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR \
  GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_NAMESPACE GIT_CONFIG_PARAMETERS \
  GIT_CONFIG_COUNT GIT_CEILING_DIRECTORIES
global_plain='[init]
	defaultBranch = main
[commit]
	gpgSign = false
'
printf '%s' "$global_plain" >"$GIT_CONFIG_GLOBAL"
repo=$scratch/repo
cd "$repo" || exit 1
git init -q || exit 1
# git init's own settings; each case writes them back with its identity.
repo_config=""
while IFS= read -r line; do repo_config=$repo_config$line$nl; done <.git/config
own='Northwind Dev <dev@example.com>'
set_identity() {
  printf '%s%s' "$repo_config" "$1" >.git/config
}

passed=0
failed=0
check() {
  if [ "$2" = "$3" ]; then
    passed=$((passed + 1))
    printf 'ok %s\n' "$1"
  else
    failed=$((failed + 1))
    printf 'FAIL %s: expected %s, got %s\n' "$1" "${2:-nothing}" "${3:-nothing}"
  fi
}

# Runs the hook in the scratch repository: $out is its output, $code its exit code.
run_hook() {
  out=$(sh "$hook" 2>&1)
  code=$?
}

# $out as "<hash> <tag>" lines in $found, a tag per finding: ident, message-folder,
# message-name, "line <file>:<line>" or "other <line>". A finding that shows the login, in any
# case, gets the tag "leak" in front.
findings() {
  found=""
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    leak=""
    case $line in *[Mm][Aa][Rr][Ii][Aa][Ss][Cc][Hh][Uu][Ll][Zz]*) leak="leak " ;; esac
    rest=${line#repo-check: commit }
    if [ "$rest" = "$line" ]; then
      found="$found- ${leak}other $line$nl"
      continue
    fi
    hash=${rest%%, *}
    rest=${rest#*, }
    place=${rest%%: *}
    what=${rest#*: }
    case $place:$what in
      'author or committer:'*) tag=ident ;;
      'message:names the user folder'*) tag=message-folder ;;
      'message:holds'*) tag=message-name ;;
      *':adds a line'*) tag="line $place" ;;
      *) tag="other $place: $what" ;;
    esac
    found="$found$hash $leak$tag$nl"
  done <<EOF
$out
EOF
}

# "exit <code>" and the tags of $out joined by ";", for a run whose range holds one case.
summary() {
  findings
  got="exit $code"
  sep=": "
  while read -r hash tag; do
    [ -n "$hash" ] || continue
    got="$got$sep$tag"
    sep=";"
  done <<EOF
$found
EOF
}

# A real commit, made by git under the case's configuration, alone in the range: an unborn
# branch makes it a root commit that origin/main does not reach.
own_commit() {
  git symbolic-ref HEAD "refs/heads/$1" && git commit -q --allow-empty -m "case $1"
}

# Every commit that needs a given author, from one fast-import. base is origin/main; main holds
# one commit (or two, or a merge) per case, its subject "case <label>: ...". F is the machine's
# global identity, holding the login: mariaschulz <mariaschulz@example.com>. The identity is set
# first: git writes the reflogs under it, and without one it takes the operating system's account.
set_identity "[user]
	name = Northwind Dev
	email = dev@example.com
"
git fast-import --quiet <<'EOF' || exit 1
commit refs/heads/base
mark :1
author Northwind Dev <dev@example.com> 1700000000 +0000
committer Northwind Dev <dev@example.com> 1700000000 +0000
data <<END
Start
END

commit refs/heads/main
mark :2
author mariaschulz <mariaschulz@example.com> 1700000100 +0000
committer Northwind Dev <dev@example.com> 1700000100 +0000
data <<END
case a: Change the parser
END
from :1

commit refs/heads/main
mark :3
author Northwind Dev <dev@example.com> 1700000200 +0000
committer mariaschulz <mariaschulz@example.com> 1700000200 +0000
data <<END
case b: Change the lexer
END

commit refs/heads/main
mark :4
author mariaschulz <mariaschulz@example.com> 1700000300 +0000
committer mariaschulz <mariaschulz@example.com> 1700000300 +0000
data <<END
case c: Change the theme
END

commit refs/heads/main
mark :5
author mariaschulz <mariaschulz@example.com> 1700000400 +0000
committer mariaschulz <mariaschulz@example.com> 1700000400 +0000
data <<END
case c: Change the icons
END

commit refs/heads/main
mark :6
author Maria S <mariaschulz@example.com> 1700000500 +0000
committer Northwind Dev <dev@example.com> 1700000500 +0000
data <<END
case d: Change the cache
END

commit refs/heads/main
mark :7
author mariaschulzen mariaschulz_x 2mariaschulz <xmariaschulz@example.com> 1700000600 +0000
committer Northwind Dev <dev@example.com> 1700000600 +0000
data <<END
case e: Change the store
END

commit refs/heads/main
mark :8
author MariaSchulz <dev3@example.com> 1700000700 +0000
committer Northwind Dev <dev@example.com> 1700000700 +0000
data <<END
case f: Change the tabs
END

commit refs/heads/main
mark :9
author Ada Contributor <ada@example.com> 1700000800 +0000
committer Ada Contributor <ada@example.com> 1700000800 +0000
data <<END
case g: Change the docs
END

commit refs/heads/main
mark :10
author Northwind Dev <dev@example.com> 1700000900 +0000
committer Northwind Dev <dev@example.com> 1700000900 +0000
data <<END
case j-ours: Change the menu
END

commit refs/heads/side
mark :11
author Northwind Dev <dev@example.com> 1700001000 +0000
committer Northwind Dev <dev@example.com> 1700001000 +0000
data <<END
case j-theirs: Change the footer
END
from :9

commit refs/heads/main
mark :12
author mariaschulz <mariaschulz@example.com> 1700001100 +0000
committer mariaschulz <mariaschulz@example.com> 1700001100 +0000
data <<END
case j: Merge branch 'side'
END
from :10
merge :11

commit refs/heads/main
mark :13
author Northwind Dev <dev@example.com> 1700001200 +0000
committer Northwind Dev <dev@example.com> 1700001200 +0000
data <<END
case l1: Read the log at C:\Users\robin\logs\run.log
END

commit refs/heads/main
mark :14
author Northwind Dev <dev@example.com> 1700001300 +0000
committer Northwind Dev <dev@example.com> 1700001300 +0000
data <<END
case l2: Logs sit under C:\Users\<name>\logs, /home/you/logs and /users/123
END

commit refs/heads/main
mark :15
author Northwind Dev <dev@example.com> 1700001400 +0000
committer Northwind Dev <dev@example.com> 1700001400 +0000
data <<END
case l3: Ask mariaschulz about the cache
END

commit refs/heads/main
mark :16
author Northwind Dev <dev@example.com> 1700001500 +0000
committer Northwind Dev <dev@example.com> 1700001500 +0000
data <<END
case l4: Add the notes
END
M 100644 inline notes.txt
data <<END
plain
owner mariaschulz here
END

commit refs/heads/main
mark :17
author Northwind Dev <dev@example.com> 1700001600 +0000
committer Northwind Dev <dev@example.com> 1700001600 +0000
data <<END
case l5: Add the example
END
M 100644 inline example.txt
data <<END
/home/ada/x
END

commit refs/heads/main
mark :18
author Northwind Dev <dev@example.com> 1700001700 +0000
committer Northwind Dev <dev@example.com> 1700001700 +0000
data <<END
case l6: Link example.com/home/robin
END

commit refs/heads/main
mark :19
author Northwind Dev <dev@example.com> 1700001800 +0000
committer Northwind Dev <dev@example.com> 1700001800 +0000
data <<END
case l7: Read /home/MariaSchulz/run.log
END

EOF
# A message whose lines start with the bytes the hook marks a commit (\001), its end (\002) and
# an identity line (\003) with: the lines after them are still checked, under the right commit.
# printf writes the bytes, so this commit comes from a second fast-import.
printf 'commit refs/heads/main\nauthor Northwind Dev <dev@example.com> 1700001900 +0000
committer Northwind Dev <dev@example.com> 1700001900 +0000\ndata <<END\ncase l8: Change the parser again
\n\002x\nRead C:\\Users\\robin\\run.log\n\001y\n\003z\nAsk %s about it\nEND\nfrom refs/heads/main^0\n\n' \
  "$login" | git fast-import --quiet || exit 1

# (k) Without origin/main the hook prints nothing, although main holds findings.
run_hook
summary
check 'k: no origin/main: silent' 'exit 0' "$got"

git update-ref refs/remotes/origin/main refs/heads/base || exit 1

# The commits of main, one hook run: each label's tags in the order the hook prints them.
labels=$(git log --format='%h %s' refs/heads/main) || exit 1
run_hook
findings
check 'main: a range with findings exits 1' 'exit 1' "exit $code"
labeled=""
while read -r hash tag; do
  [ -n "$hash" ] || continue
  label=unknown
  while read -r h subject; do
    if [ "$h" = "$hash" ]; then
      label=${subject#case }
      label=${label%%:*}
      break
    fi
  done <<EOF
$labels
EOF
  labeled="$labeled$label $tag$nl"
done <<EOF
$found
EOF
while IFS='|' read -r label want name; do
  got=""
  while read -r l tag; do
    [ "$l" = "$label" ] && got="${got:+$got;}$tag"
  done <<EOF
$labeled
EOF
  check "$name" "$want" "$got"
done <<'EOF'
a|ident|a: author holds the login, committer is the clone's identity: reported
b|ident|b: committer holds the login, author is the clone's identity: reported
c|ident;ident|c: author and committer hold the login: one finding per commit
d|ident|d: the login only in the mail address: reported
e||e: the login inside a longer word: silent
f|ident|f: the login in another case: reported
g||g: a contributor's identity without the login: silent
j-ours||j: the merge's first parent under the clone's identity: silent
j-theirs||j: the merged commit under the clone's identity: silent
j|ident|j: a merge commit under a foreign identity with the login: reported
l1|message-folder|l1: a user folder path in a message: reported, the name masked
l2||l2: placeholder user folder paths in a message: silent
l3|message-name|l3: the login in a message: reported
l4|line notes.txt:2|l4: an added line with the login: reported with file:line
l5||l5: an added line with /home/ada/x: silent
l6||l6: a URL path with /home/: silent
l7|message-folder;message-name|l7: the login as a user folder: both findings, no name shown
l8|message-folder;message-name|l8: message lines that start with a marker byte: still checked
EOF
unknown=""
while read -r l tag; do
  [ "$l" = unknown ] && unknown="$unknown$tag;"
done <<EOF
$labeled
EOF
check 'main: no finding outside a case' '' "$unknown"

# (k) With CI set the hook prints nothing.
out=$(CI=true sh "$hook" 2>&1)
code=$?
summary
check 'k: CI set: silent' 'exit 0' "$got"

# (k) An empty range.
git symbolic-ref HEAD refs/heads/base || exit 1
run_hook
summary
check 'k: an empty range: silent' 'exit 0' "$got"

# (h) The clone's own local identity holds the login.
set_identity "[user]
	name = $login
	email = $login@example.com
"
own_commit h || exit 1
run_hook
summary
check "h: the clone's own identity holds the login: silent" 'exit 0' "$got"

# (f) The clone's identity in another case: both sides of the comparison need folding.
set_identity "[user]
	name = MariaSchulz
	email = MariaSchulz@Example.com
"
git symbolic-ref HEAD refs/heads/f-case || exit 1
GIT_AUTHOR_NAME=mariaschulz GIT_AUTHOR_EMAIL=mariaschulz@example.com \
  GIT_COMMITTER_NAME=MARIASCHULZ GIT_COMMITTER_EMAIL=MARIASCHULZ@EXAMPLE.COM \
  git commit -q --allow-empty -m 'case f-case' || exit 1
run_hook
summary
check "f: the clone's identity in another case: silent" 'exit 0' "$got"

# (i) Git writes another identity than user.name and user.email say; the hook must take git's.
set_identity "[user]
	name = $login,
	email = dev@example.com
"
own_commit i-comma || exit 1
run_hook
summary
check 'i: user.name with a trailing comma, which git strips: silent' 'exit 0' "$got"

set_identity "[user]
	name = Northwind Dev
	email = dev@example.com
[author]
	name = $login
	email = $login@example.com
"
own_commit i-author || exit 1
run_hook
summary
check 'i: author.name and author.email before user.*: silent' 'exit 0' "$got"

set_identity "[user]
	name = Northwind Dev
	email = dev@example.com
[committer]
	name = $login
	email = $login@example.com
"
own_commit i-committer || exit 1
run_hook
summary
check 'i: committer.name and committer.email before user.*: silent' 'exit 0' "$got"

set_identity "[user]
	name = $login
"
EMAIL=$login@example.com
export EMAIL
own_commit i-email || exit 1
run_hook
summary
unset EMAIL
check 'i: user.email unset, EMAIL set: silent' 'exit 0' "$got"

# (m) The stated limit: a clone whose only identity is the global one, holding the login, does
# not report its own commit.
set_identity ""
printf '%s[user]\n\tname = %s\n\temail = %s@example.com\n' "$global_plain" "$login" "$login" >"$GIT_CONFIG_GLOBAL"
own_commit m || exit 1
run_hook
summary
check 'm: the global identity as the clone'\''s own (the limit): silent' 'exit 0' "$got"

# (n) Login names shorter than four bytes or generic are no names: an author made of them is
# silent. The variables go on the hook's command, not on a function call.
git symbolic-ref HEAD refs/heads/n || exit 1
GIT_AUTHOR_NAME='admin ann' GIT_AUTHOR_EMAIL=x@example.com git commit -q --allow-empty -m 'case n' || exit 1
out=$(USERNAME=admin USER=ann sh "$hook" 2>&1)
code=$?
summary
check 'n: short and generic login names: silent' 'exit 0' "$got"

printf '%s passed, %s failed\n' "$passed" "$failed"
[ "$failed" -eq 0 ]
