#!/bin/sh
# Checks GitHub's release of a tag against GitHub's build provenance attestation and lays out the
# bytes Creative Downloads publishes (docs/release.md, Cut a release). Job creative-downloads runs it
# on the tag; GitHub's release workflow is the one place a release is built and attested, so every
# platform publishes GitHub's attested archive.
#   1. The commit is an ancestor of origin/main (in CI the script fetches main first).
#   2. It waits for the attestation bundle asset of the GitHub release, one plain HTTPS request per
#      minute for at most wait_minutes, then downloads every platform's archive.
#   3. Each archive: `gh attestation verify` against the bundle, pinned to the repository, the
#      release workflow, the tag and the commit, on a GitHub-hosted runner, and the subject's signed
#      name must be the platform's archive name. A failure has no override; the message says to
#      retry once first, since an unreachable trust root or a cut-off download fails the same way.
#   4. Writes dist/publish/<platform>/<archive>, one file per platform, and provenance.json (both
#      only when every platform holds; --out names another folder for them): repository, commit,
#      ref, workflow and run as the attestation's certificate states them, the bundle's address,
#      and per platform the archive and its SHA-256.
# GitHub is read anonymously: the script unsets GH_TOKEN and GITHUB_TOKEN, and gh only verifies the
# bundle on disk. Needs gh (pinned in ci/install-build-deps.sh), git, curl, sha256sum, python3.
# Usage: verify-release.sh [--version <X.Y.Z|vX.Y.Z>] [--commit <sha>] [--out <folder>] [--no-wait]
#   --version  the release; default CI_COMMIT_TAG. The GitHub release is the tag v<version>.
#   --commit   the commit GitHub must have built; default CI_COMMIT_SHA.
#   --out      where dist/publish/ and provenance.json go; default the current folder. The git
#              checks always run in the current folder, which must be a clone of this project.
#   --no-wait  one request for the bundle instead of waiting.
set -eu
. "$(dirname "$0")/release-env.sh"

# How long to wait for GitHub's release (ours). The job now starts with the tag pipeline, so it
# waits for the mirror push and the whole release workflow: its runs of v0.1.14 to v0.1.19 took
# 11 to 15 minutes from start to publish (seen 2026-12-17), and the mirror carries a tag to GitHub
# within minutes (docs/release.md, Public mirror).
wait_minutes=30

fail() {
    echo "verify-release: $*" >&2
    exit 1
}

version="${CI_COMMIT_TAG:-}"
commit="${CI_COMMIT_SHA:-}"
out=.
wait=yes
while [ "$#" -gt 0 ]; do
    case "$1" in
        --version) version="${2:?--version needs a value}"; shift 2 ;;
        --commit) commit="${2:?--commit needs a value}"; shift 2 ;;
        --no-wait) wait=no; shift ;;
        --out) out="${2:?--out needs a value}"; shift 2 ;;
        *) echo "verify-release: unknown argument $1 (see the header of ci/verify-release.sh)" >&2; exit 2 ;;
    esac
done

version="${version#v}"
printf '%s\n' "$version" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+' ||
    fail "name the release as X.Y.Z or vX.Y.Z (--version, or CI_COMMIT_TAG in a tag pipeline), not '$version'"
tag="v$version"
printf '%s\n' "$commit" | grep -Eqx '[0-9a-f]{40}' ||
    fail "name the full commit SHA (--commit, or CI_COMMIT_SHA in a pipeline), not '$commit'"
ref="refs/tags/$tag"
[ -d "$out" ] || fail "no folder $out for the output"
command -v gh > /dev/null ||
    fail "gh is not on PATH: sh ci/install-build-deps.sh gh, then put the folder that sh ci/install-build-deps.sh --path gh names on PATH"
unset GH_TOKEN GITHUB_TOKEN

base="https://github.com/$RELEASE_REPOSITORY/releases/download/$tag"
bundle_name="CodeView-$version.sigstore.json"
signer="$RELEASE_REPOSITORY/$RELEASE_WORKFLOW"

contains() {
    case " $1 " in *" $2 "*) return 0 ;; esac
    return 1
}

sha256_of() {
    sum="$(sha256sum < "$1")"
    printf '%s\n' "${sum%% *}"
}

# ---- 1. The commit is on main's history.
if [ -n "${CI:-}" ]; then
    git config --global --add safe.directory "$(pwd)"
    # A tag pipeline's clone holds the tag, not necessarily main.
    git fetch --quiet --no-tags origin +refs/heads/main:refs/remotes/origin/main ||
        fail "could not fetch main from origin to check the commit's ancestry"
fi
git rev-parse --verify --quiet refs/remotes/origin/main > /dev/null ||
    fail "no origin/main in this clone: run git fetch origin main"
git cat-file -e "$commit^{commit}" 2> /dev/null || fail "the commit $commit is not in this clone"
git merge-base --is-ancestor "$commit" refs/remotes/origin/main ||
    fail "$commit ($tag) is not on main's history; only a commit of main is released"
echo "The commit $commit is on main's history."

