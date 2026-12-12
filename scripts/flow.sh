# flow.sh: helpers shared by worktree.sh, check.sh and land.sh. Source it after setting FLOW_NAME and SCRIPTS.
# Terms: Main is the main checkout, WtRoot is ../<repo>-wt. Worktrees live in numbered slots WtRoot/w1, w2, ... that stay on
# disk: busy (on a task branch) or parked (detached at a base commit, git config flow.<slot>.parked set to the epoch
# seconds of the park, and of the ignored content only the build folders the stack files declare under 'seed'). Build
# output is hot only at the same absolute path, so a slot keeps its folders and the next task switches branches in place.
# A park in progress is marked by flow.<slot>.parking; the scripts never touch a detached worktree without one of the two.
# A lock is a folder <git common dir>/flow/<name>.lock with an 'owner' file (<pid> <label> <UTC>); a stale one is free
# (lock_state). Order: land.lock before seed.lock. Waits use `read -t` on a FIFO where the shell has it. Why: every process
# start in Git Bash leaks kernel memory on Windows (git-for-windows#6471), so no sleep per round.
# A task record is the git config value branch.<task>.worktree<key>: base and start (worktree.sh new), hold and landed
# (land.sh). git branch -D removes the records with the branch.
# Lists are newline-separated; rows use the unit separator US. Functions that can stop the run never run in $(...).
set -u
export LC_ALL=C
NL='
'
US=$(printf '\037')
# now: NOW is the epoch seconds. bash has a printf builtin for it; another shell starts date.
if [ -n "${BASH_VERSION:-}" ] && printf -v START '%(%s)T' -1 2>/dev/null; then now() { printf -v NOW '%(%s)T' -1; }
else START=$(date +%s); now() { NOW=$(date +%s); }; fi
# A native jq.exe writes CRLF without -b; only Windows shells can run one. A nested flow script takes the parent's answer.
case ${FLOW_JQ_B-unset} in
unset) FLOW_JQ_B=; case ${OSTYPE:-} in msys* | cygwin*) [ "$(printf 1 | command jq -b . 2>/dev/null)" != 1 ] || FLOW_JQ_B=-b ;; esac
    export FLOW_JQ_B ;;
esac
JQ_B=$FLOW_JQ_B
jq() { command jq $JQ_B "$@"; }
HELD_LOCKS= SeedWait=${FLOW_SEED_WAIT:-120} # seconds a run waits for seed.lock; tests/flow.sh sets it short
trap 'for l in $HELD_LOCKS; do rm -rf "$Common/flow/$l.lock"; done' EXIT
trap 'exit 130' INT TERM
unset FLOW_ONLY HAS_ONLY GLOBS KEEP

