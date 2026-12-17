#!/bin/sh
# check.sh: the incremental local check. Runs the steps of scripts/stacks/*.json only on what changed since the last
# green check, keeps its state in tmp/check/state.json, and runs every step even after one failed.
#   check.sh [--all] [--dependents] [--only <step> | --skip <step>] [--dry-run]
#   --all         every step runs its runAll command (the only mode allowed in the main checkout)
#   --dependents  scope is the whole branch against the merge base, {mode} is --dependents; land runs it once per tree
#   --only        run one step; the others keep what is due for the next run. With --all only that step runs in full
#   --skip        run every step but one, which keeps what is due; land.sh --mr skips rust, which the pipeline runs
# Exit: 0 passed or nothing due, 1 a step failed, 2 usage or configuration.
# Files whose bytes equal a base tip that HEAD contains count as checked: they arrived from the base.
# CHECK_WRAPPER, when set, goes in front of each step command, and of every seed warm and trim command that worktree.sh
# and land.sh run (the hook for a host build guard). A step that fails
# while the wrapper reports a pause (a stdout line with the word PAUSE or PAUSED) runs once more; the result says so.
FLOW_NAME=check
case $0 in */*) SCRIPTS=${0%/*} ;; *) SCRIPTS=. ;; esac
SCRIPTS=$(cd "$SCRIPTS" && pwd)
. "$SCRIPTS/flow.sh"
flow_init
usage='usage: check.sh [--all] [--dependents] [--only <step> | --skip <step>] [--dry-run]'
All= Dependents= Only= Skip= DryRun=
while [ $# -gt 0 ]; do
    case $1 in
    --all) All=1 ;;
    --dependents) Dependents=1 ;;
    --only) [ $# -ge 2 ] || die "$usage" 2; Only=$2; shift ;;
    --skip) [ $# -ge 2 ] || die "$usage" 2; Skip=$2; shift ;;
    --dry-run) DryRun=1 ;;
    *) die "$usage" 2 ;;
    esac
    shift
done
[ -n "$All" ] && [ -n "$Dependents" ] && die "$usage" 2
[ -n "$Only" ] && [ -n "$Skip" ] && die "$usage" 2
top=$(git -C "$SCRIPTS" rev-parse --show-toplevel)
[ "$top" = "$Main" ] && [ -z "$All" ] && die "the main checkout runs only check.sh --all; check a change in its worktree" 2
cd "$top" || die "cannot enter $top" 2
dir="$top/tmp/check"
mkdir -p "$dir"
statePath="$dir/state.json"

# One jq call reads the state and the steps. It sets the state values sTree, sGated and sDue (sBad=1: unreadable),
# total, pending (steps with files due), onlyKnown, stepNames, and for step <i> name_<i>, run_<i> and runAll_<i>.
# planRows feeds the file selection below: "G<US><i><US><glob>" for paths and all, "A<US><i><US><glob>" for all,
# "D<US><i><US><file>" for each file still due.
sTree= sGated= sDue='{}' sBad=
set -- --arg st ''; [ ! -f "$statePath" ] || set -- --rawfile st "$statePath"
plan=$(printf '%s' "$STACKS" | jq -r --arg only "$Only$Skip" "$@" '
    def state: if ($st | test("^\\s*$")) then {sh: "", due: {}}
        else (try ($st | fromjson | {sh: @sh "sTree=\(.tree // "") sGated=\(.gated // "") sDue=\(.due // {} | tojson)", due: (.due // {})}) catch {sh: "sBad=1", due: {}}) end;
    [.[].steps[]?] as $steps | state as $s | [$steps[].name] as $names
    | $s.sh,
      @sh "total=\($steps | length) pending=\([$s.due[] | select(length > 0)] | length) onlyKnown=\(if $only == "" or any($names[]; . == $only) then 1 else "" end) stepNames=\($names | join(", "))",
      ($steps | to_entries[] | .key as $i | .value | @sh "name_\($i)=\(.name) run_\($i)=\(.run // "") runAll_\($i)=\(.runAll // "")"),
      @sh "planRows=\([$steps | to_entries[] | .key as $i | .value
          | (((.paths // []) + (.all // []))[] | "G\u001f\($i)\u001f\(.)"), ((.all // [])[] | "A\u001f\($i)\u001f\(.)"),
            (($s.due[.name] // [])[] | "D\u001f\($i)\u001f\(.)")] | join("\n"))"') || die "planning the steps from $SCRIPTS/stacks/*.json failed" 2
eval "$plan"
[ "$total" -gt 0 ] || die "no steps in $SCRIPTS/stacks/*.json" 2
[ -n "$onlyKnown" ] || die "no step '$Only$Skip'; steps: $stepNames" 2

run_step() {
    # Runs one step script: CODE is its exit code, PAUSED is 1 when the wrapper printed a line with PAUSE or PAUSED.
    PAUSED=
    if [ -z "${CHECK_WRAPPER:-}" ]; then sh "tmp/check/$1.sh"; CODE=$?; return; fi
    { sh -c "$CHECK_WRAPPER sh tmp/check/$1.sh"; echo $? >"$dir/$1.code"; } | tee "$dir/$1.wrap"
    CODE=$(cat "$dir/$1.code")
    grep -Eq '(^|[^[:alnum:]_])PAUSED?([^[:alnum:]_]|$)' "$dir/$1.wrap" && PAUSED=1
}

[ -z "$sBad" ] || say "NOTE: unreadable $statePath; checking from the merge base"

# Snapshot: the whole work tree, untracked files included, through a private index that keeps its stat cache. It
# starts as a copy of git's index; before the first commit git may have none, and git add then fills an empty one.
index="$dir/index"
gitIndex=$(git rev-parse --path-format=absolute --git-path index)
[ -f "$index" ] || [ ! -f "$gitIndex" ] || cp "$gitIndex" "$index"
added=$(GIT_INDEX_FILE=$index git -c core.quotepath=off add --all 2>&1) || die "git add --all into the private index $index failed:$NL$added" 2
tree=$(GIT_INDEX_FILE=$index git write-tree) && [ -n "$tree" ] || die 'git write-tree failed' 2

branch=$(git branch --show-current)
baseName=; [ -z "$branch" ] || baseName=$(record "$branch" base)
[ -n "$baseName" ] || baseName=$Base
mergeBase=$(git merge-base HEAD "refs/heads/$baseName" 2>/dev/null) || mergeBase=$(git rev-parse --verify --quiet HEAD) ||
    mergeBase=$(git hash-object -t tree --stdin </dev/null) # before the first commit: the empty tree, every file changed

if [ -n "$Dependents" ] && [ "$sGated" = "$tree" ]; then say "tree $(short "$tree") was already gated with --dependents"; exit 0; fi
if [ -z "$All$Dependents" ] && [ "$sTree" = "$tree" ] && [ "$pending" = 0 ]; then say 'nothing changed since the last check'; exit 0; fi

if [ -n "$Dependents" ] || [ -z "$sTree" ]; then from=$mergeBase; else from=$sTree; fi
if [ "$from" = "$sTree" ]; then label="the last check ($(short "$from"))"; else label="the merge base ($(short "$from"))"; fi
delta=$(g diff-tree -r --name-only --no-renames "$from" "$tree")
for ref in "refs/heads/$baseName" "refs/remotes/origin/$baseName"; do
    [ -n "$delta" ] || break
    ok rev-parse --verify --quiet "$ref" && ok merge-base --is-ancestor "$ref" HEAD || continue
    delta=$(printf '%s\n' "$delta" | pick '**' 1 "$(g diff-tree -r --name-only --no-renames "$ref" "$tree")")
done
if [ -n "$All" ] && [ -n "$Only" ]; then say "step $Only, full run; $(count "$delta") file(s) changed since $label stay due for the others"
elif [ -n "$All" ]; then say "all steps, full run"
else say "$(count "$delta") file(s) changed since $label"; fi

mode=; [ -z "$Dependents" ] || mode=--dependents
# The files of each step: those still due and the changed ones its paths or all globs match, sorted and unique. A step
# whose files hold '*' or match an all glob runs in full (hit_<i>). One awk, sort and awk for every step; it sets
# files_<i>, list_<i> (the files without '*'), count_<i> and hit_<i> for each step with files.
select=$(printf '%s\n%s\n' "$planRows" "$delta" | awk -v us="$US" "$GLOB_RX"'
    function out(i, f,   h, k) { h = (f == "*"); for (k = 1; !h && k <= na[i]; k++) if (tolower(f) ~ A[i, k]) h = 1; printf "%04d%s%s%s%d\n", i, us, f, us, h }
    index($0, us) { split($0, r, us)
        if (r[1] == "G") { ng[r[2]]++; G[r[2], ng[r[2]]] = rx(tolower(r[3])) }
        else if (r[1] == "A") { na[r[2]]++; A[r[2], na[r[2]]] = rx(tolower(r[3])) }
        else if (r[3] != "") out(r[2] + 0, r[3])
        next }
    $0 != "" { p = tolower($0); for (i in ng) for (k = 1; k <= ng[i]; k++) if (p ~ G[i, k]) { out(i + 0, $0); break } }' | sort -u | awk -F"$US" '
    function q(s) { gsub(/\047/, "\047\\\047\047", s); return "\047" s "\047" }
    { i = $1 + 0; c[i]++; f[i] = f[i] (c[i] > 1 ? "\n" : "") $2; if ($3) h[i] = 1; if ($2 != "*") l[i] = l[i] (l[i] != "" ? "\n" : "") $2 }
    END { for (i in c) printf "files_%d=%s list_%d=%s count_%d=%d hit_%d=%s\n", i, q(f[i]), i, q(l[i]), i, c[i], i, (i in h) ? 1 : "" }') ||
    die 'selecting the files of each step failed' 2
eval "$select"
failed=; dueRows=; ran=0; i=0
while [ "$i" -lt "$total" ]; do
    eval "name=\$name_$i cmdRun=\$run_$i cmdAll=\$runAll_$i files=\${files_$i-} list=\${list_$i-} nFiles=\${count_$i-0} hit=\${hit_$i-}"
    i=$((i + 1))
    # A full run that --all forces carries only the changed files when it fails, so the next run checks the normal range.
    runAll=; { [ -n "$All" ] && { [ -z "$Only" ] || [ "$name" = "$Only" ]; }; } && runAll=1
    carry=$files; [ -z "$hit" ] || { runAll=1; carry='*'; }
    [ -n "$runAll" ] || [ -n "$files" ] || continue
    # dueRows: one record per step that stays due, <US><name><NL><carry><NL>.
    if { [ -n "$Only" ] && [ "$name" != "$Only" ]; } || [ "$name" = "$Skip" ]; then dueRows="$dueRows$US$name$NL$carry$NL"; continue; fi
    if [ -n "$runAll" ]; then command=$cmdAll; scope=everything; else command=$cmdRun; scope="$nFiles file(s)"; fi
    for pair in "{files}${US}tmp/check/$name.list" "{mode}$US$mode" "{base}$US$mergeBase"; do
        key=${pair%%"$US"*}; value=${pair#*"$US"}; out=
        while :; do case $command in *"$key"*) out=$out${command%%"$key"*}$value; command=${command#*"$key"} ;; *) break ;; esac; done
        command=$out$command
    done
    if [ -n "$DryRun" ]; then say "would run $name on $scope: $command"; continue; fi
    if [ -z "$files" ]; then echo; elif [ -n "$list" ]; then printf '%s\n' "$list"; fi >"$dir/$name.list"
    printf "#!/bin/sh\nexec > 'tmp/check/%s.log' 2>&1\n%s\n" "$name" "$command" >"$dir/$name.sh"
    now; clock=$NOW; ran=$((ran + 1))
    run_step "$name"; note=
    if [ "$CODE" -ne 0 ] && [ -n "$PAUSED" ]; then
        # A pause does not stop the clock of a test with a fixed timeout, so the test can fail. One rerun tells the two apart.
        cp "$dir/$name.log" "$dir/$name.paused.log" 2>/dev/null
        echo "== check: $name failed during a guard pause (log $dir/$name.paused.log); one rerun"
        run_step "$name"; note=' (rerun after a guard pause)'
    fi
    if [ "$CODE" -eq 0 ]; then echo "== check: $name passed in $(elapsed "$clock") s$note (log $dir/$name.log)"
    else
        failed="$failed${failed:+, }$name"
        dueRows="$dueRows$US$name$NL$carry$NL"
        echo "== check: $name FAILED in $(elapsed "$clock") s$note (log $dir/$name.log)"
    fi
    awk '/^(SKIPPED|BUDGET)/ { print "   " $0 }' "$dir/$name.log" 2>/dev/null
done
[ -z "$DryRun" ] || exit 0

# A tree is gated only when no step stays due: after --only the other steps may still be open.
gated=$sGated; [ -z "$Dependents" ] || [ -n "$failed" ] || [ -n "$dueRows" ] || gated=$tree
printf '%s' "$dueRows" | jq -R -s --arg t "$tree" --arg b "$mergeBase" --arg g "$gated" '{tree: $t, base: $b,
    due: (reduce (split("\u001f")[1:][] | split("\n")) as $r ({}; . + {($r[0]): ($r[1:] | map(select(length > 0)))})), gated: $g}' >"$statePath"
[ -z "$failed" ] || { say "failed: $failed"; exit 1; }
if [ "$ran" -eq 0 ]; then say 'no step is due'; else say "all steps passed in $(elapsed) s"; fi
exit 0
