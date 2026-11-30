#!/bin/sh
# The gates of .github/workflows/release.yml. Release mode is a run on a tag (GITHUB_REF_TYPE tag);
# every other run is a dry run that publishes nothing.
#   start          job guard. Release mode: the tag has the form vX.Y.Z, the run is in
#                  RELEASE_REPOSITORY, the tagged commit is an ancestor of origin/main, and no
#                  published release exists for the tag. A dry run runs only on main and prints
#                  its mode.
#   publish-check  job release, before anything is uploaded: the archives match SHA256SUMS, each is
#                  a subject of this run's attestation (gh attestation verify with the bundle, the
#                  release workflow, the tag and the commit), and the tag is unmoved.
#   upload <notes> stops when a published release exists, creates the draft (or reuses the one draft
#                  of an earlier attempt) with the notes, and uploads the assets with --clobber.
#   publish        the SHA-256 GitHub reports for each asset equals the local file's and SHA256SUMS,
#                  the tag is unmoved, then the one irreversible call: the draft is published.
# "The tag is unmoved": the tag on the remote, peeled, the local tag and GITHUB_SHA name one commit.
# Needs git with the full history (fetch-depth 0), sha256sum, and gh with GH_TOKEN.
# Usage: release-guard.sh start | publish-check [<folder>] | upload <notes file> [<folder>]
#        | publish [<folder>]                                         (<folder> default dist/release)
set -eu
. "$(dirname "$0")/release-env.sh"
mode="${1:?Name the mode: start, publish-check, upload or publish.}"

fail() {
    echo "release-guard $mode: $*" >&2
    exit 1
}

summary() {
    echo "$*"
    if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
        echo "$*" >> "$GITHUB_STEP_SUMMARY"
    fi
}

release_mode() {
    [ "${GITHUB_REF_TYPE:-}" = tag ]
}

# Sets tag, version, commit (GITHUB_SHA peeled to its commit) and repo; release mode only.
release_context() {
    release_mode || fail "runs only in release mode, on a tag"
    tag="${GITHUB_REF_NAME:?}"
    printf '%s\n' "$tag" | grep -Eqx 'v[0-9]+\.[0-9]+\.[0-9]+' || fail "the tag $tag is not vX.Y.Z"
    version="${tag#v}"
    repo="${GITHUB_REPOSITORY:?}"
    [ "$repo" = "$RELEASE_REPOSITORY" ] || fail "this run is in $repo, releases come from $RELEASE_REPOSITORY"
    GH_REPO="$repo"
    export GH_REPO
    commit="$(git rev-parse --verify --quiet "${GITHUB_SHA:?}^{commit}")" ||
        fail "GITHUB_SHA $GITHUB_SHA names no commit in this clone"
}

tag_unmoved() {
    local_tag="$(git rev-parse --verify --quiet "refs/tags/$tag^{commit}")" || fail "no local tag $tag"
    # An annotated tag lists its object and, as <tag>^{}, the commit; a lightweight one the commit.
    remote="$(git ls-remote --tags origin | awk -v t="refs/tags/$tag" '
        $2 == t { plain = $1 } $2 == t "^{}" { peeled = $1 }
        END { print (peeled != "" ? peeled : plain) }')"
    [ -n "$remote" ] || fail "the remote has no tag $tag"
    head="$(git rev-parse HEAD)"
    if [ "$remote" != "$commit" ] || [ "$local_tag" != "$commit" ] || [ "$head" != "$commit" ]; then
        fail "the tag moved: the remote's $tag names $remote, the local tag $local_tag, HEAD $head, the run built $commit"
    fi
    echo "The tag $tag names $commit on the remote, as built."
}

# Prints "<id> <draft>" for each release of the tag, drafts included when the token may see them.
releases_of_tag() {
    gh api --paginate "repos/$repo/releases?per_page=100" \
        --jq ".[] | select(.tag_name == \"$tag\") | \"\\(.id) \\(.draft)\""
}

# Sets draft_id to the one draft of the tag, or to nothing; stops when a release is published.
find_draft() {
    releases="$(releases_of_tag)"
    if printf '%s\n' "$releases" | grep -q ' false$'; then
        fail "a published release exists for $tag; a published release is fixed forward, never replaced"
    fi
    drafts="$(printf '%s\n' "$releases" | awk '$2 == "true" { print $1 }')"
    case "$(printf '%s\n' "$drafts" | grep -c .)" in
        0) draft_id= ;;
        1) draft_id="$drafts" ;;
        *) fail "several drafts exist for $tag ($(echo $drafts)); delete all but one" ;;
    esac
}

# The assets of the release: the archives of SHA256SUMS, the two lists and the bundle.
asset_names() {
    cut -c 67- "$dir/SHA256SUMS"
    echo SHA256SUMS
    echo "CodeView-$version.files.sha256"
    echo "CodeView-$version.sigstore.json"
}