say() { printf '%s: %s\n' "$FLOW_NAME" "$*"; }
die() { printf '%s: %s\n' "$FLOW_NAME" "$1" >&2; exit "${2:-1}"; }
elapsed() { now; echo $((NOW - ${1:-$START})); }
short() { case $1 in *[!0-9a-f]*) printf '%s' "${1#refs/*/}" ;; *) printf '%.10s' "$1" ;; esac; } # a ref keeps its name
g() { git -c core.quotepath=off "$@"; }
ok() { git "$@" >/dev/null 2>&1; }
join() { awk -v s="$1" 'NR > 1 { printf "%s", s } { printf "%s", $0 }'; }
count() { if [ -n "$1" ]; then printf '%s\n' "$1" | awk 'END { print NR }'; else echo 0; fi; }
json() { printf '%s' "$1" | jq -r "($2) // empty" 2>/dev/null; }
record() { git -C "$Main" config --get "branch.$1.worktree$2"; }
set_record() { g -C "$Main" config "branch.$1.worktree$2" "$3" || die "git config branch.$1.worktree$2 failed"; }
# is_held: land.sh --hold was given for task $1; the record 'accept' of an older land.sh (the owner accepts first) counts too.
is_held() { [ "$(record "$1" hold)" = yes ] || [ "$(record "$1" accept)" = yes ]; }
mtime() { stat -c %Y "$1" 2>/dev/null || stat -f %m "$1"; }
nap() {
    # Waits $1 seconds; `read -t` on a FIFO nobody writes starts no process per call.
    if [ -z "${NAP_FD:-}" ]; then
        NAP_FD=none; f="${TMPDIR:-/tmp}/flow-nap.$$"
        if (read -r -t 1 _ </dev/null) 2>/dev/null && mkfifo "$f" 2>/dev/null && exec 8<>"$f"; then rm -f "$f"; NAP_FD=8; fi
    fi
    if [ "$NAP_FD" = 8 ]; then read -r -t "$1" _ <&8; else sleep "$1"; fi
}
# api: one `glab api` call in the main checkout; API_TEXT keeps the reply. The status is glab's.
api() { API_TEXT=$(cd "$Main" && glab api "$@" 2>&1); }
jqa() { printf '%s' "$API_TEXT" | jq -r "$@" 2>/dev/null; }
is_object() { jqa -e 'type == "object"' >/dev/null; }
requests() {
    # REQS: the merge requests of branch $1 (empty: of every branch) into $2 in state $3, as a JSON list; a failed call
    # or a reply that is no list gives [].
    REQS='[]'; r_from=; [ -z "$1" ] || r_from="source_branch=$1&"
    api "projects/:id/merge_requests?${r_from}target_branch=$2&state=$3&per_page=100" || return 0
    REQS=$(jqa -c 'if type == "array" then [.[] | objects | select(has("sha"))] else [] end') && [ -n "$REQS" ] || REQS='[]'
}
# pick <globs> <1 keep matching | 0 keep the rest> [<only>]: filters stdin paths, ignoring case (NuGet.config is
# nuget.config). '**/' is any folders, '*' and '?' stay within one segment. With <only> a path must also be one of its lines.
# GLOB_RX: the awk function rx(<glob>) that gives the regular expression of a glob; check.sh plans its steps with it.
GLOB_RX='function rx(p,  r, i, c) {
    for (i = 1; i <= length(p); i++) {
        c = substr(p, i, 1)
        if (c == "*") { if (substr(p, i + 1, 2) == "*/") { r = r "(.*/)?"; i += 2 } else if (substr(p, i + 1, 1) == "*") { r = r ".*"; i++ } else r = r "[^/]*" }
        else if (c == "?") r = r "[^/]"; else if (c == "\\" || c == "^") r = r "\\" c; else if (index(".+()[]{}|$", c)) r = r "[" c "]"; else r = r c
    }
    return "^" r "$"
}
'
GLOB_AWK=$GLOB_RX'BEGIN {
    n = split(ENVIRON["GLOBS"], G, "\n"); for (i = 1; i <= n; i++) if (G[i] != "") R[i] = rx(tolower(G[i]))
    only = ENVIRON["HAS_ONLY"] != ""; m = split(ENVIRON["FLOW_ONLY"], O, "\n"); for (i = 1; i <= m; i++) S[O[i]] = 1
}
$0 != "" { h = 0; for (i in R) if (tolower($0) ~ R[i]) { h = 1; break }; if (h == ENVIRON["KEEP"] + 0 && (!only || ($0 in S))) print }'
pick() { GLOBS=$1 KEEP=$2 FLOW_ONLY=${3-} HAS_ONLY=${3+1} awk "$GLOB_AWK"; }

