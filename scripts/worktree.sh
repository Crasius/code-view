#!/bin/sh
# worktree.sh: one slot per task in ../<repo>-wt/w<n>. A parked slot is switched to the next task in place, so its build
# output stays hot (it is valid only at the same absolute path); nothing is copied.
#   new <task> [--base <branch>]  fast-forward main, take the newest parked slot or add a cold one; last stdout line: the path
#   path <task>                   the slot path of a task; exit 1 when no slot has that task
#   list                          every slot: name, task or parked, age; a task also with its changed files and areas
#   status                        every open task: hold, merge request, pipeline, what it waits for.
#                                 Once a day: how far the toolkit lock is behind a local toolkit checkout
#   drop <task> [--discard]       park the slot and delete the branch; --discard drops dirty or unmerged work (owner only)
#   sweep [--dry-run]             remove leftover w<n> folders, park merged tasks, finish marked parks, trim parked slots
#                                 and the main checkout, remove parked slots over budget (main counts, is never removed);
#                                 every other folder and detached worktree under ../<repo>-wt is listed as kept, not ours
# Exit: 0 done, 1 refused, 2 usage. Seed entries of scripts/stacks/*.json name the build folders a parked slot keeps and their trim.
FLOW_NAME=worktree
case $0 in */*) SCRIPTS=${0%/*} ;; *) SCRIPTS=. ;; esac
SCRIPTS=$(cd "$SCRIPTS" && pwd)
. "$SCRIPTS/flow.sh"
flow_init
Command=${1:-}; [ $# -eq 0 ] || shift
Task= Requested= Discard= DryRun= Rest=
while [ $# -gt 0 ]; do
    case $1 in
    --base) [ $# -ge 2 ] || Rest=1; Requested=${2:-}; [ $# -lt 2 ] || shift ;;
    --discard) Discard=1 ;;
    --dry-run) DryRun=1 ;;
    -*) Rest=1 ;;
    *) if [ -z "$Task" ]; then Task=$1; else Rest=1; fi ;;
    esac
    shift
done
usage() { die 'usage: worktree.sh new <task> [--base <branch>] | path <task> | list | status | drop <task> [--discard] | sweep [--dry-run]' 2; }
need_task() { [ -n "$Task" ] && [ -z "$Rest" ] || usage; }
no_task() { [ -z "$Task" ] && [ -z "$Rest" ] || usage; }
age() { awk -v s=$(($(date +%s) - $1)) 'BEGIN { if (s < 3600) printf "%.0f min", s / 60; else if (s < 86400) printf "%.1f h", s / 3600; else printf "%.1f d", s / 86400 }'; }
dirty() { [ -n "$(g -C "$1" status --porcelain --untracked-files=normal)" ]; }
gb() { awk -v b="$1" 'BEGIN { printf "%.2f", b / 1073741824 }'; }
table() {
    # Rows of US-separated fields, the first one the header, as aligned columns under a dashed line.
    awk -F"$US" '{ for (i = 1; i <= NF; i++) { c[NR, i] = $i; if (length($i) > w[i]) w[i] = length($i) } if (NF > nf) nf = NF }
        END { for (r = 1; r <= NR; r++) { l = ""; for (i = 1; i <= nf; i++) l = l sprintf(i < nf ? "%-" w[i] "s " : "%s", c[r, i]); sub(/ +$/, "", l); print l
            if (r == 1) { l = ""; for (i = 1; i <= nf; i++) { d = sprintf("%" w[i] "s", ""); gsub(/ /, "-", d); l = l d (i < nf ? " " : "") } print l } } }'
}
remove_slot() {
    # Seed folders go first: git worktree remove follows the NTFS junctions in node_modules on Windows and deletes the
    # files behind them, in a package store other checkouts share. rm -rf removes a junction, not its target.
    [ ! -d "$1" ] || seed_folders "$1" | while IFS= read -r r_f; do rm -rf "${1:?}/$r_f"; done
    git -C "$Main" worktree remove --force --force "$1" 2>/dev/null || { rm -rf "$1"; git -C "$Main" worktree prune; }
    git -C "$Main" config --remove-section "flow.$2" 2>/dev/null
    [ ! -e "$1" ]
}

cmd_new() {
    need_task; assert_task "$Task"
    from=${Requested:-$Base}
    ! ok -C "$Main" show-ref --verify --quiet "refs/heads/$Task" || die "branch '$Task' exists"
    ok -C "$Main" show-ref --verify --quiet "refs/heads/$from" || die "base '$from' is not a local branch; pass a branch name such as '$Base'"
    assert_main_clean "$Task"
    if [ -n "$HasOrigin" ]; then
        if ! g -C "$Main" fetch --prune --quiet origin; then say 'NOTE: git fetch failed; the worktree starts from the local base'
        elif ok -C "$Main" rev-parse --verify --quiet "refs/remotes/origin/$Base"; then
            [ -z "$(g -C "$Main" rev-list "refs/remotes/origin/$Base..refs/heads/$Base")" ] ||
                die "'$Base' in $Main has commits that origin lacks; only land writes '$Base'. Move them to a task branch."
            g -C "$Main" merge --ff-only --quiet "refs/remotes/origin/$Base" || die "git merge --ff-only origin/$Base failed in $Main"
        fi
    fi
    enter_lock seed "$SeedWait" "new $Task" || die "seed.lock wait over $SeedWait s; held by: $(lock_owner seed). Run new again"
    mkdir -p "$WtRoot"
    all=$(worktrees)
    gone=$(printf '%s\n' "$all" | awk -F"$US" '$5 != "" { print $1 }' | while IFS= read -r p; do [ -e "$p" ] || echo "${p##*/}"; done)
    for n in $gone; do git -C "$Main" config --remove-section "flow.$n" 2>/dev/null; say "NOTE: parked slot $n is gone from disk; its record is cleared"; done
    [ -z "$gone" ] || { git -C "$Main" worktree prune; all=$(worktrees); }
    slot=$(printf '%s\n' "$all" | awk -F"$US" '$5 != "" && (best == "" || $5 + 0 > top) { best = $0; top = $5 + 0 } END { if (best != "") print best }')
    warm=
    if [ -n "$slot" ]; then
        IFS=$US; set -f; set -- $slot; set +f; unset IFS; wt=$1 n=$2 h=$4 k=$5
        g -C "$wt" switch -q -c "$Task" "refs/heads/$from" || die "git switch -c $Task in $wt failed; the slot stays parked"
        git -C "$Main" config --unset "flow.$n.parked"
        while IFS= read -r e <&3; do
            miss=; eval "set -- $(json "$e" '[.paths[]?] | @sh')"; for x; do [ -e "$wt/$x" ] || miss=1; done
            eval "set -- $(json "$e" '[.key[]?] | @sh')"
            [ -z "$miss" ] && { [ $# -eq 0 ] || ok -C "$wt" diff --quiet "$h" HEAD -- "$@"; } || warm="$warm$(json "$e" .warm)$NL"
        done 3<<EOF
$(printf '%s' "$STACKS" | jq -c '.[].seed[]? | select(.warm)')
EOF
        how="slot $n reused, parked $(age "$k") ago"
    else
        n=1; while [ -e "$WtRoot/w$n" ] || printf '%s\n' "$all" | cut -d"$US" -f2 | grep -qx "w$n"; do n=$((n + 1)); done
        wt="$WtRoot/w$n"
        g -C "$Main" worktree add --quiet "$wt" -b "$Task" "refs/heads/$from" || die 'git worktree add failed'
        warm=$(printf '%s' "$STACKS" | jq -r '.[].seed[]? | .warm // empty')
        how="NOTE: new slot w$n starts cold; its first build compiles everything once"
    fi
    set_record "$Task" base "$from"
    set_record "$Task" start "$(git -C "$Main" rev-parse "refs/heads/$from")"
    leave_lock seed
    mkdir -p "$wt/tmp"
    printf '%s\n' "$warm" | while IFS= read -r c; do
        [ -n "$c" ] || continue
        clock=$(date +%s); (cd "$wt" && sh -c "${CHECK_WRAPPER:+$CHECK_WRAPPER }sh -c '$c'") >"$wt/tmp/warm.log" 2>&1 </dev/null
        say "warm: $c exited $? in $(elapsed "$clock") s (log $wt/tmp/warm.log)"
    done
    open_work "$Task" | while IFS=$US read -r t p c a; do say "open: $t ($c files; areas: $a)"; done
    case $wt in //*) say "NOTE: free space is not checked on a network path ($wt)" ;; *) free=$(df -Pk "$wt" | awk 'NR == 2 { print $4 }')
        [ "${free:-0}" -ge 20971520 ] || say "WARNING: $(gb $((${free:-0} * 1024))) GB free on the volume; run worktree.sh sweep" ;; esac
    say "ready in $(elapsed) s ($how)"
    printf '%s\n' "$wt"
}

cmd_drop() {
    need_task; assert_task "$Task"
    ok -C "$Main" show-ref --verify --quiet "refs/heads/$Task" || die "no branch '$Task'"
    find_slot "$Task"
    into=$(record "$Task" base) || into=$Base
    if [ -z "$Discard" ]; then
        [ -z "$SLOT_PATH" ] || ! dirty "$SLOT_PATH" || die "$SLOT_PATH has uncommitted or untracked files. Commit them, or drop with --discard (destructive: the owner decides)"
        ok -C "$Main" merge-base --is-ancestor "refs/heads/$Task" "refs/heads/$into" || is_landed "$Task" "$into" ||
            die "branch '$Task' is not merged into '$into'. Land it, or drop with --discard (destructive: the owner decides)"
    fi
    enter_lock seed "$SeedWait" "drop $Task" || die "seed.lock wait over $SeedWait s; held by: $(lock_owner seed). Run drop again"
    if [ -n "$SLOT_PATH" ]; then park "$SLOT_PATH" "$SLOT_NAME" "$SLOT_BRANCH" "refs/heads/$into" "$Discard"
    else LEFT=; out=$(g -C "$Main" branch -D -q "$Task" 2>&1) || LEFT="branch $Task: git branch -D failed: $out"; fi
    leave_lock seed
    [ -z "$LEFT" ] || die "left over: $LEFT"
    say "dropped $Task${SLOT_PATH:+; slot $SLOT_NAME parked}"
}

cmd_status() {
    no_task
    api_ok=; [ -z "$HasOrigin" ] || ! command -v glab >/dev/null 2>&1 || api_ok=1
    open='[]'; [ -z "$api_ok" ] || { requests '' "$Base" opened; open=$REQS; }
    rows="Task${US}Slot${US}Hold${US}Request${US}Pipeline${US}WaitsFor"; any=
    all=$(worktrees)
    while IFS=$US read -r p n b h k q <&3; do
        [ -n "$b" ] || continue
        any=1; held=; ! is_held "$b" || held=yes
        iid=$(printf '%s' "$open" | jq -r --arg b "$b" '[.[] | select(.source_branch == $b)][0].iid // empty')
        pipe=; [ -z "$iid" ] || { pipe=none; api "projects/:id/merge_requests/$iid" && is_object && [ "$(jqa '.head_pipeline | type')" = object ] && pipe=$(jqa '.head_pipeline.status // ""'); }
        if [ -z "$api_ok" ]; then waits='land (no origin or glab: local view)'
        elif [ -z "$iid" ]; then waits=land
        else
            case $pipe in
            created | waiting_for_resource | preparing | pending | running) waits='the pipeline' ;;
            success) if [ -n "$held" ]; then waits="the review or the owner's go, then land --go"; else waits='the auto-merge'; fi ;;
            *) waits='a fix, then land' ;;
            esac
        fi
        rows="$rows$NL$b$US$n$US${held:--}$US${iid:+!$iid}$US$pipe$US$waits"
    done 3<<EOF
