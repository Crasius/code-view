#!/bin/sh
# Prints the release notes of a tag for GitHub Releases and Creative Downloads: the version's
# section of CHANGELOG.md without its heading, then one line that links to "Verify a download" in
# docs/release.md. The notes are for the people who use the app; how a release is built and
# checked lives in docs/release.md. Fails when CHANGELOG.md has no section for the version, so
# ci/build-release.sh runs it in every build, before a tag exists.
# Usage: release-notes.sh <tag>   (vX.Y.Z)
set -eu
. "$(dirname "$0")/release-env.sh"
tag="${1:?Name the release tag.}"
printf '%s\n' "$tag" | grep -Eqx 'v[0-9]+\.[0-9]+\.[0-9]+' || {
    echo "release-notes: the tag $tag is not vX.Y.Z" >&2
    exit 1
}
version="${tag#v}"
changelog="$(dirname "$0")/../CHANGELOG.md"

# The lines after "## <version> (" up to the next "## ", with the blank lines at both ends dropped.
section="$(awk -v heading="## $version (" '
    index($0, heading) == 1 { inside = 1; next }
    inside && /^## / { exit }
    inside { lines[++n] = $0 }
    END {
        first = 1
        while (first <= n && lines[first] == "") first++
        while (n >= first && lines[n] == "") n--
        for (i = first; i <= n; i++) print lines[i]
    }
' "$changelog")"
[ -n "$section" ] || {
    echo "release-notes: CHANGELOG.md has no section \"## $version (<date>)\". Write it before the release." >&2
    exit 1
}

printf '%s\n\n' "$section"
printf '[Verify a download](https://github.com/%s/blob/%s/docs/release.md#verify-a-download) shows how to check that a file came from this repository.\n' \
    "$RELEASE_REPOSITORY" "$tag"