flow_init() {
    Common=$(git -C "$SCRIPTS" rev-parse --path-format=absolute --git-common-dir 2>/dev/null) || die "$SCRIPTS is not inside a git checkout" 2
    Main=${Common%/*}
    WtRoot="${Main%/*}/${Main##*/}-wt"
    # One jq call reads flow.json (the first input) and every stack file.
    set -- "$SCRIPTS"/stacks/*.json
    [ -e "$1" ] || set --
    i_flow='@sh "Base=\(.base) Land=\(.land) BudgetGb=\(.budget_gb // 0) IdleDays=\(.idle_days // 0) KeepParked=\(.keep_parked // 0) LockMinutes=\(.lock_minutes // 30)"'
    i_conf=$(jq -r -n "input as \$f | [inputs] as \$s | (\$f | $i_flow) + @sh \" STACKS=\\(\$s | tojson)\"" "$SCRIPTS/flow.json" "$@") || {
        jq -r "$i_flow" "$SCRIPTS/flow.json" >/dev/null 2>&1 || die "$SCRIPTS/flow.json is not readable JSON" 2
        die "a stack file in $SCRIPTS/stacks is not readable JSON" 2
    }
    eval "$i_conf"
    HasOrigin=; ok -C "$Main" config --get-regexp '^remote\.origin\.' && HasOrigin=1
}
assert_task() {
    case $1 in '' | [!A-Za-z0-9]* | *[!A-Za-z0-9._-]*) die "invalid task name '$1'" 2 ;; esac
    ok check-ref-format "refs/heads/$1" || die "invalid task name '$1'" 2
}
enter_lock() {
    # enter_lock <name> <seconds> <label>: 0 with the lock held, 1 after the wait. A stale lock (lock_state) is taken
    # over, unless another waiter took it meanwhile.
    l_dir="$Common/flow/$1.lock"; l_rounds=$2; l_said=; mkdir -p "$Common/flow"
    while ! mkdir "$l_dir" 2>/dev/null; do
        lock_state "$1" || continue
        l_owner=$OWNER l_stale=$STALE
        if [ -n "$l_stale" ]; then lock_state "$1" && [ "$OWNER" = "$l_owner" ] && say "taking over $1.lock ($l_stale); old holder: $l_owner" && rm -rf "$l_dir"; continue; fi
        [ "$l_rounds" -gt 0 ] || return 1
        [ -n "$l_said" ] || { say "waiting up to $2 s for $1.lock, held by: $l_owner"; l_said=1; }
        nap 1; l_rounds=$((l_rounds - 1))
    done
    printf '%s %s %s\n' "$$" "$3" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" >"$l_dir/owner"
    HELD_LOCKS="$HELD_LOCKS $1"
}
leave_lock() { rm -rf "$Common/flow/$1.lock"; HELD_LOCKS=$(printf '%s' "$HELD_LOCKS" | sed "s/ $1//"); }
lock_state() {
    # Status 1 when lock $1 is free. OWNER: what is known of its holder. STALE: why the lock is free to take: a plain file
    # (the old land.ps1 format "<pid> <verb> <task> <UTC>"), an owner process that is gone, or no readable owner after
    # lock_minutes. Empty STALE: the holder lives.
    s_dir="$Common/flow/$1.lock"; STALE=; OWNER=
    if [ -f "$s_dir" ]; then OWNER="$(cat "$s_dir" 2>/dev/null) (plain file $s_dir)"; STALE='old lock format'; return 0; fi
    s_m=$(mtime "$s_dir" 2>/dev/null) && [ -n "$s_m" ] || return 1
    OWNER=$(cat "$s_dir/owner" 2>/dev/null)
    if [ -n "$OWNER" ]; then kill -0 "${OWNER%% *}" 2>/dev/null || STALE="process ${OWNER%% *} is gone"; return 0; fi
    now; s_age=$((NOW - s_m)); OWNER="unknown: $s_dir has no owner file, age $s_age s"
    [ "$s_age" -le $((LockMinutes * 60)) ] || STALE="no owner after $LockMinutes min"
}
lock_owner() { if lock_state "$1"; then printf '%s' "$OWNER"; else printf 'nobody (free now)'; fi; }

assert_main_clean() {
    # Main stays on base without tracked changes. The fix moves the changes into the task's worktree.
    a_branch=$(g -C "$Main" branch --show-current)
    [ "$a_branch" = "$Base" ] || die "the main checkout $Main is on '$a_branch', not '$Base'. Fix: git -C $Main switch $Base"
    a_dirty=$(g -C "$Main" status --porcelain --untracked-files=no); [ -n "$a_dirty" ] || return 0
    a_list=$(printf '%s\n' "$a_dirty" | sed -e 's/^...//' -e 's/^.* -> //' -e "s/.*/'&'/" | join ' ')
    die "the main checkout must stay clean; it has tracked changes:$NL$(printf '%s\n' "$a_dirty" | sed 's/^/  /')
Fix: move them into a worktree:
  git -C $Main diff --binary HEAD -- $a_list > $WtRoot/$1.patch
  git -C $Main checkout HEAD -- $a_list
  then, in the worktree of '$1': git apply $WtRoot/$1.patch"
}

