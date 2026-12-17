#!/bin/sh
# The check of a push to main (job main-gate, .gitlab-ci.yml): main repeats no check its merge
# request pipeline made (docs/decisions.md, D-0004). Writes the child pipeline job main-checks runs:
#   matched    the pushed commit is the merge GitLab made of a merge request, its tree is the tree
#              of that request's head (the commit's second parent), and the request's head pipeline
#              on that head succeeded: one job that names that pipeline, nothing compiles.
#   fallback   it could not match the push to such a pipeline (a direct push, a merge of no merge
#              request, a head pipeline that did not succeed, an API that refused the job token):
#              the full checks of ci/checks.yml, every test included.
# A merge whose tree differs from its second parent's fails (exit 1): main holds a tree no pipeline
# tested, which a merge request merged on a branch that lacked main's newest commit; fix the merge
# method or land again. Exit 2 = a usage error.
# The API reads are two endpoints the job token may read (docs.gitlab.com, CI/CD job token): the
# merge requests of a commit and one merge request, whose head_pipeline names the pipeline; listing
# pipelines is not among them. MAIN_GATE_API replaces the reader for a run on a development machine,
# a command that prints the JSON of an API path (`glab api`); without it the job token goes in the
# header JOB-TOKEN to $CI_API_V4_URL.
# Usage: main-gate.sh <child pipeline file>
#   CI_COMMIT_SHA (default HEAD), CI_PROJECT_ID, ZIGBUILD_IMAGE (the matched job's image),
#   PYTHON (default python3)
# Locally, against merge request !43's merge:
#   CI_COMMIT_SHA=c7e20308 CI_PROJECT_ID=31 ZIGBUILD_IMAGE=x MAIN_GATE_API="glab api" \
#     PYTHON=python sh ci/main-gate.sh tmp/main-checks.yml
set -eu
[ "$#" -eq 1 ] || { echo "usage: main-gate.sh <child pipeline file>" >&2; exit 2; }
out="$1"
project="${CI_PROJECT_ID:?Name the project id.}"
image="${ZIGBUILD_IMAGE:?Name the image of the matched job.}"
python="${PYTHON:-python3}"
sha="$(git rev-parse --verify "${CI_COMMIT_SHA:-HEAD}^{commit}")"
body="$(mktemp)"
trap 'rm -f "$body"' EXIT

# GET of an API path into $body; fails with the reason on stderr. A 429 or 5xx is waited out, by
# its Retry-After or 20 s, up to six tries (ours): the first live push (pipeline 6487) got a 429 and
# fell back to the full checks, 25 minutes of compiling for a busy API.
api() {
    if [ -n "${MAIN_GATE_API:-}" ]; then
        $MAIN_GATE_API "$1" > "$body"
        return
    fi
    headers="$(mktemp)"
    for attempt in 1 2 3 4 5 6; do
        code="$(curl --silent --show-error --output "$body" --dump-header "$headers" \
            --write-out '%{http_code}' \
            --header "JOB-TOKEN: ${CI_JOB_TOKEN:?}" "${CI_API_V4_URL:?}/$1")"
        case "$code" in
            200) rm -f "$headers"; return 0 ;;
            429 | 5??) ;;
            *) break ;;
        esac
        [ "$attempt" -lt 6 ] || break
        wait="$(sed -n 's/^[Rr]etry-[Aa]fter: *\([0-9]*\).*/\1/p' "$headers" | head -n 1)"
        wait="${wait:-20}"
        [ "$wait" -le 120 ] || wait=120
        echo "main-gate: GET $1 answered $code; trying again in $wait s" >&2
        sleep "$wait"
    done
    rm -f "$headers"
    echo "main-gate: GET $1 answered $code" >&2
    return 1
}

# A field path of the JSON in $body (`0.iid`, `head_pipeline.status`); empty when it is missing.
field() {
    "$python" -c '
import json, sys
value = json.load(open(sys.argv[1], encoding="utf-8"))
for part in sys.argv[2].split("."):
    try:
        value = value[int(part)] if isinstance(value, list) else value.get(part)
    except (IndexError, ValueError, AttributeError):
        value = None
    if value is None:
        break
print("" if value is None else value)
' "$body" "$1"
}

# The iid of the merge request in $body that GitLab merged as $sha.
merged_as() {
    "$python" -c '
import json, sys
for mr in json.load(open(sys.argv[1], encoding="utf-8")):
    if mr.get("state") == "merged" and mr.get("merge_commit_sha") == sys.argv[2]:
        print(mr["iid"])
        break
' "$body" "$sha"
}

fallback() {
    echo "main-gate: $1"
    echo "main-gate: no green merge request pipeline tested $sha; main-checks runs the full checks"
    {
        echo "# Written by ci/main-gate.sh for $sha: $1"
        cat ci/checks.yml
    } > "$out"
    exit 0
}

head="$(git rev-parse --verify --quiet "$sha^2" || true)"
[ -n "$head" ] || fallback "$sha has no second parent: a direct push"
tree="$(git rev-parse "$sha^{tree}")"
head_tree="$(git rev-parse "$head^{tree}")"
if [ "$tree" != "$head_tree" ]; then
    echo "main-gate: the tree of $sha ($tree) is not the tree of its second parent $head ($head_tree)" >&2
    echo "main-gate: main holds a tree no merge request pipeline tested; land it again" >&2
    exit 1
fi

# GitLab records merge_commit_sha as it merges, around the push that starts this pipeline: a few
# tries before the push counts as a merge of no merge request.
iid=""
for try in 1 2 3; do
    api "projects/$project/repository/commits/$head/merge_requests" ||
        fallback "the merge requests of $head could not be read"
    iid="$(merged_as)"
    [ -z "$iid" ] && [ "$try" -lt 3 ] && sleep 10 || break
done
[ -n "$iid" ] || fallback "no merge request of $head was merged as $sha"
api "projects/$project/merge_requests/$iid" || fallback "merge request !$iid could not be read"
status="$(field head_pipeline.status)"
pipeline_sha="$(field head_pipeline.sha)"
source="$(field head_pipeline.source)"
url="$(field head_pipeline.web_url)"
if [ "$pipeline_sha" != "$head" ] || [ "$source" != merge_request_event ] || [ "$status" != success ]; then
    fallback "the head pipeline of !$iid is '${status:-none}' (sha ${pipeline_sha:-none}, source ${source:-none}), not a success on $head"
fi
echo "main-gate: $sha is merge request !$iid, tree $tree; its pipeline on $head succeeded: $url"
cat > "$out" << EOF
# Written by ci/main-gate.sh for $sha: merge request !$iid, tested by $url
tested-in-merge-request:
  image: $image
  tags: [build]
  variables:
    GIT_STRATEGY: none
  script:
    - echo "The tree of $sha was tested by merge request !$iid in $url"
EOF