$all
EOF
    if [ -n "$any" ]; then printf '%s\n' "$rows" | table; else say 'no open task'; fi
    lock="$Main/.agents/toolkit.lock.yaml"; kit=${AI_TOOLKIT_HOME:-$HOME/ai-toolkit}; mark="$Common/flow/toolkit-note"
    [ -f "$lock" ] && [ -e "$kit/.git" ] || return 0
    [ ! -f "$mark" ] || [ -z "$(find "$mark" -mmin -1440 2>/dev/null)" ] || return 0
    mkdir -p "$Common/flow"; : >"$mark"
    sha=$(sed -n 's/^toolkit:[[:space:]]*\([0-9a-f]\{7,40\}\).*/\1/p' "$lock" | head -n 1); [ -n "$sha" ] || return 0
    git -C "$kit" fetch --quiet origin 2>/dev/null
    behind=$(git -C "$kit" rev-list --count "$sha..refs/remotes/origin/main" 2>/dev/null)
    case $behind in [1-9]*) say "NOTE: toolkit lock is $behind commits behind" ;; esac
}

cmd_sweep() {
    no_task
    enter_lock seed "$SeedWait" sweep || die "seed.lock wait over $SeedWait s; held by: $(lock_owner seed). Run sweep again later"
    rows="What${US}Item${US}Action"; nrows=0
    row() { rows="$rows$NL$1$US$2$US$3"; nrows=$((nrows + 1)); }
    would() { if [ -n "$DryRun" ]; then echo "would $2"; elif [ "$1" = 1 ]; then echo "${2%e}ed"; else echo 'held, kept'; fi; }
    [ -n "$DryRun" ] || git -C "$Main" worktree prune
    all=$(worktrees); known=$(printf '%s\n' "$all" | cut -d"$US" -f1)
    for full in "$WtRoot"/* "$WtRoot"/.[!.]*; do
        # Only a w<n> folder that no worktree uses, holds or is, and that holds no .git entry, is provably our leftover.
        [ -d "$full" ] && ! printf '%s\n' "$known" | grep -qxF -- "$full" || continue
        if printf '%s\n' "$known" | FULL="$full/" awk 'index(tolower($0), tolower(ENVIRON["FULL"])) == 1 { f = 1 } END { exit !f }' ||
            ! printf '%s\n' "${full##*/}" | grep -qx 'w[0-9][0-9]*' || [ -n "$(find "$full" -name .git 2>/dev/null | head -n 1)" ]; then
            row folder "$full" 'kept, not ours'; continue
        fi
        done=1; [ -n "$DryRun" ] || { rm -rf "$full"; [ ! -e "$full" ] || done=0; }
        row 'stray slot folder' "$full" "$(would $done remove)"
    done
    while IFS=$US read -r p n b h k q <&3; do
        [ -z "$k" ] && [ -d "$p" ] || continue
        if [ -z "$b" ]; then
            [ -n "$q" ] || { row 'detached, no park mark' "$n" 'kept, not ours'; continue; }
            LEFT=; [ -n "$DryRun" ] || park "$p" "$n" '' "$q"
            row 'parking unfinished' "$n" "${LEFT:-$(would 1 park)}"; continue
        fi
        into=$(record "$b" base) || into=$Base
        is_merged "$b" "$into" || continue
        ! dirty "$p" || { row "merged task $b, uncommitted files" "$n" kept; continue; }
        LEFT=; [ -n "$DryRun" ] || park "$p" "$n" "$b" "refs/heads/$into"
        row "merged task $b" "$n" "${LEFT:-$(would 1 park)}"
    done 3<<EOF