check_sums() {
    [ -f "$dir/SHA256SUMS" ] || fail "no $dir/SHA256SUMS"
    [ "$(grep -c . "$dir/SHA256SUMS")" -eq 5 ] || fail "SHA256SUMS lists $(grep -c . "$dir/SHA256SUMS") archives, expected 5"
    (cd "$dir" && sha256sum --check --strict SHA256SUMS) || fail "an archive does not match SHA256SUMS"
}

case "$mode" in
    start)
        if ! release_mode; then
            # A dry run may attest, under this workflow's name: only main's code gets that far.
            [ "${GITHUB_REF:-}" = refs/heads/main ] ||
                fail "a dry run runs on main, this run is on ${GITHUB_REF:-no ref}"
            summary "Dry run on ${GITHUB_REF:-?} at ${GITHUB_SHA:-?}: builds and packages; attests only with the input attest; creates no release."
            exit 0
        fi
        release_context
        git rev-parse --verify --quiet refs/remotes/origin/main > /dev/null ||
            fail "no origin/main in this clone; check out with fetch-depth 0"
        git merge-base --is-ancestor "$commit" refs/remotes/origin/main ||
            fail "$commit ($tag) is not on main's history; only a commit of main is released"
        if out="$(gh api "repos/$repo/releases/tags/$tag" --jq .html_url 2>&1)"; then
            fail "a published release exists for $tag: $out"
        fi
        case "$out" in
            *"HTTP 404"*) ;;
            *) fail "could not ask GitHub for a release of $tag: $out" ;;
        esac
        summary "Release mode: $tag at $commit, on main's history, no published release yet."
        ;;
    publish-check)
        dir="${2:-dist/release}"
        release_context
        check_sums
        bundle="$dir/CodeView-$version.sigstore.json"
        [ -f "$bundle" ] || fail "no bundle $bundle"
        for archive in $(cut -c 67- "$dir/SHA256SUMS"); do
            gh attestation verify "$dir/$archive" --repo "$RELEASE_REPOSITORY" --bundle "$bundle" \
                --signer-workflow "$RELEASE_REPOSITORY/$RELEASE_WORKFLOW" \
                --source-ref "refs/tags/$tag" --source-digest "$GITHUB_SHA" \
                --deny-self-hosted-runners ||
                fail "$archive is no subject of this run's attestation"
            echo "$archive: a subject of the attestation of $RELEASE_WORKFLOW on refs/tags/$tag at $GITHUB_SHA"
        done
        tag_unmoved
        ;;
    upload)
        notes="${2:?Name the notes file.}"
        dir="${3:-dist/release}"
        release_context
        [ -f "$notes" ] || fail "no notes file $notes"
        find_draft
        if [ -z "$draft_id" ]; then
            gh release create "$tag" --verify-tag --draft --title "Code View $tag" --notes-file "$notes"
        else
            echo "Reusing the draft $draft_id of an earlier attempt."
            gh release edit "$tag" --title "Code View $tag" --notes-file "$notes"
        fi
        set --
        for name in $(asset_names); do
            [ -f "$dir/$name" ] || fail "no asset $dir/$name"
            set -- "$@" "$dir/$name"
        done
        gh release upload "$tag" "$@" --clobber
        ;;
    publish)
        dir="${2:-dist/release}"
        release_context
        check_sums
        find_draft
        [ -n "$draft_id" ] || fail "no draft release of $tag to publish"
        reported="$(gh api --paginate "repos/$repo/releases/$draft_id/assets?per_page=100" \
            --jq '.[] | "\(.digest // "none") \(.name)"')"
        expected="$(asset_names)"
        [ "$(printf '%s\n' "$reported" | grep -c .)" -eq "$(printf '%s\n' "$expected" | grep -c .)" ] ||
            fail "the draft holds other assets than expected: $(echo $reported)"
        for name in $expected; do
            local_sum="$(sha256sum < "$dir/$name")"
            local_sum="${local_sum%% *}"
            listed="$(awk -v n="$name" 'substr($0, 67) == n { print $1 }' "$dir/SHA256SUMS")"
            if [ -n "$listed" ] && [ "$listed" != "$local_sum" ]; then
                fail "$name: SHA256SUMS says $listed, the file is $local_sum"
            fi
            remote_sum="$(printf '%s\n' "$reported" | awk -v n="$name" '$2 == n { print $1 }')"
            [ "$remote_sum" = "sha256:$local_sum" ] ||
                fail "$name: GitHub reports ${remote_sum:-no asset}, the file is sha256:$local_sum"
            echo "$name: GitHub reports sha256:$local_sum"
        done
        tag_unmoved
        gh release edit "$tag" --draft=false
        summary "Published the release $tag at $commit."
        ;;
    *)
        fail "unknown mode; use start, publish-check, upload or publish"
        ;;
esac