# ---- 2. GitHub's release: the bundle first, it is uploaded with the archives and published last.
github="$(mktemp -d)"
trap 'rm -rf "$github"' EXIT
attempt=0
while :; do
    attempt=$((attempt + 1))
    # A body cut off after the headers answers 200 with a non-zero exit; it counts as no bundle.
    if status="$(curl --silent --show-error --location --proto '=https' --output "$github/$bundle_name" \
        --write-out '%{http_code}' "$base/$bundle_name")"; then
        if [ "$status" = 200 ]; then
            break
        fi
    else
        status="${status:-none}, the download broke off"
    fi
    if [ "$wait" = no ] || [ "$attempt" -ge "$wait_minutes" ]; then
        rm -f "$github/$bundle_name"
        fail "GitHub's release $tag has no attestation bundle after $attempt request(s) (last answer: HTTP ${status:-none}) at $base/$bundle_name. Look at the release workflow on https://github.com/$RELEASE_REPOSITORY/actions/workflows/release.yml and at the mirror's last run (GitLab: Settings, Repository, Mirroring repositories); retry this job when the release is published."
    fi
    echo "No bundle yet (HTTP ${status:-none}), request $attempt of $wait_minutes; the next in a minute."
    sleep 60
done
echo "GitHub's bundle: $base/$bundle_name"
bundle="$github/$bundle_name"

# attested <file> <archive>: passes when <file> is a subject of the bundle's attestation by the
# release workflow on the tag at the commit, under the subject name <archive>. gh finds a subject by
# its digest alone, so the signed name is what ties the bytes to their platform: an attested archive
# of another platform fails here. Appends the certificate's repository, commit, ref, workflow and
# run, tab-separated, to $github/certs.
attested() {
    digest="$(sha256_of "$1")"
    result="$(gh attestation verify "$1" --repo "$RELEASE_REPOSITORY" --bundle "$bundle" \
        --signer-workflow "$signer" --source-ref "$ref" --source-digest "$commit" \
        --deny-self-hosted-runners --format json \
        --jq '.[].verificationResult | [(.signature.certificate | .sourceRepositoryURI, .sourceRepositoryDigest, .sourceRepositoryRef, .buildSignerURI, .runInvocationURI), ([.statement.subject[] | select(.digest.sha256 == "'"$digest"'") | .name] | join(" "))] | @tsv')" ||
        return 1
    names="$(printf '%s\n' "$result" | cut -f 6 | tr '\n' ' ')"
    if ! contains "$names" "$2"; then
        echo "    $1 ($digest) is attested under the name(s) '${names% }', not as $2." >&2
        return 1
    fi
    printf '%s\n' "$result" | cut -f 1-5 >> "$github/certs"
}

# Downloads GitHub's archive of a platform. A failed download is tried again: the release asset of
# v0.1.11 answered the runner HTTP 500 on two job runs while it answered 200 elsewhere (seen
# 2026-12-01). Attempts and delay are our own limits; the attestation check that follows still
# decides on the bytes.
github_archive() {
    tries=1
    until curl --fail --silent --show-error --location --proto '=https' --output "$github/$1" "$base/$1"; do
        echo "verify-release: download of $base/$1 failed (curl exit $?, attempt $tries of ${FETCH_ATTEMPTS:-4})" >&2
        [ "$tries" -ge "${FETCH_ATTEMPTS:-4}" ] && return 1
        sleep "${FETCH_DELAY:-15}"
        tries=$((tries + 1))
    done
    printf '%s\n' "$github/$1"
}

# ---- 3. Each platform.
rm -rf "$out/dist/publish" "$out/provenance.json"
records="$github/records"
: > "$records"
: > "$github/certs"
broken=
unread=
for platform in $RELEASE_PLATFORMS; do
    archive="$(release_archive "$version" "$platform")"
    if ! file="$(github_archive "$archive")"; then
        echo "$platform: GitHub's $archive could not be read." >&2
        unread="$unread $platform"
        continue
    fi
    if ! attested "$file" "$archive"; then
        echo "$platform: GitHub's $archive is no subject of the attestation of $signer on $ref at $commit." >&2
        broken="$broken $platform"
        continue
    fi
    sum="$(sha256_of "$file")"
    echo "$platform: GitHub's $archive ($sum) is a subject of the attestation."
    mkdir -p "$out/dist/publish/$platform"
    cp "$file" "$out/dist/publish/$platform/$archive"
    printf '%s\t%s\t%s\n' "$platform" "$archive" "$sum" >> "$records"
done

if [ -n "$broken" ]; then
    rm -rf "$out/dist/publish"
    fail "the attestation does not hold for:$broken. Retry this job once first: an unreachable Sigstore trust root or a cut-off download fails the same way. If it fails again the same way, no override exists; investigate and fix forward with a new version."
fi
if [ -n "$unread" ]; then
    rm -rf "$out/dist/publish"
    fail "GitHub's archive could not be read for:$unread (from $base). Retry this job."
fi

# ---- 4. One attestation: every verification names the same certificate values.
[ "$(sort -u "$github/certs" | grep -c .)" -eq 1 ] ||
    fail "the verifications name different certificates: $(sort -u "$github/certs")"

python3 -I - "$(head -n 1 "$github/certs")" "$records" "$tag" "$version" "$base/$bundle_name" > "$out/provenance.json" << 'EOF'
import json, sys

cert, records, tag, version, bundle = sys.argv[1:6]
repository, commit, ref, workflow, run = cert.split("\t")
platforms = []
with open(records) as lines:
    for line in lines:
        platform, archive, sha256 = line.rstrip("\n").split("\t")
        platforms.append({"platform": platform, "archive": archive, "sha256": sha256})
json.dump({
    "tag": tag,
    "version": version,
    "repository": repository,
    "commit": commit,
    "ref": ref,
    "workflow": workflow,
    "run": run,
    "bundle": bundle,
    "platforms": platforms,
}, sys.stdout, indent=2)
print()
EOF
echo "verify-release: every platform holds; $out/dist/publish/ and $out/provenance.json written."
cat "$out/provenance.json"