$all
EOF
    branches=$(git -C "$Main" config --get-regexp '^branch\..*\.worktreebase$')
    while IFS= read -r line <&3; do
        [ -n "$line" ] || continue
        branch=${line%.worktreebase *}; branch=${branch#branch.}; into=${line##* }
        ! find_slot "$branch" && is_merged "$branch" "$into" || continue
        [ -n "$DryRun" ] || git -C "$Main" branch -D -q "$branch"
        row 'merged branch' "$branch" "$(would 1 delete)"
    done 3<<EOF
$branches
EOF
    # The main checkout's build folders count toward the budget; they are trimmed, never removed (no park time).
    roots=$(printf '%s\n' "$Main${US}main$US$US$US$US"; worktrees)
    if [ -n "$DryRun" ]; then say 'would run the trims of the parked slots and the main checkout'
    else printf '%s\n' "$roots" | while IFS=$US read -r p n b h k q; do [ "$p" != "$Main" ] && [ -z "$k" ] || [ ! -d "$p" ] || trim "$p" "$n"; done; fi
    sizes=$(printf '%s\n' "$roots" | while IFS=$US read -r p n b h k q; do
        [ ! -d "$p" ] || printf '%s\n' "$n$US$k$US$(seed_folders "$p" | while IFS= read -r x; do bytes "$p/$x"; done | awk '{ t += $1 } END { print t + 0 }')$US$p"
    done)
    total=$(printf '%s\n' "$sizes" | awk -F"$US" '{ t += $3 } END { print t + 0 }')
    budget=$((BudgetGb * 1073741824)); now=$(date +%s)
    spare=$(printf '%s\n' "$sizes" | awk -F"$US" '$2 != ""' | sort -t"$US" -k2,2nr | tail -n +$((KeepParked + 1)) | sort -t"$US" -k2,2n)
    while IFS=$US read -r n k size p <&3; do
        [ -n "$n" ] || continue; idle=$((now - k)); why='over budget'
        [ "$idle" -le $((IdleDays * 86400)) ] || why="idle $((idle / 86400)) days"
        [ "$total" -gt "$budget" ] || [ "$why" != 'over budget' ] || continue
        done=1; [ -n "$DryRun" ] || remove_slot "$p" "$n" || done=0; [ "$done" = 0 ] || total=$((total - size))
        row "parked slot, $why" "$n" "$(would $done remove) $(gb "$size") GB"
    done 3<<EOF
$spare
EOF
    leave_lock seed
    [ "$nrows" -eq 0 ] || printf '%s\n' "$rows" | table
    if [ -n "$DryRun" ]; then what='dry run'; else what=swept; fi
    say "$what: $nrows item(s); build folders of all slots and the main checkout $(gb "$total") GB of $BudgetGb GB"
}

case $Command in
new) cmd_new ;;
path) need_task; find_slot "$Task" || die "no slot has task '$Task'"; printf '%s\n' "$SLOT_PATH" ;;
list)
    no_task
    open=$(open_work '')
    worktrees | while IFS=$US read -r p n b h k q; do
        if [ -n "$b" ]; then what=$b; elif [ -n "$k" ]; then what=parked; elif [ -n "$q" ]; then what='parking unfinished (run sweep)'; else what='detached, not a flow slot'; fi
        more=$(printf '%s\n' "$open" | awk -F"$US" -v p="$p" '$2 == p { printf "  %s files  areas: %s", $3, $4; exit }')
        since=$k; [ -n "$since" ] || since=$(mtime "$(git -C "$p" rev-parse --path-format=absolute --git-path index)")
        echo "$n  $what  $(age "$since")$more  $p"
    done ;;
status) cmd_status ;;
drop) cmd_drop ;;
sweep) cmd_sweep ;;
*) usage ;;
esac
exit 0
