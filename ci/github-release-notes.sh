#!/bin/sh
# Prints the section of a GitHub release's notes that follows ci/release-notes.sh: where the files
# were built and how to check that with the attestation (.github/workflows/release.yml). It speaks
# only for this GitHub run; what other places do with the files is said where they publish them.
# One paragraph per line, so that no Markdown renderer breaks a paragraph at a line end.
# Needs the variables of a GitHub Actions run (GITHUB_SERVER_URL, GITHUB_REPOSITORY, GITHUB_RUN_ID,
# GITHUB_SHA).
# Usage: github-release-notes.sh <tag> <attestation url>
set -eu
. "$(dirname "$0")/release-env.sh"
tag="${1:?Name the release tag.}"
attestation="${2:?Name the attestation URL (the output attestation-url of actions/attest).}"
server="${GITHUB_SERVER_URL:?Run it in GitHub Actions.}"
repo="${GITHUB_REPOSITORY:?Run it in GitHub Actions.}"
run="$server/$repo/actions/runs/${GITHUB_RUN_ID:?Run it in GitHub Actions.}"
commit="${GITHUB_SHA:?Run it in GitHub Actions.}"

printf '%s\n' "$tag" | grep -Eqx 'v[0-9]+\.[0-9]+\.[0-9]+' || {
    echo "github-release-notes: the tag $tag is not vX.Y.Z" >&2
    exit 1
}
# The URL lands in public text: only the form actions/attest gives.
printf '%s\n' "$attestation" | grep -Eqx "$server/$repo/attestations/[0-9]+" || {
    echo "github-release-notes: not an attestation URL of $repo: $attestation" >&2
    exit 1
}
version="${tag#v}"
bundle="CodeView-$version.sigstore.json"
example="$(release_archive "$version" windows-x64)"

cat << EOF

## Where these files were built

GitHub Actions built the files of this release in the workflow run $run from the commit [\`$commit\`]($server/$repo/commit/$commit) and recorded that in a build provenance attestation: $attestation

To check a downloaded file, put the attestation bundle \`$bundle\` from this release next to it and run the GitHub CLI there (here for \`$example\`; put the name of your file in its place):

\`\`\`sh
gh attestation verify $example --repo $RELEASE_REPOSITORY --bundle $bundle --signer-workflow $RELEASE_REPOSITORY/$RELEASE_WORKFLOW --source-ref refs/tags/$tag --source-digest $commit
\`\`\`

With \`--bundle\` the command needs no GitHub sign-in. It passes when the file's SHA-256 is a subject of the attestation that the workflow \`$RELEASE_WORKFLOW\` of $RELEASE_REPOSITORY made on the tag $tag at that commit. The archives and every file inside them are subjects of the same attestation. \`SHA256SUMS\` lists the SHA-256 of the archives and \`CodeView-$version.files.sha256\` that of each file inside them; these two lists are not subjects themselves.

An attestation shows where a file was built. It does not show that the file is safe.
EOF
