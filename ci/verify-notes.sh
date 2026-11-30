#!/bin/sh
# Prints the section "Check this download" that follows ci/release-notes.sh in a Creative Downloads
# release's notes: how to check a download against GitHub's build provenance attestation without a
# sign-in, what the page's own SHA-256 shows and what it does not, and per platform where the
# published file was built, from the provenance.json of ci/verify-release.sh. The notes are public
# text, so every value is checked for its form first. One paragraph per line, so that no Markdown
# renderer breaks a paragraph at a line end.
# Usage: verify-notes.sh <provenance.json>
set -eu
. "$(dirname "$0")/release-env.sh"
provenance="${1:?Name the provenance.json that ci/verify-release.sh wrote.}"
[ -f "$provenance" ] || {
    echo "verify-notes: no $provenance" >&2
    exit 1
}

# tag, commit and bundle, then one line per platform: <platform> <same|github-only> <archive>, where
# same means GitLab's own archive had the published SHA-256.
values="$(python3 -I - "$provenance" "https://github.com/$RELEASE_REPOSITORY" << 'EOF'
import json, re, sys

path, repository = sys.argv[1:3]
with open(path) as file:
    data = json.load(file)


def need(ok, what):
    if not ok:
        sys.exit(f"verify-notes: {path}: {what}")


tag = data.get("tag", "")
need(re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag), f"tag {tag!r} is not vX.Y.Z")
need(data.get("repository") == repository, f"repository {data.get('repository')!r} is not {repository}")
need(data.get("ref") == f"refs/tags/{tag}", f"ref {data.get('ref')!r} is not refs/tags/{tag}")
need(re.fullmatch(r"[0-9a-f]{40}", data.get("commit", "")), "commit is not a full SHA")
bundle = f"{repository}/releases/download/{tag}/CodeView-{tag[1:]}.sigstore.json"
need(data.get("bundle") == bundle, f"bundle {data.get('bundle')!r} is not {bundle}")
print(tag, data["commit"], bundle)
for entry in data.get("platforms", []):
    need(entry.get("mode") in ("reproduced", "republished", "republished-by-override"),
         f"unknown mode {entry.get('mode')!r}")
    need(re.fullmatch(r"CodeView-[0-9.]+-[a-z0-9-]+\.zip", entry.get("archive", "")),
         f"archive {entry.get('archive')!r}")
    need(re.fullmatch(r"[a-z0-9-]+", entry.get("platform", "")), f"platform {entry.get('platform')!r}")
    need(re.fullmatch(r"[0-9a-f]{64}", entry.get("sha256", "")), f"sha256 {entry.get('sha256')!r}")
    # The sentence follows the bytes, not the mode: a republished archive may equal GitLab's.
    same = "same" if entry.get("gitlabSha256") == entry["sha256"] else "github-only"
    print(entry["platform"], same, entry["archive"])
EOF
)"

set -- $(printf '%s\n' "$values" | head -n 1)
tag="$1"
commit="$2"
bundle="$3"
release="https://github.com/$RELEASE_REPOSITORY/releases/tag/$tag"
sums="https://github.com/$RELEASE_REPOSITORY/releases/download/$tag/SHA256SUMS"

# Every platform once, in the order of RELEASE_PLATFORMS.
platform_lines="$(printf '%s\n' "$values" | tail -n +2)"
listed="$(printf '%s\n' "$platform_lines" | cut -d' ' -f1 | sort | tr '\n' ' ')"
expected="$(printf '%s\n' $RELEASE_PLATFORMS | sort | tr '\n' ' ')"
[ "$listed" = "$expected" ] || {
    echo "verify-notes: $provenance lists the platforms $listed, expected $expected" >&2
    exit 1
}

cat << EOF

## Check this download

Each download of this release is also an asset of the GitHub release $release. GitHub Actions built those files from the commit [\`$commit\`](https://github.com/$RELEASE_REPOSITORY/commit/$commit) and recorded that in a build provenance attestation. To check a download, fetch the attestation bundle next to it and run the GitHub CLI there, with the name of your file in place of \`<file>\`:

\`\`\`sh
curl -LO $bundle
gh attestation verify <file> --repo $RELEASE_REPOSITORY --bundle ${bundle##*/} --signer-workflow $RELEASE_REPOSITORY/$RELEASE_WORKFLOW --source-ref refs/tags/$tag --source-digest $commit
\`\`\`

With \`--bundle\` the command needs no GitHub sign-in. It passes when your file's SHA-256 is a subject of the attestation that the workflow \`$RELEASE_WORKFLOW\` of $RELEASE_REPOSITORY made on the tag $tag at that commit.

Comparing your download's hash with the SHA-256 this page shows only shows that the download arrived complete, since both come from the same place. The independent check is the command above, or the checksums on the GitHub release: compare the value with the line for your platform in [\`SHA256SUMS\`]($sums). The file has another name here than on GitHub, so compare the value rather than the file name.

EOF

for platform in $RELEASE_PLATFORMS; do
    line="$(printf '%s\n' "$platform_lines" | awk -v p="$platform" '$1 == p')"
    built="$(printf '%s\n' "$line" | cut -d' ' -f2)"
    archive="$(printf '%s\n' "$line" | cut -d' ' -f3)"
    case "$platform" in
        windows-x64) label="Windows x64" ;;
        windows-arm64) label="Windows Arm64" ;;
        linux-x64) label="Linux x64" ;;
        linux-arm64) label="Linux arm64" ;;
        macos) label="macOS" ;;
    esac
    case "$built" in
        same) sentence="GitLab built the same bytes." ;;
        *) sentence="This file was built only on GitHub." ;;
    esac
    printf -- '- %s (`%s` on GitHub): %s\n' "$label" "$archive" "$sentence"
done

cat << EOF

An attestation shows where a file was built. It does not show that the file is safe.
EOF
