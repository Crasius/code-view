#!/bin/sh
# land.sh: the only writer of main. Brings a task in and cleans up in one command: lock, merge the base into the task,
# check, deliver, fast-forward the main checkout, park the slot (trim and keep only the build folders, detach it at the
# landed base, delete the branch) for the next task, then run worktree.sh sweep (exit 0 stays: the land counts).
# The check: in mr mode every step of check.sh but rust, since the merge request pipeline builds and tests every crate
# and is the one gate (docs/decisions.md, D-0004); local and direct modes have no pipeline and run check.sh --dependents.
# GitLab merges only a branch that contains the base (semi-linear merge method): when the request reports need_rebase,
# land merges the base in again and pushes, before or after the pipeline.
# --mr reads the title and body from stdin. --publish updates an open request without starting a merge.
# With land "auto" (flow.json) every merge is automatic: land sets auto-merge on the head, and the request merges on
# its green pipeline. --hold (recorded for the task; an old 'accept' record counts too) waits for the green pipeline and
# stops with exit 5 instead: for a look at the review environment, or for an owner who accepts the feature first. Every
# later run keeps holding; --go merges the current head on its green pipeline. With land "review" a human merges every
# request: land stops with exit 5. Old tier, reason and live records are ignored.
# Mode at run time: local (no origin), direct (origin, no tracked .gitlab-ci.yml), mr (origin and .gitlab-ci.yml); --hold
# needs mr. A merged request is this task's only when its head is the local tip; the record 'landed' marks it, so
# worktree.sh also parks a squash-merged task. Pipeline waits: one glab call per 30 s.
# Exit: 0 landed and clean (or --publish finished), 1 stopped before delivery, 2 usage, 3 lock wait over lock_minutes,
#       4 landed but cleanup incomplete (names the leftover), 5 the request is held or waits for a human review.
FLOW_NAME=land
case $0 in */*) SCRIPTS=${0%/*} ;; *) SCRIPTS=. ;; esac
SCRIPTS=$(cd "$SCRIPTS" && pwd)
. "$SCRIPTS/flow.sh"
flow_init
usage='usage: land.sh <task> [--hold] [--go] [--title <text>] [--mr | --keep-mr] [--publish]'
Task= Hold= Go= Title= Rest= WriteMR= KeepMR= Publish=
while [ $# -gt 0 ]; do
    case $1 in
    --title) [ $# -ge 2 ] || die "$usage" 2; Title=$2; shift ;;
    --mr) WriteMR=1 ;; --keep-mr) KeepMR=1 ;; --publish) Publish=1 ;;
    --hold) Hold=1 ;; --go) Go=1 ;;
    -*) Rest=1 ;;
    *) if [ -z "$Task" ]; then Task=$1; else Rest=1; fi ;;
    esac
    shift
done
[ -n "$Task" ] && [ -z "$Rest" ] || die "$usage" 2
assert_task "$Task"
held=; { [ -n "$Hold" ] || is_held "$Task"; } && held=1

find_slot "$Task" || die "no slot has task '$Task'; start one with worktree.sh new $Task"
wt=$SLOT_PATH; slotName=$SLOT_NAME
need_mr() {
    # Show the task's own guidance only when publication already needs the author's input.
    skill=.agents/skills/git-mr-description/SKILL.md
    if [ -f "$wt/$skill" ]; then cat "$wt/$skill" >&2; fi
    die "$1. Follow $skill in $wt" "${2:-1}"
}
if [ -z "$HasOrigin" ]; then mode=local; elif ok -C "$wt" ls-files --error-unmatch .gitlab-ci.yml; then mode=mr; else mode=direct; fi
[ -z "$held" ] || [ "$mode" = mr ] || die "--hold needs a merge request pipeline that deploys a review environment; this task lands in $mode mode" 2
[ -z "$Publish$WriteMR$KeepMR" ] || [ "$mode" = mr ] || die "MR options need a GitLab pipeline" 2
[ "$mode" != mr ] || [ -z "$Title" ] || die "use --mr to supply the current title and description together" 2
[ -z "$Publish" ] || [ -z "$Go$Hold" ] || die "$usage" 2
if [ -n "$WriteMR" ]; then
    [ -z "$Title$KeepMR" ] || die "$usage" 2
    IFS= read -r Title || need_mr "--mr needs a title on line one and the description below it" 2
    Title=${Title%"$(printf '\r')"}
    Body=$(sed 's/\r$//; 1{/^[[:space:]]*$/d;}') || die "reading MR text failed"
    case $Title in *[![:space:]]*) ;; *) need_mr "empty merge request title" 2 ;; esac
    case $Body in *[![:space:]]*) ;; *) need_mr "empty merge request description" 2 ;; esac
fi
[ "$mode" != mr ] || command -v glab >/dev/null 2>&1 || die 'mr mode needs glab (https://gitlab.com/gitlab-org/cli#installation); the owner runs glab auth login'
enter_lock land $((LockMinutes * 60)) "land $Task" || die "land.lock wait over $LockMinutes min; held by: $(lock_owner land)" 3
into=$(record "$Task" base)
[ -z "$into" ] || [ "$into" = "$Base" ] || die "'$Task' was made from '$into'; land brings tasks into '$Base' only"
[ -z "$(g -C "$wt" status --porcelain)" ] || die "$wt has uncommitted or untracked files; commit them by explicit path, then run land again"
assert_main_clean "$Task"
[ -z "$Hold" ] || set_record "$Task" hold yes
say "landing $Task into $Base ($mode mode${held:+, held${Go:+, go}})"
mine=$(g -C "$wt" diff --name-only --merge-base "refs/heads/$Base" | areas)
open_work "$Task" | while IFS=$US read -r oTask oPath oCount oAreas; do
    printf '%s\n' "$oAreas" | FLOW_MINE=$mine awk -F', ' 'BEGIN { n = split(ENVIRON["FLOW_MINE"], M, "\n"); for (i = 1; i <= n; i++) S[M[i]] = 1 }
        { for (i = 1; i <= NF; i++) if ($i in S) hit = 1 } END { exit !hit }' && say "NOTE: open in the same area: $oTask"
done

active='"created","waiting_for_resource","preparing","pending","running"'
find_request() {
    # REQ: the first request of this branch in state $1; with $2 only one with that head (an older task of the name is not this).
    REQ=
    api "projects/:id/merge_requests?source_branch=$Task&target_branch=$Base&state=$1&per_page=100" &&
        REQ=$(jqa -c --arg s "${2:-}" 'if type == "array" then [.[] | objects | select(has("sha")) | select($s == "" or .sha == $s)][0] // "" else error("expected list") end') ||
        die "cannot read $1 requests for $Task: $API_TEXT"
}
mr_hash() { printf '%s\n%s\n' "$1" "$2" | git hash-object --stdin; }
wait_pipeline() {
    # STATUS of pipeline $1 once it ends; reads it every 30 s, at most lock_minutes. A rerun finds the same pipeline.
    w_rounds=$((LockMinutes * 2))
    while :; do
        api "projects/:id/pipelines/$1" && STATUS=$(jqa 'if type == "object" then .status else "!" end') && [ -n "$STATUS" ] &&
            [ "$STATUS" != '!' ] || die "reading pipeline $1 failed: $API_TEXT"
        case ",$active," in *",\"$STATUS\","*) ;; *) return 0 ;; esac
        [ "$w_rounds" -gt 0 ] || die "pipeline $1 is still $STATUS after $LockMinutes min; run land again, it waits on the same pipeline"
        nap 30; w_rounds=$((w_rounds - 1))
    done
}
stop_failed() {
    # Prints each failed job with the end of its log, also those of a failed child pipeline (trigger job), then stops.
    f_ids=$1
    api "projects/:id/pipelines/$1/bridges?scope[]=failed" && f_ids="$f_ids $(jqa '.[]? | objects | .downstream_pipeline.id? // empty' | join ' ')"
    for f_id in $f_ids; do
        api "projects/:id/pipelines/$f_id/jobs?scope[]=failed" || continue
        jqa -c '.[]? | objects | [.id, .name, .web_url]' | while IFS= read -r f_job; do
            [ -n "$f_job" ] || continue
            say "failed job '$(json "$f_job" '.[1]')' $(json "$f_job" '.[2]'); its log ends:"
            api "projects/:id/jobs/$(json "$f_job" '.[0]')/trace" </dev/null && printf '%s\n' "$API_TEXT" | tail -n 40 | sed 's/^/  /'
        done
    done
    die "pipeline $1 is $2; fix it in $wt, commit, then run land again"
}
set_merge() {
    # Auto-merge bound to $2: merges when the pipeline of $2 passes, at once when it passed; squash as the project says.
    api -X PUT "$1/merge" -F auto_merge=true -f "sha=$2" -F "squash=$Squash" -F should_remove_source_branch=true
}
wait_merge() {
    # MR_NOW: the request, read every 10 s, at most 6 times, until merged; a second merge call covers a missed trigger.
    m_round=0
    while [ "$m_round" -lt 6 ]; do
        api "$1" && m_state=$(jqa 'if type == "object" then "\(.state) \(.detailed_merge_status)" else "!" end') &&
            [ -n "$m_state" ] && [ "$m_state" != '!' ] || die "reading $1 failed: $API_TEXT"
        MR_NOW=$API_TEXT
        case $m_state in "merged "* | *" need_rebase" | *" conflict") return 0 ;; esac
        if [ "$m_round" -eq 0 ] && set_merge "$1" "$2" && [ "$(jqa 'if type == "object" then .state else "" end')" = merged ]; then MR_NOW=$API_TEXT; return 0; fi
        nap 10; m_round=$((m_round + 1))
    done
}
merged=; Squash=false
if [ "$mode" = mr ]; then
    api 'projects/:id' && is_object || die "glab api projects/:id failed: $API_TEXT"
    [ "$(jqa .only_allow_merge_if_pipeline_succeeds)" = true ] ||
        die "the project must require a green pipeline for a merge. Owner action:$NL  glab api -X PUT projects/:id -f only_allow_merge_if_pipeline_succeeds=true"
    case "$(jqa '.squash_option // ""')" in always | default_on) Squash=true ;; esac
    tip=$(g -C "$wt" rev-parse HEAD)
    find_request merged "$tip"; merged=$REQ
    [ -z "$Publish" ] || [ -z "$merged" ] || die "the request for $tip already merged"
fi
[ -n "$merged" ] || [ -n "$(g -C "$Main" rev-list --no-merges "refs/heads/$Base..refs/heads/$Task")" ] || die "'$Task' has no own commit; remove it with worktree.sh drop $Task"
[ -n "$Title" ] || Title=$(g -C "$Main" log --reverse --no-merges --format=%s "refs/heads/$Base..refs/heads/$Task" | head -n 1)
mkdir -p "$wt/tmp"

landed=
attempt=0
while [ -z "$merged" ] && [ -z "$landed" ]; do
    attempt=$((attempt + 1))
    [ "$attempt" -le 3 ] || die "'$Base' moved three times while landing; run land again"
    source="refs/heads/$Base"
    if [ -n "$HasOrigin" ]; then
        g -C "$Main" fetch --prune --quiet origin || die 'git fetch origin failed'
        source="refs/remotes/origin/$Base"
        [ -z "$(g -C "$Main" rev-list "$source..refs/heads/$Base")" ] || die "'$Base' in $Main has commits that origin lacks; only land writes '$Base'"
    fi
    # A --go run brings the base in only when GitLab cannot merge without it (need_rebase on the first attempt).
    if { [ "$attempt" -gt 1 ] || [ -z "$Go" ]; } && ! ok -C "$wt" merge-base --is-ancestor "$source" HEAD; then
        g -C "$wt" merge --no-edit --quiet -m "Merge $Base into $Task" "$source" ||
            die "merging $Base into $Task stopped; conflicts: $(g -C "$wt" diff --name-only --diff-filter=U | join ', '). Resolve them in $wt, commit, then run land again"
    fi
    if [ "$mode" = mr ]; then sh "$wt/scripts/check.sh" --skip rust; else sh "$wt/scripts/check.sh" --dependents; fi || die "the check failed; fix it in $wt, commit, then run land again"
    head=$(g -C "$wt" rev-parse HEAD)
    if [ "$mode" != mr ]; then
        landed=$(g -C "$wt" commit-tree "$head^{tree}" -p "$source" -p "$head" -m "Merge $Task: $Title") && [ -n "$landed" ] || die 'git commit-tree failed'
        if [ "$mode" = direct ] && ! g -C "$Main" push --quiet origin "$landed:refs/heads/$Base"; then say "push to $Base rejected; bringing $Base in again"; landed=; continue; fi
        g -C "$Main" merge --ff-only --quiet "$landed" || { [ "$mode" != direct ] || die "pushed $(short "$landed") to origin/$Base, so the change is landed, but git merge --ff-only failed in $Main. Fix: git -C $Main merge --ff-only $landed, then worktree.sh sweep" 4; die "git merge --ff-only $landed failed in $Main"; }
        break
    fi
    # Check before pushing. A failed edit must not turn a retry into permission to merge stale text.
    find_request opened; request=$REQ
    previous=$(record "$Task" mr) || previous=
    if [ -z "$request" ]; then
        [ -z "$Publish" ] || die "--publish needs an open merge request"
        [ -n "$WriteMR" ] || need_mr "new merge request: run with --mr and pipe the title and body"
    else
        iid=$(json "$request" .iid); remote=$(json "$request" .sha)
        oldTitle=$(json "$request" .title); oldBody=$(json "$request" .description)
        oldHash=$(mr_hash "$oldTitle" "$oldBody")
        known=${previous:-$remote:$iid:$oldHash}
        if [ -z "$KeepMR$WriteMR" ] && [ "$attempt" = 1 ] && [ "$known" != "$tip:$iid:$oldHash" ]; then
            need_mr "changed head: use --mr for the current title and body or --keep-mr if both still fit"
        fi
        if [ -n "$WriteMR" ]; then
            if [ "$(json "$request" .draft)" = true ]; then
                case $Title in Draft:*|'[Draft]'*|'(Draft)'*) ;; *) Title="Draft: $Title" ;; esac
            fi
            if [ "$(mr_hash "$Title" "$Body")" != "$oldHash" ]; then
                case $previous in ''|*:"$iid:$oldHash") ;; *)
                    die "!$iid was edited elsewhere. Reconcile its live text first, then use --keep-mr to adopt it." ;;
                esac
                set_record "$Task" mr "pending:$iid:$oldHash"
            fi
        fi
    fi
    g -C "$wt" push --quiet origin "HEAD:refs/heads/$Task" ||
        die "push of $Task rejected: origin has $(git -C "$wt" ls-remote origin "refs/heads/$Task" | cut -f1), this worktree $head. Merge origin/$Task in $wt, then run land again"
    if [ -z "$request" ]; then
        set --; [ "$Squash" = false ] || set -- --squash-before-merge
        created=$(cd "$wt" && printf '%s\n' "$Body" | glab mr create --source-branch "$Task" --target-branch "$Base" --title "$Title" --description-file - --remove-source-branch "$@" --yes 2>&1)
        iid=$(printf '%s\n' "$created" | sed -n 's|.*/merge_requests/\([0-9][0-9]*\).*|\1|p' | head -n 1)
        [ -n "$iid" ] || die "glab mr create gave no merge request: $created"
        api "projects/:id/merge_requests/$iid" && is_object || die "reading merge request !$iid failed: $API_TEXT"
        request=$API_TEXT
    elif [ -n "$WriteMR" ] && [ "$(mr_hash "$Title" "$Body")" != "$oldHash" ]; then
        api "projects/:id/merge_requests/$iid" && is_object && [ "$(jqa .state)" = opened ] &&
            [ "$(mr_hash "$(jqa .title)" "$(jqa '.description // ""')")" = "$oldHash" ] ||
            die "cannot confirm unchanged text on open !$iid after push; reconcile the live request"
        payload=$(printf '%s' "$Body" | jq -Rs --arg title "$Title" '{title: $title, description: .}') || die "encoding MR text failed"
        API_TEXT=$(cd "$Main" && printf '%s' "$payload" | glab api -X PUT "projects/:id/merge_requests/$iid" -H 'Content-Type: application/json' --input - 2>&1) &&
            is_object || die "updating !$iid failed: $API_TEXT"
        request=$API_TEXT
    fi
    mrPath="projects/:id/merge_requests/$(json "$request" .iid)"; url=$(json "$request" .web_url)
    current="$head:$iid:$(mr_hash "$(json "$request" .title)" "$(json "$request" .description)")"
    [ "$current" = "$previous" ] || set_record "$Task" mr "$current"
    [ -z "$Publish" ] || { say "published $(short "$head"): $url"; exit 0; }
    [ "$Land" != review ] || { say "merge request waits for review: $url. Run land again after the merge."; exit 5; }
    # GitLab starts a merge request pipeline when the request opens and on each push. Land takes the newest pipeline of
    # the request for the head commit that runs or passed (a new request gets 20 s to start it) and creates one only when
    # there is none, so a rerun never restarts a running pipeline. Fields relied on [docs]: request iid, sha, state,
    # description, merge(_when_pipeline_succeeds|_commit_sha), detailed_merge_status, web_url; pipeline id, sha, status.
    pipeline=; try=0
    while [ -z "$pipeline" ] && [ "$try" -lt 3 ]; do
        [ "$try" -eq 0 ] || nap 10; try=$((try + 1))
        api "$mrPath/pipelines" && pipeline=$(jqa -c --arg s "$head" "[.[]? | objects | select(.sha == \$s and (.status | IN($active, \"success\")))] | sort_by(.id) | last // empty")
    done
    if [ -z "$pipeline" ]; then
        api -X POST "$mrPath/pipelines" && is_object || die "no merge request pipeline runs for $head and creating one failed: $API_TEXT"
        pipeline=$API_TEXT
    fi
    pid=$(json "$pipeline" .id)
    if api "$mrPath/pipelines"; then
        for old in $(jqa --argjson p "$pid" ".[]? | objects | select(.id < \$p and (.status | IN($active))) | .id"); do api -X POST "projects/:id/pipelines/$old/cancel"; done
    fi
    if [ -n "$held" ] && [ -z "$Go" ]; then
        [ "$(json "$request" .merge_when_pipeline_succeeds)" != true ] || { api -X POST "$mrPath/cancel_merge_when_pipeline_succeeds"
            say 'auto-merge removed: this task is held'; }
        leave_lock land # This run writes no main, so other tasks land during the pipeline wait.
        say "waiting up to $LockMinutes min for pipeline $pid of $(short "$head"): $url"
        wait_pipeline "$pid"
        [ "$STATUS" = success ] || stop_failed "$pid" "$STATUS"
        say "pipeline $pid passed on $(short "$head"); $Task is held: $url"
        say "After the look at the review environment or the owner's go: land.sh $Task --go"
        exit 5
    fi
    # Auto-merge waits until the request shows the pipeline of the head: without a head pipeline GitLab merges at once.
    h_round=0; until api "$mrPath" && [ "$(jqa '.head_pipeline.sha // ""')" = "$head" ]; do
        [ "$h_round" -lt 6 ] || die "$url shows no head pipeline for $(short "$head") after 2 min; run land again"; nap 20; h_round=$((h_round + 1))
    done
    # The base moved after the fetch: GitLab cannot merge this head, so its pipeline would run for nothing.
    [ "$(jqa '.detailed_merge_status // ""')" != need_rebase ] || { say "'$Base' moved; bringing it in again"; continue; }
    if set_merge "$mrPath" "$head"; then say "auto-merge set on $(short "$head"); waiting up to $LockMinutes min for pipeline $pid: $url"
    else say "NOTE: setting auto-merge on $(short "$head") failed: $API_TEXT. Waiting up to $LockMinutes min for pipeline $pid; land tries once more if it passes: $url"; fi
    wait_pipeline "$pid"
    MR_NOW=
    if [ "$STATUS" = success ]; then wait_merge "$mrPath" "$head"; elif api "$mrPath" && is_object; then MR_NOW=$API_TEXT; fi
    [ "$(json "$MR_NOW" .state)" != merged ] || { merged=$MR_NOW; break; }
    [ "$(json "$MR_NOW" .detailed_merge_status)" != need_rebase ] || { say "'$Base' moved; bringing it in again"; continue; }
    [ "$STATUS" != failed ] || stop_failed "$pid" "$STATUS"
    state=unknown; [ -z "$MR_NOW" ] || state="$(json "$MR_NOW" .state), merge status $(json "$MR_NOW" .detailed_merge_status)"
    die "merge request is $state, pipeline $STATUS: $url. A merge status that names a blocker (approval, draft, discussions) is cleared on the request first; then run land again: it finds a request that merged meanwhile and starts a new pipeline when this one neither runs nor passed"