worktrees() {
    # Linked worktrees (never the main checkout), one row each: path, name (folder), branch (empty when detached), head,
    # parked (epoch of the last park; empty when busy or when parking did not finish) and parking (the commit of a park
    # that park started and did not finish). A detached worktree with neither is not a flow slot.
    w_cfg=$(git -C "$Main" config --get-regexp '^flow\..*\.(parked|parking)$')
    git -C "$Main" worktree list --porcelain | FLOW_CFG=$w_cfg awk -v us="$US" '
        BEGIN { n = split(ENVIRON["FLOW_CFG"], C, "\n"); for (i = 1; i <= n; i++) {
            s = index(C[i], " "); k = substr(C[i], 1, s - 1); v = substr(C[i], s + 1); nm = substr(k, 6); sub(/\.[^.]*$/, "", nm)
            if (k ~ /\.parked$/) P[nm] = (v ~ /^[0-9]+$/ ? v : 0); else Q[nm] = v } }
        /^worktree / { c++; path[c] = substr($0, 10); br[c] = ""; hd[c] = "" }
        /^HEAD / { hd[c] = substr($0, 6) }
        /^branch refs\/heads\// { br[c] = substr($0, 19) }
        END {
            for (i = 2; i <= c; i++) {
                nm = path[i]; sub(/.*\//, "", nm); pk = ""; pg = ""
                if (br[i] == "") { if (nm in Q) pg = Q[nm]; else if (nm in P) pk = P[nm] }
                print path[i] us nm us br[i] us hd[i] us pk us pg
            }
        }'
}
find_slot() {
    # SLOT_PATH, SLOT_NAME, SLOT_BRANCH, SLOT_HEAD of the slot with task $1; status 1 when none has it.
    SLOT_PATH=; SLOT_NAME=; SLOT_BRANCH=; SLOT_HEAD=
    f_rows=$(worktrees)
    while IFS=$US read -r f_p f_n f_b f_h f_k f_q; do
        [ -n "$f_b" ] && [ "$f_b" = "$1" ] && { SLOT_PATH=$f_p; SLOT_NAME=$f_n; SLOT_BRANCH=$f_b; SLOT_HEAD=$f_h; return 0; }
    done <<EOF
$f_rows
EOF
    return 1
}
areas() {
    # A path's area: its first two segments under src, tests, crates, apps or packages, else its first segment.
    awk -F/ 'NF > 2 && $1 ~ /^(src|tests|crates|apps|packages)$/ { print $1 "/" $2; next } NF { print $1 }' | sort -u
}
open_work() {
    # Every other open task, one row each: task, path, number of files changed since its merge base (committed or not),
    # areas joined by ", ".
    worktrees | while IFS=$US read -r o_p o_n o_b o_h o_k o_q; do
        [ -n "$o_b" ] && [ "$o_b" != "$1" ] && [ -d "$o_p" ] || continue
        o_base=$(record "$o_b" base) || o_base=$Base
        o_files=$(g -C "$o_p" diff --name-only --merge-base "refs/heads/$o_base" 2>/dev/null </dev/null)
        printf '%s\n' "$o_b$US$o_p$US$(count "$o_files")$US$(printf '%s\n' "$o_files" | areas | join ', ')"
    done
}
seed_folders() {
    # Repo-relative build folders of every seed entry under $1: 'paths' as given, git-ignored 'names' anywhere.
    printf '%s' "$STACKS" | jq -r '.[].seed[]?.paths[]?' | while IFS= read -r s_p; do [ -d "$1/$s_p" ] && printf '%s\n' "$s_p"; done
    s_names=$(printf '%s' "$STACKS" | jq -r '.[].seed[]?.names[]?'); [ -n "$s_names" ] || return 0
    s_root=$1; set --
    while IFS= read -r s_n; do set -- "$@" -o -name "$s_n"; done <<EOF
$s_names
EOF
    shift
    (cd "$s_root" && find . -type d \( \( "$@" \) -print -prune -o \( -name .git -o -name node_modules -o -name target -o -name tmp \) -prune \)) |
        sed 's|^\./||' | git -C "$s_root" check-ignore --stdin
}
bytes() { if [ -e "$1" ]; then du -sk "$1" 2>/dev/null | awk '{ print $1 * 1024 }'; else echo 0; fi; }
trim() {
    # trim <root> <name>: runs the 'trim' command of every seed entry in <root>, with FLOW_IDLE_DAYS set to idle_days. A
    # failing trim is named, never fatal. The log lies in <common dir>/flow, since a park cleans the slot. Run under seed.lock.
    t_log="$Common/flow/trim-$2.log"; mkdir -p "$Common/flow"; : >"$t_log"
    printf '%s' "$STACKS" | jq -r '.[].seed[]? | .trim // empty' | while IFS= read -r t_c; do
        now; t_clock=$NOW; (cd "$1" && FLOW_IDLE_DAYS=$IdleDays sh -c "${CHECK_WRAPPER:-} sh -c \"\$1\"" _ "$t_c") >>"$t_log" 2>&1 </dev/null
        say "trim $2: $t_c exited $? in $(elapsed "$t_clock") s (log $t_log)"
    done
}
park() {
    # park <path> <name> <branch> <commit> [discard]: detaches the slot at the commit, deletes its task branch, removes
    # every untracked and ignored file except the declared build folders, and records the park time. LEFT names what is
    # left over; empty means parked. Run under seed.lock. Without discard it refuses while the slot has uncommitted or
    # untracked, not ignored files, and changes nothing. flow.<slot>.parking holds the commit until the park is done,
    # so sweep resumes only a park this function started.
    cd "$Main" || exit 1
    p_path=$1; p_key="flow.$2"; LEFT=
    if [ -z "${5:-}" ]; then
        p_dirty=$(g -C "$p_path" status --porcelain --untracked-files=all | cut -c4- | join ', ')
        [ -z "$p_dirty" ] || { LEFT="slot $p_path has uncommitted or untracked files: $p_dirty. Commit them in a task or remove them, then run worktree.sh sweep"; return; }
    fi
    g -C "$Main" config "$p_key.parking" "$4"
    if [ -n "${5:-}" ]; then p_out=$(g -C "$p_path" switch -q --detach --discard-changes "$4" 2>&1); else p_out=$(g -C "$p_path" switch -q --detach "$4" 2>&1); fi ||
        { g -C "$Main" config --unset "$p_key.parking"; LEFT="slot $p_path: git switch failed: $p_out"; return; }
    [ -z "$3" ] || g -C "$Main" branch -D -q "$3" >/dev/null 2>&1
    set --
    while IFS= read -r p_e; do [ -z "$p_e" ] || set -- "$@" -e "$p_e"; done <<EOF
$(printf '%s' "$STACKS" | jq -r '.[].seed[]? | (.names[]?), (.paths[]? | "/" + .)')
EOF
    # Keep root-anchored exclusions such as /rust/target literal when Git Bash calls native git.
    p_out=$(cd "$p_path" && MSYS_NO_PATHCONV=1 g clean -fdxq "$@" 2>&1); p_code=$?
    p_held=$(printf '%s\n' "$p_out" | sed -e '/failed to remove/!d' -e 's/^warning: failed to remove \([^:]*\):.*$/\1/' | join ', ')
    if [ "$p_code" -ne 0 ] || [ -n "$p_held" ]; then
        LEFT="slot $p_path: held ${p_held:-$(printf '%s' "$p_out" | tr '\n' ' ')}. Stop the process that holds them, then run worktree.sh sweep"; return
    fi
    g -C "$Main" config "$p_key.parked" "$(date +%s)"
    g -C "$Main" config --unset "$p_key.parking"
}
is_landed() {
    # True when land recorded the branch tip as landed, or a merged request of the branch into $2 has the tip as its
    # head. Why: a squash merge puts a new commit on the base, so the tip never becomes an ancestor of the base.
    t_tip=$(git -C "$Main" rev-parse --verify --quiet "refs/heads/$1") || return 1
    [ "$(record "$1" landed)" = "$t_tip" ] && return 0
    [ -n "$HasOrigin" ] && command -v glab >/dev/null 2>&1 || return 1
    requests "$1" "$2" merged
    [ "$(printf '%s' "$REQS" | jq --arg t "$t_tip" '[.[] | select(.sha == $t)] | length')" -gt 0 ]
}
is_merged() {
    # True when the branch was started by new, has own commits and they reached $2: through a merge (not only base
    # commits it took in) or a squash merge (is_landed). A branch without the start record is not a flow task.
    t_tip=$(git -C "$Main" rev-parse --verify --quiet "refs/heads/$1"); t_start=$(record "$1" start)
    [ -n "$t_tip" ] && [ -n "$t_start" ] && [ "$t_tip" != "$t_start" ] || return 1
    if ok -C "$Main" merge-base --is-ancestor "$t_tip" "refs/heads/$2"; then
        ! git -C "$Main" rev-list --first-parent "refs/heads/$2" "^$t_start" | grep -qx "$t_tip"; return
    fi
    is_landed "$1" "$2"
}