done

set_record "$Task" landed "$(g -C "$wt" rev-parse HEAD)"
if [ -n "$merged" ]; then
    g -C "$Main" fetch --prune --quiet origin
    g -C "$Main" merge --ff-only --quiet "refs/remotes/origin/$Base" || die "merged on origin, but git merge --ff-only origin/$Base failed in $Main, so the main checkout is behind. Run land again: it finds the merged request and finishes" 4
    landed=$(json "$merged" '.merge_commit_sha // .squash_commit_sha')
    [ -n "$landed" ] || landed=$(g -C "$Main" rev-parse HEAD)
fi

# Park: trim the build folders right after the work used them, detach the slot at the landed base, delete the branch,
# remove ignored leftovers; the build folders stay hot. Main is written, so other lands need not wait for this.
leave_lock land
if enter_lock seed "$SeedWait" "land $Task"; then trim "$wt" "$slotName"; park "$wt" "$slotName" "$Task" "refs/heads/$Base"; leave_lock seed
else LEFT="slot $wt (seed.lock wait over $SeedWait s, held by: $(lock_owner seed)); run worktree.sh sweep"; fi
parked=; [ -n "$LEFT" ] || parked="; slot $slotName parked"
say "$Task landed as $(short "${landed:-?}") in $(elapsed) s$parked"
[ -z "$LEFT" ] || die "cleanup incomplete; left over: $LEFT" 4
# A sweep after each land trims the parked slots and the main checkout and applies the budget. Land runs as a background
# job, so the sweep runs in it and survives a host guard that ends the job's processes; its result never changes the exit.
sh "$SCRIPTS/worktree.sh" sweep </dev/null || say "NOTE: the sweep after the land exited $?; the land stands. Run worktree.sh sweep later"
exit 0
